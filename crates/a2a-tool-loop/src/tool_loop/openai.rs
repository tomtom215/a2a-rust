// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! [`OpenAiChatModel`]: a [`ToolModel`] for the chat-completions API that
//! `OpenAI`, llama.cpp's llama-server, vLLM and Ollama all serve.
//!
//! It runs on the hyper client the bundled push sender uses, so it adds no
//! dependency: plaintext HTTP always, HTTPS with the `tls-rustls` feature.
//! `deny.toml` keeps reqwest out of this crate.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt as _, Full, LengthLimitError, Limited};
use serde_json::{Map, Value, json};
use zeroize::Zeroizing;

use super::model::{ChatMessage, ChatRequest, ModelError, ModelTurn, TextSink, ToolModel};
use super::openai_parse::parse_completion;
use a2a_protocol_server::_internal::PushHttpClient;
use a2a_protocol_server::_internal::causes::with_causes;

/// How long one turn may take, request and whole response, by default.
///
/// A small local model on a CPU can take a minute over a long conversation;
/// two is the bound past which the caller is better served by a failed task
/// than by waiting.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);

/// The most of a response body read when no cap is set. A chat completion
/// is kilobytes; the cap exists so an endpoint does not get to choose how
/// much memory a turn takes.
pub const DEFAULT_MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

/// The most of an error response's body kept in [`ModelError::Status`].
pub const ERROR_BODY_LIMIT: usize = 512;

/// The media type of a streamed completion.
const EVENT_STREAM: &str = "text/event-stream";

/// A [`ToolModel`] that sends each turn as `POST {base}/chat/completions`.
///
/// ```rust,no_run
/// use a2a_tool_loop::OpenAiChatModel;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// // llama.cpp's llama-server, with Qwen3's thinking turned off.
/// let mut extra = serde_json::Map::new();
/// extra.insert("chat_template_kwargs".into(), serde_json::json!({"enable_thinking": false}));
/// let model = OpenAiChatModel::new("http://127.0.0.1:8080/v1", "qwen3:1.7b")?
///     .with_extra_body(extra);
/// # Ok(()) }
/// ```
///
/// Tool-call arguments are read whether the server sends them as a JSON
/// string, as `OpenAI` does, or as an object, as some compatible servers do.
pub struct OpenAiChatModel {
    client: PushHttpClient,
    endpoint: hyper::Uri,
    model: String,
    api_key: Option<Zeroizing<String>>,
    timeout: Duration,
    dns_timeout: Duration,
    max_response_bytes: usize,
    extra: Map<String, Value>,
    /// Whether streamed turns send `Connection: close` (default: `false`).
    close_after_stream: bool,
    /// Whether private/loopback model endpoints are allowed (default: `false`).
    allow_private_urls: bool,
}

impl fmt::Debug for OpenAiChatModel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenAiChatModel")
            .field("endpoint", &self.endpoint)
            .field("model", &self.model)
            .field("api_key", &self.api_key.as_ref().map(|_| "[redacted]"))
            .field("timeout", &self.timeout)
            .field("max_response_bytes", &self.max_response_bytes)
            .field("close_after_stream", &self.close_after_stream)
            .field("allow_private_urls", &self.allow_private_urls)
            .finish_non_exhaustive()
    }
}

impl OpenAiChatModel {
    /// A client for `model` at `base_url`, the API's base including its
    /// version segment (`https://api.openai.com/v1`,
    /// `http://127.0.0.1:8080/v1`).
    ///
    /// # Errors
    ///
    /// [`ModelError::Config`] when `base_url` is not an `http://` or
    /// `https://` URL, or is `https://` in a build without `tls-rustls` —
    /// refused here rather than at the first turn.
    pub fn new(base_url: &str, model: impl Into<String>) -> Result<Self, ModelError> {
        let endpoint = format!("{}/chat/completions", base_url.trim_end_matches('/'));
        let endpoint: hyper::Uri = endpoint
            .parse()
            .map_err(|e| ModelError::Config(format!("'{base_url}' is not a URL: {e}")))?;
        match endpoint.scheme_str() {
            Some(s) if s.eq_ignore_ascii_case("http") => {}
            #[cfg(feature = "tls-rustls")]
            Some(s) if s.eq_ignore_ascii_case("https") => {}
            #[cfg(not(feature = "tls-rustls"))]
            Some(s) if s.eq_ignore_ascii_case("https") => {
                return Err(ModelError::Config(
                    "this build of OpenAiChatModel speaks HTTP only and cannot reach an \
                     https:// endpoint; enable the `tls-rustls` feature (on by default in \
                     a2a-protocol-sdk)"
                        .to_owned(),
                ));
            }
            _ => {
                return Err(ModelError::Config(format!(
                    "'{base_url}' is not an http:// or https:// URL"
                )));
            }
        }
        Ok(Self {
            client: a2a_protocol_server::_internal::build_push_http_client(),
            endpoint,
            model: model.into(),
            api_key: None,
            timeout: DEFAULT_TIMEOUT,
            dns_timeout: Duration::from_secs(5),
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
            close_after_stream: false,
            allow_private_urls: false,
            extra: Map::new(),
        })
    }

