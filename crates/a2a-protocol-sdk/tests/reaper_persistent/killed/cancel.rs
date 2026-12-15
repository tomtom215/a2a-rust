// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A `CancelTask` of a task no turn runs, its process killed with `SIGKILL`
//! inside the cancel's ending (X4-37), over the real stores on one SQLite file
//! and one PostgreSQL schema: before the `canceled` status is stored, after it
//! is stored, and while the ending is appended to the log. The cancelling
//! process is a whole handler under `DurableProduction` alone. It takes the
//! task's claim before its write (the record that the ending is owed) and
//! reserves the ending's outbox rows; its outbox worker claims nothing, so
//! every delivery is the survivor's.
//!
//! A second process, a whole `DurableProduction` handler over the same
//! database with none of the first's memory, then finishes what was owed from
//! what the first left: its reaper finds the stale claim behind the finished
//! task and records the ending for the webhooks in the outbox, then in the log
//! (`finish_ended`), or, when the status was never stored, fails the task left
//! running (`abandoned`); its outbox worker settles the rows the dead process
//! reserved by the stored state (`ending_verdict`: armed when it confirms
//! them, released when not) and delivers what is owed. The ending reaches the
//! webhook by either record, so this test checks the outcome and does not
//! isolate the worker's settling. Checked: the log holds that one ending; the
//! webhook heard it, and
//! nothing else, with every delivery of it under one delivery id (the outbox
//! delivers at least once: an id lets a webhook tell a repeat from a second
//! ending, it does not make delivery exactly once); the outbox owes nothing;
//! the claim is released; and a further pass adds nothing.
//!
//! The test binary runs itself again as the child, as `process.rs` does. Unix
//! only: `Child::kill` is `SIGKILL` there.

use std::io::BufRead as _;

use a2a_protocol_types::params::CancelTaskParams;

use super::outbox::{ClaimsNothing, Refuse, Sink, Stores, open, subscribe};
use super::*;
use a2a_protocol_server::push::PushSender;

const REACHED: &str = "a2a-killed-canceller: reached the kill point";
const ENV_URL: &str = "A2A_KILLED_CANCELLER_URL";
const ENV_TASK: &str = "A2A_KILLED_CANCELLER_TASK";
const ENV_AT: &str = "A2A_KILLED_CANCELLER_AT";

/// The handlers' claims live this long: the shortest `build` accepts.
const TTL: Duration = Duration::from_secs(3);

struct Cancelable;
a2a_protocol_server::agent_executor!(Cancelable,
    execute: |_ctx, _queue| async { Ok(()) },
    cancel: |_ctx, _queue| async { Ok(()) }
);

/// The webhook of a handler: `Sink`, shared with the test.
struct To(Arc<Sink>);

impl PushSender for To {
    fn send<'a>(
        &'a self,
        url: &'a str,
        event: &'a StreamResponse,
        config: &'a a2a_protocol_types::push::TaskPushNotificationConfig,
    ) -> Fut<'a, ()> {
        self.0.send(url, event, config)
    }
    fn allows_private_urls(&self) -> bool {
        true
    }
}

/// A handler under `DurableProduction` alone over `tasks`, `stores`' push
/// stores and `outbox`, sending to `sink`.
fn handler(
    tasks: Arc<dyn TaskStore>,
    stores: &Stores,
    outbox: Arc<dyn a2a_protocol_server::push::PushOutbox>,
    sink: &Arc<Sink>,
) -> a2a_protocol_server::RequestHandler {
    a2a_protocol_server::RequestHandlerBuilder::new(Cancelable)
        .without_agent_card()
        .with_profile(a2a_protocol_server::profile::Profile::DurableProduction)
        .with_interceptor(
            a2a_protocol_server::BearerTokenAuthInterceptor::with_labelled_tokens([("t", "alice")]),
        )
        .share_tasks_across_callers()
        .with_task_store_arc(tasks)
        .with_push_config_store_arc(Arc::clone(&stores.configs))
        .with_push_outbox(outbox)
        .with_push_sender(To(Arc::clone(sink)))
        .with_turn_claim_timing(TTL, Duration::from_secs(1))
        .build()
        .expect("DurableProduction accepts these stores")
}

