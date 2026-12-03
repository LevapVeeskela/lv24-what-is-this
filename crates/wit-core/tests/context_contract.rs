//! Independent contract tests for Task 9: context walking and file classification.
//!
//! Written from `task-9-brief.md`, not from the implementation. The exact
//! interfaces under test are: `walk(paths: &[PathBuf], cfg: &ContextConfig)
//! -> Result<WalkResult>`, `WalkResult { roots, files }`, `WalkedFile {
//! absolute, relative, bytes, status }`, and `WalkStatus { Text, Binary,
//! TooLarge, Secret, Ignored, Symlink, Unreadable }`.
//!
//! Assumptions (also recorded in `task-9-b-report.md`):
//! - `WalkStatus` is compared with `matches!` (no `PartialEq` required).
//! - `WalkedFile.bytes` is the on-disk file size for classified files.
//! - `relative` uses `/` separators; assertions normalize `\` to `/` so they
//!   hold on Windows and unix regardless of which separator the walker emits.
//! - The gitignore test creates an empty `.git/` marker dir next to
//!   `.gitignore` so the `ignore` crate honors the ignore file even if the
//!   walker leaves `WalkBuilder::require_git` at its default (`true`).
//!   `.git` itself is pruned via the default `extra_ignore` entry.
//! - `.ssh/` is pruned as a secret directory (its contents are not walked or
//!   listed), per the brief's "prune directories" semantics.

use std::fs;
use std::path::PathBuf;

use wit_core::{ContextConfig, WalkResult, WalkStatus, WalkedFile, WitError, walk};

/// Small `max_file_bytes` so the `TooLarge` case needs only a tiny fixture.
fn test_config(extra_ignore: &[&str]) -> ContextConfig {
    ContextConfig {
        max_file_bytes: 64,
        max_total_bytes: 1_048_576,
        max_files: 500,
        max_context_tokens: None,
        use_gitignore: true,
        follow_symlinks: false,
        skip_secret_files: true,
        extra_ignore: extra_ignore.iter().map(|s| s.to_string()).collect(),
    }
}

fn default_ignores_plus(extra: &[&'static str]) -> Vec<&'static str> {
    let mut out = vec![".git", "node_modules", ".venv", "target", "dist", "build"];
    out.extend_from_slice(extra);
    out
}

/// Separator-insensitive `relative` for cross-platform assertions.
fn norm(rel: &str) -> String {
    rel.replace('\\', "/")
}

fn by_relative<'a>(result: &'a WalkResult, rel: &str) -> &'a WalkedFile {
    result
        .files
        .iter()
        .find(|f| norm(&f.relative) == rel)
        .unwrap_or_else(|| panic!("expected a walked file with relative == {rel:?}"))
}

fn assert_absent(result: &WalkResult, needle: &str) {
    assert!(
        result
            .files
            .iter()
            .all(|f| !norm(&f.relative).contains(needle)),
        "no walked file may contain {needle:?}; got: {:?}",
        result.files.iter().map(|f| &f.relative).collect::<Vec<_>>()
    );
}

#[test]
fn classifies_text_binary_large_secret_and_ignored_files() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    fs::write(root.join("a.txt"), "hello text\n").unwrap();
    fs::write(root.join("bin.dat"), b"ab\0cd").unwrap();
    fs::write(root.join("big.txt"), vec![b'x'; 200]).unwrap();
    fs::write(root.join(".env"), "SECRET=1\n").unwrap();
    fs::write(root.join("debug.log"), "log line\n").unwrap();
    fs::create_dir_all(root.join("target")).unwrap();
    fs::write(root.join("target").join("out.txt"), "built\n").unwrap();

    let cfg = test_config(&default_ignores_plus(&["*.log"]));
    let result = walk(std::slice::from_ref(&root), &cfg).unwrap();

    let text = by_relative(&result, "a.txt");
    assert!(
        matches!(text.status, WalkStatus::Text),
        "a.txt must be Text"
    );
    assert_eq!(text.bytes, "hello text\n".len() as u64);
    assert_eq!(text.absolute, root.join("a.txt"));

    let binary = by_relative(&result, "bin.dat");
    assert!(
        matches!(binary.status, WalkStatus::Binary),
        "NUL byte must classify as Binary"
    );

    let large = by_relative(&result, "big.txt");
    assert!(
        matches!(large.status, WalkStatus::TooLarge),
        "file over max_file_bytes must be TooLarge"
    );

    let secret = by_relative(&result, ".env");
    assert!(
        matches!(secret.status, WalkStatus::Secret),
        ".env must be Secret"
    );

    let ignored = by_relative(&result, "debug.log");
    assert!(
        matches!(ignored.status, WalkStatus::Ignored),
        "debug.log matching extra_ignore must be Ignored"
    );

    // The pruned `target/` directory is not walked: its file is absent.
    assert_absent(&result, "out.txt");
}

