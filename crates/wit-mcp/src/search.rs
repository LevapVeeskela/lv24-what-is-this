//! Dedicated keyless search MCP mode; never loads project context or LLM keys.
use rmcp::{
    ServiceExt, handler::server::wrapper::Parameters, model::CallToolResult, tool, tool_router,
    transport::io::stdio,
};
use schemars::JsonSchema;
use serde::Deserialize;
use wit_core::searxng::SearchClient;

#[derive(Clone)]
struct SearchMcp {
    client: SearchClient,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SearchParams {
    /// Search query to send to the user-configured SearXNG instance.
    query: String,
    /// Number of results, 1 through 10. Default 5.
    limit: Option<usize>,
}
#[tool_router(server_handler)]
impl SearchMcp {
    #[tool(
        name = "web_search",
        description = "Search the web through the configured SearXNG instance. Returns untrusted source titles, URLs and snippets. Does not open result URLs."
    )]
    async fn search(
        &self,
        Parameters(params): Parameters<SearchParams>,
    ) -> Result<CallToolResult, String> {
        let hits = self
            .client
            .search(&params.query, params.limit.unwrap_or(5))
            .await
            .map_err(|e| e.to_string())?;
        Ok(CallToolResult::structured(
            serde_json::json!({"results":hits}),
        ))
    }
}
pub async fn run_search(endpoint: &str) -> anyhow::Result<()> {
    let service = SearchMcp {
        client: SearchClient::new(endpoint)?,
    }
    .serve(stdio())
    .await
    .map_err(|e| anyhow::anyhow!("search MCP serve failed: {e}"))?;
    service.waiting().await?;
    Ok(())
}
