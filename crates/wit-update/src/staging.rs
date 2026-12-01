//! Staging, checksum verification, archive unpacking, atomic apply and
//! rollback.
//!
//! Apply keeps the replaced file as `<name>.previous` next to it. On Windows a
//! running image cannot be overwritten but can be renamed, so the current file
//! is renamed aside first and the new file is moved into place immediately;
//! if any step fails the current build is restored and the update reports an
//! error (spec §12).

use std::env;
use std::fs;
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::error::{Result, UpdateError};
use crate::manifest::{is_safe_file_name, is_valid_sha256, normalize_sha256};

/// Environment override for the staging directory.
pub const ENV_UPDATE_DIR: &str = "WIT_UPDATE_DIR";
/// Maximum total unpacked size of one release archive.
pub const MAX_UNPACKED_BYTES: u64 = 512 << 20;
/// Maximum number of entries in one release archive.
pub const MAX_ARCHIVE_ENTRIES: usize = 256;

/// Platform staging directory (`.../updates`), honouring `WIT_UPDATE_DIR`.
pub fn default_update_dir() -> Result<PathBuf> {
    if let Some(dir) = env::var_os(ENV_UPDATE_DIR)
        && !dir.is_empty()
    {
        return Ok(PathBuf::from(dir));
    }
    let base = directories::BaseDirs::new().ok_or_else(|| {
        UpdateError::Config("cannot determine the platform cache dir".to_string())
    })?;
    Ok(platform_update_dir(base.cache_dir()))
}

/// Cache-root to staging-dir mapping, split out for tests.
fn platform_update_dir(cache_dir: &Path) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        cache_dir.join("LV24").join("WhatIsThis").join("updates")
    }
    #[cfg(target_os = "macos")]
    {
        cache_dir.join("by.lv24.what-is-this").join("updates")
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        cache_dir.join("what-is-this").join("updates")
    }
}

/// Staging directory for one release version.
pub fn version_dir(update_dir: &Path, version: &semver::Version) -> PathBuf {
    update_dir.join(version.to_string())
}

/// SHA-256 of a file as lowercase hex.
pub fn sha256_file(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Verify a file against a signed manifest digest.
pub fn verify_file(path: &Path, expected: &str) -> Result<()> {
    let expected = normalize_sha256(expected);
    if !is_valid_sha256(&expected) {
        return Err(UpdateError::Manifest(format!(
            "invalid sha256 {expected:?} in manifest"
        )));
    }
    let actual = sha256_file(path)?;
    if actual != expected {
        return Err(UpdateError::Checksum {
            path: path.display().to_string(),
            expected,
            actual,
        });
    }
    Ok(())
}

/// Files replaced by [`apply_payload`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyReport {
    /// Directory whose files were replaced.
    pub target_dir: PathBuf,
    /// Replaced file names.
    pub applied: Vec<String>,
    /// File names that have a fresh `.previous` copy.
    pub previous: Vec<String>,
}

/// Files restored by [`rollback`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RollbackReport {
    /// Directory whose files were restored.
    pub target_dir: PathBuf,
    /// Restored file names.
    pub restored: Vec<String>,
}

/// Replace every regular file of `payload` into `target`, keeping backups.
///
/// All-or-nothing per call: if a replacement fails, files already replaced by
/// this call are restored from their `.previous` copies before the error is
/// returned, so a failed update leaves the current build untouched.
pub fn apply_payload(payload: &Path, target: &Path) -> Result<ApplyReport> {
    let names = payload_file_names(payload)?;
    if names.is_empty() {
        return Err(UpdateError::Archive(format!(
            "no payload files in {}",
            payload.display()
        )));
    }
    fs::create_dir_all(target)?;
    let mut applied: Vec<String> = Vec::new();
    let mut previous: Vec<String> = Vec::new();
    for name in &names {
        match apply_one(payload, target, name) {
            Ok(had_previous) => {
                applied.push(name.clone());
                if had_previous {
                    previous.push(name.clone());
                }
            }
            Err(err) => {
                for done in applied.iter().rev() {
                    let _ = restore_previous(target, done);
                }
                return Err(err);
            }
        }
    }
    Ok(ApplyReport {
        target_dir: target.to_path_buf(),
        applied,
        previous,
    })
}

