// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! `TaskStore::parked_tasks` on every store this crate ships: only parked
//! tasks, every partition, `(partition, id)` order, paged by its cursor.

use crate::store::TaskRepository as _;
use std::future::Future;
use std::pin::Pin;

use a2a_protocol_types::error::A2aResult;

use a2a_protocol_types::task::{ContextId, Task, TaskId, TaskState, TaskStatus};

use super::ParkedTask;
use crate::store::tenant::TenantContext;
use crate::store::{InMemoryTaskStore, TaskStore};

type Fut<'a, T> = Pin<Box<dyn Future<Output = A2aResult<T>> + Send + 'a>>;

async fn put(store: &dyn TaskStore, partition: &str, id: &str, state: TaskState) {
    let task = Task::new(TaskId::new(id), ContextId::new("c"), TaskStatus::new(state));
    TenantContext::scope_partition(partition, "", async { store.save(&task).await.unwrap() }).await;
}

fn parked(partition: &str, id: &str) -> ParkedTask {
    ParkedTask {
        partition: partition.to_owned(),
        task_id: id.to_owned(),
    }
}

/// Every page of `store`'s parked tasks, `limit` at a time.
async fn all(store: &dyn TaskStore, limit: usize) -> Vec<ParkedTask> {
    let mut seen = Vec::new();
    let mut after: Option<ParkedTask> = None;
    loop {
        let page = store
            .parked_tasks(after.as_ref(), limit)
            .await
            .unwrap()
            .expect("the store lists its parked tasks");
        assert!(page.len() <= limit, "{page:?}");
        let Some(last) = page.last().cloned() else {
            return seen;
        };
        seen.extend(page);
        after = Some(last);
    }
}

/// `partitions` holds the partitions the store keeps (`[""]` for one that
/// keeps none).
async fn contract(store: &dyn TaskStore, partitions: &[&str]) {
    // A store that lists them says so: `Profile::Production` reads this.
    assert!(store.lists_parked_tasks());
    let mut expected = Vec::new();
    for partition in partitions {
        put(store, partition, "b-asks", TaskState::InputRequired).await;
        put(store, partition, "a-auth", TaskState::AuthRequired).await;
        put(store, partition, "c-working", TaskState::Working).await;
        put(store, partition, "d-done", TaskState::Completed).await;
        put(store, partition, "e-submitted", TaskState::Submitted).await;
        expected.push(parked(partition, "a-auth"));
        expected.push(parked(partition, "b-asks"));
    }
    expected.sort();
    for limit in [1, 2, 3, 100] {
        assert_eq!(all(store, limit).await, expected, "limit {limit}");
    }
    let after_last = expected.last().unwrap();
    assert_eq!(
        store.parked_tasks(Some(after_last), 10).await.unwrap(),
        Some(Vec::new())
    );
}

#[tokio::test]
async fn in_memory() {
    contract(&InMemoryTaskStore::new(), &[""]).await;
}

#[tokio::test]
async fn tenant_aware_in_memory() {
    contract(
        &InMemoryTaskStore::new(),
        &["", "acme", "acme\u{1f}alice", "zeta"],
    )
    .await;
}

/// A store keeping the default cannot say.
#[tokio::test]
async fn the_default_cannot_list_them() {
    struct Plain;
    impl crate::store::TaskRepository for Plain {
        fn save<'a>(&'a self, _: &'a Task) -> Fut<'a, ()> {
            Box::pin(async { Ok(()) })
        }
        fn get<'a>(&'a self, _: &'a TaskId) -> Fut<'a, Option<Task>> {
            Box::pin(async { Ok(None) })
        }
        fn list<'a>(
            &'a self,
            _: &'a a2a_protocol_types::params::ListTasksParams,
        ) -> Fut<'a, a2a_protocol_types::responses::TaskListResponse> {
            Box::pin(async { Ok(a2a_protocol_types::responses::TaskListResponse::new(vec![])) })
        }
        fn insert_if_absent<'a>(&'a self, _: &'a Task) -> Fut<'a, bool> {
            Box::pin(async { Ok(true) })
        }
        fn delete<'a>(&'a self, _: &'a TaskId) -> Fut<'a, ()> {
            Box::pin(async { Ok(()) })
        }
    }

    impl crate::store::TaskStore for Plain {}
    assert_eq!(Plain.parked_tasks(None, 10).await.unwrap(), None);
    assert!(!Plain.lists_parked_tasks(), "and says it cannot");
}

#[cfg(feature = "sqlite")]
mod sqlite {
    use super::*;

    fn url(tag: &str) -> String {
        format!(
            "sqlite:file:a2a-parked-{tag}-{}?mode=memory&cache=shared",
            uuid::Uuid::new_v4()
        )
    }

    #[tokio::test]
    async fn sqlite() {
        let store = crate::store::SqliteTaskStore::new(&url("plain"))
            .await
            .unwrap();
        contract(&store, &[""]).await;
    }

    #[tokio::test]
    async fn tenant_aware_sqlite() {
        let store = crate::store::SqliteTaskStore::new(&url("tenant"))
            .await
            .unwrap();
        contract(&store, &["", "acme", "acme\u{1f}alice", "zeta"]).await;
    }
}

#[cfg(feature = "postgres")]
mod postgres {
    use std::sync::Arc;

    use super::*;

    async fn scoped() -> (String, String) {
        let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
        let admin = sqlx::PgPool::connect(&url).await.unwrap();
        let schema = format!("a2a_parked_{}", uuid::Uuid::new_v4().simple());
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
            .execute(&admin)
            .await
            .unwrap();
        let sep = if url.contains('?') { '&' } else { '?' };
        (
            format!("{url}{sep}options=-c%20search_path%3D{schema}"),
            schema,
        )
    }

    async fn drop_schema(schema: &str) {
        let url = std::env::var("A2A_TEST_POSTGRES_URL").expect("A2A_TEST_POSTGRES_URL");
        let admin = sqlx::PgPool::connect(&url).await.unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
            .execute(&admin)
            .await
            .unwrap();
    }

    #[tokio::test]
    #[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
    async fn postgres() {
        let (url, schema) = scoped().await;
        let store = Arc::new(crate::store::PostgresTaskStore::new(&url).await.unwrap());
        contract(&*store, &[""]).await;
        drop_schema(&schema).await;
    }

    #[tokio::test]
    #[ignore = "needs PostgreSQL at A2A_TEST_POSTGRES_URL"]
    async fn tenant_aware_postgres() {
        let (url, schema) = scoped().await;
        let store = crate::store::PostgresTaskStore::new(&url).await.unwrap();
        contract(&store, &["", "acme", "acme\u{1f}alice", "zeta"]).await;
        drop_schema(&schema).await;
    }
}
