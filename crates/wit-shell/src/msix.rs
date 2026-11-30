#![forbid(unsafe_code)]

//! Sparse-MSIX registration via PowerShell (`Add-AppxPackage` /
//! `Get-AppxPackage` / `Remove-AppxPackage`).
//!
//! The dev path registers the loose manifest (`-Register`, unsigned) and
//! needs Developer Mode exactly once; the signed path is reserved for a
//! future release build. PowerShell scripts are fixed strings — only
//! validated, single-quote-escaped paths are interpolated. The output
//! parsers ([`parse_package_json`]) are pure and unit-tested; execution is
//! Windows-only.

use std::path::Path;
use std::process::Command;

use wit_core::{Result, WitError};

/// Subkey reporting Developer Mode (under `HKEY_LOCAL_MACHINE`).
pub const DEVELOPER_MODE_SUBKEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\AppModelUnlock";

/// Value that is `1` when Developer Mode is on.
pub const DEVELOPER_MODE_VALUE: &str = "AllowDevelopmentWithoutDevLicense";

/// Error when Developer Mode is off: actionable, exit 3 ([`WitError::Config`]).
#[must_use]
pub fn dev_mode_error() -> WitError {
    WitError::Config(
        "Developer Mode is required for the top-level menu; enable it once in Settings → For developers "
            .to_string()
            + "(admin: reg add \"HKLM\\SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\AppModelUnlock\" "
            + "/t REG_DWORD /f /v AllowDevelopmentWithoutDevLicense /d 1), "
            + "then re-run `what-is-this menu install --dev`",
    )
}

/// Installed sparse-MSIX package facts (a subset of `Get-AppxPackage`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageInfo {
    /// Package name (`LV24.WhatIsThis`).
    pub name: String,
    /// Installed version (`PackageFullName` version part).
    pub version: Option<String>,
    /// External-location root.
    pub install_location: Option<String>,
    /// Whether the loose `-Register` (development) layout is in effect.
    pub development_mode: bool,
}

/// Escape a path for a PowerShell single-quoted string (`'` → `''`).
///
/// Windows paths cannot contain newlines; a defensive check rejects control
/// characters so only validated paths reach the fixed scripts.
pub fn ps_quote(path: &Path) -> Result<String> {
    let raw = path.to_string_lossy();
    if raw.chars().any(char::is_control) {
        return Err(WitError::Config(format!(
            "refusing to pass a control character to PowerShell: {}",
            path.display()
        )));
    }
    Ok(format!("'{}'", raw.replace('\'', "''")))
}

/// Fixed registration script for the loose dev layout.
#[must_use]
pub fn register_script(manifest_quoted: &str, external_dir_quoted: &str) -> String {
    format!("Add-AppxPackage -Register {manifest_quoted} -ExternalLocation {external_dir_quoted}")
}

/// Fixed query script: one JSON object per installed package (empty when absent).
#[must_use]
pub fn query_script(package_name: &str) -> String {
    format!(
        "Get-AppxPackage -Name '{package_name}' | ForEach-Object {{ \
         [pscustomobject]@{{ Name=$_.Name; Version=$_.Version.ToString(); \
         InstallLocation=$_.InstallLocation; \
         IsDevelopmentMode=[bool]$_.IsDevelopmentMode; \
         PackageFullName=$_.PackageFullName }} }} | ConvertTo-Json -Compress"
    )
}

/// Fixed removal script: no-op when the package is absent.
#[must_use]
pub fn remove_script(package_name: &str) -> String {
    format!("Get-AppxPackage -Name '{package_name}' | Remove-AppxPackage")
}

/// Parse `ConvertTo-Json -Compress` output: empty (absent), one object, or a
/// single-element array. Tolerates missing fields.
#[must_use]
pub fn parse_package_json(text: &str) -> Option<PackageInfo> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(trimmed).ok()?;
    let obj = match &value {
        serde_json::Value::Array(items) => items.first()?,
        serde_json::Value::Object(_) => &value,
        _ => return None,
    };
    let name = obj.get("Name")?.as_str()?.to_string();
    Some(PackageInfo {
        name,
        version: obj
            .get("Version")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        install_location: obj
            .get("InstallLocation")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        development_mode: obj
            .get("IsDevelopmentMode")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
    })
}

