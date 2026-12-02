# Staged bundle resources (`src-tauri/resources/`)

`tauri build` bundles the CLI, MCP, menu launcher and menu DLL with the
desktop app. `tauri.conf.json` (`bundle.resources`) points at this directory
so a clean clone configures and tests without prebuilt artifacts:

- `cargo test` / `cargo build` / `cargo clippy`: `build.rs` copies real
  release binaries here when they exist, otherwise leaves empty placeholder
  files (tauri-build only checks existence at compile time). Placeholders
  print a build-script warning and are never bundled — see below.
- `tauri build` (NSIS bundle/installer): `beforeBuildCommand` runs
  `pnpm bundle:resources` (`apps/desktop/scripts/prepare-resources.mjs`),
  which **fails loudly** when a release binary is missing. Build them first:

  ```powershell
  cargo build --release -p wit-cli -p wit-mcp -p wit-menu
  pnpm --filter what-is-this-desktop tauri build
  ```

Staged files and their sources (`target/release/`):

| staged file         | source                |
| ------------------- | --------------------- |
| `what-is-this.exe`  | `what-is-this.exe`    |
| `what-is-this-mcp.exe` | `what-is-this-mcp.exe` |
| `wit-menu-open.exe` | `wit-menu-open.exe`   |
| `WhatIsThis.Menu.dll` | `wit_menu.dll`      |

Never commit real binaries here (`*.exe`/`*.dll` are git-ignored); this
directory only ever holds copies.
