// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! [`LeaseStore`] in SQLite: leases every process that opens the same
//! database file renews and reads (COR-09).
//!
//! # Whose clock
//!
//! The callers'. Every process that opens one SQLite file runs on the host
//! that holds it, so the `deadline_ms` and `now_ms` they pass are read from
//! one clock, the host's, and this store keeps them as given: a grant's
//! deadline is the caller's, a renewal is the caller's `now_ms` plus the
//! lease's time to live, and [`lapsed`](LeaseStore::lapsed) is the trait's
//! default, which compares the deadline with this process's clock. A file
//! shared over a network filesystem by several hosts would break that, and
//! SQLite's locking over one is not to be relied on either; use
//! `PostgresLeaseStore` for replicas on several hosts.

use std::future::Future;
use std::pin::Pin;

use a2a_protocol_types::error::{A2aError, A2aResult};
use sqlx::sqlite::SqlitePool;

use super::{LapsedLeases, LeaseStore};

mod group;
mod sql;

use sql::{
    CLAIMS_HERE_SQL, CREATE_GENERATION_SQL, CREATE_GROUP_INDEX_SQL, CREATE_GROUPS_CALLER_INDEX_SQL,
    CREATE_GROUPS_DEADLINE_INDEX_SQL, CREATE_GROUPS_TABLE_SQL, CREATE_INDEX_SQL,
    CREATE_LEASES_CALLER_INDEX_SQL, CREATE_TABLE_SQL, DEADLINE_SQL, DEADLINES_SQL,
    EXPIRE_GRANT_SQL, EXPIRE_SQL, GRANT_CLAIMED_SQL, GRANT_SQL, LAPSED_AFTER_SQL, LAPSED_HEAD_SQL,
    LAPSED_SQL, NEXT_GENERATION_SQL, RELEASE_FENCED_SQL, RELEASE_LAPSED_SQL, RENEW_SQL,
    SEED_GENERATION_SQL, SWEEP_SQL,
};

/// Leases in a SQLite table, `a2a_leases`, created if absent.
#[derive(Debug, Clone)]
pub struct SqliteLeaseStore {
    pub(super) pool: SqlitePool,
    /// Whether the database keeps turn claims, read once: grants are fenced
    /// by the turn's claim only where they are.
    claims_here: std::sync::Arc<tokio::sync::OnceCell<bool>>,
    /// The identity of the claims this database keeps, read when opened
    /// (`claim::authority`); `None` where it keeps none.
    claim_authority: Option<std::sync::Arc<str>>,
}

impl SqliteLeaseStore {
    /// Opens (or creates) the database at `url`, as the SQLite task store
    /// does, and creates the table.
    ///
    /// # Errors
    ///
    /// [`A2aError::internal`] if the database cannot be opened or the table
    /// cannot be created.
    pub async fn new(url: &str) -> A2aResult<Self> {
        let pool = a2a_protocol_server::_internal::sqlite_pool::sqlite_pool(url)
            .await
            .map_err(|e| A2aError::internal(format!("lease store open: {e}")))?;
        Self::from_pool(pool).await
    }

    /// Uses `pool`, usually the task store's, and creates the table.
    ///
    /// # Errors
    ///
    /// [`A2aError::internal`] if the table cannot be created.
    pub async fn from_pool(pool: SqlitePool) -> A2aResult<Self> {
        let migrate = |e: sqlx::Error| A2aError::internal(format!("lease store migrate: {e}"));
        sqlx::query(CREATE_TABLE_SQL)
            .execute(&pool)
            .await
            .map_err(migrate)?;
        add_generation(&pool).await.map_err(migrate)?;
        group::add_group_id(&pool).await.map_err(migrate)?;
        for sql in [
            CREATE_GROUPS_TABLE_SQL,
            CREATE_INDEX_SQL,
            CREATE_GROUP_INDEX_SQL,
            CREATE_GROUPS_DEADLINE_INDEX_SQL,
            CREATE_LEASES_CALLER_INDEX_SQL,
            CREATE_GROUPS_CALLER_INDEX_SQL,
            CREATE_GENERATION_SQL,
            SEED_GENERATION_SQL,
        ] {
            sqlx::query(sql).execute(&pool).await.map_err(migrate)?;
        }
        // Read now, so `build` can tell where the claims are; a database
        // without them is read again at the first grant under a claim.
        let here = sqlx::query_scalar::<_, bool>(CLAIMS_HERE_SQL)
            .fetch_one(&pool)
            .await
            .map_err(migrate)?;
        let claim_authority = a2a_protocol_server::_internal::claim_authority::sqlite_read(&pool)
            .await
            .map_err(migrate)?;
        Ok(Self {
            pool,
            claims_here: std::sync::Arc::new(tokio::sync::OnceCell::new_with(here.then_some(true))),
            claim_authority,
        })
    }

