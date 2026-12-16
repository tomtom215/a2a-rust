// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Committing a send: the tenant's slot, validation, then the task, its
//! queue, token, row and executor, under the per-context lock; and undoing
//! all of it when a step fails, so nothing outlives a refused send.

use super::super::RequestHandler;
use super::super::locks::{ContextLock, KeyKind};
use super::super::turn_slots::TurnSlots;
use super::claimed::{Claimed, Regated};
use super::mode::SendMode;
use super::start::{Committed, ExecutorStart, Started, runtime_has_one_worker};
use super::{basis, commit_guard, create, quorum};
use crate::call_context::CallContext;
use crate::error::ServerResult;
use crate::steering::Inbox;
use a2a_protocol_types::params::MessageSendParams;

impl RequestHandler {
    /// Takes the tenant's concurrency slot, validates the request, and
    /// commits the task.
    ///
    /// Nothing with a side effect happens before validation is through, so
    /// a refused request leaves no queue, no task row and no cancellation
    /// token behind; [`commit_task`](Self::commit_task) is where side effects
    /// begin, and it releases what it admitted on every failure.
    ///
    /// The slot is taken first: a refused request must not cost the tenant
    /// the very resources the limit protects. The admission gate's slot, when
    /// there is a gate (ADR 0045), is taken once the request is valid, and
    /// before any side effect. Both permits are moved into the spawned
    /// executor and released when that task ends, however it ends — which is
    /// why the commit is this method's tail expression.
    pub(super) async fn validate_and_commit(
        &self,
        mut params: MessageSendParams,
        streaming: bool,
        live_exchange: bool,
        call_ctx: &CallContext,
    ) -> ServerResult<(SendMode, Committed)> {
        // A message that asks to steer a running task (or a v1.1 / live send
        // targeting a running task) starts no turn, so it takes no slot until
        // it is known not to be one.
        let asks_to_steer = self.asks_to_steer(params.message.as_ref());
        let live_running_candidate = !asks_to_steer
            && (live_exchange || call_ctx.protocol_version().supports_message_updates())
            && super::user_artifacts::effective_task_id(&params).is_some();
        let mut slots = TurnSlots {
            tenant: if asks_to_steer || live_running_candidate {
                None
            } else {
                self.acquire_tenant_slot().await?
            },
            admission: None,
        };

        // SPEC §3.3.4: a streaming send is only permitted when the configured
        // agent card advertises `capabilities.streaming == true`. Reject with
        // UnsupportedOperationError otherwise. (No-op when no card is configured.)
        if streaming {
            self.ensure_streaming_supported()?;
        }

        // Before an approval is counted or a send key's replay answered.
        let content_check = self.validate_send_params(&mut params)?;
        if asks_to_steer {
            if let Some(task) = self.steer_if_running(&params, call_ctx).await? {
                return Ok((
                    SendMode::of(&params, streaming),
                    Committed::Steered(Box::new(task)),
                ));
            }
            slots.tenant = self.acquire_tenant_slot().await?;
        } else if live_running_candidate {
            if let Some(target_id) = super::user_artifacts::effective_task_id(&params).cloned() {
                match self
                    .deliver_to_running_task(&target_id, &params, call_ctx, live_exchange)
                    .await
                {
                    Ok(Some(task)) => {
                        return Ok((
                            SendMode::of(&params, streaming),
                            Committed::LiveDelivered(Box::new(task)),
                        ));
                    }
                    Ok(None) => {}
                    Err(super::live::LiveDeliveryError::Stream(se)) => {
                        return Err(crate::error::ServerError::InvalidParams(
                            se.message.unwrap_or(se.code),
                        ));
                    }
                    Err(super::live::LiveDeliveryError::Rpc(err)) => return Err(err),
                }
            }
            slots.tenant = self.acquire_tenant_slot().await?;
        }
        slots.admission = self
            .take_admission_slot(params.message.as_ref(), call_ctx)
            .await?;

        let mode = SendMode::of(&params, streaming);
        self.commit_task(params, mode.use_background, slots, call_ctx, content_check)
            .await
            .map(|started| (mode, started))
    }

