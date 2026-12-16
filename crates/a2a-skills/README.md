<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# a2a-skills

Agent Skills discovery, lenient YAML frontmatter parsing, confined resource reading, and tool-loop adapters for A2A agents — without executing bundled scripts.

Part of [a2a-rust](https://github.com/tomtom215/a2a-rust) — an independent Rust SDK for the Agent2Agent (A2A) protocol.
[crates.io](https://crates.io/crates/a2a-skills) · [API Docs](https://docs.rs/a2a-skills) · [Guide](https://a2a-rust.com/building-agents/tool-loop/skills.html)

## Installation

```toml
[dependencies]
a2a-skills = "0.17"
```

*Preparing for first crates.io publication in `0.17`; from `main`, use `{ git = "https://github.com/tomtom215/a2a-rust" }`. Also re-exported at `a2a_protocol_sdk::skills` (`skills` feature).*

## Quick Start

```rust,no_run
use a2a_skills::{SkillCatalog, SkillSource, SkillsConfig};

fn main() {
    let catalog = SkillCatalog::discover(
        &SkillsConfig::new().with_source(SkillSource::operator("/etc/my-agent/skills")),
    );
    for diagnostic in catalog.diagnostics() {
        eprintln!("{diagnostic}");
    }
}
```

## Public API

| Item | Purpose |
|---|---|
| `SkillCatalog` / `Skill` | Lenient, bounded skill discovery with trust separation between operator and project sources |
| `SkillsConfig` / `SkillSource` / `SkillScope` | Discovery roots, byte/count caps, and `operator` vs `project` trust scopes |
| `SkillDiagnostic` / `DiagnosticKind` / `Severity` | Structured non-fatal warnings and errors collected during discovery |
| `ToolLoopSkillsExt` / `ActivateSkillTool` / `ReadSkillFileTool` | Tool-loop integration (`tool-loop` feature): activates skills and reads confined `references/` and `assets/` (never executes `scripts/`) |
| `AGENT_SKILL_TAG` / `SPEC_SNAPSHOT` | Skill tag constant and pinned Agent Skills spec snapshot identifier |

## Features

| Feature | Default | Purpose |
|---|---|---|
| `tool-loop` | Yes | `ActivateSkillTool`, `ReadSkillFileTool`, and `ToolLoopSkillsExt` integration with `a2a-tool-loop` |
| `tracing` | Yes | Structured diagnostic tracing |
| `otel` | No | Forwards OpenTelemetry GenAI instrumentation to `a2a-tool-loop/otel` (implies `tool-loop`) |

## License

Apache-2.0 — see [LICENSE](https://github.com/tomtom215/a2a-rust/blob/main/LICENSE).
