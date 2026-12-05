<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

> **Frozen on 2026-12-04 (X4-18).** Not maintained. The packet (§2) is kept here once, verbatim, as historical
> evidence; `frozen.json` beside this file holds its digest. Current status is not kept here: a program package's
> is in [`status.json`](../status.json), a finding's in [`docs/backlog/register.json`](../../backlog/register.json)
> (`python3 scripts/check_backlog.py --show ID` prints either). §1 is the reconciliation as it stood on 2026-12-03.

# E10: the engineering-excellence packet of 2026-11-27, reconciled

The packet an outside reviewer wrote against `claude/keen-volta-gl3nc2` at `dd9d8e76`, which the maintainer
approved as the direction, is kept verbatim below (§2). Its `ENG-*` identifiers are references, not a second
tracker (its own §0): the work is done in the program's packages, and this table says which, and where each
stands. Status is the package's in [`status.json`](../status.json); a cell that says more is a claim checked
in the commit it names.

## 1. Reconciliation (2026-11-28, corrected 2026-12-03)

The outside review of 2026-12-03 (findings R-001 to R-037) is in the register
([`docs/backlog/register.json`](../../backlog/register.json)): finding R-0*N* is row `X4-N`, which keeps the
finding's failure text (`scope`) and acceptance text (`acceptance`) verbatim and says what remains. A
narrower row a finding touches (ENG07-D13, ENG07-D17, BL-050, N-3, X-10) is named in its note, and closes
nothing of the finding by itself. Status is the register's alone.

