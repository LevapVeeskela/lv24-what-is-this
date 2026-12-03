//! Independent contract tests for Task 10: context budget, tree rendering,
//! and prompt assembly.
//!
//! Written from `task-10-brief.md`, not from the implementation. The exact
//! interfaces under test are: `effective_byte_budget(cfg, context_window,
//! max_output_tokens) -> usize`, `estimate_tokens(bytes) -> usize`,
//! `assemble(walk, cfg, context_window, max_output_tokens)
//! -> Result<ContextBundle>`, `ContextBundle { text, files, tree,
//! total_bytes, estimated_tokens, truncated }`, `ContextFile { path, bytes,
//! included_bytes, status }`, and `ContextFileStatus { Included, Truncated,
//! Skipped(SkipReason) }` with `SkipReason { Binary, TooLarge, Secret,
//! Ignored, Symlink, Unreadable, Budget }`.
//!
//! Assumptions (also recorded in `task-10-b-report.md`):
//! - `walk` takes `&[PathBuf]` (as in the Task 9 contract tests) and
//!   `assemble` takes `(&WalkResult, &ContextConfig, Option<u32>, u32)`.
//! - `ContextFile.path` is the relative path; assertions normalize `\` to
//!   `/` so they hold on Windows and unix.
//! - `total_bytes` is the byte length of `text`; `estimated_tokens` equals
//!   `estimate_tokens(total_bytes)`.
//! - Reason strings in the tree are `(skipped: binary|secret|ignored)` (given
//!   verbatim in the brief); other reasons are only asserted to contain
//!   `skipped:`.
//! - For the truncation marker, containment plus end-of-content placement is
//!   asserted rather than a strict `ends_with` on the whole bundle, because
//!   the brief does not specify whether the closing fence follows the marker.
//! - Invalid UTF-8 without NUL bytes is expected to walk as `Text` (NUL-based
//!   binary detection, per the Task 9 contract tests) and assemble lossily.

use std::fs;
use std::path::PathBuf;

use wit_core::{
    ContextBundle, ContextConfig, ContextFile, ContextFileStatus, SkipReason, WalkResult,
    WalkStatus, WalkedFile, WitError, assemble, effective_byte_budget, estimate_tokens, walk,
};

/// Generous budgets; `use_gitignore = false` so no `.git/` marker games are
/// needed in fixtures.
fn base_config() -> ContextConfig {
    ContextConfig {
        use_gitignore: false,
        ..ContextConfig::default()
    }
}

/// Separator-insensitive path comparison for cross-platform assertions.
fn norm(path: &str) -> String {
    path.replace('\\', "/")
}

fn find_file<'a>(bundle: &'a ContextBundle, name: &str) -> &'a ContextFile {
    bundle
        .files
        .iter()
        .find(|f| norm(&f.path).ends_with(name))
        .unwrap_or_else(|| panic!("expected a bundled file ending with {name:?}"))
}

fn walk_one(root: &PathBuf, cfg: &ContextConfig) -> wit_core::WalkResult {
    walk(std::slice::from_ref(root), cfg).unwrap()
}

#[test]
fn token_budget_wins_over_the_byte_cap() {
    let cfg = ContextConfig::default();
    assert_eq!(
        effective_byte_budget(&cfg, Some(32_768), 4_096),
        (32_768 - 4_096 - 1_024) * 3
    );
    assert_eq!(
        effective_byte_budget(&cfg, Some(8_000), 4_096),
        (8_000 - 4_096 - 1_024) * 3
    );
    assert_eq!(
        effective_byte_budget(&cfg, None, 4_096),
        cfg.max_total_bytes
    );
    assert_eq!(effective_byte_budget(&cfg, Some(1_000), 4_096), 0);
}

#[test]
fn token_estimate_is_conservative() {
    assert_eq!(estimate_tokens(0), 0);
    assert_eq!(estimate_tokens(1), 1);
    assert_eq!(estimate_tokens(3), 1);
    assert_eq!(estimate_tokens(4), 2);
}

