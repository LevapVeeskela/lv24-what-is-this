//! Command-tree contract tests: titles, states and fallback behavior.
//!
//! The cache tests use a dedicated temp file per test: the memoized reader
//! is keyed by path, so parallel tests never observe each other's trees.

use std::path::PathBuf;

use wit_contract::menu::{MenuCache, MenuProvider, default_titles};
use wit_menu::cache;
use wit_menu::tree::{MenuTree, NodeKind, NodeState, RootAction};

fn provider(id: &str, label: &str, model: &str, has_key: bool) -> MenuProvider {
    MenuProvider {
        id: id.to_string(),
        label: label.to_string(),
        model: model.to_string(),
        has_key,
    }
}

fn cache_with(
    locale: &str,
    enabled: bool,
    show_settings_item: bool,
    providers: Vec<MenuProvider>,
) -> MenuCache {
    MenuCache {
        version: 1,
        locale: locale.to_string(),
        enabled,
        show_settings_item,
        titles: default_titles(),
        providers,
    }
}

fn write_cache(dir: &tempfile::TempDir, name: &str, cache: &MenuCache) -> PathBuf {
    let path = dir.path().join(name);
    let raw = serde_json::to_string_pretty(cache).unwrap();
    std::fs::write(&path, raw).unwrap();
    path
}

#[test]
fn zero_providers_is_setup_root_not_hidden() {
    let cache = cache_with("en", true, true, Vec::new());
    let tree = MenuTree::from_cache(&cache);
    assert_eq!(tree.root_title(), "What is this? — Set up…");
    assert_eq!(tree.root_state(), NodeState::Enabled);
    assert_eq!(tree.root_action(), &RootAction::InvokeSetup);
    assert!(tree.children().is_empty());
    assert!(!tree.root_has_subcommands());
}

#[test]
fn one_provider_is_direct_root() {
    let cache = cache_with(
        "en",
        true,
        true,
        vec![provider("opencode-go", "OpenCode Go", "flash", true)],
    );
    let tree = MenuTree::from_cache(&cache);
    assert_eq!(tree.root_title(), "What is this?");
    assert_eq!(tree.root_state(), NodeState::Enabled);
    assert_eq!(
        tree.root_action(),
        &RootAction::InvokeProvider {
            id: "opencode-go".to_string()
        }
    );
    assert!(tree.children().is_empty());
    assert!(!tree.root_has_subcommands());
}

#[test]
fn multiple_providers_have_subcommands_and_settings() {
    let cache = cache_with(
        "en",
        true,
        true,
        vec![
            provider("a", "A", "m1", true),
            provider("b", "B", "m2", false),
        ],
    );
    let tree = MenuTree::from_cache(&cache);
    assert_eq!(tree.root_title(), "What is this?");
    assert_eq!(tree.root_action(), &RootAction::Submenu);
    assert!(tree.root_has_subcommands());

    let children = tree.children();
    assert_eq!(children.len(), 3);
    assert_eq!(children[0].title, "A · m1");
    assert_eq!(children[0].state, NodeState::Enabled);
    assert_eq!(
        children[0].kind,
        NodeKind::Provider {
            id: "a".to_string()
        }
    );
    assert_eq!(children[1].title, "B · m2");
    assert_eq!(children[1].state, NodeState::Disabled);
    // Settings is last.
    assert_eq!(children[2].title, "Settings…");
    assert_eq!(children[2].kind, NodeKind::Settings);
    assert_eq!(children[2].state, NodeState::Enabled);

    assert_eq!(
        tree.provider_for("b").map(|node| node.state),
        Some(NodeState::Disabled)
    );
    assert!(tree.provider_for("missing").is_none());
}

#[test]
fn multiple_providers_without_settings_item_have_no_settings_child() {
    let cache = cache_with(
        "en",
        true,
        false,
        vec![
            provider("a", "A", "m1", true),
            provider("b", "B", "m2", true),
        ],
    );
    let tree = MenuTree::from_cache(&cache);
    assert_eq!(tree.children().len(), 2);
    assert!(
        tree.children()
            .iter()
            .all(|node| matches!(node.kind, NodeKind::Provider { .. }))
    );
}

