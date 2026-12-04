<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# E14: the changes PR 241's mutation plan does not examine, one by one (X4-35)

The hosted plan at `a53932a8` (run 47323996145, job "Mutants incremental (plan)") failed closed: 39 changes
that no mutant re-examines. `scripts/mutants/manifest.py impact`, run locally on a clean checkout of that commit
against base `f3d2c420`, lists the same 39 paths and reasons. The only override the planner takes is the
maintainer's `scope_authorize` digest. It covers all of a plan's unexamined changes at once and binds one head,
base and diff, so it is the maintainer's to give or withhold. This file is the evidence for that decision, change
by change. It records nothing as decided. It is evidence as of `a53932a8`; a later head's plan prints its own
list, and a path missing from the tables below needs its own row.

What each class's evidence is, and where it was run:

| Class | Changes | Why no mutant applies | Independent evidence |
|---|---|---|---|
| A. The mutation gate itself | 13 | A mutant of the code under test cannot examine the tool that grades it | Each script's self-test and `scripts/mutants/test_scope.py` in CI `static-checks`; `prove_workflow_gates_fail.py` probes for `mutants.yml`'s deciding steps |
| B. The `mutation` test profile | 1 | It chooses which tests grade every mutant | `required_coverage.py` `EXCLUDED` accounts for each excluded test, checked by `check_backlog.py` |
| C. Manifest metadata | 12 | Names, inherited fields and workspace membership; no code | `cargo package` of the net crate; the net crate is in the plan's crate set, so its source is mutated |
| D. Dependencies | 6 | Two removed; four version floors that no source names | `cargo-deny` advisories; `Cargo.lock` resolves above each floor |
| E. Licence files | 2 | Not code | `check_package_excludes.py`; byte-identical to the root's |
| F. Test files deleted | 3 | Tests are not mutated; their tests moved with their code | Every deleted test has a successor, listed below |
| G. Integration tests changed | 2 | Tests are not mutated | They run in both nextest legs |

## The 39 changes

**A. The mutation gate itself (13).** `.github/workflows/mutants.yml`, `scripts/check_mutation_scope.sh`,
`scripts/install_cargo_mutants.sh`, and `scripts/mutants/` `allowance.py`, `impact.py`, `incremental.py`,
`local.py`, `manifest.py`, `resume.py`, `supervise.py`, `sweep.py`, `sweep_selftest.py`, `test_scope.py`.

**B. `.config/nextest.toml` (1).** Adds `[profile.mutation]` (the one copy of the filter, FND-08), JUnit output
and `[profile.obligation]`.

**C. Manifest metadata (12).**
- Root `Cargo.toml` `[workspace] members` adds `crates/a2a-protocol-net`.
- Root `Cargo.toml` `[profile.release] strip` is a misattribution: the lines changed there are the comment above
  `[profile.mutants]`, which the planner credits to the key before it. Nothing in `[profile.release]` changed.
- `crates/a2a-protocol-net/Cargo.toml` is new. Its root table, `[package]` and `[features]` are one entry each,
  and its `[package]` keys `authors`, `edition`, `homepage`, `license`, `name`, `repository` and `rust-version`
  are one entry each, six of those seven inherited from the workspace.

**D. Dependencies (6).**
- `a2a-protocol-client` drops `pin-project-lite` and `webpki-roots`. The code that used them moved to
  `a2a-protocol-net`, which depends on both (`Cargo.lock`).
- `a2a-protocol-net` floors `bytes` (RUSTSEC-2026-0007), `h2` (RUSTSEC-2026-0258) and `rustls-webpki`
  (RUSTSEC-2026-0382); `a2a-protocol-types` floors `bytes`. No source names them: each constrains a version
  another dependency compiles in. Locked at `a53932a8`: `bytes` 1.12.2 (floor 1.11.1), `h2` 0.4.20 (0.4.16),
  `rustls-webpki` 0.103.17 (0.103.16).

**E. `crates/a2a-protocol-net/LICENSE` and `NOTICE` (2).**

**F. Test files deleted (3).** Successors found by test-function name in the tree at `a53932a8`:
- `crates/a2a-protocol-server/src/net/roots/tests.rs`: all 11 functions are in `a2a-protocol-net`.
- `crates/a2a-protocol-server/src/net/proxy/rules_tests.rs`: 8 of 9 are in `a2a-protocol-net`;
  `a_proxy_chosen_in_code_still_carries_loopback` is in the server's `net/proxy/tests.rs`, with the server's
  `matcher`, which it tests.
- `crates/a2a-protocol-client/src/proxy_conn_tests.rs`: 3 of 4 are in `a2a-protocol-net`;
  `an_unsupported_proxy_is_warned_about_once` became
  `connector/tests.rs::an_unsupported_proxy_is_named_on_the_first_connection_and_only_then`, on the same
  once-only flag (`Connector::said_unsupported`).

**G. Integration tests changed (2).** `crates/a2a-protocol-client/tests/delegation_journal/main.rs` and
`crates/a2a-protocol-server/tests/handler_tests/send_message.rs`.

## What this does not show

- That the 13 gate scripts are free of bugs a mutant would find. Their self-tests are written failure cases, not
  mutation-adequate suites.
- That metadata in C has no effect on behaviour through a build script or `cfg`. The net crate has no build
  script, and its source reads no `CARGO_PKG_*` variable; nothing else was checked.
