<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Delivery and retries

What `HttpPushSender` does with each event: which URLs it will deliver to, how it guards against server-side request forgery, how often it retries, and what each delivery is counted as.

## What `HttpPushSender` checks

The built-in `HttpPushSender` includes:

- **HTTPS delivery** — With the `tls-rustls` feature (on by default) it delivers to both `http://` and `https://` webhooks. In a build with the feature disabled it is plaintext-HTTP only and fails fast on an `https://` target with a clear error, while still honouring proxy variables, address pins, and connection settings.
- **SSRF protection and DNS pinning** — Screens webhook URLs at creation and delivery, resolves hosts once, rejects private/internal ranges and names, and pins the TCP connection to the checked addresses (see [SSRF protection and DNS pinning](#ssrf-protection-and-dns-pinning) below).
- **Bounded concurrency** — At most `HandlerLimits::push_max_in_flight` deliveries (512) run at once across all tasks, at most `push_max_in_flight_per_host` (64) to one destination, and at most `push_max_in_flight_per_partition` (256) for one tenant, or one caller where callers are isolated. The destination bound is counted by name and port before the lookup and by address after it, so a caller who registers webhooks at a third party's address, or at a thousand names that resolve to it, cannot make this agent open a connection per config per task; and one caller's slow webhooks leave at least half the overall bound to everyone else. A delivery over a bound waits rather than being dropped, so every webhook is still attempted. The wait does not spend the webhook's time: it is bounded by `push_delivery_timeout` of its own, the webhook has the whole of `push_delivery_timeout` from when the delivery is let through, and a delivery never let through is counted as `throttled` and not held against its webhook's health. Each delivery that waited is counted once as the error `push_throttled` on method `PushDelivery`. So a delivery can take up to twice `push_delivery_timeout` end to end. The bounds sit in front of whatever sender the handler was given, a custom one included. These numbers are choices, not measurements: raise the per-host bound for a single receiver that takes every agent's callbacks.
- **A delivery id** — Every request carries `A2A-Delivery-Id`, one UUID per event per webhook, the same on every attempt of it. A receiver that sees an id twice knows the sender is retrying (the first attempt may have been handled and its answer lost). `push::webhook::delivery_id(&headers)` reads it. Without a durable [push outbox](#durable-delivery-the-outbox), the id is not kept across a restart and not shared between the paths that can send one event, so it deduplicates retries, not every duplicate; `WebhookReceiver` in the client crate deduplicates by body and is unchanged.
- **Header injection prevention** — Validates credentials contain no `\r` or `\n`.
- **HTTPS only** — `HttpPushSender::new()` defaults to `https_only = false`; call `.https_only()` to refuse `http://` webhooks (spec §13.2: webhook URLs SHOULD use HTTPS) at creation with `InvalidParams` and before connecting on delivery. `HttpPushSender::with_tls_config(...)` defaults to `https_only = true` (fail-closed); opt into plaintext `http://` targets explicitly with `.allow_http()`.

### SSRF protection and DNS pinning

- **Blocked ranges and names.** `url_guard::resolve_public_addrs` (public for custom senders) rejects URLs that are, or resolve to, private, loopback, link-local, CGNAT, multicast, reserved, or benchmarking addresses (including `0.0.0.0/8`, `192.0.0.0/24`, `198.18.0.0/15`, `224.0.0.0/4` and above, and in IPv6 site-local, multicast, Teredo, discard-only, local-use NAT64, and IPv4 addresses inside mapped, NAT64, or 6to4 prefixes; documentation ranges stay allowed). It also rejects non-standard numeric IPv4 spellings such as `0x7f.1` and internal names (`localhost`, `*.localhost`, `*.local`, `*.internal`, `*.home.arpa`, single-label names such as `metadata`, or names with an empty label), regardless of a trailing dot. Config creation runs the syntactic screen without a DNS lookup, so a hostname that resolves privately may be stored but is never delivered to.
- **DNS rebinding pinning and failover.** Resolving before validating prevents DNS rebinding where a hostname flips from a public IP to a private IP between check and connect. For direct connections, the sender pins the validated addresses in the client resolver for the duration of the delivery — keeping the original hostname intact for the `Host` header, TLS certificate verification, and `NO_PROXY` matching — and tries multiple returned `A`/`AAAA` addresses in turn, splitting the 10 s connect bound across them. Behind a proxy there is no address pin because the proxy performs the lookup (see below).
- **Bounded lookup concurrency and host allowlists.** At most 32 DNS lookups occupy threads of the blocking pool concurrently (counting timed-out lookups so slow nameservers cannot exhaust the pool); further lookups wait for a slot within the 5 s `with_dns_timeout` bound. Use `with_allowed_hosts([..])` to restrict webhooks to an explicit host allowlist (checked at creation and delivery), or `allow_private_urls()` to disable SSRF screening in tests.

## Behind a proxy or a private CA

`HttpPushSender` follows the environment a container or a corporate network
sets, with no code: `HTTPS_PROXY`, `HTTP_PROXY`, `ALL_PROXY` and `NO_PROXY`
(upper or lower case; curl's `NO_PROXY` rules) choose the way out, and
`SSL_CERT_FILE` and `SSL_CERT_DIR` add roots to Mozilla's, which is how a
webhook behind a private CA is trusted. Only `http://` proxy URLs are
supported: an `https://` webhook is reached over an `HTTP CONNECT` tunnel with
TLS inside it, and an `http://` webhook is sent as a forward request (with
`Proxy-Authorization` from the proxy URL's credentials when present).
Unsupported proxy URL schemes such as `https://` or `socks5://` **fail closed**
with an error by default so a corporate proxy is never silently bypassed
(callers constructing `a2a_protocol_net::ProxyConnector` directly can opt into
direct fallback with `allow_direct_on_unsupported_proxy()`).

**The proxy resolves the name, so make it enforce egress.** The SSRF screen
above resolves the webhook's host in this process and refuses a private
answer, and pins the checked addresses for a direct connection. Through
a proxy the pin does not apply: an `https://` webhook is a `CONNECT host:port`
and an `http://` one a forward request, and it is the proxy that resolves
`host`: the screen checked one answer, the proxy may dial another. Deny private, loopback and link-local ranges (and the cloud metadata
address) in the proxy's own policy, and use `NO_PROXY` for the hosts that must
be reached directly. `NO_PROXY` is matched against the webhook's host name, as
written in its URL, for `http://` and `https://` alike.

**When only the proxy can resolve names.** The screen resolves each webhook's
host in this process, and by default a host it cannot resolve fails the
delivery, with an error that says a proxy carries it. Where the local resolver
answers only internal names and the proxy resolves everything else (Squid,
Zscaler), `HttpPushSender::new().with_proxy_resolved_names()` sends such a
webhook to the proxy by name instead: the name is still screened by its form,
and a name that does resolve here is still refused for a private answer. The
proxy is then the only screen for names only it can resolve, so turn this on
only when the proxy denies private destinations itself (ADR 0043).

## Retries and time limits

<figure class="diagram">
<a href="../../images/diagrams/bb-push-delivery.light.svg"><img class="diagram-light" src="../../images/diagrams/bb-push-delivery.light.svg" alt="Flowchart of one delivery: the sender checks the host allowlist and HTTPS rule, resolves the host and refuses a private address, then POSTs; a 2xx is delivered, a non-retryable status fails at once, and a retryable failure is attempted again after 1 s then 2 s up to 3 attempts; push_delivery_timeout bounds the whole delivery and reports timeout or timeout_truncated when it expires first."></a>
<a href="../../images/diagrams/bb-push-delivery.dark.svg"><img class="diagram-dark" src="../../images/diagrams/bb-push-delivery.dark.svg" alt=""></a>
<figcaption>One delivery to one webhook at the defaults, and the outcome label it is counted under.</figcaption>
</figure>

Every config of a task is attempted for every event,
concurrently (`HandlerLimits::push_delivery_budget`, 30 s, sets how many at
once; at the defaults, all). One attempt is bounded by the sender's request
timeout, 10 s (`HttpPushSender::with_timeout`), after a DNS lookup bounded by
5 s (`with_dns_timeout`). `PushRetryPolicy` (`with_retry_policy`) allows 3
attempts with 1 s then 2 s between them (a shorter `backoff` list repeats its
last entry; 0 attempts counts as 1). A transport error, a timeout, `408`,
`429` and any `5xx` are retried with the same body; any other status, a
redirect included (it is not followed), fails the delivery at once, and the
response body is not read. A whole delivery, retries included, is bounded by
`HandlerLimits::push_delivery_timeout` (30 s); a webhook that never answers
needs up to 38 s at the defaults, so the third attempt can be cut short (the
`timeout_truncated` outcome of `a2a.server.push_deliveries`). A failed delivery
is counted (and logged, with the `tracing` feature) and does not fail the task.

**Without a push outbox, delivery is at most that many tries, held in memory.** Nothing is written down: an event still being retried when the process stops, or dropped from a full lane (below), is not delivered later by this replica or another (for restart-resilient delivery queues, see [Durable delivery: the outbox](#durable-delivery-the-outbox)). A `404` is final for that event, and the config is kept and tried for the next one; what a webhook that is gone or down for good costs is in the next section. A receiver that must not miss an event reads the task (`GetTask`,
or `ListTasks` for what it missed) after a gap; the push is a prompt to look,
not a log.

## A webhook that is gone, or down for good

A webhook that answers `410 Gone` has said its address is permanently gone.
Its config is removed (`HandlerLimits::push_remove_gone`, on by default), the
delivery is counted `gone`, and the client's list of its configs no longer
shows it. Only `410`: a `404` can be a deploy in progress and counts as any
other failure.

A webhook that fails `push_suspend_after` deliveries in a row (5 by default;
each of them has had the sender's retries) is **suspended**. The events after
that are not sent to it, each counted `suspended`, for `push_suspend_for`
(30 s); then one is tried. A success ends the suspension, and a failure doubles
the next pause, up to 32 times as long. A delivery that `push_delivery_timeout` cuts off before the webhook answers counts as failed: that is what a webhook that never answers looks like. An event that ends a turn (a terminal
or interrupted status) is always tried, so a webhook that comes back is told
how a task ended. The config is kept. Spec §4.3.3 allows an agent to stop
attempting delivery after a number of consecutive failures; this is that
number, and the pause is how a webhook that recovers is found again.

The health-suspension counts are per replica and held in memory: a replica that
restarts starts from none, and two replicas count apart. `push_suspend_after`
of 0 turns suspension off, and `push_remove_gone(false)` keeps the config of a
webhook that answered `410`. A sender of your own gets both rules; it asks for
the `410` one by putting `{"httpStatus": 410}` in its error's `data`. For
deliveries that survive restarts and are shared across replicas, wire a
`PushOutbox` (see [Durable delivery: the outbox](#durable-delivery-the-outbox)
below).

## Order, and a webhook slower than the agent

Each task's deliveries go through one lane, on a task of their own: an event
is stored, its delivery is handed to the lane, and the next event is stored
without waiting for any webhook. The lane runs its deliveries one after
another, so a webhook is sent a task's events in the order they were stored.
A blocking `SendMessage` hands over the whole request's events as one
delivery in the same lane, so this holds across turns whichever send path ran
each one. Lanes are per task: a webhook that hangs holds back its own task's
notifications and nothing else, not the task's state, its event log, its
streams, or a continuation sent to another replica. Shutdown waits for the
lanes as it waits for executors, within the same grace period.

An ending no queued event carries (a `CancelTask` of a task no turn runs, a
task the claim reaper ends) goes through the same lane, behind the task's
earlier deliveries. So **`CancelTask` answers before the webhook is told**:
the cancel is stored and logged, the answer is sent, and the lane delivers
the `canceled` status in its turn, preserving event order without blocking
cancellation on a slow webhook.

A lane holds up to `HandlerLimits::push_queue_capacity` deliveries waiting
behind the one under way (1,024). When it is full, the oldest waiting
delivery that does not end a turn is dropped and counted as `dropped`, so a
webhook that cannot keep up loses intermediate events (artifact chunks,
`working`) and is still sent the terminal or interrupted status that ends
each turn. Spec §4.3.3 allows an agent to stop delivering after a configured
number of failures; this bound is that number, counted in waiting deliveries.

## Durable delivery: the outbox

Everything above is held in memory: a delivery waiting in a lane, or being
retried, when the process stops is not delivered by this replica or any
other, terminal events included. `RequestHandlerBuilder::with_push_outbox`
keeps them in a store instead (ADR 0037): open one, for example
`PostgresPushOutbox::new(&database_url).await?`, and pass it as
`.with_push_outbox(Arc::new(outbox))` next to `.with_push_sender(...)`.

- **What is stored.** One row per event and webhook (`a2a_push_outbox`), in
  event order. A row names the config, not its credentials, so a config that
  is deleted, or removed after a `410`, ends its rows. The event body is in the
  row; `with_cipher` seals it with the push configs' `PushConfigCipher`.
- **Written before the event is stored.** The handler reserves an event's rows
  before its first durable write, and arms them once the event is stored (or
  removes them if it was not). A reserved row is never claimed, but it holds
  its webhook's place, so deliveries stay in event order. A process that is
  killed between the two leaves rows that are settled from the task store: was
  the event stored (the position the stored task has reached, and the event at
  that position in the log)? Stored, it is delivered under the delivery id it
  was given; not stored, it is removed and no webhook is told of an event the
  task does not have. **Where turn claims are on, the claim reaper settles a
  dead replica's reservations as soon as it takes the task's claim** (taking it
  fences the dead replica off, so the store's answer is final): the stored event
  and then the reaper's ending reach the webhook about one claim time to live
  after the kill (30 s in the live run). Anywhere else, any replica's worker
  settles a reservation after its hold, three store-write retries and a minute
  (150 s by default). Each settlement is counted `reservation_settled`: a rate
  above zero means replicas are dying mid-event (two replicas that settle one
  reservation at once each count it). This needs a task store with an event log
  (the SQLite, PostgreSQL and in-memory stores have one) and an outbox that
  keeps reservations (all three here do); with either missing, the row is
  written after the event is stored, by the task's lane, and a crash between
  the two writes loses that event's deliveries. Without the outbox every queued
  delivery and every retry is lost with the process.
- **Endings.** A task's ending that no queued event carries (a cancel taken
  on another replica, a task the claim reaper ends, an executor that
  panicked) is recorded in the outbox before it is written to the log, behind
  any rows a stopped replica still has reserved for the task, so a webhook
  sees it after the events that were stored before it. An executor's panic is
  reserved before it is saved, like an event. A stop in between leaves the log
  without the ending, which the reaper completes, at worst delivering it twice.
- **If the outbox is down** when an event is reserved, that event is recorded
  in order once the task stores it, and nothing is durable until the outbox
  returns: a process that stops in that time loses what it held in memory.
  When the outbox refuses a lane's rows, each delivery is attempted once from
  memory, under the delivery id its row was given. Under
  `Profile::DurableProduction` the lane then records the same rows again,
  backing off up to 5 s, until the outbox takes them or the handler shuts
  down; the task's later deliveries wait behind them, and the webhook can be
  sent one twice under one id. An ending the outbox refused is not waited on:
  the task's claim is kept, and the reaper records it again, under the same
  derived id.
- **Not covered.** Without turn claims there is no reaper, so a stopped
  replica's last event reaches the webhook after the hold. A custom outbox
  that wraps another must forward `is_process_local`, `durability`,
  `supports_reservations`, `reserve`, `arm`, `release`, `extend_hold`, `held`,
  `held_for_task`, `supports_renewal`, `renew`, and `quota` as well as the
  required methods — omitting `supports_reservations` silently disables
  two-phase reservations, and omitting `durability` causes
  `Profile::Production` and `Profile::DurableProduction` to reject the wrapped
  outbox.
- **Who delivers.** A worker per handler claims rows that are due, under a
  lease, from whichever replica: PostgreSQL's claim is `FOR UPDATE SKIP LOCKED`,
  so replicas never take the same row or wait on each other. A worker claims for
  30 s and renews every 10 s while it delivers (an outbox that cannot renew keeps
  a lease of three times `push_delivery_timeout` plus 30 s), so the rows of a
  worker that was killed are free after 30 s, and a delivery that outlasts the
  lease is not taken from a worker that is alive. A webhook's later row is not
  claimed while an earlier one is unfinished, so it sees a task's events in
  order. At shutdown the worker releases what it holds.
- **Retries.** A delivery that fails, times out or is throttled is due again
  after 1 s, doubling to `push_outbox_backoff_max` (1 h), less up to a fifth
  of jitter; a suspended webhook's rows wait the same way. A `2xx` ends the
  row, and so does a refusal no retry will change (a `4xx` other than `408`
  and `429`). A row older than `push_outbox_max_age` (24 h) when it is next
  due is dropped and counted `expired`. At most `push_queue_capacity` rows
  wait per webhook of a task, dropping as the lanes drop.
- **Poison-pill quarantine (dead-lettering).** When a stored row's event
  payload is permanently corrupt or undecryptable (`DecodeError::Poison` —
  invalid base64, an AEAD tag mismatch / rotated-out key / moved row, or
  corrupt JSON), the SQL outboxes atomically quarantine it
  (`dead_lettered_at` / `dead_lettered_ms` and `dead_letter_reason`), record
  the `dead_lettered` outcome, and exclude it from active quota usage so it
  cannot head-of-line block subsequent FIFO deliveries for that webhook.
  Encryption configuration mismatches (`DecodeError::ConfigMismatch`, such as a
  sealed row read by an unsealed replica) and transient cipher/KMS outages
  (`DecodeError::Transient`) are **not** quarantined, so a misconfigured
  replica or temporary KMS failure never discards valid fleet deliveries. Query
  the count of quarantined rows with `dead_lettered()`.
- **Quota.** The outbox's rows, waiting, claimed or reserved, are bounded by
  its `OutboxQuota`, per tenant and in total across every tenant. By default a
  tenant may hold 100 000 rows and 256 MiB of stored event bodies, and every
  tenant together 1 000 000 rows and 2 GiB (`with_total`). Each bound has
  headroom that only a delivery ending a turn may use: 10 000 rows and 32 MiB
  per tenant, 100 000 rows and 256 MiB in total (`with_total_ending_headroom`),
  so a backlog of ordinary deliveries cannot keep tasks from ending. These
  sizes bound a runaway tenant and the store; they were not measured against a
  workload. A store reads what is held from counts its triggers keep in the
  transaction that changes a row (an in-memory outbox counts its rows). SQLite
  enforces quotas under its write lock; `PostgresPushOutbox` takes per-tenant
  transaction-scoped advisory locks (in deterministic sorted order) paired with
  pre-allocated per-replica global-quota leases in `a2a_push_outbox_leases`
  (blocks of 1 000 rows / 4 MiB, 30 s TTL), taking the global advisory lock
  only to refill leases or for exact admission when total headroom is tight —
  so concurrent writers for different tenants do not serialize on a single
  global lock during steady-state writes.
  A recording that does not fit is refused whole, nothing of it written, and
  is never dropped:
  - When it would fit once rows are delivered or expire, the error is one
    `push::is_outbox_full` recognizes. Under `Profile::DurableProduction` the
    event is not stored but waits, backing off up to 5 s, until there is room,
    which holds the task's later events behind it.
  - When its own rows could not fit even into an empty outbox, the error is one
    `push::is_outbox_oversized` recognizes (reason `PUSH_OUTBOX_OVERSIZED`),
    and waiting cannot help. Under `Profile::DurableProduction` the event is
    not stored, the run stops and the task is failed (`PUSH_OVERSIZED`, class
    budget exhausted); a blocking send is answered with the refusal. Under
    other profiles its deliveries are sent once, from memory. Either way it
    is counted `oversized`.

  The profile refuses an outbox that keeps no quota (`without_quota`).
  Replicas of older releases that do not check the quota still contribute to
  the tracked counts (by body length), and the quota applies across the fleet
  once every replica runs a quota-enforcing release.
- **At least once.** A delivery whose answer was lost, or whose process
  stopped after sending it, is sent again, from any replica, with the same
  `A2A-Delivery-Id`: deduplicate on it. The id is the row's: it is the same
  across attempts, replicas, a restart, and an event recorded again after its
  reservation was settled early. A custom `PushSender` reads the row's
  id with `push::current_delivery_id()`.
- **Stores.** `PostgresPushOutbox` for a fleet, `SqlitePushOutbox` for one
  process with a file, `InMemoryPushOutbox` where nothing survives a restart
  anyway (its retries still outlast one delivery). `PushOutbox::pending`
  counts what waits, for a gauge. The quota's bytes are event bodies, not
  the memory a row takes: for example, an in-memory row of a 93-byte status
  event holds about 1.36 KiB resident, and recording takes about 1 ms with
  10 000 rows held and 3 ms with 30 000. Size an in-memory outbox's quota by
  rows, well below the defaults.

## Outcomes

Each delivery is counted once in `a2a.server.push_deliveries`, labelled with
its outcome:

| `outcome` | Meaning |
|---|---|
| `delivered` | The webhook answered `2xx`. |
| `failed` | The webhook refused it with a status that is not retried, every attempt failed, or the sender refused the delivery (a screened URL, an unsendable credential). |
| `timeout` | `push_delivery_timeout` expired before the sender finished. |
| `dropped` | Never started: the task's lane was full (`push_queue_capacity`), because the webhook is slower than the agent. Counted once per dropped event (or blocking request), not per webhook. |
| `timeout_truncated` | The same, for a sender whose own schedule (`PushSender::max_delivery_duration`) is longer than `push_delivery_timeout`, so its last attempts could never run in full. At the defaults (38 s against 30 s) every timeout is this one; the fix is to lengthen the timeout or shorten the schedule. |
| `suspended` | Not attempted: the webhook failed `push_suspend_after` deliveries in a row and is inside its pause. Counted once per skipped delivery. |
| `gone` | The webhook answered `410 Gone` and its config was removed (`push_remove_gone`). Counted for each delivery that learned it: a blocking send's batch reads its configs once, so the rest of that batch's events also reach the webhook and are counted. |
| `throttled` | Not attempted: the delivery waited `push_delivery_timeout` for a slot in the push gate and was not let through. Not held against the webhook. |
| `expired` | The push outbox gave up on it: older than `push_outbox_max_age` when next due. |
| `oversized` | Refused by the push outbox for good: the recording's rows exceed `OutboxQuota` even in an empty outbox. |
| `reservation_settled` | Not a delivery: a worker settled the reserved rows of an event whose replica stopped before arming or removing them. Counts crashes the outbox recovered from. |
| `dead_lettered` | Quarantined by the push outbox: the row's stored payload was permanently corrupt or undecryptable (`DecodeError::Poison`) and moved aside so subsequent FIFO deliveries for that webhook are not blocked. |

`suspended` and `gone` are in `a2a:push_delivery_failure_ratio:rate5m` with
`failed`, as `dropped` is: it is the share of deliveries that did not reach a
webhook, and a suspended webhook is one that is not being reached.

## Security considerations

- **Always use HTTPS** for webhook URLs in production
- The built-in `HttpPushSender` rejects private IP addresses to prevent SSRF attacks. The screen knows the Internet's split between public and private addresses, not your network's: a cluster or VPC that uses addresses outside the private ranges (a public block used inside, or the documentation ranges, which are allowed), or reaches internal services by short names through search domains (`kubernetes.default`, `redis.prod`), is not seen as internal. In such a network name the hosts that may be webhook targets with `with_allowed_hosts`.
- Webhook credentials are validated for header injection characters
- Consider rate limiting webhook delivery to prevent abuse
