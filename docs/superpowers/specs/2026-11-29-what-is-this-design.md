# What Is This? — design

Date: 2026-11-29
Status: draft for owner approval
Repo (planned): `lv24-what-is-this`, workspace folder `C:\0project\lv24-what-is-this\main`

## 1. Intent

Right-click files or folders in the OS file manager, choose **What is this?**, and get a small
chat window where the selected items are already attached as context. The user can ask any
question about them and continue the conversation with the provider's default model.

Providers are chosen during setup and can be changed in Settings or in config files. The app
supports hosted providers, local runtimes and arbitrary OpenAI-compatible endpoints. If more
than one provider is enabled, the menu entry becomes a submenu whose children are the providers;
picking one opens the chat with that provider's default model.

Open source, no telemetry, keys in the OS keychain. Components: core, CLI, MCP server, desktop
app, and per-OS shell integrations.

## 2. Goals

- One-click context-menu entry for files and folders on Windows 11 (top-level menu), with a
  legacy-menu fallback.
- The same chat experience on macOS and Linux in later phases, reusing the same core.
- Provider setup at install/first run: presets for hosted, local and custom endpoints; multiple
  providers; per-provider default model.
- Submenu per provider when more than one is enabled, plus a Settings entry.
- Small, fast chat window: streaming answers, markdown, cancel, new chat.
- Settings UI (gear) covering everything that config files can set.
- CLI and MCP server on top of the same core.
- Reproducible, vulnerability-checked builds (lockfiles, `cargo deny`, `pnpm audit`, Renovate).
- Signed auto-update from GitHub Releases with channels and rollback, mirroring the lv24-brain
  updater.
- UI and context menu localized in English, Russian and Simplified Chinese (zh-CN).
- Public, documented, Apache-2.0.

## 3. Non-goals (v1)

- No file editing, no code actions, no "apply patch" — read-only Q&A.
- No background indexing, embeddings, vector store or RAG. The context is the selection only.
- No cloud sync, accounts, telemetry, analytics or crash reporting.
- No mobile apps.
- No chat history persistence; sessions live in memory and die with the window. One window,
  one session: a new selection replaces the previous chat (see §10).
- No background folder menu (`Directory\Background`) in v1; files and folders only.
- No Finder Sync extension or Nautilus C extension in the first macOS/Linux cut; those use
  Quick Actions / file-manager scripts first.

## 4. Anti-goals

- Sending anything without an explicit user action and a visible context summary.
- Storing API keys in plaintext config, logs, the shell-menu cache or the brain.
- Blocking Explorer's UI thread; a slow provider must never make the menu hang.
- Shipping a menu entry that silently changes provider/model behind the user's back.
- A "universal" abstraction that hides provider-specific behaviour users care about (base URL,
  model list, local vs cloud).

## 5. Constraints and findings

- **Windows 11 top-level menu requires package identity.** Only commands registered through
  `windows.fileExplorerContextMenus` and implemented with `IExplorerCommand` appear in the new
  menu. Unpackaged apps get identity through a **sparse MSIX** (`uap10:AllowExternalContent`,
  install with `Add-AppxPackage -ExternalLocation`). Legacy `IContextMenu`/registry verbs are
  demoted to **Show more options**. Source: Microsoft Learn, "Add a File Explorer context menu
  command to a packaged desktop app" (updated 2026-07).
- The handler is a **native DLL** (`com:SurrogateServer`, STA) loaded by Explorer's surrogate;
  menu-building methods must be fast and must not do network or heavy file IO.
- MSIX packages must be **signed**, and the certificate subject must match `Publisher`. Without
  a certificate, only loose-manifest registration on a Developer Mode machine works. This is a
  release gate, not a coding blocker.
- **macOS** has no top-level Finder context menu for normal apps. First cut: a Services/Quick
  Action workflow that calls the CLI. A Finder Sync extension is a later phase.
- **Linux** has no cross-desktop API. First cut: Nautilus script, Dolphin service menu, Thunar
  custom action, all calling the CLI.
- Tauri v2 (stable, currently 2.13) is the desktop shell; Tauri 3 is alpha and is not used.
  Custom `Info.plist` merging is supported for the future macOS phase.
- Toolchain on the owner machine: Rust 1.95, Node 24, pnpm 12, git 2.53.

## 6. Approaches considered

### 6.1 Language / process split

| Option | Trade-off | Verdict |
|---|---|---|
| **Rust workspace + Tauri (chosen)** | One toolchain; core shared by CLI, MCP and the Tauri backend in-process; no IPC protocol to version; smallest binaries | Chosen |
| Go core + Tauri shell | Two toolchains; either duplicate provider/context logic or add a local HTTP/IPC daemon; more moving parts for a small tool | Rejected |
| Electron + TypeScript core | Heaviest runtime and memory; native Windows COM DLL still required in C++/Rust; no benefit | Rejected |

Go is not used: Tauri already brings Rust, and a second runtime would buy nothing but an IPC
boundary. The owner listed Go/Rust/Tauri as the acceptable stack; this design takes the Rust +
Tauri path and records it as a call.

### 6.2 Windows menu integration

| Option | Trade-off | Verdict |
|---|---|---|
| **Sparse MSIX + `IExplorerCommand` DLL (chosen)** | Real Windows 11 top-level menu, dynamic provider submenu, crash-isolated surrogate; needs signing for distribution and a per-arch DLL | Chosen |
| Registry verbs only | No signing, trivial; but on Windows 11 it lives under "Show more options", which is not what the owner asked for | Kept as fallback |
| Full MSIX app package | Replaces the normal installer, restricts file access, bigger migration | Rejected |

### 6.3 Chat surface

| Option | Trade-off | Verdict |
|---|---|---|
| **Tauri window (chosen)** | Native window, tray/global shortcuts possible later, small bundle, direct access to core | Chosen |
| Local web UI in the browser | No native shell, awkward window handling, port/CSRF surface | Rejected |

## 7. Architecture

```
Explorer / Finder / Nautilus
        │  selection
        ▼
shell integration (per OS)  ──request.json──►  desktop app (Tauri + React)
        │                                            │
        │                                     wit-core (in-process)
        │                                            │
        └──────────────► CLI (what-is-this) ──────────┤
                                                     ├─ config + keychain
                                                     ├─ context builder
                                                     └─ provider adapters ──► LLM APIs
                              MCP server (stdio) ────┘
```

Single Rust workspace. `wit-core` owns config, secrets, context building, provider adapters and
chat streaming. The CLI, the MCP server and the Tauri backend are thin clients of `wit-core`.
The Windows menu DLL is the only component that does not link `wit-core`: it reads a small,
secret-free cache file and spawns the GUI.

### 7.1 Repository layout

```
main/
  Cargo.toml                  # workspace
  rust-toolchain.toml         # pinned stable
  deny.toml                   # advisories, licenses, sources, bans
  crates/
    wit-core/                 # config, keychain, context, providers, chat
    wit-update/               # release check, signature, stage, apply, rollback
    wit-cli/                  # bin: what-is-this
    wit-mcp/                  # lib + bin: what-is-this-mcp
    wit-menu/                 # Windows-only cdylib: IExplorerCommand
    wit-release-tools/        # maintainer keygen/sign (not shipped)
  apps/desktop/
    src/                      # React 19 + TS + Vite
    src-tauri/                # Tauri 2 shell, commands, single instance
  packaging/
    windows/msix/             # AppxManifest.xml, build + dev-cert scripts
    windows/nsis/             # installer hooks
    macos/                    # Quick Action workflow (phase 2)
    linux/                    # Nautilus/Dolphin/Thunar scripts (phase 3)
  docs/                       # ADRs, architecture, specs
  .github/workflows/ci.yml
```

