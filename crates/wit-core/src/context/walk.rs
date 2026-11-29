//! Walk user-selected paths and classify the files found.
//!
//! Directories are traversed with [`ignore::WalkBuilder`] so standard ignore
//! filters (`.ignore` files, `.gitignore` when enabled) prune ignored trees
//! entirely. Extra-ignore and secret globs are matched against the file name
//! and the path relative to the selected root: matching directories prune
//! traversal, matching files are listed as [`WalkStatus::Ignored`] or
//! [`WalkStatus::Secret`].

use std::collections::HashSet;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use globset::{Glob, GlobSet, GlobSetBuilder};

use crate::{ContextConfig, Result, WitError};

/// Classification of a walked file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WalkStatus {
    /// Plain readable text within the size budget.
    Text,
    /// Contains a NUL byte in the sniffed prefix.
    Binary,
    /// Larger than `ContextConfig::max_file_bytes`.
    TooLarge,
    /// Matches a secret-name glob.
    Secret,
    /// Matches an `extra_ignore` glob but is still listed.
    Ignored,
    /// A symlink while `follow_symlinks` is disabled.
    Symlink,
    /// Metadata or content could not be read.
    Unreadable,
}

/// One file found by [`walk`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalkedFile {
    /// Absolute path of the file.
    pub absolute: PathBuf,
    /// Path relative to the selected root, `/`-separated. For a directly
    /// selected file this is the file name.
    pub relative: String,
    /// File size in bytes from metadata (0 when metadata was unreadable).
    pub bytes: u64,
    /// Classification of the file.
    pub status: WalkStatus,
}

/// Result of [`walk`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalkResult {
    /// The selected roots, preserved as passed.
    pub roots: Vec<PathBuf>,
    /// Classified files, sorted by `relative` (case-sensitive, stable).
    pub files: Vec<WalkedFile>,
}

/// File-name globs treated as secrets (matched against file name and
/// relative path).
const SECRET_GLOBS: &[&str] = &[
    ".env",
    ".env.*",
    "*.pem",
    "*.key",
    "*.p12",
    "*.pfx",
    "id_rsa*",
    "id_ed25519*",
    ".ssh",
    ".aws",
    ".gnupg",
    ".npmrc",
    ".pypirc",
    "credentials",
];

/// Number of leading bytes sniffed for a NUL byte.
const SNIFF_LEN: u64 = 8192;

/// Walk `paths` and classify every file found.
///
/// Missing selections are an error naming the path. Directly selected files
/// are always listed and classified; directories are traversed with ignore
/// rules applied. Results are deduplicated by canonical path and sorted by
/// `relative`.
pub fn walk(paths: &[PathBuf], cfg: &ContextConfig) -> Result<WalkResult> {
    for path in paths {
        if std::fs::symlink_metadata(path).is_err() {
            return Err(WitError::Context(format!(
                "path does not exist: {}",
                path.display()
            )));
        }
    }

    let extra = build_matcher(&cfg.extra_ignore)?;
    let secrets = build_secret_matcher()?;

    let mut files: Vec<WalkedFile> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut push = |walked: WalkedFile| {
        if is_duplicate(&mut seen, dedupe_key(&walked.absolute)) {
            return;
        }
        files.push(walked);
    };

    for root in paths {
        if is_symlink(root) && !cfg.follow_symlinks {
            let absolute = absolutize(root);
            let relative = file_name(root);
            let bytes = std::fs::symlink_metadata(root)
                .map(|meta| meta.len())
                .unwrap_or(0);
            push(WalkedFile {
                absolute,
                relative,
                bytes,
                status: WalkStatus::Symlink,
            });
            continue;
        }
        if std::fs::metadata(root).is_ok_and(|meta| meta.is_file()) {
            let absolute = absolutize(root);
            let relative = file_name(root);
            push(classify_file(&absolute, &relative, cfg, &extra, &secrets));
            continue;
        }
        for walked in walk_dir(root, cfg, &extra, &secrets) {
            push(walked);
        }
    }

    files.sort_by(|left, right| {
        (left.relative.as_str(), left.absolute.as_path())
            .cmp(&(right.relative.as_str(), right.absolute.as_path()))
    });
    Ok(WalkResult {
        roots: paths.to_vec(),
        files,
    })
}