#[test]
fn effective_budget_min_caps_at_max_total_bytes() {
    let cfg = ContextConfig::default();
    // A huge window overshoots the byte cap and is clamped to it.
    assert_eq!(
        effective_byte_budget(&cfg, Some(u32::MAX), 4_096),
        cfg.max_total_bytes
    );
    assert_eq!(
        effective_byte_budget(&cfg, Some(400_000), 4_096),
        cfg.max_total_bytes
    );
    // A modest window stays below the cap and uses the token math.
    assert_eq!(
        effective_byte_budget(&cfg, Some(100_000), 4_096),
        (100_000 - 4_096 - 1_024) * 3
    );
    // A window smaller than the reserve saturates to zero.
    assert_eq!(effective_byte_budget(&cfg, Some(1_000), 4_096), 0);
}

#[test]
fn user_token_cap_tightens_the_provider_budget() {
    // A user cap smaller than the provider window wins.
    let mut cfg = base_config();
    cfg.max_context_tokens = Some(8_192);
    assert_eq!(effective_byte_budget(&cfg, Some(128_000), 4_096), 8_192 * 3);
    assert_eq!(
        effective_byte_budget(&cfg, None, 4_096),
        8_192 * 3,
        "the cap also applies when the provider window is unknown"
    );

    // A cap larger than the provider window cannot raise the budget.
    cfg.max_context_tokens = Some(1_000_000);
    assert_eq!(
        effective_byte_budget(&cfg, Some(32_768), 4_096),
        (32_768 - 4_096 - 1_024) * 3
    );

    // None keeps the provider-derived behavior unchanged.
    let cfg = base_config();
    assert_eq!(cfg.max_context_tokens, None);
    assert_eq!(
        effective_byte_budget(&cfg, Some(32_768), 4_096),
        (32_768 - 4_096 - 1_024) * 3
    );
    assert_eq!(
        effective_byte_budget(&cfg, None, 4_096),
        cfg.max_total_bytes
    );
}

#[test]
fn assembly_honors_the_user_token_cap() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    fs::write(root.join("a.txt"), "hello capped world\n").unwrap();

    let cfg = base_config();
    let walked = walk_one(&root, &cfg);
    let uncapped = assemble(&walked, &cfg, None, 4_096).unwrap();
    assert!(
        uncapped.text.contains("hello capped world"),
        "precondition: no cap inlines the file"
    );

    // One token = three bytes: nothing fits, so the file is budget-skipped
    // while the tree still renders.
    let capped = ContextConfig {
        max_context_tokens: Some(1),
        ..base_config()
    };
    let bundle = assemble(&walked, &capped, None, 4_096).unwrap();
    assert!(!bundle.text.contains("hello capped world"));
    assert!(bundle.text.contains("## Tree"));
    assert_eq!(
        find_file(&bundle, "a.txt").status,
        ContextFileStatus::Skipped(SkipReason::Budget)
    );
}

#[test]
fn text_files_are_inlined_with_headers_and_tree() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let content = "hello contract\n";
    fs::write(root.join("a.txt"), content).unwrap();

    let cfg = base_config();
    let walked = walk_one(&root, &cfg);
    let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();

    assert!(
        bundle.text.contains("## Selected"),
        "text needs ## Selected"
    );
    assert!(bundle.text.contains("## Tree"), "text needs ## Tree");
    assert!(bundle.text.contains("## Files"), "text needs ## Files");
    assert!(
        bundle.text.contains("### a.txt"),
        "text needs a ### a.txt header"
    );
    assert!(
        bundle.text.contains(content),
        "text must inline the file content"
    );
    assert!(bundle.text.contains("a.txt"), "tree must list a.txt");
    assert!(bundle.estimated_tokens > 0);
    assert_eq!(bundle.total_bytes, bundle.text.len());
    assert_eq!(bundle.estimated_tokens, estimate_tokens(bundle.total_bytes));
    assert!(!bundle.truncated);

    let file = find_file(&bundle, "a.txt");
    assert!(
        matches!(file.status, ContextFileStatus::Included),
        "a.txt must be Included"
    );
    assert_eq!(file.included_bytes, file.bytes);
    assert_eq!(file.bytes, content.len());
}