    /// Verifies the server against `tls_config` instead of Mozilla's roots:
    /// a private CA, or a client certificate for mutual TLS.
    #[cfg(feature = "tls-rustls")]
    #[must_use]
    // By value, as it has always been taken: a public signature changed to a
    // reference is a break.
    #[allow(clippy::needless_pass_by_value)]
    pub fn with_tls_config(mut self, tls_config: rustls::ClientConfig) -> Self {
        self.client = a2a_protocol_server::_internal::build_push_https_client(&tls_config);
        self
    }

    /// Sends `key` as `Authorization: Bearer {key}`. Local servers need
    /// none.
    #[must_use]
    pub fn with_api_key(mut self, key: impl Into<String>) -> Self {
        self.api_key = Some(Zeroizing::new(key.into()));
        self
    }

    /// Bounds each turn — connecting, sending and reading the whole
    /// response. Default [`DEFAULT_TIMEOUT`].
    #[must_use]
    pub const fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Caps the response body read, in bytes. Default
    /// [`DEFAULT_MAX_RESPONSE_BYTES`].
    #[must_use]
    pub const fn with_max_response_bytes(mut self, max: usize) -> Self {
        self.max_response_bytes = max;
        self
    }

    /// Reuses streamed connections (default). Call
    /// [`with_close_after_stream`](Self::with_close_after_stream) to opt into
    /// `Connection: close` for servers such as older `llama-server` builds.
    #[must_use]
    pub const fn with_stream_connection_reuse(mut self) -> Self {
        self.close_after_stream = false;
        self
    }

    /// Configures whether streamed turns send `Connection: close` (default: `false`).
    #[must_use]
    pub const fn with_close_after_stream(mut self, close: bool) -> Self {
        self.close_after_stream = close;
        self
    }

    /// Opts in to private/loopback model endpoints (default: SSRF-guarded via
    /// [`a2a_protocol_server::url_guard`] with DNS pinning).
    #[must_use]
    pub const fn allow_private_urls(mut self) -> Self {
        self.allow_private_urls = true;
        self
    }

    /// Adds `fields` to every request body: `temperature`,
    /// `chat_template_kwargs`, `tool_choice` and the like. The fields this
    /// client writes itself — `model`, `messages`, `stream`, `stream_options`,
    /// and `tools` when there are tools — win over an extra of the same name.
    #[must_use]
    pub fn with_extra_body(mut self, fields: Map<String, Value>) -> Self {
        self.extra.extend(fields);
        self
    }

    /// The request body for one turn.
    fn request_body(&self, request: ChatRequest<'_>) -> Value {
        let mut messages = Vec::with_capacity(request.messages.len() + 1);
        if !request.preamble.is_empty() {
            messages.push(json!({"role": "system", "content": request.preamble}));
        }
        messages.extend(request.messages.iter().map(wire_message));
        let mut body = self.extra.clone();
        body.insert("model".to_owned(), Value::from(self.model.as_str()));
        body.insert("messages".to_owned(), Value::Array(messages));
        if !request.tools.is_empty() {
            let tools = request
                .tools
                .iter()
                .map(|t| {
                    json!({
                        "type": "function",
                        "function": {
                            "name": t.name,
                            "description": t.description,
                            "parameters": t.parameters,
                        }
                    })
                })
                .collect();
            body.insert("tools".to_owned(), Value::Array(tools));
        }
        Value::Object(body)
    }

