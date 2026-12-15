// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The checks `build()` makes before it moves anything out of the builder,
//! each group a method, in the order `build()` calls them (ENG-09: `build()`
//! was one function of about 650 lines and a cognitive complexity of 54, the
//! highest in the most changed file; 2026-11-28). Moved as they were: what
//! each refuses, and which refusal comes first, are unchanged.

use super::{CardSetting, RequestHandlerBuilder, TurnClaimsChoice};
use crate::error::ServerResult;
use a2a_protocol_types::agent_card::AgentCard;

/// A card this server would publish, and what to call it in a refusal.
type Published<'a> = Option<(&'static str, &'a AgentCard)>;

impl RequestHandlerBuilder {
    /// Lease, turn-claim, event-queue and halt-poll settings.
    pub(super) fn check_settings(&self) -> ServerResult<()> {
        if self.lease_store.is_some() && self.max_lease_ttl < crate::handler::MIN_LEASE_TTL {
            return Err(crate::error::ServerError::Config(format!(
                "the longest lease must be at least {} ms",
                crate::handler::MIN_LEASE_TTL.as_millis()
            )));
        }
        if !matches!(self.turn_claims, TurnClaimsChoice::Off)
            && (self.turn_claim_ttl < crate::handler::MIN_TURN_CLAIM_TTL
                || self.turn_claim_renewal.is_zero()
                // Checked: three times a renewal near `Duration::MAX` does not
                // fit, and is more than any time to live.
                || self
                    .turn_claim_renewal
                    .checked_mul(3)
                    .is_none_or(|thrice| thrice > self.turn_claim_ttl))
        {
            return Err(crate::error::ServerError::Config(format!(
                "a turn claim's time to live must be at least {} ms, and its renewal \
                 interval more than zero and at most a third of it",
                crate::handler::MIN_TURN_CLAIM_TTL.as_millis()
            )));
        }
        if self.event_queue_capacity == Some(0) {
            return Err(crate::error::ServerError::Config(
                "the event queue capacity must be at least 1: a queue of 0 cannot hold \
                 the event an executor writes"
                    .to_owned(),
            ));
        }
        if self.halt_store.is_some() && self.halt_poll_interval.is_zero() {
            return Err(crate::error::ServerError::Config(
                "the halt poll interval must be greater than zero".to_owned(),
            ));
        }
        Ok(())
    }

    /// The cards this server would publish, each with what to call it.
    fn published_cards(&self) -> (Published<'_>, Published<'_>) {
        let public_card = match &self.agent_card {
            CardSetting::Card(card) => Some(("agent card", card.as_ref())),
            CardSetting::Unset | CardSetting::Without => None,
        };
        let extended_card = self
            .extended_agent_card
            .as_deref()
            .map(|card| ("extended agent card", card));
        (public_card, extended_card)
    }

    /// The agent cards this server would publish: valid, declaring what it
    /// can honour, and naming the authentication the chain enforces; then
    /// what they disclose and whether they agree with each other.
    pub(super) fn check_cards(&self) -> ServerResult<()> {
        // A card this server would publish must be valid: a name, and every
        // repeated field the proto marks REQUIRED non-empty (spec §5.7).
        // Until 2026-10-11 only the interface list was checked, so a card
        // with no skills or modes was served as it was; until 2026-10-12 a
        // security scheme's REQUIRED strings were not checked at all.
        // The extended card is checked the same way: a client that fetches it
        // reads its capabilities from then on (§3.1.11).
        let (public_card, extended_card) = self.published_cards();
        for (which, card) in public_card.into_iter().chain(extended_card) {
            if let Err(why) = card
                .validate()
                .and_then(|()| card.validate_security_schemes())
            {
                return Err(crate::error::ServerError::Config(format!(
                    "the {which} is not valid: {why}"
                )));
            }
            // Spec §3.3.4: a card that declares push notifications promises the
            // four push-config operations, and without a sender each of them
            // answers PushNotificationNotSupported. Until 2026-10-13 such a card
            // was served as it was.
            if card.capabilities.push_notifications == Some(true) && self.push_sender.is_none() {
                return Err(crate::error::ServerError::Config(format!(
                    "the {which} declares capabilities.pushNotifications, but no push \
                     sender is wired, so every push-config operation would answer \
                     PushNotificationNotSupported (spec §3.3.4): call with_push_sender(sender), \
                     or declare pushNotifications false"
                )));
            }
        }
        // Spec §3.3.2, §7.4, §13.3: the authentication the cards declare is
        // the authentication the chain enforces.
        crate::auth::declared::check(
            public_card.map(|(_, card)| card),
            extended_card.map(|(_, card)| card),
            &self.interceptors,
            self.auth_waivers.upstream,
        )
        .map_err(crate::error::ServerError::Config)?;
        self.check_card_disclosure_and_agreement()
    }

