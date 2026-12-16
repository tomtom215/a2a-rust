<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# a2a-protocol-types

Pure Agent2Agent (A2A) v1.0.1 wire types and `ProtocolVersion` — `serde` only, no I/O.

Part of [a2a-rust](https://github.com/tomtom215/a2a-rust) — an independent Rust SDK for the Agent2Agent (A2A) protocol.
[crates.io](https://crates.io/crates/a2a-protocol-types) · [API Docs](https://docs.rs/a2a-protocol-types) · [Guide](https://a2a-rust.com)

## Installation

```toml
[dependencies]
a2a-protocol-types = "0.16"
serde_json = "1"
```

*`0.16` is the latest published release on [crates.io](https://crates.io/crates/a2a-protocol-types); `main` prepares `0.17`.*

## Quick Start

```rust
use a2a_protocol_types::{
    A2A_CONTENT_TYPE, A2A_VERSION, AgentCard, Message, StreamResponse,
};

fn describe(event: &StreamResponse) -> &'static str {
    match event {
        StreamResponse::StatusUpdate(_) => "status",
        StreamResponse::ArtifactUpdate(_) => "artifact",
        StreamResponse::Task(_) => "task",
        StreamResponse::Message(_) => "message",
        _ => "other",
    }
}

fn main() -> Result<(), serde_json::Error> {
    let json = r#"{
        "name": "Weather Agent",
        "description": "Provides weather forecasts",
        "version": "1.0.0",
        "supportedInterfaces": [{
            "url": "https://weather.example.com/rpc",
            "protocolBinding": "JSONRPC",
            "protocolVersion": "1.0"
        }],
        "defaultInputModes": ["text/plain"],
        "defaultOutputModes": ["text/plain"],
        "skills": [],
        "capabilities": {}
    }"#;
    let card: AgentCard = serde_json::from_str(json)?;
    assert_eq!(card.name, "Weather Agent");

    let msg = Message::user_text("msg-001", "Hello, agent!");
    assert_eq!(msg.text(), Some("Hello, agent!"));
    assert_eq!(describe(&StreamResponse::Message(msg)), "message");
    assert_eq!(A2A_VERSION, "1.0");
    assert_eq!(A2A_CONTENT_TYPE, "application/a2a+json");
    Ok(())
}
```

## Modules

| Module | Purpose |
|---|---|
| `agent_card` | `AgentCard`, `AgentCapabilities`, `AgentInterface`, `AgentSkill`, `AgentCardSignature` |
| `task` | `Task`, `TaskStatus`, `TaskState`, `TaskId`, `ContextId`, `TaskView` |
| `message` | `Message`, `Part`, `PartContent`, `FileContent`, `MessageRole`, `MessageId` |
| `artifact` | `Artifact`, `ArtifactId` |
| `events` | `StreamResponse`, `TaskStatusUpdateEvent`, `TaskArtifactUpdateEvent` |
| `params` / `responses` | Request parameters and response types for all 11 A2A v1.0 methods (plus v1.1 preview) |
| `method` | Canonical `Method` enum and `Method::ALL` denominator verified against `a2a.proto` |
| `version` | Strictly parsed `ProtocolVersion` (`V1_0`, `V1_1`, and `v0.x` with `compat-v0`) |
| `error` | `A2aError`, `ErrorCode`, `ValidationError`, `A2aResult`, AIP-193 error info |
| `jsonrpc` | JSON-RPC 2.0 request/response envelopes |
| `security` / `auth_rejection` | `SecurityScheme`, `SecurityRequirement`, and binding-specific auth rejection helpers |
| `push` | `TaskPushNotificationConfig` and webhook authentication metadata |
| `extensions` | `AgentExtension` declaration helpers |
| `serde_helpers` | Thread-local `SerBuffer` and borrowed deserialization helpers |
| `cipher` / `signature_policy` | Shared `AeadCipher` trait (NIST SP 800-38D nonce limits) and `SignaturePolicy` |
| `signing` | RFC 8785 JWS and RFC 9964 `ML-DSA` Agent Card signing/verification (`signing` / `signing-ring`) |
| `proto` | Committed `prost` protobuf types and lossless conversions (`proto` feature) |
| `compat` | Legacy A2A `v0.3.0` / `v0.2.x` / `v0.1.0` compatibility wire types (`compat-v0` feature) |
| `trace_context` / `required` / `ai_catalog` | W3C `traceparent` helpers, required-field validation, and AI catalog descriptors |

## Features

| Feature | Default | Purpose |
|---|---|---|
| `crypto-aws-lc-rs` | No | `aws-lc-rs` cryptographic backend |
| `crypto-ring` | No | Opt-in `ring` fallback cryptographic backend (zero `aws-lc-rs` dependency) |
| `signing` | No | Agent Card JWS signing & verification (classical + RFC 9964 `ML-DSA`, RFC 8785 JCS) via `aws-lc-rs` |
| `signing-ring` | No | Classical Agent Card JWS signing & verification via `ring` (`crypto-ring`) |
| `proto` | No | Canonical `lf.a2a.v1` protobuf types (`prost`) and lossless JSON/domain conversions |
| `compat-v0` | No | Opt-in compatibility wire types for A2A `v0.3.0`, `v0.2.x`, and `v0.1.0` peers |

## License

Apache-2.0 — see [LICENSE](https://github.com/tomtom215/a2a-rust/blob/main/LICENSE).
