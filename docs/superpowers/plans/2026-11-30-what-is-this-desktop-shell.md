# Desktop Shell and Windows Context Menu Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Ship the Windows desktop chat app (Tauri 2 + React 19) and the Windows 11 top-level Explorer context menu (`WhatIsThis.Menu.dll` + sparse MSIX), both localized from the system language (en/ru/zh-CN), sharing config, keychain and provider stack with the existing CLI/MCP.

**Architecture:** `wit-contract` owns the secret-free `menu-cache.json` schema and the request-file launch contract. `wit-core` gains system-locale resolution and the enriched menu-cache builder. The Tauri backend (`apps/desktop/src-tauri`) reuses `wit-core` in-process; the React UI talks to it only through Tauri commands/events. `wit-menu` is a Windows-only COM `IExplorerCommand` DLL that reads the cache, writes a request file and spawns the GUI; it never touches network/config/keychain. `wit-shell` owns install/status/uninstall (registry fallback + sparse MSIX), shared by the CLI `menu` command and the app.

**Tech Stack:** Rust 1.95, Tauri 2.13.0, tauri-build 2.8.0, tauri-plugin-single-instance 2.5.5, React 19.3.1, Vite 8.4.0, TypeScript ~6.0.3, Vitest 5.1.2, pnpm 9.15.0, `windows` crate, Windows SDK 10.0.26100 (`makeappx`/`signtool`).

**Spec:** `docs/superpowers/specs/2026-11-29-what-is-this-design.md` (§7, §8, §10, §11 Phase 1, §13, §14, §15 M2/M3)

## Global Constraints

- Windows 11 x64 first. macOS/Linux integrations, updater, release signing and public distribution are out of scope for this plan; leave clean extension points, do not implement them.
- No secrets in config, cache, logs, request files, UI state or MCP output. Keys live in the OS keychain; `env:NAME` is the fallback. The GUI sees `has_key` only.
- `[ui].locale` accepts `system | en | ru | zh-CN`; default is `system`. `system` resolves through the OS UI language; unsupported languages fall back to `en`. The menu cache stores a **concrete** locale and all three title sets.
- `menu-cache.json` stays secret-free and under 64 KiB. The DLL reads it only; no config parsing, keychain, network or file contents.
- Request file v1 is the only launch contract: `{version, provider, paths, settings, setup}` under `%TEMP%\what-is-this\<uuid>.json`; absolute paths; size cap 256 KiB; deleted by the GUI after reading.
- `wit-menu` is the only crate allowed to use `unsafe` (COM FFI), with a scoped `#![allow(unsafe_code)]` and a comment; every other crate keeps the workspace `deny`.
- The desktop webview gets exactly one capability (`core:event:default`), no fs/shell/http/dialog/opener plugins, CSP `default-src 'self'; connect-src ipc: http://ipc.localhost; img-src 'self' data:`.
- No chat persistence, no telemetry, no history. A new menu invocation replaces the current session and cancels the in-flight stream.
- DoD for every task: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `cargo deny check`, plus `pnpm lint`, `pnpm typecheck`, `pnpm test`, `pnpm build` for UI tasks and the manual Windows smoke for menu/install tasks.
- No paid GitHub services; CI stays on free hosted runners. Do not push or merge without the owner's explicit approval.

## Review Focus

- **Explorer menu must never block or crash Explorer.** Cache reads and title/state/flags/EnumSubCommands on the UI path must be in-memory and single-digit milliseconds; all work happens in `Invoke`; a Rust panic must not unwind across COM.
- **Localization drift.** System `ru-RU` must produce Russian UI and menu titles; an explicit `en` override must stay English; changing locale updates both without an Explorer restart (cache mtime) and without stale surrogate state.
- **Missing/zero providers.** Zero providers = live "Set up…" root (not hidden); a provider with no key is visible but disabled; Settings remains available.
- **Request-file race and cleanup.** Multiple menu invocations, a running second instance, malformed/tampered request files, and files left behind must not open the wrong selection or crash the GUI.
- **Install/uninstall symmetry.** Dev-mode `-Register`, registry fallback, cache, package and the `GuiPath` value must be removable without leftovers; stale registrations must not produce duplicate menu items.

---

### Task 1: Shared contract, system locale and enriched menu cache

**Files:**
- Create: `crates/wit-contract/Cargo.toml`, `crates/wit-contract/src/lib.rs`, `crates/wit-contract/src/menu.rs`, `crates/wit-contract/src/request.rs`
- Create: `crates/wit-contract/tests/contract.rs`
- Create: `crates/wit-core/src/locale.rs`
- Modify: `Cargo.toml` (members), `crates/wit-core/Cargo.toml`, `crates/wit-core/src/lib.rs`
- Modify: `crates/wit-core/src/config/model.rs`, `crates/wit-core/src/config/validate.rs`
- Modify: `crates/wit-core/src/menu.rs`
- Modify: `crates/wit-cli/src/commands/common.rs`, `config.rs`, `setup.rs`
- Modify: `crates/wit-core/tests/menu_contract.rs`, `crates/wit-core/tests/config_contract.rs`, CLI tests as needed

