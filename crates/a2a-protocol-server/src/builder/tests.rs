// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Unit tests for [`RequestHandlerBuilder`], grouped configs, and extension advertisement.

use a2a_protocol_extensions::idempotency;

use super::*;
use crate::agent_executor;

struct TestExecutor;

agent_executor!(TestExecutor, |_ctx, _queue| async { Ok(()) });

#[test]
fn builder_defaults_build_ok() {
    let handler = RequestHandlerBuilder::new(TestExecutor)
        .without_agent_card()
        .build();
    let h = handler.expect("default builder should succeed");
    assert!(
        h.tenant_resolver().is_none(),
        "default builder should have no tenant resolver"
    );
    assert!(
        h.tenant_config().is_none(),
        "default builder should have no tenant config"
    );
}

#[test]
fn build_refuses_turn_claim_timing_a_renewal_cannot_keep_alive() {
    let build = |ttl, every| {
        RequestHandlerBuilder::new(TestExecutor)
            .without_agent_card()
            .with_turn_claims(crate::store::InMemoryTurnClaims::new())
            .with_turn_claim_timing(ttl, every)
            .build()
    };
    let min = crate::handler::MIN_TURN_CLAIM_TTL;
    assert_eq!(
        min,
        Duration::from_secs(3),
        "the cases below are written for it"
    );
    assert!(build(min, min / 3).is_ok());
    assert!(build(Duration::from_millis(2999), Duration::from_millis(500)).is_err());
    assert!(build(min, Duration::ZERO).is_err());
    assert!(build(min, min / 3 + Duration::from_millis(1)).is_err());
}

/// Claims kept apart from a store that fences its writes against its own
/// would refuse every write, so `build` refuses the combination.
#[cfg(feature = "sqlite")]
#[tokio::test]
async fn build_refuses_foreign_turn_claims_over_a_store_with_its_own() {
    let store = crate::store::SqliteTaskStore::new("sqlite::memory:")
        .await
        .expect("store");
    let err = RequestHandlerBuilder::new(TestExecutor)
        .without_agent_card()
        .with_task_store(store)
        .with_turn_claims(crate::store::InMemoryTurnClaims::new())
        .build()
        .expect_err("foreign claims over a fenced store");
    assert!(err.to_string().contains("drop with_turn_claims"), "{err}");
}

#[test]
fn builder_zero_executor_timeout_errors() {
    let result = RequestHandlerBuilder::new(TestExecutor)
        .without_agent_card()
        .with_executor_timeout(Duration::ZERO)
        .build();
    assert!(result.is_err());
}

/// Spec §8.1: an A2A server MUST make an agent card available, so a
/// handler with none is refused, naming both ways out.
#[test]
fn build_refuses_a_handler_without_an_agent_card() {
    let err = RequestHandlerBuilder::new(TestExecutor)
        .build()
        .expect_err("no card and no opt-out");
    let why = err.to_string();
    assert!(why.contains("spec §8.1"), "{why}");
    assert!(why.contains("with_agent_card(card)"), "{why}");
    assert!(why.contains("without_agent_card()"), "{why}");
}

/// Spec §3.3.4: a card that declares push notifications needs a sender to
/// keep that promise, so one with none is refused, naming the way out.
#[test]
fn build_refuses_a_card_declaring_push_without_a_sender() {
    let declaring = || {
        let mut card = unsigned_card();
        card.capabilities = card.capabilities.with_push_notifications(true);
        card
    };
    let err = RequestHandlerBuilder::new(TestExecutor)
        .with_agent_card(declaring())
        .build()
        .expect_err("push declared, no sender");
    let why = err.to_string();
    assert!(why.contains("spec §3.3.4"), "{why}");
    assert!(why.contains("with_push_sender(sender)"), "{why}");
    RequestHandlerBuilder::new(TestExecutor)
        .with_agent_card(declaring())
        .with_push_sender(crate::push::HttpPushSender::new())
        .build()
        .expect("push declared, sender wired");
}

