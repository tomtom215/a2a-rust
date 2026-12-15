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

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, PoisonError, RwLock};
use std::time::Instant;

use opentelemetry::metrics::{Histogram, MeterProvider};
use opentelemetry::{KeyValue, StringValue};

use crate::call_span::{Peer, Status};

/// Maximum distinct `server.address` values recorded on
/// `rpc.client.call.duration` before overflow collapses to `_OTHER`.
const MAX_SERVER_ADDRESSES: usize = 64;

/// Maximum distinct `(server.address, server.port)` pairs recorded before
/// `server.port` is omitted to prevent single-host ephemeral port fan-out.
const MAX_SERVER_ENDPOINTS: usize = 64;

/// Maximum byte length of a `server.address` label recorded verbatim; longer
/// values collapse to `_OTHER`.
const MAX_SERVER_ADDRESS_LEN: usize = 128;

/// Monotonic identifier distinguishing [`BoundedAddresses`] instances so a
/// [`BoundedEndpoint`] pre-computed on [`Peer`] is only reused when it belongs
/// to the same cardinality budget.
static NEXT_BUDGET_ID: AtomicU64 = AtomicU64::new(1);

/// Pre-computed, cardinality-bounded `(server.address, server.port)` metric
/// labels cached on [`Peer`] at client build time so the per-RPC hot path
/// acquires no global lock and allocates no `String`.
#[derive(Clone, Debug)]
pub(crate) struct BoundedEndpoint {
    budget_id: u64,
    address: StringValue,
    port: Option<i64>,
}

/// Process-wide `server.address` cardinality budget shared by every
/// [`CallMetric::global`] client so ephemeral 10k+ pod fleets cannot explode
/// metric series across separate client instances.
static GLOBAL_ADDRESSES: LazyLock<Arc<BoundedAddresses>> =
    LazyLock::new(|| Arc::new(BoundedAddresses::new()));

struct BoundedAddresses {
    id: u64,
    state: Mutex<AddressState>,
}

#[derive(Default)]
struct AddressState {
    addresses: HashMap<String, StringValue>,
    endpoints: HashMap<String, HashSet<u16>>,
    endpoint_count: usize,
}

impl BoundedAddresses {
    fn new() -> Self {
        Self {
            id: NEXT_BUDGET_ID.fetch_add(1, Ordering::Relaxed),
            state: Mutex::new(AddressState::default()),
        }
    }

    /// Returns a cardinality-bounded [`BoundedEndpoint`]. When `raw` overflows
    /// the cardinality or byte-length cap, returns `("_OTHER", None)`. When
    /// the `(address, port)` pair overflows [`MAX_SERVER_ENDPOINTS`],
    /// `server.port` is omitted so ephemeral ports on one host cannot explode
    /// cardinality.
    fn record_endpoint(&self, raw: &str, port: Option<u16>) -> BoundedEndpoint {
        if raw.len() > MAX_SERVER_ADDRESS_LEN {
            return BoundedEndpoint {
                budget_id: self.id,
                address: StringValue::from("_OTHER"),
                port: None,
            };
        }
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let addr_val = if let Some(interned) = state.addresses.get(raw) {
            Some(interned.clone())
        } else if state.addresses.len() < MAX_SERVER_ADDRESSES {
            let owned = raw.to_owned();
            let val = StringValue::from(owned.clone());
            state.addresses.insert(owned, val.clone());
            Some(val)
        } else {
            None
        };
        let keep_port = if addr_val.is_some() {
            port.filter(|&p| {
                if let Some(ports) = state.endpoints.get(raw)
                    && ports.contains(&p)
                {
                    return true;
                }
                if state.endpoint_count < MAX_SERVER_ENDPOINTS {
                    let inserted = state.endpoints.entry(raw.to_owned()).or_default().insert(p);
                    if inserted {
                        state.endpoint_count += 1;
                    }
                    true
                } else {
                    false
                }
            })
        } else {
            None
        };
        drop(state);
        match addr_val {
            Some(address) => BoundedEndpoint {
                budget_id: self.id,
                address,
                port: keep_port.map(i64::from),
            },
            None => BoundedEndpoint {
                budget_id: self.id,
                address: StringValue::from("_OTHER"),
                port: None,
            },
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
            addresses: Arc::new(BoundedAddresses::new()),
            fixed: Some(histogram(meter)),
        }
    }

    /// Pre-computes and caches the cardinality-bounded `(server.address,
    /// server.port)` labels onto `peer` at client build time so every call on
    /// that client avoids locking [`GLOBAL_ADDRESSES`] and allocating strings.
    pub(crate) fn bind_peer(&self, peer: &mut Peer) {
        peer.metric_endpoint = peer
            .address
            .as_deref()
            .map(|address| self.addresses.record_endpoint(address, peer.port));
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
        let mut attributes: [KeyValue; 6] = [
            KeyValue::new("rpc.system.name", system),
            KeyValue::new("rpc.method", method),
            KeyValue::new("", ""),
            KeyValue::new("", ""),
            KeyValue::new("", ""),
            KeyValue::new("", ""),
        ];
        let mut len = 2;
        if let Some(code) = status.code {
            attributes[len] = KeyValue::new("rpc.status_code", code);
            len += 1;
        }
        if let Some(error) = status.error {
            attributes[len] = KeyValue::new("error.type", error);
            len += 1;
        }
        let endpoint = match &peer.metric_endpoint {
            Some(cached) if cached.budget_id == self.addresses.id => Some(cached.clone()),
            _ => peer
                .address
                .as_deref()
                .map(|address| self.addresses.record_endpoint(address, peer.port)),
        };
        if let Some(endpoint) = endpoint {
            attributes[len] = KeyValue::new("server.address", endpoint.address);
            len += 1;
            if let Some(port) = endpoint.port {
                attributes[len] = KeyValue::new("server.port", port);
                len += 1;
            }
        }
        self.current()
            .record(started.elapsed().as_secs_f64(), &attributes[..len]);
    }
}

#[cfg(test)]
mod cardinality_tests;
#[cfg(test)]
mod tests;
