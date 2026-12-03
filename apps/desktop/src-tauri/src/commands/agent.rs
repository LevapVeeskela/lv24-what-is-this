//! Desktop agent turns share the existing chat transcript and cancellation.
use crate::state::{
    AppState, begin_turn_projected, complete_turn, ensure_session_bundle, fail_turn,
    install_agent_chat, is_active_request, reserve_session_epoch, sanitize_error,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::oneshot;
use wit_core::{
    AppPaths, ChatRequest, ProviderClient,
    mcp_host::{Registry, Server, Tool, list_tools_with_oauth},
    providers::tool_calls::{AgentStage, McpAgentSession, SelectedTool, ToolProposal},
};

#[derive(Clone, Default)]
pub struct AgentRuntime(Arc<Mutex<Option<Pending>>>);
struct Pending {
    request_id: String,
    call_id: String,
    phase: Phase,
    decision: oneshot::Sender<bool>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    Approval,
    Review,
}

struct PendingGuard {
    runtime: AgentRuntime,
    request_id: String,
    call_id: String,
    phase: Phase,
}
impl Drop for PendingGuard {
    fn drop(&mut self) {
        if let Ok(mut slot) = self.runtime.0.lock()
            && slot.as_ref().is_some_and(|p| {
                p.request_id == self.request_id
                    && p.call_id == self.call_id
                    && p.phase == self.phase
            })
        {
            slot.take();
        }
    }
}
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Selection {
    server_id: String,
    expected: Server,
    tool: Tool,
}
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct PromptEvent<'a> {
    request_id: &'a str,
    phase: Phase,
    proposal: &'a ToolProposal,
    result: Option<&'a serde_json::Value>,
}

#[tauri::command(async)]
pub async fn agent_decide(
    state: State<'_, AppState>,
    runtime: State<'_, AgentRuntime>,
    request_id: String,
    call_id: String,
    phase: Phase,
    approve: bool,
) -> Result<(), String> {
    if !is_active_request(&state, &request_id) {
        return Err("Agent turn is no longer active".into());
    }
    let mut slot = runtime
        .0
        .lock()
        .map_err(|_| "Agent approval unavailable".to_owned())?;
    if !slot
        .as_ref()
        .is_some_and(|p| p.request_id == request_id && p.call_id == call_id && p.phase == phase)
    {
        return Err("Approval expired or already consumed".into());
    }
    slot.take()
        .expect("checked approval")
        .decision
        .send(approve)
        .map_err(|_| "Agent turn cancelled".into())
}
async fn ask_decision(
    app: &AppHandle,
    state: &AppState,
    runtime: &AgentRuntime,
    request_id: &str,
    phase: Phase,
    proposal: &ToolProposal,
    result: Option<&serde_json::Value>,
) -> Result<bool, String> {
    if !is_active_request(state, request_id) {
        return Err("Agent turn replaced".into());
    }
    let (tx, rx) = oneshot::channel();
    {
        let mut slot = runtime
            .0
            .lock()
            .map_err(|_| "Agent approval unavailable".to_owned())?;
        *slot = Some(Pending {
            request_id: request_id.into(),
            call_id: proposal.call_id.clone(),
            phase,
            decision: tx,
        });
    }
    let _guard = PendingGuard {
        runtime: runtime.clone(),
        request_id: request_id.into(),
        call_id: proposal.call_id.clone(),
        phase,
    };
    app.emit(
        "agent://decision",
        PromptEvent {
            request_id,
            phase,
            proposal,
            result,
        },
    )
    .map_err(|_| "Cannot display agent approval".to_owned())?;
    let decision = tokio::time::timeout(Duration::from_secs(300), rx)
        .await
        .map_err(|_| "Agent approval expired".to_owned())?
        .map_err(|_| "Agent approval cancelled".to_owned())?;
    if !is_active_request(state, request_id) {
        return Err("Agent turn replaced".into());
    }
    Ok(decision)
}

#[allow(clippy::too_many_arguments)] // Tauri command parameters are part of the IPC contract.
#[tauri::command(async)]
pub async fn agent_start(
    app: AppHandle,
    state: State<'_, AppState>,
    runtime: State<'_, AgentRuntime>,
    request_id: String,
    prompt: String,
    provider: Option<String>,
    model: Option<String>,
    selection: Vec<Selection>,
) -> Result<(), String> {
    wit_core::validate_question(&prompt).map_err(|e| sanitize_error(&e))?;
    if request_id.is_empty()
        || request_id.len() > 128
        || selection.is_empty()
        || selection.len() > 32
    {
        return Err("Select one to 32 MCP tools".into());
    }
    let epoch = reserve_session_epoch(&state)?;
    let state_owned = state.clone_handle();
    let runtime_owned = runtime.inner().clone();
    let id = request_id.clone();
    let (go, ready) = oneshot::channel();
    let handle = tauri::async_runtime::spawn(async move {
        if ready.await.is_err() {
            return;
        }
        let outcome = run_agent(
            &app,
            &state_owned,
            &runtime_owned,
            epoch,
            &id,
            prompt,
            provider,
            model,
            selection,
        )
        .await;
        if let Err(message) = outcome
            && is_active_request(&state_owned, &id)
        {
            fail_turn(&state_owned, &id);
            let _ = app.emit("chat://error", json!({"requestId":id,"message":message}));
        }
    });
    install_agent_chat(&state, epoch, &request_id, handle)?;
    go.send(()).map_err(|_| "Agent task cancelled".into())
}

