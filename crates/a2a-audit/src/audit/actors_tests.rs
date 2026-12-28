// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The agents that acted for a caller, in its call records.

/// RFC 8693: a call made for a principal by acting agents is recorded with
/// the principal as its actor and the agents in `detail.actors`, nearest
/// first; a call with no actors carries no such member.
#[test]
fn a_record_names_the_agents_that_acted_for_its_caller() {
    let ctx = a2a_protocol_server::CallContext::new("SendMessage");
    ctx.set_caller_identity("jwt:https%3A//idp:alice");
    ctx.set_actors(vec![
        "jwt:https%3A//idp:planner".into(),
        "jwt::gateway".into(),
    ]);
    let r = super::interceptor::record_for(&ctx, a2a_protocol_extensions::audit::kind::CALL);
    assert_eq!(
        r.actor.as_ref().map(|a| a.subject.as_str()),
        Some("jwt:https%3A//idp:alice")
    );
    assert_eq!(
        r.detail["actors"],
        serde_json::json!(["jwt:https%3A//idp:planner", "jwt::gateway"])
    );

    let plain = a2a_protocol_server::CallContext::new("SendMessage");
    let r = super::interceptor::record_for(&plain, a2a_protocol_extensions::audit::kind::CALL);
    assert!(!r.detail.contains_key("actors"));
}
