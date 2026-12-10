# Idempotent Sends

A send whose connection drops *after* the request bytes are on the wire is
ambiguous: the task may exist, or it may not. The client will not retry it,
and that refusal is correct — `SendMessage` creates server-side state, so a
blind re-send can start a second task.

That leaves a caller with no good move. The only recovery is to list the tasks
on the context and pattern-match message content to guess whether the send
landed, which is heuristic, racy, and gets worse the more concurrent work you
delegate.

An idempotency key removes the guess. You generate one, attach it to the
message, and the server deduplicates on it: a retry returns the task the first
attempt created, in whatever state it has reached, and the agent runs once.

This is an extension, not part of A2A v1.0. It is identified by
`https://a2a-rust.com/extensions/idempotency/v1`, so a server that implements
it stays conformant and the TCK is unaffected.

## Attaching a key

```rust
use a2a_protocol_extensions::idempotency::{IDEMPOTENCY_EXTENSION_URI, key_of, set_key};
use a2a_protocol_types::message::{Message, MessageId, MessageRole, Part};

let mut message = Message::new(MessageId::new("msg-1"), MessageRole::User, vec![Part::text("summarise the incident")]);

set_key(&mut message, "8f14e45fceea167a5a36dedd4bea2543").expect("a valid key");

// The key travels in `metadata`; `extensions` declares the URI alongside it.
assert_eq!(
    key_of(&message).expect("a well-formed key"),
    Some("8f14e45fceea167a5a36dedd4bea2543"),
);
assert!(
    message
        .extensions
        .as_ref()
        .expect("set_key declares the extension")
        .iter()
        .any(|uri| uri == IDEMPOTENCY_EXTENSION_URI)
);
```

`Message::extensions` is a list of extension *URIs* and cannot carry a value,
which is why the key itself lives in `Message::metadata` under
`a2a-rust.com/idempotency-key`. On the wire:

```json
{
  "extensions": ["https://a2a-rust.com/extensions/idempotency/v1"],
  "metadata": { "a2a-rust.com/idempotency-key": "8f14e45fceea167a..." }
}
```

## Choosing a key

**A key must be unguessable.** Within a tenant it is the handle to a task:
anyone who can present it can reach the task it created. Generate it the way
you would a session token — at least 16 bytes from a CSPRNG, rendered as hex or
URL-safe base64 — and never derive it from message content, which would let one
caller collide with another's task by sending the same text.

```rust
use a2a_protocol_extensions::idempotency::{KeyError, MAX_KEY_LEN, MIN_KEY_LEN, validate_key};

// Long enough to be a key rather than a counter or a word.
assert_eq!(validate_key("retry"), Err(KeyError::TooShort));
assert!(validate_key(&"a".repeat(MIN_KEY_LEN)).is_ok());
assert_eq!(validate_key(&"a".repeat(MAX_KEY_LEN + 1)), Err(KeyError::TooLong));

// ASCII alphanumerics and `-`, `_`, `.`, `:` only. A key reaches store keys
// and log lines, and a newline in either is where log injection starts.
assert_eq!(
    validate_key("aaaaaaaaaaaaaaaa\n"),
    Err(KeyError::InvalidCharacter),
);
assert!(validate_key("tenant-a:8f14e45fceea167a").is_ok());
```

`MIN_KEY_LEN` rejects the obvious mistakes. It cannot detect a long key with
little entropy, so the CSPRNG rule is yours to keep.

A key is scoped to the **tenant**, not to the context. A retry of a send whose
`context_id` the server assigned would otherwise land in a fresh context and
miss the deduplication entirely — which is the very case this exists for.

## What the client does with it

Attaching a key changes the retry decision of a client built with
`with_retry_policy` (without a policy nothing is ever re-sent).
`SendMessage` and `SendStreamingMessage` are normally not retried after an
ambiguous failure; a keyed send is, because the retry cannot duplicate work.

