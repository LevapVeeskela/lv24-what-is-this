//! Walk user-selected paths and classify the files found.
//!
//! Directories are traversed with [`ignore::WalkBuilder`]. When
//! `use_gitignore` is enabled, `.gitignore`, `.git/info/exclude` and parent
//! ignore files prune ignored trees entirely; when it is disabled, `.ignore`
//! files (and parent ignore files) are disabled as well, so the only pruning
//! left is the extra-ignore and secret classifiers. Extra-ignore and secret
//! globs are matched against the file name and the path relative to the
//! selected root: matching directories prune traversal, matching files are
//! listed as [`WalkStatus::Ignored`] or [`WalkStatus::Secret`].

use std::collections::{HashMap, HashSet};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::{
    Mutex, OnceLock,
    atomic::{AtomicUsize, Ordering},
};

use globset::{Glob, GlobBuilder, GlobSet, GlobSetBuilder};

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
    /// Classified files, sorted by `(relative, absolute)`.
    pub files: Vec<WalkedFile>,
}

impl WalkResult {
    /// Which selected root every file came from, parallel to
    /// [`WalkResult::files`].
    ///
    /// Attribution is lexical, using the same paths [`walk`] recorded: a file
    /// belongs to a root when `absolutize(root).join(relative)` equals its
    /// absolute path, or when the absolute path lies under the root. When
    /// several roots match (nested selections), the most specific one wins;
    /// a direct match outranks a containment match. Synthetic results whose
    /// files match no root get `None`.
    pub fn root_attribution(&self) -> Vec<Option<RootAttribution>> {
        let roots: Vec<PathBuf> = self.roots.iter().map(|root| absolutize(root)).collect();
        let mut index = HashMap::<&Path, usize>::with_capacity(roots.len());
        for (i, root) in roots.iter().enumerate() {
            index.entry(root.as_path()).or_insert(i);
        }
        // A Windows verbatim prefix changes PathBuf::push normalization.
        // The reference scan remains authoritative for such paths.
        let unusual_roots = roots.iter().any(|root| unusual_prefix(root));
        self.files
            .iter()
            .map(|file| {
                if unusual_roots
                    || unusual_prefix(&file.absolute)
                    || !Path::new(&file.relative)
                        .components()
                        .all(|part| matches!(part, std::path::Component::Normal(_)))
                {
                    attribute(&roots, &file.absolute, &file.relative)
                } else {
                    indexed_attribute(&index, &file.absolute, &file.relative)
                }
            })
            .collect()
    }
}

/// The selected root a walked file came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RootAttribution {
    /// Index into [`WalkResult::roots`].
    pub root: usize,
    /// True when the file *is* the selected item (a directly selected file or
    /// symlink) rather than a file found inside a selected directory.
    pub is_root: bool,
}

/// Windows verbatim paths can normalize appended components differently.
fn unusual_prefix(path: &Path) -> bool {
    matches!(path.components().next(), Some(std::path::Component::Prefix(prefix))
        if prefix.kind().is_verbatim())
}

/// For ordinary relative paths, an exact join match must be an ancestor.
/// Ancestors are visited deepest-first: remember the first containment
/// candidate, but return the first exact match even when it is shallower.
fn indexed_attribute(
    index: &HashMap<&Path, usize>,
    absolute: &Path,
    relative: &str,
) -> Option<RootAttribution> {
    let mut containment = None;
    for ancestor in absolute.ancestors() {
        let Some(&root) = index.get(ancestor) else {
            continue;
        };
        let is_root = ancestor == absolute;
        let attribution = RootAttribution { root, is_root };
        if is_root || ancestor.join(relative) == absolute {
            return Some(attribution);
        }
        containment.get_or_insert(attribution);
    }
    containment
}

