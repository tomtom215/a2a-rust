// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Asynchronous JWS signing and key-provider traits for Cloud KMS, AWS KMS,
//! `HashiCorp` Vault, HSM, and local in-memory signers.
//!
//! Both classical JWS algorithms (`ES256`, `ES384`, `EdDSA`, `RS256`, `PS256`)
//! and post-quantum RFC 9964 algorithms (`ML-DSA-44`, `ML-DSA-65`, `ML-DSA-87`)
//! are supported through the same [`JwsSigner`] and [`KeyProvider`] traits so
//! private key material never needs to leave a KMS or HSM boundary.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use zeroize::Zeroizing;

use crate::error::{A2aError, A2aResult};
use crate::signature_policy::{ALG_ML_DSA_44, ALG_ML_DSA_65, ALG_ML_DSA_87, is_post_quantum_alg};

use super::keys::{
    Jwk, Jwks, ML_DSA_44_SIGNATURE_LEN, ML_DSA_65_SIGNATURE_LEN, ML_DSA_87_SIGNATURE_LEN,
    ML_DSA_SEED_LEN, SigningKey, VerifyingKey,
};

/// Boxed future returned by asynchronous signing traits ([`JwsSigner`] and
/// [`KeyProvider`]).
pub type SignerFuture<'a, T> = Pin<Box<dyn Future<Output = A2aResult<T>> + Send + 'a>>;

/// Validates that `alg` is a JWS signature algorithm supported by this SDK.
///
/// # Errors
///
/// Returns [`A2aError::invalid_params`] if `alg` is unsupported.
pub fn validate_jws_alg(alg: &str) -> A2aResult<&'static str> {
    match alg {
        ALG_ML_DSA_44 => Ok(ALG_ML_DSA_44),
        ALG_ML_DSA_65 => Ok(ALG_ML_DSA_65),
        ALG_ML_DSA_87 => Ok(ALG_ML_DSA_87),
        "ES256" => Ok("ES256"),
        "ES384" => Ok("ES384"),
        "EdDSA" => Ok("EdDSA"),
        "RS256" => Ok("RS256"),
        "PS256" => Ok("PS256"),
        other => Err(A2aError::invalid_params(format!(
            "unsupported JWS signing algorithm {other:?}; ML-DSA-44, ML-DSA-65, ML-DSA-87, ES256, ES384, EdDSA, RS256, and PS256 are supported"
        ))),
    }
}

/// Validates that raw signature bytes returned by a [`JwsSigner`] match the
/// RFC 7515 / RFC 9964 encoding length expected for `alg`.
///
/// Catches common KMS adapter mistakes early (for example returning ASN.1 DER
/// ECDSA signatures instead of RFC 7515 fixed-width `R || S` bytes, or empty
/// buffers).
///
/// # Errors
///
/// Returns [`A2aError::internal`] if `sig` does not match the required length
/// for `alg`.
pub fn validate_jws_signature_bytes(alg: &str, sig: &[u8]) -> A2aResult<()> {
    let expected = match alg {
        "ES256" | "EdDSA" => Some(64),
        "ES384" => Some(96),
        ALG_ML_DSA_44 => Some(ML_DSA_44_SIGNATURE_LEN),
        ALG_ML_DSA_65 => Some(ML_DSA_65_SIGNATURE_LEN),
        ALG_ML_DSA_87 => Some(ML_DSA_87_SIGNATURE_LEN),
        "RS256" | "PS256" => {
            if sig.len() < 256 || sig.len() > 1024 {
                return Err(A2aError::internal(format!(
                    "{alg} signer returned a {}-byte signature (expected 256..=1024 bytes for 2048..=8192-bit RSA)",
                    sig.len()
                )));
            }
            return Ok(());
        }
        other => {
            return Err(A2aError::invalid_params(format!(
                "unsupported JWS signing algorithm {other:?}"
            )));
        }
    };
    if let Some(len) = expected
        && sig.len() != len
    {
        return Err(A2aError::internal(format!(
            "{alg} signer returned {} bytes (expected {len} raw RFC 7515/RFC 9964 signature bytes)",
            sig.len()
        )));
    }
    Ok(())
}

