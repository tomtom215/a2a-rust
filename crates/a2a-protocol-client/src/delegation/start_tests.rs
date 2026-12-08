// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! What a failed start does with its budget grant and its journal record.
//! A refusal (no child exists) returns the grant and settles the record
//! `not_started`; an error that may come after the agent made the child
//! keeps both. The transport is scripted and the clock is paused.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use a2a_protocol_extensions::budget::{Budget, BudgetHandle};
use a2a_protocol_extensions::delegation_journal::{
    DelegationJournal, DelegationRecord, InMemoryDelegationJournal,
};
use a2a_protocol_types::error::{A2aError, A2aResult};
use a2a_protocol_types::message::{Message, MessageId, MessageRole, Part};
use a2a_protocol_types::params::MessageSendParams;

use super::super::journal::WRITE_BOUND;
use crate::ClientBuilder;
use crate::delegation::{Delegation, DelegationOptions};
use crate::error::{ClientError, ClientResult};
use crate::streaming::EventStream;
use crate::transport::Transport;

/// Fails every send with the error `make` builds, and counts the sends.
struct Failing {
    make: fn() -> ClientError,
    sends: Arc<AtomicUsize>,
}

impl Transport for Failing {
    fn send_request<'a>(
        &'a self,
        _method: &'a str,
        _params: serde_json::Value,
        _extra_headers: &'a HashMap<String, String>,
    ) -> Pin<Box<dyn Future<Output = ClientResult<serde_json::Value>> + Send + 'a>> {
        self.sends.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move { Err((self.make)()) })
    }

    fn send_streaming_request<'a>(
        &'a self,
        _method: &'a str,
        _params: serde_json::Value,
        _extra_headers: &'a HashMap<String, String>,
    ) -> Pin<Box<dyn Future<Output = ClientResult<EventStream>> + Send + 'a>> {
        self.sends.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move { Err((self.make)()) })
    }
}

/// How the journal answers `settle`.
#[derive(Clone, Copy)]
enum Settle {
    Accept,
    Fail,
    Hang,
}

/// An in-memory journal whose `settle` answers as `mode` says, recording
/// each outcome it was asked to write.
struct Journal {
    inner: InMemoryDelegationJournal,
    mode: Settle,
    asked: Mutex<Vec<String>>,
}

type Fut<'a, T> = Pin<Box<dyn Future<Output = A2aResult<T>> + Send + 'a>>;

impl DelegationJournal for Journal {
    fn begin<'a>(&'a self, record: &'a DelegationRecord) -> Fut<'a, ()> {
        self.inner.begin(record)
    }

    fn progress<'a>(
        &'a self,
        id: &'a str,
        task_id: Option<&'a str>,
        last_event_id: Option<&'a str>,
        now_ms: i64,
    ) -> Fut<'a, ()> {
        self.inner.progress(id, task_id, last_event_id, now_ms)
    }

    fn settle<'a>(&'a self, id: &'a str, outcome: &'a str, now_ms: i64) -> Fut<'a, ()> {
        self.asked.lock().unwrap().push(outcome.to_owned());
        match self.mode {
            Settle::Accept => self.inner.settle(id, outcome, now_ms),
            Settle::Fail => Box::pin(async { Err(A2aError::internal("the journal is down")) }),
            Settle::Hang => Box::pin(std::future::pending()),
        }
    }

    fn open<'a>(&'a self, owner: &'a str) -> Fut<'a, Vec<DelegationRecord>> {
        self.inner.open(owner)
    }

    fn purge_settled(&self, before: i64) -> Fut<'_, u64> {
        self.inner.purge_settled(before)
    }
}

/// What a start that failed with `make`'s error left behind.
struct After {
    error: ClientError,
    /// The parent's `tokens` left: 100 before the grant, 60 while the
    /// grant's 40 are reserved.
    tokens_left: Option<u64>,
    settles_asked: Vec<String>,
    open: usize,
    sends: usize,
}

const OWNER: &str = "supervisor";

async fn start_failing(make: fn() -> ClientError, mode: Settle) -> After {
    start_failing_under(make, mode, crate::RefusalTrust::PeerMarked).await
}