    /// The claim token a grant made now is fenced by: the turn's
    /// (`claim::current_fence`), when this database keeps the claims.
    async fn grant_fence(&self) -> A2aResult<Option<String>> {
        let Some(token) = a2a_protocol_server::store::claim::current_fence() else {
            return Ok(None);
        };
        let here = self
            .claims_here
            .get_or_try_init(|| async {
                sqlx::query_scalar::<_, bool>(CLAIMS_HERE_SQL)
                    .fetch_one(&self.pool)
                    .await
            })
            .await
            .map_err(|e| failed("grant", &e))?;
        Ok(here.then_some(token))
    }
}

/// Adds the `generation` column to a table made before it (ENG07-D8). Its
/// rows read generation 0, which no grant of this release gives: a turn
/// that holds a generation holds one a grant of this release made. `SQLite`
/// has no `ADD COLUMN IF NOT EXISTS`, so the column list is read first; two
/// processes can both find it missing, and the one whose `ALTER` loses is
/// answered "duplicate column", which is the outcome it wanted, so the list
/// is read again rather than the error returned. One `ALTER` is one
/// statement: interrupted, the column is there or it is not.
async fn add_generation(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    if group::has_column(pool, "generation").await? {
        return Ok(());
    }
    match sqlx::query("ALTER TABLE a2a_leases ADD COLUMN generation INTEGER NOT NULL DEFAULT 0")
        .execute(pool)
        .await
    {
        Ok(_) => Ok(()),
        Err(_) if group::has_column(pool, "generation").await? => Ok(()),
        Err(e) => Err(e),
    }
}

fn failed(what: &str, e: &dyn std::fmt::Display) -> A2aError {
    A2aError::internal(format!("lease store {what}: {e}"))
}

type Fut<'a, T> = Pin<Box<dyn Future<Output = A2aResult<T>> + Send + 'a>>;

impl LeaseStore for SqliteLeaseStore {
    fn serves_the_reaper(&self) -> bool {
        true
    }

    /// A database file outlives the process; one in memory does not.
    fn durability(&self) -> a2a_protocol_server::store::Durability {
        if self.is_process_local() {
            a2a_protocol_server::store::Durability::Volatile
        } else {
            a2a_protocol_server::store::Durability::Persistent
        }
    }

    fn is_process_local(&self) -> bool {
        a2a_protocol_server::_internal::sqlite_pool::is_in_memory(&self.pool)
    }

    fn fences_grants(&self) -> bool {
        true
    }

    fn supports_lease_groups(&self) -> bool {
        true
    }

    /// The identity beside the claims in this database, read when opened.
    fn claim_authority(&self) -> Option<std::sync::Arc<str>> {
        self.claim_authority.clone()
    }

