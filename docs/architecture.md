# Architecture (headless core)

Concise mirror of spec §7 (`docs/superpowers/specs/2026-11-29-what-is-this-design.md`).
The spec is the authority; this note summarizes what the headless build implements.

## Workspace crates

```
Cargo.toml                    # workspace (resolver 3, Rust 1.95, Apache-2.0)
crates/
  wit-core/                   # config, secrets, context, providers, chat, menu cache
  wit-cli/                    # bin: what-is-this (setup/config/providers/doctor/ask/mcp/update)
  wit-mcp/                    # lib + bin: what-is-this-mcp (same tools as `what-is-this mcp`)
  wit-update/                 # signed release.json, channels, staging, apply/rollback, daily check,
                              #   wit-update-helper bin (detached Windows apply retry)
  wit-release-tools/          # maintainer bin: keygen, manifest, sign, verify
```

The updater (`wit-update`) is shared by the CLI and the desktop backend and is
independent of `wit-core`: it only needs the staged directory and the directory
holding the running executable. The macOS/Linux integrations remain separate
plans — the integration surface is the CLI itself.

## Layering

```
CLI (wit-cli) ────────┐
MCP server (wit-mcp)  ├─► wit-core (config · secrets · context · providers · chat · menu)
GUI (apps/desktop) ───┘

CLI + GUI ──► wit-update (signed release.json, staging, apply/rollback, shared check lock)
```

`wit-core` owns the logic; `wit-cli` and `wit-mcp` are clients over it. Both currently
carry small policy wrappers (provider selection, key-state mapping, stream collection)
that are duplicated between `wit-cli::commands::common` and
`wit-mcp::tools`; they must be hoisted into `wit-core` before the desktop client
becomes a third copy. Loopback detection and SSE transport are already shared. `#![forbid(unsafe_code)]` holds workspace-wide.

## Config and secrets

- `config::model` — strict TOML model (`deny_unknown_fields`); whole missing tables
  fill from `Default`, individual fields inside a present table are required, so a
  partial table never silently resets the rest.
- `config::load` — layered load: `--config` file / `WIT_CONFIG_DIR` / platform dirs
  (Windows `%APPDATA%\LV24\WhatIsThis`, cache `%LOCALAPPDATA%\LV24\WhatIsThis`) plus a
  nearest-ancestor `.what-is-this.toml` project overlay. It may choose an existing
  `default_provider` and tune an existing provider (`label`, `model`, `context_window`,
  `max_output_tokens`), but cannot set `kind`, `base_url`, `headers`, `api_key` or define
  new providers. Context values may only tighten: lower `max_file_bytes`,
  `max_total_bytes`, `max_files` or `max_context_tokens`; `follow_symlinks` stays
  `false`, `skip_secret_files`/`use_gitignore` stay `true`; `extra_ignore` adds entries.
  Never keys, UI or menu. Atomic writes (temp file + rename).
- `config::validate` — fail-fast rules: version 1, provider-id charset `[a-z0-9_-]`,
  base-URL scheme (`https` anywhere; plain `http` only for loopback hosts unless the
  provider opts in with `allow_insecure_http = true` for a trusted private network), no userinfo,
  query or fragment in `base_url` (credentials never live in config), non-empty
  model, `context_window > max_output_tokens`, no reserved header overrides, valid
  `env:NAME` references, dangling `default_provider` rejected.
- `secrets` — keychain abstraction over the `keyring` crate (service
  `by.lv24.what-is-this`, account = provider id), mockable trait. `ApiKeySource`
  serializes exactly as `"none"` / `"keyring"` / `"env:NAME"`. Values are resolved at
  use time and never logged, cached or printed — only presence (`has_key`) is exposed.
- `menu` — builds the secret-free shell-menu cache from the merged config: schema
  version, resolved UI locale, `enabled`/`show_settings_item`, localized titles
  (en `What is this?`, ru `Что это?`, zh-CN `这是什么？`, plus Settings/Setup entries),
  and one `{id, label, model, has_key}` entry per provider sorted by id
  (`has_key` means usable: a key is present or the provider is a keyless local server).
  No base URLs, key sources, secrets or paths ever enter it.

## Updates

`wit-update` is shared by the CLI and the desktop backend. It verifies the
signed `release.json`, selects the asset kind for the running build (`cli` for a
CLI-only install, `gui` for the desktop bundle via
`Updater::with_asset_kind` with `AssetKind::Gui`), stages the archive, checks its
SHA-256 again before unpacking, and applies or rolls back under one per-install
`apply.lock`. On Windows the desktop path hands the staged archive to a
detached `wit-update-helper.exe`, which retries files held by a running process
for up to 120 s and relaunches the GUI on success; the CLI path applies
in-process. An apply that returns an error restores the pre-apply directory. The
CLI daily check and the GUI launch check share `last-check.json` and the
single-flight lock;
`[update] check = false` or truthy `WIT_NO_UPDATE` suppresses both, while an
explicit `update` still runs. A signed MSIX is not part of the update yet (see
`docs/release-signing.md`).

