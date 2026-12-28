// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! OpenTelemetry `GenAI` semantic-convention spans and metrics for the tool loop.

#[cfg(all(test, feature = "otel"))]
pub(crate) mod test_reader;
mod tool;
#[cfg(feature = "otel")]
mod tool_metrics;

#[allow(unused_imports)]
pub use tool::{AgentRun, GenAiMeter, GenAiSpan, Reply};
