#![forbid(unsafe_code)]

//! HKCU registry fallback verb (no identity, no admin, per-user).
//!
//! Writes three verbs (files `*`, `Directory` and `Directory\Background`)
//! that land in the classic "Show more options" menu on Windows 11, plus the
//! `GuiPath`/`MenuDllPath` values the GUI discovery reads. The display text
//! (`MUIVerb`) is the localized literal from the secret-free menu cache, so
//! no resource-DLL indirection is needed; a missing or corrupt cache falls
//! back to English.
//!
//! The verb command targets the GUI-subsystem `wit-menu-open.exe` launcher
//! when it is present in the external location (no console flash); older
//! layouts without the launcher keep the console `what-is-this.exe
//! open --provider wit-menu` target, which the CLI still understands.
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

/// File name of the windowed (GUI-subsystem) fallback launcher.
pub const LAUNCHER_FILE: &str = "wit-menu-open.exe";

/// Provider id embedded in the fallback verb command to mark a shell-menu
/// invocation (`open --provider wit-menu "%1"`). The CLI and the windowed
/// launcher intercept it to coalesce the per-file Explorer burst into one
/// GUI launch and never forward the sentinel to the GUI. Any [a-z0-9_-] id
/// could in principle also be a user-configured provider; this namespaced
/// spelling makes that a deliberate, documented act rather than an accident.
///
/// Single source: defined by `wit-menu::menu_launch` and re-exported here so
/// the registry writer (this crate), the CLI and the launcher cannot drift.
pub use wit_menu::menu_launch::MENU_PROVIDER;

/// Fallback verb roots: files (`*`), directories (`Directory`) and a
/// folder's empty background (`Directory\Background`).
#[cfg(any(windows, test))]
const VERB_ROOTS: [&str; 3] = ["*", "Directory", r"Directory\Background"];

/// The two roots that make the fallback usable; `Directory\Background` is
/// additive, so an older install without it still reports `fallback: yes`.
#[cfg(windows)]
const CORE_VERB_ROOTS: [&str; 2] = ["*", "Directory"];

/// The additive empty-space root.
const BACKGROUND_VERB_ROOT: &str = r"Directory\Background";

/// `HKCU\Software\Classes\<root>\shell\<VERB_KEY>` for a verb root.
#[cfg(any(windows, test))]
fn verb_key_path(root: &str) -> String {
    verb_key_path_under(r"Software\Classes", root)
}

/// [`verb_key_path`] under an explicit base key (tests use a temp base).
#[cfg(any(windows, test))]
fn verb_key_path_under(base: &str, root: &str) -> String {
    format!(r"{base}\{root}\shell\{VERB_KEY}")
}

/// Build the fallback `command` default value for a verb root.
///
/// The target path is always quoted (install locations contain spaces).
/// Files and directories use `%1` (the selected item); the
/// `Directory\Background` root uses `%V`, Explorer's placeholder for the
/// folder whose empty space was clicked. With `MultiSelectModel=Player` the
/// verb runs once per selected item; the `--provider wit-menu` sentinel lets
/// the CLI/launcher recognize a menu invocation and coalesce the per-file
/// burst into one GUI launch (see `wit_menu::menu_launch`).
#[must_use]
pub fn verb_command_line_for(root: &str, target: &Path) -> String {
    let placeholder = if root == BACKGROUND_VERB_ROOT {
        "%V"
    } else {
        "%1"
    };
    format!(
        "\"{}\" open --provider {MENU_PROVIDER} \"{placeholder}\"",
        target.display()
    )
}

/// [`verb_command_line_for`] for the file root (`*`), the historical shape.
#[must_use]
pub fn verb_command_line(target: &Path) -> String {
    verb_command_line_for("*", target)
}

/// Health of the fallback verb registration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FallbackState {
    /// Every core verb is present and its quoted command target exists.
    Installed,
    /// A verb key or its label/command value is missing (never installed or
    /// partially written).
    Missing,
    /// The keys exist but the command is unusable: the target cannot be
    /// parsed or the executable no longer exists. Carries a human reason.
    DeadCommand(String),
}

