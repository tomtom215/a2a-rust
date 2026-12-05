// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Whether this build would compile the curve25519-dalek 4.1.3 backend that
//! RUSTSEC-2026-0620 affects: its AVX-512 (IFMA) code, compiled only under
//! `cfg(all(curve25519_dalek_backend = "simd", nightly))`.
//!
//! Each input is the one curve25519-dalek 4.1.3's own `build.rs` reads, decided
//! the way it decides it:
//! - `nightly` is emitted when `rustc_version` 0.4 finds the pre-release tag
//!   `nightly` in `$RUSTC -vV`'s `release:` line (through `$RUSTC_WRAPPER` when
//!   one is set). `dev` and `beta` are other channels.
//! - The backend is `CARGO_CFG_CURVE25519_DALEK_BACKEND` when that is `fiat` or
//!   `serial`; otherwise `simd` when the target is `x86_64` with 64-bit words
//!   (`CARGO_CFG_CURVE25519_DALEK_BITS` when it is `32` or `64`, else
//!   `CARGO_CFG_TARGET_POINTER_WIDTH`), else `serial`. An explicit `simd` on a
//!   target that cannot take it makes curve25519-dalek's own build fail.
//!
//! Every package's build script sees the same `RUSTC`, `RUSTC_WRAPPER` and
//! `CARGO_CFG_*` for one target, so this crate's build script reaches the same
//! answer as curve25519-dalek's. The mirror is of [`MIRRORS`] only, in two
//! places a build can take its version from: this repository's lockfile, which
//! a test here reads, and every other resolution, a downstream crate's
//! included, which this crate's manifest pins to `=` that version (a test here
//! reads that too). A graph that needs another 4.x then fails to resolve rather
//! than build with a backend selection this file does not mirror.

/// The curve25519-dalek version whose `build.rs` this file mirrors.
pub const MIRRORS: &str = "4.1.3";

/// What this crate's build script reads, as curve25519-dalek's reads it.
pub struct Inputs<'a> {
    /// The `release:` value of `$RUSTC -vV`, e.g. `1.100.0` or `1.95.0-nightly`.
    pub release: &'a str,
    /// `CARGO_CFG_TARGET_ARCH`.
    pub target_arch: &'a str,
    /// `CARGO_CFG_TARGET_POINTER_WIDTH`.
    pub pointer_width: Option<&'a str>,
    /// `CARGO_CFG_CURVE25519_DALEK_BITS`.
    pub bits: Option<&'a str>,
    /// `CARGO_CFG_CURVE25519_DALEK_BACKEND`.
    pub backend: Option<&'a str>,
}

/// Whether the affected backend would be compiled.
pub fn affected(inputs: &Inputs<'_>) -> bool {
    let pre = inputs.release.split_once('-').map_or("", |(_, pre)| pre);
    let nightly = pre.split('.').next() == Some("nightly");
    let bits64 = match inputs.bits {
        Some("64") => true,
        Some("32") => false,
        _ => inputs.pointer_width == Some("64"),
    };
    let simd = match inputs.backend {
        Some("fiat" | "serial") => false,
        _ => inputs.target_arch == "x86_64" && bits64,
    };
    nightly && simd
}

#[cfg(test)]
mod tests {
    use super::{Inputs, MIRRORS, affected};

    /// Until when the advisory's exception in `deny.toml` and
    /// `osv-scanner.toml` stands, as the maintainer accepted it on 2026-12-04.
    const EXCEPTION_REVIEW_BY: &str = "2027-01-04";