**Interfaces:**
- Produces in `wit_contract::menu`: `MENU_CACHE_VERSION: u32 = 1`; `MenuTitleSet { root, settings, setup }`; `MenuTitles { en, ru, zh_cn }`; `MenuProvider { id, label, model, has_key: bool }`; `MenuCache { version, locale, enabled, show_settings_item, titles, providers }`; `default_titles()`.
- Produces in `wit_contract::request`: `REQUEST_VERSION: u32 = 1`; `MAX_REQUEST_BYTES: u64 = 256 * 1024`; `LaunchRequest { version, provider: Option<String>, paths: Vec<PathBuf>, settings: bool, setup: bool }`; `request_dir() -> PathBuf`; `write_request(&LaunchRequest, &Path) -> Result<PathBuf, RequestError>`; `read_request(&Path) -> Result<LaunchRequest, RequestError>`.
- Produces in `wit_core::locale`: `SUPPORTED_LOCALES: [&str; 3] = ["en", "ru", "zh-CN"]`; `system_locale() -> &'static str`; `resolve_locale(raw: &str) -> &'static str`.
- Produces in `wit_core::menu`: `build_menu_cache(cfg: &Config, key_present: &BTreeMap<String, bool>) -> MenuCache`; `write_menu_cache(paths: &AppPaths, cfg: &Config, key_present: &BTreeMap<String, bool>) -> Result<()>`; `key_presence(cfg: &Config, keyring_disabled: bool) -> BTreeMap<String, bool>`; and `wit_core::providers::is_local_provider(cfg: &ProviderConfig) -> bool`.
- Consumes: existing `Config`, `AppPaths`, `WitError`.

- [ ] **Step 1: Write the failing contract tests**

`crates/wit-contract/tests/contract.rs`:
```rust
#[test]
fn menu_cache_round_trips_with_key_state_and_menu_flags() {
    let cache = MenuCache {
        version: 1,
        locale: "ru".into(),
        enabled: false,
        show_settings_item: true,
        titles: default_titles(),
        providers: vec![MenuProvider {
            id: "opencode-go".into(),
            label: "OpenCode Go".into(),
            model: "deepseek-v4.1-flash".into(),
            has_key: true,
        }],
    };
    let json = serde_json::to_string(&cache).unwrap();
    assert!(json.contains("\"has_key\":true"));
    assert!(json.contains("\"locale\":\"ru\""));
    assert_eq!(serde_json::from_str::<MenuCache>(&json).unwrap(), cache);
}

#[test]
fn request_round_trips_and_is_size_capped() {
    let req = LaunchRequest {
        version: 1,
        provider: Some("transitcard".into()),
        paths: vec![PathBuf::from(r"C:\work\a.txt")],
        settings: false,
        setup: false,
    };
    let dir = tempfile::tempdir().unwrap();
    let path = write_request(&req, dir.path()).unwrap();
    assert_eq!(read_request(&path).unwrap(), req);

    let big = LaunchRequest { paths: vec![PathBuf::from("a".repeat(MAX_REQUEST_BYTES as usize))], ..req };
    assert!(write_request(&big, dir.path()).is_err());
}
```
Add tests for: wrong `version` rejected; empty `paths` with `settings=false, setup=false` rejected; relative path rejected; `settings`/`setup` both true rejected; unknown fields rejected; request file name is a `.json` in the given dir.

`crates/wit-core/tests/menu_contract.rs`: replace/extend to assert `locale` is concrete (`system` + `sys-locale` mock cannot be injected; use explicit `"ru"`), `enabled`/`show_settings_item` copied from `cfg.menu`, `has_key` from the map (missing id → false), providers sorted, cache write under 64 KiB.

`config_contract.rs`: `ui.locale = "system"` validates; `"ru"`, `"zh-CN"`, `"en"` validate; `"de"` is rejected; `UiConfig::default().locale == "system"`.

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p wit-contract -p wit-core --test menu_contract --test config_contract`
Expected: compile errors for the missing types/functions.

- [ ] **Step 3: Implement `wit-contract`**

`crates/wit-contract/Cargo.toml`: dependencies `serde` (derive), `serde_json`, `tempfile` (dev), `thiserror`; `[lints] workspace = true`.

`menu.rs`: move the existing `MenuTitleSet`/`MenuTitles`/`MenuProvider`/`MenuCache` types from `wit-core::menu`, add `enabled`, `show_settings_item`, `MenuProvider.has_key` (`#[serde(default)]` for has_key; `#[serde(default = "default_true")]` for the menu flags so older caches remain readable). Keep `#[serde(rename = "zh-CN")]` on `zh_cn`.

`request.rs`:
```rust
pub fn request_dir() -> PathBuf { std::env::temp_dir().join("what-is-this") }

pub fn write_request(req: &LaunchRequest, dir: &Path) -> Result<PathBuf, RequestError> {
    req.validate()?;
    std::fs::create_dir_all(dir)?;
    let name = format!("{:x}-{:x}-{:x}.json", std::process::id(), now_nanos(), NEXT.fetch_add(1, Ordering::Relaxed));
    let path = dir.join(name);
    let raw = serde_json::to_vec(req)?;
    if raw.len() as u64 > MAX_REQUEST_BYTES { return Err(RequestError::TooLarge); }
    std::fs::write(&path, raw)?;
    Ok(path)
}
```
`validate`: version == 1; `settings && setup` rejected; if neither, `paths` non-empty; each path absolute, count ≤ 1000, UTF-8 length ≤ 32_768; provider id charset `[a-z0-9_-]` when present.
`read_request`: `fs::metadata` size cap, read, `serde_json::from_slice`, validate.
`RequestError`: `Io`, `Json`, `Invalid(String)`, `TooLarge`; implement `Display`/`Error`.

- [ ] **Step 4: Implement locale resolution in `wit-core`**

Add `sys-locale = "0.3"` to `crates/wit-core/Cargo.toml` and `wit-contract` to workspace deps. `locale.rs`:
```rust
pub const SUPPORTED_LOCALES: [&str; 3] = ["en", "ru", "zh-CN"];

pub fn system_locale() -> &'static str { map_locale(&sys_locale::get_locale().unwrap_or_default()) }

pub fn resolve_locale(raw: &str) -> &'static str {
    match raw.trim() {
        "" | "system" => system_locale(),
        other => map_locale(other),
    }
}

fn map_locale(raw: &str) -> &'static str {
    let lower = raw.to_ascii_lowercase();
    if lower.starts_with("ru") { "ru" }
    else if lower.starts_with("zh") { "zh-CN" }
    else if lower.starts_with("en") { "en" }
    else { "en" }
}
```
Tests: `ru-RU`, `ru`, `zh-Hans-CN`, `zh-CN`, `en-US`, `de-DE`, `system` (with a test-only injection? `resolve_locale` uses the real OS; assert `system_locale()` is one of the three and `resolve_locale("system") == system_locale()`; do not assert a specific machine language in unit tests).

