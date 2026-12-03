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
  Expanding the context shows the selected roots and actual per-file accounting
  (included, truncated or skipped with a localized reason and included/total bytes).
  The metadata is loaded in pages of 100 by bundle revision; stale pages cannot
  read or replace another selection, and file bodies never cross IPC.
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
- `pnpm --filter what-is-this-desktop tauri build` bundles the CLI, MCP, update
  helper and menu binaries via `bundle.resources` → `src-tauri/resources/`.
  `beforeBuildCommand` runs `pnpm bundle:resources`
  (`scripts/prepare-resources.mjs`), which fails loudly when a release binary
  is missing — build them first:
  `cargo build --release -p wit-cli -p wit-mcp -p wit-menu -p wit-update`
  (the last crate produces `wit-update-helper.exe`).
  Never commit real binaries into `resources/` (git-ignored).

## Updates

The app checks for updates shortly after the window loads: at most one GitHub
lookup per 24 h under the same single-flight lock and `last-check.json` state
as the CLI (10 s timeout, 30 min backoff after a failure). The check is
suppressed by `[update] check = false` or truthy `WIT_NO_UPDATE` (`1`, `true`,
`yes`, `on`); an explicit `what-is-this update` still runs. The channel comes
from `[update] channel` (`stable` skips prereleases, `beta` accepts them).

A newer signed release shows a banner with the version and **Install and
restart**. Install re-checks, downloads the Windows `gui` asset, verifies its
SHA-256 against the signed manifest and stages it; the app then exits and the
detached `wit-update-helper.exe` replaces the desktop bundle
(`WhatIsThis.exe`, `WhatIsThis.Menu.dll`, `what-is-this.exe`,
`what-is-this-mcp.exe`, `wit-menu-open.exe`, `wit-update-helper.exe`),
refreshes the registry-fallback Explorer menu (`menu install --no-top-level`)
and relaunches the app on success. A desktop install updates from `gui`, not
from the CLI-only `cli` asset, so the GUI, the menu DLL and the CLI binaries
stay on one version.
`what-is-this update --yes` remains the CLI path and applies only the `cli`
asset; on a desktop install use the banner.

On Windows a running image can be renamed but not overwritten. The helper
retries the apply while the app exits and for up to 120 s while another process
(an MCP server, the Explorer surrogate) still holds a file. If the replacement
cannot complete, the apply is rolled back: the current build stays in place, no
file from the new release is left installed, and the `.previous` copies remain
for `what-is-this update --rollback`. A helper timeout or a fatal apply error
is written to `apply.log` next to the installed binaries; the app is not
relaunched, so start it again. A missing helper or a failed staging step is
reported in the app, which keeps running on the current build.

A signed sparse MSIX is not re-registered after an update in this build: that
step waits on the owner's code-signing certificate (see
`docs/windows-menu.md`). The binaries and the registry fallback are updated;
the package identity and its `msix/` payload are not part of the update.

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


## Wave 5 local discovery and conversation budget

Settings > Discover local servers probes the four fixed loopback endpoints
without sending credentials or modifying configuration. Configure opens an
unsaved provider draft with the reported model list. Existing provider ids
cannot be overwritten through discovery. The chat toolbar supports case-
insensitive model-id search while preserving the selected model.

For a known provider context window, the desktop sends the system context,
latest question and as many recent complete turns as fit the estimated input
budget (output and framing reserve deducted). Older history remains visible
and stored; the UI reports how many messages were omitted from that request.
If even system context and question do not fit, reduce context or shorten
the question. Unknown model windows retain the previous behavior; estimates
are not exact tokenization.


## Edit or refresh selected context

Drop files or directories into the chat window to append roots. Expand the
sidebar context details to remove an individual root; use Refresh files to
re-read the selection, or Clear selection to remove every root. A successful
edit starts a fresh conversation. The previous selection and conversation
are retained on a failed edit, and an intervening Explorer launch supersedes
a pending edit. These operations do not call a provider. During an edit, chat
sending and provider/model switching are disabled.

The prepared context is a snapshot of the selected files at preparation time.
Use Refresh files after changing a file on disk. Context and provider setting
changes invalidate the snapshot, so a later request cannot reuse bytes
admitted under older filters or budgets.

## Workspace refresh and loading states

The current source tree uses a shared light/dark visual palette, a file-aware
welcome view and keyboard-focusable quick prompts. Selecting a prompt fills
the composer; it never sends a question automatically. The composer expands
up to 160px and retains Enter/Shift+Enter and IME behavior.

The shared skeleton system covers bootstrap, context preparation and editing,
model listing, paged file accounting, first-run presets, local discovery and
the first streamed assistant token. Skeletons are decorative and hidden from
assistive technologies; the surrounding status announces the actual operation.
Reduced-motion preferences disable continuous shimmer. Context preparation
locks the visible composer and selection controls; outdated prepare results
cannot clear a newer loading state.

Screenshots in docs/screenshots are from actual Tauri/WebView2 with synthetic
fixture data and a deterministic local provider. Reproduce them with
scripts/capture_desktop_docs.mjs, using a debug executable and no other
running instance.

The release candidate also tests 640, 760, 900, 1100 and 1200 CSS-pixel
viewports in all three locales. Long code and wide tables stay within
independent scroll regions. The real screenshot harness clears viewport
emulation before attempting native window input.

For an opt-in physical Explorer drag/drop check, use an interactive Windows
desktop and set WIT_TEST_EXPLORER_DRAG_ONLY=1 before running the screenshot
harness. The test opens a dedicated fixture Explorer window, validates the
source and destination hit targets, sends actual mouse input, and checks
that the context count grows. Close other app instances first; do not
interact with the mouse during this test. No existing Explorer window is
reused or closed.
