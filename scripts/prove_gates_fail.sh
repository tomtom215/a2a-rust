#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)
#
# Proves every CI gate can fail.
#
# A gate that cannot fail reports success. This repository has learned that
# the expensive way more than once: a mutation workflow that concluded
# "COMBINED MUTATION SCORE: 100%" from empty result files, a conformance job
# that exited green on a report with zero graded requirements, a preflight
# script that had never been told two of its jobs existed. In each case the
# gate ran, went green, and measured nothing.
#
# Running a gate and watching it pass says nothing about whether it *could*
# have failed. This script asserts the other half: for each gate, confirm it
# is green to begin with, break something that gate is responsible for,
# confirm it goes red *citing that break*, and put it back.
#
# Three ways a gate fails to be proven, all findings:
#
#   UNPROVEN      it stayed green through its own injected defect
#   INCONCLUSIVE  it went red, but its output never mentions the defect — so
#                 it died of something else and proves nothing
#   PRE-BROKEN    it was already failing before anything was injected
#
# The last of those was added on 2026-08-11, after this script reported the
# `doc` gate PROVEN while that gate had been red for hours on an unrelated
# broken intra-doc link: the injected link simply added one more error to a log
# that already had two. Until then the header above claimed a green baseline
# was confirmed and no code confirmed it, so "39 of 39 proven" meant less than
# it said. It costs a second run of every gate, which is what the guarantee is
# worth.
#
# The feature-gated injections are deliberately placed inside code compiled
# only under that feature. `cargo test --features sqlite` failing because of a
# defect in always-compiled code would prove nothing about whether the sqlite
# code is covered at all.
#
# Usage:
#   scripts/prove_gates_fail.sh              # every gate (slow: full rebuilds)
#   scripts/prove_gates_fail.sh --only fmt   # gates whose command matches a regex
#   scripts/prove_gates_fail.sh --list       # show the gate/injection pairing
#
# Exit codes: 0 every gate proven, 1 one or more UNPROVEN, 2 configuration
# drift (a gate with no registered injection, or vice versa).

set -Eeuo pipefail

REPO_ROOT=$(git rev-parse --show-toplevel)
cd "$REPO_ROOT"
CI_YML="$REPO_ROOT/.github/workflows/ci.yml"

# The ci.yml parser and the job/step lists, shared with scripts/preflight.sh
# instead of restated here. The comment this replaces said keeping the two
# copies identical "is the point" — which is better served by there being one.
# shellcheck source=lib/ci_gates.sh
. "$REPO_ROOT/scripts/lib/ci_gates.sh"
OTEL_RS="$REPO_ROOT/crates/a2a-protocol-server/src/otel/mod.rs"
LOG_DIR=$(mktemp -d "${TMPDIR:-/tmp}/a2a-provegates.XXXXXX")

ONLY='.'
LIST_ONLY=0
while [ $# -gt 0 ]; do
    case "$1" in
        --only) ONLY="$2"; shift 2 ;;
        --list) LIST_ONLY=1; shift ;;
        *) printf 'unknown argument %s\n' "$1" >&2; exit 2 ;;
    esac
done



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


# Each command carries the environment its ci.yml step runs under — the job's
# `env:` block then the step's, so a step-level value wins. Same parser as
# scripts/preflight.sh, and for the same reason it was added there on
# 2026-08-11: without it this script does not run the gate CI runs.
#
# Two gates proved that the hard way once the baseline check landed. The
# postgres suite reported PRE-BROKEN because `A2A_TEST_POSTGRES_URL` was unset
# and all 15 tests failed; and `cargo run -p incident-response --release`
# *hung the entire sweep*, because without `INCIDENT_EXIT_WHEN_DONE` the demo
# finishes its five acts and then parks on Ctrl+C waiting for a human. Neither
# was visible before: only the injected run happened, and it exits before
# reaching the park.

# ── Injections ───────────────────────────────────────────────────────────────
#
# Each is a shell function that writes a defect, and a matching one that undoes
# it. `revert_all` restores every touched file from git, so an interrupted run
# cannot leave the tree dirty.

TOUCHED=()

# Set by an injection that must run somewhere other than the repository root
# (only `package`, which cannot be tested in a dirty tree). Reset by
# `revert_all`, so it cannot leak into the next gate.
INJECT_WORKDIR=""
PACKAGE_CLONE=""

# Set by `prepare_baseline` for a gate that installs something into
# `$RUNNER_TEMP` (only `promtool_pin`): an empty directory that gate sees as its
# RUNNER_TEMP, for the baseline and the injected run alike. Reset, and the
# directory removed, by `revert_all`, so it cannot leak into the next gate.
GATE_RUNNER_TEMP=""

note_touched() { TOUCHED+=("$1"); }

# Renames `fn $2()` in $1 to `$2_renamed`, refusing unless it occurs once.
rename_test() {
    note_touched "$1"
    python3 - "$1" "$2" <<'PY'
import pathlib, sys
p, name = pathlib.Path(sys.argv[1]), sys.argv[2]
s, old = p.read_text(), f"fn {name}()"
if s.count(old) != 1:
    sys.exit(f"expected exactly one `{old}` in {p}; found {s.count(old)}")
p.write_text(s.replace(old, f"fn {name}_renamed()"))
PY
}

revert_all() {
    if [ "${#TOUCHED[@]}" -gt 0 ]; then
        # `git checkout HEAD --`, not `git checkout --`. The latter restores
        # from the *index*, so if anything stages a file while a defect is
        # injected, every later revert faithfully restores the defect.
        #
        # That is not hypothetical. During the first full run of this script a
        # concurrent `git add -A && git commit` in the same working tree staged
        # the injected modules, and from that point the revert put them back:
        # `cargo test --workspace` then failed on a duplicate module rather
        # than on the injected panic, and the probe code reached three
        # commits. Restoring from HEAD makes the revert independent of
        # whatever the index happens to hold.
        #
        # No `|| true`: a revert that fails silently leaves a defect in the
        # tree, and every subsequent verdict is then about the wrong code.
        if ! git checkout HEAD -- "${TOUCHED[@]}" 2>&1; then
            printf '\nprove_gates_fail: FAILED TO REVERT %s\n' "${TOUCHED[*]}" >&2
            printf 'The working tree still contains an injected defect. Restore it by\n' >&2
            printf 'hand before doing anything else — do not commit.\n' >&2
        fi
        TOUCHED=()
    fi
    # Files an injection *creates*. `git checkout HEAD --` above cannot remove
    # these — there is nothing in HEAD to restore them to — so each one an
    # injection adds has to be named here. Registering the second of them was
    # forgotten on 2026-08-19 and the run's own post-check caught it, which is
    # what that check is for.
    for probe in gate_probe_long gate_probe_slot gate_probe_hook; do
        rm -f "crates/a2a-protocol-types/src/$probe.rs"
        git rm -q --cached --ignore-unmatch "crates/a2a-protocol-types/src/$probe.rs" \
            2>/dev/null || true
    done
    rm -f crates/a2a-protocol-types/src/gate_probe_model.gguf
    git rm -q --cached --ignore-unmatch crates/a2a-protocol-types/src/gate_probe_model.gguf \
        2>/dev/null || true
    if [ -n "$PACKAGE_CLONE" ]; then
        rm -rf "$PACKAGE_CLONE"
        PACKAGE_CLONE=""
    fi
    if [ -n "$GATE_RUNNER_TEMP" ]; then
        rm -rf "$GATE_RUNNER_TEMP"
        GATE_RUNNER_TEMP=""
    fi
    INJECT_WORKDIR=""
}
trap revert_all EXIT

# Refuse to start in a dirty tree.
#
# Every injection is "append, run, restore from HEAD", so an uncommitted change
# to a file this script touches would be destroyed by the first revert. It also
# makes the run ambiguous: a gate failing on someone else's work in progress
# proves nothing about the injected defect.
if [ -n "$(git status --porcelain)" ]; then
    printf 'prove_gates_fail: the working tree has uncommitted changes.\n\n' >&2
    git status --short >&2
    cat >&2 <<'EOF'

This script injects defects and restores files from HEAD, which would discard
the changes above. Commit or stash them first.

And while it runs, do not commit from this tree: a `git add` that catches an
injected defect stages it, which is how probe code reached three commits the
first time this ran.
EOF
    exit 2
fi

# Appends a line to a file, immediately after the anchor line.
inject_after() {
    local file="$1" anchor="$2" payload="$3"
    note_touched "$file"
    python3 - "$file" "$anchor" "$payload" <<'PY'
import sys, pathlib
path, anchor, payload = sys.argv[1], sys.argv[2], sys.argv[3]
p = pathlib.Path(path)
lines = p.read_text().splitlines(keepends=True)
for i, line in enumerate(lines):
    if anchor in line:
        lines.insert(i + 1, payload + "\n")
        p.write_text("".join(lines))
        sys.exit(0)
sys.exit(f"anchor {anchor!r} not found in {path}")
PY
}

# A failing test guarded by `feature`, so only a gate that compiles that
# feature can see it.
inject_failing_test() {
    local file="$1" feature="$2"
    note_touched "$file"
    {
        printf '\n#[cfg(all(test, feature = "%s"))]\n' "$feature"
        printf 'mod gate_probe_%s {\n' "$(printf '%s' "$feature" | tr -c 'a-z0-9' '_')"
        printf '    #[test]\n'
        printf '    fn gate_probe_must_fail() {\n'
        printf '        panic!("gate probe: injected failure for feature %s");\n' "$feature"
        printf '    }\n}\n'
    } >>"$file"
}

# A clippy denial guarded by `feature`. `let x = *&y;` trips
# clippy::deref_addrof, which is warn-by-default and denied by `-D warnings`.
inject_clippy_lint() {
    local file="$1" feature="$2" suffix="$3"
    note_touched "$file"
    {
        printf '\n#[cfg(feature = "%s")]\n' "$feature"
        printf '#[allow(dead_code)]\n'
        printf 'fn gate_probe_%s() -> u8 {\n' "$suffix"
        printf '    let y: u8 = 1;\n'
        printf '    *&y\n'
        printf '}\n'
    } >>"$file"
}

# The same, unconditional — for gates that compile everything anyway.
inject_clippy_lint_always() {
    local file="$1" suffix="$2"
    note_touched "$file"
    {
        printf '\n#[allow(dead_code)]\n'
        printf 'fn gate_probe_%s() -> u8 {\n' "$suffix"
        printf '    let y: u8 = 1;\n'
        printf '    *&y\n'
        printf '}\n'
    } >>"$file"
}

# A failing test that only an `--ignored` selection runs, in a named test
# file. `#[tokio::test]` because every suite these target is async.
inject_ignored_test() {
    local file="$1" where="$2"
    note_touched "$file"
    {
        printf '\n#[tokio::test]\n#[ignore = "gate probe"]\n'
        printf 'async fn gate_probe_must_fail() {\n'
        printf '    panic!("gate probe: injected failure in %s");\n' "$where"
        printf '}\n'
    } >>"$file"
}

inject_failing_test_always() {
    local file="$1" suffix="$2"
    note_touched "$file"
    {
        printf '\n#[cfg(test)]\n'
        printf 'mod gate_probe_%s {\n' "$suffix"
        printf '    #[test]\n'
        printf '    fn gate_probe_must_fail() {\n'
        printf '        panic!("gate probe: injected failure");\n'
        printf '    }\n}\n'
    } >>"$file"
}

TYPES_LIB=crates/a2a-protocol-types/src/lib.rs
# An example that serves its agent with `Server` and so is not on
# scripts/example_accept_loops.txt: the file the `example_accept_loop`
# injection appends a hand-written accept loop to.
EXAMPLE_ACCEPT_PROBE=examples/hello-agent/src/main.rs
CLIENT_LIB=crates/a2a-protocol-client/src/lib.rs
SERVER_LIB=crates/a2a-protocol-server/src/lib.rs

