//! Regular-file opens shared by context reads and the launch-request boundary.
use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Component, Path};

/// Open a regular file, optionally refusing symlinks throughout the path.
pub fn open_regular(path: &Path, follow: bool) -> io::Result<File> {
    #[cfg(unix)]
    if !follow {
        return open_nofollow_unix(path);
    }
    #[cfg(windows)]
    let ancestors = if follow {
        Vec::new()
    } else {
        pin_ancestors_windows(path)?
    };
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | if follow { 0 } else { libc::O_NOFOLLOW });
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        if !follow {
            // FILE_FLAG_OPEN_REPARSE_POINT: inspect the final component itself.
            options.custom_flags(0x0020_0000);
        }
    }
    #[cfg(windows)]
    verify_ancestors_windows(&ancestors)?;
    let file = options.open(path)?;
    #[cfg(windows)]
    verify_ancestors_windows(&ancestors)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || (!follow && metadata.file_type().is_symlink()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not a regular file",
        ));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_REPARSE_POINT; conservative for non-following reads.
        if !follow && metadata.file_attributes() & 0x400 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "reparse point not followed",
            ));
        }
    }
    Ok(file)
}

#[cfg(unix)]
fn open_parent_unix(path: &Path) -> io::Result<(rustix::fd::OwnedFd, &std::ffi::OsStr)> {
    use rustix::fs::{Mode, OFlags, open, openat};
    let dir_flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut parent = open(
        if path.is_absolute() { "/" } else { "." },
        dir_flags,
        Mode::empty(),
    )?;
    let mut parts = path.components().peekable();
    while let Some(part) = parts.next() {
        match part {
            Component::RootDir | Component::CurDir => continue,
            Component::ParentDir | Component::Prefix(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "parent traversal not followed",
                ));
            }
            Component::Normal(name) if parts.peek().is_some() => {
                parent = openat(&parent, name, dir_flags, Mode::empty())?;
            }
            Component::Normal(name) => return Ok((parent, name)),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        "missing filename",
    ))
}

#[cfg(unix)]
fn open_nofollow_unix(path: &Path) -> io::Result<File> {
    use rustix::fs::{Mode, OFlags, openat};
    let (parent, name) = open_parent_unix(path)?;
    let fd = openat(
        &parent,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let file = File::from(fd);
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not a regular file",
        ));
    }
    Ok(file)
}

/// Remove a request file without traversing a symlinked ancestor.
/// On Unix unlinkat is anchored to the verified parent descriptor; on
/// Windows retain ancestor handles across the path-based removal.
/// A malicious final-component replacement may change which directory
/// entry is removed, but removal never follows the final symlink target.
pub fn remove_request_file(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use rustix::fs::{AtFlags, unlinkat};
        let (parent, name) = open_parent_unix(path)?;
        unlinkat(&parent, name, AtFlags::empty())?;
        Ok(())
    }
    #[cfg(windows)]
    {
        let ancestors = pin_ancestors_windows(path)?;
        verify_ancestors_windows(&ancestors)?;
        std::fs::remove_file(path)
    }
    #[cfg(not(any(unix, windows)))]
    {
        std::fs::remove_file(path)
    }
}

#[cfg(windows)]
fn pin_ancestors_windows(path: &Path) -> io::Result<Vec<File>> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::path::Prefix;
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut prefix = std::path::PathBuf::new();
    let mut handles = Vec::new();
    let mut parts = absolute.components().peekable();
    while let Some(part) = parts.next() {
        match part {
            Component::ParentDir => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "parent traversal not followed",
                ));
            }
            Component::Prefix(p) => {
                match p.kind() {
                    Prefix::Disk(_) | Prefix::VerbatimDisk(_) => {}
                    Prefix::UNC(_, share) | Prefix::VerbatimUNC(_, share) => {
                        let share = share.to_string_lossy();
                        if share.eq_ignore_ascii_case("pipe")
                            || share.eq_ignore_ascii_case("mailslot")
                        {
                            return Err(invalid_windows_path());
                        }
                    }
                    _ => return Err(invalid_windows_path()),
                }
                prefix.push(part.as_os_str());
            }
            Component::RootDir | Component::CurDir => prefix.push(part.as_os_str()),
            Component::Normal(name) if parts.peek().is_some() => {
                validate_windows_component(name)?;
                prefix.push(name);
                // FILE_SHARE_READ only: deny ordinary write and delete opens
                // during traversal. Attribute writes are not universally
                // governed by share mode, so check the held handles again.
                let handle = OpenOptions::new()
                    .access_mode(0x81)
                    .share_mode(1)
                    .custom_flags(0x0220_0000)
                    .open(&prefix)?;
                verify_ancestors_windows(std::slice::from_ref(&handle))?;
                handles.push(handle);
            }
            Component::Normal(name) => {
                validate_windows_component(name)?;
                break;
            }
        }
    }
    Ok(handles)
}

