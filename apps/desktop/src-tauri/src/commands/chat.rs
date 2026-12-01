//! Streaming chat commands: `chat_start` builds context from the session
//! paths, reuses the stored multi-turn session (the context is sent exactly
//! once per bundle), and spawns a task emitting
//! `chat://delta|reasoning|done|error` events tagged with `requestId`;
//! `chat_cancel` aborts it. A new request replaces (aborts) the previous one.
//! Reasoning never enters the answer, the stored history or `chat://done`.
//! A stream that goes silent for [`IDLE_TIMEOUT`] fails with
//! [`IDLE_TIMEOUT_MESSAGE`], and a turn that ends without answer text fails
//! with [`NO_ANSWER_MESSAGE`] (reasoning-only replies). No secrets enter
//! events.

use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Emitter, State};

use crate::commands::require_key_for_network;
use crate::state::{
    AppState, SessionInfo, begin_turn, complete_turn, ensure_session_bundle, fail_turn,
    prepare_session as prepare_session_state, sanitize_error,
    set_session_provider as set_session_provider_state, store_chat, take_chat,
};

/// Coalescing window for streamed text: at most one `chat://delta` and one
/// `chat://reasoning` event per ~32 ms.
const COALESCE_INTERVAL: Duration = Duration::from_millis(32);

/// A stream that sends no event for this long is treated as dead.
const IDLE_TIMEOUT: Duration = Duration::from_secs(120);

/// Failure message for a silent provider (see [`IDLE_TIMEOUT`]).
const IDLE_TIMEOUT_MESSAGE: &str = "provider sent no data for 120 s";

/// Failure message for a turn that produced reasoning but no answer.
const NO_ANSWER_MESSAGE: &str =
    "model returned no answer (reasoning only); increase max_output_tokens or choose another model";

/// Usage totals attached to `chat://done`. Mirrors the core `Usage` shape
/// (`inputTokens`/`outputTokens`, null when the provider reported none).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct UsageDto {
    input_tokens: Option<u32>,
    output_tokens: Option<u32>,
}

