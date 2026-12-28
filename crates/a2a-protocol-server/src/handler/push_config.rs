// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Push notification config CRUD methods.

use std::collections::HashMap;
use std::time::Instant;

use a2a_protocol_types::params::{DeletePushConfigParams, GetPushConfigParams};
use a2a_protocol_types::push::TaskPushNotificationConfig;
use a2a_protocol_types::task::TaskId;

use crate::error::{ServerError, ServerResult};

use super::RequestHandler;
use super::helpers::build_call_context;
use super::locks::KeyKind;

/// Unsets a push config's proto3 strings that hold their default, `""`:
/// `id`, so the store mints one (a config stored under `""` could never be
/// got or deleted, and the next such create replaced it), and `token`, so no
/// empty token header is sent. `tenant` already reads `""` as none, and an
/// empty `taskId` is refused as missing.
pub(super) fn unset_proto3_defaults(config: &mut TaskPushNotificationConfig) {
    super::helpers::unset_if_empty(&mut config.id);
    super::helpers::unset_if_empty(&mut config.token);
    super::helpers::unset_if_empty(&mut config.protocol_version);
}

/// `InvalidParams` when a field the proto marks REQUIRED is empty. On gRPC
/// an absent string arrives as `""`, and JSON can send `""` outright; both
/// used to reach the store, where an empty id on delete or list matched
/// nothing and answered success; a control character is refused (§14).
fn require_field(name: &str, value: &str) -> ServerResult<()> {
    if value.is_empty() {
        return Err(ServerError::InvalidField {
            field: name.to_owned(),
            message: format!("{name} is required"),
        });
    }
    super::ids::refuse_control_chars(value, name)
}

impl RequestHandler {
    /// `TaskNotFound` unless `task_id` names a task this request can reach.
    async fn require_task(&self, task_id: &str) -> ServerResult<()> {
        let id = TaskId::new(task_id);
        match self.task_store.get(&id).await? {
            Some(_) => Ok(()),
            None => Err(ServerError::TaskNotFound(id)),
        }
    }

    /// Validates a push notification config and writes it to the store.
    ///
    /// Shared by `CreateTaskPushNotificationConfig` and by the inline
    /// `SendMessageConfiguration.task_push_notification_config` path, so a
    /// config registered as part of `SendMessage` gets exactly the same
    /// capability check, task-existence check, SSRF screening and quota
    /// enforcement as a standalone create. Splitting the two would let the
    /// inline path drift into an unguarded back door.
    ///
    /// The caller owns tenant resolution, interceptors and metrics — the
    /// inline path runs inside `SendMessage`'s and must not fire a second set.
    ///
    /// # Errors
    ///
    /// Returns [`ServerError::PushNotSupported`] when the agent card does not
    /// advertise push notifications or no sender is configured,
    /// [`ServerError::TaskNotFound`] when the target task does not exist, and
    /// [`ServerError::InvalidParams`] / [`ServerError::Overloaded`] when the
    /// URL is rejected or a quota is exhausted.
    pub(super) async fn validate_and_store_push_config(
        &self,
        mut config: TaskPushNotificationConfig,
        version: a2a_protocol_types::ProtocolVersion,
    ) -> ServerResult<TaskPushNotificationConfig> {
        // TaskPushNotificationConfig.protocol_version defaults to the
        // creating request's version. Keep the implicit 1.0 default absent
        // so 1.0 responses still conform to the original schema.
        if config.protocol_version.is_none() && version != a2a_protocol_types::ProtocolVersion::V1_0
        {
            config.protocol_version = Some(version.as_str().to_owned());
        }
        // SPEC §3.3.4: reject when the configured agent card does not
        // advertise `capabilities.pushNotifications == true`.
        self.ensure_push_supported()?;
        let Some(ref sender) = self.push_sender else {
            return Err(ServerError::PushNotSupported);
        };
        super::ids::refuse_control_chars_in_push_config(&config)?;
        if let Some(ref pv) = config.protocol_version {
            let supported = match a2a_protocol_types::ProtocolVersion::parse(pv) {
                Some(
                    a2a_protocol_types::ProtocolVersion::V1_0
                    | a2a_protocol_types::ProtocolVersion::V1_1,
                ) => true,
                #[cfg(feature = "compat-v0")]
                Some(a2a_protocol_types::ProtocolVersion::V0_3) => true,
                _ => false,
            };
            if !supported {
                return Err(ServerError::InvalidField {
                    field: "protocolVersion".into(),
                    message: format!("unsupported or invalid push protocolVersion '{pv}'"),
                });
            }
        }
        // a2a.proto marks `url` REQUIRED (spec §5.7). A JSON request without
        // the key is refused when it is read; an empty one, which is how an
        // absent string arrives over gRPC, reached the task lookup first and
        // answered `TaskNotFound` for an unknown task, so the same missing
        // field answered differently by encoding.
        if config.url.is_empty() {
            return Err(ServerError::InvalidField {
                field: "url".into(),
                message: "url is required: the webhook to deliver to".into(),
            });
        }

        // SPEC §3.1.7: the target task MUST exist. Storing a config for a
        // task that was never created leaves an unroutable, orphaned config.
        let target_task = TaskId::new(config.task_id.clone().unwrap_or_default());
        if self.task_store.get(&target_task).await?.is_none() {
            return Err(ServerError::TaskNotFound(target_task));
        }

        refuse_an_unservable_config(sender.as_ref(), &config)?;

        // Enforce the per-task config cap here so it holds for EVERY store
        // backend (the SQL stores do not self-enforce). Creating a new
        // config for a task already at the cap is rejected; updating an
        // existing config (matching id) is always allowed.
        let task_key = target_task.0.as_str();
        let _cap_guard = self.keyed_lock(KeyKind::PushConfig, task_key)?.lock().await;

        let existing = self.push_config_store.list(task_key).await?;
        let is_update = config
            .id
            .as_deref()
            .is_some_and(|id| existing.iter().any(|c| c.id.as_deref() == Some(id)));
        if !is_update && existing.len() >= self.limits.max_push_configs_per_task {
            return Err(ServerError::InvalidParams(format!(
                "task {task_key} already has the maximum of {} push notification configs",
                self.limits.max_push_configs_per_task
            )));
        }

        // Global (per-tenant, for tenant stores) ceiling so configs spread
        // across many distinct task ids cannot grow a SQL-backed store
        // without bound. Only enforced when the backend reports a count.
        //
        // This one is still approximate under concurrency, and deliberately
        // so. The lock above is keyed per task, so creates for *different*
        // tasks reach this check together: MEASURED 2026-08-19, a cap of 5
        // against 32 concurrent creates for 32 distinct tasks admitted 10, 5
        // and 5 across three runs. A bounded overshoot does not defeat what
        // this ceiling is for — it exists so unboundedly many task ids cannot
        // grow the store without limit, and it still does that.
        //
        // Making it exact means one server-wide lock around every push-config
        // create, which is a throughput decision for the deployment rather
        // than a bug fix. Recorded as backlog B20.
        if !is_update
            && let Some(total) = self.push_config_store.count().await?
            && total >= self.limits.max_total_push_configs
        {
            self.metrics
                .on_refusal(crate::metrics::control::refusal::PUSH_CONFIG_CAP);
            return Err(ServerError::Overloaded(format!(
                "server is at the maximum of {} push notification configs; \
                         delete unused configs before creating more",
                self.limits.max_total_push_configs
            )));
        }

        let stored = self.push_config_store.set(config).await?;
        if is_update {
            return Ok(stored);
        }

        // The lock above is this process's. Another replica sharing the store
        // can have read the same count under the cap and stored its own config
        // meanwhile, and nothing re-checks a config once stored, so the
        // overshoot would be permanent (audit E-F14). Count again now that this
        // one is in, and take it back out if the task is over the cap.
        //
        // Every create that is over the cap on this recount withdraws its own
        // config, so the creates that stay are ones that saw at most the cap
        // with their own included: the last of them to store found every other
        // survivor already present, so the survivors cannot exceed the cap. When
        // several replicas create at once, more than the excess can withdraw
        // (all of them, if each recounts before any withdraws); the caller gets
        // the same "maximum" refusal and may retry. A refusal leaves nothing
        // stored.
        let total = self.push_config_store.list(task_key).await?.len();
        if total > self.limits.max_push_configs_per_task {
            if let Some(id) = stored.id.as_deref() {
                self.push_config_store.delete(task_key, id).await?;
            }
            return Err(ServerError::InvalidParams(format!(
                "task {task_key} already has the maximum of {} push notification configs",
                self.limits.max_push_configs_per_task
            )));
        }
        Ok(stored)
    }