#[test]
fn extra_ignore_and_secret_directories_are_pruned_not_listed() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    fs::create_dir_all(root.join("target")).unwrap();
    fs::write(root.join("target").join("out.txt"), "built\n").unwrap();
    fs::create_dir_all(root.join(".ssh")).unwrap();
    fs::write(root.join(".ssh").join("id_rsa"), "fake-key\n").unwrap();
    fs::write(root.join("kept.txt"), "keep me\n").unwrap();

    let cfg = test_config(&default_ignores_plus(&[]));
    let result = walk(std::slice::from_ref(&root), &cfg).unwrap();

    assert_absent(&result, "out.txt");
    assert_absent(&result, "id_rsa");
    let kept = by_relative(&result, "kept.txt");
    assert!(matches!(kept.status, WalkStatus::Text));
}

#[test]
fn gitignore_is_respected_and_can_be_disabled() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    // Marker so gitignore rules apply even if the walker keeps the `ignore`
    // crate's default `require_git(true)`. `.git` is pruned via extra_ignore.
    fs::create_dir_all(root.join(".git")).unwrap();
    fs::write(root.join(".gitignore"), "ignored.txt\n").unwrap();
    fs::write(root.join("ignored.txt"), "ignore me\n").unwrap();
    fs::write(root.join("kept.txt"), "keep me\n").unwrap();

    let mut enabled = test_config(&default_ignores_plus(&[]));
    enabled.use_gitignore = true;
    let respected = walk(std::slice::from_ref(&root), &enabled).unwrap();
    assert_absent(&respected, "ignored.txt");
    assert!(matches!(
        by_relative(&respected, "kept.txt").status,
        WalkStatus::Text
    ));

    let mut disabled = test_config(&default_ignores_plus(&[]));
    disabled.use_gitignore = false;
    let listed = walk(std::slice::from_ref(&root), &disabled).unwrap();
    let file = by_relative(&listed, "ignored.txt");
    assert!(
        matches!(file.status, WalkStatus::Text),
        "with use_gitignore=false, ignored.txt must be listed as Text"
    );
}

#[test]
fn missing_path_is_an_error_with_the_path_in_the_message() {
    let tmp = tempfile::tempdir().unwrap();
    let missing = tmp.path().join("does-not-exist.txt");
    let cfg = test_config(&default_ignores_plus(&[]));

    let err = walk(std::slice::from_ref(&missing), &cfg).expect_err("missing path must fail");
    match &err {
        WitError::Context(msg) => assert!(
            msg.contains(&*missing.to_string_lossy()),
            "Context error must name the missing path; got: {msg}"
        ),
        other => panic!("expected WitError::Context, got: {other:?}"),
    }
}

#[test]
fn non_ascii_and_spaces_in_paths_are_preserved() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let dir = root.join("папка с пробелом");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("файл.txt"), "привет\n").unwrap();

    let cfg = test_config(&default_ignores_plus(&[]));
    let result = walk(std::slice::from_ref(&root), &cfg).unwrap();

    let file = by_relative(&result, "папка с пробелом/файл.txt");
    assert!(matches!(file.status, WalkStatus::Text));
    assert_eq!(file.absolute, dir.join("файл.txt"));
    // The raw (non-normalized) relative still carries the exact file name.
    assert!(
        file.relative.ends_with("файл.txt"),
        "relative must preserve the file name; got: {}",
        file.relative
    );
}

