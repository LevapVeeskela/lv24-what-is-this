//! The updater orchestration: check, stage, install and roll back.
//!
//! Release ordering is by semantic version, never by upload time. A release
//! is only considered when it carries a signed manifest whose signature
//! verifies against a key embedded in this build, whose tag matches the
//! manifest version, whose channel matches the GitHub prerelease flag, and
//! which carries an asset for the requested kind (CLI archive or GUI bundle)
//! on the running platform with a valid SHA-256.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::channel::Channel;
use crate::error::{Result, UpdateError};
use crate::github::{GitHubRelease, Http, MAX_DOWNLOAD_BYTES, ReleaseSource};
use crate::manifest::{
    AssetKind, MANIFEST_ASSET, MAX_MANIFEST_BYTES, MAX_SIGNATURE_BYTES, ReleaseAsset,
    ReleaseManifest, SIGNATURE_ASSET, SUPPORTED_CONFIG_VERSION, TrustedKeys, is_valid_sha256,
    normalize_sha256, parse_version,
};
use crate::staging::{
    ApplyReport, RollbackReport, apply_archive_payload, prune_versions, rollback, verify_file,
    version_dir,
};
use crate::state::{APPLY_LOCK_FILE, CheckLock, STALE_APPLY_LOCK_SECS, now_unix, try_lock_file};

/// Public product repository publishing releases (confirm before first tag).
pub const DEFAULT_REPO: &str = "LevapVeeskela/lv24-what-is-this";
/// Environment override for the release repository (maintainer/test seam).
pub const ENV_REPO: &str = "WIT_UPDATE_REPO";
/// Environment override for the API root (maintainer/test seam, loopback only
/// for plain HTTP).
pub const ENV_API_BASE: &str = "WIT_UPDATE_API_BASE";

/// Construction options for [`Updater`].
#[derive(Clone)]
pub struct UpdaterOptions {
    /// `owner/name`; defaults to [`DEFAULT_REPO`].
    pub repo: Option<String>,
    /// API root; defaults to [`crate::github::DEFAULT_API_BASE`].
    pub api_base: Option<String>,
    /// Subscription channel.
    pub channel: Channel,
    /// Version of the running build.
    pub current_version: String,
    /// Target OS; defaults to `std::env::consts::OS`.
    pub os: Option<String>,
    /// Target architecture; defaults to `std::env::consts::ARCH`.
    pub arch: Option<String>,
    /// Trusted keys; defaults to the keys embedded in this build.
    pub keys: Option<TrustedKeys>,
    /// GitHub API token (never sent to asset downloads).
    pub token: Option<String>,
    /// Staging root (`.../updates`).
    pub update_dir: PathBuf,
    /// Directory holding the installed binaries.
    pub install_dir: PathBuf,
    /// HTTP timeout; defaults to 60 s.
    pub timeout: Option<Duration>,
}

/// A verified release newer than the running build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    /// Verified manifest.
    pub manifest: ReleaseManifest,
    /// Parsed manifest version (equals the Git tag).
    pub version: semver::Version,
    /// Channel implied by the GitHub prerelease flag.
    pub channel: Channel,
    /// Archive selected for the updater's [`AssetKind`] and the running
    /// platform (`cli` for a CLI-only build, `gui` for the desktop bundle).
    pub asset: ReleaseAsset,
}

impl ReleaseInfo {
    /// True when the release expects a newer config schema than this build.
    pub fn requires_newer_config(&self) -> bool {
        self.manifest.requires_newer_config()
    }
}

/// The updater for one build, platform, channel and asset kind.
#[derive(Clone)]
pub struct Updater {
    source: ReleaseSource,
    channel: Channel,
    current: semver::Version,
    os: String,
    arch: String,
    asset_kind: AssetKind,
    http: Http,
    keys: TrustedKeys,
    token: Option<String>,
    update_dir: PathBuf,
    install_dir: PathBuf,
}

impl std::fmt::Debug for UpdaterOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UpdaterOptions")
            .field("repo", &self.repo)
            .field("api_base", &self.api_base)
            .field("channel", &self.channel)
            .field("current_version", &self.current_version)
            .field("os", &self.os)
            .field("arch", &self.arch)
            .field("keys", &self.keys)
            .field("token", &self.token.as_ref().map(|_| "<redacted>"))
            .field("update_dir", &self.update_dir)
            .field("install_dir", &self.install_dir)
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl std::fmt::Debug for Updater {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Updater")
            .field("source", &self.source)
            .field("channel", &self.channel)
            .field("current", &self.current)
            .field("os", &self.os)
            .field("arch", &self.arch)
            .field("asset_kind", &self.asset_kind)
            .field("http", &self.http)
            .field("keys", &self.keys)
            .field("token", &self.token.as_ref().map(|_| "<redacted>"))
            .field("update_dir", &self.update_dir)
            .field("install_dir", &self.install_dir)
            .finish()
    }
}

impl Updater {
    /// Build an updater for the CLI archive (`AssetKind::Cli`).
    pub fn new(options: UpdaterOptions) -> Result<Self> {
        Self::with_asset_kind(options, AssetKind::Cli)
    }

    /// Build an updater that selects `asset_kind` from the signed manifest.
    ///
    /// [`Updater::new`] is `with_asset_kind(options, AssetKind::Cli)`. A GUI
    /// build passes [`AssetKind::Gui`] so the desktop bundle (the GUI, the menu
    /// DLL, the update helper and the CLI binaries) is selected instead of the
    /// CLI-only archive; a manifest without that kind is rejected with
    /// [`UpdateError::NoAsset`] naming the requested kind.
    ///
    /// [`AssetKind::Msix`] is accepted for manifest inspection only: MSIX
    /// re-registration after an update is not wired yet, and
    /// [`Updater::install`] applies archives, not sparse packages.
    pub fn with_asset_kind(options: UpdaterOptions, asset_kind: AssetKind) -> Result<Self> {
        let repo = options
            .repo
            .or_else(|| std::env::var(ENV_REPO).ok())
            .unwrap_or_else(|| DEFAULT_REPO.to_string());
        let api_base = options
            .api_base
            .or_else(|| std::env::var(ENV_API_BASE).ok())
            .unwrap_or_else(|| crate::github::DEFAULT_API_BASE.to_string());
        let source = ReleaseSource::new(&repo, &api_base)?;
        let current = parse_version(&options.current_version)?;
        let os = options
            .os
            .unwrap_or_else(|| std::env::consts::OS.to_string());
        let arch = options
            .arch
            .unwrap_or_else(|| std::env::consts::ARCH.to_string());
        let keys = match options.keys {
            Some(keys) => keys,
            None => TrustedKeys::embedded()?,
        };
        let http = match options.timeout {
            Some(timeout) => Http::with_timeout(timeout)?,
            None => Http::new()?,
        };
        Ok(Self {
            source,
            channel: options.channel,
            current,
            os,
            arch,
            asset_kind,
            http,
            keys,
            token: options.token,
            update_dir: options.update_dir,
            install_dir: options.install_dir,
        })
    }

