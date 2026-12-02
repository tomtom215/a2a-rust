#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
#
# Runs this repository's CI quality gates locally, before you push.
#
# Why this exists as a script rather than a list in CONTRIBUTING.md: a list of
# commands in prose gets partially run. In August 2026 two commits landed with
# unformatted test modules because `cargo clippy` and `cargo test` were run by
# hand and `cargo fmt --all -- --check` was not, leaving CI's formatting job red
# across two pushes. One command that runs every gate and reports each one
# removes the chance to skip a step by accident.
#
# The gate list is READ FROM .github/workflows/ci.yml rather than restated
# here, so a gate added to CI cannot silently go unrun locally. The tiers below
# name specific commands, and the script refuses to run if a named command is
# no longer present in the workflow — drift is a hard error, not a surprise in
# CI three pushes later.
#
# Usage:
#   scripts/preflight.sh              # default tier: fmt + clippy + tests (all and no default features)
#   scripts/preflight.sh --quick      # the gates that fail on a file other than the
#                                     # one edited; no build, no target/ (the hook's)
#   scripts/preflight.sh --fmt        # formatting only (seconds)
#   scripts/preflight.sh --full       # every gate in the fmt/clippy/test/doc jobs
#   scripts/preflight.sh --full --jobs static-checks,doc   # only those jobs' gates
#   scripts/preflight.sh --list       # show the CI gate inventory and exit
#   scripts/preflight.sh --fail-fast  # stop at the first failing gate
#   scripts/preflight.sh --force      # skip the free-space precheck
# Every tier selects the toolchain .github/ci-stable.txt names, as CI's lint jobs
# use; see check_toolchain (lib/preflight_prechecks.sh) for overrides.
#
# What `--full` needs that a laptop may not have, all measured 2026-08-19 and
# all reported by the precheck before any gate runs:
#
#   ~17 GB of target/ space    16.6-17.2 GB measured across both target dirs on
#                              two complete runs; up to 29 GB if the tree also
#                              holds non-CI artifacts. Warns below 24 GB free,
#                              refuses below 8.
#   PostgreSQL on :5432        4 gates set A2A_TEST_POSTGRES_URL, per ci.yml
#   SPIRE binaries             1 gate runs the binding's SPIFFE suites
#   Go toolchain               1 gate (scripts/go_sdk_interop.sh) builds and
#                              runs a2a-go's client and server; not in the
#                              precheck below, so a missing `go` fails that
#                              gate with "go: command not found"
#
# The two services are *not* optional in the sense of being skipped: those
# gates fail without them, exactly as they should — `tests/common/spire.rs`
# panics rather than passing quietly, and it is right to. What was missing is
# any warning before ninety minutes of compiling, after which the summary said
# "Do not push" to somebody whose only problem was an uninstalled service.
#
# A third precheck reports the same kind of fact about the *tree* rather than
# the machine: `cargo package` refuses a dirty working directory, so with an
# uncommitted file the `package` gate fails on arrival, 39 gates and fifty
# minutes in, with a message that reads like a finding about the diff. Measured
# on 2026-08-19; the warning now precedes the first compile.
#
# Every gate runs even after one fails, so a single run tells you everything
# that is broken rather than only the first thing.
#
# Note on the first run: this exports CI's environment (see apply_ci_env), and
# RUSTFLAGS/CARGO_PROFILE_DEV_DEBUG are part of cargo's fingerprint. If you have
# been building without them, the first preflight rebuilds the workspace and
# keeps a second set of artifacts in target/. That is the cost of testing what
# CI tests; `cargo clean` if disk is tight.
#
# "If disk is tight" was the whole of that warning until 2026-08-19, when a
# --full run on a 30 GB allowance died with `No space left on device` 19 gates
# in, having grown target/ to 29 GB over a tree already built without CI's
# flags. Learning a number from an ENOSPC inside an unrelated cargo invocation
# forty minutes in is expensive, so the run measures first.

set -Eeuo pipefail

REPO_ROOT=$(git rev-parse --show-toplevel)
CI_YML="$REPO_ROOT/.github/workflows/ci.yml"

