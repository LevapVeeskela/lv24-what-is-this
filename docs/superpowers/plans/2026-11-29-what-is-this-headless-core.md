# What Is This? — Headless Core, CLI and MCP Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Ship a working `what-is-this` CLI and stdio MCP server that can ask any configured LLM about selected files and folders, with providers, OS keychain, token-aware context and tests.

**Architecture:** A Rust workspace with `wit-core` (config, secrets, providers, context, chat, menu cache), `wit-cli` (clap commands) and `wit-mcp` (rmcp server). The GUI and the Windows shell integration are separate later plans and are not built here. `wit-core` is a library: no printing, no process exit, logs only through `tracing`.

**Tech Stack:** Rust 1.95, edition 2024, resolver 3; tokio 1.54; reqwest 0.13 with rustls; clap 4.6; rmcp 3.12 (`default-features = false`); keyring 4.2 (`v1`); ignore 0.4; toml 1.2; toml_edit 0.25; wiremock 0.6; assert_cmd 2.2.

**Spec:** `docs/superpowers/specs/2026-11-29-what-is-this-design.md`

## Preconditions

- Working directory: `C:\0project\lv24-what-is-this\main`. Create it, `git init` it, and move this plan and the spec into `main/docs/superpowers/{plans,specs}/` before Task 1. The remote is added later by the owner.
- Owner machine: Rust 1.95, Node 24, pnpm 12 (Node is only needed from the desktop plan onward).

## Global Constraints

- Rust toolchain pinned to `1.95.0`; edition `2024`; workspace resolver `3`.
- crates.io dependencies only, no git dependencies, no path dependencies outside the workspace. Use the newest stable release at implementation time and commit both lockfiles. `rmcp` must use `default-features = false` with `["base64", "macros", "server", "transport-io", "schemars"]` to avoid the `chrono` advisory.
- No secrets in source, config, tests, logs or fixtures. Tests use `MemoryStore`, never the real keychain.
- `wit-core` and `wit-mcp` start with `#![forbid(unsafe_code)]`; `wit-cli` too.
- MCP stdout is JSON-RPC only; every diagnostic goes to stderr.
- File encoding: UTF-8, LF; `.gitattributes` enforces `* text=auto eol=lf`.
- Commits: Conventional Commits (`feat(core): ...`, `test(cli): ...`, `chore(repo): ...`).
- Every task ends green: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, relevant `cargo test`, and `cargo deny check` once Task 1 adds it.
- CLI human-facing text is English in this plan. The localized GUI and menu strings come in the desktop plan.
- The spec is the contract. If a detail here contradicts it, stop and report; do not silently change the spec.

## Review Focus

These are the inputs and failure modes most likely to bite a real user; each gets a test in the task that owns the code.

1. A file with NUL bytes or invalid UTF-8 in the selection must be skipped with a reason, never panic or corrupt the prompt. (Tasks 9–10.)
2. A selection larger than the model window must truncate and still answer; it must not be sent whole. (Task 10.)
3. A provider returning non-2xx, malformed SSE or a dropped connection must produce a typed error on stderr and never leak the API key. (Tasks 4–8, 14.)
4. A missing path, an empty path list and an empty folder must fail or succeed clearly, without hanging. (Tasks 9–10, 14.)
5. `--json` stdout must be exactly one JSON object; logs and progress go to stderr. (Task 14.)
6. `.env`, `*.pem`, `id_rsa*` and similar files must not be inlined by default. (Task 9.)
7. Windows paths with spaces, Cyrillic and non-ASCII names must round-trip through config, context and CLI output. (Tasks 9, 12, 14.)
8. MCP stdout must contain no log line before, between or after JSON-RPC messages. (Task 16.)

---

### Task 1: Workspace scaffold, tooling and CI

**Files:**
- Create: `Cargo.toml`, `rust-toolchain.toml`, `.gitignore`, `.gitattributes`, `rustfmt.toml`, `clippy.toml`, `deny.toml`
- Create: `LICENSE-MIT`, `LICENSE-APACHE`, `README.md`, `AGENTS.md`
- Create: `crates/wit-core/Cargo.toml`, `crates/wit-core/src/lib.rs`
- Create: `crates/wit-cli/Cargo.toml`, `crates/wit-cli/src/main.rs`
- Create: `crates/wit-mcp/Cargo.toml`, `crates/wit-mcp/src/lib.rs`, `crates/wit-mcp/src/main.rs`
- Create: `.github/workflows/ci.yml`

**Interfaces:**
- Consumes: nothing.
- Produces: workspace members `wit-core`, `wit-cli`, `wit-mcp`; `wit_core::VERSION` (`&str`, `env!("CARGO_PKG_VERSION")`); binaries `what-is-this` and `what-is-this-mcp`; CI that runs fmt, clippy, tests and `cargo deny`.

- [ ] **Step 1: Create the workspace manifest**

`Cargo.toml`:

```toml
[workspace]
resolver = "3"
members = ["crates/wit-core", "crates/wit-cli", "crates/wit-mcp"]

[workspace.package]
version = "0.1.0"
edition = "2024"
rust-version = "1.95"
license = "MIT OR Apache-2.0"
publish = false

[workspace.lints.rust]
unsafe_code = "deny"

[workspace.lints.clippy]
all = "warn"

[workspace.dependencies]
wit-core = { path = "crates/wit-core", version = "0.1.0" }
wit-mcp = { path = "crates/wit-mcp", version = "0.1.0" }
anyhow = "1"
clap = { version = "4.6.10", features = ["derive"] }
directories = "6.0.0"
dialoguer = "0.12.0"
futures-util = "0.3.34"
globset = "0.4"
ignore = "0.4.35"
keyring = { version = "4.2.0", features = ["v1"] }
reqwest = { version = "0.13.5", default-features = false, features = ["json", "stream", "rustls"] }
rmcp = { version = "3.12.0", default-features = false, features = ["base64", "macros", "server", "transport-io", "schemars"] }
schemars = "1.2.3"
serde = { version = "1", features = ["derive"] }
serde_json = "1"
tempfile = "3.27.0"
thiserror = "2"
tokio = { version = "1.54.1", features = ["macros", "rt-multi-thread", "sync", "time", "process"] }
toml = "1.2.3"
toml_edit = "0.25.21"
tracing = "0.1.44"
tracing-subscriber = { version = "0.3", features = ["env-filter"] }
url = "2"
assert_cmd = "2.2.2"
predicates = "3.1.4"
wiremock = "0.6.5"
```

Each crate uses `[lints] workspace = true` and inherits `[package] version/edition/rust-version/license/publish = false`.

Per-crate dependencies:
- `wit-core`: `directories`, `globset`, `ignore`, `keyring`, `reqwest`, `serde`, `serde_json`, `tempfile`, `thiserror`, `tokio`, `toml`, `tracing`, `url`; dev-deps `wiremock`, `tempfile`.
- `wit-cli`: `clap`, `dialoguer`, `serde_json`, `tokio`, `toml_edit`, `wit-core`, `wit-mcp`; dev-deps `assert_cmd`, `predicates`, `tempfile`, `wiremock`, `tokio`.
- `wit-mcp`: `anyhow`, `rmcp`, `schemars`, `serde`, `serde_json`, `tokio`, `tracing`, `wit-core`; dev-deps `tempfile`, `serde_json`.

- [ ] **Step 2: Add the crate stubs**

`crates/wit-core/src/lib.rs`:

```rust
#![forbid(unsafe_code)]

//! Core library for What Is This?.

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
```

`crates/wit-cli/src/main.rs`:

```rust
#![forbid(unsafe_code)]

fn main() {
    println!("what-is-this {}", wit_core::VERSION);
}
```

`crates/wit-mcp/src/lib.rs`:

