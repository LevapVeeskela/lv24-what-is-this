# Architecture (headless core)

Concise mirror of spec §7 (`docs/superpowers/specs/2026-11-29-what-is-this-design.md`).
The spec is the authority; this note summarizes what the headless build implements.

## Workspace crates

```
Cargo.toml                    # workspace (resolver 3, Rust 1.95, MIT OR Apache-2.0)
crates/
  wit-core/                   # config, secrets, context, providers, chat, menu cache
  wit-cli/                    # bin: what-is-this (setup/config/providers/doctor/ask/mcp)
  wit-mcp/                    # lib + bin: what-is-this-mcp (same tools as `what-is-this mcp`)
```

Only the headless crates exist in this build. The desktop app (Tauri 2), the Windows
menu DLL (`wit-menu`), the updater (`wit-update`) and the macOS/Linux integrations are
separate plans — the only integration surface the core publishes for them today is the
secret-free `menu-cache.json` (schema version 1).

## Layering

```
CLI (wit-cli) ──────┐
MCP server (wit-mcp) ├─► wit-core (config · secrets · context · providers · chat · menu)
```

`wit-core` owns all logic; `wit-cli` and `wit-mcp` are thin clients over it.
Neither client duplicates provider resolution, key lookup, context assembly, loopback
detection or exit/error mapping — the shared helpers live in `wit-cli::commands::common`
(CLI) and `wit-mcp::tools` (MCP), both delegating to `wit-core`. `#![forbid(unsafe_code)]`
holds workspace-wide.

## Config and secrets

- `config::model` — strict TOML model (`deny_unknown_fields`); whole missing tables
  fill from `Default`, individual fields inside a present table are required, so a
  partial table never silently resets the rest.
- `config::load` — layered load: `--config` file / `WIT_CONFIG_DIR` / platform dirs
  (Windows `%APPDATA%\LV24\WhatIsThis`, cache `%LOCALAPPDATA%\LV24\WhatIsThis`) plus a
  nearest-ancestor `.what-is-this.toml` project overlay (provider/model/context only —
  never keys, UI or menu). Atomic writes (temp file + rename).
- `config::validate` — fail-fast rules: version 1, provider-id charset `[a-z0-9_-]`,
  base-URL scheme (`https` anywhere; plain `http` only for loopback hosts), non-empty
  model, `context_window > max_output_tokens`, no reserved header overrides, valid
  `env:NAME` references, dangling `default_provider` rejected.
- `secrets` — keychain abstraction over the `keyring` crate (service
  `by.lv24.what-is-this`, account = provider id), mockable trait. `ApiKeySource`
  serializes exactly as `"none"` / `"keyring"` / `"env:NAME"`. Values are resolved at
  use time and never logged, cached or printed — only presence (`has_key`) is exposed.
- `menu` — builds the secret-free shell-menu cache from the merged config: schema
  version, UI locale, localized titles (en `What is this?`, ru `Что это?`,
  zh-CN `这是什么？`, plus Settings/Setup entries), one `{id, label, model}` entry
  per provider sorted by id. No base URLs, key sources, secrets or paths ever enter it.

## Provider adapters

One adapter per `ProviderKind` (`openai_compat`, `anthropic`, `gemini`); everything
else is data — the 15 built-in presets in `providers::preset` (OpenAI, Anthropic,
Gemini, OpenRouter, Groq, Mistral, DeepSeek, xAI, Together, Fireworks, Ollama,
LM Studio, vLLM, llama.cpp server, Custom). Local presets use loopback base URLs and
`api_key = "none"`. Adapters expose `list_models` (cached 24 h in `models-cache.json`)
and streaming `stream_chat` (SSE parsers per adapter, 15 s CLI timeout, errors after
partial output go to stderr with the mapped exit code).

## Context assembly

`context::walk` (selection → classified files: text/binary/secret/ignored/symlink/
unreadable, honoring `.gitignore` unless disabled, plus built-in skips for `.git`,
`node_modules`, `.venv`, `target`, `dist`, `build`) → `context::budget` (effective
budget = `context_window − max_output_tokens − 1024` reserve at 3 bytes/token, capped
by `max_total_bytes`; no window means byte caps only) → `context::render` (manifest
+ sorted tree + one fenced block per file, truncated at line boundaries with markers;
every skip/truncation reported with a reason). `chat` wraps the bundle with a system
prompt that marks file contents as untrusted data.

Only summaries cross the CLI/MCP boundary: per-file `{path, bytes, included_bytes,
status}`, totals and `truncated`. `ContextBundle::text` (the full prompt) is never
serialized — agents must not pay for the files twice. Exit `5` (`NoUsableContext`)
only when every selected item was skipped.