fn point(name: &str) -> Point {
    POINTS
        .into_iter()
        .find(|at| format!("{at:?}") == name)
        .unwrap_or_else(|| panic!("no kill point {name}"))
}

/// Not a test of its own: the cancelling process a test of this module runs
/// in a child process and kills. Without the variables it is given, it does
/// nothing.
#[tokio::test]
#[ignore = "the child process of the process-death tests, which run it"]
async fn child_canceller() {
    let (Ok(url), Ok(id), Ok(at)) = (
        std::env::var(ENV_URL),
        std::env::var(ENV_TASK),
        std::env::var(ENV_AT),
    ) else {
        return;
    };
    let at = point(&at);
    let stores = open(&url).await;
    let dies = Arc::new(Dies {
        inner: Arc::clone(&stores.tasks),
        at,
        reached: Notify::new(),
        stale_first_read: std::sync::Mutex::new(None),
    });
    let outbox = Arc::new(ClaimsNothing(
        Arc::clone(&stores.outbox),
        Refuse::Nothing,
        Arc::default(),
    ));
    let doomed = handler(
        Arc::clone(&dies) as Arc<dyn TaskStore>,
        &stores,
        outbox,
        &Arc::new(Sink::default()),
    );
    tokio::spawn({
        let dies = Arc::clone(&dies);
        async move {
            dies.reached.notified().await;
            println!("{REACHED}");
            std::io::Write::flush(&mut std::io::stdout()).unwrap();
        }
    });
    // At a kill point the cancel never returns; the parent kills the process.
    let bearer =
        std::collections::HashMap::from([("authorization".to_owned(), "Bearer t".to_owned())]);
    let answered = doomed
        .on_cancel_task(CancelTaskParams::new(id.clone()), Some(&bearer))
        .await;
    panic!("{at:?}: the cancel of {id} returned instead of stopping: {answered:?}");
}

/// Runs [`child_canceller`] over `url` for task `id`, waits for it to reach
/// `at`, and kills it.
fn kill_a_canceller_at(url: &str, id: &str, at: Point) {
    let name = format!(
        "{}::child_canceller",
        module_path!()
            .split_once("::")
            .map_or(module_path!(), |(_, path)| path)
    );
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([name.as_str(), "--exact", "--include-ignored", "--nocapture"])
        .env(ENV_URL, url)
        .env(ENV_TASK, id)
        .env(ENV_AT, format!("{at:?}"))
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::inherit())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let reached = std::io::BufReader::new(stdout)
            .lines()
            .map_while(Result::ok)
            .any(|line| line == REACHED);
        let _ = tx.send(reached);
    });
    let reached = rx.recv_timeout(Duration::from_secs(60));
    child.kill().unwrap();
    let status = child.wait().unwrap();
    assert_eq!(
        reached,
        Ok(true),
        "{at:?}: the child never reached the kill point"
    );
    assert!(
        std::os::unix::process::ExitStatusExt::signal(&status) == Some(9),
        "{at:?}: killed by SIGKILL, not {status:?}"
    );
}

/// The status updates the task's log holds.
async fn logged(tasks: &Arc<dyn TaskStore>, id: &str) -> Vec<TaskState> {
    tasks
        .event_log()
        .expect("event log")
        .read_events(&TaskId::new(id), 0, 100)
        .await
        .unwrap()
        .into_iter()
        .filter_map(|e| match e.event {
            StreamResponse::StatusUpdate(u) => Some(u.status.state),
            _ => None,
        })
        .collect()
}

/// Whether an expired claim is still behind the finished task `id`: the
/// record that its ending may be owed, which the reaper's `finish_ended`
/// reads.
async fn claimed(tasks: &Arc<dyn TaskStore>, id: &str) -> bool {
    tasks
        .turn_claims()
        .expect("the store's claims")
        .ended_unreleased(Duration::ZERO, 100)
        .await
        .unwrap()
        .iter()
        .any(|(_, task)| task == id)
}

