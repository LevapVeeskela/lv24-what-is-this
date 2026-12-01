//! NSIS packaging contract tests (Windows menu/installer hardening).
//!
//! The installer must wire the shell menu through the tested CLI path
//! (`menu install` / `menu uninstall`), never raw registry reimplementation,
//! and the Tauri bundle must ship the layout-contract payload next to the
//! GUI. These tests parse the repo files (hooks + `tauri.conf.json`) and
//! assert the contract; nothing is installed and no registry is touched.

use std::fs;
use std::path::PathBuf;

use serde_json::Value;

/// Repo root, derived from the crate so the tests run from any cwd.
fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root exists")
}

fn hooks_source() -> String {
    fs::read_to_string(repo_root().join("packaging/windows/nsis/installer-hooks.nsh"))
        .expect("installer hooks exist")
}

/// The body of one hook macro (between `!macro <name>` and the next
/// `!macroend`), so assertions cannot match across macros.
fn hook_body(source: &str, name: &str) -> String {
    let start = source
        .find(&format!("!macro {name}"))
        .unwrap_or_else(|| panic!("hook {name} is defined"));
    let rest = &source[start..];
    let end = rest
        .find("!macroend")
        .unwrap_or_else(|| panic!("hook {name} is closed"));
    rest[..end].to_string()
}

fn tauri_conf() -> Value {
    let raw = fs::read_to_string(repo_root().join("apps/desktop/src-tauri/tauri.conf.json"))
        .expect("tauri.conf.json exists");
    serde_json::from_str(&raw).expect("tauri.conf.json parses")
}

#[test]
fn postinstall_hook_installs_the_registry_fallback_via_the_cli() {
    let body = hook_body(&hooks_source(), "NSIS_HOOK_POSTINSTALL");
    assert!(
        body.contains("menu install --no-top-level"),
        "POSTINSTALL must run the CLI fallback install, got: {body}"
    );
    assert!(
        body.contains(r#"$INSTDIR\what-is-this.exe"#),
        "the CLI comes from the install dir, got: {body}"
    );
    // A silent failure must not pass unnoticed.
    assert!(
        body.contains("IntCmp $0") && body.contains("MessageBox"),
        "a non-zero menu install exit must surface a warning, got: {body}"
    );
}

#[test]
fn preuninstall_hook_removes_the_menu_via_the_cli() {
    let body = hook_body(&hooks_source(), "NSIS_HOOK_PREUNINSTALL");
    assert!(
        body.contains("menu uninstall"),
        "PREUNINSTALL must run the CLI uninstall while the CLI still exists, got: {body}"
    );
}

#[test]
fn postuninstall_hook_deletes_leftover_keys_natively() {
    let body = hook_body(&hooks_source(), "NSIS_HOOK_POSTUNINSTALL");
    for fragment in [
        r#"Software\Classes\*\shell\LV24WhatIsThis""#,
        r#"Software\Classes\Directory\shell\LV24WhatIsThis""#,
        r#""GuiPath""#,
        r#""MenuDllPath""#,
    ] {
        assert!(
            body.contains(fragment),
            "POSTUNINSTALL must clean {fragment} natively, got: {body}"
        );
    }
}

#[test]
fn tauri_bundle_ships_the_layout_contract_payload() {
    let conf = tauri_conf();
    assert_eq!(
        conf["bundle"]["windows"]["nsis"]["installMode"], "currentUser",
        "the installer is per-user (HKCU verbs, no elevation)"
    );
    assert_eq!(conf["mainBinaryName"], "WhatIsThis", "GUI binary name");
    let hooks = conf["bundle"]["windows"]["nsis"]["installerHooks"]
        .as_str()
        .expect("installerHooks configured");
    assert!(
        hooks.ends_with("installer-hooks.nsh"),
        "hooks file wired, got: {hooks}"
    );
    let resources = conf["bundle"]["resources"]
        .as_object()
        .expect("resources object");
    let installed: Vec<&str> = resources.values().filter_map(Value::as_str).collect();
    for target in [
        "what-is-this.exe",
        "what-is-this-mcp.exe",
        "WhatIsThis.Menu.dll",
        "msix/AppxManifest.xml",
    ] {
        assert!(
            installed.contains(&target),
            "the bundle must install {target}, got: {installed:?}"
        );
    }
}

#[test]
fn product_name_derives_the_documented_install_path() {
    // Tauri's NSIS currentUser template installs to
    // `$LOCALAPPDATA\${PRODUCTNAME}` — with productName "What is this" the
    // per-user install dir is `%LOCALAPPDATA%\What is this\` (spaces
    // included; `mainBinaryName` keeps the GUI at `...\What is
    // this\WhatIsThis.exe`). Pin the name so the docs cannot drift.
    let conf = tauri_conf();
    assert_eq!(
        conf["productName"].as_str().expect("productName set"),
        "What is this"
    );
}
