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
pub struct McpRuntime {
    pub(crate) operation: Mutex<()>,
    pending_state:
        std::sync::Arc<std::sync::Mutex<Option<Box<wit_core::mcp_host::PendingStateCall>>>>,
    pending_task: std::sync::Arc<std::sync::Mutex<Option<Box<wit_core::mcp_host::TaskCall>>>>,
    manager: std::sync::OnceLock<wit_core::mcp_oauth_tokens::TokenManager>,
    cancel: std::sync::Mutex<Option<(String, tokio::sync::oneshot::Sender<()>)>>,
}
impl McpRuntime {
    fn clear_pending_state(&self) -> Result<(), String> {
        self.pending_task
            .lock()
            .map_err(|_| "MCP task tracking unavailable")?
            .take();
        self.pending_state
            .lock()
            .map_err(|_| "MCP continuation unavailable")?
            .take();
        Ok(())
    }
    pub(crate) fn manager_for(
        &self,
        registry: &Registry,
        id: &str,
    ) -> Result<Option<&wit_core::mcp_oauth_tokens::TokenManager>, String> {
        let oauth = registry
            .servers
            .get(id)
            .and_then(|s| s.http.as_ref())
            .and_then(|h| h.oauth.as_ref());
        if oauth.is_none() {
            return Ok(None);
        }
        if crate::state::keyring_disabled() {
            return Err("OAuth keychain access disabled".into());
        }
        if self.manager.get().is_none() {
            let manager =
                wit_core::mcp_oauth_tokens::TokenManager::keyring().map_err(|e| e.to_string())?;
            let _ = self.manager.set(manager);
        }
        Ok(self.manager.get())
    }
}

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
    let _guard = runtime.operation.lock().await;
    runtime.clear_pending_state()?;
    snapshot(&paths()?)
}
#[tauri::command(async)]
pub async fn mcp_save(
    runtime: State<'_, McpRuntime>,
    registry: Registry,
    expected: Registry,
) -> Result<McpSnapshot, String> {
    let _guard = runtime.operation.lock().await;
    runtime.clear_pending_state()?;
    let paths = paths()?;
    if Registry::load(&paths).map_err(|e| e.to_string())? != expected {
        return Err("MCP configuration changed on disk; reload before saving".into());
    }
    registry.validate().map_err(|e| e.to_string())?;
    // A changed or deleted OAuth configuration invalidates its old local
    // credentials before saving; an unsuccessful save may require login again.
    for (id, old) in &expected.servers {
        if old.http.as_ref().is_some_and(|h| h.oauth.is_some())
            && registry.servers.get(id).and_then(|s| s.http.as_ref()) != old.http.as_ref()
        {
            let manager = runtime
                .manager_for(&expected, id)?
                .ok_or("OAuth manager unavailable")?;
            wit_core::mcp_oauth_coordinator::logout(&expected, id, manager)
                .await
                .map_err(|e| e.to_string())?;
        }
    }
    registry.save(&paths).map_err(|e| e.to_string())?;
    snapshot(&paths)
}
#[tauri::command(async)]
pub async fn mcp_probe(
    runtime: State<'_, McpRuntime>,
    id: String,
    expected: Option<Server>,
) -> Result<Vec<Tool>, String> {
    let _guard = runtime
        .operation
        .try_lock()
        .map_err(|_| "MCP operation in progress".to_owned())?;
    runtime.clear_pending_state()?;
    let registry = Registry::load(&paths()?).map_err(|e| e.to_string())?;
    let manager = runtime.manager_for(&registry, &id)?;
    let server = registry.enabled(&id).map_err(|e| e.to_string())?;
    if expected.as_ref().is_some_and(|s| s != server) || (manager.is_some() && expected.is_none()) {
        return Err("MCP server configuration changed; reload before probing".into());
    }
    wit_core::mcp_host::list_tools_with_oauth(&registry, &id, manager)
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
        .operation
        .try_lock()
        .map_err(|_| "MCP operation in progress".to_owned())?;
    runtime.clear_pending_state()?;
    let registry = Registry::load(&paths()?).map_err(|e| e.to_string())?;
    if registry.enabled(&id).map_err(|e| e.to_string())? != &expected {
        return Err("MCP server configuration changed; reload and approve again".into());
    }
    let manager = runtime.manager_for(&registry, &id)?;
    wit_core::mcp_host::call_selected_tool_with_oauth(&registry, &id, &tool, args, manager)
        .await
        .map_err(|e| e.to_string())
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ManualStateReply {
    Complete { result: Value },
    Pending { ticket: String, round: u8 },
}
fn store_outcome(
    runtime: &McpRuntime,
    outcome: wit_core::mcp_host::ManualStateOutcome,
) -> Result<ManualStateReply, String> {
    match outcome {
        wit_core::mcp_host::ManualStateOutcome::Complete(result) => {
            Ok(ManualStateReply::Complete { result })
        }
        wit_core::mcp_host::ManualStateOutcome::Pending(p) => {
            let ticket = p.ticket().to_owned();
            let remaining = p.remaining();
            let reply = ManualStateReply::Pending {
                ticket: ticket.clone(),
                round: p.round(),
            };
            // No await while holding this slot, and the operation gate is held.
            *runtime
                .pending_state
                .lock()
                .map_err(|_| "MCP continuation unavailable")? = Some(p);
            let weak = std::sync::Arc::downgrade(&runtime.pending_state);
            tokio::spawn(async move {
                tokio::time::sleep(remaining).await;
                if let Some(slot) = weak.upgrade()
                    && let Ok(mut slot) = slot.lock()
                    && slot
                        .as_ref()
                        .is_some_and(|p| p.ticket() == ticket && p.expired())
                {
                    slot.take();
                }
            });
            Ok(reply)
        }
    }
}

#[tauri::command(async)]
pub async fn mcp_begin_state_call(
    runtime: State<'_, McpRuntime>,
    id: String,
    tool: Tool,
    args: Value,
    expected: Server,
) -> Result<ManualStateReply, String> {
    let _guard = runtime
        .operation
        .try_lock()
        .map_err(|_| "MCP operation in progress".to_owned())?;
    runtime.clear_pending_state()?;
    let registry = matching_server(&id, &expected)?;
    let outcome = wit_core::mcp_host::begin_state_call(&registry, &id, &tool, args)
        .await
        .map_err(|e| e.to_string())?;
    store_outcome(&runtime, outcome)
}

#[tauri::command(async)]
pub async fn mcp_resume_state_call(
    runtime: State<'_, McpRuntime>,
    ticket: String,
) -> Result<ManualStateReply, String> {
    let _guard = runtime
        .operation
        .try_lock()
        .map_err(|_| "MCP operation in progress".to_owned())?;
    let pending = {
        let mut slot = runtime
            .pending_state
            .lock()
            .map_err(|_| "MCP continuation unavailable")?;
        if slot.as_ref().is_some_and(|p| p.expired()) {
            slot.take();
        }
        if slot.as_ref().is_none_or(|p| p.ticket() != ticket) {
            return Err("MCP continuation missing or expired".into());
        }
        slot.take().ok_or("MCP continuation missing")?
    };
    // Consume before any possible network operation, including config read.
    let registry = Registry::load(&paths()?).map_err(|e| e.to_string())?;
    let outcome = pending.resume(&registry).await.map_err(|e| e.to_string())?;
    store_outcome(&runtime, outcome)
}

#[tauri::command(async)]
pub async fn mcp_discard_state_call(
    runtime: State<'_, McpRuntime>,
    ticket: String,
) -> Result<(), String> {
    let _guard = runtime
        .operation
        .try_lock()
        .map_err(|_| "MCP operation in progress".to_owned())?;
    let mut slot = runtime
        .pending_state
        .lock()
        .map_err(|_| "MCP continuation unavailable")?;
    if slot
        .as_ref()
        .is_some_and(|p| p.ticket() == ticket || p.expired())
    {
        slot.take();
    }
    Ok(())
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TaskReply {
    Complete {
        result: Value,
    },
    Tracking {
        ticket: String,
        view: wit_core::mcp_host::TaskView,
    },
    Finished {
        view: wit_core::mcp_host::TaskView,
    },
    InvalidInput {
        ticket: String,
        view: wit_core::mcp_host::TaskView,
    },
}

fn store_task(
    runtime: &McpRuntime,
    task: Box<wit_core::mcp_host::TaskCall>,
) -> Result<TaskReply, String> {
    let view = task.view().clone();
    if task.finished() {
        return Ok(TaskReply::Finished { view });
    }
    let ticket = task.ticket().to_owned();
    let remaining = task.remaining();
    let reply = TaskReply::Tracking {
        ticket: ticket.clone(),
        view,
    };
    *runtime
        .pending_task
        .lock()
        .map_err(|_| "MCP task tracking unavailable")? = Some(task);
    let weak = std::sync::Arc::downgrade(&runtime.pending_task);
    tokio::spawn(async move {
        tokio::time::sleep(remaining).await;
        if let Some(slot) = weak.upgrade()
            && let Ok(mut slot) = slot.lock()
            && slot
                .as_ref()
                .is_some_and(|t| t.ticket() == ticket && t.expired())
        {
            slot.take();
        }
    });
    Ok(reply)
}

fn take_task(
    runtime: &McpRuntime,
    ticket: &str,
) -> Result<Box<wit_core::mcp_host::TaskCall>, String> {
    let mut slot = runtime
        .pending_task
        .lock()
        .map_err(|_| "MCP task tracking unavailable")?;
    if slot.as_ref().is_some_and(|t| t.expired()) {
        slot.take();
    }
    if slot.as_ref().is_none_or(|t| t.ticket() != ticket) {
        return Err("MCP task tracking missing or expired; remote execution may continue".into());
    }
    slot.take().ok_or("MCP task tracking unavailable".into())
}

#[tauri::command(async)]
pub async fn mcp_begin_task_call(
    runtime: State<'_, McpRuntime>,
    id: String,
    tool: Tool,
    args: Value,
    expected: Server,
    allow_forms: Option<bool>,
) -> Result<TaskReply, String> {
    let _guard = runtime
        .operation
        .try_lock()
        .map_err(|_| "MCP operation in progress".to_owned())?;
    runtime.clear_pending_state()?;
    let registry = matching_server(&id, &expected)?;
    match wit_core::mcp_host::begin_task_call_with_forms(
        &registry,
        &id,
        &tool,
        args,
        allow_forms.unwrap_or(false),
    )
    .await
    .map_err(|e| e.to_string())?
    {
        wit_core::mcp_host::TaskOutcome::Complete(result) => Ok(TaskReply::Complete { result }),
        wit_core::mcp_host::TaskOutcome::Task(task) => store_task(&runtime, task),
    }
}

#[tauri::command(async)]
pub async fn mcp_poll_task(
    runtime: State<'_, McpRuntime>,
    ticket: String,
) -> Result<TaskReply, String> {
    let _guard = runtime
        .operation
        .try_lock()
        .map_err(|_| "MCP operation in progress".to_owned())?;
    let mut task = take_task(&runtime, &ticket)?;
    let registry = Registry::load(&paths()?).map_err(|e| e.to_string())?;
    task.poll(&registry).await.map_err(|e| e.to_string())?;
    store_task(&runtime, task)
}

#[tauri::command(async)]
pub async fn mcp_update_task(
    runtime: State<'_, McpRuntime>,
    ticket: String,
    responses: Value,
) -> Result<TaskReply, String> {
    let _guard = runtime
        .operation
        .try_lock()
        .map_err(|_| "MCP operation in progress".to_owned())?;
    let mut task = take_task(&runtime, &ticket)?;
    let registry = Registry::load(&paths()?).map_err(|e| e.to_string())?;
    if !task
        .check_responses(&registry, &responses)
        .map_err(|e| e.to_string())?
    {
        return match store_task(&runtime, task)? {
            TaskReply::Tracking { ticket, view } => Ok(TaskReply::InvalidInput { ticket, view }),
            _ => Err("MCP task no longer accepts input".into()),
        };
    }
    task.update(&registry, responses)
        .await
        .map_err(|e| e.to_string())?;
    store_task(&runtime, task)
}

#[tauri::command(async)]
pub async fn mcp_cancel_task(runtime: State<'_, McpRuntime>, ticket: String) -> Result<(), String> {
    let _guard = runtime
        .operation
        .try_lock()
        .map_err(|_| "MCP operation in progress".to_owned())?;
    let task = take_task(&runtime, &ticket)?;
    let registry = Registry::load(&paths()?).map_err(|e| e.to_string())?;
    task.cancel(&registry).await.map_err(|e| e.to_string())
}

#[tauri::command(async)]
pub async fn mcp_discard_task(
    runtime: State<'_, McpRuntime>,
    ticket: String,
) -> Result<(), String> {
    let _guard = runtime
        .operation
        .try_lock()
        .map_err(|_| "MCP operation in progress".to_owned())?;
    let mut slot = runtime
        .pending_task
        .lock()
        .map_err(|_| "MCP task tracking unavailable")?;
    if slot
        .as_ref()
        .is_some_and(|t| t.ticket() == ticket || t.expired())
    {
        slot.take();
    }
    Ok(())
}

#[tauri::command(async)]
pub async fn mcp_install(
    runtime: State<'_, McpRuntime>,
    id: String,
    expected: Registry,
) -> Result<McpSnapshot, String> {
    let _guard = runtime
        .operation
        .try_lock()
        .map_err(|_| "MCP operation in progress".to_owned())?;
    runtime.clear_pending_state()?;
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
        .operation
        .try_lock()
        .map_err(|_| "MCP operation in progress".to_owned())?;
    runtime.clear_pending_state()?;
    let paths = paths()?;
    let mut registry = Registry::load(&paths).map_err(|e| e.to_string())?;
    if registry != expected {
        return Err("MCP configuration changed; reload first".into());
    }
    registry.restore_defaults().map_err(|e| e.to_string())?;
    registry.validate().map_err(|e| e.to_string())?;
    registry.save(&paths).map_err(|e| e.to_string())?;
    snapshot(&paths)
}

fn matching_registry(expected: &Registry) -> Result<Registry, String> {
    let registry = Registry::load(&paths()?).map_err(|e| e.to_string())?;
    if &registry != expected {
        return Err("MCP configuration changed; reload first".into());
    }
    Ok(registry)
}

fn matching_server(id: &str, expected: &Server) -> Result<Registry, String> {
    let registry = Registry::load(&paths()?).map_err(|e| e.to_string())?;
    if registry.servers.get(id) != Some(expected) {
        return Err("MCP server configuration changed; reload first".into());
    }
    Ok(registry)
}

#[tauri::command(async)]
pub async fn mcp_oauth_discover(
    runtime: State<'_, McpRuntime>,
    id: String,
    expected: Registry,
    approved_metadata_url: Option<String>,
) -> Result<wit_core::mcp_oauth_coordinator::DiscoveryPreview, String> {
    let _guard = runtime
        .operation
        .try_lock()
        .map_err(|_| "MCP operation in progress".to_owned())?;
    let registry = matching_registry(&expected)?;
    let preview = wit_core::mcp_oauth_coordinator::discovery_preview(
        &registry,
        &id,
        approved_metadata_url.as_deref(),
    )
    .await
    .map_err(|e| e.to_string())?;
    matching_registry(&expected)?;
    Ok(preview)
}

#[tauri::command(async)]
pub async fn mcp_oauth_configure(
    runtime: State<'_, McpRuntime>,
    id: String,
    expected: Registry,
    approved_metadata_url: Option<String>,
    issuer: String,
    client_id: String,
    scopes: Vec<String>,
) -> Result<wit_core::mcp_oauth_coordinator::OAuthSettings, String> {
    let _guard = runtime
        .operation
        .try_lock()
        .map_err(|_| "MCP operation in progress".to_owned())?;
    let registry = matching_registry(&expected)?;
    let settings = wit_core::mcp_oauth_coordinator::discover_settings(
        &registry,
        &id,
        approved_metadata_url.as_deref(),
        &issuer,
        client_id,
        scopes,
    )
    .await
    .map_err(|e| e.to_string())?;
    matching_registry(&expected)?;
    Ok(settings)
}

struct LoginGuard<'a> {
    runtime: &'a McpRuntime,
    flow_id: String,
}
impl Drop for LoginGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut slot) = self.runtime.cancel.lock()
            && slot.as_ref().is_some_and(|(id, _)| id == &self.flow_id)
        {
            slot.take();
        }
    }
}

