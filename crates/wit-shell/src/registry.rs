#![forbid(unsafe_code)]

//! HKCU registry fallback verb (no identity, no admin, per-user).
//!
//! Writes two verbs (files `*` and `Directory`) that land in the classic
//! "Show more options" menu on Windows 11, plus the `GuiPath`/`MenuDllPath`
//! values the GUI discovery reads. The display text (`MUIVerb`) is the
//! localized literal from the secret-free menu cache, so no resource-DLL
//! indirection is needed; a missing or corrupt cache falls back to English.
//!
//! The pure helpers ([`verb_command_line`], [`select_root_title`],
//! [`icon_value`]) compile everywhere and are unit-tested; the registry I/O
//! runs on Windows via `winreg`, and reports absence (`false`) or a
//! Windows-only error elsewhere.

use std::path::{Path, PathBuf};

use wit_core::menu::MenuCache;
use wit_core::{AppPaths, Result, WitError};

/// Registry key name of the fallback verb (not display text; that is `MUIVerb`).
pub const VERB_KEY: &str = "LV24WhatIsThis";

/// `HKCU` subkey holding the GUI/DLL paths (under `HKEY_CURRENT_USER`).
pub const APP_SUBKEY: &str = r"Software\LV24\WhatIsThis";

/// Registry value holding the absolute GUI executable path.
pub const GUI_VALUE: &str = "GuiPath";

/// Registry value holding the absolute menu-DLL path.
pub const DLL_VALUE: &str = "MenuDllPath";

/// Literal verb label when no menu cache is available.
pub const FALLBACK_TITLE: &str = "What is this?";

/// File name of the CLI executable inside the external location.
pub const CLI_FILE: &str = "what-is-this.exe";

/// File name of the GUI executable inside the external location.
pub const GUI_FILE: &str = "WhatIsThis.exe";

/// File name of the menu DLL inside the external location.
pub const MENU_DLL_FILE: &str = "WhatIsThis.Menu.dll";

/// Provider id embedded in the fallback verb command to mark a shell-menu
/// invocation (`open --provider wit-menu "%1"`). The CLI intercepts it to
/// coalesce the per-file Explorer burst into one GUI launch and never
/// forwards the sentinel to the GUI. Any [a-z0-9_-] id could in principle
/// also be a user-configured provider; this namespaced spelling makes that
/// a deliberate, documented act rather than an accident.
pub const MENU_PROVIDER: &str = "wit-menu";

/// Fallback verb roots: files (`*`) and directories.
const VERB_ROOTS: [&str; 2] = ["*", "Directory"];

/// `HKCU\Software\Classes\<root>\shell\<VERB_KEY>` for a verb root.
fn verb_key_path(root: &str) -> String {
    format!(r"Software\Classes\{root}\shell\{VERB_KEY}")
}

/// Build the fallback `command` default value:
/// `"<cli>" open --provider wit-menu "%1"`.
///
/// The CLI path is always quoted (install locations contain spaces); `%1`
/// is the Explorer single-selection placeholder. With
/// `MultiSelectModel=Player` the verb runs once per selected file; the
/// `--provider wit-menu` sentinel lets the CLI recognize a menu invocation
/// and coalesce the per-file burst into one GUI launch (see the CLI `open`
/// command).
#[must_use]
pub fn verb_command_line(cli_path: &Path) -> String {
    format!(
        "\"{}\" open --provider {MENU_PROVIDER} \"%1\"",
        cli_path.display()
    )
}

/// Build the `Icon` value for a verb: `"<gui>",0` (first icon of the GUI).
#[must_use]
pub fn icon_value(gui_path: &Path) -> String {
    format!("\"{}\",0", gui_path.display())
}

