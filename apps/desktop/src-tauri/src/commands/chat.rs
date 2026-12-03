//! Streaming chat commands: `chat_start` builds context from the session
//! paths, reuses the stored multi-turn session (the context is sent exactly
//! once per bundle), and spawns a task emitting
//! `chat://delta|reasoning|done|error` events tagged with `requestId`;
//! `chat_cancel` aborts it. A new request replaces (aborts) the previous one.
//! Reasoning never enters the answer, the stored history or `chat://done`.
//! A stream that goes silent for [`IDLE_TIMEOUT`] fails with
//! [`IDLE_TIMEOUT_MESSAGE`], and a turn that ends without answer text fails
//! with [`NO_ANSWER_MESSAGE`] (reasoning-only replies). A stream task that
//! fails after its last event (body timeout, stream cap, transport error) is
//! reported as `chat://error`, never as a successful partial answer. No
//! secrets enter events.

use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Emitter, State};

use crate::commands::require_key_for_network;
use crate::state::{
    AppState, SessionInfo, begin_turn_projected, complete_turn, ensure_session_bundle, fail_turn,
    prepare_session as prepare_session_state, reserve_session_epoch, sanitize_error,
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

/// Response of `prepare_session` and `set_session_provider`: the
/// [`SessionInfo`] totals plus the monotonically increasing session epoch as
/// `requestId` (decimal string). The frontend must apply responses in
/// issuance order and discard one whose epoch is older than the newest
/// applied (the backend never stores or returns a stale result as success).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionEpochDto {
    pub request_id: String,
    #[serde(flatten)]
    pub session: SessionInfo,
}

