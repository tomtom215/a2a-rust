#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
#
# Each SQL store feature across the workspace SQL crates compiles only its own
# driver: `postgres` alone must not link SQLite, and `sqlite` alone must not
# link the PostgreSQL driver.
#
# `cargo tree -i` exits 0 whether or not the package is in the graph, so
# the check is on its output.
set -euo pipefail
cd "$(dirname "$0")/.."

SQL_CRATES=(
  a2a-protocol-server
  a2a-audit
  a2a-swarm
  a2a-tool-loop
)

fail=0
absent() {
  local crate=$1 feature=$2 package=$3
  local found
  found=$(cargo tree -q -p "$crate" --no-default-features \
    --features "$feature" -e normal -i "$package" 2>/dev/null || true)
  if [ -n "$found" ]; then
    echo "FAIL: $crate --features $feature links $package:"
    echo "$found" | head -5
    fail=1
  else
    echo "ok: $crate --features $feature does not link $package"
  fi
}
present() {
  local crate=$1 feature=$2 package=$3
  if [ -z "$(cargo tree -q -p "$crate" --no-default-features \
    --features "$feature" -e normal -i "$package" 2>/dev/null || true)" ]; then
    echo "FAIL: $crate --features $feature does not link $package; the check above proves nothing"
    fail=1
  fi
}

for crate in "${SQL_CRATES[@]}"; do
  absent "$crate" postgres libsqlite3-sys
  absent "$crate" sqlite sqlx-postgres
  # Controls: each driver is found where it belongs, so an empty result above
  # means absent rather than a broken query.
  present "$crate" sqlite libsqlite3-sys
  present "$crate" postgres sqlx-postgres
done

exit $fail