- [ ] **Step 5: Update config and menu builder**

`UiConfig::default().locale = "system"`; validation: `locale` must be `"system"` or one of `SUPPORTED_LOCALES`, else `WitError::Config("ui.locale must be system, en, ru or zh-CN, got ...")`.
`wit-core/src/menu.rs`: re-export contract types; `build_menu_cache` uses `resolve_locale(&cfg.ui.locale)`, `cfg.menu.enabled`, `cfg.menu.show_settings_item`, and the key map. `write_menu_cache` serializes, checks `raw.len() <= 64 * 1024` (error `WitError::Config("menu cache exceeds 64 KiB")`), writes atomically as today.
CLI: `common::key_presence(cfg)` delegates to `wit_core::menu::key_presence(cfg, keyring_disabled())`; the core policy counts a keyring/env key and keyless **local** providers as usable, and missing/cloud-none/unavailable as not usable. Update `config set` and `setup` to pass it to `write_menu_cache`.

- [ ] **Step 6: Run the tests**

Run: `cargo test -p wit-contract -p wit-core -p wit-cli`
Expected: all pass, including the new contract/menu/config tests.

- [ ] **Step 7: Commit**

```bash
git add crates/wit-contract Cargo.toml Cargo.lock crates/wit-core crates/wit-cli
git commit -m "feat(contract): add launch request and system-localized menu cache"
```

---

### Task 2: CLI `open` and request-file launch

**Files:**
- Modify: `crates/wit-cli/src/cli.rs`, `crates/wit-cli/src/commands/mod.rs`, `crates/wit-cli/src/commands/common.rs`
- Create: `crates/wit-cli/src/commands/open.rs`
- Create: `crates/wit-cli/tests/open_cli.rs`
- Modify: `README.md`, `docs/cli.md` (open command)

**Interfaces:**
- Consumes: `wit_contract::request::{LaunchRequest, write_request, request_dir}`; `wit_contract::menu` not needed here.
- Produces: `what-is-this open [--provider ID] [--settings] [--request-stdin] [PATH]...`.
- Produces in `common`: `gui_path() -> wit_core::Result<PathBuf>` (env `WIT_GUI_PATH` > `HKCU\Software\LV24\WhatIsThis\GuiPath` > `WhatIsThis.exe` next to the CLI); `launch_gui(request: &Path) -> wit_core::Result<()>`.

- [ ] **Step 1: Write the failing CLI tests**

`open_cli.rs`:
```rust
#[test]
fn open_writes_absolute_paths_and_provider() {
    // temp config + WIT_GUI_PATH pointing to a fake recorder or nonexistent path
    // run: open --provider transitcard file.txt
    // assert: one .json in %TEMP%\what-is-this, version 1, provider, absolute path
}
```
Use a test seam `WIT_GUI_PATH` pointing to a small recorder executable. Build the recorder as a `#[test]`-only binary? Simpler: `WIT_GUI_PATH` points to a `.cmd` that copies `%2` (request path) to a marker file; `Command` can spawn `.cmd` on Windows via `cmd /c`, but `Command::new(".cmd")` works with `CreateProcess`? It does through PATHEXT? Rust's `Command` does not use PATHEXT; `.cmd` may work via `cmd.exe /c` only. Add `WIT_GUI_LAUNCHER`? Better: `launch_gui` uses `Command::new(gui)`; tests can set `WIT_GUI_PATH` to a copy of `cmd.exe`? Then args `--request-file` would be treated as a command. Not good.
Use a **test-only recorder binary** in the CLI crate: `crates/wit-cli/tests/fixtures/gui-recorder.rs` built with `cargo build --bin`? `assert_cmd` tests can use `env!("CARGO_BIN_EXE_what-is-this")`; add a second binary `[[bin]] name = "wit-test-gui-recorder"`? It would ship unless `required-features`/`[[test]]`. Simpler: test `open` with `--settings` and `WIT_GUI_PATH` pointing to a nonexistent path; assert the request file is written *before* launch and exit code is 4/3 with a clear error. The request-file content is the main contract; launch smoke is manual. Add a unit test for `build_request` and `gui_path` precedence. Accept.
```
#[test] open_without_gui_writes_request_then_errors
  run with WIT_GUI_PATH = temp/nonexistent.exe
  assert exit 1/3? choose Config=3, stderr "GUI not installed"
  find request file, parse, assert paths absolute, provider
```
Also `open --request-stdin` with a JSON document writes it and tries launch; `open --settings` with no paths succeeds to request stage; `open` with no path and no settings/stdin is clap exit 2.

- [ ] **Step 2: Run to see failures**

Run: `cargo test -p wit-cli --test open_cli`
Expected: unknown subcommand `open`.

- [ ] **Step 3: Implement the command**

