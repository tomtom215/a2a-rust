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
# Export CARGO_TARGET_DIR so standalone `--manifest-path` legs (such as
# `examples/deploy-agent/Cargo.toml`) reuse compiled workspace dependencies.
# Nextest resolves its store (`target/nextest/<profile>/junit.xml`) relative
# to the standalone manifest's workspace root rather than `$CARGO_TARGET_DIR`,
# so `junit` below follows `--manifest-path` when given.
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/target}"
profile=default
manifest=""
args=("$@")
for ((i = 0; i < ${#args[@]}; i++)); do
    case "${args[i]}" in
        --profile) profile="${args[i + 1]:-default}" ;;
        --profile=*) profile="${args[i]#--profile=}" ;;
        --manifest-path) manifest="${args[i + 1]:-}" ;;
        --manifest-path=*) manifest="${args[i]#--manifest-path=}" ;;
    esac
done
if [ -n "$manifest" ]; then
    case "$manifest" in
        /*) manifest_dir=$(dirname "$manifest") ;;
        *)  manifest_dir=$(dirname "$root/$manifest") ;;
    esac
    junit="$manifest_dir/target/nextest/$profile/junit.xml"
else
    junit="$CARGO_TARGET_DIR/nextest/$profile/junit.xml"
fi
legs_root="${RUNNER_TEMP:-$root/target}/a2a-legs"
out="$legs_root/$name"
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

# When `A2A_PRUNE_TEST_BINARIES=1` is set (local low-RAM/disk workstations),
# unconditionally remove this leg's compiled test executables after recording
# `list.json` and `junit.xml`.
#
# On GitHub Actions (unless `A2A_PRUNE_TEST_BINARIES=0`), prune lazily only
# when free disk space on `$CARGO_TARGET_DIR` drops below
# `A2A_PRUNE_MIN_FREE_MIB` (default 6144 MiB = 6 GiB). Earlier legs such as
# `default` share identical test binaries with `signing`, `tracing`,
# `websocket`, and `grpc` (and `auth-jwt` with `auth-jwt-tls-rustls`); keeping
# binaries cached while disk headroom is healthy avoids relinking ~168 test
# executables multiple times (~12 min/job on Linux) while still preventing
# ENOSPC / SIGBUS on later feature legs. Every `.rlib`/`.rmeta` stays cached.
if [ -f "$out/list.json" ] && {
    [ "${A2A_PRUNE_TEST_BINARIES:-}" = "1" ] ||
    { [ "${GITHUB_ACTIONS:-}" = "true" ] && [ "${A2A_PRUNE_TEST_BINARIES:-}" != "0" ]; }
}; then
    py=$(command -v python3 || command -v python || true)
    if [ -n "$py" ]; then
        "$py" - "$out/list.json" "$CARGO_TARGET_DIR" "$legs_root" "$name" \
            "${A2A_PRUNE_TEST_BINARIES:-}" "${A2A_PRUNE_MIN_FREE_MIB:-6144}" <<'PY' || true
import json, pathlib, shutil, sys

listing_path = pathlib.Path(sys.argv[1])
target_root = pathlib.Path(sys.argv[2]).resolve()
legs_root = pathlib.Path(sys.argv[3])
current_leg = sys.argv[4]
force_prune = sys.argv[5] == "1"
try:
    min_free_bytes = max(0, int(sys.argv[6])) * 1024 * 1024
except ValueError:
    min_free_bytes = 6144 * 1024 * 1024


def binaries_in(path: pathlib.Path) -> list[pathlib.Path]:
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return []
    out: list[pathlib.Path] = []
    for suite in (data.get("rust-suites") or {}).values():
        raw = suite.get("binary-path")
        if not raw:
            continue
        try:
            resolved = pathlib.Path(raw).resolve()
            resolved.relative_to(target_root)
        except (OSError, ValueError):
            continue
        out.append(resolved)
    return out


if force_prune:
    for p in binaries_in(listing_path):
        if p.is_file():
            p.unlink(missing_ok=True)
    sys.exit(0)

if not target_root.exists() or shutil.disk_usage(target_root).free >= min_free_bytes:
    sys.exit(0)

# Disk headroom is below threshold: reclaim older non-`default` legs first
# (preserving binaries shared with `default` until `default` itself must be
# pruned), then `default`, then the current leg, stopping as soon as headroom
# is restored.
default_bins: set[pathlib.Path] = set()
default_listing = legs_root / "default" / "list.json"
if default_listing.is_file():
    default_bins = set(binaries_in(default_listing))

other_legs = sorted(
    (p for p in legs_root.glob("*/list.json")
     if p.parent.name not in ("default", current_leg)),
    key=lambda p: p.stat().st_mtime,
)
ordered: list[tuple[pathlib.Path, bool]] = [(p, True) for p in other_legs]
if current_leg != "default" and default_listing.is_file():
    ordered.append((default_listing, False))
ordered.append((listing_path, False))

for cand_listing, protect_default in ordered:
    for p in binaries_in(cand_listing):
        if protect_default and p in default_bins:
            continue
        if p.is_file():
            p.unlink(missing_ok=True)
    if shutil.disk_usage(target_root).free >= min_free_bytes:
        break
PY
    fi
fi

exit "$status"
