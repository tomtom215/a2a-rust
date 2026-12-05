# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
#
# How preflight's run_gate (scripts/preflight.sh) runs a `cargo nextest run`
# gate and accounts for it: sourced, not run. Tested by
# scripts/ci/test_preflight_legs.py.
#
# A ci.yml test leg (`scripts/ci/leg.sh NAME CMD`) leaves its own evidence:
# its JUnit report, its `cargo nextest list` and a `meta` naming the leg,
# commit, OS, toolchain, exit status and command, in
# `$RUNNER_TEMP/a2a-legs/NAME/`. Preflight points RUNNER_TEMP at a directory
# of this gate in this invocation (under its own mktemp LOG_DIR), so nothing
# an earlier run left there or in leg.sh's default `target/a2a-legs` can be
# read, and checks that evidence with the test job's own per-leg check
# (`check_leg_reports.py --leg`): anything missing, stale, malformed, empty,
# partial, failing or of another leg, commit or command is INCOMPLETE. Until
# 2026-12-03 preflight ignored the leg's evidence, copied the report and ran
# `cargo nextest list` again for every leg, and checked counts only (R-025).
#
# A nextest gate without leg.sh (ci.yml has none today) is still accounted
# for here: preflight lists its selection once and counts its report against
# it (scripts/lib/nextest_counts.py).

# nextest_prepare CMD LOG: for a nextest gate, sets NEXTEST_JUNIT (the report
# the run writes, removed now so that one an earlier run left is never
# counted) and NEXTEST_INNER (the nextest command); for a leg, NEXTEST_LEG
# (its name) and NEXTEST_LEGS (the RUNNER_TEMP its leg.sh writes under).
# Clears them for any other gate.
nextest_prepare() {
    local cmd=$1 log=$2
    NEXTEST_JUNIT="" NEXTEST_INNER=$cmd NEXTEST_LEGS="" NEXTEST_LEG=""
    if [[ "$cmd" == "scripts/ci/leg.sh "* ]]; then
        NEXTEST_INNER=${cmd#scripts/ci/leg.sh }
        NEXTEST_LEG=${NEXTEST_INNER%% *}
        NEXTEST_INNER=${NEXTEST_INNER#* }
    fi
    if [[ "$NEXTEST_INNER" != "cargo nextest run "* ]]; then
        NEXTEST_LEG=""
        return 0
    fi
    [ -z "$NEXTEST_LEG" ] || NEXTEST_LEGS="$log.legs"
    local profile=default
    if [[ "$NEXTEST_INNER" =~ --profile[=\ ]([A-Za-z0-9_-]+) ]]; then
        profile="${BASH_REMATCH[1]}"
    fi
    NEXTEST_JUNIT="${CARGO_TARGET_DIR:-$REPO_ROOT/target}/nextest/$profile/junit.xml"
    rm -f "$NEXTEST_JUNIT"
}

# nextest_gate CMD: runs the gate from the repository root, a leg with
# RUNNER_TEMP set to its directory of this invocation. Its status is CMD's.
nextest_gate() {
    cd "$REPO_ROOT" || return
    if [ -n "$NEXTEST_LEGS" ]; then
        export RUNNER_TEMP="$NEXTEST_LEGS"
    fi
    eval "$1"
}

# nextest_account LOG: after a nextest gate that exited 0, whether it ran
# every test it selects and, for a leg, left its own evidence of that; 0 when
# so, 3 with an INCOMPLETE line when not.
nextest_account() {
    local log=$1
    if [ -n "$NEXTEST_LEG" ]; then
        local dir="$NEXTEST_LEGS/a2a-legs/$NEXTEST_LEG"
        if [ -s "$dir/list.err" ]; then cat "$dir/list.err" >>"$log" || true; fi
        if python3 "$REPO_ROOT/scripts/ci/check_leg_reports.py" --leg "$NEXTEST_LEG" "$NEXTEST_INNER" "$dir" \
            >>"$log" 2>&1; then
            return 0
        fi
    else
        local listing="$log.list.json" report="$log.junit.xml"
        if [ -f "$NEXTEST_JUNIT" ]; then cp "$NEXTEST_JUNIT" "$report"; fi
        if (cd "$REPO_ROOT" && eval "${NEXTEST_INNER/cargo nextest run /cargo nextest list } --message-format json") \
            >"$listing" 2>>"$log" \
            && python3 "$REPO_ROOT/scripts/lib/nextest_counts.py" "$listing" "$report" >>"$log"; then
            return 0
        fi
    fi
    printf '  INCOMPLETE: %s\n' "$(tail -1 "$log")"
    return 3
}
