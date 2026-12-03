# Staged NSIS resources

Cargo never creates or copies executable placeholders. The base Tauri config
has no executable payload mapping and bundling is disabled. Tauri's build
script otherwise copies resources into the Cargo target directory, which
can replace actual CLI/MCP binaries on a clean build.

Build the real x64 binaries first:

    cargo build --release -p wit-cli -p wit-mcp -p wit-menu -p wit-update
    pnpm --filter what-is-this-desktop bundle:windows

The script builds the production GUI without bundling, then applies
tauri.bundle.conf.json only to the NSIS bundler. Its beforeBundleCommand
validates every source PE and stages it here. Missing or empty resources
fail before the bundle is produced.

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
