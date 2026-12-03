//! MCP server over stdio: `wit_ask`, `wit_list_providers`, `wit_list_models`
//! and `wit_context_preview`.
//!
//! [`run`] validates the config, then serves the tools with rmcp
//! (`#[tool_router(server_handler)]`, `ServiceExt::serve(stdio())`,
//! `waiting()`). Stdout carries only JSON-RPC; diagnostics go to stderr via
//! `tracing` (no subscriber is installed here, so events are dropped unless
//! the embedding binary installs one on stderr).

#![forbid(unsafe_code)]

use std::sync::Arc;

use rmcp::{
    ServiceExt, handler::server::wrapper::Parameters, tool, tool_router, transport::io::stdio,
};
use wit_core::{AppPaths, Config};

use crate::tools::{self, AskParams, ListModelsParams, ListProvidersParams, PreviewParams};

/// Shared state for the MCP tools: resolved paths and merged config.
#[derive(Debug, Clone)]
pub struct AppContext {
    /// Resolved application paths (config file, cache dir).
    pub paths: AppPaths,
    /// Merged (user file + project overlay) configuration.
    pub config: Config,
}

/// The MCP server: four read-only tools over [`AppContext`].
#[derive(Debug, Clone)]
struct WitMcp {
    app: Arc<AppContext>,
}

#[tool_router(server_handler)]
impl WitMcp {
    /// Ask a question about the selected files or directories.
    #[tool(
        name = "wit_ask",
        description = "Ask a question about the selected files or directories."
    )]
    async fn ask(&self, Parameters(params): Parameters<AskParams>) -> Result<String, String> {
        tools::ask_tool(&self.app, params).await
    }

    /// List configured providers with their key state (never key values).
    #[tool(
        name = "wit_list_providers",
        description = "List configured providers and their key state."
    )]
    async fn list_providers(
        &self,
        Parameters(_params): Parameters<ListProvidersParams>,
    ) -> Result<String, String> {
        let app = Arc::clone(&self.app);
        tokio::task::spawn_blocking(move || tools::list_providers_tool(&app))
            .await
            .map_err(|err| format!("provider listing task failed: {err}"))?
    }

    /// List model ids for one provider (cache first, live fetch on miss).
    #[tool(
        name = "wit_list_models",
        description = "List cached model ids for a provider, refetching from the network on miss or with refresh."
    )]
    async fn list_models(
        &self,
        Parameters(params): Parameters<ListModelsParams>,
    ) -> Result<String, String> {
        tools::list_models_tool(&self.app, params).await
    }

    /// Preview the context for the selected paths (never file contents).
    #[tool(
        name = "wit_context_preview",
        description = "Preview the context for the selected paths: per-file include/skip reasons, without file contents."
    )]
    async fn context_preview(
        &self,
        Parameters(params): Parameters<PreviewParams>,
    ) -> Result<String, String> {
        let app = Arc::clone(&self.app);
        tokio::task::spawn_blocking(move || tools::context_preview_tool(&app, params))
            .await
            .map_err(|err| format!("context preview task failed: {err}"))?
    }
}

/// Serve the MCP server over stdio until the client disconnects.
///
/// Validates the config first (fail fast, before any JSON-RPC is written).
/// Stdout carries only JSON-RPC; nothing else may be printed in this mode.
pub async fn run(app: AppContext) -> anyhow::Result<()> {
    app.config
        .validate()
        .map_err(|err| anyhow::anyhow!("invalid config: {err}"))?;
    let server = WitMcp { app: Arc::new(app) };
    let service = server
        .serve(stdio())
        .await
        .map_err(|err| anyhow::anyhow!("mcp serve failed: {err}"))?;
    service
        .waiting()
        .await
        .map_err(|err| anyhow::anyhow!("mcp service failed: {err}"))?;
    Ok(())
}
