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

## Install path (productName)

With `installMode: "currentUser"` Tauri's NSIS template installs to
`$LOCALAPPDATA\${PRODUCTNAME}` — for `productName: "What is this"` (note the
spaces, from `apps/desktop/src-tauri/tauri.conf.json`) that is:

```
%LOCALAPPDATA%\What is this\
    WhatIsThis.exe            <- GUI (mainBinaryName "WhatIsThis")
    what-is-this.exe          <- CLI (fallback verb command target)
    what-is-this-mcp.exe      <- MCP server
    WhatIsThis.Menu.dll       <- COM menu DLL
    msix\AppxManifest.xml     (+ scripts, Assets)
```

All hook commands quote `"$INSTDIR\..."`, so the spaces are safe. The user
can override the directory (`/D=` or the directory page); `menu install`
writes the actually-used path into `GuiPath`/`MenuDllPath`, so discovery
never depends on the default.

## Hook behavior

- `POSTINSTALL` runs the fallback install and checks the exit code: a
  non-zero result shows a non-fatal warning dialog (auto-answered in silent
  installs) telling the user to retry from Settings — the install itself
  stays valid.
- `PREUNINSTALL` runs `menu uninstall` while the CLI still exists;
  `POSTUNINSTALL` deletes the same HKCU keys natively as a backstop. All
  uninstall steps are best-effort.
- Hook bodies use only core NSIS instructions (`ExecWait`, `IntCmp`,
  `MessageBox`): the hooks are included before MUI2.nsh, so `LogicLib`
  (`${If}`) is not guaranteed to exist at insert time.

## Verify an install (non-destructive)

```powershell
powershell -ExecutionPolicy Bypass -File packaging\windows\nsis\verify-install.ps1
# custom location:
powershell -ExecutionPolicy Bypass -File packaging\windows\nsis\verify-install.ps1 -InstallDir "D:\Apps\WhatIsThis"
```

Read-only checks: layout-contract files (GUI/CLI/MCP/DLL/manifest), x64 PE
headers, both HKCU verbs (`MUIVerb`, `Icon`, `MultiSelectModel`,
`command = "<cli>" open --provider wit-menu "%1"`), the `GuiPath` /
`MenuDllPath` app values and `menu status`. Nothing is installed or
uninstalled — safe to run next to a working dev menu. The `wit-menu`
sentinel in the expected command is the marker the CLI uses to coalesce
per-file multi-select bursts (see `docs/windows-menu.md`).
