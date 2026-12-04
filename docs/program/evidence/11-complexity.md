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
  cycles (measured since 2026-12-03: *Dependency direction* below), duplication beyond the copies a gate already pins, and public API surface. The tools that fit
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

## Dependency direction, cohesion and duplicated authority (R-037, 2026-12-03)

File and function lengths are within their gates, and that says nothing about whether a module depends
only on what is below it, or whether a rule has one owner. This section reviews that, for the server crate,
where the lifecycle defects of ENG-07 were.

**Method.** `python3 scripts/metrics/module_cycles.py crates/a2a-protocol-server/src 2` resolves every
`crate::` and `super::` path of production code to a module, two segments deep (`handler::messaging`,
`store::halt`), and prints the cycles of the graph that gives, with the edges and the files behind each. Its
limits are in its docstring: a bare `use some_mod::...` inside a module and macro-generated paths are not
seen, so the graph is a lower bound; parent and child edges are not counted, because a Rust module's
children implementing their parent's type (`impl RequestHandler` in `handler/*`) is the language's way to
split a type, not an inversion. The commit that added this section has the before and after output.

**Moved, each to the module that owns it, the old path re-exported where it was public:**

- `HaltScope`, the halt store's key, from `handler::halt` to `store::halt::scope`: the store no longer
  reaches up into the handler for its own key.
- An error's wire details (`error_details`, `rest_error_details`, `bad_request_detail`, the `Struct` detail
  type) from `streaming::sse` and `dispatch::rest` to `error::details`. `sse` called into `dispatch::rest`
  and `dispatch::rest` into `sse`, and `error` called into `sse`: the error type depended on the streaming
  layer, which depended on the dispatcher. This was the edge that held most of the crate in one cycle.
- The history caps (`MAX_TASK_HISTORY_MESSAGES`, `_BYTES`, `TASK_HISTORY_LIMIT`) from the send path
  (`handler::messaging::decisions`) to `store::task_store::history`, beside the `HistoryLimit` they
  instantiate; `WatchedExecutor` from `handler::messaging::execute` to `handler::event_processing::watched`,
  with the collectors that poll it; `SHUTTING_DOWN` from `handler::messaging` to `handler::shutdown`. The
  event processor no longer depends on the send path that calls it.
- `ends_turn`, whether an event ends a turn, from the handler's push lanes to `push` (2026-12-04): the
  outbox's contract and push health decided by it through `crate::handler`, so `push::outbox` sat in the
  handler cycle on that one edge. Measured with the method above at depth 2, before: 775 edges, 9 cycles,
  largest 20 modules; after: 774 edges, 9 cycles, largest 19, `push::outbox` out of it. Crate-private,
  so no public path changed.
- The handler cycle itself (ENG-07 step 6, 2026-12-04), by moving each type the handler's parts named
  back to the module that reads it, or by having the dependent module declare what it reads:
  - `HandlerLimits` and `TerminalConfirmation` from `handler::limits` to `limits`, below the handler and
    the push and streaming parts that read them; public as `handler::HandlerLimits` as before.
  - `audit` names `store::halt::HaltScope`, its owner, and `audit_hook` is in `handler`, where the field is.
  - `rpc_span` reads four things of the handler serving a call (trace policy, agent card, baggage
    policy, metrics) through its own crate-private trait `Served` (`rpc_span/served.rs`), which the
    handler implements (`handler/served.rs`); `InboundTracePolicy` is defined in `rpc_span`, which applies it, and
    re-exported where it was. The public `BindingSpan::open(&RequestHandler, ..)` keeps its signature
    and is defined in `handler/served.rs`.
  - Signing a `SendMessage` result (`signed`) is in `handler::messaging`, beside the result type, not
    in `provenance`.
  - The subscription counter (`Subscribers`, `SubscriberSlot`) is in `streaming::subscribers`, beside
    the reader that holds a slot; the handler's bounds on it stay in `handler/subscribers.rs`.
  - `CallerIsolation` is in `handler::tenant_resolution`, where it is read; the builder imports it.

  Measured with the method above at depth 2, before (`b394d75d`): 237 modules, 774 edges, 9 cycles,
  largest 19 (`audit`, `builder`, `handler` and seven of its children, `profile`, `provenance`,
  `push::gate`, `push::health`, `push::request`, `push::sender`, `rpc_span`, `store::traced`,
  `streaming::event_queue`). After: 240 modules, 775 edges, 10 cycles, largest 8 (the store and metrics
  cycle below). The handler is in no cycle with a module outside it; the one left inside it is
  `handler::claims`, `event_processing` and `messaging` (below). The tenth cycle is `push::request` and
  `push::sender`, which were inside the 19. `rpc_span`'s production code no longer names
  `RequestHandler`. No test changed but for the module paths it names.