    /// Subscription channel.
    pub fn channel(&self) -> Channel {
        self.channel
    }

    /// Asset kind selected from the manifest.
    pub fn asset_kind(&self) -> AssetKind {
        self.asset_kind
    }

    /// Running version.
    pub fn current_version(&self) -> &semver::Version {
        &self.current
    }

    /// Trusted keys in use.
    pub fn keys(&self) -> &TrustedKeys {
        &self.keys
    }

    /// Staging root.
    pub fn update_dir(&self) -> &Path {
        &self.update_dir
    }

    /// Directory whose binaries are replaced.
    pub fn install_dir(&self) -> &Path {
        &self.install_dir
    }

    /// Find the newest release newer than the running build.
    ///
    /// `Ok(None)` means "up to date". A repository with no releases at all, or
    /// whose releases are all at or below the running version, is "up to date".
    /// A release newer than the running build that cannot be verified (no
    /// `release.json`, unsigned, unknown key, tampered body, wrong platform,
    /// missing the requested asset kind) is an error even when an older valid
    /// release exists: a newer, unverifiable release must never be presented
    /// as "up to date". A valid older release that is still newer than the
    /// running build is offered as the update.
    pub async fn check(&self) -> Result<Option<ReleaseInfo>> {
        if self.keys.is_empty() {
            return Err(UpdateError::NoTrustedKeys);
        }
        let releases = self
            .source
            .list_releases(&self.http, self.token.as_deref())
            .await?;
        let mut candidates: Vec<(semver::Version, Channel, GitHubRelease)> = Vec::new();
        // The first rejection of a release newer than the running build. A
        // newer release that fails verification is never silently ignored.
        let mut rejection: Option<UpdateError> = None;
        for release in releases {
            if release.draft {
                continue;
            }
            let Ok(version) = parse_version(&release.tag_name) else {
                continue;
            };
            let release_channel = if release.prerelease {
                Channel::Beta
            } else {
                Channel::Stable
            };
            if !self.channel.accepts(release_channel) {
                continue;
            }
            if release.asset(MANIFEST_ASSET).is_none() {
                // Not a signed release. Skipped, but a newer one is still
                // reported instead of a false "up to date".
                if version > self.current && rejection.is_none() {
                    rejection = Some(UpdateError::Manifest(format!(
                        "release {} carries no {MANIFEST_ASSET}",
                        release.tag_name
                    )));
                }
                continue;
            }
            candidates.push((version, release_channel, release));
        }
        // Semantic-version ordering, never upload time.
        candidates.sort_by(|left, right| right.0.cmp(&left.0));

        for (version, release_channel, release) in candidates {
            match self
                .verify_release(&release, &version, release_channel)
                .await
            {
                Ok(info) => {
                    // A valid release newer than the running build wins.
                    if info.version > self.current {
                        return Ok(Some(info));
                    }
                    // Nothing newer than the running build is installable.
                    // Surface a rejected newer release; otherwise "up to date".
                    return rejection.map_or(Ok(None), Err);
                }
                Err(err) => {
                    if version > self.current && rejection.is_none() {
                        rejection = Some(err);
                    }
                }
            }
        }
        rejection.map_or(Ok(None), Err)
    }

    /// Verify one candidate release and pick the platform asset.
    async fn verify_release(
        &self,
        release: &GitHubRelease,
        version: &semver::Version,
        release_channel: Channel,
    ) -> Result<ReleaseInfo> {
        let manifest_asset = release
            .asset(MANIFEST_ASSET)
            .ok_or_else(|| UpdateError::Unsigned(MANIFEST_ASSET.to_string()))?;
        let signature_asset = release
            .asset(SIGNATURE_ASSET)
            .ok_or_else(|| UpdateError::Unsigned(SIGNATURE_ASSET.to_string()))?;
        // Manifest and signature are release assets: they are fetched without
        // credentials so the GitHub token can never leak to the download host.
        let manifest_bytes = self
            .http
            .get_public(&manifest_asset.browser_download_url, MAX_MANIFEST_BYTES)
            .await?;
        let signature_bytes = self
            .http
            .get_public(&signature_asset.browser_download_url, MAX_SIGNATURE_BYTES)
            .await?;
        let signature =
            std::str::from_utf8(&signature_bytes).map_err(|_| UpdateError::BadSignature)?;
        let manifest = ReleaseManifest::verify_and_parse(&manifest_bytes, signature, &self.keys)?;

        if &manifest.semver()? != version {
            return Err(UpdateError::VersionMismatch {
                tag: release.tag_name.clone(),
                version: manifest.version.clone(),
            });
        }
        if manifest.channel != release_channel {
            return Err(UpdateError::ChannelMismatch {
                manifest: manifest.channel.to_string(),
                release: release_channel.to_string(),
            });
        }
        let asset = match manifest.asset_for(self.asset_kind, &self.os, &self.arch) {
            Some(asset) => asset.clone(),
            None => {
                return Err(UpdateError::NoAsset {
                    version: manifest.version.clone(),
                    kind: self.asset_kind.to_string(),
                    os: self.os.clone(),
                    arch: self.arch.clone(),
                });
            }
        };
        if !is_valid_sha256(&asset.sha256) {
            return Err(UpdateError::Manifest(format!(
                "release {} has no valid sha256 for {} {}/{}",
                manifest.version, self.asset_kind, self.os, self.arch
            )));
        }
        Ok(ReleaseInfo {
            manifest,
            version: version.clone(),
            channel: release_channel,
            asset,
        })
    }

