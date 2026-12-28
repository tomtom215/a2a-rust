// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A2A `v0.3.0` (`a2a.v1.A2AService`) gRPC service implementation
//! (`compat-v0` feature).

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Instant;

use a2a_protocol_types::ProtocolVersion;
use a2a_protocol_types::compat::v03::proto as v03pb;
use a2a_protocol_types::error::A2aError;
use a2a_protocol_types::proto::convert::ConvertError;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Request, Response, Status};

use super::GrpcConfig;
use super::a2a_v03::a2a_service_server::A2aService as A2aV03Service;
use super::admit::bad_request;
use super::helpers::{code_name, extract_metadata, server_error_to_status};
use crate::error::ServerError;
use crate::handler::{RequestHandler, SendMessageResult};
use crate::rpc_span::{RpcSystem, StreamOutcome, record_refused};

/// Server-streaming response type for `a2a.v1.A2AService`.
type V03Stream = Pin<
    Box<dyn tokio_stream::Stream<Item = Result<v03pb::StreamResponse, Status>> + Send + 'static>,
>;

#[allow(clippy::needless_pass_by_value)]
fn bad_response(err: ConvertError) -> Status {
    Status::internal(format!(
        "v0.3 response not representable in protobuf: {err}"
    ))
}

#[derive(Debug)]
enum V03Failure {
    Handler(ServerError),
    Response(Status),
}

impl crate::rpc_span::WireStatus for V03Failure {
    fn wire_status(&self, system: RpcSystem) -> std::borrow::Cow<'static, str> {
        match self {
            Self::Handler(e) => e.wire_status(system),
            Self::Response(_) => std::borrow::Cow::Borrowed("INTERNAL"),
        }
    }
}

impl From<ServerError> for V03Failure {
    fn from(e: ServerError) -> Self {
        Self::Handler(e)
    }
}

impl From<V03Failure> for Status {
    fn from(failure: V03Failure) -> Self {
        match failure {
            V03Failure::Handler(e) => server_error_to_status(&e),
            V03Failure::Response(status) => status,
        }
    }
}

fn to_v03_proto<T, P>(value: T) -> Result<P, V03Failure>
where
    P: TryFrom<T, Error = ConvertError>,
{
    P::try_from(value).map_err(|e| V03Failure::Response(bad_response(e)))
}

fn send_result_to_v03_stream(
    resp: a2a_protocol_types::responses::SendMessageResponse,
) -> Result<v03pb::StreamResponse, ConvertError> {
    let payload = match resp {
        a2a_protocol_types::responses::SendMessageResponse::Task(t) => {
            v03pb::stream_response::Payload::Task(t.try_into()?)
        }
        a2a_protocol_types::responses::SendMessageResponse::Message(m) => {
            v03pb::stream_response::Payload::Msg(m.try_into()?)
        }
        other => {
            return Err(ConvertError::new(
                "sendMessageResponse.payload",
                format!("unsupported response variant: {other:?}"),
            ));
        }
    };
    Ok(v03pb::StreamResponse {
        payload: Some(payload),
    })
}

fn reader_to_v03_stream(
    mut reader: crate::streaming::InMemoryQueueReader,
    capacity: usize,
) -> V03Stream {
    use crate::streaming::EventQueueReader;
    let (tx, rx) = mpsc::channel(capacity.max(1));
    let subscriber = crate::streaming::subscribers::Subscriber::new(reader.protocol_version(), tx);
    tokio::spawn(crate::rpc_span::spanning_stream(async move {
        loop {
            let next = tokio::select! {
                biased;
                () = subscriber.tx.closed() => break StreamOutcome::Abandoned,
                next = reader.read() => next,
            };
            let (status, failed) = match next {
                Some(Ok(event)) => {
                    if !subscriber.accepts(&event.event) {
                        continue;
                    }
                    match v03pb::StreamResponse::try_from(event.event) {
                        Ok(item) => {
                            if subscriber.tx.send(Ok(item)).await.is_err() {
                                break StreamOutcome::Abandoned;
                            }
                            continue;
                        }
                        Err(e) => (bad_response(e), None),
                    }
                }
                Some(Err(e)) => (
                    server_error_to_status(&ServerError::Protocol(e.clone())),
                    Some(e),
                ),
                None => break StreamOutcome::Completed,
            };
            let failed = failed.unwrap_or_else(|| A2aError::internal(status.message()));
            let _ = subscriber.tx.send(Err(status)).await;
            break StreamOutcome::Failed(failed);
        }
    }));
    Box::pin(ReceiverStream::new(rx))
}

