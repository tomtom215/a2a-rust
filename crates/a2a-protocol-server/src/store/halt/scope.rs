// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! [`HaltScope`], what a halt applies to. It is the halt store's key, so it
//! lives with the store; the handler re-exports it where it was
//! (`crate::handler::HaltScope`), and the store no longer reaches up into the
//! handler for it (R-037).

/// What a halt applies to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum HaltScope {
    /// Every tenant, and a server that has none.
    All,
    /// One tenant; `""` is a server without tenants.
    Tenant(String),
    /// One job of one tenant: the tasks whose lineage root is `root`
    /// ([`a2a_protocol_extensions::lineage`], ADR 0034). A task sent without a
    /// lineage is the root of its own job, named by its `contextId`.
    ///
    /// Give one only once every replica sharing the halt store runs 0.16 or
    /// later: an older one cannot read the row (ADR 0034, amendment 8).
    Root {
        /// The job's tenant; `""` is a server without tenants.
        tenant: String,
        /// The job's lineage root.
        root: String,
    },
}

impl HaltScope {
    /// A halt of the job `root` in `tenant`.
    #[must_use]
    pub fn root(tenant: impl Into<String>, root: impl Into<String>) -> Self {
        Self::Root {
            tenant: tenant.into(),
            root: root.into(),
        }
    }

    /// Whether a halt of this scope stops the tasks of the job `root` in
    /// `tenant`.
    pub(crate) fn covers(&self, tenant: &str, root: &str) -> bool {
        match self {
            Self::All => true,
            Self::Tenant(t) => t == tenant,
            Self::Root { tenant: t, root: r } => t == tenant && r == root,
        }
    }

    /// The audit chain a halt of this scope is recorded in: the tenant's,
    /// and `""` for [`HaltScope::All`].
    #[cfg(feature = "audit")]
    pub(crate) fn chain(&self) -> &str {
        match self {
            Self::All => "",
            Self::Tenant(t) | Self::Root { tenant: t, .. } => t,
        }
    }
}
