//! Model-list cache with TTL and stale fallback.
//!
//! The cache file (`models-cache.json`, schema version 1) maps provider ids
//! to their last successfully fetched model lists. It is best-effort: read
//! failures behave like an empty cache and write failures never fail the
//! command.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::config::ProviderConfig;
use crate::error::Result;
use crate::providers::{
    ModelInfo, ProviderClient, canonical_reasoning_efforts, known_reasoning_efforts,
};
use crate::secrets::SecretString;

/// Schema version of [`ModelsCacheFile`].
pub const MODELS_CACHE_VERSION: u32 = 1;

/// Time-to-live of a cached model list, in seconds (24 hours).
pub const MODELS_TTL_SECS: u64 = 86_400;

/// Bound local cache reads and writes independently of the provider response
/// cap; the cache can contain model lists from multiple providers.
const MAX_CACHE_BYTES: usize = 16 * 1024 * 1024;

/// Maximum tolerated clock skew for cache timestamps, in seconds.
///
/// A `fetched_at_unix` further than this beyond `now_unix` is treated as
/// stale (a forward clock jump must not freeze an entry "fresh" for years).
pub const MAX_FUTURE_SKEW_SECS: u64 = 300;

/// Persisted model-list cache: one entry per provider id.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelsCacheFile {
    /// Schema version; always [`MODELS_CACHE_VERSION`].
    #[serde(default)]
    pub version: u32,
    /// Cached model lists keyed by provider id.
    #[serde(default)]
    pub providers: BTreeMap<String, CachedModels>,
}

/// Cached model list of a single provider.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedModels {
    /// Unix timestamp (seconds) of the successful fetch.
    pub fetched_at_unix: u64,
    /// Non-secret configuration identity; absent in older caches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// Sorted, deduplicated model ids.
    pub models: Vec<String>,
    /// Reasoning-effort levels reported per model id, in provider order.
    ///
    /// Only models with at least one reported level are stored: a missing
    /// entry means "the provider reported none", so a cache written before
    /// this field existed (or by a gateway without metadata) still yields
    /// the [`known_reasoning_efforts`] fallback on read. Defaulted on
    /// deserialization and omitted when empty, so the schema version is
    /// unchanged and old files load as-is.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub reasoning_efforts: BTreeMap<String, Vec<String>>,
}

/// List models, serving from the on-disk cache when it is fresh.
///
/// The cache file is loaded best-effort: a missing, unreadable or corrupt
/// file behaves like an empty cache and never fails the command.
///
/// A cached entry for `provider_id` is fresh when it is no older than
/// `MODELS_TTL_SECS` and no further in the future than
/// `MAX_FUTURE_SKEW_SECS` (small clock-skew tolerance), and `!force`.
/// Only entries with a matching non-secret configuration scope are eligible.
/// Fresh entries are returned with `from_cache = true` without touching
/// the network. Anything older — or further in the future — is stale and
/// gets refetched and rewritten with `now_unix`.
///
/// Otherwise the provider is queried. On success only this provider's entry
/// is updated (`fetched_at_unix = now_unix`, ids sorted and deduplicated);
/// every other provider's entry is preserved and the file is written
/// atomically. A cache-write failure is best-effort: the fresh models are
/// still returned with `from_cache = false`. On fetch error the stale
/// cached entry (when any) is returned with `from_cache = true` — unless
/// `force` is set, in which case the fetch error is returned so an explicit
/// refresh never silently serves stale data. Without a cached entry the
/// original provider error is returned.
pub async fn list_models_cached(
    cfg: &ProviderConfig,
    provider_id: &str,
    key: Option<SecretString>,
    cache_path: &Path,
    now_unix: u64,
    force: bool,
) -> Result<(Vec<ModelInfo>, bool)> {
    let scope = model_cache_scope(cfg, key.is_some());
    // Custom headers can convey routing or credentials. Avoid retaining
    // either their values or a reusable credential fingerprint.
    if scope.is_none() {
        let client = ProviderClient::build(cfg, key)?;
        return client.list_models().await.map(|models| (models, false));
    }
    let path = cache_path.to_path_buf();
    let cached = tokio::task::spawn_blocking(move || load_cache(&path))
        .await
        .unwrap_or_default();
    let stale = cached
        .providers
        .get(provider_id)
        .filter(|entry| entry.scope == scope)
        .cloned();
    if !force
        && let Some(entry) = &stale
        && is_fresh(entry.fetched_at_unix, now_unix)
    {
        return Ok((to_model_infos(entry), true));
    }
    let client = ProviderClient::build(cfg, key)?;
    match client.list_models().await {
        Ok(models) => {
            // Sorted + deduplicated by id (first entry wins), each carrying
            // the levels the provider reported for it.
            let mut by_id: BTreeMap<String, Vec<String>> = BTreeMap::new();
            for model in models {
                by_id.entry(model.id).or_insert_with(|| {
                    canonical_reasoning_efforts(model.reasoning_efforts.iter().map(String::as_str))
                });
            }
            let ids: Vec<String> = by_id.keys().cloned().collect();
            let reasoning_efforts: BTreeMap<String, Vec<String>> = by_id
                .iter()
                .filter(|(_, efforts)| !efforts.is_empty())
                .map(|(id, efforts)| (id.clone(), efforts.clone()))
                .collect();
            let entry = CachedModels {
                fetched_at_unix: now_unix,
                scope,
                models: ids,
                reasoning_efforts,
            };
            let path = cache_path.to_path_buf();
            let id = provider_id.to_string();
            let result = tokio::task::spawn_blocking(move || update_cache(&path, id, entry)).await;
            match result {
                Ok(Ok(())) => {}
                Ok(Err(error)) => tracing::warn!(
                    path = %cache_path.display(),
                    %error,
                    "model-list cache write failed; returning fresh models anyway"
                ),
                Err(error) => tracing::warn!(
                    %error,
                    "model-list cache task failed; returning fresh models anyway"
                ),
            }
            Ok((
                by_id
                    .into_iter()
                    .map(|(id, reasoning_efforts)| ModelInfo {
                        id,
                        reasoning_efforts,
                    })
                    .collect(),
                false,
            ))
        }
        Err(error) => {
            if force {
                return Err(error);
            }
            if let Some(entry) = stale {
                Ok((to_model_infos(&entry), true))
            } else {
                Err(error)
            }
        }
    }
}