    /// Sends one turn, accepting `accept`; the response, refused unless it
    /// is a success.
    async fn send(
        &self,
        body: Bytes,
        accept: &'static str,
    ) -> Result<hyper::Response<hyper::body::Incoming>, ModelError> {
        let _pin = if self.allow_private_urls {
            None
        } else {
            let url = self.endpoint.to_string();
            let addrs = a2a_protocol_server::url_guard::resolve(
                &url,
                "model endpoint URL",
                self.dns_timeout,
            )
            .await
            .map_err(|e| ModelError::Config(e.message))?;
            match (addrs, self.endpoint.host()) {
                (Some(addrs), Some(host)) => Some(self.client.pin(host, addrs)),
                _ => None,
            }
        };
        let mut builder = hyper::Request::post(self.endpoint.clone())
            .header(hyper::header::CONTENT_TYPE, "application/json")
            .header(hyper::header::ACCEPT, accept);
        if accept == EVENT_STREAM && self.close_after_stream {
            // See `with_close_after_stream`: older llama-server builds close
            // the connection after a streamed answer, and a pooled one would
            // carry the next turn into the close.
            builder = builder.header(hyper::header::CONNECTION, "close");
        }
        if let Some(key) = &self.api_key {
            let bearer = Zeroizing::new(format!("Bearer {}", key.as_str()));
            let mut value =
                hyper::header::HeaderValue::from_str(bearer.as_str()).map_err(|_| {
                    ModelError::Config(
                        "the API key holds characters an HTTP header cannot carry".to_owned(),
                    )
                })?;
            value.set_sensitive(true);
            builder = builder.header(hyper::header::AUTHORIZATION, value);
        }
        let request = builder
            .body(Full::new(body))
            .map_err(|e| ModelError::Config(format!("the request could not be built: {e}")))?;
        let response = self
            .client
            .request(request)
            .await
            .map_err(|e| ModelError::Transport(with_causes(&e)))?;
        let status = response.status();
        if !status.is_success() {
            // Read before the body consumes the response.
            let retry_after =
                super::retry::parse_retry_after(response.headers(), std::time::SystemTime::now());
            let body = read_prefix(response.into_body(), ERROR_BODY_LIMIT).await;
            let body = truncated(&body, ERROR_BODY_LIMIT);
            if status == hyper::StatusCode::TOO_MANY_REQUESTS {
                return Err(ModelError::RateLimited { retry_after, body });
            }
            return Err(ModelError::Status {
                status: status.as_u16(),
                body,
            });
        }
        Ok(response)
    }

    /// Sends one turn and reads its answer, without the timeout.
    async fn exchange(&self, body: Bytes) -> Result<ModelTurn, ModelError> {
        let response = self.send(body, "application/json").await?;
        self.whole(response).await
    }

    /// Reads a whole (unstreamed) completion.
    async fn whole(
        &self,
        response: hyper::Response<hyper::body::Incoming>,
    ) -> Result<ModelTurn, ModelError> {
        let body = Limited::new(response.into_body(), self.max_response_bytes)
            .collect()
            .await
            .map_err(|e| {
                if e.downcast_ref::<LengthLimitError>().is_some() {
                    ModelError::ResponseTooLarge(self.max_response_bytes)
                } else {
                    ModelError::Transport(e.to_string())
                }
            })?
            .to_bytes();
        parse_completion(&body)
    }

    /// Sends one turn asking for a stream, and reads its events; a server
    /// that answers with the whole completion instead is read whole, its
    /// text handed to `sink` in one piece.
    async fn exchange_streaming(
        &self,
        body: Bytes,
        sink: &TextSink,
    ) -> Result<ModelTurn, ModelError> {
        let response = self.send(body, EVENT_STREAM).await?;
        let streamed = response
            .headers()
            .get(hyper::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(is_event_stream);
        if streamed {
            return super::openai_stream::read(response.into_body(), self.max_response_bytes, sink)
                .await;
        }
        let turn = self.whole(response).await?;
        sink.send(&turn.text).await;
        Ok(turn)
    }
}

impl ToolModel for OpenAiChatModel {
    fn model_name(&self) -> &str {
        &self.model
    }

    /// `openai`: the conventions name the API a client speaks, not the
    /// server behind it ("multiple systems … are accessible by `OpenAI`
    /// client libraries. In such cases, `gen_ai.provider.name` is set to
    /// `openai`").
    fn provider_name(&self) -> &'static str {
        "openai"
    }

    /// The endpoint's host, without an IPv6 address's brackets, and its
    /// port, or the scheme's when it names none.
    fn server(&self) -> Option<(&str, u16)> {
        let host = self.endpoint.host()?;
        let host = host
            .strip_prefix('[')
            .and_then(|h| h.strip_suffix(']'))
            .unwrap_or(host);
        let port = self.endpoint.port_u16().unwrap_or_else(|| {
            if self
                .endpoint
                .scheme_str()
                .is_some_and(|s| s.eq_ignore_ascii_case("https"))
            {
                443
            } else {
                80
            }
        });
        Some((host, port))
    }