/// Stores `id` `working` with no claim, kills a canceller at `at`, and has a
/// handler in this process finish what it owed.
async fn a_killed_canceller_at(at: Point, url: &str) {
    let stores = open(url).await;
    let id = format!("cancel-{}", uuid::Uuid::new_v4());
    subscribe(&stores.configs, &id).await;
    stores
        .tasks
        .save(&Task::new(
            TaskId::new(&id),
            ContextId::new("c"),
            TaskStatus::new(TaskState::Working),
        ))
        .await
        .unwrap();

    let (child_url, child_id) = (url.to_owned(), id.clone());
    tokio::task::spawn_blocking(move || kill_a_canceller_at(&child_url, &child_id, at))
        .await
        .unwrap();
    what_the_dead_process_left(&stores, &id, at).await;
    another_process_finishes_it(&stores, &id, at).await;
}

/// The status as of the kill point, nothing logged, and, once the dead
/// process's claim expires, that claim behind a finished task.
async fn what_the_dead_process_left(stores: &Stores, id: &str, at: Point) {
    let left = stores
        .tasks
        .get(&TaskId::new(id))
        .await
        .unwrap()
        .unwrap()
        .status
        .state;
    assert_eq!(
        left,
        if at == Point::BeforeTerminal {
            TaskState::Working
        } else {
            TaskState::Canceled
        },
        "{at:?}: what the dead process stored"
    );
    assert!(
        logged(&stores.tasks, id).await.is_empty(),
        "{at:?}: nothing logged"
    );
    // The dead process's claim, neither renewed nor released, expires; behind
    // a finished task it records the ending owed.
    tokio::time::sleep(TTL + Duration::from_millis(200)).await;
    assert_eq!(
        claimed(&stores.tasks, id).await,
        at != Point::BeforeTerminal,
        "{at:?}: the owed ending's claim"
    );
}

/// The survivor: another handler, its reaper and its outbox worker, finish
/// the ending the dead process owed, once.
async fn another_process_finishes_it(stores: &Stores, id: &str, at: Point) {
    let ends = if at == Point::BeforeTerminal {
        TaskState::Failed
    } else {
        TaskState::Canceled
    };
    let sink = Arc::new(Sink::default());
    let survivor = handler(
        Arc::clone(&stores.tasks),
        stores,
        Arc::clone(&stores.outbox),
        &sink,
    );
    a2a_protocol_server::_internal::reaper_driver::start_reaper(&survivor);
    let deadline = tokio::time::Instant::now() + TTL * 10;
    loop {
        let log = logged(&stores.tasks, id).await;
        assert!(log.len() <= 1, "{at:?}: one ending, not {log:?}");
        let delivered = !sink.0.lock().unwrap().is_empty();
        if log == [ends]
            && delivered
            && stores.outbox.pending().await.unwrap() == 0
            && !claimed(&stores.tasks, id).await
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "{at:?}: not recovered: log {log:?}, delivered {delivered}, claimed {}",
            claimed(&stores.tasks, id).await
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // A further pass of the reaper and the worker adds nothing.
    tokio::time::sleep(TTL + Duration::from_secs(1)).await;
    assert_eq!(logged(&stores.tasks, id).await, [ends], "{at:?}");
    let finished = stores.tasks.get(&TaskId::new(id)).await.unwrap().unwrap();
    assert_eq!(finished.status.state, ends, "{at:?}");
    let sent = sink.0.lock().unwrap().clone();
    assert!(
        sent.iter().all(|(event, _)| matches!(
            event,
            StreamResponse::StatusUpdate(u) if u.status.state == ends
        )),
        "{at:?}: the webhook heard the stored ending only: {sent:?}"
    );
    let ids: std::collections::BTreeSet<_> = sent.iter().map(|(_, id)| id.clone()).collect();
    assert_eq!(ids.len(), 1, "{at:?}: one delivery id: {sent:?}");
    assert!(ids.iter().all(Option::is_some), "{at:?}: from the outbox");
    assert_eq!(stores.outbox.pending().await.unwrap(), 0, "{at:?}");
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_a_cancel_whose_process_is_killed_has_its_ending_finished_by_another() {
    for at in POINTS {
        let (url, path) = super::outbox::sqlite_database();
        a_killed_canceller_at(at, &url).await;
        super::super::sqlite::remove(&path);
    }
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_a_cancel_whose_process_is_killed_has_its_ending_finished_by_another() {
    for at in POINTS {
        let (url, schema) = super::outbox::postgres_database().await;
        a_killed_canceller_at(at, &url).await;
        super::super::postgres::drop_schema(&schema).await;
    }
}
