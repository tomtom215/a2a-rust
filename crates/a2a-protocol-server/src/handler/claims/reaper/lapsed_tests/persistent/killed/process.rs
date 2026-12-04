// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The kill points of `killed.rs` with the replica's process killed (X2-26).
//!
//! The test binary runs itself again, as a child process, to run one test of
//! this module, [`child_replica`]: a replica over the same database that
//! passes over the parked task, announces on its standard output when it
//! reaches the kill point, and stops there. The parent kills it with
//! `SIGKILL`, so what the dead replica leaves is what a process killed by the
//! kernel leaves: connections dropped mid-session, a claim neither renewed
//! nor released, a lease expired at the commit point, and at the last point
//! an outbox row recorded and never claimed. A replica in the parent then
//! finishes the ending, and the webhook and the audit chain are checked as
//! for the simulated death (`outbox.rs`).
//!
//! The child's outbox worker claims nothing, as in `outbox.rs`: a process
//! killed between claiming a row and completing it leaves the row to the
//! outbox's lease, which the outbox's own tests cover; here every delivery
//! is the survivor's. Unix only: `Child::kill` is `SIGKILL` there.

use std::io::BufRead as _;

use super::outbox::{
    ClaimsNothing, Sink, Stores, delivered_once, lanes, open, subscribe, wire_push,
};
use super::*;

/// What the child prints when it reaches the kill point.
const REACHED: &str = "a2a-killed-replica: reached the kill point";
/// The child's database URL, task and kill point; unset, [`child_replica`]
/// returns at once.
const ENV_URL: &str = "A2A_KILLED_REPLICA_URL";
const ENV_TASK: &str = "A2A_KILLED_REPLICA_TASK";
const ENV_AT: &str = "A2A_KILLED_REPLICA_AT";

fn point(name: &str) -> Point {
    POINTS
        .into_iter()
        .find(|at| format!("{at:?}") == name)
        .unwrap_or_else(|| panic!("no kill point {name}"))
}

/// Not a test of its own: the replica a test of this module runs in a child
/// process and kills. Without the variables it is given, it does nothing.
#[tokio::test]
#[ignore = "the child process of the process-death tests, which run it"]
async fn child_replica() {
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
    let hook = Arc::new(Executor::new(Hook::Returns));
    let (mut doomed, _claims) = replica(&stores.tasks, Arc::clone(&stores.leases), &hook);
    doomed.task_store = Arc::clone(&dies) as Arc<dyn TaskStore>;
    let sink = Arc::new(Sink::default());
    let dead_lanes = lanes(
        &stores.configs,
        &sink,
        Arc::new(ClaimsNothing(
            Arc::clone(&stores.outbox),
            super::outbox::Refuse::Nothing,
            Arc::default(),
        )),
        &stores.tasks,
    );
    wire_push(&mut doomed, &stores, &dead_lanes, &sink);
    tokio::spawn({
        let dies = Arc::clone(&dies);
        async move {
            dies.reached.notified().await;
            println!("{REACHED}");
            std::io::Write::flush(&mut std::io::stdout()).unwrap();
        }
    });
    // At a kill point the pass never returns; the parent kills the process.
    let _ = doomed.look_parked().await;
    panic!("{at:?}: the pass for {id} returned instead of stopping at the kill point");
}

/// Runs [`child_replica`] over `url` for task `id`, waits for it to reach
/// `at`, and kills it.
fn kill_a_replica_at(url: &str, id: &str, at: Point) {
    let name = format!(
        "{}::child_replica",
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
    // Killed whatever it said: a child that did not reach the point fails the
    // test below, and is not left running.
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

/// Parks a task, kills a replica's process at `at` inside its ending, and has
/// a replica of this process finish it.
async fn a_killed_process_at(at: Point, url: &str, stores: &Stores) {
    let id = format!("parked-{}", uuid::Uuid::new_v4());
    subscribe(&stores.configs, &id).await;
    parked_and_lapsed(&stores.tasks, &stores.leases, &id).await;

    let (url, child_id) = (url.to_owned(), id.clone());
    tokio::task::spawn_blocking(move || kill_a_replica_at(&url, &child_id, at))
        .await
        .unwrap();
    assert!(
        !stores.leases.renew("", &id, now_unix_ms()).await.unwrap(),
        "{at:?}: expired at the commit point, no renewal revives it"
    );

    let sink = Arc::new(Sink::default());
    let live_lanes = lanes(
        &stores.configs,
        &sink,
        Arc::clone(&stores.outbox),
        &stores.tasks,
    );
    let returns = Arc::new(Executor::new(Hook::Returns));
    let (mut survivor, _claims) = replica(&stores.tasks, Arc::clone(&stores.leases), &returns);
    wire_push(&mut survivor, stores, &live_lanes, &sink);
    finished_by(&survivor, &stores.tasks, &id, at).await;
    assert_eq!(
        returns.cancels.load(Ordering::SeqCst),
        usize::from(at == Point::BeforeTerminal),
        "{at:?}: the survivor's hooks"
    );
    delivered_once(stores, &sink, &id, at).await;
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_a_replica_whose_process_is_killed_has_its_ending_finished_once() {
    for at in POINTS {
        let (url, path) = super::outbox::sqlite_database();
        a_killed_process_at(at, &url, &open(&url).await).await;
        super::super::sqlite::remove(&path);
    }
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_a_replica_whose_process_is_killed_has_its_ending_finished_once() {
    for at in POINTS {
        let (url, schema) = super::outbox::postgres_database().await;
        a_killed_process_at(at, &url, &open(&url).await).await;
        super::super::postgres::drop_schema(&schema).await;
    }
}
