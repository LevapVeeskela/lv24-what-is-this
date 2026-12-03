//! Contract tests for cancellable context and opt-in ranking.
use std::{cell::Cell, fs};
use wit_core::{
    ContextConfig, ContextFileStatus, SkipReason, assemble, assemble_cancellable, prioritize_paths,
    walk, walk_cancellable,
};

#[test]
fn cancellation_never_returns_partial_context() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().to_path_buf();
    for n in 0..40 {
        fs::write(root.join(format!("file-{n:02}.txt")), "fixture\n").unwrap();
    }
    let cfg = ContextConfig::default();
    let calls = Cell::new(0);
    let cancelled = || {
        calls.set(calls.get() + 1);
        calls.get() >= 12
    };
    let err = walk_cancellable(std::slice::from_ref(&root), &cfg, &cancelled).unwrap_err();
    assert!(err.to_string().contains("cancelled"));
    let walked = walk(&[root], &cfg).unwrap();
    calls.set(0);
    let err = assemble_cancellable(&walked, &cfg, None, 0, &cancelled).unwrap_err();
    assert!(err.to_string().contains("cancelled"));
    assert_eq!(
        assemble_cancellable(&walked, &cfg, None, 0, &|| false).unwrap(),
        assemble(&walked, &cfg, None, 0).unwrap()
    );
}

#[test]
fn ranking_improves_small_budget_selection_without_relaxing_privacy() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().to_path_buf();
    fs::write(root.join("a.txt"), "unrelated body").unwrap();
    fs::write(root.join("z_parser.rs"), "relevant parser body").unwrap();
    fs::write(root.join(".env.parser"), "SECRET_FIXTURE").unwrap();
    let cfg = ContextConfig {
        max_files: 1,
        ..ContextConfig::default()
    };
    let mut walked = walk(&[root], &cfg).unwrap();
    let baseline = assemble(&walked, &cfg, None, 0).unwrap();
    assert!(baseline.text.contains("unrelated body"));
    assert!(!baseline.text.contains("relevant parser body"));
    prioritize_paths(&mut walked, "Explain the PARSER");
    let ranked = assemble(&walked, &cfg, None, 0).unwrap();
    assert!(ranked.text.contains("relevant parser body"));
    assert!(!ranked.text.contains("unrelated body"));
    assert!(!ranked.text.contains("SECRET_FIXTURE"));
    assert_eq!(ranked.files.len(), baseline.files.len());
    assert_eq!(
        ranked
            .files
            .iter()
            .find(|f| f.path == ".env.parser")
            .unwrap()
            .status,
        ContextFileStatus::Skipped(SkipReason::Secret)
    );
}

#[test]
fn direct_selection_takes_priority_and_ties_are_stable() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("dir");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("a_parser.rs"), "a").unwrap();
    fs::write(root.join("b_parser.rs"), "b").unwrap();
    let direct = temp.path().join("explicit.txt");
    fs::write(&direct, "explicit").unwrap();
    let mut walked = walk(&[root, direct.clone()], &ContextConfig::default()).unwrap();
    prioritize_paths(&mut walked, "parser");
    assert_eq!(walked.files[0].absolute, direct);
    assert_eq!(walked.files[1].relative, "a_parser.rs");
    assert_eq!(walked.files[2].relative, "b_parser.rs");
}
