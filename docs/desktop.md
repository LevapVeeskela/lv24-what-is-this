# Desktop app (`WhatIsThis.exe`)

Tauri 2 + React 19 chat window over files and folders selected in Explorer
(or passed via `what-is-this open`). Windows-only in this build. The backend
(`apps/desktop/src-tauri`) reuses `wit-core` in-process; the UI talks to it
only through Tauri commands and events. Exactly one capability
(`core:event:default`); no fs/shell/http/dialog/opener plugins.

## Chat

- Header: provider/model dropdowns, file context summary (count/bytes/tokens).
- Composer: Enter sends, Shift+Enter newline; stop, new chat, copy per message.
- Markdown answers (`react-markdown` + GFM); raw HTML is not rendered.
- Streaming via `chat://delta` (coalesced), `chat://done`, `chat://error`.
  A new request replaces the current session and cancels the in-flight stream.
- Model switching is per-session: `list_models` (cached, refreshable) feeds
  the dropdown; switching does not rewrite the stored provider config.
- Provider with no key: inline error with a Settings shortcut, message kept.

## Settings (`Settings.tsx`)

- Providers table: add/edit/remove, key state (`keyring`/`env:NAME`/missing —
  values never shown), `test` (reachability, 15 s timeout), model list
  refresh, default provider.
- Context budgets (`max_files`, `max_file_bytes`, `max_total_bytes`,
  `use_gitignore`, `skip_secret_files`, `extra_ignore`).
- Locale: `System`, English, Русский, 中文 — writes `[ui].locale`
  (`system | en | ru | zh-CN`), switches the UI immediately and refreshes the
  menu cache so the Explorer menu follows without an Explorer restart.
- Theme; menu status + install/uninstall buttons (see `docs/windows-menu.md`).
- Saves touch only the user layer, validate first, then refresh the menu
  cache. Keychain writes happen only on explicit key input.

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
request dir are rejected and never open a wrong selection.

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