/// `build_arc` is `build` in an `Arc`, and refuses what `build` refuses.
#[test]
fn build_arc_wraps_build_and_refuses_what_it_refuses() {
    let handler = RequestHandlerBuilder::new(TestExecutor)
        .without_agent_card()
        .build_arc()
        .expect("builds");
    assert_eq!(Arc::strong_count(&handler), 1);
    let err = RequestHandlerBuilder::new(TestExecutor)
        .build_arc()
        .expect_err("no card and no opt-out");
    assert!(err.to_string().contains("spec §8.1"), "{err}");
}

#[test]
fn without_agent_card_builds_a_handler_with_no_card() {
    let handler = RequestHandlerBuilder::new(TestExecutor)
        .without_agent_card()
        .build()
        .expect("opted out");
    assert!(handler.agent_card.is_none());
}

#[test]
fn a_card_needs_no_opt_out() {
    let handler = RequestHandlerBuilder::new(TestExecutor)
        .with_agent_card(unsigned_card())
        .build()
        .expect("a card is all it needs");
    assert!(handler.agent_card.is_some());
}

#[test]
fn builder_empty_agent_card_interfaces_errors() {
    use a2a_protocol_types::{AgentCapabilities, AgentCard};

    let card = {
        let mut assembled = AgentCard::new(
            "empty",
            "1.0",
            a2a_protocol_types::AgentInterface::jsonrpc(String::new()),
        );
        assembled.url = None;
        assembled.description = "No interfaces".into();
        assembled.supported_interfaces = vec![];
        assembled.provider = None;
        assembled.icon_url = None;
        assembled.documentation_url = None;
        assembled.capabilities = AgentCapabilities::none();
        assembled.security_schemes = None;
        assembled.security_requirements = None;
        assembled.default_input_modes = vec!["text/plain".into()];
        assembled.default_output_modes = vec!["text/plain".into()];
        assembled.skills = vec![
            a2a_protocol_types::AgentSkill::new("test", "Test", "A test skill").with_tags(["test"]),
        ];
        assembled.signatures = None;
        assembled
    };

    let result = RequestHandlerBuilder::new(TestExecutor)
        .with_agent_card(card)
        .build();
    assert!(result.is_err());
}

/// A security scheme's REQUIRED string, present but empty, is refused
/// like the card's own (`AgentCard::validate`).
#[test]
fn build_refuses_a_card_with_an_empty_required_scheme_field() {
    use a2a_protocol_types::security::{HttpAuthSecurityScheme, SecurityScheme};

    let card = |scheme: &str| {
        let mut card = crate::agent_card::caching::tests::minimal_agent_card();
        card.security_schemes = Some(std::collections::HashMap::from([(
            "bearer".to_owned(),
            SecurityScheme::Http(HttpAuthSecurityScheme::new(scheme.to_owned())),
        )]));
        card
    };
    RequestHandlerBuilder::new(TestExecutor)
        .with_agent_card(card("bearer"))
        .build()
        .expect("the control builds");
    let err = RequestHandlerBuilder::new(TestExecutor)
        .with_agent_card(card(""))
        .build()
        .expect_err("a card with an empty HTTP scheme built");
    assert!(
        err.to_string()
            .contains("httpAuthSecurityScheme needs a scheme"),
        "{err}"
    );
}

#[test]
fn builder_with_all_options() {
    use a2a_protocol_types::{AgentCapabilities, AgentCard, AgentInterface};

    let card = AgentCard::new(
        "test",
        "1.0",
        AgentInterface::new("http://localhost:8080", "JSONRPC").with_protocol_version("1.0.0"),
    )
    .with_description("Test agent")
    .with_input_modes(vec!["text/plain"])
    .with_output_modes(vec!["text/plain"])
    .with_skill(
        a2a_protocol_types::AgentSkill::new("test", "Test", "A test skill").with_tags(["test"]),
    )
    .with_capabilities(AgentCapabilities::none());

    let result = RequestHandlerBuilder::new(TestExecutor)
        .with_agent_card(card)
        .with_executor_timeout(Duration::from_secs(30))
        .with_event_queue_capacity(128)
        .with_max_event_size(1024 * 1024)
        .with_max_concurrent_streams(10)
        .with_handler_limits(HandlerLimits::default().with_max_id_length(2048))
        .build();
    let h = result.expect("builder with all options should succeed");
    assert!(h.tenant_resolver().is_none(), "no tenant resolver set");
}

