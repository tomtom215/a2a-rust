// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! What every gRPC method does before its call runs: read the metadata —
//! refusing an unsupported `A2A-Version` — and convert the request. A request
//! refused here never reaches the handler or the call's span, so it is
//! recorded in `rpc.server.call.duration` here, with the status it was
//! answered with, as the JSON-RPC binding records the requests it refuses
//! before routing.
//!
//! Requests that fail protobuf-to-domain conversion are admitted through the
//! interceptor chain before returning `INVALID_ARGUMENT`
//! (`RequestHandler::admit_unreadable`), ensuring unauthenticated callers
//! receive `UNAUTHENTICATED` rather than field-validation errors. The
//! `A2A-Version` check (SPEC §3.6.2) and wire-level protobuf decoding still
//! run first.

use std::collections::HashMap;
use std::time::Instant;

use a2a_protocol_types::proto::convert::ConvertError;
use tonic::{Request, Status};

use super::helpers::{code_name, request_headers, server_error_to_status};
use super::native::A2aServiceImpl;
use crate::error::ServerError;
use crate::rpc_span::{RpcSystem, record_refused};

impl A2aServiceImpl {
    /// The call's headers and its request as `decode` converts it, or the
    /// status it is refused with — recorded as a call of `method`.
    #[allow(clippy::result_large_err)]
    pub(super) async fn admit<T, P>(
        &self,
        method: &str,
        request: Request<T>,
        decode: impl FnOnce(T) -> Result<P, ConvertError>,
    ) -> Result<(HashMap<String, String>, P), Status> {
        let started = Instant::now();
        // `lf.a2a.v1.A2AService` exclusively speaks A2A >= 1.0 (`a2a.v1.A2AService`
        // handles v0.3). Never admit `0.x` or headerless v0.3 calls on the v1.0
        // gRPC service even when `GrpcConfig::with_v0_compat()` is enabled.
        let v1_supported: Vec<a2a_protocol_types::ProtocolVersion> = self
            .config
            .supported_versions
            .iter()
            .copied()
            .filter(|v| !v.is_v0())
            .collect();
        let headers_result = if v1_supported.is_empty() {
            Err(server_error_to_status(&ServerError::Protocol(
                a2a_protocol_types::error::A2aError::version_not_supported(
                    "lf.a2a.v1.A2AService is disabled; this server only accepts A2A 0.3 on a2a.v1.A2AService",
                ),
            )))
        } else {
            request_headers(&request, self.config.require_version_header, &v1_supported)
        };
        let admitted = match headers_result {
            Err(status) => Err(self.stamp_load_status(status)),
            Ok(headers) => match decode(request.into_inner()) {
                Ok(params) => Ok((headers, params)),
                Err(unreadable) => {
                    let status = self.refuse_unreadable(method, &headers, unreadable).await;
                    Err(self.finish_status(&headers, status))
                }
            },
        };
        if let Err(status) = &admitted {
            record_refused(
                &*self.handler,
                RpcSystem::Grpc,
                method,
                started,
                code_name(status.code()),
            );
        }
        admitted
    }

    /// The status a `method` call that did not convert is refused with: the
    /// interceptor chain's refusal when it does not admit the caller, and
    /// [`bad_request`] when it does.
    pub(super) async fn refuse_unreadable(
        &self,
        method: &str,
        headers: &HashMap<String, String>,
        unreadable: ConvertError,
    ) -> Status {
        let error = ServerError::InvalidField {
            field: unreadable.field.to_owned(),
            message: unreadable.to_string(),
        };
        match self
            .handler
            .admit_unreadable(method, Some(headers), error)
            .await
        {
            Ok(_) => bad_request(unreadable),
            Err(refused) => server_error_to_status(&refused),
        }
    }
}

/// Converts a request whose conversion can fail, answered [`bad_request`]
/// once the caller is admitted if it does.
pub(super) fn convert<T, P>(request: T) -> Result<P, ConvertError>
where
    T: TryInto<P, Error = ConvertError>,
{
    request.try_into()
}

