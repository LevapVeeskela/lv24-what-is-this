//! Explicit user actions only: global registry, discovery and manual calls.
use serde::Serialize;
use serde_json::Value;
use tauri::State;
use tokio::sync::Mutex;
use wit_core::{
    AppPaths,
    mcp_host::{Registry, Server, ServerInfo, Tool},
};

#[derive(Default)]
pub struct McpRuntime(Mutex<()>);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpSnapshot {
    registry: Registry,
    servers: Vec<ServerInfo>,
    config_path: String,
}
fn paths() -> Result<AppPaths, String> {
    AppPaths::discover().map_err(|e| e.to_string())
}
fn snapshot(paths: &AppPaths) -> Result<McpSnapshot, String> {
    let registry = Registry::load(paths).map_err(|e| e.to_string())?;
    let servers = wit_core::mcp_host::catalog(&registry);
    Ok(McpSnapshot {
        registry,
        servers,
        config_path: Registry::path(paths).to_string_lossy().into_owned(),
    })
}
#[tauri::command(async)]
pub async fn mcp_get(runtime: State<'_, McpRuntime>) -> Result<McpSnapshot, String> {
    let _guard = runtime.0.lock().await;
    snapshot(&paths()?)
}
#[tauri::command(async)]
pub async fn mcp_save(
    runtime: State<'_, McpRuntime>,
    registry: Registry,
    expected: Registry,
) -> Result<McpSnapshot, String> {
    let _guard = runtime.0.lock().await;
    let paths = paths()?;
    if Registry::load(&paths).map_err(|e| e.to_string())? != expected {
        return Err("MCP configuration changed on disk; reload before saving".into());
    }
    registry.save(&paths).map_err(|e| e.to_string())?;
    snapshot(&paths)
}
#[tauri::command(async)]
pub async fn mcp_probe(runtime: State<'_, McpRuntime>, id: String) -> Result<Vec<Tool>, String> {
    let _guard = runtime
        .0
        .try_lock()
        .map_err(|_| "MCP operation in progress".to_owned())?;
    let registry = Registry::load(&paths()?).map_err(|e| e.to_string())?;
    wit_core::mcp_host::list_tools(&registry, &id)
        .await
        .map_err(|e| e.to_string())
}
#[tauri::command(async)]
pub async fn mcp_call(
    runtime: State<'_, McpRuntime>,
    id: String,
    tool: Tool,
    args: Value,
    expected: Server,
) -> Result<Value, String> {
    let _guard = runtime
        .0
        .try_lock()
        .map_err(|_| "MCP operation in progress".to_owned())?;
    let registry = Registry::load(&paths()?).map_err(|e| e.to_string())?;
    if registry.enabled(&id).map_err(|e| e.to_string())? != &expected {
        return Err("MCP server configuration changed; reload and approve again".into());
    }
    wit_core::mcp_host::call_selected_tool(&registry, &id, &tool, args)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command(async)]
pub async fn mcp_install(
    runtime: State<'_, McpRuntime>,
    id: String,
    expected: Registry,
) -> Result<McpSnapshot, String> {
    let _guard = runtime
        .0
        .try_lock()
        .map_err(|_| "MCP operation in progress".to_owned())?;
    let paths = paths()?;
    let registry = Registry::load(&paths).map_err(|e| e.to_string())?;
    if registry != expected {
        return Err("MCP configuration changed; reload first".into());
    }
    let server = registry.servers.get(&id).ok_or("Unknown MCP preset")?;
    if server.enabled || server.http.is_some() || !server.command.is_empty() {
        return Err("Disable the standard preset before installing".into());
    }
    wit_core::managed_mcp::install(&paths, &id)
        .await
        .map_err(|e| e.to_string())?;
    snapshot(&paths)
}

#[tauri::command(async)]
pub async fn mcp_restore_defaults(
    runtime: State<'_, McpRuntime>,
    expected: Registry,
) -> Result<McpSnapshot, String> {
    let _guard = runtime
        .0
        .try_lock()
        .map_err(|_| "MCP operation in progress".to_owned())?;
    let paths = paths()?;
    let mut registry = Registry::load(&paths).map_err(|e| e.to_string())?;
    if registry != expected {
        return Err("MCP configuration changed; reload first".into());
    }
    registry.restore_defaults().map_err(|e| e.to_string())?;
    registry.save(&paths).map_err(|e| e.to_string())?;
    snapshot(&paths)
}
