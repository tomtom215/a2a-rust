// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Which endpoint a call goes to (ADR 0050 decisions 2 and 4).
//!
//! The fewest calls in flight wins; a tie goes to the endpoint chosen
//! longest ago, so calls one after another go round the set in turn. The
//! count in flight is the origin's: on a pool it counts every client's calls.
//!
//! Ejected endpoints are out of rotation, but no more than
//! `max_ejected_percent` of the set (rounded down) at once: past that, the
//! ejected endpoints whose ejection ends soonest come back as *forced*
//! choices.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use tokio::time::Instant;

use super::members::Member;
use crate::error::ClientError;
use crate::origin::{Standing, Ticket};

/// A chosen endpoint and what the call to it is for its ejection state.
#[derive(Debug)]
pub struct Choice {
    pub member: Arc<Member>,
    pub ticket: Ticket,
}

/// How many of `n` endpoints may be out of rotation at once.
pub const fn max_out(n: usize, percent: u8) -> usize {
    n * percent as usize / 100
}

/// Chooses an endpoint of `set` other than `exclude`.
///
/// # Errors
///
/// [`ClientError::CircuitOpen`] when every endpoint other than `exclude` is
/// out of rotation and none may come back (`name` names the set); with
/// `exclude` set and nothing else to choose, the same.
#[cfg(test)]
pub fn choose(
    set: &[Arc<Member>],
    exclude: Option<&Arc<Member>>,
    max_ejected_percent: u8,
    name: &str,
    now: Instant,
) -> Result<Choice, ClientError> {
    choose_with_seed(set, exclude, max_ejected_percent, name, now, 0)
}

/// Chooses an endpoint of `set` other than `exclude`, using load-aware EWMA
/// Power-of-Two-Choices (P2C) whenever any endpoint has reported ORCA
/// `endpoint-load-metrics` (`F-016`), and falling back to deterministic
/// fewest-in-flight / oldest-picked selection otherwise.
pub fn choose_with_seed(
    set: &[Arc<Member>],
    exclude: Option<&Arc<Member>>,
    max_ejected_percent: u8,
    name: &str,
    now: Instant,
    seed: u64,
) -> Result<Choice, ClientError> {
    let ejected_count = set.iter().filter(|m| m.state.is_ejected(now)).count();
    let allowed_out = max_out(set.len(), max_ejected_percent);
    let back = ejected_count.saturating_sub(allowed_out);

    if set.iter().any(|m| m.state.has_load_signal()) {
        return choose_p2c_ewma(set, exclude, back, name, now, seed);
    }

    // Zero-allocation fast path: no forced-ejected recovery needed and the
    // endpoint set fits in a stack bitmask (covers typical production pools
    // without allocating any temporary `Vec`s per call).
    if back == 0 && set.len() <= u64::BITS as usize {
        if let Some(choice) = choose_fast(set, exclude, now) {
            return Ok(choice);
        }
        return Err(circuit_open(set, exclude, name, now));
    }

    choose_with_forced(set, exclude, back, name, now)
}

/// Load-aware EWMA Power-of-Two-Choices (P2C) selection: draws two distinct
/// eligible candidates and routes to the one with lower composite
/// `(ewma + base) * (1 + in_flight)` cost.
///
/// Uses stack storage for pools of up to 64 endpoints (zero per-RPC `Vec`
/// allocations) and defaults unsampled cold replicas to the peer-set median
/// EWMA (falling back to `0.5`) so newly joined replicas do not attract a
/// cold-start thundering herd before their first load report arrives.
fn choose_p2c_ewma(
    set: &[Arc<Member>],
    exclude: Option<&Arc<Member>>,
    back: usize,
    name: &str,
    now: Instant,
    seed: u64,
) -> Result<Choice, ClientError> {
    if set.len() <= u64::BITS as usize {
        choose_p2c_ewma_stack(set, exclude, back, name, now, seed)
    } else {
        choose_p2c_ewma_heap(set, exclude, back, name, now, seed)
    }
}

/// Default utilization assigned to an unsampled cold replica when no peer in
/// the set currently yields a finite EWMA reading.
const DEFAULT_COLD_EWMA: f64 = 0.5;

