// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! **Agent Team** — Multi-agent coordination example over A2A.
//!
//! Deploys 4 specialized agents (plus `GrpcAnalyzer` under the `grpc` feature)
//! communicating over JSON-RPC, HTTP+JSON (REST), and gRPC:
//!
//! | Agent | Transport | Capabilities |
//! |-------|-----------|--------------|
//! | **CodeAnalyzer** | JSON-RPC | streaming, artifacts |
//! | **BuildMonitor** | REST | streaming, task lifecycle, push |
//! | **HealthMonitor** | JSON-RPC | push notifications, health probing |
//! | **Coordinator** | REST | agent-to-agent orchestration & aggregation |
//!
//! Run with: `cargo run -p agent-team`

mod cards;
mod executors;
mod helpers;
mod infrastructure;
mod telemetry;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use a2a_protocol_client::ClientBuilder;
use a2a_protocol_client::discovery::resolve_agent_card;
use a2a_protocol_server::builder::RequestHandlerBuilder;
use a2a_protocol_server::push::HttpPushSender;
use a2a_protocol_types::params::SendMessageConfiguration;
use a2a_protocol_types::push::TaskPushNotificationConfig;
use a2a_protocol_types::responses::SendMessageResponse;
use a2a_protocol_types::task::TaskState;

#[cfg(feature = "grpc")]
use cards::grpc_analyzer_card;
use cards::{build_monitor_card, code_analyzer_card, coordinator_card, health_monitor_card};
use executors::{
    BuildMonitorExecutor, CodeAnalyzerExecutor, CoordinatorExecutor, HealthMonitorExecutor,
};
use helpers::{first_task_id, make_send_params};
#[cfg(feature = "grpc")]
use infrastructure::serve_grpc;
use infrastructure::{
    AuditInterceptor, TeamMetrics, WebhookReceiver, bind_listener, serve_jsonrpc, serve_rest,
    start_webhook_server,
};

struct TeamSummary {
    analyzer_metrics: Arc<TeamMetrics>,
    build_metrics: Arc<TeamMetrics>,
    health_metrics: Arc<TeamMetrics>,
    coordinator_metrics: Arc<TeamMetrics>,
    #[cfg(feature = "grpc")]
    grpc_analyzer_metrics: Arc<TeamMetrics>,
    push_events_received: usize,
    elapsed: Duration,
}