/// Identity of a cacheable provider configuration (never the resolved key).
/// Custom headers, invalid URLs and URL credentials are deliberately uncacheable.
pub fn model_cache_scope(cfg: &ProviderConfig, has_key: bool) -> Option<String> {
    use sha2::{Digest, Sha256};
    let url = url::Url::parse(&cfg.base_url).ok()?;
    if !cfg.headers.is_empty()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let data = serde_json::to_vec(&(&cfg.kind, &cfg.base_url, &cfg.api_key, has_key)).ok()?;
    Some(hex::encode(Sha256::digest(data)))
}

/// A cached entry is fresh when its age is within the TTL and it is not
/// further in the future than the skew tolerance.
///
/// `saturating_sub` alone would map any future timestamp to age zero, so a
/// forward clock jump could freeze an entry "fresh" for years. The
/// `saturating_add` bound caps that: anything beyond `MAX_FUTURE_SKEW_SECS`
/// in the future is stale and gets refetched.
fn is_fresh(fetched_at_unix: u64, now_unix: u64) -> bool {
    fetched_at_unix <= now_unix.saturating_add(MAX_FUTURE_SKEW_SECS)
        && now_unix.saturating_sub(fetched_at_unix) <= MODELS_TTL_SECS
}

/// Cached ids as [`ModelInfo`] values, each with its cached reasoning-effort
/// levels or — for a model without cached levels — the
/// [`known_reasoning_efforts`] fallback.
fn to_model_infos(entry: &CachedModels) -> Vec<ModelInfo> {
    entry
        .models
        .iter()
        .map(|id| {
            let reasoning_efforts = entry
                .reasoning_efforts
                .get(id)
                .map(|efforts| canonical_reasoning_efforts(efforts.iter().map(String::as_str)))
                .filter(|efforts| !efforts.is_empty())
                .unwrap_or_else(|| known_reasoning_efforts(id));
            ModelInfo {
                id: id.clone(),
                reasoning_efforts,
            }
        })
        .collect()
}

