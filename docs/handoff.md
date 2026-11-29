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

**2026-11-29: branch `claude/eager-knuth-smdpk4`, pushed by the maintainer's instruction on 2026-11-29 at
`ff4efa3d` (80 commits on `main`); the commits after it are this round's and are pushed when the maintainer says.
No pull request and no hosted CI run yet.** Start at [`CLAUDE.md`](../CLAUDE.md), then
[`program/README.md`](program/README.md) §6. The review's packet, and which packages carry each item:
[`program/evidence/10-engineering-packet.md`](program/evidence/10-engineering-packet.md). What is open:
[`backlog/register.json`](backlog/register.json) (`python3 scripts/check_backlog.py`), not this file.

- **This round** (each commit's message has its evidence, failing first): the review's source findings of
  `ff4efa3d`, X3-1 to X3-7 (local mutation runs bound to a fingerprint of the source and admitted by measured disk;
  no unviable grade without a compile error in its log, and a killed linker is the machine's; test identities, not
  counts, with each leg's command checked; `commit.sh` refuses others' staged changes; the X2 and X3 findings in the
  register with executed or read-only verification; the drain check fails closed under the strict profiles);
  the maintainer's approved AA22-C20 (SSE parsing to WHATWG §9.2.6, a full queue lossless with a bounded, reported
  overflow) and AA22-T5 with SPC-04 (unknown event kinds skipped, unknown enum values `ClientError::UnrecognizedValue`,
  the types closed), AA22-C14's WebSocket frames, DOC-03 (the binding's RUSTSEC-2026-0459 waiver: documents
  corrected, `package_binding.py --for-publish` refuses it until fixed or accepted); FND-05's register and checker;
  FND-10 step 1 (this file split by rate of change).
- **The maintainer's decisions of 2026-11-29:** AA22-C20 and AA22-T5 approved; NEW-f-4 stays partial (reuse
  `HttpPushSender::with_allowed_hosts`; network policy is ENG-08's); DOC-03 as above; X2-23's conservative retry
  kept; X2-27's direct-admission refusal approved. The log: [`decisions.md`](decisions.md).
- **Verification of record** (Rust 1.100.0, PostgreSQL 16): preflight default tier last at `20f0cb15` (6 of 6
  gates; 8157 and 8125 tests by identity, re-checked on 2026-11-29 with the new identity comparison). Since, per
  change: the client crate 1610 of 1610 (`6efc60be`); the types crate 905 of 905; the server's lease, kill and
  outbox tests with PostgreSQL; clippy on each changed crate under the feature sets CI checks. The `build()`
  refactor's 32 mutants: 22 caught, 3 unviable with a compile error, 0 missed; 6 decided by the machine (4 a full
  disk, 2 a killed linker), not re-run here, for CI's incremental gate.
- **Not verified here:** the preflight default tier on this round's commits; Windows and macOS; every workflow on
  GitHub (no run yet); `cargo-deny`; PostgreSQL other than 16; the Java and Go TCK peers; the fuzz targets; a
  rollback to 0.16.0 after the new release granted leases (unsupported). The mutation denominator of the
  integrated diff is to be re-derived (`cargo mutants --list --in-diff`), not the 557 of `11943756`.
- **What is built of the plan:** `python3 docs/program/tools/plan_check.py . --next`, not this file.

### First, next

1. The preflight default tier on the round's last commit, then the maintainer's push and a hosted run (a pull
   request with the `mutation-test` label, or `gh workflow run ci.yml --ref claude/eager-knuth-smdpk4`). Commits
   are the maintainer's, one sign-off, not cryptographically signed.
2. FND-13's hosted Accept checks; X2-25's `third-party-peer` job and X2-26's tests on the runners.
3. ENG-07 from the lifecycle trace (terminal effects decided in one place), then ENG-04c, FND-10 steps 2 to 5,
   ENG-08.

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