#[test]
fn builder_with_tenant_resolver_and_config() {
    use crate::tenant_config::{PerTenantConfig, TenantLimits};
    use crate::tenant_resolver::HeaderTenantResolver;

    let handler = RequestHandlerBuilder::new(TestExecutor)
        .without_agent_card()
        .with_tenant_resolver(HeaderTenantResolver::default())
        .with_tenant_config(
            PerTenantConfig::builder()
                .default_limits(TenantLimits::builder().with_rate_limit_rps(100).build())
                .with_override(
                    "premium",
                    TenantLimits::builder().with_rate_limit_rps(1000).build(),
                )
                .build(),
        )
        .build();
    let handler = handler.expect("builder with tenant resolver and config should succeed");
    assert!(handler.tenant_resolver().is_some());
    assert!(handler.tenant_config().is_some());
    assert_eq!(
        handler
            .tenant_config()
            .unwrap()
            .get("premium")
            .rate_limit_rps,
        Some(1000)
    );
    assert_eq!(
        handler
            .tenant_config()
            .unwrap()
            .get("unknown")
            .rate_limit_rps,
        Some(100)
    );
}

#[test]
fn builder_without_tenant_fields() {
    let handler = RequestHandlerBuilder::new(TestExecutor)
        .without_agent_card()
        .build()
        .unwrap();
    assert!(handler.tenant_resolver().is_none());
    assert!(handler.tenant_config().is_none());
}

/// Regression (D4): the default builder must apply a concurrent-stream
/// ceiling — previously it was unlimited, letting an unauthenticated
/// caller allocate channels and spawn tasks without bound.
#[test]
fn builder_default_caps_concurrent_streams() {
    let handler = RequestHandlerBuilder::new(TestExecutor)
        .without_agent_card()
        .build()
        .unwrap();
    let debug = format!("{:?}", handler.event_queue_manager);
    assert!(
        debug.contains(&format!(
            "max_concurrent_queues: Some({DEFAULT_MAX_CONCURRENT_STREAMS})"
        )),
        "default builder should cap concurrent streams at \
         {DEFAULT_MAX_CONCURRENT_STREAMS}, got: {debug}"
    );
}

/// An explicit override still wins over the default.
#[test]
fn builder_max_concurrent_streams_override_wins() {
    let handler = RequestHandlerBuilder::new(TestExecutor)
        .without_agent_card()
        .with_max_concurrent_streams(7)
        .build()
        .unwrap();
    let debug = format!("{:?}", handler.event_queue_manager);
    assert!(
        debug.contains("max_concurrent_queues: Some(7)"),
        "explicit cap should override the default, got: {debug}"
    );
}