# The SLIMRPC binding is a separate cargo project with its own lockfile, so its
# gates are reached by the `cd` the parser now emits and its defects have to be
# injected into its own sources — a probe in crates/ is invisible to a build
# rooted in bindings/.
SLIMRPC_DIR=bindings/a2a-protocol-slimrpc
SLIMRPC_LIB=$SLIMRPC_DIR/src/lib.rs
SLIMRPC_BIN=$SLIMRPC_DIR/src/bin/slim_node.rs
SLIMRPC_EXAMPLE=$SLIMRPC_DIR/examples/in_process.rs
SLIMRPC_TOML=$SLIMRPC_DIR/Cargo.toml
SLIMRPC_SPIFFE=$SLIMRPC_DIR/tests/spiffe.rs
MULTI_REPLICA=crates/a2a-protocol-server/tests/multi_replica.rs
RATE_LIMIT_SHARED=crates/a2a-protocol-server/src/rate_limit/shared.rs
ENCRYPTED_STORE=crates/a2a-protocol-server/tests/encrypted_store.rs
APPLIED_POSITION=crates/a2a-protocol-server/tests/applied_position.rs
TURN_CLAIMS=crates/a2a-protocol-server/tests/turn_claims/main.rs

# Maps a gate command to the injection that must break it. Matched by
# substring against the full command, longest match wins, so
# `--features postgres --test postgres_store_tests` cannot be captured by the
# plain `--features postgres` entry.
injection_for() {
    local cmd="$1" prefix="${2-}"
    # The test matrix runs under nextest; its rows are the `cargo test` rows
    # they replaced, run by another harness, so they take the same injections.
    # A test leg runs through scripts/ci/leg.sh NAME, which runs the command
    # after the name unchanged: it takes that command's injection.
    case "$cmd" in
        "scripts/ci/leg.sh "*) cmd=${cmd#scripts/ci/leg.sh }; cmd=${cmd#* } ;;
    esac
    case "$cmd" in
        "cargo nextest run --profile ci "*) cmd="cargo test ${cmd#cargo nextest run --profile ci }" ;;
    esac
    # Routed on the working directory first, because several of the binding's
    # commands are within a word of a workspace one: its clippy gate is `cargo
    # clippy --all-targets -- -D warnings` and the workspace one is the same
    # plus `--workspace`. Matching on command text alone would eventually send
    # a bindings/ gate an injection written for crates/, and the gate would
    # report UNPROVEN while being perfectly capable of failing. The directory
    # is the thing that actually tells them apart.
    case "$prefix" in
        *"cd $SLIMRPC_DIR "*)
            case "$cmd" in
                # Before the generic `cargo test` arm: this gate runs only
                # `--ignored` tests in three named test files, so a panicking
                # unit test in lib.rs would never be selected and the gate
                # would pass with the defect sitting in the tree.
                *"--test spiffe"*) echo "spiffe_ignored:$SLIMRPC_SPIFFE" ;;
                "cargo fmt"*)     echo "fmt:$SLIMRPC_LIB" ;;
                "cargo clippy"*)  echo "clippy_always:$SLIMRPC_LIB" ;;
                "cargo build"*)   echo "build_bin:$SLIMRPC_BIN" ;;
                # The example is compiled by nothing else in the job: `cargo
                # test` builds tests and doc-tests, not examples.
                "cargo run --example"*) echo "build_bin:$SLIMRPC_EXAMPLE" ;;
                "cargo test"*)    echo "test_always:$SLIMRPC_LIB" ;;
                *)                echo "" ;;
            esac
            return ;;
    esac
    case "$cmd" in
        "cargo fmt --all -- --check")
            echo "fmt:$TYPES_LIB" ;;
        "./scripts/check_proto_copies.sh")
            echo "proto" ;;
        *"tools/a2a-codegen/Cargo.toml -- --check"*)
            echo "codegen" ;;
        "./scripts/check_file_lengths.sh")
            echo "file_length" ;;
        "./scripts/check_panic_hooks.sh")
            echo "panic_hook" ;;
        "./scripts/check_mutation_scope.sh")
            echo "mutation_scope" ;;
        "./scripts/check_gate_inventory.sh")
            echo "gate_inventory" ;;
        "./scripts/check_benchmark_prose.sh")
            echo "benchmark_prose" ;;
        "./scripts/check_book_code.sh")
            echo "book_code" ;;
        *"gen_sitemap.py --check"*)
            echo "sitemap" ;;
        *"check_api_reference.py"*)
            echo "api_reference" ;;
        *"check_otel_metrics_coverage.py"*)
            echo "otel_coverage" ;;
        *"check_otel_wiring.py"*)
            echo "otel_wiring" ;;
        *"check_fuzz_matrix.py"*)
            echo "fuzz_matrix" ;;
        *"check_compliance_map.py"*)
            echo "compliance_map" ;;
        *"check_spec_ledger.py"*)
            echo "spec_ledger" ;;
        *"check_rfc_ledger.py"*)
            echo "rfc_ledger" ;;
        *"check_tck_untested_map.py"*)
            echo "tck_untested_map" ;;
        *"check_package_excludes.py"*)
            echo "package_excludes" ;;
        *"check_release_ci_env.py"*)
            echo "release_ci_env" ;;
        # ci.yml's package step packages and then checks the archives as a
        # set with release_publish.py: its gate is packaging (the probe that
        # commits a dangling readme). The check's own decisions are the
        # self-test, proved by the release_publish probe on its own step.
        *"cargo package --locked --workspace"*"release_publish.py check"*)
            echo "package" ;;
        *"release_publish.py"*)
            echo "release_publish" ;;
        *"check_no_model_artifacts.py"*)
            echo "no_model_artifacts" ;;
        *"check_string_joins.py"*)
            echo "string_joins" ;;
        *"check_backlog.py"*)
            echo "backlog" ;;
        *"check_dropped_serve.py"*)
            echo "dropped_serve" ;;
        *"check_workflow_downloads.py"*)
            echo "workflow_downloads" ;;
        *"check_leg_reports.py"*)
            echo "leg_reports" ;;
        *"hand_mutate.py"*)
            echo "hand_mutate" ;;
        *"check_example_servers.py"*)
            echo "example_accept_loop:$EXAMPLE_ACCEPT_PROBE" ;;
        # The observability harness's promtool install, by the script that
        # holds the pin. Matched on the script and not on `promtool`, which the
        # harness's other steps name too.
        *"install_tools.sh"*)
            echo "promtool_pin" ;;
        # The binding's packaging gate is a wrapper, not a bare `cargo package`
        # (B23), so it is matched here rather than in the SLIMRPC block above.
        # The injection is unchanged: a manifest the wrapper must still reject.
        *"package_binding.py"*)
            echo "package_manifest:$SLIMRPC_TOML" ;;
        *"prove_workflow_gates_fail.py"*)
            echo "workflow_gates" ;;
        *"check_block_scalars.py"*)
            echo "block_scalars:scripts/lib/ci_gates.sh" ;;
        *"check_cancellation_release.py"*)
            echo "cancellation_release" ;;
        *"check_doc_escapes.py"*)
            echo "doc_escapes" ;;
        *"check_doc_versions.py"*)
            echo "doc_versions" ;;
        *"check_book_examples.py"*)
            echo "book_examples" ;;
        *"check_book_links.py"*)
            echo "book_links" ;;
        *"check_feature_tables.py"*)
            echo "feature_tables" ;;
        *"check_sql_driver_isolation.sh"*)
            echo "sql_drivers" ;;
        *"check_store_delta_forwarding.py"*)
            echo "store_delta_forwarding" ;;
        *"check_readme_doctests.py"*)
            echo "readme_doctests" ;;
        *"check_panic_paths.py"*)
            echo "panic_path:$TYPES_LIB" ;;
        *"check_gate_reachability.py"*)
            echo "gate_reachability" ;;
        *"check_timeout_nesting.py"*)
            echo "timeout_nesting" ;;
        *"check_inert_bounds.py"*)
            echo "inert_bounds" ;;
        *"check_advisory_floors.py"*)
            echo "advisory_floors" ;;
        *"check_lockfiles.sh"*)
            echo "lockfiles" ;;
        *"crypto_interop/check.py"*)
            echo "crypto_interop" ;;
        *"--test postgres_store_tests"*)
            echo "postgres_ignored" ;;
        *"--test turn_claims"*)
            echo "ignored_suite:$TURN_CLAIMS:the turn-claim suites" ;;
        # Doctests run in their own step since the matrix moved to nextest,
        # which does not run them.
        *'cargo test --doc -p "$crate"'*)
            echo "doctest:$TYPES_LIB" ;;
        "cargo test --doc"*)
            echo "doctest:$TYPES_LIB" ;;
        # `--check` before the run: both commands name the same script.
        *"run_postgres_suites.py --check"*)
            echo "postgres_suites_named" ;;
        *"run_postgres_suites.py"*)
            echo "ignored_suite:$APPLIED_POSITION:the discovered PostgreSQL suites" ;;
        *"check_pg_retry.py"*)
            echo "pg_retry_unwrapped" ;;
        *"--test multi_replica"*)
            echo "ignored_suite:$MULTI_REPLICA:the multi-replica suite" ;;
        *"--test encrypted_store"*)
            echo "ignored_suite:$ENCRYPTED_STORE:the encrypted-store PostgreSQL suite" ;;
        # The Postgres rate-limit counter's tests are inline in the module,
        # so the probe is appended to the module file and the step's filter
        # is the module path, which selects the probe too.
        *"rate_limit::shared"*)
            echo "ignored_suite:$RATE_LIMIT_SHARED:the Postgres rate-limit counter suite" ;;
        # Every feature set compiles the types crate's lib.rs, so a lint there
        # is seen by every one of cargo-hack's invocations.
        "cargo hack clippy"*)
            echo "clippy_always:$TYPES_LIB" ;;
        # The per-crate doc loop is a block, not a bare command, so the
        # prefix pattern below cannot see it. Same injection: the broken
        # intra-doc link goes into the types crate's lib.rs, which every
        # iteration of the loop documents.
        *'cargo doc -p "$crate" --no-deps'*)
            echo "doc" ;;
        "cargo doc"*)
            echo "doc" ;;
        "cargo package"*)
            echo "package" ;;
        "cargo run -p agent-team"*)
            echo "dogfood" ;;
        # The resilience example's own defect: two replicas that stop sharing
        # the rate-limit counter. Every act still runs and every call still
        # succeeds; only the scaling check's count notices.
        "cargo run -p resilient-agent"*)
            echo "resilient_scaling" ;;
        # The swarm example's own defect: supervisors stop forwarding their
        # cancellation to the children they started. Every job still runs and
        # every root still reports canceled; only the live-worker count does not.
        "cargo run -p swarm"*)
            echo "swarm_cancel" ;;
        "./scripts/go_sdk_interop.sh"*)
            echo "go_interop" ;;
        # Before the general incident-response arm: `-- harden` runs Act 5
        # alone, and its defect is a hardening one, not a matrix one.
        "cargo run --manifest-path examples/incident-response/Cargo.toml"*"harden"*)
            echo "example_hardening" ;;
        "cargo run -p echo-agent"*|"cargo run --manifest-path examples/incident-response/Cargo.toml"*|\
        "cargo run --manifest-path examples/genai-agent/Cargo.toml"*|"cargo run -p rig-a2a-agent"*|\
        "cargo run -p multi-lang-team"*)
            echo "example_surface" ;;
        "cargo clippy"*"--all-features"*)
            echo "clippy_always:$SERVER_LIB" ;;
        "cargo clippy"*"--features signing"*)
            echo "clippy:$TYPES_LIB:signing" ;;
        "cargo clippy"*"--features tracing"*)
            echo "clippy:$CLIENT_LIB:tracing" ;;
        "cargo clippy"*"--features tool-loop"*) echo "clippy:$SERVER_LIB:tool-loop" ;;
        "cargo clippy"*"--features skills"*) echo "clippy:$SERVER_LIB:skills" ;;
        "cargo clippy"*"--features tls-rustls"*)
            echo "clippy:$CLIENT_LIB:tls-rustls" ;;
        "cargo clippy"*"--features sqlite"*)
            echo "clippy:$SERVER_LIB:sqlite" ;;
        "cargo clippy"*"--features postgres"*)
            echo "clippy:$SERVER_LIB:postgres" ;;
        "cargo clippy"*"--features axum"*)
            echo "clippy:$SERVER_LIB:axum" ;;
        "cargo clippy"*"--features websocket"*)
            echo "clippy:$CLIENT_LIB:websocket" ;;
        "cargo clippy"*"--features grpc"*)
            echo "clippy:$CLIENT_LIB:grpc" ;;
        "cargo clippy"*"--features auth-jwt"*)
            echo "clippy:$SERVER_LIB:auth-jwt" ;;
        "cargo clippy"*)
            echo "clippy_always:$TYPES_LIB" ;;
        "cargo test"*"--all-features"*)
            echo "test_always:$SERVER_LIB" ;;
        "cargo test"*"--no-default-features"*)
            echo "test_always:$TYPES_LIB" ;;
        "cargo test"*"--features signing"*)
            echo "test:$TYPES_LIB:signing" ;;
        "cargo test"*"--features tracing"*)
            echo "test:$CLIENT_LIB:tracing" ;;
        "cargo test"*"--features tool-loop"*) echo "test:$SERVER_LIB:tool-loop" ;;
        "cargo test"*"--features skills"*) echo "test:$SERVER_LIB:skills" ;;
        "cargo test -p a2a-protocol-client --features tls-rustls")
            echo "test:$CLIENT_LIB:tls-rustls" ;;
        "cargo test -p a2a-protocol-server --features tls-rustls")
            echo "test:$SERVER_LIB:tls-rustls" ;;
        "cargo test"*"--features sqlite"*)
            echo "test:$SERVER_LIB:sqlite" ;;
        "cargo test"*"--features postgres"*)
            echo "test:$SERVER_LIB:postgres" ;;
        "cargo test"*"--features axum"*)
            echo "test:$SERVER_LIB:axum" ;;
        "cargo test"*"--features websocket"*)
            echo "test:$CLIENT_LIB:websocket" ;;
        "cargo test"*"--features grpc"*)
            echo "test:$CLIENT_LIB:grpc" ;;
        "cargo test"*"--features auth-jwt,tls-rustls"*|"cargo test"*"--features auth-jwt"*)
            echo "test:$SERVER_LIB:auth-jwt" ;;
        "cargo test"*"--manifest-path examples/deploy-agent/Cargo.toml"*)
            echo "test_always:examples/deploy-agent/src/main.rs" ;;
        "cargo test --workspace")
            echo "test_always:$TYPES_LIB" ;;
        *)
            echo "" ;;
    esac
}

