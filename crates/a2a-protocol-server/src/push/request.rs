// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! One webhook delivery's request, minus the address it goes to, and how an
//! attempt's outcome is judged. Moved out of `sender.rs`, which is over the
//! 500-line limit, when the delivery id was added.

use std::time::Duration;

use a2a_protocol_types::error::{A2aError, A2aResult};
use a2a_protocol_types::events::StreamResponse;
use a2a_protocol_types::push::TaskPushNotificationConfig;
use bytes::Bytes;
use http_body_util::Full;

use super::sender::{authorization_header, validate_header_value};
use super::webhook::{
    DELIVERY_ID_HEADER, NOTIFICATION_TOKEN_HEADER, NOTIFICATION_TOKEN_HEADER_UNPREFIXED,
};
#[cfg(any(feature = "crypto-aws-lc-rs", feature = "crypto-ring"))]
use super::webhook::{
    WEBHOOK_ID_HEADER, WEBHOOK_SIGNATURE_HEADER, WEBHOOK_TIMESTAMP_HEADER, WebhookSigningConfig,
};

tokio::task_local! {
    /// The delivery id the request being prepared is to carry, set by
    /// [`with_delivery_id`] (the outbox's worker); absent, a new one.
    static DELIVERY_ID: String;

    /// Optional current `Task` snapshot used when formatting bare v0.3 `Task`
    /// webhook payloads (`compat-v0`).
    #[cfg(feature = "compat-v0")]
    static V03_TASK_SNAPSHOT: a2a_protocol_types::task::Task;
}

/// Runs `f` with `id` as the `A2A-Delivery-Id` of the deliveries it makes.
///
/// It is the outbox's row id, the same from every replica and across a
/// restart (ADR 0037). The bundled sender sends it; a custom sender reads it
/// with [`current_delivery_id`].
pub async fn with_delivery_id<F: std::future::Future>(id: String, f: F) -> F::Output {
    DELIVERY_ID.scope(id, f).await
}

/// Runs `f` with `task` available as the v0.3 `Task` snapshot for webhook
/// configs targeting protocol version `0.3`.
#[cfg(feature = "compat-v0")]
pub async fn with_v03_task_snapshot<F: std::future::Future>(
    task: a2a_protocol_types::task::Task,
    f: F,
) -> F::Output {
    V03_TASK_SNAPSHOT.scope(task, f).await
}

/// Returns the scoped v0.3 `Task` snapshot if one was set by
/// [`with_v03_task_snapshot`].
#[cfg(feature = "compat-v0")]
#[must_use]
pub fn current_v03_task_snapshot() -> Option<a2a_protocol_types::task::Task> {
    V03_TASK_SNAPSHOT.try_with(Clone::clone).ok()
}

/// The delivery id [`with_delivery_id`] set for the delivery being made, if
/// any: what a custom [`PushSender`](super::PushSender) sends as
/// `A2A-Delivery-Id` to keep the outbox's guarantee.
#[must_use]
pub fn current_delivery_id() -> Option<String> {
    DELIVERY_ID.try_with(Clone::clone).ok()
}

/// What every attempt of one delivery sends: the checked credentials, the
/// serialised event and the id that tells a receiver two attempts are one
/// delivery.
pub(super) struct Prepared {
    authorization: Option<String>,
    token: Option<String>,
    body: Bytes,
    content_type: &'static str,
    delivery_id: String,
}

impl Prepared {
    /// Checks the config's credentials and serialises `event`.
    ///
    /// # Errors
    ///
    /// A credential with CR/LF in it, an authentication scheme this sender
    /// cannot send, or an event that does not serialise.
    pub(super) fn new(
        config: &TaskPushNotificationConfig,
        event: &StreamResponse,
    ) -> A2aResult<Self> {
        // Header injection protection: validate credentials.
        if let Some(ref auth) = config.authentication {
            if let Some(ref credentials) = auth.credentials {
                validate_header_value(credentials, "authentication credentials")?;
            }
            validate_header_value(&auth.scheme, "authentication scheme")?;
        }
        if let Some(ref token) = config.token {
            validate_header_value(token, "notification token")?;
        }
        // Spec §13.2: agents MUST include the credentials
        // `config.authentication` specifies. One this sender cannot send
        // refuses the delivery; until 2026-10-23 it delivered without
        // any `Authorization` header.
        let authorization = authorization_header(config)?;

        let (body, content_type) = serialize_payload(config, event)?;

        Ok(Self {
            authorization,
            token: config.token.clone(),
            body,
            content_type,
            // One per delivery, the same on every attempt of it (audit D-05),
            // and on every attempt from every replica when the delivery is an
            // outbox row's (ADR 0037).
            delivery_id: DELIVERY_ID
                .try_with(Clone::clone)
                .unwrap_or_else(|_| uuid::Uuid::new_v4().to_string()),
        })
    }

