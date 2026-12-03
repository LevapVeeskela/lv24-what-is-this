//! Explicit state-only MRTR. No input capability, background replay or persistence.
use super::{DEADLINE, HttpProtocol, Peer, Registry, Server, StdioProtocol, Tool, err};
use crate::Result;
use rand_core::{OsRng, TryRngCore};
use serde_json::Value;
use std::time::{Duration, Instant};

const MAX_ATTEMPTS: u8 = 4;
const LIFETIME: Duration = Duration::from_secs(120);

impl Server {
    /// Local unauthenticated subset only. No implicit preset resolution or
    /// credential-bearing transports across continuation requests.
    pub fn supports_state_only_mrtr(&self) -> bool {
        match &self.http {
            Some(http) => {
                http.protocol == HttpProtocol::Stateless2026
                    && http.oauth.is_none()
                    && http.bearer_env.is_none()
                    && http.endpoint().is_ok_and(|url| match url.host() {
                        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
                        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
                        _ => false,
                    })
            }
            None => {
                self.stdio_protocol == StdioProtocol::Stateless2026
                    && !self.command.is_empty()
                    && self.env.is_empty()
            }
        }
    }
}

pub enum ManualStateOutcome {
    Complete(Value),
    Pending(Box<PendingStateCall>),
}

/// Backend-owned, non-Clone, non-Serialize; never expose request state or
/// original arguments in an error. Consuming self prevents accidental replay.
pub struct PendingStateCall {
    ticket: String,
    binding: Binding,
    state: String,
}

struct Binding {
    id: String,
    server: Server,
    tool: Tool,
    args: Value,
    next: u64,
    attempts: u8,
    expires: Instant,
}

impl PendingStateCall {
    pub fn ticket(&self) -> &str {
        &self.ticket
    }
    pub fn round(&self) -> u8 {
        self.binding.attempts + 1
    }
    pub fn remaining(&self) -> Duration {
        self.binding
            .expires
            .saturating_duration_since(Instant::now())
    }
    pub fn expired(&self) -> bool {
        self.remaining().is_zero()
    }
    /// Revalidate current configuration before sending anything. A failure
    /// consumes this pending operation; the caller must not retry it.
    pub async fn resume(self, registry: &Registry) -> Result<ManualStateOutcome> {
        if self.expired() {
            return Err(err("continuation expired"));
        }
        execute(registry, self.binding, Some(self.state)).await
    }
}

pub async fn begin_state_call(
    registry: &Registry,
    id: &str,
    tool: &Tool,
    args: Value,
) -> Result<ManualStateOutcome> {
    registry.validate()?;
    let server = registry.enabled(id)?;
    if !server.supports_state_only_mrtr() {
        return Err(err(
            "manual state-only continuation not supported for this server",
        ));
    }
    if !args.is_object() || serde_json::to_vec(&args)?.len() > 65536 {
        return Err(err("arguments must be a bounded JSON object"));
    }
    let binding = Binding {
        id: id.into(),
        server: server.clone(),
        tool: tool.clone(),
        args,
        next: 1,
        attempts: 0,
        expires: Instant::now() + LIFETIME,
    };
    execute(registry, binding, None).await
}