# The string the gate's own output must contain for its failure to count as
# proof. Chosen to be something only *this* defect can produce, so a gate that
# died of ENOSPC, a lock timeout, or an unrelated compile error is reported
# INCONCLUSIVE instead of PROVEN.
expected_marker() {
    local kind=${1%%:*}
    case "$kind" in
        fmt)              echo "gate_probe_fmt" ;;
        proto)            echo "DRIFT    tck/proto/a2a_v1/a2a.proto" ;;
        codegen)          echo "task.rs differs from what the proto generates" ;;
        file_length)      echo "gate_probe_long.rs" ;;
        panic_hook)       echo "gate_probe_hook.rs" ;;
        mutation_scope)   echo "MUTATION SCOPE GAP" ;;
        benchmark_prose)  echo "DRIFT" ;;
        book_code)        echo "GREW" ;;
        sitemap)          echo "out of sync with SUMMARY.md" ;;
        book_links)       echo "gate-probe-missing.html" ;;
        # Since 2026-09-10 the gate runs both directions, and the rename
        # below is both defects at once: `TaskRevision` is a name no crate
        # defines (stale), and `TaskVersion` is a root export the page no
        # longer names (unlisted). The closing tally is the marker so a run
        # that reports only one of the two is INCONCLUSIVE, not proven.
        api_reference)    echo "FAIL (stale=1, unlisted=1)" ;;
        otel_coverage)    echo "the bundled exporter drops" ;;
        otel_wiring)      echo "fn main starts no Telemetry and is not exempt" ;;
        # The "runs nowhere" direction specifically. A run red because the
        # workflow lists a target Cargo.toml lacks would prove the loud half,
        # which the runner's own build already catches.
        fuzz_matrix)      echo "no runner ever executes it" ;;
        # Two defects, two markers, both required (see `marker_found`): a
        # renamed test, and since 2026-10-23 a row left citing nothing.
        compliance_map)   printf '%s\n%s\n' "no \`fn verify_rejects_tampered_card\`" \
                              "AIA-50-1: cites neither a test nor a CI step" ;;
        spec_ledger)      echo "no \`fn a_message_only_stream_is_exactly_one_message\`" ;;
        rfc_ledger)       echo "no \`fn alg_none_is_rejected\`" ;;
        tck_untested_map) echo "no \`fn card_sign_002_signatures_are_not_part_of_the_signed_payload\`" ;;
        package_excludes) echo "not excluded" ;;
        release_ci_env)   echo "CARGO_PROFILE_DEV_DEBUG: ci.yml sets '0', release.yml does not set it" ;;
        release_publish)  echo "a yanked version is refused, not unyanked" ;;
        no_model_artifacts) echo "a model-format file (.gguf)" ;;
        string_joins)     echo "a string joined without its continuation" ;;
        backlog)          echo "the id is not unique" ;;
        dropped_serve)    echo "a spawned serve_with_shutdown whose report is dropped" ;;
        workflow_downloads) echo "D1 download without the verified helper" ;;
        leg_reports)      echo "a report of commit '0000000000000000000000000000000000000000'" ;;
        # The self-test's own line for the mutant it must skip. It reads
        # MISSED only if the ambiguous pattern was applied and the command,
        # which cannot fail on it, ran: a self-test that died for any other
        # reason prints no such line.
        hand_mutate)      echo "MISSED   ambiguous" ;;
        # The file the injection wrote the loop into, with the count the
        # checker found and the count the allowlist gave it.
        example_accept_loop) echo "${1##*:}: 1 hand-rolled accept loop(s), 0 allowed" ;;
        # The mismatch itself. A download that failed, a tarball that did not
        # unpack and a missing `curl` all exit non-zero without this line.
        promtool_pin)     echo "computed checksum did NOT match" ;;
        workflow_gates)   echo "UNPROVEN" ;;
        block_scalars)    echo "MISMATCH" ;;
        cancellation_release) echo "no \`Drop\` that releases it" ;;
        doc_escapes)      echo "containing a literal" ;;
        # Independent of both the injected version and the current release
        # line, so the marker does not need editing at every minor bump.
        doc_versions)     echo "prose names a version" ;;
        book_examples)    echo "SUMMARY.md does not link it" ;;
        feature_tables)   echo "\`auth-jwt\` is a feature of a2a-protocol-server and is missing from the table" ;;
        sql_drivers)      echo "--features postgres links libsqlite3-sys" ;;
        store_delta_forwarding) echo "overrides \`save_status_delta\` but not \`try_save_status_delta\`" ;;
        readme_doctests)  echo "crates/a2a-protocol-client/src/lib.rs: README.md is not included" ;;
        gate_reachability) echo "unreachable:ci.yml" ;;
        # The AES-GCM tag refusing the stated context, not a fixture that
        # failed to parse: a run red for a JSON or key error would prove
        # nothing about the layout check.
        crypto_interop)   echo "FAILED: InvalidTag" ;;
        # The probe step's own name, so a run that failed on some *other*
        # inventory drift — a job somebody added in the same branch, say — is
        # INCONCLUSIVE rather than counted as proof of this one.
        gate_inventory)   echo "Gate probe (unregistered action)" ;;
        timeout_nesting)  echo "push_delivery_timeout / HttpPushSender" ;;
        pg_retry_unwrapped) echo "outside pg_retry::retry or checked" ;;
        doctest)          echo "gate probe: injected doctest failure" ;;
        postgres_suites_named) echo "test:soak_multi_replica: listed as run by" ;;
        inert_bounds)     echo "max_probe_rows" ;;
        advisory_floors)  echo "RUSTSEC-2026-0285" ;;
        lockfiles)        echo "STALE  itk/Cargo.lock" ;;
        doc)              echo "NoSuchItemAnywhere" ;;
        package)          echo "NO_SUCH_README.md" ;;
        package_manifest) echo "NO_SUCH_README.md" ;;
        panic_path)       echo "new panicking construct" ;;
        build_bin)        echo "GateProbeNoSuchType" ;;
        dogfood)          echo "CLAIM TABLE DRIFT" ;;
        example_surface)  echo "matrix cell(s) never ran" ;;
        example_hardening) echo "partitions leak" ;;
        resilient_scaling) echo "should admit" ;;
        swarm_cancel)     echo "cancel did not reach every worker" ;;
        go_interop)       echo "push delivery token header" ;;
        postgres_ignored) echo "gate probe: injected failure in the ignored postgres suite" ;;
        ignored_suite)    echo "gate probe: injected failure in ${1##*:}" ;;
        spiffe_ignored)   echo "gate probe: injected failure in the SPIFFE suite" ;;
        clippy|clippy_always) echo "deref_addrof" ;;
        test|test_always) echo "gate probe: injected failure" ;;
        *)                echo "__no_marker_defined__" ;;
    esac
}

# True when every line of the marker $1 occurs in the log $2. Most markers
# are one line; a gate given two defects at once names one per line, and
# each must be cited, so a run that reports only one is INCONCLUSIVE.
marker_found() {
    local line
    while IFS= read -r line; do
        [ -n "$line" ] || continue
        grep -qF -- "$line" "$2" || return 1
    done <<<"$1"
}

apply_injection() {
    local spec="$1"
    local kind=${spec%%:*}
    local rest=${spec#*:}
    case "$kind" in
        fmt)
            note_touched "$rest"
            printf '\n#[allow(dead_code)]\nfn   gate_probe_fmt(  )->u8{1}\n' >>"$rest" ;;
        # `cargo build` denies nothing, so a lint probe would compile and the
        # gate would go green. It takes a genuine compile error, and one in the
        # binary target rather than the library: `--bin slim-node` is what the
        # step names.
        build_bin)
            note_touched "$rest"
            {
                printf '\n#[allow(dead_code)]\n'
                printf 'fn gate_probe_build() {\n'
                printf '    let _x: GateProbeNoSuchType = unimplemented!();\n'
                printf '}\n'
            } >>"$rest" ;;
        # The binding packages with `--allow-dirty`, so unlike the workspace
        # `package` gate above this needs no clone — the manifest is edited in
        # place and restored from HEAD like every other injection. It has no
        # `readme` key of its own, so one is inserted rather than repointed;
        # inserting where one already exists is the TOML duplicate-key mistake
        # that arm documents.
        package_manifest)
            note_touched "$rest"
            python3 - "$rest" <<'PY'
import re, sys, pathlib
p = pathlib.Path(sys.argv[1])
s = p.read_text()
if re.search(r'(?m)^readme\s*=', s):
    sys.exit("manifest already declares `readme`; repoint it instead of inserting")
s, n = re.subn(r'(?m)^(name\s*=\s*"a2a-protocol-slimrpc"\s*)$',
               r'\1\nreadme = "NO_SUCH_README.md"', s, count=1)
if n != 1:
    sys.exit("expected exactly one `name` key to anchor to; found %d" % n)
p.write_text(s)
PY
            ;;
        # An `.unwrap()` in library code, in a function the compiler will not
        # warn about, so the gate under test is the only thing that can object.
        panic_path)
            note_touched "$rest"
            printf '\n#[allow(dead_code)]\nfn gate_probe_panic(v: Option<u8>) -> u8 { v.unwrap() }\n' >>"$rest" ;;
        proto)
            note_touched "tck/proto/a2a_v1/a2a.proto"
            printf '\n// gate probe: injected drift\n' >>tck/proto/a2a_v1/a2a.proto ;;
        # A hand edit to a generated file, which is what the gate exists to
        # refuse.
        codegen)
            note_touched "crates/a2a-protocol-types/src/generated/task.rs"
            printf '\n// gate probe: a hand edit\n' >>crates/a2a-protocol-types/src/generated/task.rs ;;
        # A model file where `cargo package` would upload it: the defect the
        # AIA-53 row's claim rests on not being there.
        no_model_artifacts)
            printf 'gate probe\n' >crates/a2a-protocol-types/src/gate_probe_model.gguf
            git add -N crates/a2a-protocol-types/src/gate_probe_model.gguf >/dev/null 2>&1 || true ;;
        # Two rows under one id, the collision E06 §4 counted ten series of.
        backlog)
            local f=docs/backlog/register.json
            note_touched "$f"
            python3 - "$f" <<'PY'
