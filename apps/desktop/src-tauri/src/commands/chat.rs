//! Streaming chat commands: `chat_start` builds context from the session
//! paths, stores the bundle and spawns a task emitting `chat://delta|done|
//! error` events tagged with `requestId`; `chat_cancel` aborts it. A new
//! request replaces (cancels) the previous one. No secrets enter events.

use serde::Serialize;
use tauri::{AppHandle, Emitter, State};
use tokio::sync::mpsc;

use crate::commands::require_key_for_network;
use crate::state::{AppState, chat_snapshot, sanitize_error, store_chat, store_session, take_chat};

/// Usage totals attached to `chat://done`.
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
#[tauri::command]
pub async fn chat_start(
    app: AppHandle,
    state: State<'_, AppState>,
    request_id: String,
    prompt: String,
) -> Result<(), String> {
    let (config, _, session_paths) = chat_snapshot(&state)?;
    // Pick the chat provider: the default, else the single configured one.
    let (provider_id, provider_cfg) = pick_provider(&config)?;
    let key = require_key_for_network(&provider_cfg, &provider_id)?;
    // Build context from the session paths within the provider window.
    let walked = wit_core::walk(&session_paths, &config.context).map_err(|e| sanitize_error(&e))?;
    let bundle = wit_core::assemble(
        &walked,
        &config.context,
        provider_cfg.context_window,
        provider_cfg.max_output_tokens,
    )
    .map_err(|e| sanitize_error(&e))?;
    let messages = wit_core::build_messages(&bundle, &prompt);
    let session = wit_core::ChatSession::new(
        provider_id.clone(),
        provider_cfg.model.clone(),
        messages.clone(),
    );
    store_session(&state, session)?;
    let client =
        wit_core::ProviderClient::build(&provider_cfg, key).map_err(|e| sanitize_error(&e))?;
    let req = wit_core::ChatRequest {
        model: provider_cfg.model.clone(),
        messages,
        max_output_tokens: provider_cfg.max_output_tokens,
    };
    let request_id_task = request_id.clone();
    let handle = tauri::async_runtime::spawn(async move {
        run_stream(app, request_id_task, client, req).await;
    });
    store_chat(&state, handle)?;
    Ok(())
}

fn pick_provider(config: &wit_core::Config) -> Result<(String, wit_core::ProviderConfig), String> {
    if let Some(default) = &config.default_provider {
        return config
            .providers
            .get(default)
            .cloned()
            .map(|cfg| (default.clone(), cfg))
            .ok_or_else(|| format!("unknown default_provider {default:?}"));
    }
    if config.providers.len() == 1 {
        let (id, cfg) = config.providers.iter().next().expect("single provider");
        return Ok((id.clone(), cfg.clone()));
    }
    if config.providers.is_empty() {
        return Err("no provider configured; open setup to add one".to_string());
    }
    Err("multiple providers configured but no default_provider is set".to_string())
}

async fn run_stream(
    app: AppHandle,
    request_id: String,
    client: wit_core::ProviderClient,
    req: wit_core::ChatRequest,
) {
    let (tx, mut rx) = mpsc::channel::<wit_core::Result<wit_core::ChatEvent>>(64);
    let stream_task = tauri::async_runtime::spawn(async move { client.stream_chat(req, tx).await });
    // Coalesce deltas: flush at most every ~32 ms.
    let mut pending = String::new();
    let mut last_flush = tokio::time::Instant::now();
    let mut usage: Option<UsageDto> = None;
    let mut failed: Option<String> = None;
    loop {
        tokio::select! {
            event = rx.recv() => {
                match event {
                    Some(Ok(wit_core::ChatEvent::Delta(piece))) => {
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
        let _ = app.emit(
            "chat://error",
            ErrorPayload {
                request_id,
                message,
            },
        );
    } else {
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
#[tauri::command]
pub async fn chat_cancel(
    app: AppHandle,
    state: State<'_, AppState>,
    request_id: String,
) -> Result<(), String> {
    if let Some(handle) = take_chat(&state)? {
        handle.abort();
    }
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
