//! Independent contract tests for Task 8: model-list cache with TTL and
//! stale fallback.
//!
//! Written from `task-8-brief.md` and `task-8-b-contract.md`, not from the
//! implementation (package A owns `src/`). The exact interface under test
//! is: `MODELS_TTL_SECS: u64 = 86_400`,
//! `ModelsCacheFile { version: u32, providers: BTreeMap<String, CachedModels> }`,
//! `CachedModels { fetched_at_unix: u64, models: Vec<String>,
//! reasoning_efforts: BTreeMap<String, Vec<String>> }` (the map is
//! `#[serde(default)]`, so a cache file written before it existed still
//! loads and yields the known-effort fallback), and
//! `async fn list_models_cached(cfg: &ProviderConfig, provider_id: &str,
//! key: Option<SecretString>, cache_path: &Path, now_unix: u64, force: bool)
//! -> Result<(Vec<ModelInfo>, bool)>` where the bool is `from_cache`.
//!
//! Assumptions (also recorded in `task-8-b-report.md`):
//! - The items above are re-exported from the `wit_core` root.
//! - `ModelInfo { id: String }` and `ProviderClient::build` / `list_models`
//!   behave as in Task 4 (fresh fetch issues `GET {base_url}/models`,
//!   OpenAI-compatible `{"data": [{"id": ...}]}` body).
//! - Fresh means `now_unix - fetched_at_unix <= MODELS_TTL_SECS` (the exact
//!   TTL boundary is still fresh); `force = true` always hits the network.
//! - A `fetched_at_unix` up to `MAX_FUTURE_SKEW_SECS` (= 300) ahead of
//!   `now_unix` is clock skew and still counts as fresh; anything further
//!   in the future refetches (bounding the cache-freeze bug where a
//!   far-future timestamp would pin a stale entry for `TTL + skew`).
//! - All tests use explicit `now_unix`; no real network, no env mutation.
//! - Public structs serialize with the field names from the brief
//!   (`version`, `providers`, `fetched_at_unix`, `models`) and schema
//!   version 1.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};
use wit_core::{
    ApiKeySource, CachedModels, MAX_FUTURE_SKEW_SECS, MODELS_TTL_SECS, ModelInfo, ModelsCacheFile,
    ProviderConfig, ProviderKind, WitError, list_models_cached,
};

/// Fixed instant used as `now_unix` by every test (2023-11-14T22:13:20Z).
const NOW: u64 = 1_700_000_000;

/// Provider id used by most tests.
const PROVIDER_ID: &str = "contract-provider";

/// A provider config pointing at `server` with the `/v1` version segment, so
/// a network fetch must request `GET /v1/models`.
fn mock_cfg(server: &MockServer) -> ProviderConfig {
    ProviderConfig {
        kind: ProviderKind::OpenAiCompat,
        label: "contract-test".to_string(),
        base_url: format!("{}/v1", server.uri()),
        model: "test-model".to_string(),
        api_key: ApiKeySource::None,
        context_window: None,
        max_output_tokens: 4096,
        allow_insecure_http: false,
        headers: BTreeMap::new(),
    }
}

/// OpenAI-compatible models body for `ids`.
fn models_body(ids: &[&str]) -> serde_json::Value {
    let data: Vec<serde_json::Value> = ids.iter().map(|id| serde_json::json!({"id": id})).collect();
    serde_json::json!({"data": data})
}

/// Mount a `GET /v1/models` mock returning `ids` with status 200.
async fn mock_models_ok(server: &MockServer, ids: &[&str]) {
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(models_body(ids)))
        .mount(server)
        .await;
}

/// Mount a `GET /v1/models` mock returning HTTP 500.
async fn mock_models_500(server: &MockServer) {
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
        .mount(server)
        .await;
}

/// Write `file` to `path` as JSON.
fn write_cache(path: &Path, file: &ModelsCacheFile) {
    let text = serde_json::to_string(file).expect("cache file serializes");
    std::fs::write(path, text).expect("seed cache file writes");
}