/// Pick the localized root title from a menu cache: the cache's concrete
/// locale selects the title set, anything else falls back to English.
#[must_use]
pub fn select_root_title(cache: Option<&MenuCache>) -> String {
    let Some(cache) = cache else {
        return FALLBACK_TITLE.to_string();
    };
    let titles = &cache.titles;
    match cache.locale.as_str() {
        "ru" => titles.ru.root.clone(),
        "zh-CN" | "zh_cn" => titles.zh_cn.root.clone(),
        _ => titles.en.root.clone(),
    }
}

/// Read the menu cache best-effort and return the verb label.
///
/// Never fails: a missing config, a missing cache or corrupt JSON yields
/// [`FALLBACK_TITLE`].
#[must_use]
pub fn fallback_title() -> String {
    AppPaths::discover()
        .map(|paths| fallback_title_for(&paths))
        .unwrap_or_else(|_| FALLBACK_TITLE.to_string())
}

/// Read the menu cache at explicit paths and return the verb label.
///
/// Never fails: a missing cache or corrupt JSON yields [`FALLBACK_TITLE`].
/// Prefer this over [`fallback_title`] whenever the caller already resolved
/// the config home (e.g. via `--config`), so the title always matches the
/// cache that was just refreshed.
#[must_use]
pub fn fallback_title_for(paths: &AppPaths) -> String {
    let cache = std::fs::read(paths.menu_cache_file())
        .ok()
        .and_then(|raw| serde_json::from_slice::<MenuCache>(&raw).ok());
    select_root_title(cache.as_ref())
}

/// External-location file paths derived from its root directory.
#[must_use]
pub fn external_files(external_dir: &Path) -> (PathBuf, PathBuf, PathBuf) {
    (
        external_dir.join(GUI_FILE),
        external_dir.join(CLI_FILE),
        external_dir.join(MENU_DLL_FILE),
    )
}

#[cfg(windows)]
fn hkcu() -> winreg::RegKey {
    winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
}

/// Write the fallback verbs for `*` and `Directory` plus the app paths.
///
/// `title` is the localized literal for `MUIVerb` (see [`fallback_title`]).
#[cfg(windows)]
pub fn write_fallback(external_dir: &Path, title: &str) -> Result<()> {
    let (gui, cli, _) = external_files(external_dir);
    let command = verb_command_line(&cli);
    let icon = icon_value(&gui);
    let root = hkcu();
    for verb_root in VERB_ROOTS {
        let (verb, _) = root
            .create_subkey(verb_key_path(verb_root))
            .map_err(reg_error)?;
        verb.set_value("MUIVerb", &title).map_err(reg_error)?;
        verb.set_value("Icon", &icon).map_err(reg_error)?;
        verb.set_value("MultiSelectModel", &"Player")
            .map_err(reg_error)?;
        let (cmd, _) = root
            .create_subkey(format!(r"{}\command", verb_key_path(verb_root)))
            .map_err(reg_error)?;
        cmd.set_value("", &command).map_err(reg_error)?;
    }
    write_app_paths(external_dir)
}

/// Rewrite only the `MUIVerb` label on both fallback verbs.
///
/// Used after a locale change without reinstalling anything else. Returns
/// `false` (no write) when either verb is missing — the caller turns that
/// into "run `menu install` first".
#[cfg(windows)]
pub fn retitle_fallback(title: &str) -> Result<bool> {
    let root = hkcu();
    for verb_root in VERB_ROOTS {
        if root.open_subkey(verb_key_path(verb_root)).is_err() {
            return Ok(false);
        }
    }
    for verb_root in VERB_ROOTS {
        let verb = root
            .open_subkey_with_flags(verb_key_path(verb_root), winreg::enums::KEY_SET_VALUE)
            .map_err(reg_error)?;
        verb.set_value("MUIVerb", &title).map_err(reg_error)?;
    }
    Ok(true)
}