#[cfg(windows)]
fn invalid_windows_path() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "ambiguous or non-filesystem Windows path",
    )
}

#[cfg(windows)]
fn validate_windows_component(name: &std::ffi::OsStr) -> io::Result<()> {
    let name = name.to_string_lossy();
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    let reserved = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|suffix| {
            matches!(
                suffix,
                "1" | "2"
                    | "3"
                    | "4"
                    | "5"
                    | "6"
                    | "7"
                    | "8"
                    | "9"
                    | "\u{00b9}"
                    | "\u{00b2}"
                    | "\u{00b3}"
            )
        })
    });
    if reserved || name.contains(':') || name.ends_with([' ', '.']) {
        return Err(invalid_windows_path());
    }
    Ok(())
}

#[cfg(windows)]
fn verify_ancestors_windows(handles: &[File]) -> io::Result<()> {
    use std::os::windows::fs::MetadataExt;
    for handle in handles {
        let metadata = handle.metadata()?;
        if !metadata.is_dir() || metadata.file_attributes() & 0x400 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "ancestor reparse point not followed",
            ));
        }
    }
    Ok(())
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    #[test]
    fn nofollow_rejects_junction_and_blocks_ancestor_rename() {
        let dir = tempfile::tempdir().unwrap();
        let actual = dir.path().join("actual");
        std::fs::create_dir(&actual).unwrap();
        let body = actual.join("body.txt");
        std::fs::write(&body, "fixture").unwrap();
        let alias = dir.path().join("alias");
        let result = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&alias)
            .arg(&actual)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "junction creation failed: {:?}",
            result.status
        );
        assert!(open_regular(&body, false).is_ok());
        assert!(open_regular(&alias.join("body.txt"), false).is_err());
        assert!(open_regular(&alias.join("body.txt"), true).is_ok());
        assert!(remove_request_file(&alias.join("body.txt")).is_err());
        assert!(body.is_file());
        let pins = pin_ancestors_windows(&body).unwrap();
        assert!(std::fs::rename(&actual, dir.path().join("renamed")).is_err());
        drop(pins);
        std::fs::remove_dir(&alias).unwrap();
        std::fs::rename(&actual, dir.path().join("renamed")).unwrap();
    }

    #[test]
    fn rejects_device_ads_and_ambiguous_components() {
        for name in [
            "body.txt:stream",
            "NUL.txt",
            "COM1",
            "LPT2.log",
            "file.",
            "file ",
        ] {
            assert!(
                validate_windows_component(std::ffi::OsStr::new(name)).is_err(),
                "{name}"
            );
        }
        assert!(validate_windows_component(std::ffi::OsStr::new("normal file.txt")).is_ok());
        assert!(pin_ancestors_windows(Path::new(r"\\.\NUL")).is_err());
        assert!(pin_ancestors_windows(Path::new(r"\\localhost\pipe\example")).is_err());
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    #[test]
    fn rejects_nonfollowed_final_symlink_and_fifo() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("file");
        std::fs::write(&target, "fixture").unwrap();
        let link = dir.path().join("alias");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(open_regular(&link, false).is_err());
        assert!(open_regular(&link, true).is_ok());
        let sub = dir.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(sub.join("body"), "fixture").unwrap();
        let alias = dir.path().join("alias-dir");
        std::os::unix::fs::symlink(&sub, &alias).unwrap();
        assert!(open_regular(&alias.join("body"), false).is_err());
        assert!(remove_request_file(&alias.join("body")).is_err());
        assert!(sub.join("body").is_file());
        assert!(open_regular(&alias.join("body"), true).is_ok());
        assert!(open_regular(&sub.join("../file"), false).is_err());
        assert!(open_regular(&sub.join("body"), false).is_ok());
        let fifo = dir.path().join("fifo");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        assert!(open_regular(&fifo, false).is_err());
        assert!(open_regular(&fifo, true).is_err());
    }
}