async fn start_failing_under(
    make: fn() -> ClientError,
    mode: Settle,
    trust: crate::RefusalTrust,
) -> After {
    let sends = Arc::new(AtomicUsize::new(0));
    let client = Arc::new(
        ClientBuilder::new("http://stub.invalid")
            .with_custom_transport(Failing {
                make,
                sends: Arc::clone(&sends),
            })
            .with_refusal_trust(trust)
            .build()
            .unwrap(),
    );
    let parent = BudgetHandle::start(&Budget::new().with_meter("tokens", 100).unwrap());
    let grant = parent
        .grant(&Budget::new().with_meter("tokens", 40).unwrap())
        .unwrap();
    assert_eq!(
        parent.remaining("tokens"),
        Some(60),
        "the grant is reserved"
    );
    let journal = Arc::new(Journal {
        inner: InMemoryDelegationJournal::new(),
        mode,
        asked: Mutex::new(Vec::new()),
    });
    let options = DelegationOptions::new().with_budget(grant).with_journal(
        Arc::clone(&journal) as Arc<dyn DelegationJournal>,
        OWNER,
        "worker",
    );
    let params = MessageSendParams::new(Message::new(
        MessageId::new("first"),
        MessageRole::User,
        vec![Part::text("do it")],
    ));
    // A guard far past WRITE_BOUND, so a start that never returns fails the
    // test instead of hanging it (the paused clock advances to it).
    let error = tokio::time::timeout(
        Duration::from_secs(3600),
        Delegation::start_with(client, params, options),
    )
    .await
    .expect("the start returns")
    .expect_err("the start fails");
    let open = journal.inner.open(OWNER).await.unwrap().len();
    let settles_asked = journal.asked.lock().unwrap().clone();
    After {
        error,
        tokens_left: parent.remaining("tokens"),
        settles_asked,
        open,
        sends: sends.load(Ordering::SeqCst),
    }
}

fn status(status: u16, retry_after: Option<Duration>) -> ClientError {
    ClientError::UnexpectedStatus {
        status,
        body: String::new(),
        retry_after,
    }
}

/// A status whose body carries this SDK's mark of a refusal before any
/// work, as its server's HTTP+JSON binding sends an overload.
fn marked(status: u16, retry_after: Option<Duration>) -> ClientError {
    let body = serde_json::json!({ "error": {
        "code": status,
        "details": [a2a_protocol_extensions::acceptance::not_accepted_detail()],
    } });
    ClientError::UnexpectedStatus {
        status,
        body: body.to_string(),
        retry_after,
    }
}

fn assert_refused(after: &After) {
    assert_eq!(
        after.tokens_left,
        Some(100),
        "{}: the grant is returned",
        after.error
    );
    assert_eq!(after.settles_asked, ["not_started"], "{}", after.error);
    assert_eq!(after.open, 0, "{}: the record is settled", after.error);
}

fn assert_ambiguous(after: &After) {
    assert_eq!(
        after.tokens_left,
        Some(60),
        "{}: the grant stays reserved",
        after.error
    );
    assert!(
        after.settles_asked.is_empty(),
        "{}: {:?}",
        after.error,
        after.settles_asked
    );
    assert_eq!(after.open, 1, "{}: the record stays open", after.error);
}

/// N26-01: a bare `503` may come after the agent made the child (D-1 calls
/// it ambiguous). Before the fix the grant was returned and the record
/// settled `not_started`, so a restarted supervisor never looked for the
/// child, and its spend was refunded.
#[tokio::test(start_paused = true)]
async fn a_bare_503_keeps_the_grant_and_leaves_the_record_open() {
    let after = start_failing(|| status(503, None), Settle::Accept).await;
    assert!(
        matches!(
            after.error,
            ClientError::UnexpectedStatus { status: 503, .. }
        ),
        "{:?}",
        after.error
    );
    assert_eq!(after.sends, 1, "a bare 503 is not sent again (D-1)");
    assert_ambiguous(&after);
}

#[tokio::test(start_paused = true)]
async fn a_500_and_a_gateways_502_and_504_are_ambiguous() {
    assert_ambiguous(&start_failing(|| status(500, None), Settle::Accept).await);
    assert_ambiguous(&start_failing(|| status(502, None), Settle::Accept).await);
    assert_ambiguous(&start_failing(|| status(504, None), Settle::Accept).await);
    assert_ambiguous(
        &start_failing(|| status(500, Some(Duration::from_secs(1))), Settle::Accept).await,
    );
}

/// The edges of the rule: below `400`, any other `5xx` (`501`, `505`), and a
/// gateway's `502` or `504` that names a delay are each ambiguous.
#[tokio::test(start_paused = true)]
async fn the_edges_of_the_refusal_rule_are_ambiguous() {
    let edges: [fn() -> ClientError; 5] = [
        || status(399, None),
        || status(501, None),
        || status(505, None),
        || status(502, Some(Duration::from_secs(1))),
        || status(504, Some(Duration::from_secs(1))),
    ];
    for edge in edges {
        assert_ambiguous(&start_failing(edge, Settle::Accept).await);
    }
}

#[tokio::test(start_paused = true)]
async fn a_lost_response_is_ambiguous() {
    let lost = || ClientError::Transport("the response was lost".into());
    assert_ambiguous(&start_failing(lost, Settle::Accept).await);
}

/// The refusals that say they were made before any work return the grant
/// and settle the record: a `429` or a `503` carrying this SDK's mark, a
/// marked rate-limit error, and an open circuit (D-1; the mark since the
/// 2026-11-28 review).
#[tokio::test(start_paused = true)]
async fn refusals_made_before_processing_return_the_grant() {
    assert_refused(&start_failing(|| marked(429, None), Settle::Accept).await);
    let delayed = start_failing(|| marked(503, Some(Duration::from_secs(1))), Settle::Accept).await;
    assert_refused(&delayed);
    let rate_limited = || {
        a2a_protocol_extensions::acceptance::refused_before_work(A2aError::rate_limited(
            "slow down",
            Duration::from_secs(1),
        ))
        .into()
    };
    assert_refused(&start_failing(rate_limited, Settle::Accept).await);
    let open = || ClientError::CircuitOpen {
        origin: "http://agent".into(),
        retry_after: None,
    };
    assert_refused(&start_failing(open, Settle::Accept).await);
}

