<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Setting up push notifications

Turn push on in the server, and register, list and delete webhook configurations from a client.

## Server side

Enable push by providing a `PushSender`:

```rust
# fn card() -> a2a_protocol_types::agent_card::AgentCard {
#     use a2a_protocol_types::agent_card::{AgentCapabilities, AgentCard, AgentInterface, AgentSkill};
#     AgentCard::new("my-agent", "1.0.0", AgentInterface::jsonrpc("http://localhost:3000"))
#         .with_description("An example agent")
#         .with_skill(AgentSkill::new("echo", "Echo", "Echoes text").with_tags(["echo"]))
#         .with_capabilities(AgentCapabilities::none().with_streaming(true).with_push_notifications(true))
# }
# use a2a_protocol_sdk::prelude::*;
# struct MyAgent;
# agent_executor!(MyAgent, |_ctx, _queue| async { Ok(()) });
# fn main() {
# let my_executor = MyAgent;
use a2a_protocol_sdk::server::{RequestHandlerBuilder, HttpPushSender};

let handler = RequestHandlerBuilder::new(my_executor)
    .with_agent_card(card())
    .with_push_sender(HttpPushSender::new())
    .build()
    .unwrap();
# }
```

`HttpPushSender` delivers each event to every webhook registered for the
task; what it checks and how it retries is in
[Delivery and retries](./delivery.md).

> **Capability + task-existence rules (spec §3.1.7, §3.3.4).** If you configure
> an agent card, it must advertise `capabilities.pushNotifications = true` or the
> push-config operations return `PushNotificationNotSupportedError`; they
> return it too when no push sender is wired, and `build()` refuses a card that
> declares `pushNotifications` without `with_push_sender`. Creating a
> config also requires the **target task to already exist** — a
> `CreateTaskPushNotificationConfig` for an unknown task returns
> `TaskNotFoundError` rather than storing an unroutable config. A
> `GetTaskPushNotificationConfig` for a config that does not exist likewise
> returns `TaskNotFoundError` (HTTP 404 over REST), not an invalid-params error.

## Client side

Register a push notification configuration:

```rust,no_run
# use a2a_protocol_sdk::prelude::*;
# async fn f(client: A2aClient) -> Result<(), ClientError> {
use a2a_protocol_sdk::types::push::TaskPushNotificationConfig;

let config = TaskPushNotificationConfig::new(
    "task-abc",                          // Task to watch
    "https://my-service.com/webhook",    // Webhook URL
);

let saved = client.create_push_config(config).await?;
println!("Config ID: {:?}", saved.id);
# Ok(())
# }
```

Spec §13.2 says webhook URLs SHOULD use HTTPS: the payload, the token and any
credentials travel with the request. `create_push_config` (and a send carrying a
push config inline) logs a warning for an `http://` URL to a host other than
loopback; build the client with `ClientBuilder::require_https_webhooks()` to
refuse such a config with `ClientError::InsecureWebhook` before anything is
sent. `http://localhost`, `127.0.0.0/8` and `[::1]` are allowed either way.

## Managing push configs

```rust,no_run
# use a2a_protocol_sdk::prelude::*;
# use a2a_protocol_sdk::types::params::ListPushConfigsParams;
# async fn f(client: A2aClient) -> Result<(), ClientError> {
// List all configs for a task
let configs = client.list_push_configs(ListPushConfigsParams::new("task-abc")).await?;

// Get a specific config
let config = client.get_push_config("task-abc", "config-123").await?;

// Delete a config
client.delete_push_config("task-abc", "config-123").await?;
# Ok(())
# }
```


## Push config storage

