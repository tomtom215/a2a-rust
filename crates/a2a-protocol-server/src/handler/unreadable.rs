// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Admission for a call whose params a dispatcher could not read.
//!
//! Every handler method authenticates before inspecting parameters. When a
//! dispatcher cannot deserialize malformed parameters, it routes the call
//! here so the interceptor chain authenticates first and unauthenticated
//! callers receive `401`/`UNAUTHENTICATED` rather than parameter-validation
//! errors.

use std::collections::HashMap;
use std::convert::Infallible;

use crate::error::ServerError;

use super::RequestHandler;
use super::helpers::build_call_context;

impl RequestHandler {
    /// The error to answer a `method` call with when its params could not be
    /// read: the refusal of the interceptor chain, when it does not admit
    /// the caller, and `unreadable` otherwise.
    pub(crate) async fn refuse_unreadable(
        &self,
        method: &str,
        headers: Option<&HashMap<String, String>>,
        unreadable: ServerError,
    ) -> ServerError {
        match self.admit_unreadable(method, headers, unreadable).await {
            Ok(unreadable) | Err(unreadable) => unreadable,
        }
    }

    /// Admits a `method` call whose params could not be read: `Ok` with
    /// `unreadable`, for the binding to answer as it always has, when the
    /// interceptor chain admits the caller, and `Err` with the chain's
    /// refusal when it does not.
    ///
    /// The call is admitted as a handler method admits one, in the tenant
    /// the resolver gives a request naming none, so the interceptors see it
    /// as any other — `before`, then `on_complete` with `unreadable` — with
    /// no task id, since none could be read. When strict tenancy resolves no
    /// tenant the chain still runs, in the default partition, so the answer
    /// does not depend on the tenant configuration: nothing here reads or
    /// writes a store.
    ///
    /// Variant of [`refuse_unreadable`](Self::refuse_unreadable) for bindings
    /// whose rejection carries structured details: HTTP+JSON responds with
    /// `400` naming the field, and gRPC responds with `INVALID_ARGUMENT`
    /// carrying `BadRequest`.
    pub(crate) async fn admit_unreadable(
        &self,
        method: &str,
        headers: Option<&HashMap<String, String>>,
        unreadable: ServerError,
    ) -> Result<ServerError, ServerError> {
        let call_ctx = build_call_context(method, headers, self.inbound_trace_policy);
        let mut call = self.interceptors.begin(&call_ctx);
        if let Err(refused) = call.before_auth().await {
            let Err(answered) = call.finish::<Infallible>(Err(refused.into())).await;
            return Err(answered);
        }
        let tenant = self
            .resolve_tenant_for_context(&call_ctx, None)
            .await
            .unwrap_or_default();
        crate::store::tenant::TenantContext::scope_request(tenant, async {
            let (admitted, answer) = match self.admit_post_tenant(&mut call, &call_ctx).await {
                Ok(()) => (true, unreadable),
                Err(refused) => (false, refused),
            };
            let answered = match call.finish::<Infallible>(Err(answer)).await {
                Err(e) => e,
                Ok(never) => match never {},
            };
            if admitted {
                Ok(answered)
            } else {
                Err(answered)
            }
        })
        .await
    }
}
