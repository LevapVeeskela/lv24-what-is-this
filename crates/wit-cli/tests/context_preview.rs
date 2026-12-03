//! CLI preview never uses keys or an external provider.
mod common;
use common::TestHome;
use serde_json::{Value, json};

#[test]
fn offline_preview_works_without_providers_and_ranks_only_on_request() {
    let home = TestHome::new();
    home.write_config("version = 1\n[context]\nmax_files = 1\nmax_file_bytes = 131072\nmax_total_bytes = 1048576\nuse_gitignore = true\nfollow_symlinks = false\nskip_secret_files = true\nextra_ignore = []\n");
    let a = home.work_file("a.txt", "PRIVATE_BODY_A");
    home.work_file("z_parser.rs", "PRIVATE_BODY_PARSER");
    home.work_file(".env", "PRIVATE_SECRET");
    let root = a.parent().unwrap();
    let preview = |question: Option<&str>| {
        let mut cmd = home.cmd();
        cmd.args(["context", "preview"]);
        if let Some(question) = question {
            cmd.args(["-q", question]);
        }
        let out = cmd.arg(root).output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.stderr.is_empty());
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(!text.contains("PRIVATE_"));
        serde_json::from_str::<Value>(&text).unwrap()
    };
    let baseline = preview(None);
    let ranked = preview(Some("parser"));
    let status = |value: &Value, name: &str| {
        value["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["path"] == name)
            .unwrap()["status"]
            .clone()
    };
    assert_eq!(status(&baseline, "a.txt"), json!("included"));
    assert_eq!(status(&ranked, "z_parser.rs"), json!("included"));
    assert_eq!(status(&ranked, ".env"), json!({"skipped":"secret"}));
    assert!(ranked["tree"].is_string());
}

#[test]
fn preview_rejects_unknown_provider_before_walk() {
    let home = TestHome::new();
    home.write_config("version = 1\n");
    let file = home.work_file("a.txt", "fixture");
    home.cmd()
        .args(["context", "preview", "--provider", "missing"])
        .arg(file)
        .assert()
        .code(3)
        .stdout("");
}
