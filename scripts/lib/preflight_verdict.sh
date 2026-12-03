# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
#
# The identity of a preflight run and its verdict, as a file (sourced by
# scripts/preflight.sh).
#
# A caller reads the verdict from `${PREFLIGHT_VERDICT:-target/preflight/verdict.json}`,
# not from the terminal: on 2026-11-28 a background watcher read an earlier
# run's log and reported its result as the new run's, and a `| tail -1` turned
# a failing check's status into tail's. So:
#
#   * each run has a fresh invocation id, printed when it starts and written
#     in the verdict;
#   * the verdict file is deleted when a run starts, before its arguments
#     and toolchain are checked, and written, atomically, only when it
#     ends: a file present is the latest run's, and a run that was refused
#     or killed leaves none (until 2026-11-29 a refused run left the last
#     run's verdict in place);
#   * the verdict names the source it judged: HEAD, and a fingerprint of
#     everything not committed, untracked files by content (`clean` when
#     nothing is); a tree that changed while the run ran, or that could not
#     be read at its end, is INVALID, exit 3, not a pass; one that cannot be
#     read at its start is refused, exit 2.

#   * the verdict file is only the latest run's: every run also seals its own
#     record, verdict and evidence, under `$RUNS_DIR/<invocation>/`, which no
#     other run can claim or write (scripts/lib/preflight_record.py). On
#     2026-12-03 the pre-push hook's quick tier deleted a default-tier PASS
#     and its logs were in a mktemp directory nothing kept.

VERDICT_FILE="${PREFLIGHT_VERDICT:-$REPO_ROOT/target/preflight/verdict.json}"
RUNS_DIR="${PREFLIGHT_RUNS:-$(dirname "$VERDICT_FILE")/runs}"

# What is uncommitted, hashed with HEAD's tree: `clean` for nothing, and
# nothing at all, with a non-zero status, when the source cannot be read
# (scripts/lib/source_identity.py, which local.py's mutation fingerprint uses
# too). Untracked files count by content, not by name (R-020, 2026-12-02).
VERDICT_LIB_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
source_fingerprint() {
    python3 "$VERDICT_LIB_DIR/source_identity.py" "$REPO_ROOT"
}

verdict_begin() {
    INVOCATION=$(cat /proc/sys/kernel/random/uuid 2>/dev/null \
        || python3 -c 'import uuid; print(uuid.uuid4())')
    rm -f "$VERDICT_FILE"
    mkdir -p "$(dirname "$VERDICT_FILE")"
    SOURCE_HEAD=$(git -C "$REPO_ROOT" rev-parse HEAD)
    if ! SOURCE_TREE=$(source_fingerprint); then
        printf 'preflight: refused: the source it would judge cannot be identified\n' >&2
        exit 2
    fi
    if ! RUN_RECORD=$(python3 "$VERDICT_LIB_DIR/preflight_record.py" claim "$RUNS_DIR" "$INVOCATION"); then
        printf 'preflight: refused: cannot claim a record for invocation %s\n' "$INVOCATION" >&2
        exit 2
    fi
    STARTED=$(date -u +%Y-%m-%dT%H:%M:%SZ)
    printf 'preflight: invocation %s, %s tier, at %s (uncommitted: %s); verdict to %s, record %s\n' \
        "$INVOCATION" "$TIER" "${SOURCE_HEAD:0:12}" "$SOURCE_TREE" "$VERDICT_FILE" "$RUN_RECORD"
}

# Writes the verdict for the run's exit status $1, and returns the status the
# run should exit with: $1, or 3 when the source changed under the run.
verdict_end() {
    local status=$1 now
    now=$(source_fingerprint) || now="unidentifiable"
    if [ "$(git -C "$REPO_ROOT" rev-parse HEAD)" != "$SOURCE_HEAD" ] || [ "$now" != "$SOURCE_TREE" ]; then
        printf '\033[31mpreflight: INVALID: the source changed while it ran (%s, %s -> %s); nothing it checked stands.\033[0m\n' \
            "${SOURCE_HEAD:0:12}" "$SOURCE_TREE" "$now" >&2
        status=3
    fi
    # The rows go through the environment: the heredoc below is Python's
    # stdin, so a pipe into it would be lost (and was, the first time).
    if VERDICT_ROWS=$(printf '%s\n' "${RESULTS[@]-}") \
    VERDICT_TOOLCHAIN="${PREFLIGHT_TOOLCHAIN_RUSTC:-}|${PREFLIGHT_TOOLCHAIN_PIN:-}|${PREFLIGHT_TOOLCHAIN_PINNED:-0}" \
        python3 - "$VERDICT_FILE" "$INVOCATION" "$TIER" \
        "$SOURCE_HEAD" "$SOURCE_TREE" "$STARTED" "$status" \
        "$VERDICT_LIB_DIR" "$RUN_RECORD" "$LOG_DIR" <<'PY'
import json, os, sys, datetime, pathlib
path, invocation, tier, head, tree, started, status, lib, record, log_dir = sys.argv[1:]
gates = []
for row in os.environ.get("VERDICT_ROWS", "").splitlines():
    if row:
        verdict, code, secs, cmd = row.split("|", 3)
        gates.append({"verdict": verdict, "exit": int(code), "seconds": int(secs.rstrip("s")), "command": cmd})
code = int(status)
rustc, pin, pinned = os.environ.get("VERDICT_TOOLCHAIN", "||0").split("|")
# Off the pin (PREFLIGHT_ANY_TOOLCHAIN=1) the run is not CI's lint evidence.
toolchain = {"rustc": rustc, "pin": pin, "pinned": pinned == "1"}
doc = {"invocation": invocation, "tier": tier, "head": head, "uncommitted": tree, "started": started,
       "toolchain": toolchain,
       "finished": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
       "verdict": {0: "PASS", 3: "INVALID"}.get(code, "FAIL"), "exit": code,
       "gates_run": len(gates), "gates_failed": sum(g["verdict"] != "PASS" for g in gates), "gates": gates}
# The run's own record first: the latest-verdict file below is the one a
# later run deletes.
sys.path.insert(0, lib)
import preflight_record
doc = preflight_record.seal(pathlib.Path(record), pathlib.Path(log_dir), doc)
tmp = f"{path}.{invocation}.tmp"
with open(tmp, "w", encoding="utf-8") as f:
    json.dump(doc, f, indent=1)
os.replace(tmp, path)
PY
    then :; else
        printf '\033[31mpreflight: FAIL: the run record %s could not be sealed; no verdict stands.\033[0m\n' "$RUN_RECORD" >&2
        return 4
    fi
    printf 'preflight verdict: %s, invocation %s, at %s (uncommitted: %s)\n' \
        "$([ "$status" -eq 0 ] && echo PASS || { [ "$status" -eq 3 ] && echo INVALID || echo FAIL; })" \
        "$INVOCATION" "${SOURCE_HEAD:0:12}" "$SOURCE_TREE"
    return "$status"
}
