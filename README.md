# What Is This?

Right-click files or folders in the OS file manager and ask an LLM about them in a small chat window. It supports multiple providers, including local models and custom endpoints, and it is open source.

> Status: the headless CLI (`what-is-this`) and the MCP server (`what-is-this-mcp`) are being implemented first. The desktop app, the Windows Explorer context menu and auto-update are separate plans and are not in this build.

## Build

```sh
cargo build --release
cargo test --workspace
```

## Configure

The intended interface (CLI is implemented in a later task):

```sh
what-is-this setup
```

Providers (OpenAI-compatible, Anthropic, Gemini, Ollama, LM Studio, custom endpoints) are stored in `config.toml`. API keys are kept in the OS keychain; `env:NAME` references to environment variables are also supported.

## Ask

The intended interface:

```sh
what-is-this ask -q "What does this project do?" .
what-is-this ask -q "What does this project do?" . --json
```

`--json` prints the answer as machine-readable JSON.

## MCP

The intended interface exposes the assistant over MCP; point your client at the `mcp` subcommand:

```json
{"mcpServers":{"what-is-this":{"command":"C:\\path\\to\\what-is-this.exe","args":["mcp"]}}}
```

## Privacy

Selected file contents are sent to the provider you configured so it can answer. Files that look like secrets are skipped by default. There is no telemetry.

## License

Licensed under `MIT OR Apache-2.0`. See `LICENSE-MIT` and `LICENSE-APACHE`.
