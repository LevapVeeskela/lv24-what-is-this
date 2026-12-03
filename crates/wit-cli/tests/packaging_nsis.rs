//! NSIS packaging contract tests (Windows menu/installer hardening).
//!
//! The installer must wire the shell menu through the tested CLI path
//! (`menu install` / `menu uninstall`), never raw registry reimplementation,
//! and the Tauri bundle must ship the layout-contract payload next to the
//! GUI. These tests parse the hooks and both Tauri configuration files and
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

fn bundle_conf() -> Value {
    let raw = fs::read_to_string(repo_root().join("apps/desktop/src-tauri/tauri.bundle.conf.json"))
        .expect("bundle overlay exists");
    serde_json::from_str(&raw).expect("bundle overlay parses")
}

#[test]
fn cargo_build_never_stages_executable_payloads() {
    let base = tauri_conf();
    let overlay = bundle_conf();
    assert_eq!(base["bundle"]["active"], false);
    assert_eq!(overlay["bundle"]["active"], true);
    assert_eq!(
        overlay["build"]["beforeBundleCommand"],
        "pnpm bundle:resources"
    );
    for (source, target) in base["bundle"]["resources"].as_object().unwrap() {
        assert!(!source.starts_with("resources/"));
        let target = target.as_str().unwrap().to_ascii_lowercase();
        assert!(!target.ends_with(".exe") && !target.ends_with(".dll"));
    }
    let script = fs::read_to_string(repo_root().join("apps/desktop/src-tauri/build.rs")).unwrap();
    assert!(!script.contains("std::fs::copy") && !script.contains("std::fs::write"));
    let package: Value = serde_json::from_str(
        &fs::read_to_string(repo_root().join("apps/desktop/package.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        package["scripts"]["bundle:windows"],
        "tauri build --no-bundle && tauri bundle --config src-tauri/tauri.bundle.conf.json --bundles nsis --no-binary-patching"
    );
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
        r#"Software\Classes\Directory\Background\shell\LV24WhatIsThis""#,
        r#""GuiPath""#,
        r#""MenuDllPath""#,
    ] {
        assert!(
            body.contains(fragment),
            "POSTUNINSTALL must clean {fragment} natively, got: {body}"
        );
    }
}

/// A sparse package registered with `-ExternalLocation "$INSTDIR"` makes AppX
/// create `msix\microsoft.system.package.metadata`; Tauri's own cleanup runs
/// before POSTUNINSTALL and leaves that tree behind (observed on a live
/// install). The hook must remove the bundled `msix\` payload recursively
/// after `menu uninstall` deregistered the package.
#[test]
fn postuninstall_hook_removes_the_msix_payload_recursively() {
    let body = hook_body(&hooks_source(), "NSIS_HOOK_POSTUNINSTALL");
    assert!(
        body.contains(r#"RMDir /r "$INSTDIR\msix""#),
        "POSTUNINSTALL must remove $INSTDIR\\msix recursively (AppX metadata \
         residue), got: {body}"
    );
    // The CLI still runs `menu uninstall` first, in PREUNINSTALL.
    let pre = hook_body(&hooks_source(), "NSIS_HOOK_PREUNINSTALL");
    assert!(
        pre.contains("menu uninstall"),
        "the package must be deregistered before the msix tree is removed, got: {pre}"
    );
}

/// The default installer path is fallback-only: it registers the HKCU verbs
/// with `--no-top-level` and never requires Developer Mode. The top-level
/// sparse menu stays an explicit user action (wizard/Settings/`--dev`).
#[test]
fn default_install_is_fallback_only_without_developer_mode() {
    let body = hook_body(&hooks_source(), "NSIS_HOOK_POSTINSTALL");
    assert!(
        body.contains("--no-top-level"),
        "POSTINSTALL must install the fallback only, got: {body}"
    );
    for forbidden in [
        "--dev",
        "Add-AppxPackage",
        "AllowDevelopmentWithoutDevLicense",
    ] {
        assert!(
            !body.contains(forbidden),
            "the default install must not require Developer Mode ({forbidden}), got: {body}"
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
    let overlay = bundle_conf();
    let extra = overlay["bundle"]["resources"]
        .as_object()
        .expect("overlay resources");
    let installed: Vec<&str> = resources
        .values()
        .chain(extra.values())
        .filter_map(Value::as_str)
        .collect();
    for target in [
        "what-is-this.exe",
        "what-is-this-mcp.exe",
        "wit-update-helper.exe",
        "wit-menu-open.exe",
        "WhatIsThis.Menu.dll",
        "msix/AppxManifest.xml",
    ] {
        assert!(
            installed.contains(&target),
            "the bundle must install {target}, got: {installed:?}"
        );
    }
}

/// The bundle staging script and overlay must know the windowed launcher;
/// otherwise the installed layout registers the
/// console CLI target and the fallback verb flashes a console again.
#[test]
fn desktop_resources_stage_the_windowed_launcher() {
    let script = fs::read_to_string(repo_root().join("apps/desktop/scripts/prepare-resources.mjs"))
        .expect("prepare-resources.mjs exists");
    assert!(
        script.contains(r#"["wit-menu-open.exe", "wit-menu-open.exe"]"#),
        "prepare-resources.mjs must stage wit-menu-open.exe next to the DLL"
    );
    let overlay = bundle_conf();
    assert_eq!(
        overlay["bundle"]["resources"]["resources/wit-menu-open.exe"],
        "wit-menu-open.exe"
    );
}

/// The detached Windows locked-file retry helper (`wit-update-helper`) must
/// ship next to the GUI/CLI/MCP binaries: the updater spawns it from the
/// install dir to finish an apply after long-lived processes exit.
#[test]
fn desktop_resources_stage_the_update_helper() {
    let script = fs::read_to_string(repo_root().join("apps/desktop/scripts/prepare-resources.mjs"))
        .expect("prepare-resources.mjs exists");
    assert!(
        script.contains(r#"["wit-update-helper.exe", "wit-update-helper.exe"]"#),
        "prepare-resources.mjs must stage wit-update-helper.exe"
    );
    let conf = bundle_conf();
    let resources = conf["bundle"]["resources"]
        .as_object()
        .expect("resources object");
    assert_eq!(
        resources
            .get("resources/wit-update-helper.exe")
            .and_then(Value::as_str),
        Some("wit-update-helper.exe"),
        "the NSIS overlay must bundle the update helper next to the GUI"
    );
    let readme = fs::read_to_string(repo_root().join("apps/desktop/src-tauri/resources/README.md"))
        .expect("resources README exists");
    assert!(
        readme.contains("wit-update-helper.exe"),
        "the resources README must list the update helper"
    );
}

/// One product version across the workspace crate, the desktop package and
/// the Tauri bundle; the MSIX identity version (`PACKAGE_VERSION`) is a
/// separate, deliberately stable package version.
#[test]
fn desktop_and_workspace_versions_agree() {
    let cargo: toml::Value = toml::from_str(
        &fs::read_to_string(repo_root().join("Cargo.toml")).expect("workspace Cargo.toml exists"),
    )
    .expect("workspace Cargo.toml parses");
    let workspace_version = cargo["workspace"]["package"]["version"]
        .as_str()
        .expect("workspace version");
    let package: Value = serde_json::from_str(
        &fs::read_to_string(repo_root().join("apps/desktop/package.json"))
            .expect("package.json exists"),
    )
    .expect("package.json parses");
    let conf = tauri_conf();
    assert_eq!(
        package["version"].as_str().expect("package.json version"),
        workspace_version,
        "apps/desktop/package.json and the workspace Cargo.toml drifted"
    );
    assert_eq!(
        conf["version"].as_str().expect("tauri version"),
        workspace_version,
        "tauri.conf.json and the workspace Cargo.toml drifted"
    );
}

/// The windowed launcher is a real bin target in `wit-menu` and is built
/// GUI-subsystem, so the fallback verb cannot flash a console.
#[test]
fn wit_menu_declares_the_windowed_launcher_target() {
    let manifest = fs::read_to_string(repo_root().join("crates/wit-menu/Cargo.toml"))
        .expect("wit-menu Cargo.toml exists");
    assert!(
        manifest.contains("name = \"wit-menu-open\""),
        "the launcher bin target is declared"
    );
    let source = fs::read_to_string(repo_root().join("crates/wit-menu/src/bin/wit_menu_open.rs"))
        .expect("launcher source exists");
    assert!(
        source.contains(r#"windows_subsystem = "windows""#),
        "the launcher must not create a console window"
    );
    assert!(
        source.contains("menu_launch::run"),
        "the launcher must reuse the shared coalescing engine"
    );
}

/// The verifier must know about the GUI-subsystem launcher and the
/// `Directory\Background` root even before the bundle config ships them:
/// it accepts either verb target (launcher preferred, legacy CLI otherwise).
#[test]
fn verify_script_checks_the_launcher_and_background_root() {
    let script = fs::read_to_string(repo_root().join("packaging/windows/nsis/verify-install.ps1"))
        .expect("verify-install.ps1 exists");
    for fragment in [
        "wit-menu-open.exe",
        "wit-update-helper.exe",
        "Directory\\Background",
        "open --provider wit-menu",
        "registered but broken",
    ] {
        assert!(
            script.contains(fragment),
            "verify-install.ps1 must check {fragment}"
        );
    }
}

#[test]
fn app_and_package_icons_are_not_placeholder_squares() {
    // The first icon set was a solid blue square (~70-120 bytes). Keep a
    // product icon: a real 32x32 PNG with a graphic compresses above this.
    let root = repo_root();
    for rel in [
        "apps/desktop/src-tauri/icons/32x32.png",
        "apps/desktop/src-tauri/icons/128x128.png",
        "apps/desktop/src-tauri/icons/128x128@2x.png",
        "apps/desktop/src-tauri/icons/icon.ico",
        "packaging/windows/msix/Assets/Square44x44Logo.png",
        "packaging/windows/msix/Assets/Square150x150Logo.png",
        "packaging/windows/msix/Assets/StoreLogo.png",
    ] {
        let len = fs::metadata(root.join(rel))
            .unwrap_or_else(|e| panic!("{rel} exists: {e}"))
            .len();
        assert!(len > 500, "{rel} looks like a placeholder ({len} bytes)");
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
