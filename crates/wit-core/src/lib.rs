#![forbid(unsafe_code)]

//! Core library for What Is This?.

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub mod config;
pub mod error;
pub mod paths;

pub use config::{
    ApiKeySource, Config, ContextConfig, LoadedConfig, MenuConfig, ProviderConfig, ProviderKind,
    UiConfig, UpdateConfig,
};
pub use error::{Result, WitError};
pub use paths::AppPaths;