/// Tonic service implementation for the A2A `v0.3.0` gRPC binding
/// (`a2a.v1.A2AService`).
pub struct A2aV03ServiceImpl {
    pub(super) handler: Arc<RequestHandler>,
    pub(super) config: GrpcConfig,
}

impl A2aV03ServiceImpl {
    #[allow(clippy::result_large_err)]
    fn extract_v03_headers<T>(request: &Request<T>) -> Result<HashMap<String, String>, Status> {
        crate::dispatch::check_forwarded_headers(request.metadata().as_ref())
            .map_err(|e| server_error_to_status(&ServerError::Protocol(e)))?;
        let mut headers = extract_metadata(request.metadata());
        // If `a2a-version` is present on the v0.3 service, verify it names 0.3.
        if let Some(raw) = headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(crate::dispatch::A2A_VERSION_METADATA_KEY))
            .map(|(_, v)| v.trim().to_owned())
            .filter(|v| !v.is_empty())
            && ProtocolVersion::parse(&raw) != Some(ProtocolVersion::V0_3)
        {
            return Err(server_error_to_status(&ServerError::Protocol(
                A2aError::version_not_supported(format!(
                    "a2a.v1.A2AService serves A2A version 0.3; got {raw}"
                )),
            )));
        }
        crate::dispatch::record_protocol_version(&mut headers, ProtocolVersion::V0_3);
        crate::dispatch::normalize_v0_extension_headers(&mut headers, ProtocolVersion::V0_3);
        crate::dispatch::record_peer_addr(&mut headers, request.remote_addr());
        #[cfg(feature = "grpc-tls")]
        let certificate = request.peer_certs();
        #[cfg(feature = "grpc-tls")]
        let leaf = certificate
            .as_ref()
            .and_then(|chain| chain.first())
            .map(AsRef::as_ref);
        #[cfg(not(feature = "grpc-tls"))]
        let leaf = None;
        crate::dispatch::record_peer_certificate(&mut headers, leaf);
        Ok(headers)
    }

    #[allow(clippy::result_large_err)]
    async fn admit<T, P>(
        &self,
        method: &str,
        request: Request<T>,
        decode: impl FnOnce(T) -> Result<P, ConvertError>,
    ) -> Result<(HashMap<String, String>, P), Status> {
        let started = Instant::now();
        let admitted = match Self::extract_v03_headers(&request) {
            Err(status) => Err(status),
            Ok(headers) => match decode(request.into_inner()) {
                Ok(params) => Ok((headers, params)),
                Err(unreadable) => {
                    let error = ServerError::InvalidField {
                        field: unreadable.field.to_owned(),
                        message: unreadable.to_string(),
                    };
                    let status = match self
                        .handler
                        .admit_unreadable(method, Some(&headers), error)
                        .await
                    {
                        Ok(_) => bad_request(unreadable),
                        Err(refused) => server_error_to_status(&refused),
                    };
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

    fn attach_response_metadata(
        &self,
        headers: &HashMap<String, String>,
        meta: &mut tonic::metadata::MetadataMap,
    ) {
        if let Some(hval) = self
            .handler
            .activated_extensions_header_value(headers.get("a2a-extensions").map(String::as_str))
            && let Ok(val) = tonic::metadata::MetadataValue::try_from(hval)
        {
            meta.insert(
                tonic::metadata::MetadataKey::from_static("x-a2a-extensions"),
                val,
            );
        }
    }

    fn finish_response<P>(&self, headers: &HashMap<String, String>, payload: P) -> Response<P> {
        let mut resp = Response::new(payload);
        self.attach_response_metadata(headers, resp.metadata_mut());
        resp
    }

    fn finish_status(&self, headers: &HashMap<String, String>, mut status: Status) -> Status {
        self.attach_response_metadata(headers, status.metadata_mut());
        status
    }

    fn rpc_span(
        &self,
        method: &str,
        headers: &HashMap<String, String>,
    ) -> crate::rpc_span::ServerSpan {
        crate::rpc_span::ServerSpan::open(&*self.handler, RpcSystem::Grpc, method, Some(headers))
    }

    async fn unary<F, T, P>(
        &self,
        method: &str,
        headers: &HashMap<String, String>,
        call: F,
    ) -> Result<Response<P>, Status>
    where
        F: std::future::Future<Output = Result<T, V03Failure>>,
        P: TryFrom<T, Error = ConvertError>,
    {
        self.rpc_span(method, headers)
            .run(async { to_v03_proto(call.await?) })
            .await
            .map(|payload| self.finish_response(headers, payload))
            .map_err(|err| self.finish_status(headers, Status::from(err)))
    }
}

#[tonic::async_trait]
impl A2aV03Service for A2aV03ServiceImpl {
    async fn send_message(
        &self,
        request: Request<v03pb::SendMessageRequest>,
    ) -> Result<Response<v03pb::SendMessageResponse>, Status> {
        let (headers, params): (_, a2a_protocol_types::params::MessageSendParams) = self
            .admit("SendMessage", request, TryInto::try_into)
            .await?;
        let call = async {
            match self
                .handler
                .on_send_message(params, false, Some(&headers))
                .await?
            {
                SendMessageResult::Response(resp) => Ok(resp),
                SendMessageResult::Stream(_) => Err(V03Failure::Response(Status::internal(
                    "unexpected stream response for unary call",
                ))),
            }
        };
        self.unary("SendMessage", &headers, call).await
    }

    type SendStreamingMessageStream = V03Stream;

    async fn send_streaming_message(
        &self,
        request: Request<v03pb::SendMessageRequest>,
    ) -> Result<Response<Self::SendStreamingMessageStream>, Status> {
        let (headers, params): (_, a2a_protocol_types::params::MessageSendParams) = self
            .admit("SendStreamingMessage", request, TryInto::try_into)
            .await?;
        let capacity = self.config.stream_channel_capacity;
        let call = async {
            match self
                .handler
                .on_send_message(params, true, Some(&headers))
                .await?
            {
                SendMessageResult::Stream(reader) => Ok(Err(reader)),
                SendMessageResult::Response(resp) => send_result_to_v03_stream(resp)
                    .map(Ok)
                    .map_err(|e| V03Failure::Response(bad_response(e))),
            }
        };
        let then = |out: Result<_, V03Failure>| match out {
            Ok(Err(reader)) => {
                Ok(self.finish_response(&headers, reader_to_v03_stream(reader, capacity)))
            }
            Ok(Ok(payload)) => {
                let stream = Box::pin(tokio_stream::once(Ok(payload)));
                Ok(self.finish_response(&headers, stream as V03Stream))
            }
            Err(err) => Err(self.finish_status(&headers, Status::from(err))),
        };
        self.rpc_span("SendStreamingMessage", &headers)
            .run_with(call, then)
            .await
    }

    async fn get_task(
        &self,
        request: Request<v03pb::GetTaskRequest>,
    ) -> Result<Response<v03pb::Task>, Status> {
        let (headers, params): (_, a2a_protocol_types::params::TaskQueryParams) =
            self.admit("GetTask", request, TryInto::try_into).await?;
        let call = async { Ok(self.handler.on_get_task(params, Some(&headers)).await?) };
        self.unary("GetTask", &headers, call).await
    }

    async fn cancel_task(
        &self,
        request: Request<v03pb::CancelTaskRequest>,
    ) -> Result<Response<v03pb::Task>, Status> {
        let (headers, params): (_, a2a_protocol_types::params::CancelTaskParams) =
            self.admit("CancelTask", request, TryInto::try_into).await?;
        let call = async { Ok(self.handler.on_cancel_task(params, Some(&headers)).await?) };
        self.unary("CancelTask", &headers, call).await
    }

    type TaskSubscriptionStream = V03Stream;

    async fn task_subscription(
        &self,
        request: Request<v03pb::TaskSubscriptionRequest>,
    ) -> Result<Response<Self::TaskSubscriptionStream>, Status> {
        let (headers, params): (_, a2a_protocol_types::params::TaskIdParams) = self
            .admit("SubscribeToTask", request, TryInto::try_into)
            .await?;
        let capacity = self.config.stream_channel_capacity;
        self.rpc_span("SubscribeToTask", &headers)
            .run_with(
                self.handler.on_subscribe_to_task(params, Some(&headers)),
                |out| {
                    out.map(|reader| {
                        self.finish_response(&headers, reader_to_v03_stream(reader, capacity))
                    })
                    .map_err(|e| self.finish_status(&headers, server_error_to_status(&e)))
                },
            )
            .await
    }

    async fn create_task_push_notification_config(
        &self,
        request: Request<v03pb::CreateTaskPushNotificationConfigRequest>,
    ) -> Result<Response<v03pb::TaskPushNotificationConfig>, Status> {
        let (headers, cfg): (_, a2a_protocol_types::push::TaskPushNotificationConfig) = self
            .admit(
                "CreateTaskPushNotificationConfig",
                request,
                TryInto::try_into,
            )
            .await?;
        match self
            .rpc_span("CreateTaskPushNotificationConfig", &headers)
            .run(self.handler.on_create_push_config(cfg, Some(&headers)))
            .await
        {
            Ok(saved) => Ok(self.finish_response(&headers, saved.into())),
            Err(e) => Err(self.finish_status(&headers, server_error_to_status(&e))),
        }
    }

    async fn get_task_push_notification_config(
        &self,
        request: Request<v03pb::GetTaskPushNotificationConfigRequest>,
    ) -> Result<Response<v03pb::TaskPushNotificationConfig>, Status> {
        let (headers, params): (_, a2a_protocol_types::params::GetPushConfigParams) = self
            .admit("GetTaskPushNotificationConfig", request, TryInto::try_into)
            .await?;
        let call = async {
            match self
                .handler
                .on_get_push_config(params.clone(), Some(&headers))
                .await
            {
                Ok(cfg) => Ok(cfg),
                Err(err)
                    if err.to_a2a_error().code
                        == a2a_protocol_types::error::ErrorCode::TaskNotFound
                        && params.id == "default" =>
                {
                    let configs = self
                        .handler
                        .on_list_push_configs(
                            &params.task_id,
                            params.tenant.as_deref(),
                            Some(&headers),
                        )
                        .await?;
                    configs.into_iter().next().ok_or(err)
                }
                Err(e) => Err(e),
            }
        };
        match self
            .rpc_span("GetTaskPushNotificationConfig", &headers)
            .run(call)
            .await
        {
            Ok(cfg) => Ok(self.finish_response(&headers, cfg.into())),
            Err(e) => Err(self.finish_status(&headers, server_error_to_status(&e))),
        }
    }

    async fn list_task_push_notification_config(
        &self,
        request: Request<v03pb::ListTaskPushNotificationConfigRequest>,
    ) -> Result<Response<v03pb::ListTaskPushNotificationConfigResponse>, Status> {
        let (headers, params): (_, a2a_protocol_types::params::ListPushConfigsParams) = self
            .admit(
                "ListTaskPushNotificationConfigs",
                request,
                TryInto::try_into,
            )
            .await?;
        match self
            .rpc_span("ListTaskPushNotificationConfigs", &headers)
            .run(
                self.handler
                    .on_list_push_configs_page(&params, Some(&headers)),
            )
            .await
        {
            Ok(page) => Ok(self.finish_response(&headers, page.into())),
            Err(e) => Err(self.finish_status(&headers, server_error_to_status(&e))),
        }
    }

    async fn get_agent_card(
        &self,
        request: Request<v03pb::GetAgentCardRequest>,
    ) -> Result<Response<v03pb::AgentCard>, Status> {
        let (headers, ()) = self
            .admit("GetExtendedAgentCard", request, |_| Ok(()))
            .await?;
        let call = async {
            Ok(self
                .handler
                .on_get_extended_agent_card_for_tenant(None, Some(&headers))
                .await?)
        };
        self.unary("GetExtendedAgentCard", &headers, call).await
    }

    async fn delete_task_push_notification_config(
        &self,
        request: Request<v03pb::DeleteTaskPushNotificationConfigRequest>,
    ) -> Result<Response<()>, Status> {
        let (headers, params): (_, a2a_protocol_types::params::DeletePushConfigParams) = self
            .admit(
                "DeleteTaskPushNotificationConfig",
                request,
                TryInto::try_into,
            )
            .await?;
        match self
            .rpc_span("DeleteTaskPushNotificationConfig", &headers)
            .run(self.handler.on_delete_push_config(params, Some(&headers)))
            .await
        {
            Ok(()) => Ok(self.finish_response(&headers, ())),
            Err(e) => Err(self.finish_status(&headers, server_error_to_status(&e))),
        }
    }
}