`cli.rs`:
```rust
Open {
    #[arg(long, value_name = "ID")] provider: Option<String>,
    #[arg(long)] settings: bool,
    #[arg(long)] request_stdin: bool,
    #[arg(value_name = "PATH", num_args = 0.., required_unless_present_any = ["settings", "request_stdin"])]
    paths: Vec<PathBuf>,
},
```
Clap conflicts: `--request-stdin` conflicts with `paths`/`--provider`/`--settings` (the JSON is authoritative); `--settings` conflicts with `--provider`? Settings can carry no provider; allow provider ignored? Reject with clap conflict.
`open.rs`:
- If `request_stdin`: read stdin string (cap 256 KiB), `serde_json::from_str::<LaunchRequest>`, validate via `read_request`-style helper (add `LaunchRequest::validate` public), write to `request_dir()`.
- Else: `paths` canonicalize (absolute; missing → `WitError::Config`), build `LaunchRequest { version:1, provider, paths, settings, setup:false }`.
- `launch_gui(&path)`; if it fails, `fs::remove_file(&path)` and return `WitError::Config("GUI not installed; run `what-is-this menu install`...")`.
`common::gui_path`:
- `WIT_GUI_PATH` env override (documented test/portable seam).
- Windows registry `HKCU\Software\LV24\WhatIsThis\GuiPath` via `winreg` crate? Add `winreg = "0.55"` (Windows-only) or use `powershell` (no). Add `winreg` target dep. For non-Windows, `what-is-this` next to CLI.
- Fallback `current_exe().parent().join("WhatIsThis.exe")`, check `is_file`.
`launch_gui`: `Command::new(gui).arg("--request-file").arg(path).spawn()?`; on Windows use `CREATE_NO_WINDOW`? The GUI is windows subsystem; no console. `Command` with `.creation_flags(0x08000000)` via `std::os::windows::process::CommandExt` (CREATE_NO_WINDOW) to be safe.
- No stdout output on success.

- [ ] **Step 4: Run the tests**

Run: `cargo test -p wit-cli --test open_cli && cargo test -p wit-cli`
Expected: pass; no regression in ask/config/providers/setup.

- [ ] **Step 5: Update docs**

`docs/cli.md`: add `open` section with flags, request-file contract, GUI-not-installed error; `README.md` usage snippet.

- [ ] **Step 6: Commit**

```bash
git add crates/wit-cli README.md docs/cli.md
git commit -m "feat(cli): add open command and request-file launch"
```

---

### Task 3: Tauri scaffold and backend state

**Files:**
- Create: `apps/desktop/package.json`, `pnpm-lock.yaml`, `index.html`, `vite.config.ts`, `tsconfig.json`, `tsconfig.node.json`, `eslint.config.js`, `vitest.config.ts`, `.gitignore`
- Create: `apps/desktop/src/main.tsx`, `src/App.tsx`, `src/styles.css`, `src/test/setup.ts`
- Create: `apps/desktop/src-tauri/Cargo.toml`, `build.rs`, `tauri.conf.json`, `capabilities/default.json`, `icons/*`, `src/main.rs`, `src/lib.rs`, `src/state.rs`, `src/commands/mod.rs`, `src/commands/state.rs`, `src/commands/providers.rs`, `src/request.rs`
- Modify: root `Cargo.toml` (members, default-members), root `pnpm-workspace.yaml`, root `package.json`
- Modify: `.gitignore`, `.github/workflows/ci.yml`

**Interfaces:**
- `#[tauri::command] get_state() -> AppStateDto`
- `#[tauri::command] save_provider(input: ProviderInput) -> AppStateDto`
- `#[tauri::command] remove_provider(id: String) -> AppStateDto`
- `#[tauri::command] set_default_provider(id: String) -> AppStateDto`
- `#[tauri::command] test_provider(id: String) -> ProviderTestDto`
- `#[tauri::command] list_models(id: String, refresh: bool) -> Vec<String>`
- `#[tauri::command] save_settings(input: SettingsInput) -> AppStateDto`
- `#[tauri::command] chat_start(request_id: String, prompt: String)`
- `#[tauri::command] chat_cancel(request_id: String)`
- `AppStateDto { config, providers, default_provider, locale, system_locale, menu_status, gui_path, version }`; `ProviderDto { id, label, kind, base_url, model, has_key, local }`; `ProviderTestDto { ok, message, model_count }`.

- [ ] **Step 1: Scaffold and wire the workspace**

Root `Cargo.toml`:
```toml
members = ["crates/wit-core", "crates/wit-cli", "crates/wit-mcp", "crates/wit-contract", "crates/wit-menu", "crates/wit-shell", "apps/desktop/src-tauri"]
default-members = ["crates/*"]
```
(Add the new crates as they land; Task 1 adds contract, Task 6/7 add menu/shell. For Task 3, add only `apps/desktop/src-tauri` and contract.)
Root `package.json`: `"private": true`, `"packageManager": "pnpm@9.15.0"`, scripts `"desktop:dev": "pnpm --filter desktop tauri dev"`, etc. `pnpm-workspace.yaml`: `packages: ["apps/*"]`.

`apps/desktop/package.json` exact deps per research: `@tauri-apps/api 2.13.0`, `@tauri-apps/cli 2.13.0`, `react 19.3.1`, `react-dom 19.3.1`, `react-markdown`, `remark-gfm`; dev: `vite 8.4.0`, `@vitejs/plugin-react 6.3.0`, `typescript ~6.0.3`, `vitest 5.1.2`, `jsdom 31.0.1`, `@testing-library/react 16.3.3`, `@testing-library/dom 10.4.2`, `@testing-library/user-event 14.6.13`, ESLint + `typescript-eslint` + `eslint-plugin-react-hooks`.

`tauri.conf.json` per research: productName `What is this` (Tauri 2.13 rejects `?`; the window title is the localized `What is this?`), `mainBinaryName: "WhatIsThis"`, identifier `by.lv24.whatisthis`, devUrl `http://localhost:1420`, frontendDist `../dist`, window 520×680 centered, CSP, NSIS currentUser. `capabilities/default.json` only `core:event:default`.

- [ ] **Step 2: Implement backend state and request handling**

