<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# CORS

A browser refuses a cross-origin call unless the server answers with CORS
headers. This page shows how to turn them on for the HTTP dispatchers.

`JsonRpcDispatcher`, `RestDispatcher`, and `CombinedDispatcher` all support CORS
for browser-based clients via `with_cors(CorsConfig)`. It is off until
configured: without `with_cors`, no response carries CORS headers — an
`OPTIONS` preflight included — so a browser refuses the cross-origin call.
(`RestRouter` does not take `CorsConfig`; compose a `tower` layer such as
`tower_http::cors::CorsLayer` onto the `axum::Router` returned by
`into_router()` instead.)

```rust
# fn card() -> a2a_protocol_types::agent_card::AgentCard {
#     use a2a_protocol_types::agent_card::{AgentCapabilities, AgentCard, AgentInterface, AgentSkill};
#     AgentCard::new("my-agent", "1.0.0", AgentInterface::jsonrpc("http://localhost:3000"))
#         .with_description("An example agent")
#         .with_skill(AgentSkill::new("echo", "Echo", "Echoes text").with_tags(["echo"]))
#         .with_capabilities(AgentCapabilities::none().with_streaming(true))
# }
# use a2a_protocol_sdk::prelude::*;
# struct MyAgent;
# agent_executor!(MyAgent, |_ctx, _queue| async { Ok(()) });
# fn main() -> Result<(), Box<dyn std::error::Error>> {
# let handler = std::sync::Arc::new(RequestHandlerBuilder::new(MyAgent).with_agent_card(card()).build()?);
use a2a_protocol_sdk::server::CorsConfig;

// Answers OPTIONS preflights, and adds the CORS headers to every response.
let dispatcher = JsonRpcDispatcher::new(handler)
    .with_cors(CorsConfig::new("https://my-app.example.com"));
# Ok(())
# }
```

## Defaults and setters

`CorsConfig::new(origin)` pins `Access-Control-Allow-Origin` to `origin`;
`CorsConfig::permissive()` sets `*` for local development or public APIs. Both
populate the remaining headers with A2A-ready defaults:

| Field | Setter | Default |
|---|---|---|
| `allow_origin` | `with_allow_origin` | Argument to `new` (or `*` for `permissive()`) |
| `allow_methods` | `with_allow_methods` | `GET, POST, PUT, DELETE, OPTIONS` |
| `allow_headers` | `with_allow_headers` | `content-type, authorization, a2a-version, a2a-extensions, last-event-id, x-a2a-notification-token` |
| `max_age_secs` | `with_max_age_secs` | `86400` (24 hours) |

> **Note on `with_allow_headers`:** `with_allow_headers` **replaces** the
> default list rather than appending to it. Keep `content-type` and
> `a2a-version` (plus `authorization`, `a2a-extensions`, and `last-event-id`
> when used) in your custom list, or browser preflights will fail.
