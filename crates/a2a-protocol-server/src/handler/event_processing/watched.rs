// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! [`WatchedExecutor`]: an executor as the event collectors watch it. The
//! collectors poll it; the send path builds it. It lived with the send path
//! (`messaging::execute`), so the collectors reached up into `messaging` for
//! the type they consume; it lives with them now, and `messaging` depends on
//! `event_processing` only, not the other way round (R-037).

use tokio::task::JoinHandle;

/// The executor's whole run, as [`RequestHandler::executor_future`] builds it.
pub type ExecutorRun = std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>;

/// An executor as the sync collector watches it: resolves once the executor
/// has ended, to `true` when it returned and `false` when it panicked or was
/// aborted.
pub enum WatchedExecutor {
    /// Polled from the watcher's own task; `None` once it has ended.
    Inline(Option<ExecutorRun>),
    /// Running on a task of its own; `None` once it has ended.
    Spawned(Option<JoinHandle<()>>),
}

impl std::future::Future for WatchedExecutor {
    type Output = bool;

    fn poll(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<bool> {
        use std::task::Poll;
        match &mut *self {
            Self::Inline(slot) => {
                let Some(run) = slot.as_mut() else {
                    return Poll::Ready(true);
                };
                // `AssertUnwindSafe`: after a panic the future is never polled
                // again — it is dropped right here, which is what tokio does
                // with a panicked task, and what releases the executor's
                // `CleanupGuard`. Nothing observes its state in between.
                match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    run.as_mut().poll(cx)
                })) {
                    Ok(Poll::Pending) => Poll::Pending,
                    Ok(Poll::Ready(())) => {
                        *slot = None;
                        Poll::Ready(true)
                    }
                    Err(_panic) => {
                        *slot = None;
                        Poll::Ready(false)
                    }
                }
            }
            Self::Spawned(slot) => {
                let Some(handle) = slot.as_mut() else {
                    return Poll::Ready(true);
                };
                match std::pin::Pin::new(handle).poll(cx) {
                    Poll::Pending => Poll::Pending,
                    Poll::Ready(joined) => {
                        *slot = None;
                        Poll::Ready(joined.is_ok())
                    }
                }
            }
        }
    }
}

impl WatchedExecutor {
    /// Waits up to `wait` for the executor to end: `Some(true)` when it
    /// returned, `Some(false)` when it panicked or was aborted, `None` when it
    /// is still running.
    ///
    /// For a reader whose queue has closed. The queue closes inside the
    /// executor's own cleanup, which runs before its task ends — and when the
    /// executor panics, as the unwind drops its future. A reader that stops
    /// on the closed queue has therefore not yet been told how the executor
    /// ended, and for a panic nothing else will tell it (audit NEW-d-1).
    pub async fn ended_within(&mut self, wait: std::time::Duration) -> Option<bool> {
        tokio::time::timeout(wait, self).await.ok()
    }

    /// Runs an inline executor to its end. A blocking send answers as soon
    /// as the task is terminal or interrupted, which can be before the
    /// executor returns; its cleanup still has to run. A spawned executor
    /// ends on its own task.
    pub async fn finish(self) {
        if let Self::Inline(Some(run)) = self {
            run.await;
        }
    }
}
