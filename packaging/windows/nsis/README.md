# NSIS installer contract (Task 8 owns the implementation)

The per-user NSIS installer must wire the shell menu exactly through the
CLI — never by reimplementing registry/package calls:

- **Files to bundle** (next to the installed `WhatIsThis.exe`):
  `what-is-this.exe`, `what-is-this-mcp.exe`, `WhatIsThis.Menu.dll`, and
  `packaging/windows/msix/*` (manifest + scripts; Assets stay placeholders
  until branding lands).
- **Install hook**: always run `what-is-this menu install --no-top-level`
  (HKCU fallback verb, no admin, no identity). Offer the Windows 11 top-level
  menu as one optional step that triggers a single UAC prompt and runs
  `what-is-this menu install --dev` (Developer Mode gate inside).
- **Uninstall hook** (best effort): run `what-is-this menu uninstall` —
  package, then HKCU verbs and `HKCU\Software\LV24\WhatIsThis` app values,
  then the managed `menu-cache.json`, verified gone.
- **After install**: `menu install` refreshes `menu-cache.json` from the
  user config and writes the localized `MUIVerb` itself. After the app
  changes `ui.locale` or providers, it calls
  `wit_shell::refresh_fallback_title` (no reinstall). NSIS must not write
  `menu-cache.json` or `MUIVerb` literals itself.
- **Arch**: the external location's `WhatIsThis.Menu.dll` must match the OS
  (x64 vs arm64); `wit_menu.dll` is renamed/refreshed by `menu install`, so
  shipping `wit_menu.dll` under that name also works.