/// Extract the quoted executable path from a fallback `command` value
/// (`"C:\path\wit-menu-open.exe" open --provider wit-menu "%1"`).
#[must_use]
pub fn command_target(command: &str) -> Option<PathBuf> {
    let rest = command.trim().strip_prefix('"')?;
    let end = rest.find('"')?;
    let target = rest[..end].trim();
    if target.is_empty() {
        None
    } else {
        Some(PathBuf::from(target))
    }
}

/// Target executable for the fallback verb: the windowed
/// [`LAUNCHER_FILE`] when the external location has it (no console flash),
/// otherwise the console CLI (legacy layout, still functional).
#[must_use]
pub fn fallback_target(external_dir: &Path) -> PathBuf {
    let launcher = external_dir.join(LAUNCHER_FILE);
    if launcher.is_file() {
        launcher
    } else {
        external_dir.join(CLI_FILE)
    }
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

/// Write the fallback verbs for `*`, `Directory` and
/// `Directory\Background` plus the app paths.
///
/// `title` is the localized literal for `MUIVerb` (see [`fallback_title`]).
#[cfg(windows)]
pub fn write_fallback(external_dir: &Path, title: &str) -> Result<()> {
    write_verbs_in(r"Software\Classes", external_dir, title)?;
    write_app_paths(external_dir)
}

/// Write the three verbs under an explicit classes base (a temp key in
/// tests); app paths are written by [`write_fallback`] separately.
#[cfg(windows)]
fn write_verbs_in(base: &str, external_dir: &Path, title: &str) -> Result<()> {
    let (gui, _, _) = external_files(external_dir);
    let target = fallback_target(external_dir);
    let icon = icon_value(&gui);
    let root = hkcu();
    for verb_root in VERB_ROOTS {
        let verb_path = verb_key_path_under(base, verb_root);
        let (verb, _) = root.create_subkey(&verb_path).map_err(reg_error)?;
        verb.set_value("MUIVerb", &title).map_err(reg_error)?;
        verb.set_value("Icon", &icon).map_err(reg_error)?;
        verb.set_value("MultiSelectModel", &"Player")
            .map_err(reg_error)?;
        let (cmd, _) = root
            .create_subkey(format!(r"{verb_path}\command"))
            .map_err(reg_error)?;
        cmd.set_value("", &verb_command_line_for(verb_root, &target))
            .map_err(reg_error)?;
    }
    Ok(())
}

/// Rewrite only the `MUIVerb` label on the fallback verbs.
///
/// Used after a locale change without reinstalling anything else. The core
/// roots (`*`, `Directory`) are required; the optional
/// `Directory\Background` verb (introduced in 2C) is updated when present
/// but does not make an older install fail. Returns `false` (no write) when
/// a core verb is missing — the caller turns that into "run `menu install`
/// first".
#[cfg(windows)]
pub fn retitle_fallback(title: &str) -> Result<bool> {
    retitle_fallback_in(r"Software\Classes", title)
}

/// [`retitle_fallback`] under an explicit classes base (a temp key in tests).
#[cfg(windows)]
fn retitle_fallback_in(base: &str, title: &str) -> Result<bool> {
    let root = hkcu();
    for verb_root in CORE_VERB_ROOTS {
        if root
            .open_subkey(verb_key_path_under(base, verb_root))
            .is_err()
        {
            return Ok(false);
        }
    }
    for verb_root in CORE_VERB_ROOTS {
        let verb = root
            .open_subkey_with_flags(
                verb_key_path_under(base, verb_root),
                winreg::enums::KEY_SET_VALUE,
            )
            .map_err(reg_error)?;
        verb.set_value("MUIVerb", &title).map_err(reg_error)?;
    }
    // Optional additive roots: update when present, never require them.
    let optional = verb_key_path_under(base, BACKGROUND_VERB_ROOT);
    match root.open_subkey_with_flags(&optional, winreg::enums::KEY_SET_VALUE) {
        Ok(verb) => verb.set_value("MUIVerb", &title).map_err(reg_error)?,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(reg_error(err)),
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

/// Remove all fallback verbs (`*`, `Directory`, `Directory\Background`).
/// Returns whether anything was present.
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

/// True when every core fallback verb is fully registered and its quoted
/// command target exists. A partial write or a dead target must not be
/// reported as installed.
#[cfg(windows)]
#[must_use]
pub fn fallback_present() -> bool {
    matches!(fallback_state(), FallbackState::Installed)
}

/// True when the additive `Directory\Background` verb is complete and its
/// quoted command target exists.
#[cfg(windows)]
#[must_use]
pub fn fallback_background_present() -> bool {
    matches!(fallback_background_state(), FallbackState::Installed)
}

/// Health of the core fallback verbs (`*`, `Directory`).
#[cfg(windows)]
#[must_use]
pub fn fallback_state() -> FallbackState {
    fallback_state_in(r"Software\Classes", &CORE_VERB_ROOTS)
}

/// Health of the additive `Directory\Background` verb.
#[cfg(windows)]
#[must_use]
pub fn fallback_background_state() -> FallbackState {
    fallback_state_in(r"Software\Classes", &[BACKGROUND_VERB_ROOT])
}

/// [`fallback_state`] under an explicit classes base (a temp key in tests).
#[cfg(windows)]
fn fallback_state_in(base: &str, roots: &[&str]) -> FallbackState {
    let root = hkcu();
    for verb_root in roots {
        let verb_path = verb_key_path_under(base, verb_root);
        let label = root
            .open_subkey(&verb_path)
            .ok()
            .and_then(|verb| verb.get_value::<String, _>("MUIVerb").ok())
            .filter(|label| !label.trim().is_empty());
        if label.is_none() {
            return FallbackState::Missing;
        }
        let command = root
            .open_subkey(format!(r"{verb_path}\command"))
            .ok()
            .and_then(|command| command.get_value::<String, _>("").ok())
            .filter(|command| !command.trim().is_empty());
        let Some(command) = command else {
            return FallbackState::Missing;
        };
        match command_target(&command) {
            Some(target) if target.is_file() => {}
            Some(target) => {
                return FallbackState::DeadCommand(format!(
                    "{verb_root}: command target {} does not exist",
                    target.display()
                ));
            }
            None => {
                return FallbackState::DeadCommand(format!(
                    "{verb_root}: command has no quoted executable target"
                ));
            }
        }
    }
    FallbackState::Installed
}

/// Trim a registry path value: surrounding whitespace/quotes are dropped,
/// empty values are absent. `winreg` reads the value as UTF-16 `String`, so
/// non-ASCII install paths (e.g. `C:\Программы\…`) survive without a
/// codepage round-trip.
#[must_use]
#[cfg(any(windows, test))]
fn parse_registry_path(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim().trim_matches('"').trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(PathBuf::from(trimmed))
    }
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
        .and_then(|raw| parse_registry_path(&raw))
}

/// Menu-DLL path from the registry, when set to a non-empty value.
#[cfg(windows)]
#[must_use]
pub fn read_menu_dll_path() -> Option<PathBuf> {
    hkcu()
        .open_subkey(APP_SUBKEY)
        .ok()?
        .get_value::<String, _>(DLL_VALUE)
        .ok()
        .and_then(|raw| parse_registry_path(&raw))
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
pub fn fallback_background_present() -> bool {
    false
}

#[cfg(not(windows))]
#[must_use]
pub fn fallback_state() -> FallbackState {
    FallbackState::Missing
}

#[cfg(not(windows))]
#[must_use]
pub fn fallback_background_state() -> FallbackState {
    FallbackState::Missing
}

#[cfg(not(windows))]
#[must_use]
pub fn read_gui_path() -> Option<PathBuf> {
    None
}

#[cfg(not(windows))]
#[must_use]
pub fn read_menu_dll_path() -> Option<PathBuf> {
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
    fn verb_key_paths_cover_files_directories_and_background() {
        assert_eq!(
            verb_key_path("*"),
            r"Software\Classes\*\shell\LV24WhatIsThis"
        );
        assert_eq!(
            verb_key_path("Directory"),
            r"Software\Classes\Directory\shell\LV24WhatIsThis"
        );
        assert_eq!(
            verb_key_path(r"Directory\Background"),
            r"Software\Classes\Directory\Background\shell\LV24WhatIsThis"
        );
        assert_eq!(VERB_ROOTS.len(), 3, "* / Directory / Directory\\Background");
    }

    #[test]
    fn fallback_target_prefers_the_windowed_launcher_when_present() {
        let dir = tempfile::tempdir().expect("temp external dir");
        let cli = dir.path().join(CLI_FILE);
        std::fs::write(&cli, b"cli").expect("seed cli");
        assert_eq!(
            fallback_target(dir.path()),
            cli,
            "legacy layout uses the CLI"
        );
        let launcher = dir.path().join(LAUNCHER_FILE);
        std::fs::write(&launcher, b"launcher").expect("seed launcher");
        assert_eq!(
            fallback_target(dir.path()),
            launcher,
            "shipped layout uses the GUI-subsystem launcher"
        );
        assert_eq!(
            verb_command_line(&fallback_target(dir.path())),
            format!("\"{}\" open --provider wit-menu \"%1\"", launcher.display())
        );
    }

    #[test]
    fn command_target_parses_the_quoted_executable() {
        assert_eq!(
            command_target(
                r#""C:\Program Files\LV24\WhatIsThis\wit-menu-open.exe" open --provider wit-menu "%1""#
            ),
            Some(PathBuf::from(
                r"C:\Program Files\LV24\WhatIsThis\wit-menu-open.exe"
            ))
        );
        assert_eq!(command_target("not quoted.exe open"), None);
        assert_eq!(command_target(r#""""#), None);
    }

    #[test]
    fn directory_background_uses_percent_v() {
        let target = Path::new(r"C:\app\wit-menu-open.exe");
        assert_eq!(
            verb_command_line_for(BACKGROUND_VERB_ROOT, target),
            r#""C:\app\wit-menu-open.exe" open --provider wit-menu "%V""#
        );
        assert!(
            !verb_command_line_for(BACKGROUND_VERB_ROOT, target).contains("%1"),
            "the background root must not receive the selected item placeholder"
        );
        assert_eq!(
            verb_command_line_for("Directory", target),
            r#""C:\app\wit-menu-open.exe" open --provider wit-menu "%1""#
        );
    }

    /// Temp registry fixture: a unique HKCU key outside `Software\Classes`,
    /// exercised and deleted, so a partial/dead write cannot be reported
    /// healthy.
    #[cfg(windows)]
    fn temp_classes_base() -> String {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        format!(
            r"Software\LV24\WhatIsThis-test-{}-{nanos}",
            std::process::id()
        )
    }

    #[cfg(windows)]
    fn seed_verb(hkcu: &winreg::RegKey, base: &str, root: &str, target: &Path, title: &str) {
        let verb = verb_key_path_under(base, root);
        let (key, _) = hkcu.create_subkey(&verb).expect("create temp verb key");
        key.set_value("MUIVerb", &title).expect("label");
        let (command, _) = hkcu
            .create_subkey(format!(r"{verb}\command"))
            .expect("create temp command key");
        command
            .set_value("", &verb_command_line_for(root, target))
            .expect("command value");
    }

    #[cfg(windows)]
    #[test]
    fn fallback_state_requires_label_command_and_a_live_target() {
        use winreg::enums::HKEY_CURRENT_USER;

        let hkcu = winreg::RegKey::predef(HKEY_CURRENT_USER);
        let base = temp_classes_base();
        let dir = tempfile::tempdir().expect("temp target dir");
        let target = dir.path().join(LAUNCHER_FILE);
        std::fs::write(&target, b"launcher").expect("seed target");
        let verb = verb_key_path_under(&base, "*");
        let (key, _) = hkcu.create_subkey(&verb).expect("create temp verb key");
        key.set_value("MUIVerb", &"What is this?").expect("label");
        assert_eq!(
            fallback_state_in(&base, &["*"]),
            FallbackState::Missing,
            "a verb without its command is not installed"
        );
        hkcu.delete_subkey_all(&base).expect("cleanup partial key");

        let base = temp_classes_base();
        seed_verb(&hkcu, &base, "*", &target, "What is this?");
        assert_eq!(
            fallback_state_in(&base, &["*"]),
            FallbackState::Installed,
            "label + command + existing target counts as installed"
        );
        hkcu.delete_subkey_all(&base).expect("cleanup temp key");

        // Dead target: the keys exist but the executable is gone.
        let base = temp_classes_base();
        let missing = dir.path().join("gone").join(LAUNCHER_FILE);
        seed_verb(&hkcu, &base, "*", &missing, "What is this?");
        let state = fallback_state_in(&base, &["*"]);
        assert!(
            matches!(&state, FallbackState::DeadCommand(detail) if detail.contains("does not exist")),
            "{state:?}"
        );
        hkcu.delete_subkey_all(&base).expect("cleanup temp key");
    }

    #[cfg(windows)]
    #[test]
    fn retitle_updates_core_roots_without_requiring_background() {
        use winreg::enums::HKEY_CURRENT_USER;

        let hkcu = winreg::RegKey::predef(HKEY_CURRENT_USER);
        let base = temp_classes_base();
        let dir = tempfile::tempdir().expect("temp target dir");
        let target = dir.path().join(CLI_FILE);
        std::fs::write(&target, b"cli").expect("seed target");
        // Pre-2C install: only the core roots exist.
        seed_verb(&hkcu, &base, "*", &target, "Old");
        seed_verb(&hkcu, &base, "Directory", &target, "Old");
        assert!(
            retitle_fallback_in(&base, "Новое").expect("retitle succeeds"),
            "core roots are enough"
        );
        for root in CORE_VERB_ROOTS {
            let key = hkcu
                .open_subkey(verb_key_path_under(&base, root))
                .expect("core key exists");
            assert_eq!(
                key.get_value::<String, _>("MUIVerb").expect("label"),
                "Новое"
            );
        }
        assert!(
            hkcu.open_subkey(verb_key_path_under(&base, BACKGROUND_VERB_ROOT))
                .is_err(),
            "the test fixture has no Directory\\Background key"
        );
        hkcu.delete_subkey_all(&base).expect("cleanup temp key");
    }

    /// Windows smoke of the actual writer: all three roots are written under
    /// a temp class base, with `%V` only for `Directory\Background`.
    #[cfg(windows)]
    #[test]
    fn writer_uses_percent_v_only_for_background_in_a_temp_fixture() {
        use winreg::enums::HKEY_CURRENT_USER;

        let hkcu = winreg::RegKey::predef(HKEY_CURRENT_USER);
        let base = temp_classes_base();
        let dir = tempfile::tempdir().expect("temp external dir");
        std::fs::write(dir.path().join(LAUNCHER_FILE), b"launcher").expect("seed launcher");
        write_verbs_in(&base, dir.path(), "What is this?").expect("write temp verbs");
        for root in VERB_ROOTS {
            let command = hkcu
                .open_subkey(format!(r"{}\command", verb_key_path_under(&base, root)))
                .expect("command key")
                .get_value::<String, _>("")
                .expect("command value");
            if root == BACKGROUND_VERB_ROOT {
                assert!(command.contains("\"%V\""), "{command}");
                assert!(!command.contains("\"%1\""), "{command}");
            } else {
                assert!(command.contains("\"%1\""), "{command}");
                assert!(!command.contains("\"%V\""), "{command}");
            }
        }
        assert_eq!(
            fallback_state_in(&base, &CORE_VERB_ROOTS),
            FallbackState::Installed
        );
        assert_eq!(
            fallback_state_in(&base, &[BACKGROUND_VERB_ROOT]),
            FallbackState::Installed
        );
        hkcu.delete_subkey_all(&base).expect("cleanup temp key");
    }

    #[test]
    fn registry_path_values_trim_quotes_and_preserve_unicode() {
        assert_eq!(
            parse_registry_path(r#"  "C:\Программы\WhatIsThis.exe"  "#),
            Some(PathBuf::from(r"C:\Программы\WhatIsThis.exe")),
            "UTF-16 registry values keep non-ASCII paths intact"
        );
        assert_eq!(parse_registry_path(""), None);
        assert_eq!(parse_registry_path("   "), None);
        assert_eq!(parse_registry_path("\"\""), None);
    }
}