/// Replace one file; returns true when a `.previous` copy was created.
fn apply_one(payload: &Path, target: &Path, name: &str) -> Result<bool> {
    let source = payload.join(name);
    let destination = target.join(name);
    let previous = target.join(format!("{name}.previous"));
    let mut had_previous = false;
    if destination.exists() {
        if previous.exists() {
            fs::remove_file(&previous)?;
        }
        // A running Windows image cannot be overwritten, but it can be
        // renamed: move it aside instead of deleting it.
        fs::rename(&destination, &previous)?;
        had_previous = true;
    }
    let temp = target.join(format!(".{name}.new-{}", std::process::id()));
    let copied = fs::copy(&source, &temp).and_then(|_| fs::rename(&temp, &destination));
    if let Err(err) = copied {
        let _ = fs::remove_file(&temp);
        if had_previous {
            let _ = fs::rename(&previous, &destination);
        }
        return Err(UpdateError::Io(err));
    }
    Ok(had_previous)
}

/// Restore one `<name>.previous` file (best effort; keeps the backup).
fn restore_previous(target: &Path, name: &str) -> Result<()> {
    let previous = target.join(format!("{name}.previous"));
    let destination = target.join(name);
    if !previous.exists() {
        return Ok(());
    }
    fs::copy(&previous, &destination)?;
    Ok(())
}

/// Restore every `<name>.previous` file over its current counterpart.
///
/// The `.previous` copies stay in place so a failed or repeated rollback can
/// be retried, matching the spec's rollback contract.
pub fn rollback(target: &Path) -> Result<RollbackReport> {
    let mut candidates: Vec<String> = Vec::new();
    if target.is_dir() {
        for entry in fs::read_dir(target)? {
            let entry = entry?;
            let file_name = entry.file_name().to_string_lossy().to_string();
            if let Some(base) = file_name.strip_suffix(".previous")
                && is_safe_file_name(base)
                && entry.file_type()?.is_file()
            {
                candidates.push(base.to_string());
            }
        }
    }
    if candidates.is_empty() {
        return Err(UpdateError::NoPrevious(target.display().to_string()));
    }
    candidates.sort();
    let mut restored = Vec::new();
    for base in candidates {
        let previous = target.join(format!("{base}.previous"));
        let destination = target.join(&base);
        let temp = target.join(format!(".{base}.rollback-{}", std::process::id()));
        fs::copy(&previous, &temp)?;
        let restored_ok = if destination.exists() {
            let aside = target.join(format!(".{base}.rollback-old-{}", std::process::id()));
            match fs::rename(&destination, &aside) {
                Ok(()) => match fs::rename(&temp, &destination) {
                    Ok(()) => {
                        let _ = fs::remove_file(&aside);
                        Ok(())
                    }
                    Err(err) => {
                        let _ = fs::rename(&aside, &destination);
                        Err(err)
                    }
                },
                Err(err) => Err(err),
            }
        } else {
            fs::rename(&temp, &destination)
        };
        if let Err(err) = restored_ok {
            let _ = fs::remove_file(&temp);
            return Err(UpdateError::Io(err));
        }
        restored.push(base);
    }
    Ok(RollbackReport {
        target_dir: target.to_path_buf(),
        restored,
    })
}

/// Regular files in an unpacked payload (metadata files excluded).
pub fn payload_file_names(payload: &Path) -> Result<Vec<String>> {
    let mut names = Vec::new();
    if !payload.is_dir() {
        return Err(UpdateError::Archive(format!(
            "payload directory {} is missing",
            payload.display()
        )));
    }
    for entry in fs::read_dir(payload)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if !is_safe_file_name(&name) || is_metadata_file(&name) {
            continue;
        }
        names.push(name);
    }
    names.sort();
    Ok(names)
}

/// Files that are release metadata, never installed next to the binaries.
fn is_metadata_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [".json", ".sig", ".txt", ".md", ".sha256"]
        .iter()
        .any(|suffix| lower.ends_with(suffix))
}