/// Load the cache file; any failure behaves like an empty cache.
///
/// The schema version is not gated on read: unknown versions are parsed
/// tolerantly and always rewritten as [`MODELS_CACHE_VERSION`] on the next
/// successful fetch. Only structurally unreadable JSON falls back to empty.
fn load_cache(path: &Path) -> ModelsCacheFile {
    let read = || -> std::io::Result<Vec<u8>> {
        let metadata = std::fs::metadata(path)?;
        if !metadata.is_file() || metadata.len() > MAX_CACHE_BYTES as u64 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "invalid model-list cache size or type",
            ));
        }
        let mut raw = Vec::new();
        std::fs::File::open(path)?
            .take(MAX_CACHE_BYTES as u64 + 1)
            .read_to_end(&mut raw)?;
        if raw.len() > MAX_CACHE_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "model-list cache exceeded size cap",
            ));
        }
        Ok(raw)
    };
    let raw = match read() {
        Ok(raw) => raw,
        // A missing file is the normal cold-start case: stay silent.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return ModelsCacheFile::default();
        }
        Err(error) => {
            tracing::debug!(
                path = %path.display(),
                %error,
                "model-list cache is unreadable; treating it as empty"
            );
            return ModelsCacheFile::default();
        }
    };
    match serde_json::from_slice(&raw) {
        Ok(file) => file,
        Err(error) => {
            tracing::debug!(
                path = %path.display(),
                %error,
                "model-list cache is corrupt; treating it as empty"
            );
            ModelsCacheFile::default()
        }
    }
}

/// Serialize the read-modify-write transaction across processes and threads.
/// Do not hold the lock across HTTP calls. Re-read after acquiring it so
/// a concurrent refresh of another provider cannot be overwritten.
fn update_cache(path: &Path, id: String, entry: CachedModels) -> Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let mut lock_path = path.as_os_str().to_os_string();
    lock_path.push(".lock");
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)?;
    let started = std::time::Instant::now();
    loop {
        match lock.try_lock() {
            Ok(()) => break,
            Err(std::fs::TryLockError::WouldBlock)
                if started.elapsed() < std::time::Duration::from_millis(500) =>
            {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "model-list cache lock busy",
                )
                .into());
            }
            Err(std::fs::TryLockError::Error(error)) => return Err(error.into()),
        }
    }
    let mut file = load_cache(path);
    file.version = MODELS_CACHE_VERSION;
    // An older in-flight refresh must not replace a newer snapshot.
    if file.providers.get(&id).is_none_or(|current| {
        current.fetched_at_unix <= entry.fetched_at_unix
            || current.fetched_at_unix > entry.fetched_at_unix.saturating_add(MAX_FUTURE_SKEW_SECS)
    }) {
        file.providers.insert(id, entry);
        store_cache(path, &file)?;
    }
    Ok(())
}