# The ci.yml parser, the job/step classification lists, and the guards that
# keep them honest. Shared with scripts/prove_gates_fail.sh rather than copied
# into it: the two carried byte-identical parsers kept in step by a comment
# until 2026-08-18, and a convention that has to be remembered is not a guard.
# shellcheck source=lib/ci_gates.sh
. "$REPO_ROOT/scripts/lib/ci_gates.sh"
LOG_DIR=$(mktemp -d "${TMPDIR:-/tmp}/a2a-preflight.XXXXXX")

TIER=default
FAIL_FAST=0
FORCE=0
JOBS_ONLY=""

# ── CI workflow parsing ──────────────────────────────────────────────────────

# Prints every single-line `run:` step belonging to a job whose name matches
# the given extended regex.
#
# This used to match `run: cargo ` only. That was a silent under-cover waiting
# to happen, and it happened the first time a gate job grew a step that was not
# a cargo invocation (`./scripts/check_proto_copies.sh` in `fmt`): CI enforced
# it, preflight did not list it, and nothing anywhere said so — the same defect
# as the two missing jobs, one level down. A gate is whatever CI runs in a gate
# job, not whatever CI runs that happens to start with `cargo`.
#
# Steps whose `run:` is a block scalar are still invisible here; that is what
# `note_skipped_steps` reports.
#
# Each command is prefixed with the environment CI gives it — the job's `env:`
# block and then the step's, so a step-level value wins. Until 2026-08-11 only
# the *top-level* `env:` was applied (`apply_ci_env` below), and the gap was not
# theoretical: `example-surface` sets `INCIDENT_EXIT_WHEN_DONE` on the
# incident-response demo step, and without it the demo parks on Ctrl+C — so
# `--full` hung forever rather than running the gate. Two more steps set
# `A2A_TEST_POSTGRES_URL` and `INCIDENT_REQUIRE_ALL`, and without those the
# local run exercised strictly less than CI while reporting PASS. A local gate
# that does not reproduce the CI gate is worse than no local gate.

# Block-scalar steps (`run: |`) are invisible to the parser above. If one shows
# up in a gate job, say so rather than quietly under-covering.
note_skipped_steps() {
    if [ -z "$SKIP_STEPS" ]; then return; fi
    printf 'preflight: note — step(s) exempted from local running: %s\n' \
        "$(printf '%s' "$SKIP_STEPS" | tr -d '^$()' | tr '|' ',')" >&2
    printf '           see SKIP_STEPS in this script for why; CI still runs them.\n' >&2
}




# Every SKIP_STEPS alternative must still name a step that exists. An exemption
# for a step that has been renamed or deleted is an exemption that silently
# covers nothing, which is the same defect as an unlisted gate — this file has
# now had that shape three times (test-postgres and package unknown to
# preflight, slimrpc-binding unknown to both, deny and semver listed but empty).
# A folded block scalar (`run: >`) joins its lines with spaces; a literal one
# (`run: |`) keeps the newlines. `gates_for_jobs` treats both alike, so for `>`
# it would emit a *different command than CI runs*: YAML reads
# `run: >` / `echo one` / `two` as `echo one two`, and this parser would make
# `two` a command of its own. ci.yml uses only `|` today, so this refuses
# rather than implementing a fold nobody needs. A gate that runs the wrong
# command is worse than one that is missing, and refusing means a folded block
# cannot be introduced without someone deciding what it should mean.


# The completeness guards these three calls run — every ci.yml job classified,
# every GATE_JOBS job actually yielding a gate, every SKIP_STEPS and `uses:`
# exemption still naming something real — are defined in
# scripts/lib/ci_gate_audit.sh, which scripts/lib/ci_gates.sh sources.
#
# The first two were defined here, in this file, and nowhere else. That is why
# they never ran in CI: this script runs in no workflow (`grep -rn preflight
# .github/workflows/` finds only comments), so the only assertion that ci.yml's
# job list was complete ran on whichever laptop chose to run it. Moving them to
# the shared library is the same argument ci_gates.sh's own header makes about
# the parser it used to be two copies of — with the addition that the library
# is reachable from a gate ci.yml runs, and this file is not.
require_known_jobs
require_nonempty_gate_jobs
require_known_skips
require_registered_actions >/dev/null
ALL_GATES=$(gates_for_jobs "$GATE_JOBS" | sed $'s/\t//')