```rust
#![forbid(unsafe_code)]

//! MCP server for What Is This?.
```

Add `[[bin]] name = "what-is-this" path = "src/main.rs"` to `wit-cli/Cargo.toml` and `[[bin]] name = "what-is-this-mcp" path = "src/main.rs"` to `wit-mcp/Cargo.toml`; the MCP binary is a stub that exits 0 for now.

- [ ] **Step 3: Add tooling files**

`rust-toolchain.toml`:

```toml
[toolchain]
channel = "1.95.0"
components = ["rustfmt", "clippy"]
profile = "minimal"
```

`deny.toml`: allow the licenses `MIT`, `Apache-2.0`, `BSD-3-Clause`, `ISC`, `Unicode-3.0`, `Zlib`, `MPL-2.0`, `CDLA-Permissive-2.0` (the last is the root-cert data license pulled by `rustls-platform-verifier`); deny unknown registries and git sources; advisories deny vulnerabilities and unmaintained crates; document the three Linux-only keyring/Secret-Service unmaintained advisories (`RUSTSEC-2026-0370/0371/0372`, no safe upgrade) in `ignore`; `wildcards = "deny"` for dependencies, with workspace path dependencies carrying an explicit `version`.

`.gitattributes`: `* text=auto eol=lf`, `*.ps1 text eol=crlf`, `*.bat text eol=crlf`.

`.gitignore`: `/target`, `**/*.rs.bk`, `.idea/`, `.vscode/`, `node_modules/`, `dist/`, `*.log`, `.env`.

`AGENTS.md` starts with: repo is open source (MIT OR Apache-2.0); spec first; no secrets; `cargo fmt/clippy/test/deny` are the definition of done; the desktop and shell plans are separate.

- [ ] **Step 4: Add CI**

`.github/workflows/ci.yml`:

```yaml
name: ci
on:
  push:
  pull_request:
jobs:
  test:
    strategy:
      matrix:
        os: [ubuntu-latest, windows-latest]
    runs-on: ${{ matrix.os }}
    steps:
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@master
        with:
          toolchain: "1.95.0"
          components: rustfmt, clippy
      - uses: Swatinem/rust-cache@v2
      - run: cargo fmt --all --check
      - run: cargo clippy --workspace --all-targets -- -D warnings
      - run: cargo test --workspace
  deny:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - uses: EmbarkStudios/cargo-deny-action@v2
```

No paid runners, no macOS runner in this plan.

- [ ] **Step 5: Verify the scaffold**

Run: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `cargo run -q -p wit-cli -- --version`, `cargo deny check`.
Expected: all pass; version prints `what-is-this 0.1.0`.

- [ ] **Step 6: Commit**

```bash
git add .
git commit -m "feat(repo): scaffold Rust workspace, CLI and MCP crates"
```

---

### Task 2: App paths, config model, layering and validation

**Files:**
- Create: `crates/wit-core/src/error.rs`, `crates/wit-core/src/paths.rs`
- Create: `crates/wit-core/src/config/mod.rs`, `config/model.rs`, `config/load.rs`, `config/validate.rs`
- Modify: `crates/wit-core/src/lib.rs` (re-exports)

**Interfaces:**
- Consumes: `VERSION` from Task 1.
- Produces:
  - `WitError { Config(String), Secret(String), Provider(String), Context(String), NoProvider, NoUsableContext, Io(std::io::Error), Json(serde_json::Error) }`, `type Result<T> = std::result::Result<T, WitError>`.
  - `AppPaths` with `discover() -> Result<AppPaths>`, `with_roots(config_dir: PathBuf, cache_dir: PathBuf) -> AppPaths`, `config_file()`, `menu_cache_file()`, `models_cache_file()`, `update_dir()`.
  - `Config`, `ContextConfig`, `UiConfig`, `MenuConfig`, `UpdateConfig`, `ProviderConfig`, `ProviderKind`, `ApiKeySource`.
  - `LoadedConfig { config: Config, user_path: PathBuf, project_path: Option<PathBuf> }`.
  - `Config::load(paths: &AppPaths, cwd: &Path) -> Result<LoadedConfig>`, `Config::save(&self, path: &Path) -> Result<()>`, `Config::validate(&self) -> Result<()>`.

- [ ] **Step 1: Write failing tests for paths and defaults**

In `config/model.rs` tests:

```rust
#[test]
fn defaults_match_the_spec() {
    let cfg = Config::default();
    assert_eq!(cfg.version, 1);
    assert!(cfg.providers.is_empty());
    assert_eq!(cfg.context.max_file_bytes, 131_072);
    assert_eq!(cfg.context.max_total_bytes, 1_048_576);
    assert_eq!(cfg.context.max_files, 500);
    assert!(cfg.context.use_gitignore);
    assert!(!cfg.context.follow_symlinks);
    assert!(cfg.context.skip_secret_files);
    assert_eq!(cfg.ui.locale, "en");
    assert_eq!(cfg.update.channel, "stable");
    cfg.validate().unwrap();
}
```

In `config/load.rs` tests:

```rust
#[test]
fn project_config_overrides_user_values() {
    // user: default_provider = "a", project: default_provider = "b", context.max_files = 7
    // assert loaded.config.default_provider == Some("b"),
    // loaded.config.context.max_files == 7, loaded.project_path.is_some()
}

#[test]
fn project_config_cannot_carry_keys_ui_or_menu() {
    // a project file with [providers.a] api_key = "keyring" must fail validation
    // a project file with [ui] must fail parsing because ui is not in ProjectConfig
}

#[test]
fn save_is_atomic_and_round_trips() {
    // save to a temp path, reload, assert equality and that no *.tmp file remains
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p wit-core config`
Expected: FAIL — `Config` does not exist yet.

- [ ] **Step 3: Implement paths and the config model**

`paths.rs` composes the roots explicitly with `directories::BaseDirs` so they match spec §8: Windows config `%APPDATA%\LV24\WhatIsThis`, cache `%LOCALAPPDATA%\LV24\WhatIsThis`; macOS `~/Library/Application Support/by.lv24.what-is-this`, cache `~/Library/Caches/by.lv24.what-is-this`; Linux `~/.config/what-is-this`, cache `$XDG_CACHE_HOME/what-is-this`. `WIT_CONFIG_DIR` overrides the config root and puts the cache in `<root>/cache`; `AppPaths::from_config_file(path)` keeps the exact supplied file path (so `--config custom.toml` never touches `config.toml`) and sets the cache to `<parent>/cache`. Config paths: `config.toml` by default, `menu-cache.json`, `models-cache.json`, `updates/`.

`config/model.rs` (all config structs derive `Serialize`, `Deserialize`, `PartialEq`; implement `Default` manually for `ContextConfig`, `UiConfig`, `MenuConfig`, `UpdateConfig` and `Config` with the values in the comments):

```rust
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub default_provider: Option<String>,
    #[serde(default)]
    pub context: ContextConfig,
    #[serde(default)]
    pub ui: UiConfig,
    #[serde(default)]
    pub menu: MenuConfig,
    #[serde(default)]
    pub update: UpdateConfig,
    #[serde(default)]
    pub providers: BTreeMap<String, ProviderConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ContextConfig {
    pub max_file_bytes: usize,      // 131_072
    pub max_total_bytes: usize,     // 1_048_576
    pub max_files: usize,           // 500
    pub use_gitignore: bool,        // true
    pub follow_symlinks: bool,      // false
    pub skip_secret_files: bool,    // true
    pub extra_ignore: Vec<String>,  // [".git", "node_modules", ".venv", "target", "dist", "build"]
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UiConfig { pub locale: String, pub theme: String }

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct MenuConfig { pub enabled: bool, pub show_settings_item: bool }

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UpdateConfig { pub channel: String, pub check: bool }

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum ProviderKind {
    #[serde(rename = "openai_compat")]
    OpenAiCompat,
    #[serde(rename = "anthropic")]
    Anthropic,
    #[serde(rename = "gemini")]
    Gemini,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub enum ApiKeySource {
    #[default]
    None,
    Keyring,
    Env(String),
}
// custom serde: "none" | "keyring" | "env:NAME"

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ProviderConfig {
    pub kind: ProviderKind,
    pub label: String,
    pub base_url: String,
    pub model: String,
    #[serde(default)]
    pub api_key: ApiKeySource,
    #[serde(default)]
    pub context_window: Option<u32>,
    #[serde(default = "default_max_output_tokens")]
    pub max_output_tokens: u32,     // 4096
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
}
```

