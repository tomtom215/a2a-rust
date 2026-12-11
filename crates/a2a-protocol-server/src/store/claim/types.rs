// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Value types returned by [`TurnClaimStore`](super::TurnClaimStore).

/// What [`TurnClaimStore::release_unless_ended`](super::TurnClaimStore::release_unless_ended) did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ClaimRelease {
    /// The claim is gone: released now, or it held no claim.
    Released,
    /// Its task is stored ended: the claim is kept, to expire.
    KeptEnded,
    /// The store cannot decide; nothing was changed.
    Unsupported,
}

/// A claim the owner still holds, as a renewal reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldClaim {
    /// The turn's token.
    pub token: String,
    /// A replica not running the task asked for it to be cancelled.
    pub cancel_requested: bool,
}

/// What [`TurnClaimStore::hand_steering`](super::TurnClaimStore::hand_steering) did with a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Handed {
    /// Stored for the replica that holds the claim, to move into the turn's
    /// inbox.
    Queued,
    /// The claim's queue already holds as many messages as the capacity
    /// allows; nothing was stored.
    Full,
    /// No live claim names the task: no replica runs it. Nothing was stored.
    NoClaim,
    /// This claim store cannot hand a message to another replica.
    Unsupported,
}

/// A steering message stored for the turn that holds `token`, as
/// [`TurnClaimStore::peek_steering`](super::TurnClaimStore::peek_steering) reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PendingSteering {
    /// Orders the messages of one claim, oldest first, and names this one to
    /// [`TurnClaimStore::ack_steering`](super::TurnClaimStore::ack_steering).
    pub seq: i64,
    /// The claim of the turn the message is for.
    pub token: String,
    /// The message, as the handler wrote it (JSON).
    pub message: String,
}

/// An abandoned task atomically selected and claimed for reaping by
/// [`TurnClaimStore::take_abandoned_batch`](super::TurnClaimStore::take_abandoned_batch) (`F-011`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ClaimedAbandoned {
    /// Partition scope (`""` for plain stores, tenant/caller partition for tenant stores).
    pub scope: String,
    /// Task identifier.
    pub task_id: String,
    /// Unique fencing token now held by the calling reaper replica.
    pub token: String,
}