/// Reference scan, also used for unusual paths.
fn attribute(roots: &[PathBuf], absolute: &Path, relative: &str) -> Option<RootAttribution> {
    // (direct match, root depth, attribution)
    let mut best: Option<(u8, usize, RootAttribution)> = None;
    for (index, root) in roots.iter().enumerate() {
        let is_root = root == absolute;
        let exact = is_root || root.join(relative) == absolute;
        let under = absolute.starts_with(root) && !is_root;
        if !exact && !under {
            continue;
        }
        let rank = (u8::from(exact), root.components().count());
        if best.is_none_or(|(best_exact, best_depth, _)| rank > (best_exact, best_depth)) {
            best = Some((
                rank.0,
                rank.1,
                RootAttribution {
                    root: index,
                    is_root,
                },
            ));
        }
    }
    best.map(|(_, _, attribution)| attribution)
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
pub(super) const SNIFF_LEN: usize = 8192;

/// Walk `paths` and classify every file found.
///
/// Missing selections are an error naming the path. Directly selected files
/// are always listed and classified; directories are traversed with ignore
/// rules applied. Results are sorted by `(relative, absolute)` and then
/// deduplicated: regular and followed entries collapse onto their canonical
/// target, while non-followed symlinks keep their own unresolved path so a
/// link and its target both survive.
pub fn walk(paths: &[PathBuf], cfg: &ContextConfig) -> Result<WalkResult> {
    walk_cancellable(paths, cfg, &|| false)
}

/// Walk with a cooperative cancellation check between entries and before
/// returning. A blocking OS syscall itself cannot be interrupted.
pub fn walk_cancellable(
    paths: &[PathBuf],
    cfg: &ContextConfig,
    cancelled: &dyn Fn() -> bool,
) -> Result<WalkResult> {
    walk_with_workers(paths, cfg, cancelled, default_workers())
}

const CLASSIFY_BATCH: usize = 128;
const MAX_AUX_WORKERS: usize = 3;
static ACTIVE_AUX_WORKERS: AtomicUsize = AtomicUsize::new(0);

fn default_workers() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get().min(MAX_AUX_WORKERS + 1))
}

/// Limit auxiliary workers across simultaneous walks. Never wait on a permit.
struct WorkerLease(usize);
impl WorkerLease {
    fn acquire(wanted: usize) -> Self {
        let mut active = ACTIVE_AUX_WORKERS.load(Ordering::Relaxed);
        loop {
            let granted = wanted.min(MAX_AUX_WORKERS.saturating_sub(active));
            match ACTIVE_AUX_WORKERS.compare_exchange_weak(
                active,
                active + granted,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => return Self(granted),
                Err(current) => active = current,
            }
        }
    }
}
impl Drop for WorkerLease {
    fn drop(&mut self) {
        ACTIVE_AUX_WORKERS.fetch_sub(self.0, Ordering::Relaxed);
    }
}

fn walk_with_workers(
    paths: &[PathBuf],
    cfg: &ContextConfig,
    cancelled: &dyn Fn() -> bool,
    workers: usize,
) -> Result<WalkResult> {
    // Validate once here so the reference and parallel paths share all checks.
    super::checkpoint(cancelled)?;
    for path in paths {
        super::checkpoint(cancelled)?;
        if std::fs::symlink_metadata(path).is_err() {
            return Err(WitError::Context(format!(
                "path does not exist: {}",
                path.display()
            )));
        }
    }
    let extra = cached_extra_matcher(&cfg.extra_ignore)?;
    let secrets = build_secret_matcher()?;

    let mut files: Vec<WalkedFile> = Vec::new();
    let mut seen_roots = HashSet::with_capacity(paths.len());
    for root in paths {
        super::checkpoint(cancelled)?;
        // Preserve the selection manifest, but never traverse the exact
        // same spelling twice. Nested/aliased roots retain their semantics.
        if !seen_roots.insert(root) {
            continue;
        }
        if is_symlink(root) && !cfg.follow_symlinks {
            let absolute = absolutize(root);
            let relative = file_name(root);
            let bytes = std::fs::symlink_metadata(root)
                .map(|meta| meta.len())
                .unwrap_or(0);
            files.push(WalkedFile {
                absolute,
                relative,
                bytes,
                status: WalkStatus::Symlink,
            });
            continue;
        }
        if !std::fs::metadata(root).is_ok_and(|meta| meta.is_dir()) {
            let absolute = absolutize(root);
            let relative = file_name(root);
            files.push(classify_file(&absolute, &relative, cfg, &extra, &secrets));
            continue;
        }
        if cfg.skip_secret_files && secret_root(root, &secrets) {
            // An explicitly selected secret directory yields no files.
            continue;
        }
        files.extend(walk_dir(root, cfg, &extra, &secrets, cancelled, workers)?);
    }

    super::checkpoint(cancelled)?;
    files.sort_by(|left, right| {
        (left.relative.as_str(), left.absolute.as_path())
            .cmp(&(right.relative.as_str(), right.absolute.as_path()))
    });
    let mut seen: HashSet<DedupeKey> = HashSet::new();
    let mut was_cancelled = false;
    files.retain(|walked| {
        if was_cancelled || cancelled() {
            was_cancelled = true;
            return false;
        }
        let key = if walked.status == WalkStatus::Symlink {
            DedupeKey::Link(walked.absolute.clone())
        } else {
            DedupeKey::Target(dedupe_key(&walked.absolute))
        };
        seen.insert(key)
    });
    if was_cancelled {
        return Err(WitError::Context("context assembly cancelled".to_string()));
    }
    super::checkpoint(cancelled)?;

    Ok(WalkResult {
        roots: paths.to_vec(),
        files,
    })
}

