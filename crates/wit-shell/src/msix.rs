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

use std::io::{Read, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use wit_core::{Result, WitError};

use crate::registry::MENU_DLL_FILE;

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

/// Upper bound for a read-only `Get-AppxPackage` probe. It runs on the
/// `menu status`/`doctor` path, so a wedged PowerShell must not hang the
/// command.
pub const PACKAGE_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Upper bound for a mutating package command (`Add-AppxPackage` /
/// `Remove-AppxPackage`), which can legitimately take longer.
pub const PACKAGE_MUTATION_TIMEOUT: Duration = Duration::from_secs(120);

/// Result of probing the sparse-MSIX package: present, definitively absent,
/// or the probe itself failed (unknown).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackageProbe {
    /// The package is registered; its facts are attached.
    Present(PackageInfo),
    /// PowerShell answered and no package matched.
    Absent,
    /// PowerShell could not be started, failed, or timed out: the state is
    /// unknown, not absent.
    Unknown(String),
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

/// Result of resolving the top-level menu payload behind a registered sparse
/// package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalLocationCheck {
    /// The menu DLL was found and its architecture/version/bytes agree with
    /// the registration.
    pub valid: bool,
    /// Actionable reason when [`Self::valid`] is `false`.
    pub detail: Option<String>,
    /// The DLL that was validated (the registered `MenuDllPath` or
    /// `InstallLocation\WhatIsThis.Menu.dll`).
    pub resolved_dll: Option<PathBuf>,
}

impl ExternalLocationCheck {
    fn valid(dll: PathBuf) -> Self {
        Self {
            valid: true,
            detail: None,
            resolved_dll: Some(dll),
        }
    }

    fn broken(detail: impl Into<String>) -> Self {
        Self {
            valid: false,
            detail: Some(detail.into()),
            resolved_dll: None,
        }
    }
}

/// Registry key reporting the OS-native processor architecture.
const OS_ENV_SUBKEY: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment";
/// Value name inside [`OS_ENV_SUBKEY`].
const OS_ARCH_VALUE: &str = "PROCESSOR_ARCHITECTURE";

/// Map an OS architecture label to its PE machine type.
#[must_use]
fn machine_for_arch_label(label: &str) -> Option<u16> {
    match label.trim().to_ascii_uppercase().as_str() {
        "AMD64" => Some(0x8664),
        "ARM64" => Some(0xAA64),
        "X86" => Some(0x014C),
        _ => None,
    }
}

/// Native OS architecture from the machine-wide environment, independent of
/// any WOW64/emulation of the current process.
#[cfg(windows)]
fn native_os_machine() -> Option<u16> {
    winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey(OS_ENV_SUBKEY)
        .ok()?
        .get_value::<String, _>(OS_ARCH_VALUE)
        .ok()
        .as_deref()
        .and_then(machine_for_arch_label)
}

#[cfg(not(windows))]
fn native_os_machine() -> Option<u16> {
    None
}

/// Machine type expected of the menu DLL: the **OS-native** architecture,
/// not the CLI process architecture. The COM surrogate (`dllhost.exe`) is
/// native, so an x64 CLI running under emulation on arm64 Windows must not
/// validate an x64 DLL as loadable by the arm64 surrogate — the top-level
/// menu would be dead. The process architecture is only a fallback when the
/// machine-wide value cannot be read.
#[must_use]
pub fn expected_pe_machine() -> u16 {
    if let Some(machine) = native_os_machine() {
        return machine;
    }
    if cfg!(target_arch = "aarch64") {
        0xAA64
    } else if cfg!(target_arch = "x86") {
        0x014C
    } else {
        0x8664
    }
}

/// Human label for a PE machine type (diagnostics only).
#[must_use]
pub fn machine_label(machine: u16) -> &'static str {
    match machine {
        0x8664 => "x64",
        0xAA64 => "arm64",
        0x014C => "x86",
        0x0200 => "ia64",
        _ => "unknown",
    }
}

