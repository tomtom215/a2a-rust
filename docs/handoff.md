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

**2026-12-06: branch `claude/gallant-johnson-qmwmli` carries the prepared, unpublished 0.17.0 candidate. Not
qualified and not authorized for release: hosted qualification runs through its pull request, and merge, tag and
publication wait on the maintainer (D8).** PR 241 merged at `96513cbf` (H); `main` is `8b6cfe15`, a benchmark-bot
commit over H, and this branch contains it (`git merge-base --is-ancestor origin/main HEAD`). The maintainer
decided D1 to D8 on 2026-12-05 ([`decisions.md`](decisions.md#decisions-the-maintainer-made), quoted); what still
waits on the maintainer is *Waiting on the maintainer* there: the repository-settings proposal (D4, REL-3, REL-5)
and the final release decision (D8). Start at [`CLAUDE.md`](../CLAUDE.md). The packet's rows are `REL-1` to
`REL-5` and the `X4-N` rows they cite: `python3 scripts/check_backlog.py --show ID`.

- **Done on this branch, each commit's message carrying its evidence:**
  - `release.yml` publishes only the attested bytes (REL-2, D3): `scripts/release_publish.py` checks the five
    archives as a set (`scripts/release_archive.py`: contents, manifest, commit, dependencies, lockfile), then sends
    each attested archive's own bytes through crates.io's documented upload request with no `cargo publish`, reads
    the registry before and after, and refuses altered bytes, wrong metadata, an unreadable or unknown registry
    answer, a yanked version and another version. Its `--self-test` is a `ci.yml` gate; `ci.yml`'s package step and
    the release package job run `cargo package --locked` and the set check. RELEASING.md's manual first publication
    of `a2a-protocol-net` uses the same script, then an independent checksum read, then Trusted Publishing (D2);
  - the five published crates named throughout (REL-1); standalone PostgreSQL turn claims qualified (X4-37);
    X4-38's record corrected per D6, both CodeQL alerts left open;
  - 0.17.0 prepared (D1): versions, every tracked lockfile, the CHANGELOG section with *Upgrading*, *Highlights*,
    *Breaking Changes* and *Known Limitations*, the 0.16-to-0.17 upgrade page, the offline upgrade procedure in
    Operations, mixed-version durable writers and rolling upgrades stated unsupported, SECURITY.md, CITATION.cff,
    ROADMAP.md, STABILITY.md. The SLIMRPC binding is excluded (D5) and requires 0.17.
- **Since H, library source changes by two doc-comment version strings and one test**
  (`git diff 96513cbf..HEAD -- ':(glob)crates/*/src/**'`); manifests and lockfiles change by version only.

| Gate | Status at C | Evidence | Open, and whose |
|---|---|---|---|
| G00 baseline | PASS | H, R (`v0.16.0`, `334fa45c`), `main` `8b6cfe15` contained in C | none |
| G01 build | NOT RUN hosted | local at the release-prep tree: `preflight --full --jobs static-checks` and `--jobs doc` PASS, `--jobs package` PASS, `slimrpc-binding` (with the CI-pinned SPIRE) per the release-prep record in the pull request | hosted CI through the pull request |
| G02 provenance | the manifest is the branch's last commit | `python3 scripts/check_provenance_manifest.py <that commit>` | re-checked at the tagged commit by `release.yml` |
| G03 protocol | NOT RUN at C | H: TCK, Official TCK, ACTS and ITK succeeded; no protocol source changed H→C | hosted runs at C |
| G04 transport | NOT RUN at C | X4-38 probe (body cap, read timeout, depth 128); TimedBody bounds the read, not CPU time | hosted CI at C |
| G05 identity | NOT RUN at C | register X4-7/12/13; H CI | hosted CI at C |
| G06 durable | NOT RUN at C | H's PostgreSQL 16/18/19 legs; X4-37 on SQLite and PostgreSQL 16 | hosted CI at C |
| G07 fleet | EXCLUDED (D1) | mixed-version durable writers and rolling upgrades stated unsupported; offline procedure documented, not rehearsed with a real 0.16.0 binary | none for 0.17.0 |
| G08 security | UNRESOLVED (D6) | `Cargo.lock` dependencies equal to H's; CodeQL #237/#238 open by decision, rationale corrected in X4-38 | the maintainer |
| G09 SLIM | EXCLUDED (D5) | binding unpublished; RUSTSEC-2026-0620 pin and tests kept; reviews 2027-01-04 and 2027-01-10 | X-16 |
| G10 operational | NOT RUN at C | H's Soak run | hosted runs at C, artifacts through `check_obligations.py` |
| G11 package | PASS locally at 0.17.0 | five archives packaged `--locked`, set-checked and `check_release_tree.py vcs` ok at the release-prep commit; registry availability re-read in the final record | D2: net's first publication is the maintainer's |
| G12 workflow | proposal prepared | decisions.md, *Waiting on the maintainer*; nothing applied (D4) | the maintainer (REL-3, REL-5) |
| G13 documents | PASS locally | `check_release_tree.py` unreleased, prep, cadence and highlights ok at the release-prep commit | none |
| G14 mutation | DEFERRED | the maintainer's D7 | none |
| G15 approval | NOT RUN | | D8 |
| G16 post-publication | NOT RUN | | after publication |

- **Not verified here:** hosted CI at C; PostgreSQL 18/19 and the SQLite legs at C; `cargo deny` and
  `cargo semver-checks` locally (not installed; succeeded at H, whose library source and dependency lockfile
  entries C keeps); the live repository settings, the `crates-io` environment and the CodeQL alert pages (403); a
  real crates.io upload (forbidden by D3); an upgrade rehearsed with a real 0.16.0 binary.
- **The commits' authorship:** the maintainer as author with one `Signed-off-by`, by `scripts/commit.sh` under
  the rule in `CLAUDE.md`; not cryptographically signed. The certification is the maintainer's.

### First, next

1. Reconcile the pull request's hosted results against the gate table above (D7): the first genuine cause of a
   failure before any retry; the soak and third-party-peer artifacts through `check_obligations.py`.
2. The maintainer's D8 record: merge, tag (on the merge commit, RELEASING.md), `a2a-protocol-net`'s first
   publication, the settings in decisions.md. The CHANGELOG dates 0.17.0 2026-12-05, the preparation date;
   RELEASING.md does not say whether to re-date it if the tag lands later, so that is the maintainer's call.
3. Still owed and unchanged by this branch: the measurements X4-15 and X4-34 wait on, X4-16's hosted obligation
   records, X4-1's manifest at the final SHA, X4-26's proxy enforcement (prepared, not built), X4-37's step 6
   call graph, REL-4 (backlog, not blocking). Packages ready to start: `python3 docs/program/tools/plan_check.py . --next`.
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