`state.rs`: `AppState { paths: AppPaths, config: Config, user_path: PathBuf, session: Mutex<Option<Session>>, chat: Mutex<Option<JoinHandle<()>>> }`. Load `Config::load` at startup; if no config, `Config::default()` (GUI first-run). `request.rs`: `parse_args(args: &[String]) -> Option<PathBuf>` for `--request-file`; `read_request_from_dir(path, &request_dir())` (containment: parent must be the request dir and `.json`), delete only after a successful read; `apply_request(app, request)`: if settings → emit `app://open-settings`; if setup or `config.providers.is_empty()` → emit `app://open-setup`; else store paths and emit `app://request` with `{paths}`.
Single-instance plugin registered first; callback parses args, reads request, focuses window, emits.
Startup: parse `std::env::args()` for `--request-file` and apply after the window is ready (`setup` hook).
`get_state`: map config to DTO; `has_key` via `resolve_api_key` (degrade to false); `menu_status` via `wit_shell::status()` (stub in Task 3 returning `{installed:false,...}` until Task 7).
`save_provider`/`remove_provider`/`set_default_provider`/`save_settings`: load user layer only (parse `paths.config_file()`; missing → `Config::default()`), mutate, validate, save atomically, reload merged, refresh menu cache with `wit_core::menu::key_presence` (no duplicate policy), return DTO. Keychain writes only on explicit key input; never return values.
`test_provider`/`list_models`: 15 s timeout; `list_models_cached(paths.cache_dir())`; errors sanitized.
`chat_start`: build context from `session.paths` with provider window; store bundle; spawn task with `ProviderClient`/`ChatSession`; emit `chat://delta` (coalesce 32 ms), `chat://done` (`{requestId, usage}`), `chat://error` (`{requestId, message}`); abort previous. `chat_cancel`: abort, emit done cancelled.

- [ ] **Step 3: Minimal React shell**

`App.tsx` calls `get_state`, shows the localized window title via `document.title`/Tauri `window.setTitle`, a header with provider/model, an empty chat area and a disabled composer; settings button opens a placeholder. This is the shell Task 4/5 fill in.

- [ ] **Step 4: Tests and build**

Add Rust unit tests for `parse_args`, `provider_dto`, `apply_request` decision (settings/setup/chat), and config write. Run:
`cargo test -p what-is-this-desktop`; `pnpm install`; `pnpm --filter desktop typecheck`; `pnpm --filter desktop build`; `pnpm --filter desktop test`.
Expected: all pass; GUI starts with `pnpm --filter desktop tauri dev`.

- [ ] **Step 5: CI**

Update `.github/workflows/ci.yml`: on Ubuntu run `cargo test --workspace --exclude what-is-this-desktop`; on Windows run full. Add Node/pnpm steps for `apps/desktop` (`pnpm install --frozen-lockfile`, typecheck/test/build) on both, with Tauri system deps only on Windows. Keep the existing fmt/clippy/deny and free runners.

- [ ] **Step 6: Commit**

```bash
git add Cargo.toml Cargo.lock apps/desktop pnpm-workspace.yaml package.json .github/workflows/ci.yml .gitignore
git commit -m "feat(desktop): scaffold Tauri app with shared state and request handling"
```

---

### Task 4: Chat UI, streaming and i18n

**Files:**
- Create: `apps/desktop/src/i18n/index.ts`, `src/i18n/types.ts`, `src/i18n/locales/{en,ru,zh-CN}.json`
- Create: `src/api/{chat.ts,events.ts,state.ts}`
- Create: `src/components/{Header,ContextBar,MessageList,Composer,ErrorBanner}.tsx`
- Modify: `src/App.tsx`, `src/styles.css`
- Create: `src/**/*.test.ts(x)`

**Interfaces:**
- `t(key: MessageKey, vars?: Record<string,string|number>) -> string`; `setLocale(locale: "en"|"ru"|"zh-CN")`; all three catalogs have identical key sets.
- `chatReducer(state, action)` handles `delta|done|error|reset|cancel`; ignores stale `requestId`.
- `startChat(prompt)` registers listeners before `invoke("chat_start", ...)`; `cancelChat()`.
- Events: `chat://delta {requestId,text}`, `chat://done {requestId,usage?}`, `chat://error {requestId,message}`, `app://request {paths}`, `app://second-instance {args,cwd}`, `app://open-settings`, `app://open-setup`.

- [ ] **Step 1: Write the failing tests**

- `i18n.test.ts`: `Object.keys(en)` equals `ru` and `zh-CN`; `t("header.context", {files:3})` interpolates; `resolveLocale("ru-RU")` → `ru`.
- `chatReducer.test.ts`: deltas append; done marks complete; error after partial keeps text; stale requestId ignored; reset clears.
- `events.test.ts`: request replacement cancels the old request and clears transcript.
- `markdown.test.tsx`: `<script>alert(1)</script>` is not rendered as HTML (react-markdown default), code blocks render.

Add `oxlint` as a dev dependency (TypeScript 6 is incompatible with the current `typescript-eslint` peer range) and a `pnpm lint` script (`oxlint src`). CI runs `pnpm lint` with the other UI checks.

- [ ] **Step 2: Run to see failures**

Run: `pnpm --filter desktop test`
Expected: missing modules/keys.

- [ ] **Step 3: Implement i18n and UI**

Catalogs: keys for app title, header (provider/model/files/tokens), context expand, composer placeholder, send/stop/new chat/copy, errors (no key, no providers, network, no context), settings labels, wizard steps, menu install status, locale names. Russian and Chinese translations are reasonable v1 wording; English is the source.
`App.tsx`: load state; resolve locale (`config.locale === "system" ? system_locale : config.locale`); set window title; listen to events; header with provider/model dropdown (models from `list_models`; model switch is per-session), context bar (files count/bytes/tokens, expandable list), messages with markdown, composer (Enter sends, Shift+Enter newline), stop, new chat, copy, error banner, gear.
Streaming: reducer + event listeners; coalesce not needed in UI; cleanup on unmount; StrictMode-safe.
New request: replace session (cancel current, clear transcript, set paths/context, update header).
No key: inline error with Settings shortcut.

- [ ] **Step 4: Run tests/build**

Run: `pnpm --filter desktop test`, `pnpm --filter desktop typecheck`, `pnpm --filter desktop build`.
Expected: pass; `pnpm --filter desktop tauri dev` shows a working chat window (manual).

- [ ] **Step 5: Commit**