    /// Download and stage the selected archive, verifying the signed SHA-256.
    ///
    /// A previously staged, still valid artifact is reused. A release whose
    /// `min_config_version` is newer than [`SUPPORTED_CONFIG_VERSION`] is
    /// refused before anything is downloaded: this build could not read the
    /// config schema such a release writes.
    pub async fn stage(&self, info: &ReleaseInfo) -> Result<PathBuf> {
        ensure_config_compatible(info)?;
        let dir = version_dir(&self.update_dir, &info.version);
        std::fs::create_dir_all(&dir)?;
        let destination = dir.join(&info.asset.name);
        if destination.is_file() && verify_file(&destination, &info.asset.sha256).is_ok() {
            return Ok(destination);
        }
        let part = dir.join(format!(".{}.part", info.asset.name));
        let _ = std::fs::remove_file(&part);
        self.http
            .download_to(&info.asset.url, MAX_DOWNLOAD_BYTES, &part)
            .await?;
        if let Err(err) = verify_file(&part, &info.asset.sha256) {
            let _ = std::fs::remove_file(&part);
            return Err(err);
        }
        std::fs::rename(&part, &destination)?;
        Ok(destination)
    }

    /// Stage, unpack and atomically replace the installed binaries.
    ///
    /// The staged archive is kept for the applied version; other staged
    /// versions are pruned. A single-flight `apply.lock` next to the installed
    /// binaries serialises appliers, so two runs — even with different staging
    /// directories — cannot replace or prune each other's files.
    ///
    /// A release that requires a newer config schema than this build supports
    /// is refused with [`UpdateError::Config`] (CLI exit 3) before staging;
    /// see [`Updater::stage`].
    pub async fn install(&self, info: &ReleaseInfo) -> Result<ApplyReport> {
        ensure_config_compatible(info)?;
        let _lock = self.take_apply_lock()?;
        let archive = self.stage(info).await?;
        self.install_staged(info, &archive)
    }

    /// Take the single-flight lock for this install directory.
    ///
    /// The lock file lives next to the binaries rather than in the staging
    /// directory: two updaters configured with different `WIT_UPDATE_DIR`
    /// values still mutate the same install and must serialise.
    fn take_apply_lock(&self) -> Result<CheckLock> {
        try_lock_file(
            &self.install_dir,
            APPLY_LOCK_FILE,
            now_unix(),
            STALE_APPLY_LOCK_SECS,
        )?
        .ok_or_else(|| UpdateError::ApplyInProgress(self.install_dir.display().to_string()))
    }

    /// Unpack and apply an already staged archive.
    ///
    /// The signed SHA-256 is re-verified here, immediately before unpacking:
    /// the staging directory is user-writable, so the bytes on disk are checked
    /// again after [`Updater::stage`] returned them.
    fn install_staged(&self, info: &ReleaseInfo, archive: &Path) -> Result<ApplyReport> {
        verify_file(archive, &info.asset.sha256)?;
        let payload = version_dir(&self.update_dir, &info.version).join("payload");
        let report = apply_archive_payload(archive, &payload, &self.install_dir)?;
        prune_versions(&self.update_dir, &info.version);
        Ok(report)
    }

    /// Restore the `.previous` files saved by the last applied update.
    ///
    /// Takes the same per-install lock as [`Updater::install`]: a rollback must
    /// never rename files while another applier is installing.
    pub fn rollback(&self) -> Result<RollbackReport> {
        if !self.install_dir.is_dir() {
            // Nothing to roll back; do not create the directory just to lock it.
            return rollback(&self.install_dir);
        }
        let _lock = self.take_apply_lock()?;
        rollback(&self.install_dir)
    }

    /// Record a successful background check.
    pub fn record_success(&self, info: Option<&ReleaseInfo>) -> Result<crate::state::CheckState> {
        let state = crate::state::read_state(&self.update_dir);
        let (version, channel) = match info {
            Some(info) => (info.version.to_string(), info.channel.to_string()),
            None => (self.current.to_string(), self.channel.to_string()),
        };
        crate::state::record_success(
            &self.update_dir,
            &state,
            crate::state::now_unix(),
            &version,
            &channel,
        )
    }

    /// Record a failed background check.
    pub fn record_failure(&self) -> Result<crate::state::CheckState> {
        let state = crate::state::read_state(&self.update_dir);
        crate::state::record_failure(&self.update_dir, &state, crate::state::now_unix())
    }
}

/// Refuse a release that expects a newer config schema than this build writes.
///
/// `min_config_version` is a hard gate, not a note: a build that cannot read
/// the schema a release writes must not install it. The error is a
/// configuration error, so the CLI maps it to exit 3.
fn ensure_config_compatible(info: &ReleaseInfo) -> Result<()> {
    if info.requires_newer_config() {
        return Err(UpdateError::Config(format!(
            "release {} requires config version {} but this build supports {}; update the config schema before installing",
            info.version, info.manifest.min_config_version, SUPPORTED_CONFIG_VERSION
        )));
    }
    Ok(())
}

