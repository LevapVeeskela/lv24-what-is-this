//! User-owned MCP client registry. Separate from project-layer configuration.
//! Starting a server executes a locally trusted program, not a sandbox.
use crate::{AppPaths, Result, WitError};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

#[path = "mcp_http.rs"]
mod http;
pub use http::{HttpConfig, HttpProtocol};

const CONFIG_CAP: usize = 128 * 1024;
const FRAME_CAP: usize = 1024 * 1024;
const MAX_TOOLS: usize = 128;
const DEADLINE: Duration = Duration::from_secs(20);
const MAX_SERVERS: usize = 32;
fn err(message: &str) -> WitError {
    WitError::Config(format!("MCP: {message}"))
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StdioProtocol {
    #[default]
    Legacy,
    #[serde(rename = "stateless_2026")]
    Stateless2026,
}
impl StdioProtocol {
    fn is_legacy(&self) -> bool {
        *self == Self::Legacy
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Server {
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http: Option<HttpConfig>,
    #[serde(default, skip_serializing_if = "StdioProtocol::is_legacy")]
    pub stdio_protocol: StdioProtocol,
    /// An absolute executable path, never a shell command or package installer.
    /// An empty string permits installed-runtime discovery for known presets.
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// Only named environment variables are copied; no inline secret values.
    #[serde(default)]
    pub env: Vec<String>,
    #[serde(default)]
    pub cwd: Option<PathBuf>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Registry {
    pub version: u32,
    pub servers: BTreeMap<String, Server>,
}
fn preset(args: Vec<String>, env: Vec<String>) -> Server {
    Server {
        enabled: false,
        http: None,
        stdio_protocol: crate::mcp_host::StdioProtocol::Legacy,
        command: String::new(),
        args,
        env,
        cwd: None,
    }
}
impl Default for Registry {
    fn default() -> Self {
        Self {
            version: 1,
            servers: BTreeMap::from([
                (
                    "lv24-brain".into(),
                    preset(vec!["mcp".into(), "--read-only".into()], vec![]),
                ),
                ("lv24-diagram".into(), preset(vec!["mcp".into()], vec![])),
                ("filesystem".into(), preset(vec![], vec![])),
                (
                    "web-search-searxng".into(),
                    preset(
                        vec!["--searxng".into(), "http://127.0.0.1:8088/search".into()],
                        vec![],
                    ),
                ),
                (
                    "web-search".into(),
                    preset(vec![], vec!["BRAVE_API_KEY".into()]),
                ),
            ]),
        }
    }
}
fn clean(s: &str, limit: usize) -> bool {
    s.len() <= limit && !s.chars().any(char::is_control)
}
pub(crate) fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && clean(s, 64)
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}
fn env_name(s: &str) -> bool {
    !s.is_empty()
        && clean(s, 128)
        && s.bytes()
            .enumerate()
            .all(|(i, b)| b == b'_' || b.is_ascii_alphabetic() || (i > 0 && b.is_ascii_digit()))
}
impl Registry {
    pub fn validate(&self) -> Result<()> {
        if self.version != 1 || self.servers.len() > MAX_SERVERS {
            return Err(err("unsupported version or too many servers"));
        }
        for (id, s) in &self.servers {
            if !valid_id(id)
                || !clean(&s.command, 32768)
                || s.args.len() > 64
                || s.env.len() > 32
                || s.args.iter().any(|a| !clean(a, 8192))
                || s.env.iter().any(|n| !env_name(n))
                || s.cwd.as_ref().is_some_and(|p| !p.is_absolute())
            {
                return Err(err(
                    "invalid server id, executable, arguments, environment reference or working directory",
                ));
            }
            if let Some(http) = &s.http {
                let endpoint = http.endpoint()?;
                if let Some(oauth) = &http.oauth {
                    oauth.validated(id, &endpoint)?;
                }
                if s.stdio_protocol != StdioProtocol::Legacy
                    || !s.command.is_empty()
                    || !s.args.is_empty()
                    || !s.env.is_empty()
                    || s.cwd.is_some()
                {
                    return Err(err("HTTP MCP and stdio configuration must not be mixed"));
                }
                continue;
            }
            if !s.command.is_empty() {
                validate_executable(Path::new(&s.command))?;
            }
            if s.command.is_empty()
                && ![
                    "lv24-brain",
                    "lv24-diagram",
                    "filesystem",
                    "web-search",
                    "web-search-searxng",
                ]
                .contains(&id.as_str())
            {
                return Err(err("custom servers require an absolute executable"));
            }
            if id == "web-search-searxng" && s.enabled && s.command.is_empty() {
                if s.args.len() != 2 || s.args[0] != "--searxng" {
                    return Err(err(
                        "SearXNG preset requires --searxng and a search endpoint",
                    ));
                }
                crate::searxng::SearchClient::new(&s.args[1])?;
            }
            // Never implicitly offer the whole filesystem as a root.
            if id == "filesystem"
                && s.enabled
                && s.command.is_empty()
                && (s.args.is_empty()
                    || s.args
                        .iter()
                        .any(|a| !Path::new(a).is_absolute() || Path::new(a).parent().is_none()))
            {
                return Err(err(
                    "filesystem preset requires explicit absolute non-root directories",
                ));
            }
        }
        Ok(())
    }
    /// Add missing defaults on explicit request, preserving all existing entries.
    pub fn restore_defaults(&mut self) -> Result<()> {
        let mut candidate = self.clone();
        for (id, server) in Self::default().servers {
            candidate.servers.entry(id).or_insert(server);
        }
        candidate.validate()?;
        *self = candidate;
        Ok(())
    }
    pub fn path(paths: &AppPaths) -> PathBuf {
        paths.config_dir.join("mcp.json")
    }
    pub fn load(paths: &AppPaths) -> Result<Self> {
        let path = Self::path(paths);
        let file = match wit_contract::safe_file::open_regular(&path, false) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(_) => return Err(err("cannot safely open user mcp.json")),
        };
        let mut bytes = Vec::new();
        file.take((CONFIG_CAP + 1) as u64).read_to_end(&mut bytes)?;
        if bytes.len() > CONFIG_CAP {
            return Err(err("configuration too large"));
        }
        Self::parse(&bytes)
    }
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() > CONFIG_CAP {
            return Err(err("configuration too large"));
        }
        let registry: Self =
            serde_json::from_slice(bytes).map_err(|_| err("invalid mcp.json; check schema"))?;
        registry.validate()?;
        Ok(registry)
    }
    pub fn save(&self, paths: &AppPaths) -> Result<()> {
        self.validate()?;
        let bytes = serde_json::to_vec_pretty(self)?;
        if bytes.len() > CONFIG_CAP {
            return Err(err("configuration too large"));
        }
        std::fs::create_dir_all(&paths.config_dir)?;
        let mut file = tempfile::NamedTempFile::new_in(&paths.config_dir)?;
        use std::io::Write;
        file.write_all(&bytes)?;
        file.as_file().sync_all()?;
        file.persist(Self::path(paths))
            .map_err(|_| err("cannot atomically replace mcp.json"))?;
        Ok(())
    }
    pub fn enabled(&self, id: &str) -> Result<&Server> {
        self.servers
            .get(id)
            .filter(|s| s.enabled)
            .ok_or_else(|| err("server does not exist or is disabled"))
    }
}
fn validate_executable(p: &Path) -> Result<()> {
    if !p.is_absolute() {
        return Err(err("executable must be an absolute path"));
    }
    #[cfg(windows)]
    if !p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) {
        return Err(err(
            "Windows requires an .exe, not a shell script; use node.exe plus a script argument",
        ));
    }
    Ok(())
}
pub(crate) fn installed(name: &str) -> Option<PathBuf> {
    let name = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    };
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .filter(|p| p.is_absolute())
        .map(|p| p.join(&name))
        .find(|p| p.is_file())
}
fn node_package(node: &Path, package: &str, bin: &str) -> Option<PathBuf> {
    let parent = node.parent()?;
    for root in [
        parent.join("node_modules"),
        parent.join("../lib/node_modules"),
    ] {
        let dir = root.join(package);
        let meta = std::fs::File::open(dir.join("package.json")).ok();
        if let Some(meta) = meta {
            let mut bytes = Vec::new();
            if meta.take(65537).read_to_end(&mut bytes).is_err() || bytes.len() > 65536 {
                continue;
            }
            let Ok(v) = serde_json::from_slice::<Value>(&bytes) else {
                continue;
            };
            if v["name"].as_str() != Some(package) {
                continue;
            }
            let Some(entry) = v["bin"].as_str().or_else(|| v["bin"][bin].as_str()) else {
                continue;
            };
            let candidate = Path::new(entry);
            if candidate.is_absolute()
                || candidate
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir))
            {
                continue;
            }
            let full = dir.join(candidate);
            if full.is_file() {
                return Some(full);
            }
        }
    }
    None
}
fn resolve(id: &str, server: &Server) -> Result<(PathBuf, Vec<String>)> {
    let mut args = server.args.clone();
    if !server.command.is_empty() {
        let path = PathBuf::from(&server.command);
        validate_executable(&path)?;
        if !path.is_file() {
            return Err(err("configured executable not found"));
        }
        return Ok((path, args));
    }
    if id == "web-search-searxng" {
        if args.len() != 2 || args[0] != "--searxng" {
            return Err(err(
                "SearXNG preset requires --searxng and the search endpoint",
            ));
        }
        crate::searxng::SearchClient::new(&args[1])?;
        let name = if cfg!(windows) {
            "what-is-this-mcp.exe"
        } else {
            "what-is-this-mcp"
        };
        let sibling = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|dir| dir.join(name)))
            .filter(|p| p.is_file());
        let exe = sibling
            .or_else(|| installed("what-is-this-mcp"))
            .ok_or_else(|| {
                err("bundled search MCP executable not found; configure its absolute path")
            })?;
        return Ok((exe, args));
    }
    if id == "lv24-brain" {
        return Ok((
            installed("brain")
                .ok_or_else(|| err("install lv24-brain or set its absolute executable"))?,
            args,
        ));
    }
    let (package, bin) = match id {
        "lv24-diagram" => ("lv24-diagram", "lv24-diagram"),
        "filesystem" => (
            "@modelcontextprotocol/server-filesystem",
            "mcp-server-filesystem",
        ),
        "web-search" => ("@brave/brave-search-mcp-server", "brave-search-mcp-server"),
        _ => return Err(err("unknown preset")),
    };
    let node =
        installed("node").ok_or_else(|| err("Node.js not found; set executable explicitly"))?;
    let script = AppPaths::discover()
        .ok()
        .and_then(|paths| crate::managed_mcp::managed_script(&paths, id))
        .or_else(|| node_package(&node, package, bin))
        .ok_or_else(|| err("preset package is not installed; configure an absolute executable"))?;
    args.insert(0, script.to_string_lossy().into_owned());
    Ok((node, args))
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerInfo {
    pub id: String,
    pub enabled: bool,
    pub installed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub install_package: Option<String>,
}
pub fn catalog(registry: &Registry) -> Vec<ServerInfo> {
    registry
        .servers
        .iter()
        .map(|(id, s)| ServerInfo {
            id: id.clone(),
            enabled: s.enabled,
            install_package: if s.http.is_none() && s.command.is_empty() {
                crate::managed_mcp::package_label(id)
            } else {
                None
            },
            installed: s.http.as_ref().map_or_else(
                || resolve(id, s).is_ok(),
                |h| {
                    h.endpoint().is_ok()
                        && h.bearer_env
                            .as_ref()
                            .is_none_or(|n| std::env::var_os(n).is_some())
                },
            ),
        })
        .collect()
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tool {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    pub read_only: bool,
}
struct StdioPeer {
    child: Child,
    input: Option<ChildStdin>,
    output: BufReader<ChildStdout>,
    modern: bool,
    deadline: tokio::time::Instant,
}
impl StdioPeer {
    async fn start(id: &str, s: &Server) -> Result<Self> {
        let deadline = tokio::time::Instant::now() + DEADLINE - Duration::from_millis(750);
        let (exe, args) = resolve(id, s)?;
        let mut command = Command::new(exe);
        command
            .args(args)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        // Standard process plumbing only; secrets require explicit references.
        for n in [
            "PATH",
            "SystemRoot",
            "WINDIR",
            "TEMP",
            "TMP",
            "USERPROFILE",
            "APPDATA",
            "LOCALAPPDATA",
            "HOME",
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "LANG",
        ] {
            if let Some(v) = std::env::var_os(n) {
                command.env(n, v);
            }
        }
        for n in &s.env {
            let v = std::env::var_os(n)
                .ok_or_else(|| err("a required environment reference is missing"))?;
            command.env(n, v);
        }
        if let Some(cwd) = &s.cwd {
            command.current_dir(cwd);
        } else {
            command.current_dir(std::env::temp_dir());
        }
        let mut child = command
            .spawn()
            .map_err(|_| err("server process could not start"))?;
        let input = child.stdin.take().ok_or_else(|| err("missing stdin"))?;
        let output = BufReader::new(child.stdout.take().ok_or_else(|| err("missing stdout"))?);
        Ok(Self {
            child,
            input: Some(input),
            output,
            modern: s.stdio_protocol == StdioProtocol::Stateless2026,
            deadline,
        })
    }
    async fn send(&mut self, value: Value) -> Result<()> {
        let mut bytes = serde_json::to_vec(&value)?;
        if bytes.len() > FRAME_CAP {
            return Err(err("request too large"));
        }
        bytes.push(b'\n');
        let input = self
            .input
            .as_mut()
            .ok_or_else(|| err("stdio input closed"))?;
        input
            .write_all(&bytes)
            .await
            .map_err(|_| err("server write failed"))?;
        input.flush().await.map_err(|_| err("server flush failed"))
    }
    async fn request(&mut self, id: u64, method: &str, params: Value) -> Result<Value> {
        self.request_impl(id, method, params, false).await
    }
    async fn request_impl(
        &mut self,
        id: u64,
        method: &str,
        mut params: Value,
        allow_state: bool,
    ) -> Result<Value> {
        if allow_state && !self.modern {
            return Err(err("continuation requires modern transport"));
        }
        if self.modern {
            if !matches!(method, "server/discover" | "tools/list" | "tools/call") {
                return Err(err("unsupported modern stdio method"));
            }
            params["_meta"] = json!({"io.modelcontextprotocol/protocolVersion":"2026-07-28",
                "io.modelcontextprotocol/clientInfo":{"name":"what-is-this","version":crate::VERSION},
                "io.modelcontextprotocol/clientCapabilities":{}});
        }
        let message = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        if !self.modern {
            self.send(message).await?;
            return self.receive(id).await;
        }
        let deadline = self
            .deadline
            .min(tokio::time::Instant::now() + Duration::from_secs(15));
        if deadline <= tokio::time::Instant::now() {
            return Err(err("modern stdio operation deadline exceeded"));
        }
        tokio::time::timeout_at(deadline, self.send(message))
            .await
            .map_err(|_| err("modern stdio write timed out"))??;
        match tokio::time::timeout_at(deadline, self.receive(id)).await {
            Ok(result) if allow_state => crate::mcp_result::complete_or_state(method, result?),
            Ok(result) => crate::mcp_result::require_complete(method, result?),
            Err(_) => {
                let _ = tokio::time::timeout(Duration::from_millis(250), self.send(json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":id}}))).await;
                Err(err("modern stdio request timed out"))
            }
        }
    }
    async fn close(&mut self) {
        // EOF first; forced termination only for an owned child that does not exit.
        self.input.take();
        if !matches!(
            tokio::time::timeout(Duration::from_millis(250), self.child.wait()).await,
            Ok(Ok(_))
        ) {
            let _ = tokio::time::timeout(Duration::from_millis(250), self.child.kill()).await;
        }
    }
    async fn receive(&mut self, id: u64) -> Result<Value> {
        for _ in 0..64 {
            let mut bytes = Vec::new();
            let n = (&mut self.output)
                .take((FRAME_CAP + 1) as u64)
                .read_until(b'\n', &mut bytes)
                .await
                .map_err(|_| err("server read failed"))?;
            if n == 0 || bytes.len() > FRAME_CAP || bytes.last() != Some(&b'\n') {
                return Err(err("server closed or exceeded frame limit"));
            }
            let msg: Value =
                serde_json::from_slice(&bytes).map_err(|_| err("invalid JSON-RPC frame"))?;
            if msg["jsonrpc"] != "2.0" {
                return Err(err("invalid JSON-RPC version"));
            }
            if msg.get("method").is_some() {
                if let Some(request_id) = msg.get("id") {
                    if self.modern {
                        return Err(err("unexpected server request in modern stdio"));
                    }
                    // No sampling, elicitation, roots or other capabilities advertised.
                    self.send(json!({"jsonrpc":"2.0","id":request_id,"error":{"code":-32601,"message":"Client method not supported"}})).await?;
                }
                continue;
            }
            if msg["id"].as_u64() != Some(id) {
                return Err(err("unexpected response id"));
            }
            if msg.get("error").is_some() {
                return Err(err("server returned a protocol error"));
            }
            return msg
                .get("result")
                .cloned()
                .ok_or_else(|| err("missing result"));
        }
        Err(err("too many unsolicited frames"))
    }
}

enum Transport {
    Stdio(Box<StdioPeer>),
    Http(Box<http::HttpPeer>),
}
struct Peer {
    transport: Transport,
    next: u64,
    tasks_advertised: bool,
}
impl Peer {
    async fn start(
        id: &str,
        server: &Server,
        manager: Option<&crate::mcp_oauth_tokens::TokenManager>,
    ) -> Result<Self> {
        Self::start_at(id, server, manager, 1).await
    }
    async fn start_at(
        id: &str,
        server: &Server,
        manager: Option<&crate::mcp_oauth_tokens::TokenManager>,
        next: u64,
    ) -> Result<Self> {
        let transport = match &server.http {
            Some(cfg) if cfg.oauth.is_some() => {
                let manager = manager
                    .ok_or_else(|| err("MCP OAuth requires explicit authentication context"))?;
                Transport::Http(Box::new(http::HttpPeer::new_oauth(cfg, id, manager).await?))
            }
            Some(cfg) => Transport::Http(Box::new(http::HttpPeer::new(cfg)?)),
            None => Transport::Stdio(Box::new(StdioPeer::start(id, server).await?)),
        };
        let mut peer = Self {
            transport,
            next,
            tasks_advertised: false,
        };
        let result = peer.initialize().await;
        if let Err(error) = result {
            peer.close().await;
            return Err(error);
        }
        Ok(peer)
    }
    async fn initialize(&mut self) -> Result<()> {
        if self.modern() {
            let result = self.request("server/discover", json!({})).await?;
            if !result["supportedVersions"]
                .as_array()
                .is_some_and(|versions| versions.iter().any(|v| v == "2026-07-28"))
                || !result["capabilities"]["tools"].is_object()
            {
                return Err(err(
                    "server does not advertise the configured modern tools protocol",
                ));
            }
            self.tasks_advertised =
                result["capabilities"]["extensions"]["io.modelcontextprotocol/tasks"]
                    .as_object()
                    .is_some_and(|m| m.is_empty());
            return Ok(());
        }

        let init=self.request("initialize",json!({"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"what-is-this","version":crate::VERSION}})).await?;
        let version = init["protocolVersion"]
            .as_str()
            .ok_or_else(|| err("missing protocol version"))?;
        if !["2025-06-18", "2025-03-26", "2024-11-05", "2025-11-25"].contains(&version)
            || !init["capabilities"]["tools"].is_object()
        {
            return Err(err("server did not negotiate a supported tools protocol"));
        }
        let notice = json!({"jsonrpc":"2.0","method":"notifications/initialized"});
        match &mut self.transport {
            Transport::Stdio(p) => p.send(notice).await?,
            Transport::Http(p) => {
                p.negotiate(version)?;
                p.notify(notice).await?;
            }
        }
        Ok(())
    }
    async fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next;
        self.next += 1;
        match &mut self.transport {
            Transport::Stdio(p) => p.request(id, method, params).await,
            Transport::Http(p) => p.request(id, method, params).await,
        }
    }
    async fn call(&mut self, tool: &Tool, args: Value) -> Result<Value> {
        self.call_impl(tool, args, None, false).await
    }
    async fn call_impl(
        &mut self,
        tool: &Tool,
        args: Value,
        state: Option<&str>,
        allow_state: bool,
    ) -> Result<Value> {
        let id = self.next;
        self.next += 1;
        let mut params = json!({"name":tool.name,"arguments":args});
        if let Some(state) = state {
            params["requestState"] = json!(state);
        }
        match &mut self.transport {
            Transport::Stdio(p) => p.request_impl(id, "tools/call", params, allow_state).await,
            Transport::Http(p) => {
                let headers = if p.modern() {
                    http::parameter_headers(&tool.input_schema, &params["arguments"])?
                } else {
                    reqwest::header::HeaderMap::new()
                };
                p.request_impl(id, "tools/call", params, headers, allow_state)
                    .await
            }
        }
    }
    async fn close(&mut self) {
        match &mut self.transport {
            Transport::Http(p) => p.close().await,
            Transport::Stdio(p) if p.modern => p.close().await,
            _ => {}
        }
    }
    fn modern(&self) -> bool {
        match &self.transport {
            Transport::Stdio(p) => p.modern,
            Transport::Http(p) => p.modern(),
        }
    }
    async fn tools(&mut self) -> Result<Vec<Tool>> {
        let mut cursor: Option<String> = None;
        let mut seen = BTreeSet::new();
        let mut names = BTreeSet::new();
        let mut tools = Vec::new();
        for _ in 0..8 {
            let result = self
                .request(
                    "tools/list",
                    cursor
                        .as_ref()
                        .map_or_else(|| json!({}), |c| json!({"cursor":c})),
                )
                .await?;
            let entries = result["tools"]
                .as_array()
                .ok_or_else(|| err("invalid tool list"))?;
            for value in entries {
                let name = value["name"]
                    .as_str()
                    .filter(|n| !n.is_empty() && clean(n, 128))
                    .ok_or_else(|| err("invalid tool name"))?;
                let schema = &value["inputSchema"];
                if !schema.is_object()
                    || schema["type"] != "object"
                    || !names.insert(name.to_string())
                    || names.len() > MAX_TOOLS
                {
                    return Err(err("invalid, duplicate or excessive tools"));
                }
                if matches!(&self.transport, Transport::Http(p) if p.modern())
                    && !http::valid_parameter_headers(schema)
                {
                    tracing::warn!(
                        "excluding tool with invalid or unsupported MCP parameter-header schema"
                    );
                    continue;
                }
                let description = value["description"].as_str().unwrap_or_default();
                if description.len() > 8192 || serde_json::to_vec(schema)?.len() > 32768 {
                    return Err(err("tool metadata too large"));
                }
                tools.push(Tool {
                    name: name.into(),
                    description: description.into(),
                    input_schema: schema.clone(),
                    read_only: value["annotations"]["readOnlyHint"] == true,
                });
            }
            match result.get("nextCursor").and_then(Value::as_str) {
                None => return Ok(tools),
                Some(next) if clean(next, 4096) && seen.insert(next.to_owned()) => {
                    cursor = Some(next.into())
                }
                _ => return Err(err("invalid or repeated list cursor")),
            }
        }
        Err(err("too many tool pages"))
    }
}
/// A probe starts an enabled, trusted process and never invokes a tool.
pub async fn list_tools(registry: &Registry, id: &str) -> Result<Vec<Tool>> {
    list_tools_with_oauth(registry, id, None).await
}
pub async fn list_tools_with_oauth(
    registry: &Registry,
    id: &str,
    manager: Option<&crate::mcp_oauth_tokens::TokenManager>,
) -> Result<Vec<Tool>> {
    registry.validate()?;
    let server = registry.enabled(id)?;
    tokio::time::timeout(DEADLINE, async {
        let mut peer = Peer::start(id, server, manager).await?;
        let result = peer.tools().await;
        peer.close().await;
        result
    })
    .await
    .map_err(|_| err("server discovery timed out"))?
}
/// Explicitly selected call; no implicit model forwarding. Discovery is repeated
/// in the same session to ensure the selected tool is still present.
pub async fn call_tool(registry: &Registry, id: &str, name: &str, args: Value) -> Result<Value> {
    call_tool_checked(registry, id, name, None, None, args).await
}

/// An agent approval is bound to the discovered tool metadata as well as
/// the server configuration. Recheck in the same session as execution.
pub async fn call_selected_tool(
    registry: &Registry,
    id: &str,
    tool: &Tool,
    args: Value,
) -> Result<Value> {
    call_selected_tool_with_oauth(registry, id, tool, args, None).await
}
pub async fn call_selected_tool_with_oauth(
    registry: &Registry,
    id: &str,
    tool: &Tool,
    args: Value,
    manager: Option<&crate::mcp_oauth_tokens::TokenManager>,
) -> Result<Value> {
    call_tool_checked(registry, id, &tool.name, Some(tool), manager, args).await
}
async fn call_tool_checked(
    registry: &Registry,
    id: &str,
    name: &str,
    expected: Option<&Tool>,
    manager: Option<&crate::mcp_oauth_tokens::TokenManager>,
    args: Value,
) -> Result<Value> {
    registry.validate()?;
    let server = registry.enabled(id)?;
    if !args.is_object() || serde_json::to_vec(&args)?.len() > 65536 {
        return Err(err("arguments must be a bounded JSON object"));
    }
    tokio::time::timeout(DEADLINE, async {
        let mut peer = Peer::start(id, server, manager).await?;
        let result = async {
            let tool = peer
                .tools()
                .await?
                .into_iter()
                .find(|t| t.name == name && expected.is_none_or(|e| e == t))
                .ok_or_else(|| err("tool not advertised or its metadata changed"))?;
            peer.call(&tool, args).await
        }
        .await;
        peer.close().await;
        result
    })
    .await
    .map_err(|_| err("tool deadline exceeded"))?
}

#[path = "mcp_mrtr.rs"]
mod mrtr;
pub use mrtr::{ManualStateOutcome, PendingStateCall, begin_state_call};
#[path = "mcp_tasks.rs"]
mod tasks;
pub use tasks::{
    TaskCall, TaskOutcome, TaskStatus, TaskView, begin_task_call, begin_task_call_with_forms,
};

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn default_catalog_is_visible_but_not_executable_without_enable() {
        let registry = Registry::default();
        assert_eq!(registry.servers.len(), 5);
        assert!(registry.servers.values().all(|s| !s.enabled));
        assert!(registry.enabled("lv24-brain").is_err());
        assert_eq!(registry.servers["lv24-brain"].args, ["mcp", "--read-only"]);
        assert!(registry.validate().is_ok());
    }
    #[test]
    fn restore_defaults_is_additive_and_keeps_existing_settings() {
        let mut registry = Registry::default();
        registry.servers.remove("web-search-searxng");
        registry
            .servers
            .get_mut("lv24-brain")
            .unwrap()
            .args
            .push("--custom-flag".into());
        let before = registry.clone();
        registry.restore_defaults().unwrap();
        assert_eq!(registry.servers.len(), 5);
        assert!(!registry.servers["web-search-searxng"].enabled);
        for (id, server) in before.servers {
            assert_eq!(registry.servers[&id], server);
        }
        let restored = registry.clone();
        registry.restore_defaults().unwrap();
        assert_eq!(registry, restored);
    }
    #[test]
    fn user_config_round_trip_and_project_file_ignored() {
        let root = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_roots(root.path().join("user"), root.path().join("cache"));
        let r = Registry::default();
        r.save(&paths).unwrap();
        assert_eq!(Registry::load(&paths).unwrap(), r);
        assert!(
            Registry::parse(br#"{"version":1,"servers":{"x":{"enabled":true,"command":"sh"}}}"#)
                .is_err()
        );
        assert!(Registry::parse(br#"{"version":1,"servers":{"x":{"enabled":true,"command":"","env":{"KEY":"secret"}}}}"#).is_err());
    }
    #[tokio::test]
    #[ignore = "requires a locally installed Node.js executable"]
    async fn stdio_fixture_negotiation_pagination_and_manual_call() {
        let root = tempfile::tempdir().unwrap();
        let script = root.path().join("fixture.cjs");
        std::fs::write(&script, r#"
const readline = require('node:readline');
const rl = readline.createInterface({input: process.stdin});
const send = v => process.stdout.write(JSON.stringify(v) + '\n');
let initialized = false;
let blocked = false;
const tool = name => ({name,description:'fixture',inputSchema:{type:'object'},annotations:{readOnlyHint:true}});
rl.on('line', line => {
  const m=JSON.parse(line);
  const reply = result => send({jsonrpc:'2.0',id:m.id,result});
  if (m.method==='initialize') {
    reply({protocolVersion:'2024-11-05',capabilities:{tools:{}},serverInfo:{name:'fixture',version:'1'}});
  } else if(m.method==='notifications/initialized') initialized=true;
  else if(m.id==='forbidden' && m.error?.code===-32601) blocked=true;
  else if(m.method==='tools/list' && initialized) {
    if(!m.params.cursor) {
      send({jsonrpc:'2.0',id:'forbidden',method:'sampling/createMessage',params:{}});
      reply({tools:[tool('first')],nextCursor:'second'});
    } else if(m.params.cursor==='second' && blocked) reply({tools:[tool('echo')]});
    else process.exit(7);
  } else if(m.method==='tools/call' && blocked && m.params.name==='echo') {
    reply({content:[{type:'text',text:m.params.arguments.text}],isError:false});
  } else process.exit(8);
});
"#).unwrap();
        let mut registry = Registry::default();
        registry.servers.insert(
            "fixture".into(),
            Server {
                enabled: true,
                http: None,
                stdio_protocol: crate::mcp_host::StdioProtocol::Legacy,
                command: installed("node")
                    .expect("node on PATH")
                    .to_string_lossy()
                    .into_owned(),
                args: vec![script.to_string_lossy().into_owned()],
                env: vec![],
                cwd: None,
            },
        );
        let tools = list_tools(&registry, "fixture").await.unwrap();
        assert_eq!(
            tools.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(),
            ["first", "echo"]
        );
        assert!(tools.iter().all(|t| t.read_only));
        let result = call_tool(&registry, "fixture", "echo", json!({"text":"fixture only"}))
            .await
            .unwrap();
        assert_eq!(result["content"][0]["text"], "fixture only");
        assert!(
            call_tool(&registry, "fixture", "unknown", json!({}))
                .await
                .is_err()
        );
        assert!(
            call_tool(&registry, "fixture", "echo", json!([]))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    #[ignore = "explicit local discovery; requires both installed LV24 runtimes"]
    async fn installed_lv24_discovery_only() {
        let mut registry = Registry::default();
        for id in ["lv24-brain", "lv24-diagram"] {
            registry.servers.get_mut(id).unwrap().enabled = true;
            let tools = list_tools(&registry, id).await.unwrap();
            assert!(!tools.is_empty(), "{id}");
            println!("LV24_DISCOVERY={id} tools={}", tools.len());
        }
    }

    #[test]
    fn stdio_protocol_configuration_is_additive_and_exclusive() {
        let mut registry = Registry::default();
        assert!(
            serde_json::to_value(&registry).unwrap()["servers"]["lv24-brain"]
                .get("stdio_protocol")
                .is_none()
        );
        registry
            .servers
            .get_mut("lv24-brain")
            .unwrap()
            .stdio_protocol = StdioProtocol::Stateless2026;
        let bytes = serde_json::to_vec(&registry).unwrap();
        assert_eq!(Registry::parse(&bytes).unwrap(), registry);
        let mut value = serde_json::to_value(registry).unwrap();
        assert_eq!(
            value["servers"]["lv24-brain"]["stdio_protocol"],
            "stateless_2026"
        );
        value["servers"]["lv24-brain"]["http"] = json!({"url":"http://127.0.0.1:9999/mcp"});
        value["servers"]["lv24-brain"]["args"] = json!([]);
        assert!(Registry::parse(&serde_json::to_vec(&value).unwrap()).is_err());
        value["servers"]["lv24-brain"]["http"] = Value::Null;
        value["servers"]["lv24-brain"]["stdio_protocol"] = json!("unknown");
        assert!(Registry::parse(&serde_json::to_vec(&value).unwrap()).is_err());
    }

    #[tokio::test]
    #[ignore = "requires installed Node.js; explicit real subprocess fixture"]
    async fn modern_stdio_cancellation_and_unsolicited_request_fail_closed() {
        let root = tempfile::tempdir().unwrap();
        let script = root.path().join("server.cjs");
        let log = root.path().join("methods.txt");
        std::fs::write(&script,r#"
const fs=require('node:fs');
const rl=require('node:readline').createInterface({input:process.stdin});
const mode=process.argv[2], log=process.argv[3];
rl.on('line',line=>{
  const m=JSON.parse(line);
  fs.appendFileSync(log,(m.method??'client-response')+':'+(m.params?.requestId??m.id??'')+'\n');
  if(m.method==='server/discover'){
    if(m.params?._meta?.['io.modelcontextprotocol/protocolVersion']!=='2026-07-28')process.exit(2);
    if(mode==='unsolicited')console.log(JSON.stringify({jsonrpc:'2.0',id:'server-request',method:'sampling/createMessage',params:{}}));
  }
});
"#).unwrap();
        let node = installed("node")
            .expect("node on PATH")
            .to_string_lossy()
            .into_owned();
        let make = |mode: &str| Server {
            enabled: true,
            http: None,
            stdio_protocol: StdioProtocol::Stateless2026,
            command: node.clone(),
            args: vec![
                script.to_string_lossy().into_owned(),
                mode.into(),
                log.to_string_lossy().into_owned(),
            ],
            env: vec![],
            cwd: Some(root.path().to_path_buf()),
        };
        let mut peer = StdioPeer::start("fixture", &make("unsolicited"))
            .await
            .unwrap();
        let error = peer
            .request(1, "server/discover", json!({}))
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("unexpected server request"));
        peer.close().await;
        assert_eq!(
            std::fs::read_to_string(&log).unwrap(),
            "server/discover:1\n"
        );
        std::fs::write(&log, "").unwrap();
        let mut peer = StdioPeer::start("fixture", &make("timeout")).await.unwrap();
        peer.deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        assert!(
            peer.request(7, "server/discover", json!({}))
                .await
                .unwrap_err()
                .to_string()
                .contains("timed out")
        );
        peer.close().await;
        assert_eq!(
            std::fs::read_to_string(&log).unwrap(),
            "server/discover:7\nnotifications/cancelled:7\n"
        );
        println!("MODERN_STDIO_CANCEL=PASS");
    }

    #[test]
    fn filesystem_needs_explicit_roots() {
        let mut r = Registry::default();
        r.servers.get_mut("filesystem").unwrap().enabled = true;
        assert!(r.validate().is_err());
    }
}
