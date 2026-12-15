// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A process killed with `SIGKILL` at each boundary of one event's path
//! under `DurableProduction` (X4-5), over the real stores on one SQLite file
//! and one PostgreSQL schema: after its push rows are reserved, after it is
//! logged, after the task is saved with its position (the commit point),
//! after the reservation is armed, and after a row was sent and before it was
//! completed. A second process, with none of the first's memory, recovers as
//! the reaper does once it holds the task's claim (`PushLanes::settle_task`;
//! the claim's takeover is `killed.rs`'s), its worker delivers what is owed,
//! and it runs the turn on to its ending.
//!
//! Then compared: the stored task's position and the event log against the
//! point; the webhook's deliveries, which are the stored events, in order,
//! each under one delivery id however often it was sent (the one the killed
//! process sent included), with distinct events under distinct ids; nothing
//! owed left in the outbox; and the terminal state. An event the task did
//! not reach is not delivered, whatever the log holds (`settling::verdict_for`).
//!
//! The test binary runs itself again as the child, as `killed/process.rs`
//! does. Unix only: `Child::kill` is `SIGKILL` there.

use std::io::BufRead as _;
use std::sync::Mutex;

use a2a_protocol_types::events::StreamResponse;
use tokio::sync::Notify;

use super::*;
use crate::push::current_delivery_id;

#[path = "killed_process/dies.rs"]
mod dies;

use dies::{DiesOutbox, DiesTasks, POINTS, Point};

const REACHED: &str = "a2a-killed-processor: reached the kill point";
const SENT: &str = "a2a-killed-processor: sent ";
const ENV_URL: &str = "A2A_KILLED_PROCESSOR_URL";
const ENV_AT: &str = "A2A_KILLED_PROCESSOR_AT";

/// A webhook: each delivery's state and delivery id, and, in the child, a
/// line on standard output for each.
#[derive(Default)]
struct Sink {
    sent: Mutex<Vec<(Option<TaskState>, Option<String>)>>,
    print: bool,
}

impl PushSender for Sink {
    fn send<'a>(
        &'a self,
        _url: &'a str,
        event: &'a StreamResponse,
        _config: &'a TaskPushNotificationConfig,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = a2a_protocol_types::error::A2aResult<()>> + Send + 'a>,
    > {
        let state = match event {
            StreamResponse::StatusUpdate(u) => Some(u.status.state),
            _ => None,
        };
        let id = current_delivery_id();
        if self.print {
            println!("{SENT}{}", id.clone().unwrap_or_default());
            std::io::Write::flush(&mut std::io::stdout()).unwrap();
        }
        self.sent.lock().unwrap().push((state, id));
        Box::pin(async { Ok(()) })
    }
    fn allows_private_urls(&self) -> bool {
        true
    }
}

/// The task store, config store and outbox of the database at `url`.
async fn open(
    url: &str,
) -> (
    Arc<dyn TaskStore>,
    Arc<dyn PushConfigStore>,
    Arc<dyn PushOutbox>,
) {
    if url.starts_with("sqlite:") {
        return (
            Arc::new(crate::store::SqliteTaskStore::new(url).await.unwrap()),
            Arc::new(crate::push::SqlitePushConfigStore::new(url).await.unwrap()),
            Arc::new(crate::push::SqlitePushOutbox::new(url).await.unwrap()),
        );
    }
    #[cfg(feature = "postgres")]
    return (
        Arc::new(crate::store::PostgresTaskStore::new(url).await.unwrap()),
        Arc::new(
            crate::push::PostgresPushConfigStore::new(url)
                .await
                .unwrap(),
        ),
        Arc::new(crate::push::PostgresPushOutbox::new(url).await.unwrap()),
    );
    #[cfg(not(feature = "postgres"))]
    panic!("no store for {url}")
}

/// Lanes as `DurableProduction` builds them, over `outbox`, sending to `sink`.
fn lanes_over(
    tasks: &Arc<dyn TaskStore>,
    configs: &Arc<dyn PushConfigStore>,
    outbox: Arc<dyn PushOutbox>,
    sink: &Arc<Sink>,
    limits: &HandlerLimits,
) -> crate::handler::PushLanes {
    let lanes = crate::handler::PushLanes::with_reservations(
        Arc::clone(configs),
        Some(Arc::clone(sink) as Arc<dyn PushSender>),
        limits.clone(),
        Arc::new(crate::metrics::NoopMetrics) as Arc<dyn Metrics>,
        TaskTracker::new(),
        Some((outbox, CancellationToken::new())),
        Some(Arc::clone(tasks)),
    );
    lanes.keep_unrecorded();
    lanes
}