/// Write the cache file atomically: a temp file in the target directory is
/// renamed over the destination. Creates the parent directory as needed.
fn store_cache(path: &Path, file: &ModelsCacheFile) -> Result<()> {
    let raw = serde_json::to_string_pretty(file)?;
    if raw.len() > MAX_CACHE_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "model-list cache exceeded size cap",
        )
        .into());
    }
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    if let Some(dir) = parent {
        std::fs::create_dir_all(dir)?;
    }
    let dir: &Path = parent.unwrap_or_else(|| Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(raw.as_bytes())?;
    tmp.persist(path).map(|_| ()).map_err(|error| error.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::config::{ApiKeySource, ProviderKind};

    fn cfg(server_uri: &str) -> ProviderConfig {
        ProviderConfig {
            kind: ProviderKind::OpenAiCompat,
            label: "test".to_string(),
            base_url: format!("{server_uri}/v1"),
            model: "m1".to_string(),
            api_key: ApiKeySource::None,
            context_window: None,
            max_output_tokens: 4096,
            allow_insecure_http: false,
            headers: BTreeMap::new(),
        }
    }

    fn write_cache(path: &Path, file: &ModelsCacheFile) {
        let raw = serde_json::to_string_pretty(file).unwrap();
        std::fs::write(path, raw).unwrap();
    }

    fn fresh_file(cfg: &ProviderConfig, now_unix: u64, models: &[&str]) -> ModelsCacheFile {
        ModelsCacheFile {
            version: MODELS_CACHE_VERSION,
            providers: BTreeMap::from([(
                "main".to_string(),
                CachedModels {
                    fetched_at_unix: now_unix - 100,
                    scope: model_cache_scope(cfg, false),
                    models: models.iter().map(|m| (*m).to_string()).collect(),
                    reasoning_efforts: BTreeMap::new(),
                },
            )]),
        }
    }

    #[test]
    fn busy_cache_lock_does_not_wait_indefinitely() {
        let dir = tempfile::tempdir().unwrap();
        let cache_path = dir.path().join("models-cache.json");
        let lock = std::fs::File::create(dir.path().join("models-cache.json.lock")).unwrap();
        lock.lock().unwrap();
        let started = std::time::Instant::now();
        let err = update_cache(&cache_path, "main".into(), CachedModels::default()).unwrap_err();
        assert!(
            matches!(err, crate::WitError::Io(ref e) if e.kind() == std::io::ErrorKind::TimedOut)
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        assert!(!cache_path.exists());
        drop(lock);
        update_cache(&cache_path, "main".into(), CachedModels::default()).unwrap();
        assert!(cache_path.exists());
    }

    #[tokio::test]
    async fn fresh_cache_avoids_http() {
        use wiremock::{MockServer, Request};

        let server = MockServer::start().await;
        // No mock is mounted: any HTTP request falls through to a 404 and
        // would fail the call, so success proves the network was untouched.
        let dir = tempfile::TempDir::new().unwrap();
        let cache_path = dir.path().join("models-cache.json");
        write_cache(
            &cache_path,
            &fresh_file(&cfg(&server.uri()), 1_000_000, &["m1"]),
        );

        let (models, from_cache) = list_models_cached(
            &cfg(&server.uri()),
            "main",
            None,
            &cache_path,
            1_000_000,
            false,
        )
        .await
        .unwrap();
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["m1"]
        );
        assert!(from_cache);
        let received: Option<Vec<Request>> = server.received_requests().await;
        assert!(
            received.is_none_or(|requests| requests.is_empty()),
            "fresh cache must not issue HTTP requests"
        );
    }

    #[tokio::test]
    async fn stale_cache_fetches_and_persists() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"data": [{"id": "m2"}, {"id": "m1"}]})),
            )
            .mount(&server)
            .await;
        let dir = tempfile::TempDir::new().unwrap();
        let cache_path = dir.path().join("models-cache.json");
        let mut stale = fresh_file(&cfg(&server.uri()), 1_000_000, &["old"]);
        stale.providers.get_mut("main").unwrap().fetched_at_unix = 1_000_000 - 90_000;
        write_cache(&cache_path, &stale);

        let (models, from_cache) = list_models_cached(
            &cfg(&server.uri()),
            "main",
            None,
            &cache_path,
            1_000_000,
            false,
        )
        .await
        .unwrap();
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["m1", "m2"]
        );
        assert!(!from_cache);
        let raw = std::fs::read_to_string(&cache_path).unwrap();
        let persisted: ModelsCacheFile = serde_json::from_str(&raw).unwrap();
        assert_eq!(persisted.version, MODELS_CACHE_VERSION);
        let entry = persisted.providers.get("main").unwrap();
        assert_eq!(entry.fetched_at_unix, 1_000_000);
        assert_eq!(entry.models, vec!["m1".to_string(), "m2".to_string()]);
    }

    #[tokio::test]
    async fn fetch_failure_falls_back_to_stale_cache() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
            .mount(&server)
            .await;
        let dir = tempfile::TempDir::new().unwrap();
        let cache_path = dir.path().join("models-cache.json");
        let mut stale = fresh_file(&cfg(&server.uri()), 1_000_000, &["m9"]);
        stale.providers.get_mut("main").unwrap().fetched_at_unix = 1_000_000 - 90_000;
        write_cache(&cache_path, &stale);

        let (models, from_cache) = list_models_cached(
            &cfg(&server.uri()),
            "main",
            None,
            &cache_path,
            1_000_000,
            false,
        )
        .await
        .unwrap();
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["m9"]
        );
        assert!(from_cache);
    }

    #[tokio::test]
    async fn forced_refresh_surfaces_fetch_error() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
            .mount(&server)
            .await;
        let dir = tempfile::TempDir::new().unwrap();
        let cache_path = dir.path().join("models-cache.json");
        let mut stale = fresh_file(&cfg(&server.uri()), 1_000_000, &["m9"]);
        stale.providers.get_mut("main").unwrap().fetched_at_unix = 1_000_000 - 90_000;
        write_cache(&cache_path, &stale);

        let err = list_models_cached(
            &cfg(&server.uri()),
            "main",
            None,
            &cache_path,
            1_000_000,
            true,
        )
        .await
        .unwrap_err();
        assert!(
            matches!(err, crate::error::WitError::Provider(_)),
            "forced refresh must surface the fetch error, got: {err}"
        );
    }

    #[tokio::test]
    async fn fetch_failure_without_cache_is_an_error() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        use crate::error::WitError;

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
            .mount(&server)
            .await;
        let dir = tempfile::TempDir::new().unwrap();
        let cache_path = dir.path().join("models-cache.json");

        let err = list_models_cached(
            &cfg(&server.uri()),
            "main",
            None,
            &cache_path,
            1_000_000,
            false,
        )
        .await
        .unwrap_err();
        assert!(
            matches!(err, WitError::Provider(_)),
            "expected a provider error, got: {err}"
        );
    }

    #[tokio::test]
    async fn corrupt_cache_is_treated_as_empty() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"data": [{"id": "m1"}]})),
            )
            .mount(&server)
            .await;
        let dir = tempfile::TempDir::new().unwrap();
        let cache_path = dir.path().join("models-cache.json");
        std::fs::write(&cache_path, "{not valid json").unwrap();

        let (models, from_cache) = list_models_cached(
            &cfg(&server.uri()),
            "main",
            None,
            &cache_path,
            1_000_000,
            false,
        )
        .await
        .unwrap();
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["m1"]
        );
        assert!(!from_cache);
    }

    #[tokio::test]
    async fn missing_cache_file_fetches_from_network() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"data": [{"id": "m1"}]})),
            )
            .mount(&server)
            .await;
        let dir = tempfile::TempDir::new().unwrap();
        let cache_path = dir.path().join("models-cache.json");

        let (models, from_cache) = list_models_cached(
            &cfg(&server.uri()),
            "main",
            None,
            &cache_path,
            1_000_000,
            false,
        )
        .await
        .unwrap();
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["m1"]
        );
        assert!(!from_cache);
    }

    #[tokio::test]
    async fn force_refresh_bypasses_fresh_cache() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"data": [{"id": "m2"}]})),
            )
            .mount(&server)
            .await;
        let dir = tempfile::TempDir::new().unwrap();
        let cache_path = dir.path().join("models-cache.json");
        write_cache(
            &cache_path,
            &fresh_file(&cfg(&server.uri()), 1_000_000, &["m1"]),
        );

        let (models, from_cache) = list_models_cached(
            &cfg(&server.uri()),
            "main",
            None,
            &cache_path,
            1_000_000,
            true,
        )
        .await
        .unwrap();
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["m2"]
        );
        assert!(!from_cache);
    }

    #[tokio::test]
    async fn other_providers_are_preserved_on_write() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"data": [{"id": "m1"}]})),
            )
            .mount(&server)
            .await;
        let dir = tempfile::TempDir::new().unwrap();
        let cache_path = dir.path().join("models-cache.json");
        let mut file = fresh_file(&cfg(&server.uri()), 1_000_000, &["old"]);
        file.providers.insert(
            "other".to_string(),
            CachedModels {
                fetched_at_unix: 999_000,
                scope: None,
                models: vec!["z1".to_string()],
                reasoning_efforts: BTreeMap::new(),
            },
        );
        file.providers.get_mut("main").unwrap().fetched_at_unix = 1_000_000 - 90_000;
        write_cache(&cache_path, &file);

        list_models_cached(
            &cfg(&server.uri()),
            "main",
            None,
            &cache_path,
            1_000_000,
            false,
        )
        .await
        .unwrap();
        let raw = std::fs::read_to_string(&cache_path).unwrap();
        let persisted: ModelsCacheFile = serde_json::from_str(&raw).unwrap();
        assert_eq!(
            persisted.providers.get("other"),
            Some(&CachedModels {
                fetched_at_unix: 999_000,
                scope: None,
                models: vec!["z1".to_string()],
                reasoning_efforts: BTreeMap::new(),
            }),
            "other providers must be preserved byte-for-byte"
        );
        assert_eq!(
            persisted.providers.get("main").unwrap().models,
            vec!["m1".to_string()]
        );
    }

    #[tokio::test]
    async fn future_timestamp_within_skew_counts_as_fresh() {
        use wiremock::MockServer;

        let server = MockServer::start().await;
        let dir = tempfile::TempDir::new().unwrap();
        let cache_path = dir.path().join("models-cache.json");
        let mut file = fresh_file(&cfg(&server.uri()), 1_000_000, &["m1"]);
        // Small clock skew: the entry was written slightly "in the future".
        file.providers.get_mut("main").unwrap().fetched_at_unix = 1_000_000 + MAX_FUTURE_SKEW_SECS;
        write_cache(&cache_path, &file);

        let (models, from_cache) = list_models_cached(
            &cfg(&server.uri()),
            "main",
            None,
            &cache_path,
            1_000_000,
            false,
        )
        .await
        .unwrap();
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["m1"]
        );
        assert!(from_cache);
    }

    #[tokio::test]
    async fn future_timestamp_beyond_skew_is_stale() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"data": [{"id": "live"}]})),
            )
            .mount(&server)
            .await;
        let dir = tempfile::TempDir::new().unwrap();
        let cache_path = dir.path().join("models-cache.json");
        let mut file = fresh_file(&cfg(&server.uri()), 1_000_000, &["m1"]);
        // A forward clock jump: one second past the skew tolerance.
        file.providers.get_mut("main").unwrap().fetched_at_unix =
            1_000_000 + MAX_FUTURE_SKEW_SECS + 1;
        write_cache(&cache_path, &file);

        let (models, from_cache) = list_models_cached(
            &cfg(&server.uri()),
            "main",
            None,
            &cache_path,
            1_000_000,
            false,
        )
        .await
        .unwrap();
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["live"]
        );
        assert!(!from_cache);
        // The far-future stamp is rewritten with the caller's now.
        let raw = std::fs::read_to_string(&cache_path).unwrap();
        let persisted: ModelsCacheFile = serde_json::from_str(&raw).unwrap();
        assert_eq!(
            persisted.providers.get("main").unwrap().fetched_at_unix,
            1_000_000
        );
    }

    #[tokio::test]
    async fn exact_ttl_age_counts_as_fresh() {
        use wiremock::MockServer;

        let server = MockServer::start().await;
        // No mock is mounted: any HTTP falls through to a 404, so success
        // proves the network was untouched.
        let dir = tempfile::TempDir::new().unwrap();
        let cache_path = dir.path().join("models-cache.json");
        let mut file = fresh_file(&cfg(&server.uri()), 1_000_000, &["edge"]);
        file.providers.get_mut("main").unwrap().fetched_at_unix = 1_000_000 - MODELS_TTL_SECS;
        write_cache(&cache_path, &file);

        let (models, from_cache) = list_models_cached(
            &cfg(&server.uri()),
            "main",
            None,
            &cache_path,
            1_000_000,
            false,
        )
        .await
        .unwrap();
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["edge"]
        );
        assert!(from_cache);
    }
}