    /// Handles `CreateTaskPushNotificationConfig`.
    ///
    /// # Errors
    ///
    /// Returns [`ServerError::PushNotSupported`] if the agent card does not
    /// advertise push notifications or no push sender is configured.
    #[allow(clippy::too_many_lines)]
    pub async fn on_create_push_config(
        &self,
        mut config: TaskPushNotificationConfig,
        headers: Option<&HashMap<String, String>>,
    ) -> ServerResult<TaskPushNotificationConfig> {
        let start = Instant::now();
        unset_proto3_defaults(&mut config);
        #[cfg(feature = "tracing")]
        if let Some(task_id) = config.task_id.as_deref() {
            crate::rpc_span::record_task(task_id, None);
        }
        self.metrics.on_request("CreateTaskPushNotificationConfig");

        let mut call_ctx = build_call_context(
            "CreateTaskPushNotificationConfig",
            headers,
            self.inbound_trace_policy,
        );
        if let Some(task_id) = config.task_id.as_deref() {
            call_ctx = call_ctx.with_task_id(task_id);
        }
        let mut call = self.interceptors.begin(&call_ctx);
        let result: ServerResult<_> = match self
            .admit_auth_and_resolve(&mut call, &call_ctx, config.tenant.as_deref())
            .await
        {
            Ok(tenant) => {
                crate::store::tenant::TenantContext::scope_request(tenant, async {
                    let result = async {
                        self.admit_post_tenant(&mut call, &call_ctx).await?;
                        // SPEC §3.3.4: reject clients that do not declare support for
                        // extensions the agent card marks required.
                        self.ensure_required_extensions(&call_ctx)?;
                        // taskId is optional on the wire (a config nested in
                        // SendMessageConfiguration omits it), but a standalone
                        // create has no task to infer it from, so it is refused,
                        // after admission: until 2026-10-20 before it, to callers
                        // with no credential too.
                        if config.task_id.as_deref().unwrap_or("").is_empty() {
                            return Err(ServerError::InvalidField {
                                field: "taskId".into(),
                                message: "taskId is required for CreateTaskPushNotificationConfig"
                                    .into(),
                            });
                        }
                        self.validate_and_store_push_config(config, call_ctx.protocol_version())
                            .await
                    }
                    .await;
                    call.finish(result).await
                })
                .await
            }
            Err(err) => call.finish(Err(err)).await,
        }
        .map_err(ServerError::not_retry_safe);

        let elapsed = start.elapsed();
        match &result {
            Ok(_) => {
                self.metrics.on_response("CreateTaskPushNotificationConfig");
                self.metrics
                    .on_latency("CreateTaskPushNotificationConfig", elapsed);
            }
            Err(e) => {
                self.metrics
                    .on_error("CreateTaskPushNotificationConfig", e.metric_label());
                self.metrics
                    .on_latency("CreateTaskPushNotificationConfig", elapsed);
            }
        }
        result
    }

    /// Handles `GetTaskPushNotificationConfig`.
    ///
    /// # Errors
    ///
    /// Returns [`ServerError::PushNotSupported`] if the agent card does not
    /// advertise push notifications or no push sender is configured, or
    /// [`ServerError::TaskNotFound`] if the requested configuration does not
    /// exist (spec §3.1.8).
    pub async fn on_get_push_config(
        &self,
        params: GetPushConfigParams,
        headers: Option<&HashMap<String, String>>,
    ) -> ServerResult<TaskPushNotificationConfig> {
        let start = Instant::now();
        #[cfg(feature = "tracing")]
        crate::rpc_span::record_task(&params.task_id, None);
        self.metrics.on_request("GetTaskPushNotificationConfig");

        let call_ctx = build_call_context(
            "GetTaskPushNotificationConfig",
            headers,
            self.inbound_trace_policy,
        )
        .with_task_id(params.task_id.clone());
        let mut call = self.interceptors.begin(&call_ctx);
        let result: ServerResult<_> = match self
            .admit_auth_and_resolve(&mut call, &call_ctx, params.tenant.as_deref())
            .await
        {
            Ok(tenant) => {
                crate::store::tenant::TenantContext::scope_request(tenant, async {
                    let result = async {
                        self.admit_post_tenant(&mut call, &call_ctx).await?;
                        // SPEC §3.3.4: reject clients that do not declare support for
                        // extensions the agent card marks required.
                        self.ensure_required_extensions(&call_ctx)?;
                        // SPEC §3.3.4: reject when the agent card does not advertise
                        // push support. After authentication, as for Create: an
                        // unauthenticated caller is refused for its credential, not
                        // told what the agent supports (spec §3.3.2).
                        self.ensure_push_supported()?;

                        require_field("taskId", &params.task_id)?;
                        require_field("id", &params.id)?;
                        // SPEC §3.1.8: a missing push notification configuration MUST be
                        // reported as TaskNotFoundError, not InvalidParams.
                        let config = self
                            .push_config_store
                            .get(&params.task_id, &params.id)
                            .await?
                            .ok_or_else(|| {
                                ServerError::TaskNotFound(TaskId::new(&params.task_id))
                            })?;

                        Ok(config)
                    }
                    .await;
                    call.finish(result).await
                })
                .await
            }
            Err(err) => call.finish(Err(err)).await,
        };

        let elapsed = start.elapsed();
        match &result {
            Ok(_) => {
                self.metrics.on_response("GetTaskPushNotificationConfig");
                self.metrics
                    .on_latency("GetTaskPushNotificationConfig", elapsed);
            }
            Err(e) => {
                self.metrics
                    .on_error("GetTaskPushNotificationConfig", e.metric_label());
                self.metrics
                    .on_latency("GetTaskPushNotificationConfig", elapsed);
            }
        }
        result
    }

