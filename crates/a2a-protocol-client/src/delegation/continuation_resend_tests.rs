// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! When a continuation that failed is sent again (R-013, X2-1). A send whose
//! response was lost may have started the turn, so it is sent again only as
//! the same request, to an agent known to deduplicate it, or after a refusal
//! that proves it was not taken. A send sent again carries the time left at
//! that moment and the meters as they were: no new time and no new grant.

use super::*;

/// [`run_scripted`], with the client asserting `honours` of its agent's
/// idempotency keys, and the sends in `refused` refused before any work.
async fn run_resend(
    scripts: Vec<Vec<StreamResponse>>,
    options: DelegationOptions,
    lost: Vec<usize>,
    honours: bool,
) -> (Outcome, Vec<serde_json::Value>) {
    let sends = Arc::new(Mutex::new(Vec::new()));
    let client = Arc::new(
        ClientBuilder::new("http://stub.invalid")
            .with_custom_transport(Scripted {
                scripts,
                sends: Arc::clone(&sends),
                lost,
                halted: Vec::new(),
            })
            .with_peer_honouring_idempotency(honours)
            .build()
            .unwrap(),
    );
    let message = Message::new(
        a2a_protocol_types::message::MessageId::new("first"),
        MessageRole::User,
        vec![Part::text("do it")],
    );
    let child = Delegation::start_with(client, MessageSendParams::new(message), options)
        .await
        .unwrap();
    let outcome = Box::pin(child.wait(std::future::pending())).await.outcome;
    let sends = sends.lock().unwrap().clone();
    (outcome, sends)
}

fn key_of(send: &serde_json::Value) -> Option<String> {
    let m: Message = serde_json::from_value(message_of(send).clone()).unwrap();
    idempotency::key_of(&m).unwrap().map(str::to_owned)
}

/// X2-1: a continuation whose response was lost is sent again as the same
/// request, its message id and idempotency key unchanged, so a server that
/// took the first is not asked to run the turn twice; the next hand-off is a
/// new continuation. Before X2-1 each retry had a new id and key. Moved here
/// from `continuation_tests.rs` on 2026-12-03, with its client now asserting
/// that the agent honours keys: R-013 sends a lost continuation again only
/// then, and that is the case this test describes.
#[tokio::test(start_paused = true)]
async fn a_continuation_sent_again_is_the_same_request() {
    let (outcome, sends) = Box::pin(run_resend(
        vec![
            vec![status(TaskState::Working, true)],
            vec![],
            vec![status(TaskState::Working, true)],
            vec![status(TaskState::Completed, false)],
        ],
        DelegationOptions::new(),
        vec![1],
        true,
    ))
    .await;
    assert!(matches!(outcome, Outcome::Completed(_)), "{outcome:?}");
    assert_eq!(sends.len(), 4);
    let id = |n: usize| message_of(&sends[n])["messageId"].clone();
    let first_key = key_of(&sends[0]).expect("a start keys its message");
    assert_eq!(
        (id(1), key_of(&sends[1])),
        (id(2), key_of(&sends[2])),
        "the lost send, sent again"
    );
    assert_ne!(key_of(&sends[1]).as_deref(), Some(first_key.as_str()));
    assert_ne!(
        (id(3), key_of(&sends[3])),
        (id(2), key_of(&sends[2])),
        "the next hand-off"
    );
}

/// R-013: an agent not known to honour keys may have taken the lost
/// continuation and be running the turn; sent again, it could run it twice.
/// The continuation is not sent again, and the resume that follows reads
/// what the child became. Before the fix it was sent again (3 sends).
#[tokio::test(start_paused = true)]
async fn a_lost_continuation_is_not_sent_again_to_an_agent_not_known_to_dedupe() {
    let (_, sends) = Box::pin(run_resend(
        vec![
            vec![status(TaskState::Working, true)],
            vec![],
            vec![status(TaskState::Completed, false)],
        ],
        DelegationOptions::new().with_resume(ResumePolicy::none()),
        vec![1],
        false,
    ))
    .await;
    assert_eq!(sends.len(), 2, "the start and the lost continuation, once");
}

/// R-013: a continuation sent again is not given new time or a new grant.
/// Its time is what is left when it is sent, less than the lost send's by
/// the wait between them; its meters are the lost send's.
#[tokio::test(start_paused = true)]
async fn a_continuation_sent_again_gets_no_new_time_or_grant() {
    use a2a_protocol_extensions::budget::{Budget, BudgetHandle};
    let parent = BudgetHandle::start(
        &Budget::new()
            .with_time(Duration::from_secs(60))
            .with_meter("tokens", 1000)
            .unwrap(),
    );
    let grant = parent
        .grant(
            &Budget::new()
                .with_time(Duration::from_secs(60))
                .with_meter("tokens", 100)
                .unwrap(),
        )
        .unwrap();
    let (outcome, sends) = Box::pin(run_resend(
        vec![
            vec![reporting(TaskState::Working, true, 30)],
            vec![],
            vec![reporting(TaskState::Completed, false, 20)],
        ],
        DelegationOptions::new()
            .with_budget(grant)
            .with_hand_off(HandOffPolicy::new(
                3,
                Duration::from_secs(1),
                Duration::from_secs(8),
            )),
        vec![1],
        true,
    ))
    .await;
    assert!(matches!(outcome, Outcome::Completed(_)), "{outcome:?}");
    let carried = |n: usize| {
        Budget::read(&serde_json::from_value(message_of(&sends[n]).clone()).unwrap())
            .unwrap()
            .expect("a continuation carries a budget")
    };
    let (lost, again) = (carried(1), carried(2));
    assert_eq!(
        again.remaining_ms,
        lost.remaining_ms.map(|ms| ms - 2000),
        "the second wait (2 s) is gone"
    );
    assert_eq!(again.meters, lost.meters, "no new grant");
    assert_eq!(again.meters.get("tokens"), Some(&70));
}
