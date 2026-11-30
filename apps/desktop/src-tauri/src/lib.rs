//! Desktop backend: shared state, launch-request handling and Tauri
//! commands. The webview gets exactly one capability
//! (`core:event:default`); every file, provider and keychain access runs
//! here in Rust. No secrets cross into the webview.

#![forbid(unsafe_code)]

pub mod commands;
pub mod request;
pub mod state;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

/// Payload for `app://request`: a new selection replaces the session.
#[derive(Debug, Clone, Serialize)]
struct RequestPayload {
    paths: Vec<std::path::PathBuf>,
    provider: Option<String>,
    model: Option<String>,
    summary: Option<state::SessionInfo>,
}

/// Payload for `app://second-instance`: raw args for diagnostics only.
#[derive(Debug, Clone, Serialize)]
struct SecondInstancePayload {
    args: Vec<String>,
    cwd: String,
}

/// Apply a launch request: route to settings/setup or store the selection
/// (replacing the session and cancelling any stream) and notify the
/// frontend.
fn apply_request(app: &AppHandle, req: wit_contract::request::LaunchRequest) {
    let Some(app_state) = app.try_state::<state::AppState>() else {
        return;
    };
    let provider_count = app_state_provider_count(&app_state);
    match request::decide_request(&req, provider_count) {
        request::RequestDecision::OpenSettings => {
            let _ = state::set_pending_view(&app_state, state::PendingView::Settings);
            let _ = app.emit("app://open-settings", ());
        }
        request::RequestDecision::OpenSetup => {
            let _ = state::set_pending_view(&app_state, state::PendingView::Setup);
            let _ = app.emit("app://open-setup", ());
        }
        request::RequestDecision::OpenChat { paths, provider } => {
            // New request replaces the session and cancels the stream.
            // Prepare the bundle at once so the frontend gets the summary
            // with the event; on failure still replace the paths and let the
            // frontend retry the prepare (surfacing the error inline).
            match state::prepare_session(&app_state, paths.clone(), provider.clone(), None) {
                Ok(info) => {
                    let _ = app.emit(
                        "app://request",
                        RequestPayload {
                            paths,
                            provider,
                            model: Some(info.model.clone()),
                            summary: Some(info),
                        },
                    );
                }
                Err(err) => {
                    eprintln!("prepare_session failed for request: {err}");
                    let _ = state::replace_session(&app_state, paths.clone());
                    let _ = app.emit(
                        "app://request",
                        RequestPayload {
                            paths,
                            provider,
                            model: None,
                            summary: None,
                        },
                    );
                }
            }
        }
    }
}

fn app_state_provider_count(app_state: &state::AppState) -> usize {
    state::chat_snapshot(app_state)
        .map(|(config, _, _)| config.providers.len())
        .unwrap_or(0)
}

/// Read, delete and apply a request file. Failures are swallowed: a bad
/// file must never prevent startup or crash the running instance.
fn handle_request_file(app: &AppHandle, path: &std::path::Path) {
    match request::read_and_delete(path) {
        Ok(req) => apply_request(app, req),
        Err(err) => {
            eprintln!("ignoring invalid request file {}: {err}", path.display());
            let _ = app.emit(
                "chat://error",
                serde_json::json!({
                    "requestId": "",
                    "message": state::sanitize_error(&err),
                }),
            );
        }
    }
}

fn focus_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

/// Entry point for the desktop binary.
pub fn run() {
    // Startup request first: `--request-file <path>` is applied after the
    // window exists (stored as pending state + session paths; the frontend
    // picks it up through `get_state`, and later instances via events).
    let startup_args: Vec<String> = std::env::args().collect();
    let startup_request = request::parse_request_file_arg(&startup_args);

    let app_state = match state::AppState::load() {
        Ok(loaded) => loaded,
        Err(err) => {
            eprintln!("config load failed, starting with defaults: {err}");
            state::AppState::load_fallback()
        }
    };
    let mut builder = tauri::Builder::default();

    #[cfg(desktop)]
    {
        // Single-instance MUST be registered first: it wins the race so a
        // second launch forwards its args and exits.
        builder = builder.plugin(tauri_plugin_single_instance::init(
            |app: &AppHandle, args: Vec<String>, cwd: String| {
                focus_main_window(app);
                if let Some(path) = request::parse_request_file_arg(&args) {
                    handle_request_file(app, &path);
                } else {
                    let _ = app.emit("app://second-instance", SecondInstancePayload { args, cwd });
                }
            },
        ));
    }

    builder
        .manage(app_state)
        .setup(move |app| {
            if let Some(path) = startup_request {
                handle_request_file(app.handle(), &path);
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::state::get_state,
            commands::state::save_settings,
            commands::providers::save_provider,
            commands::providers::remove_provider,
            commands::providers::set_default_provider,
            commands::providers::test_provider,
            commands::providers::list_models,
            commands::chat::chat_start,
            commands::chat::chat_cancel,
            commands::chat::prepare_session,
            commands::chat::set_session_provider,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