/// Coalesced text payload shared by `chat://delta` and `chat://reasoning`:
/// `{ requestId, text }`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct TextPayload {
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
///
/// `reasoning_effort` is the per-request Fast/Deep hint from the UI
/// (`reasoningEffort`): `None`/blank keeps the provider default, any other
/// value must be one of [`wit_core::REASONING_EFFORTS`] and is passed to the
/// OpenAI-compatible adapter as `reasoning_effort`.
#[tauri::command(async)]
pub async fn chat_start(
    app: AppHandle,
    state: State<'_, AppState>,
    request_id: String,
    prompt: String,
    provider: Option<String>,
    model: Option<String>,
    reasoning_effort: Option<String>,
) -> Result<(), String> {
    // Validate before touching session state: a bad effort must not abort a
    // running stream or consume a turn.
    let reasoning_effort = normalize_reasoning_effort(reasoning_effort)?;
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
        reasoning_effort,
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

/// Validate and canonicalize the `reasoningEffort` argument.
///
/// `None` and blank mean "keep the provider default" (the field is not sent).
/// Any other value must be in [`wit_core::REASONING_EFFORTS`], matched
/// case-insensitively and trimmed; unknown values are rejected here so a
/// typo never reaches a provider.
fn normalize_reasoning_effort(value: Option<String>) -> Result<Option<String>, String> {
    let Some(raw) = value else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if !wit_core::is_valid_reasoning_effort(trimmed) {
        return Err(format!(
            "unknown reasoning effort {trimmed:?}; expected one of: {}",
            wit_core::REASONING_EFFORTS.join(", ")
        ));
    }
    Ok(Some(trimmed.to_ascii_lowercase()))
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
    // Coalesce deltas and reasoning: flush at most every ~32 ms. Reasoning
    // has its own buffer and event, so it can never leak into the answer.
    let mut pending = String::new();
    let mut pending_reasoning = String::new();
    let mut full = String::new();
    let mut last_flush = tokio::time::Instant::now();
    // Idle watchdog: reset on every provider event, never by our own ticks.
    let mut last_activity = tokio::time::Instant::now();
    let mut usage: Option<UsageDto> = None;
    let mut failed: Option<String> = None;
    let mut timed_out = false;
    loop {
        tokio::select! {
            event = rx.recv() => {
                last_activity = tokio::time::Instant::now();
                match event {
                    Some(Ok(wit_core::ChatEvent::Delta(piece))) => {
                        full.push_str(&piece);
                        pending.push_str(&piece);
                        if last_flush.elapsed() >= COALESCE_INTERVAL {
                            flush_text(&app, &request_id, &mut pending, &mut pending_reasoning);
                            last_flush = tokio::time::Instant::now();
                        }
                    }
                    Some(Ok(wit_core::ChatEvent::Reasoning(piece))) => {
                        pending_reasoning.push_str(&piece);
                        if last_flush.elapsed() >= COALESCE_INTERVAL {
                            flush_text(&app, &request_id, &mut pending, &mut pending_reasoning);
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
            () = tokio::time::sleep(COALESCE_INTERVAL) => {
                flush_text(&app, &request_id, &mut pending, &mut pending_reasoning);
                last_flush = tokio::time::Instant::now();
                if last_activity.elapsed() >= IDLE_TIMEOUT {
                    timed_out = true;
                    failed = Some(IDLE_TIMEOUT_MESSAGE.to_string());
                    break;
                }
            }
        }
    }
    flush_text(&app, &request_id, &mut pending, &mut pending_reasoning);
    if timed_out {
        // A silent provider never returns: stop the task instead of waiting
        // on it (and on its socket) forever.
        stream_task.abort();
    }
    let _ = stream_task.await;
    if failed.is_none() && full.trim().is_empty() {
        // Reasoning-only turns are not an answer: fail so the UI shows why
        // the bubble is empty instead of completing with nothing.
        failed = Some(NO_ANSWER_MESSAGE.to_string());
    }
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

/// Flush both coalescing buffers: reasoning and answer travel on separate
/// events and are never mixed.
fn flush_text(app: &AppHandle, request_id: &str, answer: &mut String, reasoning: &mut String) {
    emit_text(app, "chat://delta", request_id, answer);
    emit_text(app, "chat://reasoning", request_id, reasoning);
}

/// Emit the buffered text for `event_name` (if any) and clear the buffer.
fn emit_text(app: &AppHandle, event_name: &str, request_id: &str, pending: &mut String) {
    if pending.is_empty() {
        return;
    }
    let text = std::mem::take(pending);
    let _ = app.emit(
        event_name,
        TextPayload {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_payloads_serialize_as_request_id_and_text() {
        let payload = TextPayload {
            request_id: "r1".to_string(),
            text: "chunk".to_string(),
        };
        assert_eq!(
            serde_json::to_value(&payload).expect("serializes"),
            serde_json::json!({"requestId": "r1", "text": "chunk"})
        );
    }

    #[test]
    fn done_payload_keeps_usage_out_of_reasoning_shape() {
        // `chat://done` carries usage only; reasoning travels separately and
        // must never appear in the terminal payload.
        let payload = DonePayload {
            request_id: "r1".to_string(),
            usage: Some(UsageDto {
                input_tokens: Some(3),
                output_tokens: None,
            }),
            reason: "complete".to_string(),
        };
        let value = serde_json::to_value(&payload).expect("serializes");
        assert_eq!(value["usage"]["inputTokens"], 3);
        assert_eq!(value["usage"]["outputTokens"], serde_json::Value::Null);
        assert!(value.get("text").is_none(), "{value}");
    }

    #[test]
    fn watchdog_and_empty_answer_messages_are_stable() {
        assert_eq!(IDLE_TIMEOUT, Duration::from_secs(120));
        assert_eq!(IDLE_TIMEOUT_MESSAGE, "provider sent no data for 120 s");
        assert_eq!(
            NO_ANSWER_MESSAGE,
            "model returned no answer (reasoning only); increase max_output_tokens or choose another model"
        );
    }

    #[test]
    fn reasoning_effort_is_optional_and_validated() {
        // Unset and blank keep the provider default: no field is sent.
        assert_eq!(normalize_reasoning_effort(None), Ok(None));
        assert_eq!(normalize_reasoning_effort(Some(String::new())), Ok(None));
        assert_eq!(
            normalize_reasoning_effort(Some("   ".to_string())),
            Ok(None)
        );
        // Every advertised effort is accepted, trimmed and lowercased.
        for effort in wit_core::REASONING_EFFORTS {
            assert_eq!(
                normalize_reasoning_effort(Some(effort.to_string())),
                Ok(Some(effort.to_string())),
                "{effort}"
            );
        }
        assert_eq!(
            normalize_reasoning_effort(Some(" HIGH ".to_string())),
            Ok(Some("high".to_string()))
        );
        // Unknown values are rejected with the accepted set named.
        let err = normalize_reasoning_effort(Some("turbo".to_string())).unwrap_err();
        assert!(err.contains("turbo"), "{err}");
        assert!(err.contains("none"), "{err}");
        assert!(err.contains("max"), "{err}");
    }
}