#[cfg(unix)]
#[test]
fn symlinks_are_skipped_unless_enabled() {
    use std::os::unix::fs::symlink;

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    fs::write(root.join("real.txt"), "real content\n").unwrap();
    symlink(root.join("real.txt"), root.join("link.txt")).unwrap();

    let mut skipped = test_config(&default_ignores_plus(&[]));
    skipped.follow_symlinks = false;
    let result = walk(std::slice::from_ref(&root), &skipped).unwrap();
    let link = by_relative(&result, "link.txt");
    assert!(
        matches!(link.status, WalkStatus::Symlink),
        "symlink must be Symlink when follow_symlinks=false"
    );

    let mut followed = test_config(&default_ignores_plus(&[]));
    followed.follow_symlinks = true;
    let result = walk(std::slice::from_ref(&root), &followed).unwrap();
    let link = by_relative(&result, "link.txt");
    assert!(
        matches!(link.status, WalkStatus::Text),
        "followed symlink must classify as the Text target"
    );
}

#[test]
fn selecting_the_same_file_twice_yields_a_single_entry() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let file = root.join("a.txt");
    fs::write(&file, "hello\n").unwrap();

    let cfg = test_config(&default_ignores_plus(&[]));
    let result = walk(&[file.clone(), file.clone()], &cfg).unwrap();
    assert_eq!(
        result.files.len(),
        1,
        "duplicate selections must deduplicate to one entry"
    );
    assert_eq!(norm(&result.files[0].relative), "a.txt");

    // Root + explicit path overlap also deduplicates.
    let result = walk(&[root.clone(), file.clone()], &cfg).unwrap();
    assert_eq!(
        result.files.len(),
        1,
        "root + explicit file overlap must deduplicate to one entry"
    );
}

#[test]
fn files_are_sorted_by_relative_path_case_sensitively() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    for name in ["b.txt", "a.txt", "Z.txt"] {
        fs::write(root.join(name), "x\n").unwrap();
    }

    let cfg = test_config(&default_ignores_plus(&[]));
    let result = walk(std::slice::from_ref(&root), &cfg).unwrap();
    let rels: Vec<String> = result.files.iter().map(|f| norm(&f.relative)).collect();
    // Byte order, not case-folded order: 'Z' (0x5A) < 'a' (0x61) < 'b'.
    assert_eq!(rels, vec!["Z.txt", "a.txt", "b.txt"]);
}

#[test]
fn multiple_roots_use_per_root_relative_paths_and_single_file_uses_file_name() {
    let tmp = tempfile::tempdir().unwrap();
    let root_a = tmp.path().join("proj-a");
    let root_b = tmp.path().join("proj-b");
    fs::create_dir_all(root_a.join("sub")).unwrap();
    fs::create_dir_all(&root_b).unwrap();
    fs::write(root_a.join("sub").join("deep.txt"), "deep\n").unwrap();
    fs::write(root_b.join("top.txt"), "top\n").unwrap();

    let cfg = test_config(&default_ignores_plus(&[]));
    let result = walk(&[root_a.clone(), root_b.clone()], &cfg).unwrap();

    let deep = by_relative(&result, "sub/deep.txt");
    assert_eq!(deep.absolute, root_a.join("sub").join("deep.txt"));
    let top = by_relative(&result, "top.txt");
    assert_eq!(top.absolute, root_b.join("top.txt"));

    // A single selected file uses its file name as the relative path.
    let single = root_b.join("top.txt");
    let result = walk(std::slice::from_ref(&single), &cfg).unwrap();
    assert_eq!(result.files.len(), 1);
    assert_eq!(norm(&result.files[0].relative), "top.txt");
    assert_eq!(result.files[0].absolute, single);
}

#[test]
fn roots_preserve_the_selected_roots() {
    let tmp = tempfile::tempdir().unwrap();
    let root_a = tmp.path().join("proj-a");
    let root_b = tmp.path().join("proj-b");
    fs::create_dir_all(&root_a).unwrap();
    fs::create_dir_all(&root_b).unwrap();

    let cfg = test_config(&default_ignores_plus(&[]));
    let wanted: Vec<PathBuf> = vec![root_a.clone(), root_b.clone()];
    let result = walk(&wanted, &cfg).unwrap();
    assert_eq!(result.roots, wanted);
}

