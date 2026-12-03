//! Launch-request handling: `--request-file` parsing, read-and-delete,
//! and the settings/setup/chat routing decision.
//!
//! The contract lives in [`wit_contract::request`]: the shell menu writes a
//! small JSON document and spawns the GUI with its path; the GUI reads it,
//! validates it and deletes it. Request files never carry secrets.

use std::path::{Path, PathBuf};

use wit_contract::request::{LaunchRequest, read_request_from_dir, request_dir};

/// What the frontend should do with a launch request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestDecision {
    /// Open the Settings view.
    OpenSettings,
    /// Open the first-run setup wizard.
    OpenSetup,
    /// Start (or replace) a chat over these paths.
    OpenChat {
        paths: Vec<PathBuf>,
        provider: Option<String>,
    },
}

/// Find the `--request-file <path>` argument. `argv[0]` (the exe path) is
/// skipped; both `--request-file path` and `--request-file=path` forms are
/// accepted. Returns `None` when the flag is absent or has no value.
#[must_use]
pub fn parse_request_file_arg(args: &[String]) -> Option<PathBuf> {
    let mut iter = args.iter().skip(1);
    while let Some(arg) = iter.next() {
        if arg == "--request-file" {
            return iter.next().map(PathBuf::from);
        }
        if let Some(value) = arg.strip_prefix("--request-file=") {
            if value.is_empty() {
                return None;
            }
            return Some(PathBuf::from(value));
        }
    }
    None
}

/// Read a request file and delete it — but only when it lives directly
/// inside the request directory with a `.json` extension (see
/// [`read_request_from_dir`]).
///
/// A foreign or tampered path is rejected and **never deleted**: deleting
/// there could remove an arbitrary user file. A malformed file inside the
/// directory is still deleted so it cannot trap the GUI in a retry loop.
pub fn read_and_delete(path: &Path) -> wit_core::Result<LaunchRequest> {
    let dir = request_dir();
    let result =
        read_request_from_dir(path, &dir).map_err(|e| wit_core::WitError::Config(e.to_string()));
    // Best-effort cleanup, gated to genuine request files (inside the
    // request directory with a `.json` extension): a leftover file must
    // not reopen a stale selection on the next launch, but foreign files
    // are never touched.
    let deletable = path.parent() == Some(dir.as_path())
        && path.extension().and_then(|s| s.to_str()) == Some("json");
    if deletable {
        let _ = wit_contract::safe_file::remove_request_file(path);
    }
    result
}

/// Route a validated request: settings first, then setup (explicit flag or
/// no providers configured), otherwise a chat over the request paths.
#[must_use]
pub fn decide_request(req: &LaunchRequest, provider_count: usize) -> RequestDecision {
    if req.settings {
        RequestDecision::OpenSettings
    } else if req.setup || provider_count == 0 {
        RequestDecision::OpenSetup
    } else {
        RequestDecision::OpenChat {
            paths: req.paths.clone(),
            provider: req.provider.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn parses_both_request_file_forms() {
        assert_eq!(
            parse_request_file_arg(&args(&["gui", "--request-file", "C:\\r.json"])),
            Some(PathBuf::from("C:\\r.json"))
        );
        assert_eq!(
            parse_request_file_arg(&args(&["gui", "--request-file=C:\\r.json"])),
            Some(PathBuf::from("C:\\r.json"))
        );
        assert_eq!(parse_request_file_arg(&args(&["gui"])), None);
        // Bare flag with no value is not a request.
        assert_eq!(
            parse_request_file_arg(&args(&["gui", "--request-file"])),
            None
        );
        assert_eq!(
            parse_request_file_arg(&args(&["gui", "--request-file="])),
            None
        );
    }

    #[test]
    fn first_arg_is_the_exe_path_not_a_flag_value() {
        // `argv[0]` is skipped even if it looks like the flag.
        assert_eq!(
            parse_request_file_arg(&args(&["--request-file", "C:\\r.json"])),
            None
        );
    }

    #[test]
    fn decision_prefers_settings_then_setup_then_chat() {
        let chat = LaunchRequest {
            version: 1,
            provider: Some("openai".to_string()),
            paths: vec![PathBuf::from("C:\\a.txt")],
            settings: false,
            setup: false,
        };
        assert_eq!(
            decide_request(&chat, 2),
            RequestDecision::OpenChat {
                paths: vec![PathBuf::from("C:\\a.txt")],
                provider: Some("openai".to_string()),
            }
        );
        // No providers configured routes to setup even for a chat request.
        assert_eq!(decide_request(&chat, 0), RequestDecision::OpenSetup);

        let settings = LaunchRequest {
            settings: true,
            paths: Vec::new(),
            ..chat.clone()
        };
        assert_eq!(decide_request(&settings, 0), RequestDecision::OpenSettings);

        let setup = LaunchRequest {
            setup: true,
            paths: Vec::new(),
            provider: None,
            ..chat.clone()
        };
        assert_eq!(decide_request(&setup, 5), RequestDecision::OpenSetup);
    }

    #[test]
    fn read_and_delete_removes_the_file() {
        let dir = wit_contract::request::request_dir();
        std::fs::create_dir_all(&dir).unwrap();
        let req = LaunchRequest {
            version: 1,
            provider: None,
            paths: vec![PathBuf::from("C:\\a.txt")],
            settings: false,
            setup: false,
        };
        let path = wit_contract::request::write_request(&req, &dir).unwrap();
        let back = read_and_delete(&path).unwrap();
        assert_eq!(back, req);
        assert!(!path.exists());
    }

    #[test]
    fn read_and_delete_removes_invalid_files_too() {
        let dir = wit_contract::request::request_dir();
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("bad-{:?}.json", std::thread::current().id()));
        std::fs::write(&path, b"{not json").unwrap();
        assert!(read_and_delete(&path).is_err());
        assert!(!path.exists(), "invalid files must not linger");
    }

    #[test]
    fn foreign_paths_are_rejected_and_never_deleted() {
        // A request file outside the request directory is foreign: reject
        // it and leave it alone.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("evil.json");
        std::fs::write(&path, b"{not json").unwrap();
        assert!(read_and_delete(&path).is_err());
        assert!(path.exists(), "foreign files must never be deleted");

        // Same for a non-.json file even inside the request directory:
        // reject, do not delete.
        let inside = wit_contract::request::request_dir().join("not-a-request.txt");
        std::fs::create_dir_all(wit_contract::request::request_dir()).unwrap();
        std::fs::write(&inside, b"{not json").unwrap();
        assert!(read_and_delete(&inside).is_err());
        assert!(inside.exists(), "non-json files must never be deleted");
        let _ = std::fs::remove_file(&inside);
    }
}