    /// The id sent as `A2A-Delivery-Id`.
    #[cfg(test)]
    pub(super) fn delivery_id(&self) -> &str {
        &self.delivery_id
    }

    /// The request for one attempt: to `uri` when the caller has rewritten
    /// the address (with `host` as the `Host` header that goes with it), and
    /// to `url` as it stands otherwise.
    #[cfg_attr(
        any(feature = "crypto-aws-lc-rs", feature = "crypto-ring"),
        allow(dead_code)
    )]
    pub(super) fn request(
        &self,
        url: &str,
        uri: Option<hyper::Uri>,
        host: Option<&str>,
    ) -> A2aResult<hyper::Request<Full<Bytes>>> {
        #[cfg(any(feature = "crypto-aws-lc-rs", feature = "crypto-ring"))]
        {
            self.request_with_signing(url, uri, host, None)
        }
        #[cfg(not(any(feature = "crypto-aws-lc-rs", feature = "crypto-ring")))]
        {
            self.build_request(url, uri, host)
        }
    }

    /// Builds a request for one attempt, optionally stamping fresh Standard
    /// Webhooks `webhook-id`, `webhook-timestamp`, and `webhook-signature`
    /// headers using `signing`.
    #[cfg(any(feature = "crypto-aws-lc-rs", feature = "crypto-ring"))]
    pub(super) fn request_with_signing(
        &self,
        url: &str,
        uri: Option<hyper::Uri>,
        host: Option<&str>,
        signing: Option<&WebhookSigningConfig>,
    ) -> A2aResult<hyper::Request<Full<Bytes>>> {
        let mut req = self.build_request(url, uri, host)?;
        if let Some(cfg) = signing {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0i64, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
            let signature = cfg.sign_header(&self.delivery_id, now, &self.body);
            let headers = req.headers_mut();
            headers.insert(
                WEBHOOK_ID_HEADER,
                hyper::header::HeaderValue::from_str(&self.delivery_id)
                    .map_err(|e| A2aError::internal(format!("webhook-id header: {e}")))?,
            );
            headers.insert(
                WEBHOOK_TIMESTAMP_HEADER,
                hyper::header::HeaderValue::from_str(&now.to_string())
                    .map_err(|e| A2aError::internal(format!("webhook-timestamp header: {e}")))?,
            );
            headers.insert(
                WEBHOOK_SIGNATURE_HEADER,
                hyper::header::HeaderValue::from_str(&signature)
                    .map_err(|e| A2aError::internal(format!("webhook-signature header: {e}")))?,
            );
        }
        Ok(req)
    }

    fn build_request(
        &self,
        url: &str,
        uri: Option<hyper::Uri>,
        host: Option<&str>,
    ) -> A2aResult<hyper::Request<Full<Bytes>>> {
        // §4.3.3 fixes the webhook request's Content-Type as
        // `application/a2a+json`, and unlike §9's JSON-RPC binding —
        // which specifies `application/json` — this one is the A2A
        // media type. It read `application/json` until 2026-08-30,
        // from the same stale vendored specification that put six
        // §5.4 error mappings wrong.
        //
        // Named through the constant rather than spelled again: the
        // REST dispatcher already accepts this media type by the same
        // name, and a webhook receiver written against §4.3.3 matches
        // on it.
        let mut builder = hyper::Request::builder()
            .method(hyper::Method::POST)
            .header("content-type", self.content_type)
            .header(DELIVERY_ID_HEADER, self.delivery_id.as_str());

        if let Some(uri) = uri {
            builder = builder.uri(uri);
            if let Some(host) = host {
                builder = builder.header("host", host);
            }
        } else {
            builder = builder.uri(url);
        }

        if let Some(value) = self.authorization.as_deref() {
            builder = builder.header("authorization", value);
        }

        // Set the notification token header if present — under both
        // spellings, the same value in each.
        //
        // The specification names no token header: §4.3.3's request
        // example carries only `Authorization` and `Content-Type`. The
        // reference SDKs disagree. a2a-sdk (Python) 1.1.5 sends
        // `headers = {'X-A2A-Notification-Token': push_info.token}`
        // (`base_push_notification_sender.py`); a2a-go v2.5.0 sends
        // `http.CanonicalHeaderKey("A2A-Notification-Token")`
        // (`a2asrv/push/sender.go`). This comment used to say the X-
        // name is what "official-SDK webhook receivers look for",
        // which is true of Python and false of Go: a Go webhook read
        // no token from this sender. 0.8 had dropped the unprefixed
        // name as this SDK's own invention; it is a2a-go's, so it is
        // back. Sending both costs one header line, and a receiver
        // reading either finds the token (`webhook::notification_token`
        // reads both).
        if let Some(ref token) = self.token {
            builder = builder
                .header(NOTIFICATION_TOKEN_HEADER, token.as_str())
                .header(NOTIFICATION_TOKEN_HEADER_UNPREFIXED, token.as_str());
        }

        builder
            .body(Full::new(self.body.clone()))
            .map_err(|e| A2aError::internal(format!("push request build: {e}")))
    }
}