import json, pathlib, sys
p = pathlib.Path(sys.argv[1])
rows = json.loads(p.read_text(encoding="utf-8"))
if len(rows) < 2 or rows[0]["id"] == rows[1]["id"]:
    sys.exit("backlog: expected two rows with different ids")
rows[1]["id"] = rows[0]["id"]
p.write_text(json.dumps(rows, indent=1, ensure_ascii=False) + "\n", encoding="utf-8")
PY
            ;;
        # The README's quick start as it was until 2026-11-29 (DVX-01): the
        # server spawned and its `ServeReport` dropped with the handle.
        dropped_serve)
            local f=README.md
            note_touched "$f"
            printf '\n```rust,ignore\ntokio::spawn(server.serve_with_shutdown(listener, shutdown));\n```\n' >> "$f"
            ;;
        # One of the five strings found on 2026-11-29, rejoined as it was:
        # anchored on its continuation so a reworded message aborts here.
        string_joins)
            local f=crates/a2a-protocol-server/src/builder.rs
            note_touched "$f"
            python3 - "$f" <<'PY'
import pathlib, sys
p = pathlib.Path(sys.argv[1])
s = p.read_text(encoding="utf-8")
old = "provides its own turn claims and \\\n                     fences"
if s.count(old) != 1:
    sys.exit(f"string_joins: expected exactly one continuation in {p}; found {s.count(old)}")
p.write_text(s.replace(old, "provides its own turn claims and                      fences"), encoding="utf-8")
PY
            ;;
        # The line that failed on 2026-11-09, verbatim: docs.yml installing
        # mdBook with `curl | tar` instead of the verified helper. The edit is
        # anchored on the helper's call so a reworded step aborts here instead
        # of passing as "no defect injected".
        workflow_downloads)
            local wf=.github/workflows/docs.yml
            note_touched "$wf"
            python3 - "$wf" <<'PY'
import pathlib, sys
p = pathlib.Path(sys.argv[1])
s = p.read_text(encoding="utf-8")
old = '          scripts/ci/install_mdbook.sh "$HOME/.local/bin"\n'
new = (
    '          mkdir -p "$HOME/.local/bin"\n'
    '          curl -sSL https://github.com/rust-lang/mdBook/releases/download/v0.4.40/mdbook-v0.4.40-x86_64-unknown-linux-gnu.tar.gz \\\n'
    '            | tar -xz -C "$HOME/.local/bin"\n'
)
if s.count(old) != 1:
    sys.exit(f"workflow_downloads: expected exactly one `{old.strip()}` in {p}; found {s.count(old)}")
p.write_text(s.replace(old, new), encoding="utf-8")
PY
            ;;
        # One test leg's report recorded for another commit: what a cached or
        # re-uploaded report from an earlier run looks like. The healthy set
        # was written by prepare_baseline into the gate's own RUNNER_TEMP,
        # which revert_all removes.
        leg_reports)
            local meta="${GATE_RUNNER_TEMP:?leg_reports: no directory prepared}/a2a-legs/default/meta"
            if ! grep -q '^sha=' "$meta"; then
                printf 'leg_reports: %s has no sha line to replace\n' "$meta" >&2
                return 1
            fi
            sed -i 's/^sha=.*/sha=0000000000000000000000000000000000000000/' "$meta"
            ;;
        # The self-test proves the tool's own rules refuse what they must, so
        # the defect is one of those rules gone: a mutant whose pattern occurs
        # more than once is applied instead of skipped. The tool's header
        # promises it is "skipped and counted, never applied"; with this edit
        # the self-test's `ambiguous` mutant (the pattern `a`, five times in
        # the file) is applied, the command that cannot fail on it exits 0, and
        # the outcome is MISSED where the self-test requires SKIPPED. Nothing
        # else about the file changes, so the line it prints is this rule's.
        hand_mutate)
            note_touched "scripts/hand_mutate.py"
            python3 - <<'PY'
import pathlib, sys
p = pathlib.Path("scripts/hand_mutate.py")
s = p.read_text(encoding="utf-8")
old = "            if n != 1:\n                counts[\"SKIPPED\"] += 1\n"
new = "            if n < 1:\n                counts[\"SKIPPED\"] += 1\n"
if s.count(old) != 1:
    sys.exit(f"hand_mutate: expected exactly one once-only guard in {p}; found {s.count(old)}")
p.write_text(s.replace(old, new), encoding="utf-8")
PY
            ;;
        # An example serving its agent with a hyper accept loop it wrote itself
        # (audit G-05): the shape `Server` replaced, with the `continue` that
        # spins a core on a persistent accept error. Appended to a file the
        # allowlist does not name, so the checker's "unlisted" half is what
        # objects. It is never compiled by this gate, which reads text, and the
        # loop is in a function nothing calls.
        example_accept_loop)
            note_touched "$rest"
            {
                printf '\n'
                printf 'async fn gate_probe_accept_loop<S>(listener: tokio::net::TcpListener, svc: S) {\n'
                printf '    loop {\n'
                printf '        let Ok((stream, _)) = listener.accept().await else { continue };\n'
                printf '        let io = hyper_util::rt::TokioIo::new(stream);\n'
                printf '        let _ = hyper::server::conn::http1::Builder::new().serve_connection(io, svc).await;\n'
                printf '    }\n'
                printf '}\n'
            } >>"$rest" ;;
        # A wrong digest for the pinned Prometheus tarball: the first hex digit
        # of the pin changed to another, so the value is still 64 hex digits
        # and only the comparison against the real download can refuse it. The
        # install is made into an empty directory (`prepare_baseline`) and the
        # directory is emptied again here, because the script returns without
        # downloading anything when it finds the tool already at the pinned
        # version, and the baseline run has just put it there. Without that the
        # corrupted pin would never be read and the step would pass with it.
        promtool_pin)
            local tools=deploy/observability/scripts/install_tools.sh
            note_touched "$tools"
            rm -rf "${GATE_RUNNER_TEMP:?promtool_pin: no directory prepared}/a2a-obs-bin"
            python3 - "$tools" <<'PY'
import pathlib, re, sys
p = pathlib.Path(sys.argv[1])
s = p.read_text(encoding="utf-8")
pin = re.compile(r"(?m)^(PROMETHEUS_SHA256=)([0-9a-f])")
if len(pin.findall(s)) != 1:
    sys.exit(f"promtool_pin: expected exactly one PROMETHEUS_SHA256 pin in {p}")
# Any other hex digit: `0` unless it already is one, so the change is certain.
s = pin.sub(lambda m: m.group(1) + ("1" if m.group(2) == "0" else "0"), s, count=1)
p.write_text(s, encoding="utf-8")
PY
            ;;
        file_length)
            python3 -c "open('crates/a2a-protocol-types/src/gate_probe_long.rs','w').write('// gate probe\n'*600)"
            git add -N crates/a2a-protocol-types/src/gate_probe_long.rs >/dev/null 2>&1 || true ;;
        # A fresh file rather than an edit to a real one: the gate scans every
        # tracked source, so any file serves, and a file of its own keeps the
        # injection unambiguous and its marker unique. Nothing compiles it —
        # no module declares it — because the gate greps rather than builds.
        panic_hook)
            {
                printf '// gate probe\n'
                printf '#[allow(dead_code)]\n'
                printf 'fn gate_probe_hook() {\n'
                printf '    std::panic::set_hook(Box::new(|_| {}));\n'
                printf '}\n'
            } >crates/a2a-protocol-types/src/gate_probe_hook.rs
            git add -N crates/a2a-protocol-types/src/gate_probe_hook.rs >/dev/null 2>&1 || true ;;
        # A claimed guard slot in a file with no `Drop` releasing it. Written to
        # a fresh file rather than appended to a real one so the injection is
        # unambiguous: the checker is file-scoped, and appending to a module
        # that already has a `Drop` would inject nothing.
        cancellation_release)
            python3 - <<'PROBE'
open("crates/a2a-protocol-types/src/gate_probe_slot.rs", "w").write(
    """// gate probe
async fn probe(f: &std::sync::atomic::AtomicBool) {
    if f.compare_exchange(
        false,
        true,
        std::sync::atomic::Ordering::AcqRel,
        std::sync::atomic::Ordering::Relaxed,
    )
    .is_err()
    {
        return;
    }
    // The cancellation point the checker is looking for, and the release on
    // the wrong side of it.
    tokio::task::yield_now().await;
    f.store(false, std::sync::atomic::Ordering::Release);
}
"""
)
PROBE
            git add -N crates/a2a-protocol-types/src/gate_probe_slot.rs >/dev/null 2>&1 || true ;;
        doc_escapes)
            # The exact shape that shipped: a doc comment built as one string,
            # with its line breaks left as the two characters `\` and `n`.
            note_touched "crates/a2a-protocol-types/src/lib.rs"
            printf '\n/// gate probe.\\n/// second line that is not one.\n#[allow(dead_code)]\npub struct GateProbeDocEscape;\n' \
                >>crates/a2a-protocol-types/src/lib.rs
            ;;
        book_examples)
            # An example the book lists, dropped from the table of contents:
            # the page and the crate stay, so only the link is missing. The
            # last examples entry other than the overview is the one removed,
            # so the injection does not depend on any one example.
            note_touched "book/src/SUMMARY.md"
            python3 - <<'PY'
import pathlib
import re
import sys

SUMMARY = pathlib.Path("book/src/SUMMARY.md")
ENTRY = re.compile(r"^- \[[^\]]+\]\(\./examples/(?!overview\.md)[^)]+\.md\)\s*$")

lines = SUMMARY.read_text(encoding="utf-8").splitlines(keepends=True)
hits = [i for i, line in enumerate(lines) if ENTRY.match(line)]
if not hits:
    sys.exit(
        "book_examples injection: SUMMARY.md lists no example page besides the "
        "overview. Nothing was injected. Re-anchor this injection."
    )
del lines[hits[-1]]
SUMMARY.write_text("".join(lines), encoding="utf-8")
PY
            ;;
        doc_versions)
            # Leave one install snippet on the previous release line — the
            # exact decay this gate exists for, and the state 28 snippets were
            # actually in at 0.12.1. The root README is the injection site
            # because it is the first thing a reader copies from.
            #
            # Matched by SHAPE, never by a pinned pair of literals, for the
            # reason 04308afc gives about the benchmark sentence: the "from"
            # side of this rewrite named the then-current line (`"0.12"` ->
            # `"0.11"`), so the release that moved the README to 0.13 turned
            # the whole step into a no-op and the gate reported UNPROVEN.
            # This is worse than a stale anchor that aborts, because it costs
            # nothing visible: the sweep carries on and one gate quietly
            # stops being proven at every minor bump.
            #
            # The needle now carries no version at all. It reads whatever
            # line the snippet names and rewrites it to the one below, which
            # is what a snippet nobody updated at the last release would say.
            note_touched "README.md"
            python3 - <<'PY'
import pathlib
import re
import sys

README = pathlib.Path("README.md")

# The install snippet, as `check_doc_versions.py`'s own SNIPPET regex reads
# it: `a2a-protocol-sdk = "X.Y"`, optionally with a patch component, because
# the gate reports an over-precise snippet too.
SNIPPET = re.compile(
    r'(?P<head>\ba2a-protocol-sdk[ \t]*=[ \t]*")'
    r"(?P<major>\d+)\.(?P<minor>\d+)(?P<patch>\.\d+)?"
    r'(?P<tail>")'
)


def previous_line(m: "re.Match[str]") -> str:
    """The release line before the one this snippet names."""
    major, minor = int(m.group("major")), int(m.group("minor"))
    if minor > 0:
        return f"{major}.{minor - 1}"
    if major > 0:
        # A major bump: the line before 1.0 is the newest 0.x, which this
        # script cannot know. 0.x is close enough — the gate only cares that
        # the snippet names something other than the current line.
        return f"{major - 1}.0"
    sys.exit(
        "doc_versions injection: the README names 0.0, which has no previous "
        "release line to decay to. Nothing was injected."
    )


text = README.read_text(encoding="utf-8")
text, hits = SNIPPET.subn(
    lambda m: m.group("head") + previous_line(m) + m.group("tail"), text
)