#[allow(clippy::too_many_arguments)]
async fn run_agent(
    app: &AppHandle,
    state: &AppState,
    runtime: &AgentRuntime,
    epoch: u64,
    id: &str,
    prompt: String,
    provider: Option<String>,
    model: Option<String>,
    selection: Vec<Selection>,
) -> Result<(), String> {
    let owned = state.clone_handle();
    let (config, bundle, provider_id, model_id) = tauri::async_runtime::spawn_blocking(move || {
        ensure_session_bundle(&owned, epoch, provider.as_deref(), model.as_deref())
    })
    .await
    .map_err(|_| "Agent context preparation failed".to_owned())??;
    let cfg = config
        .providers
        .get(&provider_id)
        .ok_or("Unknown provider")?;
    let client = ProviderClient::build(cfg, super::require_key_for_network(cfg, &provider_id)?)
        .map_err(|e| sanitize_error(&e))?;
    let paths = AppPaths::discover().map_err(|e| sanitize_error(&e))?;
    let registry = Registry::load(&paths).map_err(|e| sanitize_error(&e))?;
    let mcp_runtime = app.state::<super::mcp::McpRuntime>();
    // Revalidate each displayed server and its complete advertised metadata.
    let mut catalog = std::collections::BTreeMap::<String, Vec<Tool>>::new();
    let mut selected = Vec::new();
    for entry in selection {
        if registry
            .enabled(&entry.server_id)
            .map_err(|e| sanitize_error(&e))?
            != &entry.expected
        {
            return Err("MCP configuration changed; refresh selected tools".into());
        }
        if !catalog.contains_key(&entry.server_id) {
            if catalog.len() >= 4 {
                return Err("Select at most four servers per turn".into());
            }
            let _guard = mcp_runtime
                .operation
                .try_lock()
                .map_err(|_| "MCP operation in progress".to_owned())?;
            let current = Registry::load(&paths).map_err(|e| sanitize_error(&e))?;
            if current
                .enabled(&entry.server_id)
                .map_err(|e| sanitize_error(&e))?
                != registry
                    .enabled(&entry.server_id)
                    .map_err(|e| sanitize_error(&e))?
            {
                return Err("MCP configuration changed; refresh selected tools".into());
            }
            let manager = mcp_runtime.manager_for(&registry, &entry.server_id)?;
            let tools = list_tools_with_oauth(&registry, &entry.server_id, manager)
                .await
                .map_err(|e| sanitize_error(&e))?;
            catalog.insert(entry.server_id.clone(), tools);
        }
        if !catalog[&entry.server_id].contains(&entry.tool) {
            return Err("MCP tool metadata changed; refresh selected tools".into());
        }
        selected.push(SelectedTool {
            server_id: entry.server_id,
            tool: entry.tool,
        });
    }
    if !is_active_request(state, id) {
        return Err("Agent turn replaced".into());
    }
    let projected =
        begin_turn_projected(state, epoch, id, &bundle, &prompt, &provider_id, &model_id)?;
    let mut agent = McpAgentSession::new(
        client,
        ChatRequest {
            model: model_id,
            messages: projected.messages,
            max_output_tokens: cfg.max_output_tokens,
            reasoning_effort: None,
        },
        registry,
        selected,
    )
    .map_err(|e| sanitize_error(&e))?;
    if projected.omitted_messages > 0 {
        let _ = app.emit(
            "agent://history",
            json!({"requestId":id,"count":projected.omitted_messages}),
        );
    }
    loop {
        if !is_active_request(state, id) {
            return Err("Agent turn replaced".into());
        }
        match agent
            .next_round()
            .await
            .map_err(|e| sanitize_error(&e))?
            .clone()
        {
            AgentStage::Answer { text } => {
                if is_active_request(state, id) {
                    complete_turn(state, id, text.clone());
                    let _ = app.emit("chat://delta", json!({"requestId":id,"text":text}));
                    let _ = app.emit(
                        "chat://done",
                        json!({"requestId":id,"usage":null,"reason":"complete"}),
                    );
                }
                return Ok(());
            }
            AgentStage::Approval { proposal } => {
                if ask_decision(app, state, runtime, id, Phase::Approval, &proposal, None).await? {
                    let guard = mcp_runtime
                        .operation
                        .try_lock()
                        .map_err(|_| "MCP operation in progress".to_owned())?;
                    let current = Registry::load(&paths).map_err(|e| sanitize_error(&e))?;
                    let manager = mcp_runtime.manager_for(&current, &proposal.server_id)?;
                    let AgentStage::Review { result, .. } = agent
                        .execute_approved_with_oauth(&current, &proposal, manager)
                        .await
                        .map_err(|e| sanitize_error(&e))?
                        .clone()
                    else {
                        return Err("Missing MCP result".into());
                    };
                    drop(guard);
                    if ask_decision(
                        app,
                        state,
                        runtime,
                        id,
                        Phase::Review,
                        &proposal,
                        Some(&result),
                    )
                    .await?
                    {
                        agent
                            .forward_reviewed(&proposal)
                            .map_err(|e| sanitize_error(&e))?;
                    } else {
                        agent.deny(&proposal).map_err(|e| sanitize_error(&e))?;
                    }
                } else {
                    agent.deny(&proposal).map_err(|e| sanitize_error(&e))?;
                }
            }
            _ => return Err("Unexpected agent state".into()),
        }
    }
}
