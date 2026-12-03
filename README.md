# What is this?

**Ask questions about your files. Right from Explorer, your terminal, or an MCP-enabled assistant.**

[English](README.md) · [Русский](README.ru.md) · [简体中文](README.zh-CN.md)

[![CI](https://github.com/LevapVeeskela/lv24-what-is-this/actions/workflows/ci.yml/badge.svg)](https://github.com/LevapVeeskela/lv24-what-is-this/actions/workflows/ci.yml)
[![Releases](https://img.shields.io/github/v/release/LevapVeeskela/lv24-what-is-this)](https://github.com/LevapVeeskela/lv24-what-is-this/releases)
[![License](https://img.shields.io/badge/license-Apache--2.0-blue)](LICENSE-APACHE)

What is this? turns a selection of local files and directories into a bounded, reviewable context for a language model. Use your own cloud API or local runtime; there is no required account, subscription, or proprietary model service.

> The current source tree is the **unpublished v0.1.3 candidate**; v0.1.2 remains the published release. MCP assistant, native tool calls, modern stateless HTTP, restricted OAuth and managed local voice are candidate features. See the [release notes](https://github.com/LevapVeeskela/lv24-what-is-this/releases) and [candidate acceptance](docs/release-0.1.3.md).

![Light workspace with selected files and quick prompts](docs/screenshots/welcome-light.png)

## What you can do

| Interface | Status | Capabilities |
|---|---|---|
| Windows desktop | v0.1.2 | Explorer launch, drag-and-drop, context inspection and editing, provider/model selection, streaming Markdown chat, cancel/retry/regenerate, light/dark/system themes |
| CLI | v0.1.2 | One-shot answers, interactive chat, JSON or versioned NDJSON, offline context preview, shell completions, provider setup and diagnostics |
| MCP server | v0.1.2 | Four tools over stdio, structured ask/preview results, progress notifications and cancellation |
| Desktop MCP assistant | Unreleased | In-app MCP client with five presets, managed npm installation for three of them, Streamable HTTP, explicit tool approval and result review, model-native tool calls for OpenAI-compatible, Anthropic and Gemini providers |
| Voice | Unreleased | Managed local Whisper or external loopback speech-to-text with editable transcript insertion, OS read-aloud with stop and no cloud fallback |
| Core | v0.1.2 | Parallel file classification, bounded context, verified lexical index, optional local embeddings, history projection and compaction, provider retries for model listing |
| Local inference | v0.1.2 | Discover Ollama, LM Studio, vLLM and llama.cpp; explicitly opt into local semantic ranking or server tokenization |

## Screenshots

Actual Tauri/WebView2 screenshots using synthetic local files and a deterministic demonstration provider. The example answer is a fixture, not a quality benchmark for a model.

| Dark chat | Loading skeleton |
|---|---|
| ![Streaming chat in dark theme](docs/screenshots/chat-dark.png) | ![Response skeleton while waiting for the first token](docs/screenshots/loading-dark.png) |

![Provider settings and local server discovery](docs/screenshots/settings-light.png)

The redesigned interface includes quick prompts (fill the composer without sending), accessible loading indicators, stable context cards, readable Markdown tables and code, and reduced-motion support. English, Russian and Simplified Chinese share the same features.

**Unreleased MCP assistant and voice screenshots** (native WebView2 with synthetic files and deterministic fixtures; no real model, physical microphone or voice playback):

| Tool approval | Result review |
|---|---|
| ![Approval card showing the exact server, tool and arguments](docs/screenshots/agent-approval.png) | ![Bounded tool result held for review before disclosure](docs/screenshots/agent-review.png) |

![Final answer after the reviewed result is released](docs/screenshots/agent-answer.png)

![MCP Manager in the production WebView2 build (synthetic config; local path redacted)](docs/screenshots/mcp-manager-production.png)

| Voice settings | Recording |
|---|---|
| ![Local voice settings with endpoint and language choice](docs/screenshots/voice-settings.png) | ![Recording state with the 60-second take limit](docs/screenshots/voice-recording.png) |

![Transcript appended to the editable draft](docs/screenshots/voice-draft.png)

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

Stdio stdout is JSON-RPC only; diagnostics go to stderr. Relative paths resolve on the MCP server machine, not a remote client's filesystem. The published v0.1.2 server is independent of the in-app MCP assistant described next.

## MCP assistant (unreleased)

The Desktop integrations page is an MCP client, separate from the `what-is-this mcp` server. It is included in the unpublished v0.1.3 candidate, not in v0.1.2.

Five presets are available in new default registries. Existing custom registries are preserved.

| Preset | Launch | Requirements |
|---|---|---|
| lv24-brain | `brain mcp --read-only` from PATH | Brain installed |
| lv24-diagram | installed `lv24-diagram` npm package via Node | managed installation or existing package |
| filesystem | `@modelcontextprotocol/server-filesystem@2.4.1` | explicit absolute non-root directories |
| web-search | `@brave/brave-search-mcp-server@2.2.0` | `BRAVE_API_KEY` environment reference |
| web-search-searxng | bundled `what-is-this-mcp --searxng …` | separately running JSON-enabled SearXNG |

Configuration is `mcp.json` next to `config.toml` (Windows: `%APPDATA%\LV24\WhatIsThis\mcp.json`; `WIT_CONFIG_DIR` is also supported). Enable trusted software, save, then **Connect & list tools**. A manual call needs the exact JSON object and an explicit approval; its result is displayed as text and is not forwarded to a model. Server annotations such as `readOnlyHint` are claims, not security boundaries. Child processes run with the user's OS rights: this is not a sandbox.

**Managed package installation.** For a missing standard npm preset, choose **Install package**, review the exact package and version, and confirm. The app requires Node.js 24+ and npm and installs the fixed dependency tree from its bundled lock into `<config_dir>/integrations/<preset>-<version>` using `npm ci` with lifecycle scripts disabled, an isolated npm configuration and no global installation. Only `filesystem` 2.4.1, `lv24-diagram` 0.2.1 and `web-search` 2.2.0 are accepted. Installation does not activate, probe or execute the server, and the lock checks provide reproducibility, not a package security audit. Brain still needs its external executable, SearXNG a separately running service, filesystem explicit allowed roots, and Brave an API key.

**Agent tool calls, approval and review.** For OpenAI-compatible, Anthropic and Gemini providers, enable the MCP tools toggle above the composer, enable trusted servers, probe each server and select up to 32 tools from four servers. The model proposes one call at a time, up to four proposals, then answers with further tool calls disabled. The approval card shows the exact server, tool and JSON arguments; execute once or deny. A separate review card holds the bounded result until you explicitly forward it to the same model or withhold it. Decisions are single-use, scoped to the request, call and phase, expire after five minutes and are cleared by cancellation. Agent rounds are non-streaming, retry/regenerate are disabled for them, and only the final assistant answer enters regular history. Tool capability is not inferred from a model name; an incompatible model or server returns a visible error. Stopping a turn cannot undo tool side effects that already occurred.

**Streamable HTTP.** Remote servers use HTTPS or literal loopback HTTP, with an optional bearer token referenced by environment variable name; URL credentials, query strings and fragments are rejected. The client supports the handshake-era MCP revisions 2025-03-26, 2025-06-18 and 2025-11-25: JSON and SSE POST response bodies, negotiated session IDs, protocol headers and best-effort session DELETE. Limits are 1 MiB and 20 seconds per operation. There is no GET SSE subscription, resumability, server-initiated sampling/elicitation, proxy, redirect or automatic retry, and no automatic downgrade is attempted. An explicit `stateless_2026` mode adds a limited 2026-07-28 HTTP tools subset: discovery, per-request metadata and complete JSON/SSE results without sessions. Valid parameter header annotations are mirrored from approved arguments; invalid annotations are excluded. MRTR, tasks and modern stdio are not supported; the modern tools subset passed real SDK 2.4.0 JSON and SSE tests. A cancelled or timed-out operation can leave the remote session to expire on the server.

**MCP OAuth (explicit opt-in).** The desktop MCP Manager supports discovery, explicit issuer and metadata-origin approval, a pre-registered public client ID, system-browser authorization with PKCE and loopback callback, Windows Keychain storage, refresh and local sign-out. OAuth is available for both HTTP lifecycles and is mutually exclusive with an environment bearer token. No automatic tool replay after authentication errors. The current subset requires public IPv4 HTTPS on port 443, S256 and issuer identification; dynamic registration, CIMD, remote revocation and live provider interoperability are not verified or supported. See [MCP host](docs/mcp-host.md).

**Verification and limits.** A live local test used `@modelcontextprotocol/server-filesystem` 2.4.1 (16 tools) and Qwen3-1.7B Q4_K_M on llama.cpp: a file inside the allowed root was read, a sibling outside it was refused, and the model reproduced a nonce from the result. A live Streamable HTTP test used the real MCP SDK 1.32.2 on loopback. These prove those pairs, not every model, server or remote service. Brave search was not queried because no API key was available, and no live SearXNG instance was running; the SearXNG adapter was tested against a synthetic local API, and Brave package installation was verified without starting the server. Native Anthropic and Gemini tool-call adapters pass wire-fixture and protocol tests, but their production endpoints and live model compatibility were not exercised. See [MCP host notes](docs/mcp-host.md).

## Voice input and read-aloud (unreleased)

Voice is included in the unpublished v0.1.3 candidate, not in v0.1.2. See [voice setup and validation](docs/voice.md).

**Speech to text.** Open the microphone panel beside the chat input, enable local transcription, enter the service endpoint and choose Auto, English, Russian or Chinese, then save before recording. The default endpoint is `http://127.0.0.1:3792/transcribe`. Choose the managed local Whisper mode for explicit isolated installation and start/stop on Windows x64, or run a compatible LV24 voice-api service separately. The app never sends audio to lv24.by. Only explicit loopback IP addresses and `/transcribe` or `/api/voice/transcribe` are accepted; remote hosts, userinfo, query strings, fragments, proxies and redirects are refused. A take is limited to 60 seconds, the multipart request to 5 MiB and transcription to 120 seconds. **Stop and transcribe** posts the audio; **Cancel** discards it and requests cancellation of an in-flight local request. The app stores no audio, and the local service has its own data policy. The transcript is appended to the editable draft and never sent automatically. Configuration lives in `voice.json` next to `config.toml` and is disabled by default:

```json
{"enabled": true, "endpoint": "http://127.0.0.1:3792/transcribe", "language": "auto"}
```

**Read aloud.** A completed assistant answer can be read with the Web Speech API, using an installed voice that advertises `localService` and matches the answer's dominant script (Latin, Cyrillic or Han). There is no cloud fallback and no autoplay. **Stop reading** cancels the queue; a missing or silent voice is reported. Long code fences and Markdown link URLs are omitted, speech is chunked, and one answer is bounded to 32,000 characters. Changing chat or starting another turn stops playback.

**Verification and limits.** Frontend tests cover synthetic recording, cancellation, stale transcripts and local-voice fallback; three Rust voice contract tests and Clippy, lint, typecheck and build passed. Native WebView2 used synthetic `MediaRecorder` input and a local deterministic STT fixture through real Tauri IPC and Rust HTTP. The actual Whisper check used the original LV24 voice-api in an isolated Python 3.12 environment, Whisper Small, CPU INT8 and four threads; a Windows SAPI (Zira) synthetic WAV saying "This is a local test of the assistant." was transcribed through the real multipart endpoint and reproduced exactly in 2485 ms. That is one synthetic English sample, not a multilingual accuracy benchmark. **Not verified:** a physical microphone and its permission flow, speech playback through installed voices in WebView2, recognition or pronunciation quality, including real playback and microphone permission behavior. The managed Whisper flow passed the production WebView2 synthetic WebM/Opus test through real Tauri IPC.

**Local helper.** On Windows, an optional script prepares a trusted LV24 voice-api checkout in an isolated Python virtual environment:

```powershell
powershell -NoProfile -File scripts/setup_local_voice.ps1 -Source C:/path/to/lv24/voice-api -Prepare
```

`-Prepare` downloads the requirements and Whisper Small weights; later runs use the prepared environment offline. The server binds only `127.0.0.1:3792`. **Check local service** sends a bounded health request, never audio; a 503 means the model is not loaded, not that the service is ready. The app does not start the server or grant microphone permission.

## Configuration, privacy and safety

- Config precedence: `--config <FILE>` → `WIT_CONFIG_DIR/config.toml` → platform config directory (Windows: `%APPDATA%\LV24\WhatIsThis\config.toml`).
- `.what-is-this.toml` can tighten budgets and adjust permitted fields of existing providers; it cannot change endpoints/authentication or relax secret/symlink rules.
- Store keys in the OS keychain or reference `env:NAME`; use `none` for keyless loopback. Key values do not belong in config or custom headers committed to Git.
- File contents are sent to the configured provider. The default policy skips secret-looking paths, respects ignore rules and bounds context size. It cannot guarantee all secrets are detected. Review the preview and select only data you trust the provider to receive. In agent mode, the selected tool schemas/descriptions, approved arguments and explicitly released results are also sent to the model.
- Voice audio goes only to the configured literal-loopback speech service; the app stores no audio. Read-aloud uses installed local voices and makes no cloud request.
- MCP child processes run with the user's OS rights. A configured remote MCP server receives the approved tool arguments and returns results that stay behind the review gate before disclosure to the model.
- No telemetry, required account or persistent transcript. Explicit provider calls, MCP probing and calls, managed package installation, voice service requests, discovery, setup verification, model refresh and signed update checks can use the network.
- Cross-origin redirects are refused; local semantic/tokenizer and voice modes refuse proxies and redirects. Non-loopback HTTP is rejected unless explicitly allowed. No-follow file access hardening differs by OS; complete race freedom is not guaranteed.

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
pnpm --filter what-is-this-desktop bundle:windows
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
- [MCP host](docs/mcp-host.md) — in-app MCP assistant, managed packages and agent tool calls
- [Voice](docs/voice.md) — local speech-to-text, read-aloud, setup and validation
- [Desktop](docs/desktop.md) — UI, setup, privacy and updates
- [Windows menu](docs/windows-menu.md) — integration and troubleshooting
- [Architecture](docs/architecture.md) — Rust crates and data flow
- [Release signing](docs/release-signing.md) — update security
- [Validation](docs/wave5-validation.md) — evidence and residual limitations

## License

[Apache-2.0](LICENSE-APACHE).
