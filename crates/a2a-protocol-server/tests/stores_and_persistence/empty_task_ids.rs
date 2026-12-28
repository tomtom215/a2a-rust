// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! a2a.proto marks the `id` of GetTask, CancelTask and SubscribeToTask
//! REQUIRED. Over gRPC an absent string arrives as `""`, and JSON can send
//! `""` outright; both reached the task store and answered TaskNotFound,
//! where a request missing a required field is InvalidParams.

use a2a_protocol_server::error::ServerError;
use a2a_protocol_server::{RequestHandlerBuilder, agent_executor};
use serde_json::json;

struct Exec;
agent_executor!(Exec, |_ctx, _q| async { Ok(()) });

#[tokio::test]
async fn an_empty_task_id_is_invalid_params() {
    let handler = RequestHandlerBuilder::new(Exec)
        .without_agent_card()
        .build()
        .unwrap();
    for id in ["", "   "] {
        let params = json!({ "id": id });
        let get = handler
            .on_get_task(serde_json::from_value(params.clone()).unwrap(), None)
            .await;
        assert!(
            matches!(get, Err(ServerError::InvalidField { .. })),
            "GetTask {id:?}: {get:?}"
        );
        let cancel = handler
            .on_cancel_task(serde_json::from_value(params.clone()).unwrap(), None)
            .await;
        assert!(
            matches!(cancel, Err(ServerError::InvalidField { .. })),
            "CancelTask {id:?}: {cancel:?}"
        );
        let subscribe = handler
            .on_subscribe_to_task(serde_json::from_value(params).unwrap(), None)
            .await;
        assert!(
            matches!(subscribe, Err(ServerError::InvalidField { .. })),
            "SubscribeToTask {id:?}: {:?}",
            subscribe.err()
        );
    }

    // An unknown but well-formed id is still TaskNotFound.
    let get = handler
        .on_get_task(serde_json::from_value(json!({"id": "nope"})).unwrap(), None)
        .await;
    assert!(matches!(get, Err(ServerError::TaskNotFound(_))), "{get:?}");
}