/// Asynchronous JWS signing backend (Cloud KMS, AWS KMS, `HashiCorp` Vault,
/// PKCS#11 HSM, or [`LocalJwsSigner`]).
///
/// Callers construct the exact RFC 7515 signing input
/// (`BASE64URL(protected) "." BASE64URL(payload)`) and pass it to
/// [`sign`](Self::sign), keeping private keys outside process memory.
///
/// Supports both classical (`ES256`, `ES384`, `EdDSA`, `RS256`, `PS256`) and
/// post-quantum RFC 9964 (`ML-DSA-44`, `ML-DSA-65`, `ML-DSA-87`) keys.
pub trait JwsSigner: Send + Sync + 'static {
    /// The JWS `alg` header identifier this signer produces (for example
    /// `"ML-DSA-65"`, `"ML-DSA-87"`, `"EdDSA"`, `"ES384"`, `"ES256"`,
    /// `"RS256"`, or `"PS256"`).
    fn alg(&self) -> &str;

    /// The JWS `kid` (key identifier) written into protected headers.
    fn kid(&self) -> &str;

    /// Signs the RFC 7515 JWS `signing_input` bytes and returns raw JWS
    /// signature bytes.
    ///
    /// For ECDSA (`ES256`, `ES384`), implementations must return fixed-width
    /// IEEE P1363 `R || S` bytes (64 or 96 bytes), not ASN.1 DER. For FIPS 204
    /// ML-DSA (`ML-DSA-44`, `ML-DSA-65`, `ML-DSA-87`), implementations must
    /// sign with empty context (`ctx = ""`) per RFC 9964.
    fn sign<'a>(&'a self, signing_input: &'a [u8]) -> SignerFuture<'a, Vec<u8>>;

    /// Returns the matching [`VerifyingKey`] when available synchronously.
    ///
    /// Local signers and KMS signers that cache their public key at startup
    /// return `Some(key)`. Remote KMS backends that retrieve public keys
    /// asynchronously may return `None` here and expose public keys via
    /// [`KeyProvider::public_jwks`].
    fn verifying_key(&self) -> Option<VerifyingKey> {
        None
    }

    /// Exports the public half as a [`Jwk`] stamped with [`kid`](Self::kid)
    /// when [`verifying_key`](Self::verifying_key) is available.
    fn public_jwk(&self) -> Option<Jwk> {
        self.verifying_key()
            .map(|vk| Jwk::from_verifying_key(&vk, Some(self.kid())))
    }

    /// Returns `true` if this signer uses a post-quantum RFC 9964 algorithm
    /// (`ML-DSA-44`, `ML-DSA-65`, or `ML-DSA-87`).
    fn is_post_quantum(&self) -> bool {
        is_post_quantum_alg(self.alg())
    }
}

impl<T: JwsSigner + ?Sized> JwsSigner for Arc<T> {
    fn alg(&self) -> &str {
        (**self).alg()
    }

    fn kid(&self) -> &str {
        (**self).kid()
    }

    fn sign<'a>(&'a self, signing_input: &'a [u8]) -> SignerFuture<'a, Vec<u8>> {
        (**self).sign(signing_input)
    }

    fn verifying_key(&self) -> Option<VerifyingKey> {
        (**self).verifying_key()
    }

    fn public_jwk(&self) -> Option<Jwk> {
        (**self).public_jwk()
    }

    fn is_post_quantum(&self) -> bool {
        (**self).is_post_quantum()
    }
}

impl<T: JwsSigner + ?Sized> JwsSigner for Box<T> {
    fn alg(&self) -> &str {
        (**self).alg()
    }

    fn kid(&self) -> &str {
        (**self).kid()
    }

    fn sign<'a>(&'a self, signing_input: &'a [u8]) -> SignerFuture<'a, Vec<u8>> {
        (**self).sign(signing_input)
    }

    fn verifying_key(&self) -> Option<VerifyingKey> {
        (**self).verifying_key()
    }

    fn public_jwk(&self) -> Option<Jwk> {
        (**self).public_jwk()
    }

    fn is_post_quantum(&self) -> bool {
        (**self).is_post_quantum()
    }
}