/// Remove the `GuiPath`/`MenuDllPath` values, and the app subkey itself when
/// it is left with no values and no subkeys. Returns whether anything
/// changed.
#[cfg(windows)]
pub fn remove_app_values() -> Result<bool> {
    let root = hkcu();
    let mut changed = false;
    let empty = match root.open_subkey_with_flags(
        APP_SUBKEY,
        winreg::enums::KEY_READ | winreg::enums::KEY_SET_VALUE,
    ) {
        Err(_) => return Ok(false),
        Ok(app) => {
            for value in [GUI_VALUE, DLL_VALUE] {
                match app.delete_value(value) {
                    Ok(()) => changed = true,
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                    Err(err) => return Err(reg_error(err)),
                }
            }
            let has_values = app.enum_values().next().is_some();
            let has_keys = app.enum_keys().next().is_some();
            !has_values && !has_keys
        }
    };
    if empty {
        root.delete_subkey(APP_SUBKEY).map_err(reg_error)?;
        changed = true;
    }
    Ok(changed)
}

/// True when either app value (`GuiPath`/`MenuDllPath`) is set.
#[cfg(windows)]
#[must_use]
pub fn app_values_present() -> bool {
    hkcu().open_subkey(APP_SUBKEY).is_ok_and(|app| {
        app.get_value::<String, _>(GUI_VALUE).is_ok()
            || app.get_value::<String, _>(DLL_VALUE).is_ok()
    })
}
/// Record the GUI and menu-DLL locations for GUI discovery.
#[cfg(windows)]
pub fn write_app_paths(external_dir: &Path) -> Result<()> {
    let (gui, _, dll) = external_files(external_dir);
    let (app, _) = hkcu().create_subkey(APP_SUBKEY).map_err(reg_error)?;
    app.set_value(GUI_VALUE, &gui.to_string_lossy().into_owned())
        .map_err(reg_error)?;
    app.set_value(DLL_VALUE, &dll.to_string_lossy().into_owned())
        .map_err(reg_error)?;
    Ok(())
}

/// Remove both fallback verbs. Returns whether anything was present.
#[cfg(windows)]
pub fn remove_fallback() -> Result<bool> {
    let root = hkcu();
    let mut removed = false;
    for verb_root in VERB_ROOTS {
        let path = verb_key_path(verb_root);
        if root.open_subkey(&path).is_ok() {
            root.delete_subkey_all(&path).map_err(reg_error)?;
            removed = true;
        }
    }
    Ok(removed)
}

/// True when both fallback verbs are registered.
#[cfg(windows)]
#[must_use]
pub fn fallback_present() -> bool {
    let root = hkcu();
    VERB_ROOTS
        .iter()
        .all(|verb_root| root.open_subkey(verb_key_path(verb_root)).is_ok())
}

/// GUI path from the registry, when set to a non-empty value.
#[cfg(windows)]
#[must_use]
pub fn read_gui_path() -> Option<PathBuf> {
    hkcu()
        .open_subkey(APP_SUBKEY)
        .ok()?
        .get_value::<String, _>(GUI_VALUE)
        .ok()
        .and_then(|raw| {
            let trimmed = raw.trim().trim_matches('"').trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(PathBuf::from(trimmed))
            }
        })
}

#[cfg(windows)]
fn reg_error(err: std::io::Error) -> WitError {
    WitError::Provider(format!("registry error: {err}"))
}

#[cfg(not(windows))]
pub fn write_fallback(_external_dir: &Path, _title: &str) -> Result<()> {
    Err(WitError::Config(
        "shell menu install is only supported on Windows".to_string(),
    ))
}

#[cfg(not(windows))]
pub fn write_app_paths(_external_dir: &Path) -> Result<()> {
    Err(WitError::Config(
        "shell menu install is only supported on Windows".to_string(),
    ))
}

#[cfg(not(windows))]
pub fn remove_fallback() -> Result<bool> {
    Err(WitError::Config(
        "shell menu uninstall is only supported on Windows".to_string(),
    ))
}

#[cfg(not(windows))]
pub fn retitle_fallback(_title: &str) -> Result<bool> {
    Err(WitError::Config(
        "shell menu install is only supported on Windows".to_string(),
    ))
}

