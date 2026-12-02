//! Layered configuration: model, loading and validation.

mod load;
mod model;
mod validate;

pub use load::{ContextOverride, LoadedConfig, MAX_CONFIG_BYTES, ProjectConfig, ProviderOverride};
pub use model::{
    ApiKeySource, Config, ContextConfig, MenuConfig, ProviderConfig, ProviderKind, UiConfig,
    UpdateConfig,
};