# Exactly one, or inject nothing and say which way it went wrong. Zero means
# the root README no longer carries an install snippet for the SDK — which is
# itself worth a human look, since this gate exists because that snippet is
# the first thing a reader copies. Two or more means the README grew a second
# one, and rewriting both would leave the gate proving a wider defect than
# the single stale snippet it is asked to catch.
if hits != 1:
    sys.exit(
        f"doc_versions injection: matched {hits} `a2a-protocol-sdk = \"X.Y\"` "
        "snippet(s) in README.md, expected exactly 1. Nothing was injected. "
        "Re-read the README's Quick Start and re-anchor this injection — do "
        "not leave the gate reporting UNPROVEN against an empty edit."
    )

README.write_text(text, encoding="utf-8")
PY
            ;;
        sql_drivers)
            # Put SQLite back in the workspace's sqlx entry: the state before
            # release audit F25, when `postgres` alone linked it.
            note_touched "Cargo.toml"
            sed -i 's/^features = \["runtime-tokio"\]$/features = ["runtime-tokio", "sqlite"]/' Cargo.toml
            ;;
        store_delta_forwarding)
            # A wrapper that forwards the status delta but not its in-place
            # half: the shape that leaves EncryptedTaskStore sealing the whole
            # task on every status event (release audit F7).
            note_touched "crates/a2a-protocol-server/src/audit/task_store.rs"
            sed -i 's/fn try_save_status_delta</fn try_save_status_delta_removed</' \
                crates/a2a-protocol-server/src/audit/task_store.rs
            ;;
        feature_tables)
            # Drop one feature from the server's README table — the state it
            # was in for four features until 2026-09-23 (audit S12).
            note_touched "crates/a2a-protocol-server/README.md"
            sed -i '/^| `auth-jwt` |/d' crates/a2a-protocol-server/README.md
            ;;
        readme_doctests)
            # Delete the include, which leaves every README block unchecked
            # while every test still passes.
            note_touched "crates/a2a-protocol-client/src/lib.rs"
            sed -i 's|#\[doc = include_str!("../README.md")\]|// include removed by gate probe|' \
                crates/a2a-protocol-client/src/lib.rs
            ;;
        book_code)
            # Append an `ignore`d block: the exact move that would defeat the
            # book-tests crate, since a block nothing compiles cannot fail.
            # Injecting an *uncompilable* block instead would prove nothing —
            # `ignore` means the compiler never sees it, so the ratchet, not
            # the compiler, is what has to notice.
            note_touched "book/src/concepts/streaming.md"
            printf '\n```rust,ignore\nlet _: GateProbeNonexistentType = todo!();\n```\n' \
                >>book/src/concepts/streaming.md
            ;;
        book_links)
            # A link to a page that does not exist — what a page split or a
            # rename leaves behind, and what mdBook builds without a word.
            note_touched "book/src/introduction.md"
            printf '\n[Gate probe](./gate-probe-missing.md)\n' >>book/src/introduction.md
            ;;
        sitemap)
            # Add a page to the table of contents without regenerating the
            # sitemap — the exact drift this gate exists to catch. The sitemap
            # is generated from SUMMARY.md, so a new SUMMARY entry the committed
            # sitemap does not carry must make `--check` disagree. `>>` appends
            # to the last section, which is all the parser needs to emit a URL
            # the sitemap lacks.
            note_touched "book/src/SUMMARY.md"
            printf '\n- [Gate Probe](./reference/gate-probe.md)\n' >>book/src/SUMMARY.md
            ;;
        api_reference)
            # Rename a type on the page and leave the code alone — the exact
            # decay this gate exists for. A hand-written listing goes stale the
            # moment something is renamed, and it goes stale silently, in the
            # page a reader trusts precisely because they do not yet know the
            # API well enough to catch it. `sed` rather than a heredoc so this
            # arm stays a one-liner like its neighbours. One rename is also
            # one root export gone missing, so the same edit exercises the
            # reverse direction the gate gained on 2026-09-10 (see the marker).
            note_touched "book/src/reference/api-reference.md"
            sed -i 's/`TaskVersion`/`TaskRevision`/' \
                book/src/reference/api-reference.md
            ;;
        otel_coverage)
            # Delete one callback override from the exporter. This is the
            # defect verbatim: `on_persistence_error` and `on_push_delivery`
            # shipped wired to every call site and exported by nothing, because
            # a `Metrics` method the impl omits silently inherits the trait's
            # empty default. No compile error, and no failing test either — the
            # exporter's own tests run against a noop meter, which a no-op
            # override satisfies perfectly. `perl -0` rather than a heredoc so
            # this arm stays a one-liner like its neighbours.
            note_touched "$OTEL_RS"
            perl -0pi -e 's/\n    fn on_push_delivery\(.*?\n    \}\n/\n/s' "$OTEL_RS"
            ;;
        otel_wiring)
            # A binary that no longer starts `Telemetry`: the state
            # `examples/live-model` was in until 2026-10-24. It compiles, its
            # tests pass, and nothing it does reaches a collector.
            note_touched "examples/live-model/src/main.rs"
            sed -i 's/Telemetry::builder()/Telemetry::builder_removed()/' \
                examples/live-model/src/main.rs
            ;;
        fuzz_matrix)
            # Drop one target from fuzz.yml's matrix, leaving its harness and
            # its `[[bin]]` in place. This is the defect verbatim: the target
            # still exists, still builds, and is run by nothing — which is how
            # `trace_context` shipped on 2026-09-20. The build cannot catch it,
            # because nothing builds a target that is never scheduled.
            note_touched ".github/workflows/fuzz.yml"
            python3 - <<'PY'
import pathlib, sys
p = pathlib.Path(".github/workflows/fuzz.yml")
s = p.read_text()
old = "          - jwks_parse\n"
if s.count(old) != 1:
    sys.exit(f"expected exactly one jwks_parse matrix entry; found {s.count(old)}")
p.write_text(s.replace(old, ""))
PY
            ;;
        # The three citation registers share one defect, verbatim: a refactor
        # renames a test, everything still builds and passes, and the register
        # goes on citing it as evidence. Each register's own test is renamed.
        compliance_map)
            rename_test crates/a2a-protocol-types/src/signing.rs verify_rejects_tampered_card
            # And the defect the map's every-row-cites rule exists for: a row
            # whose only citation is deleted, which the map rendered as a
            # bare claim until 2026-10-23 and nothing noticed.
            note_touched docs/compliance/controls.toml
            python3 - <<'PY'
import pathlib, sys
p = pathlib.Path("docs/compliance/controls.toml")
s = p.read_text()
old = (
    'tests = [\n'
    '  "crates/a2a-protocol-types/src/agent_card/builders/tests.rs::a_constructed_card_round_trips_through_json",\n'
    ']\ngap = "The person interacts'
)
if s.count(old) != 1:
    sys.exit(f"expected exactly one AIA-50-1 citation block; found {s.count(old)}")
p.write_text(s.replace(old, 'gap = "The person interacts'))
PY
            ;;
        spec_ledger)
            rename_test crates/a2a-protocol-server/tests/event_processing_tests/streaming_mode.rs \
                a_message_only_stream_is_exactly_one_message ;;
        rfc_ledger)
            rename_test crates/a2a-protocol-server/src/auth/jwt.rs alg_none_is_rejected ;;
        tck_untested_map)
            rename_test crates/a2a-protocol-types/tests/tck_card_signing.rs \
                card_sign_002_signatures_are_not_part_of_the_signed_payload ;;
        gate_reachability)
            # The defect is the review's "Done when" verbatim: drop ci.yml's
            # `push` trigger, leaving `pull_request` only. Every gate in this
            # file then runs on proposed trees and never on main — the shape
            # dco.yml had until 2026-09-10. The marker names ci.yml so a
            # checker that crashed, or failed on some other workflow, does not
            # read as proven.
            note_touched ".github/workflows/ci.yml"
            python3 - <<'PY'
import pathlib, sys
p = pathlib.Path(".github/workflows/ci.yml")
s = p.read_text()
old = '  push:\n    branches: ["main"]\n  pull_request:'
if s.count(old) != 1:
    sys.exit(f"expected exactly one ci.yml push trigger; found {s.count(old)}")
p.write_text(s.replace(old, "  pull_request:"))
PY
            ;;
        gate_inventory)
            # A blocking `uses:` step nothing has registered — the exact hole
            # this gate exists for, and the state the binding's own cargo-deny
            # step was in until 2026-09-20. It has to be a `uses:` step and not
            # a `run:` one: a `run:` step becomes a gate, and the
            # unregistered-gate guard at the top of this script would refuse
            # before a single gate ran, which proves something about *that*
            # guard rather than about this one.
            note_touched ".github/workflows/ci.yml"
            python3 - <<'PY'
import pathlib
import sys

CI = pathlib.Path(".github/workflows/ci.yml")

# Anchored on the step this gate *is*, so the probe lands in the same job and
# the two move together if the job is ever renamed again.
ANCHOR = "      - name: Gate inventory is complete\n"
PROBE = (
    "      - name: Gate probe (unregistered action)\n"
    "        uses: some-vendor/some-audit-action"
    "@0000000000000000000000000000000000000000 # gate probe\n"
)

s = CI.read_text(encoding="utf-8")
if s.count(ANCHOR) != 1:
    sys.exit(
        f"gate_inventory injection: found {s.count(ANCHOR)} copies of the "
        "`Gate inventory is complete` step in ci.yml, expected exactly 1. "
        "Nothing was injected — the step was renamed or removed, and this "
        "injection needs re-anchoring on it."
    )
CI.write_text(s.replace(ANCHOR, PROBE + ANCHOR), encoding="utf-8")
PY
            ;;
        doctest)
            note_touched "$rest"
            {
                printf '\n/// ```\n/// panic!("gate probe: injected doctest failure");\n/// ```\n'
                printf 'pub fn gate_probe_doctest() {}\n'
            } >>"$rest"
            ;;
        pg_retry_unwrapped)
            # The claim release, run on the pool outside `pg_retry`: what a
            # statement added without the wrapper looks like.
            local cp=crates/a2a-protocol-server/src/store/claim/postgres.rs
            note_touched "$cp"
            python3 - "$cp" <<'PY' || return 1
import sys, pathlib
p = pathlib.Path(sys.argv[1]); s = p.read_text(encoding="utf-8")
old = """            crate::store::pg_retry::retry(|| {
                sqlx::query("DELETE FROM a2a_task_claims WHERE token = $1")
                    .bind(token)
                    .execute(&self.pool)
            })
            .await"""
new = """            sqlx::query("DELETE FROM a2a_task_claims WHERE token = $1")
                .bind(token)
                .execute(&self.pool)
                .await"""
if s.count(old) != 1:
    sys.exit("pg_retry_unwrapped: anchor not found in " + sys.argv[1])
p.write_text(s.replace(old, new), encoding="utf-8")
PY
            ;;
        postgres_suites_named)
            # The soak workflow stops naming the suite the runner's list
            # says it runs.
            local soak=.github/workflows/soak.yml
            note_touched "$soak"
            grep -q -- '--test soak_multi_replica' "$soak" \
                || { echo "postgres_suites_named: anchor not found in $soak" >&2; return 1; }
            sed -i 's/--test soak_multi_replica/--test soak_multi_replica_gate_probe/' "$soak"
            ;;
        timeout_nesting)
            # Reintroduce the push_delivery_timeout / HttpPushSender
            # contradiction in the form Addendum 8 found it: the sender's 98 s
            # schedule still runs inside the handler's 5 s bound, but the
            # deliverer stops comparing the two, so a truncated schedule is
            # once again reported as a slow webhook.
            local pd=crates/a2a-protocol-server/src/handler/event_processing/background/push_delivery/mod.rs
            note_touched "$pd"
            sed -i 's/\.is_some_and(|wanted| wanted > limits\.push_delivery_timeout)/.is_some()/' "$pd"
            grep -q 'max_delivery_duration()' "$pd" \
                || { echo "timeout_nesting: anchor not found in $pd" >&2; return 1; }
            ;;
        advisory_floors)
            # Put rustls back to the floor it shipped with in 0.13.0, which
            # admits 0.23.13 to 0.23.44 under RUSTSEC-2026-0285 — the defect
            # verbatim, as the adopter found it (N24).
            local client_toml=crates/a2a-protocol-client/Cargo.toml
            note_touched "$client_toml"
            sed -i 's/version = ">=0.23.46, <0.24"/version = ">=0.23, <0.24"/' "$client_toml"
            grep -q 'version = ">=0.23, <0.24"' "$client_toml" \
                || { echo "advisory_floors: rustls requirement not found in $client_toml" >&2; return 1; }
            ;;
        crypto_interop)
            # A push config the SDK sealed under a context other than the
            # stated one: the record names tenant `acme`, the value was
            # sealed for the default partition, as a store that stopped
            # binding the tenant would write it. The sealed bytes are left
            # as they are, so the value is still a valid AES-256-GCM seal;
            # only the stated layout no longer opens it.
            local fx=crates/a2a-protocol-server/tests/fixtures/crypto/rust_sealed.json
            note_touched "$fx"
            python3 - "$fx" <<'PY' || { echo "crypto_interop: no push config with the default partition in $fx" >&2; return 1; }