/// Dedupe key: regular and followed entries collapse onto their canonical
/// target; non-followed symlinks keep their own unresolved path so a link
/// and its target both survive instead of collapsing order-dependently.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum DedupeKey {
    Link(PathBuf),
    Target(PathBuf),
}

/// Walk a single directory root, classifying files but not the root itself.
fn walk_dir(
    root: &Path,
    cfg: &ContextConfig,
    extra: &GlobSet,
    secrets: &GlobSet,
    cancelled: &dyn Fn() -> bool,
    workers: usize,
) -> Result<Vec<WalkedFile>> {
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
    //
    // `use_gitignore = false` disables every ignore-file source, `.ignore`
    // included: a file must not vanish from the selection with no reason
    // when the user turned gitignore support off. The explicit
    // `extra_ignore` and secret classifiers below stay active either way.
    builder
        .hidden(false)
        .follow_links(follow)
        .git_ignore(cfg.use_gitignore)
        .git_global(false)
        .git_exclude(cfg.use_gitignore)
        .ignore(cfg.use_gitignore)
        .parents(cfg.use_gitignore)
        .require_git(false)
        .filter_entry(move |entry| {
            if entry.depth() == 0 {
                return true;
            }
            let path = entry.path();
            let link = is_symlink(path);
            if link && !follow {
                // Non-followed symlinks are never pruned here; the
                // classifier lists them as Symlink.
                return true;
            }
            // When following, a symlink may be a directory: resolve it the
            // same way the walker descends (`Path::is_dir` follows links)
            // so symlinked `target`/`.ssh` directories are pruned too.
            let is_dir = if link {
                path.is_dir()
            } else {
                entry.file_type().is_some_and(|kind| kind.is_dir())
            };
            if !is_dir {
                return true;
            }
            let name = file_name(path);
            let relative = rel_string(path, &root_owned);
            if matches(&filter_extra, &name, &relative) {
                return false;
            }
            if skip_secrets
                && (matches(&filter_secrets, &name, &relative)
                    || (follow && secret_root(path, &filter_secrets)))
            {
                return false;
            }
            true
        });

    let mut out = Vec::new();
    let mut batch = Vec::with_capacity(CLASSIFY_BATCH);
    for next in builder.build() {
        super::checkpoint(cancelled)?;
        let entry = match next {
            Ok(entry) => entry,
            Err(_) => continue,
        };
        if entry.depth() == 0 {
            continue;
        }
        let path = entry.path();
        let non_followed_link = is_symlink(path) && !follow;
        let is_dir = if non_followed_link {
            false
        } else if follow {
            std::fs::metadata(path).is_ok_and(|meta| meta.is_dir())
        } else {
            entry.file_type().is_some_and(|kind| kind.is_dir())
        };
        if is_dir {
            continue;
        }
        let absolute = absolutize(path);
        let relative = rel_string(path, root);
        batch.push((absolute, relative));
        if batch.len() == CLASSIFY_BATCH {
            super::checkpoint(cancelled)?;
            out.extend(classify_batch(&batch, cfg, &extra, &secrets, workers)?);
            batch.clear();
            super::checkpoint(cancelled)?;
        }
    }
    super::checkpoint(cancelled)?;
    if !batch.is_empty() {
        out.extend(classify_batch(&batch, cfg, &extra, &secrets, workers)?);
    }
    super::checkpoint(cancelled)?;
    Ok(out)
}

