// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Process-isolated integration tests for `a2a-protocol-sdk`.
//!
//! Each test in this binary mutates process-global state (environment
//! variables read by `OnceLock`s, global OpenTelemetry tracer/meter providers,
//! or global `tracing` subscribers) and executes inside a dedicated child
//! process spawned with `--exact --test-threads=1`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]

#[cfg(feature = "otel")]
mod client_spans;
#[cfg(feature = "grpc-tls")]
mod grpc_env_roots;
#[cfg(all(feature = "grpc", feature = "tls-rustls"))]
mod grpc_through_proxy;
#[cfg(all(feature = "otel", feature = "grpc", feature = "tracing"))]
mod observability_e2e;
#[cfg(all(
    feature = "otel",
    feature = "tracing",
    feature = "grpc",
    feature = "websocket"
))]
mod operation_matrix;

#[allow(dead_code)]
const CHILD_ENV: &str = "A2A_SDK_ISOLATED_TEST_CHILD";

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