/// Read the cache file at `path` back through the public structs.
fn read_cache(path: &Path) -> ModelsCacheFile {
    let text = std::fs::read_to_string(path).expect("cache file was persisted");
    serde_json::from_str(&text).expect("cache file parses via public structs")
}

/// Seed a single-provider cache entry stamped at the absolute
/// `fetched_at_unix` and return its path inside a temp dir that must be
/// kept alive for the duration of the test.
fn seed_cache_at(
    cfg: &ProviderConfig,
    dir: &tempfile::TempDir,
    provider: &str,
    fetched_at_unix: u64,
    ids: &[&str],
) -> PathBuf {
    let path = dir.path().join("models.json");
    let mut providers = BTreeMap::new();
    providers.insert(
        provider.to_string(),
        CachedModels {
            fetched_at_unix,
            scope: wit_core::providers::model_cache_scope(cfg, false),
            models: ids.iter().map(ToString::to_string).collect(),
            reasoning_efforts: BTreeMap::new(),
        },
    );
    write_cache(
        &path,
        &ModelsCacheFile {
            version: 1,
            providers,
        },
    );
    path
}

/// Seed a single-provider cache entry `age_secs` old and return its path
/// inside a temp dir that must be kept alive for the duration of the test.
fn seed_cache(
    cfg: &ProviderConfig,
    dir: &tempfile::TempDir,
    provider: &str,
    age_secs: u64,
    ids: &[&str],
) -> PathBuf {
    seed_cache_at(cfg, dir, provider, NOW - age_secs, ids)
}

fn ids_of(models: &[ModelInfo]) -> Vec<&str> {
    models.iter().map(|m| m.id.as_str()).collect()
}

#[test]
fn ttl_is_24_hours() {
    assert_eq!(MODELS_TTL_SECS, 86_400);
}

#[test]
fn future_skew_bound_is_five_minutes() {
    assert_eq!(MAX_FUTURE_SKEW_SECS, 300);
}

#[tokio::test]
async fn fresh_cache_avoids_http() {
    let server = MockServer::start().await;
    // No mock is mounted: any HTTP request would 404 and fail or fall back,
    // so the received-request count below is the real assertion.
    let dir = tempfile::tempdir().expect("temp dir works");
    let path = seed_cache(
        &mock_cfg(&server),
        &dir,
        PROVIDER_ID,
        100,
        &["cached-a", "cached-b"],
    );

    let (models, from_cache) =
        list_models_cached(&mock_cfg(&server), PROVIDER_ID, None, &path, NOW, false)
            .await
            .expect("fresh cache hits");
    assert!(from_cache, "fresh entry must come from cache");
    assert_eq!(ids_of(&models), ["cached-a", "cached-b"]);

    let received = server
        .received_requests()
        .await
        .expect("request recording enabled");
    assert!(
        received.is_empty(),
        "fresh cache must avoid HTTP, got {} request(s)",
        received.len()
    );
}

#[tokio::test]
async fn stale_cache_fetches_and_persists() {
    let server = MockServer::start().await;
    mock_models_ok(&server, &["fresh-b", "fresh-a"]).await;
    let dir = tempfile::tempdir().expect("temp dir works");
    let path = seed_cache(&mock_cfg(&server), &dir, PROVIDER_ID, 90_000, &["stale"]);

    let (models, from_cache) =
        list_models_cached(&mock_cfg(&server), PROVIDER_ID, None, &path, NOW, false)
            .await
            .expect("stale cache refetches");
    assert!(!from_cache, "refetch must not be marked from_cache");
    // Provider listing sorts and dedups (Task 4 contract).
    assert_eq!(ids_of(&models), ["fresh-a", "fresh-b"]);

    let stored = read_cache(&path);
    let entry = stored
        .providers
        .get(PROVIDER_ID)
        .expect("provider entry persisted");
    assert_eq!(entry.fetched_at_unix, NOW);
    assert_eq!(
        entry.models,
        vec!["fresh-a".to_string(), "fresh-b".to_string()]
    );
}