    fn complete<'a>(
        &'a self,
        request: ChatRequest<'a>,
    ) -> Pin<Box<dyn Future<Output = Result<ModelTurn, ModelError>> + Send + 'a>> {
        let mut body = self.request_body(request);
        if let Value::Object(fields) = &mut body {
            fields.insert("stream".to_owned(), Value::Bool(false));
            fields.remove("stream_options");
        }
        let body = serde_json::to_vec(&body).map(Bytes::from);
        Box::pin(async move {
            let body = body.map_err(|e| ModelError::Config(format!("request encoding: {e}")))?;
            tokio::time::timeout(self.timeout, self.exchange(body))
                .await
                .unwrap_or(Err(ModelError::Timeout(self.timeout)))
        })
    }

    /// Asks for the turn as a stream (`"stream": true`, with its usage), and
    /// hands `text` each piece of the answer as it arrives. Streamed turns
    /// reuse pooled connections by default; call
    /// [`with_close_after_stream`](Self::with_close_after_stream) to send
    /// `Connection: close` for servers that drop the socket after streaming.
    fn complete_streaming<'a>(
        &'a self,
        request: ChatRequest<'a>,
        text: &'a TextSink,
    ) -> Pin<Box<dyn Future<Output = Result<ModelTurn, ModelError>> + Send + 'a>> {
        let mut body = self.request_body(request);
        if let Value::Object(fields) = &mut body {
            fields.insert("stream".to_owned(), Value::Bool(true));
            fields.insert("stream_options".to_owned(), json!({"include_usage": true}));
        }
        let body = serde_json::to_vec(&body).map(Bytes::from);
        Box::pin(async move {
            let body = body.map_err(|e| ModelError::Config(format!("request encoding: {e}")))?;
            tokio::time::timeout(self.timeout, self.exchange_streaming(body, text))
                .await
                .unwrap_or(Err(ModelError::Timeout(self.timeout)))
        })
    }
}

/// Returns `true` when `content_type`'s media-type essence is
/// `text/event-stream`, matched ASCII case-insensitively and ignoring optional
/// parameters such as `; charset=utf-8`.
fn is_event_stream(content_type: &str) -> bool {
    let essence = content_type.split(';').next().unwrap_or("").trim();
    essence.eq_ignore_ascii_case(EVENT_STREAM)
}

/// One conversation message on the wire.
fn wire_message(message: &ChatMessage) -> Value {
    match message {
        ChatMessage::System(text) => json!({"role": "system", "content": text}),
        ChatMessage::User(text) => json!({"role": "user", "content": text}),
        ChatMessage::Assistant { text, tool_calls } if tool_calls.is_empty() => {
            json!({"role": "assistant", "content": text})
        }
        ChatMessage::Assistant { text, tool_calls } => {
            let calls: Vec<Value> = tool_calls
                .iter()
                .map(|c| {
                    json!({
                        "id": c.id,
                        "type": "function",
                        "function": {"name": c.name, "arguments": c.arguments},
                    })
                })
                .collect();
            let content = if text.is_empty() {
                Value::Null
            } else {
                Value::from(text.as_str())
            };
            json!({"role": "assistant", "content": content, "tool_calls": calls})
        }
        ChatMessage::ToolResult {
            call_id, content, ..
        } => json!({"role": "tool", "tool_call_id": call_id, "content": content}),
    }
}

/// Reads up to `limit` bytes of `body` and drops the rest unread.
async fn read_prefix(mut body: hyper::body::Incoming, limit: usize) -> Vec<u8> {
    let cap = limit.saturating_add(4);
    let mut out = Vec::new();
    while out.len() < limit {
        match body.frame().await {
            Some(Ok(frame)) => {
                if let Ok(data) = frame.into_data() {
                    let take = data.len().min(cap.saturating_sub(out.len()));
                    out.extend_from_slice(&data[..take]);
                }
            }
            Some(Err(_)) | None => break,
        }
    }
    out
}

/// `bytes` as one printable line of text, at most `limit` bytes of it, cut on a
/// character boundary.
///
/// The text is the provider's, and it reaches the operator's log through
/// [`ModelError`]'s `Display`. A control character in it would be written
/// raw: a newline starts a log line the provider wrote, an escape sequence
/// reaches the operator's terminal. Each is written as the escape Rust gives
/// it (`\n`, `\u{1b}`), and the bound is on what is shown, so an escape is
/// kept whole or left out.
fn truncated(bytes: &[u8], limit: usize) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut shown = String::with_capacity(text.len().min(limit));
    for c in text.chars() {
        let before = shown.len();
        if c.is_control() {
            shown.extend(c.escape_default());
        } else {
            shown.push(c);
        }
        if shown.len() > limit {
            shown.truncate(before);
            break;
        }
    }
    shown
}

#[cfg(test)]
#[path = "openai_tests.rs"]
mod tests;
