#![forbid(unsafe_code)]

//! The `mcp` command: serve the MCP server over stdio.
//!
//! Stdout carries only JSON-RPC; diagnostics go to stderr. The config is
//! validated before serving (fail fast); no update check or other stdout
//! output may run in this mode.

use wit_mcp::AppContext;

use super::common;
use crate::cli::Cli;

/// Run `mcp`: load the layered config and serve the MCP server.
pub async fn run(cli: &Cli, modern: bool) -> wit_core::Result<()> {
    let (paths, loaded) = common::load_config(cli)?;
    loaded.config.validate()?;
    let app = AppContext {
        paths,
        config: loaded.config,
    };
    let result = if modern {
        wit_mcp::run_modern(app).await
    } else {
        wit_mcp::run(app).await
    };
    result.map_err(|err| wit_core::WitError::Provider(format!("mcp server error: {err}")))?;
    Ok(())
}