#[test]
fn builder_debug_does_not_panic() {
    let builder = RequestHandlerBuilder::new(TestExecutor).without_agent_card();
    let debug = format!("{builder:?}");
    assert!(debug.contains("RequestHandlerBuilder"));
    assert!(debug.contains(r#"agent_card: "without""#), "{debug}");
    let unset = format!("{:?}", RequestHandlerBuilder::new(TestExecutor));
    assert!(unset.contains(r#"agent_card: "unset""#), "{unset}");
    let card = format!(
        "{:?}",
        RequestHandlerBuilder::new(TestExecutor).with_agent_card(unsigned_card())
    );
    assert!(card.contains(r#"agent_card: "card""#), "{card}");
    // Where turn claims come from, by name: the store's, given, or off.
    assert!(unset.contains("turn_claims: FromStore"), "{unset}");
    let off = format!(
        "{:?}",
        RequestHandlerBuilder::new(TestExecutor).without_turn_claims()
    );
    assert!(off.contains("turn_claims: Off"), "{off}");
    let given = format!(
        "{:?}",
        RequestHandlerBuilder::new(TestExecutor)
            .with_turn_claims(crate::store::InMemoryTurnClaims::new())
    );
    assert!(given.contains("turn_claims: Given"), "{given}");
}

#[test]
fn builder_with_push_config_store_builds_ok() {
    use crate::push::InMemoryPushConfigStore;
    let result = RequestHandlerBuilder::new(TestExecutor)
        .without_agent_card()
        .with_push_config_store(InMemoryPushConfigStore::new())
        .build();
    let _h = result.expect("builder with push config store should succeed");
}

#[test]
fn builder_zero_max_id_length_errors() {
    let result = RequestHandlerBuilder::new(TestExecutor)
        .without_agent_card()
        .with_handler_limits(HandlerLimits::default().with_max_id_length(0))
        .build();
    assert!(result.is_err(), "zero max_id_length should be rejected");
}

#[test]
fn builder_zero_max_metadata_size_errors() {
    let result = RequestHandlerBuilder::new(TestExecutor)
        .without_agent_card()
        .with_handler_limits(HandlerLimits::default().with_max_metadata_size(0))
        .build();
    assert!(result.is_err(), "zero max_metadata_size should be rejected");
}

#[test]
fn builder_zero_push_delivery_timeout_errors() {
    let result = RequestHandlerBuilder::new(TestExecutor)
        .without_agent_card()
        .with_handler_limits(HandlerLimits::default().with_push_delivery_timeout(Duration::ZERO))
        .build();
    assert!(
        result.is_err(),
        "zero push_delivery_timeout should be rejected"
    );
}

/// The failure taxonomy is advertised unconditionally, because every
/// server classifies — unlike idempotency, whose advertisement is gated
/// on the store. Never `required`: a client that does not know the
/// extension reads the prose as before.
#[test]
fn the_failure_extension_is_advertised_and_never_required() {
    use a2a_protocol_extensions::failure::FAILURE_EXTENSION_URI;

    let card = a2a_protocol_types::agent_card::AgentCard::new(
        "t",
        "0.0.0",
        a2a_protocol_types::agent_card::AgentInterface::jsonrpc("http://127.0.0.1:1"),
    )
    .with_description("A test agent")
    .with_skill(
        a2a_protocol_types::AgentSkill::new("test", "Test", "A test skill").with_tags(["test"]),
    );
    let handler = RequestHandlerBuilder::new(TestExecutor)
        .with_agent_card(card)
        .build()
        .expect("handler");

    let entry = handler
        .agent_card
        .as_ref()
        .expect("a card was configured")
        .capabilities
        .extensions
        .as_ref()
        .expect("extensions")
        .iter()
        .find(|e| e.uri == FAILURE_EXTENSION_URI)
        .expect("the failure extension must be advertised");
    assert_eq!(entry.required, Some(false));
    assert!(
        entry.description.is_some(),
        "a bare URI tells a reader nothing"
    );
}

/// An operator's own declaration wins, `required` included — the same
/// rule idempotency follows.
#[test]
fn an_operators_own_failure_declaration_is_left_alone() {
    use a2a_protocol_extensions::failure::FAILURE_EXTENSION_URI;
    use a2a_protocol_types::extensions::AgentExtension;

    let mut card = a2a_protocol_types::agent_card::AgentCard::new(
        "t",
        "0.0.0",
        a2a_protocol_types::agent_card::AgentInterface::jsonrpc("http://127.0.0.1:1"),
    )
    .with_description("A test agent")
    .with_skill(
        a2a_protocol_types::AgentSkill::new("test", "Test", "A test skill").with_tags(["test"]),
    );
    let mut mine = AgentExtension::new(FAILURE_EXTENSION_URI);
    mine.required = Some(true);
    mine.description = Some("mine".to_owned());
    card.capabilities.extensions = Some(vec![mine]);

    let handler = RequestHandlerBuilder::new(TestExecutor)
        .with_agent_card(card)
        .build()
        .expect("handler");

    let entries: Vec<_> = handler
        .agent_card
        .as_ref()
        .expect("card")
        .capabilities
        .extensions
        .as_ref()
        .expect("extensions")
        .iter()
        .filter(|e| e.uri == FAILURE_EXTENSION_URI)
        .collect();
    assert_eq!(entries.len(), 1, "the entry must not be duplicated");
    assert_eq!(entries[0].required, Some(true));
    assert_eq!(entries[0].description.as_deref(), Some("mine"));
}

/// Builds a card an operator would sign: no extensions declared.
fn unsigned_card() -> a2a_protocol_types::agent_card::AgentCard {
    a2a_protocol_types::agent_card::AgentCard::new(
        "t",
        "0.0.0",
        a2a_protocol_types::agent_card::AgentInterface::jsonrpc("http://127.0.0.1:1"),
    )
    .with_description("A test agent")
    .with_skill(
        a2a_protocol_types::AgentSkill::new("test", "Test", "A test skill").with_tags(["test"]),
    )
}

fn a_signature() -> a2a_protocol_types::extensions::AgentCardSignature {
    a2a_protocol_types::extensions::AgentCardSignature::new(
        "eyJhbGciOiJFUzI1NiJ9".to_owned(),
        "c2ln".to_owned(),
    )
}

/// The defect this guards: `build()` used to append its advertisements to
/// whatever card it was handed. `canonicalize_card` strips only
/// `signatures`, so those appends land inside the signed bytes and every
/// client that verifies the served card fails — with nothing on this side
/// to notice. Refusing names the fix instead of shipping a broken card.
#[test]
fn a_signed_card_missing_an_advertisement_is_refused_not_edited() {
    let mut card = unsigned_card();
    card.signatures = Some(vec![a_signature()]);

    let err = RequestHandlerBuilder::new(TestExecutor)
        .with_agent_card(card)
        .build()
        .expect_err("a signed card that would be edited must not build");

    let msg = err.to_string();
    assert!(
        msg.contains(a2a_protocol_extensions::failure::FAILURE_EXTENSION_URI),
        "the error must name the extension to declare: {msg}"
    );
    assert!(
        msg.contains("signature"),
        "the error must say why refusing is right: {msg}"
    );
}

/// The other side of the same rule: a signed card that already declares
/// everything this server advertises has nothing to append, so it builds
/// and is served byte-identical to what was signed.
#[test]
fn a_signed_card_that_declares_everything_is_served_unchanged() {
    use a2a_protocol_types::extensions::AgentExtension;

    let mut card = unsigned_card();
    card.capabilities.extensions = Some(vec![
        AgentExtension::new(idempotency::IDEMPOTENCY_EXTENSION_URI),
        AgentExtension::new(a2a_protocol_extensions::failure::FAILURE_EXTENSION_URI),
        AgentExtension::new(a2a_protocol_extensions::budget::BUDGET_EXTENSION_URI),
        AgentExtension::new(a2a_protocol_extensions::lineage::LINEAGE_EXTENSION_URI),
    ]);
    card.signatures = Some(vec![a_signature()]);

    let signed = serde_json::to_value(&card).expect("serialize");

    let handler = RequestHandlerBuilder::new(TestExecutor)
        .with_agent_card(card)
        .build()
        .expect("a fully-declared signed card must build");

    let served =
        serde_json::to_value(handler.agent_card.as_ref().expect("card")).expect("serialize");

    assert_eq!(
        signed, served,
        "the served card must be what was signed, field for field"
    );
}

/// `Some(vec![])` is not a signature. An empty list must not make the
/// server refuse a card nobody signed.
#[test]
fn an_empty_signature_list_does_not_count_as_signed() {
    let mut card = unsigned_card();
    card.signatures = Some(Vec::new());

    let handler = RequestHandlerBuilder::new(TestExecutor)
        .with_agent_card(card)
        .build()
        .expect("an unsigned card still gets its advertisements");

    assert!(
        handler
            .agent_card
            .as_ref()
            .expect("card")
            .capabilities
            .extensions
            .as_ref()
            .is_some_and(|e| e
                .iter()
                .any(|x| x.uri == a2a_protocol_extensions::failure::FAILURE_EXTENSION_URI)),
        "the failure extension must still be advertised"
    );
}

#[test]
fn with_limits_matches_with_handler_limits_and_validates() {
    let handler = RequestHandlerBuilder::new(TestExecutor)
        .without_agent_card()
        .with_limits(HandlerLimits::default().with_max_id_length(128))
        .build()
        .expect("valid limits");
    assert_eq!(handler.limits.max_id_length, 128);

    let err = RequestHandlerBuilder::new(TestExecutor)
        .without_agent_card()
        .with_limits(HandlerLimits::default().with_max_id_length(0))
        .build()
        .expect_err("zero max_id_length must be refused");
    assert!(err.to_string().contains("max_id_length"), "{err}");
}

#[test]
fn multi_tenant_config_wires_resolver_limits_and_profile() {
    use crate::auth::ApiKeyAuthInterceptor;
    use crate::profile::Profile;
    use crate::tenant_config::{PerTenantConfig, TenantLimits};
    use crate::tenant_resolver::HeaderTenantResolver;

    let mt = MultiTenantConfig::new()
        .with_authorized_resolver(HeaderTenantResolver::new("x-tenant-id"))
        .with_per_tenant_config(
            PerTenantConfig::default()
                .with_default(TenantLimits::default().with_max_concurrent_tasks(Some(8))),
        )
        .require_resolved_tenant()
        .isolate_tasks_by_caller();
    assert!(format!("{mt:?}").contains("MultiTenantConfig"));

    let handler = RequestHandlerBuilder::new(TestExecutor)
        .without_agent_card()
        .with_interceptor(ApiKeyAuthInterceptor::new(["key-1"]))
        .with_multi_tenant(mt)
        .with_profile(Profile::MultiTenant)
        .build()
        .expect("MultiTenantConfig satisfies Profile::MultiTenant");
    assert!(handler.tenant_resolver().is_some());
    assert!(handler.tenant_config().is_some());
}

#[test]
fn governance_config_wires_approval_halt_lease_and_validates() {
    use std::time::Duration;

    use crate::approval::ApprovalGate;
    use crate::store::InMemoryLeaseStore;

    let gov = GovernanceConfig::new()
        .with_approval_gate(ApprovalGate::new().allowing_self_approval())
        .with_halt_poll_interval(Duration::from_secs(2))
        .with_lease_store(InMemoryLeaseStore::new())
        .with_max_lease_ttl(Duration::from_secs(300));
    assert!(format!("{gov:?}").contains("GovernanceConfig"));

    let handler = RequestHandlerBuilder::new(TestExecutor)
        .with_agent_card(unsigned_card())
        .with_governance(gov)
        .build()
        .expect("GovernanceConfig builds cleanly");
    let exts = handler
        .agent_card
        .as_ref()
        .expect("card")
        .capabilities
        .extensions
        .as_ref()
        .expect("extensions advertised");
    assert!(
        exts.iter()
            .any(|e| e.uri == a2a_protocol_extensions::approval::APPROVAL_EXTENSION_URI),
        "GovernanceConfig approval gate must advertise approval extension"
    );
    assert!(
        exts.iter()
            .any(|e| e.uri == a2a_protocol_extensions::lease::LEASE_EXTENSION_URI),
        "GovernanceConfig lease store must advertise lease extension"
    );

    // Invalid lease TTL via GovernanceConfig is rejected cleanly.
    let err = RequestHandlerBuilder::new(TestExecutor)
        .without_agent_card()
        .with_governance(
            GovernanceConfig::new()
                .with_lease_store(InMemoryLeaseStore::new())
                .with_max_lease_ttl(Duration::from_millis(1)),
        )
        .build()
        .expect_err("too-short max_lease_ttl must be refused");
    assert!(err.to_string().contains("longest lease"), "{err}");
}
