// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Refuses a build that would compile the curve25519-dalek 4.1.3 backend
//! RUSTSEC-2026-0620 affects (see `build/rustsec_2026_0620.rs`). The binding
//! reaches that crate through `agntcy-slim-auth` -> `ed25519-dalek` 2, which no
//! release of the SLIM stack has moved past, so the advisory's mitigation (a
//! stable compiler, or the serial backend on nightly) is enforced here rather
//! than assumed.

#[path = "build/rustsec_2026_0620.rs"]
mod rustsec_2026_0620;

use std::env::var;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=build/rustsec_2026_0620.rs");

    let rustc = var("RUSTC").unwrap_or_else(|_| "rustc".to_owned());
    let mut command = match var("RUSTC_WRAPPER").ok().filter(|w| !w.is_empty()) {
        Some(wrapper) => {
            let mut command = Command::new(wrapper);
            command.arg(&rustc);
            command
        }
        None => Command::new(&rustc),
    };
    let output = command
        .arg("-vV")
        .output()
        .unwrap_or_else(|e| panic!("could not run `{rustc} -vV`: {e}"));
    let verbose = String::from_utf8_lossy(&output.stdout);
    let release = verbose
        .lines()
        .find_map(|line| line.strip_prefix("release: "))
        .unwrap_or_else(|| panic!("`{rustc} -vV` printed no `release:` line"));

    let target_arch = var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let pointer_width = var("CARGO_CFG_TARGET_POINTER_WIDTH").ok();
    let bits = var("CARGO_CFG_CURVE25519_DALEK_BITS").ok();
    let backend = var("CARGO_CFG_CURVE25519_DALEK_BACKEND").ok();
    let inputs = rustsec_2026_0620::Inputs {
        release,
        target_arch: &target_arch,
        pointer_width: pointer_width.as_deref(),
        bits: bits.as_deref(),
        backend: backend.as_deref(),
    };
    assert!(
        !rustsec_2026_0620::affected(&inputs),
        "this build would compile curve25519-dalek {}'s AVX-512 backend, which \
         RUSTSEC-2026-0620 affects: rustc {release} is a nightly and the target is \
         x86_64. Build with a stable rustc, or select the serial backend with \
         RUSTFLAGS='--cfg curve25519_dalek_backend=\"serial\"'.",
        rustsec_2026_0620::MIRRORS,
    );
}