#[tauri::command]
pub fn get_context_files(
    state: State<'_, AppState>,
    context_revision: String,
    offset: usize,
) -> Result<crate::state::ContextFilesPage, String> {
    crate::state::context_files_page(&state, &context_revision, offset)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatStartDto {
    omitted_messages: usize,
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
) -> Result<ChatStartDto, String> {
    // Validate before touching session state: a bad effort must not abort a
    // running stream or consume a turn.
    wit_core::validate_question(&prompt).map_err(|e| sanitize_error(&e))?;
    let reasoning_effort = normalize_reasoning_effort(reasoning_effort)?;
    // Reserve the turn's session epoch first: any replacement, prepare or
    // provider switch that lands during the bundle walk invalidates the turn
    // instead of answering over the previous selection (review F1).
    let epoch = reserve_session_epoch(&state)?;
    let state_for_bundle = state.clone_handle();
    let (config, bundle, provider_id, model_id) = tauri::async_runtime::spawn_blocking(move || {
        ensure_session_bundle(
            &state_for_bundle,
            epoch,
            provider.as_deref(),
            model.as_deref(),
        )
    })
    .await
    .map_err(|e| format!("prepare task failed: {e}"))??;
    let provider_cfg = config
        .providers
        .get(&provider_id)
        .ok_or_else(|| format!("unknown provider {provider_id:?}"))?;
    let key = require_key_for_network(provider_cfg, &provider_id)?;
    let max_output_tokens = provider_cfg.max_output_tokens;
    // Build the validated client before consuming the turn: a config/key
    // error must not leave an active request id behind.
    let client =
        wit_core::ProviderClient::build(provider_cfg, key).map_err(|e| sanitize_error(&e))?;
    let projected = begin_turn_projected(
        &state,
        epoch,
        &request_id,
        &bundle,
        &prompt,
        &provider_id,
        &model_id,
    )?;
    let req = wit_core::ChatRequest {
        model: model_id,
        messages: projected.messages,
        max_output_tokens,
        reasoning_effort,
    };
    let state_owned = state.clone_handle();
    let request_id_task = request_id.clone();
    let handle = tauri::async_runtime::spawn(async move {
        run_stream(app, state_owned, request_id_task, client, req).await;
    });
    if let Err(err) = store_chat(&state, handle) {
        fail_turn(&state, &request_id);
        return Err(err);
    }
    Ok(ChatStartDto {
        omitted_messages: projected.omitted_messages,
    })
}

/// Walk/assemble `paths` once, store the bundle and selection, and return
/// the summary (never the bundle text). Blocking IO runs on the blocking
/// pool so the async runtime (and the window) never stalls. No network.
///
/// `request_id` is the epoch the frontend got with the `app://request`
/// replacement it is preparing (optional: cold starts have none). A stale id
/// fails fast, and a build that finishes after a newer replacement is not
/// stored (the call then fails with the stale error); the response always
/// carries this call's epoch as `requestId`.
#[tauri::command(async)]
pub async fn prepare_session(
    state: State<'_, AppState>,
    paths: Vec<std::path::PathBuf>,
    provider: Option<String>,
    model: Option<String>,
    request_id: Option<String>,
) -> Result<SessionEpochDto, String> {
    let state_owned = state.clone_handle();
    let prepared = tauri::async_runtime::spawn_blocking(move || {
        prepare_session_state(&state_owned, paths, provider, model, request_id.as_deref())
    })
    .await
    .map_err(|e| format!("prepare task failed: {e}"))??;
    Ok(SessionEpochDto {
        request_id: prepared.request_id,
        session: prepared.info,
    })
}

/// Edit/refresh context without exposing file bodies or automatically calling a model.
#[tauri::command(async)]
pub async fn edit_context(
    state: State<'_, AppState>,
    expected_paths: Vec<std::path::PathBuf>,
    expected_revision: Option<String>,
    paths: Vec<std::path::PathBuf>,
) -> Result<SessionEpochDto, String> {
    let state_owned = state.clone_handle();
    let prepared = tauri::async_runtime::spawn_blocking(move || {
        crate::state::edit_context(
            &state_owned,
            &expected_paths,
            expected_revision.as_deref(),
            paths,
        )
    })
    .await
    .map_err(|e| format!("context edit task failed: {e}"))??;
    Ok(SessionEpochDto {
        request_id: prepared.request_id,
        session: prepared.info,
    })
}

/// Switch the session provider/model and rebuild the bundle over the current
/// session paths. Blocking IO runs on the blocking pool. No network.
///
/// The response carries the switch's `requestId`; a switch overtaken by a
/// replacement fails with the stale error instead of resurrecting the old
/// selection.
#[tauri::command(async)]
pub async fn set_session_provider(
    state: State<'_, AppState>,
    provider: Option<String>,
    model: Option<String>,
) -> Result<SessionEpochDto, String> {
    let state_owned = state.clone_handle();
    let switched = tauri::async_runtime::spawn_blocking(move || {
        set_session_provider_state(&state_owned, provider, model)
    })
    .await
    .map_err(|e| format!("prepare task failed: {e}"))??;
    Ok(SessionEpochDto {
        request_id: switched.request_id,
        session: switched.info,
    })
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

/// One coalesced chunk handed to the event sink.
#[derive(Debug)]
enum StreamChunk {
    Answer(String),
    Reasoning(String),
}

/// State accumulated while draining a provider event stream.
#[derive(Debug, Default)]
struct DrainedStream {
    /// Full answer text (partial on failure: the UI keeps what it received,
    /// the turn is not stored as successful).
    answer: String,
    usage: Option<UsageDto>,
    /// Failure reported by the stream itself (error item or idle timeout).
    failure: Option<String>,
    /// True when the idle watchdog stopped the stream.
    timed_out: bool,
}

async fn run_stream(
    app: AppHandle,
    state: AppState,
    request_id: String,
    client: wit_core::ProviderClient,
    req: wit_core::ChatRequest,
) {
    let (tx, rx) = tokio::sync::mpsc::channel::<wit_core::Result<wit_core::ChatEvent>>(64);
    let stream_task = tauri::async_runtime::spawn(async move { client.stream_chat(req, tx).await });
    // Coalesce deltas and reasoning: flush at most every ~32 ms. Reasoning
    // has its own buffer and event, so it can never leak into the answer.
    let mut drained = drain_stream(rx, |chunk| match chunk {
        StreamChunk::Answer(text) => emit_text(&app, "chat://delta", &request_id, &text),
        StreamChunk::Reasoning(text) => emit_text(&app, "chat://reasoning", &request_id, &text),
    })
    .await;
    if drained.timed_out || drained.failure.is_some() {
        // A silent/errored stream is over for us: stop the task instead of
        // waiting on it (and on its socket) forever.
        stream_task.abort();
        let _ = stream_task.await;
    } else if let Some(message) = stream_task_failure(stream_task.await) {
        // The channel closed (or `Done` arrived) before the task reported
        // its failure: body-timeout, stream-cap and transport errors only
        // surface as the task's `Err`. Never emit `chat://done` over a
        // truncated stream (review: partial answer reported as success).
        // Text and reasoning already streamed stay with the UI.
        drained.failure = Some(message);
    }
    if drained.failure.is_none() && drained.answer.trim().is_empty() {
        // Reasoning-only turns are not an answer: fail so the UI shows why
        // the bubble is empty instead of completing with nothing.
        drained.failure = Some(NO_ANSWER_MESSAGE.to_string());
    }
    if let Some(message) = drained.failure {
        fail_turn(&state, &request_id);
        let _ = app.emit(
            "chat://error",
            ErrorPayload {
                request_id,
                message,
            },
        );
    } else {
        complete_turn(&state, &request_id, drained.answer);
        let _ = app.emit(
            "chat://done",
            DonePayload {
                request_id,
                usage: drained.usage,
                reason: "complete".to_string(),
            },
        );
    }
}

/// Classify the background stream task result.
///
/// Callers must inspect this **before** declaring a turn successful: a
/// provider that fails after its last event returns the error only here.
/// The error type is generic so the classification is testable without a
/// Tauri runtime (`tauri::async_runtime::JoinHandle` yields `tauri::Error`).
fn stream_task_failure<E: std::fmt::Display>(
    result: Result<wit_core::Result<()>, E>,
) -> Option<String> {
    match result {
        Ok(Ok(())) => None,
        Ok(Err(err)) => Some(sanitize_error(&err)),
        Err(join) => Some(format!("chat task failed: {join}")),
    }
}

/// Drain provider events until a terminal event, a channel error, channel
/// close or the idle watchdog; coalesce text emissions and accumulate the
/// answer. Returns the failed/timed-out state; the caller still has to
/// inspect the stream task itself.
async fn drain_stream<F>(
    mut rx: tokio::sync::mpsc::Receiver<wit_core::Result<wit_core::ChatEvent>>,
    mut emit: F,
) -> DrainedStream
where
    F: FnMut(StreamChunk),
{
    let mut drained = DrainedStream::default();
    let mut pending = String::new();
    let mut pending_reasoning = String::new();
    let mut last_flush = tokio::time::Instant::now();
    // Idle watchdog: reset on every provider event, never by our own ticks.
    let mut last_activity = tokio::time::Instant::now();
    loop {
        tokio::select! {
            event = rx.recv() => {
                last_activity = tokio::time::Instant::now();
                match event {
                    Some(Ok(wit_core::ChatEvent::Delta(piece))) => {
                        drained.answer.push_str(&piece);
                        pending.push_str(&piece);
                        if last_flush.elapsed() >= COALESCE_INTERVAL {
                            flush_chunks(&mut emit, &mut pending, &mut pending_reasoning);
                            last_flush = tokio::time::Instant::now();
                        }
                    }
                    Some(Ok(wit_core::ChatEvent::Reasoning(piece))) => {
                        pending_reasoning.push_str(&piece);
                        if last_flush.elapsed() >= COALESCE_INTERVAL {
                            flush_chunks(&mut emit, &mut pending, &mut pending_reasoning);
                            last_flush = tokio::time::Instant::now();
                        }
                    }
                    Some(Ok(wit_core::ChatEvent::Done { usage: done_usage })) => {
                        drained.usage = done_usage.map(|u| UsageDto {
                            input_tokens: u.input_tokens,
                            output_tokens: u.output_tokens,
                        });
                        break;
                    }
                    Some(Err(err)) => {
                        drained.failure = Some(sanitize_error(&err));
                        break;
                    }
                    None => break,
                }
            }
            () = tokio::time::sleep(COALESCE_INTERVAL) => {
                flush_chunks(&mut emit, &mut pending, &mut pending_reasoning);
                last_flush = tokio::time::Instant::now();
                if last_activity.elapsed() >= IDLE_TIMEOUT {
                    drained.timed_out = true;
                    drained.failure = Some(IDLE_TIMEOUT_MESSAGE.to_string());
                    break;
                }
            }
        }
    }
    flush_chunks(&mut emit, &mut pending, &mut pending_reasoning);
    drained
}

/// Flush both coalescing buffers: reasoning and answer travel on separate
/// chunks and are never mixed.
fn flush_chunks<F: FnMut(StreamChunk)>(emit: &mut F, answer: &mut String, reasoning: &mut String) {
    if !answer.is_empty() {
        emit(StreamChunk::Answer(std::mem::take(answer)));
    }
    if !reasoning.is_empty() {
        emit(StreamChunk::Reasoning(std::mem::take(reasoning)));
    }
}

/// Emit a non-empty text payload for `event_name`.
fn emit_text(app: &AppHandle, event_name: &str, request_id: &str, text: &str) {
    if text.is_empty() {
        return;
    }
    let _ = app.emit(
        event_name,
        TextPayload {
            request_id: request_id.to_string(),
            text: text.to_string(),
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
    fn session_responses_serialize_request_id_and_session_fields() {
        let dto = SessionEpochDto {
            request_id: "7".to_string(),
            session: SessionInfo {
                provider: "a".to_string(),
                model: "m".to_string(),
                files: 2,
                total_bytes: 12,
                estimated_tokens: 4,
                truncated: false,
                context_revision: Some("7".to_string()),
            },
        };
        let value = serde_json::to_value(&dto).expect("serializes");
        assert_eq!(value["requestId"], "7");
        assert_eq!(value["provider"], "a");
        assert_eq!(value["totalBytes"], 12);
        assert_eq!(value["estimatedTokens"], 4);
        assert!(value.get("session").is_none(), "{value}");
    }

    #[test]
    fn stream_task_failure_classifies_every_outcome() {
        assert_eq!(
            stream_task_failure(Ok::<wit_core::Result<()>, wit_core::WitError>(Ok(()))),
            None
        );
        assert_eq!(
            stream_task_failure(Ok::<wit_core::Result<()>, wit_core::WitError>(Err(
                wit_core::WitError::Provider("body read timed out".to_string())
            ))),
            Some("provider error: body read timed out".to_string())
        );
        // A join failure (panic/abort) is never a success either.
        let join = stream_task_failure(Err::<wit_core::Result<()>, _>(
            wit_core::WitError::Provider("task panicked".to_string()),
        ));
        assert_eq!(
            join.as_deref(),
            Some("chat task failed: provider error: task panicked")
        );
    }

    #[tokio::test]
    async fn stream_that_emits_text_then_fails_is_not_reported_as_success() {
        let (tx, rx) = tokio::sync::mpsc::channel::<wit_core::Result<wit_core::ChatEvent>>(8);
        let stream_task = tokio::spawn(async move {
            tx.send(Ok(wit_core::ChatEvent::Delta("partial ".to_string())))
                .await
                .expect("receiver stays open");
            tx.send(Ok(wit_core::ChatEvent::Delta("answer".to_string())))
                .await
                .expect("receiver stays open");
            drop(tx);
            // Adapters report body-timeout/stream-cap/transport failures only
            // as the task result, after the last streamed event.
            Err::<(), wit_core::WitError>(wit_core::WitError::Provider(
                "body read timed out".to_string(),
            ))
        });
        let mut emitted = Vec::new();
        let mut drained = drain_stream(rx, |chunk| match chunk {
            StreamChunk::Answer(text) => emitted.push(text),
            StreamChunk::Reasoning(text) => emitted.push(format!("reasoning:{text}")),
        })
        .await;
        // Partial text is kept and was already streamed to the UI.
        assert_eq!(drained.answer, "partial answer");
        assert_eq!(emitted.concat(), "partial answer");
        assert!(
            drained.failure.is_none(),
            "a closed channel is not an error item"
        );
        // Inspecting the task result (the old code dropped it) must turn the
        // turn into an error instead of `chat://done`.
        drained.failure = stream_task_failure(stream_task.await);
        assert_eq!(
            drained.failure.as_deref(),
            Some("provider error: body read timed out")
        );
    }

    #[tokio::test]
    async fn reasoning_never_enters_the_answer_or_usage_payload() {
        let (tx, rx) = tokio::sync::mpsc::channel::<wit_core::Result<wit_core::ChatEvent>>(8);
        tx.send(Ok(wit_core::ChatEvent::Reasoning("thinking".to_string())))
            .await
            .expect("receiver stays open");
        tx.send(Ok(wit_core::ChatEvent::Delta("answer".to_string())))
            .await
            .expect("receiver stays open");
        tx.send(Ok(wit_core::ChatEvent::Done {
            usage: Some(wit_core::Usage {
                input_tokens: Some(3),
                output_tokens: None,
            }),
        }))
        .await
        .expect("receiver stays open");
        let mut chunks = Vec::new();
        let drained = drain_stream(rx, |chunk| chunks.push(chunk)).await;
        assert_eq!(drained.answer, "answer");
        assert!(drained.failure.is_none());
        assert_eq!(drained.usage.as_ref().and_then(|u| u.input_tokens), Some(3));
        assert!(
            drained
                .usage
                .as_ref()
                .is_some_and(|u| u.output_tokens.is_none())
        );
        assert!(
            chunks
                .iter()
                .any(|c| matches!(c, StreamChunk::Reasoning(t) if t == "thinking"))
        );
        assert!(
            chunks
                .iter()
                .any(|c| matches!(c, StreamChunk::Answer(t) if t == "answer"))
        );
        // Reasoning is never part of the accumulated answer.
        assert!(!drained.answer.contains("thinking"));
    }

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
