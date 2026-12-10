<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Timeouts, retries and delivery

The builder options that decide how long a call may take, whether a failed call is tried again, and what the agent sends back. Every option here has a default, listed in the [builder reference](./reference.md); set only the ones you need to change.

## Timeouts

```rust,no_run
# use a2a_protocol_sdk::client::ClientBuilder;
# let url = "https://agent.example.com";
use std::time::Duration;

let client = ClientBuilder::new(url)
    .with_timeout(Duration::from_secs(60))                    // Unary calls & return_immediately sends (default: 30s)
    .with_send_timeout(Duration::from_secs(300))              // Blocking SendMessage turns (default: 10 min)
    .with_connection_timeout(Duration::from_secs(5))          // TCP connect timeout (default: 10s)
    .with_stream_connect_timeout(Duration::from_secs(15))     // Stream response headers (default: 30s)
    .with_stream_first_event_timeout(Duration::from_secs(60)) // First event after headers (default: 5 min)
    .with_stream_idle_timeout(Some(Duration::from_secs(120))) // Silence allowed mid-stream (default: 5 min)
    .build()
    .unwrap();
# drop(client);
```

Keep `with_timeout` and `with_send_timeout` distinct:

- `with_timeout` (default **30 s**) bounds unary RPCs (`get_task`, `list_tasks`,
  `cancel_task`, push-config methods, `get_extended_agent_card`) as well as
  `send_message` calls with `return_immediately(true)`.
- `with_send_timeout` (default **10 min**) bounds blocking `send_message` calls
  (the default `return_immediately(false)`), where the server holds the request
  open until the agent's turn finishes.

## Output modes

Specify which MIME types the client can handle:

```rust,no_run
# use a2a_protocol_sdk::client::ClientBuilder;
# let url = "https://agent.example.com";
let client = ClientBuilder::new(url)
    .with_accepted_output_modes(vec![
        "text/plain".into(),
        "application/json".into(),
        "image/png".into(),
    ])
    .build()
    .unwrap();
# drop(client);
```

Default: `["text/plain", "application/json"]`

## History length

Control how many historical messages are included in responses:

```rust,no_run
# use a2a_protocol_sdk::client::ClientBuilder;
# let url = "https://agent.example.com";
let client = ClientBuilder::new(url)
    .with_history_length(10)  // Include last 10 messages
    .build()
    .unwrap();
# drop(client);
```

## Retry policy

Enable automatic retries on transient failures (connection errors, timeouts, HTTP 429/502/503/504):

```rust,no_run
# use a2a_protocol_sdk::client::ClientBuilder;
# use std::time::Duration;
# let url = "https://agent.example.com";
use a2a_protocol_client::RetryPolicy;

let client = ClientBuilder::new(url)
    .with_retry_policy(RetryPolicy::default())  // 3 retries, 500ms initial backoff
    .build()
    .unwrap();

// Custom retry configuration
let custom_client = ClientBuilder::new(url)
    .with_retry_policy(
        RetryPolicy::default()
            .with_max_retries(5)
            .with_initial_backoff(Duration::from_secs(1))
            .with_max_backoff(Duration::from_secs(60))
            .with_backoff_multiplier(3.0),
    )
    .build()
    .unwrap();
# drop((client, custom_client));
```

Retries can multiply an overload: with three retries, a saturated worker sees up
to four times the calls it was sent. Three opt-in bounds keep a client from
adding to it:

```rust,no_run
# use a2a_protocol_sdk::client::ClientBuilder;
# use std::time::Duration;
# let url = "https://agent.example.com";
use a2a_protocol_client::{RetryBudget, RetryPolicy};

let client = ClientBuilder::new(url)
    .with_retry_policy(
        RetryPolicy::default()
            // At most one retry per ten calls, and one a second besides.
            .with_budget(RetryBudget::new(0.1, 1.0))
            // No retry starts more than 20 s after the call's first attempt.
            .with_max_elapsed(Duration::from_secs(20)),
    )
    // At most 32 calls wait for a response at once.
    .with_max_in_flight(32)
    .build()
    .unwrap();
# drop(client);
```

