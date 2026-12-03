# Staged bundle resources (`src-tauri/resources/`)

`tauri build` bundles the CLI, MCP server, update helper, menu launcher and
menu DLL with the desktop app (app version 0.1.1 — the workspace `Cargo.toml`,
`apps/desktop/package.json` and `tauri.conf.json` move together; the MSIX
identity version `1.0.0.0` is separate). `tauri.conf.json`
(`bundle.resources`) points at this directory so a clean clone configures and
tests without prebuilt artifacts:

- `cargo test` / `cargo build` / `cargo clippy`: `build.rs` copies real
  release binaries here when they exist, otherwise leaves empty placeholder
  files (tauri-build only checks existence at compile time). Placeholders
  print a build-script warning and are never bundled — see below.
- `tauri build` (NSIS bundle/installer): `beforeBuildCommand` runs
  `pnpm bundle:resources` (`apps/desktop/scripts/prepare-resources.mjs`),
  which **fails loudly** when a release binary is missing. Build them first:

  ```powershell
  cargo build --release -p wit-cli -p wit-mcp -p wit-menu -p wit-update
  pnpm --filter what-is-this-desktop tauri build
  ```

Staged files and their sources (`target/release/`):

| staged file             | source                  |
| ----------------------- | ----------------------- |
| `what-is-this.exe`      | `what-is-this.exe`      |
| `what-is-this-mcp.exe`  | `what-is-this-mcp.exe`  |
| `wit-update-helper.exe` | `wit-update-helper.exe` |
| `wit-menu-open.exe`     | `wit-menu-open.exe`     |
| `WhatIsThis.Menu.dll`   | `wit_menu.dll`          |

`wit-update-helper.exe` is the detached Windows retry helper: the updater
spawns it from the install dir when a running image (MCP server, COM
surrogate) holds a file, and it retries the replacement for up to 120 s.
Without it next to the GUI, an update while an MCP client is open cannot
finish.

Never commit real binaries here (`*.exe`/`*.dll` are git-ignored); this
directory only ever holds copies.