    /// Handles `ListTaskPushNotificationConfigs`.
    ///
    /// # Errors
    ///
    /// Returns [`ServerError::PushNotSupported`] if the agent card does not
    /// advertise push notifications or no push sender is configured,
    /// [`ServerError::TaskNotFound`] if the task does not exist (spec
    /// §3.1.9), or another [`ServerError`] if the store query fails.
    pub async fn on_list_push_configs(
        &self,
        task_id: &str,
        tenant: Option<&str>,
        headers: Option<&HashMap<String, String>>,
    ) -> ServerResult<Vec<TaskPushNotificationConfig>> {
        let start = Instant::now();
        #[cfg(feature = "tracing")]
        crate::rpc_span::record_task(task_id, None);
        self.metrics.on_request("ListTaskPushNotificationConfigs");

        let call_ctx = build_call_context(
            "ListTaskPushNotificationConfigs",
            headers,
            self.inbound_trace_policy,
        )
        .with_task_id(task_id);
        let mut call = self.interceptors.begin(&call_ctx);
        let result: ServerResult<_> = match self
            .admit_auth_and_resolve(&mut call, &call_ctx, tenant)
            .await
        {
            Ok(tenant_owned) => {
                crate::store::tenant::TenantContext::scope_request(tenant_owned, async {
                    let result = async {
                        self.admit_post_tenant(&mut call, &call_ctx).await?;
                        // SPEC §3.3.4: reject clients that do not declare support for
                        // extensions the agent card marks required.
                        self.ensure_required_extensions(&call_ctx)?;
                        // SPEC §3.3.4: reject when the agent card does not advertise
                        // push support. After authentication, as for Create: an
                        // unauthenticated caller is refused for its credential, not
                        // told what the agent supports (spec §3.3.2).
                        self.ensure_push_supported()?;
                        // SPEC §3.1.9: TaskNotFoundError when "the task ID does not
                        // exist or is not accessible". An unknown task answered an
                        // empty list until 2026-10-10, which a peer cannot tell
                        // from a known task with no webhooks.
                        require_field("taskId", task_id)?;
                        self.require_task(task_id).await?;
                        let configs = self.push_config_store.list(task_id).await?;
                        Ok(configs)
                    }
                    .await;
                    call.finish(result).await
                })
                .await
            }
            Err(err) => call.finish(Err(err)).await,
        };

        let elapsed = start.elapsed();
        match &result {
            Ok(_) => {
                self.metrics.on_response("ListTaskPushNotificationConfigs");
                self.metrics
                    .on_latency("ListTaskPushNotificationConfigs", elapsed);
            }
            Err(e) => {
                self.metrics
                    .on_error("ListTaskPushNotificationConfigs", e.metric_label());
                self.metrics
                    .on_latency("ListTaskPushNotificationConfigs", elapsed);
            }
        }
        result
    }

    /// Handles `DeleteTaskPushNotificationConfig`.
    ///
    /// # Errors
    ///
    /// Returns [`ServerError::PushNotSupported`] if the agent card does not
    /// advertise push notifications or no push sender is configured,
    /// [`ServerError::TaskNotFound`] if the task does not exist (spec
    /// §3.1.10), or another [`ServerError`] if the delete operation fails.
    pub async fn on_delete_push_config(
        &self,
        params: DeletePushConfigParams,
        headers: Option<&HashMap<String, String>>,
    ) -> ServerResult<()> {
        let start = Instant::now();
        #[cfg(feature = "tracing")]
        crate::rpc_span::record_task(&params.task_id, None);
        self.metrics.on_request("DeleteTaskPushNotificationConfig");

        let call_ctx = build_call_context(
            "DeleteTaskPushNotificationConfig",
            headers,
            self.inbound_trace_policy,
        )
        .with_task_id(params.task_id.clone());
        let mut call = self.interceptors.begin(&call_ctx);
        let result: ServerResult<_> = match self
            .admit_auth_and_resolve(&mut call, &call_ctx, params.tenant.as_deref())
            .await
        {
            Ok(tenant) => {
                crate::store::tenant::TenantContext::scope_request(tenant, async {
                    let result = async {
                        self.admit_post_tenant(&mut call, &call_ctx).await?;
                        // SPEC §3.3.4: reject clients that do not declare support for
                        // extensions the agent card marks required.
                        self.ensure_required_extensions(&call_ctx)?;
                        // SPEC §3.3.4: reject when the agent card does not advertise
                        // push support. After authentication, as for Create: an
                        // unauthenticated caller is refused for its credential, not
                        // told what the agent supports (spec §3.3.2).
                        self.ensure_push_supported()?;
                        // SPEC §3.1.10: TaskNotFoundError when the task does not
                        // exist; deleting a config that is already gone still
                        // succeeds, since the operation MUST be idempotent.
                        require_field("taskId", &params.task_id)?;
                        require_field("id", &params.id)?;
                        self.require_task(&params.task_id).await?;
                        self.push_config_store
                            .delete(&params.task_id, &params.id)
                            .await?;
                        Ok(())
                    }
                    .await;
                    call.finish(result).await
                })
                .await
            }
            Err(err) => call.finish(Err(err)).await,
        };

        let elapsed = start.elapsed();
        match &result {
            Ok(()) => {
                self.metrics.on_response("DeleteTaskPushNotificationConfig");
                self.metrics
                    .on_latency("DeleteTaskPushNotificationConfig", elapsed);
            }
            Err(e) => {
                self.metrics
                    .on_error("DeleteTaskPushNotificationConfig", e.metric_label());
                self.metrics
                    .on_latency("DeleteTaskPushNotificationConfig", elapsed);
            }
        }
        result
    }
}

/// Spec §13.4: credentials SHOULD travel only over encrypted connections.
/// Without `https_only` a config sending its token or credentials to an
/// `http://` webhook is kept and delivered as asked, so the operator is
/// told, once per config, naming the origin only.
fn warn_if_plaintext_credentials(config: &TaskPushNotificationConfig) {
    if !crate::push::sender::is_https_url(&config.url)
        && (config.authentication.is_some()
            || config.token.as_deref().is_some_and(|t| !t.is_empty()))
    {
        trace_warn!(
            webhook = %crate::push::webhook::origin_for_log(&config.url),
            "push config sends its token or credentials to a plaintext http:// webhook; \
             spec §13.4 says credentials SHOULD travel only over encrypted connections \
             (HttpPushSender::https_only refuses such configs)"
        );
    }
}

/// Refuses, at creation, a push config `sender` could not deliver: a URL the
/// SSRF check, the HTTPS requirement or the host allowlist would refuse, a
/// config the proto does not allow, or credentials the sender cannot write.
fn refuse_an_unservable_config(
    sender: &dyn crate::push::PushSender,
    config: &TaskPushNotificationConfig,
) -> ServerResult<()> {
    // FIX(#3): Validate webhook URL at config creation time to prevent
    // SSRF attacks. Previously validation only happened at delivery time,
    // leaving a window where malicious URLs could be stored.
    // Respect the push sender's allow_private_urls setting for testing.
    //
    // This is deliberately the synchronous host check (scheme, IP
    // literals, credentials, ports) — it fails fast on obviously bad
    // URLs without adding a DNS lookup to a CRUD call. The security
    // boundary is delivery: `validate_webhook_url_with_dns` re-checks
    // there with resolution + IP pinning, so a hostname that resolves
    // privately is stored but never delivered to.
    if !sender.allows_private_urls() {
        crate::push::sender::validate_webhook_url(&config.url)?;
    }
    // §13.2: webhook URLs SHOULD use HTTPS; a sender set to deliver
    // only over it refuses any other scheme here, with a reason, rather
    // than storing a config every delivery of which would fail.
    if sender.requires_https() && !crate::push::sender::is_https_url(&config.url) {
        return Err(ServerError::InvalidField {
            field: "url".into(),
            message: "push notification URL must be https://: this server's push sender \
                      delivers only to https webhooks"
                .into(),
        });
    }
    warn_if_plaintext_credentials(config);
    if !sender.allows_webhook_url(&config.url) {
        return Err(ServerError::InvalidField {
            field: "url".into(),
            message: "push notification URL's host is not in the server's webhook allowlist".into(),
        });
    }
    // The proto marks `url` REQUIRED. The host check above runs only
    // when private URLs are refused, so with them allowed an empty or
    // scheme-less URL was stored, and listed back, until 2026-10-10.
    config
        .validate()
        .map_err(|err| ServerError::InvalidParams(err.to_string()))?;
    // §4.3.3 / §13.2: deliveries MUST carry the credentials the config
    // specifies. The sender can write only `Bearer` and `Basic` (a2a-go
    // v2.5.0 the same); any other scheme used to be stored and then
    // delivered without credentials, with only a log line to say so.
    if let Some(auth) = &config.authentication
        && !auth.scheme.eq_ignore_ascii_case("bearer")
        && !auth.scheme.eq_ignore_ascii_case("basic")
    {
        return Err(ServerError::InvalidField {
            field: "authentication.scheme".into(),
            message: format!(
                "push notification authentication scheme {:?} is not supported; \
                 this server can send Bearer or Basic",
                auth.scheme
            ),
        });
    }
    refuse_unsendable_credentials(config)
}