## Provider adapters

One adapter per `ProviderKind` (`openai_compat`, `anthropic`, `gemini`); everything
else is data — the 15 built-in presets in `providers::preset` (OpenAI, Anthropic,
Gemini, OpenRouter, Groq, Mistral, DeepSeek, xAI, Together, Fireworks, Ollama,
LM Studio, vLLM, llama.cpp server, Custom). Local presets use loopback base URLs and
`api_key = "none"`. Adapters expose `list_models` (cached 24 h in `models-cache.json`)
and streaming `stream_chat` (SSE parsers per adapter with a 4 MiB per-event buffer
cap; the shared client uses a 10 s connect timeout and a 120 s idle read timeout, with
no transport total deadline so long generations are not cut off. The CLI wraps model
listing and the one-shot `providers test --chat` call in a 15 s timeout and adds a
30-minute outer backstop to a collected `ask` stream; MCP inherits the shared idle read
timeout and has no separate deadline. Errors after partial output go to stderr with the
mapped exit code.)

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
status}`, totals and `truncated`. `ContextBundle::text` (the full prompt) is skipped
by serde and redacted in `Debug`, so agents must not pay for the files twice. Exit `5`
(`NoUsableContext`) when no inlinable content remains (e.g. only directly selected
secret or binary files); a selected directory stays usable through its tree and skip
reasons even when every file inside it was skipped.

## Wave 5 runtime extensions

Core exposes walk_cancellable and assemble_cancellable with a cancellation
predicate. The original entry points use a never-cancel predicate and preserve
default behavior. MCP request lifetime and desktop session epochs drive the
checks. Optional path ranking runs on classified metadata, without reading
file bodies. Model-list GET requests may retry once on selected transient
statuses or a connection failure; Retry-After is honored only up to two
seconds. Chat POSTs are never automatically retried or rerouted.


## Bounded classification (Wave 5 stage 3)

Directory enumeration retains the original ignore walker. Classification
processes bounded batches in up to four participants (caller plus three
auxiliary workers leased globally within the process). It joins in chunk
order before final deterministic sorting and canonical deduplication. A
one-slot cache reuses only compiled exact-key extra-ignore matchers and an
immutable compiled secret matcher. No file-body or mtime-only cache is used.


## Provider and machine-output hardening

Loopback locality uses parsed HTTP(S) URLs. Loopback provider requests bypass
automatic proxies. A contended model-cache lock is retried for approximately
500 ms, then caching is skipped rather than blocking a fresh result.
CLI and MCP validate opening messages against the desktop input-budget
estimate. NDJSON forwards answer deltas without accumulating a second copy
of the answer; successful completion requires the adapter's Done event and
successful task completion. MCP keeps its text compatibility representation
alongside structured object results.


## Verified prefix index and regular-file handles

The optional relevance pass re-reads up to 256 eligible files (up to 128 KiB
per file, 8 MiB total) under current classification/policy checks. A SHA-256 match
allows reuse of bounded keyed token hashes from the previous in-memory
snapshot; deleted, renamed, excluded and changed prefixes are not reused.
No raw content is cached, no index is written to disk, and final prompt
assembly still reads current bytes. This is lexical ranking, not semantic
embedding retrieval. ContentIndex can also be caller-owned.

Sniffing, ranking and prompt assembly share a regular-file open helper.
Unix uses O_NONBLOCK and, when following is disabled, O_NOFOLLOW. Windows
uses OPEN_REPARSE_POINT and rejects reparse handles in non-follow mode.
The opened handle must be regular. These checks do not establish a
race-free chain of ancestor handles; the residual TOCTOU risk remains.


Model-list cache entries now carry a non-secret scope digest of adapter kind,
base URL, configured key source and whether a key was resolved. Legacy
unscoped entries are misses and a changed endpoint never receives stale
fallback from the old scope. Custom-header configurations bypass disk model
caching. Key rotation within the same source requires refresh; neither raw
keys nor credential-derived hashes are persisted.


## Local inference utilities and ancestor checks

The semantic path uses verified lexical candidates, up to 32 non-direct
text prefixes of 2048 bytes, one local embedding batch, normalized cosine
ranking and reciprocal rank fusion (lexical:semantic weights 1:2). No vector/body persistence. A
single-model llama.cpp-compatible server may explicitly supply template
and tokenizer counts. This does not make unrelated gateway tokenizers
exact. Extractive compaction adds older verbatim excerpts only within
remaining estimated budget.

The shared wit-contract regular-file boundary now covers launch-request
and core file reads. Unix uses safe rustix descriptor-relative openat
with nofollow for each component. Windows holds non-reparse ancestor
handles without delete sharing while opening the final file. Parent
traversal is rejected in no-follow mode; explicitly followed paths remain
subject to the existing secret policy. Windows reparse mutation and
concurrent writes/renames are not claimed race-free.
