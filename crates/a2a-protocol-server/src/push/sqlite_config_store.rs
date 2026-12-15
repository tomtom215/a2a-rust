// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Unified partition-isolated `SQLite`-backed [`PushConfigStore`] implementation.
//!
//! Uses a `tenant_id` column (defaulting to `""` for single-tenant deployments)
//! scoped via [`TenantContext`]. Requires the `sqlite` feature flag.

mod caller_keys;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use a2a_protocol_types::error::{A2aError, A2aResult};
use a2a_protocol_types::push::TaskPushNotificationConfig;
use sqlx::sqlite::SqlitePool;

use super::cipher::{AeadCipher, Sealing};
use super::config_store::PushConfigStore;
use crate::sqlite_pool::sqlite_pool;
use crate::store::tenant::TenantContext;

/// `SQLite`-backed [`PushConfigStore`] with native tenant and caller isolation.
///
/// Operations scope automatically to [`TenantContext::partition`] (`""` in
/// single-tenant deployments). With [`with_cipher`](Self::with_cipher), each
/// config is authenticated-encrypted at rest with an [`AeadCipher`].
///
/// # Schema
///
/// ```sql
/// CREATE TABLE IF NOT EXISTS tenant_push_configs (
///     tenant_id TEXT NOT NULL DEFAULT '',
///     task_id   TEXT NOT NULL,
///     id        TEXT NOT NULL,
///     data      TEXT NOT NULL,
///     PRIMARY KEY (tenant_id, task_id, id)
/// );
/// ```
#[derive(Debug, Clone)]
pub struct SqlitePushConfigStore {
    pool: SqlitePool,
    sealing: Sealing,
}

fn to_a2a_error(e: &sqlx::Error) -> A2aError {
    crate::sql_error::sql_error(crate::sql_error::Db::Sqlite, "sqlite error", e)
}

impl SqlitePushConfigStore {
    /// Opens (or creates) a `SQLite` database and initializes the schema.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be opened or schema setup fails.
    pub async fn new(url: &str) -> Result<Self, sqlx::Error> {
        let pool = sqlite_pool(url).await?;
        Self::from_pool(pool).await
    }

    /// Seals each config this store writes with `cipher`, and opens each one
    /// it reads (spec §13.2); see [`AeadCipher`].
    #[must_use]
    pub fn with_cipher(mut self, cipher: Arc<dyn AeadCipher>) -> Self {
        self.sealing = self.sealing.with_cipher(cipher);
        self
    }

    /// With a cipher, also reads configs stored unsealed before
    /// [`with_cipher`](Self::with_cipher) was enabled; each is sealed on its
    /// next write.
    #[must_use]
    pub fn accept_unsealed_rows(mut self) -> Self {
        self.sealing = self.sealing.accepting_unsealed();
        self
    }

    /// Creates a store from an existing connection pool.
    ///
    /// If a legacy single-tenant `push_configs` table exists in the database,
    /// its rows are copied losslessly into `tenant_push_configs` under the
    /// default partition `""`.
    ///
    /// # Errors
    ///
    /// Returns an error if schema initialization fails.
    pub async fn from_pool(pool: SqlitePool) -> Result<Self, sqlx::Error> {
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS tenant_push_configs (
                tenant_id TEXT NOT NULL DEFAULT '',
                task_id   TEXT NOT NULL,
                id        TEXT NOT NULL,
                data      TEXT NOT NULL,
                PRIMARY KEY (tenant_id, task_id, id)
            )",
        )
        .execute(&pool)
        .await?;
        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_tenant_push_configs_caller
             ON tenant_push_configs (substr(tenant_id, instr(tenant_id, char(31)) + 1), tenant_id, task_id, id)
             WHERE instr(tenant_id, char(31)) > 0",
        )
        .execute(&pool)
        .await?;

        let legacy_exists: Option<(i64,)> = sqlx::query_as(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'push_configs'",
        )
        .fetch_optional(&pool)
        .await?;
        if legacy_exists.is_some() {
            sqlx::query(
                "INSERT OR IGNORE INTO tenant_push_configs (tenant_id, task_id, id, data)
                 SELECT '', task_id, id, data FROM push_configs",
            )
            .execute(&pool)
            .await?;
        }

        Ok(Self {
            pool,
            sealing: Sealing::default(),
        })
    }
}

