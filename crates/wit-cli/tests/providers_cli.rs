//! Providers/doctor contract tests (Tasks 13+14 package B, providers half).
//!
//! Written from `task-13-brief.md`, not from the implementation. Isolation is
//! via `WIT_CONFIG_DIR` plus controlled child-process `env:` key values (see
//! [`common`]); mock providers run on [`common::MockProvider`] loopback
//! servers — no real network, never the real keychain.
//!
//! Advisor pins applied here: exact exit map (unknown command 2, invalid
//! config 3, provider/network failure 4); stdout purity (only documented
//! output, empty stderr on success); errors on stderr, never stdout, and
//! never echoing key values.
//!
//! Assumptions (see the package-B report):
//! - `providers list` shows the key *source* (`keyring`, `env:NAME`,
//!   `none`); keyring-source tests run with `WIT_KEYRING_DISABLED=1`, so the
//!   label is exactly `keyring (unavailable)` and no real keychain is
//!   touched.
//! - `doctor` prints `ok:`/`warn:`/`fail:` lines to stdout and returns the
//!   brief's exit map (0 ok, 3 invalid config, 4 unreachable `--network`
//!   provider).

mod common;

use common::{MockProvider, TestHome, chat_sse, now_unix};
use predicates::prelude::*;
use wiremock::matchers::{method, path};
use wiremock::{Mock, ResponseTemplate};

const KEY_ENV: &str = "WIT_TEST_API_KEY";
const KEY_VALUE: &str = "sk-test-fake-secret-value";

#[test]
fn providers_list_marks_key_state_without_printing_it() {
    let home = TestHome::new();
    home.write_config(
        r#"
default_provider = "openai"

[providers.openai]
kind = "openai_compat"
label = "OpenAI"
base_url = "https://api.example.com/v1"
model = "gpt-4o"
api_key = "keyring"

[providers.ollama]
kind = "openai_compat"
label = "Ollama"
base_url = "http://127.0.0.1:11434/v1"
model = "llama3"
api_key = "none"

[providers.cloudx]
kind = "openai_compat"
label = "CloudX"
base_url = "https://api.example.com/v1"
model = "cx-1"
api_key = "env:WIT_TEST_API_KEY"
"#,
    );

    // The keyring seam forces the store-unavailable branch: deterministic
    // on any machine, and no real keychain is touched.
    let output = home
        .cmd()
        .env(KEY_ENV, KEY_VALUE)
        .env("WIT_KEYRING_DISABLED", "1")
        .args(["providers", "list"])
        .output()
        .expect("run providers list");
    assert!(
        output.status.success(),
        "providers list must succeed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "success must not log to stderr, got: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    for needle in ["openai", "ollama", "cloudx", "none", "env:WIT_TEST_API_KEY"] {
        assert!(
            stdout.contains(needle),
            "list must show {needle:?}, got:\n{stdout}"
        );
    }
    // With the keychain seam on, the keyring source degrades to the
    // store-unavailable label; values are never printed.
    assert!(
        stdout.contains("keyring (unavailable)"),
        "list must show the degraded keyring state, got:\n{stdout}"
    );
    assert!(
        !stdout.contains(KEY_VALUE),
        "list must never print a key value, got:\n{stdout}"
    );
    assert!(
        !stdout.contains("sk-"),
        "list must never print anything key-like, got:\n{stdout}"
    );
}

#[test]
fn providers_models_prints_cached_ids_without_network() {
    let home = TestHome::new();
    // Closed port: any network attempt fails, so success proves the cache
    // was served without touching the network.
    home.write_mock_provider("openai", "http://127.0.0.1:9/v1", "gpt-x", KEY_ENV);
    home.write_models_cache("openai", now_unix(), &["cached-b", "cached-a"]);

    home.cmd()
        .env(KEY_ENV, KEY_VALUE)
        .args(["providers", "models", "openai"])
        .assert()
        .success()
        .stdout(predicate::str::contains("cached-a").and(predicate::str::contains("cached-b")))
        .stderr(predicate::str::is_empty());
}

#[test]
fn providers_models_refresh_forces_a_mock_request() {
    let mock = MockProvider::start();
    let home = TestHome::new();
    home.write_mock_provider(
        "openai",
        &format!("{}/v1", mock.base_uri()),
        "gpt-x",
        KEY_ENV,
    );
    // Stale entry: must be refetched, not served.
    home.write_models_cache("openai", now_unix() - 90_000, &["stale-0"]);
    mock.mount(
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"data": [{"id": "live-1"}]})),
            ),
    );

    let output = home
        .cmd()
        .env(KEY_ENV, KEY_VALUE)
        .args(["providers", "models", "openai", "--refresh"])
        .output()
        .expect("run providers models --refresh");
    assert!(
        output.status.success(),
        "refresh must succeed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("live-1"),
        "refresh must print the live id, got:\n{stdout}"
    );
    assert!(
        !stdout.contains("stale-0"),
        "refresh must not print the stale id, got:\n{stdout}"
    );
    let raw = std::fs::read_to_string(home.cache_file()).expect("read back models cache");
    assert!(
        raw.contains("live-1"),
        "refresh must persist the live list, got:\n{raw}"
    );
}

