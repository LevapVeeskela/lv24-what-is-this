fn main() {
    // Do not stage executable resources here: tauri-build copies them into
    // Cargo's target directory and can overwrite real workspace binaries.
    // The NSIS-only overlay is applied by the separate bundler.
    tauri_build::build();
}
