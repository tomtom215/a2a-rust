// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Serves an [`AgentExecutor`](crate::AgentExecutor) on an ephemeral loopback
//! port for testing.
//!
//! The pattern it replaces, re-written in every example: bind a probe
//! listener to learn a free port, drop it, build the card and the handler,
//! bind the port again and spawn the server. Between the drop and the second
//! bind another process can take the port. Here the listener is bound once
//! and served from, so the port in the card is the one served.

use std::sync::Arc;

use a2a_protocol_types::agent_card::AgentCard;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::builder::RequestHandlerBuilder;
use crate::dispatch::CombinedDispatcher;
use crate::executor::AgentExecutor;
use crate::handler::RequestHandler;
use crate::serve::{ServeReport, Server};

/// An agent served on `127.0.0.1` until this is dropped or
/// [`shutdown`](Self::shutdown) is called.
///
/// Dropped, it stops the server as a shutdown signal does (the signal is this
/// guard's own: its sender goes with it), and the listener closes once the
/// server has drained.
#[derive(Debug)]
pub struct LoopbackAgent {
    url: String,
    handler: Arc<RequestHandler>,
    stop: oneshot::Sender<()>,
    serving: JoinHandle<ServeReport>,
}

/// Serves `executor` on a loopback port until the returned guard is dropped.
///
/// Binds `127.0.0.1:0`, builds `card(url)` with the address bound, and serves
/// over JSON-RPC (`POST /`) and HTTP+JSON. The client is the caller's
/// (`ClientBuilder::new(agent.url())`): the server crate does not depend on
/// the client.
///
/// ```no_run
/// # async fn t() -> std::io::Result<()> {
/// use a2a_protocol_server::conformance::serve_on_loopback;
/// use a2a_protocol_types::agent_card::{AgentCard, AgentInterface, AgentSkill};
///
/// struct Echo;
/// a2a_protocol_server::agent_executor!(Echo, |_ctx, _queue| async { Ok(()) });
///
/// let agent = serve_on_loopback(Echo, |url| {
///     AgentCard::new("echo", "1.0.0", AgentInterface::jsonrpc(url))
///         .with_description("echoes")
///         .with_skill(AgentSkill::new("echo", "Echo", "Echoes").with_tags(["echo"]))
/// })
/// .await?;
/// // ClientBuilder::new(agent.url()) ...
/// # Ok(())
/// # }
/// ```
///
/// # Errors
///
/// The port cannot be bound, or the handler refuses its configuration (an
/// error of kind [`Other`](std::io::ErrorKind::Other) naming why).
pub async fn serve_on_loopback(
    executor: impl AgentExecutor,
    card: impl FnOnce(&str) -> AgentCard,
) -> std::io::Result<LoopbackAgent> {
    let server = Server::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", server.local_addr()?);
    let handler = Arc::new(
        RequestHandlerBuilder::new(executor)
            .with_agent_card(card(&url))
            .build()
            .map_err(|e| std::io::Error::other(e.to_string()))?,
    );
    let (stop, stopped) = oneshot::channel();
    let serving = tokio::spawn(server.serve_with_shutdown(
        CombinedDispatcher::new(Arc::clone(&handler)),
        async {
            let _ = stopped.await;
        },
    ));
    Ok(LoopbackAgent {
        url,
        handler,
        stop,
        serving,
    })
}

impl LoopbackAgent {
    /// The base URL, `http://127.0.0.1:{port}`.
    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
    }

    /// The handler serving the agent.
    #[must_use]
    pub const fn handler(&self) -> &Arc<RequestHandler> {
        &self.handler
    }

    /// Stops the server as a shutdown signal does, and waits for its report.
    ///
    /// # Errors
    ///
    /// The server's task panicked (an error of kind
    /// [`Other`](std::io::ErrorKind::Other)).
    pub async fn shutdown(self) -> std::io::Result<ServeReport> {
        let _ = self.stop.send(());
        self.serving.await.map_err(std::io::Error::other)
    }
}

#[cfg(test)]
#[path = "loopback_tests.rs"]
mod tests;