/// Maps a request-side conversion failure to `INVALID_ARGUMENT`, with
/// `google.rpc.ErrorInfo` (`INVALID_PARAMS`, `a2a-protocol.org`) and a
/// `google.rpc.BadRequest` naming the field (spec §10.6 / §9.5: well-known
/// detail types for validation errors), matching the HTTP+JSON binding.
#[allow(clippy::needless_pass_by_value)]
pub(super) fn bad_request(err: ConvertError) -> Status {
    use tonic_types::StatusExt as _;
    let mut details = tonic_types::ErrorDetails::new();
    details.set_error_info(
        "INVALID_PARAMS",
        a2a_protocol_types::error::A2A_ERROR_DOMAIN,
        HashMap::new(),
    );
    details.add_bad_request_violation(err.field, err.reason.clone());
    Status::with_error_details(tonic::Code::InvalidArgument, err.to_string(), details)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use a2a_protocol_types::proto as apb;
    use tonic::Request;

    use super::super::native::A2aServiceImpl;
    use super::super::pb::a2a_service_server::A2aService as _;
    use crate::{Metrics, RpcCall};

    #[test]
    fn bad_request_maps_to_invalid_argument() {
        use tonic_types::StatusExt as _;
        let status = super::bad_request(a2a_protocol_types::proto::convert::ConvertError::new(
            "message.role",
            "unknown Role number 9",
        ));
        assert_eq!(status.code(), tonic::Code::InvalidArgument);
        assert!(status.message().contains("message.role"));
        let info = status
            .get_details_error_info()
            .expect("a google.rpc.ErrorInfo detail");
        assert_eq!(info.reason, "INVALID_PARAMS");
        assert_eq!(info.domain, a2a_protocol_types::error::A2A_ERROR_DOMAIN);
        let violations = status
            .get_error_details()
            .bad_request()
            .cloned()
            .expect("a BadRequest detail")
            .field_violations;
        assert_eq!(violations.len(), 1);
        assert_eq!(violations[0].field, "message.role");
        assert_eq!(violations[0].description, "unknown Role number 9");
    }

    /// `(method, status_code, error_type)` of each recorded call.
    type Seen = Arc<Mutex<Vec<(Option<String>, Option<String>, Option<String>)>>>;

    struct Recording(Seen);

    impl Metrics for Recording {
        fn on_rpc_call(&self, call: &RpcCall<'_>) {
            assert_eq!(call.system, "grpc");
            self.0.lock().unwrap().push((
                call.method.map(str::to_owned),
                call.status_code.map(str::to_owned),
                call.error_type.map(str::to_owned),
            ));
        }
    }

    fn service(seen: &Seen) -> A2aServiceImpl {
        struct Idle;
        crate::agent_executor!(Idle, |_ctx, _queue| async { Ok(()) });
        A2aServiceImpl::new(
            Arc::new(
                crate::RequestHandlerBuilder::new(Idle)
                    .without_agent_card()
                    .with_metrics(Recording(Arc::clone(seen)))
                    .build()
                    .unwrap(),
            ),
            super::super::GrpcConfig::default(),
        )
    }

    fn get_task(version: Option<&'static str>, id: &str) -> Request<apb::GetTaskRequest> {
        let mut request = Request::new(apb::GetTaskRequest {
            id: id.to_owned(),
            ..Default::default()
        });
        if let Some(version) = version {
            request
                .metadata_mut()
                .insert("a2a-version", version.parse().unwrap());
        }
        request
    }

    /// A call refused for its `A2A-Version` — absent, or one this server
    /// does not speak — is recorded once each, under its method, with the
    /// status it was answered; one the handler ran is recorded by its span,
    /// once, as before.
    #[tokio::test]
    async fn a_version_refusal_is_one_duration_point() {
        let seen = Seen::default();
        let service = service(&seen);
        for version in [None, Some("2.0")] {
            let refused = service
                .get_task(get_task(version, "t"))
                .await
                .expect_err("refused");
            assert_eq!(refused.code(), tonic::Code::FailedPrecondition);
        }
        let _ = service
            .get_task(get_task(Some("1.0"), "t"))
            .await
            .expect_err("no such task");
        let get_task = || Some("lf.a2a.v1.A2AService/GetTask".to_owned());
        // `FAILED_PRECONDITION` is no server failure under the gRPC
        // conventions, so it carries no `error.type` (`RpcSystem::is_server_error`).
        let refused = (get_task(), Some("FAILED_PRECONDITION".to_owned()), None);
        assert_eq!(
            *seen.lock().unwrap(),
            [
                refused.clone(),
                refused,
                (get_task(), Some("NOT_FOUND".to_owned()), None)
            ]
        );
    }

    /// A request that does not convert is refused `INVALID_ARGUMENT` before
    /// the handler runs, and recorded as such.
    #[tokio::test]
    async fn a_request_that_does_not_convert_is_one_duration_point() {
        let seen = Seen::default();
        let service = service(&seen);
        let refused = service
            .send_message({
                let mut request = Request::new(apb::SendMessageRequest::default());
                request
                    .metadata_mut()
                    .insert("a2a-version", "1.0".parse().unwrap());
                request
            })
            .await
            .expect_err("no message");
        assert_eq!(refused.code(), tonic::Code::InvalidArgument);
        assert_eq!(
            *seen.lock().unwrap(),
            [(
                Some("lf.a2a.v1.A2AService/SendMessage".to_owned()),
                Some("INVALID_ARGUMENT".to_owned()),
                None
            )]
        );
    }
}