/// Refuses credentials a delivery could not send: none, or none but
/// whitespace, under an `authentication` block, and a token or credentials a
/// header cannot carry.
fn refuse_unsendable_credentials(config: &TaskPushNotificationConfig) -> ServerResult<()> {
    // §4.3.3: a delivery MUST carry the credentials its config specifies,
    // so an authentication block with none could only ever be delivered
    // without them; it was stored, and every delivery then went out with no
    // `Authorization`, or with an empty `Bearer ` (release audit, 2026-10-18).
    if config.authentication.as_ref().is_some_and(|auth| {
        auth.credentials
            .as_deref()
            .is_none_or(|c| c.trim().is_empty())
    }) {
        return Err(ServerError::InvalidField {
            field: "authentication.credentials".into(),
            message: "push notification authentication names a scheme but carries no \
                      credentials; give the credentials, or leave authentication out"
                .into(),
        });
    }
    // The token and the credentials travel as header values. One a header
    // cannot carry (CR, LF or another control character) was stored, and
    // listed back, then refused at every delivery until 2026-10-13.
    let credentials = config
        .authentication
        .as_ref()
        .and_then(|auth| auth.credentials.as_deref());
    for (field, path, value) in [
        ("token", "token", config.token.as_deref()),
        ("credentials", "authentication.credentials", credentials),
    ] {
        if value.is_some_and(|v| hyper::header::HeaderValue::from_str(v).is_err()) {
            return Err(ServerError::InvalidField {
                field: path.to_owned(),
                message: format!(
                    "push notification {field} holds a character a header cannot carry \
                     (a control character such as CR or LF)"
                ),
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_executor;
    use crate::builder::RequestHandlerBuilder;

    struct DummyExecutor;
    agent_executor!(DummyExecutor, |_ctx, _queue| async { Ok(()) });

    fn make_handler() -> RequestHandler {
        RequestHandlerBuilder::new(DummyExecutor)
            .without_agent_card()
            .build()
            .unwrap()
    }

    /// A handler with a sender wired, so push-config calls get past the
    /// §3.3.4 gate to the behaviour a test is about.
    fn make_push_handler() -> RequestHandler {
        RequestHandlerBuilder::new(DummyExecutor)
            .without_agent_card()
            .with_push_sender(NoopSender)
            .build()
            .unwrap()
    }

    fn make_push_config(task_id: &str) -> TaskPushNotificationConfig {
        TaskPushNotificationConfig::new(
            task_id.to_owned(),
            "https://example.com/webhook".to_owned(),
        )
        .with_id("cfg-1".to_owned())
    }

    /// Saves a minimal task so push-config creates (which require the target
    /// task to exist, spec §3.1.7) can succeed.
    async fn save_task(handler: &RequestHandler, id: &str) {
        use a2a_protocol_types::task::{ContextId, Task, TaskId, TaskState, TaskStatus};
        let task = Task::new(
            TaskId::new(id),
            ContextId::new("ctx"),
            TaskStatus::new(TaskState::Submitted),
        );
        handler.task_store.save(&task).await.unwrap();
    }

    // ── Fixtures for the concurrency test below ──────────────────────────────

    /// A push sender that accepts everything; the test is about the cap, not
    /// delivery.
    #[derive(Debug)]
    struct CapTestSender;

    impl crate::push::PushSender for CapTestSender {
        fn send<'a>(
            &'a self,
            _url: &'a str,
            _event: &'a a2a_protocol_types::events::StreamResponse,
            _config: &'a TaskPushNotificationConfig,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = a2a_protocol_types::error::A2aResult<()>>
                    + Send
                    + 'a,
            >,
        > {
            Box::pin(async { Ok(()) })
        }
    }

    /// The in-memory store with a deliberate stall inside `list`, so the
    /// read → decide → write window is wide enough to lose reliably.
    ///
    /// Without it the race is real but rare: the first version of the test
    /// below used the plain store and, with the fix removed, still passed on
    /// two runs out of three, because the window on a `HashMap` is a few
    /// microseconds wide. 20ms makes it certain rather than lucky.
    #[derive(Debug, Default)]
    struct SlowListStore(crate::push::InMemoryPushConfigStore);

    type StoreFuture<'a, T> = std::pin::Pin<
        Box<dyn std::future::Future<Output = a2a_protocol_types::error::A2aResult<T>> + Send + 'a>,
    >;

    impl crate::push::PushConfigStore for SlowListStore {
        fn set(
            &self,
            config: TaskPushNotificationConfig,
        ) -> StoreFuture<'_, TaskPushNotificationConfig> {
            self.0.set(config)
        }
        fn get<'a>(
            &'a self,
            task_id: &'a str,
            id: &'a str,
        ) -> StoreFuture<'a, Option<TaskPushNotificationConfig>> {
            self.0.get(task_id, id)
        }
        fn list<'a>(
            &'a self,
            task_id: &'a str,
        ) -> StoreFuture<'a, Vec<TaskPushNotificationConfig>> {
            Box::pin(async move {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                self.0.list(task_id).await
            })
        }
        fn delete<'a>(&'a self, task_id: &'a str, id: &'a str) -> StoreFuture<'a, ()> {
            self.0.delete(task_id, id)
        }
    }

    /// Concurrent creates must not push a task past its per-task cap.
    ///
    /// The cap is a read (`list`) then a decision then a write (`set`), and
    /// those span two `.await` points. Without a lock held across them, every
    /// concurrent caller reads a count under the cap and every one of them
    /// stores. MEASURED before the fix, cap 5 against 32 concurrent creates,
    /// three runs: 12, 17, and 32 accepted — the last being all of them, a
    /// documented ceiling doing nothing whatsoever.
    ///
    /// Permanent, unlike the task store's transient overshoot: nothing
    /// re-checks a stored config or evicts one.
    ///
    /// # Why the store is slow on purpose
    ///
    /// The first version of this test raced 32 spawned callers against the
    /// real in-memory store and asserted the count. It passed — and with the
    /// lock removed it still passed on two runs out of three, because the
    /// window between `list` and `set` on a `HashMap` is a few microseconds
    /// wide. A regression detector that fires one time in three is the
    /// "passes for the wrong reason" failure this branch keeps finding, so it
    /// is not left to chance: `SlowListStore` holds every `list` open for
    /// 20ms, which makes the window certain rather than lucky. With the lock
    /// the calls serialise and exactly `CAP` succeed; without it, all of them
    /// read an empty store and all of them write.
    #[tokio::test(flavor = "multi_thread", worker_threads = 8)]
    async fn concurrent_creates_cannot_exceed_the_per_task_cap() {
        use std::sync::Arc;

        const CAP: usize = 5;
        const WRITERS: usize = 32;

        let handler = Arc::new(
            RequestHandlerBuilder::new(DummyExecutor)
                .without_agent_card()
                .with_push_sender(CapTestSender)
                .with_push_config_store(SlowListStore::default())
                .with_handler_limits(
                    crate::handler::HandlerLimits::default().with_max_push_configs_per_task(CAP),
                )
                .build()
                .unwrap(),
        );
        save_task(&handler, "task-1").await;

        let mut creates = Vec::new();
        for i in 0..WRITERS {
            let each = Arc::clone(&handler);
            creates.push(tokio::spawn(async move {
                each.on_create_push_config(
                    TaskPushNotificationConfig::new(
                        "task-1".to_owned(),
                        format!("https://example.com/hook/{i}"),
                    )
                    .with_id(format!("cfg-{i}")),
                    None,
                )
                .await
                .is_ok()
            }));
        }
        let mut accepted = 0usize;
        for create in creates {
            if create.await.unwrap_or(false) {
                accepted += 1;
            }
        }

        let stored = handler
            .on_list_push_configs("task-1", None, None)
            .await
            .expect("list")
            .len();

        assert_eq!(
            stored, CAP,
            "the store must hold exactly the cap; {WRITERS} concurrent creates stored {stored}"
        );
        assert_eq!(
            accepted, CAP,
            "and exactly {CAP} callers must have been told they succeeded, not {accepted} — \
             a caller handed Ok for a config that breaks the cap was lied to"
        );
    }

    // ── on_create_push_config ───────────────────────────────────────────────────

    #[tokio::test]
    async fn set_push_config_without_sender_returns_push_not_supported() {
        let handler = make_handler();
        let config = make_push_config("task-1");
        let result = handler.on_create_push_config(config, None).await;
        assert!(
            matches!(result, Err(crate::error::ServerError::PushNotSupported)),
            "expected PushNotSupported, got: {result:?}"
        );
    }

    /// §3.3.4: without a push sender every push-config operation answers
    /// `PushNotificationNotSupported`, as Create already did. Get, List and
    /// Delete answered `TaskNotFound`, `[]` and success.
    #[tokio::test]
    async fn every_push_op_without_a_sender_returns_push_not_supported() {
        use a2a_protocol_types::params::{DeletePushConfigParams, GetPushConfigParams};

        let handler = make_handler();
        save_task(&handler, "task-1").await;

        let get = handler
            .on_get_push_config(GetPushConfigParams::new("task-1", "cfg-1"), None)
            .await;
        assert!(
            matches!(get, Err(crate::error::ServerError::PushNotSupported)),
            "get: {get:?}"
        );
        let list = handler.on_list_push_configs("task-1", None, None).await;
        assert!(
            matches!(list, Err(crate::error::ServerError::PushNotSupported)),
            "list: {list:?}"
        );
        let delete = handler
            .on_delete_push_config(DeletePushConfigParams::new("task-1", "cfg-1"), None)
            .await;
        assert!(
            matches!(delete, Err(crate::error::ServerError::PushNotSupported)),
            "delete: {delete:?}"
        );
    }

    /// Regression: `taskId` is optional on the wire, but a standalone
    /// `CreateTaskPushNotificationConfig` cannot infer it — the handler must
    /// reject a missing task ID with `InvalidParams`, not panic or store an
    /// unroutable config.
    #[tokio::test]
    async fn set_push_config_without_task_id_returns_invalid_params() {
        use crate::push::PushSender;
        use a2a_protocol_types::events::StreamResponse;
        use std::future::Future;
        use std::pin::Pin;

        struct NoopSender;
        impl PushSender for NoopSender {
            fn send<'a>(
                &'a self,
                _url: &'a str,
                _event: &'a StreamResponse,
                _config: &'a TaskPushNotificationConfig,
            ) -> Pin<Box<dyn Future<Output = a2a_protocol_types::error::A2aResult<()>> + Send + 'a>>
            {
                Box::pin(async { Ok(()) })
            }
            fn allows_private_urls(&self) -> bool {
                true
            }
        }

        let handler = RequestHandlerBuilder::new(DummyExecutor)
            .without_agent_card()
            .with_push_sender(NoopSender)
            .build()
            .unwrap();

        let config = TaskPushNotificationConfig::for_url("https://example.com/webhook".to_owned());
        let result = handler.on_create_push_config(config, None).await;
        match result {
            Err(crate::error::ServerError::InvalidField { message: msg, .. }) => {
                assert!(msg.contains("taskId"), "got: {msg}");
            }
            other => panic!("expected InvalidParams for missing taskId, got: {other:?}"),
        }
    }

    /// Kills `replace PushSender::allows_private_urls -> bool with true`.
    ///
    /// That method is a *trait default* returning `false`, i.e. SSRF
    /// protection on — the production behaviour of any sender that does not
    /// opt out. Every other test double in this crate overrides it to `true`
    /// so their fixtures can use loopback URLs, and the one that does not
    /// (`NoopSender` below) only ever passes a public URL. The default was
    /// therefore never exercised, and flipping it to `true` — silently
    /// disabling SSRF validation for every sender in the wild — changed no
    /// assertion.
    ///
    /// This test pins it from the outside: a sender that takes the default,
    /// and a loopback webhook that must be refused at config-creation time.
    #[tokio::test]
    async fn set_push_config_rejects_private_url_under_the_default_sender_policy() {
        use crate::push::PushSender;
        use a2a_protocol_types::events::StreamResponse;
        use std::future::Future;
        use std::pin::Pin;

        // Deliberately does NOT override `allows_private_urls`. The whole
        // point is to exercise the trait default.
        struct DefaultPolicySender;
        impl PushSender for DefaultPolicySender {
            fn send<'a>(
                &'a self,
                _url: &'a str,
                _event: &'a StreamResponse,
                _config: &'a TaskPushNotificationConfig,
            ) -> Pin<Box<dyn Future<Output = a2a_protocol_types::error::A2aResult<()>> + Send + 'a>>
            {
                Box::pin(async { Ok(()) })
            }
        }

        let handler = RequestHandlerBuilder::new(DummyExecutor)
            .without_agent_card()
            .with_push_sender(DefaultPolicySender)
            .build()
            .unwrap();
        save_task(&handler, "task-ssrf").await;

        let config = TaskPushNotificationConfig::new(
            "task-ssrf".to_owned(),
            "http://127.0.0.1:9000/webhook".to_owned(),
        )
        .with_id("cfg-ssrf".to_owned());

        // The rejection surfaces as `ServerError::Protocol`, since
        // `validate_webhook_url` yields an `A2aError` that `?` converts.
        // Asserted on the message rather than the variant so the test pins the
        // security behaviour, not the error plumbing.
        match handler.on_create_push_config(config, None).await {
            Err(e) => {
                let msg = e.to_string();
                assert!(
                    msg.contains("private/loopback"),
                    "expected the SSRF rejection, got: {msg}"
                );
            }
            Ok(v) => panic!(
                "a sender taking the default policy must refuse a loopback webhook URL, got: Ok({v:?})"
            ),
        }
    }

    /// The global (total) push-config ceiling is enforced across distinct task
    /// ids, not just per task — a client cannot grow the store without bound by
    /// spreading configs over many task ids.
    #[tokio::test]
    async fn set_push_config_enforces_global_cap() {
        use crate::push::PushSender;
        use a2a_protocol_types::events::StreamResponse;
        use std::future::Future;
        use std::pin::Pin;

        struct NoopSender;
        impl PushSender for NoopSender {
            fn send<'a>(
                &'a self,
                _url: &'a str,
                _event: &'a StreamResponse,
                _config: &'a TaskPushNotificationConfig,
            ) -> Pin<Box<dyn Future<Output = a2a_protocol_types::error::A2aResult<()>> + Send + 'a>>
            {
                Box::pin(async { Ok(()) })
            }
        }

        let handler = RequestHandlerBuilder::new(DummyExecutor)
            .without_agent_card()
            .with_push_sender(NoopSender)
            .with_handler_limits(
                crate::handler::HandlerLimits::default().with_max_total_push_configs(2),
            )
            .build()
            .unwrap();

        // Two creates (distinct tasks) fill the global cap.
        for i in 0..2 {
            save_task(&handler, &format!("task-{i}")).await;
            let cfg = TaskPushNotificationConfig::new(
                format!("task-{i}"),
                "https://example.com/webhook".to_owned(),
            )
            .with_id(format!("cfg-{i}"));
            handler
                .on_create_push_config(cfg, None)
                .await
                .expect("creates under the global cap should succeed");
        }

        // The third distinct-task create exceeds the global ceiling.
        save_task(&handler, "task-x").await;
        let cfg = TaskPushNotificationConfig::new(
            "task-x".to_owned(),
            "https://example.com/webhook".to_owned(),
        )
        .with_id("cfg-x".to_owned());
        let result = handler.on_create_push_config(cfg, None).await;
        assert!(
            matches!(result, Err(crate::error::ServerError::Overloaded(_))),
            "global push-config cap must reject, got {result:?}"
        );
    }

    /// Updating an existing config (matching id) is allowed even when the task
    /// is already at `max_push_configs_per_task` — the per-task cap only blocks
    /// *new* configs. Pins the `is_update` id-match check.
    #[tokio::test]
    async fn set_push_config_update_allowed_at_per_task_cap() {
        use crate::push::PushSender;
        use a2a_protocol_types::events::StreamResponse;
        use std::future::Future;
        use std::pin::Pin;

        struct NoopSender;
        impl PushSender for NoopSender {
            fn send<'a>(
                &'a self,
                _url: &'a str,
                _event: &'a StreamResponse,
                _config: &'a TaskPushNotificationConfig,
            ) -> Pin<Box<dyn Future<Output = a2a_protocol_types::error::A2aResult<()>> + Send + 'a>>
            {
                Box::pin(async { Ok(()) })
            }
        }

        // Per-task cap of 1: one config fills the task.
        let handler = RequestHandlerBuilder::new(DummyExecutor)
            .without_agent_card()
            .with_push_sender(NoopSender)
            .with_handler_limits(
                crate::handler::HandlerLimits::default().with_max_push_configs_per_task(1),
            )
            .build()
            .unwrap();

        save_task(&handler, "task-1").await;
        let make = |url: &str| {
            TaskPushNotificationConfig::new("task-1".to_owned(), url.to_owned())
                .with_id("cfg-1".to_owned())
        };

        // First create fills the task to its cap.
        handler
            .on_create_push_config(make("https://example.com/a"), None)
            .await
            .expect("first create should succeed");

        // Re-setting the SAME id is an update, not a new config → allowed at cap.
        handler
            .on_create_push_config(make("https://example.com/b"), None)
            .await
            .expect("updating an existing config at the cap must be allowed");

        // A DIFFERENT id would be a new config and must be rejected at the cap.
        let mut newcfg = make("https://example.com/c");
        newcfg.id = Some("cfg-2".to_owned());
        let rejected = handler.on_create_push_config(newcfg, None).await;
        assert!(
            matches!(rejected, Err(crate::error::ServerError::InvalidParams(_))),
            "a new config beyond the per-task cap must be rejected, got {rejected:?}"
        );
    }

    /// A [`PushSender`] that accepts any URL, used to exercise handler logic
    /// past the "no sender configured" and URL-validation gates.
    struct NoopSender;
    impl crate::push::PushSender for NoopSender {
        fn send<'a>(
            &'a self,
            _url: &'a str,
            _event: &'a a2a_protocol_types::events::StreamResponse,
            _config: &'a TaskPushNotificationConfig,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = a2a_protocol_types::error::A2aResult<()>>
                    + Send
                    + 'a,
            >,
        > {
            Box::pin(async { Ok(()) })
        }
        fn allows_private_urls(&self) -> bool {
            true
        }
    }

    /// Builds an agent card whose capabilities are exactly `caps`.
    fn card_with(
        caps: a2a_protocol_types::agent_card::AgentCapabilities,
    ) -> a2a_protocol_types::agent_card::AgentCard {
        use a2a_protocol_types::agent_card::{AgentCard, AgentInterface};
        AgentCard::new(
            "Test Agent",
            "1.0.0",
            AgentInterface::new("http://localhost:8080", "JSONRPC").with_protocol_version("1.0.0"),
        )
        .with_description("A test agent")
        .with_input_modes(vec!["text/plain"])
        .with_output_modes(vec!["text/plain"])
        .with_skill(
            a2a_protocol_types::AgentSkill::new("test", "Test", "A test skill").with_tags(["test"]),
        )
        .with_capabilities(caps)
    }

    /// The proto marks `url` REQUIRED. With private URLs allowed the host
    /// check is skipped, and an empty or scheme-less URL must still be
    /// refused rather than stored.
    #[tokio::test]
    async fn set_push_config_rejects_an_empty_or_schemeless_url_when_private_urls_are_allowed() {
        let handler = RequestHandlerBuilder::new(DummyExecutor)
            .without_agent_card()
            .with_push_sender(NoopSender)
            .build()
            .unwrap();
        save_task(&handler, "t-1").await;
        for url in ["", "example.com/hook"] {
            let mut config = make_push_config("t-1");
            config.url = url.to_owned();
            let result = handler.on_create_push_config(config, None).await;
            // An empty url is a missing REQUIRED field, named as one (and
            // refused before the task lookup); a scheme-less one is a bad
            // value. Both are InvalidParams on the wire.
            let refused = if url.is_empty() {
                matches!(&result, Err(crate::error::ServerError::InvalidField { field, .. }) if field == "url")
            } else {
                matches!(result, Err(crate::error::ServerError::InvalidParams(_)))
            };
            assert!(
                refused,
                "url {url:?}: expected InvalidParams, got {result:?}"
            );
        }
        let stored = handler
            .on_list_push_configs("t-1", None, None)
            .await
            .expect("list");
        assert!(stored.is_empty(), "nothing may be stored: {stored:?}");
    }

    /// §4.3.3: a delivery MUST carry the configured credentials, so a scheme
    /// the sender cannot write is refused at creation, not stored and then
    /// sent without credentials. Bearer and Basic, in any case, are kept.
    #[tokio::test]
    async fn set_push_config_refuses_an_auth_scheme_it_cannot_send() {
        use a2a_protocol_types::push::AuthenticationInfo;
        let handler = RequestHandlerBuilder::new(DummyExecutor)
            .without_agent_card()
            .with_push_sender(NoopSender)
            .build()
            .unwrap();
        save_task(&handler, "t-1").await;
        let with_scheme = |scheme: &str| {
            let mut config = make_push_config("t-1");
            config.authentication = Some(
                AuthenticationInfo::new(scheme.to_owned()).with_credentials("secret".to_owned()),
            );
            config
        };
        let refused = handler
            .on_create_push_config(with_scheme("Digest"), None)
            .await;
        assert!(
            matches!(&refused, Err(crate::error::ServerError::InvalidField { message: m, .. }) if m.contains("Digest")),
            "{refused:?}"
        );
        // The proto marks `scheme` REQUIRED; gRPC delivers an absent one as "".
        let refused = handler.on_create_push_config(with_scheme(""), None).await;
        assert!(
            matches!(
                &refused,
                Err(crate::error::ServerError::InvalidField { .. })
            ),
            "{refused:?}"
        );
        for scheme in ["Bearer", "basic"] {
            handler
                .on_create_push_config(with_scheme(scheme), None)
                .await
                .unwrap_or_else(|e| panic!("{scheme} must be accepted: {e}"));
        }
    }

    /// The proto marks `taskId` and `id` REQUIRED on get, list and delete.
    /// gRPC delivers an absent string as `""`; it is `InvalidParams`, not a
    /// lookup that finds nothing (list, delete) or `TaskNotFound`.
    #[tokio::test]
    async fn empty_required_ids_are_invalid_params() {
        let handler = RequestHandlerBuilder::new(DummyExecutor)
            .without_agent_card()
            .with_push_sender(NoopSender)
            .build()
            .unwrap();
        save_task(&handler, "t-1").await;
        let get =
            |task_id: &str, id: &str| GetPushConfigParams::new(task_id.to_owned(), id.to_owned());
        let del = |task_id: &str, id: &str| {
            DeletePushConfigParams::new(task_id.to_owned(), id.to_owned())
        };
        for (task_id, id) in [("", "cfg-1"), ("t-1", "")] {
            let r = handler.on_get_push_config(get(task_id, id), None).await;
            assert!(
                matches!(r, Err(crate::error::ServerError::InvalidField { .. })),
                "get {task_id:?}/{id:?}: {r:?}"
            );
            let r = handler.on_delete_push_config(del(task_id, id), None).await;
            assert!(
                matches!(r, Err(crate::error::ServerError::InvalidField { .. })),
                "delete {task_id:?}/{id:?}: {r:?}"
            );
        }
        let r = handler.on_list_push_configs("", None, None).await;
        assert!(
            matches!(r, Err(crate::error::ServerError::InvalidField { .. })),
            "list: {r:?}"
        );
    }

    /// §13.2: a config naming a host outside the sender's allowlist is
    /// refused at creation, not stored and then refused at every delivery.
    #[tokio::test]
    async fn set_push_config_refuses_a_host_outside_the_allowlist() {
        let handler = RequestHandlerBuilder::new(DummyExecutor)
            .without_agent_card()
            .with_push_sender(
                crate::push::HttpPushSender::new().with_allowed_hosts(["hooks.example.com"]),
            )
            .build()
            .unwrap();
        save_task(&handler, "t-1").await;
        let mut config = make_push_config("t-1");
        config.url = "https://other.example.com/hook".into();
        let refused = handler.on_create_push_config(config, None).await;
        assert!(
            matches!(&refused, Err(crate::error::ServerError::InvalidField { message: m, .. }) if m.contains("allowlist")),
            "{refused:?}"
        );
        let mut config = make_push_config("t-1");
        config.url = "https://hooks.example.com/hook".into();
        handler
            .on_create_push_config(config, None)
            .await
            .expect("a listed host is accepted");
    }

    /// §13.2: a sender set to deliver only over HTTPS has an `http://`
    /// config refused at creation, with the reason; `https://` is accepted.
    #[tokio::test]
    async fn set_push_config_refuses_http_when_the_sender_is_https_only() {
        let handler = RequestHandlerBuilder::new(DummyExecutor)
            .without_agent_card()
            .with_push_sender(crate::push::HttpPushSender::new().https_only())
            .build()
            .unwrap();
        save_task(&handler, "t-1").await;
        let mut config = make_push_config("t-1");
        config.url = "http://hooks.example.com/hook".into();
        let refused = handler.on_create_push_config(config, None).await;
        assert!(
            matches!(&refused, Err(crate::error::ServerError::InvalidField { message: m, .. }) if m.contains("must be https://")),
            "{refused:?}"
        );
        let mut config = make_push_config("t-1");
        config.url = "https://hooks.example.com/hook".into();
        handler
            .on_create_push_config(config, None)
            .await
            .expect("an https:// webhook is accepted");
    }

    /// A sender that keeps `PushSender::requires_https`'s default accepts an
    /// `http://` config: HTTPS-only is opt-in.
    #[tokio::test]
    async fn set_push_config_accepts_http_from_a_sender_that_does_not_require_https() {
        let handler = RequestHandlerBuilder::new(DummyExecutor)
            .without_agent_card()
            .with_push_sender(NoopSender)
            .build()
            .unwrap();
        save_task(&handler, "t-1").await;
        let mut config = make_push_config("t-1");
        config.url = "http://hooks.example.com/hook".into();
        handler
            .on_create_push_config(config, None)
            .await
            .expect("http:// is accepted unless the sender requires https");
    }

    /// SPEC §3.1.7: creating a push config for a task that does not exist must
    /// return `TaskNotFoundError`, not store an orphaned config.
    #[tokio::test]
    async fn set_push_config_for_missing_task_returns_task_not_found() {
        let handler = RequestHandlerBuilder::new(DummyExecutor)
            .without_agent_card()
            .with_push_sender(NoopSender)
            .build()
            .unwrap();
        let config = make_push_config("ghost-task");
        let result = handler.on_create_push_config(config, None).await;
        assert!(
            matches!(result, Err(crate::error::ServerError::TaskNotFound(_))),
            "expected TaskNotFound for a config targeting a missing task, got: {result:?}"
        );
    }

    /// SPEC §3.3.4: when the agent card does not advertise push notifications,
    /// every push-config operation must return `PushNotificationNotSupported` —
    /// even when a push sender is wired.
    #[tokio::test]
    async fn push_ops_rejected_when_card_lacks_capability() {
        use a2a_protocol_types::agent_card::AgentCapabilities;
        use a2a_protocol_types::params::{DeletePushConfigParams, GetPushConfigParams};

        let handler = RequestHandlerBuilder::new(DummyExecutor)
            .with_push_sender(NoopSender)
            .with_agent_card(card_with(AgentCapabilities::none()))
            .build()
            .unwrap();

        let set = handler
            .on_create_push_config(make_push_config("t1"), None)
            .await;
        assert!(
            matches!(set, Err(crate::error::ServerError::PushNotSupported)),
            "set must be rejected, got: {set:?}"
        );

        let get = handler
            .on_get_push_config(GetPushConfigParams::new("t1", "cfg-1"), None)
            .await;
        assert!(
            matches!(get, Err(crate::error::ServerError::PushNotSupported)),
            "get must be rejected, got: {get:?}"
        );

        let list = handler.on_list_push_configs("t1", None, None).await;
        assert!(
            matches!(list, Err(crate::error::ServerError::PushNotSupported)),
            "list must be rejected, got: {list:?}"
        );

        let delete = handler
            .on_delete_push_config(DeletePushConfigParams::new("t1", "cfg-1"), None)
            .await;
        assert!(
            matches!(delete, Err(crate::error::ServerError::PushNotSupported)),
            "delete must be rejected, got: {delete:?}"
        );
    }

    /// When the card advertises push support and a sender is wired, push-config
    /// operations proceed normally.
    #[tokio::test]
    async fn push_ops_allowed_when_card_has_capability() {
        use a2a_protocol_types::agent_card::AgentCapabilities;

        let handler = RequestHandlerBuilder::new(DummyExecutor)
            .with_push_sender(NoopSender)
            .with_agent_card(card_with(
                AgentCapabilities::none().with_push_notifications(true),
            ))
            .build()
            .unwrap();
        save_task(&handler, "t1").await;

        handler
            .on_create_push_config(make_push_config("t1"), None)
            .await
            .expect("set should succeed when push capability is advertised");
        let configs = handler
            .on_list_push_configs("t1", None, None)
            .await
            .expect("list should succeed");
        assert_eq!(configs.len(), 1, "the created config should be listed");
    }

    // ── on_get_push_config ───────────────────────────────────────────────────

    #[tokio::test]
    async fn get_push_config_not_found_returns_task_not_found() {
        // SPEC §3.1.8: a missing push notification configuration is reported as
        // TaskNotFoundError.
        use a2a_protocol_types::params::GetPushConfigParams;

        let handler = make_push_handler();
        let params = GetPushConfigParams::new("no-task".to_owned(), "no-id".to_owned());
        let result = handler.on_get_push_config(params, None).await;
        assert!(
            matches!(result, Err(crate::error::ServerError::TaskNotFound(_))),
            "expected TaskNotFound for missing config, got: {result:?}"
        );
    }

    // ── on_list_push_configs ─────────────────────────────────────────────────

    /// §3.1.9: an unknown task is `TaskNotFound`, not an empty list, which
    /// a peer could not tell from a known task with no webhooks.
    #[tokio::test]
    async fn list_push_configs_for_an_unknown_task_is_task_not_found() {
        let handler = make_push_handler();
        let result = handler.on_list_push_configs("no-task", None, None).await;
        assert!(
            matches!(result, Err(crate::error::ServerError::TaskNotFound(_))),
            "expected TaskNotFound, got: {result:?}"
        );
    }

    #[tokio::test]
    async fn list_push_configs_of_a_task_without_any_is_empty() {
        let handler = make_push_handler();
        save_task(&handler, "t-empty").await;
        let result = handler
            .on_list_push_configs("t-empty", None, None)
            .await
            .expect("a known task lists");
        assert!(result.is_empty(), "{result:?}");
    }

    // ── on_delete_push_config ────────────────────────────────────────────────

    /// §3.1.10: deleting is idempotent, so a config that is already gone on
    /// a task that exists is still a success.
    #[tokio::test]
    async fn delete_push_config_nonexistent_returns_ok() {
        use a2a_protocol_types::params::DeletePushConfigParams;

        let handler = make_push_handler();
        save_task(&handler, "t-del").await;
        let params = DeletePushConfigParams::new("t-del".to_owned(), "no-id".to_owned());
        let result = handler.on_delete_push_config(params, None).await;
        assert!(
            result.is_ok(),
            "deleting a non-existent push config should return Ok, got: {result:?}"
        );
    }

    /// §3.1.10: the task itself must exist.
    #[tokio::test]
    async fn delete_push_config_of_an_unknown_task_is_task_not_found() {
        use a2a_protocol_types::params::DeletePushConfigParams;

        let handler = make_push_handler();
        let params = DeletePushConfigParams::new("no-task".to_owned(), "no-id".to_owned());
        let result = handler.on_delete_push_config(params, None).await;
        assert!(
            matches!(result, Err(crate::error::ServerError::TaskNotFound(_))),
            "expected TaskNotFound, got: {result:?}"
        );
    }

    // ── error metrics paths ────────────────────────────────────────────────

    #[tokio::test]
    async fn list_push_configs_error_path_records_metrics() {
        // Exercise the Err branch in on_list_push_configs (lines 144-149)
        // by using a failing interceptor.
        use crate::call_context::CallContext;
        use crate::interceptor::ServerInterceptor;
        use std::future::Future;
        use std::pin::Pin;

        struct FailInterceptor;
        impl ServerInterceptor for FailInterceptor {
            fn before<'a>(
                &'a self,
                _ctx: &'a CallContext,
            ) -> Pin<Box<dyn Future<Output = a2a_protocol_types::error::A2aResult<()>> + Send + 'a>>
            {
                Box::pin(async {
                    Err(a2a_protocol_types::error::A2aError::internal(
                        "forced failure",
                    ))
                })
            }
            fn after<'a>(
                &'a self,
                _ctx: &'a CallContext,
            ) -> Pin<Box<dyn Future<Output = a2a_protocol_types::error::A2aResult<()>> + Send + 'a>>
            {
                Box::pin(async { Ok(()) })
            }
        }

        let handler = RequestHandlerBuilder::new(DummyExecutor)
            .without_agent_card()
            .with_interceptor(FailInterceptor)
            .with_push_sender(NoopSender)
            .build()
            .unwrap();

        let result = handler.on_list_push_configs("task-1", None, None).await;
        assert!(
            result.is_err(),
            "list_push_configs should fail when interceptor rejects"
        );
    }

    #[tokio::test]
    async fn delete_push_config_error_path_records_metrics() {
        // Exercise the Err branch in on_delete_push_config (lines 186-191, 204)
        // by using a failing interceptor.
        use crate::call_context::CallContext;
        use crate::interceptor::ServerInterceptor;
        use a2a_protocol_types::params::DeletePushConfigParams;
        use std::future::Future;
        use std::pin::Pin;

        struct FailInterceptor;
        impl ServerInterceptor for FailInterceptor {
            fn before<'a>(
                &'a self,
                _ctx: &'a CallContext,
            ) -> Pin<Box<dyn Future<Output = a2a_protocol_types::error::A2aResult<()>> + Send + 'a>>
            {
                Box::pin(async {
                    Err(a2a_protocol_types::error::A2aError::internal(
                        "forced failure",
                    ))
                })
            }
            fn after<'a>(
                &'a self,
                _ctx: &'a CallContext,
            ) -> Pin<Box<dyn Future<Output = a2a_protocol_types::error::A2aResult<()>> + Send + 'a>>
            {
                Box::pin(async { Ok(()) })
            }
        }

        let handler = RequestHandlerBuilder::new(DummyExecutor)
            .without_agent_card()
            .with_interceptor(FailInterceptor)
            .build()
            .unwrap();

        let params = DeletePushConfigParams::new("task-1".to_owned(), "cfg-1".to_owned());
        let result = handler.on_delete_push_config(params, None).await;
        assert!(
            result.is_err(),
            "delete_push_config should fail when interceptor rejects"
        );
    }

    #[tokio::test]
    async fn set_push_config_error_path_records_metrics() {
        // The existing test already covers PushNotSupported which hits the error branch.
        // This additionally verifies the error is propagated through the metrics path.
        let handler = make_handler();
        let config = make_push_config("task-err");
        let result = handler.on_create_push_config(config, None).await;
        assert!(
            result.is_err(),
            "set_push_config without push sender should hit error metrics path"
        );
    }

    #[tokio::test]
    async fn get_push_config_error_path_records_metrics() {
        // The existing test already covers InvalidParams which hits the error branch.
        // This additionally ensures error metrics are tracked for missing configs.
        use a2a_protocol_types::params::GetPushConfigParams;

        let handler = make_push_handler();
        let params = GetPushConfigParams::new("missing-task".to_owned(), "missing-id".to_owned());
        let result = handler.on_get_push_config(params, None).await;
        assert!(
            result.is_err(),
            "get_push_config for missing config should hit error metrics path"
        );
    }

    #[tokio::test]
    async fn a_webhook_inherits_the_registration_version_unless_overridden() {
        let handler = make_push_handler();
        save_task(&handler, "task-pv").await;
        let headers = HashMap::from([("a2a-version".to_owned(), "1.1".to_owned())]);
        let mut config = make_push_config("task-pv");
        let stored = handler
            .on_create_push_config(config.clone(), Some(&headers))
            .await
            .unwrap();
        assert_eq!(stored.protocol_version.as_deref(), Some("1.1"));
        config.protocol_version = Some("1.0".to_owned());
        let stored = handler
            .on_create_push_config(config, Some(&headers))
            .await
            .unwrap();
        assert_eq!(stored.protocol_version.as_deref(), Some("1.0"));
    }

    #[tokio::test]
    async fn push_config_protocol_version_validation_is_fail_closed() {
        let handler = make_push_handler();
        save_task(&handler, "task-pv").await;

        for bad in ["0.1", "0.2", "9.9", "not-a-version"] {
            let mut cfg = make_push_config("task-pv");
            cfg.protocol_version = Some(bad.to_owned());
            let err = handler
                .on_create_push_config(cfg, None)
                .await
                .expect_err("unsupported protocol_version must be rejected");
            assert!(
                matches!(err, ServerError::InvalidField { ref field, .. } if field == "protocolVersion"),
                "{bad}: expected InvalidField(protocolVersion), got {err:?}"
            );
        }

        let mut cfg_v03 = make_push_config("task-pv");
        cfg_v03.protocol_version = Some("0.3".to_owned());
        let res_v03 = handler.on_create_push_config(cfg_v03, None).await;
        #[cfg(feature = "compat-v0")]
        assert_eq!(
            res_v03
                .expect("0.3 push config allowed under compat-v0")
                .protocol_version
                .as_deref(),
            Some("0.3")
        );
        #[cfg(not(feature = "compat-v0"))]
        assert!(
            matches!(res_v03, Err(ServerError::InvalidField { ref field, .. }) if field == "protocolVersion"),
            "0.3 push config must fail closed without compat-v0, got {res_v03:?}"
        );

        for ok in ["1.0", "1.1"] {
            let mut cfg = make_push_config("task-pv");
            cfg.id = Some(format!("cfg-{ok}"));
            cfg.protocol_version = Some(ok.to_owned());
            let saved = handler.on_create_push_config(cfg, None).await.unwrap();
            assert_eq!(saved.protocol_version.as_deref(), Some(ok));
        }
    }
}
