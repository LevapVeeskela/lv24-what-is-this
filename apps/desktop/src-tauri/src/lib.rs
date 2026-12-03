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

/// Payload for `app://request`: a new selection replaces the session. The
/// bundle is prepared lazily by the frontend (`prepare_session`), never
/// synchronously in the single-instance callback, so the window never
/// stalls on a walk/assemble.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct RequestPayload {
    paths: Vec<std::path::PathBuf>,
    provider: Option<String>,
    model: Option<String>,
    summary: Option<state::SessionInfo>,
    /// Backend session-replacement epoch (decimal string). The frontend
    /// echoes it to `prepare_session` so a stale prepare is rejected, and
    /// compares it with the prepare response id to discard stale results.
    request_id: Option<String>,
}

/// Payload for `app://second-instance`: raw args for diagnostics only.
#[derive(Debug, Clone, Serialize)]
struct SecondInstancePayload {
    args: Vec<String>,
    cwd: String,
}

/// Payload for `app://error`: app-level failures (e.g. an invalid request
/// file). Distinct from `chat://error`, which always carries the turn's
/// `requestId`.
#[derive(Debug, Clone, Serialize)]
struct AppErrorPayload {
    message: String,
}

/// Apply a launch request: route to settings/setup or store the selection
/// (replacing the session and cancelling any stream) and notify the
/// frontend. Never walks files here: the frontend prepares the bundle
/// asynchronously after receiving `app://request`.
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
            // New request replaces the session and cancels the stream. The
            // requested provider is stored synchronously (no file IO) so a
            // cold start exposes it via `get_state`; the bundle itself is
            // prepared by the frontend via `prepare_session` so this
            // callback stays fast and the window never stalls. The returned
            // epoch lets the frontend reject a prepare overtaken by this
            // replacement.
            let request_id =
                match state::apply_launch_selection(&app_state, paths.clone(), provider.clone()) {
                    Ok(epoch) => Some(epoch),
                    Err(err) => {
                        eprintln!("launch selection failed for request: {err}");
                        None
                    }
                };
            let _ = app.emit(
                "app://request",
                RequestPayload {
                    paths,
                    provider,
                    model: None,
                    summary: None,
                    request_id,
                },
            );
        }
    }
}

fn app_state_provider_count(app_state: &state::AppState) -> usize {
    state::chat_snapshot(app_state)
        .map(|(config, _, _)| config.providers.len())
        .unwrap_or(0)
}

