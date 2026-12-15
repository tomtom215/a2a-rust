// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Core `Profile::RegulatedData` validation tests (external-control
//! declarations and baseline refusals; full audit/tool-loop matrix lives in
//! `crates/a2a-protocol-sdk/tests/profiles/regulated.rs`).

use crate::profile::{ExternalControl, Profile};
use crate::{BearerTokenAuthInterceptor, RequestHandlerBuilder, agent_executor};

struct Idle;
agent_executor!(Idle, |_ctx, _q| async { Ok(()) });

fn refusal(b: RequestHandlerBuilder) -> String {
    match b.build() {
        Err(crate::error::ServerError::Config(m)) => m,
        other => panic!("expected a refusal, got {:?}", other.map(|_| ())),
    }
}

fn authenticated() -> BearerTokenAuthInterceptor {
    BearerTokenAuthInterceptor::with_labelled_tokens([("t", "alice")])
}

#[test]
fn a_blank_declaration_is_refused_without_any_profile() {
    let why = refusal(
        RequestHandlerBuilder::new(Idle)
            .without_agent_card()
            .declare_external_control(ExternalControl::Backups, "  "),
    );
    assert!(
        why.contains("declaration of backups and restore says nothing"),
        "{why}"
    );
}

#[test]
fn regulated_data_is_refused_beside_local_development() {
    let why = refusal(
        RequestHandlerBuilder::new(Idle)
            .without_agent_card()
            .with_profile(Profile::LocalDevelopment)
            .with_profile(Profile::RegulatedData),
    );
    assert!(why.contains("RegulatedData"), "{why}");
}

#[test]
fn an_unauthenticated_handler_is_refused() {
    let why = refusal(
        RequestHandlerBuilder::new(Idle)
            .without_agent_card()
            .with_profile(Profile::RegulatedData),
    );
    assert!(why.contains("authenticating interceptor"), "{why}");
}

#[test]
fn without_audit_sink_the_profile_refuses() {
    let why = refusal(
        RequestHandlerBuilder::new(Idle)
            .without_agent_card()
            .with_profile(Profile::RegulatedData)
            .with_interceptor(authenticated()),
    );
    assert!(why.contains("audit") || why.contains("encryption"), "{why}");
}