**That holds only against a peer known to honour the key**, and the client
will not assume it. Prefer `ClientBuilder::connect(url).await?` (or
`ClientBuilder::from_card(&card)`), which reads the extension advertisement off
the agent card and sets `peer_honours_idempotency` automatically. A client
built for a bare endpoint with `ClientBuilder::new(url)` can assert it
explicitly with `ClientBuilder::with_peer_honouring_idempotency(true)`.
Without that evidence, a keyed send stays non-retryable after an ambiguous
failure — and the client logs a one-shot warning on the first keyed send
advising you to use `ClientBuilder::connect` / `from_card` or
`with_peer_honouring_idempotency(true)`.

This SDK's server refuses a keyed send when its store cannot honour one, but
nothing obliges another server to. The key travels in `Message.metadata`,
which A2A defines as free-form, and the extension is deliberately not part of
A2A v1.0: a conformant Python, Java, Go or JavaScript server has never heard
of the URI, ignores the metadata, and runs the send. Retrying against one
starts a second task. Nor is there a handshake that would fix it — A2A's
`A2A-Extensions` header is the server reporting what it activated, not a
demand a server must reject — so the agent card is the evidence, and the
client requires it.

## Knowing whether a server honours it

A server advertises the extension on its agent card exactly when its configured
store can honour a key:

```rust
use a2a_protocol_types::agent_card::AgentCapabilities;
use a2a_protocol_types::extensions::AgentExtension;
use a2a_protocol_extensions::idempotency::IDEMPOTENCY_EXTENSION_URI;

let mut capabilities = AgentCapabilities::none();
capabilities.extensions = Some(vec![AgentExtension::new(IDEMPOTENCY_EXTENSION_URI)]);

let honours_keys = capabilities
    .extensions
    .as_ref()
    .is_some_and(|exts| exts.iter().any(|e| e.uri == IDEMPOTENCY_EXTENSION_URI));
assert!(honours_keys);
```

The advertisement is derived from the store rather than configured by hand, so
the card and the behaviour cannot drift: swapping in a store without the index
removes the advertisement in the same change.

## Delegation adds one

`delegation::Delegation::start` (and `start_with` and its shorthands) gives
the child's message a fresh key when the message has none, whatever the
client knows of its agent. A key you set is kept, and
`Delegation::idempotency_key` returns whichever the message carried. A server
of this SDK whose store cannot honour keys refuses a keyed send before it runs
anything, with an `ErrorInfo` of reason `IDEMPOTENCY_KEYS_UNSUPPORTED`
(`idempotency::refuses_keys`); a key the start added is then taken off and the
message sent once more. A key you set is never taken off.

What the key buys depends on what resends. A client with a retry policy
retries a keyed send that failed ambiguously, but only to an agent it knows
honours keys (`A2aClient::honours_idempotency`, set automatically by
`ClientBuilder::connect` / `ClientBuilder::from_card`), and the agent answers
the retry with the child the first attempt created. A parent that resends
itself after `start` fails must set the key before calling `start`: a failed
`start` returns no handle to read it from. With a journal, the record holds the
key, and `DelegationOptions::resending` sends the message again under it
([Delegation](delegation.md)). [ADR 0026](../reference/adrs.md) has the rest.

## The four outcomes

| What arrives | What happens |
|---|---|
| A key nobody holds | The send proceeds and the key is claimed. |
| The **same request** again | The task the first send created is returned. Nothing executes. |
| A **different message**, same key | `InvalidParams`. The send is refused. |
| The **same message id**, same key, **a different request** | `InvalidParams`. The send is refused. |

The last two are the ones worth understanding. A genuine retry resends the
identical request — you kept it in order to resend it — so a different message
id, or the same message id with another body, means the key was reused across
two distinct sends. Returning the first task there would hand you a result for
a message you did not just send, and you would act on it. A silent wrong answer
is the failure you can least detect, so it is reported instead.