/// Asynchronous provider of signing handles and public verification keys
/// supporting live KMS/HSM key rotation without importing private key bytes
/// into process memory.
pub trait KeyProvider: Send + Sync + 'static {
    /// Returns the currently active [`JwsSigner`] for producing new signatures.
    fn active_signer(&self) -> SignerFuture<'_, Arc<dyn JwsSigner>>;

    /// Resolves a specific [`JwsSigner`] by `kid`, if managed by this provider.
    fn signer_by_kid<'a>(&'a self, kid: &'a str) -> SignerFuture<'a, Option<Arc<dyn JwsSigner>>> {
        Box::pin(async move {
            let active = self.active_signer().await?;
            if active.kid() == kid {
                Ok(Some(active))
            } else {
                Ok(None)
            }
        })
    }

    /// Returns the public [`Jwks`] containing the active verification key and
    /// any still-trusted retired keys for publication or local verification.
    fn public_jwks(&self) -> SignerFuture<'_, Jwks>;
}

impl<T: KeyProvider + ?Sized> KeyProvider for Arc<T> {
    fn active_signer(&self) -> SignerFuture<'_, Arc<dyn JwsSigner>> {
        (**self).active_signer()
    }

    fn signer_by_kid<'a>(&'a self, kid: &'a str) -> SignerFuture<'a, Option<Arc<dyn JwsSigner>>> {
        (**self).signer_by_kid(kid)
    }

    fn public_jwks(&self) -> SignerFuture<'_, Jwks> {
        (**self).public_jwks()
    }
}

impl<T: KeyProvider + ?Sized> KeyProvider for Box<T> {
    fn active_signer(&self) -> SignerFuture<'_, Arc<dyn JwsSigner>> {
        (**self).active_signer()
    }

    fn signer_by_kid<'a>(&'a self, kid: &'a str) -> SignerFuture<'a, Option<Arc<dyn JwsSigner>>> {
        (**self).signer_by_kid(kid)
    }

    fn public_jwks(&self) -> SignerFuture<'_, Jwks> {
        (**self).public_jwks()
    }
}

/// In-memory [`JwsSigner`] backed by a local [`SigningKey`].
///
/// Supports post-quantum `ML-DSA-44`, `ML-DSA-65`, and `ML-DSA-87` as well as
/// classical `EdDSA`, `ES384`, and `ES256`. Private key material is redacted
/// from [`std::fmt::Debug`].
pub struct LocalJwsSigner {
    kid: String,
    key: SigningKey,
}

impl std::fmt::Debug for LocalJwsSigner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LocalJwsSigner")
            .field("alg", &self.key.alg())
            .field("kid", &self.kid)
            .field("key", &"<redacted>")
            .finish()
    }
}

impl LocalJwsSigner {
    /// Creates a local [`JwsSigner`] for `key` identified by `kid`.
    ///
    /// # Errors
    ///
    /// Returns [`A2aError::invalid_params`] if `kid` is empty or whitespace.
    pub fn new(kid: impl Into<String>, key: SigningKey) -> A2aResult<Self> {
        let kid = kid.into();
        if kid.trim().is_empty() {
            return Err(A2aError::invalid_params(
                "signing key_id (kid) must not be empty",
            ));
        }
        Ok(Self { kid, key })
    }

    /// Generates a fresh post-quantum `ML-DSA-44` local signer.
    ///
    /// # Errors
    ///
    /// Returns an error if `kid` is blank or key generation fails.
    pub fn generate_ml_dsa_44(kid: impl Into<String>) -> A2aResult<Self> {
        Self::new(kid, SigningKey::generate_ml_dsa_44()?)
    }

    /// Generates a fresh post-quantum `ML-DSA-65` local signer (recommended
    /// post-quantum default).
    ///
    /// # Errors
    ///
    /// Returns an error if `kid` is blank or key generation fails.
    pub fn generate_ml_dsa_65(kid: impl Into<String>) -> A2aResult<Self> {
        Self::new(kid, SigningKey::generate_ml_dsa_65()?)
    }

    /// Generates a fresh post-quantum `ML-DSA-87` local signer (CNSA 2.0).
    ///
    /// # Errors
    ///
    /// Returns an error if `kid` is blank or key generation fails.
    pub fn generate_ml_dsa_87(kid: impl Into<String>) -> A2aResult<Self> {
        Self::new(kid, SigningKey::generate_ml_dsa_87()?)
    }