    fn on(release: &'static str) -> Inputs<'static> {
        Inputs {
            release,
            target_arch: "x86_64",
            pointer_width: Some("64"),
            bits: None,
            backend: None,
        }
    }

    #[test]
    fn only_a_nightly_rustc_is_affected() {
        assert!(affected(&on("1.95.0-nightly")));
        for release in ["1.100.0", "1.95.0-beta.3", "1.95.0-dev", "1.94.0"] {
            assert!(!affected(&on(release)), "{release}");
        }
    }

    #[test]
    fn the_serial_or_fiat_backend_on_nightly_is_not_affected() {
        for backend in ["serial", "fiat"] {
            let inputs = Inputs {
                backend: Some(backend),
                ..on("1.95.0-nightly")
            };
            assert!(!affected(&inputs), "{backend}");
        }
        // `simd` named explicitly, or a value curve25519-dalek ignores, keeps
        // the default, which on x86_64 is `simd`.
        for backend in ["simd", "avx2"] {
            let inputs = Inputs {
                backend: Some(backend),
                ..on("1.95.0-nightly")
            };
            assert!(affected(&inputs), "{backend}");
        }
    }

    #[test]
    fn only_x86_64_with_64_bit_words_is_affected() {
        let nightly = on("1.95.0-nightly");
        assert!(!affected(&Inputs {
            target_arch: "aarch64",
            ..on("1.95.0-nightly")
        }));
        assert!(!affected(&Inputs {
            pointer_width: Some("32"),
            ..on("1.95.0-nightly")
        }));
        assert!(!affected(&Inputs {
            bits: Some("32"),
            ..on("1.95.0-nightly")
        }));
        assert!(affected(&Inputs {
            bits: Some("64"),
            pointer_width: Some("32"),
            ..on("1.95.0-nightly")
        }));
        // A bits value curve25519-dalek does not take falls back to the pointer width.
        assert!(affected(&Inputs {
            bits: Some("16"),
            ..on("1.95.0-nightly")
        }));
        // No pointer width: curve25519-dalek takes 32 bits.
        assert!(!affected(&Inputs {
            pointer_width: None,
            ..on("1.95.0-nightly")
        }));
        assert!(affected(&nightly));
    }

    #[test]
    fn the_manifest_pins_the_version_this_mirrors() {
        let manifest = include_str!("../Cargo.toml");
        let pins: Vec<&str> = manifest
            .lines()
            .filter(|line| line.starts_with("curve25519-dalek "))
            .collect();
        assert_eq!(
            pins,
            [format!(
                "curve25519-dalek = {{ version = \"={MIRRORS}\", default-features = false }}"
            )],
            "a downstream build resolves curve25519-dalek itself: the pin keeps it on the \
             version build/rustsec_2026_0620.rs mirrors"
        );
    }

    #[test]
    fn the_lockfile_holds_the_version_this_mirrors() {
        let lock = include_str!("../Cargo.lock");
        let versions: Vec<&str> = lock
            .split("[[package]]")
            .filter(|entry| entry.contains("\nname = \"curve25519-dalek\"\n"))
            .filter_map(|entry| entry.split("\nversion = \"").nth(1)?.split('"').next())
            .collect();
        assert_eq!(
            versions,
            [MIRRORS],
            "build/rustsec_2026_0620.rs mirrors curve25519-dalek 4.1.3's build script; \
             re-derive it, and the RUSTSEC-2026-0620 exception, for the version now locked"
        );
    }

    /// The advisory's exception is conditional on this file: each config that
    /// waives RUSTSEC-2026-0620 waives it once, says it rests on the pin and on
    /// this guard, and expires (osv-scanner) or is due for review (cargo-deny,
    /// which has no expiry) on the date the maintainer set.
    #[test]
    fn the_advisory_exception_rests_on_this_guard_and_expires() {
        for (file, text) in [
            ("deny.toml", include_str!("../deny.toml")),
            ("osv-scanner.toml", include_str!("../osv-scanner.toml")),
        ] {
            let entries: Vec<&str> = text
                .split("RUSTSEC-2026-0620\"")
                .skip(1)
                // To the end of the entry: a deny.toml inline table, or an
                // osv-scanner.toml table, which a blank line or the file ends.
                .map(|rest| {
                    let end = [" },", "\n\n"]
                        .iter()
                        .filter_map(|close| rest.find(close))
                        .min()
                        .unwrap_or(rest.len());
                    &rest[..end]
                })
                .collect();
            assert_eq!(entries.len(), 1, "{file}: one RUSTSEC-2026-0620 entry");
            let entry = entries[0];
            for needed in [
                format!("={MIRRORS}"),
                "build/rustsec_2026_0620.rs".to_owned(),
                format!("review by {EXCEPTION_REVIEW_BY}"),
            ] {
                assert!(
                    entry.contains(&needed),
                    "{file}: the exception names {needed}"
                );
            }
        }
        let osv = include_str!("../osv-scanner.toml");
        let entry = osv
            .split("id = \"RUSTSEC-2026-0620\"")
            .nth(1)
            .expect("osv-scanner.toml waives it");
        assert!(
            entry
                .trim_start()
                .starts_with(&format!("ignoreUntil = {EXCEPTION_REVIEW_BY}\n")),
            "osv-scanner.toml: the waiver expires on {EXCEPTION_REVIEW_BY}"
        );
    }
}