/// Read the `IMAGE_FILE_HEADER.Machine` value of a PE file (pure Rust: no
/// loader, no unsafe, no dependency on the Windows API).
#[must_use]
pub fn pe_machine(path: &Path) -> Option<u16> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut dos = [0u8; 0x40];
    file.read_exact(&mut dos).ok()?;
    if &dos[0..2] != b"MZ" {
        return None;
    }
    let offset = u32::from_le_bytes(dos[0x3C..0x40].try_into().ok()?);
    let mut header = [0u8; 6];
    file.seek(SeekFrom::Start(u64::from(offset))).ok()?;
    file.read_exact(&mut header).ok()?;
    if &header[0..4] != b"PE\0\0" {
        return None;
    }
    Some(u16::from_le_bytes([header[4], header[5]]))
}

/// True when both files exist with identical bytes.
fn same_file_bytes(a: &Path, b: &Path) -> bool {
    match (std::fs::read(a), std::fs::read(b)) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

/// Validate the payload behind a registered top-level package.
///
/// Two locations are considered, in order:
///
/// 1. `<InstallLocation>\WhatIsThis.Menu.dll` — the documented layout when
///    the package root is the external location;
/// 2. the `HKCU\Software\LV24\WhatIsThis\MenuDllPath` value written by
///    `menu install` — for sparse `-Register`/MSIX registrations
///    `InstallLocation` is the *manifest* directory (e.g. `…\msix`) while
///    the COM `Path` resolves against the external location.
///
/// Reports "registered but broken" when neither resolves, the PE machine is
/// wrong, the package version differs from `expected_version`, or the two
/// copies disagree (a partially refreshed install).
#[must_use]
pub fn check_external_location(
    package: &PackageInfo,
    registered_dll: Option<&Path>,
    expected_version: &str,
) -> ExternalLocationCheck {
    let install_dll = package
        .install_location
        .as_deref()
        .map(str::trim)
        .filter(|raw| !raw.is_empty())
        .map(|dir| Path::new(dir).join(MENU_DLL_FILE));
    let registered_existing = registered_dll.filter(|path| path.is_file());

    let resolved = install_dll
        .as_deref()
        .filter(|path| path.is_file())
        .or(registered_existing);
    let Some(dll) = resolved else {
        let mut looked = Vec::new();
        if let Some(path) = &install_dll {
            looked.push(path.display().to_string());
        }
        looked.push(format!(
            "MenuDllPath={}",
            registered_dll
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "(not set)".to_string())
        ));
        return ExternalLocationCheck::broken(format!(
            "{MENU_DLL_FILE} not found at the registered location(s): {}; \
             reinstall from the binary directory (`menu install --dev`)",
            looked.join(", ")
        ));
    };

    // A partially refreshed install leaves two different DLLs behind.
    if let (Some(install), Some(registered)) = (install_dll.as_deref(), registered_existing)
        && install.is_file()
        && !same_file_bytes(install, registered)
    {
        return ExternalLocationCheck::broken(format!(
            "{} and MenuDllPath differ; run `menu install` to refresh the payload",
            install.display()
        ));
    }

    let expected = expected_pe_machine();
    match pe_machine(dll) {
        Some(machine) if machine == expected => {}
        Some(machine) => {
            return ExternalLocationCheck::broken(format!(
                "{} is {} (PE 0x{machine:04X}), expected {} (0x{expected:04X}); \
                 install the build for this OS",
                dll.display(),
                machine_label(machine),
                machine_label(expected)
            ));
        }
        None => {
            return ExternalLocationCheck::broken(format!(
                "{} is not a valid PE image; rebuild `wit-menu`",
                dll.display()
            ));
        }
    }

    if let Some(version) = package.version.as_deref()
        && version != expected_version
    {
        return ExternalLocationCheck::broken(format!(
            "package version {version} does not match the expected {expected_version}; \
             re-register the current build"
        ));
    }

    ExternalLocationCheck::valid(dll.to_path_buf())
}

/// Best-effort request for UTF-8 console output. Wrapped in `try/catch`:
/// older/constrained PowerShell hosts must keep running and fall back to the
/// tolerant decoder below.
#[cfg(windows)]
const POWERSHELL_UTF8_PREAMBLE: &str = "try{[Console]::OutputEncoding=[Text.UTF8Encoding]::new();\
$OutputEncoding=[Text.UTF8Encoding]::new()}catch{};";

/// Decode captured PowerShell bytes without ever failing on the encoding.
///
/// Windows PowerShell can emit UTF-8, UTF-16LE (BOM or an ASCII-heavy
/// no-BOM payload) or the active ANSI codepage depending on host/redirection
/// settings. Status and install must not fail because stderr is CP1251.
#[must_use]
fn decode_powershell_output(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return decode_utf16le(rest);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return decode_utf16be(rest);
    }
    if looks_like_utf16le(bytes) {
        return decode_utf16le(bytes);
    }
    String::from_utf8_lossy(bytes).into_owned()
}