/// Walk a single directory root, classifying files but not the root itself.
fn walk_dir(
    root: &Path,
    cfg: &ContextConfig,
    extra: &GlobSet,
    secrets: &GlobSet,
) -> Vec<WalkedFile> {
    let extra = extra.clone();
    let secrets = secrets.clone();
    let filter_extra = extra.clone();
    let filter_secrets = secrets.clone();
    let root_owned = root.to_path_buf();
    let follow = cfg.follow_symlinks;
    let skip_secrets = cfg.skip_secret_files;

    let mut builder = ignore::WalkBuilder::new(root);
    // Note: the global gitignore is deliberately never applied
    // (`git_global(false)` even when `use_gitignore` is set). It is
    // per-machine ambient state, not part of the selection: on this machine
    // it contains `*.log`, which would otherwise prune `debug.log` before
    // the extra-ignore classifier and break the mandated
    // `classifies_text_binary_large_secret_and_ignored_files` test
    // (`Ignored`, not absent). Repository `.gitignore` files are still
    // honored via `git_ignore` + `require_git(false)`.
    builder
        .hidden(false)
        .follow_links(follow)
        .git_ignore(cfg.use_gitignore)
        .git_global(false)
        .git_exclude(cfg.use_gitignore)
        .require_git(false)
        .filter_entry(move |entry| {
            if entry.depth() == 0 {
                return true;
            }
            let path = entry.path();
            if is_symlink(path) {
                // Never prune symlinks here; the classifier decides.
                return true;
            }
            if !entry.file_type().is_some_and(|kind| kind.is_dir()) {
                return true;
            }
            let name = file_name(path);
            let relative = rel_string(path, &root_owned);
            if matches(&filter_extra, &name, &relative) {
                return false;
            }
            if skip_secrets && matches(&filter_secrets, &name, &relative) {
                return false;
            }
            true
        });

    let mut out = Vec::new();
    for next in builder.build() {
        let entry = match next {
            Ok(entry) => entry,
            Err(_) => continue,
        };
        if entry.depth() == 0 {
            continue;
        }
        let path = entry.path();
        if is_symlink(path) && !follow {
            out.push(WalkedFile {
                absolute: absolutize(path),
                relative: rel_string(path, root),
                bytes: std::fs::symlink_metadata(path)
                    .map(|meta| meta.len())
                    .unwrap_or(0),
                status: WalkStatus::Symlink,
            });
            continue;
        }
        let is_dir = if follow {
            std::fs::metadata(path).is_ok_and(|meta| meta.is_dir())
        } else {
            entry.file_type().is_some_and(|kind| kind.is_dir())
        };
        if is_dir {
            continue;
        }
        let absolute = absolutize(path);
        let relative = rel_string(path, root);
        out.push(classify_file(&absolute, &relative, cfg, &extra, &secrets));
    }
    out
}

/// Classify a single file at `absolute` with precomputed `relative`.
fn classify_file(
    absolute: &Path,
    relative: &str,
    cfg: &ContextConfig,
    extra: &GlobSet,
    secrets: &GlobSet,
) -> WalkedFile {
    let sized = |bytes: u64, status: WalkStatus| WalkedFile {
        absolute: absolute.to_path_buf(),
        relative: relative.to_string(),
        bytes,
        status,
    };

    if is_symlink(absolute) && !cfg.follow_symlinks {
        let bytes = std::fs::symlink_metadata(absolute)
            .map(|meta| meta.len())
            .unwrap_or(0);
        return sized(bytes, WalkStatus::Symlink);
    }

    // Secret and extra-ignore checks happen before any content is read.
    let name = file_name(absolute);
    let secret = cfg.skip_secret_files && matches(secrets, &name, relative);
    let ignored = matches(extra, &name, relative);
    if secret || ignored {
        let bytes = std::fs::metadata(absolute)
            .map(|meta| meta.len())
            .unwrap_or(0);
        let status = if secret {
            WalkStatus::Secret
        } else {
            WalkStatus::Ignored
        };
        return sized(bytes, status);
    }

    let bytes = match std::fs::metadata(absolute) {
        Ok(meta) => meta.len(),
        Err(_) => return sized(0, WalkStatus::Unreadable),
    };
    if bytes > cfg.max_file_bytes as u64 {
        return sized(bytes, WalkStatus::TooLarge);
    }
    match std::fs::File::open(absolute) {
        Ok(file) => match head_contains_nul(file) {
            Ok(true) => sized(bytes, WalkStatus::Binary),
            Ok(false) => sized(bytes, WalkStatus::Text),
            Err(_) => sized(bytes, WalkStatus::Unreadable),
        },
        Err(_) => sized(bytes, WalkStatus::Unreadable),
    }
}

/// Build a [`GlobSet`] from glob pattern strings.
fn build_matcher(patterns: &[String]) -> Result<GlobSet> {
    let mut builder = GlobSetBuilder::new();
    for pattern in patterns {
        let glob = Glob::new(pattern).map_err(|err| {
            WitError::Context(format!("invalid ignore pattern {pattern:?}: {err}"))
        })?;
        builder.add(glob);
    }
    builder
        .build()
        .map_err(|err| WitError::Context(format!("failed to build ignore matcher: {err}")))
}

/// Build the fixed secret-name matcher.
fn build_secret_matcher() -> Result<GlobSet> {
    let patterns: Vec<String> = SECRET_GLOBS.iter().map(ToString::to_string).collect();
    build_matcher(&patterns)
}

/// True when `name` or `relative` matches the set.
fn matches(set: &GlobSet, name: &str, relative: &str) -> bool {
    set.is_match(name) || set.is_match(relative)
}

/// True when `path` itself is a symlink (never follows).
fn is_symlink(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
}

