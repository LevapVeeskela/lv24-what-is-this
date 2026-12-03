use std::path::PathBuf;

use wit_contract::menu::{MenuCache, MenuProvider, default_titles};
use wit_contract::request::{
    LaunchRequest, MAX_PATH_LEN, MAX_REQUEST_BYTES, MAX_REQUEST_PATHS, RequestError, read_request,
    read_request_from_dir, request_dir, write_request,
};

/// An absolute path value for request payloads. Built from the OS temp dir
/// so `Path::is_absolute()` holds on every platform (a `C:\...` literal
/// would be relative on Unix and break the absoluteness rule there).
fn abs_file(name: &str) -> PathBuf {
    std::env::temp_dir().join(name)
}

#[test]
fn menu_cache_round_trips_with_key_state_and_menu_flags() {
    let cache = MenuCache {
        version: 1,
        locale: "ru".into(),
        enabled: false,
        show_settings_item: true,
        titles: default_titles(),
        providers: vec![MenuProvider {
            id: "opencode-go".into(),
            label: "OpenCode Go".into(),
            model: "deepseek-v4.1-flash".into(),
            has_key: true,
        }],
    };
    let json = serde_json::to_string(&cache).unwrap();
    assert!(json.contains("\"has_key\":true"));
    assert!(json.contains("\"locale\":\"ru\""));
    assert_eq!(serde_json::from_str::<MenuCache>(&json).unwrap(), cache);
}

#[test]
fn request_round_trips_and_is_size_capped() {
    let req = LaunchRequest {
        version: 1,
        provider: Some("transitcard".into()),
        paths: vec![abs_file("a.txt")],
        settings: false,
        setup: false,
    };
    let dir = tempfile::tempdir().unwrap();
    let path = write_request(&req, dir.path()).unwrap();
    assert_eq!(read_request(&path).unwrap(), req);

    // Absolute but far too long: rejected (by the per-path length rule;
    // the genuine serialized-size rejection is covered below).
    let big = LaunchRequest {
        paths: vec![std::env::temp_dir().join("a".repeat(MAX_REQUEST_BYTES as usize))],
        ..req
    };
    assert!(write_request(&big, dir.path()).is_err());
}

#[test]
fn wrong_version_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let raw = serde_json::json!({
        "version": 999,
        "provider": null,
        "paths": [serde_json::to_value(abs_file("a.txt")).unwrap()],
        "settings": false,
        "setup": false,
    });
    let path = dir.path().join("bad-version.json");
    std::fs::write(&path, serde_json::to_vec(&raw).unwrap()).unwrap();
    assert!(read_request(&path).is_err());

    let req = LaunchRequest {
        version: 999,
        provider: None,
        paths: vec![abs_file("a.txt")],
        settings: false,
        setup: false,
    };
    assert!(write_request(&req, dir.path()).is_err());
}

#[test]
fn empty_paths_require_settings_or_setup() {
    let dir = tempfile::tempdir().unwrap();
    let plain = LaunchRequest {
        version: 1,
        provider: None,
        paths: vec![],
        settings: false,
        setup: false,
    };
    assert!(write_request(&plain, dir.path()).is_err());

    for flag in [
        LaunchRequest {
            settings: true,
            ..plain.clone()
        },
        LaunchRequest {
            setup: true,
            ..plain.clone()
        },
    ] {
        let path = write_request(&flag, dir.path()).unwrap();
        assert_eq!(read_request(&path).unwrap(), flag);
    }
}

#[test]
fn relative_path_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let req = LaunchRequest {
        version: 1,
        provider: None,
        paths: vec![PathBuf::from("relative/a.txt")],
        settings: false,
        setup: false,
    };
    assert!(write_request(&req, dir.path()).is_err());
}

#[test]
fn settings_and_setup_conflict() {
    let dir = tempfile::tempdir().unwrap();
    let req = LaunchRequest {
        version: 1,
        provider: None,
        paths: vec![],
        settings: true,
        setup: true,
    };
    assert!(write_request(&req, dir.path()).is_err());
}

#[test]
fn unknown_fields_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let raw = serde_json::json!({
        "version": 1,
        "provider": null,
        "paths": [],
        "settings": true,
        "setup": false,
        "future": "nope",
    });
    let path = dir.path().join("unknown.json");
    std::fs::write(&path, serde_json::to_vec(&raw).unwrap()).unwrap();
    assert!(read_request(&path).is_err());
}

#[test]
fn request_file_name_is_json_in_given_dir() {
    let dir = tempfile::tempdir().unwrap();
    let req = LaunchRequest {
        version: 1,
        provider: None,
        paths: vec![],
        settings: true,
        setup: false,
    };
    let path = write_request(&req, dir.path()).unwrap();
    assert_eq!(path.extension().and_then(|s| s.to_str()), Some("json"));
    assert!(path.starts_with(dir.path()));
}

#[test]
fn bad_provider_id_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    for bad in ["UPPER", "has space", "semi;colon", "uniçode", ""] {
        let req = LaunchRequest {
            version: 1,
            provider: Some(bad.into()),
            paths: vec![abs_file("a.txt")],
            settings: false,
            setup: false,
        };
        assert!(write_request(&req, dir.path()).is_err(), "{bad:?}");
    }
}

