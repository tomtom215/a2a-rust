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

**2026-11-29: branch `claude/eager-knuth-smdpk4`, pushed on the maintainer's instruction with the commit that last
changed this file (the earlier push was `ff4efa3d`). No pull request and no hosted CI run yet.** Start at [`CLAUDE.md`](../CLAUDE.md), then [`program/README.md`](program/README.md) §6. The
review's packet, and which packages carry each item:
[`program/evidence/10-engineering-packet.md`](program/evidence/10-engineering-packet.md). What is open:
[`backlog/register.json`](backlog/register.json) (`python3 scripts/check_backlog.py`), not this file.

- **This round** (each commit's message has its evidence, failing first):
  - the review's source findings of `ff4efa3d`, X3-1 to X3-7 (local mutation runs bound to a fingerprint of the
    source and admitted by measured disk; no unviable grade without a compile error in its log, a killed linker
    being the machine's; test identities, not counts, with each leg's command checked; `commit.sh` refusing
    others' staged changes; the X2 and X3 findings in the register, executed or read-only; the drain check failing
    closed under the strict profiles);
  - the maintainer's approved AA22-C20 (SSE parsing to WHATWG §9.2.6, a full queue lossless with a bounded,
    reported overflow) and AA22-T5 with SPC-04 (unknown event kinds skipped, unknown enum values
    `ClientError::UnrecognizedValue`, the types closed); AA22-C14's WebSocket frames; DOC-03 (the binding's
    RUSTSEC-2026-0459 waiver: documents corrected, `package_binding.py --for-publish` refuses it until fixed or
    accepted);
  - FND-05's register and checker; FND-10 step 1 (this file split by rate of change);
  - devex: DVX-05 (`conformance::serve_on_loopback`; four examples no longer bind a probe, drop it and bind
    again), DVX-06 (`JsonRpcDispatcher` serves `/health`, `/ready`, `/load`, DEC-11), DVX-01
    (`ServeReport::into_result`, returning `io::Result<()>` because `ServeReport` is `#[must_use]`, and the
    `check_dropped_serve.py` gate), DVX-10 in part (`AgentCard::with_bearer_auth`, a supplied store adopting the
    handler's metrics, the discovery crate's docs.rs metadata, the facade's sentence, two outgrown documents);
    found doing it: the book's Production example had been refused by `build()` since the profile began to
    require turn claims (`a350a293`, now pinned by a test);
  - ENG-07: the lifecycle trace ([`program/evidence/12-lifecycle-trace.md`](program/evidence/12-lifecycle-trace.md))
    and its eleven findings closed, ten reproduced first (a blocking send's endings logged and announced as the
    store holds them, D2, D3, D11; one delivery id per ending, D10; an invalid transition failing the task, D1;
    an unattended cancel's untold ending and an ending cut off by shutdown each left a claim for the reaper, D4,
    D7; a remote cancel's cause reaching the turn, D5; an ending without an outbox queued in the task's lane,
    D6, so `CancelTask` no longer waits for the webhook; a turn that lost its claim not releasing the task's
    lease, D8, partial: closing it fully needs a lease generation, a schema migration), and D9 a documentation
    correction (the kept claim, not the lease, records an owed ending once the task is stored ended);
  - the maintainer's decisions of 2026-11-29 (`docs/decisions.md`), carried out: ENG07-D8 closed fully, a lease
    grant has a generation (SQLite and PostgreSQL migrations, interrupted migration, mixed versions and rollback
    qualified on both stores; the Production profile refuses a store that does not fence its grants, `ed1b9568`);
    X3-9's durability obligation under DurableProduction (the memory fallback keeps a delivery the outbox refused
    until the outbox takes it, same id), D6's lane qualified (bounded waiting, saturation, shutdown), DVX-10's
    conditions (`with_bearer_auth` never weakens a requirement; a shared store keeps the first handler's metrics)
    (`15814fec`); the D4 and D7 crash windows closed (`TurnClaimStore::release_unless_ended`; the owed marker taken
    before the Canceled write, `4632df75`), with the reaper scenarios run on PostgreSQL too (`dbffdd6a`);
  - the killed-replica test's load-sensitive failure separated: fixture defects fixed, and a product defect
    reproduced and fixed, the SQLite outbox's deferred transaction failing with SQLITE_BUSY (5) and
    SQLITE_BUSY_SNAPSHOT (517) under a concurrent writer, now `BEGIN IMMEDIATE` (`1adcaac5`; X3-10 revised,
    X3-11);
  - the pre-commit hook verifying a detached-worktree snapshot of the index, leaving the working tree untouched,
    and tested through `git commit` itself (`aba83764`); `run_postgres_suites.py` defaulting `PGSSLMODE=disable`;
  - found while verifying: CI's workspace clippy red again, 43 `large_futures` errors from one inline fold that
    only a workspace build's feature unification pushes past the bound (`fd2413d7`; per-crate clippy had passed);
    CI's workspace clippy red since `05eea6ef`; CI's PostgreSQL script missing a
    `#[path]`-included module; the pre-commit hook judging untracked files the commit does not hold; register
    citations FND-10's move broke (now `check_backlog` is in the quick tier, which the hook runs); the outbox's
    memory fallback sending without a delivery id (X3-9) and the killed-replica tests hanging when a pass ended
    short of its kill point (X3-10), both found as a load-dependent failure of one test (2 of 32, then 1 of 64,
    under 16 parallel jobs; 0 of 128 after).
- **Verification of record** (Rust 1.100.0, PostgreSQL 16, `CARGO_PROFILE_DEV_DEBUG=0` as CI):
  - at `fd2413d7`'s tree: the server crate, all features, 5262 of 5262 (nextest); every clippy command of
    `ci.yml`'s clippy job, 14, each exiting 0. At `1adcaac5`'s tree: the rest of the workspace, all features, 2970 of
    2970; CI's PostgreSQL script 15 targets and 38 modules each running at least one, exit 0 (run with
    `PGSSLMODE` unset, relying on the new default); `scripts/ci/test_pre_commit.py` 9 of 9 at `aba83764`. The
    preflight default tier was not run this round;
  - preflight default tier at `fa65979e`, invocation `672aeded`, clean tree: all features 8178 of 8178 and no
    default features 8146 of 8146, each by identity against its listing; 539 doctests; workspace clippy failed
    there (fixed in `a2140519`, both commands exiting 0 after);
  - after it, per change: the server crate 5243 of 5243 (`cd8d6514`'s tree, before doc and panic-path
    rewrites whose tests ran after); CI's PostgreSQL script on `39bc8096`'s tree, 125 passed, 0 failed, every one of
    its 15 targets and 33 modules running at least one (with `PGSSLMODE=disable`: the local server accepts
    TLS and `statement_count` refuses it, see *Environment facts*); the in-repo TCK on debug builds against
    echo-agent and the SUT, JSON-RPC, REST and WebSocket 21 of 21 and gRPC 20 of 20 (`2a6ecd19`); the book's
    doctests 352 passed, 4 ignored; the client 1610 of 1610 and the types 905 of 905 (`6efc60be`; the types
    906 of 906 at `28319443`); clippy on each changed crate under CI's feature sets;
  - `cargo semver-checks` 0.51.0, all features, against crates.io 0.16.0: types, client, server, sdk, 202 checks
    pass each, no semver update required (the additions are a variant of a `#[non_exhaustive]` enum each and one
    method);
  - mutation: the integrated diff `origin/main...b3442589` selects types 20, client 124, server 551, sdk 0,
    discovery 0 (695). Graded here: the client's 124 (`local.py`, fingerprinted): 94 caught, 26 unviable each with a compile error in its log, 4 survived, closed in `ba6454ed` (two killed by new tests, each checked by applying it by hand; two equivalent, their condition removed); types 20 earlier (18 caught, 2 unviable). The server's 551 are for CI's incremental gate.
- **Not verified here:** every workflow on GitHub (no run yet); Windows and macOS; `cargo-deny`; PostgreSQL other
  than 16; the Java and Go TCK peers; the fuzz targets; the live-model and load tests (they need a model or a
  release build); a rollback to 0.16.0 after the new release granted leases (unsupported).
- **What is built of the plan:** `python3 docs/program/tools/plan_check.py . --next`, not this file.

### First, next

1. A hosted run: a pull request with the `mutation-test` label, or `gh workflow run ci.yml --ref
   claude/eager-knuth-smdpk4`. Commits are the maintainer's, one sign-off, not cryptographically signed.
2. FND-13's hosted Accept checks; X2-25's `third-party-peer` job and X2-26's tests on the runners.
3. ENG-07 steps 2 to 6 (lifecycle consolidation, as the maintainer's directive of 2026-11-29 frames it: no second
   lifecycle framework); reconciling N1 to N7. (`scripts/preflight.sh` choosing the pinned toolchain itself: done
   2026-12-02, R-029.) Then ENG-04c, FND-10 steps 2 to 5, ENG-08.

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
