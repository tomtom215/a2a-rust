# `a2a-tool-loop`

Bounded LLM tool-calling loop, OpenAI-compatible chat-completions model client, durable step journals (in-memory, SQLite, PostgreSQL, encrypted), approval/audit tool policies, and OpenTelemetry GenAI semantic-convention instrumentation for A2A agents.

## Example

```rust,no_run
use a2a_tool_loop::{OpenAiChatModel, ToolLoop, ToolLoopExecutor, ToolSet};

fn build_executor() -> Result<ToolLoopExecutor, Box<dyn std::error::Error>> {
    let model = OpenAiChatModel::new("http://127.0.0.1:8080/v1", "qwen3:1.7b")?;
    let executor = ToolLoopExecutor::new(ToolLoop::new(model, ToolSet::new()));
    Ok(executor)
}
```