#[test]
fn providers_test_checks_models() {
    let mock = MockProvider::start();
    let home = TestHome::new();
    home.write_mock_provider(
        "openai",
        &format!("{}/v1", mock.base_uri()),
        "gpt-x",
        KEY_ENV,
    );
    mock.mount(
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"data": [{"id": "m1"}]})),
            ),
    );

    // Plain `test` fetches the model list; the brief requires printed
    // content only for `--chat`, so pin success plus the provider summary
    // (the mock serving the list is what makes this succeed — with no
    // cache seeded, any fetch failure would exit nonzero).
    home.cmd()
        .env(KEY_ENV, KEY_VALUE)
        .args(["providers", "test", "openai"])
        .assert()
        .success()
        .stdout(predicate::str::contains("openai"))
        .stderr(predicate::str::is_empty());
}

#[test]
fn providers_test_chat_prints_the_answer() {
    let mock = MockProvider::start();
    let home = TestHome::new();
    home.write_mock_provider(
        "openai",
        &format!("{}/v1", mock.base_uri()),
        "gpt-x",
        KEY_ENV,
    );
    mock.mount(
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"data": [{"id": "gpt-x"}]})),
            ),
    );
    mock.mount(
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(chat_sse(&["OK"], None)),
            ),
    );

    home.cmd()
        .env(KEY_ENV, KEY_VALUE)
        .args(["providers", "test", "openai", "--chat"])
        .assert()
        .success()
        .stdout(predicate::str::contains("OK"))
        .stderr(predicate::str::is_empty());
}

