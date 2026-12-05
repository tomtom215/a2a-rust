// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! `serve_on_loopback` (plan DVX-05): agents started at once get ports of
//! their own and answer; dropping the guard closes the listener.

use std::time::Duration;

use a2a_protocol_types::agent_card::{AgentCard, AgentInterface, AgentSkill};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::{LoopbackAgent, serve_on_loopback};

struct Idle;
crate::agent_executor!(Idle, |_ctx, _queue| async { Ok(()) });

fn card(name: &str, url: &str) -> AgentCard {
    AgentCard::new(name, "1.0.0", AgentInterface::jsonrpc(url))
        .with_description("a test agent")
        .with_skill(AgentSkill::new("s", "S", "d").with_tags(["t"]))
}

/// The status of a `GET {path}` to `agent`, and the body.
async fn get(url: &str, path: &str) -> std::io::Result<(u16, String)> {
    let addr = url.trim_start_matches("http://");
    let mut s = tokio::net::TcpStream::connect(addr).await?;
    let req = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    s.write_all(req.as_bytes()).await?;
    let mut out = String::new();
    s.read_to_string(&mut out).await?;
    let status = out
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    Ok((status, out))
}

async fn start(name: &'static str) -> LoopbackAgent {
    serve_on_loopback(Idle, |url| card(name, url))
        .await
        .expect("served")
}

#[tokio::test]
async fn agents_started_at_once_get_their_own_ports_and_answer() {
    let (a, b) = tokio::join!(start("a"), start("b"));
    assert_ne!(a.url(), b.url());
    for (agent, name) in [(&a, "a"), (&b, "b")] {
        let (status, body) = get(agent.url(), "/.well-known/agent-card.json")
            .await
            .expect("answers");
        assert_eq!(status, 200, "{body}");
        assert!(body.contains(&format!(r#""name":"{name}""#)), "{body}");
        assert!(
            body.contains(agent.url()),
            "the card names the port served: {body}"
        );
        let (status, _) = get(agent.url(), "/health").await.expect("answers");
        assert_eq!(status, 200);
    }
    assert!(a.shutdown().await.expect("served").refused.is_none());
}

#[tokio::test]
async fn dropping_the_guard_closes_the_listener() {
    let agent = start("gone").await;
    let url = agent.url().to_owned();
    drop(agent);
    let refused = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if get(&url, "/health").await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(
        refused.is_ok(),
        "{url} still accepts after the guard was dropped"
    );
}