#[cfg(not(windows))]
pub fn remove_app_values() -> Result<bool> {
    Err(WitError::Config(
        "shell menu uninstall is only supported on Windows".to_string(),
    ))
}

#[cfg(not(windows))]
#[must_use]
pub fn app_values_present() -> bool {
    false
}

#[cfg(not(windows))]
#[must_use]
pub fn fallback_present() -> bool {
    false
}

#[cfg(not(windows))]
#[must_use]
pub fn read_gui_path() -> Option<PathBuf> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use wit_core::menu::default_titles;

    fn cache_with_locale(locale: &str) -> MenuCache {
        MenuCache {
            version: 1,
            locale: locale.to_string(),
            enabled: true,
            show_settings_item: true,
            titles: default_titles(),
            providers: Vec::new(),
        }
    }

    #[test]
    fn command_line_quotes_cli_appends_sentinel_and_percent_1() {
        assert_eq!(
            verb_command_line(Path::new(
                r"C:\Program Files\LV24\WhatIsThis\what-is-this.exe"
            )),
            r#""C:\Program Files\LV24\WhatIsThis\what-is-this.exe" open --provider wit-menu "%1""#
        );
    }

    #[test]
    fn sentinel_provider_is_a_valid_menu_request_id() {
        // The sentinel never reaches a request file (the CLI strips it), but
        // it must stay within the contract's provider-id charset so a stray
        // occurrence cannot invalidate a request either.
        assert!(
            MENU_PROVIDER
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
        );
    }

    #[test]
    fn icon_value_quotes_gui_with_index_zero() {
        assert_eq!(
            icon_value(Path::new(r"C:\app\WhatIsThis.exe")),
            r#""C:\app\WhatIsThis.exe",0"#
        );
    }

    #[test]
    fn root_title_follows_cache_locale_with_english_fallback() {
        assert_eq!(select_root_title(None), FALLBACK_TITLE);
        assert_eq!(
            select_root_title(Some(&cache_with_locale("en"))),
            "What is this?"
        );
        assert_eq!(
            select_root_title(Some(&cache_with_locale("ru"))),
            "Что это?"
        );
        assert_eq!(
            select_root_title(Some(&cache_with_locale("zh-CN"))),
            "这是什么？"
        );
        // Unknown locales and legacy variants degrade to English, never empty.
        assert_eq!(
            select_root_title(Some(&cache_with_locale("de"))),
            "What is this?"
        );
        assert_eq!(
            select_root_title(Some(&cache_with_locale("system"))),
            "What is this?"
        );
    }

    #[test]
    fn cache_file_selects_title_by_its_own_locale() {
        use wit_core::AppPaths;
        let home = tempfile::tempdir().expect("temp home");
        let paths = AppPaths::with_roots(home.path().to_path_buf(), home.path().to_path_buf());
        // No cache file: the English literal.
        assert_eq!(fallback_title_for(&paths), FALLBACK_TITLE);
        // A Russian cache: the localized literal.
        let cache = MenuCache {
            version: 1,
            locale: "ru".to_string(),
            enabled: true,
            show_settings_item: true,
            titles: default_titles(),
            providers: Vec::new(),
        };
        std::fs::write(
            paths.menu_cache_file(),
            serde_json::to_string(&cache).expect("cache JSON"),
        )
        .expect("seed cache");
        assert_eq!(fallback_title_for(&paths), "Что это?");
        // Corrupt cache: back to the literal, never an error.
        std::fs::write(paths.menu_cache_file(), "{not json").expect("corrupt cache");
        assert_eq!(fallback_title_for(&paths), FALLBACK_TITLE);
    }

    #[test]
    fn verb_key_paths_cover_files_and_directories() {
        assert_eq!(
            verb_key_path("*"),
            r"Software\Classes\*\shell\LV24WhatIsThis"
        );
        assert_eq!(
            verb_key_path("Directory"),
            r"Software\Classes\Directory\shell\LV24WhatIsThis"
        );
    }
}