/// Computes the median of a non-empty sorted slice of finite `f64` values.
fn median_sorted(values: &[f64]) -> f64 {
    let len = values.len();
    let mid = len / 2;
    if len.is_multiple_of(2) {
        f64::midpoint(values[mid - 1], values[mid])
    } else {
        values[mid]
    }
}

/// Stack-allocated EWMA P2C selection for pools up to 64 endpoints (zero heap
/// allocations on the hot path).
fn choose_p2c_ewma_stack(
    set: &[Arc<Member>],
    exclude: Option<&Arc<Member>>,
    back: usize,
    name: &str,
    now: Instant,
    seed: u64,
) -> Result<Choice, ClientError> {
    let forced_mask = forced_ejected_mask(set, back, now);

    // Compute peer-set median EWMA from sampled non-ejected peers first (or
    // all sampled peers if only ejected peers have readings), on the stack.
    let mut healthy_samples = [0.0f64; 64];
    let mut healthy_len = 0usize;
    let mut all_samples = [0.0f64; 64];
    let mut all_len = 0usize;

    let mut candidates = [0usize; 64];
    let mut cand_len = 0usize;

    for (idx, member) in set.iter().enumerate() {
        let is_ejected = member.state.is_ejected(now);
        if let Some(ewma) = member.state.ewma_load(now) {
            all_samples[all_len] = ewma;
            all_len += 1;
            if !is_ejected {
                healthy_samples[healthy_len] = ewma;
                healthy_len += 1;
            }
        }
        if exclude.is_some_and(|x| Arc::ptr_eq(member, x)) {
            continue;
        }
        let is_forced = (forced_mask & (1u64 << idx)) != 0;
        if is_forced || !is_ejected {
            candidates[cand_len] = idx;
            cand_len += 1;
        }
    }

    let default_ewma = if healthy_len > 0 {
        healthy_samples[..healthy_len].sort_unstable_by(f64::total_cmp);
        median_sorted(&healthy_samples[..healthy_len])
    } else if all_len > 0 {
        all_samples[..all_len].sort_unstable_by(f64::total_cmp);
        median_sorted(&all_samples[..all_len])
    } else {
        DEFAULT_COLD_EWMA
    };

    let mut rng = seed.wrapping_add(0xD1B5_4A32_D192_ED03);
    while cand_len > 0 {
        let pos = pick_p2c_stack_pos(
            set,
            &candidates[..cand_len],
            forced_mask,
            default_ewma,
            now,
            &mut rng,
        );
        let member_idx = candidates[pos];
        cand_len -= 1;
        candidates[pos] = candidates[cand_len];
        let member = &set[member_idx];
        if (forced_mask & (1u64 << member_idx)) != 0 {
            return Ok(Choice {
                member: Arc::clone(member),
                ticket: Ticket::Forced,
            });
        }
        if let Standing::Available(ticket) = member.state.standing(now) {
            return Ok(Choice {
                member: Arc::clone(member),
                ticket,
            });
        }
    }
    Err(circuit_open(set, exclude, name, now))
}

/// Bitmask of the `back` ejected members whose ejection ends soonest (for
/// `set.len() <= 64`, completely on the stack).
fn forced_ejected_mask(set: &[Arc<Member>], back: usize, now: Instant) -> u64 {
    if back == 0 {
        return 0;
    }
    let mut ejected = [0usize; 64];
    let mut len = 0usize;
    for (idx, m) in set.iter().enumerate() {
        if m.state.is_ejected(now) {
            ejected[len] = idx;
            len += 1;
        }
    }
    ejected[..len]
        .sort_unstable_by_key(|&idx| set[idx].state.ejected_until().unwrap_or(now).max(now));
    let mut mask = 0u64;
    for &idx in &ejected[..back.min(len)] {
        mask |= 1u64 << idx;
    }
    mask
}

