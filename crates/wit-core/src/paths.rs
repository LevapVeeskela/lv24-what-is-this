//! Application paths: config file, config dir, cache dir and derivatives.
//!
//! Platform layout follows spec §8:
//!
//! - Windows: config `%APPDATA%\LV24\WhatIsThis`,
//!   cache `%LOCALAPPDATA%\LV24\WhatIsThis`.
//! - macOS: config `~/Library/Application Support/by.lv24.what-is-this`,
//!   cache `~/Library/Caches/by.lv24.what-is-this`.
//! - Linux/other Unix: config `~/.config/what-is-this`,
//!   cache `$XDG_CACHE_HOME/what-is-this`.

use std::env;
use std::path::{Path, PathBuf};

use crate::error::{Result, WitError};

/// Name of the environment variable overriding the config root.
pub const WIT_CONFIG_DIR_ENV: &str = "WIT_CONFIG_DIR";

/// Resolved application paths.
///
/// The config file path is stored exactly as given: `from_config_file` with a
/// non-standard file name must round-trip through `config_file()`, so the file
/// name is never reconstructed from the directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    /// Directory holding the user configuration file.
    pub config_dir: PathBuf,
    /// Directory holding caches (`menu-cache.json`, `models-cache.json`, `updates/`).
    pub cache_dir: PathBuf,
    /// Exact user configuration file path.
    config_path: PathBuf,
}

/// Platform config/cache roots composed from [`directories::BaseDirs`].
fn platform_roots(base: &directories::BaseDirs) -> (PathBuf, PathBuf) {
    #[cfg(target_os = "windows")]
    {
        (
            base.config_dir().join("LV24").join("WhatIsThis"),
            base.cache_dir().join("LV24").join("WhatIsThis"),
        )
    }
    #[cfg(target_os = "macos")]
    {
        (
            base.config_dir().join("by.lv24.what-is-this"),
            base.cache_dir().join("by.lv24.what-is-this"),
        )
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        (
            base.config_dir().join("what-is-this"),
            base.cache_dir().join("what-is-this"),
        )
    }
}

impl AppPaths {
    /// Discover paths from the environment or platform conventions.
    ///
    /// When `WIT_CONFIG_DIR` is set to a non-empty value it becomes the config
    /// root, the config file is `<root>/config.toml` and the cache lives in
    /// `<root>/cache`. Otherwise the spec §8 platform layout is used.
    pub fn discover() -> Result<AppPaths> {
        if let Ok(root) = env::var(WIT_CONFIG_DIR_ENV)
            && !root.trim().is_empty()
        {
            return Ok(Self::from_config_root(PathBuf::from(root)));
        }
        let base = directories::BaseDirs::new().ok_or_else(|| {
            WitError::Config("cannot determine the platform directories".to_string())
        })?;
        let (config_dir, cache_dir) = platform_roots(&base);
        Ok(AppPaths {
            config_path: config_dir.join("config.toml"),
            config_dir,
            cache_dir,
        })
    }

    /// Roots for an explicit config root: the config file is
    /// `<root>/config.toml` and the cache lives in `<root>/cache`.
    ///
    /// Split out so the `WIT_CONFIG_DIR` mapping is unit-testable without
    /// touching the process environment (`unsafe` is forbidden in this crate).
    fn from_config_root(root: PathBuf) -> AppPaths {
        AppPaths {
            config_path: root.join("config.toml"),
            cache_dir: root.join("cache"),
            config_dir: root,
        }
    }

    /// Build paths from explicit roots (used by tests and `--config` flows).
    /// The config file is `<config_dir>/config.toml`.
    pub fn with_roots(config_dir: PathBuf, cache_dir: PathBuf) -> AppPaths {
        AppPaths {
            config_path: config_dir.join("config.toml"),
            config_dir,
            cache_dir,
        }
    }

    /// Derive paths from a config file location: the exact supplied path is
    /// preserved, its parent becomes the config root and the cache lives in
    /// `<parent>/cache`.
    pub fn from_config_file(path: impl AsRef<Path>) -> AppPaths {
        let config_path = path.as_ref().to_path_buf();
        let config_dir = config_path
            .parent()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        let cache_dir = config_dir.join("cache");
        AppPaths {
            config_dir,
            cache_dir,
            config_path,
        }
    }

