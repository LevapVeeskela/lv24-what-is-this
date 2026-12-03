# Windows Explorer menu

Two integrations, one cache. The DLL (`WhatIsThis.Menu.dll`,
`IExplorerCommand`, CLSID `6F1E9C2A-…-4F02`) never touches network, config,
keychain or file contents: it reads the secret-free `menu-cache.json`
(version, concrete locale, all three title sets, providers with `has_key`)
in-memory on the UI path and, on invoke, writes a request file and spawns the
GUI. A Rust panic cannot cross COM. The registry fallback targets
`wit-menu-open.exe` when the bundle ships it — a GUI-subsystem launcher, so
no console window flashes.

## Top-level vs fallback

| | Top-level (Windows 11 menu) | Registry fallback (classic menu) |
|---|---|---|
| Entry | Direct item in the right-click menu | Under "Show more options" / `*`, `Directory` and `Directory\Background` shells |
| Needs | Sparse MSIX registered (`LV24.WhatIsThis`) | HKCU keys only, no package |
| Elevation | One-time Developer Mode (dev) or signed package | Never elevated (HKCU) |
| Installed by | Wizard/Settings button, `menu install --dev`, dev scripts | Every NSIS install (hook), `menu install --no-top-level` |

Both read the same cache, so titles, provider list and disabled states match.
Zero providers → live "Set up…" root (never hidden); a provider without a key
is visible but disabled; Settings appears when `menu.show_settings_item`.

## Developer Mode and UAC

- Dev top-level (`menu install --dev`, loose `-Register`): requires Developer
  Mode once (`Settings → For developers`, or
  `reg add "HKLM\…\AppModelUnlock" /v AllowDevelopmentWithoutDevLicense /d 1`
  as admin). No cert, no packaging, no version bump.
- End users never enable Developer Mode: the signed path (`Build-Msix.ps1` +
  a publicly trusted cert **you provide** — none ships with the repository;
  `Add-AppxPackage -Path … -ExternalLocation …`) installs per-user with a
  single UAC prompt at most. Until that certificate exists, only the dev
  `-Register` path is supported.
- Registry fallback and the NSIS installer never need elevation.

## Install / status / uninstall

```powershell
# Dev loop (from the repo root; external dir holds the release binaries)
cargo build -p wit-cli -p wit-menu --release
what-is-this menu install --dev --external-dir target\release
what-is-this menu status
# → installed: yes, top-level: yes, install location: <dir>, fallback: yes,
#   fallback background: yes, cache: yes/no, gui: <path>
what-is-this menu uninstall   # package → HKCU verbs → managed cache, no leftovers
```

`menu install --no-top-level` writes only the HKCU verbs (`MUIVerb` =
localized root title from the cache, English fallback; `Icon=<GuiPath>,0`;
`MultiSelectModel=Player`;
`command="<target>" open --provider wit-menu "<placeholder>"`) plus
`HKCU\Software\LV24\WhatIsThis\GuiPath`/`MenuDllPath`. `<target>` is
`wit-menu-open.exe` when the external dir has it, otherwise the legacy
console CLI. `<placeholder>` is `%1` for `*`/`Directory` and **`%V`** for
`Directory\Background` (the folder whose empty space was clicked). The NSIS
installer runs exactly this on every install, so top-level stays an explicit
opt-in.

`fallback background: no` on an older install means the file/directory
verbs work but right-clicking a folder's empty space shows nothing yet;
re-run `menu install` to add `Directory\Background` (the core fallback stays
`yes` either way). `fallback: registered but broken (…)` means the keys
exist but the quoted command target no longer exists or cannot be parsed;
re-run `menu install` from the directory holding the binaries. `doctor`
prints both conditions as warnings.

The package probe (`Get-AppxPackage`) is bounded to 5 s and is tri-state:
`top-level: unknown (package probe failed: …)` means PowerShell could not
answer (missing, failed or timed out) and the state is **not** treated as
"not installed". Only a successful empty answer renders `top-level: no`.

`top-level: registered but broken (…)` means the package identity is
registered but the menu payload cannot be resolved (DLL missing, wrong
architecture, package version drift or a half-refreshed copy). Re-run
`menu install --dev` from the directory that holds the binaries. The check
looks at `InstallLocation\WhatIsThis.Menu.dll` and at the registered
`MenuDllPath`: for sparse `-Register`/MSIX installs `InstallLocation` is the
manifest directory (e.g. `…\msix`), so the registered payload path is the
effective source. `doctor` prints the same warning.

## Launcher (no console flash)

The classic-menu verb used to run the console `what-is-this.exe`, once per
selected file, so Explorer flashed a console window. New installs point the
verb at `wit-menu-open.exe` (same crate as the DLL, GUI subsystem,
`#![windows_subsystem = "windows"]`). It accepts the historical
`open --provider wit-menu "%1"` shape and plain paths, shares the coalescing
engine with the CLI, and spawns the GUI detached. `what-is-this open
--provider wit-menu` keeps working unchanged, so verbs written by older
installers still open files (with the old console flash until `menu install`
rewrites the command). If the launcher is missing, `menu install` keeps the
CLI target instead of leaving a dead verb.

