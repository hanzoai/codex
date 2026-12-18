# `hanzo-codex`

**Library-only** Rust coding-agent package built on top of [`hanzoai/gen`](https://github.com/hanzoai/gen) (`hanzo-gen`).

`hanzoai/codex` emits **zero standalone binaries** (`[lib]` only). Use the native Hanzo stack for executables and UIs:

- **CLI & Agent Runtime**: [`hanzoai/cli`](https://github.com/hanzoai/cli) (`hanzo`) and [`hanzoai/gen`](https://github.com/hanzoai/gen) (`gen`)
- **Interactive Dev App / GUI**: [`hanzoai/dev`](https://github.com/hanzoai/dev)

## What This Crate Provides

`hanzo-codex` layers Hanzo's battle-tested coding-agent building blocks directly on top of `hanzo-gen`:

| Module | Purpose |
| --- | --- |
| [`agent`](src/agent.rs) | `CodexCodingAgent` builder/facade running sessions via `hanzo-gen` (Zen 7 catalog, `--no-tools`, MCP attachment, sandbox policy, structured output validation, JSONL event synthesis) |
| [`catalog`](src/catalog.rs) | Hanzo Enso & Zen 7 / Zen 6 / Zen 5 chat model catalog, context windows, first-party classification, and service-tier guard |
| [`protocol`](src/protocol.rs) | Codex-compatible `ThreadEvent` JSONL schema (`thread.started`, `turn.started`, `item.completed`, `turn.completed` with served `model`, `turn.waiting`, `error`), pre-flight JSON error helpers, and bidirectional mapping with `hanzo_gen::event::Mapped` |
| [`schema`](src/schema.rs) | `--output-schema` JSON Schema loading/validation (`OutputSchemaValidator`) and bounded Hanzo retry/recovery policy (`RetryPolicy`) preventing unbounded retry loops on deterministic upstream 5xx/408 errors |
| [`guard`](src/guard/mod.rs) | Windows & POSIX `FileTruncationGuard` (0-byte auto-restore & `.bak` loop circuit breaker), empty-`Add` wipe guard, repeated-tool-step `ToolLoopBreaker` (one recovery reminder + deterministic halt), and PowerShell `-EncodedCommand` / CLIXML helpers |
| [`mcp`](src/mcp.rs) | Canonical 19-tool `hanzo-mcp` catalog constants and `/v1/chat/completions` namespace tool flattening + reverse resolution |

## Usage

Add `hanzo-codex` to your `Cargo.toml`:

```toml
[dependencies]
hanzo-codex = { git = "https://github.com/hanzoai/codex" }
```

```rust,no_run
use std::sync::Arc;
use hanzo_codex::{CodexCodingAgent, SandboxPolicy};
use hanzo_codex::hanzo_gen::{Root, embedded::StaticHost};

# async fn example() -> anyhow::Result<()> {
let agent = CodexCodingAgent::builder()
    .model("zen7-coder")
    .cwd("/path/to/repo")
    .sandbox(SandboxPolicy::WorkspaceWrite)
    .mcp(true)
    .build()?;

let host = Arc::new(StaticHost::local("http://127.0.0.1:36900"));
let outcome = agent.run_turn(host, "Add unit tests for the parser").await?;
for line in outcome.to_jsonl()? {
    println!("{line}");
}
# Ok(())
# }
```

## Verification

```bash
cargo check --all-targets
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
```

## License

Apache-2.0 — see [LICENSE](LICENSE) and [NOTICE](NOTICE).