#[test]
fn binary_and_secret_files_are_listed_but_not_inlined() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    fs::write(root.join("bin.dat"), b"BINARY-UNIQUE-\0-bytes").unwrap();
    fs::write(root.join(".env"), "SUPERSECRETVALUE123\n").unwrap();
    fs::write(root.join("ok.txt"), "fine\n").unwrap();

    let cfg = base_config();
    let walked = walk_one(&root, &cfg);
    let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();

    assert!(
        bundle.text.contains("bin.dat (skipped: binary)"),
        "tree must annotate the binary file; got:\n{}",
        bundle.text
    );
    assert!(
        bundle.text.contains(".env (skipped: secret)"),
        "tree must annotate the secret file; got:\n{}",
        bundle.text
    );
    assert!(
        !bundle.text.contains("BINARY-UNIQUE"),
        "binary content must not be inlined"
    );
    assert!(
        !bundle.text.contains("SUPERSECRETVALUE123"),
        "secret content must not be inlined"
    );

    let binary = find_file(&bundle, "bin.dat");
    assert!(
        matches!(
            binary.status,
            ContextFileStatus::Skipped(SkipReason::Binary)
        ),
        "bin.dat must be Skipped(Binary)"
    );
    let secret = find_file(&bundle, ".env");
    assert!(
        matches!(
            secret.status,
            ContextFileStatus::Skipped(SkipReason::Secret)
        ),
        ".env must be Skipped(Secret)"
    );
    // The bundle is still usable because ok.txt was included.
    let ok = find_file(&bundle, "ok.txt");
    assert!(matches!(ok.status, ContextFileStatus::Included));
}

#[test]
fn ignored_files_are_listed_but_not_inlined() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    fs::write(root.join("debug.log"), "IGNORED-UNIQUE-CONTENT\n").unwrap();
    fs::write(root.join("keep.txt"), "kept\n").unwrap();

    let mut cfg = base_config();
    cfg.extra_ignore.push("*.log".to_string());
    let walked = walk_one(&root, &cfg);
    let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();

    assert!(
        bundle.text.contains("debug.log (skipped: ignored)"),
        "tree must annotate the ignored file; got:\n{}",
        bundle.text
    );
    assert!(
        !bundle.text.contains("IGNORED-UNIQUE-CONTENT"),
        "ignored content must not be inlined"
    );
    let ignored = find_file(&bundle, "debug.log");
    assert!(
        matches!(
            ignored.status,
            ContextFileStatus::Skipped(SkipReason::Ignored)
        ),
        "debug.log must be Skipped(Ignored)"
    );
}

#[test]
fn large_text_is_truncated_at_a_line_boundary() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let mut big = String::new();
    for i in 0..1_000 {
        big.push_str(&format!("line {i:04} with some padding text here\n"));
    }
    fs::write(root.join("big.txt"), &big).unwrap();

    // Tiny budget: the manifest and tree fit, the body cannot.
    let mut cfg = base_config();
    cfg.max_total_bytes = 1_024;
    let walked = walk_one(&root, &cfg);
    let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();

    let file = find_file(&bundle, "big.txt");
    assert!(
        matches!(file.status, ContextFileStatus::Truncated),
        "big.txt must be Truncated under a tiny budget"
    );
    assert!(bundle.truncated, "bundle must report truncated");
    assert!(
        bundle.text.contains("... [truncated]"),
        "text must carry the truncation marker; got:\n{}",
        bundle.text
    );
    // The marker terminates the inlined content (a closing fence may follow).
    let trimmed = bundle.text.trim_end();
    assert!(
        trimmed.ends_with("... [truncated]") || trimmed.ends_with("... [truncated]\n```"),
        "marker must end the inlined content; tail was: {:?}",
        trimmed.chars().rev().take(40).collect::<String>()
    );
    assert!(
        file.included_bytes < file.bytes,
        "truncation must include fewer bytes than the file holds"
    );
}

#[test]
fn selection_of_only_skipped_files_is_no_usable_context() {
    let tmp = tempfile::tempdir().unwrap();
    let env_file = tmp.path().join(".env");
    fs::write(&env_file, "SUPERSECRETVALUE123\n").unwrap();

    let cfg = base_config();
    let walked = walk(std::slice::from_ref(&env_file), &cfg).unwrap();
    let err = assemble(&walked, &cfg, None, 4_096).expect_err("only-skipped selection must fail");
    assert!(
        matches!(err, WitError::NoUsableContext),
        "expected NoUsableContext, got a different error"
    );
}

