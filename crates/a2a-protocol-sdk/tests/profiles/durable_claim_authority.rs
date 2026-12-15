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
    let early = a2a_swarm::SqliteLeaseStore::new(&before.url())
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
            None => a2a_swarm::SqliteLeaseStore::new(&file.url()).await.unwrap(),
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

/// X4-37: `DurableProduction` alone, with no other profile, refuses a handler
/// that takes no turn claims. The recovery of an ending whose writer died
/// between its status write and its log append rests on the claim that writer
/// left, which another process's reaper finds. Until 2026-12-04 this built
/// (with a warning), and the test that stood here asserted that it did.
#[tokio::test]
async fn durable_production_alone_refuses_a_handler_without_turn_claims() {
    let db = Db::new();
    let bare = Db::new();
    let why = refusal(
        on_file(&db)
            .await
            .without_turn_claims()
            .with_lease_store(a2a_swarm::SqliteLeaseStore::new(&bare.url()).await.unwrap()),
    );
    assert!(
        why.contains("durable-production profile needs turn claims"),
        "{why}"
    );
    let why = refusal(on_file(&db).await.without_turn_claims());
    assert!(
        why.contains("durable-production profile needs turn claims"),
        "{why}"
    );
    // The task store's own claims, over its file, are what the profile wants.
    let h = on_file(&db)
        .await
        .build()
        .expect("claims of the task store");
    assert_eq!(h.profile_report().profiles, ["DurableProduction"]);
}

/// X4-37: claims the profile cannot recover an ending from are refused, for
/// what they are, before anything else is asked of them: claims that die with
/// the process (the in-memory store), claims that have not said (a store of
/// your own keeping the default), and claims kept beyond the process whose
/// reaper queries find no task (`serves_the_reaper()` is `false`).
#[tokio::test]
async fn turn_claims_that_cannot_carry_a_dead_processs_ending_are_refused() {
    use a2a_protocol_server::store::Durability;
    let db = Db::new();
    let why = refusal(
        on_file(&db)
            .await
            .with_turn_claims(a2a_protocol_server::store::InMemoryTurnClaims::new()),
    );
    assert!(why.contains("durability is Volatile"), "{why}");
    for (durability, says) in [
        (Durability::Unknown, "durability is Unknown"),
        (Durability::Persistent, "`serves_the_reaper()` is `false`"),
    ] {
        let why = refusal(
            on_file(&db)
                .await
                .with_turn_claims(DeclaredClaims::new(durability, false)),
        );
        assert!(why.contains(says), "{durability:?}: {why}");
    }
}

/// What the bundled claim stores say of themselves: the SQLite ones by the
/// database under them, the in-memory one as kept in this process and keeping
/// no tasks.
#[tokio::test]
async fn each_claim_store_says_what_it_keeps_and_finds() {
    use a2a_protocol_server::store::{Durability, TaskRepository as _, TurnClaimStore as _};
    let db = Db::new();
    let on_file = SqliteTaskStore::new(&db.url()).await.unwrap();
    let claims = on_file.turn_claims().expect("the store's claims");
    assert_eq!(claims.durability(), Durability::Persistent);
    assert!(claims.serves_the_reaper());
    let in_memory = SqliteTaskStore::new("sqlite::memory:").await.unwrap();
    let claims = in_memory.turn_claims().expect("the store's claims");
    assert_eq!(claims.durability(), Durability::Volatile);
    assert!(claims.serves_the_reaper());
    // Claims opened over a pool alone, with no task store's table beside
    // them: kept in the file, and blind to its tasks.
    let alone = a2a_protocol_server::store::claim::SqliteTurnClaims::from_pool(
        sqlx::SqlitePool::connect(&db.url()).await.unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(alone.durability(), Durability::Persistent);
    assert!(!alone.serves_the_reaper());
    let mem = a2a_protocol_server::store::InMemoryTurnClaims::new();
    assert_eq!(mem.durability(), Durability::Volatile);
    assert!(!mem.serves_the_reaper());
}
