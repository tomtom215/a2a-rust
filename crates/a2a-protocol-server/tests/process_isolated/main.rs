// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Process-isolated integration tests for `a2a-protocol-server`.
//!
//! Each test in this binary mutates process-global state (environment
//! variables read by `OnceLock`s such as `SSL_CERT_FILE`, `HTTP_PROXY`,
//! `HTTPS_PROXY`, `NO_PROXY`, or OpenTelemetry's global meter provider) and
//! therefore executes inside a dedicated child process spawned with
//! `--exact --test-threads=1`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]

#[cfg(feature = "otel")]
mod card_request_telemetry;
#[cfg(feature = "otel")]
mod default_metrics;
#[cfg(feature = "otlp")]
mod otel_pipeline_default_endpoint;
#[cfg(feature = "otlp")]
mod otel_pipeline_tests;
#[cfg(all(feature = "tls-rustls", feature = "auth-jwt", feature = "tool-loop"))]
mod outbound_proxy_and_roots;
#[cfg(all(feature = "tls-rustls", feature = "tracing"))]
mod ssl_cert_file_log;
#[cfg(feature = "otel")]
mod store_operation_duration;
#[cfg(feature = "otlp")]
mod telemetry_ssl_cert_file;
#[cfg(feature = "otel")]
mod webhook_client_metrics;

#[allow(dead_code)]
const CHILD_ENV: &str = "A2A_SERVER_ISOLATED_TEST_CHILD";

#[allow(dead_code)]
pub(crate) fn in_isolated_process(exact_test_name: &str, body: impl FnOnce()) {
    if std::env::var_os(CHILD_ENV).is_some() {
        body();
        return;
    }
    let out = std::process::Command::new(std::env::current_exe().expect("current_exe"))
        .args([
            exact_test_name,
            "--exact",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD_ENV, "1")
        .output()
        .expect("spawn isolated test child");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "isolated test `{exact_test_name}` failed:\n--- stdout ---\n{stdout}\n--- stderr ---\n{stderr}"
    );
    assert!(
        stdout.contains("1 passed"),
        "isolated test `{exact_test_name}` did not execute 1 test:\n--- stdout ---\n{stdout}\n--- stderr ---\n{stderr}"
    );
}
