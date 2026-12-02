//! The signed release manifest (`release.json`) and its Ed25519 signature.
//!
//! The manifest is the updater's single source of truth: version, channel,
//! platform assets and their SHA-256 digests. It is only ever acted on after
//! a detached `release.json.sig` verifies over the exact bytes that were
//! downloaded, using a key embedded in this build (spec §12).
//!
//! Domain separation: the signed message is
//! `b"lv24-what-is-this release manifest v1\n" + <exact manifest bytes>`, so
//! the release key cannot be abused to sign any other payload that would
//! verify as a manifest.

use base64::Engine as _;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::channel::Channel;
use crate::error::{Result, UpdateError};

/// Release asset carrying the manifest.
pub const MANIFEST_ASSET: &str = "release.json";
/// Release asset carrying the detached signature.
pub const SIGNATURE_ASSET: &str = "release.json.sig";
/// Domain-separation prefix for manifest signatures.
pub const SIGNATURE_CONTEXT: &[u8] = b"lv24-what-is-this release manifest v1\n";
/// Config schema version supported by this build (`wit-core` config `version`).
pub const SUPPORTED_CONFIG_VERSION: u32 = 1;
/// Maximum accepted size of a `release.json` body.
pub const MAX_MANIFEST_BYTES: u64 = 1 << 20;
/// Maximum accepted size of a `release.json.sig` body.
pub const MAX_SIGNATURE_BYTES: u64 = 4 << 10;

/// Public release keys embedded in this build (base64 of 32 raw bytes).
///
/// Intentionally empty until the owner generates the offline release key
/// (see `docs/release-signing.md`). An empty list makes every update check
/// refuse, which is the safe default for an unsigned build. Rotate by adding
/// a new key while keeping the old one until every installed build embeds it.
pub const TRUSTED_RELEASE_KEYS: &[&str] = &["mwvYnZbnQrhlATTh0rBGioZ7K1gUXQ0GlN4AtZTHalA="];

/// Asset kinds published for a release.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AssetKind {
    /// CLI and MCP binaries (`cli`).
    Cli,
    /// Desktop bundle: GUI, menu DLL and CLI binaries (`gui`).
    Gui,
    /// Signed sparse identity package, Windows only (`msix`).
    Msix,
}

impl AssetKind {
    /// Canonical manifest name.
    pub fn as_str(self) -> &'static str {
        match self {
            AssetKind::Cli => "cli",
            AssetKind::Gui => "gui",
            AssetKind::Msix => "msix",
        }
    }

    /// Parse a manifest name.
    pub fn parse(value: &str) -> Result<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "cli" => Ok(AssetKind::Cli),
            "gui" => Ok(AssetKind::Gui),
            "msix" => Ok(AssetKind::Msix),
            other => Err(UpdateError::Manifest(format!(
                "unknown asset kind {other:?}: expected `cli`, `gui` or `msix`"
            ))),
        }
    }
}

impl std::fmt::Display for AssetKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One downloadable artifact described by the signed manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseAsset {
    /// Artifact kind.
    pub kind: AssetKind,
    /// Target OS (`windows`, `macos`, `linux`; aliases normalised).
    pub os: String,
    /// Target architecture (`x86_64`, `aarch64`; aliases normalised).
    pub arch: String,
    /// Archive file name; also the staged/downloaded file name.
    pub name: String,
    /// HTTPS download URL.
    pub url: String,
    /// Lowercase hex SHA-256 of the artifact bytes.
    pub sha256: String,
}

impl ReleaseAsset {
    /// True when this asset is for `kind` on `os`/`arch`.
    pub fn matches(&self, kind: AssetKind, os: &str, arch: &str) -> bool {
        self.kind == kind
            && normalize_os(&self.os) == normalize_os(os)
            && normalize_arch(&self.arch) == normalize_arch(arch)
    }
}