#[test]
fn providers_test_network_failure_exits_4() {
    let home = TestHome::new();
    // Nothing listens on port 9: connection refused, fast and hermetic.
    home.write_mock_provider("openai", "http://127.0.0.1:9/v1", "gpt-x", KEY_ENV);

    let output = home
        .cmd()
        .env(KEY_ENV, KEY_VALUE)
        .args(["providers", "test", "openai"])
        .output()
        .expect("run providers test");
    assert!(!output.status.success(), "unreachable provider must fail");
    assert_eq!(
        output.status.code(),
        Some(4),
        "network failure must exit 4, got {:?}: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stdout.is_empty(),
        "errors go to stderr, stdout must be empty, got: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(!output.stderr.is_empty(), "stderr must explain the failure");
}

#[test]
fn doctor_reports_missing_default_provider_as_failure() {
    let home = TestHome::new();
    // Parses, but has no providers at all.
    home.write_config("version = 1\n");

    let output = home
        .cmd()
        .env("WIT_KEYRING_DISABLED", "1")
        .args(["doctor"])
        .output()
        .expect("run doctor");
    assert!(!output.status.success(), "doctor must fail");
    assert_eq!(
        output.status.code(),
        Some(3),
        "invalid config must exit 3, got {:?}: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        combined.to_lowercase().contains("provider"),
        "doctor must report the provider problem, got:\n{combined}"
    );
}

#[test]
fn doctor_with_valid_local_provider_exits_0() {
    let home = TestHome::new();
    home.write_local_provider("ollama");

    // The keychain seam forces the reachability probe to warn instead of
    // touching the real keychain; warnings never fail a usable config.
    let output = home
        .cmd()
        .env("WIT_KEYRING_DISABLED", "1")
        .args(["doctor"])
        .output()
        .expect("run doctor");
    assert!(
        output.status.success(),
        "doctor must succeed for a valid local provider: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("ok:"),
        "doctor must print ok: lines, got:\n{stdout}"
    );
    assert!(
        stdout.contains("warn:"),
        "doctor must warn about the disabled keychain, got:\n{stdout}"
    );
    assert!(
        stdout.contains("env:NAME"),
        "the keychain warning must hint at env keys, got:\n{stdout}"
    );
}

#[test]
fn doctor_reports_the_project_overlay_and_menu_state() {
    let home = TestHome::new();
    home.write_local_provider("ollama");
    let project = home.root().join("project");
    std::fs::create_dir_all(&project).expect("create project dir");
    let overlay = project.join(".what-is-this.toml");
    std::fs::write(&overlay, "[context]\nmax_files = 7\n").expect("write overlay");

    let output = home
        .cmd()
        .current_dir(&project)
        .env("WIT_KEYRING_DISABLED", "1")
        .args(["doctor"])
        .output()
        .expect("run doctor from an overlaid project");
    assert!(
        output.status.success(),
        "an overlay and an absent menu must not fail doctor: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("project overlay active"),
        "doctor must report the active overlay, got:\n{stdout}"
    );
    assert!(
        stdout.contains(&overlay.display().to_string()),
        "doctor must name the overlay file, got:\n{stdout}"
    );
    assert!(
        stdout.contains("shell menu"),
        "doctor must report the shell-menu state, got:\n{stdout}"
    );
    #[cfg(windows)]
    assert!(
        stdout.contains("menu cache"),
        "doctor must report the menu cache state on Windows, got:\n{stdout}"
    );
}

#[test]
fn doctor_network_failure_exits_4() {
    let home = TestHome::new();
    // Local provider, but nothing serves its models endpoint.
    home.write_config(
        r#"
default_provider = "ollama"

[providers.ollama]
kind = "openai_compat"
label = "Local"
base_url = "http://127.0.0.1:9/v1"
model = "local-model"
api_key = "none"
"#,
    );

    let output = home
        .cmd()
        .env("WIT_KEYRING_DISABLED", "1")
        .args(["doctor", "--network"])
        .output()
        .expect("run doctor --network");
    assert!(
        !output.status.success(),
        "doctor --network must fail for an unreachable provider"
    );
    assert_eq!(
        output.status.code(),
        Some(4),
        "unreachable provider must exit 4, got {:?}: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn doctor_missing_cloud_key_exits_3_and_names_the_var() {
    let home = TestHome::new();
    // Cloud provider whose env key is absent: the check fails and the
    // message names the exact variable that is not visible.
    home.write_mock_provider(
        "openai",
        "https://api.example.com/v1",
        "gpt-x",
        "WIT_TEST_DOCTOR_MISSING",
    );

    let output = home
        .cmd()
        .env_remove("WIT_TEST_DOCTOR_MISSING")
        .env("WIT_KEYRING_DISABLED", "1")
        .args(["doctor"])
        .output()
        .expect("run doctor");
    assert!(!output.status.success(), "doctor must fail");
    assert_eq!(
        output.status.code(),
        Some(3),
        "missing cloud key must exit 3, got {:?}: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        combined.contains("env var WIT_TEST_DOCTOR_MISSING not visible to this process"),
        "doctor must name the missing env var, got:\n{combined}"
    );
}

#[test]
fn doctor_network_success_with_local_mock_exits_0() {
    let mock = MockProvider::start();
    let home = TestHome::new();
    // Local `none`-key provider pointed at the mock: no key, no network
    // beyond loopback, fetch must succeed.
    home.write_config(&format!(
        r#"
default_provider = "ollama"

[providers.ollama]
kind = "openai_compat"
label = "Local"
base_url = "{}/v1"
model = "local-model"
api_key = "none"
"#,
        mock.base_uri()
    ));
    mock.mount(
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"data": [{"id": "local-model"}]})),
            ),
    );

    let output = home
        .cmd()
        .env("WIT_KEYRING_DISABLED", "1")
        .args(["doctor", "--network"])
        .output()
        .expect("run doctor --network");
    assert!(
        output.status.success(),
        "doctor --network must succeed against the mock: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("reachable"),
        "doctor --network must report reachability, got:\n{stdout}"
    );
}