| Packet | Program packages | State |
|---|---|---|
| ENG-01 | COR-08, COR-09, X2 rows | built on `claude/keen-volta-gl3nc2`; X2-23 to X2-27 fixed on `claude/eager-knuth-smdpk4` (X2-27's admission refusal awaits the maintainer) |
| ENG-02 | ENG-02b/02c (X2-17), D-2 | built; the strict profiles also need turn claims and a store that lists its parked tasks (X2-24) |
| ENG-03 | FND-13, FND-08, FND-09 | FND-08 done; FND-13 partial (items 1 to 6 built, its hosted Accept runs not run); FND-09 partial |
| ENG-04 | 04b: `09-change-history.md`; 04a: `11-complexity.md`; 04c | 04a and 04b done (fan-in, fan-out, cycles, API surface not measured); 04c not started |
| ENG-06 | FND-07, FND-08, FND-12 | FND-07 done and its ordinal citations replaced; local mutation accounting (`scripts/mutants/local.py`); FND-12 not started |
| ENG-09 | DVX-08 and the builder | `build()`'s checks extracted (`55bf0089`, 54 to 38) |
| ENG-05 | FND-05, FND-10 | FND-05 built (`ff4efa3d`, `4f9d36b0`; partial only for the pull request's counts); FND-10 step 1 (`be9ec195`) |
| ENG-07 | COR packages | step 1 done (the lifecycle trace, [E12](12-lifecycle-trace.md)); its eleven findings closed (register `ENG07-D1` to `-D11`; D8 by the lease generation, `ed1b9568`). Step 3: one constructor for the `failed` status (`e82bc9a0`) and the `canceled` one (`70895f7d`), one decision for every ending write (`d9b2ac11`). Step 4, what a persistence failure does: an update the store did not take stops the run and fails the task, and an ending not stored is left owed (X-10, `a2ffc084`); the residuals `ENG07-D12` to `-D17` (D13, D16, D17 partial). Step 5: a lease grant fenced by the granting send's claim (`6b2a3cfa`, D16). Step 6: the dependency cycles through `error`, `streaming::sse` and the send path removed, the rest reviewed ([E11](11-complexity.md) *Dependency direction*). No single transition authority across every path yet (X4-37) |
| ENG-08 | DVX, SWM packages | 08b: the outbound proxy, connector and root store written once, in `crates/a2a-protocol-net`, for client and server, and the copy check removed (`6dc6584e`; publishing the crate is the maintainer's decision, X4-26). 08c: the examples share one card-URL helper and one telemetry start-up (`677d783a`, `9ba58610`). 08a not started |
| ENG-10 to ENG-17 | COR, DVX, OBS, PRF, SCL, SPC, SWM packages | SPC-04 partial (`6efc60be`); see `plan_check.py --next` |
| ENG-18 | §6 of the program README | the session protocol |

The decisions the packet's §"Maintainer decisions" lists are the maintainer's; the ones taken are in
[`docs/handoff.md`](../../handoff.md) *Decisions the maintainer made*, and D-3 to D-6 are written out in
[`08-external-review-triage.md`](08-external-review-triage.md) §8a.

## 2. The packet, verbatim


# a2a-rust — Engineering excellence and implementation packet

**For the maintainer and the ongoing Claude engineering session**  
**Purpose:** increase the rate of *correct, verified engineering progress* while reducing unnecessary inference, rework, CI consumption, architectural duplication and documentation maintenance.  
**Review anchor:** `claude/keen-volta-gl3nc2` at [`dd9d8e76201694bc1070ed9c5774320021062cdc`](https://github.com/tomtom215/a2a-rust/tree/dd9d8e76201694bc1070ed9c5774320021062cdc), based on `main` at `f3d2c420acd5c30518e9a7be877c08f258e58c77`. The ongoing session reports additional local commits, including `cbfb2b77`; they were not available to the reviewer. Reconcile this packet with the actual local HEAD before editing.

## 0. Execution directive — read this first

**Attack as many work packages in this packet as possible, in the ongoing session. This is a continuous execution program, not a series of separate Claude sessions or one-PR-per-package assignments.** Do not stop after completing the first package, ask the maintainer to start a new session for the next one, or artificially cap the number of findings you address. Use the existing program's dependency graph, take the next ready package, and continue. Where packages are independent, work on them in parallel if the environment supports it; coordinate shared files, build directories, disk space and integration. Where packages share a root cause, solve them together.

The packages below are units of implementation, review and evidence, **not PR boundaries**. Keep changes coherent and commits reviewable. Combine related implementation, tests, documentation and evidence changes. A consolidated PR may contain many packages; do not manufacture separate branches, PRs or sessions simply because the packet uses separate IDs. Retain the maintainer's explicit authority over pushing, opening PRs, merging, release tags, publication and repository settings. If a truly incompatible change or an external dependency blocks one package, document the blocker and continue with other ready work. Do not silently drop it.

Do not supply time estimates, effort estimates, story points, sprint plans, staffing plans or proposed session counts. Priorities and dependencies describe risk and logical execution order, not scheduling estimates. Measure actual observed CI, build, test and inference-related costs where useful; do not predict completion dates.

### Objective and non-negotiable rules

- Prefer correctness by construction over repeatedly adding checks around fragile implementations.
- Preserve security, isolation, correctness, public compatibility, conformance, mutation enforcement and release evidence. Replacing a gate with a stronger guarantee is welcome; weakening it to obtain green CI is not.
- Remove unnecessary duplication, state, abstractions, historical prose and manual synchronization. Do not add bureaucracy, architectural frameworks, arbitrary numerical targets or elaborate new tooling without evidence of value.
- Reproduce defects before fixing them. Use deterministic race tests and real persistence where the defect concerns distributed behavior. Distinguish a source-derived finding from a reproduced failure; investigate uncertain findings and close disproven ones with evidence.
- Do not equate passing tests, high coverage, a green job or a large number of gates with complete correctness. Check test selection, configuration, execution, evidence and artifact completeness.
- Respect the existing repository rules in `CLAUDE.md`, `CONTRIBUTING.md`, `STABILITY.md`, `SECURITY.md`, `PROVENANCE.md`, the program and relevant ADRs. Preserve truthful human review and DCO certification; do not fabricate approval or evidence.
- Avoid unrelated feature expansion. The work here improves the engineering system and existing capabilities. New functionality is justified only when it closes a specific gap or reduces complexity.
- Keep going through ready work. Escalate only consequential choices that genuinely require maintainer authorization, such as a compatibility break, an external settings change or a support commitment. Choose conservative compatible defaults otherwise.

### Entry procedure

Read sections 0–2 once to obtain the execution policy and queue. Read the relevant package sections as you work through the queue; this packet is a reference for many changes, not additional permanent agent context to load on every edit.

1. Establish exact local HEAD, working-tree/index state, unpushed commits and `origin/main`/merge base. Do not discard the ongoing agent's work or overwrite another agent's edits. Read the current handoff, the relevant current plan/status and the previous local verification evidence.
2. Reconcile this packet with `docs/program/README.md`, `docs/program/status.json`, `docs/program/plan/`, the current findings registers, and `python3 docs/program/tools/plan_check.py . --next`. Reuse existing FND/COR/DVX/OBS/PRF/SCL/SPC packages when they cover a requirement. The `ENG-*` identifiers below are packet references, not a competing roadmap or a mandate to create a parallel tracker.
3. Mark completed work only when the current local tree satisfies the actual acceptance conditions. Report what is already fixed, what needs stronger tests, what is open, what is disproven and what requires a decision. A partial mitigation is not a closed finding.
4. Begin with the current branch's correctness blockers and clear CI defects. Start the low-cost simplifications and measurement baseline alongside them when independent. Execute ready work continuously; do not wait for a final report to start another ready package.
5. Keep evidence concise and reusable. The actual tests, commands, results, commit identity, benchmark data and source changes are the record; avoid restating them in multiple prose documents.

## 1. Evidence and limits of the review

The reviewer inspected the complete tracked Git tree, selected Rust implementation and test files, manifests, CI workflows, documentation, existing plans and historical CI records. The review did not execute Rust tests, benchmark the current branch, calculate AST-based complexity for every function or mine the complete Git history. Runtime risks therefore require failing-first tests. Inventory and source findings are anchored to the remote commit above, not the unpushed local work.

### Verified inventory at the review anchor

| Item | Observed value |
|---|---:|
| Tracked files | 3,785 |
| Rust files in the server crate, including tests | 1,136 |
| Rust files under the five core crates' `src/` trees, including inline and sibling tests | 1,056 |
| Server Rust file bytes, including tests and inline documentation | 11,915,861 |
| Client Rust file bytes, including tests and inline documentation | 2,932,130 |
| Files under `scripts/` | 295 |
| Workflow YAML files | 21 |
| Existing entries in `.file-length-baseline` | 82 (78 Rust, 2 Python, 2 shell) |
| Root README | 568 lines; ~5,240 whitespace-delimited words; 11 badges |
| `docs/handoff.md` | 1,549 lines; ~22,000 whitespace-delimited words |
| `CHANGELOG.md` | 1,018,289 bytes |
| `book/src/SUMMARY.md` | 223 chapter links |
| `book/src/` | 224 Markdown files |
| `.github/workflows/ci.yml` | 1,532 lines, of which 835 are full-line comments |
| `.github/workflows/mutants.yml` | 1,850 lines |

These are observations, not quality scores. Recompute them at the actual baseline. In particular, do not treat Rust file bytes as executable LOC, comments as inherently bad, or test volume as proof of correctness.

### Existing evidence to build on, not repeat

- [`docs/program/evidence/07-engineering-system.md`](https://github.com/tomtom215/a2a-rust/blob/dd9d8e76/docs/program/evidence/07-engineering-system.md), especially A4 (maintenance burden), B8 (structural hot spots), B9/B10 (change touch points). Historical measurements in that document must be revalidated at current HEAD.
- [`docs/program/plan/fnd-foundation.md`](https://github.com/tomtom215/a2a-rust/blob/dd9d8e76/docs/program/plan/fnd-foundation.md), particularly FND-04/05/06/07/08/09/10/12.
- Existing developer experience, observability, performance, scale and protocol workstreams under `docs/program/plan/`. Extend their acceptance criteria when necessary; do not create duplicate packages.
- [`docs/readiness-bar.md`](https://github.com/tomtom215/a2a-rust/blob/dd9d8e76/docs/readiness-bar.md), `book/src/reference/{support-matrix,qualification-matrix,conformance-statement}.md`.
- Current branch review and agent responses: COR-08/09, X2-4/5/6 and reported local fixes X2-8/9/10/12/13; reconcile exact current identifiers and state.

## 2. Execution queue and dependency map

The queue is deliberately broad. Execute all ready packages possible, not just one selected package. Reorder independent work when that reduces rework, avoids repeated builds, or resolves a dependency. Do not postpone the whole program until a distant refactor or maintainer decision is settled.

| Packet | Priority | Scope | Existing program alignment / dependency |
|---|---|---|---|
| ENG-01 | P0 | Current branch correctness and safe upgrade | COR-08/09, X2 findings, FND-06/09; first priority |
| ENG-02 | P0 | Truthful durability, storage capabilities and readiness | Extend existing COR/DVX/SCL work; independent of most documentation work |
| ENG-03 | P0 | Trustworthy, selective and economical CI | FND-04/06/08/09; previous CI engineering findings |
| ENG-04 | P1 | Reproducible complexity and change-cost baseline | Informs ENG-07/08/09/10, can start alongside fixes |
| ENG-05 | P1 | One source of truth for engineering knowledge | FND-01/05/07/10/12; enables all subsequent work |
| ENG-06 | P1 | Reduce verification-system duplication and false assurance | FND-07/08/09/12; coordinate with ENG-03/05 |
| ENG-07 | P1 | Canonical task lifecycle and event persistence | ENG-01 invariants and focused regression tests first |
| ENG-08 | P1 | Canonical transport behavior and outbound networking | Establish equivalence contracts before extraction |
| ENG-09 | P1 | Simplify configuration, builder and API surface | ENG-02 capability model; preserve compatible API |
| ENG-10 | P1 | Store contracts and module dependency direction | ENG-02/07; incremental, behavior-preserving changes |
| ENG-11 | P1 | Rust and async robustness, security boundaries | Continuous; address concrete high-risk defects first |
| ENG-12 | P1 | System-level testing and downstream compatibility | ENG-01/02/07/08; reusable tests from the start |
| ENG-13 | P1 | README and documentation truthfulness | Safe to do alongside implementation; version facts accurately |
| ENG-14 | P1 | Book organization, examples and documentation automation | ENG-05/13; DVX-02/03/04/08 |
| ENG-15 | P1 | Canonical production deployment and operator experience | DVX-03/06/09, OBS, SCL; ENG-02/12 |
| ENG-16 | P1/P2 | Performance, capacity and recovery qualification | Existing PRF/OBS/SCL; measure before optimizing |
| ENG-17 | P1/P2 | Release compatibility, support and repository protection | FND-09, STABILITY, maintainer decisions |
| ENG-18 | Continuous | Integration, evidence, completion and next-ready work | All packages |

P0 = material correctness, security, verification or release risk; P1 = high-leverage engineering improvement; P2 = important work dependent on evidence or explicit compatibility/support choices. Priority is not permission to stop after P0 or to leave P1/P2 untouched.

---

# Track I — Correctness and trustworthy feedback

## ENG-01 — Complete the current branch's correctness work

**Problem:** the initial review found lifecycle races, starvation and silent loss of lease protection. The agent reports local improvements; some are partial or require an ownership decision. Close the root causes rather than ship a collection of mitigations.

| Finding | Required implementation / investigation | Acceptance evidence |
|---|---|---|
| R1: expired parked-task starvation / premature sweeping | Fair, bounded progress through the full candidate set; never remove a lease solely because it is old when cancellation remains owed. Distinguish irrelevant, active, terminal, missing and unreadable tasks. | More than a batch of expired rows; sustained churn; old parked task hidden behind irrelevant rows; store failures exceeding sweep margin; eventual terminal state and safe cleanup. |
| R2: Windows pin step | Keep explicit Bash shell for Bash syntax on all OSes. Reconcile reported `cbfb2b77`. | Actual multi-OS workflow syntax/runner parity and a Windows Clippy verdict when authorized; never describe Linux-only execution as Windows validation. |
| R3: claim expiry during cancel | Renewable fenced claim guard or equally sound ownership mechanism; separate hook budget from claim lifetime; stop ownership-sensitive work on loss. External side effects require their own idempotency/fencing contract. | Real SQL claim stores, multiple replicas, hooks exceeding initial TTL, slow store operations, loss of ownership, no stale write or unjustified exactly-once claim. |
| R4: renewal vs expiry vs continuation | Define and implement a linearization boundary. A renewal, expiry decision and new grant must not race into contradictory promises. Use a generation-aware conditional operation or appropriate transaction. | Barrier-controlled interleavings before/during/after expiry and continuation; stale generation cannot remove or cancel a newer lease. |
| R5: old persisted lease keys | Reconcile old tenant/task keys with caller partitions using ownership-aware migration or a proven versioned transition. Never use UUID uniqueness as authorization. | Active and parked tasks from prior version; caller isolation; migration interruption/restart; renewal, expiry, cancellation and release; mixed-version behavior or enforced drain. |
| R6: delegation retry history | Carry uncertainty across attempts; final refusal cannot erase an earlier possibly accepted send. Preserve journal and budget accounting. Review which protocol/HTTP refusals are actually authoritative. | Real retry transport against idempotency-capable peer: accepted first send with lost/substituted response, later refusal, one child, reservation retained, open recoverable journal. |
| R7: SQLite batched lookup | Implement `lapsed_many` with bounded/chunked binding, correct partition and missing-row semantics. | Compare backend contract; statement count with varying lease cardinality and above bind limit; no regressions in watcher semantics. |
| R8: expiry query indexes | Inspect SQLite/PostgreSQL query plans; create suitable indexes with safe idempotent migrations. | Query plans and representative data before/after; existing databases upgrade; write overhead and cleanup considered. |
| R9: sequential reaper hooks | Bound concurrent maintenance and work per pass, maintain fairness across partitions and avoid blocking other recovery. | Multiple slow/hanging hooks, independent tasks/tenants, continuing reaper progress, bounded outstanding work and safe claims. |
| E8: example shutdown | Await server task termination before deleting databases; report shutdown failure; retain Drop fallback and correct stale comment. | Repeated lifecycle test; closed resources; no lingering reaper or file cleanup race. |

Review anchors: `crates/a2a-protocol-server/src/handler/claims/reaper/{mod,lapsed,lapsed_tests}.rs`, `handler/lease{.rs,/watch.rs,/parked_tests.rs}`, `store/lease/{mod,sqlite,postgres,tests}.rs`, `handler/claims/{mod,renewal}.rs`, client `src/{retry.rs,delegation/{mod,options,keys,journal,continuation}.rs}`, `tests/delegation_journal/substituted_503.rs`, `CHANGELOG.md`, `docs/adr/0020-delegation-lease.md`.

**R5 decision guidance:** prefer safe ownership-aware migration. If reliable ownership cannot be established, require a documented and enforceable drain/refusal procedure, rather than silently losing protection or adding an unsafe fallback. If mixed-version support is impossible, explicitly state and enforce the unsupported topology; do not claim compatibility. The reported renewal-only legacy fallback must not be accepted unless proven safe across the full lifecycle, not just renewal.

**Additional checks:** evaluate whether the reaper starts on a newly started idle replica without waiting for user traffic; evaluate root halts of parked tasks (X2-7) and handlers without claims. These are known limitations or hypotheses, not permission to claim a fix before testing. Resolve applicable existing correctness packages or state precisely which configurations cannot provide the guarantee. Do not conflate an in-memory claim/task fixture with a distributed persistence test.

**Completion:** failing-first tests for confirmed defects, real SQLite and PostgreSQL task/claim/lease stores together where relevant, crash/restart tests, updated current findings and ADR/upgrade guidance, and no known unaccepted high-risk lease/retry defect hidden behind a green test count.

## ENG-02 — Make production capability claims truthful

**Priority:** P0. Concrete source findings; built-in and custom store contracts need to be distinguished.

### 02a — SQLite memory classification

`crates/a2a-protocol-server/src/sqlite_pool.rs:87–100` recognizes SQLx-generated in-memory filenames by prefix. Its documentation acknowledges that named databases opened with `?mode=memory` are classified as files. Durability/shared-store profile validation relies on this classification. The new SQLite lease store inherits the same risk.

- Establish reliable classification for every supported connection form and store constructor. Investigate SQLx's public APIs and actual SQLite metadata behavior before choosing an implementation. Preserve explicit provenance when creating a pool; externally supplied pools with unverifiable properties must remain unknown rather than be classified as durable by guesswork.
- Cover all relevant task, claim, push, halt, lease and audit stores and wrappers, not just the new lease store.
- Distinguish file-backed persistence from cross-process sharing, network-filesystem suitability, and resilience to host/power loss. A file alone does not establish all of these.

**Acceptance:** named and unnamed memory URLs, file-backed pools, externally supplied pools, wrapper forwarding, restart/reopen and multi-process behavior; strict durability profiles refuse volatile or unverifiable storage. Test actual semantics, not filename strings only. Document SQLite WAL/synchronous guarantees and backup limitations accurately.

### 02b — Explicit storage capabilities

`store/task_store/mod.rs` defaults `is_process_local()` to `false`; related store traits and profiles assume external implementations are shared/durable. Compatibility defaults can accidentally satisfy strict production validation.

- Inventory every public storage capability and wrapper. Separate persistence, sharing, tenant/caller isolation, fencing, event-log support, recovery, encryption and health verification.
- Prefer a small explicit capability model with `Unknown` for unverified properties. Do not turn every capability into a new type hierarchy. A strict profile must require positive declarations or evidence for the capability it claims.
- Preserve existing APIs where possible; use a compatibility adapter, additive API or clearly documented migration if needed. Do not silently make custom implementations incompatible.
- Distinguish capabilities that the SDK can verify from those an operator declares. A declaration is not a certification.

**Acceptance:** a custom volatile store inheriting legacy defaults cannot silently satisfy a strict durability profile; built-in stores and each wrapper report correctly; unsupported and unknown capabilities are not treated as supported. Demonstrate compatibility with an existing third-party-style implementation, and explicit rejection when strict guarantees are requested without evidence.

### 02c — Real readiness

`TaskStore::count()` defaults to `Ok(0)` and `health()` maps a successful count to `Ok(())`. A custom implementation inheriting both can return healthy without contacting its backend. Built-in SQL implementations have their own checks; do not mischaracterize those as universally broken.

- Define a clear health/readiness contract, including what a probe proves about read/write availability. Make unsupported/unknown health observable and unsuitable for a strict readiness claim. Preserve cheap constant-cost probes for SQL stores.
- Align JSON-RPC, HTTP+JSON/Axum, gRPC and WebSocket deployment readiness behavior where applicable; reuse DVX-06. Distinguish process liveness, traffic readiness and degraded external dependencies.

**Acceptance:** disconnected/unavailable custom backend, read-only PostgreSQL or other relevant write-unavailable store, unhealthy and recovered dependencies, wrapper forwarding, no misleading successful readiness from a placeholder default. Verify readiness doesn't perform an unbounded table count or create material load.

## ENG-03 — CI efficiency and reliable failure discovery

**Priority:** P0. The aim is to discover all independent defects quickly, avoid repeated expensive runs, and preserve complete final qualification.

Historical evidence: on PR #233, the CI workflow consumed 324.16 combined job execution minutes; the four test jobs accounted for about 68% of that total. The mutation workflow added 213.04 combined job minutes. These are observed values, not forecasts or billing amounts. [CI run](https://github.com/tomtom215/a2a-rust/actions/runs/45866165787), [mutation run](https://github.com/tomtom215/a2a-rust/actions/runs/45866165773). Older runs also suffered from runner contention, disk pressure and late mutation failures. Recompute the baseline from actual job/step metadata.

### 03a — Canonical gate commands and local/hosted parity

- Use one source for gate command definitions, relevant environment, feature configurations and tool versions. Prefer straightforward reusable scripts or declarative plans called by both local and hosted execution over simulating all GitHub Actions semantics.
- Preserve meaningful differences between OSes, toolchains, services and release qualification; never label a reduced local run as full CI parity. Keep existing runner harnesses useful while reducing duplicate parsing and interpretation.
- Extend the existing pin to mandatory lint invocations, including release and SLIMRPC; keep floating stable/nightly as explicit compatibility checks where intended. Verify actual effective toolchains, job and step env, shell, working directory, action-provided env, lockfile identity and service requirements.
- Fix E3 by comparing effective corresponding job/step configurations, not a merged environment dictionary. Include self-tests for asymmetric job env, step overrides and toolchain differences.
- Ensure committed-lockfile qualification uses locked dependency resolution where supported; keep a distinct unlocked downstream-resolution check. The separate lockfile validator is not by itself proof of the graph every build tested.

**Acceptance:** deliberately injected shell/toolchain/env/config divergence is identified before an expensive build; commands used locally and in CI are traceable to the same authoritative definition. A missing tool/service or unsupported OS is `NOT RUN`/`INCOMPLETE`, not `PASS`.

### 03b — Independent failures, evidence and exact-tree preflight

- Review `.githooks/pre-push` (E4): inspect the ref/SHA pairs Git passes to the hook; do not validate unrelated working-tree content and then certify a different pushed commit. Handle multi-ref pushes, non-HEAD refs, dirty/staged changes, deletion refs and multiple worktrees explicitly. Prefer a simple verified-tree restriction or isolated checkout over an elaborate cache.
- Replace duplicated precommit instructions in `CLAUDE.md` with the canonical quick gate as appropriate. Stage only intended paths; avoid `git add -A` in shared or concurrent sessions.
- Close E5 by including no-default-features builds/tests in an appropriate expanded local verification tier. Include the isolated feature combinations that previously escaped workspace unification.
- Close E6: independent test configurations must be executed or explicitly accounted for even after another fails. Keep matrix `fail-fast: false`; either use independently scheduled groups or collect independent step outcomes with an explicit failing aggregate. Do not let an earlier unrelated failure hide later configurations; do not run a dependent step on invalid inputs merely to collect noise.
- Close E7: distinct JUnit/nextest reports and summaries per configuration, toolchain and platform; upload failure diagnostics when possible. Missing, zero-selection, overwritten and stale artifacts must be detectable.
- Fix the agent's reported local test-queue bug: validate expected target/feature/configuration selection and actual execution counts, rather than exit codes alone. Use explicit legitimate zero-test cases and a complete manifest of expected runs. Derive counts from the selected test list rather than hardcoding a total that will rot.

**Acceptance:** planted independent failures in multiple configurations are all reported in one diagnostic run; injected zero selection, skipped expected configuration, wrong SHA, stale artifact, dirty/non-HEAD ref and missing report cannot be counted as verified. Compare the expected configuration inventory before and after refactoring.

### 03c — Targeted debugging and expensive-work scheduling

- Provide an allowlisted, manually selectable hosted diagnostic path for a particular failing configuration, OS, toolchain or gate, calling the same implementation as final CI. It is not a substitute for merge qualification. Do not interpolate arbitrary user inputs into shell commands or introduce elevated PR credentials.
- Put cheap deterministic validation before expensive jobs when it reduces wasted runner work. Preserve independent diagnostics where useful; avoid introducing a long serial bottleneck that makes every successful run slower. Keep required aggregator checks explicit and stable across skipped jobs and events.
- Use measured grouping of feature builds, reuse build artifacts safely, and investigate runner queue contention, cache hit effectiveness, cold/warm builds and disk usage. Key caches by the actual compatible inputs and trust boundary. Do not reuse stale success for a changed tree.
- Preserve Linux MSRV and stable, macOS and Windows coverage, backend and transport checks. Existing coverage reductions must be supported by evidence; do not remove feature or platform combinations simply to shorten CI.

**Acceptance:** a diagnostic run executes only the selected canonical gate(s) and identifies its SHA/configuration; a deliberately failing mandatory check fails the full aggregate; absent/skipped mandatory results cannot accidentally turn the aggregate green. Measure total execution, queueing, time to actionable failure and runner cost before/after under comparable changes.

### 03d — Adaptive mutation testing

- Replace fixed incremental shard fan-out with a planning job that enumerates actual selected mutants using the same pinned tool, diff, feature set, filters and configuration as execution. Allocate shards according to measured build/test costs and available capacity; skip empty work only when the selection is proven empty. Keep the full sweep and its guarantees intact.
- Preserve the exact expected mutant set and account for every mutant exactly once. Stable mutant identity must not depend solely on mutable line numbers. Missing reports, unaccounted mutants, duplicate grading, baseline failures, survivors and unresolved timeouts must fail/invalidate the required incremental gate. Use the actual documented policy for full sweep separately.
- Implement FND-08: one canonical nextest mutation filter/configuration; remove the inert `mutants.toml` only once the real effective settings are migrated and existing proof tests are updated. Retain database prerequisites and timeout semantics. Do not set a shared `CARGO_TARGET_DIR` for independent mutation workers if it creates the documented lock contention.
- Do not write equivalent-mutant exclusions to make a score look better. Require the existing equivalence proof; preserve timeout and completeness accounting.

**Acceptance:** empty diff, small diff, large diff, multiple crates, failed baseline, incomplete shard, duplicate/missing mutation, survivor and timeout cases all produce correct verdicts. Compare selected mutant identities with the old gate on representative diffs. The existing failure-injection tests remain meaningful or are replaced by equivalent/stronger checks.

### 03e — Infrastructure errors vs product defects

- Classify failure root cause. The November 26 Java SDK TCK failure was Maven Central HTTP 429 ([job](https://github.com/tomtom215/a2a-rust/actions/runs/45876196011/job/140103775519)). Add appropriate dependency caching and bounded retry for transient, safe-to-repeat resolution operations, reusing existing helpers if suitable. Do not indiscriminately retry behavioral assertions or hide flakiness.
- On the same commit, prefer rerunning failed jobs or a particular job where GitHub supports it; a new commit requires its own relevant qualification. Do not reflexively push code to fix an infrastructure failure.
- Avoid launching full manual CI and then repeating the same work immediately on PR creation unless there is a specific evidence-based reason. During development, run targeted local/hosted checks and consolidate independent fixes. Run full qualification at the integrated final SHA when authorized.

**Acceptance:** demonstrate that a transient dependency failure can recover without a source change, while a genuine test failure still fails. Record failure categories and superseded-run costs from actual data, not estimates.

---

# Track II — Make correct changes easier

## ENG-04 — Establish a meaningful complexity and engineering-cost baseline

**Problem:** strict local lint thresholds do not expose cross-module coupling, semantic duplication, high-churn risk, or how much work a change requires. Do not equate physical line counts with maintainability. Establish a reproducible baseline, then use it to select refactors.

### 04a — Static analysis

Use a Rust-aware parser/AST analysis tool (for example, `rust-code-analysis`, after confirming its edition-2024 support) or an existing suitable analyzer. Record tool versions, exact SHA, inputs and limitations. Do not implement a regex-based parser of Rust control flow. If no suitable tool can be used, report that limitation rather than invent complexity scores.

Report separately for handwritten production Rust, tests/test fixtures, generated sources and build scripts:

| Measure | Required output / interpretation |
|---|---|
| Cognitive complexity | Function-level distribution (median, p90, p95, max); high-complexity functions with symbol/path; record the analyzer's definition. |
| Cyclomatic complexity | Function-level branching distribution; distinguish meaningful state decisions from generated dispatch and repetitive tests. |
| Nesting depth / function size | Useful for navigation, not a standalone quality verdict. Distinguish executable statements, documentation and tests. |
| File/module size | Production code, tests, comments and generated code separately; measure existing oversized files rather than ignore their growth. |
| Fan-in / fan-out | Internal module dependency graph; identify both heavily reused and highly dependent components. |
| Dependency cycles | Strongly connected components and representative edges, particularly handler/store/streaming/push/dispatch. Distinguish actual dependency edges from incidental text references. |
| Duplication | Exact duplicates and structurally similar code; prioritize duplicated security, lifecycle, persistence and protocol rules over incidental formatting. |
| Public API surface | Publicly reachable types, methods, traits, re-exports, feature-gated surfaces and compatibility obligations. Count intentional extension points separately. |
| Feature complexity | Feature implications, mutually dependent settings, conditional behavior, build/test coverage of real supported combinations. |
| Lint exemptions | Existing Clippy/panic/unsafe allowances and rationale. Identify stale or overbroad exemptions; do not mechanically delete justified ones. |

Use the existing Clippy settings (`cognitive-complexity-threshold = 25`, `too-many-lines-threshold = 60`, `too-many-arguments-threshold = 7`) as context, not as the only measurements. Different analyzers' complexity values are not automatically equivalent to Clippy's. Compare like with like. Avoid a composite maintainability score or arbitrary repository-wide threshold reductions.

### 04b — Mine change history

Measure observed Git change patterns on a stated history window; keep merge commits, bot dependency changes, generated artifacts and mass formatting changes identifiable so they do not distort results. Use rename-aware history where feasible.

- Rank modules/files by change frequency, defect-linked changes, and complexity × churn. State how defect-linked changes are identified (e.g. known finding IDs or reviewed fix commits); it is an imperfect proxy, not a precise bug count.
- Identify frequent file co-changes; report support/count and conditional co-change rate rather than ranking rare coincidences. Separate necessary coupling (protocol change → bindings/tests) from avoidable duplication (same change to two copies, redundant prose updates).
- Measure actual change amplification for representative work: a bug fix, public API addition, store change, protocol method, new feature and documentation update. Compare with E07 A4.2 and determine which touch points can disappear through consolidation.
- Identify rework: corrective commits, gate failures due to stale facts, superseded runs and repeated failures. Do not assume every follow-up commit is avoidable rework.

### 04c — Measure agent and CI feedback cost

Use available local logs, CI API/job metadata, and agent telemetry only if genuinely available. No fabricated token counts; no upload of private session logs or credentials to a public repository.

Track actual:
- Unique source/doc bytes read per completed package (proxy for context load, not tokens); number of files visited and tool calls when available.
- Changed production/test/doc/config files per coherent behavioral change; note whether the changes were necessary.
- Corrective iterations after initial implementation; first-pass complete qualification success; root-cause categories of failed runs.
- Time to first actionable failure, queue time, critical-path duration, combined runner execution, cancelled/superseded job consumption, cache effectiveness, compile/test time split, disk pressure.
- Expected versus executed configurations, test identities/counts and mutation identities/counts; incomplete execution is a first-class outcome.

Measure before/after using comparable work and state the limitations of samples. Do not use metrics for agent quotas, productivity rankings or cosmetic optimization. Do not introduce collection infrastructure whose maintenance cost exceeds its benefit.

**Deliverables / acceptance:** a reproducible command or small report pipeline, machine-readable baseline tied to the exact SHA, a concise human-readable hotspot report, and ranked refactoring candidates with direct source/history evidence. Prioritize complexity × churn, change coupling and critical invariants over raw size. Initially advisory; add only justified regression gates later. No new large metrics framework.

### Initial hotspot candidates (verified physical lines at review anchor)

| File (paths relative to respective crate `src/`) | Physical lines, including docs/tests | Focus |
|---|---:|---|
| Server `dispatch/websocket.rs` | 3,322 | Routing, authentication, connection lifetime, stream termination |
| Server `streaming/event_queue/in_memory.rs` | 3,155 | Ownership, persistence ordering, replay, backpressure |
| Server `handler/event_processing/sync_collector.rs` | 2,988 | Blocking execution, terminal persistence, delivery |
| Server `builder.rs` | 2,700 | Configuration validation and construction |
| Client `transport/websocket.rs` | 2,567 | Reader/writer ownership, reconnection, pending requests |
| Server `handler/event_processing/background/state_machine.rs` | 2,290 | Streaming lifecycle and state transitions |
| Client `retry.rs` | 2,050 | Replay safety, ambiguity, retry budget and timing |

These are inspection targets, not a mechanical refactoring order. Verify against the new measurements and current local changes. Also inspect `store/task_store/in_memory/mod.rs`, `auth/jwt.rs`, `store/tenant_sqlite_store.rs`, client `discovery.rs`, `token_provider.rs`, and large integration test files. Treat generated and trait-contract-heavy files appropriately.

## ENG-05 — Reduce context amplification and consolidate repository knowledge

**Problem:** `docs/handoff.md` claims to contain current state only but spans 1,549 lines with historical state, decisions, environment and lessons. The existing program identifies the same issue (FND-05, FND-10). `CHANGELOG.md` is over a megabyte, and much of the same information exists in comments, audits, roadmap, book and gate scripts. An agent repeatedly loads the same facts in multiple formats.

### 05a — Make the entry point authoritative and short

- Keep `CLAUDE.md` concise. Provide a tool-neutral canonical instruction source (`AGENTS.md` or another existing authority) if useful; do not maintain divergent copies. Link rather than duplicate. Preserve repository-specific legal/authorship rules and maintainer boundaries.
- Put the actual engineering invariants and required commands in their owning source/document. Prefer one command for quick preflight, one method to obtain next-ready packages and one route to the current branch evidence. Remove obsolete command lists and indiscriminate `git add -A` staging instructions.
- Update agent instructions so a fresh session reads the applicable work package and relevant evidence, not the entire audit history. Include the explicit continuous execution directive: take as many ready packages as possible; do not enforce one-package-per-session or one-package-per-PR.

### 05b — Separate current state, durable guidance and history

Implement or complete FND-05/FND-10. Preserve the existing canonical program/status mechanism and historical evidence, rather than inventing another tracker.

- Current handoff: branch/SHA, scope, verified and unverified checks, unresolved blockers/decisions, next-ready packages and pointers to environment setup. Keep it genuinely current; the existing plan's compact handoff acceptance criterion is appropriate if it can be met without losing necessary context.
- Move historical sessions, release incidents, closed findings, frozen audits, detailed environment recipes and prior lessons to their existing appropriate homes. Keep stable links and blame/history. Do not destroy evidence required for releases or compliance.
- One authoritative open finding/status record. Generate human-readable views from it; frozen historical audits retain the status at their date. Cross-reference new findings rather than replicate their entire narrative.
- Split the changelog into a concise current/unreleased view, current release and indexed immutable release history according to FND-10 and DEC-07. Update release tooling and book links together; do not lose past release notes or migration instructions.
- Source and workflow comments: retain present-day invariants, contract, why a non-obvious choice is necessary, and one evidence link. Move lengthy chronological defect narratives to an existing ADR, test rationale or incident record. Do not strip essential safety or protocol explanations simply to reduce comment counts.

### 05c — Architecture map for agents

Maintain a concise map of ownership, dependency direction, request/stream path, lifecycle decisions, storage contracts and relevant tests. Leverage E07 B-series content and make it navigable at symbol level. Include where invariants are implemented and how to reproduce a defect. Prefer generated cross-references where they add value. Avoid a giant constantly duplicated architecture diagram.

**Acceptance:** a fresh agent can identify the current authority, ready work, relevant invariant and canonical verification command without reading historical handoffs; no conflicting current status in maintained views; existing historical citations and release generation still work; compare actual context-load and co-update costs on representative tasks. Test navigation by completing a real change, not by merely checking that a new document exists.

## ENG-06 — Simplify the verification system itself

**Problem:** the repository has 295 files under `scripts/`, 21 workflow YAML files and substantial gate inventories, exemption lists and proof harnesses. These are valuable only to the extent that they enforce real guarantees. Many exist to synchronize representations that should not be duplicated.

- Complete FND-07: stable symbol-addressed ledger citations, resolving line numbers at rendering/verification time. Verify unique resolution and fail on missing/ambiguous symbols; inserting unrelated lines must not invalidate citations. Retain all requirements and actual evidence links. A cited test's existence is not proof of its adequacy.
- Complete FND-08/FND-09: single mutation filter and effective config; environment/toolchain comparison by actual execution context; release/CI parity. Coordinate with ENG-03.
- Complete FND-12 where needed: machine-readable touch-point inventories for method/trait changes and public feature forwarding, derived from authoritative declarations as far as practical. Prefer compile-time exhaustiveness and eliminating duplicate sites over adding a manually maintained checklist for all of them.
- Evaluate the two local workflow parsers and gate execution paths. Consolidate common command definitions instead of repeatedly reconstructing hosted workflow behavior. Unsupported action semantics must be explicitly incomplete.
- Review every significant baseline/allowlist and recurring gate failure: keep genuinely needed guarantees, remove obsolete exceptions, replace a copy-checking gate with shared implementation where appropriate, and remove redundant gates only when their original failure mode is independently prevented. Keep a direct negative test of the replacement.
- Prioritize scripts and workflows with high churn, high fan-out and confusing error reports. Split coherent code where it helps; avoid dozens of trivial wrapper scripts. Reuse shared helpers rather than clone large shell blocks. Include the verification tooling in complexity measurement and robustness reviews.
- Treat a gate's failure message as an operational interface: identify actual failed requirement, affected artifact, command, SHA, and how to reproduce. No misleading “Format” check for unrelated failures; no successful exit on absent data.

**Acceptance:** map each removed/replaced gate to the invariant and replacement evidence; demonstrate it still rejects the original injected defect. Verify full gate/configuration inventory equivalence (or explicit approved strengthening), simpler canonical definitions, fewer hand-synchronized copies and less irrelevant co-update toil. A simplification that makes qualification ambiguous is not accepted. Do not add a gate to police every editorial or architectural preference.

## ENG-07 — Consolidate task lifecycle and durable effect ownership

**Problem:** task state, cancellation, leases, claims, event queues, synchronous collection, background processing, webhook delivery, audit and recovery are interdependent. Invariants are spread over several components. This explains why many recent defects escaped short individually correct-looking functions.

Key inspection sites: `handler/event_processing/sync_collector.rs`, `handler/event_processing/background/state_machine.rs`, `handler/event_processing/ending.rs`, `handler/claims/`, `handler/lease/`, `handler/messaging/terminal.rs`, `streaming/event_queue/`, `store/task_store/`, push lanes/outbox and audit wrappers.

### Implementation

1. Trace current lifecycle paths for blocking send, streaming send, interrupted task, continuation, remote/local cancel, halt, lease expiry, shutdown, claim loss, process death and recovery. Trace what each path persists, announces, fences and releases. Identify actual duplicate decisions, not simply similar-looking code.
2. Define the authoritative internal boundary for transition decisions and durable terminal truth. Prefer a small shared domain decision/state-transition implementation, with explicit inputs/outputs and typed ownership/generation/cause. Keep protocol-specific rendering and delivery strategies separate.
3. Extract shared transition and terminal persistence rules incrementally; preserve blocking/streaming latency characteristics and event ordering. Avoid a giant generalized state machine that merely moves complexity to a central file. Use existing abstractions where they already enforce the right invariant.
4. Clarify atomicity: state and durable intent must either be committed together when the backend permits, or use a recoverable, idempotent protocol with explicit failure windows. For external side effects, do not claim exactly-once behavior without a corresponding guarantee. Preserve event replay, fencing, isolation, audit and webhook contracts across retries and crashes.
5. Integrate ownership/lease work from ENG-01. Use cancellation boundaries and renewable claim ownership, not timing margins as proofs. Prevent old owners/generations from ending or releasing new work.
6. Reduce structural dependency cycles and broad `RequestHandler` access as real boundaries become available (coordinate ENG-09/10).

### Acceptance invariants

- A task cannot leave a terminal state; a stale owner cannot mutate protected state.
- The same semantic action has the same result under blocking/streaming modes and relevant bindings, including typed cancellation cause and error behavior.
- Committed terminal truth and outstanding delivery/audit intent survive process loss; recovery cannot silently lose work or misreport completion.
- No task lease is deleted while its cancellation remains owed; no old generation cancels or releases a new one.
- Two competing replicas cannot both own the same protected transition; retries and recovery have explicit semantics for unavoidable external duplicate effects.
- Existing conformance, mutation, replay, resource and latency evidence remains valid. Add focused behavioral equivalence and fault-injection tests; compare relevant baseline measurements before/after.

Success means fewer authoritative implementations and fewer touch points per lifecycle fix, not simply fewer lines or a new crate. Do not rewrite the entire server at once.

## ENG-08 — Consolidate transport semantics and outbound networking

**Problem:** the existing E07 audit identifies duplicate string-based method dispatch across JSON-RPC, WebSocket, REST, Axum, gRPC and SLIMRPC; REST and Axum are separate implementations of HTTP+JSON behavior. Selected client/server TLS/proxy helpers are kept text-identical by `scripts/check_net_copies.py`. The `Method` enum already exists.

### 08a — Method routing and shared semantics

- Trace the actual shared handler boundary and identify which routing, validation, version/extension negotiation, authentication, authorization, error mapping, admission and streaming decisions are duplicated. Preserve intentional binding-specific differences (HTTP status, gRPC metadata, WS connection identity, framing, etc.).
- Prefer one canonical method identity and exhaustive typed routing/dispatch metadata where appropriate. Generate protocol-derived maps where reliable. Make a newly added method difficult to omit, not a checklist of string literals agents must remember.
- Consolidate shared REST/Axum semantics and JSON-RPC/WS semantics without forcing unlike transports through a single dynamic abstraction. Keep network adapters thin where that improves responsibility separation.
- Preserve independent client/server crate use and out-of-workspace SLIMRPC compatibility. Do not make the client depend on the server or vice versa.

**Acceptance:** behavioral conformance and negative tests per binding, cross-binding equivalence, all supported methods accounted for, deliberately missing routing/validation behavior fails, and new method changes touch fewer independent semantic implementations. Verify streaming/overload/authentication behavior and performance, not merely route presence.

### 08b — Shared outbound HTTP/TLS/proxy primitives

- Inspect `client/src/{proxy,tls}.rs`, `server/src/net/{proxy,roots}.rs` and the copy checker. Inventory exactly shared behavior versus intentionally different server-side pinned DNS/SSRF policy.
- Prefer one implementation for truly shared networking semantics with explicit policy boundaries. A narrowly scoped shared internal package is acceptable if needed and if packaging/release/API costs are justified; do not create micro-crates for trivial duplication or put network code into the I/O-free types crate.
- Keep client and server security policies appropriate to their different roles. Do not erase server-side SSRF/DNS pinning or introduce a weaker common policy for convenience.

**Acceptance:** identical security fixes need one implementation; existing TLS root/proxy/SSRF regression cases pass in both contexts; test bypass attempts, environment-proxy semantics, certificate validation and no-default-feature builds; remove/update copy gate only when its guarantee is replaced. Compare dependency surface and publishability.

### 08c — Example/test helper duplication

The Git tree has five byte-identical `card_url.rs` files (echo/genai/mcp/multi-lang/rig examples) and four identical `telemetry.rs` files (genai/multi-lang examples, ITK, TCK SUT). Revalidate current contents. Use an existing shared harness/helper where practical, including independent builds. Keep standalone examples easy to copy and understand; don't make simple examples depend on large internal scaffolding merely to eliminate a few lines.

**Acceptance:** fewer duplicated maintenance sites for genuine shared behavior; example/TCK/ITK builds and user-facing instructions remain independently reproducible.

## ENG-09 — Simplify builder, configuration and public API surface

**Problem:** `RequestHandlerBuilder` is a large coordination hub and `RequestHandler` contains many broad crate-visible fields. A configuration change can affect many unrelated controls. The goal is cohesion without breaking the useful fluent public API.

- Inventory configuration fields, their owners, defaults, feature gates, incompatible combinations and validation paths. Group internal config by real responsibilities such as storage/durability, authentication/isolation, admission/limits, lifecycle/leases/claims, observability and serving. Avoid a giant typestate builder or a generic “configuration framework.”
- Separate validation of effective settings from construction and background-task ownership. Avoid scattered defaults and duplicated rule lists. Preserve deliberate opt-outs, meaningful errors, public method signatures and order-independent semantics where promised.
- Ensure production profiles describe precisely what is checked versus operator-declared or unknown (ENG-02). Check cross-component capability requirements, e.g. parked lease behavior that needs a reaper/claims, not just individual options being present.
- Audit public modules, re-exports, constructors, helper methods, feature-only APIs and public extension traits. Avoid making internal implementation details public for tests or convenience; use internal test harnesses. Retain intended extension points, public compatibility and Rustdoc.
- Do not expose a proliferation of near-identical methods or new config switches when an existing canonical policy can be extended. Conversely, do not hide real behavioral choices behind magic defaults. For new knobs, trace where the bound is actually applied and test that it changes behavior.

**Acceptance:** same supported public fluent usage and errors (unless explicitly approved compatibility change); default/feature behavior retained; tests exercise conflicting settings and boundary values; profile checks are truthful; public API/semver evidence and downstream usage examples; measured reduction of builder co-update and dependency burden, not just relocation of lines.

## ENG-10 — Simplify store contracts, wrappers and dependency direction

**Problem:** the existing audit records six task-store implementations plus three wrappers, repeated tenant-aware/non-tenant implementations, and dependency back-edges (store→handler, push→handler, streaming→handler/dispatch, etc.). `TaskStore` is a large contract with default methods, some intentionally unsupported. New capabilities multiply maintenance across every implementation.

- Inventory trait methods and implementations, including defaulted methods, wrappers and user extension points. Separate mandatory behavior from optional capabilities. Find defaults that return success/no-op but cannot establish a stronger claim (ENG-02); ensure wrapper forwarding cannot accidentally suppress fencing/isolation/event-log semantics.
- Consolidate common store-domain semantics (transition checks, key construction, query shape, capability reporting) where it is genuinely shared. Keep backend-specific SQL, transaction and locking semantics explicit. Do not force PostgreSQL and SQLite into an overgeneralized generic repository layer or dilute atomicity.
- Consider internal shared implementations for tenant-aware variants where evidence shows duplication; preserve distinct public types/contracts through forwarding if needed. Avoid a compatibility-breaking public trait split simply to shorten a file. Prefer smaller internal capability interfaces or additive migration when justified.
- Use dependency graph and ownership evidence (ENG-04/07) to remove high-cost cycles. Move shared concepts to the lowest appropriate layer, not a miscellaneous `utils` dumping ground. Restrict store logic from depending on orchestration details where practical, while preserving required fencing context. Avoid reintroducing cycles through a large common module.
- Preserve one contract test suite across every backend and wrapper, supplemented by backend-specific concurrency and recovery tests. Distinguish real database-backed behavior from a mock asserting that a method was called.

**Acceptance:** every intended store/wrapper is accounted for and passes its real contract; fenced writes, tenant/caller scope, event ordering, supported capability semantics and migrations remain intact; a new supported capability requires fewer independently duplicated updates; dependency graph has fewer avoidable back-edges; no public compatibility regression without explicit approval.

---

# Track III — Rust robustness and system testing

## ENG-11 — Rust best practices and engineering anti-patterns

**Problem:** the project already uses strict linting, safe Rust and typed APIs. The highest-value work is to strengthen semantics and reduce the opportunities for interacting components to violate invariants, not to apply fashionable Rust patterns indiscriminately.

### 11a — Boundary and arithmetic robustness

- Use dedicated types where correctness depends on the distinction: tenant/caller partition, task ID, claim token, lease generation, monotonic duration, database deadline, persisted timestamp, idempotency key and operation identity. Prefer constructors that validate at the boundary, and avoid freely converting between unrelated identifiers. Start in the critical ownership/lease/recovery paths; do not make a repository-wide cosmetic newtype rewrite.
- Audit arithmetic on externally configurable sizes, durations, counts, page limits and retry budgets. A concrete candidate: `builder.rs:1274–1283` evaluates `self.turn_claim_renewal * 3 > self.turn_claim_ttl`; an extreme `Duration` can overflow instead of returning the intended configuration error. Reproduce it; use an overflow-safe comparison or checked calculation preserving intended boundary semantics. Test zero, exact threshold, adjacent values and extreme representable values.
- Distinguish wall-clock timestamps (persisted/display), database time (shared coordination), and monotonic elapsed time (local timeouts). Avoid using replica wall clocks for cross-host ownership decisions where a shared database clock is available. Account for jumps, saturation, precision and boundary equality deliberately.
- Preserve typed errors and relevant attempt history through abstraction layers. Redact sensitive details when formatting/logging; never infer definitive failure from a generic transport error. Use the existing error model where adequate; don't introduce string matching as a substitute for typed semantics.

**Acceptance:** boundary/property tests for identified arithmetic, parsing, time and error-history issues; invalid configuration produces typed errors rather than panics; relevant caller/partition/generation mix-ups are difficult or impossible to express through the new internal APIs. No undocumented API or wire behavior changes.

### 11b — Structured async ownership, resource bounds and cancellation

- Inventory background tasks (`tokio::spawn`, blocking jobs, renewal loops, connection readers/writers, queues, push workers, reapers, shutdown) by owner, cancellation signal, join/termination mechanism and resource bound. Focus on lifecycle-sensitive sites; a deliberately detached best-effort action needs an explicit contract, not automatic refactoring.
- Make long-lived tasks owned by the component whose lifetime they serve. Where correctness depends on shutdown finishing, signal and await it with an explicit bounded fallback. Distinguish graceful drain, forced termination and incomplete cleanup in the result. Review spawn-before-runtime errors and drop outside a runtime where relevant.
- Audit lock scope/order and awaits under locks, including code using synchronous mutexes in async contexts. Synchronous locks for short non-await critical sections can be appropriate; do not replace all of them with async locks indiscriminately. Verify cancellation safety, permit/guard release and panic paths.
- Audit queues, task/token maps, event retention, pending requests, per-tenant state, connection limits and background work for real upper bounds, backpressure and overload behavior. Check that configured bounds reach the implementation. Avoid merely adding a bound while allowing unlimited waiters upstream.
- Reconcile the current default unbounded connection ceiling, long executor timeout and profile presets with actual deployment requirements. Defaults and strict production profiles may legitimately differ; document and verify the distinction.

**Acceptance:** targeted resource-leak, cancellation and lock/claim loss tests; real shutdown completion evidence; overload refuses or sheds work according to the contract; resource usage is bounded and returns to expected levels after churn. Use deterministic barriers or paused clocks where appropriate, and real process/database faults where required.

### 11c — Dependency and implementation discipline

- Preserve safe library Rust and narrowly scoped, justified unsafe outside it. Review actual unsafe/panic/lint exceptions and their coverage; ensure README and book claims match reality. Do not equate lack of `unsafe` in this code with absence of unsafe in dependencies. Do not ban legitimate test assertions.
- Review important hand-written protocol/infrastructure primitives against maintained alternatives: timestamp parsing/calendar arithmetic (`a2a-protocol-types/src/lib.rs`), retry policy, proxy/TLS helpers, queues, scheduling and recovery logic. Record why a custom implementation earns its maintenance cost; use differential/property testing for custom parsers and wire formats. Do not blindly swap in dependencies or rewrite proven code.
- Preserve intentional crate layering (types without I/O, independently usable client/server) and minimize accidental dependency/feature expansion. Treat dynamic dispatch, boxed futures, `Arc`, clones and allocations as tradeoffs to measure, not automatic violations. Use profiling before performance changes.
- Check current advisory floors, dependency resolver/MSRV behavior, dependency features, lockfile resolution and actual downstream package graph. Retain justified security floors and verify that unused-dependency tooling doesn't delete intentionally declared constraints without analysis. Evaluate SBOM/provenance and dependency changes at release.
- Review security boundary behavior (authn/authz, tenant resolution, caller isolation, inbound/outbound URL policy, redirects/DNS, TLS/JWKS, secrets in Debug/logs/telemetry, webhook authentication, encryption/audit). Reuse existing threat model/registers and close concrete gaps; don't claim a complete penetration test from source inspection. Ensure custom implementations cannot silently opt strict profiles into unverified capabilities.

**Acceptance:** report actual findings and fixes, not a generic Rust scorecard; preserve semantics, dependency isolation, security gates and public API; demonstrate the new negative or differential tests. A proposed primitive replacement must justify compatibility, footprint, performance and maintenance tradeoffs.

### Core anti-patterns to eliminate when encountered

| Anti-pattern | Required replacement |
|---|---|
| Read-check-write shared mutable state | Atomic conditional operation/transaction, or explicit recovery protocol |
| Timing margin used as proof of ownership | Renewable/fenced ownership and defined failure semantics |
| Age-only deletion of recovery evidence | Lifecycle-aware cleanup; unresolved intent stays discoverable |
| Last retry error used as complete operation truth | Preserve ambiguity across attempts and idempotent recovery |
| UUID/randomness used as authorization | Explicit ownership and authenticated scope |
| Shutdown signal used as proof of completed shutdown | Owned task and awaited completion when needed |
| Successful state write treated as all side effects completed | Durable intent and recoverable/idempotent delivery |
| Placeholder defaults treated as positive capability evidence | Explicit supported/unsupported/unknown states |
| Artificially split functions to silence complexity lint | Cohesive responsibility extraction or justified exception |
| Copied semantics plus a drift checker | One implementation where practical; preserve independent adapters where required |
| Broad public surface for internal convenience | Intentional API/extension boundaries |
| Logs or code coverage used as sole correctness evidence | Observable assertions, negative tests and fault recovery |

## ENG-12 — Test the composed system, not just individual functions

**Problem:** thousands of passing tests, high mutation scores and conformance checks can coexist with missing distributed scenarios. The previous branch defects demonstrate this. Reuse existing tests rather than create a separate framework that duplicates them.

### 12a — Reusable state-machine and invariant testing

Build or extend a small reference model for the critical task/claim/lease/delegation lifecycle. Generate bounded sequences of operations such as start, claim, renew, expire, park, continue, halt, cancel, lose ownership, crash, recover and retry. Compare behavior against the model where semantics are deterministic; otherwise assert explicit invariants and allowed outcomes.

Use the existing property-testing, Loom and Kani infrastructure where suitable. Model real high-risk interactions (ownership, generation, cancellation, terminal truth, delivery intent, retry ambiguity), not a toy model that cannot fail when the implementation is wrong. Keep model and implementation independent enough to catch the same wrong assumption. Avoid replacing focused regression tests with only randomized tests.

### 12b — Real backend and failure qualification

| Area | Required composed scenarios |
|---|---|
| Claim and lease | Two replicas; expired claim; lost renewal; slow/hanging cancellation; new generation; no task left permanently parked because cleanup deleted its evidence |
| Storage | Real SQLite shared-file and PostgreSQL task/claim/lease stores together; database unavailable, read-only, reopened; transaction/fence behavior; wrapper forwarding |
| Recovery | Crash at boundaries of terminal state, event log, outbox, audit and claim release; restart and recover outstanding effects |
| Tenancy | Multiple authenticated callers, multiple tenants, equal or competing identifiers where possible, admin/maintenance operations; isolation persists through reaper and recovery |
| Delivery | Retry/duplicate/reorder/lost responses; idempotency; event catch-up and retention; webhook delivery semantics; durable failure reporting |
| Shutdown | In-flight work, interrupted/parked tasks, connection drain, background worker completion, resource/file cleanup |
| Interop | Equivalent behavior and errors over relevant bindings; custom extensions gracefully or explicitly fail when peer capability is absent |
| Capacity | Bounded memory/queues, connection and admission pressure, per-tenant isolation, backlog recovery, resource release after churn |

Use deterministic synchronization barriers to exercise interleavings. Use real database/process fault injection for claims involving external clocks, transactions, process death and persistent state. Avoid sleeps as synchronization substitutes or widened timeouts as repairs. Keep failing-first evidence at the actual defect boundary.

### 12c — Rust library and adopter coverage

- Test representative consumers as isolated Cargo projects against packaged/published or release-candidate crates: minimal dependency declarations, actual feature flags, supported MSRV/stable, no accidental workspace feature unification. Preserve out-of-workspace SLIMRPC/TCK/ITK builds and independently supported products.
- Verify documented high-risk feature interactions (e.g. TLS vs no TLS, SQL backend selection, auth, encryption, audit, tracing, grpc, wasm/platform only where actually supported). Use risk-based combinations and cargo-hack; do not generate an arbitrary combinatorial explosion.
- Keep nextest process isolation for its intended benefits; run selected same-process suites when shared global state/lifecycle interactions are the concern. Preserve doctest coverage separately. Tests that require databases/services must be explicitly selected and counted, not ignored by accident.
- Track test identities and executed configurations, not just total passing count. A test skipped for an unmet prerequisite is not verified. Mutations test assertion strength for selected changes; they do not prove the absence of missing scenarios or race conditions.
- Add focused regression/fault/model tests only when they exercise a meaningful behavior or invariant. Avoid artificial test count targets, redundant fixtures or mutation-specific assertions that don't represent real correctness.

**Acceptance:** the new tests reproduce relevant pre-fix behaviors, cover the actual composed topology and demonstrate invariant preservation. Explicitly record topology, OS, toolchain, features, services, expected/executed tests and unmeasured scenarios. Preserve existing mandatory conformance, mutation and semver verification.

---

# Track IV — README, book and documentation

## ENG-13 — Rewrite the README around adoption and truthful guarantees

**Problem:** the root README is 568 lines, approximately 5,240 words, with 11 badges; Quick Start starts at line 159. It combines positioning, feature catalogs, examples, deep references, incident history, conformance evidence and contribution instructions. It contains concrete stale claims.

### 13a — Correct factual contradictions immediately

Revalidate the following at current HEAD and fix in their maintained authorities:

| Finding at review anchor | Source / correction |
|---|---|
| Mutation timeouts described as non-blocking | `README.md:131` vs `.github/workflows/mutants.yml` incremental gate: unresolved timeouts block incremental qualification. Distinguish full sweep policy, label requirement and actual execution. |
| Mutation runs stated unconditionally on every PR | Document required `mutation-test` label and aggregator behavior at the current implementation; revise if ENG-03 changes the trigger. |
| MSRV support matrix says all three platforms | `book/src/reference/support-matrix.md:37` vs current `ci.yml`: MSRV on Linux only; stable on Linux/macOS/Windows. |
| CI1 remains open in support/conformance docs | `support-matrix.md:16`, `conformance-statement.md:73` vs branch COR-12 recorded done. Verify exact evidence and keep uncertainty about unestablished root cause; frozen release records retain historical truth. |
| Unsafe description may be incomplete | Recompute actual library/build/test/benchmark scope and exemptions; avoid sweeping claims about dependencies or unverified targets. |
| Handoff and CLAUDE instructions drift | ENG-05; point to actual canonical quick preflight and current state. |

Do not change a historical version's claim merely because current HEAD has a new status. Distinguish the versioned release record, current development snapshot and live project policy.

### 13b — Rewrite, do not merely shorten indiscriminately

Keep visual identity and the independent SDK disclaimer. Put a genuinely runnable quick start immediately after concise positioning. The README should make it easy to understand why someone would adopt the SDK, where to start, what is supported and what remains uncertain.

Recommended structure:

1. Name, concise description, essential badges/links and independent implementation status.
2. Minimal agent and client quick start against the released crate version (or explicitly identified development version). Show expected output and required protocol header/feature only where necessary.
3. Key differentiators: Rust-first API, standard A2A interoperability, task lifecycle/delegation, persistent stores and production controls. Explicitly identify SDK-specific extensions, custom WebSocket binding and preview/out-of-workspace components; compatible peers are required for extension semantics.
4. Compact supported-capabilities and crate-selection overview. Link to authoritative feature/support matrices rather than restate them in exhaustive prose.
5. Production usage, verified guarantees and limitations; link to canonical production reference, support matrix, security and qualification records.
6. Documentation paths and examples by user goal; concise contribution/security/license information.

Move detailed historical explanations, full method lists, extensive feature tables, benchmark methodology, old conformance failures, MSRV history and detailed gate instructions to their existing authoritative book/reference/evidence locations. Keep the README factual, readable and substantial enough to run the example. Do not create a new line-count gate for editorial quality.

### Suggested positioning (adapt after verifying actual supported behavior)

> A type-safe, async Rust SDK for the Agent2Agent (A2A) protocol. Build agents that communicate, delegate work, stream results and operate across service boundaries.
>
> - Interoperability: A2A v1.0.1 over JSON-RPC, HTTP+JSON and gRPC, with an additional custom WebSocket binding.
> - Agent coordination: cancellation, leases, budgets, steering and durable recovery through SDK-specific extensions, where supported by compatible peers and deployment configuration.
> - Production controls: authentication, tenant isolation, persistent task stores, resource limits, graceful shutdown and OpenTelemetry.
> - Transparent verification: published conformance evidence, support policies and documented limitations.
>
> a2a-rust is an independent implementation, not the official A2A SDK. SDK-specific extensions require compatible peers. See the support and qualification matrices for the scope of verified guarantees.

The previous reported official TCK figures are versioned evidence, not automatically claims about local HEAD. Avoid implying that 87 graded MUST requirements and zero failures means every requirement passed. Preserve the distinction between passed, failed, ungraded/manual/skipped and locally cited evidence. Do not use absolute production, security or compliance claims unsupported by measurements.

**Acceptance:** README offers a verified adopter path, clear positioning, accurate standard-vs-extension distinctions, and concise authoritative links. Compile and execute its minimal example from a clean consumer project; verify versions, link targets, conformance numbers and supported features against their sources. Existing documentation and release gates still work or are replaced with stronger factual verification. Demonstrate that important material was relocated, not discarded.

## ENG-14 — Reorganize the GitHub book and make documentation maintainable

**Problem:** `book/src/SUMMARY.md` has 223 chapter links. Much of the content is valuable, but multiple reader journeys, historical material and duplicated factual tables compete in the main navigation. Versioned pages also link to `/blob/main/` for release-specific policies and evidence.

### 14a — Reader-oriented organization

Reorganize the primary navigation around actual tasks. Retain useful existing pages and deep links; use redirects or aliases where necessary so prior references do not rot.

| Reader journey | Content |
|---|---|
| Learn | Installation, minimal agent/client, tasks/messages, streaming, basic delegation, first successful run |
| Build | Authentication, stores, transport bindings, error handling, tool loops, delegation patterns, integration examples |
| Operate | Canonical production deployment, configuration, readiness, observability, capacity, scaling, upgrades, backup/restore, troubleshooting |
| Reference | Rustdoc/API, feature and config tables, protocol/extension semantics, support matrix, conformance, known limitations |
| Contribute / evidence (secondary navigation) | Developer setup, gate commands, architecture decisions, audits, historical conformance and benchmark records |

Preserve the version selector, stable URLs, accessibility and existing branding. Do not turn the guide into a long chronological project diary. Teach users what to do, explain why when relevant and link historical rationale only where useful. Keep reference pages exact and navigable; avoid reproducing entire rustdoc in hand-maintained prose.

### 14b — One authoritative source for factual documentation

| Fact | Canonical authority |
|---|---|
| Crate versions, features, feature implications, MSRV | Cargo manifests and pinned toolchain configuration |
| Supported CI configurations | Canonical workflow/gate matrix |
| Public API and signatures | Rustdoc/public API metadata |
| Open findings, current status, known limitations | Existing authoritative register/program status |
| Conformance and mutation results | Actual versioned test artifacts/evidence, with SHA, pin and denominator |
| Production capabilities / qualification | Capability/profile definitions and versioned measured qualification records |
| Configuration defaults | Implementation or structured configuration definitions |
| Release history / changes | Canonical changelog and immutable per-release records |

Generate or verify factual tables from their authorities where simple. Keep human explanatory prose and editorial choices handwritten. Avoid inventing a large documentation generator, and avoid producing a second copy of every source file. Do not manually update multiple facts that can be derived once.

Review `scripts/check_doc_versions.py`, feature-table checks, release-note generation, mdBook source and `scripts/build_docs_site.py` as an integrated system. Versioned docs must link to the correct release tag/immutable evidence for release-specific claims. Explicitly live policy or project-status links may target `main` and should be identified as live. The latest released book, older versioned books and `/dev/` must not silently mix incompatible evidence. Do not rewrite immutable historical releases without an approved correction mechanism.

### 14c — Examples that teach correct modern usage

Align with DVX-02/03/04/08 and related work:

- Make the minimal example genuinely small and complete without disguising essential error handling or security assumptions; leave advanced operational setup in the production reference.
- Teach existing ergonomic APIs rather than hand-written boxed futures or boilerplate where helpers express the same semantics. Do not abstract away important lifecycle behavior solely to make examples shorter.
- Verify complete examples, not just `rust,no_run` snippets. Use clean Cargo projects with exactly advertised dependencies, features and version; test minimal agent/client, delegation with supported extensions and canonical production deployment. Keep example checks focused and reuse the existing harness.
- Include expected output, explicit security/development assumptions, configuration, error handling and cleanup where the reader needs them. Link to compatibility and troubleshooting guidance from the relevant page.

**Acceptance:** validate the principal reader journeys through real commands and observed output; versioned docs build, internal links and previously published URLs resolve, code examples and feature combinations are accurately verified; documented support/feature/configuration facts cannot drift independently. Retain historical evidence and important limitations. Do not add a gate for subjective writing preferences.

---

# Track V — Production qualification and release engineering

## ENG-15 — Canonical production deployment and operator experience

**Problem:** individual features are substantial, but their composition must be demonstrably safe and operable. The existing DVX-03 production reference and OBS/SCL workstreams are a good base. Do not create a new product or gateway merely for a showcase.

### 15a — One qualified reference deployment

Extend `examples/deploy-agent` and its deployment manifests/book pages or the already designated canonical reference. Provide a complete supported configuration, with local/demo and production profiles clearly distinguished. Include only controls appropriate to the chosen deployment; document which depend on operator infrastructure.

Cover authentication, caller/tenant scope, persistent stores, claims/leases/halts, admission and resource limits, TLS/proxy boundaries, readiness/liveness, graceful shutdown, telemetry, audit as appropriate, durable outbox, migrations, backup/restore and configuration validation. Avoid hard-coded production credentials and avoid examples that advertise capabilities they do not actually implement.

**Acceptance:** build/run the reference from actual packaged or candidate code; exercise real authenticated traffic, persistence, lifecycle and recovery; verify profile report and effective settings; demonstrate startup rejection of invalid production config; run the documented deployment/recovery commands. Distinguish library guarantees from deployment responsibilities. A successful `build()` or profile report is not qualification of the whole system.

### 15b — Useful operator signals and troubleshooting

Reuse OBS-01..08 and applicable SCL/DVX items. Prioritize actual diagnostic and alerting value:

- Database pool utilization, wait/acquire failures, read/write availability and query latency.
- Admission queue depth/wait time, overload refusal and resource saturation.
- Outbox backlog/oldest age, delivery failures, recovery progress and dead-letter/terminal policy as applicable.
- Claim loss, lease-expiry backlog, oldest overdue recovery work, reaper progress and failures.
- Stuck-task/recovery lag, event-log lag, stream churn and unexpected termination.
- Telemetry export failure visible independently of the failing exporter, bounded cardinality, and controlled sensitive data exposure.
- Readiness, upgrade and incident runbooks showing how to diagnose the above from actual signals, not dashboards full of unvalidated metrics.

**Acceptance:** deliberately trigger representative faults and verify that the operator can detect, distinguish and respond to them; telemetry loss and high-cardinality inputs cannot conceal or create an incident. Verify metrics/alerts against real emitted values and documented configuration. Avoid adding metrics without a consumer or diagnostic purpose.

## ENG-16 — Performance, capacity and recovery qualification

**Problem:** the readiness bar is candid about missing coverage. Existing measurements emphasize selected loopback and single-process workloads; conformance, fault qualification and performance measurements are different forms of evidence. Do not conflate them.

Use the existing PRF, SCL, OBS packages and target sheet. Reconcile what was actually measured at current HEAD before planning new runs.

- Complete missing readiness-bar rows and topologies according to existing approved scope: streaming and continuations, supported bindings, relevant persistent backends, replica faults, database restart, resource cleanup, malformed/slow input, push failure, scaling. Include parked tasks and lease/audit churn at fleet scale.
- Measure realistic workloads: tail latency, throughput, queueing, error/refusal rates, CPU, allocations, wakeups, memory, connection/task count, SQL statement counts and write amplification. Distinguish open-loop/sustained load from a closed-loop echo microbenchmark and state reference host, build profile, features, store and workload.
- Establish a resource/capacity plan for multi-replica deployments, including pool sizes and database connection budgets. Test failure and recovery under saturation, not only idle health. Assess SQLite behavior under concurrent readers/writers, disk pressure and restart; don't imply cross-host network filesystem support.
- Prioritize existing measured performance candidates (PRF-01..08) rather than speculative clone or allocation changes. Measure before/after; preserve behavior, correctness, security and tail latency. Consider deterministic instruction/allocation/statement-count regressions where appropriate, and keep noisy hosted performance measurements honest.
- Qualify schema migration, backup/restore, supported rollback and mixed-version deployments with actual data and relevant stores. Explicitly record unsupported combinations; production claims must be scoped to demonstrated behavior.

**Acceptance:** reproducible measurements at exact SHA, comparable before/after evidence for optimizations, recorded pass/fail/unmeasured status per readiness row and topology; no unsupported blanket "enterprise-ready" claim. Resolve existing open qualification work rather than create a parallel catalog.

## ENG-17 — Release compatibility, support policy and repository protection

**Problem:** source, wire, behavioral and persisted-data compatibility are separate. Release and repository enforcement can give misleading assurance if policies are not connected to actual evidence.

- Extend the existing release qualification and FND-09. Ensure mandatory lint/build environment, pinned tools, locked graph and actual gate requirements agree with CI. Decide the existing informational-nightly/release-evidence inconsistency according to the program's outstanding maintainer decision; do not silently make a required gate informational.
- Verify package and public API compatibility with semver checks across supported feature sets and actual consumer builds. Supplement API compatibility with wire, storage schema, persisted data, extension behavior, deprecation and upgrade/rollback tests. Apply existing release/version cadence and stability policy; do not bump versions merely to conceal a defect or evade review.
- Review the release support matrix: at review anchor, only the newest minor line receives fixes and there is no overlap or LTS. Explain the operational implications for adopters and present viable support-policy options. Do not promise LTS, security SLAs or overlapping support without maintainer approval and sustainable capacity.
- Inspect repository protection: the `protect-main` GitHub ruleset was returned as `disabled` at the review anchor ([ruleset](https://github.com/tomtom215/a2a-rust/rules/13934282)); separate branch protection could not be verified with available permissions. Re-check actual settings and intended required checks. Propose a small stable set of aggregate required checks that cannot pass on missing mandatory results, and reconcile names with current jobs. Maintainer alone approves/enables settings, review rules and bypass policy. Do not weaken enforcement to ease agent merging.
- Preserve truthful DCO, human review and AI assistance disclosure, signed release/provenance and existing supply-chain controls. The agent must not represent a human certification it does not have authority to make.

**Acceptance:** release qualification identifies the exact intended source tree, configuration and artifacts; tests exercise known environment/compatibility drift; support docs accurately state approved guarantees; actual protection state is either enforced and verified by the maintainer or explicitly recorded as an external blocker. Do not block unrelated ready engineering work on a settings or policy decision.

---

# Track VI — Continuous integration of the work and completion

## ENG-18 — Execute, integrate, verify and keep going

### Work rhythm (not a session/PR plan)

- Take the highest-value ready work, implement a coherent slice, reproduce/fix/verify its specific invariants, record concise evidence and immediately proceed to the next ready package. Group independent fixes when this avoids repeated builds or redundant changes. Use parallel sub-agents/worktrees only when available and genuinely beneficial; coordinate shared files and avoid duplicate investigation, competing Cargo locks or simultaneous disk-heavy builds.
- Prefer behavior-preserving refactoring after the corresponding regression tests exist. Small coherent commits are useful for review and bisecting; **they do not require individual PRs or sessions**. Integrate and verify interacting changes together. Do not abandon the ongoing work or reset it just to start a new package.
- Reuse the program's `--next` and status checker. A package waiting for one decision does not halt the entire queue. Continue with unrelated ready work. Do not create an audit-only deliverable instead of implementing confirmed defects and worthwhile simplifications.
- Do not repeatedly run the entire local or hosted matrix after small edits. Use relevant focused tests, feature checks, quick preflight and incremental mutation during development; consolidate final exact-tree qualification. Do not push speculative fixes just to get a new CI verdict. No automatic full manual run followed by an identical full PR run without a reason.

### Canonical verification starting points

Use actual current repository commands, not stale prose. The following existed at the review anchor; reconcile names, dependencies, environment and options after changes. They are starting points, not proof that all configurations run:

```bash
# Current plan and exact tree
python3 docs/program/tools/plan_check.py . --next
git rev-parse HEAD
git status --short

# Build-free checks and inventory
scripts/preflight.sh --quick
scripts/preflight.sh --list

# Examples of focused workflow execution (Linux harness, not all-runner parity)
python3 scripts/run_workflow_job.py .github/workflows/ci.yml static-checks
python3 scripts/run_workflow_job.py .github/workflows/ci.yml doc
python3 scripts/run_postgres_suites.py --plan

# Representative feature extremes; match current CI env/toolchain/lockfile policy
cargo nextest run --profile ci --workspace --all-features
cargo nextest run --profile ci --workspace --no-default-features
cargo test --doc --workspace
cargo test --doc --workspace --all-features
cargo test --doc --workspace --no-default-features
```

Run the actual isolated feature configurations, backend-specific ignored suites, examples, conformance, semver, deny, packaging, mutation and platform checks required by the current canonical gate inventory. Verify lockfile/toolchain identity and service setup. `run_workflow_job.py` cannot establish Windows/macOS parity and may report unsupported action/runner expressions as incomplete. Do not treat the sample commands above as a substitute for the complete gate inventory.

When authorized to inspect/retry hosted CI, collect the exact run/job/step evidence. On the same commit, `gh run view RUN_ID --log-failed` and `gh run rerun RUN_ID --failed` are useful; a targeted job rerun or diagnostic workflow can avoid repeating successful work. A result on an old SHA does not qualify a new one. Do not retry actual test assertions just to obtain a pass.

### Evidence rules

For each meaningful change, keep a concise record sufficient for the maintainer and next agent to verify it. Use existing commits, tests, machine-readable result files and current register; avoid duplicative per-package reports unless they add value. At minimum:

| Evidence field | Requirement |
|---|---|
| Finding / existing package | ID and exact invariant/defect; distinguish new issue, existing issue and hypothesis |
| Before | Failing-first command and relevant failure or measured baseline; if disproven, evidence why |
| Implementation | Commit(s), relevant symbols and what changed; compatibility implications |
| After | Actual commands, selected tests/configurations and outcomes, including negative tests |
| Context | Exact source SHA/tree, OS, Rust/tool versions, feature flags, lockfile identity, service/topology and relevant environment |
| Coverage | Expected versus executed tests/configurations/mutants/artifacts; justify legitimate zero work |
| Limitations | PASS / FAIL / NOT RUN / INCOMPLETE (or N/A with rationale); distinguish local from hosted evidence |
| Remaining work | Concrete unresolved risk, dependency or maintainer decision; next ready work |

For final qualification, ensure the exact final commit/tree includes the last documentation, ledger, configuration and handoff updates. If final evidence is stored outside the commit to avoid self-referential SHA problems, reference that evidence honestly. Do not claim that a preceding tree, a dirty checkout or a differently configured runner proves the final one. Where GitHub tests a synthetic merge commit, record that tested tree and its relationship to the PR head/base.

### Completion criteria for the program

Do not mark the packet complete merely because one PR is green or because P0 items have been addressed. Completion is supported by the actual package acceptance evidence, or explicit maintainer acceptance of documented residual risk. Continue across the queue as far as the current session and environment permit.

- Current branch correctness findings are resolved or explicitly accepted with truthful limitations, not hidden behind mitigations or exclusions.
- Mandatory gates preserve their enforcement and denominator; qualification cannot pass on missing or vacuous execution.
- Measured complexity/coupling and CI/context-cost baselines exist and are used to choose refactors; before/after data establishes benefit where claimed.
- Repeated semantic implementations and manual factual copies are reduced; lifecycle/security/transport rules have clear owners and actual regression evidence.
- Production profiles and readiness claims are truthful; real persistent, multi-replica, failure, upgrade and recovery tests support the stated scope.
- README, book, release evidence and agent instructions are accurate, navigable and version-aware; examples actually work as documented.
- The current program, finding register and handoff reflect the real state, with historical evidence retained and no competing source of truth.

### Final maintainer handoff

When reporting progress or reaching a genuine blocker/authorization boundary, provide one consolidated, concise status update:

1. Exact branch/HEAD and working-tree state; what was integrated locally and what (if anything) was pushed with authorization.
2. Packages completed and acceptance evidence; partial packages and concrete remaining work; disproven findings and why.
3. Actual verification matrix, failed/incomplete/unrun checks and reason, with artifact/commit links. No assumed green CI.
4. Before/after measurements where work claims a reduction in complexity, coupling, duplicated behavior, CI or context cost.
5. Compatibility, security and operational consequences; maintainer decisions genuinely required, with concrete tradeoffs.
6. Next ready packages to continue, not instructions to start a separate Claude session or open a separate PR for each one.

**Do not invent a completion timeline or effort estimate. Do not ask for routine permission to continue ready implementation work.** Maintain the user's authority over external actions and material product decisions; otherwise keep executing. The desired outcome is as much complete, integrated, verified engineering improvement as possible, with the remaining state made explicit.

---

## Maintainer decisions that may genuinely require approval

These are not a precondition to begin all work. Continue independent packages while waiting for any required authorization.

- If ownership-aware legacy lease migration cannot be made safe: enforceable draining/refusal and mixed-version policy; no silent compatibility loss.
- Public API, behavioral or persisted-format breaking changes that cannot be avoided through a compatible migration; apply existing stability policy and document actual impact.
- Repository protection settings, review/bypass policy and required-check configuration; verify separate branch-protection state where permissions allow.
- Changes to promised security-support overlap, supported release lines, production SLAs or enterprise commitments. Do not promise unsupported obligations.
- Publication, pushes, PR creation/merge, release tags, external upstream submissions or other actions outside the agent's authorized scope.

## Explicit non-goals

No broad rewrite, micro-crate proliferation, artificial line-count reductions, mandatory ceremony for trivial changes, vanity metrics, indiscriminate test growth, indiscriminate new guards, premature abstraction, speculative performance tuning, weakening gates, hiding incomplete verification, or claims of production/compliance guarantees without actual evidence. No time/effort estimates. No artificial one-work-package-per-Claude-session or one-work-package-per-PR restriction.

**Guiding standard:** engineering excellence should make the next correct change easier, not merely make the previous incorrect change harder to repeat.