#[test]
fn folder_with_only_secret_files_is_still_usable() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    fs::write(root.join(".env"), "SUPERSECRETVALUE123\n").unwrap();

    let cfg = base_config();
    let walked = walk_one(&root, &cfg);
    let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();

    assert!(
        bundle.tree.contains(".env"),
        "tree must show the secret file; got:\n{}",
        bundle.tree
    );
    assert!(
        bundle.tree.contains("skipped: secret"),
        "tree must annotate the secret file; got:\n{}",
        bundle.tree
    );
    assert!(
        !bundle.text.contains("SUPERSECRETVALUE123"),
        "secret content must not be inlined"
    );
}

#[test]
fn zero_budget_still_renders_tree_without_bodies() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    fs::write(root.join("a.txt"), "ZERO-BUDGET-CONTENT\n").unwrap();

    let cfg = base_config();
    let walked = walk_one(&root, &cfg);
    // Some(1_000) with 4_096 reserved tokens saturates to a zero budget.
    let bundle = assemble(&walked, &cfg, Some(1_000), 4_096).unwrap();

    assert!(
        !bundle.tree.is_empty(),
        "a zero budget still renders the tree"
    );
    assert!(bundle.text.contains("## Tree"));
    assert!(bundle.text.contains("a.txt"));
    assert!(
        !bundle.text.contains("ZERO-BUDGET-CONTENT"),
        "no file bodies may be inlined under a zero budget"
    );
    let file = find_file(&bundle, "a.txt");
    assert!(
        matches!(file.status, ContextFileStatus::Skipped(SkipReason::Budget)),
        "a.txt must be Skipped(Budget) under a zero budget"
    );
}

#[test]
fn oversized_tree_is_capped_with_marker() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    for i in 0..500 {
        fs::write(root.join(format!("file-{i:04}.txt")), "x\n").unwrap();
    }

    let mut cfg = base_config();
    cfg.max_files = 2_000;
    let walked = walk_one(&root, &cfg);
    let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();

    assert!(
        bundle.tree.contains("... [tree truncated]"),
        "an over-4_000-byte tree must carry the cap marker"
    );
    assert!(
        bundle.text.contains("... [tree truncated]"),
        "the rendered text must carry the tree cap marker"
    );
    assert!(
        bundle.truncated,
        "a capped tree must set the bundle truncated flag"
    );
}

#[test]
fn tree_is_nested_and_sorted() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    fs::write(root.join("z.txt"), "z\n").unwrap();
    fs::create_dir_all(root.join("sub")).unwrap();
    fs::write(root.join("sub").join("b.txt"), "b\n").unwrap();
    fs::write(root.join("a.txt"), "a\n").unwrap();

    let cfg = base_config();
    let walked = walk_one(&root, &cfg);
    let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();

    let lines: Vec<&str> = bundle.tree.lines().collect();
    let pos = |needle: &str| {
        lines
            .iter()
            .position(|line| *line == needle)
            .unwrap_or_else(|| panic!("tree must contain a {needle:?} line; got:\n{}", bundle.tree))
    };
    assert!(
        pos("a.txt") < pos("sub/"),
        "siblings must be sorted: a.txt before sub/"
    );
    assert!(
        pos("sub/") < pos("z.txt"),
        "siblings must be sorted: sub/ before z.txt"
    );
    assert_eq!(
        lines[pos("sub/") + 1],
        "  b.txt",
        "directory children must be indented under their parent"
    );
}

