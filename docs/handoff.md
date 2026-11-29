<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Handoff — session state

Working state between sessions: which branches exist and why, what is in flight
outside this repository, and what the next session should pick up.

This is **not** `ROADMAP.md`. That file takes only items the repository has
committed to and refuses speculative milestones; this one records where things
stand, including decisions to *not* do something. When an item here becomes work
the repository commits to, move it there and delete it here.

It is hand-maintained; `git log -1 --format='%ci %s' -- docs/handoff.md` says
when it last changed. Everything before 2026-10-15 — each branch's narrative,
its item list, its verification of record — is kept verbatim in
[`handoff-history.md`](handoff-history.md). This file is the current state
only: when something here is done, delete it rather than annotating it.

## Now

**2026-11-28: branch `claude/eager-knuth-smdpk4`, which is `claude/keen-volta-gl3nc2` (`c70c53a4`, on `main`
`f3d2c420`) and this session's commits after it; no pull request (the maintainer has not asked for one). The push of this branch was refused by the session's permission layer, as the previous session's was: the commits are in the session's container until the maintainer pushes them.** Start a
session at [`CLAUDE.md`](../CLAUDE.md), then [`docs/program/README.md`](program/README.md) §6. The outside review's
packet, and which packages carry its items, is [`program/evidence/10-engineering-packet.md`](program/evidence/10-engineering-packet.md).

