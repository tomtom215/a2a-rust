// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Internal cryptographic backend shim selecting `aws-lc-rs` by default
//! (`crypto-aws-lc-rs`) and falling back to `ring` when only `crypto-ring`
//! is enabled.

#[cfg(feature = "crypto-aws-lc-rs")]
#[allow(unused_imports)]
pub use aws_lc_rs::{aead, digest, hmac, rand};
#[cfg(all(not(feature = "crypto-aws-lc-rs"), feature = "crypto-ring"))]
#[allow(unused_imports)]
pub use ring::{aead, digest, hmac, rand};
