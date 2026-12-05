<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# E12: the task lifecycle's endings, traced (ENG-07 step 1)

> **A read-only trace of the server at `fa65979e`, 2026-11-29**, made by a delegated reader with grep, file reads
> and `git log`; nothing was built or run for it. Its claims are claims until a test reproduces them: D2, D3 and D11
> were reproduced and fixed in `f0957991` (register `ENG07-D2`, `-D3`, `-D11`), D10 in `b3442589`, D1 in `265b215c`, D4 in
> `7dc30cb5`, D7 in `23770548`, D8 in part in `2243aa54`, D9 (its documentation) in `2b1c5f47`, D5 in `09be8456`
> and D6 after them: every finding is now closed, D8 in part (register `ENG07-D8`). Items marked CONJECTURED were inferred, not checked. Line numbers are not
> used; functions are named.

# ENG-07 step 1: how a task's ending is decided and carried out (trace)

Tree: `fa65979e`. Crate `crates/a2a-protocol-server/src`. Read-only trace: grep, file reads and git log. No
cargo, no tests run. Paths are relative to `src/handler/` unless they start with `src/`.

Shared pieces the rows below refer to:

- `event_processing::append_ending` (event_processing/mod.rs): appends an ending at `max(last_event_seq,
  stored position) + 1`, retried by `persisting`. On failure it calls `note_ending_owed()` and returns `false`.
  A store with no log returns `true`.
- `event_processing::ending::announce_ending` (event_processing/ending.rs): `PushLanes::record_now` (outbox,
  derived ids), then returns `false` if the record is not durable, then `append_ending`, then
  **`deliver_push_bg` awaited inline** if there is no outbox. Returns whether the ending was durably told.
- `background::record_event` (event_processing/background/mod.rs): appends a queued event at its own `seq`.
  It skips `Err` events and events with no seq.
- Audit: `AuditedTaskStore::append_event` → `record_event` (src/audit/task_store.rs) writes `task.event`
  **only when something is appended to the log**. So an audit record exists exactly when a log append exists,
  and an audit append failure is swallowed (`let _ = append_or_report`).
- Fencing: a turn's writes carry the claim token through `TenantContext::capture()` / `CURRENT_FENCE`
  (src/store/tenant/context.rs). The reaper sets it with `TenantContext::scope_partition(partition, token, …)`.
  `on_cancel_task` runs in `TenantContext::scope_request` with no fence.
- The terminal rule: `store::terminal::refuses_write`, which is `stored.is_terminal() && stored != written`.
  The **same** terminal state written again is accepted, and the whole write applies.
- Owed ending: `keeping_claim_if_owed` / `owing_ending` around a turn's processing → `TurnClaim::keep_for_repair`
  → the claim row is left to go stale → `Reaper::finish_ended` → `finish` → `complete_ending`.

## Per-path table

