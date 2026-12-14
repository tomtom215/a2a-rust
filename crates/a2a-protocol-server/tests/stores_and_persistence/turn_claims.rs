// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

#[path = "../support/turn_claims/mod.rs"]
mod shared;
#[allow(unused_imports)]
use shared::*;

// ── SQLite ──────────────────────────────────────────────────────────────────

#[cfg(feature = "sqlite")]
mod sqlite {
    use super::*;
    use a2a_protocol_server::store::SqliteTaskStore;

    /// A database file, removed with its WAL siblings when dropped.
    struct TempDb(std::path::PathBuf);

    impl TempDb {
        fn new(tag: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "a2a-turn-claims-{tag}-{}-{}.db",
                std::process::id(),
                uuid::Uuid::new_v4()
            ));
            Self(path)
        }
        pub(crate) fn url(&self) -> String {
            format!("sqlite://{}", self.0.display())
        }
    }

    impl Drop for TempDb {
        fn drop(&mut self) {
            for suffix in ["", "-wal", "-shm"] {
                let _ = std::fs::remove_file(format!("{}{suffix}", self.0.display()));
            }
        }
    }

    impl Db for TempDb {
        async fn store(&self) -> Arc<dyn TaskStore> {
            Arc::new(SqliteTaskStore::new(&self.url()).await.expect("store"))
        }
        async fn drop_claims(&self, task: &str) {
            let pool = sqlx::SqlitePool::connect(&self.url()).await.expect("pool");
            sqlx::query("DELETE FROM a2a_task_claims WHERE task_id = ?1")
                .bind(task)
                .execute(&pool)
                .await
                .expect("delete");
            pool.close().await;
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn sqlite_a_retry_while_its_send_waits_on_another_replica_is_not_replayed() {
        a_retry_while_its_send_waits_on_another_replica_is_not_replayed(&TempDb::new("retry"))
            .await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn sqlite_a_retry_while_its_send_runs_on_another_replica_is_replayed() {
        a_retry_while_its_send_runs_on_another_replica_is_replayed(&TempDb::new("retry_runs"))
            .await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn sqlite_a_cancel_taken_as_its_replica_shuts_down_still_logs_the_end_and_frees_the_task()
    {
        a_cancel_taken_as_its_replica_shuts_down_still_logs_the_end_and_frees_the_task(
            &TempDb::new("cancel-down"),
        )
        .await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn sqlite_a_cancel_taken_on_another_replica_logs_the_end() {
        a_cancel_taken_on_another_replica_logs_the_end(&TempDb::new("cancel-up")).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn sqlite_a_replica_shut_down_releases_its_claims_at_once() {
        a_replica_shut_down_releases_its_claims_at_once(&TempDb::new("shutdown")).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn sqlite_a_renewal_extends_only_the_tokens_it_names() {
        a_renewal_extends_only_the_tokens_it_names(&TempDb::new("renew")).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn sqlite_a_send_to_a_task_another_replica_runs_is_refused() {
        a_send_to_a_task_another_replica_runs_is_refused(&TempDb::new("refused")).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn sqlite_a_continuation_on_another_replica_keeps_what_the_last_turn_stored() {
        a_continuation_on_another_replica_keeps_what_the_last_turn_stored(&TempDb::new("kept"))
            .await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn sqlite_a_webhook_answers_each_turn_in_order() {
        a_webhook_answers_each_turn_in_order(&TempDb::new("order")).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn sqlite_a_hung_webhook_does_not_hold_events_out_of_the_store() {
        a_hung_webhook_does_not_hold_events_out_of_the_store(&TempDb::new("hung-store")).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn sqlite_a_hung_webhook_does_not_hold_the_turn_against_another_replica() {
        a_hung_webhook_does_not_hold_the_turn_against_another_replica(&TempDb::new("hung")).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn sqlite_a_cancel_on_one_replica_stops_the_executor_on_the_other() {
        a_cancel_on_one_replica_stops_the_executor_on_the_other(&TempDb::new("cancel")).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn sqlite_a_dead_replicas_claim_is_taken_over_once_it_expires() {
        a_dead_replicas_claim_is_taken_over_once_it_expires(&TempDb::new("dead")).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn sqlite_a_turns_terminal_event_is_logged_before_its_claim_is_released() {
        a_turns_terminal_event_is_logged_before_its_claim_is_released(&TempDb::new("logged")).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn sqlite_a_replica_whose_claim_was_taken_over_writes_nothing_more() {
        a_replica_whose_claim_was_taken_over_writes_nothing_more(&TempDb::new("fence")).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn sqlite_a_steering_message_reaches_the_executor_on_the_replica_that_holds_the_claim() {
        a_steering_message_reaches_the_executor_on_the_replica_that_holds_the_claim(
            &TempDb::new("steer"),
            Duration::from_millis(100),
            Duration::from_secs(10),
            a2a_protocol_server::SteeringConfig::new(),
        )
        .await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn sqlite_with_the_claim_gone_a_steering_message_is_refused_not_lost() {
        with_the_claim_gone_a_steering_message_is_refused_not_lost(&TempDb::new("steer-gone"))
            .await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn sqlite_messages_to_the_other_replica_arrive_in_the_order_sent() {
        messages_to_the_other_replica_arrive_in_the_order_sent(&TempDb::new("steer-order")).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn sqlite_a_blocking_send_whose_claim_was_taken_over_stops_its_executor() {
        a_blocking_send_whose_claim_was_taken_over_stops_its_executor(&TempDb::new(
            "fence-blocking",
        ))
        .await;
    }
}
