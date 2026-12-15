// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Agent Skills discovery, lenient YAML frontmatter parsing, confined resource
//! reading, and tool-loop adapters — without executing bundled scripts.

#![deny(missing_docs)]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![warn(clippy::all, clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]
#![cfg_attr(test, allow(clippy::too_many_lines, clippy::unreachable))]

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

#[macro_use]
mod trace;

mod catalog;
mod config;
mod diagnostic;
mod discover;
#[cfg(feature = "tool-loop")]
mod executor_ext;
mod frontmatter;
mod reader;
mod spec;
#[cfg(feature = "tool-loop")]
mod tools;
mod yaml;

pub use catalog::{AGENT_SKILL_TAG, Skill, SkillCatalog};
pub use config::{
    DEFAULT_MAX_BODY_BYTES, DEFAULT_MAX_DESCRIPTION_CHARS, DEFAULT_MAX_RESOURCE_BYTES,
    DEFAULT_MAX_SKILLS, SkillScope, SkillSource, SkillsConfig,
};
pub use diagnostic::{DiagnosticKind, Severity, SkillDiagnostic};
#[cfg(feature = "tool-loop")]
pub use executor_ext::ToolLoopSkillsExt;
#[cfg(any(fuzzing, test))]
#[doc(hidden)]
pub use frontmatter::fuzz as fuzz_frontmatter;
pub use spec::SPEC_SNAPSHOT;
#[cfg(feature = "tool-loop")]
pub use tools::{ACTIVATE_SKILL_TOOL, ActivateSkillTool, READ_SKILL_FILE_TOOL, ReadSkillFileTool};

#[cfg(test)]
pub(crate) mod test_support;