/// The v1 release manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseManifest {
    /// Release version; must equal the Git tag without the leading `v`.
    pub version: String,
    /// Release channel; must match the GitHub prerelease flag.
    pub channel: Channel,
    /// Config schema version the release expects.
    pub min_config_version: u32,
    /// RFC 3339 publication timestamp (informational).
    pub published_at: String,
    /// Platform artifacts.
    pub assets: Vec<ReleaseAsset>,
}

impl ReleaseManifest {
    /// Parse and validate a manifest body.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let manifest: ReleaseManifest = serde_json::from_slice(bytes)?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Verify the detached signature, then parse and validate the manifest.
    ///
    /// Verification always covers the exact `bytes` that were downloaded.
    pub fn verify_and_parse(bytes: &[u8], signature: &str, keys: &TrustedKeys) -> Result<Self> {
        verify_signature(bytes, signature, keys)?;
        Self::parse(bytes)
    }

    /// Parsed semantic version.
    pub fn semver(&self) -> Result<semver::Version> {
        parse_version(&self.version)
    }

    /// True when the release expects a config schema newer than this build.
    pub fn requires_newer_config(&self) -> bool {
        self.min_config_version > SUPPORTED_CONFIG_VERSION
    }

    /// First asset for `kind` on `os`/`arch`.
    pub fn asset_for(&self, kind: AssetKind, os: &str, arch: &str) -> Option<&ReleaseAsset> {
        self.assets
            .iter()
            .find(|asset| asset.matches(kind, os, arch))
    }

    /// Contract checks applied to every manifest before it is trusted.
    pub fn validate(&self) -> Result<()> {
        parse_version(&self.version)?;
        if self.published_at.trim().is_empty() {
            return Err(UpdateError::Manifest(
                "published_at must not be empty".to_string(),
            ));
        }
        if self.assets.is_empty() {
            return Err(UpdateError::Manifest("no assets".to_string()));
        }
        for (index, asset) in self.assets.iter().enumerate() {
            if asset.os.trim().is_empty() || asset.arch.trim().is_empty() {
                return Err(UpdateError::Manifest(format!(
                    "asset {index} is missing os or arch"
                )));
            }
            if !is_safe_file_name(&asset.name) {
                return Err(UpdateError::Manifest(format!(
                    "asset {index} has an unsafe file name {:?}",
                    asset.name
                )));
            }
            if asset.url.trim().is_empty() {
                return Err(UpdateError::Manifest(format!(
                    "asset {index} is missing a url"
                )));
            }
            let parsed = url::Url::parse(&asset.url).map_err(|err| {
                UpdateError::Manifest(format!("asset {index} url {:?}: {err}", asset.url))
            })?;
            // Same rule as the transport layer: HTTPS, or plain HTTP to a
            // loopback host. A manifest that passes here can always be
            // downloaded, so `wit-release-tools manifest` cannot publish an
            // asset list the updater would refuse.
            if !crate::github::is_secure_url(&parsed) {
                return Err(UpdateError::Manifest(format!(
                    "asset {index} url must be https (or http to a loopback host), got {:?}",
                    asset.url
                )));
            }
            if !is_valid_sha256(&asset.sha256) {
                return Err(UpdateError::Manifest(format!(
                    "asset {index} has an invalid sha256 {:?}",
                    asset.sha256
                )));
            }
        }
        Ok(())
    }
}

/// Parse a version, tolerating a leading `v`/`V` (Git tag form).
pub fn parse_version(value: &str) -> Result<semver::Version> {
    let trimmed = value.trim();
    let without_v = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    semver::Version::parse(without_v)
        .map_err(|err| UpdateError::Manifest(format!("invalid semantic version {value:?}: {err}")))
}

/// Lowercase, trimmed SHA-256 digest.
pub fn normalize_sha256(value: &str) -> String {
    value.trim().to_ascii_lowercase()
}

/// True for a 64-character hex SHA-256 digest.
pub fn is_valid_sha256(value: &str) -> bool {
    let value = normalize_sha256(value);
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// SHA-256 of arbitrary bytes as lowercase hex.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// True for a plain file name (no separators, no `.`/`..`, no NUL).
pub fn is_safe_file_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\', '\0'])
        && name.chars().all(|ch| {
            ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-' | '+' | ' ' | '(' | ')')
        })
}