#[tauri::command(async)]
pub async fn mcp_oauth_login(
    runtime: State<'_, McpRuntime>,
    id: String,
    expected: Server,
    flow_id: String,
) -> Result<(), String> {
    let _guard = runtime
        .operation
        .try_lock()
        .map_err(|_| "MCP operation in progress".to_owned())?;
    if flow_id.is_empty()
        || flow_id.len() > 128
        || !flow_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err("Invalid OAuth flow identifier".into());
    }
    let registry = matching_server(&id, &expected)?;
    let manager = runtime
        .manager_for(&registry, &id)?
        .ok_or("OAuth not configured")?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    {
        let mut slot = runtime
            .cancel
            .lock()
            .map_err(|_| "OAuth cancellation unavailable")?;
        *slot = Some((flow_id.clone(), tx));
    }
    let _login = LoginGuard {
        runtime: runtime.inner(),
        flow_id,
    };
    tokio::select! {
        biased;
        _=rx=>Err("OAuth authorization cancelled".into()),
        outcome=async{
            let metadata=wit_core::mcp_oauth_coordinator::rediscover_configured(&registry,&id).await.map_err(|e|e.to_string())?;
            let pending=wit_core::mcp_oauth_coordinator::prepare_login(&registry,&id,&metadata).await.map_err(|e|e.to_string())?;
            matching_server(&id,&expected)?;
            // Backend-only opener. No generic URL IPC, plugin registration,
            // frontend opener permission or embedded navigation.
            tauri_plugin_opener::open_url(pending.url().as_str(),None::<&str>).map_err(|_|"Cannot open system browser".to_owned())?;
            let paths=paths()?;
            pending.finish(manager,||Registry::load(&paths)).await.map_err(|e|e.to_string())
        }=>outcome
    }
}