    /// Resolves the task the message belongs to and commits it: the queue
    /// lease, the cancellation token, the store row, the inline push config,
    /// and finally the executor. Every failure after the lease releases the
    /// queue and token (see `create`), so nothing outlives a refused send.
    // 61 of an allowed 60, crossed by threading `call_ctx` through: one line
    // of signature and one of argument. The function's shape is unchanged,
    // and splitting it would separate the per-context lock from the work it
    // is held across, which is the one thing this function exists to keep
    // together.
    //
    // `significant_drop_tightening` (nursery) reads the per-context lock as
    // held to the end of the function; it is moved into the `CommitGuard`,
    // which releases it at the point the lock stops being needed, and the
    // lint does not follow moves into a struct.
    #[allow(clippy::too_many_lines, clippy::significant_drop_tightening)]
    async fn commit_task(
        &self,
        params: MessageSendParams,
        use_background: bool,
        slots: TurnSlots,
        call_ctx: &CallContext,
        content_check: crate::request_context::ContentCheck,
    ) -> ServerResult<Committed> {
        let (context_id, minted) = self.resolve_context_id(&params).await?;

        // The per-context lock serializes the find + save sequence for one
        // context_id, so two concurrent sends cannot both create a new task
        // for it. Held until the task is saved.
        // Owned, so a send dropped mid-commit can hold it until its rollback
        // is done (see `commit_guard`). A send that has to wait for another
        // replica's turn gives it up for the wait (`claimed_view`).
        let mut context_lock =
            ContextLock::take(self.keyed_lock(KeyKind::Context, &context_id)?).await;

        let stored_task = self.stored_for(&context_id, minted, &params).await?;
        let if_generation_match = params
            .configuration
            .as_ref()
            .and_then(|c| c.if_generation_match);
        let resolution = self
            .resolve_task_id(&params, stored_task.as_ref(), if_generation_match)
            .await?;
        let task_id = resolution.id;
        // `continues` is `Some` only when the send names a live task in this
        // context other than the canonical one, which is the case
        // `find_task_by_context` cannot see. Everywhere else this is a no-op
        // and `stored_task` stays exactly what it was.
        let stored_task = self
            .settled_task(&task_id, resolution.continues.or(stored_task))
            .await?;
        if create::continues(&task_id, stored_task.as_ref())
            && let Some(expected) = if_generation_match
            && let Some(stored) = stored_task.as_ref()
            && stored.generation_value() != expected
        {
            return Err(crate::error::ServerError::Protocol(
                a2a_protocol_types::error::A2aError::task_generation_mismatch(
                    &task_id,
                    expected,
                    stored.generation_value(),
                ),
            ));
        }
        // A decision is checked against the request pending on the task it
        // continues, before anything is claimed; see `crate::approval`. With
        // turn claims a quorum is counted under the claim (`claimed`).
        let count = self.turn_claims.is_none();
        let mut approval = if let Some(msg) = params.message.as_ref() {
            let gated = self.gate_decision(stored_task.as_ref(), msg, call_ctx, count);
            match Box::pin(gated).await? {
                quorum::Gated::Pass(approval) => approval,
                quorum::Gated::Waiting(task) => return Ok(Committed::Waiting(task)),
            }
        } else {
            None
        };

        // Across replicas sharing the store, one turn of a task at a time
        // (`claims`), and then the send's idempotency key, if it carries one:
        // after everything that can reject the request on its own terms, and
        // before the send's first side effect. Both halves matter. Claiming
        // later would let two racing duplicates each lease a queue before
        // either noticed the other; claiming earlier would burn a key on a
        // request that was never going to run. The key comes after the turn
        // so that a send waiting on another replica holds none (audit E-F24;
        // `claimed_view`). Every failure below releases it, the same
        // discipline the queue lease and cancellation token follow.
        // Boxed for the same reason the inline push-config branch below is: a
        // cold branch inlined here enlarges the send future for every send,
        // and all three dispatch futures sit just under clippy's
        // `large_futures` threshold.
        let claimed =
            self.claimed_view(&task_id, stored_task, &params, call_ctx, &mut context_lock);
        let turn = match Box::pin(claimed).await? {
            Claimed::Turn(turn) => turn,
            Claimed::Waiting(task) => return Ok(Committed::Waiting(task)),
            Claimed::Replay(task) => return Ok(Committed::Replay(task)),
        };
        let claimed_key = turn.key;
        if let Regated::Yes(regated) = turn.regated {
            approval = *regated;
        }
        let (claim, stored_task, claim_read_at) = (turn.claim, turn.stored, turn.read_at);
        // Released on drop until the commit returns (N26): see `commit_guard`.
        let mut guard = commit_guard::CommitGuard::new(
            task_id.clone(),
            self.event_queue_manager.clone(),
            std::sync::Arc::clone(&self.cancellation_tokens),
            std::sync::Arc::clone(&self.task_store),
            std::sync::Arc::clone(&self.push_config_store),
            claimed_key.clone(),
            context_lock.into_guard(),
        );
        let guard_ref = &mut guard;
        let release_task_id = task_id.clone();
        let commit_key = claimed_key.clone();

        // Boxed: this block holds the whole creation path's locals, and
        // inlining it here puts the JSON-RPC and REST dispatch futures over
        // clippy's `large_futures` threshold — the same reason the inline
        // push-config branch inside it is boxed.
        let started = Box::pin(async move {
            // The job this turn belongs to (`lineage`), fixed for its task.
            let prior = stored_task
                .as_ref()
                .filter(|stored| create::continues(&task_id, Some(stored)));
            if let (Some(stored), Some(expected)) = (prior, if_generation_match)
                && stored.generation_value() != expected
            {
                return Err(crate::error::ServerError::Protocol(
                    a2a_protocol_types::error::A2aError::task_generation_mismatch(
                        &task_id,
                        expected,
                        stored.generation_value(),
                    ),
                ));
            }
            let (lineage, record_lineage) =
                super::super::lineage::of_turn_opt(params.message.as_ref(), prior, &context_id)?;
            // A halted tenant, job, or caller takes no new work (`halt`); a halt
            // that lands after this check is caught once the token is registered.
            let caller_id = call_ctx.caller_identity().map(str::to_owned);
            self.refuse_if_halted_for(&lineage.root, caller_id.as_deref())
                .await?;
            // A lease and a budget are checked before any work; the lease is
            // stored once the turn has its token (`lease`, `budget`).
            let lease = match params.message.as_ref() {
                Some(msg) => self.requested_lease(msg)?,
                None => None,
            };
            if lease.is_some() {
                self.refuse_grant_before_the_drain().await?;
            }
            let budget = match params.message.as_ref() {
                Some(msg) => super::super::budget::requested(msg, call_ctx.received_at())?,
                None => None,
            };
            // Under the still-held per-context lock, so it is atomic with the
            // token insert below.
            self.reject_in_flight_send(&task_id).await?;

            trace_debug!(
                task_id = %task_id,
                context_id = %context_id,
                "creating task"
            );
            let has_message = params.message.is_some();
            let incoming_artifacts = params.artifact_updates.unwrap_or_default();
            let mut task = create::build_initial_task(
                &task_id,
                &context_id,
                stored_task.as_ref(),
                params.message.as_ref(),
            );
            // Only on a new task, which `based_on` below keeps as it is.
            if record_lineage {
                lineage.record_on(&mut task);
            }
            // The same decision `build_initial_task` makes.
            let continues = create::continues(&task_id, stored_task.as_ref());
            let known =
                basis::LeaseRead::under_claim(claim_read_at, stored_task.as_ref(), continues);
            // Fallback CAS snapshot for stores without an event log (`lease_read == None`).
            let unclaimed_fallback = (continues && claim.is_none())
                .then(|| stored_task.clone())
                .flatten();
            let mut ctx = create::build_request_context(
                params.message,
                task_id.clone(),
                context_id,
                stored_task,
                params.metadata,
                self.executor_call_context(call_ctx),
            );
            // A child of the handler's shutdown token, so shutdown reaches this
            // task too — even if it began a moment ago (`cancel_in_flight`).
            ctx.cancellation_token = self.in_flight.task_token();
            ctx.approval = approval;
            ctx.budget = budget;
            ctx.lineage = lineage;
            ctx.content_check = content_check;
            // Where live inputs / steering messages wait for this turn: always
            // allocated (bounded capacity) so a task created on any version or
            // transport can accept live uplinks or steering messages mid-turn.
            let capacity = self
                .steering
                .map_or(super::live::DEFAULT_LIVE_INBOX_CAPACITY, |config| {
                    config.inbox_capacity()
                });
            let inbox = Some(std::sync::Arc::new(Inbox::new(capacity)));
            ctx.inbox.clone_from(&inbox);
            ctx.turn_checkpoints.clone_from(&self.turn_checkpoints);
            if let Some(config) = params.configuration.as_ref() {
                ctx = ctx.with_accepted_output_modes(config.accepted_output_modes.clone());
            }
            let referenced = if let Some(msg) = ctx.user_message() {
                self.resolve_references(msg).await?
            } else {
                Vec::new()
            };
            ctx = ctx.with_referenced_tasks(referenced);

            // From here on there is something to release on failure: the queue
            // first, then the token, then the row.
            let (writer, mut reader, persistence_rx, lease_read) = self
                .lease_event_queue(&task_id, use_background, !continues, known)
                .await?;
            writer.bind_identity(task_id.clone(), ctx.context_id.clone());
            guard_ref.leased();
            let turn = self
                .register_cancellation_token(
                    &task_id,
                    ctx.cancellation_token.clone(),
                    ctx.lineage.clone(),
                    caller_id.clone(),
                    inbox,
                )
                .await;
            ctx.continuation_requested = turn.continuation_token();
            let claim = claim.map(std::sync::Arc::new);
            if let Some(claim) = &claim {
                claim.attach(&ctx.cancellation_token, &turn);
            }
            guard_ref.registered(&turn);
            // A halt that landed after the check above may have walked the
            // tokens before this one was inserted; it has set its flag by
            // now, so stop this turn the way the walk would have (`halt`).
            self.stop_if_halted_for(
                &turn,
                &ctx.cancellation_token,
                &ctx.lineage.root,
                caller_id.as_deref(),
            );
            if let Some(lease) = lease {
                // A refused grant releases the queue and token, as a refused
                // save does: the guard is disarmed on an error, so it would
                // not (X2-18).
                if let Err(e) = self
                    .start_lease(&task_id.0, lease, &turn, &ctx.cancellation_token)
                    .await
                {
                    self.release_admission(&task_id).await;
                    return Err(e);
                }
            }
            // Before the save, so that nothing is awaited between a
            // continuation's save and its executor starting: a drop there
            // would leave the turn saved with nothing to run it, and the
            // guard rolls back only a new row (see `commit_guard`). The
            // record states a decision the gate admitted, which is as true
            // before the row exists as after.
            Box::pin(self.audit_approval(call_ctx, &task_id, ctx.approval.as_ref())).await;
            // A continuation's inline push config is registered here, before
            // its turn is saved; a new task's below (see `save_turn`).
            // Saved as the lease read it, at that read's position (`basis`).
            let lease_read =
                lease_read.or_else(|| unclaimed_fallback.map(basis::LeaseRead::without_position));
            let basis::TaskBasis {
                mut task,
                read_at,
                whole,
                cas,
            } = basis::based_on(task, lease_read, continues, claim.is_some());
            let msg_generation = task.generation_value();
            let msg_timestamp = task.updated_at.clone();
            // Apply client-written artifacts onto the freshest task basis
            // BEFORE persisting anything, so ownership / cap rejections leave
            // the stored task untouched and release the admitted queue/token.
            let prior_history = (!whole)
                .then(|| ctx.stored_task.as_ref().and_then(|s| s.history.as_deref()))
                .flatten();
            let stamped_artifacts = match super::user_artifacts::apply_client_artifact_updates(
                self.executor.as_ref(),
                &self.limits,
                &mut task,
                prior_history,
                &incoming_artifacts,
            ) {
                Ok(stamped) => stamped,
                Err(err) => {
                    self.release_admission(&task_id).await;
                    return Err(err);
                }
            };
            if !stamped_artifacts.is_empty() {
                ctx = ctx.with_artifact_updates(stamped_artifacts.clone());
            }
            writer.bind_state(task.status.state, continues);
            let config = params.configuration.as_ref();
            let expected_generation = continues.then_some(if_generation_match).flatten();
            // Decide before `save_turn` whether this continuation publishes a
            // `TaskMessageUpdateEvent` and/or client `TaskArtifactUpdateEvent`s,
            // so their reserved event-log sequence numbers are written into
            // `applied_seq` atomically with the turn save.
            let emit_message_update = continues
                && has_message
                && self.should_emit_message_update(&task_id, call_ctx).await;
            let reserved_msg_seq = emit_message_update.then(|| writer.reserve_persisted_seq());
            let reserved_art_seqs: Vec<(u64, a2a_protocol_types::events::TaskArtifactUpdateEvent)> =
                if continues {
                    stamped_artifacts
                        .into_iter()
                        .map(|ev| (writer.reserve_persisted_seq(), ev))
                        .collect()
                } else {
                    Vec::new()
                };
            let last_reserved_seq = reserved_art_seqs
                .last()
                .map(|(seq, _)| *seq)
                .or(reserved_msg_seq);
            let write_applied_seq = if self.task_store.supports_event_log() {
                last_reserved_seq.or(read_at)
            } else {
                read_at
            };
            // Before the save, not after it returns: the row may exist from the
            // moment the store takes the write, and a send dropped while the
            // save is still finishing (an acknowledgement in flight, a sweep
            // after the insert) must have the guard remove it. Marked after, the
            // row was left `Submitted` with no executor for ever, which the
            // readiness bar's churn run found (`dropped_send_tests`). Removing a
            // row that was never written is a no-op.
            if !continues {
                guard_ref.created_row();
            }
            Box::pin(self.save_turn(
                &task,
                write_applied_seq,
                config,
                continues,
                whole,
                cas,
                expected_generation,
                call_ctx.protocol_version(),
            ))
            .await?;

            // Boxed, and with every local confined to the helper, so this cold
            // branch does not enlarge the send future for every send — inline it
            // pushed all three dispatch futures past clippy's `large_futures`
            // threshold.
            //
            // Before the guard is dropped, not after: this step can still
            // reject the send, and it rolls the task row back when it does.
            // Dropping the guard first published a task that a concurrent
            // send for the same context could find by `find_task_by_context`
            // in the window before the rollback.
            let inline = params.configuration.as_ref().filter(|_| !continues);
            let registered = Box::pin(self.register_inline_push_config(
                inline,
                &task_id,
                true,
                call_ctx.protocol_version(),
            ))
            .await?;

            // Promote the idempotency claim from Pending -> Committed only
            // after the task row and inline push config are durably stored
            // (F-015). If our pending lease lapsed and another replica took
            // over, roll back before spawning the executor.
            if let Some(ref key) = commit_key {
                Box::pin(self.commit_send_key(key, &task_id, continues, registered)).await?;
            }

            if let Some(msg_seq) = reserved_msg_seq
                && let Some(user_msg) = ctx.user_message()
            {
                // Deliver a `TaskMessageUpdateEvent` at this message's generation
                // for live and replaying v1.1 subscribers (filtered out for
                // v1.0 and 0.x subscribers in `InMemoryQueueReader::read` and
                // push delivery).
                let msg_update = a2a_protocol_types::events::StreamResponse::MessageUpdate(
                    a2a_protocol_types::events::TaskMessageUpdateEvent::new(
                        task_id.clone(),
                        ctx.context_id.clone(),
                        user_msg.clone(),
                    )
                    .with_generation(msg_generation)
                    .with_timestamp(
                        msg_timestamp.unwrap_or_else(a2a_protocol_types::utc_now_iso8601),
                    ),
                );
                writer
                    .publish_persisted_event_at(msg_seq, msg_update.clone())
                    .await;
                if let Some(log) = self.task_store.event_log() {
                    let _ = log.append_event(&task_id, msg_seq, &msg_update).await;
                    if let Some(bus) = self.event_bus.as_deref() {
                        let _ = bus
                            .publish(
                                &crate::store::tenant::TenantContext::partition(),
                                &task_id,
                                Some(msg_seq),
                            )
                            .await;
                    }
                }
                self.push_lanes.push(&task_id, &msg_update);
            }
            for (art_seq, art_ev) in reserved_art_seqs {
                let art_update = a2a_protocol_types::events::StreamResponse::ArtifactUpdate(art_ev);
                writer
                    .publish_persisted_event_at(art_seq, art_update.clone())
                    .await;
                if let Some(log) = self.task_store.event_log() {
                    let _ = log.append_event(&task_id, art_seq, &art_update).await;
                    if let Some(bus) = self.event_bus.as_deref() {
                        let _ = bus
                            .publish(
                                &crate::store::tenant::TenantContext::partition(),
                                &task_id,
                                Some(art_seq),
                            )
                            .await;
                    }
                }
                self.push_lanes.push(&task_id, &art_update);
            }
            if let Some(last_seq) = last_reserved_seq {
                reader.starting_after(last_seq);
            }
            writer.seed_v1_1_state(
                task.generation_value(),
                task.created_at.as_deref(),
                task.updated_at.as_deref(),
                task.artifacts.as_deref(),
            );

            // The context lock is released when the guard is dropped after
            // this block, in the same poll: nothing below awaits. From then
            // on a send for this context_id finds the task by
            // `find_task_by_context`. An explicit release here was removed:
            // with no await before that drop, nothing could tell them apart.

            let cancel = ctx.cancellation_token.clone();
            let gate = writer.terminal_gate();
            // Taken here, where the queue's writer is in hand and nothing is awaited:
            // reading it back from the manager later was an await at which a client
            // that left took the event channel with it (`dropped_send_tests`).
            let applied = writer.applied_mark();
            // On a single-worker runtime a blocking send's executor runs in
            // the task that collects its events (see `respond_blocking`):
            // two tasks on one worker cannot run in parallel, so the split
            // only costs handoffs. With more workers it gets its own task,
            // which then runs beside the collection. Measured on the echo
            // benchmark, unary sends: one worker, 14.4k -> 19.6k rps for the
            // shared task; two workers, 11.9k (own task) vs 11.4k (shared).
            let executor = if use_background || !runtime_has_one_worker() {
                ExecutorStart::Spawned(self.spawn_executor(ctx, writer, slots, turn, claim.clone()))
            } else {
                ExecutorStart::Deferred(self.defer_executor(
                    ctx,
                    writer,
                    slots,
                    turn,
                    claim.clone(),
                ))
            };
            Ok(Started {
                task,
                reader,
                persistence_rx,
                executor,
                cancel,
                gate,
                claim,
                applied,
                saved_whole: whole,
            })
        })
        .await;
        guard.disarm();
        drop(guard);

        match started {
            Ok(started) => Ok(Committed::Started(Box::new(started))),
            Err(err) => {
                // The send failed after taking the key. Leaving it held would
                // make the caller's legitimate retry replay to a task that
                // was never created.
                if let Some(key) = claimed_key {
                    self.release_send_key_for(&key, &release_task_id).await;
                }
                Err(err)
            }
        }
    }