#[cfg(unix)]
#[test]
fn symlink_and_target_are_both_listed_when_not_followed() {
    use std::os::unix::fs::symlink;

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    fs::write(root.join("real.txt"), "real content\n").unwrap();
    symlink(root.join("real.txt"), root.join("link.txt")).unwrap();

    let cfg = test_config(&default_ignores_plus(&[]));
    let result = walk(std::slice::from_ref(&root), &cfg).unwrap();

    // Order-independent: both entries must be present with their own status.
    let real = by_relative(&result, "real.txt");
    assert!(
        matches!(real.status, WalkStatus::Text),
        "symlink target must be Text"
    );
    let link = by_relative(&result, "link.txt");
    assert!(
        matches!(link.status, WalkStatus::Symlink),
        "link.txt must be Symlink when follow_symlinks=false"
    );
}

#[cfg(unix)]
#[test]
fn followed_symlinked_ignored_directory_is_pruned() {
    use std::os::unix::fs::symlink;

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    fs::create_dir_all(root.join("real-dir")).unwrap();
    fs::write(root.join("real-dir").join("inner.txt"), "inner\n").unwrap();
    symlink(root.join("real-dir"), root.join("target")).unwrap();

    let mut cfg = test_config(&default_ignores_plus(&["target"]));
    cfg.follow_symlinks = true;
    let result = walk(std::slice::from_ref(&root), &cfg).unwrap();

    // Nothing may be listed through the ignored `target` symlink path.
    assert!(
        result
            .files
            .iter()
            .all(|f| norm(&f.relative) != "target" && !norm(&f.relative).starts_with("target/")),
        "followed symlinked ignored dir must be pruned; got: {:?}",
        result.files.iter().map(|f| &f.relative).collect::<Vec<_>>()
    );
    // Sanity: the real directory itself is still walked.
    let inner = by_relative(&result, "real-dir/inner.txt");
    assert!(matches!(inner.status, WalkStatus::Text));
}

#[cfg(unix)]
#[test]
fn followed_symlink_to_secret_target_is_secret() {
    use std::os::unix::fs::symlink;

    // Secret target lives OUTSIDE the walked root so the followed link and
    // the target do not canonicalize to the same entry and collapse in
    // dedupe (which keys followed entries by canonical target).
    let outside = tempfile::tempdir().unwrap();
    let secret_target = outside.path().join("id_rsa");
    fs::write(&secret_target, "fake-private-key\n").unwrap();

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    symlink(&secret_target, root.join("notes.txt")).unwrap();

    let mut cfg = test_config(&default_ignores_plus(&[]));
    cfg.follow_symlinks = true;
    let result = walk(std::slice::from_ref(&root), &cfg).unwrap();

    let notes = by_relative(&result, "notes.txt");
    assert!(
        matches!(notes.status, WalkStatus::Secret),
        "symlink resolving to a secret target must be Secret, not Text"
    );
}

#[test]
fn explicit_secret_directory_yields_no_files() {
    let tmp = tempfile::tempdir().unwrap();
    let ssh = tmp.path().join(".ssh");
    fs::create_dir_all(&ssh).unwrap();
    fs::write(ssh.join("config"), "Host example\n").unwrap();

    let cfg = test_config(&default_ignores_plus(&[]));
    assert!(cfg.skip_secret_files);
    let result = walk(std::slice::from_ref(&ssh), &cfg).unwrap();
    assert_eq!(result.roots, vec![ssh.clone()]);
    assert!(
        result.files.is_empty(),
        "explicit .ssh selection must yield no files; got: {:?}",
        result.files.iter().map(|f| &f.relative).collect::<Vec<_>>()
    );
}

#[test]
fn explicit_secret_file_is_secret() {
    let tmp = tempfile::tempdir().unwrap();
    let ssh = tmp.path().join(".ssh");
    fs::create_dir_all(&ssh).unwrap();
    let file = ssh.join("config");
    fs::write(&file, "Host example\n").unwrap();

    let cfg = test_config(&default_ignores_plus(&[]));
    assert!(cfg.skip_secret_files);
    let result = walk(std::slice::from_ref(&file), &cfg).unwrap();
    assert_eq!(result.files.len(), 1);
    assert_eq!(norm(&result.files[0].relative), "config");
    assert!(
        matches!(result.files[0].status, WalkStatus::Secret),
        "directly selected secret file must be Secret"
    );
}