#[test]
fn doctor_network_skips_fetch_for_disabled_keyring_cloud() {
    let home = TestHome::new();
    // Cloud provider with a keyring source: under the seam its key cannot
    // be verified, so the network fetch must be skipped — a 401 must never
    // be mislabelled "unreachable". The URL is deliberately non-loopback
    // (cloud) yet never touched: any fetch attempt would surface as
    // "unreachable" and fail this test.
    home.write_config(
        r#"
default_provider = "cloud"

[providers.cloud]
kind = "openai_compat"
label = "Cloud"
base_url = "https://api.example.com/v1"
model = "cx-1"
api_key = "keyring"
"#,
    );

    let output = home
        .cmd()
        .env("WIT_KEYRING_DISABLED", "1")
        .args(["doctor", "--network"])
        .output()
        .expect("run doctor --network");
    assert!(
        output.status.success(),
        "skipping the keyless fetch must not fail: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("keychain unavailable"),
        "doctor must report the unverifiable key, got:\n{stdout}"
    );
    assert!(
        stdout.contains("skipping network check"),
        "doctor must report the skipped fetch, got:\n{stdout}"
    );
    assert!(
        stdout.contains("warn: provider \"cloud\": keychain unavailable, skipping network check"),
        "the StoreUnavailable skip must be a warn:, got:\n{stdout}"
    );
    assert!(
        !stdout.contains("fail:"),
        "a keychain-unavailable skip is a warning, no fail: line expected, got:\n{stdout}"
    );
    assert!(
        !stdout.contains("unreachable"),
        "a skipped fetch is not an unreachable provider, got:\n{stdout}"
    );
}

#[test]
fn doctor_network_skips_fetch_for_missing_env_key() {
    let home = TestHome::new();
    // Keyless cloud (env var unset) under --network: the fetch is skipped,
    // so the exit stays 3 from the key check instead of flipping to 4.
    // The URL is never touched, so it stays a documentation host.
    home.write_config(
        r#"
default_provider = "openai"

[providers.openai]
kind = "openai_compat"
label = "OpenAI"
base_url = "https://api.example.com/v1"
model = "gpt-x"
api_key = "env:WIT_TEST_DOCTOR_NET_MISSING"
"#,
    );

    let output = home
        .cmd()
        .env_remove("WIT_TEST_DOCTOR_NET_MISSING")
        .env("WIT_KEYRING_DISABLED", "1")
        .args(["doctor", "--network"])
        .output()
        .expect("run doctor --network");
    assert!(!output.status.success(), "doctor must fail");
    assert_eq!(
        output.status.code(),
        Some(3),
        "missing cloud key must exit 3 even with --network, got {:?}: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        combined.contains("skipping network check"),
        "doctor must report the skipped fetch, got:\n{combined}"
    );
    assert!(
        combined.contains("fail: provider \"openai\": no API key, skipping network check"),
        "the missing-key skip must stay a fail:, got:\n{combined}"
    );
    assert!(
        !combined.contains("unreachable"),
        "a skipped fetch is not an unreachable provider, got:\n{combined}"
    );
}