/// Formats an outbound webhook payload according to `config.protocol_version`.
///
/// - `0.3` (when `compat-v0` is enabled): bare v0.3 `Task` JSON with
///   `Content-Type: application/json`.
/// - `1.0` (or unset) and `1.1`: A2A `StreamResponse` JSON with
///   `Content-Type: application/a2a+json`.
fn serialize_payload(
    config: &TaskPushNotificationConfig,
    event: &StreamResponse,
) -> A2aResult<(Bytes, &'static str)> {
    #[cfg(feature = "compat-v0")]
    if config
        .protocol_version
        .as_deref()
        .and_then(a2a_protocol_types::ProtocolVersion::parse)
        .is_some_and(a2a_protocol_types::ProtocolVersion::is_v0)
    {
        let snapshot = current_v03_task_snapshot();
        let value = a2a_protocol_types::compat::v03::stream_response_to_v03_task_json(
            event,
            snapshot.as_ref(),
        );
        let bytes = serde_json::to_vec(&value)
            .map(Bytes::from)
            .map_err(|e| A2aError::internal(format!("v0.3 push serialization: {e}")))?;
        return Ok((bytes, "application/json"));
    }
    let _ = config;
    let body = serde_json::to_vec(event)
        .map(Bytes::from)
        .map_err(|e| A2aError::internal(format!("push serialization: {e}")))?;
    Ok((body, a2a_protocol_types::A2A_CONTENT_TYPE))
}

/// What one attempt came to.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Attempt {
    /// The webhook answered `2xx`.
    Delivered,
    /// The webhook answered in a way no retry will change: the message to
    /// report and the status it answered with.
    Rejected { why: String, status: u16 },
    /// The attempt failed in a way worth another: the message to report if
    /// none succeeds.
    Retry(String),
}

/// Judges an attempt's `result` (a response, a transport error, or the
/// request timeout), logging a failure against `target`.
pub(super) fn judge<B>(
    target: &str,
    attempt: usize,
    request_timeout: Duration,
    result: Result<Result<hyper::Response<B>, impl std::error::Error + 'static>, impl Sized>,
) -> Attempt {
    let _ = (target, attempt);
    match result {
        Ok(Ok(resp)) if resp.status().is_success() => {
            trace_debug!(target = %target, "push notification delivered");
            Attempt::Delivered
        }
        Ok(Ok(resp)) => {
            let status = resp.status();
            // A non-retryable client error (400/401/403/404/…) will
            // fail identically on every attempt — retrying it only
            // hammers the webhook and delays the failure signal.
            // Retry is reserved for transient statuses: 408
            // (request timeout), 429 (rate limited), and 5xx.
            let retryable = status.is_server_error()
                || status == hyper::StatusCode::REQUEST_TIMEOUT
                || status == hyper::StatusCode::TOO_MANY_REQUESTS;
            if !retryable {
                trace_warn!(target = %target, attempt, status = %status, "push delivery rejected; not retrying");
                return Attempt::Rejected {
                    why: format!("push notification got non-retryable HTTP {status}"),
                    status: status.as_u16(),
                };
            }
            trace_warn!(target = %target, attempt, status = %status, "push delivery failed");
            Attempt::Retry(format!("push notification got HTTP {status}"))
        }
        Ok(Err(e)) => {
            trace_warn!(target = %target, attempt, error = %e, "push delivery error");
            Attempt::Retry(format!(
                "push notification failed: {}",
                crate::causes::with_causes(&e)
            ))
        }
        Err(_) => {
            trace_warn!(target = %target, attempt, "push delivery timed out");
            Attempt::Retry(format!(
                "push notification timed out after {}s",
                request_timeout.as_secs()
            ))
        }
    }
}

#[cfg(test)]
mod tests;