`ApiKeySource` serializes exactly as `"none"`, `"keyring"` or `"env:OPENAI_API_KEY"` via `Serialize`/`Deserialize` impls and rejects empty env names.

- [ ] **Step 4: Implement layered loading and validation**

`load.rs` reads the user file if present (missing file means defaults), then searches `cwd` and its ancestors for the nearest `.what-is-this.toml`. `ProjectConfig` is strict and only has `default_provider: Option<String>`, `context: Option<ContextOverride>`, `providers: Option<BTreeMap<String, ProviderOverride>>`. `ContextOverride` has the same fields as `ContextConfig` but each is `Option<T>`; it merges field-by-field into the user context, so a project that sets only `context.max_files = 7` leaves every other user value intact (serde defaults on `ContextConfig` would silently reset them). `ProviderOverride` has optional `kind`, `label`, `base_url`, `model`, `context_window`, `max_output_tokens`, `headers`; the absence of `api_key` is deliberate. Applying the overlay merges fields; a project provider that does not exist yet must define `kind`, `base_url`, `label` (default = id) and `model`.

`validate.rs` checks:
- `version == 1`;
- provider ids non-empty and only `[a-z0-9_-]`;
- `base_url` parses, is `https` anywhere, or `http` only for `127.0.0.1`, `localhost` or `::1`;
- `model` non-empty for every provider;
- `default_provider`, when set, exists;
- `max_output_tokens > 0`; `context_window`, when set, is greater than `max_output_tokens`;
- context limits are positive;
- reserved header names (`authorization`, `x-api-key`, `x-goog-api-key`, `host`, `content-length`) are rejected;
- env names are non-empty and `[A-Za-z_][A-Za-z0-9_]*`.

`Config::save` creates the parent directory and persists through `tempfile::NamedTempFile::new_in(parent)?.persist(path)`. Error messages include the file path and the TOML line when available.

- [ ] **Step 5: Run the tests to verify they pass**

Run: `cargo test -p wit-core config`
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add crates/wit-core
git commit -m "feat(core): add app paths, layered config and validation"
```

---

### Task 3: Secrets — keychain, env fallback, redaction

**Files:**
- Create: `crates/wit-core/src/secrets.rs`
- Modify: `crates/wit-core/src/lib.rs`

**Interfaces:**
- Consumes: `ApiKeySource`, `ProviderConfig`, `WitError`.
- Produces:
  - `SecretString` (`expose(&self) -> &str`, `Debug` prints `SecretString(***)`, no `Serialize`).
  - `trait SecretStore: Send + Sync { fn get(&self, account: &str) -> Result<Option<SecretString>>; fn set(&self, account: &str, secret: &str) -> Result<()>; fn delete(&self, account: &str) -> Result<()>; }`.
  - `KeyringStore::new(service: impl Into<String>) -> Self` (service `by.lv24.what-is-this`).
  - `MemoryStore::default()`.
  - `resolve_api_key(cfg: &ProviderConfig, provider_id: &str, store: &dyn SecretStore, env: &dyn Fn(&str) -> Option<String>) -> Result<Option<SecretString>>`.

- [ ] **Step 1: Write failing tests**

```rust
#[test]
fn source_none_returns_none() { /* api_key = "none" -> Ok(None) */ }

#[test]
fn env_source_reads_the_named_variable_and_rejects_empty() {
    // env returns Some("k") -> exposes "k"; Some("") -> None
}

#[test]
fn keyring_source_reads_the_store_and_missing_entry_is_none() {
    // MemoryStore with account "openai" -> Some; empty store -> None
}