Where push configs are kept, and how to keep the secrets they carry sealed at rest. The `PushConfigStore` trait itself is described in [Push-config stores](../stores/custom.md#push-config-stores).

### Choosing a store

The default `InMemoryPushConfigStore` (the tenant-aware in-memory store when the task store isolates tenants) keeps configs in memory with per-task limits. For production use `SqlitePushConfigStore` or `PostgresPushConfigStore` (features `sqlite` / `postgres`; tenant-aware forms for multi-tenant servers), or implement `PushConfigStore` for your own database:

```rust
# fn card() -> a2a_protocol_types::agent_card::AgentCard {
#     use a2a_protocol_types::agent_card::{AgentCapabilities, AgentCard, AgentInterface, AgentSkill};
#     AgentCard::new("my-agent", "1.0.0", AgentInterface::jsonrpc("http://localhost:3000"))
#         .with_description("An example agent")
#         .with_skill(AgentSkill::new("echo", "Echo", "Echoes text").with_tags(["echo"]))
#         .with_capabilities(AgentCapabilities::none().with_streaming(true).with_push_notifications(true))
# }
# use std::future::Future;
# use std::pin::Pin;
# use a2a_protocol_sdk::prelude::*;
# struct MyAgent;
# agent_executor!(MyAgent, |_ctx, _queue| async { Ok(()) });
# use a2a_protocol_sdk::types::push::TaskPushNotificationConfig;
use a2a_protocol_sdk::server::PushConfigStore;

struct MyPushConfigStore { /* ... */ }

impl PushConfigStore for MyPushConfigStore {
    // Implement set, get, list, delete...
#     fn set<'a>(&'a self, _: TaskPushNotificationConfig) -> Pin<Box<dyn Future<Output = A2aResult<TaskPushNotificationConfig>> + Send + 'a>> { unimplemented!() }
#     fn get<'a>(&'a self, _: &'a str, _: &'a str) -> Pin<Box<dyn Future<Output = A2aResult<Option<TaskPushNotificationConfig>>> + Send + 'a>> { unimplemented!() }
#     fn list<'a>(&'a self, _: &'a str) -> Pin<Box<dyn Future<Output = A2aResult<Vec<TaskPushNotificationConfig>>> + Send + 'a>> { unimplemented!() }
#     fn delete<'a>(&'a self, _: &'a str, _: &'a str) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> { unimplemented!() }
}

# fn f(executor: MyAgent) -> ServerResult<RequestHandler> {
RequestHandlerBuilder::new(executor)
    .with_agent_card(card())
    .with_push_config_store(MyPushConfigStore { /* ... */ })
    .with_push_sender(a2a_protocol_sdk::server::HttpPushSender::new())
    // (SQLite and PostgreSQL push-config stores ship with the crate —
    //  SqlitePushConfigStore / PostgresPushConfigStore.)
    .build()
# }
```

### Sealing stored configs

A push config carries secrets: the client's `token`, and the `credentials` the
agent presents to the webhook. The SQL push-config stores keep each config as
JSON, so without more they hold both in the clear (spec §13.2: agents SHOULD
store them securely). Give a store an `AeadCipher` and it writes each
config sealed, as `a2a-sealed:v1:<base64>`, and opens it on read:

```rust,no_run
# use std::future::Future;
# use std::pin::Pin;
# use std::sync::Arc;
use a2a_protocol_server::push::SqlitePushConfigStore;
use a2a_protocol_types::cipher::AeadCipher;
use a2a_protocol_types::error::A2aResult;

/// An AEAD (AES-256-GCM, ChaCha20-Poly1305) whose key your KMS holds,
/// authenticating `context` as associated data.
struct KmsCipher;

impl AeadCipher for KmsCipher {
    fn seal<'a>(
        &'a self,
        plaintext: Vec<u8>,
        context: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = A2aResult<Vec<u8>>> + Send + 'a>> {
        Box::pin(async move { aead_seal(plaintext, context) })
    }

    fn open<'a>(
        &'a self,
        sealed: Vec<u8>,
        context: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = A2aResult<Vec<u8>>> + Send + 'a>> {
        Box::pin(async move { aead_open(sealed, context) })
    }
}
# fn aead_seal(p: Vec<u8>, _: &[u8]) -> A2aResult<Vec<u8>> { Ok(p) }
# fn aead_open(s: Vec<u8>, _: &[u8]) -> A2aResult<Vec<u8>> { Ok(s) }

# async fn f() -> Result<(), Box<dyn std::error::Error>> {
let store = SqlitePushConfigStore::new("sqlite:push.db?mode=rwc")
    .await?
    .with_cipher(Arc::new(KmsCipher));
# Ok(())
# }
```

#### Built-in AES-256-GCM cipher

With the `encryption` feature (plus `sqlite` or `postgres`), the server crate
ships `a2a_protocol_server::store::encrypted::Aes256GcmCipher` — an audited
AES-256-GCM keyring that implements the unified `AeadCipher` trait across
`EncryptedTaskStore`, SQL push-config stores, push outboxes, delegation
journals, and turn checkpoint stores:

```rust,no_run
# async fn f(key: [u8; 32], old_key: [u8; 32]) -> Result<(), Box<dyn std::error::Error>> {
use a2a_protocol_server::push::SqlitePushConfigStore;
use a2a_protocol_server::store::encrypted::Aes256GcmCipher;

let cipher = Aes256GcmCipher::new("2026-10", key)?
    .with_key("2026-09", old_key)? // keep retired keys in the ring to open older rows
    .into_arc();

let store = SqlitePushConfigStore::new("sqlite:push.db?mode=rwc")
    .await?
    .with_cipher(cipher);
# let _ = store;
# Ok(())
# }
```

`Aes256GcmCipher` authenticates the row context as associated data, zeroes key
copies after expansion, supports seamless key rotation via `with_key`, and
enforces NIST SP 800-38D's 2^32 random-nonce seal budget by default (adjustable
per replica via `with_seal_limit` and observable via `seal_count()`). For keys
held in an external KMS or HSM, implement `AeadCipher` directly as shown
with `KmsCipher` above.

