// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Wire-format and parameter-ordering invariants for request/response builders.

use serde_json::{Value, json};

use super::*;
use crate::task::{Task, TaskStatus};

fn json_of<T: serde::Serialize>(value: &T) -> Value {
    serde_json::to_value(value).expect("serializes")
}

#[test]
fn send_message_configuration_explicit_false_is_preserved_on_wire() {
    assert_eq!(
        json_of(&SendMessageConfiguration::new()),
        json_of(&SendMessageConfiguration::default())
    );
    let off = SendMessageConfiguration::new().with_return_immediately(false);
    assert_eq!(off.return_immediately, Some(false));
    assert_eq!(json_of(&off)["returnImmediately"], json!(false));
}

#[test]
fn push_config_params_take_the_task_id_first_and_the_config_id_second() {
    for base in [
        json_of(&GetPushConfigParams::new("task-1", "cfg-1")),
        json_of(&DeletePushConfigParams::new("task-1", "cfg-1")),
    ] {
        assert_eq!(base, json!({"taskId": "task-1", "id": "cfg-1"}));
    }
}

#[test]
fn task_list_response_setters_replace_what_new_computed() {
    let task = |id: &str| Task::new(id, "c", TaskStatus::new(TaskState::Working));
    let base = json_of(&TaskListResponse::new(vec![task("a"), task("b")]));
    assert_eq!(base["pageSize"], json!(2));
    assert_eq!(base["totalSize"], json!(2));
    assert_eq!(
        json_of(&TaskListResponse::new(vec![task("a"), task("b")]).with_page_size(1))["pageSize"],
        json!(1)
    );
    assert_eq!(
        json_of(&TaskListResponse::new(vec![task("a"), task("b")]).with_total_size(40))["totalSize"],
        json!(40)
    );
}