/// Extract a release archive into `destination`; returns the written files.
///
/// Only flat, safe file names are accepted: any nested path, absolute path or
/// traversal attempt rejects the archive instead of being silently skipped.
pub fn unpack_zip(archive: &Path, destination: &Path) -> Result<Vec<PathBuf>> {
    let file = fs::File::open(archive)?;
    let mut zip = zip::ZipArchive::new(file)
        .map_err(|err| UpdateError::Archive(format!("{}: {err}", archive.display())))?;
    if zip.len() > MAX_ARCHIVE_ENTRIES {
        return Err(UpdateError::Archive(format!(
            "{} entries exceed the {MAX_ARCHIVE_ENTRIES} cap",
            zip.len()
        )));
    }
    fs::create_dir_all(destination)?;
    let mut written = Vec::new();
    let mut total = 0u64;
    for index in 0..zip.len() {
        let mut entry = zip
            .by_index(index)
            .map_err(|err| UpdateError::Archive(format!("entry {index}: {err}")))?;
        if entry.is_dir() {
            continue;
        }
        let enclosed = entry
            .enclosed_name()
            .ok_or_else(|| UpdateError::Archive(format!("unsafe entry {:?}", entry.name())))?;
        if enclosed.components().count() != 1 {
            return Err(UpdateError::Archive(format!(
                "nested entry {:?} is not allowed",
                entry.name()
            )));
        }
        if !matches!(enclosed.components().next(), Some(Component::Normal(_))) {
            return Err(UpdateError::Archive(format!(
                "unsafe entry {:?}",
                entry.name()
            )));
        }
        let name = enclosed
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        if !is_safe_file_name(&name) {
            return Err(UpdateError::Archive(format!("unsafe entry name {name:?}")));
        }
        total = total.saturating_add(entry.size());
        if total > MAX_UNPACKED_BYTES {
            return Err(UpdateError::TooLarge {
                url: archive.display().to_string(),
                limit: MAX_UNPACKED_BYTES,
            });
        }
        let path = destination.join(&name);
        let mut output = fs::File::create(&path)?;
        std::io::copy(&mut entry, &mut output)?;
        written.push(path);
    }
    Ok(written)
}

