//! Application paths: config root, cache root and derived file locations.

use std::env;
use std::path::{Path, PathBuf};

use crate::error::{Result, WitError};

/// Name of the environment variable overriding the config root.
pub const WIT_CONFIG_DIR_ENV: &str = "WIT_CONFIG_DIR";

/// Resolved application directories.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    /// Directory holding `config.toml`.
    pub config_dir: PathBuf,
    /// Directory holding caches (`menu-cache.json`, `models-cache.json`, `updates/`).
    pub cache_dir: PathBuf,
}

impl AppPaths {
    /// Discover paths from the environment or platform conventions.
    ///
    /// When `WIT_CONFIG_DIR` is set to a non-empty value it becomes the config
    /// root and the cache lives in `<root>/cache`. Otherwise the platform
    /// config/cache dirs for `by / LV24 / WhatIsThis` are used.
    pub fn discover() -> Result<AppPaths> {
        if let Ok(root) = env::var(WIT_CONFIG_DIR_ENV)
            && !root.trim().is_empty()
        {
            return Ok(Self::from_config_root(PathBuf::from(root)));
        }
        let dirs = directories::ProjectDirs::from("by", "LV24", "WhatIsThis").ok_or_else(|| {
            WitError::Config("cannot determine the platform config directory".to_string())
        })?;
        Ok(AppPaths {
            config_dir: dirs.config_dir().to_path_buf(),
            cache_dir: dirs.cache_dir().to_path_buf(),
        })
    }

    /// Roots for an explicit config root: the cache lives in `<root>/cache`.
    ///
    /// Split out so the `WIT_CONFIG_DIR` mapping is unit-testable without
    /// touching the process environment (`unsafe` is forbidden in this crate).
    fn from_config_root(root: PathBuf) -> AppPaths {
        AppPaths {
            cache_dir: root.join("cache"),
            config_dir: root,
        }
    }

    /// Build paths from explicit roots (used by tests and `--config` flows).
    pub fn with_roots(config_dir: PathBuf, cache_dir: PathBuf) -> AppPaths {
        AppPaths {
            config_dir,
            cache_dir,
        }
    }

    /// Derive paths from a config file location: its parent becomes the config
    /// root and the cache lives in `<parent>/cache`.
    pub fn from_config_file(path: impl AsRef<Path>) -> AppPaths {
        let path = path.as_ref();
        let config_dir = path
            .parent()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        let cache_dir = config_dir.join("cache");
        AppPaths {
            config_dir,
            cache_dir,
        }
    }

    /// Path of the user configuration file (`config.toml`).
    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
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
    fn from_config_file_uses_parent_and_cache_subdir() {
        let paths = AppPaths::from_config_file(Path::new("/cfg/config.toml"));
        assert_eq!(paths.config_dir, PathBuf::from("/cfg"));
        assert_eq!(paths.cache_dir, PathBuf::from("/cfg/cache"));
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
}