#[tokio::test]
async fn fetch_failure_falls_back_to_stale_cache() {
    let server = MockServer::start().await;
    mock_models_500(&server).await;
    let dir = tempfile::tempdir().expect("temp dir works");
    let path = seed_cache(
        &mock_cfg(&server),
        &dir,
        PROVIDER_ID,
        90_000,
        &["stale-a", "stale-b"],
    );

    let (models, from_cache) =
        list_models_cached(&mock_cfg(&server), PROVIDER_ID, None, &path, NOW, false)
            .await
            .expect("stale fallback must not error");
    assert!(from_cache, "fallback must be marked from_cache");
    assert_eq!(ids_of(&models), ["stale-a", "stale-b"]);
}

#[tokio::test]
async fn fetch_failure_without_cache_is_an_error() {
    let server = MockServer::start().await;
    mock_models_500(&server).await;
    let dir = tempfile::tempdir().expect("temp dir works");
    let path = dir.path().join("models.json");

    let err = list_models_cached(&mock_cfg(&server), PROVIDER_ID, None, &path, NOW, false)
        .await
        .expect_err("500 with no cache must fail");
    assert!(
        matches!(err, WitError::Provider(_)),
        "must be WitError::Provider, got: {err}"
    );
}

#[tokio::test]
async fn missing_cache_file_fetches_from_network() {
    let server = MockServer::start().await;
    mock_models_ok(&server, &["m1"]).await;
    let dir = tempfile::tempdir().expect("temp dir works");
    let path = dir.path().join("models.json");
    assert!(!path.exists(), "precondition: no cache file");

    let (models, from_cache) =
        list_models_cached(&mock_cfg(&server), PROVIDER_ID, None, &path, NOW, false)
            .await
            .expect("missing cache must fetch");
    assert!(!from_cache, "network fetch must not be marked from_cache");
    assert_eq!(ids_of(&models), ["m1"]);
    let stored = read_cache(&path);
    assert_eq!(stored.providers[PROVIDER_ID].fetched_at_unix, NOW);
}

#[tokio::test]
async fn corrupt_cache_file_behaves_like_empty_cache() {
    let server = MockServer::start().await;
    mock_models_ok(&server, &["m1"]).await;
    let dir = tempfile::tempdir().expect("temp dir works");
    let path = dir.path().join("models.json");
    std::fs::write(&path, "{ not valid json").expect("corrupt seed writes");

    let (models, from_cache) =
        list_models_cached(&mock_cfg(&server), PROVIDER_ID, None, &path, NOW, false)
            .await
            .expect("corrupt cache must not error");
    assert!(!from_cache, "corrupt cache must fetch, not serve cache");
    assert_eq!(ids_of(&models), ["m1"]);
}

#[tokio::test]
async fn other_providers_are_preserved_on_refresh() {
    let server = MockServer::start().await;
    mock_models_ok(&server, &["new-a"]).await;
    let dir = tempfile::tempdir().expect("temp dir works");
    let path = dir.path().join("models.json");
    let mut providers = BTreeMap::new();
    providers.insert(
        "a".to_string(),
        CachedModels {
            fetched_at_unix: NOW - 90_000,
            scope: wit_core::providers::model_cache_scope(&mock_cfg(&server), false),
            models: vec!["old-a".to_string()],
            reasoning_efforts: BTreeMap::new(),
        },
    );
    providers.insert(
        "b".to_string(),
        CachedModels {
            fetched_at_unix: NOW - 100,
            scope: None,
            models: vec!["keep-b".to_string()],
            reasoning_efforts: BTreeMap::new(),
        },
    );
    write_cache(
        &path,
        &ModelsCacheFile {
            version: 1,
            providers,
        },
    );

    let (models, from_cache) = list_models_cached(&mock_cfg(&server), "a", None, &path, NOW, false)
        .await
        .expect("refresh of a works");
    assert!(!from_cache);
    assert_eq!(ids_of(&models), ["new-a"]);

    let stored = read_cache(&path);
    assert_eq!(stored.providers["a"].models, vec!["new-a".to_string()]);
    assert_eq!(stored.providers["a"].fetched_at_unix, NOW);
    assert_eq!(stored.providers["b"].models, vec!["keep-b".to_string()]);
    assert_eq!(stored.providers["b"].fetched_at_unix, NOW - 100);
}

