//! Bounded legacy and explicit modern HTTP tool subset. Explicit OAuth context; no GET SSE,
//! resumptions or implicit retries. Only explicit user-configured endpoints.
use super::{FRAME_CAP, clean, env_name, err};
use crate::Result;
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::{
    Client, RequestBuilder, Response,
    header::{ACCEPT, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::time::Duration;
use url::{Host, Url};

const MODERN_VERSION: &str = "2026-07-28";
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HttpProtocol {
    #[default]
    Legacy,
    #[serde(rename = "stateless_2026")]
    Stateless2026,
}
impl HttpProtocol {
    fn is_legacy(&self) -> bool {
        *self == Self::Legacy
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HttpConfig {
    pub url: String,
    #[serde(default, skip_serializing_if = "HttpProtocol::is_legacy")]
    pub protocol: HttpProtocol,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bearer_env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth: Option<crate::mcp_oauth_coordinator::OAuthSettings>,
}
impl HttpConfig {
    pub fn endpoint(&self) -> Result<Url> {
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
        if self.oauth.is_some() && self.bearer_env.is_some() {
            return Err(err(
                "OAuth and bearer environment authentication are mutually exclusive",
            ));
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
    modern: bool,
    tasks: bool,
    forms: bool,
}
impl HttpPeer {
    pub(super) fn new(cfg: &HttpConfig) -> Result<Self> {
        if cfg.oauth.is_some() {
            return Err(err(
                "OAuth authentication requires the explicit token manager",
            ));
        }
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
            .retry(reqwest::retry::never())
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
            version: (cfg.protocol == HttpProtocol::Stateless2026)
                .then(|| MODERN_VERSION.to_owned()),
            modern: cfg.protocol == HttpProtocol::Stateless2026,
            tasks: false,
            forms: false,
        })
    }
    pub(super) async fn new_oauth(
        cfg: &HttpConfig,
        id: &str,
        manager: &crate::mcp_oauth_tokens::TokenManager,
    ) -> Result<Self> {
        let url = cfg.endpoint()?;
        let (binding, origins, _) = cfg
            .oauth
            .as_ref()
            .ok_or_else(|| err("OAuth not configured"))?
            .validated(id, &url)?;
        let token = manager
            .access(&binding, &origins)
            .await?
            .ok_or_else(|| err("MCP OAuth authorization required"))?;
        let mut bearer = HeaderValue::from_str(&format!("Bearer {}", token.expose()))
            .map_err(|_| err("invalid OAuth bearer"))?;
        bearer.set_sensitive(true);
        let client = crate::mcp_oauth_discovery::pinned_client(&url, &origins).await?;
        Ok(Self {
            client,
            url,
            bearer: Some(bearer),
            session: None,
            version: (cfg.protocol == HttpProtocol::Stateless2026)
                .then(|| MODERN_VERSION.to_owned()),
            modern: cfg.protocol == HttpProtocol::Stateless2026,
            tasks: false,
            forms: false,
        })
    }

    pub(super) fn enable_tasks(&mut self) {
        self.tasks = true;
    }
    pub(super) fn enable_forms(&mut self) {
        self.forms = true;
    }
    pub(super) fn modern(&self) -> bool {
        self.modern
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
    async fn post(&mut self, value: Value, mirrored: HeaderMap) -> Result<Response> {
        let body = serde_json::to_vec(&value)?;
        if body.len() > FRAME_CAP {
            return Err(err("HTTP MCP request too large"));
        }
        let mut request = self
            .headers(self.client.post(self.url.clone()))
            .header(CONTENT_TYPE, "application/json");
        if self.modern {
            let method = value["method"]
                .as_str()
                .ok_or_else(|| err("missing modern method"))?;
            request = request.header("Mcp-Method", method);
            if method == "tools/call" {
                let name = value["params"]["name"]
                    .as_str()
                    .ok_or_else(|| err("missing modern tool name"))?;
                request = request
                    .header("Mcp-Name", encode_header(name)?)
                    .headers(mirrored);
            } else if matches!(method, "tasks/get" | "tasks/cancel" | "tasks/update") {
                let id = value["params"]["taskId"]
                    .as_str()
                    .ok_or_else(|| err("missing task id"))?;
                request = request.header("Mcp-Name", encode_header(id)?);
            }
        }
        let response = request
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
            if self.modern {
                return Err(err("unexpected session ID in stateless protocol"));
            }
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
        let response = self.post(value, HeaderMap::new()).await?;
        if response.status() != reqwest::StatusCode::ACCEPTED {
            return Err(err("HTTP MCP notification was not acknowledged"));
        }
        Ok(())
    }
    pub(super) async fn request(&mut self, id: u64, method: &str, params: Value) -> Result<Value> {
        self.request_with_headers(id, method, params, HeaderMap::new())
            .await
    }
    pub(super) async fn request_with_headers(
        &mut self,
        id: u64,
        method: &str,
        params: Value,
        mirrored: HeaderMap,
    ) -> Result<Value> {
        self.request_impl(id, method, params, mirrored, false).await
    }
    pub(super) async fn request_impl(
        &mut self,
        id: u64,
        method: &str,
        mut params: Value,
        mirrored: HeaderMap,
        allow_state: bool,
    ) -> Result<Value> {
        if allow_state && !self.modern {
            return Err(err("continuation requires modern transport"));
        }
        if self.modern {
            if !(matches!(method, "server/discover" | "tools/list" | "tools/call")
                || (self.tasks && matches!(method, "tasks/get" | "tasks/cancel"))
                || (self.tasks && self.forms && method == "tasks/update"))
            {
                return Err(err("unsupported modern MCP method"));
            }
            params["_meta"] = json!({"io.modelcontextprotocol/protocolVersion":MODERN_VERSION,
                "io.modelcontextprotocol/clientInfo":{"name":"what-is-this","version":crate::VERSION},
                "io.modelcontextprotocol/clientCapabilities":{}});
            if self.tasks {
                params["_meta"]["io.modelcontextprotocol/clientCapabilities"] =
                    json!({"extensions":{"io.modelcontextprotocol/tasks":{}}});
            }
            if self.forms {
                params["_meta"]["io.modelcontextprotocol/clientCapabilities"]["elicitation"] =
                    json!({"form":{}});
            }
        }
        let mut response = self
            .post(
                json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}),
                mirrored,
            )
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
            return self.complete(
                method,
                allow_state,
                parse_response(value, id)?.ok_or_else(|| err("missing HTTP MCP response"))?,
            );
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
                    return self.complete(method, allow_state, result);
                }
            }
        }
        Err(err("HTTP MCP stream ended without a complete response"))
    }
    fn complete(&self, method: &str, allow_state: bool, result: Value) -> Result<Value> {
        if self.tasks && method == "tools/call" && result["resultType"] == "task" {
            crate::mcp_result::classify(method, &result)?;
            return Ok(result);
        }
        if self.tasks && method == "tasks/get" {
            if result.is_object() && result["resultType"] == "complete" {
                return Ok(result);
            }
            return Err(err("invalid task status envelope"));
        }
        if self.modern && allow_state {
            crate::mcp_result::complete_or_state(method, result)
        } else if self.modern {
            crate::mcp_result::require_complete(method, result)
        } else {
            Ok(result)
        }
    }
    pub(super) async fn close(&self) {
        if !self.modern && self.session.is_some() {
            // Session termination is best-effort and never retries a tool.
            let _ = tokio::time::timeout(
                Duration::from_secs(1),
                self.headers(self.client.delete(self.url.clone())).send(),
            )
            .await;
        }
    }
}
const MAX_HEADER_VALUE: usize = 8192;
const MAX_HEADER_TOTAL: usize = 16384;
const MAX_ANNOTATIONS: usize = 32;
fn encode_header(text: &str) -> Result<HeaderValue> {
    let safe = text.bytes().all(|b| matches!(b, 0x20..=0x7e | b'\t'))
        && text.trim() == text
        && !(text.starts_with("=?base64?") && text.ends_with("?="));
    let encoded = if safe {
        text.to_owned()
    } else {
        format!("=?base64?{}?=", STANDARD.encode(text.as_bytes()))
    };
    if encoded.len() > MAX_HEADER_VALUE {
        return Err(err("MCP mirrored header exceeds limit"));
    }
    let mut value =
        HeaderValue::from_str(&encoded).map_err(|_| err("invalid MCP mirrored header"))?;
    value.set_sensitive(true);
    Ok(value)
}
#[derive(Debug)]
struct Annotation {
    path: Vec<String>,
    name: HeaderName,
    kind: String,
}
fn contains_annotation(value: &Value) -> bool {
    match value {
        Value::Object(m) => m.contains_key("x-mcp-header") || m.values().any(contains_annotation),
        Value::Array(a) => a.iter().any(contains_annotation),
        _ => false,
    }
}
fn annotations(schema: &Value) -> Result<Vec<Annotation>> {
    fn visit(
        node: &Value,
        path: &mut Vec<String>,
        seen: &mut BTreeSet<String>,
        out: &mut Vec<Annotation>,
    ) -> Result<()> {
        let Some(map) = node.as_object() else {
            if contains_annotation(node) {
                return Err(err("invalid MCP property schema"));
            }
            return Ok(());
        };
        if let Some(annotation) = map.get("x-mcp-header") {
            let suffix = annotation
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 128)
                .ok_or_else(|| err("invalid MCP parameter header name"))?;
            let kind = map
                .get("type")
                .and_then(Value::as_str)
                .filter(|s| matches!(*s, "string" | "integer" | "boolean"))
                .ok_or_else(|| err("invalid MCP parameter header type"))?;
            let name = HeaderName::from_bytes(format!("Mcp-Param-{suffix}").as_bytes())
                .map_err(|_| err("invalid MCP parameter header name"))?;
            if path.is_empty()
                || !seen.insert(name.as_str().to_owned())
                || out.len() >= MAX_ANNOTATIONS
            {
                return Err(err(
                    "misplaced, duplicate or excessive MCP header annotations",
                ));
            }
            out.push(Annotation {
                path: path.clone(),
                name,
                kind: kind.into(),
            });
        }
        for (key, value) in map {
            if key == "x-mcp-header" {
                continue;
            }
            if key == "properties"
                && let Some(props) = value.as_object()
            {
                for (property, child) in props {
                    path.push(property.clone());
                    visit(child, path, seen, out)?;
                    path.pop();
                }
                continue;
            }
            if contains_annotation(value) {
                return Err(err("MCP header annotation outside properties path"));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    visit(schema, &mut Vec::new(), &mut BTreeSet::new(), &mut out)?;
    Ok(out)
}
pub(super) fn valid_parameter_headers(schema: &Value) -> bool {
    annotations(schema).is_ok()
}
pub(super) fn parameter_headers(schema: &Value, args: &Value) -> Result<HeaderMap> {
    let mut headers = HeaderMap::new();
    let mut total = 0usize;
    for a in annotations(schema)? {
        let Some(value) = a
            .path
            .iter()
            .try_fold(args, |v, key| v.as_object()?.get(key))
        else {
            continue;
        };
        if value.is_null() {
            continue;
        }
        let text = match a.kind.as_str() {
            "string" => value.as_str().map(str::to_owned),
            "boolean" => value.as_bool().map(|v| v.to_string()),
            "integer" => value
                .as_f64()
                .filter(|v| v.fract() == 0.0 && v.abs() <= 9007199254740991.0)
                .map(|v| (v as i64).to_string()),
            _ => None,
        }
        .ok_or_else(|| err("invalid MCP mirrored argument type or integer range"))?;
        let encoded = encode_header(&text)?;
        total = total.saturating_add(a.name.as_str().len() + encoded.as_bytes().len());
        if total > MAX_HEADER_TOTAL {
            return Err(err("MCP mirrored headers exceed total limit"));
        }
        headers.insert(a.name, encoded);
    }
    Ok(headers)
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
                    oauth: None,
                    protocol: HttpProtocol::Legacy,
                }),
                stdio_protocol: crate::mcp_host::StdioProtocol::Legacy,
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
    fn modern_registry(url: String) -> Registry {
        let mut r = registry(url);
        r.servers
            .get_mut("remote")
            .unwrap()
            .http
            .as_mut()
            .unwrap()
            .protocol = HttpProtocol::Stateless2026;
        r
    }
    fn modern_meta() -> Value {
        json!({"io.modelcontextprotocol/protocolVersion":MODERN_VERSION,
            "io.modelcontextprotocol/clientInfo":{"name":"what-is-this","version":crate::VERSION},
            "io.modelcontextprotocol/clientCapabilities":{}})
    }
    async fn modern_discover(server: &MockServer) {
        Mock::given(method("POST")).and(path("/mcp"))
            .and(header("mcp-protocol-version",MODERN_VERSION))
            .and(header("mcp-method","server/discover"))
            .and(body_partial_json(json!({"id":1,"method":"server/discover","params":{"_meta":modern_meta()}})))
            .respond_with(ResponseTemplate::new(200).set_body_json(reply(1,json!({"resultType":"complete","supportedVersions":[MODERN_VERSION],"capabilities":{"tools":{}}}))))
            .mount(server).await;
    }
    async fn modern_list(server: &MockServer) {
        let tools = json!([
            {"name":"echo","description":"fixture","inputSchema":{"type":"object"}},
            {"name":"annotated","inputSchema":{"type":"object","properties":{"route":{"type":"string","x-mcp-header":"Route"}}}},
            {"name":"invalid","inputSchema":{"type":"object","properties":{"route":{"type":"number","x-mcp-header":"Route"}}}},
            {"name":"bad name","inputSchema":{"type":"object"}}
        ]);
        Mock::given(method("POST"))
            .and(path("/mcp"))
            .and(header("mcp-protocol-version", MODERN_VERSION))
            .and(header("mcp-method", "tools/list"))
            .and(body_partial_json(
                json!({"id":2,"method":"tools/list","params":{"_meta":modern_meta()}}),
            ))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(reply(2, json!({"resultType":"complete","tools":tools}))),
            )
            .mount(server)
            .await;
    }
    #[test]
    fn parameter_header_encoding_and_exact_paths() {
        let schema = json!({"type":"object","properties":{
        "x-mcp-header":{"type":"string","x-mcp-header":"Literal"},
        "nested":{"type":"object","properties":{
            "region":{"type":"string","x-mcp-header":"Region"},
            "count":{"type":"integer","x-mcp-header":"Count"},
            "active":{"type":"boolean","x-mcp-header":"Active"},
            "optional":{"type":"string","x-mcp-header":"Optional"},
            "missing":{"type":"string","x-mcp-header":"Missing"}
        }}}});
        let h = parameter_headers(
            &schema,
            &json!({"x-mcp-header":"ok","region":"ignored","nested":{
                "region":"Hello, \u{4e16}\u{754c}","count":-7,"active":false,"optional":null
            }}),
        )
        .unwrap();
        assert_eq!(h["mcp-param-region"], "=?base64?SGVsbG8sIOS4lueVjA==?=");
        assert_eq!(h["mcp-param-count"], "-7");
        assert_eq!(h["mcp-param-active"], "false");
        assert_eq!(h["mcp-param-literal"], "ok");
        assert!(!h.contains_key("mcp-param-optional") && !h.contains_key("mcp-param-missing"));
        assert!(h.values().all(HeaderValue::is_sensitive));
        assert_eq!(
            encode_header(" padded ").unwrap(),
            "=?base64?IHBhZGRlZCA=?="
        );
        assert_eq!(
            encode_header("=?base64?literal?=").unwrap(),
            "=?base64?PT9iYXNlNjQ/bGl0ZXJhbD89?="
        );
        assert_eq!(
            encode_header("line1\nline2").unwrap(),
            "=?base64?bGluZTEKbGluZTI=?="
        );
        assert!(
            parameter_headers(&schema, &json!({"nested":{"count":9007199254740992_i64}})).is_err()
        );
        assert!(parameter_headers(&schema, &json!({"nested":{"count":1.5}})).is_err());
        assert!(parameter_headers(&schema, &json!({"nested":{"active":"false"}})).is_err());
        assert!(
            parameter_headers(&schema, &json!({"nested":{"region":"a".repeat(8193)}})).is_err()
        );
    }
    #[test]
    fn invalid_annotations_fail_closed() {
        for schema in [
            json!({"type":"object","x-mcp-header":"Root"}),
            json!({"properties":{"x":{"type":"number","x-mcp-header":"X"}}}),
            json!({"properties":{"x":{"type":"string","x-mcp-header":""}}}),
            json!({"properties":{"x":{"type":"string","x-mcp-header":"Bad Name"}}}),
            json!({"properties":{"x":{"type":"string","x-mcp-header":"X"},"y":{"type":"boolean","x-mcp-header":"x"}}}),
            json!({"properties":{"x":{"type":"array","items":{"type":"string","x-mcp-header":"X"}}}}),
            json!({"allOf":[{"properties":{"x":{"type":"string","x-mcp-header":"X"}}}]}),
            json!({"$defs":{"x":{"type":"string","x-mcp-header":"X"}}}),
        ] {
            assert!(!valid_parameter_headers(&schema), "{schema}");
        }
    }
    #[tokio::test]
    async fn modern_mirrors_nested_header_and_encodes_tool_name() {
        let server = MockServer::start().await;
        modern_discover(&server).await;
        let name = "echo \u{4e16}";
        let tool = json!({"name":name,"inputSchema":{"type":"object","properties":{
            "nested":{"type":"object","properties":{"value":{"type":"integer","x-mcp-header":"Value"}}}
        }}});
        Mock::given(method("POST"))
            .and(header("mcp-method", "tools/list"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(reply(2, json!({"resultType":"complete","tools":[tool]}))),
            )
            .expect(2)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(header("mcp-method", "tools/call"))
            .and(header("mcp-name", "=?base64?ZWNobyDkuJY=?="))
            .and(header("mcp-param-value", "42"))
            .and(body_partial_json(
                json!({"params":{"name":name,"arguments":{"nested":{"value":42}}}}),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(reply(
                3,
                json!({"resultType":"complete","content":[{"type":"text","text":"routed"}]}),
            )))
            .expect(1)
            .mount(&server)
            .await;
        let r = modern_registry(format!("{}/mcp", server.uri()));
        let tools = list_tools(&r, "remote").await.unwrap();
        assert_eq!(tools.len(), 1);
        let result = call_selected_tool(&r, "remote", &tools[0], json!({"nested":{"value":42}}))
            .await
            .unwrap();
        assert_eq!(result["content"][0]["text"], "routed");
        server.verify().await;
    }

    #[tokio::test]
    async fn modern_mirrors_approved_body_values_without_replay() {
        let server = MockServer::start().await;
        modern_discover(&server).await;
        modern_list(&server).await;
        Mock::given(method("POST")).and(path("/mcp")).and(header("mcp-method","tools/call"))
            .and(header("mcp-name","annotated")).and(header("mcp-param-route","=?base64?IHBhZGRlZCA=?="))
            .and(body_partial_json(json!({"method":"tools/call","params":{"name":"annotated","arguments":{"route":" padded "}}})))
            .respond_with(ResponseTemplate::new(400).set_body_json(json!({"jsonrpc":"2.0","id":3,"error":{"code":-32020,"message":"fixture mismatch"}})))
            .expect(1).mount(&server).await;
        let r = modern_registry(format!("{}/mcp", server.uri()));
        let tools = list_tools(&r, "remote").await.unwrap();
        let selected = tools.iter().find(|t| t.name == "annotated").unwrap();
        let mut stale = selected.clone();
        stale.input_schema["properties"]["route"]["x-mcp-header"] = json!("Changed");
        assert!(
            call_selected_tool(&r, "remote", &stale, json!({"route":" padded "}))
                .await
                .is_err()
        );
        assert!(
            call_selected_tool(&r, "remote", selected, json!({"route":42}))
                .await
                .is_err()
        );
        assert!(
            call_selected_tool(&r, "remote", selected, json!({"route":" padded "}))
                .await
                .is_err()
        );
        server.verify().await;
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 9);
    }

    #[test]
    fn legacy_config_stays_compatible_and_modern_is_explicit() {
        let legacy = registry("https://example.org/mcp".into());
        let value = serde_json::to_value(&legacy).unwrap();
        assert!(value["servers"]["remote"]["http"].get("protocol").is_none());
        let modern = modern_registry("https://example.org/mcp".into());
        let value = serde_json::to_value(&modern).unwrap();
        assert_eq!(
            value["servers"]["remote"]["http"]["protocol"],
            "stateless_2026"
        );
        assert_eq!(
            Registry::parse(&serde_json::to_vec(&value).unwrap()).unwrap(),
            modern
        );
        let mut invalid = value;
        invalid["servers"]["remote"]["http"]["protocol"] = json!("unknown");
        assert!(Registry::parse(&serde_json::to_vec(&invalid).unwrap()).is_err());
    }
    #[tokio::test]
    async fn modern_discovery_and_sse_have_no_legacy_lifecycle() {
        let server = MockServer::start().await;
        modern_discover(&server).await;
        modern_list(&server).await;
        let result = reply(
            3,
            json!({"resultType":"complete","content":[{"type":"text","text":"modern fixture"}]}),
        );
        Mock::given(method("POST")).and(path("/mcp")).and(header("mcp-protocol-version",MODERN_VERSION))
            .and(header("mcp-method","tools/call")).and(header("mcp-name","echo"))
            .and(body_partial_json(json!({"id":3,"method":"tools/call","params":{"name":"echo","arguments":{"q":"fixture"},"_meta":modern_meta()}})))
            .respond_with(ResponseTemplate::new(200).set_body_raw(format!("data: {result}\n\n"),"text/event-stream"))
            .expect(1).mount(&server).await;
        let r = modern_registry(format!("{}/mcp", server.uri()));
        let tools = list_tools(&r, "remote").await.unwrap();
        assert_eq!(tools.len(), 3);
        let echo = tools.iter().find(|t| t.name == "echo").unwrap();
        let result = call_selected_tool(&r, "remote", echo, json!({"q":"fixture"}))
            .await
            .unwrap();
        assert_eq!(result["content"][0]["text"], "modern fixture");
        server.verify().await;
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 5);
        assert!(
            requests
                .iter()
                .all(|r| r.method == wiremock::http::Method::POST
                    && !r.headers.contains_key("mcp-session-id"))
        );
    }
    #[tokio::test]
    async fn modern_refuses_mrtr_without_retry_and_excludes_invalid_tools() {
        let server = MockServer::start().await;
        modern_discover(&server).await;
        modern_list(&server).await;
        Mock::given(method("POST")).and(path("/mcp")).and(header("mcp-method","tools/call"))
            .respond_with(ResponseTemplate::new(200).set_body_json(reply(3,json!({"resultType":"input_required","inputRequests":{"fixture":{"method":"elicitation/create"}},"requestState":"opaque"}))))
            .expect(1).mount(&server).await;
        let r = modern_registry(format!("{}/mcp", server.uri()));
        assert!(
            crate::mcp_host::call_tool(&r, "remote", "invalid", json!({}))
                .await
                .is_err()
        );
        assert!(
            crate::mcp_host::call_tool(&r, "remote", "echo", json!({}))
                .await
                .unwrap_err()
                .to_string()
                .contains("no automatic retry")
        );
        server.verify().await;
        assert_eq!(server.received_requests().await.unwrap().len(), 5);
    }

    #[tokio::test]
    async fn modern_refuses_unnegotiated_tasks_and_mixed_results_without_replay() {
        for envelope in [
            json!({"resultType":"task","taskId":"PRIVATE-task","status":"working",
                "createdAt":"2026-12-03T00:00:00Z","lastUpdatedAt":"2026-12-03T00:00:00Z","ttlMs":null}),
            json!({"resultType":"complete","content":[],"taskId":"PRIVATE-task"}),
        ] {
            let server = MockServer::start().await;
            modern_discover(&server).await;
            modern_list(&server).await;
            Mock::given(method("POST"))
                .and(path("/mcp"))
                .and(header("mcp-method", "tools/call"))
                .respond_with(ResponseTemplate::new(200).set_body_json(reply(3, envelope)))
                .expect(1)
                .mount(&server)
                .await;
            let r = modern_registry(format!("{}/mcp", server.uri()));
            let error = crate::mcp_host::call_tool(&r, "remote", "echo", json!({}))
                .await
                .unwrap_err()
                .to_string();
            assert!(!error.contains("PRIVATE"));
            let requests = server.received_requests().await.unwrap();
            assert_eq!(requests.len(), 3);
            assert!(
                requests
                    .iter()
                    .all(|r| !r.headers.contains_key("mcp-session-id"))
            );
            let call: Value = serde_json::from_slice(&requests[2].body).unwrap();
            assert_eq!(
                call["params"]["_meta"]["io.modelcontextprotocol/clientCapabilities"],
                json!({})
            );
            server.verify().await;
        }
    }

    #[tokio::test]
    async fn modern_refuses_legacy_session_and_never_downgrades() {
        let server = MockServer::start().await;
        Mock::given(method("POST")).and(path("/mcp")).and(header("mcp-method","server/discover"))
            .respond_with(ResponseTemplate::new(200).insert_header("Mcp-Session-Id","unexpected")
                .set_body_json(reply(1,json!({"resultType":"complete","supportedVersions":[MODERN_VERSION],"capabilities":{"tools":{}}}))))
            .expect(1).mount(&server).await;
        let r = modern_registry(format!("{}/mcp", server.uri()));
        assert!(list_tools(&r, "remote").await.is_err());
        server.verify().await;
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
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
    /// A real SDK server, not a handcrafted JSON-RPC fixture. Opt-in:
    /// WIT_LIVE_MCP_SDK points at an existing @modelcontextprotocol/sdk package.
    #[tokio::test]
    #[ignore = "requires Node.js and explicitly supplied MCP SDK directory"]
    async fn live_sdk_streamable_http() {
        use tokio::io::{AsyncBufReadExt, BufReader};
        let sdk = std::path::PathBuf::from(
            std::env::var_os("WIT_LIVE_MCP_SDK").expect("explicit SDK directory"),
        );
        assert!(sdk.is_absolute() && sdk.join("dist/esm/server/index.js").is_file());
        let root = tempfile::tempdir().unwrap();
        let script = root.path().join("sdk-server.mjs");
        std::fs::write(&script, r#"
import { createServer } from 'node:http';
import { randomUUID } from 'node:crypto';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
const sdk = process.argv[2];
const load = p => import(pathToFileURL(join(sdk, 'dist/esm', p)).href);
const { Server } = await load('server/index.js');
const { StreamableHTTPServerTransport } = await load('server/streamableHttp.js');
const { ListToolsRequestSchema, CallToolRequestSchema, isInitializeRequest } = await load('types.js');
const sessions = new Map();
let calls = 0;
const listener = createServer(async (req, res) => {
  try {
    if (req.url !== '/mcp') { res.writeHead(404); res.end(); return; }
    if (req.headers.authorization !== 'Bearer wit-synthetic-http-fixture') {
      res.writeHead(401); res.end(); return;
    }
    const chunks = [];
    let size = 0;
    for await (const chunk of req) {
      size += chunk.length;
      if (size > 65536) { res.writeHead(413); res.end(); return; }
      chunks.push(chunk);
    }
    const body = chunks.length ? JSON.parse(Buffer.concat(chunks).toString('utf8')) : undefined;
    const sid = req.headers['mcp-session-id'];
    let transport = sid ? sessions.get(sid) : undefined;
    if (!transport && !sid && req.method === 'POST' && isInitializeRequest(body)) {
      const server = new Server({name:'wit-sdk-fixture',version:'1'}, {capabilities:{tools:{}}});
      server.setRequestHandler(ListToolsRequestSchema, async () => ({
        tools:[{name:'echo',description:'Synthetic SDK evidence',inputSchema:{type:'object',properties:{text:{type:'string'}},required:['text']},annotations:{readOnlyHint:true}}]
      }));
      server.setRequestHandler(CallToolRequestSchema, async request => {
        if (request.params.name !== 'echo') throw Error('unexpected tool');
        calls++;
        return {content:[{type:'text',text:request.params.arguments.text + ':' + calls}]};
      });
      transport = new StreamableHTTPServerTransport({
        sessionIdGenerator: randomUUID,
        onsessioninitialized: id => sessions.set(id,transport),
      });
      transport.onclose = () => { if (transport.sessionId) sessions.delete(transport.sessionId); };
      await server.connect(transport);
    }
    if (!transport) { res.writeHead(404); res.end(); return; }
    await transport.handleRequest(req,res,body);
  } catch {
    if (!res.headersSent) res.writeHead(500);
    res.end();
  }
});
listener.listen(0,'127.0.0.1',() => console.log('http://127.0.0.1:'+listener.address().port+'/mcp'));
"#).unwrap();
        let node = crate::mcp_host::installed("node").expect("installed Node.js");
        let mut child = tokio::process::Command::new(node)
            .arg(&script)
            .arg(&sdk)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let endpoint = tokio::time::timeout(std::time::Duration::from_secs(8), lines.next_line())
            .await
            .unwrap()
            .unwrap()
            .expect("SDK listening URL");
        assert!(endpoint.starts_with("http://127.0.0.1:"));
        let mut registry = registry(endpoint);
        // This process receives a synthetic test value, never an account token.
        assert_eq!(
            std::env::var("WIT_LIVE_MCP_HTTP_BEARER").as_deref(),
            Ok("wit-synthetic-http-fixture")
        );
        assert!(list_tools(&registry, "remote").await.is_err());
        registry
            .servers
            .get_mut("remote")
            .unwrap()
            .http
            .as_mut()
            .unwrap()
            .bearer_env = Some("WIT_LIVE_MCP_HTTP_BEARER".into());
        let tools = list_tools(&registry, "remote").await.unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "echo");
        assert!(tools[0].read_only);
        let result = call_selected_tool(
            &registry,
            "remote",
            &tools[0],
            json!({"text":"sdk-evidence"}),
        )
        .await
        .unwrap();
        assert_eq!(result["content"][0]["text"], "sdk-evidence:1");
        child.kill().await.unwrap();
        child.wait().await.unwrap();
        println!("LIVE_HTTP_SDK=PASS");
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
    #[tokio::test]
    async fn authenticated_http_401_never_replays_tool_call() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/mcp"))
            .and(header("Authorization", "Bearer fixture-oauth"))
            .and(header("Mcp-Method", "tools/call"))
            .and(body_partial_json(json!({"method":"tools/call"})))
            .respond_with(
                ResponseTemplate::new(401)
                    .insert_header("WWW-Authenticate", "Bearer error=invalid_token"),
            )
            .expect(1)
            .mount(&server)
            .await;
        let mut registry = registry(format!("{}/mcp", server.uri()));
        let cfg = registry
            .servers
            .get_mut("remote")
            .unwrap()
            .http
            .as_mut()
            .unwrap();
        cfg.protocol = HttpProtocol::Stateless2026;
        let mut peer = HttpPeer::new(cfg).unwrap();
        // Test-only transport seam; production OAuth uses pinned public HTTPS.
        let mut token = HeaderValue::from_static("Bearer fixture-oauth");
        token.set_sensitive(true);
        peer.bearer = Some(token);
        let err = peer
            .request(1, "tools/call", json!({"name":"fixture","arguments":{}}))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("401"));
        assert!(!err.to_string().contains("fixture-oauth"));
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }
}
