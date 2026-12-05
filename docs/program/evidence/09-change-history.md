<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# 09. Change history: where change costs (ENG-04b)

Generated from `docs/program/evidence/metrics/change-history.json`, which
`python3 scripts/metrics/change_history.py --since 2026-01-01 --top 15` wrote at
`c9e078986466`. Regenerate both together; the tables below are that file's,
not counted by hand. Advisory: no gate reads them.

**Method.** `git log --no-merges -M` (renames followed) since 2026-01-01:
2780 commits, of which 276 are *fix-linked* (the
subject or body names a finding id this repository uses, or the subject starts
with "Fix"): a proxy for defect work, not a bug count. Pairs of files that
change together are counted over commits touching at most
12 files; 447
larger commits (mass formatting, regeneration) and
68 bot commits are left out of them.
`b_given_a` is the share of `a`'s commits that also change `b`.

## Production Rust most often changed

| File | Commits | Fix-linked |
|---|---:|---:|
| `crates/a2a-protocol-server/src/builder.rs` | 88 | 25 |
| `crates/a2a-protocol-server/src/dispatch/websocket.rs` | 72 | 9 |
| `crates/a2a-protocol-server/src/handler/messaging/mod.rs` | 61 | 8 |
| `crates/a2a-protocol-server/src/lib.rs` | 61 | 9 |
| `crates/a2a-protocol-server/src/handler/mod.rs` | 60 | 13 |
| `crates/a2a-protocol-server/src/handler/event_processing/sync_collector.rs` | 57 | 9 |
| `crates/a2a-protocol-server/src/dispatch/axum_adapter.rs` | 56 | 10 |
| `crates/a2a-protocol-server/src/streaming/event_queue/in_memory.rs` | 55 | 5 |
| `crates/a2a-protocol-server/src/store/task_store/mod.rs` | 47 | 13 |
| `crates/a2a-protocol-client/src/transport/websocket.rs` | 47 | 4 |
| `crates/a2a-protocol-server/src/store/task_store/in_memory/mod.rs` | 46 | 13 |
| `crates/a2a-protocol-types/src/lib.rs` | 46 | 10 |
| `crates/a2a-protocol-server/src/store/mod.rs` | 44 | 12 |
| `crates/a2a-protocol-server/src/handler/push_config.rs` | 43 | 3 |
| `crates/a2a-protocol-client/src/builder/mod.rs` | 42 | 10 |

## Documents most often changed

| File | Commits | Fix-linked |
|---|---:|---:|
| `CHANGELOG.md` | 758 | 117 |
| `docs/handoff.md` | 509 | 59 |
| `README.md` | 156 | 14 |
| `book/src/reference/configuration.md` | 107 | 29 |
| `book/src/reference/api-reference.md` | 101 | 18 |
| `ROADMAP.md` | 99 | 16 |
| `docs/compliance/spec-ledger.md` | 85 | 2 |
| `book/src/reference/benchmarks.md` | 73 | 0 |

## Files that change together

| a | b | Together | b given a | a given b |
|---|---|---:|---:|---:|
| `CHANGELOG.md` | `docs/handoff.md` | 161 | 0.212 | 0.316 |
| `CHANGELOG.md` | `docs/compliance/spec-ledger.json` | 159 | 0.21 | 0.434 |
| `docs/compliance/spec-ledger.json` | `docs/handoff.md` | 111 | 0.303 | 0.218 |
| `docs/compliance/spec-ledger.json` | `docs/compliance/spec-ledger.md` | 43 | 0.117 | 0.506 |
| `CHANGELOG.md` | `docs/compliance/spec-ledger.md` | 31 | 0.041 | 0.365 |
| `docs/compliance/spec-ledger.md` | `docs/handoff.md` | 26 | 0.306 | 0.051 |
| `CHANGELOG.md` | `docs/adopter-audit-2026-09-22.md` | 26 | 0.034 | 0.565 |
| `CHANGELOG.md` | `book/src/deployment/observability.md` | 25 | 0.033 | 0.446 |
| `.github/workflows/ci.yml` | `scripts/prove_gates_fail.sh` | 24 | 0.174 | 0.324 |
| `CHANGELOG.md` | `book/src/reference/changelog.md` | 23 | 0.03 | 0.46 |
| `CHANGELOG.md` | `docs/v0.9.0-post-release-review.md` | 21 | 0.028 | 0.333 |
| `docs/compliance/control-map.md` | `docs/compliance/controls.toml` | 20 | 0.588 | 0.588 |

## What this says, and does not

- The spec ledger was the most coupled file in the repository: it changes in
  a large share of the changelog's commits and of the handoff's, almost
  always for line numbers that moved. FND-07 (2026-11-28) removed the line
  numbers; this table predates it, and its effect shows only in history
  written after.
- `builder.rs` is the most changed production file, and the most
  fix-linked, which supports ENG-09's simplification of configuration and
  the builder; `dispatch/websocket.rs`, `handler/messaging/mod.rs`,
  `sync_collector.rs` and the in-memory event queue follow, the packet's
  hotspot candidates (ENG-07, ENG-08).
- Not measured here: complexity (ENG-04a needs a Rust-aware analyzer; none
  was run), change amplification per kind of work, and CI cost (ENG-04c).
  A commit count weighs a one-line fix and a rewrite alike.
