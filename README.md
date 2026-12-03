# What is this?

**Ask questions about your files. Right from Explorer, your terminal, or an MCP-enabled assistant.**

[English](README.md) · [Русский](README.ru.md) · [简体中文](README.zh-CN.md)

[![CI](https://github.com/LevapVeeskela/lv24-what-is-this/actions/workflows/ci.yml/badge.svg)](https://github.com/LevapVeeskela/lv24-what-is-this/actions/workflows/ci.yml)
[![Releases](https://img.shields.io/github/v/release/LevapVeeskela/lv24-what-is-this)](https://github.com/LevapVeeskela/lv24-what-is-this/releases)
[![License](https://img.shields.io/badge/license-Apache--2.0-blue)](LICENSE-APACHE)

What is this? turns a selection of local files and directories into a bounded, reviewable context for a language model. Use your own cloud API or local runtime; there is no required account, subscription, or proprietary model service.

> This README describes the current source tree. The published release may be behind it; check the [release notes](https://github.com/LevapVeeskela/lv24-what-is-this/releases) before expecting new flags or UI features in an installed binary.

![Light workspace with selected files and quick prompts](docs/screenshots/welcome-light.png)

## What you can do

| Interface | Capabilities |
|---|---|
| Windows desktop | Explorer launch, drag-and-drop, context inspection and editing, provider/model selection, streaming Markdown chat, cancel/retry/regenerate, light/dark/system themes |
| CLI | One-shot answers, interactive chat, JSON or versioned NDJSON, offline context preview, shell completions, provider setup and diagnostics |
| MCP | Four tools over stdio, structured ask/preview results, progress notifications and cancellation |
| Core | Parallel file classification, bounded context, verified lexical index, optional local embeddings, history projection and compaction, provider retries for model listing |
| Local inference | Discover Ollama, LM Studio, vLLM and llama.cpp; explicitly opt into local semantic ranking or server tokenization |

## Screenshots

Actual Tauri/WebView2 screenshots using synthetic local files and a deterministic demonstration provider. The example answer is a fixture, not a quality benchmark for a model.

| Dark chat | Loading skeleton |
|---|---|
| ![Streaming chat in dark theme](docs/screenshots/chat-dark.png) | ![Response skeleton while waiting for the first token](docs/screenshots/loading-dark.png) |

![Provider settings and local server discovery](docs/screenshots/settings-light.png)

The redesigned interface includes quick prompts (fill the composer without sending), accessible loading indicators, stable context cards, readable Markdown tables and code, and reduced-motion support. English, Russian and Simplified Chinese share the same features.

## Install

Download an archive from [GitHub Releases](https://github.com/LevapVeeskela/lv24-what-is-this/releases). Extract it to a trusted folder; keep the GUI bundle's files together. Add the CLI directory to PATH if desired.

| Platform | Release artifact |
|---|---|
| Windows x86_64 desktop + CLI + MCP | `what-is-this-windows-x86_64-gui.zip` |
| Windows x86_64 headless | `what-is-this-windows-x86_64.zip` |
| Linux x86_64 headless | `what-is-this-linux-x86_64.zip` |

Windows desktop needs WebView2. Published binaries and installers are not Authenticode-signed; a signed release manifest is a different mechanism. SmartScreen may warn. Native macOS/Linux desktop integrations and ARM64 release packages are not currently published.

```sh
what-is-this --version
what-is-this config validate
```

## Quick start

**Desktop:** start `WhatIsThis.exe`, complete the setup wizard, choose a provider and model, then drop files/folders into the window or use the Explorer menu. Expand **Show files** to check inclusion, truncation and skip reasons before sending.

**Local model:** start your runtime and make sure the desired model is available. Example with Ollama:

```sh
what-is-this providers discover
what-is-this setup --preset ollama --provider ollama --model qwen3:8b --skip-verify
what-is-this doctor --network
what-is-this ask -q "What does this project do?" .
what-is-this chat --provider ollama .
```

In chat, one input line is a question; `:reset` clears history, `:quit` exits. History is bounded and not persisted.

**Cloud model:** run `what-is-this setup` for the interactive wizard or set an environment variable in your shell before using `--key-env`. For example:

```sh
what-is-this setup --preset openai --provider openai --model gpt-4o --key-env OPENAI_API_KEY --skip-verify
```

Use your actual available model ID. The wizard or `providers models <id> --refresh` can check the list.

## Providers

Three adapter types: `openai_compat`, `anthropic` and `gemini`. Built-in presets:

| Preset | Default endpoint | Credential reference |
|---|---|---|
| ollama | http://127.0.0.1:11434/v1 | none |
| lm-studio | http://127.0.0.1:1234/v1 | none |
| vllm | http://127.0.0.1:8000/v1 | none |
| llama-cpp | http://127.0.0.1:8080/v1 | none |
| openai | https://api.openai.com/v1 | OPENAI_API_KEY |
| anthropic | https://api.anthropic.com/v1 | ANTHROPIC_API_KEY |
| gemini | https://generativelanguage.googleapis.com/v1beta | GEMINI_API_KEY |
| openrouter | https://openrouter.ai/api/v1 | OPENROUTER_API_KEY |
| groq | https://api.groq.com/openai/v1 | GROQ_API_KEY |
| mistral | https://api.mistral.ai/v1 | MISTRAL_API_KEY |
| deepseek | https://api.deepseek.com/v1 | DEEPSEEK_API_KEY |
| xai | https://api.x.ai/v1 | XAI_API_KEY |
| together | https://api.together.xyz/v1 | TOGETHER_API_KEY |
| fireworks | https://api.fireworks.ai/inference/v1 | FIREWORKS_API_KEY |
| custom | supply --base-url | keyring / env / none |

Presets are configuration defaults, not bundled models or free API access. Local discovery probes the four standard loopback addresses without credentials; a successful model listing alone does not prove generation works.

## Context and advanced CLI

```sh
what-is-this context preview --provider ollama .
what-is-this context preview --provider ollama --content-relevant -q "authentication" .
what-is-this ask --relevant -q "Where is error handling?" src/
what-is-this ask --content-relevant -q "Where are credentials validated?" src/
what-is-this ask --json -q "Summarize this" .
what-is-this ask --ndjson -q "Summarize this" .
what-is-this completions powershell
```

Preview is offline. JSON includes the answer, model, optional usage and per-file accounting; NDJSON emits start/delta/done records. Context accounting includes sizes and statuses, not file bodies. Plain mode streams answer text, with diagnostics on stderr.

**Optional local semantic search:** configure a separate keyless/headerless OpenAI-compatible embedding provider on literal loopback `/v1`. Use a dedicated embedding model such as BGE-M3, not an arbitrary chat model.

```sh
what-is-this ask --embedding-provider local-embedding -q "Where are credentials validated?" src/
what-is-this ask --provider llama-cpp --local-tokenizer -q "Explain this" src/
what-is-this chat --provider llama-cpp --local-tokenizer --compact-history src/
```

Semantic mode reranks up to 32 non-direct lexical candidates with bounded UTF-8 excerpts, cosine similarity and weighted reciprocal rank fusion. Requires secret filtering and no symlink following; no implicit cloud fallback. The embedding server receives the question and excerpts and is trusted to handle them. Local tokenization requires one matching model, a known context window, and llama.cpp-compatible template/tokenize endpoints. Initial context assembly uses an estimate. History compaction uses marked verbatim excerpts, not model-generated summaries.

## MCP integration

Claude Code / Claude Desktop and clients with an `mcpServers` config:

```json
{
  "mcpServers": {
    "what-is-this": {
      "command": "C:\\path\\to\\what-is-this.exe",
      "args": ["mcp"]
    }
  }
}
```

OpenCode:

```json
{"mcp":{"what-is-this":{"type":"local","command":["C:\\path\\to\\what-is-this.exe","mcp"]}}}
```

Codex:

```toml
[mcp_servers.what-is-this]
command = "C:\\path\\to\\what-is-this.exe"
args = ["mcp"]
```

Use the actual executable path (forward slashes on Linux/macOS). The standalone `what-is-this-mcp` is also available. See [MCP schemas](docs/mcp.md).

| Tool | Purpose |
|---|---|
| wit_ask | Answer using selected paths; optional ranking, embedding provider and local tokenizer |
| wit_context_preview | Inspect context without calling a model |
| wit_list_providers | List configured providers, not credential values |
| wit_list_models | Fetch/cache the provider's model list |

Example arguments for `wit_ask`:

```json
{"paths":["src","Cargo.toml"],"question":"Explain the architecture","provider":"ollama","content_relevant":true}
```

Stdio stdout is JSON-RPC only; diagnostics go to stderr. Relative paths resolve on the MCP server machine, not a remote client's filesystem.

## Configuration, privacy and safety

- Config precedence: `--config <FILE>` → `WIT_CONFIG_DIR/config.toml` → platform config directory (Windows: `%APPDATA%\LV24\WhatIsThis\config.toml`).
- `.what-is-this.toml` can tighten budgets and adjust permitted fields of existing providers; it cannot change endpoints/authentication or relax secret/symlink rules.
- Store keys in the OS keychain or reference `env:NAME`; use `none` for keyless loopback. Key values do not belong in config or custom headers committed to Git.
- File contents are sent to the configured provider. The default policy skips secret-looking paths, respects ignore rules and bounds context size. It cannot guarantee all secrets are detected. Review the preview and select only data you trust the provider to receive.
- No telemetry, required account or persistent transcript. Explicit provider calls, discovery, setup verification, model refresh and signed update checks can use the network.
- Cross-origin redirects are refused; local semantic/tokenizer modes refuse proxies and redirects. Non-loopback HTTP is rejected unless explicitly allowed. No-follow file access hardening differs by OS; complete race freedom is not guaranteed.

```sh
what-is-this config path
what-is-this config show
what-is-this config get context.max_files
what-is-this config set context.max_files 500
what-is-this config validate
what-is-this providers list
what-is-this providers models ollama --refresh
what-is-this providers test ollama --chat
what-is-this doctor
```

## Windows Explorer and updates

```powershell
what-is-this open src/main.rs
what-is-this open --provider ollama src
what-is-this open --settings
what-is-this menu status
what-is-this menu install --dev --external-dir target\release
what-is-this menu uninstall
```

The current-user registry fallback does not require elevation; the top-level Windows 11 sparse MSIX menu is opt-in (Developer Mode for development or a signed package). See [Windows menu](docs/windows-menu.md). A downloaded GUI archive is not the NSIS installer.

```sh
what-is-this update --check
what-is-this update --yes
what-is-this update --rollback
what-is-this update --channel beta
```

The updater verifies a signed release manifest and artifact SHA-256 before staging. The desktop banner can install and restart using a detached helper; previous binaries support rollback. The CLI updater can fail if files are held open; use the desktop updater for a GUI installation. Set `WIT_NO_UPDATE=1` or `[update] check = false` to disable automatic checks. Explicit update remains available. Authenticode and signed MSIX publishing/re-registration are separate outstanding tasks.

## Build and test

Rust 1.95 (pinned), Node.js, pnpm 9.15.0; Windows GUI build also needs the Tauri/Windows SDK toolchain and WebView2.

```sh
cargo build --release -p wit-cli -p wit-mcp
cargo install --path crates/wit-cli
pnpm install --frozen-lockfile
pnpm --filter what-is-this-desktop build
```

Windows desktop bundle from source:

```powershell
cargo build --release -p wit-cli -p wit-mcp -p wit-menu -p wit-update
pnpm --filter what-is-this-desktop tauri build
```

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo deny check
pnpm --filter what-is-this-desktop lint
pnpm --filter what-is-this-desktop typecheck
pnpm --filter what-is-this-desktop test
```

On Linux headless, exclude the desktop crate from workspace Clippy/tests if the Tauri system dependencies are unavailable. The [validation report](docs/wave5-validation.md) describes real llama.cpp/Qwen and BGE-M3 smoke tests, native WebView2 E2E and targeted mutations. Screenshots can be reproduced on Windows with a debug desktop executable using `node scripts/capture_desktop_docs.mjs` (close other app instances first).

## Documentation

- [CLI](docs/cli.md) — commands, flags, exit codes
- [MCP](docs/mcp.md) — schemas and integrations
- [Desktop](docs/desktop.md) — UI, setup, privacy and updates
- [Windows menu](docs/windows-menu.md) — integration and troubleshooting
- [Architecture](docs/architecture.md) — Rust crates and data flow
- [Release signing](docs/release-signing.md) — update security
- [Validation](docs/wave5-validation.md) — evidence and residual limitations

## License

[Apache-2.0](LICENSE-APACHE).
