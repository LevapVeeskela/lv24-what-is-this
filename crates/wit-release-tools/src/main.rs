#![forbid(unsafe_code)]

//! Maintainer tooling for signed releases: Ed25519 key generation, release
//! manifest generation signing and verification.
//!
//! The private key never belongs in the repository. Generate it offline with
//! `wit-release-tools keygen`, keep it in the OS keychain or a password
//! manager, and store it only as the `WIT_RELEASE_SIGNING_KEY` Actions secret
//! (base64 of the 32-byte seed). See `docs/release-signing.md`.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use base64::Engine as _;
use clap::{Parser, Subcommand};
use ed25519_dalek::SigningKey;
use wit_update::manifest::{ReleaseAsset, ReleaseManifest, is_valid_sha256, sign_manifest};
use wit_update::{AssetKind, Channel, TrustedKeys};

/// Maintainer commands for signed releases.
#[derive(Debug, Parser)]
#[command(
    name = "wit-release-tools",
    version,
    about = "Generate release keys, build and sign release.json"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Generate an Ed25519 release key pair.
    Keygen {
        /// Private key file (base64 seed). Refuses to overwrite.
        #[arg(long, value_name = "FILE", default_value = "release-signing.key")]
        out: PathBuf,
        /// Allow writing inside a git work tree or over an existing file.
        #[arg(long)]
        force: bool,
    },
    /// Print the base64 public key for a private key file.
    Pubkey {
        /// Private key file (base64 seed).
        #[arg(long, value_name = "FILE")]
        key: PathBuf,
    },
    /// Sign the exact bytes of release.json into release.json.sig.
    Sign {
        /// Private key file (base64 seed).
        #[arg(long, value_name = "FILE")]
        key: Option<PathBuf>,
        /// Manifest file to sign.
        #[arg(long, value_name = "FILE", default_value = "release.json")]
        manifest: PathBuf,
        /// Signature output; defaults to `<manifest>.sig`.
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,
        /// Read the signing key from this environment variable instead of a
        /// file (the Actions secret path; avoids writing the key to disk).
        #[arg(long, value_name = "VAR")]
        key_env: Option<String>,
    },
    /// Verify a signature against one or more base64 public keys.
    Verify {
        /// Manifest file.
        #[arg(long, value_name = "FILE")]
        manifest: PathBuf,
        /// Signature file.
        #[arg(long, value_name = "FILE")]
        signature: PathBuf,
        /// Trusted public key (base64, repeatable).
        #[arg(
            long,
            value_name = "KEY",
            required_unless_present = "embedded",
            conflicts_with = "embedded"
        )]
        key: Vec<String>,
        /// Verify against the trust root actually compiled into the updater.
        #[arg(long)]
        embedded: bool,
    },
    /// Build a release.json from already uploaded asset URLs.
    Manifest {
        /// Release version (must equal the Git tag without `v`).
        #[arg(long)]
        version: String,
        /// Release channel.
        #[arg(long, default_value = "stable")]
        channel: String,
        /// Minimum config schema version.
        #[arg(long, default_value_t = 1)]
        min_config_version: u32,
        /// RFC 3339 timestamp; defaults to the current UTC time.
        #[arg(long)]
        published_at: Option<String>,
        /// Asset as `KIND,OS,ARCH,NAME,URL,SHA256` (repeatable).
        #[arg(long = "asset", value_name = "KIND,OS,ARCH,NAME,URL,SHA256")]
        assets: Vec<String>,
        /// Output file; prints to stdout when omitted.
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Keygen { out, force } => keygen(&out, force),
        Command::Pubkey { key } => pubkey(&key),
        Command::Sign {
            key,
            key_env,
            manifest,
            out,
        } => sign(key, key_env.as_deref(), &manifest, out.as_deref()),
        Command::Verify {
            manifest,
            signature,
            key,
            embedded,
        } => verify(&manifest, &signature, &key, embedded),
        Command::Manifest {
            version,
            channel,
            min_config_version,
            published_at,
            assets,
            out,
        } => build_manifest(
            &version,
            &channel,
            min_config_version,
            published_at.as_deref(),
            &assets,
            out.as_deref(),
        ),
    }
}

