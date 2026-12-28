// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Unified partition-isolated `PostgreSQL`-backed [`PushConfigStore`]
//! implementation.
//!
//! Uses a `tenant_id` column (defaulting to `""` for single-tenant deployments)
//! scoped via [`TenantContext`]. Requires the `postgres` feature flag.

mod caller_keys;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use a2a_protocol_types::error::{A2aError, A2aResult};
use a2a_protocol_types::push::TaskPushNotificationConfig;
use sqlx::postgres::PgPool;

use super::cipher::{AeadCipher, Sealing};
use super::config_store::PushConfigStore;
use crate::store::tenant::TenantContext;

/// `PostgreSQL`-backed [`PushConfigStore`] with native tenant and caller
/// isolation.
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
///     data      JSONB NOT NULL,
///     PRIMARY KEY (tenant_id, task_id, id)
/// );
/// ```
#[derive(Debug, Clone)]
pub struct PostgresPushConfigStore {
    pool: PgPool,
    sealing: Sealing,
}

fn to_a2a_error(e: &sqlx::Error) -> A2aError {
    crate::sql_error::sql_error(crate::sql_error::Db::Postgres, "postgres error", e)
}

impl PostgresPushConfigStore {
    /// Opens a `PostgreSQL` connection pool and initializes the schema.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be opened or schema setup fails.
    pub async fn new(url: &str) -> Result<Self, sqlx::Error> {
        Self::new_with_pool_size(url, crate::store::DEFAULT_POOL_SIZE).await
    }

    /// [`new`](Self::new), with a pool of `size` connections instead of
    /// [`DEFAULT_POOL_SIZE`](crate::store::DEFAULT_POOL_SIZE) (10); zero is
    /// clamped to one.
    ///
    /// # Errors
    ///
    /// Returns an error if the database cannot be opened or schema setup fails.
    pub async fn new_with_pool_size(url: &str, size: u32) -> Result<Self, sqlx::Error> {
        let size = size.max(1);
        trace_info!(
            pool_size = size,
            "PostgreSQL tenant push-config store: opening its pool"
        );
        let pool =
            crate::store::pg_retry::recycling_after_failover(sqlx::postgres::PgPoolOptions::new())
                .max_connections(size)
                .connect(url)
                .await?;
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
    pub async fn from_pool(pool: PgPool) -> Result<Self, sqlx::Error> {
        crate::store::pg_schema::apply(
            &pool,
            &[
                "CREATE TABLE IF NOT EXISTS tenant_push_configs (
                    tenant_id TEXT NOT NULL DEFAULT '',
                    task_id   TEXT NOT NULL,
                    id        TEXT NOT NULL,
                    data      JSONB NOT NULL,
                    PRIMARY KEY (tenant_id, task_id, id)
                )",
                r"CREATE INDEX IF NOT EXISTS idx_tenant_push_configs_caller
                    ON tenant_push_configs ((substr(tenant_id, strpos(tenant_id, E'\x1f') + 1)), tenant_id, task_id, id)
                    WHERE strpos(tenant_id, E'\x1f') > 0",
                "DO $$
                 BEGIN
                     IF to_regclass(format('%I.push_configs', current_schema())) IS NOT NULL
                        AND EXISTS (
                            SELECT 1 FROM information_schema.columns
                             WHERE table_schema = current_schema()
                               AND table_name = 'push_configs'
                               AND column_name = 'task_id'
                        ) THEN
                         EXECUTE format(
                             'INSERT INTO %I.tenant_push_configs (tenant_id, task_id, id, data) \
                              SELECT '''', task_id, id, data FROM %I.push_configs \
                              ON CONFLICT (tenant_id, task_id, id) DO NOTHING',
                             current_schema(),
                             current_schema()
                         );
                     END IF;
                 END $$",
            ],
        )
        .await?;

        Ok(Self {
            pool,
            sealing: Sealing::default(),
        })
    }
}

#[allow(clippy::manual_async_fn)]
impl PushConfigStore for PostgresPushConfigStore {
    fn durability(&self) -> crate::store::Durability {
        crate::store::Durability::Persistent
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
                .encode_json(&config, &Sealing::context(&tenant, &task_id, &id))
                .await?;

            sqlx::query(
                "INSERT INTO tenant_push_configs (tenant_id, task_id, id, data)
                 VALUES ($1, $2, $3, $4)
                 ON CONFLICT(tenant_id, task_id, id) DO UPDATE SET data = EXCLUDED.data",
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
            let row: Option<(serde_json::Value,)> = sqlx::query_as(
                "SELECT data FROM tenant_push_configs WHERE tenant_id = $1 AND task_id = $2 AND id = $3",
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
                        .decode_json(data, &Sealing::context(&tenant, task_id, id))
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
            let rows: Vec<(String, serde_json::Value)> = sqlx::query_as(
                "SELECT id, data FROM tenant_push_configs WHERE tenant_id = $1 AND task_id = $2",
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
                        .decode_json(data, &Sealing::context(&tenant, task_id, &id))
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
                "DELETE FROM tenant_push_configs WHERE tenant_id = $1 AND task_id = $2 AND id = $3",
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
                sqlx::query_as("SELECT COUNT(*) FROM tenant_push_configs WHERE tenant_id = $1")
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

    #[test]
    fn to_a2a_error_formats_message() {
        let msg = format!("{}", to_a2a_error(&sqlx::Error::RowNotFound));
        assert!(msg.contains("postgres error"), "{msg}");
    }
}