# Same reasoning as the gate list: copy CI's environment rather than restate it.
# Matching the commands but not the environment is not parity — CI sets
# RUSTFLAGS=-D warnings (so a warning CI denies would pass locally) and
# CARGO_PROFILE_DEV_DEBUG=0 (without which the all-features link can die with
# SIGBUS on a constrained machine, which reads as a test failure but is not).
# Reads the top-level `env:` block; per-job `env:` blocks are indented deeper
# and deliberately not picked up.
apply_ci_env() {
    local line key value
    while IFS= read -r line; do
        key=${line%%=*}
        value=${line#*=}
        # Never clobber something the caller set deliberately.
        if [ -z "${!key-}" ]; then
            export "$key=$value"
        fi
    done < <(awk '
        /^env:[[:space:]]*$/ { in_env = 1; next }
        /^[^[:space:]#]/     { in_env = 0 }
        in_env && /^  [A-Za-z_][A-Za-z0-9_]*:/ {
            line = $0
            sub(/^  /, "", line)
            key = line; sub(/:.*$/, "", key)
            val = line; sub(/^[^:]*:[[:space:]]*/, "", val)
            gsub(/^"|"$/, "", val)
            print key "=" val
        }
    ' "$CI_YML")
    # Not in ci.yml's `env:`, but set in every CI job all the same: the two
    # actions each job starts with both export CARGO_INCREMENTAL=0
    # (dtolnay/rust-toolchain when unset, Swatinem/rust-cache always; read at
    # their pinned SHAs on 2026-09-24). Without it a --full run kept 16 GB of
    # incremental state CI never builds — 24 GB of target/debug by the
    # fortieth gate, against the 17 GB this script's header measured — and
    # left 454 MB free on a 38 GB allowance.
    if [ -z "${CARGO_INCREMENTAL-}" ]; then
        export CARGO_INCREMENTAL=0
    fi
}

# Fails if a tier names a command CI no longer runs.
require_ci_gate() {
    if ! printf '%s\n' "$ALL_GATES" | grep -Fxq -- "$1"; then
        cat >&2 <<EOF
preflight: gate drift detected.

  This script's tier definitions name a command that ci.yml no longer runs:
      $1

  Either CI changed and the tiers in $0 need updating, or the parser above
  stopped matching. Refusing to run rather than report a green that means less
  than it used to.
EOF
        exit 2
    fi
    printf '%s\n' "$1"
}

# ── Gate execution ───────────────────────────────────────────────────────────

RESULTS=()
FAILED=0

run_gate() {
    local cmd="$1"
    local log="$LOG_DIR/gate-${#RESULTS[@]}.log"
    local start=$SECONDS status

    printf '\n\033[1m▶ %s\033[0m\n' "$cmd"
    reclaim_before_gate "$cmd"
    # The JUnit report the run will write (`.config/nextest.toml`), removed
    # first so that one an earlier run left is never counted as this one's.
    local junit=""
    # A ci.yml test leg (`scripts/ci/leg.sh NAME CMD`) is counted as CMD.
    local inner=$cmd; [[ "$cmd" == "scripts/ci/leg.sh "* ]] && { inner=${cmd#scripts/ci/leg.sh }; inner=${inner#* }; }
    if [[ "$inner" == "cargo nextest run "* ]]; then
        local profile=default
        if [[ "$inner" =~ --profile[=\ ]([A-Za-z0-9_-]+) ]]; then
            profile="${BASH_REMATCH[1]}"
        fi
        junit="${CARGO_TARGET_DIR:-$REPO_ROOT/target}/nextest/$profile/junit.xml"
        rm -f "$junit"
    fi
    # Exit status is captured directly. Never pipe a gate through tee/head —
    # the pipeline's status is the last command's, which is how a failing gate
    # reports success.
    if (cd "$REPO_ROOT" && eval "$cmd") >"$log" 2>&1; then
        status=0
    else
        status=$?
    fi
    local elapsed=$((SECONDS - start))
    # A nextest run that exited 0 has passed only if its JUnit report records
    # every test its command selects, none failed (scripts/lib/nextest_counts.py):
    # otherwise INCOMPLETE. The report is kept beside the gate's log, one per
    # configuration.
    if [ "$status" -eq 0 ] && [ -n "$junit" ]; then
        local listing="$log.list.json"
        [ -f "$junit" ] && cp "$junit" "$log.junit.xml"
        if (cd "$REPO_ROOT" && eval "${inner/cargo nextest run /cargo nextest list } --message-format json") \
            >"$listing" 2>>"$log" \
            && python3 "$REPO_ROOT/scripts/lib/nextest_counts.py" "$listing" "$log.junit.xml" >>"$log"; then
            :
        else
            status=3
            printf '  INCOMPLETE: %s\n' "$(tail -1 "$log")"
        fi
    fi

    # One line per gate, written as the gate finishes, for a wrapper that wants
    # every gate's own exit status (scripts/preflight_all.sh). Appended rather
    # than written at the end so that a run that is killed still leaves what it
    # got through.
    if [ -n "${PREFLIGHT_RESULTS:-}" ]; then
        printf '%s\t%s\t%s\n' "$status" "$elapsed" "$cmd" >>"$PREFLIGHT_RESULTS"
    fi

    if [ "$status" -eq 0 ]; then
        printf '  \033[32mPASS\033[0m  (%ss)\n' "$elapsed"
        RESULTS+=("PASS|${status}|${elapsed}s|$cmd")
    else
        printf '  \033[31mFAIL\033[0m  (%ss, exit %s)\n' "$elapsed" "$status"
        printf '  ── output ──\n'
        sed 's/^/  /' "$log" | tail -40
        printf '  ── full log: %s ──\n' "$log"
        RESULTS+=("FAIL|${status}|${elapsed}s|$cmd")
        FAILED=$((FAILED + 1))
        if [ "$FAIL_FAST" -eq 1 ]; then
            summarise
            exit 1
        fi
    fi
}

summarise() {
    printf '\n\033[1m── preflight summary (%s tier) ──\033[0m\n' "$TIER"
    # Each gate's own exit status is in its row: a summary that shows only
    # PASS or FAIL cannot tell a gate that failed from one that was killed.
    local row verdict code timing cmd
    for row in "${RESULTS[@]-}"; do
        [ -n "$row" ] || continue
        IFS='|' read -r verdict code timing cmd <<<"$row"
        if [ "$verdict" = PASS ]; then
            printf '  \033[32m%-4s\033[0m exit %3s %6s  %s\n' "$verdict" "$code" "$timing" "$cmd"
        else
            printf '  \033[31m%-4s\033[0m exit %3s %6s  %s\n' "$verdict" "$code" "$timing" "$cmd"
        fi
    done

    local total covered uncovered
    total=$(printf '%s\n' "$ALL_GATES" | grep -c . || true)
    covered=${#RESULTS[@]}
    uncovered=$((total - covered))
    if [ -n "$JOBS_ONLY" ]; then
        printf '\n  Restricted to the jobs: %s. The gates of the other jobs were not run.' "$JOBS_ONLY"
    fi
    printf '\n  %s of %s CI gate commands run locally' "$covered" "$total"
    if [ "$uncovered" -gt 0 ]; then
        printf ' — %s still only checked in CI (see --full / --list)' "$uncovered"
    fi
    printf '\n'

    # A run that executed nothing has not passed, it has not run. Reporting
    # green over an empty denominator is how a gate ends up unable to fail.
    if [ "$covered" -eq 0 ]; then
        printf '\n\033[31mNo gates ran — refusing to report a pass.\033[0m\n'
        return 1
    fi
    if [ "$FAILED" -gt 0 ]; then
        printf '\n\033[31m%s gate(s) failed. Do not push.\033[0m\n' "$FAILED"
        return 1
    fi
    printf '\n\033[32mAll gates passed.\033[0m\n'
    report_jobs_not_run
    return 0
}

# Names the CI jobs preflight does not run, on a green summary.
#
# "%d of %d CI gate commands run locally" counts only the gates extracted from
# GATE_JOBS, so the three jobs in NON_GATE_JOBS are not in either number. A
# reader who sees "55 of 55" and "All gates passed" concludes CI will pass, and
# on 2026-08-20 that reader was wrong: `semver` failed on a deliberate breaking
# change that no local gate could have caught, because `semver` is not a local
# gate.
#
# This is the same overstatement the gate's own history records — a comment
# claiming `cargo-semver-checks` "reports rather than hard-fails" when there was
# no `continue-on-error` — moved up one level, from what the job does to what
# this summary implies. Both cost a cycle to discover.
#
# Printed only on success: after a failure the reader has something concrete to
# fix and does not need a second list.
report_jobs_not_run() {
    printf '\n  Not run here: %s.\n' \
        "$(printf '%s' "$NON_GATE_JOBS" | sed 's/[\^$()]//g; s/|/, /g')"
    printf '  They need a published baseline, a nightly toolchain, or an\n'
    printf '  advisory database. A green run above does not cover them —\n'
    printf '  `cargo semver-checks` in particular blocks any 0.x break until\n'
    printf '  the minor version is bumped (see RELEASING.md).\n'
}

# ── Tiers ────────────────────────────────────────────────────────────────────

# Named explicitly, and each verified to still exist in ci.yml. The default
# tier is the subset worth paying for on every push: it is what catches the
# mistakes that have actually reached this repository's CI.
tier_fmt() {
    require_ci_gate 'cargo fmt --all -- --check'
}

# The gates that fail on a file other than the one edited, and none that
# compiles Rust (FND-04): a CHANGELOG line moves a ledger citation, moved code
# moves the compliance map's, a new file crosses the length ratchet. Each was
# forgotten before a push often enough to have its own line in the handoff's
# lessons. Seconds, and no target/.
tier_quick() {
    tier_fmt
    require_ci_gate 'python3 scripts/check_spec_ledger.py'
    require_ci_gate 'python3 scripts/check_rfc_ledger.py'
    require_ci_gate 'python3 scripts/check_compliance_map.py --check'
    require_ci_gate './scripts/check_file_lengths.sh'
    require_ci_gate 'python3 scripts/check_panic_paths.py'
    require_ci_gate 'python3 scripts/check_doc_versions.py --self-test && python3 scripts/check_doc_versions.py'
    require_ci_gate 'python3 scripts/check_feature_tables.py'
    require_ci_gate './scripts/check_lockfiles.sh'
    require_ci_gate 'python3 scripts/check_string_joins.py --self-test && python3 scripts/check_string_joins.py'
    require_ci_gate 'python3 scripts/check_backlog.py --self-test && python3 scripts/check_backlog.py'
    require_ci_gate 'python3 scripts/check_dropped_serve.py --self-test && python3 scripts/check_dropped_serve.py'
}

tier_default() {
    tier_fmt
    require_ci_gate 'cargo clippy --workspace --all-targets -- -D warnings'
    require_ci_gate 'cargo clippy --workspace --all-targets --all-features -- -D warnings'
    # One server feature alone: an import one feature's tests use is dead under the other (2026-11-29).
    require_ci_gate 'cargo clippy -p a2a-protocol-server --all-targets --features sqlite -- -D warnings'
    require_ci_gate 'cargo clippy -p a2a-protocol-server --all-targets --features postgres -- -D warnings'
    require_ci_gate 'scripts/ci/leg.sh all-features cargo nextest run --profile ci --workspace --all-features'
    # No default features: an import only a default feature uses is dead there (730c26bf).
    require_ci_gate 'scripts/ci/leg.sh no-default-features cargo nextest run --profile ci --workspace --no-default-features'
    require_ci_gate 'cargo test --doc --workspace --all-features'
}

tier_full() {
    if [ -z "$JOBS_ONLY" ]; then
        printf '%s\n' "$ALL_GATES"
        return
    fi
    # --jobs a,b: only those jobs' gates. Each name must be a gate job, because
    # a name that matches nothing would otherwise be an empty run.
    local job
    for job in $(printf '%s' "$JOBS_ONLY" | tr ',' ' '); do
        if ! printf '%s' "$GATE_JOBS" | tr -d '^$()' | tr '|' '\n' | grep -Fxq -- "$job"; then
            printf 'preflight: --jobs %s: not a gate job (see --list for the jobs)\n' "$job" >&2
            exit 2
        fi
    done
    gates_for_jobs "^($(printf '%s' "$JOBS_ONLY" | tr ',' '|'))\$" | sed $'s/\t//'
}

# ── Prechecks ────────────────────────────────────────────────────────────────
#
# `check_free_disk`, `report_external_prerequisites` and `report_dirty_worktree`,
# in their own file for the same reason ci_gates.sh is: this one crossed 500
# lines when they were added, and the ratchet's answer for a script is helpers
# it sources.
# shellcheck source=lib/preflight_prechecks.sh
. "$REPO_ROOT/scripts/lib/preflight_prechecks.sh"
# shellcheck source=lib/preflight_verdict.sh
. "$REPO_ROOT/scripts/lib/preflight_verdict.sh"
rm -f "$VERDICT_FILE"  # a run refused before it starts leaves no verdict, not the last one

# ── Entry point ──────────────────────────────────────────────────────────────

while [ $# -gt 0 ]; do
    case "$1" in
        --fmt)       TIER=fmt ;;
        --quick)     TIER=quick ;;
        --full)      TIER=full ;;
        --jobs)      shift; JOBS_ONLY=${1:-}; [ -n "$JOBS_ONLY" ] || { printf 'preflight: --jobs needs a comma-separated list\n' >&2; exit 2; } ;;
        --fail-fast) FAIL_FAST=1 ;;
        --force)     FORCE=1 ;;
        --list)
            note_skipped_steps
            # Derived from GATE_JOBS: a restated list once named half the jobs.
            printf 'CI gate commands in %s (jobs: %s):\n\n' \
                "${CI_YML#"$REPO_ROOT"/}" \
                "$(printf '%s' "$GATE_JOBS" | tr -d '^$()' | tr '|' ' ' \
                    | sed 's/  */, /g')"
            printf '%s\n' "$ALL_GATES" | sed 's/^/  /'
            printf '\nTiers:\n'
            printf '  --fmt      %s command(s)\n'  "$(tier_fmt | grep -c . || true)"
            printf '  --quick    %s command(s), none that builds\n' "$(tier_quick | grep -c . || true)"
            printf '  (default)  %s command(s)\n'  "$(tier_default | grep -c . || true)"
            printf '  --full     %s command(s)\n'  "$(tier_full | grep -c . || true)"
            exit 0
            ;;
        -h|--help)
            sed -n '4,30p' "$0" | sed 's/^# \{0,1\}//'
            exit 0
            ;;
        *)
            printf 'preflight: unknown option %s (try --help)\n' "$1" >&2
            exit 2
            ;;
    esac
    shift
done

if [ ! -f "$CI_YML" ]; then
    printf 'preflight: cannot find %s\n' "$CI_YML" >&2
    exit 2
fi

check_toolchain
check_free_disk
report_external_prerequisites
report_dirty_worktree
note_skipped_steps
apply_ci_env

printf '\033[1mpreflight: %s tier\033[0m  (logs in %s)\n' "$TIER" "$LOG_DIR"

# Every tier is checked against ci.yml whichever runs (a drift once passed the
# quick tier, f5400242), in THIS shell: a drift `exit` in a subshell is lost.
for tier in fmt quick default; do ("tier_$tier" >/dev/null) || exit 2; done
if ! GATES=$("tier_$TIER"); then
    exit 2
fi
verdict_begin

while IFS= read -r gate; do
    [ -n "$gate" ] && run_gate "$gate"
done <<<"$GATES"

status=0
summarise || status=$?
verdict_end "$status" || exit $?
