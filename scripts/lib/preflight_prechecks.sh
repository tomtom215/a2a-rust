#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
# Machine prechecks for scripts/preflight.sh. Sourced by it; not executable
# on its own.
#
# Split out of preflight.sh on 2026-08-19 rather than recorded as a 500-line
# exemption: CONTRIBUTING's rule for a script that grows past the limit is to
# move helpers into something it sources, and scripts/lib/ci_gates.sh already
# established where that goes.
#
# Neither function here is a gate. They report facts about the machine that
# decide whether the gates can mean anything, and they run before the first
# compile rather than after it.
#
# The caller must set REPO_ROOT, TIER, FORCE and ALL_GATES before sourcing.

# Free space, in GB. Measured 2026-08-19 on this repository, 4 vCPU,
# rustc 1.94.1, by sampling `du` through two complete `--full` runs:
#
#   --full from a single-fingerprint tree   target/ peaked at 10.2 GB, and the
#                                           binding's own target/ at 6.4 GB —
#                                           16.6 GB of artifacts in total
#   --full over a tree also built without   target/ alone reached 29 GB, then
#     CI's RUSTFLAGS (the common case)      ENOSPC, 19 gates into 53
#
# Re-measured on a third run the same day, which is why ADVISE went from 20 to
# 24: starting at 20 GB free, `--full` finished with **2.8 GB left**. It passed
# the advisory without printing anything and then consumed 17.2 GB, which is
# 16.6 plus the churn of rebuilding the binding's target from scratch. A
# threshold that a completing run clears by three gigabytes is not advice, it is
# a coincidence — so the advisory is now the measured consumption plus about
# 40%, and the floor stays where it is because it answers a different question
# (the binding's 379-dependency build alone cannot land under it).
#
# Which of the two you are in is not knowable from outside target/, so this
# **warns and continues** above a hard floor rather than refusing at the
# advisory figure. A precheck that fires on a warm tree teaches people to pass
# --force, and a --force people always pass is not a precheck — the same
# argument check_file_lengths.sh makes for not blocking growth of a file that
# is already listed.
#
# The floor is where continuing is close to pointless: below it, the binding's
# 379-dependency build alone cannot land.
ADVISE_GB_full=24
ADVISE_GB_default=10
ADVISE_GB_fmt=0
ADVISE_GB_quick=0
FLOOR_GB_full=8
FLOOR_GB_default=4
FLOOR_GB_fmt=0
FLOOR_GB_quick=0

# The toolchain CI lints with is the one `.github/ci-stable.txt` names
# (FND-06, DEC-05). A lint's verdict is its version's: this container's
# `stable` was 1.97.0 while CI's was 1.100.0, and their clippy disagreed (the
# handoff's *Environment facts*, 2026-11).
#
# The pin is read from the tree being checked ($REPO_ROOT: the pre-commit
# hook's snapshot of the index, not the working tree), and the run selects
# it: with RUSTUP_TOOLCHAIN unset, rustup's toolchain of that name, if it is
# installed with the components this tier runs (rustfmt; clippy too past the
# quick tier). Nothing is installed: a missing toolchain or component is
# refused with the command that installs it. Until 2026-12-02 (R-029) the run
# refused whatever `rustc` the shell had, and the hook set RUSTUP_TOOLCHAIN
# from the working tree's pin, which a staged change to the pin contradicts.
#
# A RUSTUP_TOOLCHAIN the caller set to another toolchain (the MSRV, a
# nightly) is refused too, unless PREFLIGHT_ANY_TOOLCHAIN=1 says to run
# anyway; then the verdict records the run as off the pin
# (PREFLIGHT_TOOLCHAIN_PINNED=0), not canonical evidence.
toolchain_components() {
    case "$TIER" in
        fmt|quick) echo rustfmt ;;
        *) echo rustfmt clippy ;;
    esac
}

