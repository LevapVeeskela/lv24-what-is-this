# Windows Explorer menu

Two integrations, one cache. The DLL (`WhatIsThis.Menu.dll`,
`IExplorerCommand`, CLSID `6F1E9C2A-…-4F02`) never touches network, config,
keychain or file contents: it reads the secret-free `menu-cache.json`
(version, concrete locale, all three title sets, providers with `has_key`)
in-memory on the UI path and, on invoke, writes a request file and spawns the
GUI. A Rust panic cannot cross COM.

## Top-level vs fallback

| | Top-level (Windows 11 menu) | Registry fallback (classic menu) |
|---|---|---|
| Entry | Direct item in the right-click menu | Under "Show more options" / `*` and `Directory` shells |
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
  publicly trusted cert, `Add-AppxPackage -Path … -ExternalLocation …`)
  installs per-user with a single UAC prompt at most.
- Registry fallback and the NSIS installer never need elevation.

## Install / status / uninstall

```powershell
# Dev loop (from the repo root; external dir holds the release binaries)
cargo build -p wit-cli -p wit-menu --release
what-is-this menu install --dev --external-dir target\release
what-is-this menu status
# → installed: yes, top-level: yes, fallback: yes, cache: yes/no, gui: <path>
what-is-this menu uninstall   # package → HKCU verbs → managed cache, no leftovers
```

`menu install --no-top-level` writes only the HKCU verbs (`MUIVerb` =
localized root title from the cache, English fallback; `Icon=<GuiPath>,0`;
`MultiSelectModel=Player`;
`command="<cli>" open --provider wit-menu "%1"`) plus
`HKCU\Software\LV24\WhatIsThis\GuiPath`/`MenuDllPath`. The NSIS installer runs
exactly this on every install, so top-level stays an explicit opt-in.

### Multi-select (registry fallback)

`MultiSelectModel=Player` makes Explorer run the verb command once **per
selected file**. The CLI coalesces that burst: every process writes a
pending entry under `%TEMP%\what-is-this\pending\` (per-user temp), the
first one to grab the pending lock waits ~200 ms for the rest — extended
while entries keep arriving, hard-capped at 4 s — merges everything into
one request and launches the GUI exactly once; the other processes exit 0.
A process that arrives after the merge window becomes the leader of its own
single-path burst, which the GUI's single-instance handoff forwards to the
open window. Leftovers from a crashed process are dropped after 30 s.
Selections stay capped at 1000 absolute paths per request, like the
top-level menu, and files, folders and mixed selections all work.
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
  `menu status` (expect `installed: yes`).
- **Dev install error about Developer Mode** → enable it once (see above);
  the error message says exactly this. The wizard/Settings stay usable and
  the install can be retried.
- **Duplicate entries** → a stale registration: `menu uninstall`, restart
  Explorer, reinstall. Never register two external locations for the same
  `LV24.WhatIsThis` identity.
- **Wrong architecture** → this build is x64 only; the DLL, CLI and GUI must
  all be x64 from the same `target\release\`.
- **`menu status` shows `cache: no`** → no config written yet; run `setup` or
  complete the wizard once.
- **Signed package `0x80073CF9`** → same `Version` already registered; bump
  it or `Remove-AppxPackage` first.
