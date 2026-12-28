// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The turn's job on the executor span.

use a2a_protocol_extensions::lineage::Lineage;

use super::ExecutorSpan;

impl ExecutorSpan {
    /// Records the turn's job as `a2a.lineage.root` and `a2a.lineage.depth`.
    /// On the span only: an id per job on a metric label would be unbounded
    /// cardinality.
    pub fn record_lineage(&self, lineage: &Lineage) {
        self.span.record("a2a.lineage.root", lineage.root.as_str());
        self.span.record("a2a.lineage.depth", lineage.depth);
    }
}
