// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Convenience Agent Card builder helper for bearer-token authentication.

use super::super::AgentCard;
use crate::security::SecurityRequirement;

impl AgentCard {
    /// Declares HTTP bearer authentication (spec §13.3) under `scheme_name`
    /// and requires it of the whole agent.
    ///
    /// Adds the scheme to [`security_schemes`](AgentCard::security_schemes),
    /// unless a scheme is already declared under that name, which is kept as
    /// it is. Then requires it, with no scopes: a card with no requirement
    /// gets one naming it alone; a card with requirements gets it added to
    /// each of them. Requirements are alternatives, any one of which
    /// suffices, so adding bearer as an alternative of its own would let a
    /// caller present it instead of what the card required before: this
    /// never weakens an existing requirement, only adds to it.
    ///
    /// ```
    /// use a2a_protocol_types::agent_card::{AgentCard, AgentInterface};
    ///
    /// let card = AgentCard::new("agent", "1.0.0", AgentInterface::jsonrpc("https://a.example/"))
    ///     .with_bearer_auth("bearer");
    /// assert!(card.security_schemes.as_ref().is_some_and(|s| s.contains_key("bearer")));
    /// assert_eq!(card.security_requirements.as_ref().map(Vec::len), Some(1));
    /// ```
    #[must_use]
    pub fn with_bearer_auth(mut self, scheme_name: impl Into<String>) -> Self {
        let name = scheme_name.into();
        self.security_schemes
            .get_or_insert_with(Default::default)
            .entry(name.clone())
            .or_insert_with(|| {
                crate::security::SecurityScheme::Http(crate::security::HttpAuthSecurityScheme::new(
                    "Bearer",
                ))
            });
        let requirements = self.security_requirements.get_or_insert_with(Vec::new);
        if requirements.is_empty() {
            requirements.push(SecurityRequirement::new(std::collections::HashMap::new()));
        }
        for requirement in requirements {
            requirement
                .schemes
                .entry(name.clone())
                .or_insert_with(|| crate::security::StringList::new(Vec::new()));
        }
        self
    }
}
