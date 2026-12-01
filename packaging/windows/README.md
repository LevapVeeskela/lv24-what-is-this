# Windows packaging (Explorer menu + NSIS installer)

Two layers, one layout contract. Both install into a directory that holds the
same three files next to each other (plus the MCP server and the `msix\`
payload the NSIS installer bundles):

- `WhatIsThis.exe` (desktop GUI; the manifest `Application Executable`)
- `what-is-this.exe` (CLI; the registry fallback `command` target)
- `WhatIsThis.Menu.dll` (the COM menu DLL)

`what-is-this menu install` enforces this (copying `wit_menu.dll` to
`WhatIsThis.Menu.dll` when that is the only piece missing).

## `msix/` — sparse package identity for the top-level menu

`AppxManifest.xml` registers the DLL (`IExplorerCommand`, CLSID
`6F1E9C2A-…-4F02`, surrogate AppId `…-4F01`) for `*` and `Directory`.
The DLL and both executables live in the *external location*
(`uap10:AllowExternalContent`); the manifest carries no payload.
See `msix/README.md` for the dev loop (`Install-Dev.ps1`), the signed
release (`Build-Msix.ps1`) and uninstall.

## `nsis/` — end-user installer (Tauri bundle)

`installer-hooks.nsh` is wired via `bundle > windows > nsis > installerHooks`
in `apps/desktop/src-tauri/tauri.conf.json`:

- `POSTINSTALL` runs `what-is-this.exe menu install --no-top-level` from the
  install dir, so every NSIS install gets the HKCU registry fallback with the
  localized title (menu cache when present, English otherwise). No elevation.
  A non-zero exit shows a non-fatal warning (silent installs auto-answer).
- Top-level sparse registration is NOT part of the installer: it needs
  Developer Mode (dev) or a signed package plus one UAC prompt, so it stays an
  explicit action — first-run wizard / Settings button / `menu install --dev`.
- `PREUNINSTALL` runs `menu uninstall` (best effort, CLI still present);
  `POSTUNINSTALL` deletes the same HKCU keys natively as a backstop.
- Per-user install dir: `%LOCALAPPDATA%\What is this\` (the `productName`;
  see `nsis/README.md`). `nsis/verify-install.ps1` verifies an install
  non-destructively (layout, verbs, app values, `menu status`).

`tauri.conf.json` also bundles the payload as `bundle.resources` so the
installer dir satisfies the layout contract: both CLIs, the DLL (renamed to
`WhatIsThis.Menu.dll`), and the whole `msix/` directory. The installer offers
English/Russian/Simplified-Chinese (`languages` + language selector).

Build (Windows, from the repo root):

```powershell
cargo build --release -p wit-cli -p wit-mcp -p wit-menu
pnpm --filter what-is-this-desktop tauri build
```

`cargo build` must run first: the resources are read from `target\release\`
at bundle time.