    /// Derives a deterministic ML-DSA local signer from a 32-byte FIPS 204 seed.
    ///
    /// # Errors
    ///
    /// Returns an error if `kid` is blank, `alg` is unsupported, or derivation fails.
    pub fn from_ml_dsa_seed(
        kid: impl Into<String>,
        alg: &str,
        seed: Zeroizing<[u8; ML_DSA_SEED_LEN]>,
    ) -> A2aResult<Self> {
        Self::new(kid, SigningKey::from_ml_dsa_seed(alg, seed)?)
    }

    /// Generates a fresh Ed25519 (`EdDSA`) local signer.
    ///
    /// # Errors
    ///
    /// Returns an error if `kid` is blank or key generation fails.
    pub fn generate_ed25519(kid: impl Into<String>) -> A2aResult<Self> {
        Self::new(kid, SigningKey::generate_ed25519()?)
    }

    /// Generates a fresh P-384 (`ES384`) local signer.
    ///
    /// # Errors
    ///
    /// Returns an error if `kid` is blank or key generation fails.
    pub fn generate_es384(kid: impl Into<String>) -> A2aResult<Self> {
        Self::new(kid, SigningKey::generate_es384()?)
    }

    /// Loads an `ES256` local signer from PKCS#8 DER bytes.
    ///
    /// # Errors
    ///
    /// Returns an error if `kid` is blank or `pkcs8` is invalid.
    pub fn from_es256_pkcs8(kid: impl Into<String>, pkcs8: &[u8]) -> A2aResult<Self> {
        Self::new(kid, SigningKey::from_es256_pkcs8(pkcs8)?)
    }

    /// Loads an `ES384` local signer from PKCS#8 DER bytes.
    ///
    /// # Errors
    ///
    /// Returns an error if `kid` is blank or `pkcs8` is invalid.
    pub fn from_es384_pkcs8(kid: impl Into<String>, pkcs8: &[u8]) -> A2aResult<Self> {
        Self::new(kid, SigningKey::from_es384_pkcs8(pkcs8)?)
    }

    /// Loads an `EdDSA` (Ed25519) local signer from PKCS#8 DER bytes.
    ///
    /// # Errors
    ///
    /// Returns an error if `kid` is blank or `pkcs8` is invalid.
    pub fn from_ed25519_pkcs8(kid: impl Into<String>, pkcs8: &[u8]) -> A2aResult<Self> {
        Self::new(kid, SigningKey::from_ed25519_pkcs8(pkcs8)?)
    }

    /// Loads a local ML-DSA signer from an RFC 9964 private seed [`Jwk`].
    ///
    /// Uses `jwk.kid` when `kid` is `None`.
    ///
    /// # Errors
    ///
    /// Returns an error if the JWK is invalid or no non-empty `kid` is provided.
    pub fn from_jwk(jwk: &Jwk, kid: Option<&str>) -> A2aResult<Self> {
        let resolved_kid = kid
            .or(jwk.kid.as_deref())
            .ok_or_else(|| A2aError::invalid_params("signing key_id (kid) must not be empty"))?;
        Self::new(resolved_kid, SigningKey::from_jwk(jwk)?)
    }

    /// Returns a reference to the underlying [`SigningKey`].
    #[must_use]
    pub const fn signing_key(&self) -> &SigningKey {
        &self.key
    }

    /// Wraps this signer in an [`Arc`].
    #[must_use]
    pub fn into_arc(self) -> Arc<Self> {
        Arc::new(self)
    }
}

impl JwsSigner for LocalJwsSigner {
    fn alg(&self) -> &str {
        self.key.alg()
    }

    fn kid(&self) -> &str {
        &self.kid
    }

    fn sign<'a>(&'a self, signing_input: &'a [u8]) -> SignerFuture<'a, Vec<u8>> {
        let result = self.key.sign_raw(signing_input);
        Box::pin(std::future::ready(result))
    }

    fn verifying_key(&self) -> Option<VerifyingKey> {
        Some(self.key.verifying_key())
    }
}

/// A [`KeyProvider`] backed by a fixed active [`JwsSigner`] and an optional
/// set of additional/retired public [`Jwk`]s.
pub struct StaticKeyProvider {
    active: Arc<dyn JwsSigner>,
    extra_keys: Vec<Jwk>,
}