### Multi-select (registry fallback)

`MultiSelectModel=Player` makes Explorer run the verb command once **per
selected file**. The shared `wit-menu` coalescing engine (used by both
`wit-menu-open.exe` and the legacy CLI path) merges that burst: every
process writes a pending entry under `%TEMP%\what-is-this\pending\` (per-user
temp), the first one to grab the pending lock waits ~200 ms for the rest —
extended while entries keep arriving, hard-capped at 4 s — merges everything
into one request and launches the GUI exactly once; the other processes exit
0. A process that arrives after the merge window becomes the leader of its
own single-path burst, which the GUI's single-instance handoff forwards to
the open window. Leftovers from a crashed process are dropped after 30 s;
failed launches drop their own request file and sweep request files older
than 24 h. Selections stay capped at 1000 absolute paths per request, like
the top-level menu, and files, folders and mixed selections all work.
An install made before coalescing keeps the old `open "%1"` command until
`menu install` runs again. Overlapping bursts from two Explorer windows
merge into one request; non-menu invocations (any other provider id,
`--settings`, `--request-stdin`) never enter the coalescing path.

## Explorer restart

The COM registration is picked up by a fresh Explorer. After (un)installing
the top-level menu, restart Explorer if the item does not appear immediately:

```powershell
Stop-Process -Name explorer -Force
```

Changing locale/providers needs no restart: the DLL re-reads the cache by
mtime.

## Localization (ru / en / zh-CN)

`[ui].locale = "system"` resolves via the OS UI language; the cache stores the
concrete locale plus `en`, `ru` and `zh-CN` title sets. The DLL picks the
cache locale and falls back to English; `ru-RU` gives Russian titles,
`zh-Hans-CN` gives Simplified Chinese. Switching locale in Settings refreshes
the cache — the menu follows without an Explorer restart.

## Troubleshooting

- **Item missing after install** → restart Explorer (above); then
  `menu status` (expect `installed: yes`). `top-level: registered but
  broken` names the missing/mismatched payload — re-run `menu install --dev`
  from the binary directory.
- **Dev install error about Developer Mode** → enable it once (see above);
  the error message says exactly this. The wizard/Settings stay usable and
  the install can be retried.
- **Duplicate entries** → a stale registration: `menu uninstall`, restart
  Explorer, reinstall. Never register two external locations for the same
  `LV24.WhatIsThis` identity.
- **Wrong architecture** → the menu DLL must match the **OS-native**
  architecture because the COM surrogate is native. On arm64 Windows use an
  arm64 DLL even if the CLI is x64 under emulation; on x64 use the x64 DLL.
  The CLI/GUI and DLL should come from the same `target\release\`; `menu
  status` reports a PE-machine mismatch instead of `top-level: yes`.
- **`menu status` shows `cache: no`** → no config written yet; run `setup` or
  complete the wizard once.
- **Signed package `0x80073CF9`** → same `Version` already registered; bump
  it or `Remove-AppxPackage` first.
- **Console window flashes on the classic menu** → the verb still targets
  `what-is-this.exe` (pre-launcher install or a bundle without
  `wit-menu-open.exe`); run `what-is-this menu install --no-top-level` again
  after the launcher is installed.
- **`cannot read package command error: stream did not contain valid UTF-8`**
  → an older build decoded PowerShell output strictly. Replace
  `what-is-this.exe` with the current build and retry `menu install`; the
  probe now requests UTF-8 and falls back to UTF-16LE/ANSI decoding, and an
  unreadable stderr only affects diagnostics, never the install result.

## Updates

An update replaces the binaries in the install directory; the sparse package
registration (`LV24.WhatIsThis`) is left untouched. The updater does not publish
or re-register a signed MSIX yet — that waits on the owner's code-signing
certificate — so the package identity and its `msix/` payload keep the version
they had. If Explorer or the COM surrogate holds `WhatIsThis.Menu.dll`, the
detached `wit-update-helper.exe` retries the replacement for up to 120 s; if it
still cannot replace the DLL, the apply is rolled back and the current binaries
stay. Restart Explorer after an update if the menu still serves the old DLL.

## Versions

`wit_shell::PACKAGE_VERSION` (`1.0.0.0`) is the single package-version
source: `packaging/windows/msix/AppxManifest.xml` `Identity/@Version` mirrors
it and a unit test fails on drift, and `menu status`/`doctor` compare the
installed package version with it. Payload identity is the package version
plus the PE architecture and the registered `MenuDllPath` bytes — there is no
separate DLL file-version check. `menu-cache.json.version` is the cache schema
version, not the package version; the product release version (0.1.3 candidate) is
independent of both. Do not bump `PACKAGE_VERSION` unless the installer flow
requires it — a signed package cannot be re-registered under the same identity
with a lower version.
