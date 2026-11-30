//! Streaming chat commands: `chat_start` builds context from the session
//! paths, reuses the stored multi-turn session (the context is sent exactly
//! once per bundle), and spawns a task emitting `chat://delta|done|error`
//! events tagged with `requestId`; `chat_cancel` aborts it. A new request
//! replaces (aborts) the previous one. No secrets enter events.

use serde::Serialize;
use tauri::{AppHandle, Emitter, State};

use crate::commands::require_key_for_network;
use crate::state::{
    AppState, SessionInfo, begin_turn, complete_turn, ensure_session_bundle, fail_turn,
    prepare_session as prepare_session_state, sanitize_error,
    set_session_provider as set_session_provider_state, store_chat, take_chat,
};

/// Usage totals attached to `chat://done`. Mirrors the core `Usage` shape
/// (`inputTokens`/`outputTokens`, null when the provider reported none).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct UsageDto {
    input_tokens: Option<u32>,
    output_tokens: Option<u32>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct DeltaPayload {
    request_id: String,
    text: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct DonePayload {
    request_id: String,
    usage: Option<UsageDto>,
    reason: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ErrorPayload {
    request_id: String,
    message: String,
}

/// Start streaming an answer for `prompt` over the current session context.
/// Replaces any in-flight stream.
///
/// The provider/model resolve with explicit > session > default precedence
/// (`None` keeps the session selection); the stored bundle is reused when it
/// matches the session paths and selection, otherwise it is prepared first
/// (no network for the prepare step itself). The multi-turn history is kept
/// in the backend: the first turn sends system + context + prompt, later
/// turns append to the same session without repeating the context.
#[tauri::command(async)]
pub async fn chat_start(
    app: AppHandle,
    state: State<'_, AppState>,
    request_id: String,
    prompt: String,
    provider: Option<String>,
    model: Option<String>,
) -> Result<(), String> {
    let (config, bundle, provider_id, model_id) =
        ensure_session_bundle(&state, provider.as_deref(), model.as_deref())?;
    let provider_cfg = config
        .providers
        .get(&provider_id)
        .ok_or_else(|| format!("unknown provider {provider_id:?}"))?;
    let key = require_key_for_network(provider_cfg, &provider_id)?;
    let max_output_tokens = provider_cfg.max_output_tokens;
    crate::state::set_active_request(&state, request_id.clone())?;
    let messages = begin_turn(&state, &bundle, &prompt, &provider_id, &model_id)?;
    let client =
        wit_core::ProviderClient::build(provider_cfg, key).map_err(|e| sanitize_error(&e))?;
    let req = wit_core::ChatRequest {
        model: model_id,
        messages,
        max_output_tokens,
    };
    let state_owned = state.clone_handle();
    let request_id_task = request_id.clone();
    let handle = tauri::async_runtime::spawn(async move {
        run_stream(app, state_owned, request_id_task, client, req).await;
    });
    store_chat(&state, handle)?;
    Ok(())
}

/// Walk/assemble `paths` once, store the bundle and selection, and return
/// the summary (never the bundle text). Blocking IO runs on the blocking
/// pool so the async runtime (and the window) never stalls. No network.
#[tauri::command(async)]
pub async fn prepare_session(
    state: State<'_, AppState>,
    paths: Vec<std::path::PathBuf>,
    provider: Option<String>,
    model: Option<String>,
) -> Result<SessionInfo, String> {
    let state_owned = state.clone_handle();
    tauri::async_runtime::spawn_blocking(move || {
        prepare_session_state(&state_owned, paths, provider, model)
    })
    .await
    .map_err(|e| format!("prepare task failed: {e}"))?
}

/// Switch the session provider/model and rebuild the bundle over the current
/// session paths. Blocking IO runs on the blocking pool. No network.
#[tauri::command(async)]
pub async fn set_session_provider(
    state: State<'_, AppState>,
    provider: Option<String>,
    model: Option<String>,
) -> Result<SessionInfo, String> {
    let state_owned = state.clone_handle();
    tauri::async_runtime::spawn_blocking(move || {
        set_session_provider_state(&state_owned, provider, model)
    })
    .await
    .map_err(|e| format!("prepare task failed: {e}"))?
}

/// Clear the conversation (multi-turn history) but keep the context bundle,
/// selection and paths, aborting any in-flight stream.
#[tauri::command(async)]
pub async fn new_chat(state: State<'_, AppState>) -> Result<(), String> {
    crate::state::clear_conversation(&state)
}

async fn run_stream(
    app: AppHandle,
    state: AppState,
    request_id: String,
    client: wit_core::ProviderClient,
    req: wit_core::ChatRequest,
) {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<wit_core::Result<wit_core::ChatEvent>>(64);
    let stream_task = tauri::async_runtime::spawn(async move { client.stream_chat(req, tx).await });
    // Coalesce deltas: flush at most every ~32 ms.
    let mut pending = String::new();
    let mut full = String::new();
    let mut last_flush = tokio::time::Instant::now();
    let mut usage: Option<UsageDto> = None;
    let mut failed: Option<String> = None;
    loop {
        tokio::select! {
            event = rx.recv() => {
                match event {
                    Some(Ok(wit_core::ChatEvent::Delta(piece))) => {
                        full.push_str(&piece);
                        pending.push_str(&piece);
                        if last_flush.elapsed() >= std::time::Duration::from_millis(32) {
                            emit_delta(&app, &request_id, &mut pending);
                            last_flush = tokio::time::Instant::now();
                        }
                    }
                    Some(Ok(wit_core::ChatEvent::Done { usage: done_usage })) => {
                        usage = done_usage.map(|u| UsageDto {
                            input_tokens: u.input_tokens,
                            output_tokens: u.output_tokens,
                        });
                        break;
                    }
                    Some(Err(err)) => {
                        failed = Some(sanitize_error(&err));
                        break;
                    }
                    None => break,
                }
            }
            () = tokio::time::sleep(std::time::Duration::from_millis(32)) => {
                if !pending.is_empty() {
                    emit_delta(&app, &request_id, &mut pending);
                    last_flush = tokio::time::Instant::now();
                }
            }
        }
    }
    if !pending.is_empty() {
        emit_delta(&app, &request_id, &mut pending);
    }
    let _ = stream_task.await;
    if let Some(message) = failed {
        fail_turn(&state, &request_id);
        let _ = app.emit(
            "chat://error",
            ErrorPayload {
                request_id,
                message,
            },
        );
    } else {
        complete_turn(&state, &request_id, full);
        let _ = app.emit(
            "chat://done",
            DonePayload {
                request_id,
                usage,
                reason: "complete".to_string(),
            },
        );
    }
}

fn emit_delta(app: &AppHandle, request_id: &str, pending: &mut String) {
    if pending.is_empty() {
        return;
    }
    let text = std::mem::take(pending);
    let _ = app.emit(
        "chat://delta",
        DeltaPayload {
            request_id: request_id.to_string(),
            text,
        },
    );
}

/// Cancel the in-flight stream and emit a terminal `chat://done` marked
/// cancelled.
#[tauri::command(async)]
pub async fn chat_cancel(
    app: AppHandle,
    state: State<'_, AppState>,
    request_id: String,
) -> Result<(), String> {
    if let Some(handle) = take_chat(&state)? {
        handle.abort();
    }
    fail_turn(&state, &request_id);
    let _ = app.emit(
        "chat://done",
        DonePayload {
            request_id,
            usage: None,
            reason: "cancelled".to_string(),
        },
    );
    Ok(())
}
