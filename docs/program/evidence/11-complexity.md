<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# E11: complexity, as the compiler measures it (ENG-04a)

Measured 2026-11-28 with `scripts/metrics/rust_complexity.py run` (clippy's `cognitive_complexity` and
`too_many_lines`, both thresholds 0 in a configuration of the script's own, `--workspace --all-targets
--all-features`, rustc 1.100.0) on the working tree at `11943756` with the `build()` refactor applied
(committed as `55bf0089`); the "before" figure for `build()` is the same run at `11943756`. The data (8 MB)
is not kept: `run` regenerates it, and `report` gives this page's tables from it beside
[`metrics/change-history.json`](metrics/change-history.json) (ENG-04b).

## Method and its limits

- **Why clippy.** It scores from rustc's own syntax tree, so the edition and every feature are what the
  build sees. `rust-code-analysis` 0.0.25, the latest, pins `tree-sitter-rust =0.20.3`, older than the
  let-chains this code uses (36 sites in the server crate), and is not used.
- **What is counted.** 6262 production functions (the table below shows the five library crates); across
  the workspace, all kinds, 21340 functions, and
  7344 closures that clippy scores apart from their function
  (and gives no length) are reported and not counted as functions. Generated code (the build scripts'
  prost and tonic output, and files marked generated) and test code (`tests/`, `benches/`, `examples/`,
  `*_tests.rs`, `mod tests`) are kept apart.
- **What it cannot see.** Up to 54 functions under `#[allow]` of either lint: an
  attribute in the code outranks the command line. Length is capped by policy: every crate denies
  `too_many_lines` at 60, so production length tops out at 60 and the functions above it are the allowed
  ones (`build()` was one). Cognitive complexity has no such gate, and reaches 94.
- **Not measured here:** McCabe cyclomatic complexity (clippy has none), fan-in and fan-out, dependency
  cycles, duplication beyond the copies a gate already pins, and public API surface. The tools that fit
  without a parser of their own: `cargo modules` (rust-analyzer) for dependencies and cycles, rustdoc
  JSON (`cargo +nightly rustdoc -- -Z unstable-options --output-format json`) for the API surface.

## Production code, per library crate

| Crate | Kind | Functions | Cognitive p50 / p90 / max | Lines p50 / p90 / max |
|---|---|---:|---|---|
| a2a_protocol_client | production | 1072 | 1 / 4 / 62 | 4 / 23 / 60 |
| a2a_protocol_discovery | production | 26 | 1 / 3 / 4 | 4 / 22 / 26 |
| a2a_protocol_server | production | 4350 | 1 / 5 / 94 | 5 / 25 / 60 |
| a2a_protocol_types | production | 688 | 1 / 2 / 12 | 4 / 16 / 55 |

## The most complex production functions

| Function | File:line | Cognitive | Lines |
|---|---|---:|---:|
| `pub(super) async fn process_event_with(` | crates/a2a-protocol-server/src/handler/event_processing/background/state_machine.rs:152 | 94 | — |
| `async fn execute_request_with_query(` | crates/a2a-protocol-client/src/transport/jsonrpc.rs:240 | 62 | — |
| `async fn process_event(` | crates/a2a-protocol-server/src/handler/event_processing/sync_collector.rs:709 | 50 | — |
| `pub async fn run_all<F, Fut, O>(fresh: F)` | crates/a2a-protocol-server/src/push/outbox/contract.rs:220 | 39 | 21 |
| `pub(super) fn judge<B>(` | crates/a2a-protocol-server/src/push/request.rs:186 | 39 | 36 |
| `pub fn build(self) -> ServerResult<RequestHandler> {` | crates/a2a-protocol-server/src/builder.rs:1285 | 38 | — |
| `fn read_env_roots(` | crates/a2a-protocol-client/src/tls.rs:233 | 35 | 52 |
| `pub fn read_env_roots(` | crates/a2a-protocol-server/src/net/roots.rs:99 | 35 | 52 |
| `pub async fn attempt(` | crates/a2a-protocol-server/src/handler/event_processing/background/push_delivery/mod.rs:300 | 34 | 51 |
| `async fn listen(on: ListenOn, signals: broadcast::Sender<HaltSignal>) ` | crates/a2a-protocol-server/src/store/halt/postgres.rs:174 | 34 | 39 |
| `async fn listen(pool: PgPool, on: LogListen, wakers: LogWakers) {` | crates/a2a-protocol-server/src/store/log_notify.rs:165 | 33 | 33 |
| `fn retry_in(` | crates/a2a-protocol-client/src/retry.rs:434 | 32 | 28 |
| `async fn replay_after(` | crates/a2a-protocol-server/src/handler/lifecycle/subscribe.rs:415 | 32 | 57 |
| `pub(super) async fn deliver_steering(&self) {` | crates/a2a-protocol-server/src/handler/claims/steering.rs:91 | 31 | 54 |
| `async fn listen(pool: PgPool, signals: broadcast::Sender<()>) {` | crates/a2a-protocol-server/src/store/claim/postgres_steering.rs:218 | 31 | 30 |

## Complexity beside change

Production functions in the top tenth by complexity (>= 4) in one of the 15 production files changed most since 2026-01-01 (change_history.py's list): 76.

| Function | File:line | Cognitive | Lines | File commits (fix-linked) |
|---|---|---:|---:|---|
| `async fn process_event(` | crates/a2a-protocol-server/src/handler/event_processing/sync_collector.rs:709 | 50 | — | 57 (9) |
| `pub fn build(self) -> ServerResult<RequestHandler> {` | crates/a2a-protocol-server/src/builder.rs:1285 | 38 | — | 88 (25) |
| `async fn execute_request(` | crates/a2a-protocol-client/src/transport/websocket.rs:881 | 27 | 56 | 47 (4) |
| `async fn process_ws_message(` | crates/a2a-protocol-server/src/dispatch/websocket.rs:1184 | 23 | — | 72 (9) |
| `async fn finish_write(` | crates/a2a-protocol-server/src/streaming/event_queue/in_memory.rs:606 | 22 | 52 | 55 (5) |
| `async fn run(` | crates/a2a-protocol-server/src/handler/event_processing/sync_collector.rs:364 | 18 | 50 | 57 (9) |
| `fn warn_dropped_per_request_headers(` | crates/a2a-protocol-client/src/transport/websocket.rs:1083 | 17 | 21 | 47 (4) |
| `async fn accept_loop(` | crates/a2a-protocol-server/src/dispatch/websocket.rs:537 | 17 | 43 | 72 (9) |
| `pub(crate) async fn collect_then_follow(` | crates/a2a-protocol-server/src/handler/event_processing/sync_collector.rs:276 | 17 | 53 | 57 (9) |
| `async fn next_frame(` | crates/a2a-protocol-server/src/dispatch/websocket.rs:865 | 15 | 34 | 72 (9) |
| `async fn unless_superseded(` | crates/a2a-protocol-server/src/handler/event_processing/sync_collector.rs:535 | 15 | 28 | 57 (9) |
| `fn settle_lag(` | crates/a2a-protocol-server/src/streaming/event_queue/in_memory.rs:1701 | 15 | 20 | 55 (5) |
| `pub async fn on_send_message(` | crates/a2a-protocol-server/src/handler/messaging/mod.rs:80 | 14 | 49 | 61 (8) |
| `async fn handle_tasks_catchall(` | crates/a2a-protocol-server/src/dispatch/axum_adapter.rs:550 | 12 | — | 56 (10) |
| `async fn fold(` | crates/a2a-protocol-server/src/handler/event_processing/sync_collector.rs:471 | 12 | 34 | 57 (9) |
| `async fn on_executor_finished(` | crates/a2a-protocol-server/src/handler/event_processing/sync_collector.rs:672 | 12 | 26 | 57 (9) |
| `async fn send(&self, frame: WsMessage) -> bool {` | crates/a2a-protocol-server/src/dispatch/websocket.rs:1103 | 11 | 25 | 72 (9) |
| `async fn on_claim_lost(&self, task_id: &TaskId, state: &mut CollectState) -> Ser` | crates/a2a-protocol-server/src/handler/event_processing/sync_collector.rs:573 | 11 | 15 | 57 (9) |
| `fn write_charged<'a>(` | crates/a2a-protocol-server/src/streaming/event_queue/in_memory.rs:801 | 11 | 47 | 55 (5) |
| `fn settle_from(&mut self, after: u64, through: u64, replay: Option<CatchUpPage>)` | crates/a2a-protocol-server/src/streaming/event_queue/in_memory.rs:1731 | 11 | 24 | 55 (5) |
| `async fn next_live(&mut self) -> Option<A2aResult<StreamEvent>> {` | crates/a2a-protocol-server/src/streaming/event_queue/in_memory.rs:1827 | 11 | 40 | 55 (5) |

(The first 21 of the list; `report` prints all of it.)

## What the measurements say, and what was done

- **Acted on:** `RequestHandlerBuilder::build`, 54 and about 650 lines in the most changed production file
  (88 commits, 25 fix-linked): its checks before any field moves are now five methods in
  `builder/validate.rs`; `build()` is 38 (`55bf0089`).
- **Candidates, by both measures** (each needs its own change with tests first; none is a mechanical
  extraction like `build()`'s): the background state machine's `process_event_with` (94) and the sync
  collector's `process_event` (50), the task-lifecycle core ENG-07 covers; the client's JSON-RPC
  `execute_request_with_query` (62) and WebSocket `execute_request` (27) and the server's WebSocket
  `process_ws_message`, the transport duplication ENG-08 covers.
- **Duplication a gate pins rather than removes:** `read_env_roots` is in the client (`tls.rs`) and the
  server (`net/roots.rs`) with the same score (35, 52 lines), and `scripts/check_net_copies.py` keeps 18
  such functions identical across two file pairs. Removing the copies needs a home both crates may depend
  on, which is an architecture decision (ENG-08, ENG-10), not a refactor.
  *Correction 2026-12-03 (R-026): the home is `crates/a2a-protocol-net`; `read_env_roots` and the other
  functions the check listed are written once there, and `check_net_copies.py` is removed.*
- **No threshold is proposed.** The numbers rank where to look; none is a gate.
