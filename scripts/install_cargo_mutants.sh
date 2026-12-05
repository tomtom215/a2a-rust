#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
#
# Installs the cargo-mutants the mutation gate runs, and the cargo-nextest it
# runs tests with, at pinned versions — then proves the installed cargo-mutants
# carries this repository's patch.
#
# Why a patched build. Stock cargo-mutants 27.1.0 makes no *viable* "replace
# the function body" mutant for two return-type shapes this codebase is full
# of, so those bodies were never graded (audit N9, N11):
#
#   - a `Result` alias not spelled `Result` (`ClientResult<T>`, `A2aResult<T>`):
#     it recognises a `Result` only by that exact last path segment, so it
#     emits `ClientResult::new()`-style replacements that never compile — 184
#     functions, measured 2026-09-23;
#   - `Pin<Box<dyn Future<Output = T> + ..>>`, the return type of every
#     object-safe async trait method (`TaskStore`, `ServerInterceptor`, …): it
#     has no case for it at all — 162 functions.
#
# `scripts/cargo-mutants/27.1.0-result-aliases-and-boxed-futures.patch` adds
# both cases to `src/fnvalue.rs`, and teaches `src/visit.rs` that a boxed
# future already yielding the replacement (`Box::pin(async { Ok(()) })`, an
# `after` hook's whole body) is the function unchanged, not a mutant — the
# stock text comparison missed it for differing only in `async move` or `()`.
# Unit tests for each, in cargo-mutants' own style.
# It is kept here, not proposed upstream (a maintainer decision, 2026-09-24).
# Its licence, provenance, hashes and the proof that the installed binary
# carries it are in scripts/cargo-mutants/README.md. A future cargo-mutants
# release is adopted only by re-deriving the patch against it and re-running
# that proof; the self-test below is what refuses a binary without it.
#
# Why not `cargo install cargo-mutants`: that installs whatever is newest, so
# the version the documents cite is an accident of when they were written
# (audit N4), and it cannot carry a patch. Why not a fork: a fork is a second
# repository to trust and keep current; a checksum-pinned crates.io tarball and
# a patch of under 200 lines in this repository are both reviewed here.
#
# Usage:
#   scripts/install_cargo_mutants.sh              install both, then self-test
#   scripts/install_cargo_mutants.sh --self-test BIN
#                                                 only check BIN for the patch
#
# Installs where `cargo install` does (`CARGO_INSTALL_ROOT`, else
# `CARGO_HOME`, else ~/.cargo). Exit 0 on success; non-zero, naming the step,
# on a checksum mismatch, a patch that does not apply exactly, a failed build,
# or a binary without the patch.
#
# What it does not build again (R-034, 2026-12-03). The scheduled sweep's
# shards each compiled both tools, ~229 s of a shard's setup, and nextest from
# source although ci.yml installs it from a checked archive:
#
#   - cargo-nextest comes from scripts/ci/install_nextest.sh, the release
#     archive checked against a pinned SHA-256, on every platform that script
#     has a digest for. A digest mismatch fails the install; it never falls
#     back to a build. Elsewhere (no archive is pinned for the platform) it is
#     built from source only when A2A_NEXTEST_SOURCE_BUILD=1 says so, and the
#     install fails otherwise, naming that input.
#   - cargo-mutants is built once per key: the version, the .crate's pinned
#     SHA-256, the patch's SHA-256 and the platform (`uname -sm`), written
#     with the binary's own SHA-256 to `cargo-mutants.a2a-stamp` beside it. A
#     binary whose stamp names this key and this binary, and which passes the
#     patch self-test, is kept; anything else is rebuilt. The workflow caches
#     those two files under a key of this script and the patch, so a warm
#     shard skips the build. The toolchain is not in the key: the binary is a
#     native executable that does not load it, and the self-test, run on every
#     install, is the behavioural proof that holds on any toolchain
#     (scripts/cargo-mutants/README.md, "Proof").
#
# scripts/ci/test_install_cargo_mutants.py runs this script with a fake cargo,
# curl and uname: the archive path is taken, a wrong digest fails, nothing is
# built when the stamp holds, and `cargo install cargo-nextest` never runs on
# a platform with an archive.