### 7.2 Crates and responsibilities

- `wit-core`
  - `config`: layered TOML config, validation, atomic writes.
  - `secrets`: keychain abstraction (`keyring` crate) with env fallback; mockable trait.
  - `providers`: `openai_compat`, `anthropic`, `gemini` adapters; model listing; streaming chat.
  - `context`: selection → tree + text blocks with budgets, binary detection, ignore rules.
  - `menu`: builds the secret-free menu cache from config.
  - `chat`: session state, message assembly, cancellation.
- `wit-update`: GitHub release lookup, signed-manifest verification, staging, atomic apply,
  rollback and the shared daily-check state; used by the CLI and the Tauri backend.
- `wit-release-tools`: maintainer-only `keygen` and `sign` for `release.json`.
- `wit-cli` (`what-is-this`): setup wizard, `ask`, `open`, `providers`, `config`, `menu`,
  `update`, `mcp`, `doctor`.
- `wit-mcp`: stdio MCP server (Rust SDK `rmcp`) exposing read-only tools.
- `wit-menu`: COM DLL implementing `IExplorerCommand` and `EnumSubCommands`.
- `apps/desktop/src-tauri`: Tauri commands, window lifecycle, single-instance forwarding,
  streaming events to the UI.
- `apps/desktop/src`: React UI (chat + settings + first-run wizard).

### 7.3 Context-menu flow (Windows)

1. Explorer loads `WhatIsThis.Menu.dll` in a surrogate (STA).
2. `GetTitle` → localized "What is this?" (`[ui].locale`: en, ru, zh-CN), icon from the DLL/app.
3. `GetState` → always enabled. Zero providers is not a dead item: the root becomes
   "What is this? — Set up…" and `Invoke` opens the setup wizard. Providers with a missing key
   stay visible but disabled, next to an enabled "Settings…" child.
4. One usable provider → the root command is invoked directly. More than one → `EnumSubCommands`
   returns one child per provider (`<label> · <model>`), a separator, and "Settings…".
5. `Invoke` collects the selected filesystem paths, writes a request JSON to
   `%TEMP%\what-is-this\<uuid>.json` (provider id, paths, settings flag), and spawns the GUI
   detached. No network, no config parsing, no keychain access in the DLL. This request file is
   the canonical launch contract; `open <paths>` and `open --request-stdin` build the same JSON.
6. The GUI (or a running instance, via the Tauri single-instance plugin) reads and deletes the
   request file, opens the chat with the provider preset.

The DLL reads `%LOCALAPPDATA%\LV24\WhatIsThis\menu-cache.json` (providers, localized labels,
models; < 64 KB) and re-checks its mtime on each menu build. No secrets, no paths, no history
in it.

### 7.4 CLI surface

```
what-is-this setup                 # interactive provider wizard (TUI)
what-is-this ask [opts] <paths>... -q "question"
what-is-this open [--provider ID] [--settings] <paths>...
what-is-this providers list|models|test <id>
what-is-this config path|show|get|set|validate|edit
what-is-this menu install|uninstall|status [--dev]
what-is-this update [--check|--yes|--rollback] [--channel stable|beta]
what-is-this mcp                   # stdio MCP (same binary)
what-is-this doctor                # config, keychain, provider reachability, menu state
```

`ask` streams to stdout; `--json` emits a stable machine contract and no warning. Plain
`ask` prints exactly one `warn: context:` summary line to stderr — counts by outcome and skip
reason, then `use --json for per-file details` — when the assembled context has skipped or
truncated items; stdout stays answer-only. `config show` and `doctor` name the applied
`.what-is-this.toml` when a project overlay is in effect. Exit codes: 0 ok, 2 usage, 3 config
or selection/context input error (including a missing or inaccessible selected path),
4 provider/network, 5 no usable context (an empty or fully pruned directory, or a selection of
only directly selected files that are all skipped).

**Standalone distribution.** The CLI and MCP server never require the GUI or the MSIX. They ship
as per-OS/per-arch archives (`what-is-this-<version>-<os>-<arch>.zip` with `what-is-this` and
`what-is-this-mcp`) and are installable with `cargo install --path crates/wit-cli`. They read and
write the same user config and keychain entries, so a headless `what-is-this setup` is enough
for an MCP-only user on any OS; on Windows the GUI installer additionally ships both binaries.

### 7.5 MCP surface

Read-only tools, stable English JSON:

- `wit_ask` — `{paths, question, provider?, model?}` → `{answer, provider, model, context}`
  where `context` is a **summary** (files included/skipped, bytes, estimated tokens, truncation,
  per-file reasons, root-relative paths unique across roots), never the assembled file contents —
  agents must not pay for the files twice.
- `wit_list_providers` → `{id, kind, label, default_model, has_key, local}[]`
- `wit_list_models` — `{provider}` → model ids (cache first, live fetch on miss/expiry)
- `wit_context_preview` — `{paths}` → manifest and per-file include/skip reasons; every path is
  root-relative and unique across the selection. A multi-root selection qualifies each path with
  a short root label (` (2)` on residual collisions); paths are never absolute.

No config mutation and no key values through MCP in v1: keys are resolved in memory only to
call the provider, and `wit_list_models` may rewrite the model-list cache.

Implementation note: the context core fixes the path-attribution contract now; the MCP wiring
for the preview manifest/root list and path caps lands in the MCP integration wave (wave 2).

## 8. Configuration and secrets

User config (TOML) lives in the platform config dir (`directories` crate):
Windows `%APPDATA%\LV24\WhatIsThis\config.toml`, macOS
`~/Library/Application Support/by.lv24.what-is-this/`, Linux `~/.config/what-is-this/`.

```toml
version = 1
default_provider = "ollama"

[context]
max_file_bytes = 131072      # 128 KiB
max_total_bytes = 1048576    # 1 MiB
max_files = 500
max_context_tokens = 64000   # optional cap below the provider window
use_gitignore = true
follow_symlinks = false
skip_secret_files = true     # .env, *.pem, id_rsa*, credentials, ...
extra_ignore = [".git", "node_modules", ".venv", "target", "dist", "build"]

[ui]
locale = "system"            # system | en | ru | zh-CN
theme = "system"

[menu]
enabled = true
show_settings_item = true

[update]
channel = "stable"           # stable | beta
check = true                 # daily notify-only background check

[providers.ollama]
kind = "openai_compat"
label = "Ollama (local)"
base_url = "http://127.0.0.1:11434/v1"
model = "qwen3:8b"
api_key = "none"             # none | keyring | env:OPENAI_API_KEY
context_window = 32768       # tokens; preset default, user-editable
max_output_tokens = 4096

[providers.openai]
kind = "openai_compat"
label = "OpenAI"
base_url = "https://api.openai.com/v1"
model = ""                   # chosen in setup
api_key = "keyring"
context_window = 128000
max_output_tokens = 4096
```

- Secrets never live in TOML. `api_key = "keyring"` reads the OS keychain (service
  `by.lv24.what-is-this`, account = provider id); `env:NAME` reads an env var. If the keychain
  is unavailable, setup warns and env-only mode is allowed. The GUI is normally launched from
  Explorer, so it does **not** see variables exported in a terminal: env keys are reliable for
  CLI/MCP, and the settings UI and `doctor` say "env var not visible to this process" when they
  are missing. The settings UI recommends the keychain for the GUI.
- Model lists are fetched live on explicit actions (setup, settings refresh, chat model
  switcher opened) through the adapter's `list_models`, and cached in
  `%LOCALAPPDATA%\LV24\WhatIsThis\models-cache.json` with a 24 h TTL. On failure the cache is
  used; with no cache the UI falls back to manual model entry. The menu submenu label always
  uses the configured default model and never performs network IO.
