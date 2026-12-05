// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! `ServeReport::into_result` (plan DVX-01, devex audit item 1).

use super::ServeReport;

fn report(refused: Option<&str>) -> ServeReport {
    ServeReport {
        accepted: 0,
        drained: true,
        abandoned: 0,
        tasks: None,
        refused: refused.map(str::to_owned),
    }
}

#[test]
fn a_refused_start_is_an_error_naming_why() {
    let err = report(Some("no TLS and none in front"))
        .into_result()
        .expect_err("a refused start is an error");
    assert_eq!(err.kind(), std::io::ErrorKind::Other);
    assert!(
        err.to_string().contains("no TLS and none in front"),
        "{err}"
    );
}

#[test]
fn a_start_that_served_is_ok() {
    assert!(report(None).into_result().is_ok());
}
