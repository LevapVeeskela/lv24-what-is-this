//! Launch-request file contract (v1) between the shell menu and the GUI.
//!
//! The menu writes a small JSON document describing one invocation — the
//! selected provider, the selected paths, or a settings/setup navigation
//! request — into a request directory, then spawns the GUI with the file
//! path. The GUI reads the file, validates it and deletes it. No secrets,
//! file contents or config ever enter the document.

use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Schema version written into every request file.
pub const REQUEST_VERSION: u32 = 1;

/// Maximum accepted request file size in bytes (read and write).
pub const MAX_REQUEST_BYTES: u64 = 256 * 1024;

/// Maximum number of paths in one request.
pub const MAX_REQUEST_PATHS: usize = 1000;

/// Maximum UTF-8 length of a single path in bytes.
pub const MAX_PATH_LEN: usize = 32_768;

/// Monotonic counter disambiguating file names within one process.
static NEXT: AtomicU64 = AtomicU64::new(0);

/// One menu invocation handed over to the GUI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaunchRequest {
    /// Schema version (always [`REQUEST_VERSION`]).
    pub version: u32,
    /// Selected provider id, if the invocation targets a provider.
    pub provider: Option<String>,
    /// Selected absolute paths. Empty only for settings/setup navigation.
    pub paths: Vec<PathBuf>,
    /// Open the Settings view instead of starting a chat.
    pub settings: bool,
    /// Open the first-run setup wizard instead of starting a chat.
    pub setup: bool,
}

/// Errors reading or writing a launch-request file.
#[derive(Debug, thiserror::Error)]
pub enum RequestError {
    /// Filesystem failure (create dir, write, read, metadata).
    #[error("request file I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// Malformed JSON.
    #[error("malformed request file: {0}")]
    Json(#[from] serde_json::Error),
    /// Schema or value violation; the message names the violated rule.
    #[error("invalid request: {0}")]
    Invalid(String),
    /// Serialized document exceeds [`MAX_REQUEST_BYTES`].
    #[error("request exceeds {MAX_REQUEST_BYTES} bytes")]
    TooLarge,
}

impl LaunchRequest {
    /// Check every v1 rule: version, settings/setup exclusivity, path
    /// presence, path absoluteness/count/length, provider id charset.
    pub fn validate(&self) -> Result<(), RequestError> {
        if self.version != REQUEST_VERSION {
            return Err(RequestError::Invalid(format!(
                "unsupported version {}, expected {REQUEST_VERSION}",
                self.version
            )));
        }
        if self.settings && self.setup {
            return Err(RequestError::Invalid(
                "settings and setup are mutually exclusive".to_string(),
            ));
        }
        if self.paths.is_empty() && !self.settings && !self.setup {
            return Err(RequestError::Invalid(
                "empty paths require settings or setup".to_string(),
            ));
        }
        if self.paths.len() > MAX_REQUEST_PATHS {
            return Err(RequestError::Invalid(format!(
                "too many paths ({}), maximum is {MAX_REQUEST_PATHS}",
                self.paths.len()
            )));
        }
        for path in &self.paths {
            if !path.is_absolute() {
                return Err(RequestError::Invalid(format!(
                    "relative path is not allowed: {}",
                    path.display()
                )));
            }
            if path.as_os_str().as_encoded_bytes().contains(&0) {
                return Err(RequestError::Invalid("path contains a NUL byte".into()));
            }
            if path.as_os_str().as_encoded_bytes().len() > MAX_PATH_LEN {
                return Err(RequestError::Invalid(format!(
                    "path exceeds {MAX_PATH_LEN} bytes: {}",
                    path.display()
                )));
            }
        }
        if let Some(id) = &self.provider
            && (id.is_empty()
                || !id
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-'))
        {
            return Err(RequestError::Invalid(format!(
                "provider id must match [a-z0-9_-], got {id:?}"
            )));
        }
        Ok(())
    }
}

/// Default request directory: `%TEMP%\what-is-this`.
#[must_use]
pub fn request_dir() -> PathBuf {
    std::env::temp_dir().join("what-is-this")
}

/// Validate, serialize (size-capped) and write a request file into `dir`,
/// creating the directory as needed. Returns the file path.
///
/// The file name is unique per process (`pid-nanos-counter`) and always
/// ends in `.json`. The file is created with `create_new`: a name collision
/// never overwrites an existing request.
pub fn write_request(req: &LaunchRequest, dir: &Path) -> Result<PathBuf, RequestError> {
    req.validate()?;
    let raw = serde_json::to_vec(req)?;
    if raw.len() as u64 > MAX_REQUEST_BYTES {
        return Err(RequestError::TooLarge);
    }
    std::fs::create_dir_all(dir)?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let name = format!(
        "{:x}-{:x}-{:x}.json",
        std::process::id(),
        nanos,
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let path = dir.join(name);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    file.write_all(&raw)?;
    Ok(path)
}

/// Read and validate a request file: size-capped streaming read, parse,
/// validate.
///
/// The read is bounded: at most `MAX_REQUEST_BYTES + 1` bytes are pulled
/// from disk, so a huge or sparse file cannot exhaust memory; anything over
/// the cap is rejected with [`RequestError::TooLarge`].
pub fn read_request(path: &Path) -> Result<LaunchRequest, RequestError> {
    // Refuse special files even when named *.json. In particular, a FIFO
    // must not block the GUI while waiting for its writer.
    let metadata = std::fs::symlink_metadata(path)?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err(RequestError::Invalid(
            "request must be a regular file".into(),
        ));
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err(RequestError::Invalid(
            "request must be a regular file".into(),
        ));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(RequestError::Invalid(
                "request must not be a reparse point".into(),
            ));
        }
    }
    if metadata.len() > MAX_REQUEST_BYTES {
        return Err(RequestError::TooLarge);
    }
    let mut limited = file.take(MAX_REQUEST_BYTES + 1);
    let mut raw = Vec::new();
    limited.read_to_end(&mut raw)?;
    if raw.len() as u64 > MAX_REQUEST_BYTES {
        return Err(RequestError::TooLarge);
    }
    let req: LaunchRequest = serde_json::from_slice(&raw)?;
    req.validate()?;
    Ok(req)
}

/// Read and validate a request file that must live directly inside `dir`.
///
/// Rejects files whose parent is not exactly `dir` and files without a
/// `.json` extension before delegating to [`read_request`]. This is the
/// entry point the GUI uses for an incoming `--request-file` path: the menu
/// only ever writes `.json` files into the request directory, so anything
/// else is a foreign or tampered path.
pub fn read_request_from_dir(path: &Path, dir: &Path) -> Result<LaunchRequest, RequestError> {
    if path.extension().and_then(|s| s.to_str()) != Some("json") {
        return Err(RequestError::Invalid(format!(
            "request file must have a .json extension: {}",
            path.display()
        )));
    }
    if path.parent() != Some(dir) {
        return Err(RequestError::Invalid(format!(
            "request file is outside the request directory: {}",
            path.display()
        )));
    }
    read_request(path)
}