| Path | Decide | Persist | Log | Announce (webhooks) | Audit | Release | On failure |
|---|---|---|---|---|---|---|---|
| **1. Blocking send** (`SyncCollector`, event_processing/sync_collector.rs) | The executor's own terminal event, folded by `SyncCollector::process_event`. `can_transition_to` false → `Err(InvalidStateTransition)`: no write, the request fails. An `Err` queue event → `Failed`, no message. The terminal-in-store fallback is `SyncCollector::close_out`, which adopts the stored status. | `process_event`: status uses `save_status_delta`, snapshot/history use `save`, all through `persisting`. Fenced by the turn claim (captured fence). The store's terminal rule decides conflicts, and `unless_superseded` handles a `TerminalStateConflict` or `ClaimLost`. | `record_event` **before** the fold, for every event **including a terminal one** (`process_event`'s first statement). `close_out`'s ending goes through `append_ending`. | With an outbox and a seq: `PushLanes::reserve` before the fold (`SyncCollector::fold`), settled by `Fate`. Otherwise `CollectState::record_for_push` buffers the event, and `answer()` / the end of `collect_then_follow` → `spawn_push_delivery` → `PushLanes::enqueue_events` (lane; the outbox is recorded **in the lane job**, Fresh ids, result discarded). Buffered pushes go out **after** the log write and after the response. | `task.event` for each logged event, so also for a terminal event the store then refused. | `keeping_claim_if_owed` wraps `collect_then_follow` (messaging/respond.rs `respond_blocking`). The claim is dropped (released) at the end unless an ending is owed. The queue is destroyed, the token removed and `turn.finished` cancelled by `executor_future` (messaging/execute.rs). | Store write fails → `?` propagates → `collect_then_follow` sends `Err` and **returns without `closing()` and without `spawn_push_delivery`**: buffered webhooks of that request are dropped. `append_ending` fails → `note_ending_owed` → claim kept. Lane outbox record fails → discarded, not owed. Death after the log append and before the lane job → the log has the ending, so the reaper's `log_ends_with` is true and it only releases: webhooks never told (the window N06 closed for the processor). |
| **2. Streaming / background** (`Processor`, background/processor.rs, processor/{endings,pending,reconcile}.rs, state_machine.rs) | The executor's terminal event: `state_machine::process_event_with`. In-memory terminal: same state → `NotPersisted`, other → `Refused`. Invalid transition → `fail_invalid_transition` writes **`Failed`**. `Err` event → `Failed`, no message. The fallback is `Processor::close_out`, which reads the store and calls `announce(stored status)`. | `save_status_delta` (status, invalid transition, `Err`), `save` (snapshot, history, artifact replace), `save_artifact_delta`. Fenced by the captured claim. Write failure → `Outcome::StoreFailed` → `reconciled` / `reconciled_ending` read the store back. Unavailable → `pending_ending` → `write_pending_ending` retries with backoff. | Non-terminal events: `record_event` before the fold. Terminal event: **after** the verdict (`Processor::handle` skips `log` for terminal; `conclude` → `record(seq, event)`). Superseded: the verdict at the refused seq (`supersede`). `close_out`/`announce` → `append_ending`. | Seq events: `reserve` before the fold, then `state_machine` `push.push` (inside the reservation scope it only marks). The ending no event carried: `Processor::announce` / `record_ending` → `record_now` **before** `append_ending`, and the lane `push.push` only when there is no outbox. | `task.event` per append. The refused terminal event is not logged, the stored verdict is. | `_claim` is held to the last write. `keeping_claim_if_owed` wraps the spawn (background/mod.rs). `CloseOnDrop` closes the gate. Queue and token as in row 1. | `record_now` not durable → no log append, `note_ending_owed` → claim kept. `append_ending` failure → owed. A store that stays unavailable → retried. At shutdown, one more budget then `note_ending_owed`. Death between the store write and the log → the stale claim's `finish_ended` completes it. |
| **3a. Executor returns `Err` / timeout** (messaging/execute.rs `run_executor`, `write_failure_event`, `failure_status`; messaging/terminal.rs `TerminalTracking::finish_run`) | `finish_run`: `Err((e, class))` → `write_failure_event` → `Failed`, the error text as the agent message, `set_class`, `metadata.error`. A timeout → `BudgetExhausted`. | It is a queued event, so it is persisted by row 1 or row 2. | As row 1 or 2 (sync: before the fold; bg: after the verdict). | As row 1 or 2. | As row 1 or 2. | As row 1 or 2. | `writer.write` fails → trace only, and the task stays non-terminal: the reaper later ends it (`REASON`, transient). |
| **3b. Executor panics** | Sync: `SyncCollector::on_executor_finished(false)`. Bg: `Processor::executor_panicked`. Both build `panic_failure` (event_processing/mod.rs): `Failed` with a fixed message, no class. | Both use **`save`** (whole task), fenced. Bg first `reserve_ending` (outbox rows before the save); a failed save is read back with `ending_written` since R-005 (ENG07-D14): stored → announced, not stored → rows released, unsettled → rows left for the worker. Sync has no reservation. | Both `append_ending`. Sync appends **before** recording the push. Bg appends after `record_now`/`arm_now`. | Sync: `record_for_push` → lane, after the log and after the answer. Bg: `announce(failed.status, reservation)` → `arm_now`, or `record_now`, or the lane `push`. | `task.event` with the append. | As rows 1 and 2. | Sync: save error → `?`, with `unless_superseded` handling refusal and claim loss. Bg: refusal → `supersede`, ClaimLost → `lose_claim`, any other error → metric only, the ending not owed, the task left running for the reaper. |
| **4a. CancelTask, turn runs on this replica** (lifecycle/cancel_task.rs `on_cancel_task`) | `entry.turn.request_cancel(); entry.token.cancel()`. Then the executor's hook runs through a **second** `TerminalTracking` over `writer_for_cancel` (a live queue) with an `ExecutorTurn` that has `request_cancel`, so the cause is `CancelRequested`. Then the handler re-reads and, if not already Canceled, writes `TaskStatus::with_timestamp(Canceled)` + `stamp_status(CancelRequested)`. | `save_status_delta`, **not fenced** (no claim token in a CancelTask request). Terminal rule → `TaskNotCancelable`. The hook's event, folded by the turn's processor or collector, is fenced by the turn claim. | Only through the running turn (row 1 or 2). `runs_here` → `remote = None` → `unattended = false`. | Only through the running turn. | `record_cancel_requested` (audit feature), then `task.event` from the turn's append. | Nothing directly. The turn releases. | If the turn's executor then writes another terminal state: bg `supersede` logs and announces the stored Canceled. Sync `unless_superseded` adopts it and **logs/announces nothing** (see D2). |
| **4b. CancelTask, no turn here** (remote or none) | The same direct `Canceled` + `CancelRequested` write, after the hook runs via `writer_for_cancel` (the throwaway writer if no live queue). Then `publish_cancel` (halt store) and `request_remote_cancel` (claim store) → `RemoteTurn`. | `save_status_delta`, unfenced. | `announce_cancel` → `announce_ending` (`append_ending`) only when `unattended`: `RemoteTurn::None`, or `Unknown` with no claim store and a task that was interrupted. `Running` → the owner's processor (row 2 `supersede`/`close_out`, or row 1). | `announce_ending`: `record_now` then append, else `deliver_push_bg` **inline in the request**, not on the task's lane. | `task.event` with the append. | Nothing (no claim taken). The remote owner's token fires at renewal (`claims::renewal::act_on`) or on the halt-store signal (`halt::sync::cancel_here`): **token only, no `request_cancel`**. | `announce_ending` returns `false` → `trace_warn!` only. No claim row exists, so `finish_ended` cannot find it (CONJECTURED: nothing repairs it). `RemoteTurn::Unknown` with claims configured → never announced by anyone if no turn actually runs. |
| **5. Halt** (halt.rs `RequestHandler::halt`, `halt::stop`; halt/sync.rs poller) | `halt::stop`: `turn.halt(); token.cancel()`. Executor returns → `Stop::after_run` → `Stop::Halted` → `finish_run` → `cancel_with` (hook, else `write_canceled`) → `TerminalTracking::put` stamps `cancel_cause()` = `Halted`. Parked tasks: `Reaper::look_halted` → `end_halted` → `cancel_halted` → `cancel_parked_task(…, CancelCause::Halted)` → `store_ending`. | Running: a queued event, as row 1 or 2 (fenced). Parked: `store_ending` → `save_status_delta`, fenced by the reaper's claim. | Running: row 1 or 2. Parked: `announce_ending`. | Running: row 1 or 2. Parked: `announce_ending` (`record_now` first). | `record_halt` (`halt` record), then `task.event`s. | Running: as the turn. Parked: `store_ending` → `release_lease` **before** announce; claim `release_now`, or `keep_for_repair` if owed. | Executor that ignores its token → nothing is written (by design). Parked: a hook that times out → canceled anyway. Claim lost (`lost`) → `Ending::Later`. |
| **6a. Lease lapses, running turn** (lease/watch.rs `check`, `LeaseWatch::watch`) | `w.turn.lapse_lease(); halt::stop(...)`, which sets halted too → `Stop::Halted` → `cancel_with` → Canceled, cause `LeaseLapsed` (`ExecutorTurn::cancel_cause` checks lease first). | As row 1 or 2. | As row 1 or 2. | As row 1 or 2. | `task.event` via the turn. Metric `lease::LAPSED` at detection. | The per-turn task in `watch` releases the lease on `turn.finished` **unless `is_parked()` or `gone`**, by key `(tenant, task)` only. It does not look at whether the ending is owed or the claim kept. | A store read error stops nothing. A release error is ignored (`let _`). |
| **6b. Lease lapses, parked task** (claims/reaper/lapsed.rs `look_parked` → `read_one` → `end_parked`; lapsed/ending.rs `cancel_parked` → `cancel_parked_task` → `store_ending`) | Read before the claim (a terminal task → `Nothing`). Claim → `hold_for_reaper`. Under the claim: if terminal → `complete_ending`. Otherwise if interrupted → `LeaseStore::expire` (the commit point) → hook (`run_cancel_hook`, turn with `lapse_lease`) → `store_ending(Canceled, LeaseLapsed)`. | `save_status_delta`, fenced by the reaper claim, terminal rule. | `announce_ending` → `append_ending`. | `announce_ending`: `record_now` before the append; no outbox → inline `deliver_push_bg`. | `task.event` with the append. | `release_lease` right after the status save, **before** announce. Claim: `release_now`, or `keep_for_repair` when `Ended{owed:true}`. A lease past `LEASE_SWEEP_MARGIN` with `Nothing` owed → `leases.release`. | Write fails → `Later` (lease kept, expired); since FUP-02 only when read back as not stored, and a write that cannot be settled → `Unsettled`, claim and lease kept. Announce fails → claim kept, but the lease row is already deleted. Death after the hook and before the save → the next pass re-runs the hook (documented: at least once). |
| **7a. Reaper ends an abandoned task** (claims/reaper/mod.rs `look` → abandoned.rs `end` → `fail`) | `fail`: only `Submitted`/`Working` → `Failed`; a task found ended under the claim has its ending completed (`complete_ending`), the claim kept while it is owed (2026-12-03, ENG07-D15; the halted pass likewise); `REASON` message, `FailureClass::Transient`. | `save_status_delta`, fenced (`scope_partition(scope, token)`), terminal rule. | `announce` → `announce_ending`. | `record_now` first, else inline `deliver_push_bg`. Preceded by `settle_reservations` → `PushLanes::settle_task`. | `task.event` with the append. | `release_lease` **before** announce. The claim is released unless owed. | Save fails → `(false,false)`: claim released, and nothing found the task again (corrected 2026-12-03; FUP-02). Now read back: stored → told; otherwise, or a task not read → claim kept, the next look after it is stale retries or completes. Announce not durable → claim kept → `finish_ended` next time. |
| **7b. Reaper completes a finished task's ending** (`finish_ended` → `finish` → `complete_ending`) | Takes a stale claim on a terminal task. `log_ends_with(id, state)`: if the last log event is a StatusUpdate with that state, nothing is owed. | No status write. | `announce_ending` → `append_ending`. | `record_now` (derived ids) after `settle_task` (which arms reserved rows of stored events). | `task.event` with the append. | Claim released only if `done`. | Task/log unreadable, or not durable → claim kept. |
| **8. Shutdown** (shutdown/in_flight.rs `cancel_in_flight` / `finish_in_flight`; shutdown/mod.rs `shutdown`, `shutdown_with_timeout`) | `InFlight::cancel_all` fires the parent token. Executor returns → `Stop::of(halted, shut_down, lapsed)` → `ShutDown` (or `HandedOff` if claimed and `resumes_after_hand_off`) → `TerminalTracking::end_transient`: `Failed`, `SHUT_DOWN`, `Transient`. A hook's `Canceled` is replaced by `put`. `HandedOff` → `hand_off`: `Working` + hand-off metadata. | Queued event, as row 1 or 2. | As row 1 or 2. | As row 1 or 2. | As row 1 or 2. | `shutdown`/`shutdown_with_timeout`: `destroy_all` queues, clear tokens, `release_turn_claims` (claims/mod.rs) **drains `held` and releases every token in the store**. `shutdown()` does not wait for background processors, and `shutdown_with_timeout` waits only for queues. Leases: the watch releases on `turn.finished` unless parked, so a `HandedOff` turn (`Working`, not parked) also has its lease released (CONJECTURED intended?). | Processor pending ending at shutdown: one more budget, then `note_ending_owed` → `keep_for_repair`. But `release_turn_claims` may already have deleted the row (see D7). |
| **9. Claim loss mid-turn** (claims/renewal.rs `act_on`; `lapse_overdue`; store refusal `ClaimLost`) | Taken over: `act_on` cancels the token (no turn flag) → `Stop::No` → nothing is written by the handler. Fence refusal → bg `Processor::lose_claim`, sync `SyncCollector::on_claim_lost`: cancel the token, adopt the stored task, write nothing. Lapsed locally: `lapse_overdue` → `turn.lapse()` + cancel → `Stop::ClaimLapsed` → `end_transient(CLAIM_LAPSED)` → `Failed` transient. | The lapsed case is a queued event, fenced: it lands if the row is still ours. | None on taken-over. Lapsed: as row 1 or 2. | None on taken-over: bg sets `pushed_terminal = true`, `ended = true`. | None. | The watch releases the lease by key on `turn.finished` (not parked). The claim's `Drop` → `release` (store `release(token)` by token, which is safe). | Lease release by key can delete a lease the new owner's continuation holds (see D8, CONJECTURED). |

## Duplicate decisions

Each entry gives one rule, every site that implements it separately, and whether they agree.

1. **The terminal status for "the executor stopped without a terminal state, for reason R".**
   - Panic: `event_processing::panic_failure`, shared by `SyncCollector::on_executor_finished` and
     `Processor::executor_panicked`. The two agree.
   - Executor error or timeout: `messaging::execute::failure_status`, used by `write_failure_event`.
   - Shutdown and claim lapse: `TerminalTracking::end_transient` (uses `failure_status`, `Transient`).
   - Reaper abandoned: `Reaper::fail` builds its own `Failed` + `REASON` + `set_class(Transient)`.
   - `Err` queue event: `TaskStatus::with_timestamp(Failed)` with no message and no class, built separately in
     `sync_collector::process_event` and `state_machine::process_event_with`.

   They agree on `Failed`. They differ on message and class: the panic has no class, the `Err` event has no
   message. The differences are intentional per cause, but they come from five constructors.

   **Consolidated 2026-12-03 (ENG-07 step 3, R-037):** every site above now builds its status with
   `event_processing::end_status::failed_status`, whose `FailReason` decides the message and class per cause; the
   per-cause differences are kept and pinned by its table test.
2. **The Canceled status and its cause.**
   - `cancel_cause::stamp` in `TerminalTracking::put`, from `ExecutorTurn::cancel_cause` (lease > halt > cancel).
   - `on_cancel_task` stamps `CancelRequested` itself, with `stamp_status`.
   - `lapsed::ending::store_ending` stamps the cause it is given, with `stamp_status`.
   - `run_cancel_hook` builds an `ExecutorTurn` with `halt()` or `lapse_lease()`, so the hook's own events carry
     the same cause.

   They agree except on the remote-cancel path (see Disagreement D5).
3. **"How was the run stopped" precedence.**
   - `Stop::of`: halted > shut_down > claim-lapsed. It ignores `cancel_requested`.
   - `ExecutorTurn::cancel_cause`: lease_lapsed > halted > cancel_requested.

   These are two separate orderings over overlapping flags. They are consistent for lease lapse, which sets
   halted. A CancelTask during shutdown is classified `ShutDown` by `Stop` and `CancelRequested` by the stamp
   (CONJECTURED race: `end_transient`'s `Failed` versus the CancelTask's direct `Canceled`, first writer wins).
4. **Invalid transition and terminal-in-memory handling.**
   - `sync_collector::process_event`: `can_transition_to`, otherwise `Err(InvalidStateTransition)`.
   - `state_machine::process_event_with`: an explicit `current.is_terminal()` check (NotPersisted/Refused),
     then `fail_invalid_transition` (writes `Failed`).

   **They disagree** (D1).
5. **Order of the outbox record and the log append for an ending no queued event carried.**
   - `ending::announce_ending`, used by the reaper (`Reaper::announce`) and `RequestHandler::announce_cancel`:
     outbox → log → inline push.
   - `Processor::announce` and `Processor::supersede`: outbox → log → lane push. A separate copy of the same rule.
   - `SyncCollector::close_out` and `on_executor_finished`: log → buffered lane (outbox recorded in the lane job).

   **They disagree** (D3).
6. **When a terminal event is logged relative to the store's verdict.**
   - `Processor::handle` and `conclude`: after the verdict, and the verdict replaces a refused event.
   - `SyncCollector::process_event`: before the fold, always.

   **They disagree** (D2).
7. **What to do when another writer already ended the task (TerminalStateConflict).**
   - `Processor::supersede`: cancel, adopt, answer the gate, record the outbox, log at seq, push once.
   - `SyncCollector::unless_superseded`: cancel, adopt, nothing else.
   - `Processor::close_out` and `SyncCollector::close_out`: the not-observed variant.
   - `reconcile::reconciled_ending`: synthesises a `Refused` from a read-back.

   **They disagree** (D2).
8. **Is the ending owed, and who keeps the record?**
   - `note_ending_owed` from `append_ending`, `Processor::announce`, `Processor::supersede` and
     `write_pending_ending`.
   - `announce_ending` returning `bool`, mapped by the reaper to "keep the claim" (`Reaper::end`,
     `Reaper::finish`, `end_parked`, `end_halted`).
   - `announce_cancel` ignores it.
   - `SyncCollector::spawn_push_delivery` never reports it.

   **They disagree** (D3, D4).

   **2026-12-03 (R-005, ENG07-D13):** under `Profile::DurableProduction` an event is stored only once its
   rows are reserved: `PushLanes::reserve_at` tries the configs and the outbox again until they answer, and
   a shutdown meanwhile answers a refused reservation, which the processor and `SyncCollector::fold` do not
   store. Rows 1 and 2's "otherwise the lane" no longer applies under the profile to an event with a
   webhook; it still applies to events reserved as having none.

   **2026-12-03 (ENG-07 step 5, FUP-02):** whether a terminal status write landed is now one decision,
   `event_processing::ending::ending_written` (`Stored`, `NotStored`, `Unsettled`), used by `CancelTask`,
   `Reaper::fail` and the parked and halted passes' `store_ending`. An error is read back by the status's
   message id. The reaper keeps its claim on anything but `Stored` (and on a task it could not read), so a
   write that landed behind a lost reply no longer leaves an ending nobody tells. The queue-driven paths
   (`Processor`, `SyncCollector`) still decide this separately (D2, D3).
9. **Releasing the lease when a task ends.**
   - `LeaseWatch::watch`'s finish task: on `turn.finished`, unless parked or gone, by key.
   - `Reaper::release_lease`, called from `Reaper::fail` and `lapsed::ending::store_ending` after the status
     save and before announce.
   - `lapsed::read_one`: deletes after the margin.

   These mostly agree that the status being stored is enough and ending durability is not. All delete by key
   with no generation (D8).

   **2026-12-03 (FUP-05):** the watch's release is fenced by its grant's generation (D8), and the lapsed pass's
   by the grant it read (`release_lapsed`, R-032). `Reaper::release_lease` still deletes by key, and is now
   called only once the reaper's terminal status is known to be stored (`Written::Stored`, below). Why that
   deletes no lease a turn that can still run holds: a lease is granted only in `commit`, by a send that holds
   the task's turn claim and has re-read the task under it, and `messaging::claimed::read_under_claim` refuses
   a task in a terminal state before the grant. So no grant follows a stored terminal status, and the row
   deleted is a grant made before it, for a turn of a task that has ended. Argued from the code (CONJECTURED
   as a whole; the refusal and the fenced write are each tested), not model-checked.
10. **Releasing the claim.**
    - `TurnClaim::drop`, honouring `keep`.
    - `TurnClaims::release_turn_claims` at shutdown, which does not honour `keep`.
    - The reaper's `release(&token)` / `held.release_now()`, honouring `owed`.

    **They disagree** (D7).
11. **Delivering webhooks without an outbox.**
    - The lane (`PushLanes::push` → `push_after_store` → `enqueue`) in the processor and the sync path.
    - Inline `deliver_push_bg` inside `announce_ending`.

    **They disagree on ordering** (D6).
12. **Reading the store back after a failed or refused write.**
    - `Processor::reconciled` and `reconciled_ending`.
    - `SyncCollector::fold` (reservation `stored()` only), then `unless_superseded`/`on_claim_lost` with
      `task_store.get`.
    - `on_cancel_task` re-reads twice.

    They are partially duplicated. The sync collector has no ending reconciliation: a terminal write that failed
    but landed is reported as an error.

## Disagreements

**D1. Invalid transition: the sync path refuses, the background path fails the task.**
- `SyncCollector::process_event` returns `ServerError::InvalidStateTransition` and writes nothing. The request
  then fails: `collect_then_follow` sends `Err` and returns. The task stays in its previous non-terminal state
  until the reaper ends it, or forever without claims.
- `state_machine::fail_invalid_transition` writes `Failed` (`save_status_delta`) and returns `Persisted`. The
  comment on `fail_invalid_transition` says "as the sync collector refuses the same event, so the state is
  consistent whichever path processed it". That comment is no longer true.
- Reachable only for a move to `Submitted`/`Unspecified`, given `TaskState::can_transition_to`. Terminal-current
  cannot occur in the sync loop, because `run` breaks on terminal.

**D2. A terminal event the store refuses (another writer finished the task).**
- `SyncCollector::process_event` calls `background::record_event` **before** the fold. The executor's refused
  terminal event (say `Completed` over a stored `Canceled`) is appended to the log and audited as `task.event`.
  `unless_superseded` then adopts the stored task. `run` breaks, `close_out` returns early because
  `state.task` is terminal, and the stored `Canceled` is **never appended or pushed** by this path.
- `Processor::handle` skips the log for a terminal event. `Processor::supersede` records the outbox entry
  (`record_ending`), logs the stored verdict at the refused event's seq (`record(seq, verdict)`), and pushes it
  once.
- Result:
  - The log, the audit chain and the webhooks of a blocking send can say `Completed` while the store says
    `Canceled`.
  - With CancelTask on another replica (`RemoteTurn::Running` → no `announce_cancel`), a blocking-send owner
    never tells the webhooks `Canceled`.
  - The reaper does not fix it: the claim is released normally. If it were kept, `log_ends_with(Canceled)` would
    see `Completed` and repair.

**D3. The order of outbox record and log append for an ending, and whether a failed record is owed.**
- `ending::announce_ending` and `Processor::announce` / `Processor::supersede` record in the outbox
  (`record_now`) **before** `append_ending`, and treat a non-durable record as owed (N06).
- `SyncCollector::close_out` and `SyncCollector::on_executor_finished` call `append_ending` **first**, then
  `record_for_push`. The outbox row is written later by `PushLanes::enqueue_events` → `recording` →
  `outbox_worker::record`, with Fresh ids, in a lane job whose `Recorded` is discarded (`let _ =`).
- A process death, or an outbox refusal, after the sync append leaves a log that ends the task. The reaper's
  `log_ends_with` is then true, the claim is released, and the webhooks are never told. That is the window N06
  closed for the processor and the reaper.
- The sync panic path also has no `reserve_ending`, where `Processor::executor_panicked` reserves before the
  save.

**D4. An unattended CancelTask whose announce fails is not recoverable.**
- `RequestHandler::announce_cancel` ignores `announce_ending`'s `false` beyond a `trace_warn!`, and no claim row
  exists.
- The reaper paths that call the same `announce_ending` (`Reaper::fail`, `Reaper::finish`, `store_ending` via
  `end_parked` / `end_halted`) keep the claim on `false` so that `finish_ended` retries.
- CONJECTURED: nothing else later finds this task. `finish_ended` lists `ended_unreleased` claims only.

**D5. The cancel cause depends on where the cancel landed.**
- `on_cancel_task` (local) calls `entry.turn.request_cancel()`, so the executor's `Canceled` is stamped
  `CancelRequested` by `TerminalTracking::put`.
- The owner of a remotely cancelled turn is reached by `claims::renewal::act_on` (`cancel.cancel()`) or
  `halt::sync::cancel_here` (`entry.token.cancel()`). Both fire **only the token**, so
  `ExecutorTurn::cancel_cause()` is `None` and the executor's own `Canceled` carries no cause.
- `store::terminal::refuses_write` accepts the same terminal state again.
- CONJECTURED, depending on each store applying the full status on a same-state write: the owner's
  cause-less `Canceled` can overwrite the `CancelRequested` status the cancelling replica stored. The same holds
  for the log and the webhooks, which carry the owner's version.

**D6. Webhook delivery without an outbox: lane versus inline.**
- `Processor` and `SyncCollector` push through `PushLanes` (per-task ordered lane).
- `ending::announce_ending` calls `deliver_push_bg` directly. It is awaited inline in `on_cancel_task` and in the
  reaper, and it is not queued behind the task's lane.
- CONJECTURED reachability: an ending announced this way can overtake deliveries still waiting in the lane from
  the task's last turn. A CancelTask request also waits up to the delivery budget.

**D7. Shutdown releases claims the turn meant to keep.**
- `TurnClaims::release_turn_claims` (claims/mod.rs), called by `shutdown` and `shutdown_with_timeout`, drains
  `held` and releases every token in the store. It does not consult `TurnClaim::keep`.
- `TurnClaim::keep_for_repair` + `Drop` and `write_pending_ending` (at shutdown: "the turn's claim is left for
  the reaper") rely on the row staying.
- `shutdown()` does not wait for background processors, and `shutdown_with_timeout` waits only for queues. A
  processor still in `write_pending_ending`, or one whose ending is owed, can therefore have its claim deleted
  before `keep` takes effect. The owed ending is then lost.
- CONJECTURED on timing. Note that `cancel_in_flight` waits for `background` within its grace.

**D8. Lease release by key, with no generation.**
- `LeaseWatch::watch`'s finish task calls `store.release(&key.0, &key.1)` when the turn ends unparked.
  `LeaseStore::release(tenant, task)` is keyed only.
- After a claim loss (row 9) the old turn still ends unparked and releases the lease row by key. That row may by
  then hold the new owner's grant (a continuation on another replica).
- The in-process map is guarded (`Arc::ptr_eq`). The store is not.
- CONJECTURED, depending on the store implementations of `release`. The acceptance invariant at stake: "no old
  generation cancels or releases a new one".

**D9. Lease deleted while the ending is still owed.**
- `Reaper::fail` and `lapsed::ending::store_ending` call `release_lease` before `announce`. On `owed` the claim
  is kept but the lease is gone.
- The lapsed module documents the lease row as "the record that the ending is owed".
- The claim then carries the debt, so this is likely benign, but the two statements disagree.
- `LeaseWatch` likewise releases on `turn.finished` without looking at `keep`.

**D10. Duplicate webhook ending after a crash, through Fresh versus Derived ids (CONJECTURED).**
- A processor's terminal event is reserved by `PushLanes::reserve`, whose rows use non-derived ids. The
  processor dies after the store write and before `record(seq, …)`.
- `Reaper::finish` → `settle_reservations` (`settle_task`) arms those rows, because the event is stored. Then
  `complete_ending` → `announce_ending` → `record_now`, with **derived** ids of an event rebuilt from the stored
  status (no `metadata`, for example the `write_failure_event` `error` key).
- These ids differ, so the webhook can receive the ending twice. `outbox_worker::record_ending`'s X2-26
  idempotence covers only two `record_ending` calls.
- The same holds for the sync lane's Fresh-id recording versus a later reaper `record_ending`.

**D11. An `Err` queue event: the sync path never logs or announces the `Failed` it stores.**
- `SyncCollector::process_event` (`Err` arm) saves `Failed` and returns `Err`. `collect_then_follow` returns
  without `closing()` or `spawn_push_delivery`: no log append, no `task.event`, and no webhook. Buffered pushes
  of earlier events are dropped as well.
- `state_machine::process_event_with` (`Err` arm) saves `Failed`. `ended` stays false, so
  `Processor::close_out` reads the stored terminal state and `announce`s it (outbox, log, push).

## Candidate shared boundary

The smallest piece that owns the duplicated decisions is one internal type: `TaskEnding`, a decided ending, with
one function that carries it out.

```rust
// handler/event_processing/ending.rs (extends today's EndingSinks / announce_ending)
pub(crate) enum EndReason {
    ExecutorError { error: A2aError, class: FailureClass },
    Panicked,
    StreamError,
    Canceled(CancelCause),           // CancelRequested | Halted | LeaseLapsed
    ShutDown, ClaimLapsed,           // Failed, Transient
    Abandoned,                       // reaper, Failed, Transient, REASON
    Superseded,                      // adopt stored status
}
pub(crate) struct TaskEnding { pub status: TaskStatus, pub event: StreamResponse }
pub(crate) fn decide(reason: &EndReason, task: &Task) -> TaskEnding;   // one constructor for every status

pub(crate) enum EndingWrite { Store, AlreadyStored }   // write the status, or only tell (stored by another)
pub(crate) struct EndingOutcome { pub stored: Outcome /* Persisted|Refused|ClaimLost|StoreFailed */, pub owed: bool }

pub(crate) async fn commit(
    sinks: EndingSinks<'_>,          // + a delivery strategy: Lane | Inline
    ending: &TaskEnding,
    write: EndingWrite,
    reserved: Option<Reservation>,   // already reserved rows, if any
    seq: Option<u64>,                // log position when the ending replaces a queued terminal event
) -> EndingOutcome;
```

`commit` fixes, in one place:

- the order: reserve or `record_now` → `save_status_delta` (under whatever fence is in scope) → log at `seq` or
  `append_ending` → lane push when there is no outbox;
- how a refusal or claim loss is read back (`reconciled_ending`);
- `owed` (which calls `note_ending_owed`);
- ids derived from the ending, so that reserved rows and a reaper's re-announce share ids (D10).

Rendering stays outside it: SSE gate answers, the blocking response, and audit `cancel.requested` / `halt`
records.

The terminal-event logging rule ("a terminal event is logged after the verdict, and the verdict replaces a
refused one") becomes a second small function. Both `Processor::handle` and `SyncCollector::process_event` would
call it instead of `record_event` for terminal events.

Callers:

- `Processor::announce`, `Processor::supersede`, `Processor::executor_panicked`, `Processor::close_out`;
- `SyncCollector::close_out`, `SyncCollector::on_executor_finished`, `SyncCollector::unless_superseded`
  (closes D2, D3, D11);
- `RequestHandler::announce_cancel` (D4: it must return `owed` to something that keeps a record);
- `Reaper::fail`, `Reaper::complete_ending`, `lapsed::ending::store_ending`;
- `TerminalTracking::end_transient` and `write_failure_event`, which would build their status with `decide` only.

The release rules (D7, D8, D9) sit beside `commit` rather than inside it:

- one `release_after_ending(owed, claim, lease_generation)`, honoured by `TurnClaim::drop`,
  `release_turn_claims` and `LeaseWatch`;
- a lease release that names the grant it releases (it needs a generation or token on `LeaseStore::release`;
  ENG-01 territory).
