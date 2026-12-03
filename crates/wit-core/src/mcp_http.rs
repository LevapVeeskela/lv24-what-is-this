//! Bounded handshake-era Streamable HTTP MCP. No OAuth, GET SSE,
//! resumptions or implicit retries. Only explicit user-configured endpoints.
use super::{FRAME_CAP, clean, env_name, err};
use crate::Result;
use reqwest::{
    Client, RequestBuilder, Response,
    header::{ACCEPT, CONTENT_TYPE, HeaderValue},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;
use url::{Host, Url};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HttpConfig {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bearer_env: Option<String>,
}
impl HttpConfig {
    pub(crate) fn endpoint(&self) -> Result<Url> {
        if !clean(&self.url, 2048) {
            return Err(err("invalid HTTP endpoint"));
        }
        let url = Url::parse(&self.url).map_err(|_| err("invalid HTTP endpoint"))?;
        let local = match url.host() {
            Some(Host::Ipv4(ip)) => ip.is_loopback(),
            Some(Host::Ipv6(ip)) => ip.is_loopback(),
            _ => false,
        };
        if url.host().is_none()
            || !(url.scheme() == "https" || (url.scheme() == "http" && local))
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(err(
                "HTTP MCP requires HTTPS or literal loopback HTTP; no URL credentials, query or fragment",
            ));
        }
        if self.bearer_env.as_ref().is_some_and(|n| !env_name(n)) {
            return Err(err("invalid bearer environment name"));
        }
        Ok(url)
    }
}
pub(super) struct HttpPeer {
    client: Client,
    url: Url,
    bearer: Option<HeaderValue>,
    session: Option<HeaderValue>,
    version: Option<String>,
}
impl HttpPeer {
    pub(super) fn new(cfg: &HttpConfig) -> Result<Self> {
        let url = cfg.endpoint()?;
        let bearer = cfg
            .bearer_env
            .as_ref()
            .map(|name| {
                let value =
                    std::env::var(name).map_err(|_| err("bearer environment reference missing"))?;
                if value.is_empty() || !clean(&value, 8192) {
                    return Err(err("invalid bearer value"));
                }
                let mut header = HeaderValue::from_str(&format!("Bearer {value}"))
                    .map_err(|_| err("invalid bearer value"))?;
                header.set_sensitive(true);
                Ok(header)
            })
            .transpose()?;
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|_| err("cannot build HTTP MCP client"))?;
        Ok(Self {
            client,
            url,
            bearer,
            session: None,
            version: None,
        })
    }
    pub(super) fn negotiate(&mut self, version: &str) -> Result<()> {
        if !matches!(version, "2025-03-26" | "2025-06-18" | "2025-11-25") {
            return Err(err("unsupported Streamable HTTP protocol revision"));
        }
        self.version = Some(version.to_owned());
        Ok(())
    }
    fn headers(&self, mut request: RequestBuilder) -> RequestBuilder {
        request = request.header(ACCEPT, "application/json, text/event-stream");
        if let Some(value) = &self.bearer {
            request = request.header(reqwest::header::AUTHORIZATION, value.clone());
        }
        if let Some(value) = &self.session {
            request = request.header("Mcp-Session-Id", value.clone());
        }
        if let Some(version) = &self.version {
            request = request.header("MCP-Protocol-Version", version);
        }
        request
    }
    async fn post(&mut self, value: Value) -> Result<Response> {
        let body = serde_json::to_vec(&value)?;
        if body.len() > FRAME_CAP {
            return Err(err("HTTP MCP request too large"));
        }
        let response = self
            .headers(self.client.post(self.url.clone()))
            .header(CONTENT_TYPE, "application/json")
            .body(body)
            .send()
            .await
            .map_err(|_| err("HTTP MCP transport failed"))?;
        if !response.status().is_success() {
            return Err(err(&format!(
                "HTTP MCP status {}",
                response.status().as_u16()
            )));
        }
        if let Some(session) = response.headers().get("Mcp-Session-Id") {
            if session.as_bytes().is_empty()
                || session.as_bytes().len() > 256
                || !session.as_bytes().iter().all(|b| (0x21..=0x7e).contains(b))
            {
                return Err(err("invalid HTTP MCP session ID"));
            }
            if self.version.is_none() && value["method"] == "initialize" {
                self.session = Some(session.clone());
            } else if self.session.as_ref() != Some(session) {
                return Err(err("HTTP MCP session changed"));
            }
        }
        Ok(response)
    }
    pub(super) async fn notify(&mut self, value: Value) -> Result<()> {
        let response = self.post(value).await?;
        if response.status() != reqwest::StatusCode::ACCEPTED {
            return Err(err("HTTP MCP notification was not acknowledged"));
        }
        Ok(())
    }
    pub(super) async fn request(&mut self, id: u64, method: &str, params: Value) -> Result<Value> {
        let mut response = self
            .post(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
            .await?;
        let mime = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_owned();
        if mime == "application/json" {
            let mut bytes = Vec::new();
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|_| err("HTTP MCP read failed"))?
            {
                if bytes.len() + chunk.len() > FRAME_CAP {
                    return Err(err("HTTP MCP response too large"));
                }
                bytes.extend_from_slice(&chunk);
            }
            let value = serde_json::from_slice(&bytes).map_err(|_| err("invalid HTTP MCP JSON"))?;
            return parse_response(value, id)?.ok_or_else(|| err("missing HTTP MCP response"));
        }
        if mime != "text/event-stream" {
            return Err(err("unsupported HTTP MCP response type"));
        }
        let mut decoder = crate::providers::SseDecoder::default();
        let mut total = 0usize;
        let mut count = 0usize;
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| err("HTTP MCP stream failed"))?
        {
            total = total.saturating_add(chunk.len());
            if total > FRAME_CAP {
                return Err(err("HTTP MCP stream too large"));
            }
            for event in decoder.push(&chunk)? {
                count += 1;
                if count > 64 {
                    return Err(err("too many HTTP MCP events"));
                }
                if event.data.is_empty() {
                    continue;
                }
                let value =
                    serde_json::from_str(&event.data).map_err(|_| err("invalid HTTP MCP event"))?;
                if let Some(result) = parse_response(value, id)? {
                    return Ok(result);
                }
            }
        }
        Err(err("HTTP MCP stream ended without a complete response"))
    }
    pub(super) async fn close(&self) {
        if self.session.is_some() {
            // Session termination is best-effort and never retries a tool.
            let _ = tokio::time::timeout(
                Duration::from_secs(1),
                self.headers(self.client.delete(self.url.clone())).send(),
            )
            .await;
        }
    }
}
fn parse_response(msg: Value, id: u64) -> Result<Option<Value>> {
    if msg["jsonrpc"] != "2.0" {
        return Err(err("invalid HTTP MCP JSON-RPC version"));
    }
    if msg.get("method").is_some() {
        if msg.get("id").is_some() {
            return Err(err("HTTP MCP server-initiated requests are unsupported"));
        }
        return Ok(None);
    }
    if msg["id"].as_u64() != Some(id) {
        return Err(err("unexpected HTTP MCP response ID"));
    }
    if msg.get("error").is_some() {
        return Err(err("HTTP MCP protocol error"));
    }
    msg.get("result")
        .cloned()
        .map(Some)
        .ok_or_else(|| err("missing HTTP MCP result"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp_host::{Registry, Server, call_selected_tool, list_tools};
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{body_partial_json, header, method, path},
    };

    fn registry(url: String) -> Registry {
        let mut registry = Registry::default();
        registry.servers.insert(
            "remote".into(),
            Server {
                enabled: true,
                http: Some(HttpConfig {
                    url,
                    bearer_env: None,
                }),
                command: String::new(),
                args: vec![],
                env: vec![],
                cwd: None,
            },
        );
        registry
    }
    fn reply(id: u64, result: Value) -> Value {
        json!({"jsonrpc":"2.0","id":id,"result":result})
    }
    async fn handshake(server: &MockServer) {
        Mock::given(method("POST"))
            .and(path("/mcp"))
            .and(body_partial_json(json!({"method":"initialize","id":1})))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("Mcp-Session-Id", "fixture-session")
                    .set_body_json(reply(
                        1,
                        json!({"protocolVersion":"2025-06-18","capabilities":{"tools":{}}}),
                    )),
            )
            .mount(server)
            .await;
        Mock::given(method("POST"))
            .and(path("/mcp"))
            .and(body_partial_json(
                json!({"method":"notifications/initialized"}),
            ))
            .and(header("mcp-session-id", "fixture-session"))
            .and(header("mcp-protocol-version", "2025-06-18"))
            .respond_with(ResponseTemplate::new(202))
            .mount(server)
            .await;
        Mock::given(method("DELETE"))
            .and(path("/mcp"))
            .and(header("mcp-session-id", "fixture-session"))
            .respond_with(ResponseTemplate::new(200))
            .mount(server)
            .await;
    }
    #[test]
    fn configuration_refuses_mixed_transport_and_unsafe_urls() {
        for url in [
            "http://example.org/mcp",
            "https://user@example.org/mcp",
            "https://example.org/mcp?key=x",
            "https://example.org/mcp#x",
            "file:///mcp",
            "http://localhost/mcp",
        ] {
            assert!(registry(url.into()).validate().is_err(), "{url}");
        }
        let mut r = registry("https://example.org/mcp".into());
        assert!(r.validate().is_ok());
        r.servers
            .get_mut("remote")
            .unwrap()
            .args
            .push("unexpected".into());
        assert!(r.validate().is_err());
    }
    #[tokio::test]
    async fn session_json_discovery_and_sse_call() {
        let server = MockServer::start().await;
        handshake(&server).await;
        let tool = json!({"name":"search","description":"Synthetic search","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true}});
        Mock::given(method("POST"))
            .and(path("/mcp"))
            .and(header("mcp-session-id", "fixture-session"))
            .and(body_partial_json(json!({"method":"tools/list","id":2})))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(reply(2, json!({"tools":[tool]}))),
            )
            .expect(2)
            .mount(&server)
            .await;
        let event = reply(
            3,
            json!({"content":[{"type":"text","text":"fixture result"}]}),
        );
        Mock::given(method("POST")).and(path("/mcp")).and(header("mcp-protocol-version","2025-06-18"))
            .and(body_partial_json(json!({"method":"tools/call","id":3,"params":{"name":"search","arguments":{"q":"fixture"}}})))
            .respond_with(ResponseTemplate::new(200).set_body_raw(format!(": keepalive\r\n\r\ndata: {{\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\",\"params\":{{}}}}\r\n\r\ndata: {event}\r\n\r\n"),"text/event-stream"))
            .expect(1).mount(&server).await;
        let registry = registry(format!("{}/mcp", server.uri()));
        let tools = list_tools(&registry, "remote").await.unwrap();
        assert_eq!(tools.len(), 1);
        assert!(tools[0].read_only);
        let result = call_selected_tool(&registry, "remote", &tools[0], json!({"q":"fixture"}))
            .await
            .unwrap();
        assert_eq!(result["content"][0]["text"], "fixture result");
        server.verify().await;
        let requests = server.received_requests().await.unwrap();
        let accept = requests[0].headers.get("accept").unwrap().to_str().unwrap();
        assert!(accept.contains("application/json") && accept.contains("text/event-stream"));

        assert_eq!(
            requests
                .iter()
                .filter(|r| r.method == wiremock::http::Method::DELETE)
                .count(),
            2
        );
    }
    #[tokio::test]
    async fn redirect_and_unsolicited_request_fail_closed() {
        let server = MockServer::start().await;
        let target = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/mcp"))
            .respond_with(
                ResponseTemplate::new(307)
                    .insert_header("location", format!("{}/mcp", target.uri()).as_str()),
            )
            .expect(1)
            .mount(&server)
            .await;
        assert!(
            list_tools(&registry(format!("{}/mcp", server.uri())), "remote")
                .await
                .is_err()
        );
        server.verify().await;
        assert!(target.received_requests().await.unwrap().is_empty());
        assert!(
            parse_response(
                json!({"jsonrpc":"2.0","id":"request","method":"sampling/createMessage"}),
                2
            )
            .is_err()
        );
        assert!(parse_response(reply(99, json!({})), 2).is_err());
    }
}