/// Starts the 4 (+ optional gRPC) specialized agents and runs the core
/// multi-agent coordination flow end to end.
async fn run_coordination_flow() -> Result<TeamSummary, String> {
    let total_start = Instant::now();

    let webhook_receiver = WebhookReceiver::new();
    let webhook_addr = start_webhook_server(webhook_receiver.clone()).await;

    let analyzer_metrics = Arc::new(TeamMetrics::new("CodeAnalyzer"));
    let build_metrics = Arc::new(TeamMetrics::new("BuildMonitor"));
    let health_metrics = Arc::new(TeamMetrics::new("HealthMonitor"));
    let coordinator_metrics = Arc::new(TeamMetrics::new("Coordinator"));

    let (analyzer_listener, analyzer_addr) = bind_listener().await;
    let (build_listener, build_addr) = bind_listener().await;
    let (health_listener, health_addr) = bind_listener().await;
    let (coord_listener, coord_addr) = bind_listener().await;

    let analyzer_url = format!("http://{analyzer_addr}");
    let build_url = format!("http://{build_addr}");
    let health_url = format!("http://{health_addr}");
    let coordinator_url = format!("http://{coord_addr}");

    let analyzer_handler = Arc::new(
        RequestHandlerBuilder::new(CodeAnalyzerExecutor)
            .with_agent_card(code_analyzer_card(&analyzer_url))
            .with_extended_agent_card(code_analyzer_card(&analyzer_url))
            .with_interceptor(AuditInterceptor::new("CodeAnalyzer"))
            .with_additional_metrics(Arc::clone(&analyzer_metrics))
            .with_executor_timeout(Duration::from_secs(30))
            .with_event_queue_capacity(128)
            .allow_unauthenticated_extended_card()
            .build()
            .map_err(|e| format!("build code analyzer handler: {e}"))?,
    );
    serve_jsonrpc(analyzer_listener, Arc::clone(&analyzer_handler));

    let build_handler = Arc::new(
        RequestHandlerBuilder::new(BuildMonitorExecutor)
            .with_agent_card(build_monitor_card(&build_url))
            .with_interceptor(AuditInterceptor::new("BuildMonitor").with_token("build-secret"))
            .with_push_sender(HttpPushSender::new().allow_private_urls().allow_http())
            .with_additional_metrics(Arc::clone(&build_metrics))
            .with_executor_timeout(Duration::from_secs(60))
            .build()
            .map_err(|e| format!("build monitor handler: {e}"))?,
    );
    serve_rest(build_listener, Arc::clone(&build_handler));

    let health_handler = Arc::new(
        RequestHandlerBuilder::new(HealthMonitorExecutor::new(
            [&analyzer_url, &build_url, &health_url, &coordinator_url].map(String::clone),
        ))
        .with_agent_card(health_monitor_card(&health_url))
        .with_interceptor(AuditInterceptor::new("HealthMonitor"))
        .with_push_sender(HttpPushSender::new().allow_private_urls().allow_http())
        .with_additional_metrics(Arc::clone(&health_metrics))
        .build()
        .map_err(|e| format!("health monitor handler: {e}"))?,
    );
    serve_jsonrpc(health_listener, Arc::clone(&health_handler));

    let mut agent_urls = HashMap::new();
    agent_urls.insert("code_analyzer".into(), analyzer_url.clone());
    agent_urls.insert("build_monitor".into(), build_url.clone());
    agent_urls.insert("health_monitor".into(), health_url.clone());

    let coord_handler = Arc::new(
        RequestHandlerBuilder::new(CoordinatorExecutor::new(agent_urls))
            .with_agent_card(coordinator_card(&coordinator_url))
            .with_interceptor(AuditInterceptor::new("Coordinator"))
            .with_additional_metrics(Arc::clone(&coordinator_metrics))
            .with_max_concurrent_streams(50)
            .build()
            .map_err(|e| format!("coordinator handler: {e}"))?,
    );
    serve_rest(coord_listener, Arc::clone(&coord_handler));

    #[cfg(feature = "grpc")]
    let grpc_analyzer_metrics = Arc::new(TeamMetrics::new("GrpcAnalyzer"));
    #[cfg(feature = "grpc")]
    let grpc_analyzer_url = {
        let (grpc_listener, grpc_bind_addr) = bind_listener().await;
        let grpc_base_url = grpc_bind_addr.to_string();
        let grpc_handler = Arc::new(
            RequestHandlerBuilder::new(CodeAnalyzerExecutor)
                .with_agent_card(grpc_analyzer_card(&grpc_base_url))
                .with_interceptor(AuditInterceptor::new("GrpcAnalyzer"))
                .with_additional_metrics(Arc::clone(&grpc_analyzer_metrics))
                .with_executor_timeout(Duration::from_secs(30))
                .with_event_queue_capacity(128)
                .build()
                .map_err(|e| format!("gRPC analyzer handler: {e}"))?,
        );
        let _grpc_addr = serve_grpc(grpc_listener, Arc::clone(&grpc_handler));
        grpc_base_url
    };

    // 1. Discover agent cards across JSON-RPC and REST listeners.
    let card = resolve_agent_card(&coordinator_url)
        .await
        .map_err(|e| format!("resolve coordinator card: {e}"))?;
    if card.name != "Coordinator" {
        return Err(format!("unexpected coordinator card name: {}", card.name));
    }

    // 2. Direct JSON-RPC streaming call to CodeAnalyzer.
    let analyzer_client = ClientBuilder::new(&analyzer_url)
        .build()
        .map_err(|e| format!("analyzer client: {e}"))?;
    let mut stream = analyzer_client
        .stream_message(make_send_params("fn main() { println!(\"hello\"); }"))
        .await
        .map_err(|e| format!("analyzer stream: {e}"))?;
    if first_task_id(&mut stream, 32).await.is_none() {
        return Err("analyzer stream yielded no task id".into());
    }
    while let Some(ev) = stream.next().await {
        ev.map_err(|e| format!("analyzer stream event: {e}"))?;
    }

    // 3. Direct REST send with inline push notification delivery on HealthMonitor.
    let health_client = ClientBuilder::new(&health_url)
        .build()
        .map_err(|e| format!("health client: {e}"))?;
    let webhook_url = format!("http://{webhook_addr}/webhook");
    let health_params = make_send_params("check").with_configuration(
        SendMessageConfiguration::new()
            .with_task_push_notification_config(TaskPushNotificationConfig::for_url(webhook_url)),
    );
    match health_client
        .send_message(health_params)
        .await
        .map_err(|e| format!("health send: {e}"))?
    {
        SendMessageResponse::Task(t) if t.status.state == TaskState::Completed => {}
        other => return Err(format!("unexpected health response: {other:?}")),
    }

    // 4. Full multi-agent orchestration through Coordinator (REST -> JSON-RPC + REST).
    let coord_client = ClientBuilder::new(&coordinator_url)
        .with_protocol_binding("HTTP+JSON")
        .build()
        .map_err(|e| format!("coordinator client: {e}"))?;
    for cmd in ["full-check", "health"] {
        match coord_client
            .send_message(make_send_params(cmd))
            .await
            .map_err(|e| format!("coordinator {cmd}: {e}"))?
        {
            SendMessageResponse::Task(t) if t.status.state == TaskState::Completed => {
                if t.artifacts.as_ref().is_none_or(Vec::is_empty) {
                    return Err(format!("coordinator {cmd} produced no artifacts"));
                }
            }
            other => return Err(format!("unexpected coordinator {cmd} response: {other:?}")),
        }
    }

    // 5. Optional gRPC agent smoke check.
    #[cfg(feature = "grpc")]
    {
        let grpc_client = ClientBuilder::new(format!("http://{grpc_analyzer_url}"))
            .with_protocol_binding("GRPC")
            .build_grpc()
            .await
            .map_err(|e| format!("gRPC client: {e}"))?;
        match grpc_client
            .send_message(make_send_params("fn add(a: i32, b: i32) -> i32 { a + b }"))
            .await
            .map_err(|e| format!("gRPC send: {e}"))?
        {
            SendMessageResponse::Task(t) if t.status.state == TaskState::Completed => {}
            other => return Err(format!("unexpected gRPC response: {other:?}")),
        }
    }

    // Wait briefly for asynchronous webhook delivery and collect summary.
    for _ in 0..40 {
        if !webhook_receiver.snapshot().await.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let push_events_received = webhook_receiver.drain().await.len();
    if push_events_received == 0 {
        return Err("expected at least one push webhook delivery".into());
    }

    for (name, m) in [
        ("CodeAnalyzer", &analyzer_metrics),
        ("BuildMonitor", &build_metrics),
        ("HealthMonitor", &health_metrics),
        ("Coordinator", &coordinator_metrics),
    ] {
        if m.request_count() == 0 {
            return Err(format!("{name} recorded 0 requests"));
        }
        if m.error_count() > 0 {
            return Err(format!("{name} recorded {} error(s)", m.error_count()));
        }
    }

    Ok(TeamSummary {
        analyzer_metrics,
        build_metrics,
        health_metrics,
        coordinator_metrics,
        #[cfg(feature = "grpc")]
        grpc_analyzer_metrics,
        push_events_received,
        elapsed: total_start.elapsed(),
    })
}

#[tokio::main]
async fn main() {
    let telemetry = telemetry::init();

    match run_coordination_flow().await {
        Ok(summary) => {
            println!(
                "A2A Agent Team coordination complete in {}ms:",
                summary.elapsed.as_millis()
            );
            println!("  {}", summary.analyzer_metrics.summary());
            println!("  {}", summary.build_metrics.summary());
            println!("  {}", summary.health_metrics.summary());
            println!("  {}", summary.coordinator_metrics.summary());
            #[cfg(feature = "grpc")]
            println!("  {}", summary.grpc_analyzer_metrics.summary());
            println!(
                "  Push notifications received: {}",
                summary.push_events_received
            );
            telemetry::flush(&telemetry);
        }
        Err(err) => {
            eprintln!("agent-team coordination failed: {err}");
            telemetry::flush(&telemetry);
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn agent_team_coordination_smoke() {
        let summary = run_coordination_flow()
            .await
            .expect("agent-team coordination flow should succeed");
        assert!(summary.analyzer_metrics.request_count() > 0);
        assert!(summary.build_metrics.request_count() > 0);
        assert!(summary.health_metrics.request_count() > 0);
        assert!(summary.coordinator_metrics.request_count() > 0);
        #[cfg(feature = "grpc")]
        assert!(summary.grpc_analyzer_metrics.request_count() > 0);
        assert!(summary.push_events_received > 0);
    }
}