fn keygen(out: &Path, force: bool) -> Result<()> {
    if out.exists() && !force {
        bail!(
            "{} already exists; refusing to overwrite a release key (pass --force only if you are sure)",
            out.display()
        );
    }
    if !force && inside_git_work_tree(out)? {
        bail!(
            "{} is inside a git work tree; generate the release key outside the repository \
             (or pass --force) so it cannot be committed",
            out.display()
        );
    }
    let mut seed = [0u8; 32];
    rand_core::TryRngCore::try_fill_bytes(&mut rand_core::OsRng, &mut seed)
        .map_err(|err| anyhow::anyhow!("cannot read OS randomness: {err}"))?;
    let key = SigningKey::from_bytes(&seed);
    let seed_b64 = base64::engine::general_purpose::STANDARD.encode(seed);
    if let Some(parent) = out.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    fs::write(out, format!("{seed_b64}\n"))
        .with_context(|| format!("write private key {}", out.display()))?;
    restrict_permissions(out)?;
    let public = base64::engine::general_purpose::STANDARD.encode(key.verifying_key().to_bytes());
    println!("private key: {} (never commit this file)", out.display());
    println!("public key:  {public}");
    println!();
    println!("Add the public key to crates/wit-update/src/manifest.rs:");
    println!("    pub const TRUSTED_RELEASE_KEYS: &[&str] = &[\"{public}\"];");
    println!();
    println!("Store the private key as the WIT_RELEASE_SIGNING_KEY Actions secret.");
    Ok(())
}

#[cfg(unix)]
fn restrict_permissions(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
        .with_context(|| format!("restrict permissions on {}", path.display()))
}

#[cfg(not(unix))]
fn restrict_permissions(_path: &Path) -> Result<()> {
    // Windows: the file inherits the user profile ACL; there is no portable
    // mode to tighten here. Documented in docs/release-signing.md.
    Ok(())
}

/// Walk ancestors looking for a `.git` entry (worktree or bare marker).
fn inside_git_work_tree(path: &Path) -> Result<bool> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut current = absolute.parent();
    while let Some(dir) = current {
        if dir.join(".git").exists() {
            return Ok(true);
        }
        current = dir.parent();
    }
    Ok(false)
}

fn pubkey(key: &Path) -> Result<()> {
    let signing = read_signing_key(key)?;
    let public =
        base64::engine::general_purpose::STANDARD.encode(signing.verifying_key().to_bytes());
    println!("{public}");
    Ok(())
}

fn sign(
    key: Option<PathBuf>,
    key_env: Option<&str>,
    manifest: &Path,
    out: Option<&Path>,
) -> Result<()> {
    let signing = match (key, key_env) {
        (Some(_), Some(_)) => bail!("pass either --key or --key-env, not both"),
        (Some(key), None) => read_signing_key(&key)?,
        (None, Some(name)) => {
            let value = std::env::var(name)
                .with_context(|| format!("environment variable {name} is not set"))?;
            parse_signing_key(value.trim(), &format!("env:{name}"))?
        }
        (None, None) => bail!("a signing key is required: pass --key FILE or --key-env VAR"),
    };
    let bytes = fs::read(manifest).with_context(|| format!("read {}", manifest.display()))?;
    // Validate before signing so a malformed manifest never gets a signature.
    ReleaseManifest::parse(&bytes).context("refusing to sign an invalid manifest")?;
    let signature = sign_manifest(&bytes, &signing);
    let destination = match out {
        Some(path) => path.to_path_buf(),
        None => {
            let mut name = manifest.as_os_str().to_os_string();
            name.push(".sig");
            PathBuf::from(name)
        }
    };
    fs::write(&destination, format!("{signature}\n"))
        .with_context(|| format!("write {}", destination.display()))?;
    eprintln!("signed {} -> {}", manifest.display(), destination.display());
    Ok(())
}

