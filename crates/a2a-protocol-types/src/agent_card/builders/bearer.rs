// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The card helper for the common authentication scheme (plan DVX-10).

use super::super::AgentCard;
use crate::security::SecurityRequirement;

impl AgentCard {
    /// Declares HTTP bearer authentication (spec §13.3) under `scheme_name`
    /// and requires it of the whole agent: adds the scheme to
    /// [`security_schemes`](AgentCard::security_schemes) and a requirement
    /// naming it, with no scopes, to
    /// [`security_requirements`](AgentCard::security_requirements). Schemes
    /// and requirements already set are kept; a scheme of the same name is
    /// replaced.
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
            .insert(
                name.clone(),
                crate::security::SecurityScheme::Http(
                    crate::security::HttpAuthSecurityScheme::new("Bearer"),
                ),
            );
        self.security_requirements
            .get_or_insert_with(Vec::new)
            .push(SecurityRequirement::new(std::collections::HashMap::from([
                (name, crate::security::StringList::new(Vec::new())),
            ])));
        self
    }
}