#[allow(clippy::manual_async_fn)]
impl PushConfigStore for SqlitePushConfigStore {
    fn durability(&self) -> crate::store::Durability {
        if self.is_process_local() {
            crate::store::Durability::Volatile
        } else {
            crate::store::Durability::Persistent
        }
    }

    fn is_process_local(&self) -> bool {
        crate::sqlite_pool::is_in_memory(&self.pool)
    }

    fn isolates_tenants(&self) -> bool {
        true
    }

    fn seals_content(&self) -> bool {
        self.sealing.is_sealed()
    }

    fn set<'a>(
        &'a self,
        mut config: TaskPushNotificationConfig,
    ) -> Pin<Box<dyn Future<Output = A2aResult<TaskPushNotificationConfig>> + Send + 'a>> {
        Box::pin(async move {
            let tenant = TenantContext::partition();
            let Some(task_id) = config.task_id.clone() else {
                return Err(A2aError::invalid_params(
                    "taskId is required to store a push notification config",
                ));
            };
            let id = config
                .id
                .clone()
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            config.id = Some(id.clone());

            let data = self
                .sealing
                .encode_text(&config, &Sealing::context(&tenant, &task_id, &id))
                .await?;

            sqlx::query(
                "INSERT INTO tenant_push_configs (tenant_id, task_id, id, data)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(tenant_id, task_id, id) DO UPDATE SET data = excluded.data",
            )
            .bind(&tenant)
            .bind(&task_id)
            .bind(&id)
            .bind(&data)
            .execute(&self.pool)
            .await
            .map_err(|e| to_a2a_error(&e))?;

            Ok(config)
        })
    }

    fn get<'a>(
        &'a self,
        task_id: &'a str,
        id: &'a str,
    ) -> Pin<Box<dyn Future<Output = A2aResult<Option<TaskPushNotificationConfig>>> + Send + 'a>>
    {
        Box::pin(async move {
            let tenant = TenantContext::partition();
            let row: Option<(String,)> = sqlx::query_as(
                "SELECT data FROM tenant_push_configs WHERE tenant_id = ?1 AND task_id = ?2 AND id = ?3",
            )
            .bind(&tenant)
            .bind(task_id)
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| to_a2a_error(&e))?;

            match row {
                Some((data,)) => Ok(Some(
                    self.sealing
                        .decode_text(&data, &Sealing::context(&tenant, task_id, id))
                        .await?,
                )),
                None => Ok(None),
            }
        })
    }

    fn list<'a>(
        &'a self,
        task_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = A2aResult<Vec<TaskPushNotificationConfig>>> + Send + 'a>> {
        Box::pin(async move {
            let tenant = TenantContext::partition();
            let rows: Vec<(String, String)> = sqlx::query_as(
                "SELECT id, data FROM tenant_push_configs WHERE tenant_id = ?1 AND task_id = ?2",
            )
            .bind(&tenant)
            .bind(task_id)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| to_a2a_error(&e))?;

            let mut configs = Vec::with_capacity(rows.len());
            for (id, data) in rows {
                configs.push(
                    self.sealing
                        .decode_text(&data, &Sealing::context(&tenant, task_id, &id))
                        .await?,
                );
            }
            Ok(configs)
        })
    }

    fn delete<'a>(
        &'a self,
        task_id: &'a str,
        id: &'a str,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async move {
            let tenant = TenantContext::partition();
            sqlx::query(
                "DELETE FROM tenant_push_configs WHERE tenant_id = ?1 AND task_id = ?2 AND id = ?3",
            )
            .bind(&tenant)
            .bind(task_id)
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(|e| to_a2a_error(&e))?;
            Ok(())
        })
    }

    fn count(&self) -> Pin<Box<dyn Future<Output = A2aResult<Option<usize>>> + Send + '_>> {
        Box::pin(async move {
            let tenant = TenantContext::partition();
            let (total,): (i64,) =
                sqlx::query_as("SELECT COUNT(*) FROM tenant_push_configs WHERE tenant_id = ?1")
                    .bind(&tenant)
                    .fetch_one(&self.pool)
                    .await
                    .map_err(|e| to_a2a_error(&e))?;
            Ok(Some(usize::try_from(total).unwrap_or(usize::MAX)))
        })
    }

    fn erase_caller_partitions<'a>(
        &'a self,
        caller: &'a str,
    ) -> Pin<
        Box<dyn Future<Output = A2aResult<crate::store::caller_keys::CallerErasure>> + Send + 'a>,
    > {
        Box::pin(Self::erase_caller(self, caller))
    }

    fn export_caller<'a>(
        &'a self,
        caller: &'a str,
    ) -> Pin<
        Box<
            dyn Future<Output = A2aResult<Vec<crate::store::caller_keys::ExportedPushConfig>>>
                + Send
                + 'a,
        >,
    > {
        Box::pin(Self::export_caller(self, caller))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use a2a_protocol_types::push::TaskPushNotificationConfig;

    async fn make_store() -> SqlitePushConfigStore {
        SqlitePushConfigStore::new("sqlite::memory:")
            .await
            .expect("failed to create sqlite push config store")
    }

    fn make_config(task_id: &str, id: Option<&str>, url: &str) -> TaskPushNotificationConfig {
        let mut built = TaskPushNotificationConfig::new(task_id.to_string(), url.to_string());
        built.id = id.map(String::from);
        built
    }

    #[tokio::test]
    async fn single_tenant_crud_and_count() {
        let store = make_store().await;
        assert!(store.isolates_tenants());
        assert_eq!(store.count().await.unwrap(), Some(0));

        let assigned = store
            .set(make_config("task-1", None, "https://example.com/hook"))
            .await
            .unwrap();
        assert!(assigned.id.is_some());

        store
            .set(make_config(
                "task-1",
                Some("cfg-1"),
                "https://example.com/v1",
            ))
            .await
            .unwrap();
        store
            .set(make_config(
                "task-1",
                Some("cfg-1"),
                "https://example.com/v2",
            ))
            .await
            .unwrap();
        let got = store.get("task-1", "cfg-1").await.unwrap().unwrap();
        assert_eq!(got.url, "https://example.com/v2");
        assert_eq!(store.list("task-1").await.unwrap().len(), 2);
        assert_eq!(store.count().await.unwrap(), Some(2));

        store.delete("task-1", "cfg-1").await.unwrap();
        assert!(store.get("task-1", "cfg-1").await.unwrap().is_none());
        assert_eq!(store.count().await.unwrap(), Some(1));
        store.delete("no-task", "no-id").await.unwrap();
    }

    #[tokio::test]
    async fn tenant_isolation_across_crud_and_count() {
        let store = make_store().await;
        TenantContext::scope("acme", async {
            store
                .set(make_config("task-1", Some("c1"), "https://a.example/1"))
                .await
                .unwrap();
            store
                .set(make_config("task-1", Some("c2"), "https://a.example/2"))
                .await
                .unwrap();
        })
        .await;
        TenantContext::scope("globex", async {
            assert!(store.get("task-1", "c1").await.unwrap().is_none());
            store
                .set(make_config("task-1", Some("c1"), "https://g.example/1"))
                .await
                .unwrap();
        })
        .await;

        assert_eq!(
            TenantContext::scope("acme", store.count()).await.unwrap(),
            Some(2)
        );
        assert_eq!(
            TenantContext::scope("globex", store.count()).await.unwrap(),
            Some(1)
        );
        assert_eq!(
            TenantContext::scope("initech", store.count())
                .await
                .unwrap(),
            Some(0)
        );

        TenantContext::scope("globex", store.delete("task-1", "c1"))
            .await
            .unwrap();
        assert!(
            TenantContext::scope("acme", store.get("task-1", "c1"))
                .await
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn to_a2a_error_formats_message() {
        let msg = format!("{}", to_a2a_error(&sqlx::Error::RowNotFound));
        assert!(msg.contains("sqlite error"), "{msg}");
    }
}