#[test]
fn missing_key_provider_is_disabled() {
    let cache = cache_with("en", true, true, vec![provider("solo", "Solo", "m", false)]);
    let tree = MenuTree::from_cache(&cache);
    // One unusable provider: the root keeps the app title and hosts a
    // submenu with the disabled provider plus Settings.
    assert_eq!(tree.root_title(), "What is this?");
    assert_eq!(tree.root_action(), &RootAction::Submenu);
    assert!(tree.root_has_subcommands());
    let children = tree.children();
    assert_eq!(children.len(), 2);
    assert_eq!(children[0].title, "Solo · m");
    assert_eq!(children[0].state, NodeState::Disabled);
    assert_eq!(children[1].kind, NodeKind::Settings);
}

#[test]
fn menu_disabled_hides_root() {
    let cache = cache_with("en", false, true, vec![provider("a", "A", "m1", true)]);
    let tree = MenuTree::from_cache(&cache);
    assert_eq!(tree.root_state(), NodeState::Hidden);
    assert!(tree.children().is_empty());
    assert!(!tree.root_has_subcommands());
}

#[test]
fn ru_locale_uses_russian_titles() {
    let cache = cache_with(
        "ru",
        true,
        true,
        vec![
            provider("a", "A", "m1", true),
            provider("b", "B", "m2", true),
        ],
    );
    let tree = MenuTree::from_cache(&cache);
    assert_eq!(tree.root_title(), "Что это?");
    let children = tree.children();
    assert_eq!(children[2].title, "Настройки…");

    let setup = MenuTree::from_cache(&cache_with("ru", true, true, Vec::new()));
    assert_eq!(setup.root_title(), "Что это? — Настроить…");
}

#[test]
fn zh_cn_locale_uses_chinese_titles() {
    let cache = cache_with("zh-CN", true, false, Vec::new());
    let tree = MenuTree::from_cache(&cache);
    assert_eq!(tree.root_title(), "这是什么？— 设置…");
}

#[test]
fn corrupt_cache_falls_back_to_setup() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("menu-cache.json");
    std::fs::write(&path, b"{not valid json").unwrap();

    let tree = MenuTree::load(&path);
    assert_eq!(tree, MenuTree::setup_fallback(cache::os_ui_locale()));
    assert_eq!(tree.root_action(), &RootAction::InvokeSetup);
    assert!(tree.children().is_empty());
    assert_eq!(tree.root_state(), NodeState::Enabled);
}

#[test]
fn missing_cache_falls_back_to_setup() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("menu-cache.json");

    let tree = MenuTree::load(&path);
    assert_eq!(tree, MenuTree::setup_fallback(cache::os_ui_locale()));
}

#[test]
fn cache_reloads_when_length_changes_at_same_mtime() {
    let dir = tempfile::tempdir().unwrap();
    let setup = cache_with("en", true, true, Vec::new());
    let path = write_cache(&dir, "menu-cache.json", &setup);
    // Windows filesystem timestamp granularity can make consecutive
    // writes share the same mtime. Pin the initial timestamp.
    let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(old)
        .unwrap();
    assert_eq!(
        MenuTree::load(&path).root_action(),
        &RootAction::InvokeSetup
    );

    let live = cache_with("en", true, true, vec![provider("a", "A", "m1", true)]);
    let raw = serde_json::to_string_pretty(&live).unwrap();
    std::fs::write(&path, raw).unwrap();
    // Force the exact same timestamp to exercise the length fingerprint.
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(old)
        .unwrap();
    assert_eq!(std::fs::metadata(&path).unwrap().modified().unwrap(), old);

    let tree = MenuTree::load(&path);
    assert_eq!(
        tree.root_action(),
        &RootAction::InvokeProvider {
            id: "a".to_string()
        }
    );
}

#[test]
fn unsupported_cache_locale_falls_back_to_os_language() {
    let dir = tempfile::tempdir().unwrap();
    let cache = cache_with("xx-unknown", true, true, Vec::new());
    let path = write_cache(&dir, "menu-cache.json", &cache);

    let tree = MenuTree::load(&path);
    assert_eq!(tree, MenuTree::setup_fallback(cache::os_ui_locale()));
}

#[test]
fn com_ids_match_the_manifest_contract() {
    assert_eq!(
        wit_menu::com::CLSID_MENU_STR,
        "6F1E9C2A-4B3D-4E7A-9C51-8A2B0D3E4F02"
    );
    assert_eq!(
        wit_menu::com::APPID_SURROGATE_STR,
        "6F1E9C2A-4B3D-4E7A-9C51-8A2B0D3E4F01"
    );
}