**What remains, and why it is kept.**

- *The handler cycle* (until 2026-12-04, above): the configuration and helper types the handler's parts
  named back. Not done: the handler's fields stay `pub(crate)` to its children, so broad access within
  the handler is unchanged; only `rpc_span`'s was narrowed to what it reads. *Access from outside the
  handler, reviewed 2026-12-04* by compiling the server crate (all features, all targets) with every
  `RequestHandler` field made `pub(in crate::handler)` and reading the privacy errors (E0616, which a
  write would raise too): outside `handler`, production code reads six fields and writes none. These are
  `agent_card::per_caller`, which reads the extended-card provider, push sender and advertised extensions
  it builds a caller's card from; the dispatchers, which read `agent_card` and `inbound_trace_policy`; and
  `serve::connections`, which reads `metrics`. The others are tests (`profile`'s, `builder`'s and the
  dispatchers' own). The handler is built in one place and nothing outside it changes a field afterwards,
  so these are reads of configuration fixed at construction across the crate's own boundary; accessors
  would change no reachable state, and none were added.
- *`claims` and `event_processing`.* The reaper ends a task through `event_processing::ending` and
  `end_status`, the one place an ending is written and told (ENG-07 step 3, `d9b2ac11`); `event_processing`
  names `claims::TurnClaim` for the claim it keeps. The cycle is the price of one authority for endings,
  which is the point of ENG-07. `claims` also names `messaging::terminal::TerminalTracking`.
- *Store and metrics.* The stores record their own metrics, and `otel` reads the tenant context for its
  labels. Instrumentation, not control flow.
- *Inside `tool_loop`, `skills`, `audit` and the SQL stores' migrations:* small cycles between modules of
  one feature that are split for length, not for layering.

**Duplicated authority, looked for by behaviour rather than by text:**

- One constructor each now: the `failed` status (`end_status`, `e82bc9a0`), the `canceled` status
  (`cancel_cause::canceled_status`, `70895f7d`), the ending write's decision (`d9b2ac11`), a WebSocket
  result's serialization (`result_value`, `70895f7d`, which also fixed a serialization failure answering
  success with `null`).
- Three paths tell an ending (an ending written outside a turn, the background processor's, the sync
  collector's `end_here`). They differ in what they must keep, not in what they decide: the processor's
  writes at a log position with delivery buffered at least once, and `end_here` records an explicit
  marker. They share the decision (`d9b2ac11`) and the status constructors. Since 2026-12-04 (ENG-07 step
  4) every ending written outside a turn, `CancelTask` of a task no turn runs and the reaper's abandoned,
  lapsed-lease and halted passes, goes through one step, `handler::event_processing::ending::Ending`:
  reserve the outbox rows, write the status, release or leave the rows by what is known of the write,
  then arm and tell. The processor's own terminal and supersede paths do not use it yet (register X4-37).
- **Found 2026-12-03, since resolved (`a8791dee`):** the two shutdown answers shared one text. A send
  refused at shutdown before work is `Unavailable` with a retry-after and the not-accepted mark
  (`SHUTTING_DOWN`); a send the sync collector stops after acceptance under DurableProduction, its task
  already stored, is `InternalError` with its own text (`SHUT_DOWN_AFTER_ACCEPTANCE`): they are two
  conditions, and now say so.
- Not reduced: the complexity of the two event folds (`process_event_with`, `process_event`) above. They
  are the lifecycle core and are reduced only with ENG-07 step 4's tests in place.
