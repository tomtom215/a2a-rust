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

**2026-12-03: branch `claude/compassionate-archimedes-y6uwwt`, the outside review of 2026-12-03 (findings R-001 to
R-037) worked through. No pull request and no hosted CI run.** Start at [`CLAUDE.md`](../CLAUDE.md), then
[`program/README.md`](program/README.md) §6. Where each finding stands is register row `X4-N` for R-0*N*
([`backlog/register.json`](backlog/register.json), `python3 scripts/check_backlog.py`): each row keeps the finding's
failure text (`scope`) and acceptance text (`acceptance`) verbatim, its commits, and in `remains` what its acceptance
still asks. Not this file.

- **Done in this round, each commit's message carrying its failing-first evidence and mutants:** the evidence gates the
  review found accepting empty, stale, other-platform or unviable evidence; the SSE parser's bounds and linear drain;
  the stream cursor; delegated budgets; cancel and its hook; the after-acceptance signal; owed endings; leases fenced by
  the claim; the push bound under DurableProduction; reservation before store; what a persistence failure does (X-10:
  an update the store did not take stops the run and fails the task, an ending not stored is left owed); one
  outbound-HTTP crate, `a2a-protocol-net`, for client and server (the copy check retired); one immutable mutation plan
  per base and head; tests that accepted any outcome made to assert the contract; the server's upward dependency
  cycles removed and the rest reviewed ([`program/evidence/11-complexity.md`](program/evidence/11-complexity.md)).
- **Verification of record:** the default-tier preflight on the commit that last changed this file; its verdict is
  `target/preflight/verdict.json` of that run, and the final report of the session names it. Per change, the commit
  messages.
- **Not verified here:** every workflow on GitHub; macOS and Windows; `cargo-semver-checks`, `cargo-hack` and
  `cargo-deny` (not installed in the session image); the live-model, soak and readiness-bar tests (they need a model
  server or a release build alone on the machine); PostgreSQL other than 16.
- **Unverified on GitHub:** the commits carry the maintainer's author and one `Signed-off-by`, added by
  `scripts/commit.sh` under the maintainer's rule in `CLAUDE.md`; they are not cryptographically signed. That the
  sign-off certifies the change is the maintainer's to confirm.

### First, next

1. The maintainer's decisions the register names (`needs_decision`): publishing `a2a-protocol-net` (X4-26; until it
   is published, client and server cannot be); the outbox quota under DurableProduction (X4-4, ENG07-D17); the stall
   on an outbox outage (X4-5, ENG07-D13); the cancel hook's contract (X4-11); a request fingerprint for idempotency
   keys (X4-13); mutation budgets and resume (X4-14), the label policy and head or merge ref (X4-35); the EXCLUDED
   reasons (X4-16); lease defaults and rollout (X4-32, ENG07-D16); retiring assurance volume (X4-18).
2. A hosted run of the branch: a pull request with the `mutation-test` label, or a dispatched `ci.yml`. It owes the
   measurements X4-14, X4-15 and X4-34 wait on, and X4-1's evidence manifest at the final SHA.
3. `pin-project-lite` 0.2.18 in `Cargo.lock` is yanked (also on `origin/main`): update it.
4. The shutdown refusal's two codes (X4-37's remains), then ENG-07 steps 4 and 6 to their end.

### Environment facts that still hold

The session image's `stable` is Rust 1.97.0. The toolchain CI lints with is the one `.github/ci-stable.txt` names (1.100.0
since FND-06, 2026-11-26). `scripts/preflight.sh` selects it through rustup when `RUSTUP_TOOLCHAIN` is unset (R-029,
2026-12-02), refuses another unless `PREFLIGHT_ANY_TOOLCHAIN=1`, and installs nothing: install it once with
`rustup toolchain install $(cat .github/ci-stable.txt) --profile minimal -c clippy -c rustfmt`. Other `cargo`
commands in a session still need `RUSTUP_TOOLCHAIN` set to it. `static-checks`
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