check_toolchain() {
    local pin_file="$REPO_ROOT/.github/ci-stable.txt" pin have missing c installed
    pin=$(tr -d '[:space:]' <"$pin_file" 2>/dev/null || true)
    if [ -z "$pin" ]; then
        printf 'preflight: %s is missing or empty; it names the toolchain CI lints with\n' \
            "${pin_file#"$REPO_ROOT"/}" >&2
        exit 2
    fi
    PREFLIGHT_TOOLCHAIN_PIN=$pin
    if [ -z "${RUSTUP_TOOLCHAIN:-}" ] && command -v rustup >/dev/null 2>&1; then
        if ! rustup toolchain list 2>/dev/null | awk '{print $1}' | grep -qxE "${pin//./\\.}(-.*)?"; then
            printf 'preflight: CI lints with %s (.github/ci-stable.txt), which rustup does not have.\n' "$pin" >&2
            printf '  Install it: rustup toolchain install %s --profile minimal -c %s\n' \
                "$pin" "$(toolchain_components | sed 's/ / -c /g')" >&2
            exit 2
        fi
        installed=$(rustup component list --toolchain "$pin" --installed 2>/dev/null || true)
        missing=""
        for c in $(toolchain_components); do
            grep -q "^$c" <<<"$installed" || missing="$missing $c"
        done
        if [ -n "$missing" ]; then
            printf 'preflight: toolchain %s lacks%s, which the %s tier runs.\n' "$pin" "$missing" "$TIER" >&2
            printf '  Install: rustup component add --toolchain %s%s\n' "$pin" "$missing" >&2
            exit 2
        fi
        export RUSTUP_TOOLCHAIN=$pin
    fi
    have=$(rustc -V 2>/dev/null | awk '{print $2}')
    PREFLIGHT_TOOLCHAIN_RUSTC=${have:-not found}
    if [ "$have" = "$pin" ]; then
        PREFLIGHT_TOOLCHAIN_PINNED=1
        return 0
    fi
    PREFLIGHT_TOOLCHAIN_PINNED=0
    if [ "${PREFLIGHT_ANY_TOOLCHAIN:-0}" = 1 ]; then
        printf '\033[33mpreflight: rustc is %s and CI lints with %s; running anyway, off the pin (PREFLIGHT_ANY_TOOLCHAIN=1):\n' \
            "${have:-not found}" "$pin" >&2
        printf '           a lint that passes here may fail in CI, and the reverse; the verdict says so.\033[0m\n' >&2
        return 0
    fi
    printf 'preflight: rustc is %s, and CI lints with %s (.github/ci-stable.txt).\n' "${have:-not found}" "$pin" >&2
    if [ -n "${RUSTUP_TOOLCHAIN:-}" ]; then
        printf '  RUSTUP_TOOLCHAIN=%s chose it; unset it and preflight selects %s.\n' "$RUSTUP_TOOLCHAIN" "$pin" >&2
    else
        printf '  Install rustup and run: rustup toolchain install %s --profile minimal -c %s\n' \
            "$pin" "$(toolchain_components | sed 's/ / -c /g')" >&2
    fi
    printf '  or set PREFLIGHT_ANY_TOOLCHAIN=1 to run under %s anyway, off the pin.\n' "${have:-this toolchain}" >&2
    exit 2
}

