# Sparse MSIX packaging (Windows 11 top-level context menu)

`AppxManifest.xml` is the package *identity* for the Explorer menu: it
registers `WhatIsThis.Menu.dll` (`IExplorerCommand`, CLSID
`6F1E9C2A-…-4F02`, surrogate AppId `…-4F01`) for `*` and `Directory`
(`desktop5:ItemType`; `desktop4` cannot express `Directory`). The DLL and
both executables live in the *external location* (`uap10:AllowExternalContent`),
not in the package — the manifest carries no payload.

`Assets/*.png` are 1x1 placeholders (branding is a later owner task;
`make-assets.ps1` regenerates them).

## Layout contract

The external location must contain:

- `WhatIsThis.exe` (desktop GUI; the manifest `Application Executable`)
- `what-is-this.exe` (CLI; the registry fallback `command` target)
- `WhatIsThis.Menu.dll` (the COM menu DLL)

`what-is-this menu install` enforces this (copying `wit_menu.dll` to
`WhatIsThis.Menu.dll` when that is the only piece missing).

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

```
Build-Msix.ps1
signtool sign /fd SHA256 /a /f release.pfx /p <pw> out\LV24.WhatIsThis.msix
Add-AppxPackage -Path out\LV24.WhatIsThis.msix -ExternalLocation <install-dir>
```

Same `Version` cannot be registered twice for a signed package (`0x80073CF9`):
bump or `Remove-AppxPackage` first.

## Uninstall

`what-is-this menu uninstall` (or `Uninstall.ps1`): package → HKCU fallback
verbs → menu cache, in that order, so no dead or duplicate entries remain.
