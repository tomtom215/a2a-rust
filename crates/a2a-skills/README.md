# `a2a-skills`

Agent Skills discovery, lenient YAML frontmatter parsing, confined resource reading, and tool-loop integration for A2A agents — without executing bundled scripts.

## Overview

- **Lenient, bounded discovery** via `SkillCatalog::discover(&SkillsConfig)` with structured `SkillDiagnostic` reports.
- **Confined resource access** (`O_NOFOLLOW | O_NONBLOCK` on Unix) restricted to `references/` and `assets/`; bundled `scripts/` are listed as present and never executed.
- **Trust separation** between operator-owned (`SkillSource::operator`) and project-owned (`SkillSource::project`) directories.
- **Tool-loop integration** (`tool-loop` feature, enabled by default): `ActivateSkillTool`, `ReadSkillFileTool`, and `ToolLoopSkillsExt::with_skills`.

## Example

```rust,no_run
use a2a_skills::{SkillCatalog, SkillSource, SkillsConfig};

let catalog = SkillCatalog::discover(
    &SkillsConfig::new().with_source(SkillSource::operator("/etc/my-agent/skills")),
);
for diagnostic in catalog.diagnostics() {
    eprintln!("{diagnostic}");
}
```