import json, sys
p = sys.argv[1]
fx = json.load(open(p, encoding="utf-8"))
push = [e for e in fx["push"] if e["partition"] == ""]
if not push:
    sys.exit(1)
push[0]["partition"] = "acme"
open(p, "w", encoding="utf-8").write(json.dumps(fx, indent=2, ensure_ascii=False) + "\n")
PY
            ;;
        lockfiles)
            # Put `itk/Cargo.lock` back the way it was found on 2026-09-24:
            # pinning a workspace crate at a version its manifest no longer
            # has.
            local lock=itk/Cargo.lock
            note_touched "$lock"
            python3 - "$lock" <<'PY' || { echo "lockfiles: a2a-protocol-types entry not found in $lock" >&2; return 1; }
import re, sys
p = sys.argv[1]
s = open(p).read()
t, n = re.subn(r'(name = "a2a-protocol-types"\nversion = )"[^"]+"', r'\1"0.11.0"', s, count=1)
if n != 1:
    sys.exit(1)
open(p, "w").write(t)
PY
            ;;
        inert_bounds)
            # A `max_*` bound one TaskStore honours and its five siblings do
            # not — the shape B21 promoted the sweep to a gate for. The field
            # goes on `TaskStoreConfig` and its only read into the in-memory
            # store, so signature A (a knob nothing reads) stays silent and
            # signature C is what has to object. Three insertions rather than
            # one so the library still compiles with the probe in it.
            #
            # Located by SHAPE, and deliberately not by a file path plus a
            # literal field line. This block used to anchor on
            # `    pub max_page_size: u32,` inside
            # `store/task_store/mod.rs`; `check_file_lengths.sh` split that
            # module and the struct moved to `config.rs`, so `inject_after`
            # refused — and a refusal is a non-zero exit under `set -Eeuo
            # pipefail`, which took the whole sweep down with it. Gate 20 of
            # 66 aborted the run and gates 21..66 went unproven, the same way
            # a pinned benchmark figure used to abort it at gate 5 (04308afc).
            #
            # So the anchors below name the *declarations* they need — the
            # `TaskStoreConfig` struct, its `Default` body, and a constructor
            # that already reads a bound off `config` — and search the whole
            # task-store module for whichever file currently holds each one. A
            # further split moves them without touching this script.
            #
            # Each edit still asserts that it matched, and says what it was
            # looking for when it did not, because the two ways this can rot
            # are opposite and need different fixes: a silent no-op reports
            # the gate UNPROVEN with nothing naming the cause, and more
            # matches than expected injects a defect larger than the one
            # claim the gate is being asked to catch.
            #
            # The whole module is registered as touched before anything is
            # written, so a partial injection (first edit applied, second
            # refusing) is still fully reverted.
            note_touched "crates/a2a-protocol-server/src/store/task_store"
            python3 - <<'PY'
import pathlib
import re
import sys

MODULE = pathlib.Path("crates/a2a-protocol-server/src/store/task_store")

# The struct the probe field goes on.
STRUCT = re.compile(r"^pub struct TaskStoreConfig[ \t]*\{[ \t]*\n", re.M)

# The `Self {` that opens its `Default` body. `Self` must start a line: the
# `-> Self {` of the `fn default()` signature above it is the same three
# characters, and matching that one would put a struct field inside a
# function body.
DEFAULT_BODY = re.compile(
    r"(impl\s+Default\s+for\s+TaskStoreConfig\b.*?\n(?P<indent>[ \t]*)Self[ \t]*\{[ \t]*\n)",
    re.S,
)

# A constructor that already reads a bound off a `TaskStoreConfig`. The
# in-memory store has two (`new` and `with_config`); both are the in-memory
# store, so injecting beside each is still "read by this one implementation
# and by none of its siblings", which is the shape signature C looks for.
READ_SITE = re.compile(
    r"^(?P<indent>[ \t]*)let capacity = config\.max_capacity\b[^\n]*\n", re.M
)

SOURCES = sorted(MODULE.rglob("*.rs"))
if not SOURCES:
    sys.exit(
        f"inert_bounds injection: no .rs sources under {MODULE}. The task-store "
        "module was moved or renamed; re-anchor this injection."
    )


def edit(pattern, repl, what, exactly_one=True):
    total = 0
    for path in SOURCES:
        text = path.read_text(encoding="utf-8")
        new_text, hits = pattern.subn(repl, text)
        if hits:
            path.write_text(new_text, encoding="utf-8")
            total += hits
    wanted = "exactly 1" if exactly_one else "at least 1"
    if total == 0 or (exactly_one and total != 1):
        sys.exit(
            f"inert_bounds injection: found {total} site(s) for {what} under "
            f"{MODULE}, expected {wanted}, so the probe bound was not injected "
            "as intended. Zero means the declaration was renamed, reshaped or "
            "moved out of this module; more than expected means a second "
            "declaration now shares its shape and the injected defect would be "
            "wider than the single partial bound this gate is asked to catch. "
            "Either way, read the module and re-anchor this injection rather "
            "than letting the gate report UNPROVEN against an empty edit."
        )
    return total


edit(
    STRUCT,
    "pub struct TaskStoreConfig {\n"
    "    /// Gate probe: a `max_*` bound only the in-memory store reads.\n"
    "    pub max_probe_rows: usize,\n",
    "the `TaskStoreConfig` declaration",
)
edit(
    DEFAULT_BODY,
    lambda m: m.group(1) + m.group("indent") + "    max_probe_rows: 0,\n",
    "the `Default for TaskStoreConfig` body",
)
edit(
    READ_SITE,
    lambda m: m.group(0) + m.group("indent") + "let _ = config.max_probe_rows;\n",
    "a `config.max_capacity` read to sit beside",
    exactly_one=False,
)
PY
            ;;
        release_ci_env)
            # The v0.16.0 defect verbatim: release.yml without ci.yml's
            # `CARGO_PROFILE_DEV_DEBUG: 0` (its first two runs ran out of disk).
            note_touched ".github/workflows/release.yml"
            sed -i '/^  CARGO_PROFILE_DEV_DEBUG: 0$/d' .github/workflows/release.yml
            ;;
        release_publish)
            # The registry state the old publish step mishandled: a yanked
            # version read as published. The yanked check accepts it again.
            note_touched "scripts/release_publish.py"
            python3 - <<'PY'
import pathlib, sys
p = pathlib.Path("scripts/release_publish.py")
s = p.read_text(encoding="utf-8")
old = '    if v.get("yanked") is not False:\n'
if s.count(old) != 1:
    sys.exit(f"release_publish: expected exactly one yanked check in {p}; found {s.count(old)}")
p.write_text(s.replace(old, '    if v.get("yanked") is None:\n'), encoding="utf-8")
PY
            ;;
        package_excludes)
            # Drop one `publish = false` member from ci.yml's exclude list.
            # This is the defect verbatim: `hello-agent`, `deploy-agent` and
            # `a2a-book-tests` each joined the workspace without joining the
            # list, and `cargo package --workspace` fails on the first one it
            # reaches — inside the *release* workflow, after the tag is pushed.
            note_touched ".github/workflows/ci.yml"
            sed -i 's/--exclude a2a-book-tests //' .github/workflows/ci.yml
            ;;
        benchmark_prose)
            # The defect is the historical one, restored verbatim: the
            # connection-reuse sentence as it shipped from v0.5.0 to v0.8.0,
            # while the tables beside it said 312.5 µs vs 189.0 µs.
            #
            # Injecting into the *prose* rather than the tables is deliberate.
            # Breaking a table would also break the sentence derived from it,
            # so the gate would go red without proving it can tell the two
            # apart — and prose drifting away from correct tables is the
            # failure that actually happened.
            note_touched "book/src/reference/benchmarks.md"
            python3 - <<'PY'
import pathlib
import re

# The sentence is matched by SHAPE, never by value, and that is the whole
# point of this block.
#
# It was twice pinned to the literal figure, and both times a `cargo bench`
# regeneration moved the page out from under it: 123.5 -> 122.5 (fixed in
# 80a9f401, by pinning the new value) and then 122.5 -> 143.8 -> 116.6, which
# broke it again. A needle carrying a number that something else regenerates
# is a needle with an expiry date, so this one carries none.
#
# The alternation comes from `derive_saving` in
# `benches/scripts/generate_book_page.sh`, which is what writes this sentence.
# It emits `{saved/1000:.1f} µs ({pct:.1f}%)` when the saving reaches a
# microsecond and `{saved:.0f} ns ({pct:.1f}%)` below that, so both units are
# reachable and both must match. (It emits a bare em dash when a measurement
# is missing; that case is meant to fail the assertion below, because a page
# generated without data has no claim here for the gate to catch drifting.)
PAGE = pathlib.Path("book/src/reference/benchmarks.md")
SENTENCE = re.compile(
    r"Connection reuse saves [0-9.]+ (?:µs|ns) \([0-9.]+%\) on loopback"
)

s = PAGE.read_text(encoding="utf-8")
s, hits = SENTENCE.subn("Connection reuse saves ~140µs (9%) on loopback", s)

# Exactly one match, or inject nothing and say which way it went wrong. Zero
# means the sentence no longer has this shape; two or more means a second
# sentence now shares it and replacing both would no longer be the one-claim
# defect this step is meant to prove. Either way the cause is a wording
# change, not a re-measurement, and a human should look at the generator.
assert hits == 1, (
    f"benchmark_prose injection matched {hits} sentences in "
    "book/src/reference/benchmarks.md, expected exactly 1. The "
    "connection-reuse sentence no longer reads 'Connection reuse saves "
    "<value> <µs|ns> (<pct>%) on loopback' — its wording changed, or the "
    "page was generated with no measurement behind it. See derive_saving in "
    "benches/scripts/generate_book_page.sh."
)
PAGE.write_text(s, encoding="utf-8")
PY
            ;;
        mutation_scope)
            # The defect is the historical one in its present home: until
            # R-035 (2026-12-03) the scope was a pathspec in mutants.yml, and
            # without `:(glob)` it silently stopped matching every file
            # directly under a crate's src/. The scope is now the source rule
            # of scripts/mutants/impact.py, so the same shape is restored
            # there: a rule that needs a subdirectory below src/.
            #
            # An injection that added a source file instead would prove nothing
            # — the fixed rule matches new files fine, and the bug was never
            # about which files exist. It was about which files the pattern can
            # reach, so the pattern is what has to be broken.
            note_touched "scripts/mutants/impact.py"
            python3 - <<'PY'
import pathlib, sys
p = pathlib.Path("scripts/mutants/impact.py")
s = p.read_text()
old = 'SRC = re.compile(r"^crates/([^/]+)/src/(.+)$")'
new = 'SRC = re.compile(r"^crates/([^/]+)/src/[^/]+/(.+)$")'
if s.count(old) != 1:
    sys.exit(f"expected exactly one mutation scope source rule; found {s.count(old)}")