    /// A published card carries no credential, and the extended card's
    /// settings agree with the public card's; lints are reported.
    fn check_card_disclosure_and_agreement(&self) -> ServerResult<()> {
        let (public_card, extended_card) = self.published_cards();
        let cards: Vec<&AgentCard> = public_card
            .into_iter()
            .chain(extended_card)
            .map(|(_, card)| card)
            .collect();
        // Spec §14, §13.3: a credential in a published card is disclosed.
        for (which, card) in public_card.into_iter().chain(extended_card) {
            let leaked = crate::agent_card::card_credentials(card);
            if !leaked.is_empty() {
                return Err(crate::error::ServerError::Config(format!(
                    "the {which} carries a credential in a URL ({}): a card is served to \
                     whoever asks, so it would be disclosed (spec §14: the card SHOULD NOT \
                     include sensitive credentials); move it out of the card",
                    leaked.join(", ")
                )));
            }
        }
        // Legal, but likely wrong: reported, not refused (`agent_card::lint`).
        for card in &cards {
            for _warning in crate::agent_card::card_warnings(card) {
                trace_warn!(warning = %_warning, "agent card");
            }
        }
        if self.extended_card_provider.is_some() && extended_card.is_none() {
            return Err(crate::error::ServerError::Config(
                "an extended card provider is set, but no extended card: the provider \
                 chooses each caller's card from the one set with with_extended_agent_card, \
                 so set that card too"
                    .to_owned(),
            ));
        }
        if let (Some((_, public)), Some(_)) = (public_card, extended_card)
            && public.capabilities.extended_agent_card != Some(true)
        {
            return Err(crate::error::ServerError::Config(
                "an extended agent card is set, but the agent card does not declare \
                 capabilities.extendedAgentCard, so GetExtendedAgentCard answers \
                 UnsupportedOperation and the extended card is never served \
                 (spec §3.1.11): declare extendedAgentCard true, or drop the extended card"
                    .to_owned(),
            ));
        }
        Ok(())
    }

    /// Each profile asked for, contradictions first.
    pub(super) fn check_profiles(&self) -> ServerResult<()> {
        // Two profiles that contradict each other are named before either one's
        // requirements.
        self.check_local_and_durable()?;
        self.check_declarations_and_regulated()?;
        #[cfg(feature = "audit")]
        if self
            .profiles
            .contains(&crate::profile::ProfileKind::Auditable)
        {
            self.check_auditable()?;
        }
        if self
            .profiles
            .contains(&crate::profile::ProfileKind::Production)
        {
            self.check_production()?;
        }
        if self
            .profiles
            .contains(&crate::profile::ProfileKind::DelegatedFleet)
        {
            self.check_delegated_fleet()?;
        }
        if self
            .profiles
            .contains(&crate::profile::ProfileKind::MultiTenant)
        {
            self.check_multi_tenant()?;
        }
        Ok(())
    }

    /// The executor timeout and the handler limits that, at zero, fail every
    /// request.
    pub(super) fn check_limits(&self) -> ServerResult<()> {
        // Validate executor timeout is not zero.
        if let Some(timeout) = self.executor_timeout
            && timeout.is_zero()
        {
            return Err(crate::error::ServerError::Config(
                "executor timeout must be greater than zero".into(),
            ));
        }

        // Validate handler limits are sensible (zero values cause all requests to fail).
        if self.handler_limits.max_id_length == 0 {
            return Err(crate::error::ServerError::Config(
                "max_id_length must be greater than zero".into(),
            ));
        }
        if self.handler_limits.max_metadata_size == 0 {
            return Err(crate::error::ServerError::Config(
                "max_metadata_size must be greater than zero".into(),
            ));
        }
        if self.handler_limits.push_delivery_timeout.is_zero() {
            return Err(crate::error::ServerError::Config(
                "push_delivery_timeout must be greater than zero".into(),
            ));
        }
        Ok(())
    }
}
