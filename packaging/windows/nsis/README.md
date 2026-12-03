# NSIS installer contract (Task 8 owns the implementation)

The per-user NSIS installer must wire the shell menu exactly through the
CLI — never by reimplementing registry/package calls:

- **Files to bundle** (next to the installed `WhatIsThis.exe`):
  `what-is-this.exe`, `what-is-this-mcp.exe`, `wit-update-helper.exe`,
  `wit-menu-open.exe`, `WhatIsThis.Menu.dll`, and `packaging/windows/msix/*`
  (manifest + scripts; Assets stay placeholders until branding lands).
  `wit-menu-open.exe` is the GUI-subsystem fallback target: without it the verb
  still works through the console CLI, but a console window flashes once per
  selected file. `wit-update-helper.exe` is the detached retry helper the
  updater spawns when a running image (MCP server, COM surrogate) holds a
  file during an update.
- **Install hook**: always run `what-is-this menu install --no-top-level`
  (HKCU fallback verb, no admin, no identity). Offer the Windows 11 top-level
  menu as one optional step that triggers a single UAC prompt and runs
  `what-is-this menu install --dev` (Developer Mode gate inside).
- **Uninstall hook** (best effort): run `what-is-this menu uninstall` —
  package, then HKCU verbs and `HKCU\Software\LV24\WhatIsThis` app values,
  then the managed `menu-cache.json`, verified gone. `POSTUNINSTALL` also
  removes `$INSTDIR\msix` recursively: a sparse package registered with
  `-ExternalLocation "$INSTDIR"` makes AppX create
  `msix\microsoft.system.package.metadata`, which Tauri's own directory
  cleanup leaves behind.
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
    what-is-this.exe          <- CLI (install/status/uninstall; legacy verb target)
    what-is-this-mcp.exe      <- MCP server
    wit-update-helper.exe     <- detached update retry helper (locked files)
    wit-menu-open.exe         <- GUI-subsystem fallback launcher (no console)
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
  `POSTUNINSTALL` deletes the same HKCU keys natively as a backstop and then
  removes the `msix\` payload (including AppX's
  `microsoft.system.package.metadata`) recursively. All uninstall steps are
  best-effort.
- Hook bodies use only core NSIS instructions (`ExecWait`, `IntCmp`,
  `MessageBox`): the hooks are included before MUI2.nsh, so `LogicLib`
  (`${If}`) is not guaranteed to exist at insert time.

## Verify an install (non-destructive)

```powershell
powershell -ExecutionPolicy Bypass -File packaging\windows\nsis\verify-install.ps1
# custom location:
powershell -ExecutionPolicy Bypass -File packaging\windows\nsis\verify-install.ps1 -InstallDir "D:\Apps\WhatIsThis"
```

Read-only checks: layout-contract files (GUI/CLI/MCP/update
helper/launcher/DLL/manifest), PE headers matching the OS-native architecture
(x64 or arm64), the three HKCU verbs (`*`, `Directory`,
`Directory\Background`;
each with `MUIVerb`, `Icon`, `MultiSelectModel`, and
`command = "<target>" open --provider wit-menu "<placeholder>"` — `%1` for
files/directories, `%V` for `Directory\Background`; the target is the
launcher when present, otherwise the CLI), the `GuiPath` / `MenuDllPath` app
values and `menu status` (including `top-level: registered but broken` and
`fallback: registered but broken`). Nothing is installed or uninstalled —
safe to run next to a working dev menu. The `wit-menu` sentinel in the
expected command is the marker the shared `wit-menu` coalescing engine uses
to merge per-file multi-select bursts (see `docs/windows-menu.md`).
