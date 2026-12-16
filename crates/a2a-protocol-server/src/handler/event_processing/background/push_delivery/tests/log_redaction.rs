// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A failed or timed-out delivery is logged with the webhook's origin, not its
//! path or query, where a receiver's secret often is. The sender's own log lines
//! already did (`tests/push_log_redaction.rs`); these two, one layer up, logged
//! the whole URL at WARN.

use std::time::Duration;

use super::*;

const SECRET: &str = "s3cr3t-path-token";

/// Fails every delivery, or never answers one.
struct Refusing {
    answer: bool,
}

impl crate::push::PushSender for Refusing {
    fn send<'a>(
        &'a self,
        _url: &'a str,
        _event: &'a StreamResponse,
        _config: &'a TaskPushNotificationConfig,
    ) -> Pin<Box<dyn Future<Output = a2a_protocol_types::error::A2aResult<()>> + Send + 'a>> {
        let answer = self.answer;
        Box::pin(async move {
            if answer {
                Err(A2aError::internal("refused"))
            } else {
                std::future::pending().await
            }
        })
    }
}

/// Captured through the shared global subscriber (`warning_lines_during`),
/// not a scoped one: a scoped subscriber missed the timeout warning about once
/// in 20 parallel runs, when another test's thread reached the same `warn!`
/// first (the mechanism is in that function's documentation).
#[test]
fn a_failed_or_timed_out_delivery_logs_the_origin_not_the_secret() {
    let events = crate::handler::warning_lines_during(|| {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let task = TaskId::new("t");
            let event = make_status_event("t", TaskState::Working);
            let config = TaskPushNotificationConfig::new(
                "t",
                format!("https://hooks.example.com/{SECRET}?sig={SECRET}"),
            );
            let failed = deliver_once(
                &task,
                &Refusing { answer: true },
                &config,
                &event,
                Duration::from_secs(5),
                push_outcome::TIMEOUT,
            )
            .await;
            assert_eq!(failed, push_outcome::FAILED);
            let timed_out = deliver_once(
                &task,
                &Refusing { answer: false },
                &config,
                &event,
                Duration::from_millis(10),
                push_outcome::TIMEOUT,
            )
            .await;
            assert_eq!(timed_out, push_outcome::TIMEOUT);
        });
    });
    assert_eq!(events.len(), 2, "one line per outcome: {events:#?}");
    for e in &events {
        assert!(
            !e.contains(SECRET),
            "a log line leaked the webhook secret: {e}"
        );
        assert!(
            e.contains("https://hooks.example.com"),
            "the origin names the receiver: {e}"
        );
    }
}
