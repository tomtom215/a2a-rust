// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Extension trait attaching a discovered [`SkillCatalog`] to a
//! [`ToolLoopExecutor`](a2a_tool_loop::ToolLoopExecutor).

use a2a_tool_loop::{DuplicateTool, ToolLoopExecutor};

use crate::SkillCatalog;

/// Extension trait adding [`with_skills`](Self::with_skills) to
/// [`ToolLoopExecutor`].
pub trait ToolLoopSkillsExt: Sized {
    /// Gives the tool loop the skills in `catalog`: appends the catalog prompt
    /// to the loop's preamble and registers `activate_skill` (plus
    /// `read_skill_file` when any skill bundles files under `references/` or
    /// `assets/`).
    ///
    /// An empty catalog changes nothing.
    ///
    /// # Errors
    ///
    /// Returns [`DuplicateTool`] if the loop already contains a tool named
    /// `activate_skill` or `read_skill_file`.
    fn with_skills(self, catalog: &SkillCatalog) -> Result<Self, DuplicateTool>;
}

impl ToolLoopSkillsExt for ToolLoopExecutor {
    fn with_skills(self, catalog: &SkillCatalog) -> Result<Self, DuplicateTool> {
        self.append_tools_and_preamble(catalog.tools(), catalog.prompt())
    }
}

#[cfg(test)]
#[path = "executor_ext_tests.rs"]
mod tests;