#[tokio::test]
async fn force_true_bypasses_fresh_cache() {
    let server = MockServer::start().await;
    mock_models_ok(&server, &["live"]).await;
    let dir = tempfile::tempdir().expect("temp dir works");
    let path = seed_cache(&mock_cfg(&server), &dir, PROVIDER_ID, 100, &["cached"]);

    let (models, from_cache) =
        list_models_cached(&mock_cfg(&server), PROVIDER_ID, None, &path, NOW, true)
            .await
            .expect("force refresh works");
    assert!(!from_cache, "force must hit the network");
    assert_eq!(ids_of(&models), ["live"]);

    let received = server
        .received_requests()
        .await
        .expect("request recording enabled");
    assert_eq!(received.len(), 1, "force must issue exactly one request");
}

#[tokio::test]
async fn exact_ttl_boundary_is_still_fresh() {
    let server = MockServer::start().await;
    // No mock: any HTTP request would 404, so success proves no fetch.
    let dir = tempfile::tempdir().expect("temp dir works");
    let path = seed_cache(
        &mock_cfg(&server),
        &dir,
        PROVIDER_ID,
        MODELS_TTL_SECS,
        &["edge"],
    );

    let (models, from_cache) =
        list_models_cached(&mock_cfg(&server), PROVIDER_ID, None, &path, NOW, false)
            .await
            .expect("boundary-age cache hits");
    assert!(from_cache, "age == TTL must still count as fresh");
    assert_eq!(ids_of(&models), ["edge"]);

    let received = server
        .received_requests()
        .await
        .expect("request recording enabled");
    assert!(
        received.is_empty(),
        "boundary-fresh cache must avoid HTTP, got {} request(s)",
        received.len()
    );
}

#[tokio::test]
async fn future_timestamp_counts_as_fresh() {
    let server = MockServer::start().await;
    // No mock is mounted: any HTTP request would 404 and either error or
    // fall back to the stale entry with the same asserted ids, so the
    // received-request count below is what makes this test discriminating.
    let dir = tempfile::tempdir().expect("temp dir works");
    let path = seed_cache_at(
        &mock_cfg(&server),
        &dir,
        PROVIDER_ID,
        NOW + 100,
        &["skewed"],
    );

    let (models, from_cache) =
        list_models_cached(&mock_cfg(&server), PROVIDER_ID, None, &path, NOW, false)
            .await
            .expect("skewed-future cache hits");
    assert!(from_cache, "small future skew must count as fresh");
    assert_eq!(ids_of(&models), ["skewed"]);

    let received = server
        .received_requests()
        .await
        .expect("request recording enabled");
    assert!(
        received.is_empty(),
        "skewed-future cache must avoid HTTP, got {} request(s)",
        received.len()
    );
}

#[tokio::test]
async fn future_timestamp_within_skew_is_fresh() {
    let server = MockServer::start().await;
    // No mock mounted: the zero-request assertion is the discriminating
    // check (a stale fallback would return the same ids).
    let dir = tempfile::tempdir().expect("temp dir works");
    let path = seed_cache_at(
        &mock_cfg(&server),
        &dir,
        PROVIDER_ID,
        NOW + MAX_FUTURE_SKEW_SECS,
        &["skewed"],
    );

    let (models, from_cache) =
        list_models_cached(&mock_cfg(&server), PROVIDER_ID, None, &path, NOW, false)
            .await
            .expect("skew-boundary cache hits");
    assert!(from_cache, "future skew at the bound must count as fresh");
    assert_eq!(ids_of(&models), ["skewed"]);

    let received = server
        .received_requests()
        .await
        .expect("request recording enabled");
    assert!(
        received.is_empty(),
        "skew-boundary cache must avoid HTTP, got {} request(s)",
        received.len()
    );
}