#[test]
fn max_files_marks_extras_too_many_files() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    for name in ["a.txt", "b.txt", "c.txt"] {
        fs::write(root.join(name), format!("content of {name}\n")).unwrap();
    }

    let mut cfg = base_config();
    cfg.max_files = 2;
    let walked = walk_one(&root, &cfg);
    assert_eq!(
        walked.files.len(),
        3,
        "the walk lists all files; the cap is enforced at assembly"
    );
    // Two files are usable, so this must not collapse into NoUsableContext.
    let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();

    assert_eq!(bundle.files.len(), 3);
    for name in ["a.txt", "b.txt"] {
        let file = find_file(&bundle, name);
        assert!(
            matches!(file.status, ContextFileStatus::Included),
            "{name} must be Included within the cap"
        );
    }
    let extra = find_file(&bundle, "c.txt");
    assert!(
        matches!(
            extra.status,
            ContextFileStatus::Skipped(SkipReason::TooManyFiles)
        ),
        "the file past the cap must be Skipped(TooManyFiles)"
    );
    assert!(
        bundle.truncated,
        "capping files at max_files must set the truncated flag"
    );
    assert!(
        bundle.tree.contains("c.txt (skipped: too_many_files)"),
        "the tree must annotate the over-cap file; got:\n{}",
        bundle.tree
    );
}

#[test]
fn selected_manifest_uses_basenames() {
    let tmp = tempfile::tempdir().unwrap();
    // A user-looking project path nested under the temp dir.
    let project = tmp.path().join("my-project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("main.txt"), "hello\n").unwrap();

    let cfg = base_config();
    let walked = walk_one(&project, &cfg);
    let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();

    let manifest = bundle
        .text
        .split("## Tree")
        .next()
        .expect("text must have a ## Selected section before ## Tree");
    assert!(
        manifest.contains("## Selected"),
        "manifest section must be present"
    );
    assert!(
        manifest.contains("my-project"),
        "manifest must show the root basename; got:\n{manifest}"
    );
    assert!(
        manifest.contains("(directory)"),
        "manifest must show the root type; got:\n{manifest}"
    );
    let absolute = project.to_string_lossy();
    assert!(
        !manifest.contains(absolute.as_ref()),
        "manifest must not leak the absolute path; got:\n{manifest}"
    );

    // Two roots with the same basename must be parent-disambiguated.
    let alpha = tmp.path().join("alpha").join("shared");
    let beta = tmp.path().join("beta").join("shared");
    for dir in [&alpha, &beta] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(alpha.join("one.txt"), "one\n").unwrap();
    fs::write(beta.join("two.txt"), "two\n").unwrap();
    let walked = walk(&[alpha.clone(), beta.clone()], &cfg).unwrap();
    let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();
    let manifest = bundle
        .text
        .split("## Tree")
        .next()
        .expect("text must have a ## Selected section before ## Tree");
    assert!(
        manifest.contains("shared"),
        "manifest must show the shared basename; got:\n{manifest}"
    );
    assert!(
        manifest.contains("alpha") && manifest.contains("beta"),
        "duplicate basenames must be parent-disambiguated; got:\n{manifest}"
    );
    let tmp_absolute = tmp.path().to_string_lossy();
    assert!(
        !manifest.contains(tmp_absolute.as_ref()),
        "manifest must not leak the absolute temp path; got:\n{manifest}"
    );
}

#[test]
fn fence_length_adapts_to_backticks() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    fs::write(root.join("ticks3.txt"), "before\n```\nafter\n").unwrap();
    fs::write(root.join("ticks4.txt"), "before\n````\nafter\n").unwrap();

    let cfg = base_config();
    let walked = walk_one(&root, &cfg);
    let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();

    for (name, min_run) in [("ticks3.txt", 4), ("ticks4.txt", 5)] {
        let header = format!("### {name}");
        let start = bundle
            .text
            .find(header.as_str())
            .unwrap_or_else(|| panic!("text must have a {header} section"));
        let mut lines = bundle.text[start..].lines();
        lines.next().expect("section must have a header line");
        let open = lines
            .next()
            .expect("file section must have an opening fence");
        let open_run = open.chars().take_while(|c| *c == '`').count();
        assert!(
            open_run >= min_run,
            "{name} needs a fence longer than its longest backtick run; got: {open:?}"
        );
        let close = lines
            .find(|line| line.len() == open_run && line.chars().all(|c| c == '`'))
            .unwrap_or_else(|| panic!("{name} block must have a matching closing fence"));
        assert_eq!(
            close.len(),
            open_run,
            "opening and closing fence runs must match"
        );
    }
}

