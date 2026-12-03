//! MCP server over stdio: `wit_ask`, `wit_list_providers`, `wit_list_models`
//! and `wit_context_preview`.
//!
//! [`run`] validates the config, then serves the tools with rmcp
//! (`#[tool_router]` and `#[tool_handler]`, `ServiceExt::serve(stdio())`,
//! `waiting()`). Stdout carries only JSON-RPC; diagnostics go to stderr via
//! `tracing` (no subscriber is installed here, so events are dropped unless
//! the embedding binary installs one on stderr).

#![forbid(unsafe_code)]

use std::sync::Arc;

use rmcp::{
    ErrorData, RoleServer, ServerHandler, ServiceExt,
    handler::server::wrapper::Parameters,
    model::{
        CallToolResult, InitializeRequestParams, InitializeResult, JsonObject,
        ProgressNotificationParam, ProtocolVersion,
    },
    service::RequestContext,
    tool, tool_handler, tool_router,
    transport::io::stdio,
};
use wit_core::{AppPaths, Config};

use crate::tools::{self, AskParams, ListModelsParams, ListProvidersParams, PreviewParams};

/// Shared state for the MCP tools: resolved paths and merged config.
#[derive(Debug, Clone)]
pub struct AppContext {
    /// Resolved application paths (config file, cache dir).
    pub paths: AppPaths,
    /// Merged (user file + project overlay) configuration.
    pub config: Config,
}

/// The MCP server: four read-only tools over [`AppContext`].
#[derive(Debug, Clone)]
struct WitMcp {
    app: Arc<AppContext>,
    modern_only: bool,
}

#[tool_router]
impl WitMcp {
    /// Ask a question about the selected files or directories.
    #[tool(
        name = "wit_ask",
        description = "Ask a question about the selected files or directories.",
        output_schema = ask_schema()
    )]
    async fn ask(
        &self,
        Parameters(params): Parameters<AskParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, String> {
        progress(&context, 0.0, 2.0, "Preparing context").await;
        let work = tools::ask_tool(&self.app, params, || async {
            progress(&context, 1.0, 2.0, "Context prepared").await;
        });
        let result = tokio::select! {
            biased;
            _ = context.ct.cancelled() => return Err("request cancelled".into()),
            result = work => structured(result?)?,
        };
        if context.ct.is_cancelled() {
            return Err("request cancelled".into());
        }
        progress(&context, 2.0, 2.0, "Complete").await;
        Ok(result)
    }

    /// List configured providers with their key state (never key values).
    #[tool(
        name = "wit_list_providers",
        description = "List configured providers and their key state."
    )]
    async fn list_providers(
        &self,
        Parameters(_params): Parameters<ListProvidersParams>,
    ) -> Result<String, String> {
        let app = Arc::clone(&self.app);
        tools::blocking_job(move || tools::list_providers_tool(&app)).await
    }

    /// List model ids for one provider (cache first, live fetch on miss).
    #[tool(
        name = "wit_list_models",
        description = "List cached model ids for a provider, refetching from the network on miss or with refresh."
    )]
    async fn list_models(
        &self,
        Parameters(params): Parameters<ListModelsParams>,
    ) -> Result<String, String> {
        tools::list_models_tool(&self.app, params).await
    }

    /// Preview the context for the selected paths (never file contents).
    #[tool(
        name = "wit_context_preview",
        description = "Preview the context for the selected paths: per-file include/skip reasons, without file contents.",
        output_schema = preview_schema()
    )]
    async fn context_preview(
        &self,
        Parameters(params): Parameters<PreviewParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, String> {
        progress(&context, 0.0, 1.0, "Preparing context").await;
        let app = Arc::clone(&self.app);
        let work = tools::blocking_job_cancellable(move |cancelled| {
            tools::context_preview_cancellable(&app, params, cancelled)
        });
        let result = tokio::select! {
            biased;
            _ = context.ct.cancelled() => return Err("request cancelled".into()),
            result = work => structured(result?)?,
        };
        if context.ct.is_cancelled() {
            return Err("request cancelled".into());
        }
        progress(&context, 1.0, 1.0, "Complete").await;
        Ok(result)
    }
}