/// Normalise a digest from a manifest (public helper for the CLI).
pub fn verified_digest(value: &str) -> Option<String> {
    let digest = normalize_sha256(value);
    is_valid_sha256(&digest).then_some(digest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{TrustedKeys, sha256_hex, sign_manifest};
    use base64::Engine as _;
    use ed25519_dalek::SigningKey;
    use serde_json::json;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const CURRENT: &str = "0.1.0";

    fn signing_key() -> SigningKey {
        SigningKey::from_bytes(&[42u8; 32])
    }

    fn trusted(key: &SigningKey) -> TrustedKeys {
        let public =
            base64::engine::general_purpose::STANDARD.encode(key.verifying_key().to_bytes());
        TrustedKeys::from_base64([public]).unwrap()
    }

    fn archive_sha(contents: &[u8]) -> String {
        sha256_hex(contents)
    }

    fn manifest_bytes(
        version: &str,
        channel: &str,
        archive_url: &str,
        archive_name: &str,
        sha: &str,
    ) -> Vec<u8> {
        serde_json::to_vec_pretty(&json!({
            "version": version,
            "channel": channel,
            "min_config_version": 1,
            "published_at": "2026-12-01T10:00:00Z",
            "assets": [{
                "kind": "cli",
                "os": "windows",
                "arch": "x86_64",
                "name": archive_name,
                "url": archive_url,
                "sha256": sha,
            }],
        }))
        .unwrap()
    }

    struct Fixture<'a> {
        server: MockServer,
        key: SigningKey,
        archive: &'a [u8],
    }

    impl Fixture<'_> {
        async fn new(archive: &[u8]) -> Fixture<'_> {
            Fixture {
                server: MockServer::start().await,
                key: signing_key(),
                archive,
            }
        }

        fn server(&self) -> &MockServer {
            &self.server
        }

        async fn serve_release(&self, tag: &str, _prerelease: bool, manifest: &[u8], sign: bool) {
            let tag = tag.to_string();
            let sig = sign_manifest(manifest, &self.key);
            self.serve(format!("/releases/{tag}/release.json"), manifest)
                .await;
            if sign {
                self.serve(format!("/releases/{tag}/release.json.sig"), sig.as_bytes())
                    .await;
            }
            self.serve_archive().await;
        }

        async fn serve_archive(&self) {
            self.serve("/download/release.zip", self.archive).await;
        }

        async fn serve(&self, at: impl Into<String>, body: &[u8]) {
            Mock::given(method("GET"))
                .and(path(at))
                .respond_with(ResponseTemplate::new(200).set_body_bytes(body.to_vec()))
                .mount(&self.server)
                .await;
        }

        async fn serve_releases(&self, releases: serde_json::Value) {
            Mock::given(method("GET"))
                .and(path("/repos/owner/repo/releases"))
                .respond_with(ResponseTemplate::new(200).set_body_json(releases))
                .mount(&self.server)
                .await;
        }

        fn release_json(&self, tag: &str, prerelease: bool) -> serde_json::Value {
            let base = self.server.uri();
            json!({
                "tag_name": tag,
                "draft": false,
                "prerelease": prerelease,
                "assets": [
                    {"name": "release.json", "browser_download_url": format!("{base}/releases/{tag}/release.json")},
                    {"name": "release.json.sig", "browser_download_url": format!("{base}/releases/{tag}/release.json.sig")},
                ],
            })
        }
    }

    fn updater(fixture: &Fixture<'_>, channel: Channel, current: &str) -> Updater {
        Updater::new(UpdaterOptions {
            repo: Some("owner/repo".to_string()),
            api_base: Some(fixture.server().uri()),
            channel,
            current_version: current.to_string(),
            os: Some("windows".to_string()),
            arch: Some("x86_64".to_string()),
            keys: Some(trusted(&fixture.key)),
            token: None,
            update_dir: tempfile::tempdir().unwrap().keep(),
            install_dir: tempfile::tempdir().unwrap().keep(),
            timeout: Some(Duration::from_secs(5)),
        })
        .unwrap()
    }

    #[tokio::test]
    async fn stable_channel_picks_the_highest_stable_version() {
        let archive = b"zip-bytes";
        let fixture = Fixture::new(archive).await;
        let sha = archive_sha(archive);
        let url = format!("{}/download/release.zip", fixture.server().uri());
        let stable = manifest_bytes("0.2.0", "stable", &url, "release.zip", &sha);
        let beta = manifest_bytes("0.3.0", "beta", &url, "release.zip", &sha);
        fixture.serve_release("v0.2.0", false, &stable, true).await;
        fixture
            .serve_release("v0.3.0-beta.1", true, &beta, true)
            .await;
        fixture
            .serve_releases(json!([
                fixture.release_json("v0.3.0-beta.1", true),
                fixture.release_json("v0.2.0", false),
            ]))
            .await;

        let info = updater(&fixture, Channel::Stable, CURRENT)
            .check()
            .await
            .unwrap()
            .expect("update available");
        assert_eq!(info.version.to_string(), "0.2.0");
        assert_eq!(info.channel, Channel::Stable);
    }

    #[tokio::test]
    async fn beta_channel_includes_prereleases() {
        let archive = b"zip-bytes";
        let fixture = Fixture::new(archive).await;
        let sha = archive_sha(archive);
        let url = format!("{}/download/release.zip", fixture.server().uri());
        let stable = manifest_bytes("0.2.0", "stable", &url, "release.zip", &sha);
        let beta = manifest_bytes("0.3.0-beta.1", "beta", &url, "release.zip", &sha);
        fixture.serve_release("v0.2.0", false, &stable, true).await;
        fixture
            .serve_release("v0.3.0-beta.1", true, &beta, true)
            .await;
        fixture
            .serve_releases(json!([
                fixture.release_json("v0.3.0-beta.1", true),
                fixture.release_json("v0.2.0", false),
            ]))
            .await;

        let info = updater(&fixture, Channel::Beta, CURRENT)
            .check()
            .await
            .unwrap()
            .expect("beta update available");
        assert_eq!(info.version.to_string(), "0.3.0-beta.1");
        assert_eq!(info.channel, Channel::Beta);
    }

    #[tokio::test]
    async fn up_to_date_returns_none() {
        let archive = b"zip-bytes";
        let fixture = Fixture::new(archive).await;
        let sha = archive_sha(archive);
        let url = format!("{}/download/release.zip", fixture.server().uri());
        let manifest = manifest_bytes("0.1.0", "stable", &url, "release.zip", &sha);
        fixture
            .serve_release("v0.1.0", false, &manifest, true)
            .await;
        fixture
            .serve_releases(json!([fixture.release_json("v0.1.0", false)]))
            .await;
        assert!(
            updater(&fixture, Channel::Stable, CURRENT)
                .check()
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn unsigned_newer_release_is_skipped_in_favour_of_the_next_valid_one() {
        let archive = b"zip-bytes";
        let fixture = Fixture::new(archive).await;
        let sha = archive_sha(archive);
        let url = format!("{}/download/release.zip", fixture.server().uri());
        let unsigned = manifest_bytes("0.4.0", "stable", &url, "release.zip", &sha);
        let valid = manifest_bytes("0.2.0", "stable", &url, "release.zip", &sha);
        fixture
            .serve_release("v0.4.0", false, &unsigned, false)
            .await;
        fixture.serve_release("v0.2.0", false, &valid, true).await;
        fixture
            .serve_releases(json!([
                fixture.release_json("v0.4.0", false),
                fixture.release_json("v0.2.0", false),
            ]))
            .await;

        let info = updater(&fixture, Channel::Stable, CURRENT)
            .check()
            .await
            .unwrap()
            .expect("a valid older release is still an update");
        assert_eq!(info.version.to_string(), "0.2.0");
    }

    #[tokio::test]
    async fn tampered_manifest_is_skipped() {
        let archive = b"zip-bytes";
        let fixture = Fixture::new(archive).await;
        let sha = archive_sha(archive);
        let url = format!("{}/download/release.zip", fixture.server().uri());
        let manifest = manifest_bytes("0.2.0", "stable", &url, "release.zip", &sha);
        let signature = sign_manifest(&manifest, &fixture.key);
        // Serve a body that was altered after signing, with the original
        // signature next to it.
        let tampered = String::from_utf8(manifest)
            .unwrap()
            .replace("0.2.0", "0.9.9")
            .into_bytes();
        fixture
            .serve("/releases/v0.2.0/release.json", &tampered)
            .await;
        fixture
            .serve("/releases/v0.2.0/release.json.sig", signature.as_bytes())
            .await;
        fixture.serve_archive().await;
        fixture
            .serve_releases(json!([fixture.release_json("v0.2.0", false)]))
            .await;
        let err = updater(&fixture, Channel::Stable, CURRENT)
            .check()
            .await
            .unwrap_err();
        assert!(matches!(err, UpdateError::BadSignature), "{err}");
    }

    #[tokio::test]
    async fn a_tampered_newest_release_is_an_error_even_with_a_valid_older_one() {
        let archive = b"zip-bytes";
        let fixture = Fixture::new(archive).await;
        let sha = archive_sha(archive);
        let url = format!("{}/download/release.zip", fixture.server().uri());
        let valid = manifest_bytes("0.1.0", "stable", &url, "release.zip", &sha);
        fixture.serve_release("v0.1.0", false, &valid, true).await;

        let tampered = manifest_bytes("0.2.0", "stable", &url, "release.zip", &sha);
        let signature = sign_manifest(&tampered, &fixture.key);
        let tampered = String::from_utf8(tampered)
            .unwrap()
            .replace("0.2.0", "0.9.9")
            .into_bytes();
        fixture
            .serve("/releases/v0.2.0/release.json", &tampered)
            .await;
        fixture
            .serve("/releases/v0.2.0/release.json.sig", signature.as_bytes())
            .await;
        fixture
            .serve_releases(json!([
                fixture.release_json("v0.2.0", false),
                fixture.release_json("v0.1.0", false),
            ]))
            .await;

        // The valid older release is the running version: "up to date" would
        // hide that a newer release exists and failed verification.
        let err = updater(&fixture, Channel::Stable, CURRENT)
            .check()
            .await
            .unwrap_err();
        assert!(matches!(err, UpdateError::BadSignature), "{err}");
    }

    #[tokio::test]
    async fn manifest_channel_must_match_the_prerelease_flag() {
        let archive = b"zip-bytes";
        let fixture = Fixture::new(archive).await;
        let sha = archive_sha(archive);
        let url = format!("{}/download/release.zip", fixture.server().uri());
        let manifest = manifest_bytes("0.2.0", "stable", &url, "release.zip", &sha);
        fixture.serve_release("v0.2.0", true, &manifest, true).await;
        fixture
            .serve_releases(json!([fixture.release_json("v0.2.0", true)]))
            .await;
        let err = updater(&fixture, Channel::Beta, CURRENT)
            .check()
            .await
            .unwrap_err();
        assert!(matches!(err, UpdateError::ChannelMismatch { .. }), "{err}");
    }

    #[tokio::test]
    async fn no_trusted_keys_refuses_before_any_network_call() {
        let fixture = Fixture::new(b"zip-bytes").await;
        let mut builder = updater(&fixture, Channel::Stable, CURRENT);
        builder.keys = TrustedKeys::default();
        let err = builder.check().await.unwrap_err();
        assert!(matches!(err, UpdateError::NoTrustedKeys), "{err}");
    }

    #[tokio::test]
    async fn checksum_mismatch_fails_staging() {
        let archive = b"zip-bytes";
        let fixture = Fixture::new(archive).await;
        let url = format!("{}/download/release.zip", fixture.server().uri());
        let manifest = manifest_bytes("0.2.0", "stable", &url, "release.zip", &"b".repeat(64));
        fixture
            .serve_release("v0.2.0", false, &manifest, true)
            .await;
        fixture
            .serve_releases(json!([fixture.release_json("v0.2.0", false)]))
            .await;
        let updater = updater(&fixture, Channel::Stable, CURRENT);
        let info = updater.check().await.unwrap().unwrap();
        let err = updater.stage(&info).await.unwrap_err();
        assert!(matches!(err, UpdateError::Checksum { .. }), "{err}");
        // No partial artifact is left behind.
        let staged = version_dir(updater.update_dir(), &info.version);
        assert!(std::fs::read_dir(staged).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".part")
        }));
    }

    fn zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut buffer = std::io::Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut buffer);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            for (name, contents) in entries {
                use std::io::Write as _;
                writer.start_file(*name, options).unwrap();
                writer.write_all(contents).unwrap();
            }
            writer.finish().unwrap();
        }
        buffer.into_inner()
    }

    #[tokio::test]
    async fn install_replaces_binaries_and_rollback_restores_them() {
        let archive = zip_bytes(&[
            ("what-is-this.exe", b"new-cli"),
            ("what-is-this-mcp.exe", b"new-mcp"),
            ("checksums.txt", b"ignored"),
        ]);
        let fixture = Fixture::new(&archive).await;
        let sha = archive_sha(&archive);
        let url = format!("{}/download/release.zip", fixture.server().uri());
        let manifest = manifest_bytes("0.2.0", "stable", &url, "release.zip", &sha);
        fixture
            .serve_release("v0.2.0", false, &manifest, true)
            .await;
        fixture
            .serve_releases(json!([fixture.release_json("v0.2.0", false)]))
            .await;

        let updater = updater(&fixture, Channel::Stable, CURRENT);
        let install_dir = tempfile::tempdir().unwrap();
        std::fs::write(install_dir.path().join("what-is-this.exe"), b"old-cli").unwrap();
        let updater = Updater::new(UpdaterOptions {
            install_dir: install_dir.path().to_path_buf(),
            ..updater_options(&updater)
        })
        .unwrap();

        let info = updater.check().await.unwrap().unwrap();
        let report = updater.install(&info).await.unwrap();
        assert_eq!(
            report.applied,
            vec!["what-is-this-mcp.exe", "what-is-this.exe"]
        );
        assert_eq!(
            std::fs::read(install_dir.path().join("what-is-this.exe")).unwrap(),
            b"new-cli"
        );
        assert_eq!(
            std::fs::read(install_dir.path().join("what-is-this.exe.previous")).unwrap(),
            b"old-cli"
        );
        assert!(!install_dir.path().join("checksums.txt").exists());
        // Only the applied version stays staged.
        assert!(version_dir(updater.update_dir(), &info.version).exists());

        let rollback = updater.rollback().unwrap();
        assert_eq!(rollback.restored, vec!["what-is-this.exe"]);
        assert_eq!(
            std::fs::read(install_dir.path().join("what-is-this.exe")).unwrap(),
            b"old-cli"
        );
    }

    fn updater_options(updater: &Updater) -> UpdaterOptions {
        UpdaterOptions {
            repo: Some(updater.source.repo.clone()),
            api_base: Some(updater.source.api_base.clone()),
            channel: updater.channel,
            current_version: updater.current.to_string(),
            os: Some(updater.os.clone()),
            arch: Some(updater.arch.clone()),
            keys: Some(updater.keys.clone()),
            token: None,
            update_dir: updater.update_dir.clone(),
            install_dir: updater.install_dir.clone(),
            timeout: Some(Duration::from_secs(5)),
        }
    }

    #[tokio::test]
    async fn a_repository_without_releases_is_up_to_date() {
        let fixture = Fixture::new(b"zip-bytes").await;
        fixture.serve_releases(json!([])).await;
        let info = updater(&fixture, Channel::Stable, CURRENT)
            .check()
            .await
            .unwrap();
        assert!(info.is_none(), "an empty repository is not an error");
    }

    #[tokio::test]
    async fn releases_at_or_below_the_running_version_without_a_manifest_are_up_to_date() {
        let fixture = Fixture::new(b"zip-bytes").await;
        fixture
            .serve_releases(json!([{
                "tag_name": "v0.1.0",
                "draft": false,
                "prerelease": false,
                "assets": [{
                    "name": "what-is-this-windows-x86_64.zip",
                    "browser_download_url": "https://example.test/release.zip"
                }],
            }]))
            .await;
        let info = updater(&fixture, Channel::Stable, CURRENT)
            .check()
            .await
            .unwrap();
        assert!(info.is_none(), "nothing newer than the running build");
    }

    #[tokio::test]
    async fn a_newer_release_without_a_manifest_is_an_error() {
        let fixture = Fixture::new(b"zip-bytes").await;
        fixture
            .serve_releases(json!([{
                "tag_name": "v0.2.0",
                "draft": false,
                "prerelease": false,
                "assets": [{
                    "name": "what-is-this-windows-x86_64.zip",
                    "browser_download_url": "https://example.test/release.zip"
                }],
            }]))
            .await;
        let err = updater(&fixture, Channel::Stable, CURRENT)
            .check()
            .await
            .unwrap_err();
        assert!(
            matches!(&err, UpdateError::Manifest(message) if message.contains("carries no release.json")),
            "{err}"
        );
    }

    #[tokio::test]
    async fn the_github_token_is_only_sent_to_the_api_listing() {
        let archive = zip_bytes(&[("what-is-this.exe", b"new-cli")]);
        let fixture = Fixture::new(&archive).await;
        let sha = archive_sha(&archive);
        let url = format!("{}/download/release.zip", fixture.server().uri());
        let manifest = manifest_bytes("0.2.0", "stable", &url, "release.zip", &sha);
        fixture
            .serve_release("v0.2.0", false, &manifest, true)
            .await;
        fixture
            .serve_releases(json!([fixture.release_json("v0.2.0", false)]))
            .await;

        let base = updater(&fixture, Channel::Stable, CURRENT);
        let updater = Updater::new(UpdaterOptions {
            token: Some("ghp_test_token".to_string()),
            install_dir: tempfile::tempdir().unwrap().keep(),
            ..updater_options(&base)
        })
        .unwrap();

        let info = updater.check().await.unwrap().unwrap();
        updater.install(&info).await.unwrap();

        let requests = fixture.server().received_requests().await.unwrap();
        let authorization = |request: &wiremock::Request| {
            request
                .headers
                .get("authorization")
                .map(|value| value.to_str().unwrap().to_string())
        };
        let listing = requests
            .iter()
            .find(|request| request.url.path().starts_with("/repos/"))
            .expect("the release listing was requested");
        assert_eq!(
            authorization(listing).as_deref(),
            Some("Bearer ghp_test_token"),
            "the API listing is authenticated"
        );
        for request in requests
            .iter()
            .filter(|request| !request.url.path().starts_with("/repos/"))
        {
            assert!(
                authorization(request).is_none(),
                "the token leaked to {}",
                request.url
            );
        }
    }

    #[tokio::test]
    async fn a_concurrent_apply_is_refused_and_does_not_prune() {
        let archive = zip_bytes(&[("what-is-this.exe", b"new-cli")]);
        let fixture = Fixture::new(&archive).await;
        let sha = archive_sha(&archive);
        let url = format!("{}/download/release.zip", fixture.server().uri());
        let manifest = manifest_bytes("0.2.0", "stable", &url, "release.zip", &sha);
        fixture
            .serve_release("v0.2.0", false, &manifest, true)
            .await;
        fixture
            .serve_releases(json!([fixture.release_json("v0.2.0", false)]))
            .await;
        let updater = updater(&fixture, Channel::Stable, CURRENT);
        let info = updater.check().await.unwrap().unwrap();

        // Another applier holds the per-install lock.
        std::fs::write(updater.install_dir().join(APPLY_LOCK_FILE), b"held 0\n").unwrap();
        // A staged directory from that applier must survive our refusal.
        let other = version_dir(
            updater.update_dir(),
            &semver::Version::parse("0.0.9").unwrap(),
        );
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("staged.zip"), b"keep").unwrap();

        let err = updater.install(&info).await.unwrap_err();
        assert!(matches!(err, UpdateError::ApplyInProgress(_)), "{err}");
        assert!(
            other.join("staged.zip").exists(),
            "a refused apply must not prune another applier's staging"
        );
        assert!(updater.install_dir().join(APPLY_LOCK_FILE).exists());
        assert!(
            !updater.update_dir().join(APPLY_LOCK_FILE).exists(),
            "the apply lock is per install, not per staging directory"
        );
        let installed: Vec<String> = std::fs::read_dir(updater.install_dir())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
            .filter(|name| name != APPLY_LOCK_FILE)
            .collect();
        assert!(
            installed.is_empty(),
            "a refused apply installs nothing: {installed:?}"
        );
    }

    #[tokio::test]
    async fn two_appliers_with_different_staging_dirs_never_both_apply() {
        let archive = zip_bytes(&[("what-is-this.exe", b"new-cli")]);
        let fixture = Fixture::new(&archive).await;
        let sha = archive_sha(&archive);
        let url = format!("{}/download/release.zip", fixture.server().uri());
        let manifest = manifest_bytes("0.2.0", "stable", &url, "release.zip", &sha);
        fixture
            .serve_release("v0.2.0", false, &manifest, true)
            .await;
        fixture
            .serve_releases(json!([fixture.release_json("v0.2.0", false)]))
            .await;

        let first = updater(&fixture, Channel::Stable, CURRENT);
        let info = first.check().await.unwrap().unwrap();
        // Second applier: same install directory, different staging root.
        let second = Updater::new(UpdaterOptions {
            update_dir: tempfile::tempdir().unwrap().keep(),
            install_dir: first.install_dir().to_path_buf(),
            ..updater_options(&first)
        })
        .unwrap();

        let (left, right) = tokio::join!(first.install(&info), second.install(&info));
        let successes = usize::from(left.is_ok()) + usize::from(right.is_ok());
        assert_eq!(successes, 1, "exactly one applier may install");
        let refused = if let Err(err) = left {
            err
        } else {
            right.unwrap_err()
        };
        assert!(
            matches!(refused, UpdateError::ApplyInProgress(_)),
            "{refused}"
        );
        assert!(!first.install_dir().join(APPLY_LOCK_FILE).exists());
    }

    #[tokio::test]
    async fn rollback_takes_the_same_per_install_lock() {
        let fixture = Fixture::new(b"zip-bytes").await;
        let updater = updater(&fixture, Channel::Stable, CURRENT);
        std::fs::write(updater.install_dir().join(APPLY_LOCK_FILE), b"held 0\n").unwrap();
        let err = updater.rollback().unwrap_err();
        assert!(matches!(err, UpdateError::ApplyInProgress(_)), "{err}");
    }

    #[tokio::test]
    async fn install_reverifies_the_staged_digest_before_applying() {
        let archive = zip_bytes(&[("what-is-this.exe", b"new-cli")]);
        let fixture = Fixture::new(&archive).await;
        let sha = archive_sha(&archive);
        let url = format!("{}/download/release.zip", fixture.server().uri());
        let manifest = manifest_bytes("0.2.0", "stable", &url, "release.zip", &sha);
        fixture
            .serve_release("v0.2.0", false, &manifest, true)
            .await;
        fixture
            .serve_releases(json!([fixture.release_json("v0.2.0", false)]))
            .await;
        let updater = updater(&fixture, Channel::Stable, CURRENT);
        let info = updater.check().await.unwrap().unwrap();
        let staged = updater.stage(&info).await.unwrap();
        // The staging directory is user-writable: replace the archive after
        // staging and prove the digest is checked again right before unpack.
        std::fs::write(&staged, b"tampered-after-staging").unwrap();

        let err = updater.install_staged(&info, &staged).unwrap_err();
        assert!(matches!(err, UpdateError::Checksum { .. }), "{err}");
        assert_eq!(
            std::fs::read_dir(updater.install_dir()).unwrap().count(),
            0,
            "nothing is applied from a changed archive"
        );
    }

    #[tokio::test]
    async fn gui_asset_kind_selects_the_gui_bundle_and_cli_is_the_default() {
        let cli_archive = zip_bytes(&[("what-is-this.exe", b"new-cli")]);
        let gui_archive = zip_bytes(&[
            ("WhatIsThis.exe", b"new-gui"),
            ("what-is-this.exe", b"new-cli"),
            ("what-is-this-mcp.exe", b"new-mcp"),
            ("wit-menu-open.exe", b"new-menu-open"),
            ("wit-update-helper.exe", b"new-helper"),
            ("WhatIsThis.Menu.dll", b"new-dll"),
        ]);
        let fixture = Fixture::new(&cli_archive).await;
        let cli_url = format!("{}/download/release.zip", fixture.server().uri());
        let gui_url = format!("{}/download/gui.zip", fixture.server().uri());
        let manifest = serde_json::to_vec_pretty(&json!({
            "version": "0.2.0",
            "channel": "stable",
            "min_config_version": 1,
            "published_at": "2026-12-01T10:00:00Z",
            "assets": [
                {
                    "kind": "cli",
                    "os": "windows",
                    "arch": "x86_64",
                    "name": "what-is-this-windows-x86_64.zip",
                    "url": cli_url,
                    "sha256": sha256_hex(&cli_archive),
                },
                {
                    "kind": "gui",
                    "os": "windows",
                    "arch": "x86_64",
                    "name": "what-is-this-gui-windows-x86_64.zip",
                    "url": gui_url,
                    "sha256": sha256_hex(&gui_archive),
                },
            ],
        }))
        .unwrap();
        fixture
            .serve("/releases/v0.2.0/release.json", &manifest)
            .await;
        fixture
            .serve(
                "/releases/v0.2.0/release.json.sig",
                sign_manifest(&manifest, &fixture.key).as_bytes(),
            )
            .await;
        fixture.serve("/download/gui.zip", &gui_archive).await;
        fixture
            .serve_releases(json!([fixture.release_json("v0.2.0", false)]))
            .await;

        let cli = updater(&fixture, Channel::Stable, CURRENT);
        assert_eq!(cli.asset_kind(), AssetKind::Cli);
        let cli_info = cli.check().await.unwrap().expect("update available");
        assert_eq!(cli_info.asset.kind, AssetKind::Cli);
        assert_eq!(cli_info.asset.name, "what-is-this-windows-x86_64.zip");

        let install_dir = tempfile::tempdir().unwrap();
        let gui = Updater::with_asset_kind(
            UpdaterOptions {
                install_dir: install_dir.path().to_path_buf(),
                ..updater_options(&cli)
            },
            AssetKind::Gui,
        )
        .unwrap();
        assert_eq!(gui.asset_kind(), AssetKind::Gui);
        let gui_info = gui.check().await.unwrap().expect("update available");
        assert_eq!(gui_info.asset.kind, AssetKind::Gui);
        assert_eq!(gui_info.asset.name, "what-is-this-gui-windows-x86_64.zip");

        // The selected bundle applies as one unit: GUI, menu DLL, helper, CLIs.
        let report = gui.install(&gui_info).await.unwrap();
        assert_eq!(
            report.applied,
            vec![
                "WhatIsThis.Menu.dll",
                "WhatIsThis.exe",
                "what-is-this-mcp.exe",
                "what-is-this.exe",
                "wit-menu-open.exe",
                "wit-update-helper.exe",
            ]
        );
        assert_eq!(
            std::fs::read(install_dir.path().join("WhatIsThis.exe")).unwrap(),
            b"new-gui"
        );
        assert_eq!(
            std::fs::read(install_dir.path().join("what-is-this-mcp.exe")).unwrap(),
            b"new-mcp"
        );
    }

    #[tokio::test]
    async fn a_manifest_without_the_requested_kind_names_the_kind() {
        let archive = zip_bytes(&[("WhatIsThis.exe", b"new-gui")]);
        let fixture = Fixture::new(&archive).await;
        let url = format!("{}/download/release.zip", fixture.server().uri());
        let manifest = serde_json::to_vec_pretty(&json!({
            "version": "0.2.0",
            "channel": "stable",
            "min_config_version": 1,
            "published_at": "2026-12-01T10:00:00Z",
            "assets": [{
                "kind": "gui",
                "os": "windows",
                "arch": "x86_64",
                "name": "what-is-this-gui-windows-x86_64.zip",
                "url": url,
                "sha256": sha256_hex(&archive),
            }],
        }))
        .unwrap();
        fixture
            .serve("/releases/v0.2.0/release.json", &manifest)
            .await;
        fixture
            .serve(
                "/releases/v0.2.0/release.json.sig",
                sign_manifest(&manifest, &fixture.key).as_bytes(),
            )
            .await;
        fixture
            .serve_releases(json!([fixture.release_json("v0.2.0", false)]))
            .await;

        // A CLI updater wants `cli`; the error names the kind it looked for.
        let err = updater(&fixture, Channel::Stable, CURRENT)
            .check()
            .await
            .unwrap_err();
        assert!(
            matches!(&err, UpdateError::NoAsset { kind, .. } if kind == "cli"),
            "{err}"
        );
        assert!(err.to_string().contains("no cli asset"), "{err}");
    }

    #[tokio::test]
    async fn a_release_requiring_a_newer_config_is_refused_before_staging() {
        let archive = zip_bytes(&[("what-is-this.exe", b"new-cli")]);
        let fixture = Fixture::new(&archive).await;
        let sha = archive_sha(&archive);
        let url = format!("{}/download/release.zip", fixture.server().uri());
        let manifest = serde_json::to_vec_pretty(&json!({
            "version": "0.2.0",
            "channel": "stable",
            "min_config_version": SUPPORTED_CONFIG_VERSION + 1,
            "published_at": "2026-12-01T10:00:00Z",
            "assets": [{
                "kind": "cli",
                "os": "windows",
                "arch": "x86_64",
                "name": "release.zip",
                "url": url,
                "sha256": sha,
            }],
        }))
        .unwrap();
        fixture
            .serve("/releases/v0.2.0/release.json", &manifest)
            .await;
        fixture
            .serve(
                "/releases/v0.2.0/release.json.sig",
                sign_manifest(&manifest, &fixture.key).as_bytes(),
            )
            .await;
        fixture
            .serve_releases(json!([fixture.release_json("v0.2.0", false)]))
            .await;

        let updater = updater(&fixture, Channel::Stable, CURRENT);
        // The check still reports the release, so the user sees why it cannot
        // be installed instead of a silent "up to date".
        let info = updater.check().await.unwrap().expect("update available");
        assert!(info.requires_newer_config());

        let err = updater.install(&info).await.unwrap_err();
        assert!(matches!(err, UpdateError::Config(_)), "{err}");
        assert!(err.to_string().contains("requires config version"), "{err}");
        // Refused before any download, staging or apply.
        let requests = fixture.server().received_requests().await.unwrap();
        assert!(
            requests
                .iter()
                .all(|request| !request.url.path().starts_with("/download/")),
            "nothing was downloaded"
        );
        assert!(!version_dir(updater.update_dir(), &info.version).exists());
        assert!(!updater.install_dir().join("what-is-this.exe").exists());
        // `stage` enforces the same gate for callers that download directly.
        assert!(matches!(
            updater.stage(&info).await.unwrap_err(),
            UpdateError::Config(_)
        ));
    }

    #[test]
    fn debug_output_redacts_the_github_token() {
        let options = UpdaterOptions {
            repo: Some("owner/repo".to_string()),
            api_base: Some("http://127.0.0.1:9".to_string()),
            channel: Channel::Stable,
            current_version: CURRENT.to_string(),
            os: Some("windows".to_string()),
            arch: Some("x86_64".to_string()),
            keys: Some(TrustedKeys::default()),
            token: Some("ghp_secret_value".to_string()),
            update_dir: tempfile::tempdir().unwrap().keep(),
            install_dir: tempfile::tempdir().unwrap().keep(),
            timeout: Some(Duration::from_secs(5)),
        };
        let debug = format!("{options:?}");
        assert!(debug.contains("<redacted>"), "{debug}");
        assert!(!debug.contains("ghp_secret_value"), "{debug}");

        let updater = Updater::new(options).unwrap();
        let debug = format!("{updater:?}");
        assert!(debug.contains("<redacted>"), "{debug}");
        assert!(!debug.contains("ghp_secret_value"), "{debug}");
    }

    #[test]
    fn digest_helper_rejects_invalid_values() {
        assert!(verified_digest(&"a".repeat(64)).is_some());
        assert!(verified_digest("nope").is_none());
    }
}