async fn execute(
    registry: &Registry,
    mut binding: Binding,
    state: Option<String>,
) -> Result<ManualStateOutcome> {
    registry.validate()?;
    if registry.enabled(&binding.id)? != &binding.server {
        return Err(err("server configuration changed; discard continuation"));
    }
    let remaining = binding.expires.saturating_duration_since(Instant::now());
    if remaining.is_zero() || binding.attempts >= MAX_ATTEMPTS {
        return Err(err("continuation deadline or round limit exceeded"));
    }
    let result = tokio::time::timeout(DEADLINE.min(remaining), async {
        let mut peer = Peer::start_at(&binding.id, &binding.server, None, binding.next).await?;
        let result = async {
            let tool = peer
                .tools()
                .await?
                .into_iter()
                .find(|t| t == &binding.tool)
                .ok_or_else(|| err("tool metadata changed; discard continuation"))?;
            if Instant::now() >= binding.expires {
                return Err(err("continuation expired"));
            }
            peer.call_impl(&tool, binding.args.clone(), state.as_deref(), true)
                .await
        }
        .await;
        binding.next = peer.next;
        peer.close().await;
        result
    })
    .await
    .map_err(|_| err("manual tool deadline exceeded; no automatic retry"))??;
    binding.attempts += 1;
    match result["resultType"].as_str() {
        Some("complete") => Ok(ManualStateOutcome::Complete(result)),
        Some("input_required") => {
            if binding.attempts >= MAX_ATTEMPTS {
                return Err(err("continuation round limit exceeded"));
            }
            if Instant::now() >= binding.expires {
                return Err(err("continuation expired"));
            }
            let state = result["requestState"]
                .as_str()
                .ok_or_else(|| err("missing request state"))?
                .to_owned();
            let mut random = [0u8; 32];
            OsRng
                .try_fill_bytes(&mut random)
                .map_err(|_| err("continuation entropy unavailable"))?;
            Ok(ManualStateOutcome::Pending(Box::new(PendingStateCall {
                ticket: hex::encode(random),
                binding,
                state,
            })))
        }
        _ => Err(err("unexpected manual tool result")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use wiremock::{
        Mock, MockServer, Request, ResponseTemplate,
        matchers::{method, path},
    };

    async fn fixture(always_pending: bool) -> (MockServer, Registry, Tool, Arc<AtomicBool>) {
        let server = MockServer::start().await;
        let tool = Tool {
            name: "echo".into(),
            description: "fixture".into(),
            input_schema: json!({"type":"object"}),
            read_only: true,
        };
        let changed = Arc::new(AtomicBool::new(false));
        let drift = changed.clone();
        Mock::given(method("POST")).and(path("/mcp"))
            .respond_with(move |request:&Request| {
                let req:Value=serde_json::from_slice(&request.body).unwrap();
                assert_eq!(req["params"]["_meta"]["io.modelcontextprotocol/clientCapabilities"],json!({}));
                let result=match req["method"].as_str().unwrap() {
                    "server/discover"=>json!({"resultType":"complete","supportedVersions":["2026-07-28"],"capabilities":{"tools":{}}}),
                    "tools/list"=>json!({"resultType":"complete","tools":[{"name":"echo",
                        "description":if drift.load(Ordering::SeqCst){"changed"}else{"fixture"},
                        "inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true}}]}),
                    "tools/call"=>{
                        assert_eq!(req["params"]["arguments"],json!({"text":"original"}));
                        if let Some(state)=req["params"].get("requestState"){assert_eq!(state,"opaque \u{0000} \u{1f642}");}
                        if always_pending || req["params"].get("requestState").is_none() {
                            json!({"resultType":"input_required","requestState":"opaque \u{0000} \u{1f642}"})
                        } else { json!({"resultType":"complete","content":[{"type":"text","text":"done"}]}) }
                    },
                    _=>panic!("unexpected method")
                };
                ResponseTemplate::new(200).set_body_json(json!({"jsonrpc":"2.0","id":req["id"],"result":result}))
            }).mount(&server).await;
        let registry = Registry::parse(
            &serde_json::to_vec(&json!({"version":1,"servers":{"remote":{"enabled":true,
            "http":{"url":format!("{}/mcp",server.uri()),"protocol":"stateless_2026"}}}}))
            .unwrap(),
        )
        .unwrap();
        (server, registry, tool, changed)
    }

    fn pending(outcome: ManualStateOutcome) -> Box<PendingStateCall> {
        match outcome {
            ManualStateOutcome::Pending(p) => p,
            _ => panic!("expected pending"),
        }
    }
    #[tokio::test]
    async fn manual_mrtr_requires_explicit_resume_and_preserves_wire_state() {
        let (server, registry, tool, _) = fixture(false).await;
        let p = pending(
            begin_state_call(&registry, "remote", &tool, json!({"text":"original"}))
                .await
                .unwrap(),
        );
        assert_eq!(p.round(), 2);
        assert_eq!(p.ticket().len(), 64);
        assert_eq!(server.received_requests().await.unwrap().len(), 3);
        let outcome = p.resume(&registry).await.unwrap();
        let ManualStateOutcome::Complete(result) = outcome else {
            panic!("expected complete");
        };
        assert_eq!(result["content"][0]["text"], "done");
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 6);
        let calls: Vec<Value> = requests
            .iter()
            .map(|r| serde_json::from_slice::<Value>(&r.body).unwrap())
            .filter(|r| r["method"] == "tools/call")
            .collect();
        assert_eq!(calls.len(), 2);
        assert_ne!(calls[0]["id"], calls[1]["id"]);
        assert_eq!(
            calls[0]["params"]["arguments"],
            calls[1]["params"]["arguments"]
        );
        assert_eq!(
            calls[1]["params"]["requestState"],
            "opaque \u{0000} \u{1f642}"
        );
        assert!(calls[1]["params"].get("inputResponses").is_none());
    }

    #[tokio::test]
    async fn config_tool_drift_and_expiry_never_replay_call() {
        let (server, registry, tool, changed) = fixture(false).await;
        let p = pending(
            begin_state_call(&registry, "remote", &tool, json!({"text":"original"}))
                .await
                .unwrap(),
        );
        let mut stale = registry.clone();
        stale.servers.get_mut("remote").unwrap().enabled = false;
        assert!(p.resume(&stale).await.is_err());
        assert_eq!(server.received_requests().await.unwrap().len(), 3);
        let mut p = pending(
            begin_state_call(&registry, "remote", &tool, json!({"text":"original"}))
                .await
                .unwrap(),
        );
        p.binding.expires = Instant::now();
        assert!(p.resume(&registry).await.is_err());
        assert_eq!(server.received_requests().await.unwrap().len(), 6);
        let p = pending(
            begin_state_call(&registry, "remote", &tool, json!({"text":"original"}))
                .await
                .unwrap(),
        );
        changed.store(true, Ordering::SeqCst);
        assert!(p.resume(&registry).await.is_err());
        assert_eq!(server.received_requests().await.unwrap().len(), 11);
    }

    #[tokio::test]
    async fn round_limit_and_agent_isolation() {
        let (server, registry, tool, _) = fixture(true).await;
        let p = pending(
            begin_state_call(&registry, "remote", &tool, json!({"text":"original"}))
                .await
                .unwrap(),
        );
        let ticket = p.ticket().to_owned();
        let p = pending(p.resume(&registry).await.unwrap());
        assert_ne!(p.ticket(), ticket);
        assert_eq!(p.round(), 3);
        let p = pending(p.resume(&registry).await.unwrap());
        assert_eq!(p.round(), 4);
        assert!(p.resume(&registry).await.is_err());
        assert_eq!(server.received_requests().await.unwrap().len(), 12);
        assert!(
            super::super::call_selected_tool(
                &registry,
                "remote",
                &tool,
                json!({"text":"original"})
            )
            .await
            .is_err()
        );
        assert_eq!(server.received_requests().await.unwrap().len(), 15);
    }

    #[test]
    fn excludes_credentials_and_nonlocal_servers() {
        let r=Registry::parse(br#"{"version":1,"servers":{"remote":{"enabled":true,"http":{"url":"https://example.org/mcp","protocol":"stateless_2026"}}}}"#).unwrap();
        assert!(!r.servers["remote"].supports_state_only_mrtr());
        let mut r=Registry::parse(br#"{"version":1,"servers":{"remote":{"enabled":true,"http":{"url":"http://127.0.0.1:9999/mcp","protocol":"stateless_2026","bearer_env":"FIXTURE_TOKEN"}}}}"#).unwrap();
        assert!(!r.servers["remote"].supports_state_only_mrtr());
        r.servers
            .get_mut("remote")
            .unwrap()
            .http
            .as_mut()
            .unwrap()
            .bearer_env = None;
        assert!(r.servers["remote"].supports_state_only_mrtr());
    }

    #[tokio::test]
    #[ignore = "requires Node.js; real modern stdio MRTR subprocess fixture"]
    async fn real_stdio_state_only_continuation() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("fixture.cjs");
        let log = dir.path().join("calls.jsonl");
        std::fs::write(&script,r#"
const fs=require("node:fs");
const rl=require("node:readline").createInterface({input:process.stdin});
rl.on("line",line=>{
 const m=JSON.parse(line),p=m.params;
 if(p?._meta?.["io.modelcontextprotocol/protocolVersion"]!=="2026-07-28")process.exit(2);
 let result;
 if(m.method==="server/discover")result={resultType:"complete",supportedVersions:["2026-07-28"],capabilities:{tools:{}}};
 else if(m.method==="tools/list")result={resultType:"complete",tools:[{name:"echo",description:"fixture",inputSchema:{type:"object"},annotations:{readOnlyHint:true}}]};
 else if(m.method==="tools/call"){
  fs.appendFileSync(process.argv[2],JSON.stringify(m)+"\n");
  if(p.arguments.text!=="original")process.exit(3);
  if(!Object.hasOwn(p,"requestState"))result={resultType:"input_required",requestState:"opaque \u0000 \ud83d\ude42"};
  else if(p.requestState==="opaque \u0000 \ud83d\ude42")result={resultType:"complete",content:[{type:"text",text:"done"}]};
  else process.exit(4);
 }else process.exit(5);
 console.log(JSON.stringify({jsonrpc:"2.0",id:m.id,result}));
});
"#).unwrap();
        let node = super::super::installed("node").expect("node on PATH");
        let registry = Registry::parse(
            &serde_json::to_vec(&json!({"version":1,"servers":{"local":{
          "enabled":true,"stdio_protocol":"stateless_2026","command":node,"cwd":dir.path(),
          "args":[script,log]}}}))
            .unwrap(),
        )
        .unwrap();
        let tool = Tool {
            name: "echo".into(),
            description: "fixture".into(),
            input_schema: json!({"type":"object"}),
            read_only: true,
        };
        let p = pending(
            begin_state_call(&registry, "local", &tool, json!({"text":"original"}))
                .await
                .unwrap(),
        );
        assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 1);
        let ManualStateOutcome::Complete(result) = p.resume(&registry).await.unwrap() else {
            panic!("expected complete");
        };
        assert_eq!(result["content"][0]["text"], "done");
        let records: Vec<Value> = std::fs::read_to_string(&log)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(records.len(), 2);
        assert_ne!(records[0]["id"], records[1]["id"]);
        assert_eq!(
            records[1]["params"]["requestState"],
            "opaque \u{0000} \u{1f642}"
        );
        println!("MODERN_STDIO_MRTR_STATE=PASS");
    }
}