/// Batch work has a bounded number of candidates and threads. Joining
/// in chunk order preserves deterministic enumeration order.
fn classify_batch(
    batch: &[(PathBuf, String)],
    cfg: &ContextConfig,
    extra: &GlobSet,
    secrets: &GlobSet,
    workers: usize,
) -> Result<Vec<WalkedFile>> {
    let lease = WorkerLease::acquire(if batch.len() >= 32 {
        workers.saturating_sub(1)
    } else {
        0
    });
    let classify = |entries: &[(PathBuf, String)]| -> Vec<WalkedFile> {
        entries
            .iter()
            .map(|(absolute, relative)| classify_file(absolute, relative, cfg, extra, secrets))
            .collect()
    };
    if lease.0 == 0 {
        return Ok(classify(batch));
    }
    let chunk_size = batch.len().div_ceil(lease.0 + 1);
    std::thread::scope(|scope| {
        let mut chunks = batch.chunks(chunk_size);
        let first = chunks.next().expect("nonempty batch");
        let mut handles = Vec::new();
        for chunk in chunks {
            handles.push(scope.spawn(|| classify(chunk)));
        }
        let mut output = classify(first);
        let mut failed = false;
        for handle in handles {
            match handle.join() {
                Ok(files) => output.extend(files),
                Err(_) => failed = true,
            }
        }
        if failed {
            Err(WitError::Context(
                "file classification worker failed".into(),
            ))
        } else {
            Ok(output)
        }
    })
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
    // With `skip_secret_files = false` secret matching is disabled entirely.
    if cfg.skip_secret_files && secret_match(absolute, relative, secrets) {
        let bytes = std::fs::metadata(absolute)
            .map(|meta| meta.len())
            .unwrap_or(0);
        return sized(bytes, WalkStatus::Secret);
    }
    if matches(extra, &file_name(absolute), relative) {
        let bytes = std::fs::metadata(absolute)
            .map(|meta| meta.len())
            .unwrap_or(0);
        return sized(bytes, WalkStatus::Ignored);
    }

    let bytes = match std::fs::metadata(absolute) {
        Ok(meta) if meta.is_file() => meta.len(),
        // FIFOs, sockets and device nodes are not readable document files.
        Ok(meta) => return sized(meta.len(), WalkStatus::Unreadable),
        Err(_) => return sized(0, WalkStatus::Unreadable),
    };
    if bytes > cfg.max_file_bytes as u64 {
        return sized(bytes, WalkStatus::TooLarge);
    }
    match super::safe_file::open_regular(absolute, cfg.follow_symlinks) {
        Ok(file) => match head_contains_nul(file) {
            Ok(true) => sized(bytes, WalkStatus::Binary),
            Ok(false) => sized(bytes, WalkStatus::Text),
            Err(_) => sized(bytes, WalkStatus::Unreadable),
        },
        Err(_) => sized(bytes, WalkStatus::Unreadable),
    }
}

/// True when the file is secret: the link-side name/relative matches, or the
/// resolved target's file name or any ancestor directory name matches (a
/// followed `notes.txt -> ~/.ssh/id_rsa`), or an unresolved ancestor does
/// (a directly selected `~/.ssh/config`).
pub(super) fn secret_match(absolute: &Path, relative: &str, secrets: &GlobSet) -> bool {
    if matches(secrets, &file_name(absolute), relative) {
        return true;
    }
    if absolute.ancestors().skip(1).any(|ancestor| {
        let name = file_name(ancestor);
        !name.is_empty() && secrets.is_match(&name)
    }) {
        return true;
    }
    if let Ok(target) = std::fs::canonicalize(absolute)
        && secret_components(&target, secrets)
    {
        return true;
    }
    false
}

/// True when the selected root is itself secret-named or sits under (or
/// resolves into) a secret directory.
fn secret_root(root: &Path, secrets: &GlobSet) -> bool {
    if secret_components(root, secrets) {
        return true;
    }
    std::fs::canonicalize(root).is_ok_and(|target| secret_components(&target, secrets))
}

/// True when the file name or any ancestor directory name matches.
fn secret_components(path: &Path, secrets: &GlobSet) -> bool {
    path.components()
        .any(|component| secrets.is_match(component.as_os_str().to_string_lossy().as_ref()))
}

// Exact-key, one-slot cache: no filesystem metadata or file content.
type MatcherCache = Option<(Vec<String>, GlobSet)>;
static EXTRA_MATCHER: OnceLock<Mutex<MatcherCache>> = OnceLock::new();