```bash
git add apps/desktop/src apps/desktop/package.json apps/desktop/pnpm-lock.yaml
git commit -m "feat(desktop): add streaming chat UI with system localization"
```

---

### Task 5: Settings and first-run wizard

**Files:**
- Create: `apps/desktop/src/views/Settings.tsx`, `src/views/Wizard.tsx`, `src/components/ProviderForm.tsx`, `src/api/settings.ts`
- Modify: `src/App.tsx`, `src/i18n/locales/*.json`
- Modify: `src-tauri/src/commands/settings.rs`, `src-tauri/src/commands/setup.rs`, `src-tauri/src/state.rs`
- Create: `src/**/*.test.ts(x)` for pure helpers

**Interfaces:**
- `SettingsInput { default_provider, locale, theme, context: { max_files, max_file_bytes, max_total_bytes, use_gitignore, skip_secret_files, extra_ignore } }`
- `ProviderInput { id, kind, label, base_url, model, api_key: "keyring"|"none"|"env:NAME", context_window?, max_output_tokens, allow_insecure_http, headers }` plus optional `secret: Option<String>` (write-only; never returned).
- `WizardInput` reuses `ProviderInput` + `set_default: bool`.
- Backend: `save_provider` stores a provided secret in the keychain under the provider id; `test_provider`/`list_models`; `save_settings` writes the user layer, validates, refreshes the menu cache; `menu_status`/`install_menu` (Task 7 wiring; until then a disabled placeholder with a clear message).

- [ ] **Step 1: Write failing tests**

- `providerForm.test.ts`: id charset, URL validation (`https`, loopback `http`, opt-in non-loopback http), empty model, env ref format.
- `wizard.test.ts`: step order preset → URL → key → models → default → menu; cannot finish without a model; system locale preselected.
- Rust: `save_provider` writes only the user layer (overlay not promoted), `save_settings` rejects invalid locale/budgets, key is stored/cleared without appearing in DTOs.

- [ ] **Step 2: Implement settings**

Providers table with add/edit/remove, key state (keyring/env/missing), test, model list refresh, default provider; context budgets/ignore; locale select (`System`, English, Русский, 中文); theme; menu status/install; inline errors. No update controls (M4).
First-run wizard: opens when `config.providers.is_empty()` or `app://open-setup`; provider preset picker (all 15), base URL, key (empty allowed with a warning + manual model), model list/manual, default, menu install step (explains the one-time UAC/Dev Mode, can skip). System locale default; writes `locale = "system"` unless the user chooses a language.
Menu install calls `install_menu(false)`; on Dev Mode error, show the exact instructions ("enable Developer Mode or install the signed package") and keep the wizard usable.

- [ ] **Step 3: Run tests/build**

Run: `pnpm --filter desktop test`, `pnpm --filter desktop typecheck`, `cargo test -p what-is-this-desktop`.
Expected: pass.

- [ ] **Step 4: Manual smoke**

`pnpm --filter desktop tauri dev` from an empty temp `WIT_CONFIG_DIR`; complete the wizard with Ollama; verify config/keychain; open Settings and change locale; verify UI switches en/ru/zh-CN and `menu-cache.json` locale/titles update.

- [ ] **Step 5: Commit**

```bash
git add apps/desktop/src apps/desktop/src-tauri/src
git commit -m "feat(desktop): add settings and first-run wizard"
```

---

### Task 6: `wit-menu` COM DLL and command tree

**Files:**
- Create: `crates/wit-menu/Cargo.toml`, `build.rs`, `src/lib.rs`, `src/tree.rs`, `src/cache.rs`, `src/com.rs`, `src/spawn.rs`
- Create: `crates/wit-menu/tests/tree.rs`
- Modify: root `Cargo.toml` members
- Modify: `packaging/windows/msix/AppxManifest.xml` (Task 7)

**Interfaces:**
- `MenuTree::load(cache_path: &Path) -> MenuTree` (cache mtime, fallback setup tree).
- `MenuNode { title: String, kind: NodeKind, state: NodeState }`; `NodeKind::{Root, Provider { id }, Settings, Setup}`; `NodeState::{Enabled, Disabled}`.
- `MenuTree::root_title()`, `children()`, `root_has_subcommands()`, `provider_for(id)`.
- `pub const CLSID_MENU: GUID = ...` (`6F1E9C2A-4B3D-4E7A-9C51-8A2B0D3E4F02`); `APPID_SURROGATE = ...4F01`.
- `spawn::launch(request: &LaunchRequest) -> Result<(), SpawnError>` (writes request and spawns GUI).

- [ ] **Step 1: Write the failing tree tests**

```rust
#[test] zero_providers_is_setup_root_not_hidden() { ... title == titles.setup; flags == 0; state Enabled; children empty }
#[test] one_provider_is_direct_root() { ... flags == 0; invoke provider }
#[test] multiple_providers_have_subcommands_and_settings() { ... flags == ECF_HASSUBCOMMANDS; children labels "label · model"; settings last }
#[test] missing_key_provider_is_disabled() { ... child state Disabled }
#[test] menu_disabled_hides_root() { ... state Hidden }
#[test] ru_locale_uses_russian_titles() { ... }
#[test] corrupt_cache_falls_back_to_setup() { ... }
```

- [ ] **Step 2: Implement cache/tree**

`cache.rs`: `MenuCache::load(path)` with `fs::metadata().modified()`; cache in a `OnceLock`/`Mutex` with `(mtime, tree)`; if missing/corrupt, `MenuTree::setup_fallback(locale)`. `resolve_title(cache.locale)` with English fallback; if cache locale unsupported, use `GetUserDefaultUILanguage` via `windows` and map (`ru*`, `zh*`, else en).
`tree.rs`: pure builder from `MenuCache`:
- `enabled == false` → root Hidden.
- providers empty → root title `titles.setup`, no children, Invoke Setup.
- providers len == 1 and `has_key` → root title `titles.root`, no children, Invoke that provider.
- providers len == 1 and !has_key → root title `titles.root`, children = that provider Disabled + Settings (if enabled).
- providers len > 1 → root title, children = each provider (`label · model`, Enabled iff has_key) + Settings.
- Settings child only when `show_settings_item`; separator node before Settings (if supported).

