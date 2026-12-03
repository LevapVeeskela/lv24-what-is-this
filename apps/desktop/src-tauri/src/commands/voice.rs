//! Voice input is opt-in and loopback only. Never write audio to disk.
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use std::sync::Mutex;
use tauri::State;
use tokio::sync::oneshot;
use wit_core::{
    AppPaths,
    managed_voice::{self, EngineStatus, VoiceWorker},
    voice::{MAX_AUDIO, VoiceConfig, transcribe},
};
#[derive(Default)]
pub struct VoiceRuntime {
    operation: tokio::sync::Mutex<()>,
    pending: Mutex<Pending>,
    worker: tokio::sync::Mutex<Option<VoiceWorker>>,
}
#[derive(Default)]
struct Pending {
    active: Option<(String, oneshot::Sender<()>)>,
    cancelled: std::collections::VecDeque<String>,
}
struct Guard<'a> {
    runtime: &'a VoiceRuntime,
    id: &'a str,
}
impl Drop for Guard<'_> {
    fn drop(&mut self) {
        if let Ok(mut pending) = self.runtime.pending.lock()
            && pending.active.as_ref().is_some_and(|(id, _)| id == self.id)
        {
            pending.active.take();
        }
    }
}
fn paths() -> Result<AppPaths, String> {
    AppPaths::discover().map_err(|e| e.to_string())
}
#[tauri::command(async)]
pub async fn voice_get() -> Result<VoiceConfig, String> {
    VoiceConfig::load(&paths()?).map_err(|e| e.to_string())
}
#[tauri::command(async)]
pub async fn voice_save(
    runtime: State<'_, VoiceRuntime>,
    config: VoiceConfig,
    expected: VoiceConfig,
) -> Result<VoiceConfig, String> {
    let _operation = runtime
        .operation
        .try_lock()
        .map_err(|_| "Voice operation in progress".to_owned())?;
    let paths = paths()?;
    if VoiceConfig::load(&paths).map_err(|e| e.to_string())? != expected {
        return Err("Voice configuration changed; reopen settings".into());
    }
    if (!config.enabled || !config.managed)
        && let Some(worker) = runtime.worker.lock().await.take()
    {
        worker.stop().await.map_err(|e| e.to_string())?;
    }
    config.save(&paths).map_err(|e| e.to_string())?;
    Ok(config)
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Recording {
    request_id: String,
    audio_base64: String,
    mime: String,
    expected: VoiceConfig,
}
#[tauri::command(async)]
pub async fn voice_transcribe(
    runtime: State<'_, VoiceRuntime>,
    recording: Recording,
) -> Result<String, String> {
    let _operation = runtime
        .operation
        .try_lock()
        .map_err(|_| "Voice operation in progress".to_owned())?;
    if recording.request_id.is_empty()
        || recording.request_id.len() > 128
        || recording.audio_base64.len() > MAX_AUDIO.div_ceil(3) * 4
    {
        return Err("Invalid or oversized audio recording".into());
    }
    let config = VoiceConfig::load(&paths()?).map_err(|e| e.to_string())?;
    if config != recording.expected || !config.enabled {
        return Err("Voice settings changed or disabled; record again".into());
    }
    let audio = STANDARD
        .decode(recording.audio_base64)
        .map_err(|_| "Invalid audio encoding".to_owned())?;
    if audio.len() > MAX_AUDIO {
        return Err("Audio recording exceeds limit".into());
    }
    let (tx, rx) = oneshot::channel();
    register_request(&runtime, &recording.request_id, tx)?;
    let _guard = Guard {
        runtime: &runtime,
        id: &recording.request_id,
    };
    if config.managed {
        let mut slot = runtime.worker.lock().await;
        let worker = slot.take().ok_or("Start the managed voice engine first")?;
        let (worker, text) = tokio::select! {
            biased;
            _=rx=>return Err("Voice transcription cancelled".into()),
            result=worker.transcribe(&config,&audio,&recording.mime)=>result.map_err(|e|e.to_string())?,
        };
        *slot = Some(worker);
        return Ok(text);
    }
    tokio::select! {
        biased;
        _=rx=>Err("Voice transcription cancelled".into()),
        result=transcribe(&config,&audio,&recording.mime)=>result.map_err(|e|e.to_string()),
    }
}
#[tauri::command(async)]
pub async fn voice_cancel(
    runtime: State<'_, VoiceRuntime>,
    request_id: String,
) -> Result<(), String> {
    let mut pending = runtime
        .pending
        .lock()
        .map_err(|_| "Voice state unavailable".to_owned())?;
    if request_id.is_empty() || request_id.len() > 128 {
        return Err("Invalid voice request id".into());
    }
    if pending
        .active
        .as_ref()
        .is_some_and(|(id, _)| id == &request_id)
        && let Some((_, tx)) = pending.active.take()
    {
        let _ = tx.send(());
    } else {
        if pending.cancelled.len() >= 32 {
            pending.cancelled.pop_front();
        }
        pending.cancelled.push_back(request_id);
    }
    Ok(())
}

/// Explicit readiness check uses the saved endpoint and uploads no audio.
#[tauri::command(async)]
pub async fn voice_health(
    runtime: State<'_, VoiceRuntime>,
    expected: VoiceConfig,
) -> Result<wit_core::voice::VoiceHealth, String> {
    let _operation = runtime
        .operation
        .try_lock()
        .map_err(|_| "Voice operation in progress".to_owned())?;
    let config = VoiceConfig::load(&paths()?).map_err(|e| e.to_string())?;
    if config != expected {
        return Err("Voice settings changed; reopen settings".into());
    }
    if config.managed {
        let mut worker = runtime.worker.lock().await;
        return Ok(worker.as_mut().map(VoiceWorker::health).unwrap_or(
            wit_core::voice::VoiceHealth {
                ready: false,
                model: None,
            },
        ));
    }
    wit_core::voice::health(&config)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command(async)]
pub async fn voice_engine_status(
    runtime: State<'_, VoiceRuntime>,
    expected: VoiceConfig,
) -> Result<EngineStatus, String> {
    let _guard = runtime
        .operation
        .try_lock()
        .map_err(|_| "Voice operation in progress".to_owned())?;
    let paths = paths()?;
    check_engine_config(&paths, &expected)?;
    let mut worker = runtime.worker.lock().await;
    Ok(managed_voice::status(&paths, worker.as_mut()))
}
fn check_engine_config(paths: &AppPaths, expected: &VoiceConfig) -> Result<(), String> {
    let current = VoiceConfig::load(paths).map_err(|e| e.to_string())?;
    if &current != expected || !current.managed {
        return Err("Managed voice settings changed or not selected".into());
    }
    Ok(())
}
#[tauri::command(async)]
pub async fn voice_engine_install(
    runtime: State<'_, VoiceRuntime>,
    expected: VoiceConfig,
    request_id: String,
) -> Result<EngineStatus, String> {
    let _guard = runtime
        .operation
        .try_lock()
        .map_err(|_| "Voice operation in progress".to_owned())?;
    let paths = paths()?;
    check_engine_config(&paths, &expected)?;
    let (tx, rx) = oneshot::channel();
    register_request(&runtime, &request_id, tx)?;
    let _pending = Guard {
        runtime: &runtime,
        id: &request_id,
    };
    tokio::select! {
        biased;
        _=rx=>return Err("Voice preparation cancelled".into()),
        result=managed_voice::install(&paths)=>result.map_err(|e|e.to_string())?,
    }
    check_engine_config(&paths, &expected)?;
    let mut worker = runtime.worker.lock().await;
    Ok(managed_voice::status(&paths, worker.as_mut()))
}
#[tauri::command(async)]
pub async fn voice_engine_start(
    runtime: State<'_, VoiceRuntime>,
    expected: VoiceConfig,
    request_id: String,
) -> Result<EngineStatus, String> {
    let _guard = runtime
        .operation
        .try_lock()
        .map_err(|_| "Voice operation in progress".to_owned())?;
    let paths = paths()?;
    check_engine_config(&paths, &expected)?;
    if !expected.enabled {
        return Err("Enable and save voice settings first".into());
    }
    let mut slot = runtime.worker.lock().await;
    if slot.as_mut().is_some_and(|w| w.health().ready) {
        return Ok(managed_voice::status(&paths, slot.as_mut()));
    }
    slot.take();
    let (tx, rx) = oneshot::channel();
    register_request(&runtime, &request_id, tx)?;
    let _pending = Guard {
        runtime: &runtime,
        id: &request_id,
    };
    let worker = tokio::select! {
        biased;
        _=rx=>return Err("Voice startup cancelled".into()),
        result=VoiceWorker::start(&paths)=>result.map_err(|e|e.to_string())?,
    };
    check_engine_config(&paths, &expected)?;
    *slot = Some(worker);
    Ok(managed_voice::status(&paths, slot.as_mut()))
}
#[tauri::command(async)]
pub async fn voice_engine_stop(
    runtime: State<'_, VoiceRuntime>,
    expected: VoiceConfig,
) -> Result<EngineStatus, String> {
    let _guard = runtime
        .operation
        .try_lock()
        .map_err(|_| "Voice operation in progress".to_owned())?;
    let paths = paths()?;
    check_engine_config(&paths, &expected)?;
    if let Some(worker) = runtime.worker.lock().await.take() {
        worker.stop().await.map_err(|e| e.to_string())?;
    }
    Ok(managed_voice::status(&paths, None))
}

fn register_request(
    runtime: &VoiceRuntime,
    id: &str,
    tx: oneshot::Sender<()>,
) -> Result<(), String> {
    if id.is_empty() || id.len() > 128 {
        return Err("Invalid voice request id".into());
    }
    let mut pending = runtime
        .pending
        .lock()
        .map_err(|_| "Voice state unavailable".to_owned())?;
    if let Some(index) = pending.cancelled.iter().position(|old| old == id) {
        pending.cancelled.remove(index);
        return Err("Voice operation cancelled".into());
    }
    pending.active = Some((id.to_owned(), tx));
    Ok(())
}