#[tokio::test]
async fn future_timestamp_beyond_skew_refetches() {
    let server = MockServer::start().await;
    mock_models_ok(&server, &["live"]).await;
    let dir = tempfile::tempdir().expect("temp dir works");
    let path = seed_cache_at(
        &mock_cfg(&server),
        &dir,
        PROVIDER_ID,
        NOW + MAX_FUTURE_SKEW_SECS + 1,
        &["frozen"],
    );

    let (models, from_cache) =
        list_models_cached(&mock_cfg(&server), PROVIDER_ID, None, &path, NOW, false)
            .await
            .expect("beyond-skew cache refetches");
    assert!(!from_cache, "future skew past the bound must refetch");
    assert_eq!(ids_of(&models), ["live"]);

    let received = server
        .received_requests()
        .await
        .expect("request recording enabled");
    assert_eq!(
        received.len(),
        1,
        "beyond-skew refetch must hit the network"
    );

    let stored = read_cache(&path);
    assert_eq!(stored.providers[PROVIDER_ID].fetched_at_unix, NOW);
    assert_eq!(
        stored.providers[PROVIDER_ID].models,
        vec!["live".to_string()]
    );
}

#[tokio::test]
async fn cache_write_failure_still_returns_fresh_models() {
    let server = MockServer::start().await;
    mock_models_ok(&server, &["live"]).await;
    // Portable unwritable location: `path` is a child of a regular file, so
    // no implementation can create or write it on any platform.
    let dir = tempfile::tempdir().expect("temp dir works");
    let blocker = dir.path().join("blocker");
    std::fs::write(&blocker, b"not a directory").expect("blocker file writes");
    let path = blocker.join("models.json");

    let (models, from_cache) =
        list_models_cached(&mock_cfg(&server), PROVIDER_ID, None, &path, NOW, false)
            .await
            .expect("unwritable cache must still return fresh models");
    assert!(!from_cache);
    assert_eq!(ids_of(&models), ["live"]);
}

/// `(id, levels)` pairs for compact assertions on a model list.
fn levels_of(models: &[ModelInfo]) -> Vec<(&str, Vec<&str>)> {
    models
        .iter()
        .map(|model| {
            (
                model.id.as_str(),
                model
                    .reasoning_efforts
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>(),
            )
        })
        .collect()
}

#[tokio::test]
async fn cache_roundtrip_preserves_reasoning_efforts() {
    let server = MockServer::start().await;
    // `glm-5.3-flash` reports no metadata: the known fallback applies, and
    // the resulting levels must survive the cache roundtrip too.
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [
                {"id": "go-a", "capabilities": {"reasoning": {"effort": ["low", "high", "max"]}}},
                {"id": "glm-5.3-flash"},
                {"id": "mystery"}
            ]
        })))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().expect("temp dir works");
    let path = dir.path().join("models.json");

    let (fresh, from_cache) =
        list_models_cached(&mock_cfg(&server), PROVIDER_ID, None, &path, NOW, false)
            .await
            .expect("first fetch works");
    assert!(!from_cache);
    let all_levels = vec!["none", "minimal", "low", "medium", "high", "xhigh", "max"];
    let expected = [
        ("glm-5.3-flash", all_levels.clone()),
        ("go-a", vec!["low", "high", "max"]),
        ("mystery", Vec::new()),
    ];
    assert_eq!(levels_of(&fresh), expected);

    // Stored per model; models without levels are omitted so the fallback
    // keeps applying after a cache hit.
    let stored = read_cache(&path);
    let efforts = &stored.providers[PROVIDER_ID].reasoning_efforts;
    assert_eq!(
        efforts.get("go-a").map(Vec::as_slice),
        Some(["low".to_string(), "high".to_string(), "max".to_string()].as_slice())
    );
    let all_levels_owned: Vec<String> = all_levels
        .iter()
        .map(|level| (*level).to_string())
        .collect();
    assert_eq!(
        efforts.get("glm-5.3-flash"),
        Some(&all_levels_owned),
        "fallback levels are cached for a gateway without metadata"
    );
    assert!(
        !efforts.contains_key("mystery"),
        "empty levels are not stored"
    );

    // A fresh cache hit yields the same levels without touching the network.
    let (cached, from_cache) =
        list_models_cached(&mock_cfg(&server), PROVIDER_ID, None, &path, NOW, false)
            .await
            .expect("cache hit works");
    assert!(from_cache);
    assert_eq!(levels_of(&cached), expected);
    let received = server
        .received_requests()
        .await
        .expect("request recording enabled");
    assert_eq!(
        received.len(),
        1,
        "the second call must be served from cache"
    );
}

