//! Explicit installation of a fixed, locked npm preset. No arbitrary argv,
//! lifecycle scripts or automatic enabling. The runtime is trusted software.
use crate::{AppPaths, Result, WitError};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::process::Command;

fn err(s: &str) -> WitError {
    WitError::Config(format!("MCP installation: {s}"))
}
struct Package {
    id: &'static str,
    name: &'static str,
    version: &'static str,
    bin: &'static str,
    manifest: &'static str,
    lock: &'static str,
}
const PACKAGES: &[Package] = &[
    Package {
        id: "filesystem",
        name: "@modelcontextprotocol/server-filesystem",
        version: "2.4.1",
        bin: "mcp-server-filesystem",
        manifest: include_str!("../managed-mcp/filesystem/package.json"),
        lock: include_str!("../managed-mcp/filesystem/package-lock.json"),
    },
    Package {
        id: "lv24-diagram",
        name: "lv24-diagram",
        version: "0.2.1",
        bin: "lv24-diagram",
        manifest: include_str!("../managed-mcp/lv24-diagram/package.json"),
        lock: include_str!("../managed-mcp/lv24-diagram/package-lock.json"),
    },
    Package {
        id: "web-search",
        name: "@brave/brave-search-mcp-server",
        version: "2.2.0",
        bin: "brave-search-mcp-server",
        manifest: include_str!("../managed-mcp/web-search/package.json"),
        lock: include_str!("../managed-mcp/web-search/package-lock.json"),
    },
];
fn package(id: &str) -> Option<&'static Package> {
    PACKAGES.iter().find(|p| p.id == id)
}
fn prefix(paths: &AppPaths, p: &Package) -> PathBuf {
    paths
        .config_dir
        .join("integrations")
        .join(format!("{}-{}", p.id, p.version))
}
pub fn package_label(id: &str) -> Option<String> {
    package(id).map(|p| format!("{}@{}", p.name, p.version))
}
pub(super) fn managed_script(paths: &AppPaths, id: &str) -> Option<PathBuf> {
    let p = package(id)?;
    let root = prefix(paths, p);
    fn matches(path: &Path, expected: &str) -> bool {
        use std::io::Read;
        let Ok(file) = wit_contract::safe_file::open_regular(path, false) else {
            return false;
        };
        let mut bytes = Vec::new();
        file.take((expected.len() + 1) as u64)
            .read_to_end(&mut bytes)
            .is_ok()
            && bytes == expected.as_bytes()
    }
    if !matches(&root.join("package.json"), p.manifest)
        || !matches(&root.join("package-lock.json"), p.lock)
    {
        return None;
    }
    let dir = root.join("node_modules").join(p.name);
    let meta = wit_contract::safe_file::open_regular(&dir.join("package.json"), false).ok()?;
    use std::io::Read;
    let mut bytes = Vec::new();
    meta.take(65537).read_to_end(&mut bytes).ok()?;
    if bytes.len() > 65536 {
        return None;
    }
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    if value["name"] != p.name || value["version"] != p.version {
        return None;
    }
    let entry = value["bin"]
        .as_str()
        .or_else(|| value["bin"][p.bin].as_str())?;
    let path = Path::new(entry);
    if path.is_absolute()
        || path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return None;
    }
    let script = dir.join(path);
    script.is_file().then_some(script)
}
fn isolated_command(node: &Path) -> Command {
    let mut cmd = Command::new(node);
    cmd.env_clear()
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::null())
        .kill_on_drop(true);
    for key in [
        "PATH",
        "SystemRoot",
        "WINDIR",
        "TEMP",
        "TMP",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "HOME",
        "LANG",
    ] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    cmd
}
fn npm_cli(node: &Path) -> Option<PathBuf> {
    let dir = node.parent()?;
    [
        dir.join("node_modules/npm/bin/npm-cli.js"),
        dir.join("../lib/node_modules/npm/bin/npm-cli.js"),
    ]
    .into_iter()
    .find(|p| p.is_file())
}
/// Install only a compiled-in preset. The target is published only on success.
/// Failed staging is deleted. Existing installations are not overwritten.
pub async fn install(paths: &AppPaths, id: &str) -> Result<()> {
    let p = package(id).ok_or_else(|| err("no managed package for this server"))?;
    if managed_script(paths, id).is_some() {
        return Ok(());
    }
    let node = super::mcp_host::installed("node")
        .ok_or_else(|| err("install Node.js 24 or newer first"))?;
    let npm = npm_cli(&node).ok_or_else(|| err("npm CLI not found beside Node.js"))?;
    let root = paths.config_dir.join("integrations");
    std::fs::create_dir_all(&root)?;
    let destination = prefix(paths, p);
    if destination.symlink_metadata().is_ok() {
        return Err(err(
            "managed prefix exists but is invalid; inspect or remove it manually",
        ));
    }
    let staged = tempfile::Builder::new()
        .prefix(".install-")
        .tempdir_in(&root)?;
    let dir = staged.path();
    std::fs::write(dir.join("package.json"), p.manifest)?;
    std::fs::write(dir.join("package-lock.json"), p.lock)?;
    std::fs::write(dir.join("user.npmrc"), "")?;
    std::fs::write(dir.join("global.npmrc"), "")?;
    let version = tokio::time::timeout(
        Duration::from_secs(5),
        isolated_command(&node)
            .arg("--version")
            .stdout(Stdio::piped())
            .output(),
    )
    .await
    .map_err(|_| err("Node version check timed out"))?
    .map_err(|_| err("cannot launch Node"))?;
    let major = std::str::from_utf8(&version.stdout)
        .ok()
        .and_then(|v| v.trim().strip_prefix('v'))
        .and_then(|v| v.split('.').next())
        .and_then(|v| v.parse::<u32>().ok());
    if !version.status.success() || major.is_none_or(|v| v < 24) {
        return Err(err("Node.js 24 or newer required"));
    }
    let mut cmd = isolated_command(&node);
    cmd.arg(npm)
        .args([
            "ci",
            "--ignore-scripts",
            "--no-audit",
            "--no-fund",
            "--engine-strict",
            "--registry=https://registry.npmjs.org",
        ])
        .arg("--userconfig")
        .arg(dir.join("user.npmrc"))
        .arg("--globalconfig")
        .arg(dir.join("global.npmrc"))
        .arg("--cache")
        .arg(dir.join(".npm-cache"))
        .current_dir(dir);
    let status = tokio::time::timeout(Duration::from_secs(180), cmd.status())
        .await
        .map_err(|_| err("package installation timed out"))?
        .map_err(|_| err("cannot launch npm"))?;
    if !status.success() {
        return Err(err("npm ci failed; check Node version and registry access"));
    }
    // Check the expected bin before publishing the directory. No package code runs.
    let meta = std::fs::read(dir.join("node_modules").join(p.name).join("package.json"))?;
    let value: serde_json::Value = serde_json::from_slice(&meta)?;
    if value["name"] != p.name || value["version"] != p.version {
        return Err(err("installed package version mismatch"));
    }
    let entry = value["bin"]
        .as_str()
        .or_else(|| value["bin"][p.bin].as_str())
        .ok_or_else(|| err("package has no expected entry point"))?;
    let path = Path::new(entry);
    if path.is_absolute()
        || path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
        || !dir.join("node_modules").join(p.name).join(path).is_file()
    {
        return Err(err("invalid package entry point"));
    }
    // Keep the dependency tree and reproducibility files, not downloaded cache.
    std::fs::remove_dir_all(dir.join(".npm-cache"))?;
    if destination.symlink_metadata().is_ok() {
        return Err(err("another installation already published this prefix"));
    }
    std::fs::rename(dir, &destination).map_err(|_| err("could not publish managed prefix"))?;
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bundled_locks_are_fixed_registry_integrity_records() {
        for p in PACKAGES {
            let value: serde_json::Value = serde_json::from_str(p.lock).unwrap();
            let manifest: serde_json::Value = serde_json::from_str(p.manifest).unwrap();
            assert_eq!(manifest["dependencies"][p.name], p.version);
            assert_eq!(value["packages"][""]["dependencies"][p.name], p.version);
            for (name, item) in value["packages"].as_object().unwrap() {
                if name.is_empty() {
                    continue;
                }
                assert!(!item["link"].as_bool().unwrap_or(false));
                assert!(
                    item["resolved"]
                        .as_str()
                        .is_some_and(|s| s.starts_with("https://registry.npmjs.org/")),
                    "{name}"
                );
                assert!(
                    item["integrity"]
                        .as_str()
                        .is_some_and(|s| s.starts_with("sha512-") || s.starts_with("sha1-")),
                    "{name}"
                );
            }
        }
        assert!(package_label("arbitrary").is_none());
    }
    #[tokio::test]
    async fn refuses_unknown_and_preserves_broken_prefix() {
        let root = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_roots(root.path().join("cfg"), root.path().join("cache"));
        assert!(install(&paths, "untrusted").await.is_err());
        let dir = prefix(&paths, package("filesystem").unwrap());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("marker"), "keep").unwrap();
        assert!(install(&paths, "filesystem").await.is_err());
        assert_eq!(std::fs::read_to_string(dir.join("marker")).unwrap(), "keep");
    }
    #[tokio::test]
    #[ignore = "downloads locked npm packages using installed Node 24+"]
    async fn live_managed_diagram_and_brave_install() {
        let root = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_roots(root.path().join("cfg"), root.path().join("cache"));
        for id in ["lv24-diagram", "web-search"] {
            install(&paths, id).await.unwrap();
            let script = managed_script(&paths, id).unwrap();
            println!("MANAGED_PACKAGE=PASS {id}");
            if id == "lv24-diagram" {
                let mut registry = crate::mcp_host::Registry::default();
                let server = registry.servers.get_mut(id).unwrap();
                server.enabled = true;
                server.command = crate::mcp_host::installed("node")
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                server.args = vec![script.to_string_lossy().into_owned(), "mcp".into()];
                let tools = crate::mcp_host::list_tools(&registry, id).await.unwrap();
                assert!(!tools.is_empty());
                println!("MANAGED_DIAGRAM=PASS tools={}", tools.len());
            }
        }
    }
    #[tokio::test]
    #[ignore = "downloads locked npm packages using installed Node 24+"]
    async fn live_managed_filesystem_install() {
        let root = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_roots(root.path().join("cfg"), root.path().join("cache"));
        install(&paths, "filesystem").await.unwrap();
        let script = managed_script(&paths, "filesystem").unwrap();
        let folder = root.path().join("allowed");
        std::fs::create_dir(&folder).unwrap();
        let mut registry = crate::mcp_host::Registry::default();
        let server = registry.servers.get_mut("filesystem").unwrap();
        server.enabled = true;
        server.command = crate::mcp_host::installed("node")
            .unwrap()
            .to_string_lossy()
            .into_owned();
        server.args = vec![
            script.to_string_lossy().into_owned(),
            folder.to_string_lossy().into_owned(),
        ];
        let tools = crate::mcp_host::list_tools(&registry, "filesystem")
            .await
            .unwrap();
        assert!(tools.iter().any(|t| t.name == "read_text_file"));
        install(&paths, "filesystem").await.unwrap();
        println!("MANAGED_FS=PASS tools={}", tools.len());
    }
}
