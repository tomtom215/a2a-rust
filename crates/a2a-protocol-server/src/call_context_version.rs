// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Protocol-version accessors for [`CallContext`](super::CallContext).

use a2a_protocol_types::ProtocolVersion;

use super::CallContext;

impl CallContext {
    /// Returns the strictly parsed [`ProtocolVersion`] negotiated for this
    /// call (spec §3.6).
    ///
    /// Defaults to [`ProtocolVersion::V1_0`] when the context is built
    /// directly without an explicit version.
    #[must_use]
    pub const fn protocol_version(&self) -> ProtocolVersion {
        self.protocol_version
    }

    /// Sets the negotiated [`ProtocolVersion`] for this call.
    #[must_use]
    pub const fn with_protocol_version(mut self, protocol_version: ProtocolVersion) -> Self {
        self.protocol_version = protocol_version;
        self
    }
}