/// Normalise an OS name for asset matching.
pub fn normalize_os(value: &str) -> String {
    match value.trim().to_ascii_lowercase().as_str() {
        "win" | "win32" | "windows" | "windows_nt" => "windows".to_string(),
        "mac" | "macos" | "darwin" | "osx" => "macos".to_string(),
        other => other.to_string(),
    }
}

/// Normalise an architecture name for asset matching.
pub fn normalize_arch(value: &str) -> String {
    match value.trim().to_ascii_lowercase().as_str() {
        "x64" | "amd64" | "x86_64" => "x86_64".to_string(),
        "arm64" | "aarch64" => "aarch64".to_string(),
        "x86" | "i386" | "i686" => "x86".to_string(),
        other => other.to_string(),
    }
}

/// The signed message for a manifest body.
pub fn signed_message(manifest: &[u8]) -> Vec<u8> {
    let mut message = Vec::with_capacity(SIGNATURE_CONTEXT.len() + manifest.len());
    message.extend_from_slice(SIGNATURE_CONTEXT);
    message.extend_from_slice(manifest);
    message
}

/// Sign manifest bytes, returning base64 (standard alphabet, padded).
pub fn sign_manifest(manifest: &[u8], key: &SigningKey) -> String {
    let signature = key.sign(&signed_message(manifest));
    base64::engine::general_purpose::STANDARD.encode(signature.to_bytes())
}

/// Verify a base64 signature over `manifest` against any trusted key.
pub fn verify_signature(manifest: &[u8], signature: &str, keys: &TrustedKeys) -> Result<()> {
    if keys.is_empty() {
        return Err(UpdateError::NoTrustedKeys);
    }
    let raw = base64::engine::general_purpose::STANDARD
        .decode(signature.trim())
        .map_err(|_| UpdateError::BadSignature)?;
    let signature = Signature::from_slice(&raw).map_err(|_| UpdateError::BadSignature)?;
    let message = signed_message(manifest);
    if keys
        .keys()
        .iter()
        .any(|key| key.verify_strict(&message, &signature).is_ok())
    {
        return Ok(());
    }
    Err(UpdateError::BadSignature)
}

/// Release public keys accepted by this updater.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrustedKeys {
    keys: Vec<VerifyingKey>,
}

impl TrustedKeys {
    /// The keys compiled into this build.
    pub fn embedded() -> Result<Self> {
        Self::from_base64(TRUSTED_RELEASE_KEYS.iter().copied())
    }