set -euo pipefail

CARGO_MUTANTS_VERSION=27.1.0
# The crates.io index's `cksum` for cargo-mutants 27.1.0: the SHA-256 of the
# `.crate` file. Checked 2026-09-23 against https://index.crates.io/ca/rg/cargo-mutants.
CARGO_MUTANTS_SHA256=07072e7bcdeb425d5e5fdbfd9f15a2c749e23cb2edf5ef40aee5876760ae1cf9
CARGO_NEXTEST_VERSION=0.9.146

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PATCH="$REPO_ROOT/scripts/cargo-mutants/${CARGO_MUTANTS_VERSION}-result-aliases-and-boxed-futures.patch"

# Lists the mutants of a small fixture and requires the replacements only the
# patched build makes (stock 27.1.0 lists neither), and no mutant of a boxed
# future whose body already is the replacement.
self_test() {
    local bin="$1" dir listing
    dir="$(mktemp -d)"
    mkdir -p "$dir/src"
    cat > "$dir/Cargo.toml" <<'TOML'
[package]
name = "cargo-mutants-self-test"
version = "0.0.0"
edition = "2021"
publish = false

[workspace]
TOML
    cat > "$dir/src/lib.rs" <<'RUST'
use std::future::Future;
use std::pin::Pin;

pub type ProbeResult<T> = Result<T, String>;

pub fn alias() -> ProbeResult<bool> {
    Ok(true)
}

pub fn boxed<'a>() -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
    Box::pin(async { true })
}

pub fn idle<'a>() -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
    Box::pin(async {})
}
RUST
    # `--colors=never`: the listing is matched as text below, and CI sets
    # CARGO_TERM_COLOR=always, which cargo-mutants honours — the replacements
    # then arrive wrapped in escape codes and no plain match can find them.
    listing="$("$bin" mutants --list --colors=never --dir "$dir" 2>&1)" || {
        printf 'install_cargo_mutants: %s mutants --list failed:\n%s\n' "$bin" "$listing" >&2
        rm -rf "$dir"
        return 1
    }
    rm -rf "$dir"
    local missing=0
    if ! grep -qF 'replace alias -> ProbeResult<bool> with Ok(false)' <<<"$listing"; then
        printf 'install_cargo_mutants: %s makes no Ok(..) replacement for a Result alias (N9)\n' "$bin" >&2
        missing=1
    fi
    if ! grep -qF 'with Box::pin(async move{false})' <<<"$listing"; then
        printf 'install_cargo_mutants: %s makes no body replacement for a boxed future (N11)\n' "$bin" >&2
        missing=1
    fi
    if grep -qF 'replace idle ' <<<"$listing"; then
        printf 'install_cargo_mutants: %s mutates a boxed future into itself\n' "$bin" >&2
        missing=1
    fi
    if [ "$missing" -ne 0 ]; then
        printf 'The binary is not the patched build this gate requires. Its listing was:\n%s\n' "$listing" >&2
        return 1
    fi
    printf 'install_cargo_mutants: %s carries the patch\n' "$bin"
}

