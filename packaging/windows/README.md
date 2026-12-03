# Windows packaging (Explorer menu + NSIS installer)

App version **0.1.3** (unpublished candidate) (workspace `Cargo.toml`, `apps/desktop/package.json`
and `tauri.conf.json`). The MSIX identity version (`1.0.0.0`,
`wit_shell::PACKAGE_VERSION`) is a separate package version and does not
follow the product version.

Two layers, one layout contract. Both install into a directory that holds the
same files next to each other (plus the MCP server, the update helper and the
`msix\` payload the NSIS installer bundles):

- `WhatIsThis.exe` (desktop GUI; the manifest `Application Executable`)
- `what-is-this.exe` (CLI; install/status/uninstall and the legacy verb target)
- `what-is-this-mcp.exe` (MCP server)
- `wit-update-helper.exe` (detached Windows update retry helper spawned by
  the GUI/CLI updater when a running image holds a file)
- `wit-menu-open.exe` (GUI-subsystem launcher; the registry fallback `command`
  target when present — no console window)
- `WhatIsThis.Menu.dll` (the COM menu DLL)

`what-is-this menu install` enforces the GUI/CLI/DLL (copying `wit_menu.dll`
to `WhatIsThis.Menu.dll` when that is the only piece missing) and prefers
the launcher for the fallback command; the launcher is optional so an
incremental upgrade without it still works through the console CLI.

## `msix/` — sparse package identity for the top-level menu

`AppxManifest.xml` registers the DLL (`IExplorerCommand`, CLSID
`6F1E9C2A-…-4F02`, surrogate AppId `…-4F01`) for `*`, `Directory` and
`Directory\Background`. The DLL and the executables live in the *external
location* (`uap10:AllowExternalContent`); the manifest carries no payload.
`Identity/@Version` is the single package-version source
(`wit_shell::PACKAGE_VERSION`, guarded by a unit test).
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
  `POSTUNINSTALL` deletes the same HKCU keys natively as a backstop and then
  removes the bundled `msix\` tree recursively, so the AppX-created
  `msix\microsoft.system.package.metadata` cannot survive the uninstall.
- Per-user install dir: `%LOCALAPPDATA%\What is this\` (the `productName`;
  see `nsis/README.md`). `nsis/verify-install.ps1` verifies an install
  non-destructively (layout, verbs, app values, `menu status`).

`tauri.bundle.conf.json` adds the executable payload at the NSIS-only bundling step so the
installer dir satisfies the layout contract: both CLIs, the update helper, the
DLL (renamed to `WhatIsThis.Menu.dll`), the `wit-menu-open.exe` launcher and
the whole `msix/` directory; `prepare-resources.mjs` stages the launcher and
the update helper from `target\release`. The installer offers
English/Russian/Simplified-Chinese (`languages` + language selector).

Build (Windows, from the repo root):

```powershell
cargo build --release -p wit-cli -p wit-mcp -p wit-menu -p wit-update
pnpm --filter what-is-this-desktop bundle:windows
```

`cargo build` must run first: the resources are read from `target\release\`
at bundle time.