#[test]
fn too_many_files_reason_serializes_snake_case() {
    let value = serde_json::to_value(ContextFileStatus::Skipped(SkipReason::TooManyFiles)).unwrap();
    assert_eq!(value, serde_json::json!({"skipped": "too_many_files"}));
}

#[test]
fn fence_language_matches_extension() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    fs::write(root.join("code.rs"), "fn main() {}\n").unwrap();
    fs::write(root.join("data.json"), "{\"a\": 1}\n").unwrap();
    fs::write(root.join("doc.md"), "# hi\n").unwrap();
    fs::write(root.join("weird.xyz"), "plain\n").unwrap();

    let cfg = base_config();
    let walked = walk_one(&root, &cfg);
    let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();

    for lang in ["```rs\n", "```json\n", "```md\n"] {
        assert!(
            bundle.text.contains(lang),
            "text must contain fence {lang:?}; got:\n{}",
            bundle.text
        );
    }
    assert!(
        !bundle.text.contains("```xyz"),
        "unknown extensions must not invent a fence language"
    );
    // The unknown-extension section opens a bare fence. Locate the file
    // section header (not the ## Tree mention) so the fence we check is
    // this file's own opening fence.
    let header = bundle
        .text
        .find("### weird.xyz")
        .expect("text must have a ### weird.xyz section");
    let rest = &bundle.text[header..];
    let fence = rest.find("```").expect("section must have a fence");
    assert!(
        rest[fence..].starts_with("```\n"),
        "unknown extension must use an empty fence language"
    );
}

#[test]
fn status_json_names_are_snake_case() {
    let included = serde_json::to_value(ContextFileStatus::Included).unwrap();
    assert_eq!(included, serde_json::json!("included"));

    let cases = [
        (SkipReason::Binary, "binary"),
        (SkipReason::TooLarge, "too_large"),
        (SkipReason::Secret, "secret"),
        (SkipReason::Ignored, "ignored"),
        (SkipReason::Symlink, "symlink"),
        (SkipReason::Unreadable, "unreadable"),
        (SkipReason::Budget, "budget"),
    ];
    for (reason, name) in cases {
        let value = serde_json::to_value(ContextFileStatus::Skipped(reason)).unwrap();
        assert_eq!(
            value,
            serde_json::json!({"skipped": name}),
            "SkipReason must serialize as snake_case"
        );
    }
}

#[test]
fn skipped_reasons_reflect_walk_classification() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    fs::write(root.join("bin.dat"), b"SKIP-BINARY-\0-marker").unwrap();
    fs::write(root.join("big.txt"), vec![b'y'; 512]).unwrap();
    fs::write(root.join(".env"), "SECRET=1\n").unwrap();
    fs::write(root.join("debug.log"), "log\n").unwrap();
    fs::write(root.join("ok.txt"), "ok\n").unwrap();

    let mut cfg = base_config();
    cfg.max_file_bytes = 64;
    cfg.extra_ignore.push("*.log".to_string());
    let walked = walk_one(&root, &cfg);
    let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();

    let expectations = [
        ("bin.dat", SkipReason::Binary),
        ("big.txt", SkipReason::TooLarge),
        (".env", SkipReason::Secret),
        ("debug.log", SkipReason::Ignored),
    ];
    for (name, reason) in expectations {
        let file = find_file(&bundle, name);
        let ok = matches!(&file.status, ContextFileStatus::Skipped(r) if std::mem::discriminant(r) == std::mem::discriminant(&reason));
        assert!(ok, "{name} must be Skipped with the matching reason");
        assert!(
            bundle.tree.contains(name) && bundle.tree.contains("skipped:"),
            "tree must annotate {name} as skipped; got:\n{}",
            bundle.tree
        );
    }
    let ok = find_file(&bundle, "ok.txt");
    assert!(matches!(ok.status, ContextFileStatus::Included));
}

