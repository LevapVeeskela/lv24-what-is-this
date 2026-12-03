fn main() {
    // Stage bundle resources so a clean clone configures, builds and tests
    // without prebuilt CLI/MCP/update-helper/launcher/DLL artifacts: copy real
    // release binaries when they exist, otherwise leave empty placeholders
    // (tauri-build only checks existence at compile time). The strict staging
    // for actual bundles lives in `apps/desktop/scripts/prepare-resources.mjs`,
    // wired as `beforeBuildCommand`, which fails loudly when release binaries
    // are missing — so `tauri build` can never silently ship placeholders.
    let manifest = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let dest_dir = manifest.join("resources");
    let _ = std::fs::create_dir_all(&dest_dir);
    let release_dir = manifest
        .join("..")
        .join("..")
        .join("..")
        .join("target")
        .join("release");
    for (src, dest) in [
        ("what-is-this.exe", "what-is-this.exe"),
        ("what-is-this-mcp.exe", "what-is-this-mcp.exe"),
        ("wit-update-helper.exe", "wit-update-helper.exe"),
        ("wit-menu-open.exe", "wit-menu-open.exe"),
        ("wit_menu.dll", "WhatIsThis.Menu.dll"),
    ] {
        let from = release_dir.join(src);
        let to = dest_dir.join(dest);
        if from.is_file() {
            // Refresh the staged copy when the release binary is newer.
            let fresh = match (std::fs::metadata(&from), std::fs::metadata(&to)) {
                (Ok(a), Ok(b)) => match (a.modified(), b.modified()) {
                    (Ok(x), Ok(y)) => x > y,
                    _ => true,
                },
                _ => true,
            };
            if fresh && std::fs::copy(&from, &to).is_err() {
                println!("cargo:warning=resource staging copy failed for {src}");
            }
        } else if !to.is_file() {
            if std::fs::write(&to, []).is_err() {
                println!("cargo:warning=resource placeholder write failed for {dest}");
            } else {
                println!(
                    "cargo:warning=using empty placeholder for resources/{dest}; run `pnpm bundle:resources` after building release binaries"
                );
            }
        }
    }
    tauri_build::build();
}