/// Even-length text with a zero high byte in most code units is ASCII-ish
/// UTF-16LE without a BOM (PowerShell JSON leaves many such units).
#[must_use]
fn looks_like_utf16le(bytes: &[u8]) -> bool {
    if bytes.len() < 4 || !bytes.len().is_multiple_of(2) {
        return false;
    }
    let units = bytes.len() / 2;
    let zero_high = bytes.chunks_exact(2).filter(|pair| pair[1] == 0).count();
    zero_high * 2 >= units
}

#[must_use]
fn decode_utf16le(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    String::from_utf16_lossy(&units)
}

#[must_use]
fn decode_utf16be(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
        .collect();
    String::from_utf16_lossy(&units)
}

/// Read a pipe into raw bytes (decoding happens separately, so a non-UTF-8
/// byte stream is never a hard error).
#[cfg(windows)]
fn read_pipe_bytes(pipe: &mut impl Read, what: &str) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    pipe.read_to_end(&mut bytes)
        .map_err(|err| WitError::Provider(format!("cannot read {what}: {err}")))?;
    Ok(bytes)
}

/// Run a fixed PowerShell script with a hard wall-clock bound.
///
/// The child is spawned (not `.output()`, which can block forever), polled
/// with `try_wait`, and killed on timeout. Output is read only after the
/// process exits; the scripts emit at most one small JSON line (query) or
/// short status text (mutations). Encoding is requested as UTF-8 and decoded
/// tolerantly on the way back.
#[cfg(windows)]
fn run_powershell_bounded(script: &str, timeout: Duration) -> Result<String> {
    let command = format!("{POWERSHELL_UTF8_PREAMBLE}{script}");
    let mut child = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            command.as_str(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| WitError::Provider(format!("cannot start powershell.exe: {err}")))?;
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if started.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(WitError::Provider(format!(
                        "package command timed out after {}s; the package state is unknown",
                        timeout.as_secs()
                    )));
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(WitError::Provider(format!(
                    "cannot poll powershell.exe: {err}"
                )));
            }
        }
    };
    let stdout = match child.stdout.take() {
        Some(mut pipe) => read_pipe_bytes(&mut pipe, "package command output")?,
        None => Vec::new(),
    };
    let stderr = match child.stderr.take() {
        Some(mut pipe) => read_pipe_bytes(&mut pipe, "package command error")?,
        None => Vec::new(),
    };
    if !status.success() {
        return Err(WitError::Provider(format!(
            "package command failed: {}",
            decode_powershell_output(&stderr).trim()
        )));
    }
    Ok(decode_powershell_output(&stdout))
}

