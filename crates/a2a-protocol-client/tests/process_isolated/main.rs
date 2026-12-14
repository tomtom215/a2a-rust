// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Process-isolated integration tests for `a2a-protocol-client`.
//!
//! Each test in this binary mutates process-global state (environment
//! variables read by `OnceLock`s such as `SSL_CERT_FILE`, `HTTP_PROXY`,
//! `HTTPS_PROXY`, `NO_PROXY`, or OpenTelemetry's global meter provider) and
//! therefore executes its body inside a dedicated child process spawned with
//! `--exact --test-threads=1`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]

#[cfg(feature = "tls-rustls")]
#[path = "../support_tls/mod.rs"]
mod support_tls;

#[cfg(feature = "otel")]
mod call_metric_late_provider;
#[cfg(all(feature = "grpc-tls", feature = "tls-rustls"))]
mod grpc_env_roots_tests;
#[cfg(feature = "grpc")]
mod grpc_tunnel_env;
mod loopback_not_proxied;
#[cfg(feature = "tls-rustls")]
mod pinned_endpoints;
#[cfg(feature = "tls-rustls")]
mod proxy_and_cert_env;
#[cfg(all(feature = "tls-rustls", feature = "websocket"))]
mod websocket_through_proxy;

const CHILD_ENV: &str = "A2A_CLIENT_ISOLATED_TEST_CHILD";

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