A retry the budget cannot pay for, or that would start after `max_elapsed`, is
not made, and the error that called for it is returned. A call that finds the
in-flight cap reached is refused up front with `TooManyPendingRequests`, which is
retryable, so a retry policy backs off and tries again as responses arrive. A
streaming call counts until its stream has opened, not while it stays open.
All three are per client: a thousand clients each have their own, so share one
`Arc<A2aClient>` per peer (or a shared [`HttpPool`](./pool.md)) to bound calls
to it.

### Non-idempotent sends and `RefusalTrust`

Unkeyed non-idempotent sends (`send_message`, `stream_message`, creating a push
config) are retried **only** on retryable errors that prove the request was not
accepted (`ClientError::proves_not_accepted_under`):

- **Client-side pre-send refusals:** `ClientError::CircuitOpen` and
  `ClientError::TooManyPendingRequests`.
- **Peer-marked pre-work refusals (default `RefusalTrust::PeerMarked`):** a
  retryable refusal carrying this SDK's `NOT_ACCEPTED` mark
  (`a2a_protocol_extensions::acceptance`), which `a2a-protocol-server` attaches
  to overload, rate-limit, throttle, and shutdown refusals made before any work
  starts.

Bare HTTP `429`, HTTP `503` (even with `Retry-After`), and `RetryInfo` delays
without the `NOT_ACCEPTED` mark are **not** retried on unkeyed sends, because a
proxy or executor can emit them after forwarding or accepting work. A halted
server's refusal (`ClientError::is_halted`) is never retried.

To disable trusting peer wire marks altogether — so only local client refusals
before sending count as proof — set `RefusalTrust::LocalOnly`:

```rust,no_run
# use a2a_protocol_sdk::client::ClientBuilder;
# let url = "https://agent.example.com";
use a2a_protocol_client::{RefusalTrust, RetryPolicy};

let client = ClientBuilder::new(url)
    .with_retry_policy(RetryPolicy::default())
    .with_refusal_trust(RefusalTrust::LocalOnly)
    .build()
    .unwrap();
# drop(client);
```

After a timeout, a dropped connection, or any other ambiguous failure, unkeyed
sends are never re-sent. Attach an idempotency key (against a peer that honours
it, discovered automatically by `ClientBuilder::connect` / `from_card`) to make
`send_message` and `stream_message` safely retryable across ambiguous failures;
see [Idempotent Sends](../idempotency.md).

## Return immediately

For push notification workflows, return the task immediately without waiting for completion:

```rust,no_run
# use a2a_protocol_sdk::client::ClientBuilder;
# let url = "https://agent.example.com";
let client = ClientBuilder::new(url)
    .with_return_immediately(true)
    .build()
    .unwrap();
# drop(client);
```

## REST `SubscribeToTask` verb interoperability

Spec §11.3.2 prose defines `POST /tasks/{id}:subscribe`, whereas `a2a.proto`'s
`google.api.http` annotation specifies `GET`. On the REST (`HTTP+JSON`) binding,
`ClientBuilder::with_subscribe_method` controls how `subscribe_to_task` handles
this discrepancy:

- `SubscribeMethod::PostWithGetFallback` (**default**): sends `POST`, and
  automatically retries once with `GET` if the server replies `405 Method Not
  Allowed` (interoperating transparently with grpc-gateway and proto-generated
  peers).
- `SubscribeMethod::PostOnly`: always sends `POST` with no fallback.
- `SubscribeMethod::GetOnly`: always sends `GET` directly.

```rust,no_run
# use a2a_protocol_sdk::client::ClientBuilder;
# let url = "https://agent.example.com";
use a2a_protocol_client::SubscribeMethod;

let client = ClientBuilder::new(url)
    .with_protocol_binding("HTTP+JSON")
    .with_subscribe_method(SubscribeMethod::GetOnly)
    .build()
    .unwrap();
# drop(client);
```

Streams have their own timeouts for each phase of a stream; [Streaming Responses](../streaming.md#stream-timeouts) explains each one.