pub(super) fn cached_extra_matcher(patterns: &[String]) -> Result<GlobSet> {
    let cache = EXTRA_MATCHER.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock()
        && let Some((key, matcher)) = guard.as_ref()
        && key == patterns
    {
        return Ok(matcher.clone());
    }
    let matcher = build_matcher(patterns)?;
    // Avoid retaining unusually large caller-supplied configurations.
    if patterns.len() <= 256
        && patterns.iter().map(String::len).sum::<usize>() <= 65_536
        && let Ok(mut guard) = cache.lock()
    {
        *guard = Some((patterns.to_vec(), matcher.clone()));
    }
    Ok(matcher)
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
pub(super) fn build_secret_matcher() -> Result<GlobSet> {
    static MATCHER: OnceLock<std::result::Result<GlobSet, String>> = OnceLock::new();
    MATCHER
        .get_or_init(|| compile_secret_matcher().map_err(|e| e.to_string()))
        .as_ref()
        .cloned()
        .map_err(|error| WitError::Context(error.clone()))
}

fn compile_secret_matcher() -> Result<GlobSet> {
    // Secret-name protection should not depend on the case sensitivity of
    // the current filesystem (e.g. .ENV on Windows).
    let mut builder = GlobSetBuilder::new();
    for pattern in SECRET_GLOBS {
        let glob = GlobBuilder::new(pattern)
            .case_insensitive(true)
            .build()
            .map_err(|err| WitError::Context(format!("invalid secret pattern: {err}")))?;
        builder.add(glob);
    }
    builder
        .build()
        .map_err(|err| WitError::Context(format!("failed to build secret matcher: {err}")))
}

/// True when `name` or `relative` matches the set.
pub(super) fn matches(set: &GlobSet, name: &str, relative: &str) -> bool {
    set.is_match(name) || set.is_match(relative)
}

/// True when `path` itself is a symlink (never follows).
pub(super) fn is_symlink(path: &Path) -> bool {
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
    let mut reader = file.take(SNIFF_LEN as u64);
    let mut buffer = [0_u8; SNIFF_LEN];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => return Ok(false),
            Ok(n) if buffer[..n].contains(&0) => return Ok(true),
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
            Err(err) => return Err(err),
        }
    }
}

