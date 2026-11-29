// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Standing agents up: each is its own `RequestHandler` on its own loopback
//! port — separate stores, separate queues, separate connections — so the
//! swarm's traffic is real HTTP between real A2A servers, not calls inside one.

use std::sync::Arc;

use a2a_protocol_client::{A2aClient, ClientBuilder};
use a2a_protocol_server::{AgentExecutor, JsonRpcDispatcher, RequestHandlerBuilder, Server};
use a2a_protocol_types::{AgentCard, AgentInterface, AgentSkill};

/// Binds an ephemeral port, serves `executor` there over JSON-RPC, and
/// returns the base URL. The card has to carry the port actually bound, so
/// the listener is bound first and served from: a probe bound, read and
/// dropped before a second bind left a gap another process could take the
/// port in (devex audit P3-9).
pub async fn spawn_agent(name: &str, executor: impl AgentExecutor + 'static) -> String {
    let bound = Server::bind("127.0.0.1:0").await.expect("bind agent port");
    let url = format!("http://{}", bound.local_addr().expect("local_addr"));
    // Spec §5.7: a published card has at least one skill, each with a tag.
    let card = AgentCard::new(name, "0.0.0", AgentInterface::jsonrpc(&url))
        .with_description("An example agent")
        .with_streaming(true)
        .with_skill(AgentSkill::new(name, name, "A swarm member").with_tags(["swarm"]));
    let handler = Arc::new(
        RequestHandlerBuilder::new(executor)
            .with_agent_card(card)
            .build()
            .expect("static handler config"),
    );
    tokio::spawn(
        bound.serve_with_shutdown(JsonRpcDispatcher::new(handler), std::future::pending()),
    );
    url
}

pub fn client(url: &str) -> A2aClient {
    ClientBuilder::new(url)
        .build()
        .expect("client for a loopback URL")
}