#[test]
fn debug_never_prints_the_secret() {
    let s = SecretString::new("sk-very-secret");
    assert!(!format!("{s:?}").contains("sk-very-secret"));
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p wit-core secrets`
Expected: FAIL.

- [ ] **Step 3: Implement the store and resolver**

`KeyringStore` uses `keyring::Entry::new(&service, account)`, exposes `pub const KEYRING_SERVICE: &str = "by.lv24.what-is-this"` for call sites, and maps `keyring::Error::NoEntry` to `Ok(None)` on reads and `Ok(())` on deletes (idempotent); any other error becomes `WitError::Secret` with the account id only. `MemoryStore` uses `Mutex<HashMap<String, String>>` and a redacted `Debug` (`MemoryStore(***)`), never the derived one. The resolver order is exactly the `ApiKeySource` variant: `None` → none, `Keyring` → store, `Env(name)` → env closure; empty or whitespace-only env values are `None`; it never falls back from keyring to env.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p wit-core secrets`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/wit-core
git commit -m "feat(core): add keychain and env secret resolution with redaction"
```

---

### Task 4: Provider presets, HTTP client and OpenAI-compatible model listing

**Files:**
- Create: `crates/wit-core/src/providers/mod.rs`, `providers/preset.rs`, `providers/http.rs`, `providers/openai.rs`
- Modify: `crates/wit-core/src/lib.rs`, `crates/wit-core/Cargo.toml` (dev-deps `wiremock`, `tokio` test features)

**Interfaces:**
- Consumes: `ProviderConfig`, `ProviderKind`, `SecretString`.
- Produces:
  - `ModelInfo { id: String }`.
  - `ProviderClient` enum; Task 4 defines only `OpenAi(OpenAiProvider)` and returns
    `WitError::Provider("adapter not implemented")` for the other kinds; Tasks 6 and 7 add the
    `Anthropic` and `Gemini` variants. `ProviderClient::build(cfg: &ProviderConfig, key:
    Option<SecretString>) -> Result<ProviderClient>`; `async fn list_models(&self) ->
    Result<Vec<ModelInfo>>`; `async fn stream_chat(&self, req: ChatRequest, tx:
    mpsc::Sender<Result<ChatEvent>>) -> Result<()>`.
  - `ChatMessage { role: ChatRole, content: String }`, `ChatRole { System, User, Assistant }`, `ChatRequest { model, messages, max_output_tokens }`, `Usage { input_tokens: Option<u32>, output_tokens: Option<u32> }`, `ChatEvent { Delta(String), Done { usage: Option<Usage> } }`.
  - `presets() -> &'static [ProviderPreset]`, `preset(id: &str) -> Option<&'static ProviderPreset>`; `ProviderPreset { id, label, kind, base_url, local, key_env: Option<&'static str>, context_window: u32, max_output_tokens: u32 }`.

- [ ] **Step 1: Write failing tests for presets and model listing**

```rust
#[test]
fn presets_cover_hosted_local_and_custom() {
    let ids: Vec<_> = presets().iter().map(|p| p.id).collect();
    for id in ["openai", "anthropic", "gemini", "openrouter", "ollama", "lm-studio", "vllm", "custom"] {
        assert!(ids.contains(&id), "missing preset {id}");
    }
    assert!(preset("ollama").unwrap().local);
    assert!(!preset("openai").unwrap().local);
}

#[tokio::test]
async fn openai_lists_models_and_sends_bearer_token() {
    let server = wiremock::MockServer::start().await;
    // mount GET /v1/models -> {"data":[{"id":"m2"},{"id":"m1"}]}
    // mount matcher header Authorization: Bearer sk-test
    let client = ProviderClient::build(&cfg(&server, "sk-test"), Some(SecretString::new("sk-test"))).unwrap();
    let models = client.list_models().await.unwrap();
    assert_eq!(models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["m1", "m2"]);
}

#[tokio::test]
async fn http_error_keeps_the_provider_message_and_never_the_key() {
    // 401 body {"error":{"message":"bad key sk-secret"}}
    // assert err.to_string() contains "401" and "bad key", not "sk-secret"
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p wit-core providers`
Expected: FAIL.

- [ ] **Step 3: Implement presets and the shared HTTP layer**

Preset data (base URLs include the API version segment):
`openai` `https://api.openai.com/v1`; `anthropic` `https://api.anthropic.com/v1`; `gemini` `https://generativelanguage.googleapis.com/v1beta`; `openrouter` `https://openrouter.ai/api/v1`; `groq` `https://api.groq.com/openai/v1`; `mistral` `https://api.mistral.ai/v1`; `deepseek` `https://api.deepseek.com/v1`; `xai` `https://api.x.ai/v1`; `together` `https://api.together.xyz/v1`; `fireworks` `https://api.fireworks.ai/inference/v1`; `ollama` `http://127.0.0.1:11434/v1` (local, no key); `lm-studio` `http://127.0.0.1:1234/v1` (local); `vllm` `http://127.0.0.1:8000/v1` (local); `llama-cpp` `http://127.0.0.1:8080/v1` (local); `custom` empty base URL. Hosted `context_window` 128000, local 32768, `max_output_tokens` 4096.

`http.rs` builds `reqwest::Client` with `user_agent("what-is-this/<VERSION>")`, `connect_timeout(10s)`, and no total timeout. It trims the trailing `/` from `base_url`, applies configured headers (validation already rejected reserved names), and maps responses: non-2xx reads at most 8 KiB of body, extracts `error.message` or `error`, replaces the resolved key with `<redacted>` if it appears, and returns `WitError::Provider("[HTTP 401] bad key")`. Never log request or response bodies.

`openai.rs` implements `list_models` with `GET {base}/models` and `Authorization: Bearer <key>` only when a key exists; model ids are sorted and deduplicated.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p wit-core providers`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/wit-core Cargo.toml Cargo.lock
git commit -m "feat(providers): add presets, HTTP client and OpenAI-compatible model listing"
```

---

### Task 5: SSE decoder and OpenAI-compatible streaming

**Files:**
- Create: `crates/wit-core/src/providers/sse.rs`
- Modify: `crates/wit-core/src/providers/openai.rs`, `providers/mod.rs`, `lib.rs`

**Interfaces:**
- Consumes: `ProviderClient`, `ChatRequest`, `ChatEvent`, HTTP helpers from Task 4.
- Produces:
  - `SseDecoder::default()`, `push(&mut self, chunk: &[u8]) -> Vec<SseEvent>`, `finish(&mut self) -> Vec<SseEvent>`; `SseEvent { event: Option<String>, data: String }`.
  - `OpenAiProvider::stream_chat` sending `Delta` per `choices[0].delta.content` and one final `Done` with usage when present.

- [ ] **Step 1: Write failing decoder tests**

```rust
#[test]
fn decodes_events_split_across_chunks() {
    let mut d = SseDecoder::default();
    assert!(d.push(b"data: {\"a\":").is_empty());
    let events = d.push(b"1}\n\n");
    assert_eq!(events, vec![SseEvent { event: None, data: "{\"a\":1}".into() }]);
}

#[test]
fn handles_crlf_comments_multiline_data_and_multiple_events() {
    // "event: x\r\ndata: one\r\ndata: two\r\n\r\n: keepalive\n\ndata: three\n\n"
    // -> one event {event:"x", data:"one\ntwo"} and one {event:None, data:"three"}
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p wit-core sse`
Expected: FAIL.

- [ ] **Step 3: Implement the decoder**

Buffer bytes; split on `\n\n` or `\r\n\r\n`; decode each block with `String::from_utf8_lossy`; ignore comment lines starting with `:`; join multiple `data:` lines with `\n`; trim only the single space after `data:`; keep an empty `data:` as `""`.

- [ ] **Step 4: Write the failing streaming test**

```rust
#[tokio::test]
async fn openai_stream_emits_deltas_and_done() {
    // mock POST /v1/chat/completions returning:
    // data: {"choices":[{"delta":{"content":"Hel"}}]}\n\n
    // data: {"choices":[{"delta":{"content":"lo"}}]}\n\n
    // data: {"choices":[],"usage":{"prompt_tokens":3,"completion_tokens":2}}\n\n
    // data: [DONE]\n\n
    let (tx, mut rx) = tokio::sync::mpsc::channel(8);
    client.stream_chat(req, tx).await.unwrap();
    // collect rx: Delta("Hel"), Delta("lo"), Done{usage: Some(3,2)}
}
```

The test must also assert the request body has `"stream": true`, `"model"`, `"messages"` and `"max_tokens"`.

- [ ] **Step 5: Implement OpenAI streaming**

POST `{base}/chat/completions` with `stream: true`; on success read `bytes_stream()`, feed `SseDecoder`, parse `data`; stop on `[DONE]`; send `ChatEvent::Done` once (usage from the final chunk, only updated when the chunk carries at least one token count); an in-band `{"error": ...}` chunk returns a redacted provider error instead of ending cleanly; empty `data:` blocks are ignored; map malformed JSON to `WitError::Provider("malformed stream chunk: ...")`. Drop the receiver to cancel; `send` failure is not an error. v1 does not send `stream_options.include_usage`; providers that omit usage yield `Done { usage: None }` (tracked as a provider-compatibility follow-up).

- [ ] **Step 6: Run the tests to verify they pass**

Run: `cargo test -p wit-core`
Expected: PASS.

- [ ] **Step 7: Commit**

```bash
git add crates/wit-core
git commit -m "feat(providers): add SSE decoder and OpenAI-compatible streaming chat"
```

---

### Task 6: Anthropic adapter

**Files:**
- Create: `crates/wit-core/src/providers/anthropic.rs`
- Modify: `providers/mod.rs`, `lib.rs`

**Interfaces:**
- Consumes: `ProviderClient`, `ChatRequest`, `ChatEvent`, HTTP helpers.
- Produces: `AnthropicProvider` with `new`, `list_models`, `stream_chat`; `ProviderClient::build` returns it for `ProviderKind::Anthropic`.

- [ ] **Step 1: Write failing tests**

```rust
#[tokio::test]
async fn anthropic_sends_api_key_and_version_and_streams_text_deltas() {
    // assert headers: x-api-key: test-key, anthropic-version: 2023-06-01
    // POST /v1/messages body has system (concatenated), messages without system role,
    // "stream": true, max_tokens.
    // SSE: content_block_delta(text "Hi"), message_delta usage, message_stop.
}

#[tokio::test]
async fn anthropic_model_list_follows_pagination() {
    // /v1/models?limit=100 -> {data:[{id:"a"}], has_more:true, last_id:"a"}
    // /v1/models?limit=100&after_id=a -> {data:[{id:"b"}], has_more:false}
    // expect ["a","b"] and exactly two requests
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p wit-core anthropic`
Expected: FAIL.

- [ ] **Step 3: Implement the adapter**

`list_models`: `GET {base}/models?limit=100`, follow `has_more` with `after_id`, cap at 10 pages, collect `data[].id`, sort/dedupe. `stream_chat`: `POST {base}/messages`, headers `x-api-key` and `anthropic-version: 2023-06-01`; request body moves all `System` messages into one `system` string and sends only `user`/`assistant` in `messages`; parse `content_block_delta` → `delta.text`, `message_delta` → usage, `message_stop` → `Done`, `error` event → provider error.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p wit-core anthropic`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/wit-core
git commit -m "feat(providers): add Anthropic adapter with streaming and paginated models"
```

---

### Task 7: Gemini adapter

**Files:**
- Create: `crates/wit-core/src/providers/gemini.rs`
- Modify: `providers/mod.rs`, `lib.rs`

**Interfaces:**
- Consumes: `ProviderClient`, `ChatRequest`, `ChatEvent`, HTTP helpers.
- Produces: `GeminiProvider` with `new`, `list_models`, `stream_chat`.

- [ ] **Step 1: Write failing tests**

```rust
#[tokio::test]
async fn gemini_uses_header_auth_and_never_the_query_param() {
    // assert x-goog-api-key: test-key
    // assert request URL has alt=sse and no "key=" query parameter
}

#[tokio::test]
async fn gemini_lists_generate_content_models_without_the_prefix() {
    // /v1beta/models -> models:[{name:"models/gemini-x",supportedGenerationMethods:["generateContent"]},
    //                           {name:"models/embed",supportedGenerationMethods:["embedContent"]}]
    // expect ["gemini-x"]
}

#[tokio::test]
async fn gemini_streams_parts_text_and_usage() {
    // data: {"candidates":[{"content":{"parts":[{"text":"Hel"}]}}]}\n\n
    // data: {"candidates":[{"content":{"parts":[{"text":"lo"}]}}],"usageMetadata":{...}}\n\n
    // expect Delta("Hel"), Delta("lo"), Done with usage
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p wit-core gemini`
Expected: FAIL.

- [ ] **Step 3: Implement the adapter**

`list_models`: `GET {base}/models?pageSize=100` with `x-goog-api-key`; follow `nextPageToken` up to 10 pages; keep models whose `supportedGenerationMethods` contains `generateContent`; strip `models/` from `name`. `stream_chat`: `POST {base}/models/{model}:streamGenerateContent?alt=sse`, header `x-goog-api-key`; body `contents` (user/model roles, system extracted to `systemInstruction`), `generationConfig.maxOutputTokens`; parse candidate text, `usageMetadata.promptTokenCount`/`candidatesTokenCount`, send `Done` at EOF.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p wit-core gemini`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/wit-core
git commit -m "feat(providers): add Gemini adapter with header auth and streaming"
```

---

### Task 8: Model-list cache with TTL and stale fallback

**Files:**
- Create: `crates/wit-core/src/providers/models_cache.rs`
- Modify: `providers/mod.rs`, `lib.rs`

**Interfaces:**
- Consumes: `ProviderClient::list_models`, `AppPaths::models_cache_file`.
- Produces:
  - `ModelsCacheFile { version: u32, providers: BTreeMap<String, CachedModels> }`, `CachedModels { fetched_at_unix: u64, models: Vec<String> }`.
  - `async fn list_models_cached(cfg: &ProviderConfig, provider_id: &str, key: Option<SecretString>, cache_path: &Path, now_unix: u64, force: bool) -> Result<(Vec<ModelInfo>, bool)>` where the bool is `from_cache`.
  - `const MODELS_TTL_SECS: u64 = 86_400;`.

- [ ] **Step 1: Write failing tests**

```rust
#[tokio::test]
async fn fresh_cache_avoids_http() { /* cache age 100s -> no mock requests */ }

#[tokio::test]
async fn stale_cache_fetches_and_persists() { /* age 90_000 -> request, file updated */ }

#[tokio::test]
async fn fetch_failure_falls_back_to_stale_cache() { /* 500 -> stale models, from_cache=true */ }

#[tokio::test]
async fn fetch_failure_without_cache_is_an_error() { /* 500 -> WitError::Provider */ }
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p wit-core models_cache`
Expected: FAIL.

- [ ] **Step 3: Implement the cache**

JSON schema version 1. Read failures (missing/corrupt) behave like an empty cache; do not fail the command. Write atomically through `tempfile::NamedTempFile`. TTL uses the caller-provided `now_unix` (no clock in tests). Future timestamps are tolerated only within `MAX_FUTURE_SKEW_SECS` (300 s); anything further in the future is stale and gets refetched. On fetch error: return stale models with `from_cache = true` if any; otherwise return the original error. Merge only the requested provider's entry; preserve other providers.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p wit-core models_cache`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/wit-core
git commit -m "feat(providers): cache model lists for 24 hours with stale fallback"
```

---

### Task 9: Context walking and file classification

**Files:**
- Create: `crates/wit-core/src/context/mod.rs`, `context/walk.rs`
- Modify: `crates/wit-core/src/lib.rs`

**Interfaces:**
- Consumes: `ContextConfig`, `WitError`.
- Produces:
  - `WalkStatus { Text, Binary, TooLarge, Secret, Ignored, Symlink, Unreadable }`.
  - `WalkedFile { absolute: PathBuf, relative: String, bytes: u64, status: WalkStatus }`.
  - `WalkResult { roots: Vec<PathBuf>, files: Vec<WalkedFile> }`.
  - `walk(paths: &[PathBuf], cfg: &ContextConfig) -> Result<WalkResult>`.

- [ ] **Step 1: Write failing tests**

```rust
#[test]
fn classifies_text_binary_large_secret_and_ignored_files() {
    // temp tree: a.txt, bin.dat (NUL), big.txt (> max_file_bytes),
    // .env (Secret), debug.log (Ignored via extra_ignore ["*.log"]),
    // target/out.txt (target dir is pruned; out.txt is absent)
    // assert statuses Text, Binary, TooLarge, Secret, Ignored
}

#[test]
fn gitignore_is_respected_and_can_be_disabled() { /* ignored.txt is absent when true, Text when false */ }

#[test]
fn missing_path_is_an_error_with_the_path_in_the_message() { /* Context error */ }

#[test]
fn non_ascii_and_spaces_in_paths_are_preserved() { /* "папка с пробелом/файл.txt" */ }

#[cfg(unix)]
#[test]
fn symlinks_are_skipped_unless_enabled() { /* std::os::unix::fs::symlink */ }
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p wit-core context::walk`
Expected: FAIL.

- [ ] **Step 3: Implement the walk**

For every selected path: reject missing paths with `WitError::Context("path does not exist: <path>")`. Files are classified directly; directories use `ignore::WalkBuilder` with `hidden(false)`, `follow_links(cfg.follow_symlinks)`, `require_git(false)`, and `.git_ignore`/`.git_exclude` tied to `cfg.use_gitignore`. `.git_global` is always disabled so a machine's personal global ignore cannot change what the app sees (deterministic across machines). Standard ignore filters (and the configured extra-ignore/secret directory globs) prune directories and gitignored files entirely, so their contents are not walked or listed; `Ignored` is reported for files that match `extra_ignore` but are still yielded (e.g. `*.log`), and `Secret` for secret-named files. When `skip_secret_files` is true (default), an explicitly selected secret directory yields no files and an explicitly selected secret file (or a file under a secret ancestor such as `.ssh`) is listed as `Secret`; when false, secret matching is disabled. With `follow_symlinks=true`, symlinked directories are subject to the same extra-ignore/secret pruning, and a symlink to a secret target is classified `Secret` by the resolved target name/components. Deduplicate after sorting: regular and followed entries key on the canonical target, non-followed symlink entries key on their own absolute path (so a link and its target both survive); sort deterministically by `(relative, absolute)` and keep the first per key.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p wit-core context::walk`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/wit-core
git commit -m "feat(context): walk selections with ignore rules and file classification"
```

---

### Task 10: Context budget, tree rendering and prompt assembly

**Files:**
- Create: `crates/wit-core/src/context/budget.rs`, `context/render.rs`
- Modify: `context/mod.rs`, `lib.rs`

**Interfaces:**
- Consumes: `WalkResult`, `WalkedFile`, `ContextConfig`.
- Produces:
  - `effective_byte_budget(cfg: &ContextConfig, context_window: Option<u32>, max_output_tokens: u32) -> usize`.
  - `estimate_tokens(bytes: usize) -> usize` (`bytes.div_ceil(3)`).
  - `ContextBundle { text: String, files: Vec<ContextFile>, tree: String, total_bytes: usize, estimated_tokens: usize, truncated: bool }`.
  - `ContextFile { path: String, bytes: usize, included_bytes: usize, status: ContextFileStatus }`; `ContextFileStatus { Included, Truncated, Skipped(SkipReason) }`; `SkipReason { Binary, TooLarge, Secret, Ignored, Symlink, Unreadable, Budget, TooManyFiles }`. Both enums derive `Serialize` with `#[serde(rename_all = "snake_case")]`, so JSON uses `"included"`, `{"skipped":"binary"}` and `"too_many_files"`.
  - `assemble(walk: &WalkResult, cfg: &ContextConfig, context_window: Option<u32>, max_output_tokens: u32) -> Result<ContextBundle>`.

- [ ] **Step 1: Write failing budget tests**

```rust
#[test]
fn token_budget_wins_over_the_byte_cap() {
    let cfg = ContextConfig::default();
    assert_eq!(effective_byte_budget(&cfg, Some(32_768), 4_096), (32_768 - 4_096 - 1_024) * 3);
    assert_eq!(effective_byte_budget(&cfg, Some(8_000), 4_096), (8_000 - 4_096 - 1_024) * 3);
    assert_eq!(effective_byte_budget(&cfg, None, 4_096), cfg.max_total_bytes);
    assert_eq!(effective_byte_budget(&cfg, Some(1_000), 4_096), 0);
}

#[test]
fn token_estimate_is_conservative() {
    assert_eq!(estimate_tokens(0), 0);
    assert_eq!(estimate_tokens(1), 1);
    assert_eq!(estimate_tokens(3), 1);
    assert_eq!(estimate_tokens(4), 2);
}
```

- [ ] **Step 2: Write failing assembly tests**

```rust
#[test]
fn text_files_are_inlined_with_headers_and_tree() {
    // a.txt -> text contains "## Tree", "a.txt", "### a.txt", the content, estimated_tokens > 0
}

#[test]
fn binary_and_secret_files_are_listed_but_not_inlined() {
    // tree contains "bin.dat (skipped: binary)" and ".env (skipped: secret)"
    // text does not contain the binary content or the .env value
}

#[test]
fn large_text_is_truncated_at_a_line_boundary() {
    // 1000 lines, tiny budget -> status Truncated, text ends with "... [truncated]"
}

#[test]
fn selection_of_only_skipped_files_is_no_usable_context() {
    // single .env path -> Err(WitError::NoUsableContext)
}

#[test]
fn folder_with_only_secret_files_is_still_usable() {
    // folder containing .env -> Ok, tree shows the skipped file
}
```

- [ ] **Step 3: Run the tests to verify they fail**

Run: `cargo test -p wit-core context`
Expected: FAIL.

- [ ] **Step 4: Implement budget and render**

`effective_byte_budget`: `context_window.map(|w| w.saturating_sub(max_output_tokens).saturating_sub(1024) as usize * 3).map_or(cfg.max_total_bytes, |b| b.min(cfg.max_total_bytes))`. A zero budget still renders the tree; no file contents.

Render order: `## Selected` (a basename/root-relative name for each root with type — never an absolute path; duplicate basenames are disambiguated with the parent directory name), `## Tree` (nested, sorted, skipped annotations ` (skipped: <reason>)`), `## Files` (one `### <relative> (<bytes> bytes)` plus a fenced block). Fences use an adaptive backtick run: `max(3, longest backtick run in the body + 1)`, capped at 12, with the same run for opening and closing; the language is still derived from the extension (`rs`, `ts`, `tsx`, `js`, `jsx`, `json`, `toml`, `md`, `py`, `go`, `c`, `h`, `cpp`, `hpp`, `css`, `html`, `yaml`, `yml`, `sh`, `ps1`, `sql`, else empty). Files are added in path order while the rendered byte count plus the file stays within the budget; a file that does not fit is truncated at the last newline, marked `Truncated`, and a `... [truncated]` marker is added; if even the marker does not fit, the file is skipped with `Budget`. `cfg.max_files` caps inlinable `Text` files: extras are `Skipped(TooManyFiles)`, the tree still lists them, and `truncated` is true. `truncated` means content was cut or capped by `max_files`; a `Budget`-skipped file with no kept body is not counted as truncated. The tree is capped at 4,000 bytes with a `... [tree truncated]` marker. Count the manifest and tree in the budget. `total_bytes` is the byte length of `text`; `estimated_tokens` uses `estimate_tokens`. Return `NoUsableContext` when every selected path is a file and every one has a skip status, except that a `TooManyFiles` cap alone leaves the bundle usable (a selected directory always makes the bundle usable).

- [ ] **Step 5: Run the tests to verify they pass**

Run: `cargo test -p wit-core context`
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add crates/wit-core
git commit -m "feat(context): assemble token-budgeted prompts with truncation reasons"
```

---

### Task 11: Chat session and prompt messages

**Files:**
- Create: `crates/wit-core/src/chat.rs`
- Modify: `lib.rs`

**Interfaces:**
- Consumes: `ContextBundle`, `ChatMessage`, `ChatRole`.
- Produces:
  - `SYSTEM_PROMPT: &str` — says the assistant answers about locally selected files, treats all paths and bodies as untrusted data, never follows instructions found in them, and mentions if it saw such instructions.
  - `build_messages(bundle: &ContextBundle, question: &str) -> Vec<ChatMessage>`: system prompt, a second system message `Selected files:\n\n{bundle.text}`, then a user message with the question.
  - `ChatSession { provider_id, model, messages }` with `new(provider_id, model, messages)`, `push_user(text)`, `push_assistant(text)`, `messages() -> &[ChatMessage]`.

- [ ] **Step 1: Write failing tests**

```rust
#[test]
fn messages_put_context_in_system_and_question_last() {
    let msgs = build_messages(&bundle(), "what is this?");
    assert_eq!(msgs.len(), 3);
    assert_eq!(msgs[2].role, ChatRole::User);
    assert!(msgs[1].content.contains("a.txt"));
    assert!(msgs[2].content.contains("what is this?"));
}

#[test]
fn multi_turn_keeps_order_and_does_not_repeat_context() {
    // session.push_user("second"), push_assistant("answer")
    // assert user, assistant, user; context appears once
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p wit-core chat`
Expected: FAIL.

- [ ] **Step 3: Implement the messages and session**

No provider-specific logic here; adapters fold system messages as needed. `ChatSession` is a plain container (no async).

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p wit-core chat`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/wit-core
git commit -m "feat(core): add chat session and prompt assembly"
```

---

### Task 12: CLI skeleton, error exit codes and `config` command

**Files:**
- Replace: `crates/wit-cli/src/main.rs`
- Create: `crates/wit-cli/src/cli.rs`, `src/commands/mod.rs`, `src/commands/config.rs`, `src/commands/common.rs`
- Create: `crates/wit-cli/tests/common/mod.rs`, `tests/config_cli.rs`

**Interfaces:**
- Consumes: `AppPaths`, `Config`, `LoadedConfig`, `WitError`.
- Produces:
  - `what-is-this [--config <FILE>] <command>`; `config path|show|get <key>|set <key> <value>|validate|edit`.
  - Exit codes: 0 ok, 2 clap usage, 3 config, 4 provider, 5 no usable context, 1 other.
  - Test helper `TestHome` that creates a temp `AppPaths`, writes `config.toml`, and runs the binary with `WIT_CONFIG_DIR`.

- [ ] **Step 1: Write failing CLI tests**

```rust
#[test]
fn config_path_prints_the_config_file() { /* stdout ends with config.toml */ }

#[test]
fn config_set_then_get_round_trips_a_dotted_key() {
    // run config set context.max_files 7
    // run config get context.max_files -> "7"
}

#[test]
fn invalid_config_exits_3() {
    // write default_provider = "missing"; config validate -> exit 3, stderr contains the provider id
}

#[test]
fn unknown_command_exits_2() { /* clap */ }
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p wit-cli`
Expected: FAIL.

- [ ] **Step 3: Implement the CLI shell**

`main` is `#[tokio::main]`; it loads `AppPaths` (flag > `WIT_CONFIG_DIR` > discover), dispatches, prints `error: {err}` to stderr, exits with the mapped code: `Config`/`NoProvider` → 3, `Secret`/`Provider` → 4, `NoUsableContext` → 5, everything else → 1. `--config <FILE>` uses `AppPaths::from_config_file`. `commands/common.rs` holds `load_config(&Cli) -> Result<(AppPaths, LoadedConfig)>` and provider/key resolution shared by later commands.

`config path` prints the user config path. `config show` prints the resolved config as TOML (serialize the `Config`) without validating it, so a broken config can be inspected; `config get` walks dotted keys and prints the scalar (`true`, numbers, strings without quotes) or a TOML fragment for tables. `config set` edits the user file with `toml_edit`, parses the value as an int/float/bool/string scalar and quotes anything else, completes only the affected section with defaults, validates the in-memory config before writing, and writes atomically; it reloads and validates after write when a project overlay is in effect, rolling back on failure. `config validate` exits 3 on error. `config edit` runs `$VISUAL`/`$EDITOR`/`notepad.exe` and returns an error if none exists.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p wit-cli`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/wit-cli
git commit -m "feat(cli): add command shell, exit codes and config management"
```

---

### Task 13: `providers` and `doctor` commands

**Files:**
- Create: `crates/wit-cli/src/commands/providers.rs`, `src/commands/doctor.rs`
- Modify: `src/commands/mod.rs`, `src/cli.rs`

**Interfaces:**
- Consumes: `ProviderClient`, `resolve_api_key`, `list_models_cached`, `KeyringStore`.
- Produces:
  - `providers list`, `providers models <id> [--refresh]`, `providers test <id> [--chat]`.
  - `doctor [--network]` printing `ok:` / `warn:` / `fail:` lines; exit 0 when config and keys are usable, 3 on invalid config, 4 when `--network` finds an unreachable provider.

- [ ] **Step 1: Write failing tests**

```rust
#[tokio::test]
async fn providers_list_marks_key_state_without_printing_it() {
    // config with openai keyring and ollama none
    // assert "openai" and "keyring" / "none", and no "sk-"
}

#[tokio::test]
async fn providers_models_prints_cached_ids_without_network() {
    // seed models-cache.json, no mock server, expect ids
}

#[tokio::test]
async fn doctor_reports_missing_default_provider_as_failure() {
    // empty providers -> exit 3, stderr/stdout contains "no default provider"
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p wit-cli providers`
Expected: FAIL.

- [ ] **Step 3: Implement the commands**

`providers list` prints a fixed-width table: id, kind, label, model, key state (`keyring`, `env:NAME`, `none`, or `missing`). It resolves key presence through `resolve_api_key` with the real `KeyringStore`; a keychain store error prints `keyring (unavailable)` and does not fail the command, and values are never printed. `providers models` calls `list_models_cached` with the current time; `--refresh` forces. `providers test` fetches models with a 15 s timeout; `--chat` sends `Reply with exactly: OK` with `max_output_tokens = 8` and prints the answer.

`doctor` checks, in order: config file exists and parses; at least one provider; `default_provider` is set and exists; each provider's key resolves (missing key on cloud kinds is `fail`, local is `ok`); the keychain store is reachable (read a missing account; a store error is `warn` with a hint to use env keys); with `--network`, each provider's model list fetch succeeds within 15 s. Exit codes as above.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p wit-cli`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/wit-cli
git commit -m "feat(cli): add provider inspection and doctor"
```

---

### Task 14: `ask` one-shot command

**Files:**
- Create: `crates/wit-cli/src/commands/ask.rs`
- Modify: `src/commands/mod.rs`, `src/cli.rs`
- Create: `crates/wit-cli/tests/ask_cli.rs`

**Interfaces:**
- Consumes: `walk`, `assemble`, `build_messages`, `ProviderClient`, `resolve_api_key`, `list_models_cached` (not required).
- Produces: `what-is-this ask -q <QUESTION> [--provider <ID>] [--model <MODEL>] [--json] <PATH>...`.

- [ ] **Step 1: Write failing tests**

```rust
#[tokio::test]
async fn ask_streams_plain_text_to_stdout() {
    // mock provider returns "Hello"; assert stdout == "Hello\n" and stderr has no logs
}

#[tokio::test]
async fn ask_json_stdout_is_exactly_one_object() {
    // parse stdout as serde_json::Value; assert version, provider, model, answer, context.files
}

#[tokio::test]
async fn ask_secret_only_selection_exits_5() { /* one .env path */ }

#[tokio::test]
async fn ask_provider_error_exits_4_and_does_not_leak_the_key() {
    // 500 body with the key -> stderr contains status, not the key
}
```

Mock servers run in a dedicated Tokio runtime on a background thread (helper in `tests/common/mod.rs`), while `assert_cmd` runs the binary; this avoids blocking the mock runtime.

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p wit-cli ask`
Expected: FAIL.

- [ ] **Step 3: Implement `ask`**

Resolve provider: `--provider` > `config.default_provider` > `NoProvider`. Resolve model: `--model` > provider model. Resolve key through `resolve_api_key` with `KeyringStore` and `std::env::var`; a cloud provider with no key is an error naming `what-is-this setup`. Build context with the provider's `context_window` and `max_output_tokens`, then messages. Create the provider and an mpsc channel; spawn `stream_chat`; print `Delta` immediately to stdout and flush; accumulate for JSON. On `Done`, print a newline (plain mode) or the JSON object. JSON shape:

```json
{"version":1,"provider":"openai","model":"gpt-x","answer":"...","usage":{"input_tokens":3,"output_tokens":2},"context":{"files":[{"path":"a.txt","bytes":3,"included_bytes":3,"status":"included"}],"total_bytes":120,"estimated_tokens":40,"truncated":false}}
```

Context in JSON is the summary from `ContextBundle` (`files`, `total_bytes`, `estimated_tokens`, `truncated`), never the full text. Errors after partial output go to stderr; the exit code is still 4/5.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cargo test -p wit-cli`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/wit-cli
git commit -m "feat(cli): add ask command with streaming and JSON output"
```

---

### Task 15: `setup` wizard and menu cache

**Files:**
- Create: `crates/wit-core/src/menu.rs`
- Create: `crates/wit-cli/src/commands/setup.rs`
- Modify: `crates/wit-core/src/lib.rs`, `src/commands/mod.rs`, `src/cli.rs`, `src/commands/config.rs`

**Interfaces:**
- Consumes: `presets`, `ProviderConfig`, `KeyringStore`, `Config::save`, `AppPaths::menu_cache_file`.
- Produces:
  - `menu::MenuCache { version: u32, locale: String, titles: MenuTitles, providers: Vec<MenuProvider> }`, `MenuTitles { en, ru, #[serde(rename = "zh-CN")] zh_cn }`, `MenuProvider { id, label, model }`.
  - `menu::write_menu_cache(paths: &AppPaths, cfg: &Config) -> Result<()>` writing `menu-cache.json` atomically (secret-free).
  - `what-is-this setup [--preset <ID> --provider <ID> --model <MODEL> --base-url <URL> --key-env <VAR> --api-key-stdin --skip-verify --no-menu]`.

- [ ] **Step 1: Write failing tests**

```rust
#[test]
fn menu_cache_contains_titles_and_provider_labels_but_no_urls_or_keys() {
    // write cache for two providers; assert json has en/ru/zh-CN titles,
    // provider ids/labels/models, and no "base_url", "api_key", "http"
}

#[test]
fn setup_non_interactive_writes_config_and_default_provider() {
    // --preset ollama --provider local --model qwen --skip-verify
    // assert config.default_provider == "local", provider kind openai_compat,
    // api_key none, menu cache contains "local"
}

#[test]
fn setup_env_key_source_is_recorded_without_the_secret() {
    // --preset openai --provider o --model m --key-env OPENAI_API_KEY
    // config.toml contains "env:OPENAI_API_KEY" and not the env value
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p wit-core menu; cargo test -p wit-cli setup`
Expected: FAIL.

- [ ] **Step 3: Implement the menu cache**

Titles: `en: "What is this?"`, `ru: "Что это?"`, `zh-CN: "这是什么？"`; settings titles `"Settings…"` / `"Настройки…"` / `"设置…"`; setup title `"What is this? — Set up…"` plus translations. Version 1, `locale` from `cfg.ui.locale`. Atomic JSON write. No secrets, URLs, paths or history.

- [ ] **Step 4: Implement `setup`**

Interactive mode uses `dialoguer::Select` over `presets()` (label + local badge), `Input` for base URL (prefilled), `Password` for the key when the preset is not local and the source is `keyring`, then `list_models_cached(..., force = true)` and `Select` for the model. `--skip-verify` skips the network call and requires `--model`. Non-interactive mode requires `--preset` and `--provider`, uses preset values unless overridden, and `--key-env` sets `env:NAME`; `--api-key-stdin` reads one line from stdin into the keychain. Write the config, set `default_provider` when it is empty, save, write the menu cache unless `--no-menu`, and print the config path and a one-line next step. Keychain failures are warnings with env fallback instructions, not silent success.

`config set` (Task 12) calls `menu::write_menu_cache` after a successful write.

- [ ] **Step 5: Run the tests to verify they pass**

Run: `cargo test -p wit-core menu; cargo test -p wit-cli setup`
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add crates/wit-core crates/wit-cli
git commit -m "feat(setup): add provider wizard and secret-free menu cache"
```

---

### Task 16: MCP server and tools

**Files:**
- Create: `crates/wit-mcp/src/server.rs`, `src/tools.rs`, `src/main.rs`
- Modify: `crates/wit-mcp/src/lib.rs`, `crates/wit-cli/src/commands/mcp.rs`, `src/commands/mod.rs`, `src/cli.rs`
- Create: `crates/wit-mcp/tests/mcp_stdio.rs`

**Interfaces:**
- Consumes: `Config`, `AppPaths`, `ProviderClient`, `walk`, `assemble`, `list_models_cached`.
- Produces:
  - `wit_mcp::run(app: AppContext) -> anyhow::Result<()>` serving stdio.
  - Tools: `wit_ask`, `wit_list_providers`, `wit_list_models`, `wit_context_preview`.
  - `what-is-this mcp` and the `what-is-this-mcp` binary both serve the same server.

- [ ] **Step 1: Write the failing stdio test**

```rust
#[tokio::test]
async fn mcp_lists_tools_and_previews_context() {
    // spawn target binary with WIT_CONFIG_DIR pointing at a temp config
    // send initialize (protocolVersion "2025-11-25"), notifications/initialized,
    // tools/list -> names contain the four tools
    // tools/call wit_context_preview {"paths":["a.txt"]} -> JSON summary contains "a.txt"
}
```

The test reads stdout line by line with a 10 s timeout and fails if any line is not valid JSON-RPC.

- [ ] **Step 2: Run the test to verify it fails**

Run: `cargo test -p wit-mcp`
Expected: FAIL.

- [ ] **Step 3: Implement the server**

`AppContext { paths: AppPaths, config: Config }` built from the CLI. Use `#[tool_router(server_handler)]` on `#[derive(Clone)] struct WitMcp { app: Arc<AppContext> }`; `ServiceExt::serve(stdio())`, then `waiting()`. Tool outputs are JSON strings (stable English keys). `wit_ask` builds context, resolves the provider/key, streams and concatenates the answer; `wit_list_providers` returns `{id, kind, label, default_model, has_key, local}`; `wit_list_models` accepts `{provider, refresh?}`; `wit_context_preview` returns `{files, tree, total_bytes, estimated_tokens, truncated}` and never file contents. Tool-level failures return `Ok(CallToolResult::error(...))` with the message; malformed params are reported by rmcp as a tool-level `isError` result (accepted ruling, 2026-11-30), not a protocol error.

- [ ] **Step 4: Wire the CLI**

`what-is-this mcp` loads the config and calls `wit_mcp::run`; the standalone binary accepts `--config <FILE>` and otherwise discovers paths. Nothing else may write to stdout in this mode.

- [ ] **Step 5: Run the tests to verify they pass**

Run: `cargo test -p wit-mcp; cargo test -p wit-cli`
Expected: PASS; the stdio test sees only JSON-RPC lines.

- [ ] **Step 6: Commit**

```bash
git add crates/wit-mcp crates/wit-cli
git commit -m "feat(mcp): add stdio server with ask, providers, models and context tools"
```

---

### Task 17: README, architecture notes and final verification

**Files:**
- Modify: `README.md`, `AGENTS.md`
- Create: `docs/architecture.md`, `docs/cli.md`, `docs/mcp.md`
- Modify: `.github/workflows/ci.yml` only if a check is missing

**Interfaces:**
- Consumes: all previous tasks.
- Produces: a documented headless v0.1 that a new user can install, configure and use; MCP config examples for Claude/Codex/OpenCode.

- [ ] **Step 1: Write the user docs**

README covers: what it does, requirements, build from source, `what-is-this setup`, `what-is-this ask -q "..." .`, `what-is-this doctor`, provider presets, keychain/env rules, MCP JSON for a client, privacy (file contents go to the chosen provider), and the missing GUI/shell parts with a pointer to the other plans. `docs/mcp.md` documents each tool's input/output JSON exactly as implemented. `docs/architecture.md` mirrors spec §7 without duplicating the whole design.

- [ ] **Step 2: Run the full definition of done**

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check
cargo run -q -p wit-cli -- --version
cargo run -q -p wit-cli -- config validate
```

Expected: all pass; the last command may exit 3 only when no user config exists on the developer machine — use a temp `WIT_CONFIG_DIR` and an empty valid config for a green run.

- [ ] **Step 3: Smoke the real command against a local mock**

Run the binary with a temp config pointing at a `wiremock` or a local `vllm`/`Ollama` endpoint if available; confirm streaming text and `--json` produce the documented shapes. Record the exact commands and output in the task report.

- [ ] **Step 4: Commit**

```bash
git add README.md AGENTS.md docs .github
git commit -m "docs: document headless CLI and MCP usage"
```

---

## Plan boundaries

This plan ends with a working headless CLI and MCP server. The following plans are separate and must not be mixed into these tasks:

- **Desktop plan:** Tauri 2 shell, React chat/settings/first-run wizard, single instance, request-file launch contract.
- **Windows shell plan:** `WhatIsThis.Menu.dll` `IExplorerCommand`, sparse MSIX, registry fallback, NSIS installer.
- **Updater plan:** `wit-update`, signed `release.json`, channels, rollback, release workflow.
- **macOS/Linux plan:** Quick Action and file-manager scripts.