    /// Path of the user configuration file.
    pub fn config_file(&self) -> PathBuf {
        self.config_path.clone()
    }

    /// Path of the secret-free shell-menu cache.
    pub fn menu_cache_file(&self) -> PathBuf {
        self.cache_dir.join("menu-cache.json")
    }

    /// Path of the cached provider model lists.
    pub fn models_cache_file(&self) -> PathBuf {
        self.cache_dir.join("models-cache.json")
    }

    /// Directory used for staged updates.
    pub fn update_dir(&self) -> PathBuf {
        self.cache_dir.join("updates")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn with_roots_builds_expected_paths() {
        let paths = AppPaths::with_roots(PathBuf::from("/cfg"), PathBuf::from("/cache"));
        assert_eq!(paths.config_file(), PathBuf::from("/cfg/config.toml"));
        assert_eq!(
            paths.menu_cache_file(),
            PathBuf::from("/cache/menu-cache.json")
        );
        assert_eq!(
            paths.models_cache_file(),
            PathBuf::from("/cache/models-cache.json")
        );
        assert_eq!(paths.update_dir(), PathBuf::from("/cache/updates"));
    }

    #[test]
    fn from_config_file_preserves_nonstandard_name() {
        let paths = AppPaths::from_config_file(Path::new("/cfg/my.toml"));
        assert_eq!(paths.config_dir, PathBuf::from("/cfg"));
        assert_eq!(paths.cache_dir, PathBuf::from("/cfg/cache"));
        assert_eq!(paths.config_file(), PathBuf::from("/cfg/my.toml"));
    }

    #[test]
    fn from_config_file_uses_parent_and_cache_subdir() {
        let paths = AppPaths::from_config_file(Path::new("/cfg/config.toml"));
        assert_eq!(paths.config_dir, PathBuf::from("/cfg"));
        assert_eq!(paths.cache_dir, PathBuf::from("/cfg/cache"));
        assert_eq!(paths.config_file(), PathBuf::from("/cfg/config.toml"));
    }

    #[test]
    fn config_root_puts_cache_underneath() {
        // Models the WIT_CONFIG_DIR branch of discover() without touching
        // the process environment.
        let paths = AppPaths::from_config_root(PathBuf::from("/cfg"));
        assert_eq!(paths.config_dir, PathBuf::from("/cfg"));
        assert_eq!(paths.cache_dir, PathBuf::from("/cfg/cache"));
        assert_eq!(paths.config_file(), PathBuf::from("/cfg/config.toml"));
    }

    #[test]
    fn discover_returns_usable_paths() {
        let paths = AppPaths::discover().unwrap();
        assert_eq!(paths.config_file().file_name().unwrap(), "config.toml");
        assert_eq!(
            paths.menu_cache_file().file_name().unwrap(),
            "menu-cache.json"
        );
        assert_eq!(
            paths.models_cache_file().file_name().unwrap(),
            "models-cache.json"
        );
        assert_eq!(paths.update_dir().file_name().unwrap(), "updates");
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn platform_layout_matches_spec() {
        let base = directories::BaseDirs::new().unwrap();
        let (config_dir, cache_dir) = platform_roots(&base);
        assert_eq!(
            config_dir,
            base.config_dir().join("LV24").join("WhatIsThis")
        );
        assert_eq!(cache_dir, base.cache_dir().join("LV24").join("WhatIsThis"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn platform_layout_matches_spec() {
        let base = directories::BaseDirs::new().unwrap();
        let (config_dir, cache_dir) = platform_roots(&base);
        assert_eq!(config_dir, base.config_dir().join("by.lv24.what-is-this"));
        assert_eq!(cache_dir, base.cache_dir().join("by.lv24.what-is-this"));
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    #[test]
    fn platform_layout_matches_spec() {
        let base = directories::BaseDirs::new().unwrap();
        let (config_dir, cache_dir) = platform_roots(&base);
        assert_eq!(config_dir, base.config_dir().join("what-is-this"));
        assert_eq!(cache_dir, base.cache_dir().join("what-is-this"));
    }
}