    /// Whether a continuation turn on `task_id` should emit a
    /// [`StreamResponse::MessageUpdate`](a2a_protocol_types::events::StreamResponse::MessageUpdate)
    /// frame into the task's event stream, event log, and push lane.
    ///
    /// Pure `A2A-Version: 1.0` continuations with no `v1.1+` live subscribers
    /// and no `v1.1+` push notification configs skip the frame so `v1.0`
    /// sequence numbers and event-log capacity remain identical to pre-1.1
    /// behavior. Whenever the continuation itself negotiated `>= 1.1`, or an
    /// open stream / push webhook for `task_id` negotiated `>= 1.1`, the frame
    /// is published and `InMemoryQueueReader` / push delivery still withhold
    /// it from any `1.0` or `0.x` consumers sharing the same task.
    async fn should_emit_message_update(
        &self,
        task_id: &a2a_protocol_types::task::TaskId,
        call_ctx: &CallContext,
    ) -> bool {
        if call_ctx.protocol_version().supports_message_updates()
            || self.generation_notifier.has_v11_subscribers(task_id)
        {
            return true;
        }
        if self.push_sender.is_some()
            && let Ok(configs) = self.push_config_store.list(task_id.0.as_str()).await
        {
            return configs.iter().any(|cfg| {
                cfg.protocol_version
                    .as_deref()
                    .and_then(a2a_protocol_types::ProtocolVersion::parse)
                    .is_some_and(a2a_protocol_types::ProtocolVersion::supports_message_updates)
            });
        }
        false
    }
}