fn limits() -> HandlerLimits {
    HandlerLimits::default().with_store_write_retry(Duration::from_millis(200))
}

/// Not a test of its own: the process a test of this module runs and kills.
/// It handles task `t`'s first event and stops at the point it is given.
#[tokio::test]
#[ignore = "the child process of the processor's process-death tests, which run it"]
async fn child_processor() {
    let (Ok(url), Ok(at)) = (std::env::var(ENV_URL), std::env::var(ENV_AT)) else {
        return;
    };
    let at = POINTS
        .into_iter()
        .find(|p| format!("{p:?}") == at)
        .unwrap_or_else(|| panic!("no kill point {at}"));
    let (tasks, configs, outbox) = open(&url).await;
    let reached = Arc::new(Notify::new());
    let tasks: Arc<dyn TaskStore> = Arc::new(DiesTasks {
        inner: tasks,
        at,
        reached: Arc::clone(&reached),
    });
    let outbox: Arc<dyn PushOutbox> = Arc::new(DiesOutbox {
        inner: outbox,
        at,
        reached: Arc::clone(&reached),
    });
    let sink = Arc::new(Sink {
        print: true,
        ..Sink::default()
    });
    let limits = limits();
    let lanes = lanes_over(&tasks, &configs, outbox, &sink, &limits);
    tokio::spawn(async move {
        reached.notified().await;
        println!("{REACHED}");
        std::io::Write::flush(&mut std::io::stdout()).unwrap();
    });
    spawn_processor(&tasks, &lanes, &limits, status(1, TaskState::Working))
        .await
        .unwrap();
    assert_eq!(
        at,
        Point::Sent,
        "the event was handled instead of stopping at the kill point"
    );
    // The worker sends and stops at `complete`; the parent kills the process.
    std::future::pending::<()>().await;
}

/// Runs [`child_processor`] over `url`, waits for it to reach `at`, kills it
/// with `SIGKILL`, and answers the delivery ids it sent.
fn kill_at(url: &str, at: Point) -> Vec<String> {
    let name = format!(
        "{}::child_processor",
        module_path!()
            .split_once("::")
            .map_or(module_path!(), |(_, path)| path)
    );
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([name.as_str(), "--exact", "--include-ignored", "--nocapture"])
        .env(ENV_URL, url)
        .env(ENV_AT, format!("{at:?}"))
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::inherit())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut sent = Vec::new();
        for line in std::io::BufReader::new(stdout)
            .lines()
            .map_while(Result::ok)
        {
            if let Some(id) = line.strip_prefix(SENT) {
                sent.push(id.to_owned());
            } else if line == REACHED {
                let _ = tx.send(Some(sent));
                return;
            }
        }
        let _ = tx.send(None);
    });
    let reached = rx.recv_timeout(Duration::from_secs(40));
    // Killed whatever it said, so that it is not left running.
    child.kill().unwrap();
    let status = child.wait().unwrap();
    let sent = reached
        .ok()
        .flatten()
        .unwrap_or_else(|| panic!("{at:?}: the child never reached the kill point"));
    assert_eq!(
        std::os::unix::process::ExitStatusExt::signal(&status),
        Some(9),
        "{at:?}: killed by SIGKILL, not {status:?}"
    );
    sent
}

/// The sequence numbers task `t`'s log holds.
async fn logged(tasks: &Arc<dyn TaskStore>) -> Vec<u64> {
    let events = tasks
        .event_log()
        .expect("event log")
        .read_events(&TaskId::new("t"), 0, 100)
        .await
        .unwrap();
    events.iter().map(|e| e.seq).collect()
}

/// Checks what the killed process left at `at`: the task's position (the
/// commit point), its log and what it sent. Answers whether the event was
/// stored and whether it was logged.
async fn left_by(at: Point, tasks: &Arc<dyn TaskStore>, dead_sent: &[String]) -> (bool, bool) {
    let stored = matches!(at, Point::Stored | Point::Armed | Point::Sent);
    let position = tasks
        .get_with_position(&TaskId::new("t"))
        .await
        .unwrap()
        .unwrap()
        .1;
    assert_eq!(
        position.is_some_and(|p| p >= 1),
        stored,
        "{at:?}: {position:?}"
    );
    let logged_first = at != Point::Reserved;
    assert_eq!(
        logged(tasks).await,
        if logged_first { vec![1] } else { vec![] },
        "{at:?}"
    );
    assert_eq!(dead_sent.len(), usize::from(at == Point::Sent), "{at:?}");
    (stored, logged_first)
}

