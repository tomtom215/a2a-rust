<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# FND: the engineering and document system

Read [`../README.md`](../README.md) §6 first. These packages change no library behaviour. They remove the
couplings and the overlapping sources of truth that make every other package slower. Evidence: E07 §A4,
E06 §5 and §9.

Rule for the whole workstream: **a simplification removes a copy or a coupling, never a check.** Each package
that touches a gate re-proves it with `scripts/prove_gates_fail.sh` or `scripts/prove_workflow_gates_fail.py`.

---

## FND-01: A `CLAUDE.md` that states the session rules

- **Goal.** A fresh session learns the binding rules from one short file at the repository root instead of
  from `docs/handoff.md`.
- **Evidence.** E07 §A1.1 item 4 (the harness asks for trailers `CONTRIBUTING.md` forbids; the rule is
  recorded only inside the handoff); E07 §A3.
- **Gates.** DEC-04. **Depends.** none. **Release.** not user-visible.
- **Do.**
  1. Write `CLAUDE.md` at the root, at most 80 lines: the commit identity and trailer rule exactly as the
     maintainer decides it; the three commands to run before every commit (E07 §A2 "Step 1"); "add the
     `mutation-test` label when opening a pull request"; "do not create a pull request unless asked";
     pointers to `docs/program/README.md` §6, `CONTRIBUTING.md` and `docs/handoff.md`.
  2. State no count and no version in it (ROADMAP *Antipatterns* 2 and 3).
- **Touch.** `CLAUDE.md` (new); `docs/README.md` ("Start here").
- **Accept.** `wc -l CLAUDE.md` is at most 80; `python3 scripts/check_doc_versions.py` exits 0; the file
  names no number that a script could derive.
- **Out of scope.** Restating `CONTRIBUTING.md`.

## FND-02: Cite the changelog by heading, not by line

- **Goal.** Adding an entry under `[Unreleased]` no longer fails `scripts/check_spec_ledger.py`.
- **Evidence.** ROADMAP *Release engineering* item 2; E07 §A1.3 item 19 (`docs/compliance/spec-ledger.json`
  cites a `CHANGELOG.md` line that every new entry moves); E07 §A4.3 S2.
- **Gates.** none. **Depends.** none. **Release.** `[0.16.x]`, internal.
- **Read first.** `scripts/check_spec_ledger.py` (how a citation is parsed and how `--fix-lines` locates a
  target).
- **Do.**
  1. Reproduce: add a blank line under `## [Unreleased]`, run `python3 scripts/check_spec_ledger.py`, keep
     the failing output, revert.
  2. Let a citation of a Markdown file name a heading or a quoted fragment with no line; resolve it at
     check time; fail when the fragment is absent or occurs more than once.
  3. Convert the changelog citation. Regenerate `docs/compliance/spec-ledger.md` with `--write`.
- **Touch.** `scripts/check_spec_ledger.py`, `docs/compliance/spec-ledger.json`,
  `docs/compliance/spec-ledger.md`.
- **Accept.** With a line added under `[Unreleased]`, `python3 scripts/check_spec_ledger.py` exits 0. The
  script's self-test refuses a fragment that is missing and one that is ambiguous. The entry count the
  script prints is unchanged from before the change.
- **Out of scope.** The other 3,750 citations (FND-07).
- **Done (2026-11-26).** A Markdown file may be cited `path "fragment"` with no line
  (`scripts/lib/spec_ledger/citations.py`); the fragment must be on exactly one line when the check runs.
  The changelog citation is `CHANGELOG.md "## [0.5.0] - 2026-04-02"`. Accept: with a line added under
  `[Unreleased]` the checker exits 0 (before: "line 13432 does not contain ... (it is on 13433)"); the
  self-test's seven new cases include an absent fragment and one on two lines (30 of 30; 28 of 30 with
  the uniqueness rule broken); the entry and status counts are unchanged (510; 32, 19, 4, 455).

## FND-03: Correct the claims that are stale at HEAD

- **Goal.** No session plans from a row that the code has already closed, or from two documents that
  disagree.