- [ ] **Step 3: Implement COM**

`com.rs`:
- `DllMain` returns TRUE; `DllGetClassObject` returns the class factory for `CLSID_MENU`; `DllCanUnloadNow` from a global object count.
- `#[implement(IExplorerCommand)] struct RootCommand { tree: MenuTree }`; methods:
  - `GetTitle` → `SHStrDupW` of root title; `GetIcon` → `SHStrDupW` of `"<gui_path>,0"` or `E_NOTIMPL`; `GetToolTip` → `E_NOTIMPL`.
  - `GetCanonicalName` → `CLSID_MENU`.
  - `GetState` → Enabled/Disabled/Hidden from tree; `fOkToBeSlow` ignored (cache is in memory).
  - `GetFlags` → `ECF_HASSUBCOMMANDS` when children exist, else 0.
  - `EnumSubCommands` → `IEnumExplorerCommand` over child commands (provider/settings/separator).
  - `Invoke` → enumerate `IShellItemArray` (`SIGDN_FILESYSPATH`), build `LaunchRequest` with provider/settings/setup, write request, spawn GUI; return `S_OK` even if spawn fails? Show `MessageBoxW` localized error; return `S_OK` to avoid Explorer error UI. Test spawn separately.
- `IEnumExplorerCommand`: `Next` (`S_OK`/`S_FALSE`, `AddRef`), `Skip`/`Clone` `E_NOTIMPL`, `Reset` `S_OK`.
- All `LPWSTR` via `SHStrDupW`; panic guard `catch_unwind` around exports; no panic across COM.
- `#![allow(unsafe_code)]` with a comment; no `tokio`, no `reqwest`, no keyring; deps `windows`, `wit-contract`, `serde_json` (cache only), `serde`.

- [ ] **Step 4: Build and unit tests**

Run: `cargo test -p wit-menu` (Windows; non-Windows stub compiles), `cargo clippy -p wit-menu --all-targets -- -D warnings`, `cargo build -p wit-menu --release`.
Expected: tests pass; `target/release/WhatIsThis.Menu.dll` exists (check `dumpbin /exports` or `Get-Item`).

- [ ] **Step 5: Commit**

```bash
git add crates/wit-menu Cargo.toml Cargo.lock
git commit -m "feat(menu): add IExplorerCommand DLL and localized command tree"
```

---

### Task 7: Sparse MSIX, install/uninstall and CLI `menu`

**Files:**
- Create: `crates/wit-shell/Cargo.toml`, `src/lib.rs`, `src/registry.rs`, `src/msix.rs`, `src/status.rs`
- Create: `packaging/windows/msix/AppxManifest.xml`, `Assets/*`, `Install-Dev.ps1`, `Uninstall.ps1`, `Build-Msix.ps1`, `dev-cert.ps1`, `README.md`
- Create: `crates/wit-cli/src/commands/menu.rs`
- Modify: `crates/wit-cli/src/cli.rs`, `commands/mod.rs`, `tests/menu_cli.rs`, root members
- Modify: `apps/desktop/src-tauri/src/commands/settings.rs` (wire `menu_status`/`install_menu`)

**Interfaces:**
- `MenuStatus { installed: bool, top_level: bool, fallback: bool, cache_present: bool, gui_path: Option<PathBuf>, package_name: String, version: String }`
- `install(dev: bool) -> Result<MenuStatus>`; `uninstall() -> Result<MenuStatus>`; `status() -> MenuStatus`.
- CLI: `what-is-this menu install|uninstall|status [--dev]`; stdout lines; exit 0/3/4 per failure.

- [ ] **Step 1: Write the manifest and assets**

Use the research skeleton exactly (`desktop5:ItemType` for `*` and `Directory`, `com:SurrogateServer`, `uap10:AllowExternalContent`, `runFullTrust`, `unvirtualizedResources`, `AppListEntry="none"`, `Identity Name="LV24.WhatIsThis" Publisher="CN=LV24" Version="1.0.0.0" ProcessorArchitecture="neutral"`), with `Application Executable="WhatIsThis.exe"` and CLSID `6F1E9C2A-4B3D-4E7A-9C51-8A2B0D3E4F02`, AppID `...4F01`. Assets: generate placeholder 44/150/Store PNGs (Tauri icon set) and commit them; branding is a later owner task.
`com:Class Path="WhatIsThis.Menu.dll"` resolves against the external location; the external location must contain `WhatIsThis.exe`, `what-is-this.exe`, `WhatIsThis.Menu.dll`.

- [ ] **Step 2: Implement `wit-shell`**

`registry.rs`: write/remove `HKCU\Software\Classes\*\shell\LV24WhatIsThis` and `Directory\shell\LV24WhatIsThis`; `MUIVerb` = localized root title (literal, from cache; fallback "What is this?"), `Icon` = `<GuiPath>,0`, `MultiSelectModel="Player"`, `command` default = `"<dir>\what-is-this.exe" open "%1"`. Also write `HKCU\Software\LV24\WhatIsThis\GuiPath` and `MenuDllPath`.
`msix.rs`: `install_dev(external_dir, manifest_path)` runs `Add-AppxPackage -Register <manifest> -ExternalLocation <external_dir>`; check Developer Mode (`AllowDevelopmentWithoutDevLicense=1`) and return `Config("Developer Mode is required for the top-level menu; enable it once in Settings → For developers")` otherwise. `install_signed(msix_path, external_dir)` uses `Add-AppxPackage -Path` (for future signing). `uninstall` runs `Get-AppxPackage -Name LV24.WhatIsThis | Remove-AppxPackage` and removes registry keys/cache. Use `Command::new("powershell.exe").args(["-NoProfile","-NonInteractive","-Command", ...])` with fixed strings, no user input interpolated except validated paths; quote paths.
`status.rs`: `Get-AppxPackage -Name LV24.WhatIsThis` parse (name/status), registry checks, cache mtime, GUI path. Pure parsers tested with fixture strings.

