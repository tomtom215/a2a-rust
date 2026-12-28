// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! OTLP export trusts the roots `SSL_CERT_FILE` names, as every other
//! outbound client of the SDK does.
//!
//! Until 0.16.0 the exporter's TLS configuration (`otel::telemetry::exporters`,
//! `rustls_config`) trusted Mozilla's roots and the CAs given in code only:
//! a collector behind the private CA a container's `SSL_CERT_FILE` names was
//! refused, over OTLP/HTTP and OTLP/gRPC alike, while push delivery, JWKS and
//! the client crate reached their endpoints behind the same CA.
//!
//! One test in this binary, because it writes the process environment, which
//! is read once per process.

#[path = "../tracing_and_spans/telemetry_export/body.rs"]
#[allow(dead_code)]
mod body;
#[path = "../tracing_and_spans/telemetry_export/certs.rs"]
#[allow(dead_code)]
mod certs;
#[path = "../tracing_and_spans/telemetry_export/collector.rs"]
#[allow(dead_code)]
mod collector;

use a2a_protocol_server::otel::{OtlpProtocol, Telemetry};
use collector::Collector;
use tracing_subscriber::layer::SubscriberExt as _;

/// Exports one span to `collector` over `protocol` with no CA given in code,
/// and returns what the collector received.
fn export_one_span(collector: &Collector, protocol: OtlpProtocol) -> Vec<String> {
    let telemetry = Telemetry::builder()
        .install_globally(false)
        .with_otlp_endpoint(collector.https_base())
        .with_otlp_protocol(protocol)
        .with_default_service_name("ssl-cert-file-test")
        .with_metrics(false)
        .with_logs(false)
        .build()
        .expect("build");
    let subscriber = tracing_subscriber::registry().with(telemetry.layer());
    tracing::subscriber::with_default(subscriber, || {
        let _span = tracing::info_span!("through-the-private-ca").entered();
    });
    let flushed = telemetry.shutdown();
    let names: Vec<String> = collector
        .spans()
        .into_iter()
        .map(|(_, span)| span.name)
        .collect();
    assert!(
        flushed.is_ok(),
        "{protocol:?}: the export was refused: {flushed:?}; received {names:?}"
    );
    names
}

#[test]
fn a_collector_behind_the_ca_ssl_cert_file_names_receives_the_export() {
    crate::in_isolated_process(
        "telemetry_ssl_cert_file::a_collector_behind_the_ca_ssl_cert_file_names_receives_the_export",
        a_collector_behind_the_ca_ssl_cert_file_names_receives_the_export_inner,
    );
}

fn a_collector_behind_the_ca_ssl_cert_file_names_receives_the_export_inner() {
    let certs = certs::test_certs();
    let dir = std::env::temp_dir().join(format!("a2a-otlp-ssl-cert-file-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let bundle = dir.join("ca.pem");
    std::fs::write(&bundle, &certs.ca_pem).unwrap();
    // SAFETY: this binary holds this one test, and nothing reads or writes
    // the environment while it is set: no other thread exists yet.
    unsafe {
        std::env::set_var("SSL_CERT_FILE", &bundle);
        std::env::remove_var("SSL_CERT_DIR");
    }

    for (protocol, collector) in [
        (OtlpProtocol::HttpProtobuf, Collector::https(&certs)),
        (OtlpProtocol::Grpc, Collector::grpcs(&certs)),
    ] {
        assert_eq!(
            export_one_span(&collector, protocol),
            ["through-the-private-ca"],
            "{protocol:?}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}