- **Provider transport.** Provider HTTP clients use a 10 s connect timeout and a 120 s idle
  read timeout; a stalled stream fails with a provider error instead of hanging. The transport
  has no total timeout, so legitimate long generations are not cut off; the CLI adds a
  30-minute outer backstop to a collected `ask` stream, and the CLI's model listing and
  reachability checks keep their 15 s bound. A redirect to a different origin (scheme, host or
  port) is refused, so `Authorization`, `x-api-key`, `x-goog-api-key` and user headers are
  never forwarded; response-body and streamed-answer sizes stay capped.
- Precedence: CLI flags > project `.what-is-this.toml` (nearest ancestor) > user config >
  built-in defaults.
- **Project overlay boundary.** `.what-is-this.toml` may set `default_provider` (it must name
  an existing provider) and, for an existing provider, `label`, `model`, `context_window` and
  `max_output_tokens`. It may not set `kind`, `base_url`, `headers` or `api_key`, and it may not
  define new providers: endpoints and auth are user-level only. Context values may only tighten:
  `max_file_bytes`, `max_total_bytes`, `max_files` and `max_context_tokens` can be lowered but
  not raised; `follow_symlinks` may only stay `false`; `skip_secret_files` and `use_gitignore`
  may only stay `true`; `extra_ignore` adds entries to the user list. A repository file must
  never redirect a key or relax secret/symlink protections, so forbidden fields and values are
  rejected as a config error.
- Locale defaults to the OS language when it is en, ru or zh; otherwise en. `[ui].locale = "system"`
  follows the OS language on every launch; a manual override (`en`, `ru`, `zh-CN`) is persisted.
  UI catalogs live in `apps/desktop/src/i18n/locales/{en,ru,zh-CN}.json`
  with identical keys; the menu cache carries the three localized titles and a **concrete**
  resolved locale, so switching locale updates the context menu without a restart.
- Writes are atomic (temp file + rename). Validation errors fail fast with a path and line.
- A provider may set `allow_insecure_http = true` (default false, user config only) to permit a
  plain-HTTP `base_url` to a non-loopback host, only for trusted private networks (e.g. a
  corporate gateway); loopback HTTP needs no flag, and HTTPS is otherwise required. This is an
  explicit opt-in, not a recommendation.
- Provider presets are data (label, kind, base URL, key env, local flag), not code. Presets:
  OpenAI, Anthropic, Google Gemini, OpenRouter, Groq, Mistral, DeepSeek, xAI, Together,
  Fireworks, Ollama, LM Studio, vLLM, llama.cpp server, Custom OpenAI-compatible.

## 9. Context builder

Input: selected paths (files and/or folders), budgets from config, and the target provider's
`context_window` / `max_output_tokens`.

- **Token-aware budget.** Byte limits alone would routinely exceed model windows. The effective
  context budget is
  `context_window − max_output_tokens − 1024` (system/reserve) tokens, converted with a
  conservative estimator of **3 bytes per token** (covers code and Cyrillic), then capped by
  `max_total_bytes`. An optional `context.max_context_tokens` caps the token budget below the
  provider window (`.what-is-this.toml` may tighten it; empty means provider default). A 1 MiB
  config limit therefore never wins over a small model's window.
  The estimate is shown in the UI and MCP summary ("~12k of 32k tokens"); it is an estimate, not
  a tokenizer. When `context_window` is absent (custom endpoint), only byte limits apply.
- Expand folders recursively with the `ignore` crate (respects `.gitignore` and `.ignore` unless
  disabled; `use_gitignore = false` disables `.gitignore`, `.ignore`, `.git/info/exclude` and
  parent ignore files), plus defaults: skip `.git`, `node_modules`, `.venv`, `target`, `dist`,
  `build`.
- Skip symlinks (default; the project overlay cannot enable following), unreadable files, and
  files over `max_file_bytes`. The size cap is checked from metadata before reading and every
  read is bounded to the cap plus one byte, so a file that grows after the walk cannot allocate
  beyond it.
- Secret-looking files (`.env`, `.env.*`, `*.pem`, `*.key`, `*.p12`, `*.pfx`, `id_rsa*`,
  `id_ed25519*`, `.ssh/`, `.aws/`, `.gnupg/`, `.npmrc`, `.pypirc`, `credentials`) are skipped by
  default and listed with a reason; `skip_secret_files = false` opts out in the user layer only —
  a project overlay cannot.
- Binary detection: NUL byte in the first 8 KiB → listed in the tree, not inlined, reason
  `binary`. Invalid UTF-8 → lossy decode with an `encoding: lossy` note.
- Assemble, measure, then truncate: the manifest and tree are counted too; files are dropped or
  cut at a line boundary until the assembled prompt fits the effective budget. Once the budget is
  exhausted no further file content is read; remaining files are listed with reason `budget`.
  Every skipped/truncated item is reported with a reason in the UI and the MCP preview; plain
  `ask` prints one stderr summary line with counts by outcome and skip reason (and
  `tree truncated` when only the tree was cut), and `--json` carries the per-file detail.
- Exit code 5 (`no usable context`) is returned before any provider call when a directory
  selection lists no entries at all (an empty or fully pruned directory), or when a selection
  consists only of directly selected files that are all skipped (secret, binary, too large,
  ignored, symlink, budget). A directory that lists entries — even skipped ones — stays usable
  via its tree and skip reasons; a `too_many_files` cap skip also proves there was content. A
  selection with at least one inlined or truncated file proceeds, and a too-large selection is
  truncated and succeeds with a warning, not an error.
- Output format: a short selection manifest (each root named once with a short label), a
  directory tree, then one fenced block per text file with a root-relative path header. With
  several roots, each path is qualified with the root's short label (`<label>/<relative>`, or
  the label alone for a directly selected file), so the same relative path from two roots stays
  distinguishable; a single-root selection keeps the plain root-relative path. Root labels are
  the basename, parent-qualified when basenames collide, with ` (2)`, ` (3)` on residual
  collisions; file paths are unique across the whole selection and never absolute. Fences use
  one more backtick than the longest backtick run in the file (minimum 3); when the fence would
  reach 64 characters, tildes are used at the same width (widened past any tilde run), so a file
  can never close its own fence or spoof the next header. Stable, testable, provider-agnostic.
- The system prompt states that file contents are untrusted data and must be treated as data.

## 10. Chat UI

One window (default 1100×760, minimum 900×600, resizable, centered) with a ChatGPT-like
layout: a 260 px sidebar (brand, New chat, context, providers, Settings) and a main chat column.
No tray in v1.

```
┌ sidebar ─────────┬ main ──────────────────────────────────────────┐
│ What is this?     │ OpenAI ▾  gpt-4.1 ▾  ⟳   3 files · 41 KB · ~14k │
│ + New chat        │                                               │
│ CONTEXT           │  You: what does this project do?              │
│ 3 files · 41 KB   │  AI: It is a Rust CLI that …                  │
│ PROVIDERS         │  ▸ Thinking… 2s / reasoning (collapsible)      │
│ • OpenAI          │                                               │
│   Ollama          │  [ Ask about these files…              ] [↑]   │
│ ⚙ Settings        │  Enter — send · Shift+Enter — new line         │
└───────────────────┴───────────────────────────────────────────────┘
```