#[tauri::command]
pub fn mcp_oauth_cancel(runtime: State<'_, McpRuntime>, flow_id: String) -> Result<(), String> {
    let mut slot = runtime
        .cancel
        .lock()
        .map_err(|_| "OAuth cancellation unavailable")?;
    if slot.as_ref().is_some_and(|(id, _)| id == &flow_id)
        && let Some((_, tx)) = slot.take()
    {
        let _ = tx.send(());
    }
    Ok(())
}

#[tauri::command(async)]
pub async fn mcp_oauth_status(
    runtime: State<'_, McpRuntime>,
    id: String,
    expected: Server,
) -> Result<bool, String> {
    let _guard = runtime
        .operation
        .try_lock()
        .map_err(|_| "MCP operation in progress".to_owned())?;
    let registry = matching_server(&id, &expected)?;
    let manager = runtime
        .manager_for(&registry, &id)?
        .ok_or("OAuth not configured")?;
    wit_core::mcp_oauth_coordinator::status(&registry, &id, manager)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command(async)]
pub async fn mcp_oauth_logout(
    runtime: State<'_, McpRuntime>,
    id: String,
    expected: Server,
) -> Result<(), String> {
    let _guard = runtime
        .operation
        .try_lock()
        .map_err(|_| "MCP operation in progress".to_owned())?;
    let registry = matching_server(&id, &expected)?;
    let manager = runtime
        .manager_for(&registry, &id)?
        .ok_or("OAuth not configured")?;
    wit_core::mcp_oauth_coordinator::logout(&registry, &id, manager)
        .await
        .map_err(|e| e.to_string())
}
