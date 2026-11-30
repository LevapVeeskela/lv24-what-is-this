use std::path::PathBuf;

use wit_contract::menu::{MenuCache, MenuProvider, default_titles};
use wit_contract::request::{
    LaunchRequest, MAX_REQUEST_BYTES, RequestError, read_request, request_dir, write_request,
};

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
        paths: vec![PathBuf::from(r"C:\work\a.txt")],
        settings: false,
        setup: false,
    };
    let dir = tempfile::tempdir().unwrap();
    let path = write_request(&req, dir.path()).unwrap();
    assert_eq!(read_request(&path).unwrap(), req);

    let big = LaunchRequest {
        paths: vec![PathBuf::from("a".repeat(MAX_REQUEST_BYTES as usize))],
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
        "paths": [r"C:\work\a.txt"],
        "settings": false,
        "setup": false,
    });
    let path = dir.path().join("bad-version.json");
    std::fs::write(&path, serde_json::to_vec(&raw).unwrap()).unwrap();
    assert!(read_request(&path).is_err());

    let req = LaunchRequest {
        version: 999,
        provider: None,
        paths: vec![PathBuf::from(r"C:\work\a.txt")],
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
            paths: vec![PathBuf::from(r"C:\work\a.txt")],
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
fn path_count_is_capped() {
    let dir = tempfile::tempdir().unwrap();
    let req = LaunchRequest {
        version: 1,
        provider: None,
        paths: (0..1001)
            .map(|i| PathBuf::from(format!(r"C:\work\{i}.txt")))
            .collect(),
        settings: false,
        setup: false,
    };
    assert!(write_request(&req, dir.path()).is_err());
}

#[test]
fn serialized_size_cap_triggers_on_many_valid_paths() {
    // 1000 absolute paths of ~300 bytes each: every per-path rule passes
    // but the serialized document exceeds MAX_REQUEST_BYTES.
    let dir = tempfile::tempdir().unwrap();
    let req = LaunchRequest {
        version: 1,
        provider: None,
        paths: (0..1000)
            .map(|i| PathBuf::from(format!(r"C:\work\{:0>280}.txt", i)))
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