fn pick_p2c_stack_pos(
    set: &[Arc<Member>],
    candidates: &[usize],
    forced_mask: u64,
    default_ewma: f64,
    now: Instant,
    rng: &mut u64,
) -> usize {
    let len = candidates.len();
    if len <= 1 {
        return 0;
    }
    let (i, j) = if len == 2 {
        (0, 1)
    } else {
        #[allow(clippy::cast_possible_truncation)]
        let i = (splitmix64(rng) as usize) % len;
        #[allow(clippy::cast_possible_truncation)]
        let offset = 1 + ((splitmix64(rng) as usize) % (len - 1));
        (i, (i + offset) % len)
    };
    let idx_i = candidates[i];
    let idx_j = candidates[j];
    let forced_i = (forced_mask & (1u64 << idx_i)) != 0;
    let forced_j = (forced_mask & (1u64 << idx_j)) != 0;
    if load_cost(&set[idx_i], forced_i, default_ewma, now)
        <= load_cost(&set[idx_j], forced_j, default_ewma, now)
    {
        i
    } else {
        j
    }
}

/// Heap-backed EWMA P2C fallback for pools larger than 64 endpoints.
fn choose_p2c_ewma_heap(
    set: &[Arc<Member>],
    exclude: Option<&Arc<Member>>,
    back: usize,
    name: &str,
    now: Instant,
    seed: u64,
) -> Result<Choice, ClientError> {
    let mut healthy_samples = Vec::new();
    let mut all_samples = Vec::new();
    for m in set {
        if let Some(ewma) = m.state.ewma_load(now) {
            all_samples.push(ewma);
            if !m.state.is_ejected(now) {
                healthy_samples.push(ewma);
            }
        }
    }
    let default_ewma = if !healthy_samples.is_empty() {
        healthy_samples.sort_unstable_by(f64::total_cmp);
        median_sorted(&healthy_samples)
    } else if !all_samples.is_empty() {
        all_samples.sort_unstable_by(f64::total_cmp);
        median_sorted(&all_samples)
    } else {
        DEFAULT_COLD_EWMA
    };

    let others = |m: &&Arc<Member>| exclude.is_none_or(|x| !Arc::ptr_eq(m, x));
    let forced = forced_ejected(set, back, now);
    let mut candidates: Vec<(&Arc<Member>, bool)> = set
        .iter()
        .filter(others)
        .filter_map(|m| {
            let is_forced = forced.iter().any(|f| Arc::ptr_eq(f, m));
            (is_forced || !m.state.is_ejected(now)).then_some((m, is_forced))
        })
        .collect();
    let mut rng = seed.wrapping_add(0xD1B5_4A32_D192_ED03);
    while !candidates.is_empty() {
        let pick = pick_p2c_index(&candidates, default_ewma, now, &mut rng);
        let (member, is_forced) = candidates.swap_remove(pick);
        if is_forced {
            return Ok(Choice {
                member: Arc::clone(member),
                ticket: Ticket::Forced,
            });
        }
        if let Standing::Available(ticket) = member.state.standing(now) {
            return Ok(Choice {
                member: Arc::clone(member),
                ticket,
            });
        }
    }
    Err(circuit_open(set, exclude, name, now))
}

fn forced_ejected(set: &[Arc<Member>], back: usize, now: Instant) -> Vec<&Arc<Member>> {
    if back == 0 {
        return Vec::new();
    }
    let mut ejected: Vec<&Arc<Member>> = set.iter().filter(|m| m.state.is_ejected(now)).collect();
    ejected.sort_by_key(|m| m.state.ejected_until().unwrap_or(now).max(now));
    ejected.truncate(back);
    ejected
}

fn pick_p2c_index(
    candidates: &[(&Arc<Member>, bool)],
    default_ewma: f64,
    now: Instant,
    rng: &mut u64,
) -> usize {
    let len = candidates.len();
    if len <= 1 {
        return 0;
    }
    let (i, j) = if len == 2 {
        (0, 1)
    } else {
        #[allow(clippy::cast_possible_truncation)]
        let i = (splitmix64(rng) as usize) % len;
        #[allow(clippy::cast_possible_truncation)]
        let offset = 1 + ((splitmix64(rng) as usize) % (len - 1));
        (i, (i + offset) % len)
    };
    if load_cost(candidates[i].0, candidates[i].1, default_ewma, now)
        <= load_cost(candidates[j].0, candidates[j].1, default_ewma, now)
    {
        i
    } else {
        j
    }
}