#[test]
fn duplicate_relative_paths_keep_their_own_reason() {
    // Two selected roots each contribute a `README.md` with a different
    // classification. The tree must annotate each line with its own reason
    // rather than applying the first reason to both.
    let tmp_a = tempfile::tempdir().unwrap();
    let tmp_b = tempfile::tempdir().unwrap();
    let content_a = "# project A\n";
    let content_b = "SECRET=topsecret-value\n";
    let file_a = tmp_a.path().join("README.md");
    let file_b = tmp_b.path().join("README.md");
    fs::write(&file_a, content_a).unwrap();
    fs::write(&file_b, content_b).unwrap();

    let walked = WalkResult {
        roots: vec![tmp_a.path().to_path_buf(), tmp_b.path().to_path_buf()],
        files: vec![
            WalkedFile {
                absolute: file_a,
                relative: "README.md".to_string(),
                bytes: content_a.len() as u64,
                status: WalkStatus::Text,
            },
            WalkedFile {
                absolute: file_b,
                relative: "README.md".to_string(),
                bytes: content_b.len() as u64,
                status: WalkStatus::Secret,
            },
        ],
    };
    let cfg = base_config();
    let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();

    assert_eq!(bundle.files.len(), 2);
    assert!(matches!(
        bundle.files[0].status,
        ContextFileStatus::Included
    ));
    assert!(matches!(
        bundle.files[1].status,
        ContextFileStatus::Skipped(SkipReason::Secret)
    ));
    // Root attribution: the two same-named files must stay distinguishable.
    assert_ne!(
        bundle.files[0].path, bundle.files[1].path,
        "ContextFile.path must be unique across roots"
    );
    let annotated: Vec<&str> = bundle
        .tree
        .lines()
        .filter(|line| line.contains("README.md"))
        .collect();
    assert_eq!(
        annotated.len(),
        2,
        "the tree must render both same-named entries; got:\n{}",
        bundle.tree
    );
    assert!(
        annotated
            .iter()
            .any(|line| line.contains("README.md (skipped: secret)")),
        "the secret entry must carry its own annotation; got:\n{}",
        bundle.tree
    );
    assert!(
        annotated
            .iter()
            .any(|line| line.trim_start() == "README.md"),
        "the text entry must stay unannotated; got:\n{}",
        bundle.tree
    );
    assert!(bundle.text.contains(content_a));
    assert!(!bundle.text.contains("topsecret-value"));
}

#[test]
fn post_walk_read_failure_is_unreadable() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let gone = root.join("gone.txt");
    fs::write(&gone, "GONE-CONTENT\n").unwrap();

    let cfg = base_config();
    let walked = walk_one(&root, &cfg);
    // The directory root still exists, so the vanished file must be reported
    // as unreadable instead of failing or aborting the bundle.
    fs::remove_file(&gone).unwrap();
    let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();

    let file = find_file(&bundle, "gone.txt");
    assert!(
        matches!(
            file.status,
            ContextFileStatus::Skipped(SkipReason::Unreadable)
        ),
        "a file that vanishes after the walk must be Skipped(Unreadable)"
    );
    assert!(
        !bundle.text.contains("GONE-CONTENT"),
        "unreadable content must not be inlined"
    );
}

#[test]
fn invalid_utf8_is_lossy_and_does_not_abort() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    // No NUL byte, so the walker should treat this as text; the invalid
    // sequences must be replaced, not fatal.
    fs::write(root.join("odd.txt"), b"hello \xff\xfe world\n").unwrap();

    let cfg = base_config();
    let walked = walk_one(&root, &cfg);
    let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();

    let file = find_file(&bundle, "odd.txt");
    assert!(
        matches!(
            file.status,
            ContextFileStatus::Included | ContextFileStatus::Truncated
        ),
        "invalid UTF-8 must be included lossily, not skipped"
    );
    assert!(
        bundle.text.contains('\u{FFFD}'),
        "invalid UTF-8 must be replaced with U+FFFD; got:\n{}",
        bundle.text
    );
    let header = bundle
        .text
        .lines()
        .find(|line| line.starts_with("### odd.txt"))
        .expect("text must have a ### odd.txt section");
    assert!(
        header.contains("encoding: lossy"),
        "the lossy file header must note the encoding; got: {header:?}"
    );
}