/// Remove staged releases except `keep` (the version just applied).
pub fn prune_versions(update_dir: &Path, keep: &semver::Version) {
    let Ok(entries) = fs::read_dir(update_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name == keep.to_string() {
            continue;
        }
        let path = entry.path();
        if entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
            let _ = fs::remove_dir_all(&path);
        } else if name != crate::state::LAST_CHECK_FILE && name != crate::state::LOCK_FILE {
            let _ = fs::remove_file(&path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, contents: &[u8]) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, contents).unwrap();
    }

    fn payload(dir: &Path, files: &[(&str, &[u8])]) {
        for (name, contents) in files {
            write(&dir.join(name), contents);
        }
    }

    #[test]
    fn apply_replaces_files_and_keeps_previous_copies() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("install");
        payload(
            &target,
            &[("what-is-this.exe", b"old"), ("keep.txt", b"keep")],
        );
        let staged = root.path().join("payload");
        payload(&staged, &[("what-is-this.exe", b"new")]);

        let report = apply_payload(&staged, &target).unwrap();
        assert_eq!(report.applied, vec!["what-is-this.exe"]);
        assert_eq!(report.previous, vec!["what-is-this.exe"]);
        assert_eq!(fs::read(target.join("what-is-this.exe")).unwrap(), b"new");
        assert_eq!(
            fs::read(target.join("what-is-this.exe.previous")).unwrap(),
            b"old"
        );
        // Untouched files stay untouched.
        assert_eq!(fs::read(target.join("keep.txt")).unwrap(), b"keep");
    }

    #[test]
    fn apply_skips_metadata_files() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("install");
        fs::create_dir_all(&target).unwrap();
        let staged = root.path().join("payload");
        payload(
            &staged,
            &[
                ("what-is-this.exe", b"new"),
                ("checksums.txt", b"deadbeef"),
                ("release.json", b"{}"),
                ("release.json.sig", b"sig"),
            ],
        );
        let report = apply_payload(&staged, &target).unwrap();
        assert_eq!(report.applied, vec!["what-is-this.exe"]);
        assert!(!target.join("checksums.txt").exists());
    }

    #[test]
    fn empty_payload_is_an_archive_error() {
        let root = tempfile::tempdir().unwrap();
        let staged = root.path().join("payload");
        fs::create_dir_all(&staged).unwrap();
        assert!(matches!(
            apply_payload(&staged, &root.path().join("install")),
            Err(UpdateError::Archive(_))
        ));
    }

    #[test]
    fn rollback_restores_previous_and_keeps_the_backup() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("install");
        payload(
            &target,
            &[
                ("what-is-this.exe", b"new"),
                ("what-is-this.exe.previous", b"old"),
            ],
        );
        let report = rollback(&target).unwrap();
        assert_eq!(report.restored, vec!["what-is-this.exe"]);
        assert_eq!(fs::read(target.join("what-is-this.exe")).unwrap(), b"old");
        // Kept for retries.
        assert_eq!(
            fs::read(target.join("what-is-this.exe.previous")).unwrap(),
            b"old"
        );
    }

    #[test]
    fn rollback_without_previous_files_is_an_error() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path()).unwrap();
        let err = rollback(root.path()).unwrap_err();
        assert!(matches!(err, UpdateError::NoPrevious(_)), "{err}");
    }

    #[test]
    fn checksum_verification_matches_and_rejects() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("artifact.zip");
        write(&file, b"payload");
        let digest = sha256_file(&file).unwrap();
        assert!(verify_file(&file, &digest).is_ok());
        assert!(verify_file(&file, &digest.to_uppercase()).is_ok());
        let err = verify_file(&file, &"b".repeat(64)).unwrap_err();
        assert!(matches!(err, UpdateError::Checksum { .. }), "{err}");
        assert!(verify_file(&file, "nope").is_err());
    }

    fn zip_with(entries: &[(&str, &[u8])]) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("release.zip");
        let file = fs::File::create(&path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, contents) in entries {
            use std::io::Write as _;
            writer.start_file(*name, options).unwrap();
            writer.write_all(contents).unwrap();
        }
        writer.finish().unwrap();
        (dir, path)
    }

    #[test]
    fn unpack_extracts_flat_files() {
        let (_archive_dir, archive) = zip_with(&[
            ("what-is-this.exe", b"cli"),
            ("what-is-this-mcp.exe", b"mcp"),
        ]);
        let target = tempfile::tempdir().unwrap();
        let files = unpack_zip(&archive, target.path()).unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(
            fs::read(target.path().join("what-is-this.exe")).unwrap(),
            b"cli"
        );
    }

    #[test]
    fn unpack_rejects_nested_and_traversal_entries() {
        let (_dir, archive) = zip_with(&[("sub/what-is-this.exe", b"cli")]);
        let target = tempfile::tempdir().unwrap();
        assert!(matches!(
            unpack_zip(&archive, target.path()),
            Err(UpdateError::Archive(_))
        ));

        let (_dir, archive) = zip_with(&[("../evil.exe", b"x")]);
        let target = tempfile::tempdir().unwrap();
        assert!(matches!(
            unpack_zip(&archive, target.path()),
            Err(UpdateError::Archive(_))
        ));
    }

    #[test]
    fn prune_keeps_only_the_applied_version() {
        let root = tempfile::tempdir().unwrap();
        let keep = semver::Version::parse("0.2.0").unwrap();
        write(&root.path().join("0.1.0").join("a.zip"), b"x");
        write(&root.path().join("0.2.0").join("b.zip"), b"y");
        write(&root.path().join(crate::state::LAST_CHECK_FILE), b"{}");
        prune_versions(root.path(), &keep);
        assert!(!root.path().join("0.1.0").exists());
        assert!(root.path().join("0.2.0").exists());
        assert!(root.path().join(crate::state::LAST_CHECK_FILE).exists());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn default_update_dir_is_under_local_app_data() {
        let base = directories::BaseDirs::new().unwrap();
        assert_eq!(
            platform_update_dir(base.cache_dir()),
            base.cache_dir()
                .join("LV24")
                .join("WhatIsThis")
                .join("updates")
        );
    }
}