    /// Parse base64 public keys; invalid entries are a configuration error.
    pub fn from_base64<I, S>(values: I) -> Result<Self>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut keys = Vec::new();
        for (index, value) in values.into_iter().enumerate() {
            let value = value.as_ref().trim();
            if value.is_empty() {
                continue;
            }
            let raw = base64::engine::general_purpose::STANDARD
                .decode(value)
                .map_err(|_| {
                    UpdateError::Config(format!("trusted release key {index} is not valid base64"))
                })?;
            let bytes: [u8; 32] = raw.try_into().map_err(|_| {
                UpdateError::Config(format!(
                    "trusted release key {index} must decode to 32 bytes"
                ))
            })?;
            let key = VerifyingKey::from_bytes(&bytes).map_err(|err| {
                UpdateError::Config(format!("trusted release key {index} is invalid: {err}"))
            })?;
            keys.push(key);
        }
        Ok(Self { keys })
    }

    /// Accepted keys.
    pub fn keys(&self) -> &[VerifyingKey] {
        &self.keys
    }

    /// True when no key is embedded; every update then refuses.
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;

    fn signing_key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn asset(name: &str, sha: &str) -> ReleaseAsset {
        ReleaseAsset {
            kind: AssetKind::Cli,
            os: "windows".to_string(),
            arch: "x86_64".to_string(),
            name: name.to_string(),
            url: format!("https://example.test/releases/{name}"),
            sha256: sha.to_string(),
        }
    }

    fn manifest_json() -> Vec<u8> {
        let sha = "a".repeat(64);
        let manifest = ReleaseManifest {
            version: "0.2.0".to_string(),
            channel: Channel::Stable,
            min_config_version: 1,
            published_at: "2026-12-01T10:00:00Z".to_string(),
            assets: vec![asset("what-is-this-windows-x86_64.zip", &sha)],
        };
        serde_json::to_vec_pretty(&manifest).unwrap()
    }

    fn keys_for(key: &SigningKey) -> TrustedKeys {
        let public =
            base64::engine::general_purpose::STANDARD.encode(key.verifying_key().to_bytes());
        TrustedKeys::from_base64([public]).unwrap()
    }

    #[test]
    fn parse_accepts_a_valid_manifest() {
        let manifest = ReleaseManifest::parse(&manifest_json()).unwrap();
        assert_eq!(manifest.semver().unwrap().to_string(), "0.2.0");
        assert_eq!(manifest.channel, Channel::Stable);
        assert!(!manifest.requires_newer_config());
        assert!(
            manifest
                .asset_for(AssetKind::Cli, "windows", "amd64")
                .is_some(),
            "arch aliases must match"
        );
        assert!(
            manifest
                .asset_for(AssetKind::Gui, "windows", "x86_64")
                .is_none(),
            "kind must match"
        );
    }

    #[test]
    fn parse_rejects_unknown_fields_and_bad_contract() {
        let mut value: serde_json::Value = serde_json::from_slice(&manifest_json()).unwrap();
        value["extra"] = serde_json::json!(true);
        assert!(ReleaseManifest::parse(&serde_json::to_vec(&value).unwrap()).is_err());

        let mut value: serde_json::Value = serde_json::from_slice(&manifest_json()).unwrap();
        value["assets"][0]["sha256"] = serde_json::json!("deadbeef");
        assert!(matches!(
            ReleaseManifest::parse(&serde_json::to_vec(&value).unwrap()),
            Err(UpdateError::Manifest(_))
        ));

        let mut value: serde_json::Value = serde_json::from_slice(&manifest_json()).unwrap();
        value["assets"][0]["name"] = serde_json::json!("../evil.exe");
        assert!(ReleaseManifest::parse(&serde_json::to_vec(&value).unwrap()).is_err());

        let mut value: serde_json::Value = serde_json::from_slice(&manifest_json()).unwrap();
        value["assets"][0]["url"] = serde_json::json!("ftp://example.test/x.zip");
        assert!(ReleaseManifest::parse(&serde_json::to_vec(&value).unwrap()).is_err());
    }

    #[test]
    fn asset_urls_must_be_https_or_loopback_http() {
        let mut value: serde_json::Value = serde_json::from_slice(&manifest_json()).unwrap();
        value["assets"][0]["url"] = serde_json::json!("http://example.com/release.zip");
        assert!(
            matches!(
                ReleaseManifest::parse(&serde_json::to_vec(&value).unwrap()),
                Err(UpdateError::Manifest(_))
            ),
            "plain HTTP to the internet is rejected by validate()"
        );

        value["assets"][0]["url"] = serde_json::json!("http://127.0.0.1:8080/release.zip");
        assert!(
            ReleaseManifest::parse(&serde_json::to_vec(&value).unwrap()).is_ok(),
            "loopback HTTP stays available as the test seam"
        );

        value["assets"][0]["url"] = serde_json::json!("http://localhost/release.zip");
        assert!(ReleaseManifest::parse(&serde_json::to_vec(&value).unwrap()).is_ok());
    }

    #[test]
    fn version_parsing_accepts_tag_form() {
        assert_eq!(parse_version("v1.2.3").unwrap().to_string(), "1.2.3");
        assert!(parse_version("1.2").is_err());
        assert!(parse_version("not-a-version").is_err());
    }

    #[test]
    fn version_ordering_is_semantic_not_lexicographic() {
        let v9 = parse_version("0.9.0").unwrap();
        let v10 = parse_version("0.10.0").unwrap();
        let v2 = parse_version("0.2.0").unwrap();
        assert!(v10 > v9, "0.10.0 is newer than 0.9.0");
        assert!(v9 > v2);
        // Prereleases sort before the release.
        assert!(parse_version("0.2.0-beta.1").unwrap() < parse_version("0.2.0").unwrap());
        // Tags are compared without the `v`.
        assert_eq!(
            parse_version("v0.10.0").unwrap(),
            parse_version("0.10.0").unwrap()
        );
    }

    #[test]
    fn signature_round_trip_verifies_exact_bytes() {
        let key = signing_key(7);
        let bytes = manifest_json();
        let signature = sign_manifest(&bytes, &key);
        let manifest = ReleaseManifest::verify_and_parse(&bytes, &signature, &keys_for(&key))
            .expect("valid signature");
        assert_eq!(manifest.version, "0.2.0");
    }

    #[test]
    fn tampered_manifest_is_rejected() {
        let key = signing_key(9);
        let bytes = manifest_json();
        let signature = sign_manifest(&bytes, &key);

        let mut tampered = bytes.clone();
        let index = tampered
            .windows(5)
            .position(|window| window == b"0.2.0")
            .unwrap();
        tampered[index + 2] = b'9';
        assert!(matches!(
            ReleaseManifest::verify_and_parse(&tampered, &signature, &keys_for(&key)),
            Err(UpdateError::BadSignature)
        ));
    }

    #[test]
    fn untrusted_key_is_rejected() {
        let signer = signing_key(1);
        let other = signing_key(2);
        let bytes = manifest_json();
        let signature = sign_manifest(&bytes, &signer);
        assert!(matches!(
            ReleaseManifest::verify_and_parse(&bytes, &signature, &keys_for(&other)),
            Err(UpdateError::BadSignature)
        ));
    }

    #[test]
    fn empty_key_list_refuses_and_embedded_keys_parse() {
        let key = signing_key(3);
        let bytes = manifest_json();
        let signature = sign_manifest(&bytes, &key);
        assert!(matches!(
            ReleaseManifest::verify_and_parse(&bytes, &signature, &TrustedKeys::default()),
            Err(UpdateError::NoTrustedKeys)
        ));
        // The shipped build embeds the owner's release key.
        assert!(!TRUSTED_RELEASE_KEYS.is_empty());
        assert!(!TrustedKeys::embedded().unwrap().is_empty());
    }

    #[test]
    fn malformed_signature_is_rejected() {
        let key = signing_key(4);
        let bytes = manifest_json();
        assert!(matches!(
            verify_signature(&bytes, "not base64!", &keys_for(&key)),
            Err(UpdateError::BadSignature)
        ));
        assert!(matches!(
            verify_signature(&bytes, "AAAA", &keys_for(&key)),
            Err(UpdateError::BadSignature)
        ));
    }

    #[test]
    fn trusted_keys_reject_invalid_base64_and_wrong_length() {
        assert!(TrustedKeys::from_base64(["@@@"]).is_err());
        let short = base64::engine::general_purpose::STANDARD.encode([1u8; 31]);
        assert!(TrustedKeys::from_base64([short]).is_err());
    }

    #[test]
    fn sha256_helpers_validate_and_normalise() {
        let digest = sha256_hex(b"hello");
        assert_eq!(
            digest,
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
        assert!(is_valid_sha256(&digest.to_uppercase()));
        assert!(!is_valid_sha256("xyz"));
        assert_eq!(normalize_sha256(" ABC "), "abc");
    }

    #[test]
    fn safe_file_names_reject_traversal() {
        assert!(is_safe_file_name("what-is-this.exe"));
        assert!(is_safe_file_name("WhatIsThis.Menu.dll"));
        assert!(!is_safe_file_name(""));
        assert!(!is_safe_file_name(".."));
        assert!(!is_safe_file_name("a/b.exe"));
        assert!(!is_safe_file_name("a\\b.exe"));
    }
}
