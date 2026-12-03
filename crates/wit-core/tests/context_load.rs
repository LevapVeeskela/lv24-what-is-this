//! Optional deterministic repository-scale load harness. Run explicitly
//! with cargo test -p wit-core --test context_load -- --ignored --nocapture.
use std::{fs, time::Instant};
use wit_core::{ContextConfig, assemble, effective_byte_budget, walk};

#[test]
#[ignore = "repository-scale filesystem benchmark; run explicitly"]
fn large_repository_preserves_accounting_and_context_caps() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    for group in 0..50 {
        let sub = root.join(format!("module-{group:02}"));
        fs::create_dir(&sub).unwrap();
        for index in 0..100 {
            fs::write(
                sub.join(format!("file-{index:03}.rs")),
                "fn sample() {}\n".repeat(24),
            )
            .unwrap();
        }
    }
    fs::write(root.join(".ENV"), "PRIVATE_LOAD_FIXTURE").unwrap();
    let cfg = ContextConfig {
        max_file_bytes: 4096,
        max_total_bytes: 65_536,
        max_files: 200,
        ..ContextConfig::default()
    };
    let started = Instant::now();
    let walked = walk(&[root.clone(), root], &cfg).unwrap();
    let walk_time = started.elapsed();
    assert_eq!(walked.files.len(), 5001);
    let started = Instant::now();
    let bundle = assemble(&walked, &cfg, Some(32_768), 4096).unwrap();
    let assembly_time = started.elapsed();
    assert_eq!(bundle.files.len(), walked.files.len());
    assert!(bundle.total_bytes <= effective_byte_budget(&cfg, Some(32_768), 4096));
    assert!(bundle.truncated);
    assert!(bundle.tree.ends_with("... [tree truncated]\n"));
    assert!(!bundle.text.contains("PRIVATE_LOAD_FIXTURE"));
    assert_eq!(bundle, assemble(&walked, &cfg, Some(32_768), 4096).unwrap());
    eprintln!(
        "files={} walk_ms={} assemble_ms={} prompt_bytes={} tree_bytes={}",
        walked.files.len(),
        walk_time.as_millis(),
        assembly_time.as_millis(),
        bundle.total_bytes,
        bundle.tree.len()
    );
}