#[tool_handler]
impl ServerHandler for WitMcp {
    async fn call_tool(
        &self,
        request: rmcp::model::CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<rmcp::model::CallToolResponse, ErrorData> {
        if request.input_responses.is_some() || request.request_state.is_some() {
            return Err(ErrorData::invalid_params(
                "unexpected continuation for a complete-only tool",
                None,
            ));
        }
        let tcc = rmcp::handler::server::tool::ToolCallContext::new(self, request, context);
        Self::tool_router().call(tcc).await
    }
    fn supported_protocol_versions(&self) -> std::borrow::Cow<'static, [ProtocolVersion]> {
        if self.modern_only {
            std::borrow::Cow::Owned(vec![ProtocolVersion::V_2026_07_28])
        } else {
            std::borrow::Cow::Borrowed(ProtocolVersion::KNOWN_VERSIONS)
        }
    }
    async fn initialize(
        &self,
        request: InitializeRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<InitializeResult, ErrorData> {
        if self.modern_only {
            return Err(ErrorData::unsupported_protocol_version(
                request.protocol_version,
                &[ProtocolVersion::V_2026_07_28],
            ));
        }
        context.peer.set_peer_info(request.clone());
        self.negotiate_initialize(&request)
    }
}

async fn progress(context: &RequestContext<RoleServer>, value: f64, total: f64, message: &str) {
    if context.ct.is_cancelled() {
        return;
    }
    if let Some(token) = context.meta.get_progress_token() {
        // Progress is advisory and carries no paths, contents or model output.
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            context.peer.notify_progress(
                ProgressNotificationParam::new(token, value)
                    .with_total(total)
                    .with_message(message),
            ),
        )
        .await;
    }
}

fn context_schema(preview: bool) -> serde_json::Value {
    use serde_json::json;
    let uint = json!({"type":"integer","minimum":0});
    let mut properties = json!({
        "files":{"type":"array","items":{"type":"object",
            "required":["path","bytes","included_bytes","status"],
            "properties":{"path":{"type":"string"},"bytes":uint,"included_bytes":uint,
                "status":{"oneOf":[{"enum":["included","truncated"]},
                    {"type":"object","required":["skipped"],"properties":{"skipped":{"enum":[
                        "binary","too_large","secret","ignored","symlink","unreadable","budget","too_many_files"
                    ]}},"additionalProperties":false}]}},
            "additionalProperties":false}},
        "total_bytes":uint,"estimated_tokens":uint,"truncated":{"type":"boolean"}
    });
    let mut required = vec!["files", "total_bytes", "estimated_tokens", "truncated"];
    if preview {
        properties["tree"] = json!({"type":"string"});
        properties["roots"] = json!({"type":"array","items":{"type":"object",
            "required":["name","kind","files"],"properties":{
                "name":{"type":"string"},"kind":{"type":"string"},"files":uint},
            "additionalProperties":false}});
        required.extend(["tree", "roots"]);
    }
    json!({"type":"object","required":required,"properties":properties,"additionalProperties":false})
}

fn ask_schema() -> Arc<JsonObject> {
    let value = serde_json::json!({"type":"object",
        "required":["answer","provider","model","usage","context"],
        "properties":{"answer":{"type":"string"},"provider":{"type":"string"},"model":{"type":"string"},
            "usage":{"type":"object","required":["input_tokens","output_tokens"],
                "properties":{"input_tokens":{"type":["integer","null"],"minimum":0},
                    "output_tokens":{"type":["integer","null"],"minimum":0}},
                "additionalProperties":false},"context":context_schema(false)},
        "additionalProperties":false});
    Arc::new(value.as_object().expect("object schema").clone())
}

fn preview_schema() -> Arc<JsonObject> {
    Arc::new(
        context_schema(true)
            .as_object()
            .expect("object schema")
            .clone(),
    )
}

/// Preserve the legacy JSON text block and add its structured equivalent.
fn structured(text: String) -> Result<CallToolResult, String> {
    let value: serde_json::Value = serde_json::from_str(&text)
        .map_err(|_| "internal tool result serialization failed".to_string())?;
    Ok(CallToolResult::structured(value))
}

/// Serve the MCP server over stdio until the client disconnects.
///
/// Validates the config first (fail fast, before any JSON-RPC is written).
/// Stdout carries only JSON-RPC; nothing else may be printed in this mode.
pub async fn run(app: AppContext) -> anyhow::Result<()> {
    run_with_mode(app, false).await
}

/// Explicit modern-only mode; the default preserves SDK dual-era negotiation.
pub async fn run_modern(app: AppContext) -> anyhow::Result<()> {
    run_with_mode(app, true).await
}

async fn run_with_mode(app: AppContext, modern_only: bool) -> anyhow::Result<()> {
    app.config
        .validate()
        .map_err(|err| anyhow::anyhow!("invalid config: {err}"))?;
    let server = WitMcp {
        app: Arc::new(app),
        modern_only,
    };
    let (read, write) = stdio();
    let transport =
        rmcp::transport::async_rw::AsyncRwTransport::<RoleServer, _, _>::new(read, write);
    let transport = if modern_only {
        transport.with_max_line_length(1024 * 1024)
    } else {
        transport
    };
    let service = server
        .serve(transport)
        .await
        .map_err(|err| anyhow::anyhow!("mcp serve failed: {err}"))?;
    service
        .waiting()
        .await
        .map_err(|err| anyhow::anyhow!("mcp service failed: {err}"))?;
    Ok(())
}
