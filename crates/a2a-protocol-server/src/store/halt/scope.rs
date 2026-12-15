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
    /// One authenticated caller across every tenant (`AUD-P2-37`, EU AI Act
    /// Art. 14): stops a single misbehaving caller fleet-wide without halting
    /// other callers in the same tenant.
    ///
    /// Give one only once every replica sharing the halt store runs a version
    /// that understands `caller:` keys; an older replica fails closed to
    /// `HaltScope::All`.
    Caller(String),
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

    /// A halt of one authenticated caller across every tenant.
    #[must_use]
    pub fn caller(caller: impl Into<String>) -> Self {
        Self::Caller(caller.into())
    }

    /// Whether a halt of this scope stops the tasks of the job `root` in
    /// `tenant` (irrespective of caller identity).
    pub(crate) fn covers(&self, tenant: &str, root: &str) -> bool {
        self.covers_turn(tenant, root, None)
    }

    /// Whether a halt of this scope stops a turn of `root` in `tenant` run on
    /// behalf of `caller`.
    pub(crate) fn covers_turn(&self, tenant: &str, root: &str, caller: Option<&str>) -> bool {
        match self {
            Self::All => true,
            Self::Tenant(t) => t == tenant,
            Self::Root { tenant: t, root: r } => t == tenant && r == root,
            Self::Caller(c) => caller.is_some_and(|id| id == c),
        }
    }

    /// The audit chain a halt of this scope is recorded in: the tenant's,
    /// and `""` for [`HaltScope::All`] or [`HaltScope::Caller`].
    /// Logical audit chain name covering this halt scope (`""` for all-tenant
    /// or caller-wide halts, or the tenant name for tenant/root halts).
    #[must_use]
    pub fn chain(&self) -> &str {
        match self {
            Self::All | Self::Caller(_) => "",
            Self::Tenant(t) | Self::Root { tenant: t, .. } => t,
        }
    }
}
