// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The future a call runs as inside its span: it records the call when it
//! finishes, or as cancelled when it is dropped first.

use std::borrow::Cow;
use std::future::Future;
use std::sync::Arc;
use std::time::Instant;

use super::stream::{Scoped, Slot};
use super::{CANCELLED, RpcSystem, ServerSpan};

/// The future inside a call's span, as the call's future is wrapped when
/// tracing is compiled in.
#[cfg(feature = "tracing")]
type Inner<F> = tracing::instrument::Instrumented<
    tokio::task::futures::TaskLocalFuture<bool, super::call_tenant::Scoped<Scoped<F>>>,
>;
#[cfg(not(feature = "tracing"))]
type Inner<F> = super::call_tenant::Scoped<Scoped<F>>;

pin_project_lite::pin_project! {
    /// A call running in its span; when it finishes, it is recorded and its
    /// outcome handed on. See [`ServerSpan::run`].
    pub struct Call<F, C, T>
    where
        F: Future,
    {
        #[pin]
        pub(super) inner: Inner<F>,
        pub(super) pending: Pending,
        pub(super) finish: Option<(C, T)>,
        // Where a stream the call opens claims it; `None` for a call that
        // cannot answer with one (`stream.rs`).
        pub(super) slot: Option<Arc<Slot>>,
    }
}

impl<F, C, T, R> Future for Call<F, C, T>
where
    F: Future,
    C: FnOnce(&F::Output, RpcSystem) -> Option<Cow<'static, str>>,
    T: FnOnce(F::Output) -> R,
{
    type Output = R;

    #[expect(
        clippy::expect_used,
        reason = "Future::poll contract permits panicking if re-polled after returning Poll::Ready; finish and pending.call are taken once on Ready"
    )]
    fn poll(self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<R> {
        let this = self.project();
        let out = std::task::ready!(this.inner.poll(cx));
        // Both are taken only here, on the poll that returns `Ready`, so they
        // are missing only if the future is polled again after completing —
        // which `Future`'s contract lets an implementation panic on, and
        // which every `async` block does. No caller in this crate re-polls.
        let (classify, then) = this.finish.take().expect("a call polled after it finished");
        let call = this
            .pending
            .call
            .take()
            .expect("a call polled after it finished");
        let status = classify(&out, call.system);
        // `then` first: building the response is where a stream claims the
        // call, which it then records when it ends rather than now.
        let response = call.enter(|| super::stream::scope(this.slot.as_ref(), || then(out)));
        match this.slot.as_ref() {
            Some(slot) => slot.settle(call, this.pending.started, status.as_deref()),
            None => call.finish(this.pending.started.elapsed(), status.as_deref()),
        }
        response.into()
    }
}

/// A call in flight; records it as cancelled if dropped unfinished.
pub(super) struct Pending {
    pub(super) call: Option<ServerSpan>,
    pub(super) started: Instant,
}

impl Drop for Pending {
    fn drop(&mut self) {
        if let Some(call) = self.call.take() {
            call.finish(self.started.elapsed(), Some(CANCELLED));
        }
    }
}