#[test]
fn skip_secret_files_false_includes_secret_files() {
    let tmp = tempfile::tempdir().unwrap();
    let ssh = tmp.path().join(".ssh");
    fs::create_dir_all(&ssh).unwrap();
    let file = ssh.join("config");
    fs::write(&file, "Host example\n").unwrap();

    let mut cfg = test_config(&default_ignores_plus(&[]));
    cfg.skip_secret_files = false;
    let result = walk(std::slice::from_ref(&file), &cfg).unwrap();
    assert_eq!(result.files.len(), 1);
    assert!(
        matches!(result.files[0].status, WalkStatus::Text),
        "with skip_secret_files=false the opt-out must be honored (Text)"
    );
}

#[test]
fn secret_filename_table_is_classified_secret() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    // File-shaped entries from the spec secret-glob list.
    let names = [
        ".env",
        ".env.local",
        "cert.pem",
        "key.key",
        "bundle.p12",
        "bundle.pfx",
        "id_rsa",
        "id_ed25519",
        ".npmrc",
        ".pypirc",
        "credentials",
    ];
    for name in names {
        fs::write(root.join(name), "sensitive\n").unwrap();
    }

    let cfg = test_config(&default_ignores_plus(&[]));
    assert!(cfg.skip_secret_files);
    let result = walk(std::slice::from_ref(&root), &cfg).unwrap();
    assert_eq!(
        result.files.len(),
        names.len(),
        "every secret-named file must be listed (as Secret), got: {:?}",
        result.files.iter().map(|f| &f.relative).collect::<Vec<_>>()
    );
    for name in names {
        let file = by_relative(&result, name);
        assert!(
            matches!(file.status, WalkStatus::Secret),
            "{name} must be Secret"
        );
    }
}

#[cfg(unix)]
#[test]
fn special_files_are_listed_without_opening_them() {
    use std::os::unix::net::UnixListener;

    let tmp = tempfile::tempdir().unwrap();
    let socket = tmp.path().join("socket");
    let _listener = UnixListener::bind(&socket).unwrap();
    let cfg = test_config(&[]);
    let direct = walk(std::slice::from_ref(&socket), &cfg).unwrap();
    assert_eq!(direct.files.len(), 1);
    assert_eq!(direct.files[0].status, WalkStatus::Unreadable);
    let directory = walk(&[tmp.path().to_path_buf()], &cfg).unwrap();
    assert_eq!(
        by_relative(&directory, "socket").status,
        WalkStatus::Unreadable
    );
}

#[test]
fn secret_names_are_case_insensitive_on_every_platform() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join(".ENV.PRODUCTION"), "TEST_VALUE").unwrap();
    fs::write(tmp.path().join("private.PEM"), "TEST_VALUE").unwrap();
    fs::create_dir(tmp.path().join(".SSH")).unwrap();
    fs::write(tmp.path().join(".SSH").join("config"), "TEST_VALUE").unwrap();
    let cfg = test_config(&[]);
    let result = walk(&[tmp.path().to_path_buf()], &cfg).unwrap();
    assert_eq!(
        by_relative(&result, ".ENV.PRODUCTION").status,
        WalkStatus::Secret
    );
    assert_eq!(
        by_relative(&result, "private.PEM").status,
        WalkStatus::Secret
    );
    assert_absent(&result, ".SSH/");
}

#[test]
fn repeated_identical_roots_keep_manifest_but_not_duplicate_files() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("a.txt"), "hello").unwrap();
    let root = tmp.path().to_path_buf();
    let result = walk(&[root.clone(), root.clone()], &test_config(&[])).unwrap();
    assert_eq!(result.roots, vec![root.clone(), root]);
    assert_eq!(result.files.len(), 1);
}

#[cfg(unix)]
#[test]
fn followed_directory_alias_to_secret_tree_is_pruned() {
    let tmp = tempfile::tempdir().unwrap();
    let secret = tmp.path().join(".ssh");
    fs::create_dir(&secret).unwrap();
    fs::write(secret.join("private-config"), "TEST_VALUE").unwrap();
    std::os::unix::fs::symlink(&secret, tmp.path().join("alias")).unwrap();
    fs::write(tmp.path().join("safe.txt"), "safe").unwrap();
    let cfg = ContextConfig {
        follow_symlinks: true,
        ..test_config(&[])
    };
    let result = walk(&[tmp.path().to_path_buf()], &cfg).unwrap();
    assert_eq!(result.files.len(), 1);
    assert_eq!(by_relative(&result, "safe.txt").status, WalkStatus::Text);
}
