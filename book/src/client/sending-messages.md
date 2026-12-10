# Sending Messages

The most common operation: send a message to an agent and get a response.

## Synchronous Send

`send_message` sends a message and waits until the task reaches a terminal
state or one that needs input (`input-required`, `auth-required`):

```rust,no_run
# async fn f(client: a2a_protocol_sdk::client::A2aClient) -> Result<(), Box<dyn std::error::Error>> {
use a2a_protocol_sdk::prelude::*;

let params = MessageSendParams::new(Message::user_text(
    uuid::Uuid::new_v4().to_string(),
    "What is the capital of France?",
));

let response = client.send_message(params).await?;
# Ok(())
# }
```

> **Timeouts, retries, and proxies:** Blocking `send_message` turns
> (`return_immediately(false)`, the default) are bounded by
> `ClientBuilder::with_send_timeout` (**10 minutes** by default) rather than
> `with_timeout` (30 seconds, which applies to unary RPCs and
> `return_immediately(true)` sends). To make sends safely retryable across
> network interruptions, attach an idempotency key ([Idempotent Sends](./idempotency.md)).
> If a load balancer with a short idle timeout sits in front of the agent, see
> [Behind a load balancer](./load-balancers.md).

## Handling the Response

`SendMessageResponse` is an enum with two variants:

```rust,no_run
# use a2a_protocol_sdk::prelude::*;
# fn f(response: SendMessageResponse) {
match response {
    SendMessageResponse::Task(task) => {
        println!("Task ID: {}", task.id);
        println!("Status: {:?}", task.status.state);

        // `task.text()` is the first text across every artifact, and
        // `task.texts()` is all of them. Walk the parts yourself only when
        // you need the non-text ones too, as below.
        println!("Result: {:?}", task.text());

        if let Some(artifacts) = &task.artifacts {
            for artifact in artifacts {
                for part in &artifact.parts {
                    if let a2a_protocol_types::message::PartContent::Text(text) = &part.content {
                        println!("Result: {text}");
                    }
                }
            }
        }
    }
    SendMessageResponse::Message(msg) => {
        // Some agents respond with a direct message instead of a task
        println!("Direct message: {:?}", msg);
    }
    // The enum is `#[non_exhaustive]`: a later protocol version may add a
    // response kind, and this arm is where a client meets it.
    other => println!("Unrecognised response: {other:?}"),
}
# }
```

## Configuration

Customize the send with `SendMessageConfiguration`:

```rust
# use a2a_protocol_sdk::prelude::*;
# fn make_message(text: &str) -> Message { Message::user_text("m1", text) }
use a2a_protocol_sdk::types::params::SendMessageConfiguration;

let params = MessageSendParams::new(make_message("Translate to French")).with_configuration(
    SendMessageConfiguration::new()
        .with_accepted_output_modes(vec!["text/plain".into()])
        .with_history_length(5)             // Include last 5 messages
        .with_return_immediately(false),    // Wait for completion
);
```

## Continuing a Conversation

To continue a conversation, include the `context_id` from a previous task:

```rust,no_run
# use a2a_protocol_sdk::prelude::*;
# async fn f(client: A2aClient) -> Result<(), Box<dyn std::error::Error>> {
// No context id on the message: this starts a new conversation.
let first_response = client
    .send_message(MessageSendParams::new(Message::user_text(
        uuid::Uuid::new_v4().to_string(),
        "Tell me about Rust",
    )))
    .await?;

// Get the context ID from the first response
let context_id = if let SendMessageResponse::Task(task) = &first_response {
    Some(task.context_id.clone())
} else {
    None
};

// Continue the conversation — put the context id on the Message itself.
// `Message::with_context_id` takes a `ContextId`; here it arrives as an
// `Option`, so the public field is assigned directly.
let mut message = Message::user_text(
    uuid::Uuid::new_v4().to_string(),
    "What about error handling?",
);
message.context_id = context_id.clone();

let follow_up = client
    .send_message(MessageSendParams::new(message))
    .await?;
# Ok(())
# }
```

A message with a `context_id` and no `task_id` starts a **new task** in that
conversation. To continue a specific task, for example one waiting in
`input-required` or `auth-required`, name it too:

```rust,no_run
# use a2a_protocol_sdk::prelude::*;
# async fn f(client: A2aClient, task: Task) -> Result<(), Box<dyn std::error::Error>> {
let mut reply = Message::user_text(uuid::Uuid::new_v4().to_string(), "Yes, use staging");
reply.task_id = Some(task.id.clone());
reply.context_id = Some(task.context_id.clone());
client.send_message(MessageSendParams::new(reply)).await?;
# Ok(())
# }
```

A `task_id` the server cannot continue is refused as the table below says.

## Error Conditions

`SendMessage` returns specific errors for invalid requests:

| Condition | Error |
|-----------|-------|
| `taskId` names a task in a terminal state (completed, failed, etc.) | `UnsupportedOperation` |
| Client-provided `taskId` doesn't exist | `TaskNotFound` |
| `taskId`/`contextId` mismatch | `InvalidParams` |
| Empty `messageId`, or no parts | `InvalidParams` (the client refuses both before sending, as `ClientError::Protocol`) |
| A part's `mediaType` not among the card's declared input modes | `ContentTypeNotSupported` |

The last check applies only when the agent's card declares input modes
(`defaultInputModes` or a skill's `inputModes`), and only to parts that carry a
`mediaType`; the multi-part example below needs an agent whose card admits
`image/png` or declares no input modes.

## Multi-Part Messages

Send messages with multiple content types:

```rust
# use a2a_protocol_sdk::prelude::*;
let message = Message::user(
    uuid::Uuid::new_v4().to_string(),
    vec![
        Part::text("Analyze this image:"),
        Part::url("https://example.com/chart.png")
            .with_media_type("image/png"),
        Part::data(serde_json::json!({
            "analysis_type": "detailed",
            "language": "en"
        })),
    ],
);
```

> **SSRF protection on file URLs:** Servers built with `a2a-protocol-server`
> reject loopback, private, link-local, and cloud-metadata `Part::url` targets
> by default (`refuse_private_file_urls` is on) with `InvalidParams`, so file
> references must point to public URLs unless the server explicitly opted out.

## Next Steps

- **[Idempotent Sends](./idempotency.md)** — Safely retrying sends without duplicate tasks
- **[Streaming Responses](./streaming.md)** — Real-time event streams
- **[Task Management](./task-management.md)** — Querying and canceling tasks
- **[Why a Task Failed](./failure-classes.md)** — Acting on structured failure classes
- **[Error Handling](./error-handling.md)** — Handling failures gracefully