p.write_text(s.replace(old, new))
PY
            ;;
        workflow_gates)
            # This gate is itself a prover, so the defect has to be a broken
            # *gate* rather than broken code — and the most faithful one is the
            # real defect it was written for: strip `set -o pipefail` from the
            # official-TCK conformance gate and the step's exit status reverts
            # to tee's, i.e. always 0.
            #
            # The marker is "UNPROVEN", so this passes only if the prover names
            # that step as unproven. A prover that crashed, found no gates, or
            # died on a missing dependency exits non-zero too, and every one of
            # those would otherwise read as success here.
            note_touched ".github/workflows/official-tck.yml"
            python3 - <<'PY'
import pathlib, sys
p = pathlib.Path(".github/workflows/official-tck.yml")
s = p.read_text()
# Anchored on the pairing, not on `set -o pipefail` alone: the suite-run steps
# in the same file carry that line too, and removing one of those would prove
# something else entirely.
old = '          set -o pipefail\n          python3 tck/scripts/check_conformance.py \\\n'
new = '          python3 tck/scripts/check_conformance.py \\\n'
if s.count(old) != 1:
    sys.exit(f"expected exactly one conformance-gate pipefail pairing; found {s.count(old)}")
p.write_text(s.replace(old, new))
PY
            ;;
        doc)
            note_touched "$TYPES_LIB"
            printf '\n/// Gate probe: [`NoSuchItemAnywhere`] is not a real path.\n#[allow(dead_code)]\npub fn gate_probe_doc() {}\n' >>"$TYPES_LIB" ;;
        example_surface)
            # Stop recording one method, without breaking any call.
            #
            # A failing call would prove only that the examples propagate
            # errors. What this gate adds is the *completeness* check: the
            # matrix must catch a method that quietly stopped being driven
            # while everything still returned success. Dropping the
            # `ListTasks` recording is exactly that shape — every call still
            # succeeds, and the run must still go red.
            #
            # Injected in the shared harness so both examples are affected,
            # which also demonstrates that the two jobs read the same scorer.
            note_touched "examples/harness/src/sweep.rs"
            python3 - <<'PY2'
p = "examples/harness/src/sweep.rs"
s = open(p).read()
needle = 'Ok(resp) => ok!(Method::ListTasks, format!("{} task(s)", resp.tasks.len())),'
if s.count(needle) != 1:
    raise SystemExit(
        f"gate probe: expected exactly one anchor in {p}; found {s.count(needle)}"
    )
s = s.replace(needle, "Ok(resp) => { let _ = resp; }")
open(p, "w").write(s)
PY2
            ;;
        go_interop)
            # Stop sending the push token under a2a-go's spelling. Every call
            # still succeeds and this repository's own receiver still finds
            # the token under the X- name; only a webhook written the way
            # a2a-go reads tokens sees none. That is the defect only a real Go
            # peer catches (audit S7), so the marker is the Go client's check
            # name — a build error or a dead peer fails with other words.
            note_touched "crates/a2a-protocol-server/src/push/webhook.rs"
            python3 - <<'PY3'
p = "crates/a2a-protocol-server/src/push/webhook.rs"
s = open(p).read()
needle = 'pub const NOTIFICATION_TOKEN_HEADER_UNPREFIXED: &str = "a2a-notification-token";'
if s.count(needle) != 1:
    raise SystemExit(
        f"gate probe: expected exactly one anchor in {p}; found {s.count(needle)}"
    )
open(p, "w").write(s.replace(
    needle,
    'pub const NOTIFICATION_TOKEN_HEADER_UNPREFIXED: &str = "x-gate-probe-token";',
))
PY3
            ;;
        resilient_scaling)
            # Replica B keeps its own counter instead of the shared one: both
            # limiters admit their full allowance, so the shared check sees 10
            # admitted where it requires 5, and says "should admit 5". A build
            # error or a missing database exits non-zero with other words.
            note_touched "examples/resilient-agent/src/scaling.rs"
            python3 - <<'PY3'
p = "examples/resilient-agent/src/scaling.rs"
s = open(p).read()
needle = "            limiter = limiter.with_shared_counter(counter);\n"
if s.count(needle) != 1:
    raise SystemExit(
        f"gate probe: expected exactly one anchor in {p}; found {s.count(needle)}"
    )
# `limiter` stays assigned, or `-D warnings` fails the build on an
# unused `mut` before the check can run and the probe proves nothing.
open(p, "w").write(s.replace(needle, "            limiter = { let _ = counter; limiter };\n"))
PY3
            ;;
        swarm_cancel)
            # Children are never sent CancelTask: the supervisor's root goes
            # canceled while every worker under it keeps executing, which is
            # exactly what A2A does with no cascade written by hand.
            note_touched "examples/swarm/src/supervisor.rs"
            python3 - <<'PY3'
p = "examples/swarm/src/supervisor.rs"
s = open(p).read()
needle = "                if let (true, Some(id)) = (propagate, &child) {\n"
if s.count(needle) != 1:
    raise SystemExit(
        f"gate probe: expected exactly one anchor in {p}; found {s.count(needle)}"
    )
open(p, "w").write(s.replace(needle, "                if let (true, Some(id)) = (propagate && child.is_none(), &child) {\n"))
PY3
            ;;
        example_hardening)
            # Remove the tenant resolver, which is the exact regression Act 5's
            # isolation check was written for: with no resolver the handler
            # trusts the client's `params.tenant` verbatim, so any caller reads
            # or writes any partition by naming it.
            #
            # This is a defect that leaves every call succeeding — the demo's
            # first four acts stay green, every request returns 200, and only
            # the isolation check notices. The marker is "partitions leak", the
            # message that check emits when one tenant can see another's task;
            # a build error, a bind failure or a hung run all exit non-zero too,
            # and every one of those would otherwise read as proof.
            note_touched "examples/incident-response/src/hardening/tenancy.rs"
            python3 - <<'PY3'
p = "examples/incident-response/src/hardening/tenancy.rs"
s = open(p).read()
needle = "        .with_tenant_resolver(HeaderTenantResolver::default())\n"
if s.count(needle) != 1:
    raise SystemExit(
        f"gate probe: expected exactly one anchor in {p}; found {s.count(needle)}"
    )
# `HeaderTenantResolver` becomes unused, and the example is built with
# warnings allowed here, so the import can stay.
s = s.replace(needle, "        // gate probe: tenant resolver removed\n")
s = s.replace(
    "use a2a_protocol_server::tenant_resolver::HeaderTenantResolver;\n",
    "#[allow(unused_imports)]\nuse a2a_protocol_server::tenant_resolver::HeaderTenantResolver;\n",
)
open(p, "w").write(s)
PY3
            ;;
        dogfood)
            # Inject claim-table drift rather than a failing assertion.
            #
            # A test failure would prove only that `if failed > 0` still
            # exits 1, which was never the broken part. What *was* broken is
            # that the "SDK FEATURES EXERCISED" summary was a hardcoded list
            # printed as `[x]` with no link to the results — it stayed green
            # through fifteen failing tests. The drift check is the guard that
            # replaced it, so the drift check is what has to be proven.
            #
            # Naming a test that does not exist is the cheapest defect that
            # reaches it: it compiles, every test still passes, and the run
            # must still exit non-zero because the table now describes
            # something the suite does not contain.
            note_touched "examples/agent-team/src/features.rs"
            python3 - <<'PY'
p = "examples/agent-team/src/features.rs"
s = open(p).read()
needle = 'c("CancellationToken checking", &["cancel-task"]),'
if s.count(needle) != 1:
    raise SystemExit(
        f"gate probe: expected exactly one anchor in {p}; found {s.count(needle)}"
    )
s = s.replace(
    needle,
    'c("CancellationToken checking", &["cancel-task", "gate-probe-no-such-test"]),',
)
open(p, "w").write(s)
PY
            ;;
        package)
            # `cargo package` refuses outright on a dirty working tree:
            #
            #   error: 1 files in the working directory contain changes that
            #   were not yet committed into git
            #
            # So no in-place injection can reach it. Any edit produces that
            # same generic error, which proves nothing about packaging — it
            # was reported INCONCLUSIVE for exactly this reason before this
            # comment existed.
            #
            # The defect therefore has to be committed, and it must not be
            # committed here. A `--shared` clone gets an isolated tree with
            # its own history, running the gate's command verbatim; only the
            # directory differs. CARGO_TARGET_DIR is inherited so the clone
            # reuses the main build cache instead of compiling the world.
            PACKAGE_CLONE=$(mktemp -d "${TMPDIR:-/tmp}/a2a-pkgprobe.XXXXXX")
            git clone -q --shared "$REPO_ROOT" "$PACKAGE_CLONE/repo"
            # A `readme` pointing at a file that is not in the package. Only
            # the packaging gate reads the manifest's file references, so a
            # compile error here would prove nothing about what
            # `cargo package` adds over `cargo build`.
            python3 - "$PACKAGE_CLONE/repo/crates/a2a-protocol-types/Cargo.toml" <<'PY'
import re, sys, pathlib
p = pathlib.Path(sys.argv[1])
s = p.read_text()
# Repoint the existing key. Two earlier spellings were wrong in instructive
# ways: appending to the end of the file puts a bare key in whatever table
# happens to be last, and inserting one under [package] collides with the
# `readme` already declared there — cargo then reports a TOML duplicate-key
# error, not a missing file, and the gate fails for the wrong reason.
s, n = re.subn(r'(?m)^readme(\s*)=.*$', 'readme = "NO_SUCH_README.md"', s, count=1)
if n != 1:
    sys.exit("expected exactly one `readme` key in the manifest; found %d" % n)
p.write_text(s)
PY
            git -C "$PACKAGE_CLONE/repo" -c user.name=probe -c user.email=probe@invalid \
                commit -q -am "probe: dangling readme reference"
            INJECT_WORKDIR="$PACKAGE_CLONE/repo" ;;
        # Break folding itself, not the checker: this gate exists to notice a
        # parser regression, so the defect has to be one. Widening the fold
        # separator to two spaces is invisible to every other gate and turns
        # every folded case in the comparison red.
        block_scalars)
            note_touched "$rest"
            python3 - "$rest" <<'PY'
import re, sys, pathlib
p = pathlib.Path(sys.argv[1])
s = p.read_text()
s, n = re.subn(r'out = out " " L', 'out = out "  " L', s, count=1)
if n != 1:
    sys.exit("expected exactly one fold-space assignment; found %d" % n)
p.write_text(s)
PY
            ;;
        postgres_ignored)
            # This gate runs only `#[ignore]`d tests in one file, so the
            # defect has to be an ignored test in that file. A failure
            # anywhere else would never be selected.
            note_touched "crates/a2a-protocol-server/tests/postgres_store_tests.rs"
            {
                printf '\n#[tokio::test]\n#[ignore = "gate probe"]\n'
                printf 'async fn gate_probe_must_fail() {\n'
                printf '    panic!("gate probe: injected failure in the ignored postgres suite");\n'
                printf '}\n'
            } >>crates/a2a-protocol-server/tests/postgres_store_tests.rs ;;
        # Both of these gates select tests by file *and* by `--ignored`, so the
        # probe has to be an ignored test in one of the files they name. The
        # always-compiled probe every other test gate uses would be filtered
        # out before it ran, and the gate would go green with the defect in
        # place — proving nothing, in the script whose whole purpose is
        # noticing that.
        ignored_suite)
            local file=${rest%%:*}
            local where=${rest#*:}
            inject_ignored_test "$file" "$where" ;;
        spiffe_ignored)
            inject_ignored_test "$rest" "the SPIFFE suite" ;;
        clippy)
            local file=${rest%%:*}
            local feature=${rest#*:}
            inject_clippy_lint "$file" "$feature" "$(printf '%s' "$feature" | tr -c 'a-z0-9' '_')" ;;
        clippy_always)
            inject_clippy_lint_always "$rest" "always" ;;
        test)
            local file=${rest%%:*}
            local feature=${rest#*:}
            inject_failing_test "$file" "$feature" ;;
        test_always)
            inject_failing_test_always "$rest" "always" ;;
        "test")
            : ;;
        *)
            printf 'no injection implemented for spec %s\n' "$spec" >&2
            return 2 ;;
    esac
}

