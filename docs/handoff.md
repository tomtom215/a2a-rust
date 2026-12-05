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

**2026-12-05: branch `claude/compassionate-archimedes-y6uwwt`, the outside review of 2026-12-03 (findings R-001 to
R-037) and the owner's decisions of 2026-12-03 on it worked through to a qualified checkpoint. Not complete, not
merged, nothing published.** Start at [`CLAUDE.md`](../CLAUDE.md), then [`program/README.md`](program/README.md) §6.
Where each finding stands is register row `X4-N` for R-0*N*: `python3 scripts/check_backlog.py --show X4-N`. Each row
keeps the finding's failure text (`scope`) and acceptance text (`acceptance`), its commits, and in `remains` what its
acceptance still asks. Not this file. What is kept where is
[`program/evidence/13-assurance-authorities.md`](program/evidence/13-assurance-authorities.md).

- **Done since 2026-12-03, each commit's message carrying its failing-first evidence and mutants:**
  - leases fenced by claim-store identity, not by a table's existence (X4-32);
  - cancel admission qualified at the interceptor boundary (X4-11);
  - a hard push-outbox quota per tenant and in total, refused not dropped, read from trigger-kept counts; a recording
    that could never fit is refused for good and fails its task under DurableProduction (X4-4, ADR 0058). The
    in-memory outbox was measured: about 15 times a row's counted bytes resident, and admission growing with its
    backlog; owed, in the row;
  - a killed processor's obligations recovered by another process (X4-5);
  - idempotency keys bound to an immutable request fingerprint that includes the authorization scope, checked at
    replay and at claim, on SQLite and PostgreSQL (X4-13);
  - scope exceptions bound to the exact head, base, diff and plan (X4-35); a plan over the hosted allowance runs as
    separately authorized parts, gathered and accounted as one plan (X4-14, X4-35; built, not run hosted);
  - every ending written outside a turn reserved before its write, through one step, `Ending` (ENG-07 step 4,
    X4-37); a claim-free cancel of a task stored `working` now leaves that reservation for the outbox worker
    instead of withdrawing it, since a stored status is not evidence that a turn runs (tested on the in-memory,
    SQLite and PostgreSQL stores with two replicas); the background processor's own endings told through the same
    step, and, with no outbox, an ending whose log append fails still sent to its webhooks (ADR 0037 decision 12);
  - DurableProduction refuses a handler without turn claims, or with claims that are not persistent or do not
    serve the reaper, the prerequisites of the recovery the profile claims; a CancelTask killed with SIGKILL at each
    point of its ending is finished by another process (X4-37, ADR 0037 decision 13);
  - a dispatch of one shard unpacks its lone report flat, which the aggregate gathered as none (seen in hosted pilot
    run 47418501886); `resume.py` now takes it, with zero-, one- and several-report self-test cases (X4-14); and a
    hosted shard's coloured build logs, which made the account refuse every unviable mutant, are read as text;
  - the handler in no module cycle with what it uses (ENG-07 step 6, X4-37), with no public API change
    (`cargo-semver-checks`), the SLIMRPC binding built and tested against it, and access to the handler's fields
    from outside it reviewed by compilation (E11);
  - the SLIMRPC binding's manifest pinned to the one `curve25519-dalek` its RUSTSEC-2026-0620 guard mirrors, so a
    dependent's own resolution is held as the lockfile holds the repository's; the maintainer's temporary
    RUSTSEC-2026-0620 exception in the binding's `deny.toml` and `osv-scanner.toml`, review by 2027-01-04, held to the
    pin and the guard by a test (X4-26);
  - the macOS failure at 27d29250 fixed at its cause: the proxy tests ran real sockets under tokio's auto-advancing
    paused clock; they run on real time now, and the negative control proves the request reached the executor and
    the proxy cut an idle connection, on both bindings (8351c0e0);
  - the gate prover's aggregate-step fixture pinned to the run id its reports name, with a mismatched-run case;
  - the failures of PR 241's hosted CI at 6982f4f6 that were this branch's, each fixed from its job's log (commit
    0e5e0045; one comment on the PR lists them all);
  - soak and third-party-peer obligations verified from what the jobs ran (X4-16);
  - frozen evidence held to its digests, and one place for each kind of state (X4-18);
  - the five-crate publication order, with packaging, features, SemVer and advisories checked (X4-26).
- **Verification of record:** the default-tier preflight whose sealed record names the pushed head, and that head's
  evidence manifest (merge base, diff, status, gates). Both are in the pull request's description. Per change: the
  commit messages.
- **Not verified here:**
  - hosted CI at any head after 27d29250, the last pushed before this file was written. At 27d29250, 86 check runs:
    all succeeded or were skipped but CodeQL (X4-38, open by decision), the two mutation checks (fail closed: no
    authorized shards) and Test (stable, macos-latest), whose cause is fixed in 8351c0e0;
  - the PostgreSQL and SQLite CI legs as CI runs them (their suites were run locally per change, as the commits say);
  - hosted soak and third-party-peer records (X4-16);
  - the live-model and readiness-bar tests;
  - PostgreSQL other than 16;
  - a mixed-version fleet.