#[tokio::test]
async fn old_cache_without_reasoning_efforts_map_still_loads() {
    let server = MockServer::start().await;
    // No mock: any HTTP request would 404, so the load below proves the old
    // file is served from cache.
    let dir = tempfile::tempdir().expect("temp dir works");
    let path = dir.path().join("models.json");
    let legacy = format!(
        r#"{{"version":1,"providers":{{"{PROVIDER_ID}":{{"fetched_at_unix":{},"scope":"{}","models":["glm-5.3-flash","mystery"]}}}}}}"#,
        NOW - 100,
        wit_core::providers::model_cache_scope(&mock_cfg(&server), false).unwrap()
    );
    std::fs::write(&path, legacy).expect("legacy cache seed writes");

    let (models, from_cache) =
        list_models_cached(&mock_cfg(&server), PROVIDER_ID, None, &path, NOW, false)
            .await
            .expect("legacy cache loads");
    assert!(from_cache, "legacy entry is fresh and must be served");
    let all_levels = vec!["none", "minimal", "low", "medium", "high", "xhigh", "max"];
    assert_eq!(
        levels_of(&models),
        [("glm-5.3-flash", all_levels), ("mystery", Vec::new()),],
        "missing levels fall back to known_reasoning_efforts"
    );
}

#[tokio::test]
async fn simultaneous_refreshes_preserve_all_provider_entries() {
    use std::time::Duration;
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_delay(Duration::from_millis(100))
                .set_body_json(models_body(&["fresh"])),
        )
        .expect(2)
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let path = seed_cache(
        &mock_cfg(&server),
        &dir,
        "existing",
        100,
        &["existing-model"],
    );
    let cfg = mock_cfg(&server);
    let (first, second) = tokio::join!(
        list_models_cached(&cfg, "first", None, &path, NOW, true),
        list_models_cached(&cfg, "second", None, &path, NOW, true),
    );
    assert!(!first.unwrap().1);
    assert!(!second.unwrap().1);
    let file = read_cache(&path);
    assert_eq!(file.providers.len(), 3);
    for id in ["existing", "first", "second"] {
        assert!(file.providers.contains_key(id), "missing {id}");
    }
}

#[tokio::test]
async fn oversized_cache_is_ignored_and_replaced_on_success() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("models.json");
    let file = std::fs::File::create(&path).unwrap();
    file.set_len(17 * 1024 * 1024).unwrap();
    drop(file);
    let server = MockServer::start().await;
    mock_models_ok(&server, &["fresh"]).await;
    let (models, from_cache) =
        list_models_cached(&mock_cfg(&server), PROVIDER_ID, None, &path, NOW, false)
            .await
            .unwrap();
    assert!(!from_cache);
    assert_eq!(ids_of(&models), vec!["fresh"]);
    assert!(std::fs::metadata(&path).unwrap().len() < 4096);
}
