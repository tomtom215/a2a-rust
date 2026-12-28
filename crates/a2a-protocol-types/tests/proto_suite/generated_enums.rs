// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The generated enums carry the proto's numbers (ADR 0016): `as i32` on a
//! serde enum agrees with the prost enum it converts to. Before 0.15 the
//! hand-written `TaskState` numbered its variants in declaration order, so
//! `TaskState::Completed as i32` was 5 where the proto says 3.

use a2a_protocol_types::proto as pb;
use a2a_protocol_types::{MessageRole, TaskState};

#[test]
fn every_task_state_has_its_proto_number() {
    for state in TaskState::ALL {
        assert_eq!(state as i32, pb::TaskState::from(state) as i32, "{state:?}");
    }
    assert_eq!(TaskState::Completed as i32, 3);
}

#[test]
fn every_role_has_its_proto_number() {
    for role in [
        MessageRole::Unspecified,
        MessageRole::User,
        MessageRole::Agent,
    ] {
        assert_eq!(role as i32, pb::Role::from(role) as i32, "{role:?}");
    }
}