- [ ] **Step 3: CLI `menu` command**

`menu install --dev` finds the external dir (default `target\release`, overridable `--external-dir`), manifest path via `--manifest` or repo `packaging\windows\msix\AppxManifest.xml`; writes registry fallback; registers package; prints `ok: registry fallback installed`, `ok: top-level menu registered (dev)` or the Dev Mode error. `--no-top-level` registry-only. `status` prints `top-level: yes/no`, `fallback: yes/no`, `cache: yes/no`, `gui: path`. `uninstall` removes both and prints. Tests: pure command builders/status parsers; `menu status` on a temp config; no real package install in tests.

- [ ] **Step 4: Wire desktop menu commands**

`install_menu(dev)` calls `wit_shell::install(dev)`; `menu_status` returns `MenuStatus`; `save_settings`/wizard refresh the cache. The settings UI shows status and an install button; errors are inline with the Dev Mode instruction.

- [ ] **Step 5: Build and install smoke**

Run:
```powershell
cargo build -p wit-cli -p wit-menu -p wit-desktop --release
pnpm --filter desktop tauri build
what-is-this menu install --dev --external-dir target\release
what-is-this menu status
```
Expected: package registered, registry fallback written, cache present; right-click a file/folder shows the top-level item in Russian; multi-select shows one window with all paths; Settings opens; missing-key provider disabled; zero providers shows setup. Restart Explorer only if needed. Record commands/output in the report.

- [ ] **Step 6: Commit**

```bash
git add crates/wit-shell crates/wit-cli packaging apps/desktop/src-tauri/src
git commit -m "feat(windows): install sparse MSIX menu with registry fallback"
```

---

### Task 8: NSIS packaging, docs and final verification

**Files:**
- Create: `packaging/windows/nsis/hooks.nsh` (or Tauri NSIS template fragment), `packaging/windows/README.md`
- Modify: `apps/desktop/src-tauri/tauri.conf.json` (bundle resources/hooks), `README.md`, `docs/desktop.md`, `docs/windows-menu.md`, `AGENTS.md`, `.github/workflows/ci.yml`
- Create: `.superpowers/sdd/2026-11-30-what-is-this-desktop/final-report.md` (ignored)

**Interfaces:**
- NSIS bundles `WhatIsThis.exe`, `what-is-this.exe`, `what-is-this-mcp.exe`, `WhatIsThis.Menu.dll`, `packaging/windows/msix/*`; install hook writes registry fallback; optional top-level registration with one UAC prompt; uninstall hook removes both.
- Docs cover install, Developer Mode/UAC, localization, menu usage, uninstall, troubleshooting.

- [ ] **Step 1: NSIS hook and bundle resources**

Add the Tauri NSIS hook:
- `install`: write HKCU fallback; if the user accepts, run `what-is-this menu install --dev` elevated? For a signed release, `menu install` (no `--dev`); for v1 dev, explain.
- `uninstall`: run `what-is-this menu uninstall` (best effort), remove cache/registry.
- Bundle resources: Tauri `bundle.resources` copies the CLI/MCP/DLL and manifest/scripts next to the app.
Test `pnpm --filter desktop tauri build`; inspect the NSIS installer; install with `currentUser`, verify files/registry; uninstall.

- [ ] **Step 2: Docs**

`docs/desktop.md`: chat, provider/model switching, settings, wizard, request-file/single-instance behavior, privacy.
`docs/windows-menu.md`: top-level vs fallback, Developer Mode/UAC, install/status/uninstall, localization, troubleshooting (restart Explorer, duplicate entries, wrong arch).
Update `README.md` quickstart and "not yet included" (updater/macOS/Linux remain).
Update `AGENTS.md` DoD: desktop crate is Windows-only; `pnpm` commands; CI excludes it on Ubuntu.

- [ ] **Step 3: Full verification**

Run:
```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check
pnpm install --frozen-lockfile
pnpm lint
pnpm typecheck
pnpm test
pnpm build
pnpm --filter desktop tauri build
what-is-this menu status
```
Manual smoke (record in final report): file, folder, multi-select, provider submenu, Settings, missing-key disabled, zero providers setup, ru-RU titles, locale switch to en/zh, Explorer restart, uninstall/reinstall. Capture screenshots of the menu and settings; attach to the owner report.

- [ ] **Step 4: Final review**

Run a skeptical whole-branch review of `feat/desktop-shell` against this plan and the spec; fix blockers; update the ledger. Do not merge/push without owner approval.

- [ ] **Step 5: Commit**

```bash
git add packaging apps/desktop docs README.md AGENTS.md .github
git commit -m "docs: document desktop app and Windows menu installation"
```

---

## Execution Notes

- Wave 1: Tasks 1 and 2 (contract/locale + CLI open) in parallel; disjoint files (`wit-contract`/`wit-core`/CLI config vs CLI open; both touch `common.rs`, so one agent owns that file and the other uses a new module `open.rs` + `cli.rs`; sequence `common.rs` edits or give Task 2 ownership of `common.rs` and Task 1 coordinates).
- Wave 2: Task 3 (backend) then Task 4 (UI) — the UI depends on command/DTO names; do not run in parallel.
- Wave 3: Task 5 (settings/wizard) and Task 6 (menu DLL) in parallel; disjoint Rust/TS zones.
- Wave 4: Task 7 (MSIX/install) then Task 8 (packaging/docs), with the manual Explorer smoke owned by the parent/owner.
- Every task gets an independent reviewer; parent integrates and commits. The Developer Mode UAC was enabled on 2026-11-30 with owner approval.
