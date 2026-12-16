// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A key and a message id reused for a different request are refused, and a
//! retry that differs only in what is recomputed for every attempt is still a
//! retry (X4-13; `handler::messaging::fingerprint`).

use std::time::Duration;

use a2a_protocol_extensions::budget::Budget;
use a2a_protocol_types::message::Part;
use a2a_protocol_types::params::SendMessageConfiguration;

use super::*;

#[tokio::test]
async fn the_same_message_id_with_another_body_is_refused_and_runs_nothing() {
    let (handler, executions) = counting_handler();
    let first = handler
        .on_send_message(keyed_params("msg-1", Some(KEY)), false, None)
        .await
        .expect("the first send");
    let first_id = task_of(&first).id.clone();

    let mut changed = keyed_params("msg-1", Some(KEY));
    changed.message.as_mut().unwrap().parts = vec![Part::text("something else")];
    let err = handler
        .on_send_message(changed, false, None)
        .await
        .expect_err("another body under the same key and message id");
    assert!(
        matches!(&err, ServerError::InvalidParams(m)
            if m.contains("different request") && m.contains(first_id.0.as_str())),
        "{err}"
    );

    let mut asks_more = keyed_params("msg-1", Some(KEY));
    asks_more.configuration = Some(
        SendMessageConfiguration::new().with_accepted_output_modes(vec!["image/png".to_owned()]),
    );
    let err = handler
        .on_send_message(asks_more, false, None)
        .await
        .expect_err("another output mode under the same key and message id");
    assert!(matches!(err, ServerError::InvalidParams(_)), "{err}");
    assert_eq!(
        executions.load(Ordering::SeqCst),
        1,
        "the refusals ran nothing"
    );

    // The key still answers its own request.
    let retry = handler
        .on_send_message(keyed_params("msg-1", Some(KEY)), false, None)
        .await
        .expect("the identical retry");
    assert_eq!(task_of(&retry).id, first_id);
    assert_eq!(executions.load(Ordering::SeqCst), 1);
}

/// A client's resend carries the budget that is left and may ask for another
/// response shape; it is the same request, answered with the first task.
#[tokio::test]
async fn a_retry_with_less_budget_and_another_shape_is_a_retry() {
    let (handler, executions) = counting_handler();
    let send = |left: Duration, configuration: Option<SendMessageConfiguration>| {
        let mut params = keyed_params("msg-1", Some(KEY));
        Budget::new()
            .with_time(left)
            .attach(params.message.as_mut().unwrap());
        params.configuration = configuration;
        params
    };
    let first = handler
        .on_send_message(send(Duration::from_secs(30), None), false, None)
        .await
        .expect("the first send");
    // As a client sends it: no output modes, which is no preference.
    let shaped: SendMessageConfiguration =
        serde_json::from_str(r#"{"historyLength": 0, "returnImmediately": true}"#).expect("parses");
    let retry = handler
        .on_send_message(send(Duration::from_secs(21), Some(shaped)), false, None)
        .await
        .expect("a retry with less budget and another shape");
    assert_eq!(task_of(&retry).id, task_of(&first).id);
    assert_eq!(executions.load(Ordering::SeqCst), 1, "the agent ran once");
}
