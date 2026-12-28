// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A2A `v0.3.0` (`a2a.v1.A2AService`) gRPC client dispatch (`compat-v0` feature).

use std::collections::HashMap;

use a2a_protocol_types::compat::v03::proto as v03pb;
use tokio::sync::mpsc;
use tonic::client::GrpcService;

use super::a2a_v03::a2a_service_client::A2aServiceClient as A2aV03ServiceClient;
use super::{
    DEADLINE_GRACE, GrpcTransport, convert_error, invalid_response, parse_params, status_to_error,
    to_json,
};
use crate::error::{ClientError, ClientResult};
use crate::streaming::EventStream;

fn add_v03_metadata<M>(
    req: &mut tonic::Request<M>,
    extra_headers: &HashMap<String, String>,
) -> ClientResult<()> {
    let md = req.metadata_mut();
    for (k, v) in extra_headers {
        let key_str = if k.eq_ignore_ascii_case(a2a_protocol_types::A2A_EXTENSIONS_HEADER) {
            "x-a2a-extensions"
        } else {
            k.as_str()
        };
        let key = key_str
            .parse::<tonic::metadata::MetadataKey<_>>()
            .map_err(|e| {
                ClientError::Transport(format!("invalid gRPC metadata key {key_str:?}: {e}"))
            })?;
        let val = v
            .parse::<tonic::metadata::MetadataValue<_>>()
            .map_err(|_| {
                ClientError::Transport(format!("invalid gRPC metadata value for key {key_str:?}"))
            })?;
        md.insert(key, val);
    }
    Ok(())
}

impl<T> GrpcTransport<T> {
    fn v03_request<M>(
        &self,
        message: M,
        extra_headers: &HashMap<String, String>,
        with_deadline: bool,
    ) -> ClientResult<tonic::Request<M>> {
        let mut req = tonic::Request::new(message);
        if with_deadline {
            req.set_timeout(self.inner.config.timeout.saturating_add(DEADLINE_GRACE));
        }
        add_v03_metadata(&mut req, extra_headers)?;
        Ok(req)
    }
}

