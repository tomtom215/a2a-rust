// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The book's `reference/` pages, compiled as doctests alongside `lib.rs`.

#[doc = include_str!("../../book/src/reference/adrs.md")]
pub mod page_reference_adrs {}

#[doc = include_str!("../../book/src/reference/api-docs.md")]
pub mod page_reference_api_docs {}

#[doc = include_str!("../../book/src/reference/api-reference.md")]
pub mod page_reference_api_reference {}

#[doc = include_str!("../../book/src/reference/benchmarks.md")]
pub mod page_reference_benchmarks {}

#[doc = include_str!("../../book/src/reference/cross-language-benchmarks.md")]
pub mod page_reference_cross_language_benchmarks {}

#[doc = include_str!("../../book/src/reference/changelog.md")]
#[doc = include_str!("../../book/src/reference/changelog/older.md")]
pub mod page_reference_changelog {}

#[doc = include_str!("../../book/src/reference/configuration.md")]
pub mod page_reference_configuration {}

#[doc = include_str!("../../book/src/reference/dashboard.md")]
pub mod page_reference_dashboard {}

#[doc = include_str!("../../book/src/reference/pitfalls.md")]
#[doc = include_str!("../../book/src/reference/pitfalls/async-and-lifecycle.md")]
#[doc = include_str!("../../book/src/reference/pitfalls/http-and-transports.md")]
#[doc = include_str!("../../book/src/reference/pitfalls/security-and-resources.md")]
#[doc = include_str!("../../book/src/reference/pitfalls/serialization-and-validation.md")]
pub mod pages_reference_pitfalls {}

#[doc = include_str!("../../book/src/reference/swarm-extensions.md")]
pub mod page_reference_swarm_extensions {}

#[doc = include_str!("../../book/src/reference/upgrading.md")]
#[doc = include_str!("../../book/src/reference/upgrading/0.16-to-0.17.md")]
#[doc = include_str!("../../book/src/reference/upgrading/0.15-to-0.16.md")]
#[doc = include_str!("../../book/src/reference/upgrading/0.14-to-0.15.md")]
#[doc = include_str!("../../book/src/reference/upgrading/pre-0.14.md")]
pub mod pages_reference_upgrading {}

#[doc = include_str!("../../book/src/reference/cli.md")]
pub mod page_reference_cli {}

#[doc = include_str!("../../book/src/reference/conformance-testing.md")]
pub mod page_reference_conformance_testing {}

#[doc = include_str!("../../book/src/reference/conformance-statement.md")]
pub mod page_reference_conformance_statement {}

#[doc = include_str!("../../book/src/reference/support-matrix.md")]
pub mod page_reference_support_matrix {}

#[doc = include_str!("../../book/src/reference/qualification-matrix.md")]
pub mod page_reference_qualification_matrix {}