#[cfg(unix)]
#[test]
fn symlink_files_are_skipped_without_aborting() {
    use std::os::unix::fs::symlink;

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    fs::write(root.join("real.txt"), "REAL-CONTENT\n").unwrap();
    symlink(root.join("real.txt"), root.join("link.txt")).unwrap();

    let cfg = base_config();
    let walked = walk_one(&root, &cfg);
    let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();

    let link = find_file(&bundle, "link.txt");
    assert!(
        matches!(link.status, ContextFileStatus::Skipped(SkipReason::Symlink)),
        "link.txt must be Skipped(Symlink)"
    );
    assert!(
        bundle.tree.contains("link.txt") && bundle.tree.contains("skipped:"),
        "tree must annotate the symlink; got:\n{}",
        bundle.tree
    );
    let real = find_file(&bundle, "real.txt");
    assert!(matches!(real.status, ContextFileStatus::Included));
}

#[cfg(unix)]
#[test]
fn unreadable_files_are_skipped_without_aborting() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let file = root.join("locked.txt");
    fs::write(&file, "LOCKED-CONTENT\n").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();

    // Privileged runners (e.g. root) bypass permission bits; there is nothing
    // meaningful to assert there.
    if fs::File::open(&file).is_ok() {
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        return;
    }

    let cfg = base_config();
    let walked = walk_one(&root, &cfg);
    let result = assemble(&walked, &cfg, None, 4_096);
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    let bundle = result.unwrap();

    let locked = find_file(&bundle, "locked.txt");
    assert!(
        matches!(
            locked.status,
            ContextFileStatus::Skipped(SkipReason::Unreadable)
        ),
        "locked.txt must be Skipped(Unreadable)"
    );
}

#[cfg(unix)]
#[test]
fn file_replaced_by_socket_is_skipped_during_assembly() {
    use std::os::unix::net::UnixListener;

    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("changed.txt");
    fs::write(&path, "old content").unwrap();
    fs::write(tmp.path().join("other.txt"), "safe content").unwrap();
    let cfg = base_config();
    let walked = walk(&[tmp.path().to_path_buf()], &cfg).unwrap();
    fs::remove_file(&path).unwrap();
    let _listener = UnixListener::bind(&path).unwrap();
    let bundle = assemble(&walked, &cfg, None, 0).unwrap();
    assert_eq!(
        find_file(&bundle, "changed.txt").status,
        ContextFileStatus::Skipped(SkipReason::Unreadable)
    );
    assert!(bundle.text.contains("safe content"));
}

#[test]
fn file_replaced_with_binary_is_not_inlined() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("changed.txt");
    fs::write(&path, "old content").unwrap();
    fs::write(tmp.path().join("other.txt"), "safe content").unwrap();
    let cfg = base_config();
    let walked = walk(&[tmp.path().to_path_buf()], &cfg).unwrap();
    fs::write(&path, b"new\x00binary").unwrap();
    let bundle = assemble(&walked, &cfg, None, 0).unwrap();
    assert_eq!(
        find_file(&bundle, "changed.txt").status,
        ContextFileStatus::Skipped(SkipReason::Binary)
    );
    assert!(!bundle.text.contains("new\x00binary"));
}

#[cfg(unix)]
#[test]
fn file_replaced_by_secret_symlink_respects_both_policies() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("changed.txt");
    let secret = tmp.path().join(".env");
    fs::write(&path, "old content").unwrap();
    fs::write(&secret, "SECRET_FIXTURE_VALUE").unwrap();
    fs::write(tmp.path().join("other.txt"), "safe content").unwrap();
    let cfg = base_config();
    let walked = walk(&[tmp.path().to_path_buf()], &cfg).unwrap();
    fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink(&secret, &path).unwrap();
    let bundle = assemble(&walked, &cfg, None, 0).unwrap();
    assert_eq!(
        find_file(&bundle, "changed.txt").status,
        ContextFileStatus::Skipped(SkipReason::Symlink)
    );
    assert!(!bundle.text.contains("SECRET_FIXTURE_VALUE"));

    let cfg = ContextConfig {
        follow_symlinks: true,
        ..cfg
    };
    let bundle = assemble(&walked, &cfg, None, 0).unwrap();
    assert_eq!(
        find_file(&bundle, "changed.txt").status,
        ContextFileStatus::Skipped(SkipReason::Secret)
    );
    assert!(!bundle.text.contains("SECRET_FIXTURE_VALUE"));
}