- **Evidence.** E06 §5 (C-01 to C-22), E03 §7 (D1 to D10), E06 §1 ("stale claims that would mislead a
  plan").
- **Gates.** none. **Depends.** none. **Release.** `[0.16.x]`, documentation.
- **Do.** For each row of the two tables, open both sides, confirm which is true at HEAD, and correct the
  loser. The rows that change a status rather than a sentence:
  1. C-01: `docs/readiness-bar.md` says F1 is measured in one section and not in another and in its
     `measured-limits` block. State what was measured (ROADMAP *Release engineering* item 12).
  2. C-04, C-05, C-06: mark `NEW-g-docs-2`, `NEW-h-s0-7` and `NEW-g-docs-4` fixed in
     `docs/audits/0.16.0-release/findings.json` with the code anchor, and drop them from `ROADMAP.md`.
  3. C-11, C-12, C-13 and E03 D2, D3: `docs/swarm-orchestration.md` (the "What is measured today" table and
     the G1 heading predate G1-A, G2 and G5; the SQLite journal exists) and
     `docs/swarm-scale-findings.md` Finding 8 (the test is now `the_single_writer_refusal_crosses_replicas`
     in `crates/a2a-protocol-server/tests/multi_replica.rs`).
  4. E03 D4, D5, D8, D9: ADR 0050 (a server does send load now), ADR 0029 (the `mdns-sd` pin), ADR 0020
     (G5 is built), ADR 0030 (its status line; both SQL journals exist). Amend with a dated line; do not
     rewrite a decision.
  5. C-15 and C-14: `docs/handoff.md` *Now* (the pull requests it waits on are merged) and its two lines on
     the benchmark pin.
  6. C-08, C-09, C-10, C-17, C-19, C-20, C-22: each a stale sentence; correct or date it.
  7. `CONTRIBUTING.md`: `deny.toml` no longer bans `openssl-sys` nor allows `Unicode-DFS-2016` (E07, summary
     "Stale rule text"); the mutation filter it prints is stale (FND-08 removes the copy).
- **Touch.** The files named above.
- **Accept.** `python3 scripts/check_spec_ledger.py`, `python3 scripts/check_rfc_ledger.py`,
  `python3 scripts/release_evidence.py --self-test` and `mdbook build book` exit 0. The pull-request
  description lists every row of E06 §5 and E03 §7 with one of: corrected (which side), already true, or
  left with the reason.
- **Out of scope.** The 41 unmarked rows of `docs/adopter-audit-2026-09-22.md` (FND-05). Restructuring any
  document (FND-05, FND-10).
- **Done (2026-11-26).** Every row of E06 §5 and E03 §7 has a disposition, listed in the pull request that
  landed it, and the four commands of *Accept* exit 0. Left by design, each with its owning package: C-03 (a
  decision, SPC-07), E03 D6 (COR-05), D7 (SWM-01 step 4), D10 (SWM-01 step 3). Found while doing this and
  corrected in the same pull request: `docs/readiness-bar.md` said the one-core gap "was 4 to 12%", which
  mixed a throughput gap (6% and 4%) with a CPU gap (12% and 4%) from table 3 of the comparison.

## FND-04: One build-free pre-commit command

- **Goal.** The gates that fail on a file other than the one edited run in one command, in seconds, with no
  `target/`.
- **Evidence.** E07 §A4.3 S4; E07 §A2 "Step 1"; `docs/handoff.md` *Lessons* (the same three gates forgotten
  repeatedly).
- **Gates.** none. **Depends.** FND-02. **Release.** internal.
- **Read first.** `scripts/preflight.sh` (it derives its gate list from `.github/workflows/ci.yml` by step
  name and refuses to run when a named gate changed there), `scripts/check_gate_inventory.sh`.
- **Do.**
  1. Add a tier to `scripts/preflight.sh` (`--quick`) that runs, by `.github/workflows/ci.yml` step name: the formatting
     check, both ledger checkers, the compliance map, file lengths, panic paths, doc versions, feature
     tables, lockfiles. No step that compiles Rust.
  2. Make it the default tier of `.githooks/pre-push` (today the formatting gate alone).
  3. Add its injection to `scripts/prove_gates_fail.sh` if the script requires one for a new tier.
- **Touch.** `scripts/preflight.sh`, `.githooks/pre-push`, `CONTRIBUTING.md` (*Quality Gates*).
- **Accept.** `scripts/preflight.sh --quick` on a clean tree exits 0 without creating `target/`;
  `scripts/preflight.sh --list` shows the tier; `./scripts/check_gate_inventory.sh` exits 0; with a blank
  line inserted at the top of a file the RFC ledger cites, the quick tier exits non-zero and names the
  ledger.
- **Out of scope.** Anything that needs a build.
- **Done (2026-11-26).** `scripts/preflight.sh --quick`, nine commands named as `.github/workflows/ci.yml`
  runs them (so the drift guard covers each), the default of `.githooks/pre-push`. Accept: on a fresh
  worktree it exits 0 in 12 s and makes no `target/`; `--list` shows "--quick 9 command(s), none that
  builds"; `scripts/check_gate_inventory.sh` exits 0; with a blank line at the top of
  `crates/a2a-protocol-types/src/signing.rs`, which the RFC ledger cites, it exits 1 with
  `scripts/check_rfc_ledger.py` failed. No new gate, so no new injection in `scripts/prove_gates_fail.sh`.

## FND-05: One register for what is open

- **Goal.** Status lives in one machine-readable file with a checker; every other list is frozen or
  generated from it.
- **Evidence.** E06 §9 (the debt and the ten-step proposal), §4 (40 items under two to six names; ten id
  series collide), §1 (206 rows; 67 checked against HEAD).
- **Gates.** none. **Depends.** FND-03. **Release.** `[0.16.x]`, documentation and a gate.
- **Read first.** E06 §9 "Proposal" in full; `scripts/check_spec_ledger.py` as the model for a ledger
  checker with a self-test; `docs/audits/0.16.0-release/README.md`.
- **Do.**
  1. Create `docs/backlog/register.json` from `docs/program/evidence/06-open-items.json`, with the fields
     E06 §9 step 1 lists. Evidence anchors are a heading, a test name or a symbol, never a line number.
  2. Before importing a row whose status is `partial`, re-check it at HEAD (E06 §2 found five of nine such
     rows already fixed). Give each of the 41 unmarked rows of `docs/adopter-audit-2026-09-22.md` a status.
  3. Write `scripts/check_backlog.py` with `--self-test` (E06 §9 step 2) and add it to `.github/workflows/ci.yml`
     `static-checks`, with its injection in `scripts/prove_gates_fail.sh`.
  4. Add one line at the top of each superseded register and dated audit: frozen on which date, and that
     status now lives in the register under the same ids (E06 §9 steps 1 and 7).
  5. Generate ROADMAP's "After 0.16.0" block from the register between markers, as `docs/readiness-bar.md`
     does for `measured-limits` (E06 §9 step 3).
  6. Point `docs/program/README.md` §6 step 9 and step 13 at the register.
- **Touch.** `docs/backlog/register.json` (new), `scripts/check_backlog.py` (new),
  `.github/workflows/ci.yml`, `scripts/prove_gates_fail.sh`, `ROADMAP.md`, the frozen files,
  `docs/README.md`.
- **Accept.** `python3 scripts/check_backlog.py --self-test && python3 scripts/check_backlog.py` exits 0.
  The self-test fails a duplicate id, an unresolved alias, a missing evidence path, a `fixed` row with no
  test, and a ROADMAP block that differs from the register. `./scripts/check_gate_inventory.sh` exits 0.
  `scripts/prove_gates_fail.sh --only backlog` reports PROVEN. `jq length docs/backlog/register.json` and
  the count by status are printed in the pull request.
- **Out of scope.** Moving history out of `ROADMAP.md`, `docs/handoff.md` or `CHANGELOG.md` (FND-10).
  Assigning a normalized severity (the maintainer's; E06 §9 step 9).

## FND-06: Pin the toolchain a session and CI lint with

- **Goal.** "CI's stable is X" is a file, not a line read from a CI log.
- **Evidence.** ROADMAP *Release engineering* item 8; E07 §A4.3 S12; `docs/handoff.md` *Environment facts*
  (1.97.0 in the image against 1.100.0 in CI; their clippy disagreed).
- **Gates.** DEC-05. **Depends.** FND-04 (corrected 2026-11-26: *Accept* runs `scripts/preflight.sh --quick`,
  the tier FND-04 adds; `grep -c quick scripts/preflight.sh` was 0). **Release.** internal.
- **Do.** Per E07 §A4.3 S12: a pin file under `.github/`, written when the pin is moved, read by `.github/workflows/ci.yml`
  and by `scripts/preflight.sh`; `scripts/preflight.sh` refuses a different `rustc -V` unless an override variable
  is set. The MSRV leg (1.94) is untouched.
- **Touch.** `.github/` (the pin file), `.github/workflows/ci.yml`, `scripts/preflight.sh`,
  `CONTRIBUTING.md`, `docs/handoff.md` (*Environment facts*).
- **Accept.** `scripts/preflight.sh --quick` under a different toolchain exits non-zero naming both
  versions; with the override it runs. `scripts/prove_workflow_gates_fail.py` exits 0.
- **Out of scope.** A `rust-toolchain.toml` at the root (it would bind adopters building from a checkout).
- **Done (2026-11-26).** `.github/ci-stable.txt` (`1.100.0`), moved by hand: the plan's *Do*, not E07 S12's
  "written by CI's log step". `.github/workflows/ci.yml`'s `static-checks` (rustfmt), `clippy` and `features` read it in a step
  `SKIP_STEPS` records as judging nothing and install that version; `clippy`'s matrix keeps `stable` as the
  check's name. The tests and the MSRV leg are untouched. Accept: `scripts/preflight.sh --quick` under
  1.97.0 exits 2 naming 1.97.0 and 1.100.0; with `PREFLIGHT_ANY_TOOLCHAIN=1` it runs and says so; under
  1.100.0 every gate passes; `scripts/prove_workflow_gates_fail.py` exits 0 (34 proven, 0 unproven, as
  before); `scripts/run_workflow_job.py` runs `static-checks` green.

## FND-07: Ledger citations by symbol

- **Goal.** An edit to a cited file does not fail a ledger gate unless it removes what was cited.
- **Evidence.** E07 §A4.3 S1 (3,156 citations in `docs/compliance/spec-ledger.json`, 595 in
  `docs/compliance/rfc-ledger.json`; "the single most-recorded recurring red").
- **Gates.** none. **Depends.** FND-02. **Release.** internal.
- **Do.** Per S1: store `path` plus a symbol, a test function or a quoted fragment; the checker resolves the
  line and renders it only into the generated Markdown; an ambiguous symbol needs an explicit
  disambiguator. Convert with a script that fails on any citation it cannot convert, and list those.
- **Touch.** `scripts/check_spec_ledger.py`, `scripts/check_rfc_ledger.py`, both ledgers' JSON and Markdown.
- **Accept.** The S1 acceptance check as written there. Both checkers print the same entry and status
  counts as before the change. A blank line inserted at the top of a cited source file leaves both green.
- **Out of scope.** Changing any row's status.
- **Done (2026-11-28).** `scripts/lib/spec_ledger/citations.py` accepts `path Symbol`, `path Symbol in impl Header` (one
  of several definitions of one name in the file, for the two directions of a `TryFrom`, named by its impl's header;
  until the same day's outside review an ordinal, `path Symbol#2`, which an impl added above would have moved to
  another declaration silently: the ordinal is now refused, and the 30 in the spec ledger were converted), `path name` and
  `path "fragment"` for any file, each found exactly once when the check runs; `to_symbols`, behind
  `--to-symbols` on both checkers, converted 3,164 spec-ledger and 595 RFC-ledger citations, and two
  Cargo.toml fragments that occurred more than once were made unique by hand; two `notes` lost prose line
  numbers. Accept: S1's grep counts 0 in both JSON files; with a blank line inserted atop
  `crates/a2a-protocol-server/src/builder.rs`, `crates/a2a-protocol-types/src/proto/convert/card.rs`,
  `crates/a2a-protocol-server/src/auth/jwt.rs` and `crates/a2a-protocol-client/Cargo.toml` both checkers are green (before: 84 and 316
  problems); both print the counts they printed before (510: 32, 19, 4, 455; 152 in 3 documents); the
  self-test is 42 of 42 with the refusals of the forms with no line (missing, ambiguous, an n past the last definition), and the RFC
  self-test names a test cited with no line in mutant evidence.

## FND-08: One source for the mutation test filter; retire `mutants.toml`

- **Goal.** The filter that says which tests a mutant is run against exists once.
- **Evidence.** E07 §A4.3 S3 and S9; E07 summary (five hand-synced copies, the one in `CONTRIBUTING.md`
  stale); `CONTRIBUTING.md` *Mutation Testing* ("configuration is not where it looks").
- **Gates.** none. **Depends.** none. **Release.** internal.
- **Read first.** `.github/workflows/mutants.yml`, `.config/nextest.toml`, `mutants.toml`,
  `scripts/check_mutants_config.py`, ADR 0006.
- **Do.** Per S3, then S9. Keep the measured history from `mutants.toml` in
  `book/src/reference/mutation-history.md`.
- **Touch.** `.github/workflows/mutants.yml`, `.config/nextest.toml`, `CONTRIBUTING.md`, `mutants.toml`,
  `scripts/check_mutants_config.py`, `.github/workflows/ci.yml`.
- **Accept.** The S3 and S9 checks as written. Per crate, `cargo nextest list --profile mutation
  --run-ignored all` selects the same test identities (binary and name) as the `-E` expression it replaced.
  `./scripts/check_gate_inventory.sh` exits 0. *(Corrected 2026-11-28: this asked for a probe in
  `scripts/prove_workflow_gates_fail.py` that a harness binary is excluded. That harness runs a workflow's
  decision steps on synthetic data, and the filter acts inside the `cargo mutants` step, so no such probe
  can see it; the identity listing checks the filter itself.)*
- **Out of scope.** Changing which tests the filter excludes; the zero-survivor rule; shard counts (S8 is
  worth doing and is left as a follow-up row in the register, since it changes CI cost and not correctness).
- **Done (2026-11-28).** S3: the filter is the nextest profile `mutation`'s `default-filter` in
  `.config/nextest.toml`, its one copy; the four `mutants.yml` sites pass `-- --profile mutation --run-ignored
  all`, and `CONTRIBUTING.md` and `book/src/deployment/testing/contributors.md` cite it. S9: `mutants.toml`
  and `scripts/check_mutants_config.py` are deleted, with the `ci.yml` step, the `prove_gates_fail.sh`
  injection and the reachability entry that served them; every `cargo mutants` invocation passes
  `--no-config`, so the workflow's command line is the whole configuration, and the history is in
  `book/src/reference/mutation-history/gate-defects.md`. The checks, with their output, are in the commit.

## FND-09: Release-engineering rows that can refuse or corrupt a tag

- **Goal.** The next tag is not refused or mis-measured by a known defect of the release tooling.
- **Evidence.** ROADMAP *Release engineering* items 1, 3, 4, 10 and 11; E06 §8.
- **Gates.** E06 §6 row 12 for step 1 only. **Depends.** none. **Release.** `[0.16.x]`, internal.
- **Do.** Each is its own commit with its own reproduction.
  1. Item 1: per the maintainer's choice, `scripts/ci_evidence.py` skips jobs `.github/workflows/ci.yml` marks
     `continue-on-error`, or the nightly job stops being able to fail.
  2. Item 10: one check that `.github/workflows/release.yml`'s `ci` job and `.github/workflows/ci.yml` agree on the build environment.
  3. Item 11: `crates/a2a-protocol-server/tests/statement_count.rs` refuses a server that accepts the
     SSLRequest, with a message that says to turn TLS off, not to change the constants.
  4. Item 4 (`CI2`): make `a_send_carried_over_a_stream_crosses_the_same_proxy` independent of a pause of
     the machine, without widening its window or retrying it.
  5. Item 3: find why `scripts/provenance_manifest.sh` miscounted once; the suspect is `git log` piped into
     `grep -q` under `pipefail`.
- **Touch.** `scripts/ci_evidence.py`, `.github/workflows/release.yml`, `.github/workflows/ci.yml`, the two
  tests, `scripts/provenance_manifest.sh`.
- **Accept.** `scripts/ci_evidence.py --self-test` and `scripts/release_evidence.py --self-test` exit 0 with
  a new case each for what changed. `scripts/prove_workflow_gates_fail.py` exits 0. For step 3: against a
  PostgreSQL with `ssl = on` and no `PGSSLMODE`, the test fails with the new message. For step 4:
  `cargo nextest run --stress-count 200 -E 'test(~crosses_the_same_proxy)'` passes 200 of 200 while another
  process stops the test binary for one second at random (say how the pause was injected).
- **Out of scope.** The first publish of the SLIMRPC binding (ECO-01).
- **What is left (2026-11-26).** Step 1, gated on E06 §6 row 12 (the maintainer's choice). Steps 2 to 5
  are built, each in its own commit with its reproduction: step 2 `scripts/check_release_ci_env.py` in
  `static-checks` (refuses the two workflows as they stood before `513acc10`; `prove_gates_fail.sh --only
  release_ci_env` PROVEN); step 3 `statement_count` fails naming TLS against a server with `ssl = on`;
  step 4 the CI2 test on tokio's paused clock (40 of 40 failed under a 1 s SIGSTOP before, 200 of 200
  passed after, the stop sent by a second process scanning `/proc`); step 5 the cause found, `0b9f710e`'s
  sign-off in `git`'s first write and `grep -q` under `pipefail`, fixed in `scripts/provenance_manifest.sh` and
  `scripts/check_dco.sh`, with a self-test case. `scripts/prove_workflow_gates_fail.py` exits 0 (34 proven, 1 not
  run here: `promtool` absent). The *Accept* asks for a new `scripts/ci_evidence.py` and `scripts/release_evidence.py`
  self-test case "for what changed"; neither script changed, so neither has one; both belong to step 1.

## FND-10: Split the documents by rate of change

- **Goal.** A session reads the current state on one screen; history stays, linked and with its blame.
- **Evidence.** E06 §9 steps 3 to 6 and 10; E07 §A4.3 S5 and S11.
- **Gates.** DEC-07 for the changelog; none for the rest. **Depends.** FND-05. **Release.** documentation.
- **Do.** In commits that only move text, so `git log --follow` survives:
  1. `docs/handoff.md` keeps *Now* and *First, next*. Decisions move to `docs/decisions.md` (keep the
     heading text *Decisions the maintainer made*: `.github/workflows/release.yml` and
     `packaging/README.md` cite it; leave a stub). Environment recipes move to `docs/environment.md`,
     lessons to `docs/lessons.md`, "Previous state" blocks to `docs/handoff-history.md`.
  2. `ROADMAP.md`'s closed history moves to `docs/history/`.
  3. One Known Limitations page generated from the register, linked from the changelog (ROADMAP *The
     book's structure* item 1).
  4. `docs/official-tck-findings.md` keeps its newest section and a table of contents.
  5. With DEC-07: `CHANGELOG.md` keeps `[Unreleased]`, the newest release and an index; older sections move
     verbatim to `docs/changelog/`. `scripts/check_release_tree.py` and
     `book-tests/tests/upgrading_guide.rs` read the per-version files.
- **Touch.** The files named; every script that reads them (`grep -rn 'handoff.md\|CHANGELOG.md' scripts
  .github book-tests` first, and list the hits in the pull request).
- **Accept.** `scripts/run_workflow_job.py .github/workflows/ci.yml static-checks` passes.
  `python3 scripts/check_release_tree.py self-test` exits 0. `wc -l docs/handoff.md` is at most 150. For each moved block, `git log --follow -M5% -C5%` on the new file
  reaches the commit that wrote it (corrected 2026-11-29: a section moved out of a file is not a rename, so
  plain `--follow`, which wants 50% similarity, stops at the move; `git blame -C -C` attributes its lines).
- **Out of scope.** Rewriting any moved text.

## FND-11: Gate the rules that are written and unenforced

- **Goal.** A rule a session is primed to break fails in CI, not at review.
- **Evidence.** E07 §A4.3 S6 and S7; E04 §6 item 9 (ADR 0053 names the missing deprecation gate); E07
  summary ("Unenforced: SPDX headers, the naming rule, deprecation note format, the ADR index").
- **Gates.** DEC-04 (the trailer rule must be decided before it is gated). **Depends.** none.
  **Release.** internal.
- **Do.**
  1. S6: `scripts/check_dco.sh` rejects an assistant-naming trailer; an SPDX first-lines check joins the
     file walk of `scripts/check_file_lengths.sh`.
  2. `scripts/check_deprecations.py`: every `#[deprecated]` outside `generated/` has `since` and "removed no
     earlier than X.Y.0".
  3. S7: generate the ADR table of `docs/README.md` (it stops at 0021) and `book/src/reference/adrs.md`
     from the ADR files, with a `--check` mode.
- **Touch.** `scripts/check_dco.sh`, `scripts/check_file_lengths.sh`, `scripts/check_deprecations.py` (new),
  `.github/workflows/ci.yml`, `scripts/prove_gates_fail.sh`, `scripts/prove_workflow_gates_fail.py`,
  `docs/README.md`.
- **Accept.** The S6 probes as written; `scripts/prove_gates_fail.sh` proves each new `.github/workflows/ci.yml` gate;
  deleting one row of the generated ADR table fails the check.
- **Out of scope.** Gating the naming rule (no mechanical form of it is proposed).

## FND-12: Machine-readable touch-point manifests

- **Goal.** Adding a wire method or a `TaskStore` method names every site that must change, as a red gate.
- **Evidence.** E07 §B9 (36 sites for a new RPC; every binding dispatches on method-name string literals,
  not the `Method` enum), §B10 (27 sites for a store-backed entity; the three "overrides every method"
  tests), §A4.3 S10.
- **Gates.** none. **Depends.** none. **Release.** internal. **Do this before SPC-08.**
- **Do.** Per S10: a manifest of the files that must name each `Method`, checked by a script that greps
  each site for every wire name in `Method::ALL`; the same for `TaskStore` methods against all nine
  implementations and wrappers.
- **Touch.** `scripts/lib/` (the manifests), a new `scripts/check_touch_points.py`,
  `.github/workflows/ci.yml`, `scripts/prove_gates_fail.sh`.
- **Accept.** The S10 self-test as written: a fake method name in the script's fixture makes it list every
  site of E07 §B9. On the tree as it stands the check passes.
- **Out of scope.** Replacing the string literals with the enum (a refactor across six dispatchers; propose
  it separately with a measurement of what it removes).

## FND-13: CI that finds every independent failure in one run

- **Goal.** One CI run reports every independent failure, with each configuration's evidence, and no
  green that rests on absent, empty or stale results; a failure can be re-checked alone, on the commit,
  without the whole pipeline.
- **Evidence.** The 2026-11-27 reviews of this branch (CI architecture, and E6, E7 of the pre-PR
  review): PR #233's CI used 324 job minutes, about two thirds of it in the four `test` jobs, and the
  mutation workflow 213 more; the `test` job runs its feature legs as steps, so a failing leg skips every
  later one; one JUnit file per matrix job is uploaded, overwritten by later legs; the incremental
  mutation matrix is a fixed 40 server shards whatever the diff selects; Maven Central `429`s failed the
  Java TCK on `main` (N26-09). The engineering-excellence packet of 2026-11-27, ENG-03.
- **Gates.** none. **Depends.** FND-08 (one mutation filter), FND-09. **Release.** internal.
- **Done on the branch that wrote this package (2026-11-28).** The pre-push hook checks the commit it
  pushes (every ref pushed must be HEAD, the tree clean; `scripts/ci/test_pre_push.py` in
  `static-checks`); the default preflight tier runs the `--no-default-features` tests; preflight's
  nextest gates are INCOMPLETE, not PASS, when fewer tests ran than their command selects
  (`scripts/lib/nextest_counts.py`); the release and SLIMRPC lints use the pinned toolchain and
  `scripts/check_release_ci_env.py` compares job by job, step overrides and lint toolchains included.
- **Do.**
  1. The `test` job's independent legs run to the end whatever an earlier one did: steps marked to
     continue, and a last step that fails the job naming every leg that failed; or legs as matrix cells.
     Measure the job before and after on one commit.
  2. One nextest JUnit report and summary per leg, toolchain and platform, each uploaded under its own
     name; an aggregator that fails on a missing, empty, duplicated or stale (other-SHA) report.
  3. A `workflow_dispatch` workflow that runs one named gate of `.github/workflows/ci.yml` (job, OS, toolchain, leg) by
     calling the same command, inputs allowlisted and never interpolated into a shell; it reports its SHA
     and is not a merge check.
  4. The incremental mutation gate plans its shards from the `--list` of the mutants it will run (the
     same binary, diff, features and filter), sized by measured per-mutant cost; the aggregator accounts
     for every listed mutant exactly once by identity (not line number) and fails on a missing report, a
     duplicate, a survivor or an unresolved timeout. The full sweep is unchanged.
  5. Bounded retries and a cache for dependency resolution in the Java and Go interop jobs; behavioural
     assertions are not retried.
  6. A short report, from the Actions API, of each run's job durations, queue time and cancelled or
     superseded runs, to measure 1 to 5 against.
- **Touch.** `.github/workflows/ci.yml`, `.github/workflows/mutants.yml`, a new
  `.github/workflows/ci-debug.yml`,
  `scripts/mutants_*`, `scripts/prove_workflow_gates_fail.py`, `scripts/check_gate_inventory.sh`,
  `.config/nextest.toml`.
- **Accept.** Planted failures in two independent `test` legs are both reported by one run; an empty, a
  missing and an other-SHA report each fail the aggregate; a diff selecting no, few and many mutants each
  plans a matching shard count and accounts for every mutant; `scripts/prove_workflow_gates_fail.py` proves each
  new gate can fail. Every gate CI runs today still runs, or its replacement is named with the injected
  defect it still rejects.
- **Out of scope.** Removing any platform, toolchain, feature or backend leg to shorten CI.
- **Partial (2026-11-28, second session): items 1 to 6 built; the Accept checks that need a run on GitHub are
  not run.** (1, 2) Every `test` leg runs unless the job was cancelled, through `scripts/ci/leg.sh NAME`, which
  keeps the leg's JUnit report, its `cargo nextest list` and a meta file under `${RUNNER_TEMP}/a2a-legs/NAME/`;
  `scripts/ci/check_leg_reports.py` fails on a missing, empty, partial, failing, other-commit or unnamed leg,
  reading the legs from the job itself; one artifact per cell. (3) `.github/workflows/ci-debug.yml` runs one
  `ci.yml` step, read by `scripts/ci/gate_command.py`. (4) `mutants-incremental-plan` lists the diff's mutants
  and plans the shard matrix; the aggregate accounts for every mutant by identity
  (`scripts/mutants/incremental.py`). (5) The ITK legs' dependency resolution is retried and Maven and Go are
  cached; the tests are not retried. (6) `scripts/ci/run_costs.py` reports a run's job and queue minutes from the
  Actions API's JSON. Proven here: each new script's self-test; `prove_gates_fail.sh --only check_leg_reports`
  (2 proven); `prove_workflow_gates_fail.py --only mutants` (7 proven, the aggregate against four defects).
  **What is left:** one CI run with failures planted in two independent `test` legs, to see both reported; a
  labelled pull request whose plan and account run on GitHub; `python` on the Windows runner for the leg check
  (PLAUSIBLE, not seen); the before-and-after measurement of item 1 with `run_costs.py` on two comparable runs.