fn load_cost(
    member: &Member,
    is_forced: bool,
    default_ewma: f64,
    now: Instant,
) -> (bool, u64, usize, u64) {
    const BASE_LOAD: f64 = 0.05;
    let ewma = member.state.ewma_load(now).unwrap_or(default_ewma);
    let in_flight = member.state.in_flight();
    #[allow(clippy::cast_precision_loss)]
    let composite = (ewma + BASE_LOAD) * (1.0 + in_flight as f64);
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss
    )]
    let score = (composite * 1_000_000.0).clamp(0.0, u64::MAX as f64) as u64;
    // Healthy endpoints (`is_forced == false`) always beat forced-ejected
    // endpoints whose stale/missing EWMA would otherwise look artificially low.
    (
        is_forced,
        score,
        in_flight,
        member.last_pick.load(Ordering::Relaxed),
    )
}

const fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Zero-allocation selection when no ejected endpoints are forced back in.
fn choose_fast(set: &[Arc<Member>], exclude: Option<&Arc<Member>>, now: Instant) -> Option<Choice> {
    let mut tried: u64 = 0;
    loop {
        let mut best: Option<(usize, (usize, u64))> = None;
        for (idx, member) in set.iter().enumerate() {
            if (tried & (1u64 << idx)) != 0 {
                continue;
            }
            if exclude.is_some_and(|x| Arc::ptr_eq(member, x)) {
                tried |= 1u64 << idx;
                continue;
            }
            let key = (
                member.state.in_flight(),
                member.last_pick.load(Ordering::Relaxed),
            );
            if best.is_none_or(|(_, best_key)| key < best_key) {
                best = Some((idx, key));
            }
        }
        let (idx, _) = best?;
        tried |= 1u64 << idx;
        if let Standing::Available(ticket) = set[idx].state.standing(now) {
            return Some(Choice {
                member: Arc::clone(&set[idx]),
                ticket,
            });
        }
    }
}

/// Selection path supporting forced recovery above `max_ejected_percent` and
/// sets larger than 64 endpoints.
fn choose_with_forced(
    set: &[Arc<Member>],
    exclude: Option<&Arc<Member>>,
    back: usize,
    name: &str,
    now: Instant,
) -> Result<Choice, ClientError> {
    let others = |m: &&Arc<Member>| exclude.is_none_or(|x| !Arc::ptr_eq(m, x));
    let mut ejected: Vec<&Arc<Member>> = set.iter().filter(|m| m.state.is_ejected(now)).collect();
    // Soonest end first; an ended ejection whose probe is running counts as
    // ending now.
    ejected.sort_by_key(|m| m.state.ejected_until().unwrap_or(now).max(now));
    let forced = &ejected[..back.min(ejected.len())];

    let mut candidates: Vec<(&Arc<Member>, bool)> = set
        .iter()
        .filter(others)
        // An ejected endpoint that is not forced stays a candidate: the
        // `standing` check below turns it away, as it does one ejected since.
        .map(|m| (m, forced.iter().any(|f| Arc::ptr_eq(f, m))))
        .collect();

    while !candidates.is_empty() {
        let best = candidates
            .iter()
            .enumerate()
            .min_by_key(|(_, (m, _))| (m.state.in_flight(), m.last_pick.load(Ordering::Relaxed)))
            .map_or(0, |(i, _)| i);
        let (member, is_forced) = candidates.swap_remove(best);
        if is_forced {
            return Ok(Choice {
                member: Arc::clone(member),
                ticket: Ticket::Forced,
            });
        }
        // Another caller may have taken the probe slot, or ejected it, since
        // the look above: then try the next.
        if let Standing::Available(ticket) = member.state.standing(now) {
            return Ok(Choice {
                member: Arc::clone(member),
                ticket,
            });
        }
    }

    Err(circuit_open(set, exclude, name, now))
}

fn circuit_open(
    set: &[Arc<Member>],
    exclude: Option<&Arc<Member>>,
    name: &str,
    now: Instant,
) -> ClientError {
    let retry_after = set
        .iter()
        .filter(|m| exclude.is_none_or(|x| !Arc::ptr_eq(m, x)))
        .filter_map(|m| m.state.ejected_until())
        .min()
        .map(|until| until.saturating_duration_since(now));
    ClientError::CircuitOpen {
        origin: name.to_owned(),
        retry_after,
    }
}
