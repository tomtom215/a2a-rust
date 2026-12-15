// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Tamper-evident hash-chained audit trail, encrypted disk WAL spooling,
//! subject crypto-shredding privacy, signed checkpoints, and unified GDPR
//! Art. 15 / 17 / 20 data-subject controller for A2A servers.

#![deny(missing_docs)]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![warn(clippy::all, clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]
#![cfg_attr(test, allow(clippy::too_many_lines, clippy::unreachable))]

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

#[macro_use]
mod trace;

pub(crate) mod crypto {
    #[cfg(not(all(feature = "crypto-ring", not(feature = "crypto-aws-lc-rs"))))]
    #[allow(unused_imports)]
    pub use aws_lc_rs::{aead, digest, error, hkdf, hmac, rand, signature};
    #[cfg(all(feature = "crypto-ring", not(feature = "crypto-aws-lc-rs")))]
    #[allow(unused_imports)]
    pub use ring::{aead, digest, error, hkdf, hmac, rand, signature};
}

pub mod audit;
#[cfg(any(fuzzing, test))]
#[doc(hidden)]
pub mod fuzzing;
pub mod gdpr;
mod sink;

#[cfg(feature = "postgres")]
pub use audit::PostgresAuditStore;
#[cfg(feature = "sqlite")]
pub use audit::SqliteAuditStore;
pub use audit::{
    Appended, AuditLog, AuditRetention, AuditStore, AuditWalConfig, AuditWalSpool, BoxFuture,
    DEFAULT_MAX_PRE_AUTH_AUDITS_PER_SEC, DEFAULT_WAL_MAX_BYTES, DEFAULT_WAL_MAX_RECORDS,
    DeadLetterOutcome, Erased, InMemoryAuditStore, LegalHold, NamedAppend, PurgeReport,
    SEALED_VALUE_PREFIX, SEALED_VALUE_PREFIX_V2, SIX_MONTHS, Sealer, SubjectKey, UnresolvedCall,
    WAL_RECORD_ID_KEY, record, sid_marker, sid_marker_v2,
};
#[cfg(feature = "encryption")]
pub use audit::{
    AuditPrivacy, Erasure, HMAC_KEY_LEN, HMAC_SHA384_KEY_LEN, KEYED_DIGEST_PREFIX,
    KEYED_DIGEST_PREFIX_SHA384, PrivacyHashAlg, Revealed, SEALED_PREFIX, SEALED_PREFIX_V2,
};
pub use gdpr::{
    CallerDataController, CallerDataExport, CallerErasureError, CallerErasureReport,
    CallerStepJournal, DEFAULT_DRAIN_TIMEOUT, ExportedDelegationPayload, ExportedStepRun,
    PARTIAL_ERASURE_DATA_KEY, PartialErasureReport, StoreErasureFailure,
};
pub use sink::AuditPlugin;
