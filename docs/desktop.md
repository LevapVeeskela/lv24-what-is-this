# Desktop app (`WhatIsThis.exe`)

Tauri 2 + React 19 chat window over files and folders selected in Explorer
(or passed via `what-is-this open`). Windows-only in this build. The backend
(`apps/desktop/src-tauri`) reuses `wit-core` in-process; the UI talks to it
only through Tauri commands and events. Exactly one capability
(`core:event:default`); no fs/shell/http/dialog/opener plugins. The window is
1100×760 by default (minimum 900×600) with a ChatGPT-like sidebar (New chat,
context, providers, Settings) and a centered conversation column.

## Chat

- Top bar: provider/model dropdowns, model refresh, per-model reasoning level selector
  (levels reported by the selected model; Auto omits the hint), compact context chips
  (files, formatted bytes, ~tokens), locale.
- Sidebar: brand, New chat, context summary + file list, provider switcher, Settings.
  No chat history (no persistence). "Reduce context" halves the cap and restarts the session.
- Composer: Enter sends, Shift+Enter newline; circular send/stop; IME-safe.
- Markdown answers (`react-markdown` + GFM); raw HTML is not rendered; each code block has Copy.
- Retry after an error, Regenerate after a completed answer; autoscroll follows only near the
  bottom; usage and duration are shown under the answer.
- Streaming via `chat://delta` (coalesced), `chat://reasoning` (thinking text,
  shown in a collapsible timer block and never mixed into the answer),
  `chat://done`, `chat://error`. A new request replaces the current session and
  cancels the in-flight stream. A 120 s idle watchdog and a reasoning-only
  empty-answer guard surface an error instead of hanging.
- `[context].max_context_tokens` caps the context below the provider window; Settings exposes
  it and the project overlay may tighten it.
- Model switching is per-session: `list_models` (cached, refreshable) feeds
  the dropdown; switching does not rewrite the stored provider config.
- Provider with no key: inline error with a Settings shortcut, message kept.

## Settings (`Settings.tsx`)

- Providers table: add/edit/remove, key state (`keyring`/`env:NAME`/missing —
  values never shown), `test` (reachability, 15 s timeout), model list
  refresh, default provider. Editing is lossless: the plain-HTTP opt-in
  (`allow_insecure_http`, for trusted private hosts) and extra headers
  round-trip, so re-saving a corporate provider cannot break it. New
  (unsaved) providers refresh models via `preview_models` against the typed
  form, so it works on first run.
- Context budgets (`max_files`, `max_file_bytes`, `max_total_bytes`,
  `max_context_tokens` optional cap, `use_gitignore`, `skip_secret_files`, `extra_ignore`).
- Locale: `System`, English, Русский, 中文 — writes `[ui].locale`
  (`system | en | ru | zh-CN`), switches the UI immediately and refreshes the
  menu cache so the Explorer menu follows without an Explorer restart.
- Theme (`system | light | dark`): applied immediately via `data-theme`
  (`system` tracks the OS preference live); menu status + install/uninstall
  buttons (see `docs/windows-menu.md`).
- Saves touch only the user layer, validate first, then refresh the menu
  cache. Keychain writes happen only on explicit key input. A failed save
  never closes the editor and never shows the "saved" note.

## First-run wizard (`Wizard.tsx`)

Opens when there are no providers (or via `open --settings`/`app://open-setup`
with `setup: true`): preset picker (all 15) → base URL → key (empty allowed
with a warning + manual model) → model list/manual → default → menu install
step (explains the one-time Developer Mode/UAC, skippable). System locale is
preselected; the wizard writes `locale = "system"` unless a language is
picked.

## Request file and single instance

Launch contract v1, secret-free: `WhatIsThis.exe --request-file <path>`,
`{"version":1,"provider","paths","settings","setup"}` under
`%TEMP%\what-is-this\`, absolute paths, 256 KiB cap. The GUI reads the file,
deletes it, then:

- `settings: true` → opens Settings;
- `setup: true` or no providers → opens the wizard;
- otherwise → replaces the session with the given paths and chats.

`wit-contract` owns the schema; `wit-menu` writes it; `what-is-this open`
writes it. Second launch while running: the single-instance plugin forwards
`--request-file` args to the first window, focuses it, and emits
`app://request` — one window, never two. Malformed/oversized files outside the
request dir are rejected and never open a wrong selection. A cold start
stores the requested provider synchronously (no file IO); the frontend
prepares the bundle on mount, so the menu selection survives a launch.
Registry-fallback multi-select never reaches this per-file state: the CLI
coalesces the Explorer burst into one merged request before the GUI is
launched (see `docs/windows-menu.md`).

## Build

- `cargo test -p what-is-this-desktop` and friends work on a clean clone
  with no prebuilt binaries: `build.rs` copies real release artifacts into
  `src-tauri/resources/` when they exist, otherwise leaves empty placeholders
  (with a build-script warning).
- `pnpm --filter what-is-this-desktop tauri build` bundles the CLI, MCP and
  menu binaries via `bundle.resources` → `src-tauri/resources/`.
  `beforeBuildCommand` runs `pnpm bundle:resources`
  (`scripts/prepare-resources.mjs`), which fails loudly when a release binary
  is missing — build them first:
  `cargo build --release -p wit-cli -p wit-mcp -p wit-menu`.
  Never commit real binaries into `resources/` (git-ignored).

## Localization

`[ui].locale = "system"` resolves through the OS UI language (`ru*` →
Russian, `zh*` → Simplified Chinese, `en*` → English, anything else →
English); explicit `en | ru | zh-CN` overrides. All three catalogs
(`apps/desktop/src/i18n/locales/`) share identical key sets. The window title
follows the locale (`What is this?` / localized equivalent).

## Privacy

Same policy as the CLI: selected file contents go to the configured provider
and nowhere else; no chat persistence, no telemetry, no history. Keys live in
the OS keychain or `env:NAME`; the UI only ever sees `has_key`.