/// Read, delete and apply a request file. Failures are swallowed: a bad
/// file must never prevent startup or crash the running instance. An
/// invalid file surfaces as a visible app-level error, never as
/// `chat://error` with an empty id.
fn handle_request_file(app: &AppHandle, path: &std::path::Path) {
    match request::read_and_delete(path) {
        Ok(req) => apply_request(app, req),
        Err(err) => {
            eprintln!("ignoring invalid request file {}: {err}", path.display());
            let _ = app.emit(
                "app://error",
                AppErrorPayload {
                    message: state::sanitize_error(&err),
                },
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

fn apply_startup_title(app: &AppHandle) {
    let Some(app_state) = app.try_state::<state::AppState>() else {
        return;
    };
    // Cheap lock-only lookup: no keychain, no shell probe, no snapshot.
    let locale = state::current_locale(&app_state);
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.set_title(&state::window_title_for(&locale));
    }
}

/// Restrict navigation to the bundled UI and the exact configured Vite
/// development origin. Model-generated links cannot replace the WebView.
fn allowed_navigation(url: &tauri::Url, dev: bool) -> bool {
    if !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    match (url.scheme(), url.host_str(), url.port()) {
        ("tauri", Some("localhost"), None) => true,
        ("http" | "https", Some("tauri.localhost"), None) => true,
        ("http", Some("localhost"), Some(1420)) if dev => true,
        _ => false,
    }
}

/// Entry point for the desktop binary.
pub fn run() {
    // Startup request first: `--request-file <path>` is applied after the
    // window exists (stored as pending state + session paths; the frontend
    // picks it up through `get_state`, and later instances via events).
    let startup_args: Vec<String> = std::env::args().collect();
    let startup_request = request::parse_request_file_arg(&startup_args);

    // Infallible: discovery/load failures degrade (defaults + `load_error`)
    // instead of falling back to a `.`-rooted config.
    let app_state = state::AppState::load();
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
        .plugin(
            tauri::plugin::Builder::<_, ()>::new("navigation-guard")
                .on_navigation(|_, url| allowed_navigation(url, tauri::is_dev()))
                .build(),
        )
        .manage(app_state)
        .manage(commands::mcp::McpRuntime::default())
        .manage(commands::agent::AgentRuntime::default())
        .manage(commands::voice::VoiceRuntime::default())
        .manage(commands::update::UpdateRuntime::default())
        .setup(move |app| {
            apply_startup_title(app.handle());
            if let Some(path) = startup_request {
                handle_request_file(app.handle(), &path);
            }
            // Notify-only check after the window exists; it never blocks
            // startup and stays silent when updates are disabled or fresh.
            commands::update::spawn_launch_check(app.handle().clone());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::state::get_state,
            commands::mcp::mcp_get,
            commands::mcp::mcp_save,
            commands::mcp::mcp_install,
            commands::mcp::mcp_restore_defaults,
            commands::mcp::mcp_probe,
            commands::mcp::mcp_call,
            commands::mcp::mcp_begin_state_call,
            commands::mcp::mcp_resume_state_call,
            commands::mcp::mcp_discard_state_call,
            commands::mcp::mcp_begin_task_call,
            commands::mcp::mcp_poll_task,
            commands::mcp::mcp_update_task,
            commands::mcp::mcp_cancel_task,
            commands::mcp::mcp_discard_task,
            commands::mcp::mcp_oauth_discover,
            commands::mcp::mcp_oauth_configure,
            commands::mcp::mcp_oauth_login,
            commands::mcp::mcp_oauth_cancel,
            commands::mcp::mcp_oauth_status,
            commands::mcp::mcp_oauth_logout,
            commands::agent::agent_start,
            commands::agent::agent_decide,
            commands::voice::voice_get,
            commands::voice::voice_engine_status,
            commands::voice::voice_engine_install,
            commands::voice::voice_engine_start,
            commands::voice::voice_engine_stop,
            commands::voice::voice_health,
            commands::voice::voice_save,
            commands::voice::voice_transcribe,
            commands::voice::voice_cancel,
            commands::state::save_settings,
            commands::providers::save_provider,
            commands::providers::remove_provider,
            commands::providers::set_default_provider,
            commands::providers::test_provider,
            commands::providers::list_models,
            commands::providers::discover_local_providers,
            commands::settings::install_menu,
            commands::settings::uninstall_menu,
            commands::setup::list_presets,
            commands::setup::setup_complete,
            commands::chat::chat_start,
            commands::chat::chat_cancel,
            commands::chat::new_chat,
            commands::chat::prepare_session,
            commands::chat::get_context_files,
            commands::chat::edit_context,
            commands::chat::set_session_provider,
            commands::turn::chat_pop_turn,
            commands::providers::preview_models,
            commands::update::update_check,
            commands::update::update_status,
            commands::update::update_apply,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod navigation_tests {
    use super::allowed_navigation;
    use tauri::Url;

    #[test]
    fn only_bundled_and_exact_dev_origins_are_allowed() {
        for local in [
            "tauri://localhost/",
            "http://tauri.localhost/index.html",
            "https://tauri.localhost/",
        ] {
            assert!(allowed_navigation(&Url::parse(local).unwrap(), false));
        }
        let dev = Url::parse("http://localhost:1420/").unwrap();
        assert!(allowed_navigation(&dev, true));
        assert!(!allowed_navigation(&dev, false));
        for remote in [
            "https://example.com",
            "http://localhost:1421",
            "http://tauri.localhost.example.com",
            "http://tauri.localhost:8080",
            "file:///C:/Windows",
            "javascript:alert(1)",
            "http://user@tauri.localhost/",
        ] {
            assert!(
                !allowed_navigation(&Url::parse(remote).unwrap(), true),
                "{remote}"
            );
        }
    }
}
