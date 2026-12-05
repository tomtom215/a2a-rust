<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# E13: where each kind of assurance state is kept, and what it costs (X4-18)

The owner's decision of 2026-12-03 on X4-18 (quoted in [`docs/decisions.md`](../../decisions.md)) approved
consolidating duplicated assurance authorities, on four conditions:
- keep the outside review packet once, as immutable historical evidence;
- current status lives in the canonical register;
- no second mutable tracker;
- inventory the replacements, and prove the guarantees they preserve, before any gate is retired.

This file is that inventory. It is evidence, not a tracker: it carries no status.

## 1. One place for each kind of state

`python3 scripts/check_backlog.py --show ID` prints where any id stands, from the one file that keeps it. ID is a
register id or alias (`X4-18`, `R-018`), a program package (`COR-01`) or a program decision (`DEC-01`).

| State | Kept in (the only mutable copy) | Written by | Checked by |
|---|---|---|---|
| A finding's status, what remains, the decision it waits on | [`docs/backlog/register.json`](../../backlog/register.json) | each change that moves it, in the same commit | `scripts/check_backlog.py` (CI `static-checks`) |
| ROADMAP's open-work block | generated from the register | `check_backlog.py --write` | `check_backlog.py` fails on a block that differs |
| A program package's status, and the program's DEC decisions | [`docs/program/status.json`](../status.json) | by hand, per its `note` | `docs/program/tools/plan_check.py` |
| What the maintainer decided, dated | [`docs/decisions.md`](../../decisions.md) | appended, newest first | read by people; no gate |
| Where a session starts | [`docs/handoff.md`](../../handoff.md) *Now* | each session | read by people; it points to the above and repeats none of it |
| Frozen evidence (audit inputs, the outside packets) | the files [`frozen.json`](frozen.json) lists, with their SHA-256 | nobody: a change is a change to `frozen.json` too | `scripts/lib/frozen.py`, run by `check_backlog.py` |

Changed by this inventory (X4-18, 2026-12-04):
- **E10's §1 table carried a State column**, a second mutable status for the program packages that `status.json`
  already holds. E10 is now frozen as it stood. Its §2 is the 2026-11-27 packet verbatim: the one kept copy.
- **The 2026-12-03 packet (R-001 to R-037)** is translated into the register: row `X4-N`, with the finding's
  failure and acceptance text in its `scope` and `acceptance`. Its original was given to the sessions in
  conversation and is not in the tree. The owner keeps it, privately if required; this inventory does not hold
  a copy.
- **`07-engineering-system.md` said it was frozen while it was maintained.** Eight commits edited it after its
  banner said so, because `CLAUDE.md` makes its A1 to A3 binding. Its banner now says which sections are
  maintained.
- **The banner was the only guard on a frozen file.** `frozen.py` now fails on any change to a listed file, and on
  a frozen banner that `frozen.json` does not list.
- **The owner's decisions of 2026-12-03 were only in register notes.** They are in `decisions.md`, quoted.

Not consolidated here, and why:
- `status.json` and the register keep different things. A package is planned work with its dependencies; a
  finding is a defect or a claim with its acceptance. Several rows name the package that carries them.
- Merging the two would change both checkers and every plan file for no guarantee gained. That is a decision for
  the owner, not taken here.
- `decisions.md` is a log, not a status: an entry is never edited to reflect later work.

## 2. Measured cost

From `python3 scripts/measure_authorities.py --preflight target/preflight/runs/<invocation>` at the commit that
adds this file. The output is in this commit's message, and the script re-derives it at any commit.

**Duplicate execution.** Workflows invoke 101 distinct scripts; 18 of them are invoked from more than one job.
Read step by step, none of the 18 computes the same verdict over the same input twice:
- **Installers and wrappers, run where they are needed.** `ci/install_nextest.sh`, `ci/install_mdbook.sh`,
  `install_cargo_mutants.sh`, `ci/retry.sh`, `ci/fetch_verified.sh`, and
  `deploy/observability/scripts/install_tools.sh`.
- **A tool's `--self-test` (or `--check`) in `static-checks`, and its real run elsewhere.**
  `mutants/allowance.py`, `mutants/incremental.py`, `mutants/sweep.py`, `ci/check_leg_reports.py`,
  `run_postgres_suites.py` (and its run in `test-postgres`), and `ci/gate_command.py` (whose real run is
  `ci-debug.yml`, which replays one gate).
- **One script, several of a pipeline's jobs.** `mutants/manifest.py` (impact, args, verify) and
  `check_release_tree.py` (validate, package, release).
- **One recorder in each obligation job.** `ci/record_obligation.py`.
- **The same check over different input: `check_benchmark_prose.sh`, `check_book_links.py` and
  `check_dco.sh`.** In `benchmarks.yml` they check the page and commit that job generates, which it pushes to
  `main` itself, so no pull request's CI ever sees that commit. In `ci.yml` and `dco.yml` they check a pull
  request's tree.

**Update sites.** Of 339 register rows, 316 have an id with a hyphen and are counted. 262 of those are named in
at least one tracked Markdown file outside the register, the changelogs and the frozen evidence. 136 are named in
exactly one, and for 124 of those the one is ROADMAP's generated block. The widest is `E-F25`, named in 15 files. The 23 rows with bare
short ids (`A3`, `S1`) are not counted, because those strings also name sections and steps.

A mention is not a restated status. The widest hits are historical audit directories (`docs/audits/2026-10-29/`,
`docs/audits/2026-11-01-triage/`) and ADRs that cite the finding they answer. So this is an upper bound on the
places a status change could have to be written. It is not a count of copies of a status.

**Gate cost.** The default-tier preflight that passed at `18875a97` is invocation `aa6e5258`, a sealed record that
`scripts/lib/preflight_record.py check` accepts. It ran 8 gates in 1433 seconds on this container. The two test
legs took 540 seconds (all features) and 511 seconds (no default features), 73% of the total. Their JUnit
reports hold 8387 and 8355 test identities, and 8352 identities are in both. The legs compile different feature
sets, so a test in both is not proven to run the same code twice. It is the largest repeated execution measured,
and it is in §3.

## 3. Retirement inventory

No gate is retired by this change. A candidate is retired only after its replacement is named and the guarantee
it gives is shown preserved, gate by gate, with its proof (`scripts/prove_workflow_gates_fail.py` for a workflow
gate).

| Candidate | Would be replaced by | Guarantee to preserve | Proof still owed |
|---|---|---|---|
| the three checks in `benchmarks.yml` | none | the generated commit's prose, links and sign-off are checked before it reaches `main` | not a candidate: no pull request's CI sees that commit |
| the 8352 tests both preflight test legs run | one leg's run of the tests whose code no feature changes | each feature set's code is tested | which tests' code paths a feature changes: not measured; the CI matrix and its required checks would change too, which is the owner's call |
| E10 §1's State column | `status.json`, `--show` | a package's status is findable in one step | done: E10 frozen 2026-12-04; `--show` prints the package |
| the frozen banner as the guard | `frozen.py` | frozen evidence is not edited | done: `frozen.py` self-test (an edited, removed or unlisted frozen file each fails) |

No script runs the same verdict over the same input twice, so none is proposed for retirement on that ground. The cost is elsewhere:
- **Mutable status in several places.** Removed: E10's State column; 07's false frozen banner.
- **Frozen evidence guarded by a banner.** Replaced by a digest check.
- **Gate time.** The two test legs share 8352 tests (*Gate cost*): a candidate whose proof is owed.