/// Kills the child at `at` over `url`, recovers in this process, runs the
/// turn on to its ending, and compares.
async fn killed_at(at: Point, url: &str) {
    // One deadline for the whole call, not one per wait.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(40);
    let (tasks, configs, outbox) = open(url).await;
    configs
        .set(TaskPushNotificationConfig::new("t", "https://example.com/hook").with_id("cfg"))
        .await
        .unwrap();
    tasks.save(&task(TaskState::Working)).await.unwrap();

    let child_url = url.to_owned();
    let dead_sent = tokio::task::spawn_blocking(move || kill_at(&child_url, at))
        .await
        .unwrap();
    let (stored, logged_first) = left_by(at, &tasks, &dead_sent).await;

    // The survivor: the reaper's settling, then the turn's ending.
    let sink = Arc::new(Sink::default());
    let limits = limits();
    let lanes = lanes_over(&tasks, &configs, Arc::clone(&outbox), &sink, &limits);
    lanes.settle_task(&TaskId::new("t")).await;
    let ending = spawn_processor(&tasks, &lanes, &limits, status(2, TaskState::Completed));
    tokio::time::timeout_at(deadline, ending)
        .await
        .unwrap_or_else(|_| panic!("{at:?}: the ending was never stored"))
        .unwrap();

    let expected: Vec<_> = if stored {
        vec![Some(TaskState::Working), Some(TaskState::Completed)]
    } else {
        vec![Some(TaskState::Completed)]
    };
    let sent = delivered(&outbox, &sink, &expected, at, deadline).await;
    assert_eq!(stored_state(&tasks).await, TaskState::Completed, "{at:?}");
    let mut want_log = if logged_first { vec![1] } else { vec![] };
    want_log.push(2);
    assert_eq!(logged(&tasks).await, want_log, "{at:?}");
    if let [dead] = dead_sent.as_slice() {
        assert_eq!(
            sent[0].1.as_deref(),
            Some(dead.as_str()),
            "{at:?}: one id for the retry"
        );
    }
}

/// Waits until the webhook has every event in `expected` and the outbox owes
/// nothing; then checks the order, one id per event, distinct between events,
/// and that nothing more comes. Answers each event's (state, id).
async fn delivered(
    outbox: &Arc<dyn PushOutbox>,
    sink: &Sink,
    expected: &[Option<TaskState>],
    at: Point,
    deadline: tokio::time::Instant,
) -> Vec<(Option<TaskState>, Option<String>)> {
    let logical = || {
        let mut seen: Vec<(Option<TaskState>, Option<String>)> = Vec::new();
        for (state, id) in sink.sent.lock().unwrap().iter() {
            if let Some(same) = seen.iter().find(|(s, _)| s == state) {
                assert_eq!(&same.1, id, "{at:?}: an event sent again under another id");
            } else {
                seen.push((*state, id.clone()));
            }
        }
        seen
    };
    tokio::time::timeout_at(deadline, async {
        loop {
            let held = outbox.held_for_task("", None, "t").await.unwrap();
            if logical().len() >= expected.len()
                && outbox.pending().await.unwrap() == 0
                && held.is_empty()
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{at:?}: owed deliveries never made: {:?}", logical()));
    tokio::time::sleep(Duration::from_millis(500)).await;
    let seen = logical();
    let states: Vec<_> = seen.iter().map(|(s, _)| *s).collect();
    assert_eq!(
        states, expected,
        "{at:?}: the stored events, in order, and no others"
    );
    let ids: std::collections::BTreeSet<_> = seen.iter().map(|(_, id)| id.clone()).collect();
    assert_eq!(
        ids.len(),
        seen.len(),
        "{at:?}: distinct events under distinct ids"
    );
    assert!(
        ids.iter().all(Option::is_some),
        "{at:?}: every delivery from the outbox"
    );
    seen
}

#[tokio::test]
async fn sqlite_a_processor_killed_at_each_boundary_is_recovered_by_another_process() {
    for at in POINTS {
        let path = std::env::temp_dir().join(format!("a2a-x45-{}.db", uuid::Uuid::new_v4()));
        killed_at(at, &format!("sqlite:{}?mode=rwc", path.display())).await;
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
        }
    }
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_a_processor_killed_at_each_boundary_is_recovered_by_another_process() {
    let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
    let admin = sqlx::PgPool::connect(&url).await.unwrap();
    for at in POINTS {
        let schema = format!("a2a_x45_{}", uuid::Uuid::new_v4().simple());
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
            .execute(&admin)
            .await
            .unwrap();
        let sep = if url.contains('?') { '&' } else { '?' };
        killed_at(
            at,
            &format!("{url}{sep}options=-c%20search_path%3D{schema}"),
        )
        .await;
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
            .execute(&admin)
            .await
            .unwrap();
    }
}