impl std::fmt::Debug for StaticKeyProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StaticKeyProvider")
            .field("active_alg", &self.active.alg())
            .field("active_kid", &self.active.kid())
            .field("extra_keys_count", &self.extra_keys.len())
            .finish()
    }
}

impl StaticKeyProvider {
    /// Creates a provider serving `active` as the active signer.
    ///
    /// If `active.public_jwk()` returns `Some(jwk)`, that key is automatically
    /// included in [`KeyProvider::public_jwks`]. For remote KMS signers whose
    /// `verifying_key()` is `None`, register the public JWK via
    /// [`with_public_jwk`](Self::with_public_jwk).
    #[must_use]
    pub fn new(active: Arc<dyn JwsSigner>) -> Self {
        Self {
            active,
            extra_keys: Vec::new(),
        }
    }

    /// Adds a public verification [`Jwk`] (either the active KMS key's public
    /// half or a still-trusted retired key) to the JWKS returned by
    /// [`KeyProvider::public_jwks`].
    #[must_use]
    pub fn with_public_jwk(mut self, jwk: Jwk) -> Self {
        self.extra_keys.push(jwk);
        self
    }

    /// Adds a retired public verification [`Jwk`] to remain trusted during key
    /// rotation.
    #[must_use]
    pub fn with_retired_jwk(self, jwk: Jwk) -> Self {
        self.with_public_jwk(jwk)
    }

    /// Wraps this provider in an [`Arc`].
    #[must_use]
    pub fn into_arc(self) -> Arc<Self> {
        Arc::new(self)
    }
}

impl KeyProvider for StaticKeyProvider {
    fn active_signer(&self) -> SignerFuture<'_, Arc<dyn JwsSigner>> {
        let active = Arc::clone(&self.active);
        Box::pin(std::future::ready(Ok(active)))
    }

    fn public_jwks(&self) -> SignerFuture<'_, Jwks> {
        let mut keys = Vec::with_capacity(1 + self.extra_keys.len());
        if let Some(active_jwk) = self.active.public_jwk() {
            keys.push(active_jwk);
        }
        for jwk in &self.extra_keys {
            if !keys.contains(jwk) {
                keys.push(jwk.clone());
            }
        }
        Box::pin(std::future::ready(Ok(Jwks::new(keys))))
    }
}

/// Signs `payload` asynchronously using `signer` into a JWS Compact
/// Serialization string (`BASE64URL(header).BASE64URL(payload).BASE64URL(signature)`).
///
/// # Errors
///
/// Returns an error if `signer.alg()` is unsupported, `signer.kid()` is blank,
/// header serialization fails, or the signer returns an error or malformed
/// signature bytes.
pub async fn sign_jws_compact_async<S: JwsSigner + ?Sized>(
    signer: &S,
    payload: &[u8],
    typ: Option<&str>,
) -> A2aResult<String> {
    let alg = validate_jws_alg(signer.alg())?;
    let kid = signer.kid();
    if kid.trim().is_empty() {
        return Err(A2aError::invalid_params(
            "signing key_id (kid) must not be empty",
        ));
    }
    let mut header = serde_json::Map::new();
    header.insert("alg".to_owned(), serde_json::Value::String(alg.to_owned()));
    if let Some(typ) = typ {
        header.insert("typ".to_owned(), serde_json::Value::String(typ.to_owned()));
    }
    header.insert("kid".to_owned(), serde_json::Value::String(kid.to_owned()));
    let header_bytes = serde_json::to_vec(&serde_json::Value::Object(header))
        .map_err(|e| A2aError::internal(format!("header serialization: {e}")))?;
    let header_b64 = URL_SAFE_NO_PAD.encode(header_bytes);
    let payload_b64 = URL_SAFE_NO_PAD.encode(payload);
    let signing_input = format!("{header_b64}.{payload_b64}");
    let sig_bytes = signer.sign(signing_input.as_bytes()).await?;
    validate_jws_signature_bytes(alg, &sig_bytes)?;
    let sig_b64 = URL_SAFE_NO_PAD.encode(sig_bytes);
    Ok(format!("{signing_input}.{sig_b64}"))
}