fn verify(manifest: &Path, signature: &Path, keys: &[String], embedded: bool) -> Result<()> {
    let manifest_bytes =
        fs::read(manifest).with_context(|| format!("read {}", manifest.display()))?;
    let signature =
        fs::read_to_string(signature).with_context(|| format!("read {}", signature.display()))?;
    let trusted = if embedded {
        TrustedKeys::embedded()
    } else {
        TrustedKeys::from_base64(keys)
    }
    .map_err(|err| anyhow::anyhow!("{err}"))?;
    ReleaseManifest::verify_and_parse(&manifest_bytes, &signature, &trusted)
        .map_err(|err| anyhow::anyhow!("{err}"))?;
    println!("ok: signature verifies for {}", manifest.display());
    Ok(())
}

fn build_manifest(
    version: &str,
    channel: &str,
    min_config_version: u32,
    published_at: Option<&str>,
    assets: &[String],
    out: Option<&Path>,
) -> Result<()> {
    if assets.is_empty() {
        bail!("at least one --asset is required");
    }
    let published_at = match published_at {
        Some(value) => value.to_string(),
        None => rfc3339_utc(std::time::SystemTime::now()),
    };
    let manifest = ReleaseManifest {
        version: version.to_string(),
        channel: Channel::parse(channel).map_err(|err| anyhow::anyhow!("{err}"))?,
        min_config_version,
        published_at,
        assets: assets
            .iter()
            .map(|spec| parse_asset(spec))
            .collect::<Result<Vec<_>>>()?,
    };
    manifest
        .validate()
        .map_err(|err| anyhow::anyhow!("{err}"))?;
    let mut raw = serde_json::to_string_pretty(&manifest)?;
    raw.push('\n');
    match out {
        Some(path) => {
            fs::write(path, &raw).with_context(|| format!("write {}", path.display()))?;
            eprintln!("wrote {}", path.display());
        }
        None => {
            std::io::stdout().write_all(raw.as_bytes())?;
        }
    }
    Ok(())
}

fn parse_asset(spec: &str) -> Result<ReleaseAsset> {
    let parts: Vec<&str> = spec.splitn(6, ',').map(str::trim).collect();
    if parts.len() != 6 {
        bail!("asset {spec:?} must be KIND,OS,ARCH,NAME,URL,SHA256");
    }
    let sha256 = parts[5].to_ascii_lowercase();
    if !is_valid_sha256(&sha256) {
        bail!("asset {spec:?} has an invalid sha256");
    }
    // Same transport rule as the updater: HTTPS, or plain HTTP to loopback.
    wit_update::validate_url(parts[4]).map_err(|err| anyhow::anyhow!("asset {spec:?}: {err}"))?;
    Ok(ReleaseAsset {
        kind: AssetKind::parse(parts[0]).map_err(|err| anyhow::anyhow!("{err}"))?,
        os: parts[1].to_string(),
        arch: parts[2].to_string(),
        name: parts[3].to_string(),
        url: parts[4].to_string(),
        sha256,
    })
}

fn read_signing_key(path: &Path) -> Result<SigningKey> {
    let raw =
        fs::read_to_string(path).with_context(|| format!("read private key {}", path.display()))?;
    parse_signing_key(raw.trim(), &path.display().to_string())
}

fn parse_signing_key(value: &str, label: &str) -> Result<SigningKey> {
    let raw = base64::engine::general_purpose::STANDARD
        .decode(value.trim())
        .with_context(|| format!("{label} is not valid base64"))?;
    let seed: [u8; 32] = raw
        .try_into()
        .map_err(|_| anyhow::anyhow!("{label} must decode to a 32-byte Ed25519 seed"))?;
    Ok(SigningKey::from_bytes(&seed))
}

