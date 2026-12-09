// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! `rpc.client.call.duration`: the client's half of the server's
//! `rpc.server.call.duration` (ADR 0013).
//!
//! The semantic conventions' `docs/rpc/rpc-metrics.md` (at `55c98cf`): a
//! histogram in `s` with the same advisory buckets as the server's, carrying
//! `rpc.system.name` (Required), `rpc.method`, `rpc.status_code`,
//! `error.type` "if and only if the operation failed", and `server.address`
//! and `server.port` (Conditionally Required on the client, if available).
//! Its value "SHOULD be the same as the RPC client span duration", so a
//! streaming call is measured until its stream is dropped, as its span is.
//!
//! It records through the global meter provider as it stands at each call —
//! the one `Telemetry` installs — under the meter `a2a.client`, building the
//! histogram again when the process installs another, so a client built
//! before `Telemetry` records once it is installed (until 0.15 it recorded
//! nothing all its life). A call on a custom transport that names no
//! `rpc.system.name` ([`Transport::rpc_system`](crate::transport::Transport::rpc_system))
//! records nothing, since that attribute is required.

use std::collections::HashSet;
use std::sync::{Arc, LazyLock, Mutex, PoisonError, RwLock};
use std::time::Instant;

use opentelemetry::KeyValue;
use opentelemetry::metrics::{Histogram, MeterProvider};

use crate::call_span::{Peer, Status};

/// Maximum distinct `server.address` values recorded on
/// `rpc.client.call.duration` before overflow collapses to `_OTHER` (`F-027`).
const MAX_SERVER_ADDRESSES: usize = 64;

/// Maximum distinct `(server.address, server.port)` pairs recorded before
/// `server.port` is omitted to prevent single-host ephemeral port fan-out.
const MAX_SERVER_ENDPOINTS: usize = 64;

/// Maximum byte length of a `server.address` label recorded verbatim; longer
/// values collapse to `_OTHER`.
const MAX_SERVER_ADDRESS_LEN: usize = 128;

/// Process-wide `server.address` cardinality budget shared by every
/// [`CallMetric::global`] client so ephemeral 10k+ pod fleets cannot explode
/// metric series across separate client instances.
static GLOBAL_ADDRESSES: LazyLock<Arc<BoundedAddresses>> =
    LazyLock::new(|| Arc::new(BoundedAddresses::default()));

#[derive(Default)]
struct BoundedAddresses {
    state: Mutex<AddressState>,
}

#[derive(Default)]
struct AddressState {
    addresses: HashSet<String>,
    endpoints: HashSet<(String, u16)>,
}

impl BoundedAddresses {
    /// Returns `(address_label, bounded_port)`. When `address` overflows the
    /// cardinality or byte-length cap, returns `("_OTHER", None)`. When the
    /// `(address, port)` pair overflows [`MAX_SERVER_ENDPOINTS`], `server.port`
    /// is omitted so ephemeral ports on one host cannot explode cardinality.
    fn record(&self, raw: &str, port: Option<u16>) -> (String, Option<u16>) {
        if raw.len() > MAX_SERVER_ADDRESS_LEN {
            return ("_OTHER".to_owned(), None);
        }
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let addr_ok = state.addresses.contains(raw)
            || (state.addresses.len() < MAX_SERVER_ADDRESSES
                && state.addresses.insert(raw.to_owned()));
        let keep_port = if addr_ok {
            port.filter(|&p| {
                state.endpoints.iter().any(|(h, ep)| h == raw && *ep == p)
                    || (state.endpoints.len() < MAX_SERVER_ENDPOINTS
                        && state.endpoints.insert((raw.to_owned(), p)))
            })
        } else {
            None
        };
        drop(state);
        if addr_ok {
            (raw.to_owned(), keep_port)
        } else {
            ("_OTHER".to_owned(), None)
        }
    }
}