- **What this session added** (each commit's message has its evidence): FND-08 done (`mutants.toml` retired,
  `--no-config` on every `cargo mutants`); X2-23 (a retry hint is not proof that a send was not accepted; this SDK's
  `NOT_ACCEPTED` mark is, under the peer contract in `a2a_protocol_types::acceptance`) and X2-24 (`Profile::Production`
  needs turn claims and a task store that lists its parked tasks); X2-25 (the live-peer client test leaves the
  `mutation` profile and runs with its peer in `tck.yml`'s `third-party-peer` job); the review's three accepted
  behaviour changes pinned by tests; D-3 to D-6 written out (triage §8a); ledger citations by impl header, not ordinal;
  FND-13 `partial` (independent test legs with per-leg reports and a checker, Python provisioned on every platform,
  `ci-debug.yml`, planned mutation shards with identity accounting, retried dependency resolution, `run_costs.py`);
  enforcement instead of reminders (`scripts/commit.sh`, `.githooks/pre-commit` on the staged tree, preflight's
  verdict file with an invocation id and source fingerprint, every tier's drift checked by any tier); local
  mutation (`scripts/mutants/local.py`, infrastructure outcomes refused); ENG-04a's baseline
  ([`program/evidence/11-complexity.md`](program/evidence/11-complexity.md)) and the refactor it pointed to
  (`build()` 54 to 38, `55bf0089`); the 500-line rule's guidance (`CONTRIBUTING.md`).
- **The maintainer's decisions of this round** (decision log below): X2-23 approved; X2-25 approved in principle and
  built; D-3 to D-6 stay open.
- **Fixed since, 2026-11-29:** X2-26 (`0ae0332a`: an ending recorded again after its replica died kept a new
  delivery id; now derived; simulated and SIGKILL kill tests with a persistent outbox and audit) and X2-27 (the same
  commit: a leased send is refused before work while 0.16.0 leases remain, **a decision taken under the review's R5
  directive, for the maintainer to confirm**; an interrupted-upgrade test on PostgreSQL; ADR 0020's operator
  procedure). `eac0d355`: a `--features postgres` clippy failure in `halted.rs`, five joined message strings and
  their gate, preflight's single-feature clippy legs, no stale verdict after a refused run. Not run on these
  commits: the preflight default tier (the disk was held by the mutation run).
- **Verification of record** (Rust 1.100.0, PostgreSQL 16): `scripts/preflight.sh` default tier at `20f0cb15`, 6 of
  6 gates (all features 8157 of 8157, no default features 8125 of 8125, each from its JUnit report; 539 doctests).
  Since then, per commit: the server crate with all features 5204 of 5204 (`55bf0089`); clippy on the server with no,
  default and all features. `cargo semver-checks` 0.51.0, types, client, server and sdk, all features, against
  crates.io 0.16.0: 202 checks pass for each, no semver update required (API only; the behaviour changes are in the
  CHANGELOG). Mutation, the final integrated diff (`origin/main...HEAD` at `11943756`): 557 mutants (types 20,
  client 48, server 489, sdk 0, discovery 0); graded here: types 20 (18 caught, 2 unviable), client 48 (40 caught,
  8 unviable, the baseline passing under the canonical profile), and of the server, the 31 of this session's own
  diff before `3279dd06` closed its 7 survivors; the server's other 458 are for CI's incremental gate, not claimed
  here. The `build()` refactor's own 32 mutants (`55bf0089`): a local run in progress when this was written, 19 graded (12 caught, 7 unviable, 0 missed); four of its builds hit a full disk and are owed a re-run, which `local.py` refuses to count until done. The commits after it (`0ae0332a`, `eac0d355`, `130240ed`) add mutants the 557 does not include: re-derive the denominator from the integrated diff.
- **Not verified here:** Windows and macOS (no runner), every changed workflow on GitHub (no pull request: the legs,
  `ci-debug.yml`, the mutation plan and account, the ITK retries, `third-party-peer`), `cargo-deny`, PostgreSQL other
  than 16, the Java and Go TCK peers, and a rollback to 0.16.0 after the new release granted leases (unsupported).
- **What is built of the plan:** count with `python3 docs/program/tools/plan_check.py . --next`, not from this file.

### First, next

1. The maintainer: push the branch; then CI without a pull request (`gh workflow run ci.yml --ref
   claude/eager-knuth-smdpk4`), or a pull request with the `mutation-test` label at once. Commits are authored by the
   maintainer with one sign-off and are not cryptographically signed.
2. FND-13's hosted Accept checks: plant a failure in two `test` legs on a throwaway branch and see both reported;
   read runs with `scripts/ci/run_costs.py`; a labelled pull request runs the mutation plan and account (and grades
   the server's 489).
3. The preflight default tier on `130240ed`, and confirm or reverse X2-27's direct-admission refusal.
4. ENG-04's rest (fan-in, fan-out, cycles, API surface; ENG-04c) and the candidates in E11 (ENG-07's state machine,
   ENG-08's transports and the pinned network copies).
5. ENG-05: FND-05 (one register) and FND-10 (the changelog split, DEC-07); the handoff's *Next, in order*, *Waiting
   on the maintainer* and *Open engineering* sections predate 2026-11-17 and belong in that register. Then ENG-07 to
   ENG-17 through `plan_check.py --next`.
6. Considered and not done: gating the test jobs on a cheap first job. A failed first job turns them *skipped*, and
   whether branch protection counts a skipped required check as passing is a setting this session cannot read.

### Environment facts that still hold

The session image's `stable` is Rust 1.97.0. The toolchain CI lints with is the one `.github/ci-stable.txt` names (1.100.0
since FND-06, 2026-11-26), and `scripts/preflight.sh` refuses any other `rustc` unless `PREFLIGHT_ANY_TOOLCHAIN=1`. Install it
with `rustup toolchain install $(cat .github/ci-stable.txt) --profile minimal -c clippy -c rustfmt` and run with
`RUSTUP_TOOLCHAIN` set to it. `static-checks`
needs `ssh-keygen` (`apt-get update && apt-get install -y openssh-client`) and mdBook (`scripts/ci/install_mdbook.sh
"$HOME/.local/bin"`, then put that directory on `PATH`). A clone may be shallow (`git rev-parse --is-shallow-repository`); if it is, `git fetch --unshallow --tags origin` first.
PostgreSQL 16 starts with `pg_ctlcluster 16 main start`; its `postgres` user then has no password, so run `su postgres -c
"psql -c \"ALTER USER postgres PASSWORD 'postgres'\""` once; this image has `ssl = on`, so set `PGSSLMODE=disable` (the
`statement_count` test now refuses TLS by name). A server mutation worker builds its own copy of the tree (about 17 GB):
with `--jobs 2`, free about 40 GB first (`rm -rf target/debug/{deps,build,incremental}`), or use one job. Build with `CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
CARGO_PROFILE_TEST_DEBUG=0`. The spec ledger cites `CHANGELOG.md` by heading since FND-02, so a changelog entry no longer
moves a citation; `scripts/preflight.sh --quick` runs the build-free gates in seconds. `git stash` refuses to run while an
intent-to-add entry (`git add -N`) is in the index, and says only "not uptodate. Cannot merge": unstage it first. Never set
`CARGO_TARGET_DIR` for a `cargo mutants --jobs 2` run: both workers then build in one directory, block on its lock, and each
mutant reads `TIMEOUT` with only "Blocking waiting for file lock on build directory" in its log (15 of 19 on 2026-11-26); read a
TIMEOUT's log before counting it.
The disk allowance ended a session once (2026-11-22) and filled again on 2026-11-28: a `cargo mutants --jobs 2` run keeps two
full copies of the tree with their own targets (7 and 17 GB here), so a build in the main checkout beside it filled the disk
and five mutants failed to build, reported `unviable`: read an unviable mutant's log for "No space left on device" before
counting it. Delete `target/debug/{deps,build,incremental}` between big jobs, and never build two worktrees at once. Keep a session's own worktree outside the checkout: one under `.claude/worktrees/` is ignored by git
but was read by gates that walk the directory. `scripts/check_doc_versions.py` requires the README's TCK sentence to read
"**N of M MUST requirements pass and F fail**" and to agree with the badge.

## Where the rest went

Moved on 2026-11-29 (FND-10), verbatim: what the maintainer decided and what waits on the maintainer to
[`decisions.md`](decisions.md) (*Decisions the maintainer made* is there under that heading); the
environment, branches and waivers to [`environment.md`](environment.md); the release gotchas and lessons to
[`lessons.md`](lessons.md); *Next, in order*, *In flight outside this repository*, *Open engineering, not
committed* and *History* to [`handoff-history.md`](handoff-history.md). What is open is in
[`backlog/register.json`](backlog/register.json).

## Decisions the maintainer made

In [`decisions.md`](decisions.md#decisions-the-maintainer-made).