    fn grant<'a>(
        &'a self,
        tenant: &'a str,
        task: &'a str,
        ttl_ms: i64,
        deadline_ms: i64,
    ) -> Fut<'a, ()> {
        Box::pin(async move {
            self.grant_fenced(tenant, task, ttl_ms, deadline_ms).await?;
            Ok(())
        })
    }

    /// The generation is raised and the row written in one transaction,
    /// whose first statement is a write, so it holds `SQLite`'s write lock
    /// from the start: two grants cannot read one generation.
    fn grant_fenced<'a>(
        &'a self,
        tenant: &'a str,
        task: &'a str,
        ttl_ms: i64,
        deadline_ms: i64,
    ) -> Fut<'a, Option<u64>> {
        Box::pin(async move {
            let fence = self.grant_fence().await?;
            let mut tx = a2a_protocol_server::_internal::sqlite_pool::begin_immediate(&self.pool)
                .await
                .map_err(|e| failed("grant", &e))?;
            let generation: i64 = sqlx::query_scalar(NEXT_GENERATION_SQL)
                .fetch_one(&mut *tx)
                .await
                .map_err(|e| failed("grant", &e))?;
            let statement = |sql| {
                sqlx::query(sql)
                    .bind(tenant)
                    .bind(task)
                    .bind(ttl_ms)
                    .bind(deadline_ms)
                    .bind(generation)
            };
            let granted = fence
                .map_or_else(
                    || statement(GRANT_SQL),
                    |token| statement(GRANT_CLAIMED_SQL).bind(token),
                )
                .execute(&mut *tx)
                .await
                .map_err(|e| failed("grant", &e))?;
            if granted.rows_affected() == 0 {
                // Rolled back with `tx`: the generation is not spent.
                return Err(a2a_protocol_server::store::claim::ClaimLost::new(
                    a2a_protocol_types::task::TaskId::new(task),
                )
                .into());
            }
            tx.commit().await.map_err(|e| failed("grant", &e))?;
            Ok(Some(u64::try_from(generation).unwrap_or(0)))
        })
    }

    fn release_fenced<'a>(
        &'a self,
        tenant: &'a str,
        task: &'a str,
        generation: u64,
    ) -> Fut<'a, bool> {
        Box::pin(async move {
            let done = sqlx::query(RELEASE_FENCED_SQL)
                .bind(tenant)
                .bind(task)
                .bind(i64::try_from(generation).unwrap_or(i64::MAX))
                .execute(&self.pool)
                .await
                .map_err(|e| failed("release", &e))?;
            Ok(done.rows_affected() > 0)
        })
    }

    fn renew<'a>(&'a self, tenant: &'a str, task: &'a str, now_ms: i64) -> Fut<'a, bool> {
        Box::pin(async move {
            let done = sqlx::query(RENEW_SQL)
                .bind(tenant)
                .bind(task)
                .bind(now_ms)
                .execute(&self.pool)
                .await
                .map_err(|e| failed("renew", &e))?;
            Ok(done.rows_affected() > 0)
        })
    }

    fn deadline<'a>(&'a self, tenant: &'a str, task: &'a str) -> Fut<'a, Option<i64>> {
        Box::pin(async move {
            let row: Option<(i64,)> = sqlx::query_as(DEADLINE_SQL)
                .bind(tenant)
                .bind(task)
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| failed("read", &e))?;
            Ok(row.map(|(deadline,)| deadline))
        })
    }

    fn lapsed<'a>(&'a self, tenant: &'a str, task: &'a str) -> Fut<'a, Option<bool>> {
        Box::pin(async move {
            let row: Option<(i64, bool)> = sqlx::query_as(LAPSED_SQL)
                .bind(tenant)
                .bind(task)
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| failed("read", &e))?;
            let now = super::now_unix_ms();
            Ok(row.map(|(deadline, expired)| expired || super::deadline_lapsed(deadline, now)))
        })
    }

    fn release<'a>(&'a self, tenant: &'a str, task: &'a str) -> Fut<'a, ()> {
        Box::pin(async move {
            sqlx::query("DELETE FROM a2a_leases WHERE tenant = ?1 AND task_id = ?2")
                .bind(tenant)
                .bind(task)
                .execute(&self.pool)
                .await
                .map_err(|e| failed("release", &e))?;
            Ok(())
        })
    }

    fn sweep(&self, now_ms: i64, lapsed_for_ms: i64) -> Fut<'_, u64> {
        let cutoff = now_ms.saturating_sub(lapsed_for_ms);
        Box::pin(async move {
            let done = sqlx::query(SWEEP_SQL)
                .bind(cutoff)
                .execute(&self.pool)
                .await
                .map_err(|e| failed("sweep", &e))?;
            self.sweep_groups_impl(cutoff).await?;
            Ok(done.rows_affected())
        })
    }

    fn lapsed_many<'a>(&'a self, leases: &'a [(String, String)]) -> Fut<'a, LapsedLeases> {
        Box::pin(async move {
            if leases.is_empty() {
                return Ok(LapsedLeases::new());
            }
            let keys = serde_json::to_string(leases).map_err(|e| failed("read", &e))?;
            let rows: Vec<(String, String, i64, bool)> = sqlx::query_as(DEADLINES_SQL)
                .bind(keys)
                .fetch_all(&self.pool)
                .await
                .map_err(|e| failed("read", &e))?;
            let now = super::now_unix_ms();
            Ok(rows
                .into_iter()
                .map(|(tenant, task, deadline, expired)| {
                    (
                        (tenant, task),
                        expired || super::deadline_lapsed(deadline, now),
                    )
                })
                .collect())
        })
    }

    fn expire<'a>(&'a self, tenant: &'a str, task: &'a str, deadline_ms: i64) -> Fut<'a, bool> {
        Box::pin(async move {
            let done = sqlx::query(EXPIRE_SQL)
                .bind(tenant)
                .bind(task)
                .bind(deadline_ms)
                .bind(super::now_unix_ms())
                .execute(&self.pool)
                .await
                .map_err(|e| failed("expire", &e))?;
            Ok(done.rows_affected() > 0)
        })
    }

    /// Zero: the store is new in the release that keys leases by
    /// partition, so no row it holds was granted before.
    fn pre_partition_leases(&self) -> Fut<'_, Option<u64>> {
        Box::pin(async { Ok(Some(0)) })
    }

    fn lapsed_leases<'a>(
        &'a self,
        now_ms: i64,
        after: Option<&'a super::LapsedLease>,
        limit: usize,
    ) -> Pin<Box<dyn Future<Output = A2aResult<Vec<super::LapsedLease>>> + Send + 'a>> {
        let listed = self.lapsed_grants(now_ms, after, limit);
        Box::pin(async move { Ok(listed.await?.into_iter().map(|(l, _)| l).collect()) })
    }

    fn lapsed_grants<'a>(
        &'a self,
        now_ms: i64,
        after: Option<&'a super::LapsedLease>,
        limit: usize,
    ) -> Pin<Box<dyn Future<Output = A2aResult<super::LapsedGrants>> + Send + 'a>> {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        Box::pin(async move {
            let rows: Vec<(String, String, i64, i64)> = match after {
                None => {
                    sqlx::query_as(LAPSED_HEAD_SQL)
                        .bind(now_ms)
                        .bind(limit)
                        .fetch_all(&self.pool)
                        .await
                }
                Some(after) => {
                    sqlx::query_as(LAPSED_AFTER_SQL)
                        .bind(now_ms.saturating_sub(1).min(after.deadline_ms))
                        .bind(after.deadline_ms)
                        .bind(after.tenant.as_str())
                        .bind(after.task_id.as_str())
                        .bind(limit)
                        .bind(now_ms)
                        .fetch_all(&self.pool)
                        .await
                }
            }
            .map_err(|e| failed("read", &e))?;
            Ok(super::lapsed_rows(rows))
        })
    }

    fn expire_grant<'a>(
        &'a self,
        tenant: &'a str,
        task: &'a str,
        deadline_ms: i64,
        generation: u64,
    ) -> Fut<'a, bool> {
        Box::pin(async move {
            let done = sqlx::query(EXPIRE_GRANT_SQL)
                .bind(tenant)
                .bind(task)
                .bind(deadline_ms)
                .bind(super::now_unix_ms())
                .bind(i64::try_from(generation).unwrap_or(i64::MAX))
                .execute(&self.pool)
                .await
                .map_err(|e| failed("expire", &e))?;
            Ok(done.rows_affected() > 0)
        })
    }

    fn release_lapsed<'a>(
        &'a self,
        tenant: &'a str,
        task: &'a str,
        deadline_ms: i64,
        generation: Option<u64>,
    ) -> Fut<'a, bool> {
        Box::pin(async move {
            let done = sqlx::query(RELEASE_LAPSED_SQL)
                .bind(tenant)
                .bind(task)
                .bind(deadline_ms)
                .bind(generation.map(|g| i64::try_from(g).unwrap_or(i64::MAX)))
                .execute(&self.pool)
                .await
                .map_err(|e| failed("release", &e))?;
            Ok(done.rows_affected() > 0)
        })
    }

    fn grant_grouped_fenced<'a>(
        &'a self,
        tenant: &'a str,
        task: &'a str,
        group_id: &'a str,
        ttl_ms: i64,
        deadline_ms: i64,
    ) -> Fut<'a, Option<u64>> {
        Box::pin(async move {
            self.grant_grouped_fenced_impl(tenant, task, group_id, ttl_ms, deadline_ms)
                .await
        })
    }

    fn renew_group<'a>(&'a self, tenant: &'a str, group_id: &'a str, now_ms: i64) -> Fut<'a, bool> {
        Box::pin(async move { self.renew_group_impl(tenant, group_id, now_ms).await })
    }

    fn group_lapsed_many<'a>(&'a self, groups: &'a [(String, String)]) -> Fut<'a, LapsedLeases> {
        Box::pin(async move { self.group_lapsed_many_impl(groups).await })
    }

    fn release_fenced_many<'a>(
        &'a self,
        releases: &'a [(String, String, Option<u64>)],
    ) -> Fut<'a, ()> {
        Box::pin(async move { self.release_fenced_many_impl(releases).await })
    }

    fn list_leases<'a>(
        &'a self,
        tenant: Option<&'a str>,
        limit: usize,
    ) -> Fut<'a, Vec<super::LeaseInfo>> {
        Box::pin(async move { self.list_leases_impl(tenant, limit).await })
    }

    fn erase_caller<'a>(&'a self, caller: &'a str) -> Fut<'a, u64> {
        Box::pin(self.erase_caller_impl(caller))
    }

    fn export_caller<'a>(
        &'a self,
        caller: &'a str,
    ) -> Fut<'a, a2a_protocol_server::store::caller_keys::CallerLeaseExport> {
        Box::pin(self.export_caller_impl(caller))
    }
}