/// Canonical target used to deduplicate regular and followed entries.
fn dedupe_key(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| absolutize(path))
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
    fn dot_ignore_is_respected_only_when_gitignore_is_enabled() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join(".ignore"), "hidden.txt\n").unwrap();
        fs::write(root.join("hidden.txt"), "dot-ignore rules apply\n").unwrap();
        fs::write(root.join("visible.txt"), "always visible\n").unwrap();

        let enabled = ContextConfig {
            use_gitignore: true,
            ..ContextConfig::default()
        };
        let result = walk(&[root.to_path_buf()], &enabled).unwrap();
        assert_eq!(
            status_of(&result, "hidden.txt"),
            None,
            "`.ignore` must prune when gitignore handling is enabled"
        );
        assert_eq!(status_of(&result, "visible.txt"), Some(WalkStatus::Text));
        // The `.ignore` file itself is still listed.
        assert_eq!(status_of(&result, ".ignore"), Some(WalkStatus::Text));

        let disabled = ContextConfig {
            use_gitignore: false,
            ..ContextConfig::default()
        };
        let result = walk(&[root.to_path_buf()], &disabled).unwrap();
        assert_eq!(
            status_of(&result, "hidden.txt"),
            Some(WalkStatus::Text),
            "`.ignore` must not prune when gitignore handling is disabled"
        );
        assert_eq!(status_of(&result, "visible.txt"), Some(WalkStatus::Text));
    }

    #[test]
    fn dot_ignore_in_a_parent_directory_is_disabled_too() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        fs::create_dir(&root).unwrap();
        // Parent `.ignore` rules must not survive `use_gitignore = false`.
        fs::write(dir.path().join(".ignore"), "parent-hidden.txt\n").unwrap();
        fs::write(root.join("parent-hidden.txt"), "visible when disabled\n").unwrap();

        let enabled = ContextConfig {
            use_gitignore: true,
            ..ContextConfig::default()
        };
        let result = walk(std::slice::from_ref(&root), &enabled).unwrap();
        assert_eq!(status_of(&result, "parent-hidden.txt"), None);

        let disabled = ContextConfig {
            use_gitignore: false,
            ..ContextConfig::default()
        };
        let result = walk(&[root], &disabled).unwrap();
        assert_eq!(
            status_of(&result, "parent-hidden.txt"),
            Some(WalkStatus::Text)
        );
    }

    #[test]
    fn root_attribution_maps_each_file_to_its_selected_root() {
        let dir = tempfile::tempdir().unwrap();
        let root_a = dir.path().join("a");
        let root_b = dir.path().join("b");
        fs::create_dir_all(&root_a).unwrap();
        fs::create_dir_all(&root_b).unwrap();
        fs::write(root_a.join("index.ts"), "a\n").unwrap();
        fs::write(root_b.join("index.ts"), "b\n").unwrap();

        let result = walk(&[root_a, root_b], &ContextConfig::default()).unwrap();
        let attribution = result.root_attribution();
        assert_eq!(attribution.len(), result.files.len());
        assert_eq!(
            attribution,
            vec![
                Some(RootAttribution {
                    root: 0,
                    is_root: false
                }),
                Some(RootAttribution {
                    root: 1,
                    is_root: false
                }),
            ]
        );

        // A directly selected file is attributed to its own root.
        let direct = dir.path().join("solo.txt");
        fs::write(&direct, "solo\n").unwrap();
        let result = walk(std::slice::from_ref(&direct), &ContextConfig::default()).unwrap();
        assert_eq!(
            result.root_attribution(),
            vec![Some(RootAttribution {
                root: 0,
                is_root: true
            })]
        );
    }

    #[test]
    fn bounded_parallel_classification_matches_sequential_and_rechecks_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let cfg = ContextConfig {
            max_file_bytes: 256,
            ..ContextConfig::default()
        };
        for i in 0..300 {
            fs::write(root.join(format!("file-{i:03}.txt")), b"fixture").unwrap();
        }
        fs::write(root.join(".ENV"), b"PRIVATE_FIXTURE").unwrap();
        fs::write(root.join("bin"), b"binary\0").unwrap();
        fs::write(root.join("big.txt"), vec![b'x'; 300]).unwrap();
        fs::create_dir(root.join("target")).unwrap();
        fs::write(root.join("target").join("ignored.txt"), b"ignored").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("file-000.txt"), root.join("alias.txt")).unwrap();
        let paths = [root.clone(), root.join("file-003.txt"), root.clone()];
        let a = walk_with_workers(&paths, &cfg, &|| false, 1).unwrap();
        let b = walk_with_workers(&paths, &cfg, &|| false, 4).unwrap();
        assert_eq!(a, b);
        assert_eq!(
            crate::assemble(&a, &cfg, None, 0).unwrap(),
            crate::assemble(&b, &cfg, None, 0).unwrap()
        );
        // The matcher may be reused, never the file classification or bytes.
        fs::write(root.join("file-000.txt"), b"\0").unwrap();
        let mut changed = cfg.clone();
        changed.extra_ignore.push("file-001.txt".to_string());
        let current = walk_with_workers(&paths, &changed, &|| false, 4).unwrap();
        assert_eq!(
            status_of(&current, "file-000.txt"),
            Some(WalkStatus::Binary)
        );
        assert_eq!(
            status_of(&current, "file-001.txt"),
            Some(WalkStatus::Ignored)
        );
        let original = walk_with_workers(&paths, &cfg, &|| false, 4).unwrap();
        assert_eq!(status_of(&original, "file-001.txt"), Some(WalkStatus::Text));
    }

    #[test]
    fn auxiliary_leases_never_overcommit() {
        std::thread::scope(|scope| {
            for _ in 0..16 {
                scope.spawn(|| {
                    for _ in 0..10 {
                        let lease = WorkerLease::acquire(MAX_AUX_WORKERS);
                        assert!(ACTIVE_AUX_WORKERS.load(Ordering::Relaxed) <= MAX_AUX_WORKERS);
                        std::thread::yield_now();
                        drop(lease);
                    }
                });
            }
        });
    }

    #[test]
    #[ignore = "controlled filesystem benchmark; run explicitly"]
    fn parallel_classification_benchmark() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        for group in 0..20 {
            let sub = root.join(format!("module-{group:02}"));
            fs::create_dir(&sub).unwrap();
            for file in 0..128 {
                fs::write(
                    sub.join(format!("file-{file:03}.rs")),
                    "fn sample() {}\n".repeat(24),
                )
                .unwrap();
            }
        }
        let paths = [root];
        let cfg = ContextConfig::default();
        let mut sequential = Vec::new();
        let mut parallel = Vec::new();
        for i in 0..3 {
            let run = |workers| {
                let started = std::time::Instant::now();
                let result = walk_with_workers(&paths, &cfg, &|| false, workers).unwrap();
                (started.elapsed().as_micros(), result)
            };
            let ((a, reference), (b, accelerated)) = if i % 2 == 0 {
                let a = run(1);
                let b = run(4);
                (a, b)
            } else {
                let b = run(4);
                let a = run(1);
                (a, b)
            };
            assert_eq!(reference, accelerated);
            assert_eq!(reference.files.len(), 2560);
            sequential.push(a);
            parallel.push(b);
        }
        sequential.sort_unstable();
        parallel.sort_unstable();
        eprintln!(
            "files=2560 sequential_median_us={} parallel_median_us={}",
            sequential[1], parallel[1]
        );
    }

    #[test]
    fn indexed_attribution_matches_reference_for_nested_and_duplicate_roots() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let roots = vec![
            root.join("a"),
            root.to_path_buf(),
            root.join("a"),
            root.join("a/b"),
            root.join("a/b/file.txt"),
            root.join("unrelated"),
        ];
        let files = [
            (root.join("a/b/file.txt"), "a/b/file.txt".to_string()),
            (root.join("a/b/other.txt"), "a/b/other.txt".to_string()),
            (root.join("a/b/other.txt"), "other.txt".to_string()),
            (root.join("a/b/other.txt"), "mismatch.txt".to_string()),
            (root.join("missing.txt"), "missing.txt".to_string()),
            (root.join("a/file.txt"), "file.txt".to_string()),
            (
                root.join("a/file.txt"),
                root.join("a/file.txt").to_string_lossy().into_owned(),
            ),
            (root.join("a/file.txt"), "../a/file.txt".to_string()),
        ]
        .into_iter()
        .map(|(absolute, relative)| WalkedFile {
            absolute,
            relative,
            bytes: 0,
            status: WalkStatus::Text,
        })
        .collect();
        let result = WalkResult { roots, files };
        let expected: Vec<_> = result
            .files
            .iter()
            .map(|f| attribute(&result.roots, &f.absolute, &f.relative))
            .collect();
        assert_eq!(result.root_attribution(), expected);
    }

    #[test]
    #[ignore = "controlled attribution benchmark; run explicitly"]
    fn indexed_attribution_large_selection_matches_reference() {
        let dir = tempfile::tempdir().unwrap();
        let roots: Vec<_> = (0..1000)
            .map(|n| dir.path().join(format!("root-{n:04}")))
            .collect();
        let files = (0..5000)
            .map(|n| WalkedFile {
                absolute: roots[n % roots.len()].join(format!("file-{n}.txt")),
                relative: format!("file-{n}.txt"),
                bytes: 1,
                status: WalkStatus::Text,
            })
            .collect();
        let result = WalkResult { roots, files };
        let mut reference_times = Vec::new();
        let mut indexed_times = Vec::new();
        for _ in 0..3 {
            let start = std::time::Instant::now();
            let reference: Vec<_> = result
                .files
                .iter()
                .map(|f| attribute(&result.roots, &f.absolute, &f.relative))
                .collect();
            reference_times.push(start.elapsed().as_micros());
            let start = std::time::Instant::now();
            let indexed = result.root_attribution();
            indexed_times.push(start.elapsed().as_micros());
            assert_eq!(indexed, reference);
        }
        reference_times.sort_unstable();
        indexed_times.sort_unstable();
        eprintln!(
            "roots={} files={} reference_median_us={} indexed_median_us={}",
            result.roots.len(),
            result.files.len(),
            reference_times[1],
            indexed_times[1]
        );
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

    #[cfg(unix)]
    #[test]
    fn symlink_and_target_both_survive_regardless_of_selection_order() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        fs::write(root.join("real.txt"), "real\n").unwrap();
        symlink(root.join("real.txt"), root.join("link.txt")).unwrap();

        let disabled = ContextConfig {
            follow_symlinks: false,
            ..ContextConfig::default()
        };
        let from_root = walk(std::slice::from_ref(&root), &disabled).unwrap();
        assert_eq!(status_of(&from_root, "link.txt"), Some(WalkStatus::Symlink));
        assert_eq!(status_of(&from_root, "real.txt"), Some(WalkStatus::Text));

        // Selection order must not decide which entry survives.
        let link_first = walk(&[root.join("link.txt"), root.join("real.txt")], &disabled).unwrap();
        let real_first = walk(&[root.join("real.txt"), root.join("link.txt")], &disabled).unwrap();
        assert_eq!(link_first.files, real_first.files);
        assert_eq!(
            status_of(&link_first, "link.txt"),
            Some(WalkStatus::Symlink)
        );
        assert_eq!(status_of(&link_first, "real.txt"), Some(WalkStatus::Text));
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_ignored_and_secret_directories_are_pruned_when_following() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        fs::create_dir(root.join("real-src")).unwrap();
        fs::write(root.join("real-src").join("inner.txt"), "inner\n").unwrap();
        fs::create_dir(root.join("ssh-src")).unwrap();
        fs::write(root.join("ssh-src").join("config"), "Host x\n").unwrap();
        // Link names match the prune globs (`target` is a default
        // extra-ignore; `.ssh` is a secret glob).
        symlink(root.join("real-src"), root.join("target")).unwrap();
        symlink(root.join("ssh-src"), root.join(".ssh")).unwrap();

        let enabled = ContextConfig {
            follow_symlinks: true,
            ..ContextConfig::default()
        };
        let result = walk(std::slice::from_ref(&root), &enabled).unwrap();
        for walked in &result.files {
            let rel = walked.relative.as_str();
            assert!(
                !rel.starts_with("target/") && rel != "target",
                "followed `target` symlink must be pruned; got {rel}"
            );
            assert!(
                !rel.starts_with(".ssh/") && rel != ".ssh",
                "followed `.ssh` symlink must be pruned; got {rel}"
            );
        }
        assert_eq!(
            status_of(&result, "real-src/inner.txt"),
            Some(WalkStatus::Text)
        );

        let disabled = ContextConfig {
            follow_symlinks: false,
            ..ContextConfig::default()
        };
        let result = walk(std::slice::from_ref(&root), &disabled).unwrap();
        assert_eq!(status_of(&result, "target"), Some(WalkStatus::Symlink));
        assert_eq!(status_of(&result, ".ssh"), Some(WalkStatus::Symlink));
    }

    #[cfg(unix)]
    #[test]
    fn link_to_secret_target_is_secret_when_following() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let outside = tempfile::tempdir().unwrap();
        fs::create_dir(outside.path().join(".ssh")).unwrap();
        fs::write(outside.path().join("id_rsa"), "fake-key\n").unwrap();
        fs::write(outside.path().join(".ssh").join("config"), "Host x\n").unwrap();
        // Target file name matches (`id_rsa`) and target ancestor matches
        // (`.ssh`), while neither link name does.
        symlink(outside.path().join("id_rsa"), root.join("keylink")).unwrap();
        symlink(
            outside.path().join(".ssh").join("config"),
            root.join("agent"),
        )
        .unwrap();

        let enabled = ContextConfig {
            follow_symlinks: true,
            ..ContextConfig::default()
        };
        let result = walk(std::slice::from_ref(&root), &enabled).unwrap();
        assert_eq!(status_of(&result, "keylink"), Some(WalkStatus::Secret));
        assert_eq!(status_of(&result, "agent"), Some(WalkStatus::Secret));

        let disabled = ContextConfig {
            follow_symlinks: false,
            ..ContextConfig::default()
        };
        let result = walk(std::slice::from_ref(&root), &disabled).unwrap();
        assert_eq!(status_of(&result, "keylink"), Some(WalkStatus::Symlink));
        assert_eq!(status_of(&result, "agent"), Some(WalkStatus::Symlink));
    }

    #[test]
    fn explicit_secret_directory_yields_no_files() {
        let dir = tempfile::tempdir().unwrap();
        let ssh = dir.path().join(".ssh");
        fs::create_dir(&ssh).unwrap();
        fs::write(ssh.join("config"), "Host example\n").unwrap();

        let cfg = ContextConfig::default();
        assert!(cfg.skip_secret_files);
        let result = walk(std::slice::from_ref(&ssh), &cfg).unwrap();
        assert_eq!(result.roots, vec![ssh]);
        assert!(
            result.files.is_empty(),
            "explicit .ssh selection must yield no files; got: {:?}",
            result
                .files
                .iter()
                .map(|file| &file.relative)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn explicit_file_under_secret_ancestor_is_secret() {
        let dir = tempfile::tempdir().unwrap();
        let ssh = dir.path().join(".ssh");
        fs::create_dir(&ssh).unwrap();
        let file = ssh.join("config");
        fs::write(&file, "Host example\n").unwrap();

        let cfg = ContextConfig::default();
        assert!(cfg.skip_secret_files);
        let result = walk(std::slice::from_ref(&file), &cfg).unwrap();
        assert_eq!(result.files.len(), 1);
        assert_eq!(result.files[0].relative, "config");
        assert_eq!(result.files[0].status, WalkStatus::Secret);
    }

    #[test]
    fn skip_secret_files_false_lists_secret_paths_as_text() {
        let dir = tempfile::tempdir().unwrap();
        let ssh = dir.path().join(".ssh");
        fs::create_dir(&ssh).unwrap();
        fs::write(ssh.join("config"), "Host example\n").unwrap();
        fs::write(dir.path().join(".env"), "SECRET=1\n").unwrap();

        let cfg = ContextConfig {
            skip_secret_files: false,
            ..ContextConfig::default()
        };
        // Secret matching is disabled entirely: directory, file under a
        // secret ancestor, and secret-named file are all listed as Text.
        let from_dir = walk(std::slice::from_ref(&ssh), &cfg).unwrap();
        assert_eq!(status_of(&from_dir, "config"), Some(WalkStatus::Text));

        let from_file = walk(std::slice::from_ref(&ssh.join("config")), &cfg).unwrap();
        assert_eq!(status_of(&from_file, "config"), Some(WalkStatus::Text));

        let env = walk(std::slice::from_ref(&dir.path().join(".env")), &cfg).unwrap();
        assert_eq!(status_of(&env, ".env"), Some(WalkStatus::Text));
    }
}