#[cfg(windows)]
fn run_powershell(script: &str) -> Result<String> {
    let output = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            script,
        ])
        .output()
        .map_err(|err| WitError::Provider(format!("cannot start powershell.exe: {err}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(WitError::Provider(format!(
            "package command failed: {}",
            stderr.trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// True when Developer Mode is on (non-Windows: always false).
#[cfg(windows)]
#[must_use]
pub fn developer_mode() -> bool {
    winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey(DEVELOPER_MODE_SUBKEY)
        .and_then(|key| key.get_value::<u32, _>(DEVELOPER_MODE_VALUE))
        .is_ok_and(|value| value == 1)
}

/// Fail with [`dev_mode_error`] unless Developer Mode is on.
#[cfg(windows)]
pub fn require_dev_mode() -> Result<()> {
    if developer_mode() {
        Ok(())
    } else {
        Err(dev_mode_error())
    }
}

/// Register the loose manifest against the external location (dev path).
#[cfg(windows)]
pub fn register_dev(manifest: &Path, external_dir: &Path) -> Result<()> {
    let script = register_script(&ps_quote(manifest)?, &ps_quote(external_dir)?);
    run_powershell(&script).map(|_| ())
}

/// Best-effort package query: `None` when absent or unreadable (status path
/// must never fail).
#[must_use]
pub fn query_package(package_name: &str) -> Option<PackageInfo> {
    query_package_result(package_name).ok().flatten()
}

/// Fallible package query: `Ok(None)` when absent, `Err` when PowerShell
/// itself fails. Removal and uninstall verification use this so a broken
/// query never masquerades as "not installed".
pub fn query_package_result(package_name: &str) -> Result<Option<PackageInfo>> {
    #[cfg(windows)]
    {
        let stdout = run_powershell(&query_script(package_name))?;
        Ok(parse_package_json(&stdout))
    }
    #[cfg(not(windows))]
    {
        let _ = package_name;
        Err(WitError::Config(
            "sparse-MSIX queries are only supported on Windows".to_string(),
        ))
    }
}

/// Remove the package. Returns whether one was registered.
///
/// # Errors
///
/// [`WitError::Provider`] when removal runs but the package is still
/// registered afterwards — uninstall verification turns that into a hard
/// failure instead of a silent leftover.
#[cfg(windows)]
pub fn remove_package(package_name: &str) -> Result<bool> {
    if query_package_result(package_name)?.is_none() {
        return Ok(false);
    }
    run_powershell(&remove_script(package_name))?;
    if query_package_result(package_name)?.is_some() {
        return Err(WitError::Provider(format!(
            "package {package_name} is still registered after removal; \
             re-run `what-is-this menu uninstall` or remove it manually \
             with `Get-AppxPackage -Name {package_name} | Remove-AppxPackage`"
        )));
    }
    Ok(true)
}

#[cfg(not(windows))]
#[must_use]
pub fn developer_mode() -> bool {
    false
}

#[cfg(not(windows))]
pub fn require_dev_mode() -> Result<()> {
    Err(dev_mode_error())
}

#[cfg(not(windows))]
pub fn register_dev(_manifest: &Path, _external_dir: &Path) -> Result<()> {
    Err(WitError::Config(
        "sparse-MSIX registration is only supported on Windows".to_string(),
    ))
}

#[cfg(not(windows))]
#[must_use]
pub fn query_package(_package_name: &str) -> Option<PackageInfo> {
    None
}

#[cfg(not(windows))]
pub fn query_package_result(_package_name: &str) -> Result<Option<PackageInfo>> {
    Err(WitError::Config(
        "sparse-MSIX queries are only supported on Windows".to_string(),
    ))
}

#[cfg(not(windows))]
pub fn remove_package(_package_name: &str) -> Result<bool> {
    Err(WitError::Config(
        "sparse-MSIX removal is only supported on Windows".to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoted_paths_escape_single_quotes() {
        assert_eq!(
            ps_quote(Path::new(r"C:\plain\dir")).unwrap(),
            r"'C:\plain\dir'"
        );
        assert_eq!(
            ps_quote(Path::new(r"C:\o'brien\dir")).unwrap(),
            r"'C:\o''brien\dir'"
        );
        assert!(
            ps_quote(Path::new("C:\\bad\npath")).is_err(),
            "control characters must be rejected"
        );
    }

    #[test]
    fn register_script_interpolates_only_quoted_paths() {
        let script = register_script("'m'", "'d'");
        assert!(script.starts_with("Add-AppxPackage -Register "));
        assert!(script.contains("-ExternalLocation "));
    }

    #[test]
    fn empty_query_output_means_absent() {
        assert_eq!(parse_package_json(""), None);
        assert_eq!(parse_package_json("   \r\n  "), None);
        assert_eq!(parse_package_json("null"), None);
        assert_eq!(parse_package_json("[]"), None);
    }

    #[test]
    fn query_object_parses_version_and_flags() {
        let info = parse_package_json(
            r#"{"Name":"LV24.WhatIsThis","Version":"1.0.0.0","InstallLocation":"C:\\app","IsDevelopmentMode":true,"PackageFullName":"LV24.WhatIsThis_1.0.0.0_neutral__abc"}"#,
        )
        .expect("valid query output parses");
        assert_eq!(info.name, "LV24.WhatIsThis");
        assert_eq!(info.version.as_deref(), Some("1.0.0.0"));
        assert_eq!(info.install_location.as_deref(), Some("C:\\app"));
        assert!(info.development_mode);
    }

    #[test]
    fn query_array_takes_the_first_package() {
        let info = parse_package_json(r#"[{"Name":"LV24.WhatIsThis","Version":"1.0.0.0"}]"#)
            .expect("single-element array parses");
        assert_eq!(info.version.as_deref(), Some("1.0.0.0"));
        assert!(!info.development_mode, "missing flag defaults to false");
    }

    #[test]
    fn dev_mode_error_is_a_config_error_with_instructions() {
        let err = dev_mode_error();
        assert!(
            matches!(err, WitError::Config(_)),
            "Dev Mode off is exit 3, got: {err}"
        );
        assert!(err.to_string().contains("Developer Mode"), "{err}");
    }
}