/// Mutating package commands keep a generous bound; probes use
/// [`PACKAGE_PROBE_TIMEOUT`].
#[cfg(windows)]
fn run_powershell(script: &str) -> Result<String> {
    run_powershell_bounded(script, PACKAGE_MUTATION_TIMEOUT)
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

/// Best-effort package query: `None` when absent or unreadable (legacy
/// callers; status uses [`probe_package`] to keep absence and probe failure
/// apart).
#[must_use]
pub fn query_package(package_name: &str) -> Option<PackageInfo> {
    query_package_result(package_name).ok().flatten()
}

/// Probe the package with a bounded PowerShell call and the tri-state
/// result the status path needs. Non-Windows is a definitive [`Absent`]:
/// the integration does not exist there, it is not a probe failure.
///
/// [`Absent`]: PackageProbe::Absent
#[must_use]
pub fn probe_package(package_name: &str) -> PackageProbe {
    #[cfg(windows)]
    {
        match run_powershell_bounded(&query_script(package_name), PACKAGE_PROBE_TIMEOUT) {
            Ok(stdout) => match parse_package_json(&stdout) {
                Some(info) => PackageProbe::Present(info),
                None => PackageProbe::Absent,
            },
            Err(err) => PackageProbe::Unknown(err.to_string()),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = package_name;
        PackageProbe::Absent
    }
}

/// Fallible package query: `Ok(None)` when absent, `Err` when the probe is
/// unknown. Removal and uninstall verification use this so a broken query
/// never masquerades as "not installed".
#[cfg(windows)]
pub fn query_package_result(package_name: &str) -> Result<Option<PackageInfo>> {
    match probe_package(package_name) {
        PackageProbe::Present(info) => Ok(Some(info)),
        PackageProbe::Absent => Ok(None),
        PackageProbe::Unknown(err) => {
            Err(WitError::Provider(format!("package probe failed: {err}")))
        }
    }
}

#[cfg(not(windows))]
pub fn query_package_result(_package_name: &str) -> Result<Option<PackageInfo>> {
    Err(WitError::Config(
        "sparse-MSIX queries are only supported on Windows".to_string(),
    ))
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

    fn utf16le_bytes(text: &str, bom: bool) -> Vec<u8> {
        let mut bytes = Vec::new();
        if bom {
            bytes.extend_from_slice(&[0xFF, 0xFE]);
        }
        for unit in text.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn captured_powershell_output_decodes_utf16_and_ansi() {
        // UTF-8 with BOM.
        assert_eq!(
            decode_powershell_output(b"\xEF\xBB\xBFplain utf-8"),
            "plain utf-8"
        );
        // UTF-16LE with BOM, including non-ASCII text.
        assert_eq!(
            decode_powershell_output(&utf16le_bytes("Ошибка пакета", true)),
            "Ошибка пакета"
        );
        // ASCII-heavy UTF-16LE without a BOM (PowerShell redirected JSON).
        assert_eq!(
            decode_powershell_output(&utf16le_bytes(r#"{"Name":"LV24.WhatIsThis"}"#, false)),
            r#"{"Name":"LV24.WhatIsThis"}"#
        );
        // ANSI/CP1251 stderr must not fail or panic; diagnostics stay ASCII.
        let ansi = b"error: \xcf\xf0\xee\xe1\xeb\xe5\xec\xe0";
        let decoded = decode_powershell_output(ansi);
        assert!(decoded.starts_with("error:"), "{decoded}");
        assert!(decoded.contains('\u{FFFD}'), "{decoded}");
        // Plain UTF-8 stays unchanged.
        assert_eq!(decode_powershell_output(b"plain"), "plain");
    }

    #[test]
    fn architecture_labels_map_to_pe_machines() {
        assert_eq!(machine_for_arch_label("AMD64"), Some(0x8664));
        assert_eq!(machine_for_arch_label("arm64"), Some(0xAA64));
        assert_eq!(machine_for_arch_label("x86"), Some(0x014C));
        assert_eq!(machine_for_arch_label("ARM"), None);
        assert!(matches!(expected_pe_machine(), 0x8664 | 0xAA64 | 0x014C));
    }

    #[cfg(windows)]
    #[test]
    fn powershell_probe_is_time_bounded() {
        let err = run_powershell_bounded(
            "Start-Sleep -Seconds 30",
            std::time::Duration::from_millis(200),
        )
        .expect_err("a sleeping probe must time out");
        assert!(err.to_string().contains("timed out"), "{err}");
    }

    /// Minimal valid PE header with the given machine type.
    fn fake_pe(machine: u16) -> Vec<u8> {
        let mut bytes = vec![0u8; 0x80];
        bytes[0..2].copy_from_slice(b"MZ");
        bytes[0x3C..0x40].copy_from_slice(&0x40u32.to_le_bytes());
        bytes[0x40..0x44].copy_from_slice(b"PE\0\0");
        bytes[0x44..0x46].copy_from_slice(&machine.to_le_bytes());
        bytes
    }

    fn package(install_location: &Path, version: &str) -> PackageInfo {
        PackageInfo {
            name: "LV24.WhatIsThis".to_string(),
            version: Some(version.to_string()),
            install_location: Some(install_location.to_string_lossy().into_owned()),
            development_mode: true,
        }
    }

    #[test]
    fn pe_machine_reads_the_coff_header() {
        let dir = tempfile::tempdir().expect("temp dir");
        let dll = dir.path().join("WhatIsThis.Menu.dll");
        std::fs::write(&dll, fake_pe(expected_pe_machine())).expect("seed PE");
        assert_eq!(pe_machine(&dll), Some(expected_pe_machine()));
        std::fs::write(&dll, b"not a PE").expect("seed junk");
        assert_eq!(pe_machine(&dll), None);
        assert_eq!(pe_machine(&dir.path().join("absent.dll")), None);
    }

    #[test]
    fn external_location_valid_when_install_location_has_the_dll() {
        let dir = tempfile::tempdir().expect("temp install dir");
        let dll = dir.path().join(MENU_DLL_FILE);
        std::fs::write(&dll, fake_pe(expected_pe_machine())).expect("seed dll");
        let check = check_external_location(&package(dir.path(), "1.0.0.0"), None, "1.0.0.0");
        assert!(check.valid, "{:?}", check.detail);
        assert_eq!(check.resolved_dll, Some(dll));
    }

    #[test]
    fn external_location_accepts_the_registered_dll_for_sparse_layouts() {
        // `-Register -ExternalLocation` commonly reports the manifest dir as
        // InstallLocation; the payload lives where MenuDllPath points.
        let package_dir = tempfile::tempdir().expect("temp package dir");
        let payload_dir = tempfile::tempdir().expect("temp payload dir");
        let dll = payload_dir.path().join(MENU_DLL_FILE);
        std::fs::write(&dll, fake_pe(expected_pe_machine())).expect("seed dll");
        let check = check_external_location(
            &package(package_dir.path(), "1.0.0.0"),
            Some(&dll),
            "1.0.0.0",
        );
        assert!(check.valid, "{:?}", check.detail);
        assert_eq!(check.resolved_dll, Some(dll));
    }

    #[test]
    fn external_location_reports_registered_but_broken() {
        let dir = tempfile::tempdir().expect("temp install dir");
        // No DLL anywhere: the audit's live case, with a configured but
        // missing MenuDllPath named in the reason.
        let missing_registered = dir.path().join("elsewhere").join(MENU_DLL_FILE);
        let check = check_external_location(
            &package(dir.path(), "1.0.0.0"),
            Some(&missing_registered),
            "1.0.0.0",
        );
        assert!(!check.valid);
        let detail = check.detail.expect("broken state carries a reason");
        assert!(detail.contains(MENU_DLL_FILE), "{detail}");
        assert!(
            detail.contains(&missing_registered.display().to_string()),
            "{detail}"
        );
        assert!(detail.contains("menu install"), "{detail}");

        // Wrong architecture: an arm64 DLL next to an x64 CLI.
        let wrong_machine = if expected_pe_machine() == 0x8664 {
            0xAA64
        } else {
            0x8664
        };
        std::fs::write(dir.path().join(MENU_DLL_FILE), fake_pe(wrong_machine))
            .expect("seed wrong-arch dll");
        let check = check_external_location(&package(dir.path(), "1.0.0.0"), None, "1.0.0.0");
        assert!(!check.valid);
        assert!(
            check
                .detail
                .as_deref()
                .is_some_and(|d| d.contains("expected")),
            "{:?}",
            check.detail
        );

        // Version drift: package is older/newer than this build expects.
        std::fs::write(
            dir.path().join(MENU_DLL_FILE),
            fake_pe(expected_pe_machine()),
        )
        .expect("seed right-arch dll");
        let check = check_external_location(&package(dir.path(), "0.9.0.0"), None, "1.0.0.0");
        assert!(!check.valid);
        assert!(
            check
                .detail
                .as_deref()
                .is_some_and(|d| d.contains("0.9.0.0") && d.contains("1.0.0.0")),
            "{:?}",
            check.detail
        );
    }

    #[test]
    fn external_location_detects_a_partially_refreshed_payload() {
        let install = tempfile::tempdir().expect("temp install dir");
        let registered = tempfile::tempdir().expect("temp registered dir");
        std::fs::write(
            install.path().join(MENU_DLL_FILE),
            fake_pe(expected_pe_machine()),
        )
        .expect("seed install dll");
        let registered_dll = registered.path().join(MENU_DLL_FILE);
        let mut other = fake_pe(expected_pe_machine());
        other.push(0);
        std::fs::write(&registered_dll, other).expect("seed registered dll");
        let check = check_external_location(
            &package(install.path(), "1.0.0.0"),
            Some(&registered_dll),
            "1.0.0.0",
        );
        assert!(!check.valid);
        assert!(
            check
                .detail
                .as_deref()
                .is_some_and(|d| d.contains("differ")),
            "{:?}",
            check.detail
        );
    }
}
