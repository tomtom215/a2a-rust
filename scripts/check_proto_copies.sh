#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
#
# Asserts every vendored copy of the canonical A2A proto is byte-identical.
#
# Why copies exist at all: `crates/a2a-protocol-types/proto/` ships inside the
# published `a2a-protocol-types` crate (for `method.rs` and `proto_schema_sync`
# schema-parity tests), while `proto/` is the repository-root source of truth
# that `tools/a2a-codegen` reads to generate both the public domain types and
# the committed `prost`/`tonic` `lf_a2a_v1.rs` modules. Keeping them checked
# guarantees the crate-local reference and codegen source never diverge.
#
# Exit codes: 0 all copies agree, 1 drift, 2 a copy is missing.

set -Eeuo pipefail

REPO_ROOT=$(git rev-parse --show-toplevel)
cd "$REPO_ROOT"

# The reference copy. `a2a-protocol-types` owns the message types the rest of
# the workspace re-exports, so its tree is the crate-local reference copy.
REFERENCE="crates/a2a-protocol-types/proto"

# Every other tree that must match it, and why it exists.
#   proto — repo-root copy read by `tools/a2a-codegen` and external readers
COPIES=(
    "proto"
)

fail=0
missing=0

# Compare the whole a2a_v1 tree, not just a2a.proto: the google/api/*.proto
# imports are part of the compiled interface, and a drifted `http.proto`
# changes generated code just as surely as a drifted `a2a.proto`.
mapfile -t REFERENCE_FILES < <(find "$REFERENCE/a2a_v1" -type f -name '*.proto' | sort)

if [ "${#REFERENCE_FILES[@]}" -eq 0 ]; then
    printf 'check_proto_copies: no .proto files under %s — wrong path?\n' \
        "$REFERENCE/a2a_v1" >&2
    exit 2
fi

for copy in "${COPIES[@]}"; do
    for ref in "${REFERENCE_FILES[@]}"; do
        rel=${ref#"$REFERENCE/"}
        other="$copy/$rel"
        if [ ! -f "$other" ]; then
            printf 'MISSING  %s (present in %s)\n' "$other" "$REFERENCE" >&2
            missing=1
            continue
        fi
        if ! cmp -s "$ref" "$other"; then
            printf 'DRIFT    %s differs from %s\n' "$other" "$ref" >&2
            fail=1
        fi
    done

    # The other direction: a copy carrying a file the reference does not. An
    # orphan .proto in one crate is drift too — it compiles into that crate's
    # generated code and nowhere else.
    while IFS= read -r extra; do
        rel=${extra#"$copy/"}
        if [ ! -f "$REFERENCE/$rel" ]; then
            printf 'EXTRA    %s has no counterpart in %s\n' "$extra" "$REFERENCE" >&2
            fail=1
        fi
    done < <(find "$copy/a2a_v1" -type f -name '*.proto' 2>/dev/null | sort)
done

# The reference must also be the upstream revision it claims to be. Until
# 2026-10-10 nothing checked that: every copy agreed with every other while all
# six were still A2A v1.0.0's text, five months after v1.0.1 rewrote the tenant
# comments. `proto/UPSTREAM` records the revision; this is the offline half of
# the check (`check_a2a_proto_upstream.sh` is the online half).
PIN_FILE="proto/UPSTREAM"
pinned_sha=$(sed -n 's/^sha256=//p' "$PIN_FILE")
if [ -z "$pinned_sha" ]; then
    printf 'MISSING  sha256= in %s\n' "$PIN_FILE" >&2
    missing=1
else
    actual=$(sha256sum "$REFERENCE/a2a_v1/a2a.proto" | cut -d' ' -f1)
    if [ "$actual" != "$pinned_sha" ]; then
        printf 'DRIFT    %s hashes to %s; %s pins %s\n' \
            "$REFERENCE/a2a_v1/a2a.proto" "$actual" "$PIN_FILE" "$pinned_sha" >&2
        fail=1
    fi
fi

if [ "$missing" -ne 0 ]; then
    printf '\ncheck_proto_copies: a vendored copy is incomplete. Copy the missing\n' >&2
    printf 'file(s) from %s, or drop the tree from COPIES if it is gone.\n' "$REFERENCE" >&2
    exit 2
fi

if [ "$fail" -ne 0 ]; then
    printf '\ncheck_proto_copies: vendored protos disagree.\n' >&2
    printf 'Sync %s and proto/ so schema-parity tests and tools/a2a-codegen\n' "$REFERENCE" >&2
    printf 'read the exact same schema, then regenerate committed modules.\n' >&2
    exit 1
fi

# Keep the nightly alarm covered in offline CI as well.
bash scripts/ci/test_proto_upstream.sh

printf 'check_proto_copies: %d file(s) x %d cop(ies) — all identical, a2a.proto = %s %s\n' \
    "${#REFERENCE_FILES[@]}" "${#COPIES[@]}" \
    "$(sed -n 's/^ref=//p' "$PIN_FILE")" "$pinned_sha"