check_free_disk() {
    [ "$FORCE" -eq 1 ] && return 0

    local advise floor avail_kb avail_gb where
    eval "advise=\${ADVISE_GB_$TIER:-0}"
    eval "floor=\${FLOOR_GB_$TIER:-0}"
    [ "$advise" -eq 0 ] && return 0

    # Measure the filesystem that will hold the artifacts, not $PWD's: target/
    # can be redirected with CARGO_TARGET_DIR and is a separate mount on some
    # setups.
    where=${CARGO_TARGET_DIR:-$REPO_ROOT/target}
    [ -d "$where" ] || where=$REPO_ROOT

    # `df -Pk` is the POSIX form; GNU and BSD df agree on nothing else.
    avail_kb=$(df -Pk "$where" 2>/dev/null | awk 'NR==2 {print $4}')
    if [ -z "$avail_kb" ]; then
        printf 'preflight: could not measure free space at %s; continuing\n' "$where" >&2
        return 0
    fi
    avail_gb=$(( avail_kb / 1024 / 1024 ))
    [ "$avail_gb" -ge "$advise" ] && return 0

    # How much of target/ is incremental-compile state, which is reclaimable
    # without losing a single compiled artifact CI would keep.
    #
    # Worth naming a number for: on 2026-08-19 a 21 GB target/ here was 16 GB
    # incremental. "Free space: cargo clean" was the advice, and `cargo clean`
    # costs a full rebuild — when deleting one directory would have freed three
    # quarters of it. CI never accumulates this because each job starts cold;
    # a machine that runs preflight repeatedly does.
    #
    # `du` over the whole tree would be the slow path made slower, so this only
    # measures the incremental directories, which is the reclaimable part.
    #
    # The `|| true` is load-bearing, and this script exited 1 without printing
    # anything until it was there. When no incremental directory exists the
    # glob does not expand, `du` fails on the literal path, and `pipefail`
    # makes the whole substitution fail — so `set -e` killed preflight at the
    # precheck, silently. The state that triggers it is the state this very
    # message tells people to create: run the `rm -rf` it recommends, and the
    # next run dies before its first gate with no output to explain why.
    local incr_kb incr_note=""
    incr_kb=$(du -sk "$where"/*/incremental 2>/dev/null | awk '{t += $1} END {print t+0}' || true)
    incr_kb=${incr_kb:-0}
    if [ "${incr_kb:-0}" -gt $(( 1024 * 1024 )) ]; then
        incr_note="      rm -rf ${where}/*/incremental   # $(( incr_kb / 1024 / 1024 )) GB here right now, no rebuild of anything CI keeps"
    fi

    if [ "$avail_gb" -lt "$floor" ]; then
        cat >&2 <<EOF

preflight: ${avail_gb} GB free at ${where}; the ${TIER} tier cannot finish under ${floor} GB.

  Refusing rather than failing forty minutes in with "No space left on device"
  from inside an unrelated cargo invocation, which is how this figure was
  measured. Free space:

      cargo clean                       # one fingerprint instead of two
${incr_note:-      rm -rf ${where}/*/incremental   # cheaper, often enough}

  Or run it anyway:

      scripts/preflight.sh --${TIER} --force

EOF
        exit 2
    fi

    cat >&2 <<EOF

preflight: ${avail_gb} GB free at ${where}; the ${TIER} tier usually wants ${advise} GB.

  Continuing — a warm target/ already holds most of what it needs. But this
  exports CI's RUSTFLAGS and CARGO_PROFILE_DEV_DEBUG, which are part of cargo's
  fingerprint, so a tree also built without them keeps two sets of artifacts:
  measured, that reached 29 GB and then ENOSPC. \`cargo clean\` if this run dies
  in an unexpected place.
${incr_note:+
  Cheaper first:
$incr_note
}
EOF
}

# Says which external services the selected tier needs and whether they are
# here. Does not skip anything and does not exit: the gates that need these
# must still fail without them, because `tests/common/spire.rs` is right that a
# suite which silently passes when its dependency is absent is worse than one
# that fails. What this adds is knowing at second 0 instead of minute 90.
report_external_prerequisites() {
    [ "$TIER" = "full" ] || return 0

    local pg_url pg_state spire_state
    # The URL comes from ci.yml, the same place the gates get it, so this
    # cannot drift from what will actually be attempted.
    pg_url=$(printf '%s\n' "$ALL_GATES" \
        | sed -n "s/.*A2A_TEST_POSTGRES_URL='\([^']*\)'.*/\1/p" | head -n 1)
    [ -n "$pg_url" ] || pg_url='postgres://postgres:postgres@localhost:5432/postgres'

    if command -v pg_isready >/dev/null 2>&1 && pg_isready -d "$pg_url" >/dev/null 2>&1; then
        pg_state='present'
    else
        pg_state="MISSING — 4 gate(s) will fail; start one at $pg_url"
    fi

    if [ -n "${SPIRE_BIN_DIR-}" ] \
        && [ -x "${SPIRE_BIN_DIR}/spire-server" ] \
        && [ -x "${SPIRE_BIN_DIR}/spire-agent" ]; then
        spire_state='present'
    elif command -v spire-server >/dev/null 2>&1 && command -v spire-agent >/dev/null 2>&1; then
        spire_state='present'
    else
        # Third case, and the one that cost something: installed but invisible.
        #
        # ci.yml's "Install SPIRE" step unpacks to /tmp/spire-<version>/bin and
        # exports SPIRE_BIN_DIR from that same step. A developer who ran that
        # install by hand — or a container that carries it — has both binaries
        # on disk with nothing pointing at them, and `spire_bin_dir` panics
        # rather than skipping. Both checks above then say MISSING, which is
        # true of the environment and false about the machine.
        #
        # Measured here on 2026-08-20: this precheck printed MISSING and
        # "those gate failures are the machine, not the diff" on a host where
        # /tmp/spire-1.11.2/bin held both binaries, and the gate passed as soon
        # as SPIRE_BIN_DIR named that directory. A precheck that says a gate is
        # unrunnable when it is runnable does not cost a false alarm — it costs
        # the verification, because the failure it predicted arrives looking
        # exactly as predicted and gets waved through.
        #
        # No glob pipeline here, deliberately: `du -sk "$where"/*/incremental`
        # one function above exited this script with `set -e` when its glob
        # matched nothing. A loop with `[ -x ]` guards cannot.
        local candidate spire_found=''
        for candidate in /tmp/spire-*/bin; do
            [ -x "$candidate/spire-server" ] && [ -x "$candidate/spire-agent" ] || continue
            spire_found=$candidate
            break
        done
        if [ -n "$spire_found" ]; then
            spire_state="MISSING from the environment — 1 gate will fail, but the"
            spire_state="$spire_state binaries are here. Run:
                     export SPIRE_BIN_DIR=$spire_found"
        else
            spire_state='MISSING — 1 gate will fail; see ci.yml "Install SPIRE"'
        fi
    fi

    printf 'preflight: PostgreSQL %s\n' "$pg_state"
    printf 'preflight: SPIRE      %s\n' "$spire_state"
    case "$pg_state$spire_state" in
        *MISSING*)
            printf 'preflight: those gate failures are the machine, not the diff.\n' ;;
    esac
}

# Says whether an uncommitted change will make a selected gate refuse before it
# has looked at anything.
#
# `cargo package` (and `publish`) fail outright on a dirty working tree unless
# passed `--allow-dirty`, and the message they print — "3 files in the working
# directory contain changes that were not yet committed into git" — reads like a
# finding about the diff. It is not. It cost a 50-minute `--full` run to reach
# on 2026-08-19, 39 gates in, on a tree whose only uncommitted change was a doc
# comment.
#
# Derived from the selected gates rather than hardcoded, for the same reason the
# PostgreSQL URL above is: a gate list that stops containing `cargo package`
# should stop producing this warning without anyone remembering to delete it.
#
# Warns and continues. A dirty tree is the normal state of a preflight run —
# that is what it is for — and the gate genuinely does fail in CI on a dirty
# tree, so skipping it would be the silent-skip failure this file argues
# against.
#
# What it cannot do: a precheck speaks once, at second 0. A `--full` run takes
# most of an hour, and editing during one puts the tree back into exactly the
# state this warns about, silently, long after the warning. That happened twice
# on 2026-08-19 — both times an uncommitted doc comment, both times reported 39
# gates in as a `package` failure. If you edit while a run is going, commit
# before it reaches `package`, or read that failure as your own.
report_dirty_worktree() {
    # `cargo package` is a `--full`-only gate, and a precheck that fires on a
    # tier which cannot hit the problem is noise — the same argument
    # `check_free_disk` makes about warning on a warm tree.
    [ "$TIER" = "full" ] || return 0

    local dirty offenders
    dirty=$(git -C "$REPO_ROOT" status --porcelain 2>/dev/null) || return 0
    [ -n "$dirty" ] || return 0

    # Gates that refuse on a dirty tree: `cargo package`/`publish` without an
    # explicit `--allow-dirty`.
    offenders=$(printf '%s\n' "$ALL_GATES" \
        | grep -E 'cargo (package|publish)' | grep -vc -- '--allow-dirty' || true)
    [ "${offenders:-0}" -gt 0 ] || return 0

    printf 'preflight: %d uncommitted file(s); %d gate(s) run `cargo package` and will\n' \
        "$(printf '%s\n' "$dirty" | grep -c .)" "$offenders" >&2
    printf '           refuse a dirty tree. Commit first, or expect that failure to be\n' >&2
    printf '           the working tree rather than the diff.\n' >&2
}

# Before a gate that builds: when free space has fallen below
# PREFLIGHT_RECLAIM_BELOW_GB (15 by default), delete target/debug, so the
# gate rebuilds rather than fails with "No space left on device". Each
# feature set and toolchain the full tier builds adds its own artifacts; a
# full run filled a 55 GB allowance twice on 2026-11-28 and its last gates
# failed on the disk, not the code. Printed, so a slow gate says why.
reclaim_before_gate() {
    local cmd=$1 where avail_kb floor=${PREFLIGHT_RECLAIM_BELOW_GB:-15}
    case "$cmd" in
        cargo\ *) ;;
        *) return 0 ;;
    esac
    where=${CARGO_TARGET_DIR:-$REPO_ROOT/target}
    [ -d "$where/debug" ] || return 0
    avail_kb=$(df -Pk "$where" 2>/dev/null | awk 'NR==2 {print $4}')
    [ -n "$avail_kb" ] || return 0
    [ $((avail_kb / 1024 / 1024)) -ge "$floor" ] && return 0
    printf '  reclaiming: %s GB free, under %s GB; deleting %s/debug before this gate\n' \
        "$((avail_kb / 1024 / 1024))" "$floor" "${where#"$REPO_ROOT"/}"
    rm -rf "$where/debug"
}
