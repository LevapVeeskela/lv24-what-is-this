# What Is This?

Ask an LLM about your files and folders — from the terminal or from any MCP client.

`what-is-this` is a small headless tool: point it at files or directories, ask a question,
and get a streaming answer from the provider you configured (hosted APIs, local runtimes,
or any OpenAI-compatible endpoint). The same engine is also exposed as an MCP server
(`wit_ask`, `wit_list_providers`, `wit_list_models`, `wit_context_preview`) for
Claude, Codex, OpenCode and other MCP clients.

> Status: this build includes the core CLI + MCP server (v0.1.1), the Windows
> desktop chat window (`WhatIsThis.exe`, Tauri 2), the Windows 11 Explorer
> context menu (`WhatIsThis.Menu.dll` + dev-mode sparse MSIX + registry fallback)
> and signed auto-update for the CLI and the desktop app (`what-is-this update`,
> the in-app banner). macOS/Linux integrations are separate plans. See
> [Not yet included](#not-yet-included).

## Requirements

- Rust toolchain **1.95** (pinned in `rust-toolchain.toml`; `rustup` picks it up automatically).
- Network access to your provider (or a local runtime such as Ollama).
- OS keychain for API keys — or environment variables (see [API keys](#api-keys)).

## Build from source

```sh
cargo build --release
```

Binaries land in `target/release/`:

- `what-is-this` — the CLI (also serves MCP via the `mcp` subcommand).
- `what-is-this-mcp` — standalone MCP server over stdio (same tools, no CLI).

Or install the CLI with Cargo:

```sh
cargo install --path crates/wit-cli
```

Check the installation:

```sh
what-is-this --version
what-is-this config validate   # exit 0 with built-in defaults; exit 3 only when the config is invalid
```

## Setup

Interactive wizard (preset picker, base-URL prompt, key prompt, model picker):

```sh
what-is-this setup
```

Non-interactive (scripts, CI, MCP-only machines) — requires `--preset`, `--provider`
and `--model`:

```sh
# Local runtime: no key needed
what-is-this setup --preset ollama --provider ollama --model qwen3:8b --skip-verify

# Hosted provider with the key in an env var (no keychain touch)
export OPENAI_API_KEY=<your-key>
what-is-this setup --preset openai --provider openai --model gpt-4o --key-env OPENAI_API_KEY --skip-verify
```

`setup` prints exactly two lines on success (what was saved, and the next step).
Without `--skip-verify` it fetches the provider's model list to verify the model;
with it, the model is kept as-is. `--no-menu` skips refreshing the secret-free menu
cache. The success output ends with
`Next: run \`what-is-this doctor\` to verify the setup` on every platform.

### Provider presets

Built in (`setup --preset <id>`):

| Preset | Kind | Base URL | Key |
|---|---|---|---|
| `openai` | `openai_compat` | `https://api.openai.com/v1` | `env:OPENAI_API_KEY` |
| `anthropic` | `anthropic` | `https://api.anthropic.com/v1` | `env:ANTHROPIC_API_KEY` |
| `gemini` | `gemini` | `https://generativelanguage.googleapis.com/v1beta` | `env:GEMINI_API_KEY` |
| `openrouter` | `openai_compat` | `https://openrouter.ai/api/v1` | `env:OPENROUTER_API_KEY` |
| `groq` | `openai_compat` | `https://api.groq.com/openai/v1` | `env:GROQ_API_KEY` |
| `mistral` | `openai_compat` | `https://api.mistral.ai/v1` | `env:MISTRAL_API_KEY` |
| `deepseek` | `openai_compat` | `https://api.deepseek.com/v1` | `env:DEEPSEEK_API_KEY` |
| `xai` | `openai_compat` | `https://api.x.ai/v1` | `env:XAI_API_KEY` |
| `together` | `openai_compat` | `https://api.together.xyz/v1` | `env:TOGETHER_API_KEY` |
| `fireworks` | `openai_compat` | `https://api.fireworks.ai/inference/v1` | `env:FIREWORKS_API_KEY` |
| `ollama` | `openai_compat` (local) | `http://127.0.0.1:11434/v1` | none |
| `lm-studio` | `openai_compat` (local) | `http://127.0.0.1:1234/v1` | none |
| `vllm` | `openai_compat` (local) | `http://127.0.0.1:8000/v1` | none |
| `llama-cpp` | `openai_compat` (local) | `http://127.0.0.1:8080/v1` | none |
| `custom` | `openai_compat` | — (pass `--base-url`) | `env:VAR` / keyring |

Local presets need no API key. `custom` requires `--base-url <URL>` in non-interactive
mode. Only three adapter kinds exist: `openai_compat`, `anthropic`, `gemini` —
everything else is a preset over `openai_compat`.

## Ask

```sh
what-is-this ask -q "What does this project do?" .
what-is-this ask -q "Where is error handling?" src/ Cargo.toml
what-is-this ask -q "Summarize this" . --provider ollama --model qwen3:8b
```

Plain mode streams the answer text to stdout. `--json` prints exactly one JSON object
(answer, provider, model, usage, and a per-file context *summary* — never file contents):

```sh
what-is-this ask -q "What does this project do?" . --json
```

```json
{"version":1,"provider":"ollama","model":"qwen3:8b","answer":"…","usage":{"input_tokens":120,"output_tokens":45},"context":{"files":[{"path":"README.md","bytes":1200,"included_bytes":1200,"status":"included"}],"total_bytes":1200,"estimated_tokens":400,"truncated":false}}
```

Plain mode prints exactly one `warn: context: …` summary line to stderr when the
assembled context has skipped or truncated items (counts by outcome and skip reason);
`--json` prints no warning and carries the per-file details. An empty (or fully pruned)
directory, or a selection of only directly selected files that are all skipped,
exits `5` before any provider call. A missing or inaccessible selected path, and other
selection/context input errors, exit `3`. A directory that lists entries — even skipped
ones — still answers from its tree and skip reasons. Context paths are relative to
their root; with several roots each is qualified by a short root label so they stay
unique (never absolute).

## Open in the desktop app

```sh
what-is-this open src/main.rs              # chat about files in the desktop window
what-is-this open --provider ollama src/   # pick the provider for this chat
what-is-this open --settings               # open Settings instead of a chat
```

Writes a secret-free request file to `%TEMP%\what-is-this\` and launches
`WhatIsThis.exe` with `--request-file <path>` (`WIT_GUI_PATH` override,
registry `HKCU\Software\LV24\WhatIsThis\GuiPath`, else next to the CLI).
Nothing is printed on success; exits `3` with an install hint when the
desktop app is missing.

## Desktop and Explorer menu (Windows)

```sh
cargo build --release -p wit-cli -p wit-mcp -p wit-menu -p wit-update   # GUI payload first
pnpm --filter what-is-this-desktop tauri build            # NSIS installer (current user)
```

The installer bundles `WhatIsThis.exe`, `what-is-this.exe`,
`what-is-this-mcp.exe`, `wit-menu-open.exe` (GUI-subsystem fallback launcher),
`wit-update-helper.exe` (detached apply helper), `WhatIsThis.Menu.dll` and
`packaging/windows/msix/*`, and writes the HKCU registry fallback (localized
title) on install — no elevation. The top-level
Windows 11 menu stays opt-in (one-time Developer Mode for the dev path, or a
signed package):

```powershell
what-is-this menu install --dev --external-dir target\release  # dev top-level
what-is-this menu status                                       # installed/top-level(+probe)/fallback/cache/gui
what-is-this menu uninstall                                    # package → verbs → cache
```

Restart Explorer once if the item does not appear immediately
(`Stop-Process -Name explorer -Force`). Full guide: `docs/desktop.md`,
`docs/windows-menu.md`, `packaging/windows/README.md`.

## Providers and config

```sh
what-is-this providers list            # id, kind, label, model, key state (never values)
what-is-this providers models ollama   # cached model ids; --refresh refetches
what-is-this providers test ollama     # reachability; --chat sends a test prompt
```

```sh
what-is-this config path               # print the config file path (works when broken)
what-is-this config show               # merged config as TOML (no validation)
what-is-this config get context.max_files
what-is-this config set context.max_files 500
what-is-this config validate           # exits 3 with a reason when invalid
```

Config file resolution: `--config <FILE>` > `WIT_CONFIG_DIR` (`<dir>/config.toml`) >
platform config dir (`%APPDATA%\LV24\WhatIsThis\config.toml` on Windows).
A `.what-is-this.toml` in the nearest ancestor is merged **on top of** that file,
but it is deliberately limited: it may choose an existing `default_provider`,
override an existing provider's `label`, `model`, `context_window` and
`max_output_tokens`, and only **tighten** context budgets (`extra_ignore` adds
entries). It cannot add or re-point a provider (`kind`, `base_url`, `headers`),
carry `api_key`, or relax `skip_secret_files`, `follow_symlinks` or `use_gitignore`.
`config show` and `doctor` name the applied overlay file.

**A repository cannot redirect your key.** Project files cannot change provider
endpoints or auth, and provider requests refuse cross-origin redirects, so
`Authorization`, `x-api-key`, `x-goog-api-key` and custom headers are never
forwarded to another host. Secret-file and symlink protections can only be
loosened in your own user config.

## Doctor

```sh
what-is-this doctor            # config, project overlay, providers, keys, keychain/menu state
what-is-this doctor --network  # additionally fetches each provider's model list
```

`ok:` / `warn:` / `fail:` lines on stdout; a broken keychain is a warning
(use `env:NAME` keys instead), never a failure. Exit `0` when usable, `3` on
config/key problems, `4` when `--network` finds an unreachable provider.

## Updates

```sh
what-is-this update            # report only (same as --check)
what-is-this update --yes      # download, verify and apply
what-is-this update --rollback # restore the *.previous files
what-is-this update --channel beta
```

Releases are published on GitHub Releases from `v*` tags with a signed
`release.json`; selection is by semantic version (`stable` skips prereleases,
`beta` accepts them). Only a manifest signed by a key embedded in the build is
trusted, and every artifact's SHA-256 is verified before it is staged. Ordinary
commands run a notify-only check at most once per 24 h (3 s timeout, 30 min
backoff after a failure); `WIT_NO_UPDATE=1` disables it.

The release public key is embedded in `TRUSTED_RELEASE_KEYS`; the private seed
stays in the Actions secret and never in the repository - see
`docs/release-signing.md`.

The desktop app checks for updates at launch under the same 24 h lock and shows
a banner when a newer signed release is available. **Install and restart**
downloads and verifies the `gui` asset, applies the desktop bundle and
relaunches the app. `[update] check = false` or truthy `WIT_NO_UPDATE` also
suppress the launch check; an explicit `what-is-this update` still runs. If a
file is held by a running process (an MCP server, the Explorer surrogate or the
app itself), the detached `wit-update-helper.exe` retries for up to 120 s; a
failed apply leaves the current build in place and keeps the `.previous` copies
for `update --rollback`. `what-is-this update --yes` applies the `cli` asset
in-process: if an MCP server holds a CLI binary, that apply fails and restores
the current build, so use the app's banner on a desktop install.

## API keys

API keys are **never** stored in `config.toml`, logs, the menu cache or MCP output.
`config.toml` holds only a reference:

```toml
[providers.openai]
api_key = "keyring"            # OS keychain, service by.lv24.what-is-this
# api_key = "env:OPENAI_API_KEY"  # or: read from an environment variable
# api_key = "none"                # local runtimes that need no key
```

- `keyring` (default for hosted presets): read from the OS keychain at use time.
- `env:NAME`: read from the process environment at use time; the value is never printed
  (commands show `env:NAME` as the key state, never the secret).
- Never commit keys, never paste them into chat; examples use `env:NAME`/`<your-key>`.
- A GUI or service launched from Explorer/the OS may not see variables exported in a
  terminal: for the CLI and MCP, env keys work; `doctor` reports
  `env var not visible to this process` when one is missing.
- `WIT_KEYRING_DISABLED=1` disables keychain access: reads resolve to no key and
  `setup --api-key-stdin` refuses to store one. It is a **test/CI seam**, not a user
  feature — never set it in production.
- Plain HTTP is rejected for non-loopback hosts unless the provider sets
  `allow_insecure_http = true` (trusted private networks only; prefer HTTPS).

## MCP clients

Point your client at the `mcp` subcommand (or the standalone `what-is-this-mcp`
binary, which takes only `--config <FILE>`). Stdout is protocol-only; diagnostics go
to stderr. Four tools: `wit_ask`, `wit_list_providers`, `wit_list_models`,
`wit_context_preview` (see `docs/mcp.md` for exact schemas). All are read-only except
the model-list cache that `wit_list_models` refreshes.

Claude Code (`.claude.json` / MCP settings):

```json
{"mcpServers":{"what-is-this":{"command":"C:\\path\\to\\what-is-this.exe","args":["mcp"]}}}
```

Claude Desktop (`claude_desktop_config.json`): same `mcpServers` object.

OpenCode (`opencode.json`):

```json
{"mcp":{"what-is-this":{"type":"local","command":["C:\\path\\to\\what-is-this.exe","mcp"]}}}
```

Codex (`config.toml`):

```toml
[mcp_servers.what-is-this]
command = "C:\\path\\to\\what-is-this.exe"
args = ["mcp"]
```

On macOS/Linux use the forward-slash binary path. A headless `what-is-this setup` is
enough for an MCP-only machine — no GUI install needed.

## Privacy

- Selected file contents are sent to the provider you configured so it can answer.
  There is no other network traffic (except an explicit `--network`/`--refresh`/setup
  verification fetch, or the provider call itself).
- Secret-looking files (`.env`, `*.pem`, keys, `.aws/`, …) are **skipped by default**
  (`[context] skip_secret_files = true`) and listed with a reason — a project overlay
  cannot disable this. But treat the selection as public to the provider anyway, and
  review `--json` context summaries before sharing them.
- Keys never leave the machine except to the provider's API; key values never appear in
  stdout, logs or MCP results (presence only: `keyring`, `env:NAME`, `missing`, …).
- No telemetry, no accounts, no history persistence.

## Not yet included

- **MSIX and code signing** — the Windows installers and binaries are unsigned in
  this build; SmartScreen warnings are expected until a certificate is in place.
  The top-level Explorer menu still needs a signed sparse package, and the
  updater does not publish or re-register a signed MSIX after an update: that
  step waits on the owner's certificate. Until then an update replaces the
  binaries; the package identity and its `msix/` payload are not part of it.
- **macOS / Linux integrations** — Quick Action / file-manager scripts, and the
  macOS release runner (deferred to phase 2 by the CI cost policy).

Details live in `docs/superpowers/specs/2026-11-29-what-is-this-design.md`.

## Docs

- `docs/cli.md` — every command, flag and exit code.
- `docs/mcp.md` — MCP tool schemas and client config.
- `docs/desktop.md` — chat, settings, wizard, updates, localization, request-file/single-instance, privacy.
- `docs/windows-menu.md` — top-level vs fallback, Developer Mode/UAC, install/status/uninstall, localization, troubleshooting.
- `docs/release-signing.md` — release keys, `release.json`, the GitHub release workflow and updater policy.
- `docs/architecture.md` — crates, layering, data flow.

## License

Licensed under `Apache-2.0`. See `LICENSE-APACHE`.