What counts as the same request: the tenant and caller sending it, the
message (its parts, ids, extensions and metadata) and what the send's
configuration asks of the agent (its accepted output modes and inline push
config). A retry may differ in what is
recomputed for each attempt — the budget it carries
(`a2a-rust.com/budget`), its lease, and the response shape it asks for
(`historyLength`, `returnImmediately`) — and is still a retry. The server
keeps a SHA-256 fingerprint of the request with the key. A key written by an
earlier release, which kept none, or by a store of your own that does not
implement `claim_idempotency_key_for`, is still answered by message id alone,
and is never rebound to a later request's fingerprint.

A key outlives its task on purpose. If a retention sweep removed the task, a
retry reports `TaskNotFound` rather than finding the key free and running the
send a second time.

It does not outlive everything. The in-memory store keeps a key for 24 hours by
default (`TaskStoreConfig::idempotency_key_ttl`), and a retry that arrives
later is treated as a new send. A SQL store deletes nothing until you run its
retention sweep (`purge_expired`); the sweep's `RetentionPolicy` expires keys
after 24 hours by default, and never sooner than it expires terminal tasks. The
in-memory index holds at most 100,000 keys (`max_idempotency_keys`, per tenant
in a tenant-aware store); a send with a new key past that is refused as
temporarily unavailable (HTTP 503) and runs nothing, so retry it later.

## Server support

Every bundled store honours keys: in-memory, `SQLite`, `PostgreSQL`, and the
tenant-aware variants of each. Nothing needs enabling — a server built with any
of them advertises the extension and deduplicates.

```rust
use a2a_protocol_server::store::{InMemoryTaskStore, TaskStore};

assert!(InMemoryTaskStore::new().supports_idempotency());
```

### Two-phase fenced claims

Bundled stores use a two-phase **`Pending` → `Committed`** claim lifecycle so a
process crash between claiming a key and saving the task row never orphans the
key for its full 24-hour TTL:

1. **Pending claim:** before persisting the initial task row, the server
   atomically records a `Pending` claim bound to `(key, message_id, task_id,
   fingerprint)` with a short expiry (`pending_until`).
2. **Racing retries while pending:** if a duplicate retry arrives before the
   first attempt commits (and the task row is not yet readable), the server
   returns a retryable HTTP `503` (`Overloaded`) instead of `TaskNotFound`,
   allowing the client to back off and replay cleanly.
3. **Fenced commit and crash recovery:** once the task row and any inline push
   config are saved, `commit_idempotency_key(key, task_id)` transitions the
   claim to `Committed` only if `task_id` still owns it. If the original
   replica crashed before committing, a subsequent attempt reclaims the key
   once `pending_until` expires.
4. **Task-fenced rollback:** if setup fails before commit, rollback calls
   `release_idempotency_key_for(key, task_id)` so a slow replica whose pending
   lease expired can never delete a newer winner's live claim.

### Custom `TaskStore` implementations

A **custom** store does not advertise or accept idempotency keys until you
implement the idempotency methods and override `supports_idempotency` to return
`true`. That default is deliberate: an unimplemented store produces a missing
advertisement and a refused keyed send, never a send that quietly runs twice.

For full production support (and compatibility with `Profile::Production` and
`Profile::DurableProduction`), override:

- `supports_idempotency(&self) -> bool` — return `true`.
- `binds_request_content(&self) -> bool` — return `true` (required by
  `Profile::Production` and `Profile::DurableProduction`).
- `claim_idempotency_key_for` — atomically claim `(key, message_id, task_id,
  fingerprint)` (preferred over `claim_idempotency_key`, which ignores the
  request fingerprint; required by production profiles).
- `commit_idempotency_key` — transition a pending `(key, task_id)` claim to
  `Committed` once the initial task row is persisted.
- `release_idempotency_key_for` (and `release_idempotency_key`) — release a key
  only when still held by `task_id`.
- `idempotency_holder` — read who holds `key` without claiming it (required
  when `turn_claims` is `Some`, so waiting continuations detect already-accepted
  retries without prematurely claiming the key).

Two invariants remain non-negotiable in any custom implementation: the claim
must be **atomic** (two racing claims of one key resolve to exactly one winner)
and keys must **not** be deleted with their task (never use `ON DELETE
CASCADE`, or a retention sweep re-opens double-execution).
