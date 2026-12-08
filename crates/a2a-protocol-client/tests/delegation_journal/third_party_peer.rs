// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! D-1 against a third-party peer: the official Python `a2a-sdk`, whose
//! executor stores the task, starts work and then raises `InvalidParamsError`
//! (`itk/agents/python-sdk/refuses_after_accept.py`). The SDK answers with
//! that error's code although the task exists, so the delegation keeps its
//! grant and its record, and the peer lists the task it stored.

use std::sync::Arc;

use a2a_protocol_client::ClientBuilder;
use a2a_protocol_client::delegation::{Delegation, DelegationOptions};
use a2a_protocol_extensions::budget::{Budget, BudgetHandle};
use a2a_protocol_extensions::delegation_journal::DelegationJournal;
use a2a_protocol_types::params::ListTasksParams;

use super::harness::{Probe, job};

#[tokio::test]
#[ignore = "needs the a2a-sdk peer at A2A_TEST_PYTHON_REFUSING_PEER_URL"]
async fn an_a2a_error_from_a_third_party_peer_after_it_stored_the_task_keeps_the_grant() {
    let url = std::env::var("A2A_TEST_PYTHON_REFUSING_PEER_URL")
        .expect("A2A_TEST_PYTHON_REFUSING_PEER_URL");
    let client = Arc::new(ClientBuilder::new(&url).build().expect("client"));
    let before = client
        .list_tasks(ListTasksParams::default())
        .await
        .expect("list")
        .tasks
        .len();
    let journal = Probe::new(false);
    let parent = BudgetHandle::start(&Budget::new().with_meter("tokens", 100).unwrap());
    let grant = parent
        .grant(&Budget::new().with_meter("tokens", 40).unwrap())
        .unwrap();
    let outcome = Delegation::start_with(
        Arc::clone(&client),
        job("work"),
        DelegationOptions::new().with_budget(grant).with_journal(
            Arc::clone(&journal) as Arc<dyn DelegationJournal>,
            "sup",
            "python-worker",
        ),
    )
    .await;
    // The streaming send opens its stream before the executor raises, so
    // the start may return a handle and the error come inside the stream;
    // either way the reservation is kept and the record does not say
    // `not_started`.
    let ending = match outcome {
        Err(err) => {
            assert!(!err.proves_not_accepted(), "{err:?}");
            format!("start failed: {err}")
        }
        Ok(handle) => format!("{:?}", handle.wait(std::future::pending()).await.outcome),
    };
    let after = client
        .list_tasks(ListTasksParams::default())
        .await
        .expect("list")
        .tasks
        .len();
    assert_eq!(after, before + 1, "the peer stored a task: {ending}");
    assert_eq!(
        parent.remaining("tokens"),
        Some(60),
        "{ending}: the grant stays reserved"
    );
    let settled = journal.settled.lock().unwrap().clone();
    assert!(
        settled.iter().all(|(_, label)| label != "not_started"),
        "{ending}: settled {settled:?}"
    );
    println!("the a2a-sdk peer's refusal ended the delegation: {ending}; settled {settled:?}");
}