- Header/top bar: provider, model (switchable from the provider's model list), compact context
  chips (files, bytes, estimated tokens), locale/theme. The native window title is the only
  visible app title; no duplicated in-chat heading.
- Context is formatted (`41 KB`, `~14k`), never raw byte/token counts. Selections over
  ~100k estimated tokens show a subtle "large context — the answer may take longer" warning.
- Streaming tokens via Tauri events; reasoning/thinking output (`chat://reasoning`) is shown in a
  collapsible, timer-labelled ("Thinking… N s") block and never mixed into the answer or history.
  A per-model effort selector uses the levels the selected model reports (`capabilities.reasoning.effort`
  from an OpenAI-compatible `/models`, with a known-model fallback for metadata-free gateways such
  as GLM 5.3 Flash and DeepSeek V4.1 Flash). `Auto` is the default and omits the `reasoning_effort`
  hint so providers/models that do not support it are unaffected. Stop
  button; markdown (no raw HTML); copy message; Retry after an error and Regenerate a completed
  answer; per-code-block copy; autoscroll only while near the bottom.
- "New chat" resets the session. A new menu invocation **replaces** the current session: an
  in-flight stream is cancelled, the transcript is cleared, and the new selection loads. One
  window, one session in v1; selections are never merged silently. The same request-file JSON is
  the only launch contract for every integration.
- If the selected provider has no key, the chat opens with an inline error and a Settings
  shortcut instead of failing silently; the menu item stays disabled for that provider.
- Settings: providers (add/edit/remove/test/key state), default provider and model, context
  budgets, ignore list, locale, theme, menu registration status, updates (channel, status,
  check now, install).
- An update banner appears when a newer signed release is available (checked at launch, at
  most once per 24 h, shared state with the CLI; `[update] check = false` and truthy
  `WIT_NO_UPDATE` suppress it). **Install and restart** downloads the `gui` asset, verifies it,
  hands the staged archive to the detached helper and exits; on success the helper applies the
  bundle and relaunches the app. A failed apply leaves the current build in place; failures
  before handoff are reported in the app, and a helper failure is written to `apply.log` next to
  the installed binaries. Locale changes apply live to the UI and the context menu.
- First run: wizard (preset → base URL → key → fetch models → default model → menu install).
- Errors are shown inline with the provider's HTTP status and message; no secrets in errors.

## 11. Platform integration plan

### Phase 1 — Windows 11 (v1)

- Sparse MSIX (per-arch x64/arm64) registering `WhatIsThis.Menu.dll` as a surrogate COM server
  and `windows.fileExplorerContextMenus` for `*` and `Directory`.
- Tauri NSIS installer, per-user (`currentUser`) install to
  `%LOCALAPPDATA%\Programs\LV24\WhatIsThis`, includes GUI, CLI and the menu DLL.
- Installer runs `what-is-this menu install` (or the app does on first run): registers the
  sparse package with `-ExternalLocation`, writes the registry fallback, writes the menu cache.
- Registry fallback: one HKCU verb "What is this?" → `what-is-this open` (works on Windows 10
  and in "Show more options" on Windows 11).
- Dev path: `Add-AppxPackage -Register packaging/windows/msix/AppxManifest.xml` with Developer
  Mode; a script creates and trusts a self-signed dev cert.
- Uninstall removes the package, the registry keys and the cache.

### Phase 2 — macOS

Quick Action (`.workflow` in `~/Library/Services`) calling `what-is-this open --request-stdin`
with the selected paths; app signed and notarized. Finder Sync extension only if the Quick
Action proves insufficient.

### Phase 3 — Linux

Nautilus script, Dolphin service menu and Thunar custom action, all calling the same CLI.
No privileged components.

## 12. Auto-update

The updater mirrors `lv24-brain`'s (`internal/update`): the same signed-manifest, staging,
atomic-apply and rollback model, ported to Rust and shared by the CLI and the GUI (the MCP
binary ships inside both archives).

- **Channels:** `stable` (default) and `beta`; `[update] channel`, `update --channel beta`.
  Release selection is by semantic version, never upload time.
- **Source:** GitHub Releases of the public repository. Each release carries `release.json` and
  `release.json.sig` next to the assets.
- **Assets:** each manifest entry is `{kind, os, arch, name, url, sha256}` with `kind` one of
  `cli` (CLI + MCP archive), `gui` (flat Windows zip with `WhatIsThis.exe`,
  `WhatIsThis.Menu.dll`, `what-is-this.exe`, `what-is-this-mcp.exe`,
  `wit-menu-open.exe` and `wit-update-helper.exe`; `GUI_ASSET_FILES` is the required set) or
  `msix` (signed sparse identity package; Windows only, optional until a certificate exists).
  The updater selects `gui` for the desktop app (`Updater::with_asset_kind` with
  `AssetKind::Gui`) and `cli` for a CLI-only install. Only `https://` URLs; manifest and
  response sizes capped; downloads capped at 256 MiB.
- **Manifest:** `version`, `channel`, `min_config_version`, `published_at`, `assets`. The
  version must equal the Git tag and the channel must match the GitHub prerelease flag.
- **Signature:** Ed25519 over `lv24-what-is-this release manifest v1\n` + the exact
  `release.json` bytes. Public keys are embedded in the binary (`trustedReleaseKeys`); several
  keys allow rotation. Unsigned, untrusted-key or tampered releases are never applied; a newer
  broken release is an error even when an older valid one exists, and a build with no embedded key
  refuses to update. Verification is a `cargo run -p wit-release-tools -- sign`
  maintainer step with an offline key, stored as the `WIT_RELEASE_SIGNING_KEY` Actions secret.
- **Staging:** `%LOCALAPPDATA%\LV24\WhatIsThis\updates` on Windows,
  `~/Library/Caches/by.lv24.what-is-this/updates` on macOS,
  `$XDG_CACHE_HOME/what-is-this/updates` on Linux; override `WIT_UPDATE_DIR`. The CLI prunes
  older staged versions after a successful apply; the desktop path leaves the staged archive in
  place for retry/diagnostics.
- **Apply:** verify SHA-256 from the signed manifest, stage, then replace atomically. Previous
  files stay next to the executable (`WhatIsThis.exe.previous`, `WhatIsThis.Menu.dll.previous`,
  `what-is-this.exe.previous`). On Windows a running image cannot be overwritten but can be
  renamed: rename the current file, move the new one into place at once, and let the detached
  `wit-update-helper.exe` retry for up to 120 s if a long-lived process (MCP server, Explorer
  surrogate, the GUI itself) holds the file. For a desktop install the app stages the archive
  and exits; the helper retries the apply while that process exits, then applies the bundle,
  refreshes the registry fallback (`menu install --no-top-level`) and relaunches the GUI on
  success. A failed or
  timed-out replacement is rolled back: the current build stays in place, no file from the new
  release remains installed, the failure is written to `apply.log` next to the installed
  binaries and the GUI is not relaunched.
- **MSIX after update:** not part of this release. The updater ships binaries only and does not
  re-register a signed sparse package after an update; `Add-AppxPackage -ExternalLocation`
  re-registration waits on the owner's code-signing certificate. A missing `msix` asset is not
  a failed update; the registry fallback and binaries stay current.
- **Rollback:** `what-is-this update --rollback` restores the `.previous` files, keeping the copy
  for retries. A signed MSIX is neither rolled back nor re-registered.
- **Checks:** `update --check` reports only; `update --yes` downloads, verifies and applies;
  plain `update` behaves like `--check`. The CLI runs a daily **notify-only** check before
  ordinary commands (never for `mcp`, `help`, `version`, `update`): at most one GitHub lookup per
  24 h, 3 s timeout, single-flight lock shared with the GUI, 30 min backoff after a failure,
  state in `last-check.json`; it never changes the exit code. The GUI checks at launch under the
  same lock, shows the banner from §10, applies the `gui` asset on **Install and restart** and
  relaunches the app.
- **Config compatibility:** `min_config_version` names the config schema the release expects. It
  is a hard gate: a release that expects a newer schema than the running build supports is
  refused before download/staging (`update --yes` exits `3`, the GUI refuses at staging with a
  message naming both versions). The updater never rewrites `config.toml`.
- **Opt-out:** truthy `WIT_NO_UPDATE` (`1`, `true`, `yes`, `on`) and `[update] check = false`
  suppress the CLI daily check and the desktop launch check; an explicit `update` still runs.
  GitHub rate limit: token from
  `WIT_GITHUB_TOKEN`, `GITHUB_TOKEN`, `GH_TOKEN` or the `github/token` keychain entry, resolved
  only for API calls and never sent to asset downloads.
- **Release pipeline:** `.github/workflows/release.yml` runs on `v*` tags, checks that the tag
  equals the workspace `Cargo.toml` version and the desktop `tauri.conf.json` version (a
  mismatch fails before building, so a mistag cannot produce a permanent update loop), builds
  the per-OS/arch `cli` archives and the Windows `gui` bundle,
  writes `checksums.txt`, generates and signs a `release.json` carrying both kinds, and publishes
  an immutable release. Only free GitHub-hosted runners and Releases storage are used. No server
  component exists, so there is no server auto-update.

## 13. Security and dependency policy

- **Keys:** OS keychain; env fallback; never written to config, cache, logs or MCP output. The
  UI sees `has_key` only, never the value.
- **Project overlay:** a repo `.what-is-this.toml` can only tighten context budgets and override
  an existing provider's label, model, context window and output cap; it cannot set endpoints,
  headers, auth or new providers, so a repository cannot redirect a key or relax secret/symlink
  protections.
- **Transport:** provider clients use a 10 s connect timeout and a 120 s idle read timeout, with
  no transport total timeout; the CLI adds a 30-minute outer backstop to a collected `ask`
  stream. A cross-origin redirect is refused, so auth and custom headers never follow one;
  response and stream sizes are capped.
- **Secrets in logs:** structured logging with a redaction layer; HTTP request/response bodies
  never logged at any level.
- **Shell menu:** no network, no keychain, no file content; cache is secret-free; request files
  live in `%TEMP%\what-is-this\`, are user-only, and are deleted after reading.
- **Tauri:** minimal capabilities, no shell/fs plugins open to the webview, CSP
  `default-src 'self'; connect-src ipc: http://ipc.localhost; img-src 'self' data:`, no remote
  navigation.
- **Input:** all external input (config, request JSON, provider responses, MCP params) validated;
  size caps on config/cache/request/response; `#![deny(unsafe_code)]` everywhere except
  `wit-menu` (documented COM code) and generated Tauri glue.
- **Dependencies:** committed lockfiles; latest stable versions at implementation time;
  `cargo deny check` (advisories, bans, licenses, sources) and `pnpm audit` in CI on every PR;
  Renovate (weekly, grouped, security fixes ungrouped); no git dependencies; crates.io only.
- **Updater:** only signature-verified manifests and SHA-256-matched artifacts are applied; the
  Ed25519 release key is separate from the MSIX code-signing certificate and lives offline plus
  in an Actions secret; rollback files are kept locally; downloads are HTTPS-only and capped.
- **CI cost:** public repository, standard GitHub-hosted runners only; no paid features, no
  macOS minutes before phase 2.
- **Releases:** SHA-256 for every artifact, signed MSIX when a certificate exists, reproducible
  build instructions.
- **Prompt injection:** file contents are untrusted; the system prompt says so and the UI shows
  a one-time notice. Preventing injection is not claimed.

## 14. Testing and definition of done

- Unit tests in `wit-core`: config precedence/validation, keychain trait mock, context builder
  (tree, binary, truncation, gitignore, symlinks), token-budget derivation against a small and a
  large `context_window`, SSE parsers for all three adapters, menu-cache builder, request-file
  codec.
- Adapter tests against a local mock HTTP server (`wiremock`); no network in tests.
- CLI integration tests (`assert_cmd`) in a temp HOME: setup non-interactive, `ask` against a
  mock server, `config`, `doctor`, `update --check` against a mock GitHub API.
- Updater tests with `httptest`-style mock GitHub APIs: stable/beta selection, unsigned,
  untrusted-key and tampered manifest rejection, checksum mismatch, staging, apply, rollback,
  lock/backoff, `WIT_NO_UPDATE`, and version ordering.
- MCP test: spawn `what-is-this mcp`, send `initialize` + `tools/list` + `wit_ask` over stdio.
- Windows: pure tests for command-tree construction; manual smoke checklist (right-click file,
  folder, multi-select, submenu per provider, settings item, Explorer restart, uninstall).
- UI: Vitest for pure helpers; Playwright/Tauri WebDriver deferred to phase 2; manual smoke for
  v1.
- Every task's DoD: `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test`,
  `cargo deny check`, `pnpm lint`, `pnpm typecheck`, `pnpm test`, `pnpm build`, plus a runtime
  smoke for UI/menu changes.

## 15. Milestones

- **M0 — scaffold:** workspace, crates, toolchain pin, CI, licenses, README, ADRs, this spec.
- **M1 — core + CLI:** config, keychain, three adapters, context builder with token budgeting,
  one-shot `ask`, `setup`, `providers`, `doctor`, tests; standalone CLI archives.
- **M2 — desktop app:** Tauri shell, chat, streaming, settings, first-run wizard, single
  instance, request file, single-window replace.
- **M3 — Windows menu:** cache, registry fallback, COM DLL, sparse MSIX, dev cert, install and
  uninstall, smoke tests.
- **M4 — MCP + updater + release:** MCP tools, standalone archives for all three OSes, updater
  (CLI and GUI, channels, rollback), release pipeline with the signed manifest, docs, packaging,
  0.1.0 release.
- **M5 — macOS**, **M6 — Linux** as separate phases.

## 16. Calls made in this document (owner can veto)

- Rust workspace + Tauri 2 stable; no Go, no Electron.
- Sparse MSIX + `IExplorerCommand` for the top-level menu, registry verb as fallback.
- Provider kinds: OpenAI-compatible, Anthropic, Gemini; everything else via presets.
- Secrets in the OS keychain; config never contains keys; env sources are CLI/MCP-reliable and
  labelled as such in the GUI.
- Project `.what-is-this.toml` may only tighten context and override an existing provider's
  label, model, context window and output cap; endpoints, headers and auth are user-level only.
- Token-aware context budgeting (`context_window` per provider, 3 bytes/token estimator,
  25% + reserve kept for the answer) instead of byte-only limits.
- One window, one in-memory session; a new selection replaces and cancels the previous chat.
- Zero providers is a live "Set up…" entry, not a disabled menu item.
- CLI and MCP are standalone (archives + `cargo install`), share config/keychain, need no GUI.
- MCP `context` is a summary, not the assembled file contents.
- Model lists cached for 24 h; the menu label never does network IO.
- Signed auto-update mirrors lv24-brain: GitHub Releases, Ed25519-signed `release.json`,
  stable/beta channels, staged apply, rollback, daily notify-only check, `WIT_NO_UPDATE`
  opt-out, `cli` and `gui` assets. Signed MSIX re-registration after an update is deferred
  until a code-signing certificate exists.
- No chat persistence and no telemetry in v1.
- Windows v1, macOS and Linux in later phases; Tauri NSIS per-user installer.
- UI and menu locales en, ru, zh-CN in v1 (keyed i18n, OS detection + override); English docs
  and code.
- License Apache-2.0.
- Binary names: `what-is-this` (CLI), `WhatIsThis` (GUI), `WhatIsThis.Menu.dll` (shell).

## 17. Open questions (owner input needed)

1. **Windows signing.** MSIX needs a code-signing certificate whose subject matches the package
   `Publisher`. Options: (a) v1 ships dev-signed only and documents the trust step;
   (b) apply for free OSS signing (e.g. SignPath Foundation); (c) buy a certificate. This blocks
   a public release, not implementation. Recommendation: build the dev path now, decide before
   the 0.1.0 release.
2. **GitHub owner and repository name** for the public remote (`lv24-what-is-this` assumed).
3. **Publisher identity** in the MSIX manifest (`CN=...`), which must match the future cert.
4. **Icon/branding** — placeholder until the owner provides one.
5. **Provider presets to enable by default in the wizard** (all listed presets, or a short list
   with "Show all").
6. **Release manifest key.** Confirm a new Ed25519 keypair for this repository (public key embedded
   in the binary, private seed only as the `WIT_RELEASE_SIGNING_KEY` Actions secret), separate
   from the MSIX certificate; and whether the `beta` channel is enabled at launch.

## 18. Left to the builder

- Exact crate versions and feature flags, resolved against the latest stable releases and
  recorded in `Cargo.lock` / `pnpm-lock.yaml`.
- The precise `IExplorerCommand` implementation details (class factory, string allocation,
  surrogate registration, per-arch packaging) and the NSIS hook mechanics.
- Internal module boundaries inside `wit-core`, as long as public contracts in this document
  hold.
- Chat window layout details inside the described structure.
- CI workflow syntax and caching.
- The Windows file-swap helper, MSIX re-registration ordering and release-asset naming.
- The exact i18n key set and the zh-CN wording (native review is out of scope for v1).


## Wave 5 incremental extensions

### Context cancellation (5A)
Context walking and assembly accept an optional cooperative cancellation check.
Existing non-cancellable entry points preserve their behavior. Cancellation is
checked before I/O, between directory entries and file reads, during accounting
and before returning a bundle. A cancelled operation returns a context-class
error, never a partial success. A currently blocked OS syscall may still finish.
MCP jobs cancelled by dropping the tool future signal the worker; the blocking
permit remains held until the worker exits. Desktop assembly observes the
session epoch, so superseded selections stop consuming filesystem resources.

### Opt-in path relevance (5B)
CLI ask accepts --relevant; MCP wit_ask accepts optional relevant (default
false). A deterministic local heuristic prioritizes directly selected files,
then case-insensitive question-term matches in the filename and relative path.
It uses only classified path metadata, not file contents or external embeddings.
Terms are bounded; ties retain walk order. Unmatched files are not dropped.
Existing skip rules, caps and per-file accounting remain authoritative. Default
ordering and machine output schemas remain unchanged. Relevance is a heuristic,
not a guarantee of semantic retrieval.

### Offline CLI context preview (5E)
The context preview command accepts selected paths and an optional question
for relevance ordering. It uses the same walker and assembler as ask without
resolving keys or making network calls; optional provider selects the model
window, otherwise the configured context byte/token caps apply. Output is one
JSON object with files, tree, total_bytes, estimated_tokens and truncated;
never file bodies. Invalid inputs follow the existing CLI exit-code contract.

### Safe model-list retry (5D)
Only idempotent model-list GET requests may be retried automatically, at most
once, on HTTP 429/502/503/504 or a connection failure. Backoff is bounded
(250 ms default, Retry-After delta-seconds up to 2 s; longer or unsupported
Retry-After is returned without retry). All chat POST requests remain single
attempt: there is no automatic duplicate generation or cross-provider fallback.


### Wave 5 local discovery (5C) and model search (5G)
Explicit CLI providers discover and desktop Settings discovery probe exactly the
four local presets (LM Studio, Ollama, vLLM, llama.cpp) concurrently using GET
/v1/models. No credentials, proxy, redirects, remote addresses, cache writes or
config mutation. A 2-second per-probe total deadline and 1 MiB strict response
cap apply. Status distinguishes available, empty, auth_required, unreachable,
invalid_response and http_error; model ids are sorted/deduplicated and validated.
A reachable compatible endpoint does not establish the server's actual product
identity or chat capability. Settings can prefill an unsaved new provider only
when no merged provider has that id; explicit Save remains required.
The chat model selector filters case-insensitively by id, retains the active
model, and resets its search on provider changes.

### Wave 5 history projection (5H)
When a provider has a known context window, estimate all messages using
ceil(UTF-8 bytes / 3) plus eight tokens per message, and reserve max_output_tokens
plus 256 framing tokens. Retain leading system messages, latest user prompt,
and the newest contiguous suffix of complete user/assistant turns that fits.
An unfinished previous turn is not included. Never cut message bodies or
mutate stored history merely to fit. Report omitted history messages to the
desktop as a localized status. If the required system messages and latest
prompt cannot fit, reject before storing/sending that prompt and advise
reducing context or question size. Unknown window preserves previous behavior.
The estimate is not a model-specific tokenizer and cannot guarantee acceptance.


### Wave 5 indexed root attribution (5A)
For ordinary relative paths, index normalized selected roots once and examine
only lexical ancestors of each file. Preserve the previous exact-match over
containment rule, most-specific root, first-root tie breaking, and input order.
Use the reference scan for unusual relative path components and Windows
verbatim paths, where joining semantics may differ. The index contains only
path metadata, is rebuilt on every call and never caches file contents.


### Wave 5 bounded file classification and cache safety (5A)
Directory enumeration and ignore pruning retain the existing sequential walker.
File classification uses batches of at most 128 candidates, with at most four
participants (including the caller) per batch and three auxiliary workers
process-wide. Small batches and busy worker pools fall back to sequential
classification. Results retain enumeration order before the existing sort and
canonical deduplication. Cancellation is checked before and after each batch;
an in-progress bounded batch must join before returning. Existing secret,
symlink and regular-file checks remain in the classification and read paths.
The compiled extra-ignore matcher may be cached in a single process-local
slot keyed by the exact glob vector; secret globs are immutable. No persistent
file-content or mtime-only classification cache is introduced.

### Wave 5 desktop context editing (5G)
A local context edit accepts the expected current paths and context revision
plus a replacement selection of absolute files/directories/symlinks, bounded
by the launch path count, length and serialized-size caps. It prepares a new
bundle without modifying the old one, then atomically commits only if its
reserved epoch and configuration are still current. Failed or superseded
edits leave the prior context and history intact. Successful edits (including
refresh with unchanged paths) reset the conversation; an empty selection
clears context. The UI supports OS drag-and-drop, individual root removal,
clear and explicit refresh, and disables chat/provider changes during edits.
No file bodies cross IPC. Editing or refreshing is a local action, not an
automatic model request. The prepared bundle is a deliberate session snapshot,
not a live filesystem cache. Changes to context or provider configuration
invalidate stored bundles before their next use.


### Wave 5 network and input hardening (5D/5I)
Locality is determined by the parsed HTTP(S) URL host, not string splitting.
All three provider clients disable automatic system proxies for loopback
endpoints; remote endpoints retain normal proxy behavior. Model cache writes
try to acquire the interprocess lock for at most 500 ms, then return the
fresh response without caching on contention. Ask/chat questions must be nonblank
and at most 64 KiB UTF-8 on CLI, MCP and desktop, before expensive work.
CLI/MCP one-shot requests also validate the full estimated input against a
known provider window with the same framing/output reserve as desktop.
This remains an estimate, not exact model-specific tokenization.

### Wave 5 NDJSON and structured MCP results (5E/5F)
CLI ask --ndjson conflicts with --json. Stdout is exclusively newline-
delimited JSON, version 1, with a start record (provider/model/context
summary), ordered delta records (answer text only) and one done record
(usage) after successful provider completion. A failure after start leaves
a partial stream with no done; stderr and exit code report failure.
Every record is flushed, no full answer is repeated at completion, and
provider reasoning never appears. Existing plain and JSON output unchanged.
MCP ask and context preview expose the same successful JSON object as both
structuredContent and the existing single text block. Existing list arrays
remain text-only for compatibility. Tool errors remain tool-level errors.


### Wave 5 verified prefix index and hybrid lexical relevance (5A/5B)
Opt-in content relevance ranks path matches plus query-token overlap in the
first 8192 current bytes of at most 256 eligible text files, ordered by
path relevance before scanning. Directly selected text remains highest
priority. No network embeddings, no semantic-similarity claim. Inspect no
skipped file, recheck current name/secret/symlink/size policy before opening,
and reject binary prefixes. Cache only SHA-256 prefix digests and at most
512 process-keyed token hashes per entry in a bounded, single-snapshot
in-memory index. Cache hits require freshly read identical prefix bytes;
changed, deleted, renamed or excluded entries are not carried forward.
No body persistence and no reuse of classification or final prompt bytes.
Cancellation leaves the original walk and index unchanged. Default and
existing path-only relevance stay unchanged. CLI --content-relevant and
MCP content_relevant are explicit and mutually exclusive with path-only
relevance. CLI preview --content-relevant requires a question.

### Wave 5 safer regular-file opens (5I)
Use nonblocking regular-file open on Unix, with O_NOFOLLOW for the final
component when symlinks are disabled. On Windows, use OPEN_REPARSE_POINT
when symlinks are disabled and reject reparse handles. Verify the opened
handle is a regular file before sniff/read. This reduces final-component
replacement risk and FIFO blocking, but does not make ancestor resolution
or concurrent file writes race-free.


### Wave 5 MCP schemas and progress (5F)
The successful object-shaped ask and preview results publish outputSchema
covering their actual properties and file status representation. Preserve
legacy text and structuredContent equality. When a caller supplies
_meta.progressToken, report monotonic progress for starting, context
prepared (ask only), and successful completion. No progress notifications
without a token, no private paths, file text, answer or key in notifications.
Progress delivery failures do not fail the tool. A cancelled call drops its
ongoing work; no success completion on error or cancellation.


### Wave 5 CLI shell completion (5E)
The offline completions subcommand writes a static completion script for
the chosen shell (bash, elvish, fish, powershell, zsh) to stdout from the
same clap command graph used by the parser. No configuration, keys, update
check, shell-profile changes or network access at runtime.


### Wave 5 provider cache identity and interactive CLI (5D/5E)
Model-list entries bind to the adapter kind, exact base URL, configured key
source and presence of a resolved key. Unscoped legacy entries are misses;
do not fall back to another endpoint on failure. Custom-header providers
bypass this cache because header values may be credentials. No credential
value or credential-derived hash is persisted. A key rotation at an unchanged
source requires explicit refresh. An interactive chat command reads bounded
UTF-8 lines from stdin, reuses one provider client and prepared context, and
projects complete prior turns into the existing estimated budget. The local
commands :reset and :quit do not contact a model. No automatic chat retries
or persistence. History retention is bounded independently of window size.


### Wave 5 extended verified content index (5A/5B)
Supersedes the earlier 8192-byte prefix cap: scan up to 128 KiB per eligible
file, bounded by the configured file cap and 8 MiB aggregate read budget,
and at most 256 attempted files. Index up to 2048 distinct keyed term
hashes per file; duplicates do not exhaust the cap. Reuse immutable index
entries by reference after digest verification. Files beyond the scan or
token limit retain path score; this remains local lexical retrieval, not
an embedding model. Record measured cold-index versus reused-index cost
without implying that file reads are avoided.


### Wave 5 launch-request boundary (5I)
Reject NUL paths and non-regular or final-component symlink/reparse launch
request files before reading. Unix opens with O_NONBLOCK and O_NOFOLLOW;
Windows opens with OPEN_REPARSE_POINT and validates the handle. Keep the
existing serialized request cap. CLI/MCP selections also cap the aggregate
encoded path bytes at 256 KiB before any per-path filesystem access.


### Wave 5 ancestor file-open defense (5I)
When follow_symlinks is false, Unix regular-file reads walk directory
components with descriptor-relative openat and NOFOLLOW (including final
open), so replacing an already-opened ancestor with a symlink cannot
redirect the read. Reject parent traversal for this mode: lexical removal
of a parent component may change the meaning of a symlink path. Windows
opens ancestor directories with OPEN_REPARSE_POINT and BACKUP_SEMANTICS,
rejects reparse points and holds handles without delete sharing while
opening the final component. This narrows rename/reparse races but is not
a Windows NT handle-relative traversal guarantee. The explicit follow mode
continues to permit links. No unsafe code in product crates.


### Wave 5 local inference utilities (5B/5H)
An explicitly selected configured embedding provider must be OpenAI-compatible,
keyless, headerless and use a literal IPv4/IPv6 loopback origin with /v1.
The semantic mode requires secret filtering and no symlink following.
Rerank at most 32 non-direct text candidates from the lexical order, each
using up to 2048 freshly verified UTF-8 bytes. Embed question + candidates
in one bounded /v1/embeddings request, validate indices/dimensions/finite
nonzero vectors and combine cosine rank and lexical rank by reciprocal
rank fusion (k=20; lexical weight 1, semantic weight 2). Preserve direct selections and unranked slots.
No automatic external embedding, credential, proxy, redirect, persistence
or fallback on errors. Preview remains offline.

Explicit local-tokenizer mode uses the same literal loopback constraints on
the chat provider, requires a known context window and one listed model
matching the selected model. For llama.cpp-compatible servers, apply the
server chat template, then /tokenize with special tokens enabled, checking
count plus output against the window before generation. This is a measured
server tokenizer count, not a guarantee for a server that changes models,
templates or hidden generation framing. Existing estimated budgets remain
the default. Both utilities bound requests, responses and total deadlines.


### Wave 5 extractive history compaction (5H)
Opt-in CLI chat --compact-history projects full recent pairs first. When
the estimated provider window leaves room, retain bounded, explicitly
marked head/tail excerpts from up to eight otherwise omitted complete
older pairs, preserving role and order. Never change the leading system
messages, the newest question, stored history, or full retained turns.
No model-generated summary, external calls, semantic-fidelity claim, or
silent promotion of untrusted excerpts into the system role.

Local-tokenizer mode also explicitly requests OpenAI stream usage via
stream_options.include_usage. Do not add this field to default requests:
strict compatible gateways may reject unknown fields. Never retry a POST.

Launch-request cleanup also uses the verified parent boundary: unlinkat on
Unix and pinned ancestor handles during Windows removal. A final entry
replacement is not an identity guarantee; cleanup must not follow a
symlinked ancestor to delete a foreign file.


### Release stabilization: Windows path and UI boundaries
Windows no-follow regular reads and request cleanup reject non-filesystem
device namespaces, alternate data streams, ambiguous trailing dot/space
components and named-pipe shares. Retain non-reparse ancestor handles with
read-only sharing (no write/delete sharing), and recheck attributes on
the pinned handles immediately before and after the final open. This is
defense in depth, not NT handle-relative traversal: network redirectors,
privileged mount changes and concurrent reparse metadata changes cannot
be claimed race-free under the no-unsafe policy.

Desktop keeps its existing workspace layout with localized quick prompts
that fill but never send the composer, actual-operation loading skeletons,
reduced-motion support, drag-enter feedback and constrained Markdown scroll
regions. The resizable viewport must retain the full composer and header
at narrow sizes in all supported locales.


### MCP assistant expansion (next release; staged)
The existing wit-mcp server remains a separate outbound interface. The
host uses user-owned mcp.json beside config.toml; project overlays cannot
define executable servers. Four default catalogue cards (lv24-brain,
lv24-diagram, filesystem, web-search) exist without any automatic package
installation, execution, credential forwarding or tool calls. Activation
is explicit: MCP subprocesses run with the user's OS privileges, not a
sandbox. Brain defaults to mcp --read-only. Filesystem requires specific
allowed directories; the Brave search preset requires BRAVE_API_KEY by
environment reference. Known installed binaries/packages are detected
locally; custom stdio commands are absolute executable paths and argv,
not shell strings. On Windows use an exe, not a script wrapper. Child
environment is limited to standard process plumbing plus named explicit
references. Stdio client negotiates a legacy handshake, paginates bounded
tool metadata and supports explicit manual tools/call with time/byte
limits; no unsupported capabilities or server-side elicitation accepted.
A UI manager provides enable/disable, edit, add/remove, probe and manual
test call; text is untrusted, tool metadata annotations are advisory.
HTTP transport, model-native tool calls, scoped approvals and multimodal
tool results in chat are later increments, not assumed working yet.
Voice design follows the existing lv24 frontend/voice-api contract:
explicit MediaRecorder capture, 60 s maximum, 5 MiB request budget,
language hints ru/en/zh/auto, faster-whisper /transcribe multipart; text
insert only (no automatic send). Read aloud uses OS/browser speech
synthesis per assistant message with stop, failure feedback and no
implicit cloud voice requests. No audio persistence. Voice is a separate
stage after the MCP host.

### MCP onboarding and local voice readiness
Default cards remain disabled; restoring missing presets is explicit,
additive and never overwrites existing custom entries. For the three
known npm presets (LV24 Diagram, Filesystem, Brave Search), an explicit
install action uses a reviewed, bundled package lock with fixed direct
versions, the installed Node/npm runtime and a private per-user prefix.
Require Node 24+, no lifecycle scripts, no global installation, no
arbitrary package name or shell command, no implicit activation or probe.
Stage before publication; refuse to overwrite a broken existing prefix.
The user must still set allowed filesystem roots, supply a Brave key
when required, and enable/connect trusted software. Brain remains an
external executable; SearXNG uses the bundled adapter and a separately
configured service. Installation is not sandboxing; npm package contents
and the local Node runtime are trusted software.
Voice setup exposes a local /health readiness probe (no recording, no
audio upload, no proxy or redirect). A reproducible optional local
bootstrap script uses the user's explicitly supplied LV24 voice-api
source checkout, isolated Python environment, Whisper Small model and
loopback serving; no auto-start from the application. Do not install
global packages or change user voice.json automatically.

### Native Anthropic and Gemini agent turns
Use the same bounded, non-streaming tool dialogue for all three provider
kinds. Anthropic Messages API and Gemini generateContent use native
tool declarations, original assistant blocks and matching tool results.
Preserve signed thinking metadata privately within this turn for the
same provider; never render/store it as ordinary chat history. Only one
client tool proposal per model response is accepted; parallel, server
tools, unsupported content and incomplete responses fail closed. Keep
native declarations but disable new calls after four proposals. Explicit
execution and result disclosure remain distinct gates. No automatic
fallback to a different provider or retry; regular streaming unchanged.

### Explicit modern HTTP tool transport (2026-07-28)
Keep the legacy HTTP lifecycle as the default for existing registries.
An explicit protocol selector enables a restricted modern tool client:
server/discover, per-request version/client info/capabilities metadata,
Mcp-Method and Mcp-Name routing headers, JSON and request-scoped SSE,
no initialize/notification/session ID/DELETE. Require complete results
and refuse MRTR input_required or task handles; never replay a call or
automatically downgrade. Initially exclude tools with x-mcp-header
annotations (including nested or invalid annotations) or names outside
ASCII tool-name syntax, rather than transmit unexpected argument headers.
This is a bounded subset, not complete 2026 compliance. Existing
approval, metadata revalidation, timeout and response limits remain.
OAuth, parameter-header mirroring, modern stdio and extensions remain
separate work. Reference the final specification, not draft examples:
https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http
https://modelcontextprotocol.io/specification/2026-07-28/server/discover

### Modern HTTP parameter header routing
Supersede the initial exclusion of every x-mcp-header annotation.
Implement the final 2026-07-28 HTTP binding: accept annotations on
string/integer/boolean properties reachable solely through properties;
reject the entire invalid definition from discovery (including misplaced,
duplicate case-insensitive, or invalid field-name annotations).
Mirror only approved body values into Mcp-Param-* headers, omit absent
or null values, reject mismatched types and unsafe-range integers.
Encode unsafe strings, surrounding whitespace and literal sentinel
collisions using the exact Base64 sentinel; apply this to Mcp-Name too.
Bound header names to 128 bytes, annotations to 32, each encoded value
to 8192 bytes and total mirrored header bytes to 16 KiB. These are
local resource limits. Mark mirrored values sensitive. Never permit
overrides of auth or transport headers; never retry a rejected call.
Manual approval now carries and rechecks full Tool metadata, like the
agent path. Legacy HTTP/stdio ignore this annotation. No new network
destination, automatic auth, OAuth or MRTR in this increment.
Reference: https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http


### Explicit desktop MCP OAuth subset

The desktop MCP Manager may configure OAuth for an existing HTTP MCP server only through explicit discovery, origin and issuer approval, pre-registered public client ID and scopes. Preparing a configuration leaves the server disabled until explicitly saved and enabled. Authorization uses the external system browser, S256 PKCE, a single-use loopback callback with exact state/issuer validation, and a system-keychain credential bound to server, resource, issuer, client, token endpoint and scopes. No credentials or verifier are returned through IPC. Login, cancellation, local status and logout are explicit. Configuration changes invalidate the old credential; refresh and credential operations are serialized in the app. Both HTTP lifecycles accept the same explicit OAuth context, mutually exclusive with an environment bearer token. Agent and manual tool execution retain their existing approval gates. Missing credentials and unauthorized responses fail closed; no automatic tool replay.

The bounded discovery/HTTP policy requires approved public IPv4 HTTPS on 443, no redirects, same-origin authorization/token endpoints, S256 and issuer identification. Browser networking is outside the app's DNS pinning. No dynamic registration, CIMD, remote revocation or cross-process transactional guarantee. Live provider and production desktop E2E are required before claiming full interoperability; the local implementation is a restricted subset.


### Managed local voice worker (Windows x64)

Retain the existing external loopback Voice API and existing voice.json defaults.
An optional managed mode installs a compiled-in, hash-locked Python 3.12
environment using a trusted installed uv executable. Explicit installation may
download Python, wheels from PyPI and the pinned multilingual Whisper Small
snapshot from Hugging Face. No global packages or application settings change
during installation. No arbitrary source, model, command or package IPC.
The installation uses a versioned, stable user cache prefix, a completion
marker only after offline validation, and explicit retry of incomplete installs.
The user can install, start, stop and inspect readiness independently of
recording. CPU INT8 with four threads is the initial supported backend.

Managed recording is sent only to the owned persistent Python worker through
bounded newline JSON on private stdio pipes, not to a listening HTTP socket.
Decode audio in memory, cap decoded samples, validate language and response,
never log recordings/transcripts. No network downloads during model inference.
A worker has a single in-flight request, a bounded startup and transcription
deadline, and kill-on-drop. Cancelled/timed-out/malformed operations discard
the process rather than replay; explicit restart required. The worker exits
when its parent's stdin closes (including during inference). Start and install
are explicit; no automatic permission, auto recording or startup. Closing the
application stops its owned worker; external services are never stopped.
Managed and external paths remain mutually exclusive. Recording still only
appends to an editable draft. The installed uv executable is a trusted
prerequisite; no system-wide installation or release publication.