/// R-012: under `RefusalTrust::LocalOnly` a peer's marked refusal is the
/// peer's word, not proof: the grant stays reserved and the record open. A
/// refusal the client made itself, an open circuit, still returns the grant.
#[tokio::test(start_paused = true)]
async fn under_local_only_a_peers_marked_refusal_keeps_the_grant() {
    let local = crate::RefusalTrust::LocalOnly;
    let peer: [fn() -> ClientError; 4] = [
        || marked(429, None),
        || marked(503, Some(Duration::from_secs(1))),
        || {
            a2a_protocol_extensions::acceptance::refused_before_work(A2aError::internal("busy"))
                .into()
        },
        || a2a_protocol_extensions::idempotency::keys_unsupported("no keys").into(),
    ];
    for make in peer {
        assert_ambiguous(&start_failing_under(make, Settle::Accept, local).await);
    }
    let open = || ClientError::CircuitOpen {
        origin: "http://agent".into(),
        retry_after: None,
    };
    assert_refused(&start_failing_under(open, Settle::Accept, local).await);
}

/// The 2026-11-28 review: a retry hint alone says "try later", not "nothing
/// was done". A `429`, a `503` naming a delay and a `RetryInfo` delay, none
/// carrying the mark, may each follow a child the agent made: a gateway's
/// `503` after its upstream reset, a peer's executor raising a rate limit
/// after the task was stored. Until then each returned the grant and
/// settled the record `not_started`.
#[tokio::test(start_paused = true)]
async fn a_retry_hint_alone_is_ambiguous() {
    let hints: [fn() -> ClientError; 4] = [
        || status(429, None),
        || status(429, Some(Duration::from_secs(1))),
        || status(503, Some(Duration::from_secs(1))),
        || A2aError::rate_limited("slow down", Duration::from_secs(1)).into(),
    ];
    for hint in hints {
        assert_ambiguous(&start_failing(hint, Settle::Accept).await);
    }
}

/// D-1, revised 2026-11-28: a `4xx` other than `429`, and an A2A error code,
/// prove nothing about the child. A gateway may forward the request before
/// it answers `400` or `403`, and a peer may answer `InvalidParams`,
/// `UnsupportedOperation` or `InternalError` after it stored the task (this
/// crate's server does from its blocking collector; the Python `a2a-sdk`
/// returns whatever its executor raised). Before, each returned the grant
/// and settled the record `not_started`.
#[tokio::test(start_paused = true)]
async fn a_4xx_and_an_a2a_error_code_are_ambiguous() {
    let statuses: [fn() -> ClientError; 6] = [
        || status(400, None),
        || status(401, None),
        || status(403, None),
        || status(404, None),
        || status(409, None),
        || status(499, None),
    ];
    for refused_by_someone in statuses {
        assert_ambiguous(&start_failing(refused_by_someone, Settle::Accept).await);
    }
    let codes: [fn() -> ClientError; 4] = [
        || A2aError::invalid_params("no parts").into(),
        || A2aError::unsupported_operation("busy").into(),
        || A2aError::task_not_found("t").into(),
        || A2aError::internal("after the save").into(),
    ];
    for code in codes {
        assert_ambiguous(&start_failing(code, Settle::Accept).await);
    }
}

/// N26-04: the settle after a refusal had no bound, so a journal that
/// stopped answering held the start for ever. It is given up at
/// [`WRITE_BOUND`], the refusal is returned, and the record stays open for
/// the supervisor to find.
#[tokio::test(start_paused = true)]
async fn a_settle_that_never_answers_is_given_up_at_the_bound() {
    let began = tokio::time::Instant::now();
    let after = start_failing(|| marked(429, None), Settle::Hang).await;
    assert_eq!(began.elapsed(), WRITE_BOUND);
    assert!(
        matches!(
            after.error,
            ClientError::UnexpectedStatus { status: 429, .. }
        ),
        "the refusal is returned: {:?}",
        after.error
    );
    assert_eq!(after.tokens_left, Some(100), "the grant is returned");
    assert_eq!(after.settles_asked, ["not_started"]);
    assert_eq!(after.open, 1, "the record stays open");
}

#[tokio::test(start_paused = true)]
async fn a_settle_that_fails_still_returns_the_refusal_at_once() {
    let began = tokio::time::Instant::now();
    let after = start_failing(|| marked(429, None), Settle::Fail).await;
    assert_eq!(began.elapsed(), Duration::ZERO);
    assert!(
        matches!(
            after.error,
            ClientError::UnexpectedStatus { status: 429, .. }
        ),
        "{:?}",
        after.error
    );
    assert_eq!(after.tokens_left, Some(100));
    assert_eq!(after.open, 1, "the record stays open");
}