/// `YYYY-MM-DDTHH:MM:SSZ` for a `SystemTime`, without a date-time dependency.
fn rfc3339_utc(time: std::time::SystemTime) -> String {
    let seconds = time
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    let days = (seconds / 86_400) as i64;
    let seconds_of_day = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    let hour = seconds_of_day / 3_600;
    let minute = (seconds_of_day % 3_600) / 60;
    let second = seconds_of_day % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Howard Hinnant's civil-from-days algorithm (days since 1970-01-01).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_prime + 2) / 5 + 1) as u32;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    } as u32;
    let year = if month <= 2 { year + 1 } else { year };
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3339_formatting_matches_known_instants() {
        let epoch = std::time::UNIX_EPOCH;
        assert_eq!(rfc3339_utc(epoch), "1970-01-01T00:00:00Z");
        let later = epoch + std::time::Duration::from_secs(1_700_000_000);
        assert_eq!(rfc3339_utc(later), "2023-11-14T22:13:20Z");
    }

    #[test]
    fn asset_specs_are_parsed_and_validated() {
        let sha = "a".repeat(64);
        let spec = format!("cli,windows,x86_64,what-is-this.zip,https://example.test/x.zip,{sha}");
        let asset = parse_asset(&spec).unwrap();
        assert_eq!(asset.kind, AssetKind::Cli);
        assert_eq!(asset.sha256, sha);
        assert!(parse_asset("cli,windows,x86_64,x.zip,https://e.test/x.zip,short").is_err());
        assert!(parse_asset("cli,windows,x86_64,x.zip").is_err());
    }

    #[test]
    fn asset_urls_are_https_or_loopback_http() {
        let sha = "a".repeat(64);
        let http = format!("cli,windows,x86_64,x.zip,http://example.com/x.zip,{sha}");
        assert!(parse_asset(&http).is_err(), "plain HTTP to the internet");
        let loopback = format!("cli,windows,x86_64,x.zip,http://127.0.0.1:8080/x.zip,{sha}");
        assert!(
            parse_asset(&loopback).is_ok(),
            "loopback HTTP is the test seam"
        );
        let ftp = format!("cli,windows,x86_64,x.zip,ftp://example.test/x.zip,{sha}");
        assert!(parse_asset(&ftp).is_err());
    }

    #[test]
    fn private_key_seeds_must_be_32_bytes() {
        let seed = base64::engine::general_purpose::STANDARD.encode([7u8; 32]);
        assert!(parse_signing_key(&seed, "test").is_ok());
        let short = base64::engine::general_purpose::STANDARD.encode([7u8; 16]);
        assert!(parse_signing_key(&short, "test").is_err());
        assert!(parse_signing_key("@@@", "test").is_err());
    }

    #[test]
    fn git_worktree_detection_walks_ancestors() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("a").join("b");
        fs::create_dir_all(&nested).unwrap();
        assert!(!inside_git_work_tree(&nested).unwrap());
        fs::create_dir_all(dir.path().join(".git")).unwrap();
        assert!(inside_git_work_tree(&nested).unwrap());
    }

    #[test]
    fn verify_cli_requires_exactly_one_trust_source() {
        let base = [
            "wit-release-tools",
            "verify",
            "--manifest",
            "m.json",
            "--signature",
            "m.sig",
        ];
        assert!(Cli::try_parse_from(base).is_err());
        assert!(Cli::try_parse_from(base.into_iter().chain(["--embedded"])).is_ok());
        assert!(Cli::try_parse_from(base.into_iter().chain(["--key", "fixture"])).is_ok());
        assert!(
            Cli::try_parse_from(base.into_iter().chain(["--embedded", "--key", "fixture"]))
                .is_err()
        );
    }

    #[test]
    fn embedded_verification_refuses_signature_from_untrusted_release_key() {
        let root = tempfile::tempdir().unwrap();
        let manifest = root.path().join("release.json");
        let signature = root.path().join("release.json.sig");
        build_manifest(
            "0.1.3",
            "stable",
            1,
            Some("2026-12-03T00:00:00Z"),
            &[format!(
                "gui,windows,x86_64,fixture.zip,https://example.test/fixture.zip,{}",
                "a".repeat(64)
            )],
            Some(&manifest),
        )
        .unwrap();
        let bytes = fs::read(&manifest).unwrap();
        let signing = SigningKey::from_bytes(&[42; 32]);
        let public =
            base64::engine::general_purpose::STANDARD.encode(signing.verifying_key().to_bytes());
        fs::write(&signature, sign_manifest(&bytes, &signing)).unwrap();
        verify(&manifest, &signature, std::slice::from_ref(&public), false).unwrap();
        assert!(verify(&manifest, &signature, &[], true).is_err());
        let mut changed = bytes;
        changed.push(b' ');
        fs::write(&manifest, changed).unwrap();
        assert!(verify(&manifest, &signature, &[public], false).is_err());
    }
}