#[test]
fn menu_cache_uses_zh_cn_wire_key_and_tolerates_old_caches() {
    let cache = MenuCache {
        version: 1,
        locale: "zh-CN".into(),
        enabled: true,
        show_settings_item: true,
        titles: default_titles(),
        providers: vec![],
    };
    let json = serde_json::to_string(&cache).unwrap();
    assert!(json.contains("\"zh-CN\""));
    assert!(!json.contains("zh_cn"));

    // Cache written before `enabled`, `show_settings_item` and `has_key`
    // existed must still deserialize, with the flags defaulting to visible.
    let old = serde_json::json!({
        "version": 1,
        "locale": "en",
        "titles": serde_json::to_value(default_titles()).unwrap(),
        "providers": [{"id": "a", "label": "A", "model": "m"}],
    });
    let raw = serde_json::to_string(&old).unwrap();
    let parsed: MenuCache = serde_json::from_str(&raw).unwrap();
    assert!(parsed.enabled);
    assert!(parsed.show_settings_item);
    assert!(!parsed.providers[0].has_key);
}

#[test]
fn request_dir_is_temp_subdir() {
    assert!(request_dir().starts_with(std::env::temp_dir()));
    assert!(request_dir().ends_with("what-is-this"));
}

#[test]
fn path_count_boundary_is_exact() {
    let base = std::env::temp_dir();
    let at_cap: Vec<PathBuf> = (0..MAX_REQUEST_PATHS)
        .map(|i| base.join(format!("{i}.txt")))
        .collect();
    assert_eq!(at_cap.len(), 1000);
    let ok = LaunchRequest {
        version: 1,
        provider: None,
        paths: at_cap,
        settings: false,
        setup: false,
    };
    assert!(ok.validate().is_ok());

    let mut over = ok.clone();
    over.paths.push(base.join("extra.txt"));
    assert_eq!(over.paths.len(), 1001);
    assert!(over.validate().is_err());
}

#[test]
fn path_length_boundary_is_exact() {
    // Total encoded byte length of the path, including the base prefix.
    // Built adaptively: `temp_dir()` may carry a trailing separator, so
    // measure the joined length and trim the excess instead of assuming
    // the separator accounting.
    let base = std::env::temp_dir();
    let grow = |component_len: usize| base.join("a".repeat(component_len));
    let total_len = |p: &PathBuf| p.as_os_str().as_encoded_bytes().len();
    let excess = total_len(&grow(MAX_PATH_LEN)) - MAX_PATH_LEN;
    let at_cap = grow(MAX_PATH_LEN - excess);
    assert_eq!(total_len(&at_cap), MAX_PATH_LEN);
    let over_cap = grow(MAX_PATH_LEN - excess + 1);
    assert_eq!(total_len(&over_cap), MAX_PATH_LEN + 1);

    let ok = LaunchRequest {
        version: 1,
        provider: None,
        paths: vec![at_cap],
        settings: false,
        setup: false,
    };
    assert!(ok.validate().is_ok());

    let bad = LaunchRequest {
        paths: vec![over_cap],
        ..ok
    };
    assert!(bad.validate().is_err());
}

#[test]
fn serialized_size_cap_triggers_on_many_valid_paths() {
    // 1000 absolute paths of ~300 bytes each: every per-path rule passes
    // but the serialized document exceeds MAX_REQUEST_BYTES.
    let dir = tempfile::tempdir().unwrap();
    let base = std::env::temp_dir();
    let req = LaunchRequest {
        version: 1,
        provider: None,
        paths: (0..1000)
            .map(|i| base.join(format!("{:0>280}.txt", i)))
            .collect(),
        settings: false,
        setup: false,
    };
    assert!(matches!(
        write_request(&req, dir.path()),
        Err(RequestError::TooLarge)
    ));
}

#[test]
fn oversized_file_is_rejected_on_read() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("huge.json");
    std::fs::write(&path, vec![b'x'; MAX_REQUEST_BYTES as usize + 1]).unwrap();
    assert!(matches!(read_request(&path), Err(RequestError::TooLarge)));
}

#[test]
fn read_request_from_dir_enforces_containment() {
    let dir = tempfile::tempdir().unwrap();
    let req = LaunchRequest {
        version: 1,
        provider: None,
        paths: vec![],
        settings: true,
        setup: false,
    };
    let path = write_request(&req, dir.path()).unwrap();
    assert_eq!(read_request_from_dir(&path, dir.path()).unwrap(), req);

    // A valid request file living outside `dir` is rejected.
    let elsewhere = tempfile::tempdir().unwrap();
    let outside = write_request(&req, elsewhere.path()).unwrap();
    assert!(read_request_from_dir(&outside, dir.path()).is_err());

    // A file inside `dir` without a `.json` extension is rejected.
    let plain = dir.path().join("request.txt");
    std::fs::write(&plain, serde_json::to_vec(&req).unwrap()).unwrap();
    assert!(read_request_from_dir(&plain, dir.path()).is_err());
}

#[test]
fn invalid_launch_path_and_directory_request_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let mut req = LaunchRequest {
        version: 1,
        provider: None,
        paths: vec![dir.path().join("bad\0name")],
        settings: false,
        setup: false,
    };
    assert!(req.validate().unwrap_err().to_string().contains("NUL"));
    let fake = dir.path().join("directory.json");
    std::fs::create_dir(&fake).unwrap();
    assert!(read_request_from_dir(&fake, dir.path()).is_err());
    req.paths.clear();
    req.settings = true;
    let real = write_request(&req, dir.path()).unwrap();
    #[cfg(unix)]
    {
        let link = dir.path().join("alias.json");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(read_request_from_dir(&link, dir.path()).is_err());
        let fifo = dir.path().join("fifo.json");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        assert!(read_request_from_dir(&fifo, dir.path()).is_err());
    }
    assert_eq!(read_request(&real).unwrap(), req);
}