#[cfg(test)]
mod identity_tests {
    use super::*;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{method, path},
    };
    #[tokio::test]
    async fn endpoint_switch_never_serves_old_or_unscoped_entries() {
        let a = MockServer::start().await;
        let b = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"data":[{"id":"old"}]})),
            )
            .mount(&a)
            .await;
        let mk = |s: &MockServer| ProviderConfig {
            kind: crate::ProviderKind::OpenAiCompat,
            label: "fixture".into(),
            base_url: format!("{}/v1", s.uri()),
            model: "m".into(),
            api_key: crate::ApiKeySource::None,
            context_window: None,
            max_output_tokens: 128,
            allow_insecure_http: false,
            headers: BTreeMap::new(),
        };
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("models.json");
        let cfg = mk(&a);
        assert!(
            !list_models_cached(&cfg, "same", None, &cache, 1000, false)
                .await
                .unwrap()
                .1
        );
        assert!(
            list_models_cached(&cfg, "same", None, &cache, 1001, false)
                .await
                .unwrap()
                .1
        );
        assert!(
            list_models_cached(&mk(&b), "same", None, &cache, 1002, false)
                .await
                .is_err()
        );
        let mut file = load_cache(&cache);
        file.providers.get_mut("same").unwrap().scope = None;
        store_cache(&cache, &file).unwrap();
        assert!(
            !list_models_cached(&cfg, "same", None, &cache, 1003, false)
                .await
                .unwrap()
                .1
        );
        let mut custom = cfg.clone();
        custom
            .headers
            .insert("X-Fixture".into(), "not-persisted".into());
        assert!(
            !list_models_cached(&custom, "same", None, &cache, 1004, false)
                .await
                .unwrap()
                .1
        );
        assert!(
            !std::fs::read_to_string(cache)
                .unwrap()
                .contains("not-persisted")
        );
    }
}
