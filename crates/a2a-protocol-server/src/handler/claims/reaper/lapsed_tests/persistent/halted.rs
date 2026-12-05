// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The halted pass (X2-7) over the real persistent stores together: two
//! replicas reading one halt, a hook longer than the claim's first time to
//! live, one hook and one ending; and a parked task in a caller's partition
//! of a tenant-aware store, reached by a halt of its tenant's job.

use std::sync::RwLock;

use super::super::super::HaltedPass;
use super::*;
use crate::handler::halt::{HaltScope, Halts};
#[cfg(feature = "sqlite")]
use crate::store::tenant::CALLER_SEPARATOR;
use crate::store::tenant::TenantContext;

fn halted(scope: &HaltScope) -> Arc<RwLock<Halts>> {
    let halts = Arc::new(RwLock::new(Halts::default()));
    halts.write().unwrap().set(scope, "on-call".to_owned());
    halts
}

async fn parked_in_job(tasks: &Arc<dyn TaskStore>, partition: &str, id: &str, job: &str) {
    let task = Task::new(
        TaskId::new(id),
        ContextId::new(job),
        TaskStatus::new(TaskState::InputRequired),
    );
    TenantContext::scope_partition(partition, "", async { tasks.save(&task).await.unwrap() }).await;
}

async fn one_hook_across_two_replicas(tasks: Arc<dyn TaskStore>, leases: Arc<dyn LeaseStore>) {
    let id = format!("parked-{}", uuid::Uuid::new_v4());
    let job = format!("job-{}", uuid::Uuid::new_v4());
    let halts = halted(&HaltScope::root("", &job));
    let slow_hook = Arc::new(Executor::new(Hook::Sleeps(CLAIM * 3 / 2)));
    let returns = Arc::new(Executor::new(Hook::Returns));
    let (mut first, _a) = replica(&tasks, Arc::clone(&leases), &slow_hook);
    let (mut second, _b) = replica(&tasks, Arc::clone(&leases), &returns);
    first.halted = HaltedPass::new(Arc::clone(&halts));
    second.halted = HaltedPass::new(halts);
    parked_in_job(&tasks, "", &id, &job).await;

    let first = Arc::new(first);
    let looking = tokio::spawn({
        let first = Arc::clone(&first);
        async move { first.look_halted().await }
    });
    slow_hook.started.notified().await;
    tokio::time::sleep(CLAIM).await;
    second.look_halted().await.unwrap();
    assert_eq!(
        returns.cancels.load(Ordering::SeqCst),
        0,
        "the second ran no hook"
    );
    looking.await.unwrap().unwrap();
    assert_eq!(slow_hook.cancels.load(Ordering::SeqCst), 1);
    assert_eq!(
        state_and_endings(&tasks, &id).await,
        (TaskState::Canceled, 1)
    );
}

#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_a_halted_parked_task_has_one_hook_across_two_replicas() {
    let (tasks, leases, path) = super::sqlite::stores().await;
    one_hook_across_two_replicas(tasks, leases).await;
    super::sqlite::remove(&path);
}

#[cfg(feature = "postgres")]
#[tokio::test]
#[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
async fn postgres_a_halted_parked_task_has_one_hook_across_two_replicas() {
    let (tasks, leases, schema) = super::postgres::stores().await;
    one_hook_across_two_replicas(tasks, leases).await;
    super::postgres::drop_schema(&schema).await;
}

/// A tenant-aware SQLite store: the task is kept in the partition of tenant
/// `acme` and caller `alice`; a halt of `acme`'s job reaches it, read and
/// written in that partition, and leaves the same job id in another tenant.
#[cfg(feature = "sqlite")]
#[tokio::test]
async fn sqlite_a_halt_reaches_a_parked_task_in_a_callers_partition() {
    let path = std::env::temp_dir().join(format!("a2a-halted-{}.db", uuid::Uuid::new_v4()));
    let url = format!("sqlite://{}?mode=rwc", path.display());
    let tasks: Arc<dyn TaskStore> = Arc::new(
        crate::store::TenantAwareSqliteTaskStore::new(&url)
            .await
            .unwrap(),
    );
    let leases: Arc<dyn LeaseStore> =
        Arc::new(crate::store::SqliteLeaseStore::new(&url).await.unwrap());
    let mine = format!("acme{CALLER_SEPARATOR}alice");
    let theirs = format!("zeta{CALLER_SEPARATOR}bob");
    parked_in_job(&tasks, &mine, "t", "job-a").await;
    parked_in_job(&tasks, &theirs, "t", "job-a").await;
    let returns = Arc::new(Executor::new(Hook::Returns));
    let (mut reaper, _claims) = replica(&tasks, leases, &returns);
    reaper.halted = HaltedPass::new(halted(&HaltScope::root("acme", "job-a")));
    reaper.look_halted().await.unwrap();
    let state_in = |partition: String| {
        let tasks = Arc::clone(&tasks);
        async move {
            TenantContext::scope_partition(&partition, "", async {
                tasks
                    .get(&TaskId::new("t"))
                    .await
                    .unwrap()
                    .unwrap()
                    .status
                    .state
            })
            .await
        }
    };
    assert_eq!(state_in(mine).await, TaskState::Canceled);
    assert_eq!(state_in(theirs).await, TaskState::InputRequired);
    assert_eq!(returns.cancels.load(Ordering::SeqCst), 1);
    super::sqlite::remove(&path);
}