impl<T> GrpcTransport<T>
where
    T: GrpcService<tonic::body::Body> + Clone + Send + Sync + 'static,
    T::Error: Into<tonic::codegen::StdError>,
    T::Future: Send,
    T::ResponseBody: tonic::codegen::Body<Data = tonic::codegen::Bytes> + Send + 'static,
    <T::ResponseBody as tonic::codegen::Body>::Error: Into<tonic::codegen::StdError> + Send,
{
    fn v03_client(&self) -> A2aV03ServiceClient<T> {
        let svc = self.inner.service.clone();
        let mut client = match &self.inner.origin {
            Some(origin) => A2aV03ServiceClient::with_origin(svc, origin.clone()),
            None => A2aV03ServiceClient::new(svc),
        }
        .max_decoding_message_size(self.inner.config.max_message_size)
        .max_encoding_message_size(self.inner.config.max_message_size);
        if let Some(enc) = self.inner.config.send_compression {
            client = client.send_compressed(enc.to_tonic());
        }
        for &enc in &self.inner.config.accept_compression {
            client = client.accept_compressed(enc.to_tonic());
        }
        client
    }

    pub(super) async fn execute_v03_unary(
        &self,
        method: &str,
        params: serde_json::Value,
        extra_headers: &HashMap<String, String>,
    ) -> ClientResult<serde_json::Value> {
        let mut client = self.v03_client();
        let waits = crate::transport::waits_for_turn(method, &params);
        let budget = if waits {
            self.inner.config.send_timeout
        } else {
            self.inner.config.timeout
        };
        tokio::time::timeout(
            budget,
            self.dispatch_v03_unary(&mut client, method, params, extra_headers),
        )
        .await
        .map_err(|_| crate::transport::timed_out(waits, budget))?
    }

    #[allow(clippy::too_many_lines)]
    async fn dispatch_v03_unary(
        &self,
        client: &mut A2aV03ServiceClient<T>,
        method: &str,
        params: serde_json::Value,
        extra_headers: &HashMap<String, String>,
    ) -> ClientResult<serde_json::Value> {
        match method {
            "SendMessage" => {
                let waits = crate::transport::waits_for_turn(method, &params);
                let p: a2a_protocol_types::params::MessageSendParams = parse_params(params)?;
                let req = v03pb::SendMessageRequest::try_from(p).map_err(convert_error)?;
                let mut req = self.v03_request(req, extra_headers, true)?;
                if waits {
                    req.set_timeout(
                        self.inner
                            .config
                            .send_timeout
                            .saturating_add(DEADLINE_GRACE),
                    );
                }
                let resp = client
                    .send_message(req)
                    .await
                    .map_err(|s| status_to_error(&s))?;
                let domain: a2a_protocol_types::responses::SendMessageResponse = resp
                    .into_inner()
                    .try_into()
                    .map_err(|e| invalid_response(method, &e))?;
                to_json(&domain)
            }
            "GetTask" => {
                let p: a2a_protocol_types::params::TaskQueryParams = parse_params(params)?;
                let req = v03pb::GetTaskRequest::try_from(p).map_err(convert_error)?;
                let resp = client
                    .get_task(self.v03_request(req, extra_headers, true)?)
                    .await
                    .map_err(|s| status_to_error(&s))?;
                let domain: a2a_protocol_types::task::Task = resp
                    .into_inner()
                    .try_into()
                    .map_err(|e| invalid_response(method, &e))?;
                to_json(&domain)
            }
            "ListTasks" => Err(ClientError::Protocol(
                a2a_protocol_types::A2aError::unsupported_operation(
                    "ListTasks is not supported in A2A v0.3 gRPC (a2a.v1.A2AService)",
                ),
            )),
            "CancelTask" => {
                let p: a2a_protocol_types::params::CancelTaskParams = parse_params(params)?;
                let req = v03pb::CancelTaskRequest::from(p);
                let resp = client
                    .cancel_task(self.v03_request(req, extra_headers, true)?)
                    .await
                    .map_err(|s| status_to_error(&s))?;
                let domain: a2a_protocol_types::task::Task = resp
                    .into_inner()
                    .try_into()
                    .map_err(|e| invalid_response(method, &e))?;
                to_json(&domain)
            }
            "CreateTaskPushNotificationConfig" => {
                let p: a2a_protocol_types::push::TaskPushNotificationConfig = parse_params(params)?;
                let req = v03pb::CreateTaskPushNotificationConfigRequest::from(p);
                let resp = client
                    .create_task_push_notification_config(self.v03_request(
                        req,
                        extra_headers,
                        true,
                    )?)
                    .await
                    .map_err(|s| status_to_error(&s))?;
                let domain: a2a_protocol_types::push::TaskPushNotificationConfig = resp
                    .into_inner()
                    .try_into()
                    .map_err(|e| invalid_response(method, &e))?;
                to_json(&domain)
            }
            "GetTaskPushNotificationConfig" => {
                let p: a2a_protocol_types::params::GetPushConfigParams = parse_params(params)?;
                let req = v03pb::GetTaskPushNotificationConfigRequest::from(p);
                let resp = client
                    .get_task_push_notification_config(self.v03_request(
                        req,
                        extra_headers,
                        true,
                    )?)
                    .await
                    .map_err(|s| status_to_error(&s))?;
                let domain: a2a_protocol_types::push::TaskPushNotificationConfig = resp
                    .into_inner()
                    .try_into()
                    .map_err(|e| invalid_response(method, &e))?;
                to_json(&domain)
            }
            "ListTaskPushNotificationConfigs" => {
                let p: a2a_protocol_types::params::ListPushConfigsParams = parse_params(params)?;
                let req = v03pb::ListTaskPushNotificationConfigRequest::try_from(p)
                    .map_err(convert_error)?;
                let resp = client
                    .list_task_push_notification_config(self.v03_request(
                        req,
                        extra_headers,
                        true,
                    )?)
                    .await
                    .map_err(|s| status_to_error(&s))?;
                let domain: a2a_protocol_types::responses::ListPushConfigsResponse = resp
                    .into_inner()
                    .try_into()
                    .map_err(|e| invalid_response(method, &e))?;
                to_json(&domain)
            }
            "DeleteTaskPushNotificationConfig" => {
                let p: a2a_protocol_types::params::DeletePushConfigParams = parse_params(params)?;
                let req = v03pb::DeleteTaskPushNotificationConfigRequest::from(p);
                client
                    .delete_task_push_notification_config(self.v03_request(
                        req,
                        extra_headers,
                        true,
                    )?)
                    .await
                    .map_err(|s| status_to_error(&s))?;
                Ok(serde_json::json!({}))
            }
            "GetExtendedAgentCard" => {
                let resp = client
                    .get_agent_card(self.v03_request(
                        v03pb::GetAgentCardRequest {},
                        extra_headers,
                        true,
                    )?)
                    .await
                    .map_err(|s| status_to_error(&s))?;
                let domain: a2a_protocol_types::agent_card::AgentCard = resp
                    .into_inner()
                    .try_into()
                    .map_err(|e| invalid_response(method, &e))?;
                to_json(&domain)
            }
            other => Err(ClientError::Protocol(a2a_protocol_types::A2aError::new(
                a2a_protocol_types::ErrorCode::MethodNotFound,
                format!("unknown v0.3 gRPC method: {other}"),
            ))),
        }
    }

    pub(super) async fn execute_v03_streaming(
        &self,
        method: &str,
        params: serde_json::Value,
        extra_headers: &HashMap<String, String>,
    ) -> ClientResult<EventStream> {
        let mut client = self.v03_client();
        let stream = tokio::time::timeout(self.stream_open_bound(), async {
            match method {
                "SendStreamingMessage" => {
                    let p: a2a_protocol_types::params::MessageSendParams = parse_params(params)?;
                    let req = v03pb::SendMessageRequest::try_from(p).map_err(convert_error)?;
                    client
                        .send_streaming_message(self.v03_request(req, extra_headers, false)?)
                        .await
                        .map(tonic::Response::into_inner)
                        .map_err(|s| status_to_error(&s))
                }
                "SubscribeToTask" => {
                    let p: a2a_protocol_types::params::TaskIdParams = parse_params(params)?;
                    let req = v03pb::TaskSubscriptionRequest::from(p);
                    client
                        .task_subscription(self.v03_request(req, extra_headers, false)?)
                        .await
                        .map(tonic::Response::into_inner)
                        .map_err(|s| status_to_error(&s))
                }
                other => Err(ClientError::Protocol(a2a_protocol_types::A2aError::new(
                    a2a_protocol_types::ErrorCode::MethodNotFound,
                    format!("unknown v0.3 streaming gRPC method: {other}"),
                ))),
            }
        })
        .await
        .map_err(|_| ClientError::Timeout("gRPC stream connect timed out".into()))??;

        let cap = self.inner.config.stream_channel_capacity.max(1);
        let (tx, rx) = mpsc::channel(cap);

        let task_handle = tokio::spawn(async move {
            v03_stream_reader_task(stream, tx).await;
        });

        Ok(
            EventStream::from_typed(rx, Some(task_handle.abort_handle()), 200)
                .with_first_event_timeout(crate::config::DEFAULT_STREAM_FIRST_EVENT_TIMEOUT),
        )
    }
}

async fn v03_stream_reader_task(
    mut stream: tonic::Streaming<v03pb::StreamResponse>,
    tx: mpsc::Sender<ClientResult<a2a_protocol_types::events::StreamResponse>>,
) {
    loop {
        match stream.message().await {
            Ok(Some(msg)) => {
                let item = a2a_protocol_types::events::StreamResponse::try_from(msg)
                    .map_err(|e| invalid_response("v0.3 gRPC stream", &e));
                if tx.send(item).await.is_err() {
                    break;
                }
            }
            Ok(None) => break,
            Err(status) => {
                let _ = tx.send(Err(status_to_error(&status))).await;
                break;
            }
        }
    }
}
