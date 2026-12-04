// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Writing rows into the PostgreSQL outbox: the bound per webhook, the
//! tenant's quota, the insert, and how a reserved row is marked.

use std::collections::BTreeMap;

use super::PostgresPushOutbox;
use crate::push::outbox::NewDelivery;
use crate::push::outbox::OutboxQuota;
use crate::push::outbox::quota::Usage;

/// How a row being inserted was reserved, when it was.
pub(super) struct Reserve<'a> {
    pub(super) id: &'a str,
    pub(super) log_seq: i64,
    pub(super) hold_secs: f64,
}

impl PostgresPushOutbox {
    /// Bounds each tenant's rows by `quota` (X4-4).
    #[must_use]
    pub const fn with_quota(mut self, quota: OutboxQuota) -> Self {
        self.quota = Some(quota);
        self
    }

    /// Bounds no tenant's rows: [`PushOutbox::quota`](crate::push::PushOutbox::quota)
    /// answers `None`.
    #[must_use]
    pub const fn without_quota(mut self) -> Self {
        self.quota = None;
        self
    }

    /// What `tenant`'s rows hold, this transaction's included, read under a
    /// transaction-scoped advisory lock on the tenant: a second recorder of
    /// the tenant waits for this transaction to end, and then reads, in a
    /// statement of its own, what it committed (X4-4). Rows removed meanwhile
    /// only leave more room than was read.
    async fn usage(tx: &mut sqlx::PgConnection, tenant: &str) -> Result<Usage, sqlx::Error> {
        sqlx::query(
            "SELECT pg_advisory_xact_lock(hashtextextended('a2a_push_outbox_quota:' || $1, 0))",
        )
        .bind(tenant)
        .execute(&mut *tx)
        .await?;
        let (rows, bytes): (i64, i64) = sqlx::query_as(
            "SELECT COUNT(*), COALESCE(SUM(COALESCE(bytes, octet_length(event))), 0)::BIGINT
             FROM a2a_push_outbox WHERE tenant = $1",
        )
        .bind(tenant)
        .fetch_one(&mut *tx)
        .await?;
        Ok(Usage {
            rows: u64::try_from(rows).unwrap_or(0),
            bytes: u64::try_from(bytes).unwrap_or(0),
        })
    }

    /// Makes room under `per_webhook` for one more row of `d`'s webhook: how many
    /// rows it dropped, or `None` when there is nothing to drop and `d` does not
    /// end a turn, so `d` is the row not kept.
    pub(super) async fn make_room(
        tx: &mut sqlx::PgConnection,
        d: &NewDelivery,
        per_webhook: usize,
    ) -> Result<Option<usize>, sqlx::Error> {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM a2a_push_outbox
             WHERE tenant = $1 AND caller IS NOT DISTINCT FROM $2
               AND task_id = $3 AND config_id = $4",
        )
        .bind(&d.tenant)
        .bind(&d.caller)
        .bind(&d.task_id)
        .bind(&d.config_id)
        .fetch_one(&mut *tx)
        .await?;
        if usize::try_from(waiting).unwrap_or(usize::MAX) < per_webhook.max(1) {
            return Ok(Some(0));
        }
        let removed = sqlx::query(
            "DELETE FROM a2a_push_outbox WHERE seq = (
                SELECT seq FROM a2a_push_outbox
                WHERE tenant = $1 AND caller IS NOT DISTINCT FROM $2
                  AND task_id = $3 AND config_id = $4 AND NOT ends_turn
                  AND armed AND (lease_until IS NULL OR lease_until <= now())
                ORDER BY seq LIMIT 1)",
        )
        .bind(&d.tenant)
        .bind(&d.caller)
        .bind(&d.task_id)
        .bind(&d.config_id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if removed == 0 && !d.ends_turn {
            return Ok(None);
        }
        Ok(Some(usize::try_from(removed).unwrap_or(0)))
    }

    /// Records `deliveries` with their stored `bodies` inside `tx`, under
    /// `quota`: how many rows were dropped, or the tenant whose quota a row
    /// does not fit, and then the caller rolls `tx` back.
    pub(super) async fn record_in(
        tx: &mut sqlx::PgConnection,
        deliveries: &[NewDelivery],
        bodies: &[String],
        per_webhook: usize,
        reserve: Option<&Reserve<'_>>,
        quota: Option<OutboxQuota>,
    ) -> Result<Result<usize, String>, sqlx::Error> {
        let (mut dropped, mut added) = (0, BTreeMap::<String, Usage>::new());
        for (d, event) in deliveries.iter().zip(bodies) {
            // Recorded already (an id is a row's identity): left as it is.
            let present: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM a2a_push_outbox WHERE delivery_id = $1")
                    .bind(&d.delivery_id)
                    .fetch_one(&mut *tx)
                    .await?;
            if present > 0 {
                continue;
            }
            let Some(made) = Self::make_room(&mut *tx, d, per_webhook).await? else {
                // Nothing to drop, and this row does not end a turn: it is the one dropped.
                dropped += 1;
                continue;
            };
            dropped += made;
            let bytes = u64::try_from(event.len()).unwrap_or(u64::MAX);
            if let Some(quota) = quota {
                let mine = added.get(&d.tenant).copied().unwrap_or_default();
                if !quota.admits(Self::usage(tx, &d.tenant).await?, mine, bytes, d.ends_turn) {
                    return Ok(Err(d.tenant.clone()));
                }
                added.insert(d.tenant.clone(), mine.plus(bytes));
            }
            sqlx::query(
                "INSERT INTO a2a_push_outbox
                    (delivery_id, tenant, caller, task_id, config_id, event, ends_turn,
                     armed, reservation, log_seq, hold_until, bytes)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10,
                         CASE WHEN $11::float8 IS NULL THEN NULL
                              ELSE now() + make_interval(secs => $11::float8) END, $12)
                 ON CONFLICT (delivery_id) DO NOTHING",
            )
            .bind(&d.delivery_id)
            .bind(&d.tenant)
            .bind(&d.caller)
            .bind(&d.task_id)
            .bind(&d.config_id)
            .bind(event)
            .bind(d.ends_turn)
            .bind(reserve.is_none())
            .bind(reserve.map(|r| r.id))
            .bind(reserve.map(|r| r.log_seq))
            .bind(reserve.map(|r| r.hold_secs))
            .bind(i64::try_from(bytes).unwrap_or(i64::MAX))
            .execute(&mut *tx)
            .await?;
        }
        Ok(Ok(dropped))
    }
}