- **The commits' authorship:** each carries the maintainer as author and one `Signed-off-by`, added by
  `scripts/commit.sh` under the maintainer's rule in `CLAUDE.md`. They are not cryptographically signed. That a
  sign-off certifies the change is the maintainer's to confirm; the DCO format check is not that certification.

### First, next

1. The hosted mutation pilot at 70dc2e16 ran and concluded INCOMPLETE (X4-14 has its runs, cost and outcomes; the
   evidence is that head's only). Its server shards of about 206 mutants could not finish in the 180-minute timeout;
   since dac8a28e each crate's shards are sized from its measured cost to half that timeout, and mutants build
   incrementally. The revised plan was reproduced planning-only; on 2026-12-05 the owner accepted it for bounded
   hosted qualification only: one server shard, then one client shard naming the first in `earlier_runs`, together
   at most six runner-hours, no retries, at a frozen head. The full plan is not authorized (X4-14). It ran at
   dc076abd: server shard 0/234 in 81.3 min and client shard 0/9 in 77.8 min, 0 missed, one server timeout; the
   second run's aggregate gathered the first's report without rerunning it, and the account stays INCOMPLETE. The
   owner accepted it as infrastructure qualification and authorized nothing further (decisions.md, 2026-12-05). Its
   timed-out mutant is killed by a direct assertion (27209da0) and the oversized job summary is bounded, the full
   account kept as an artifact (6398c433, not yet run hosted). Five performance options with their measurements
   (cold-worker preparation, relinking, cache reuse, the setup constant, within-shard resumption) are X4-14's
   remains, for the owner's decision; none is needed for bounded execution. Closing PR 241, the owner stopped there:
   no further shards, full mutation qualification deferred (not passed), and pre-merge mutation made opt-in
   (6f641f08: an unlabelled pull request skips the incremental jobs; `scripts/mutants/test_policy.py`). Still owed: the measurements X4-15 and X4-34 wait on, the hosted
   obligation records of X4-16, and X4-1's manifest checked at the final SHA.
2. Decided 2026-12-05 closing PR 241 (decisions.md): unkeyed sends stay compatible (X4-13), status.json and the
   register stay separate (X4-18), publication is deferred (X4-26), the reservation architecture is retained
   (X4-37), and no mutation check becomes mandatory.
   Decided 2026-12-04: X4-26's exception (added; remove it when the SLIM chain reaches `curve25519-dalek` 5.1.0 or
   later, and review it by 2027-01-04), and X4-14/X4-35's 39-entry E14 inventory (accepted as reviewed; a changed
   inventory needs review again; on 2026-12-05 the revised `resume.py` and `incremental.py` entries were approved as
   members of it). Whether `main` requires the `Mutation Testing (incremental)`
   check is a settings decision: read over REST on 2026-12-04, nothing on `main` is required. CodeQL's two critical
   `rust/unsafe-deserialization` alerts on `params_from_slice` are #237 and #238, open on `main` itself; the pull
   request's check reports them because it changed that file, not because it introduced them (an earlier note here
   and the pull request comment called them new). Their paths, types, bounds and dispositions are X4-38; the owner
   keeps both open, and dismissing either is the maintainer's. Publishing `a2a-protocol-net`, and then server and client, is
   the maintainer's act: RELEASING.md gives the order.
3. Prepared, not built (X4-26): strict-profile destination enforcement through a proxy, or a trusted-proxy
   requirement, each qualified separately.
4. ENG-07 step 4 (X4-37): accepted by the owner on 2026-12-05: the recoverable reservation protocol in place of a
   same-database transaction, for the configurations whose recovery prerequisites are enforced and whose behaviour is
   qualified; no cross-store transaction API. DurableProduction now requires persistent turn claims that serve the
   reaper, and a CancelTask whose process is killed is finished by another process on SQLite and PostgreSQL 16 (ADR
   0037 decision 13). Outstanding: PostgreSQL turn claims opened without a task store (`serves_the_reaper()`
   should answer false; not tested), step 6's call graph and touchpoint count, a mixed-version fleet. Delivery stays
   at least once; the derived delivery id is not exactly-once delivery.
5. What each X4 row's `remains` still asks, and the program's packages ready to start
   (`python3 docs/program/tools/plan_check.py . --next`).
6. A hand-applied mutation campaign runs in an isolated copy or a worktree of the tree, never in the checkout being
   worked on, one build at a time, and ends with the copy discarded and the checkout unchanged by SHA-256 manifest.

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
`statement_count` test now refuses TLS by name). A database that ran a development build keeps that build's push-outbox trigger bodies (ADR 0058): before
testing a change to them, `DROP FUNCTION IF EXISTS a2a_push_outbox_usage_count(), a2a_push_outbox_usage_move(),
a2a_push_outbox_usage_clear() CASCADE; DROP TABLE IF EXISTS a2a_push_outbox_usage;`. A server mutation worker builds its own copy of the tree (about 17 GB):
with `--jobs 2`, free about 40 GB first (`rm -rf target/debug/{deps,build,incremental}`), or use one job. Build with `CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0
CARGO_PROFILE_TEST_DEBUG=0`. `cargo-deny`, `cargo-hack` and `cargo-semver-checks` are not in the image; `cargo install --locked` them (the versions X4-26 names). The spec ledger cites `CHANGELOG.md` by heading since FND-02, so a changelog entry no longer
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