/// The conventions' advisory buckets for both call-duration histograms
/// (`docs/rpc/rpc-metrics.md` at `55c98cf`): 0.1 ms to 100 s, as the
/// server's `RPC_DURATION_BUCKETS`.
const BUCKETS: [f64; 13] = [
    0.0001, 0.0005, 0.001, 0.005, 0.01, 0.05, 0.1, 0.5, 1.0, 5.0, 10.0, 50.0, 100.0,
];

/// The provider a histogram was built from, and the histogram.
type Bound = (Arc<dyn MeterProvider + Send + Sync>, Histogram<f64>);

/// The client's `rpc.client.call.duration` histogram, on the global provider
/// as it is at each call. The provider it was last built from is kept, so
/// its address cannot be reused by another and mistaken for it.
#[derive(Clone)]
pub struct CallMetric {
    bound: Arc<RwLock<Option<Bound>>>,
    addresses: Arc<BoundedAddresses>,
    /// A histogram a test gave, recorded to instead of the global's.
    #[cfg(test)]
    fixed: Option<Histogram<f64>>,
}

impl std::fmt::Debug for CallMetric {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CallMetric").finish_non_exhaustive()
    }
}

/// The histogram, from `meter`.
fn histogram(meter: &opentelemetry::metrics::Meter) -> Histogram<f64> {
    meter
        .f64_histogram("rpc.client.call.duration")
        .with_description("Measures the duration of an outgoing Remote Procedure Call (RPC).")
        .with_unit("s")
        .with_boundaries(BUCKETS.to_vec())
        .build()
}

impl CallMetric {
    /// The histogram, from the global meter provider as it stands at each
    /// call.
    pub(crate) fn global() -> Self {
        Self {
            bound: Arc::new(RwLock::new(None)),
            addresses: Arc::clone(&GLOBAL_ADDRESSES),
            #[cfg(test)]
            fixed: None,
        }
    }

    /// The histogram, from `meter`, for a test (with an isolated cardinality
    /// budget so parallel tests do not contend on `GLOBAL_ADDRESSES`).
    #[cfg(test)]
    pub(crate) fn from_meter(meter: &opentelemetry::metrics::Meter) -> Self {
        Self {
            bound: Arc::new(RwLock::new(None)),
            addresses: Arc::new(BoundedAddresses::default()),
            fixed: Some(histogram(meter)),
        }
    }

    /// The histogram to record to now.
    fn current(&self) -> Histogram<f64> {
        #[cfg(test)]
        if let Some(h) = &self.fixed {
            return h.clone();
        }
        let bound = &self.bound;
        let provider = opentelemetry::global::meter_provider();
        if let Ok(slot) = bound.read()
            && let Some((built_from, h)) = slot.as_ref()
            && Arc::ptr_eq(built_from, &provider)
        {
            return h.clone();
        }
        let h = histogram(&provider.meter("a2a.client"));
        if let Ok(mut slot) = bound.write() {
            *slot = Some((provider, h.clone()));
        }
        h
    }

    /// Records one call of `method` — fully qualified, as `rpc.method` — to
    /// `peer`, begun at `started`, which ended with `status`.
    pub(crate) fn record(
        &self,
        peer: &Peer,
        method: &'static str,
        started: Instant,
        status: &Status,
    ) {
        let Some(system) = peer.system else {
            return;
        };
        let mut attributes = Vec::with_capacity(6);
        attributes.push(KeyValue::new("rpc.system.name", system));
        attributes.push(KeyValue::new("rpc.method", method));
        if let Some(code) = &status.code {
            attributes.push(KeyValue::new("rpc.status_code", code.clone()));
        }
        if let Some(error) = &status.error {
            attributes.push(KeyValue::new("error.type", error.clone()));
        }
        if let Some(address) = &peer.address {
            let (bounded, bounded_port) = self.addresses.record(address, peer.port);
            attributes.push(KeyValue::new("server.address", bounded));
            if let Some(port) = bounded_port {
                attributes.push(KeyValue::new("server.port", i64::from(port)));
            }
        }
        self.current()
            .record(started.elapsed().as_secs_f64(), &attributes);
    }
}

#[cfg(test)]
mod cardinality_tests;
#[cfg(test)]
mod tests;
