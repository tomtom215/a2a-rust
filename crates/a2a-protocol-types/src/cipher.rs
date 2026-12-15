// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Unified authenticated encryption (AEAD) trait for sealing sensitive data at
//! rest across A2A storage, push configuration, audit, and journal subsystems.

use std::future::Future;
use std::pin::Pin;

use crate::error::A2aResult;

/// Boxed future returned by [`AeadCipher`] operations.
pub type CipherFuture<'a> = Pin<Box<dyn Future<Output = A2aResult<Vec<u8>>> + Send + 'a>>;

/// Authenticated encryption with associated data (AEAD) cipher for sealing
/// sensitive state at rest.
///
/// One trait serves encrypted task storage, webhook push-config and outbox
/// sealing, delegation journals, audit WAL / privacy sealing, steering
/// payloads, tool-loop step journals, and durable turn checkpoints — so a
/// single keyring or KMS adapter can protect every subsystem uniformly.
///
/// `context` carries canonical domain-separated associated data (AAD) naming
/// where the value is stored (for example tenant partition, task ID, record
/// ID, or field path). Implementations MUST authenticate `context`, never
/// reuse a nonce under the same key, and fail closed on any tampering, key
/// mismatch, or context mismatch rather than returning unauthenticated
/// plaintext.
pub trait AeadCipher: Send + Sync + 'static {
    /// Encrypts `plaintext`, authenticating `context` as associated data.
    ///
    /// # Errors
    ///
    /// Returns an error if encryption fails (for example when a key's nonce
    /// budget is exhausted or a remote KMS call fails); callers MUST abort the
    /// write so unencrypted plaintext is never persisted.
    fn seal<'a>(&'a self, plaintext: Vec<u8>, context: &'a [u8]) -> CipherFuture<'a>;

    /// Decrypts `sealed`, verifying authentication against the same `context`.
    ///
    /// # Errors
    ///
    /// MUST fail when `sealed` was altered, sealed under a different `context`,
    /// or references an unknown key.
    fn open<'a>(&'a self, sealed: Vec<u8>, context: &'a [u8]) -> CipherFuture<'a>;
}
