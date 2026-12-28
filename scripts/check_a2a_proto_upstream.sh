#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
#
# Nightly drift alarm. The SDK generates types from a preview branch while
# serving a stable protocol. Compare each upstream schema with its own pin.
# Offline regression tests: bash scripts/ci/test_proto_upstream.sh
#
# Exit 0 for agreement, 1 for drift or malformed pins, 3 for network failure.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PIN_FILE="$REPO_ROOT/proto/UPSTREAM"
VENDORED="$REPO_ROOT/crates/a2a-protocol-types/proto/a2a_v1/a2a.proto"

pin() { sed -n "s/^$1=//p" "$PIN_FILE"; }
REPOSITORY=$(pin repository)
REF=$(pin ref)
COMMIT=$(pin commit)
FILE_PATH=$(pin path)
SHA256=$(pin sha256)
RELEASE_TAG=$(pin release_tag)
RELEASE_COMMIT=$(pin release_commit)
RELEASE_SHA256=$(pin release_sha256)
for v in REPOSITORY REF COMMIT FILE_PATH SHA256 RELEASE_TAG RELEASE_COMMIT RELEASE_SHA256; do
    if [[ -z ${!v} || ${!v} == *$'\n'* ]]; then
        printf 'check_a2a_proto_upstream: expected one value for %s in %s\n' "$v" "$PIN_FILE" >&2
        exit 1
    fi
done

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
git init --quiet --bare "$tmp/up"
if ! git ls-remote --refs "$REPOSITORY" "$REF" 'refs/tags/v*' >"$tmp/refs"; then
    echo 'check_a2a_proto_upstream: upstream unreachable, verification incomplete' >&2
    exit 3
fi

# Resolve tag objects to commits, including annotated releases. Disable auto
# maintenance so the scratch repository has no background writers at exit.
fetch_file() {
    if ! git -C "$tmp/up" -c maintenance.auto=false -c gc.auto=0 \
        fetch --quiet --no-tags --depth 1 "$REPOSITORY" "$1"; then
        printf 'check_a2a_proto_upstream: could not fetch %s\n' "$1" >&2
        exit 3
    fi
    git -C "$tmp/up" show "FETCH_HEAD^{commit}:$FILE_PATH" >"$2"
}
sha_of() { sha256sum "$1" | cut -d' ' -f1; }
drift=0
report_drift() {
    printf 'check_a2a_proto_upstream: %s\n' "$1" >&2
    drift=1
}
compare() {
    if ! cmp -s "$1" "$2"; then
        report_drift "$3"
        diff -u "$1" "$2" | head -60 >&2 || true
    fi
}

# Check the immutable build input, then compare the moving branch tip by
# content. Unrelated commits on the preview branch need no re-vendoring.
fetch_file "$COMMIT" "$tmp/pinned.proto"
if [[ $(sha_of "$tmp/pinned.proto") != "$SHA256" ]]; then
    report_drift "$FILE_PATH at $COMMIT differs from the pinned sha256"
fi
compare "$tmp/pinned.proto" "$VENDORED" "vendored proto differs from $COMMIT"
tip=$(awk -v ref="$REF" '$2 == ref {print $1}' "$tmp/refs")
if [[ -z $tip ]]; then
    report_drift "$REF no longer exists upstream"
elif [[ $tip != "$COMMIT" ]]; then
    fetch_file "$tip" "$tmp/tip.proto"
    compare "$tmp/pinned.proto" "$tmp/tip.proto" "$REF changed the proto since $COMMIT"
fi

# The stable tag must still point to the same commit and schema. Compare
# newer stable releases to this file, never to the preview-only fields.
if ! grep -Fqx "refs/tags/$RELEASE_TAG" < <(cut -f2 "$tmp/refs"); then
    report_drift "release $RELEASE_TAG no longer exists upstream"
    exit 1
fi
fetch_file "refs/tags/$RELEASE_TAG" "$tmp/release.proto"
if [[ $(git -C "$tmp/up" rev-parse 'FETCH_HEAD^{commit}') != "$RELEASE_COMMIT" ]]; then
    report_drift "$RELEASE_TAG moved from $RELEASE_COMMIT"
fi
if [[ $(sha_of "$tmp/release.proto") != "$RELEASE_SHA256" ]]; then
    report_drift "$RELEASE_TAG differs from the pinned release_sha256"
fi
latest=$(awk '$2 ~ /^refs\/tags\/v[0-9]+\.[0-9]+\.[0-9]+$/ { sub("^refs/tags/", "", $2); print $2 }' \
    "$tmp/refs" | sort -V | tail -n 1)
if [[ -z $latest ]]; then
    report_drift 'no stable vX.Y.Z release tag found'
elif [[ $latest != "$RELEASE_TAG" ]]; then
    fetch_file "refs/tags/$latest" "$tmp/latest.proto"
    compare "$tmp/release.proto" "$tmp/latest.proto" "$latest changed the stable proto since $RELEASE_TAG"
fi

fetch_file refs/heads/main "$tmp/main.proto"
if cmp -s "$tmp/main.proto" "$tmp/release.proto"; then
    main_note="main matches $RELEASE_TAG"
else
    main_note="main differs from $RELEASE_TAG (informational)"
fi
if ((drift)); then
    exit 1
fi
printf 'check_a2a_proto_upstream: verified %s at %s, stable %s (latest %s), %s\n' \
    "$REF" "$COMMIT" "$RELEASE_TAG" "$latest" "$main_note"
