// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! What a record holds: the idempotency key, and what a refusal leaves behind.

use a2a_protocol_client::delegation::Delegation;
use a2a_protocol_extensions::delegation_journal::DelegationJournal;
use a2a_protocol_types::{Message, MessageSendParams};

use super::harness::*;

/// The 64 hex digits of a key `Delegation::start` makes.
fn is_fresh_key(key: &str) -> bool {
    key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit())
}

/// DEC-08 (amended 2026-11-26): a start keys its message whatever it knows
/// of the agent, so a record can always be resent under its key. Until then
/// this test asserted the opposite: no key for an agent not known to honour
/// one.
#[tokio::test]
async fn an_unkeyed_message_to_an_agent_not_known_to_honour_keys_is_recorded_with_a_fresh_one() {
    let client = client_for(serve().await);
    let journal = Probe::new(false);
    let d = start(&client, job("done:plain"), &journal).await;
    let record = d.journal_id().unwrap().to_owned();
    let _ = d.wait(std::future::pending()).await;
    let key = journal.inner.get(&record).unwrap().idempotency_key;
    assert!(key.as_deref().is_some_and(is_fresh_key), "{key:?}");
}

#[tokio::test]
async fn an_agent_known_to_honour_keys_gets_one_and_the_record_holds_it() {
    let client = honouring_client_for(serve().await);
    let journal = Probe::new(false);
    let d = start(&client, job("done:fresh"), &journal).await;
    let record = d.journal_id().unwrap().to_owned();
    let _ = d.wait(std::future::pending()).await;
    let key = journal.inner.get(&record).unwrap().idempotency_key;
    assert!(key.as_deref().is_some_and(is_fresh_key), "{key:?}");
}

#[tokio::test]
async fn a_key_the_caller_set_is_kept_even_for_an_agent_that_honours_keys() {
    let client = honouring_client_for(serve().await);
    let journal = Probe::new(false);
    let mine = "m".repeat(40);
    let d = start(&client, keyed("done:mine", &mine), &journal).await;
    let record = d.journal_id().unwrap().to_owned();
    let _ = d.wait(std::future::pending()).await;
    assert_eq!(
        journal
            .inner
            .get(&record)
            .unwrap()
            .idempotency_key
            .as_deref(),
        Some(mine.as_str())
    );
}

/// A message the client refuses before sending it (no parts) creates no
/// child, and no record is written for it: the refusal is the client's own,
/// made before the record (D-1). Before 2026-11-28 the record was written
/// and settled `not_started`, on the A2A error code the check answers with,
/// which a peer may also answer after it made a child.
#[tokio::test]
async fn a_message_refused_before_it_is_sent_writes_no_record() {
    let client = client_for(serve().await);
    let journal = Probe::new(false);
    let empty = MessageSendParams::new(Message::user(uuid::Uuid::new_v4().to_string(), vec![]));
    let err = Delegation::start_journaled(
        client,
        empty,
        journal.clone() as std::sync::Arc<dyn DelegationJournal>,
        "supervisor-1",
        "http://worker.example",
    )
    .await
    .expect_err("refused");
    assert!(err.to_string().contains("parts"), "{err}");
    let settled = journal.settled.lock().unwrap().clone();
    assert!(settled.is_empty(), "{settled:?}");
    let open = journal.inner.open("supervisor-1").await.expect("open");
    assert!(open.is_empty(), "{open:?}");
}

/// The same refusal with a budget: the grant comes back, since nothing was
/// sent, and no record is begun (decision 2 of the 2026-11-28 review: a
/// refusal before the record keeps the budget and the journal consistent).
#[tokio::test]
async fn a_message_refused_before_it_is_sent_returns_its_grant() {
    use a2a_protocol_client::delegation::DelegationOptions;
    use a2a_protocol_extensions::budget::{Budget, BudgetHandle};
    let client = client_for(serve().await);
    let journal = Probe::new(false);
    let parent = BudgetHandle::start(&Budget::new().with_meter("tokens", 100).unwrap());
    let grant = parent
        .grant(&Budget::new().with_meter("tokens", 40).unwrap())
        .unwrap();
    let empty = MessageSendParams::new(Message::user(uuid::Uuid::new_v4().to_string(), vec![]));
    let err = Delegation::start_with(
        client,
        empty,
        DelegationOptions::new().with_budget(grant).with_journal(
            journal.clone() as std::sync::Arc<dyn DelegationJournal>,
            "supervisor-1",
            "http://worker.example",
        ),
    )
    .await
    .expect_err("refused");
    // The error is the client's own `InvalidParams`, which a peer may also
    // answer after it made a child, so it does not prove it by itself
    // (`proves_not_accepted` is `false`); the delegation, which made the
    // check, returns the grant before it answers.
    assert!(!err.proves_not_accepted(), "{err:?}");
    assert_eq!(
        parent.remaining("tokens"),
        Some(100),
        "{err}: the grant came back"
    );
    assert_eq!(
        journal.began_at.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "no record was begun"
    );
    assert!(journal.settled.lock().unwrap().is_empty());
}

/// An agent that cannot be reached may still have got the message: the record
/// stays open, for the restarted supervisor to find.
#[tokio::test]
async fn a_send_that_never_reaches_the_agent_leaves_its_record_open() {
    let free = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap()
    };
    let client = client_for(free);
    let journal = Probe::new(false);
    let err = Delegation::start_journaled(
        client,
        job("done:nobody-home"),
        journal.clone() as std::sync::Arc<dyn DelegationJournal>,
        "supervisor-1",
        "http://worker.example",
    )
    .await
    .expect_err("nothing is listening");
    assert!(journal.settled.lock().unwrap().is_empty(), "after {err}");
    let open = journal.inner.open("supervisor-1").await.expect("open");
    assert_eq!(open.len(), 1, "{open:?}");
}
