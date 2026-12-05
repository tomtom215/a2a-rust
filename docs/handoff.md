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

**2026-12-05: branch `claude/gallant-johnson-qmwmli`, the release-engineering packet of 2026-12-05 worked to an
unpublished candidate. Not ready for release authorization; nothing tagged or published.** PR 241 merged at
`96513cbf` (H); `main` is `8b6cfe15`, a benchmark-bot commit over H that changes only two book files. Start at
[`CLAUDE.md`](../CLAUDE.md). The packet's rows are register rows `REL-1` to `REL-4` (P241-01 to -03, and the
adopter script) and the `X4-N` rows it cites: `python3 scripts/check_backlog.py --show ID`. What waits on the
maintainer is [`decisions.md`](decisions.md), *Waiting on the maintainer*, the first entry.

- **Done on this branch, each commit's message carrying its evidence:**
  - `release.yml` publishes only the attested bytes: `scripts/release_publish.py` checks the five archives as a set
    (`scripts/release_archive.py`), then sends each attested archive's own bytes through crates.io's documented
    upload request, with no `cargo publish` (which packages again: the maintainer's D3), reads the registry before
    and after, refuses a yanked version, other bytes, an answer about another crate or version and any answer it
    cannot read, retries an upload only after a read shows the version absent, and never yanks or unyanks
    (P241-02, REL-2). Its `--self-test` is a `ci.yml` gate; `prove_gates_fail.sh` proves it can fail. The package
    job and `ci.yml`'s package step run `cargo package --locked` and the same set check;
  - RELEASING.md and the other current documents name the five published crates (P241-01, REL-1), with the
    owner's first publication of `a2a-protocol-net` as a prerequisite;
  - standalone PostgreSQL turn claims qualified: DurableProduction refuses them and builds with the task store's
    own (X4-37, PostgreSQL 16); X4-38's second-path inspection completed, with a deep-nesting probe on both HTTP+JSON
    dispatchers and a proposed dismissal rationale per alert.
- **The candidate (C) is this branch's head.** From H it changes scripts, workflows, documents and one test; no
  library source and not `Cargo.lock` (`git diff --stat 96513cbf..HEAD`).

| Gate | Status at C | Evidence | Open, and whose |
|---|---|---|---|
| G00 baseline | PASS | H, R (`v0.16.0`, `334fa45c`), `main` read 2026-12-05; local tree clean | none |
| G01 build | NOT RUN hosted | H: CI run 47562917137, every job succeeded. C, local: CI's static-checks job, every gate PASS at `38dae10a` (`scripts/preflight.sh --full --jobs static-checks`, its sealed record checked; the later commits change documents only); at `917c3c06` with 1.100.0, the two clippy legs that compile the new test (`-p a2a-protocol-server --features postgres`, `--workspace --all-features`, `--all-targets -D warnings`) and the package job's `cargo package --workspace …`, each exit 0 | a pull request or a `ci.yml` dispatch at C (the maintainer's; a push to a `claude/` branch runs nothing) |
| G02 provenance | NOT RUN | the manifest is regenerated last, after the version bump (RELEASING.md) | the release-prep commit, after D1 |
| G03 protocol | NOT RUN at C | H: TCK, Official TCK, ACTS and ITK runs succeeded at H (run ids under `actions/runs?head_sha=96513cbf…`); no protocol source changed H→C | hosted runs at C |
| G04 transport | NOT RUN at C | X4-38 probe (body cap, read timeout, depth 128, both dispatchers); X4-2/3/6/19/30 not re-examined this session | hosted CI at C |
| G05 identity | NOT RUN at C | register X4-7/12/13; H CI | hosted CI at C |
| G06 durable | NOT RUN at C | H's PostgreSQL 16/18/19 legs succeeded; X4-37's refusals and SIGKILL recovery (SQLite, PostgreSQL 16); standalone PostgreSQL claims, PostgreSQL 16 here | hosted CI at C |
| G07 fleet | N/A if excluded | mixed-version fleets are not qualified (X4-37) | D1: say unsupported in the notes |
| G08 security | BLOCKED | `Cargo.lock` equal to H's, where CI, OSV-Scanner and CodeQL runs succeeded; CodeQL #237/#238 open, rationale drafted (X4-38); alert pages 403 to the session | D6 |
| G09 SLIM | N/A if excluded | binding unpublished; RUSTSEC-2026-0459 (window ends 2027-01-10) and -0620 (review 2027-01-04) waived | D5 |
| G10 operational | NOT RUN at C | H's Soak run succeeded | hosted runs at C |
| G11 package | NOT RUN at the release version | at `917c3c06`, before the version bump, all five archives packaged and verified (exit 0); registry read 2026-12-05 22:19 UTC: 0.16.1 and 0.17.0 absent for all four published crates, `a2a-protocol-net` does not exist; v0.16.0's registry bytes equal its attested bytes; net has no SemVer baseline | D2 |
| G12 workflow | BLOCKED | P241-01 and -02 fixed and gated (REL-1, REL-2); protection unreadable (REL-3) | D4 |
| G13 documents | NOT RUN | the five-crate corrections done; release notes not written: the CHANGELOG's *Unreleased* has no `### Breaking Changes` | D1, then the release-prep commit |
| G14 mutation | DEFERRED | the owner's decision of 2026-12-05 | none |
| G15 approval | NOT RUN | | D8 |
| G16 post-publication | NOT RUN | | after publication |

- **Not verified here:** hosted CI at C (none ran); the PostgreSQL and SQLite legs at C except the new test
  (PostgreSQL 16); PostgreSQL other than 16 for it; `cargo deny` and `cargo semver-checks` locally (not
  installed; their jobs succeeded at H, whose lockfile and library source C keeps); the live repository settings, the `crates-io`
  environment and the CodeQL alert pages (403); a mixed-version fleet.
- **The commits' authorship:** the maintainer as author with one `Signed-off-by`, by `scripts/commit.sh` under
  the rule in `CLAUDE.md`; not cryptographically signed. The certification is the maintainer's.

### First, next

1. The maintainer's decisions D1 to D8 (decisions.md, the first entry). The release-prep commit, and all
   that follows it, waits on D1.
2. Then, on this branch or one from it: the release-prep commit (versions, the CHANGELOG section with its
   `### Highlights` and `### Breaking Changes`, the provenance manifest last), and hosted CI at its head through a pull request.
3. Still owed and unchanged by this branch: the measurements X4-15 and X4-34 wait on, X4-16's hosted obligation
   records, X4-1's manifest at the final SHA, X4-26's proxy enforcement (prepared, not built), X4-37's step 6
   call graph and a mixed-version fleet, REL-4. Packages ready to start: `python3 docs/program/tools/plan_check.py . --next`.
4. A hand-applied mutation campaign runs in an isolated copy or a worktree, never in the checkout being worked
   on, and ends with the checkout unchanged by SHA-256 manifest.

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