# What a gate needs in place before its baseline run, so that the baseline and
# the injected run start from the same state.
#
# Only the promtool install step has any: it skips the download when the tool
# is already in `$RUNNER_TEMP/a2a-obs-bin` at the pinned version. A developer's
# machine usually has it there, so the baseline would pass without reading the
# pin, which would let a pin that is wrong in HEAD pass as "green before the
# injection". An empty directory of its own makes the baseline download and
# verify the real tarball, as a fresh CI runner does.
prepare_baseline() {
    case "${1%%:*}" in
        promtool_pin)
            GATE_RUNNER_TEMP=$(mktemp -d "${TMPDIR:-/tmp}/a2a-promprobe.XXXXXX") ;;
        # The legs' reports the gate reads, complete and passing for this
        # commit, in a RUNNER_TEMP of its own: the baseline reads them, the
        # injection makes one of them another commit's.
        leg_reports)
            GATE_RUNNER_TEMP=$(mktemp -d "${TMPDIR:-/tmp}/a2a-legprobe.XXXXXX")
            python3 "$REPO_ROOT/scripts/ci/check_leg_reports.py" \
                --healthy-fixture "$GATE_RUNNER_TEMP/a2a-legs" ;;
    esac
}

# ── Drift guard ──────────────────────────────────────────────────────────────

# The full set of completeness guards, not just the SKIP_STEPS one.
#
# This script called `require_known_skips` alone. The assertion that every job
# in ci.yml appears in GATE_JOBS or NON_GATE_JOBS lived only in
# scripts/preflight.sh, which runs in no workflow, so a job added to ci.yml was
# covered by nothing while this script went on reporting "N of N proven" — a
# total over a job set nobody had confirmed was the whole set. That is this
# script's own defect class, one level up: a count that cannot come out wrong.
#
# All four now live in scripts/lib/ci_gate_audit.sh and run here, in
# scripts/preflight.sh, and in scripts/check_gate_inventory.sh, which ci.yml
# runs — the last of those being the only one of the three that CI executes.
require_known_jobs
require_nonempty_gate_jobs
require_known_skips
# Silenced: its success line is a count for the gate's own output, and this
# script prints its own inventory below. A failure still goes to stderr.
require_registered_actions >/dev/null
mapfile -t ALL_GATES < <(gates_for_jobs "$GATE_JOBS")

if [ "${#ALL_GATES[@]}" -eq 0 ]; then
    printf 'prove_gates_fail: parsed no gates from %s — the parser is broken.\n' "$CI_YML" >&2
    exit 2
fi

unregistered=()
for entry in "${ALL_GATES[@]}"; do
    cmd=${entry#*$'\t'}
    spec=$(injection_for "$cmd" "${entry%%$'\t'*}")
    if [ -z "$spec" ]; then
        unregistered+=("$cmd")
    fi
done

if [ "${#unregistered[@]}" -gt 0 ]; then
    printf '\nprove_gates_fail: %d CI gate(s) have no registered defect injection:\n\n' \
        "${#unregistered[@]}" >&2
    printf '    %s\n' "${unregistered[@]}" >&2
    cat >&2 <<'EOF'

Every gate must have something that proves it can fail. A gate nobody has
tried to break is a gate nobody knows works. Add an injection to
`injection_for` above, or explain in this script why the gate is exempt.
EOF
    exit 2
fi

if [ "$LIST_ONLY" -eq 1 ]; then
    printf 'Gate / injection pairing (%d gates):\n\n' "${#ALL_GATES[@]}"
    for entry in "${ALL_GATES[@]}"; do
        cmd=${entry#*$'\t'}
        printf '  %-12s %s\n' "[$(injection_for "$cmd" "${entry%%$'\t'*}" | cut -d: -f1)]" "${entry%%$'\t'*}${cmd}"
    done
    exit 0
fi

# ── Environment parity with CI ───────────────────────────────────────────────
#
# Read from ci.yml's top-level `env:` block rather than restated here, for the
# reason scripts/preflight.sh gives: matching the commands but not the
# environment is not parity. This script learned that the hard way — it set
# RUSTFLAGS and CARGO_PROFILE_DEV_DEBUG by hand and missed
# `RUSTDOCFLAGS: -D warnings`, so `cargo doc` came back UNPROVEN against a
# broken intra-doc link that CI does reject. The gate was fine; the harness
# was not.
apply_ci_env() {
    local line key value
    while IFS= read -r line; do
        key=${line%%=*}
        value=${line#*=}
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
}

apply_ci_env

# Incremental state off, which is also what CI runs with: ci.yml's `env:`
# does not set it, but the two actions every job uses both export
# `CARGO_INCREMENTAL=0` (dtolnay/rust-toolchain's action.yml, when unset, and
# Swatinem/rust-cache's restore step, checked at the pinned SHAs on
# 2026-09-24). This comment said CI did not set it either way until then. It
# matters here for disk. This sweep compiles the workspace under a dozen distinct
# feature permutations, and each keeps its own incremental artifacts:
# `target/debug/incremental` reached 13 GB partway through a run and filled
# the device, after which gates failed on ENOSPC instead of on their injected
# defect. Those failures are caught as INCONCLUSIVE now, but a sweep that
# cannot finish is not much better than one that lies.
export CARGO_INCREMENTAL="${CARGO_INCREMENTAL:-0}"

# So the `package` gate's isolated clone reuses this tree's build cache
# instead of compiling every dependency from scratch.
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$REPO_ROOT/target}"

for required in RUSTFLAGS RUSTDOCFLAGS; do
    if [ -z "${!required-}" ]; then
        printf 'prove_gates_fail: %s is unset — ci.yml no longer exports it, or the\n' \
            "$required" >&2
        printf 'env parser above stopped matching. Gates would run under a laxer\n' >&2
        printf 'environment than CI, so their verdicts would not transfer.\n' >&2
        exit 2
    fi
done

# ── Run ──────────────────────────────────────────────────────────────────────

PROVEN=0
UNPROVEN=0
SKIPPED=0
RESULTS=()

run_quiet() {
    local cmd="$1" log="$2" status=0
    # `|| status=$?`, not `if ...; then return 0; fi; return $?`. After an
    # `if` whose branch is not taken, bash sets `$?` to 0, so that spelling
    # reports every failing gate as exit 0 — which is precisely the
    # status-swallowing defect this script exists to catch, in the script
    # that catches it. It was written that way first, and every gate came
    # back UNPROVEN until this line changed.
    (cd "${INJECT_WORKDIR:-$REPO_ROOT}" \
        && { [ -z "$GATE_RUNNER_TEMP" ] || export RUNNER_TEMP="$GATE_RUNNER_TEMP"; } \
        && eval "$cmd") >"$log" 2>&1 || status=$?
    return "$status"
}

idx=0
for entry in "${ALL_GATES[@]}"; do
    idx=$((idx + 1))
    gate_env=${entry%%$'\t'*}
    cmd=${entry#*$'\t'}
    # The gate as CI runs it: env prefix plus command.
    full="${gate_env}${cmd}"
    if ! printf '%s' "$cmd" | grep -Eq -- "$ONLY"; then
        SKIPPED=$((SKIPPED + 1))
        continue
    fi
    spec=$(injection_for "$cmd" "${entry%%$'\t'*}")
    printf '\n\033[1m[%d/%d] %s\033[0m\n' "$idx" "${#ALL_GATES[@]}" "$full"
    printf '        injection: %s\n' "$spec"

    revert_all
    prepare_baseline "$spec"

    # Baseline: the gate must pass with nothing injected.
    #
    # Without this the script cannot tell "went red because of the defect"
    # from "was already red", and the header's promise to "put it back and
    # confirm it goes green again" was never kept in code. That gap is not
    # theoretical: on 2026-08-11 CI's `doc` gate had been failing for hours on
    # a broken intra-doc link, the injected link added one more error to the
    # same log, the marker matched, and the gate was reported PROVEN. A gate
    # that can never pass is not proven able to fail — it is just failing.
    #
    # Run first rather than after the injection: a broken gate is reported
    # without paying for an injected run that could not mean anything.
    log="$LOG_DIR/gate-$idx-baseline.log"
    start=$SECONDS
    # `|| baseline_status=$?`, for the reason `run_quiet` documents above: after
    # an `if !` whose branch *is* taken, bash has already consumed the status
    # and `$?` reads 0. Written that way first, and the PRE-BROKEN verdict duly
    # reported "gate exited 0 with nothing injected" — a status-swallowing bug
    # inside the check for status-swallowing bugs.
    baseline_status=0
    run_quiet "$full" "$log" || baseline_status=$?
    if [ "$baseline_status" -ne 0 ]; then
        elapsed=$((SECONDS - start))
        printf '  \033[31mPRE-BROKEN\033[0m  gate exited %s with nothing injected — it is\n' \
            "$baseline_status"
        printf '                already failing, so no injection can prove anything\n'
        printf '                about it (%ss)\n' "$elapsed"
        printf '                log: %s\n' "$log"
        UNPROVEN=$((UNPROVEN + 1))
        RESULTS+=("PRE-BROKEN|$baseline_status|${elapsed}s|$full")
        continue
    fi
    baseline_elapsed=$((SECONDS - start))

    apply_injection "$spec"

    log="$LOG_DIR/gate-$idx-broken.log"
    start=$SECONDS
    if run_quiet "$full" "$log"; then
        broken_status=0
    else
        broken_status=$?
    fi
    elapsed=$((SECONDS - start))
    revert_all

    if [ "$broken_status" -ne 0 ]; then
        # A non-zero exit is necessary and not sufficient. A gate that dies
        # because the disk filled, a lock timed out, or a dependency failed
        # to resolve also exits non-zero, and counting that as proof is the
        # same error this script exists to find — one level up. The first
        # full run of this script did exactly that: the target directory
        # filled during the sweep, nine `cargo test` gates failed in 0s on
        # ENOSPC, and every one was reported PROVEN.
        #
        # So the log has to show the gate reacting to *this* defect.
        marker=$(expected_marker "$spec")
        if marker_found "$marker" "$log"; then
            printf '  \033[32mPROVEN\033[0m  gate exited %s citing the injected defect (%ss)\n' \
                "$broken_status" "$elapsed"
            PROVEN=$((PROVEN + 1))
            RESULTS+=("PROVEN|$broken_status|${elapsed}s|$full")
        else
            printf '  \033[31mINCONCLUSIVE\033[0m  gate exited %s but its output never mentions\n' \
                "$broken_status"
            printf '                the injected defect (%s) — it failed for some other\n' "$marker"
            printf '                reason, which proves nothing (%ss)\n' "$elapsed"
            printf '                log: %s\n' "$log"
            UNPROVEN=$((UNPROVEN + 1))
            RESULTS+=("INCONCLUSIVE|$broken_status|${elapsed}s|$full")
        fi
    else
        printf '  \033[31mUNPROVEN\033[0m  gate exited 0 WITH the defect present (%ss)\n' "$elapsed"
        printf '            log: %s\n' "$log"
        UNPROVEN=$((UNPROVEN + 1))
        RESULTS+=("UNPROVEN|0|${elapsed}s|$full")
    fi
done

printf '\n\033[1m── prove_gates_fail summary ──\033[0m\n'
for row in "${RESULTS[@]-}"; do
    [ -n "$row" ] || continue
    verdict=${row%%|*}
    code=${row#*|}; code=${code%%|*}
    timing=${row#*|*|}; timing=${timing%%|*}
    cmd=${row#*|*|*|}
    if [ "$verdict" = PROVEN ]; then
        printf '  \033[32m%-12s\033[0m exit %-3s %6s  %s\n' "$verdict" "$code" "$timing" "$cmd"
    else
        printf '  \033[31m%-12s\033[0m exit %-3s %6s  %s\n' "$verdict" "$code" "$timing" "$cmd"
    fi
done
printf '\n  %d proven, %d unproven, %d not selected (of %d gates)\n' \
    "$PROVEN" "$UNPROVEN" "$SKIPPED" "${#ALL_GATES[@]}"

# The tree must be exactly as it was found. A script that injects defects and
# leaves one behind is worse than no script: the next commit carries it.
revert_all
if [ -n "$(git status --porcelain)" ]; then
    printf '\nprove_gates_fail: the tree is dirty after the run — an injection was\n' >&2
    printf 'not reverted. Inspect and restore before committing:\n\n' >&2
    git status --short >&2
    exit 2
fi

[ "$UNPROVEN" -eq 0 ] || exit 1