if [ "${1:-}" = "--self-test" ]; then
    [ $# -eq 2 ] || { echo "usage: $0 --self-test BIN" >&2; exit 2; }
    self_test "$2"
    exit $?
fi
[ $# -eq 0 ] || { echo "usage: $0 [--self-test BIN]" >&2; exit 2; }

bin_dir="${CARGO_INSTALL_ROOT:-${CARGO_HOME:-$HOME/.cargo}}/bin"
mkdir -p "$bin_dir"
stamp="$bin_dir/cargo-mutants.a2a-stamp"
patch_sha="$(sha256sum "$PATCH" | cut -d' ' -f1)"
key="cargo-mutants ${CARGO_MUTANTS_VERSION} crate ${CARGO_MUTANTS_SHA256} patch ${patch_sha} on $(uname -sm)"

# The stamp's first line is the key, its second the SHA-256 of the binary it
# was written for. Both must hold, and the self-test must pass, to keep it.
installed_is_current() {
    [ -x "$bin_dir/cargo-mutants" ] && [ -f "$stamp" ] || return 1
    [ "$(sed -n 1p "$stamp")" = "$key" ] || return 1
    [ "$(sed -n 2p "$stamp")" = "$(sha256sum "$bin_dir/cargo-mutants" | cut -d' ' -f1)" ] || return 1
    self_test "$bin_dir/cargo-mutants" >/dev/null 2>&1
}

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

if installed_is_current; then
    echo "install_cargo_mutants: cargo-mutants already built for: $key"
else
    rm -f "$stamp"
    crate="$work/cargo-mutants-${CARGO_MUTANTS_VERSION}.crate"
    # The same checked, retried download every workflow uses.
    if ! "$REPO_ROOT/scripts/ci/fetch_verified.sh" \
        "https://static.crates.io/crates/cargo-mutants/cargo-mutants-${CARGO_MUTANTS_VERSION}.crate" \
        "$CARGO_MUTANTS_SHA256" "$crate"; then
        echo "install_cargo_mutants: cargo-mutants-${CARGO_MUTANTS_VERSION}.crate does not match the pinned SHA-256" >&2
        exit 1
    fi

    tar -xzf "$crate" -C "$work"
    src="$work/cargo-mutants-${CARGO_MUTANTS_VERSION}"
    # `--fuzz=0`: the patch must apply exactly, or it is not the reviewed change.
    if ! patch -d "$src" -p1 --forward --fuzz=0 --no-backup-if-mismatch --quiet < "$PATCH"; then
        echo "install_cargo_mutants: $PATCH does not apply exactly to cargo-mutants ${CARGO_MUTANTS_VERSION}" >&2
        exit 1
    fi

    cargo install --locked --force --path "$src"
fi

# A nextest already installed at the pinned version (scripts/ci/install_nextest.sh
# puts one there from its checked archive) is kept; any other version is replaced.
nextest_is_pinned() {
    "$bin_dir/cargo-nextest" nextest --version 2>/dev/null | head -n 1 \
        | grep -Eq "^cargo-nextest ${CARGO_NEXTEST_VERSION//./\\.}( |$)"
}
# The platforms scripts/ci/install_nextest.sh pins an archive for. It maps by
# `uname -s` alone, so the architecture is checked here: an x86_64 archive on
# another Linux would not run.
nextest_archive_platform() {
    case "$(uname -s)/$(uname -m)" in
        Linux/x86_64 | Darwin/* | MINGW*/x86_64 | MSYS*/x86_64 | CYGWIN*/x86_64) return 0 ;;
        *) return 1 ;;
    esac
}
if nextest_is_pinned; then
    echo "install_cargo_mutants: cargo-nextest $CARGO_NEXTEST_VERSION already installed"
elif nextest_archive_platform; then
    "$REPO_ROOT/scripts/ci/install_nextest.sh" "$bin_dir"
elif [ "${A2A_NEXTEST_SOURCE_BUILD:-}" = "1" ]; then
    echo "install_cargo_mutants: no pinned nextest archive for $(uname -sm); building from source (A2A_NEXTEST_SOURCE_BUILD=1)"
    cargo install --locked --force cargo-nextest --version "$CARGO_NEXTEST_VERSION"
else
    echo "install_cargo_mutants: no pinned cargo-nextest archive for $(uname -sm)." >&2
    echo "  Set A2A_NEXTEST_SOURCE_BUILD=1 to build $CARGO_NEXTEST_VERSION from source with cargo install --locked." >&2
    exit 1
fi
nextest_is_pinned || {
    echo "install_cargo_mutants: $bin_dir/cargo-nextest is not $CARGO_NEXTEST_VERSION after installing it" >&2
    exit 1
}

self_test "$bin_dir/cargo-mutants"
if [ ! -f "$stamp" ]; then
    printf '%s\n%s\n' "$key" "$(sha256sum "$bin_dir/cargo-mutants" | cut -d' ' -f1)" > "$stamp"
fi