- **The context binds a config to its row**: the JSON array
  `["a2a-push-config/v1", partition, task_id, id]`, with `partition` `""` in a
  store without tenants. The cipher must authenticate it, or anyone who can
  write the table could move a sealed config to another task and receive that
  task's updates.
- **Fails closed**: with a cipher, a row that is not sealed, or one the cipher
  cannot open, is an error rather than a config. Without one, a sealed row is
  an error.
- **Migrating a table written before**: `accept_unsealed_rows()` also reads
  plain rows; each is sealed when it is next written. A config that is never
  rewritten stays plain, so find them (`data NOT LIKE 'a2a-sealed:%'` in
  SQLite, `jsonb_typeof(data) <> 'string'` in Postgres) and re-create them
  before dropping the flag.
- The task and config ids stay in their own columns, unsealed, so lookups and
  deletes work as before.


## Custom push sender

Deliver notifications some other way than an HTTP POST, such as a queue, by implementing `PushSender`.

Implement the `PushSender` trait for custom delivery:

```rust
# use std::future::Future;
# use std::pin::Pin;
# use a2a_protocol_sdk::prelude::*;
# use a2a_protocol_sdk::types::push::TaskPushNotificationConfig;
# mod aws_sdk_sqs { pub struct Client; } // stands in for the real crate
use a2a_protocol_sdk::server::PushSender;

struct SqsPushSender {
    client: aws_sdk_sqs::Client,
}

impl PushSender for SqsPushSender {
    fn send<'a>(
        &'a self,
        url: &'a str,
        event: &'a StreamResponse,
        config: &'a TaskPushNotificationConfig,
    ) -> Pin<Box<dyn Future<Output = A2aResult<()>> + Send + 'a>> {
        Box::pin(async move {
            // Send event to SQS instead of HTTP webhook
            Ok(())
        })
    }
}
```

A custom sender gets none of `HttpPushSender`'s delivery-time checks or
retries. A sender that POSTs to the config's URL should resolve and screen it
with `url_guard::resolve_public_addrs` and connect to the addresses it returns,
not to the name (a client that looks the name up again at connect, as most do,
reopens DNS rebinding); should not follow redirects (a `3xx` to an internal
address is the same attack by another route); and should send the notification
token and `Authorization` as the config specifies, along with an
`A2A-Delivery-Id` (`push::webhook::DELIVERY_ID_HEADER`) that stays the same
across retries — read `push::current_delivery_id()` so deliveries from a
durable `PushOutbox` carry the outbox row's stable id across retries and
replicas, falling back to a fresh UUID when no outbox is active. The handler
still screens a URL when the config is created, and bounds each `send` with
`push_delivery_timeout` (30 s). Override `allows_private_urls`,
`requires_https`, `allows_webhook_url`, and `max_delivery_duration` when they
apply.
