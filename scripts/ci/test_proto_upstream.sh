#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
#
# Exercise the upstream drift alarm offline against a disposable Git remote.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
up="$tmp/upstream"
vendor="$tmp/crates/a2a-protocol-types/proto/a2a_v1"
mkdir -p "$tmp/scripts" "$tmp/proto" "$vendor"
cp "$root/scripts/check_a2a_proto_upstream.sh" "$tmp/scripts/"
git init -q -b main "$up"
git -C "$up" config user.name 'Proto fixture'
git -C "$up" config user.email 'fixture@example.invalid'
git -C "$up" config tag.gpgsign false
write_proto() {
    printf '%s\n' "$1" > "$up/a2a.proto"
    git -C "$up" add a2a.proto
    git -C "$up" -c commit.gpgsign=false commit -qm "$1"
}
check() {
    local got=0
    bash "$tmp/scripts/check_a2a_proto_upstream.sh" >"$tmp/log" 2>&1 || got=$?
    if [[ $got != "$1" ]] || ! grep -Fq "$2" "$tmp/log"; then
        printf 'expected exit %s and %s, got %s\n' "$1" "$2" "$got" >&2
        cat "$tmp/log" >&2
        exit 1
    fi
}
write_proto stable
git -C "$up" tag -a -m stable v1.0.1
stable=$(git -C "$up" rev-parse HEAD)
release_hash=$(sha256sum "$up/a2a.proto" | cut -d' ' -f1)
git -C "$up" switch -qc dev-1.1
write_proto preview
git -C "$up" tag v1.1.0-rc
cp "$up/a2a.proto" "$vendor/"
cat >"$tmp/proto/UPSTREAM" <<PINS
repository=file://$up
ref=refs/heads/dev-1.1
commit=$(git -C "$up" rev-parse HEAD)
path=a2a.proto
sha256=$(sha256sum "$vendor/a2a.proto" | cut -d' ' -f1)
release_tag=v1.0.1
release_commit=$stable
release_sha256=$release_hash
PINS
check 0 'v1.0.1'
cp "$tmp/proto/UPSTREAM" "$tmp/pins"
sed 's/^release_sha256=.*/release_sha256=invalid/' "$tmp/pins" >"$tmp/proto/UPSTREAM"
check 1 'release_sha256'
cp "$tmp/pins" "$tmp/proto/UPSTREAM"
git -C "$up" -c commit.gpgsign=false commit --allow-empty -qm unrelated
check 0 'v1.0.1'
echo drift >>"$vendor/a2a.proto"
check 1 'vendored proto'
cp "$up/a2a.proto" "$vendor/"
write_proto changed-preview
check 1 'refs/heads/dev-1.1 changed the proto'
git -C "$up" switch -q main
git -C "$up" branch -f dev-1.1 v1.1.0-rc
git -C "$up" tag v1.0.2
check 0 'v1.0.2'
write_proto next-release
check 0 'main'
git -C "$up" tag v1.0.3
check 1 'v1.0.3'
git -C "$up" tag -f v1.0.1 >/dev/null
check 1 'v1.0.1 moved from'
echo 'test_proto_upstream: stable and preview drift checks passed'
