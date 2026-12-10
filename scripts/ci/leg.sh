#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
#
# Runs one test leg of ci.yml's `test` job and keeps its evidence apart from
# every other leg's (FND-13, review findings E6 and E7).
#
#   scripts/ci/leg.sh NAME cargo nextest run --profile ci ARGS...
#
# The command runs exactly as given and its exit status is this script's.
# Afterwards, whatever it did, `${RUNNER_TEMP:-target}/a2a-legs/NAME/` holds:
#
#   junit.xml   the run's JUnit report, copied from where the nextest profile
#               writes it (`.config/nextest.toml`), which every leg overwrote
#   list.json   `cargo nextest list` for the same arguments: what the run
#               was asked to select, so an empty or partial run is visible
#   meta        leg, commit, OS, toolchain, host triple, exit status and command
#
# `scripts/ci/check_leg_reports.py` reads them: a leg whose report is missing,
# empty, partial, failing or of another commit fails the job, as does a leg
# the workflow names that left nothing.

set -uo pipefail

if [ "$#" -lt 4 ] || [ "$2 $3 $4" != "cargo nextest run" ]; then
    echo "usage: $0 NAME cargo nextest run [ARGS...]" >&2
    exit 2
fi
name=$1
shift
if ! [[ "$name" =~ ^[a-z0-9][a-z0-9-]*$ ]]; then
    echo "leg.sh: leg name '$name' is not lowercase letters, digits and hyphens" >&2
    exit 2
fi

root=$(git rev-parse --show-toplevel)
profile=default
args=("$@")
for ((i = 0; i < ${#args[@]}; i++)); do
    case "${args[i]}" in
        --profile) profile="${args[i + 1]:-default}" ;;
        --profile=*) profile="${args[i]#--profile=}" ;;
    esac
done
junit="${CARGO_TARGET_DIR:-$root/target}/nextest/$profile/junit.xml"
out="${RUNNER_TEMP:-$root/target}/a2a-legs/$name"
rm -rf "$out"
mkdir -p "$out"
# A report an earlier leg left is never this leg's.
rm -f "$junit"

"$@"
status=$?

[ -f "$junit" ] && cp "$junit" "$out/junit.xml"
# Strip `nextest run`-only flags that `nextest list` does not accept (e.g.
# `--test-threads` when someone runs a leg locally) so `list.json` and the
# post-leg binary pruner still succeed.
list=(cargo nextest list)
i=3
while [ "$i" -lt "${#args[@]}" ]; do
    a="${args[i]}"
    case "$a" in
        --test-threads|-j|--retries|--status-level|--final-status-level|--failure-output|--success-output|--max-fail)
            i=$((i + 2))
            continue
            ;;
        --test-threads=*|-j=*|--retries=*|--status-level=*|--final-status-level=*|--failure-output=*|--success-output=*|--max-fail=*|--no-fail-fast|--fail-fast)
            i=$((i + 1))
            continue
            ;;
    esac
    list+=("$a")
    i=$((i + 1))
done
"${list[@]}" --message-format json >"$out/list.json" 2>"$out/list.err" || rm -f "$out/list.json"

# Outside a runner, the OS as check_leg_reports.py names it (`this_os`), so
# that preflight's check of this meta holds on a Mac too (R-025).
os=${RUNNER_OS:-$(uname -s)}
case "$os" in
    Darwin) os=macOS ;;
    MINGW* | MSYS* | CYGWIN*) os=Windows ;;
esac
{
    printf 'leg=%s\n' "$name"
    printf 'sha=%s\n' "$(git -C "$root" rev-parse HEAD)"
    printf 'os=%s\n' "$os"
    printf 'toolchain=%s\n' "$(rustc -V 2>/dev/null | tr -d '\r')"
    printf 'host=%s\n' "$(rustc -vV 2>/dev/null | tr -d '\r' | sed -n 's/^host: //p')"
    printf 'exit=%s\n' "$status"
    printf 'command=%s\n' "$*"
} >"$out/meta"

# On GitHub Actions (or when A2A_PRUNE_TEST_BINARIES=1), remove only this
# leg's compiled test executables after recording `list.json` and `junit.xml`.
# Every `.rlib`/`.rmeta` dependency stays cached across all 16 feature legs,
# while reclaiming gigabytes of feature-hashed test binaries so the runner
# cannot hit ENOSPC / SIGBUS on later legs.
if [ -f "$out/list.json" ] && { [ "${GITHUB_ACTIONS:-}" = "true" ] || [ "${A2A_PRUNE_TEST_BINARIES:-0}" = "1" ]; }; then
    py=$(command -v python3 || command -v python || true)
    if [ -n "$py" ]; then
        "$py" - "$out/list.json" "${CARGO_TARGET_DIR:-$root/target}" <<'PY' || true
import json, pathlib, sys
listing_path, target_root = pathlib.Path(sys.argv[1]), pathlib.Path(sys.argv[2]).resolve()
try:
    data = json.loads(listing_path.read_text(encoding="utf-8"))
except (OSError, ValueError):
    sys.exit(0)
for suite in (data.get("rust-suites") or {}).values():
    raw = suite.get("binary-path")
    if not raw:
        continue
    p = pathlib.Path(raw)
    try:
        resolved = p.resolve()
        resolved.relative_to(target_root)
    except (OSError, ValueError):
        continue
    if resolved.is_file():
        resolved.unlink(missing_ok=True)
PY
    fi
fi

exit "$status"
