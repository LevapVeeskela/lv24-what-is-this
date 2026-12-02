# Sparse MSIX packaging (Windows 11 top-level context menu)

`AppxManifest.xml` is the package *identity* for the Explorer menu: it
registers `WhatIsThis.Menu.dll` (`IExplorerCommand`, CLSID
`6F1E9C2A-…-4F02`, surrogate AppId `…-4F01`) for `*` and `Directory`
(`desktop5:ItemType`; `desktop4` cannot express `Directory`). The DLL and
both executables live in the *external location* (`uap10:AllowExternalContent`),
not in the package — the manifest carries no payload.

`Assets/*.png` are 1x1 placeholders (branding is a later owner task;
`make-assets.ps1` regenerates them).

The Explorer-menu icon is not an asset of its own: the fallback verb's
`Icon` value points at the GUI executable (`Icon="<GuiPath>",0`), so the
menu icon is whatever is embedded in `WhatIsThis.exe`. That icon comes from
`apps/desktop/src-tauri/icons/icon.ico` — also a placeholder today. Replacing
that one file (plus the PNGs) and rebuilding re-brands the Explorer menu,
the taskbar and the installer automatically; no packaging change is needed.

## Layout contract

The external location must contain:

- `WhatIsThis.exe` (desktop GUI; the manifest `Application Executable`)
- `what-is-this.exe` (CLI; install/status/uninstall and the legacy verb target)
- `wit-menu-open.exe` (GUI-subsystem launcher; **optional** — the registry
  fallback targets it when present so Explorer never flashes a console, and
  falls back to the console CLI without it)
- `WhatIsThis.Menu.dll` (the COM menu DLL)

`what-is-this menu install` enforces the GUI/CLI/DLL (copying `wit_menu.dll`
to `WhatIsThis.Menu.dll` when that is the only piece missing); the launcher
is preferred but not required.

`-ExternalLocation` must be the directory that actually holds these binaries,
never the `msix\` manifest subdirectory. `Get-AppxPackage.InstallLocation`
reports the package/manifest root for sparse registrations, while the COM
`Path` resolves against the external location; `menu status` validates the
effective payload via `InstallLocation` **or** the registered
`HKCU\Software\LV24\WhatIsThis\MenuDllPath` and reports
`top-level: registered but broken` when neither resolves.

`Identity/@Version` (`1.0.0.0`) mirrors `wit_shell::PACKAGE_VERSION`; a unit
test fails on drift. Do not bump it unless the installer flow requires it.

The COM surrogate is **OS-native**: on arm64 Windows the menu DLL must be
arm64 even if the CLI runs as x64 under emulation. `menu status`/`doctor`
compare the DLL PE machine against the machine-wide OS architecture and
report a mismatch instead of a false `top-level: yes`.

## Dev loop (one-time admin, then never elevated)

```
reg add "HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\AppModelUnlock" /t REG_DWORD /f /v AllowDevelopmentWithoutDevLicense /d 1
cargo build -p wit-cli -p wit-menu --release
what-is-this menu install --dev --external-dir target\release
what-is-this menu status
```

or `Install-Dev.ps1`. No cert, no packaging, no version bump. Rebuild the
DLL → `Stop-Process -Name explorer -Force`; re-run install only when the
manifest changed.

## Release (signed; needs a publicly trusted cert — no admin for end users)

The repository ships **no** signing certificate; the commands below need one
you create/obtain and keep outside the repo. Until it exists, only the dev
`-Register` path is supported.

```
Build-Msix.ps1
signtool sign /fd SHA256 /a /f release.pfx /p <pw> out\LV24.WhatIsThis.msix
Add-AppxPackage -Path out\LV24.WhatIsThis.msix -ExternalLocation <install-dir>
```

Same `Version` cannot be registered twice for a signed package (`0x80073CF9`):
bump or `Remove-AppxPackage` first.

## Uninstall

`what-is-this menu uninstall` (or `Uninstall.ps1`): package → HKCU fallback
verbs + `HKCU\Software\LV24\WhatIsThis` app values → menu cache, verified
gone, so no dead or duplicate entries remain.

## Locale changes and `--config`

`menu install` refreshes `menu-cache.json` from the user config and writes
the localized `MUIVerb` itself. After the desktop app changes `ui.locale`
(or providers) it calls `wit_shell::refresh_fallback_title` — cache refresh
(best-effort) plus `MUIVerb` re-write, no reinstall.

The global `--config <FILE>` redirects the config home for the cache/title
refresh and the cache probe: an explicit file makes refresh failures errors;
discovery (default) makes them best-effort so a broken config never blocks
the install.
