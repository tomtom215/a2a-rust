// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! X4-32 over SQLite files: which lease stores the durable profile accepts
//! beside a task store's turn claims. Split from `durable_sqlite_tests.rs`
//! at the 500-line rule.

use super::*;

/// X4-32: the durable profile accepts a lease store only where its grants are
/// shown to check this handler's own turn claims: its `claim_authority()` is
/// the identity of the database the claims are kept in. Refused: a file with
/// no claims; a file set up apart that keeps claims of its own (a claims table
/// there shows nothing); and the task store's own file opened before the task
/// store made the claims, which shows no identity either.
#[tokio::test]
async fn a_lease_store_where_the_claims_are_not_is_refused() {
    let db = Db::new();
    let bare = Db::new();
    let apart = Db::new();
    let before = Db::new();
    let early = crate::store::SqliteLeaseStore::new(&before.url())
        .await
        .unwrap();
    // A database set up apart: a task store of its own made its claims.
    SqliteTaskStore::new(&apart.url()).await.unwrap();
    let cases = [
        (
            "a file without claims",
            on_file(&db).await,
            &bare,
            None,
            "is `None`",
        ),
        (
            "a file with claims of its own",
            on_file(&db).await,
            &apart,
            None,
            "another database",
        ),
        (
            "opened before the task store",
            on_file(&before).await,
            &before,
            Some(early),
            "is `None`",
        ),
    ];
    for (what, builder, file, opened, reason) in cases {
        let leases = match opened {
            Some(leases) => leases,
            None => crate::store::SqliteLeaseStore::new(&file.url())
                .await
                .unwrap(),
        };
        let why = refusal(builder.with_lease_store(leases));
        assert!(why.contains("claim_authority()"), "{what}: {why}");
        assert!(why.contains(reason), "{what}: {why}");
        assert!(
            why.contains("on the task store's database"),
            "{what}: {why}"
        );
    }
}

/// A handler that takes no turn claims promises no fence between a claim and
/// a grant: the durable profile does not ask a lease store for one.
#[tokio::test]
async fn without_turn_claims_no_claim_authority_is_asked_for() {
    let db = Db::new();
    let bare = Db::new();
    on_file(&db)
        .await
        .without_turn_claims()
        .with_lease_store(
            crate::store::SqliteLeaseStore::new(&bare.url())
                .await
                .unwrap(),
        )
        .build()
        .expect("no claims, so no claim to check a grant against");
}
