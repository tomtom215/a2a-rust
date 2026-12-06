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

**2026-12-06: branch `claude/gallant-johnson-qmwmli` carries the prepared, unpublished 0.17.0 candidate, in pull request
244. Merge, tag and publication are not authorized (D8, reaffirmed 2026-12-06).** PR 241 merged at `96513cbf` (H); `main`
is `8b6cfe15`, a benchmark-bot commit over H, and this branch contains it (`git merge-base --is-ancestor origin/main
HEAD`). The maintainer decided D1 to D8 on 2026-12-05 and gave the final convergence decisions on 2026-12-06, both quoted
in [`decisions.md`](decisions.md#decisions-the-maintainer-made); what waits on the maintainer is *Waiting on the
maintainer* there. Start at [`CLAUDE.md`](../CLAUDE.md). The packet's rows are `REL-1` to `REL-7` and the `X4-N` rows
they cite: `python3 scripts/check_backlog.py --show ID`.

- **Done on this branch, each commit's message carrying its evidence:**
  - `release.yml` publishes only the attested bytes (REL-2, D3, accepted 2026-12-06): `scripts/release_publish.py`
    checks the five archives as a set (`scripts/release_archive.py`), sends each attested archive's own bytes through
    crates.io's documented upload request with no `cargo publish`, reads the registry before and after, and refuses
    altered bytes, wrong metadata, an unreadable or unknown registry answer, a yanked version and another version;
  - the five published crates named throughout (REL-1); standalone PostgreSQL turn claims qualified (X4-37); X4-38's
    record corrected per D6, both CodeQL alerts left open;
  - 0.17.0 prepared (D1), with the release notes corrected per the 2026-12-06 decision (webhook delivery at least once
    under one delivery id given the persistent stores, best effort outside them; 0.17 keys fingerprinted and 0.16 keys
    not; the RustSec floors scoped to the dependency graphs `check_advisory_floors.py` verifies). The dates stay
    2026-12-05 (the maintainer's choice);
  - the offline 0.16-to-0.17 upgrade rehearsed once with the 0.16.0 crates from crates.io (G07): what it covered and
    did not is the last paragraph of *Upgrade from 0.16 to 0.17* in `book/src/deployment/operations.md`;
  - X4-16 records the obligation identity mismatch (G10) without changing either script;
  - the dependency qualification of 2026-12-06 (REL-6, cutoff 2026-12-06T11:58:41Z): `hyper`, `h2`, `http` and `rustls`
    updated in the four lockfiles that hold them; `cargo-deny-action` 2.1.5, `setup-node` 7.2.0 and Grafana 13.3.2;
    the rand and hashbrown floor changes rejected, the anyhow floor kept, the rest deferred with a reason each; the
    PostgreSQL 18 failure on `7d4581ac` fixed (REL-7, a test's database name).
- **Since H, library source changes by two doc-comment version strings and two tests**
  (`git diff 96513cbf..HEAD -- ':(glob)crates/*/src/**'`); manifests change by version only, lockfiles by version and
  REL-6's four network crates.

Hosted results below are those of the pull request's runs at `1ded4c22` (C); the branch's last commit is the candidate,
and its own runs are in the pull request's checks.

| Gate | Status | Evidence | Open, and whose |
|---|---|---|---|
| G00 baseline | PASS | H, R (`v0.16.0`, `334fa45c`), `main` `8b6cfe15` contained in the candidate | none |
| G01 build | PASS hosted at C | `ci.yml` run 47587337828: every required job succeeded, the informational nightly skipped | the candidate's own run |
| G02 provenance | the manifest is the branch's last commit | `python3 scripts/check_provenance_manifest.py <that commit>` | re-checked at the tagged commit by `release.yml` |
| G03 protocol | PASS hosted at C | Official TCK 47587337804 (graded MUSTs at the floor, no failing pair), TCK 47587337827, ACTS 47587337937, ITK current-mount 47587337812. The full run's ungraded MUSTs, read from that run's report, are those `tck/untested-musts.toml` maps and those `official-tck-findings.md` §27 accounts for; the map is unchanged. The ITK `python_v10` baseline job is manual-only and was not run | none |
| G04 transport | CI PASS; semantic criteria partly evidenced | the CI legs; X4-38's probe (body cap, read timeout, depth 128). Residuals X4-2, X4-3, X4-6, X4-19, X4-30 are `partial`; no independent runtime proof | X4 follow-up; the alerts are G08 |
| G05 identity | CI PASS; semantic criteria partly evidenced | keyed replay, conflict and legacy keys on SQLite and PostgreSQL (`tests/idempotency_fingerprint.rs`) and in the G07 rehearsal; unkeyed sends answered as before (X4-13, 2026-12-05). Delegation residuals X4-7 and X4-12 are `partial` | X4 follow-up |
| G06 durable | CI PASS; semantic criteria partly evidenced | PostgreSQL 16, 18 and 19 legs, X4-37's refusal test on each; the SQLite legs; best effort stated separately in the CHANGELOG. Crash coverage at every cut point is not complete (X4-37 `partial`, steps 4 and 6) | X4 follow-up |
| G07 fleet | offline upgrade REHEARSED once; mixed versions EXCLUDED (D1) | SQLite and PostgreSQL 16, plain stores with tasks shared across callers; its record is in the pull request | tenant-aware and encrypted stores, isolated callers' leases, halt stores and audit chains not rehearsed |
| G08 security | UNRESOLVED (D6, 2026-12-06) | advisory floors and the SLIMRPC mitigation kept; CodeQL #237/#238 open | the maintainer |
| G09 SLIM | EXCLUDED (D5) | binding unpublished; RUSTSEC-2026-0620 pin and tests kept; reviews 2027-01-04 and 2027-01-10 | X-16 |
| G10 operational | VERIFIED for the synthetic merge `5f9d236f` only | soak 47587337830 and third-party peer 47587337827 through `check_obligations.py`; the head reads INCOMPLETE by X4-16's identity mismatch | VERIFIED against the real merge commit on `main` before the tag |
| G11 package | five archives PASS at C; consumer resolution PASS locally | `cargo package --locked`, the set check and `check_release_tree.py vcs` at C; an external consumer resolved all five from the unpacked archives by Cargo `[patch]` and the rest fresh from crates.io, built and ran. Registry resolution is impossible before publication (0.17.0 is unpublished and `a2a-protocol-net` does not exist) | the tag-built archives' checksums before net's publication; clean crates.io consumer builds after publication |
| G12 workflow | proposal prepared | decisions.md, *Waiting on the maintainer*; nothing applied (D4); the CLI binaries and the GHCR image excluded | the maintainer (settings, the two variables, REL-3, REL-5) |
| G13 documents | PASS locally | `check_release_tree.py` at the candidate | none |
| G14 mutation | DEFERRED | the maintainer's D7 | none |
| G15 approval | NOT RUN | | D8 |
| G16 post-publication | NOT RUN | | after publication |

- **Not verified here:** `cargo semver-checks` locally (not installed; succeeded hosted at C; `cargo deny` 0.22.3 was
  run locally for REL-6); the live
  repository settings, the `crates-io` environment and the CodeQL alert pages (403); a real crates.io upload (forbidden
  by D3); the tag-built archives (they will differ from C's local ones, whose checksums are reference only).
- **Seen while resolving a consumer:** a fresh resolution takes `rustls` 0.23.48, which deprecates
  `rustls::crypto::ring::default_provider` (used in `a2a-protocol-net` and in `a2a-protocol-server`'s TLS); the workspace
  lock holds 0.23.47. A deprecation warning, not an error; visible there only because the archives were patched in as
  paths. Deferred (REL-6).
- **The commits' authorship:** the maintainer as author with one `Signed-off-by`, by `scripts/commit.sh` under the rule
  in `CLAUDE.md`; not cryptographically signed. The certification is the maintainer's.

### First, next

1. Reconcile the candidate's own hosted runs in the pull request: the first genuine cause of a failure before any retry.
2. With the maintainer's confirmation of the protection and security dispositions, present the candidate for merge
   approval; integration is a merge commit only.
3. After the maintainer merges: reconcile the real merge commit on `main`, its tree and its hosted results; run
   `check_obligations.py fetch` and `verify` against it for both obligations (G10 VERIFIED before the tag). Before asking
   for tag approval: the provenance manifest, the signer configuration, registry availability, the release controls and
   the two variables. After the tag: the tag-built archives' identities and checksums before net's first publication.
4. Still owed and unchanged by this branch: the measurements X4-15 and X4-34 wait on, X4-1's manifest at the final SHA,
   X4-26's proxy enforcement (prepared, not built), X4-37's step 6 call graph, REL-4 and REL-5 (follow-up), the
   recorder's pull-request identity (X4-16, after 0.17.0). Packages ready to start:
   `python3 docs/program/tools/plan_check.py . --next`.
5. A hand-applied mutation campaign runs in an isolated copy or a worktree, never in the checkout being worked on, and
   ends with the checkout unchanged by SHA-256 manifest.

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
