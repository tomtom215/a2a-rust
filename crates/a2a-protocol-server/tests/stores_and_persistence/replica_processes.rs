// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

#[path = "../support/replica_processes.rs"]
mod shared;
use shared::{CHILD, open_store, replicas_share_one_task_at_a_time, run_replica_child};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn serve_as_a_replica_process() {
    run_replica_child().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sqlite_replica_processes_share_one_task_at_a_time() {
    if std::env::var_os(CHILD).is_some() {
        return;
    }
    let path = std::env::temp_dir().join(format!(
        "a2a-replica-processes-{}-{}.db",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    let url = format!("sqlite://{}", path.display());
    // Created once here, so the replicas do not race to create the schema.
    drop(open_store(&url).await);
    replicas_share_one_task_at_a_time(&url, "replica_processes::serve_as_a_replica_process", false)
        .await;
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
    }
}