/// File name of `path`, lossy for display purposes.
fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// `/`-separated path of `path` relative to `root`.
fn rel_string(path: &Path, root: &Path) -> String {
    match path.strip_prefix(root) {
        Ok(rest) if !rest.as_os_str().is_empty() => rest
            .components()
            .map(|component| component.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/"),
        _ => file_name(path),
    }
}

/// Absolute form of `path`, joining the current directory when relative.
fn absolutize(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map_or_else(|_| path.to_path_buf(), |cwd| cwd.join(path))
    }
}

/// Read at most the first 8192 bytes; true when a NUL byte is present.
fn head_contains_nul(file: std::fs::File) -> std::io::Result<bool> {
    let mut head = Vec::new();
    file.take(SNIFF_LEN).read_to_end(&mut head)?;
    Ok(head.contains(&0))
}

/// Key used to deduplicate files that resolve to the same target.
fn dedupe_key(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| absolutize(path))
}

/// True when `key` was already seen.
fn is_duplicate(seen: &mut HashSet<PathBuf>, key: PathBuf) -> bool {
    !seen.insert(key)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn test_config() -> ContextConfig {
        let mut cfg = ContextConfig {
            max_file_bytes: 32,
            ..ContextConfig::default()
        };
        cfg.extra_ignore.push("*.log".to_string());
        cfg
    }

    fn status_of(result: &WalkResult, relative: &str) -> Option<WalkStatus> {
        result
            .files
            .iter()
            .find(|file| file.relative == relative)
            .map(|file| file.status)
    }

    #[test]
    fn classifies_text_binary_large_secret_and_ignored_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("a.txt"), "hello\n").unwrap();
        fs::write(root.join("bin.dat"), [0x89u8, 0x00, 0x01, 0x02]).unwrap();
        fs::write(root.join("big.txt"), vec![b'x'; 64]).unwrap();
        fs::write(root.join(".env"), "SECRET=1\n").unwrap();
        fs::write(root.join("debug.log"), "log line\n").unwrap();
        fs::create_dir(root.join("target")).unwrap();
        fs::write(root.join("target").join("out.txt"), "built\n").unwrap();

        let result = walk(&[root.to_path_buf()], &test_config()).unwrap();

        assert_eq!(status_of(&result, "a.txt"), Some(WalkStatus::Text));
        assert_eq!(status_of(&result, "bin.dat"), Some(WalkStatus::Binary));
        assert_eq!(status_of(&result, "big.txt"), Some(WalkStatus::TooLarge));
        assert_eq!(status_of(&result, ".env"), Some(WalkStatus::Secret));
        assert_eq!(status_of(&result, "debug.log"), Some(WalkStatus::Ignored));
        assert_eq!(status_of(&result, "target/out.txt"), None);
    }

    #[test]
    fn gitignore_is_respected_and_can_be_disabled() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join(".gitignore"), "ignored.txt\n").unwrap();
        fs::write(root.join("ignored.txt"), "nope\n").unwrap();
        fs::write(root.join("kept.txt"), "yes\n").unwrap();

        let enabled = ContextConfig {
            use_gitignore: true,
            ..ContextConfig::default()
        };
        let result = walk(&[root.to_path_buf()], &enabled).unwrap();
        assert_eq!(status_of(&result, "ignored.txt"), None);
        assert_eq!(status_of(&result, "kept.txt"), Some(WalkStatus::Text));

        let disabled = ContextConfig {
            use_gitignore: false,
            ..ContextConfig::default()
        };
        let result = walk(&[root.to_path_buf()], &disabled).unwrap();
        assert_eq!(status_of(&result, "ignored.txt"), Some(WalkStatus::Text));
    }

    #[test]
    fn missing_path_is_an_error_with_the_path_in_the_message() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("nope.txt");
        let err = walk(std::slice::from_ref(&missing), &ContextConfig::default()).unwrap_err();
        match err {
            WitError::Context(message) => {
                assert!(
                    message.contains(&missing.display().to_string()),
                    "message {message:?} should contain the missing path"
                );
            }
            other => panic!("expected WitError::Context, got {other:?}"),
        }
    }

    #[test]
    fn non_ascii_and_spaces_in_paths_are_preserved() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("папка с пробелом")).unwrap();
        fs::write(root.join("папка с пробелом").join("файл.txt"), "hi\n").unwrap();

        let result = walk(&[root.to_path_buf()], &ContextConfig::default()).unwrap();
        assert_eq!(
            status_of(&result, "папка с пробелом/файл.txt"),
            Some(WalkStatus::Text)
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_skipped_unless_enabled() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("real.txt"), "real\n").unwrap();
        std::os::unix::fs::symlink(root.join("real.txt"), root.join("link.txt")).unwrap();

        let disabled = ContextConfig {
            follow_symlinks: false,
            ..ContextConfig::default()
        };
        let result = walk(&[root.to_path_buf()], &disabled).unwrap();
        assert_eq!(status_of(&result, "link.txt"), Some(WalkStatus::Symlink));

        let enabled = ContextConfig {
            follow_symlinks: true,
            ..ContextConfig::default()
        };
        let result = walk(&[root.to_path_buf()], &enabled).unwrap();
        assert_eq!(status_of(&result, "link.txt"), Some(WalkStatus::Text));
    }
}
