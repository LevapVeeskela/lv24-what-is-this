//! Explicit local HTTP Tasks extension. No task input capabilities or durable
//! storage; a task handle is backend-owned, and no original call is replayed.
use super::{DEADLINE, Peer, Registry, Server, Tool, Transport, err};
use crate::{
    Result,
    mcp_elicitation::{FormRequest, InputLedger},
};
use rand_core::{OsRng, TryRngCore};
use serde::Serialize;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const MAX_LIFETIME: Duration = Duration::from_secs(300);
const MAX_POLLS: u16 = 120;
const MIN_POLL_MS: u64 = 1000;

impl Server {
    pub fn supports_manual_tasks(&self) -> bool {
        self.http.is_some() && self.supports_state_only_mrtr()
    }
}

#[derive(Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Working,
    InputRequired,
    Completed,
    Cancelled,
    Failed,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskView {
    pub status: TaskStatus,
    pub poll_after_ms: u64,
    pub result: Option<Value>,
    pub forms: Vec<FormRequest>,
}

pub enum TaskOutcome {
    Complete(Value),
    Task(Box<TaskCall>),
}

/// Server task ID, transport and configuration never cross IPC.
pub struct TaskCall {
    ticket: String,
    id: String,
    server: Server,
    task_id: String,
    created: String,
    peer: Peer,
    start: Instant,
    expires: Instant,
    next_poll: Instant,
    polls: u16,
    view: TaskView,
    forms_enabled: bool,
    inputs: InputLedger,
}

fn parse_status(value: &Value) -> Result<TaskStatus> {
    match value["status"].as_str() {
        Some("working") => Ok(TaskStatus::Working),
        Some("input_required") => Ok(TaskStatus::InputRequired),
        Some("completed") => Ok(TaskStatus::Completed),
        Some("cancelled") => Ok(TaskStatus::Cancelled),
        Some("failed") => Ok(TaskStatus::Failed),
        _ => Err(err("invalid task status")),
    }
}

fn valid_task(value: &Value, kind: &str) -> Result<()> {
    if !value.is_object() {
        return Err(err("invalid task envelope"));
    }
    let mut normalized = value.clone();
    normalized["resultType"] = json!("task");
    // Detailed status has separate status-specific fields. Validate base
    // metadata with the existing creation classifier, then validate payload.
    if let Some(obj) = normalized.as_object_mut() {
        obj.remove("inputRequests");
        obj.remove("result");
        obj.remove("error");
    }
    crate::mcp_result::classify("tools/call", &normalized)?;
    if value["resultType"] != kind
        || value.get("requestState").is_some()
        || value.get("task").is_some()
    {
        return Err(err("invalid task envelope"));
    }
    let status = parse_status(value)?;
    if kind == "task" {
        if ["result", "error", "inputRequests"]
            .iter()
            .any(|k| value.get(*k).is_some())
        {
            return Err(err("task creation contains unexpected payload"));
        }
        return Ok(());
    }
    let ok = match status {
        TaskStatus::Working | TaskStatus::Cancelled => ["result", "error", "inputRequests"]
            .iter()
            .all(|k| value.get(*k).is_none()),
        TaskStatus::InputRequired => {
            value["inputRequests"]
                .as_object()
                .is_some_and(|m| !m.is_empty() && m.len() <= 16)
                && value.get("result").is_none()
                && value.get("error").is_none()
        }
        TaskStatus::Completed => {
            value["result"].is_object()
                && value.get("error").is_none()
                && value.get("inputRequests").is_none()
        }
        TaskStatus::Failed => {
            value["error"]["code"].as_i64().is_some()
                && value["error"]["message"].is_string()
                && value.get("result").is_none()
                && value.get("inputRequests").is_none()
        }
    };
    if !ok {
        return Err(err("invalid task status payload"));
    }
    Ok(())
}

fn interval(value: &Value) -> Duration {
    Duration::from_millis(
        value["pollIntervalMs"]
            .as_u64()
            .unwrap_or(2000)
            .max(MIN_POLL_MS),
    )
}
fn expiration(start: Instant, value: &Value) -> Instant {
    start
        + MAX_LIFETIME.min(
            value["ttlMs"]
                .as_u64()
                .map(Duration::from_millis)
                .unwrap_or(MAX_LIFETIME),
        )
}
fn terminal(status: TaskStatus) -> bool {
    matches!(
        status,
        TaskStatus::Completed | TaskStatus::Cancelled | TaskStatus::Failed
    )
}

impl TaskCall {
    pub fn ticket(&self) -> &str {
        &self.ticket
    }
    pub fn view(&self) -> &TaskView {
        &self.view
    }
    pub fn remaining(&self) -> Duration {
        self.expires.saturating_duration_since(Instant::now())
    }
    pub fn expired(&self) -> bool {
        self.remaining().is_zero()
    }
    pub fn finished(&self) -> bool {
        terminal(self.view.status)
    }
    fn validate(&self, registry: &Registry) -> Result<()> {
        registry.validate()?;
        if registry.enabled(&self.id)? != &self.server || !self.server.supports_manual_tasks() {
            return Err(err("task server configuration changed"));
        }
        if self.expired() {
            return Err(err("task tracking expired; remote execution may continue"));
        }
        Ok(())
    }
    pub async fn poll(&mut self, registry: &Registry) -> Result<()> {
        self.validate(registry)?;
        if self.finished() {
            return Err(err("task is already terminal"));
        }
        if Instant::now() < self.next_poll {
            return Err(err("task polling interval has not elapsed"));
        }
        if self.polls >= MAX_POLLS {
            return Err(err("task polling limit exceeded"));
        }
        self.polls += 1;
        let value = tokio::time::timeout(
            DEADLINE.min(self.remaining()),
            self.peer
                .request("tasks/get", json!({"taskId":self.task_id})),
        )
        .await
        .map_err(|_| err("task status deadline exceeded"))??;
        valid_task(&value, "complete")?;
        if value["taskId"] != self.task_id || value["createdAt"] != self.created {
            return Err(err("task identity changed"));
        }
        let mut status = parse_status(&value)?;
        let forms = if status == TaskStatus::InputRequired && self.forms_enabled {
            match self.inputs.observe(&value["inputRequests"])? {
                Some(batch) => batch.forms().to_vec(),
                None => {
                    status = TaskStatus::Working;
                    Vec::new()
                }
            }
        } else {
            self.inputs.clear_outstanding();
            Vec::new()
        };
        let result = if status == TaskStatus::Completed {
            let mut result = value["result"].clone();
            // The nested result is a normal CallToolResult. Some servers
            // omit the discriminator inside the nested object.
            if result.get("resultType").is_none() {
                result["resultType"] = json!("complete");
            }
            Some(crate::mcp_result::require_complete("tools/call", result)?)
        } else {
            None
        };
        self.expires = self.expires.min(expiration(self.start, &value));
        let delay = interval(&value);
        self.next_poll = Instant::now().checked_add(delay).unwrap_or(self.expires);
        self.view = TaskView {
            status,
            poll_after_ms: delay.as_millis().min(u64::MAX as u128) as u64,
            result,
            forms,
        };
        Ok(())
    }
    /// Send only schema-validated responses to currently outstanding requests.
    /// The ledger consumes IDs before network IO; never retry after a lost ACK.
    /// Local validation only; a failed check never sends or consumes input.
    pub fn check_responses(&self, registry: &Registry, responses: &Value) -> Result<bool> {
        self.validate(registry)?;
        if !self.forms_enabled
            || self.view.status != TaskStatus::InputRequired
            || self.view.forms.is_empty()
        {
            return Err(err("no approved task input is outstanding"));
        }
        Ok(self.inputs.check(responses).is_ok())
    }
    pub async fn update(&mut self, registry: &Registry, responses: Value) -> Result<()> {
        self.validate(registry)?;
        if !self.forms_enabled
            || self.view.status != TaskStatus::InputRequired
            || self.view.forms.is_empty()
        {
            return Err(err("no approved task input is outstanding"));
        }
        let responses = self.inputs.consume(&responses)?;
        self.view.forms.clear();
        let value = tokio::time::timeout(
            DEADLINE.min(self.remaining()),
            self.peer.request(
                "tasks/update",
                json!({"taskId":self.task_id,"inputResponses":responses}),
            ),
        )
        .await
        .map_err(|_| err("task update delivery uncertain; no retry"))??;
        if value
            .as_object()
            .is_none_or(|m| m.keys().any(|k| k != "resultType" && k != "_meta"))
            || value["resultType"] != "complete"
        {
            return Err(err("invalid task update acknowledgement"));
        }
        self.view.status = TaskStatus::Working;
        self.next_poll = Instant::now()
            .checked_add(Duration::from_millis(self.view.poll_after_ms))
            .unwrap_or(self.expires);
        Ok(())
    }
    /// Ack means intent accepted, not that execution actually stopped.
    pub async fn cancel(mut self, registry: &Registry) -> Result<()> {
        self.validate(registry)?;
        if self.finished() {
            return Err(err("task is already terminal"));
        }
        let value = tokio::time::timeout(
            DEADLINE.min(self.remaining()),
            self.peer
                .request("tasks/cancel", json!({"taskId":self.task_id})),
        )
        .await
        .map_err(|_| err("task cancellation delivery uncertain"))??;
        if value
            .as_object()
            .is_none_or(|m| m.keys().any(|k| k != "resultType" && k != "_meta"))
            || value["resultType"] != "complete"
        {
            return Err(err("invalid cancellation acknowledgement"));
        }
        Ok(())
    }
}

pub async fn begin_task_call(
    registry: &Registry,
    id: &str,
    tool: &Tool,
    args: Value,
) -> Result<TaskOutcome> {
    begin_task_call_with_forms(registry, id, tool, args, false).await
}

pub async fn begin_task_call_with_forms(
    registry: &Registry,
    id: &str,
    tool: &Tool,
    args: Value,
    allow_forms: bool,
) -> Result<TaskOutcome> {
    registry.validate()?;
    let server = registry.enabled(id)?;
    if !server.supports_manual_tasks() {
        return Err(err(
            "Tasks require explicit local unauthenticated modern HTTP",
        ));
    }
    if !args.is_object() || serde_json::to_vec(&args)?.len() > 65536 {
        return Err(err("arguments must be a bounded JSON object"));
    }
    tokio::time::timeout(DEADLINE, async {
        let mut peer = Peer::start(id, server, None).await?;
        if !peer.tasks_advertised {
            return Err(err(
                "server did not advertise Tasks extension; tool not invoked",
            ));
        }
        let selected = peer
            .tools()
            .await?
            .into_iter()
            .find(|t| t == tool)
            .ok_or_else(|| err("tool metadata changed"))?;
        // Only the explicitly approved tool call and subsequent tasks/* carry
        // the negotiated extension. Probes and Agent paths never do.
        let Transport::Http(http) = &mut peer.transport else {
            return Err(err("unsupported Tasks transport"));
        };
        http.enable_tasks();
        if allow_forms {
            http.enable_forms();
        }
        let mut random = [0u8; 32];
        OsRng
            .try_fill_bytes(&mut random)
            .map_err(|_| err("task ticket entropy unavailable"))?;
        let value = peer.call(&selected, args).await?;
        if value["resultType"] == "complete" {
            return Ok(TaskOutcome::Complete(value));
        }
        valid_task(&value, "task")?;
        let start = Instant::now();
        let delay = interval(&value);
        let expires = expiration(start, &value);
        // Even a terminal creation seed has no result: retrieve via tasks/get.
        let view = TaskView {
            status: TaskStatus::Working,
            poll_after_ms: delay.as_millis().min(u64::MAX as u128) as u64,
            result: None,
            forms: Vec::new(),
        };
        Ok(TaskOutcome::Task(Box::new(TaskCall {
            ticket: hex::encode(random),
            id: id.into(),
            server: server.clone(),
            task_id: value["taskId"]
                .as_str()
                .ok_or_else(|| err("missing task id"))?
                .to_owned(),
            created: value["createdAt"]
                .as_str()
                .ok_or_else(|| err("missing task creation"))?
                .to_owned(),
            peer,
            start,
            expires,
            next_poll: start.checked_add(delay).unwrap_or(expires),
            polls: 0,
            view,
            forms_enabled: allow_forms,
            inputs: InputLedger::default(),
        })))
    })
    .await
    .map_err(|_| err("tool deadline exceeded; no automatic retry"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use wiremock::{
        Mock, MockServer, Request, ResponseTemplate,
        matchers::{method, path},
    };

    fn task(kind: &str, status: &str) -> Value {
        json!({"resultType":kind,"taskId":"private-task","status":status,"createdAt":"2026-12-03T00:00:00Z","lastUpdatedAt":"2026-12-03T00:00:01Z","ttlMs":60000,"pollIntervalMs":1500})
    }
    async fn fixture(
        advertise: bool,
        mode: &'static str,
    ) -> (MockServer, Registry, Tool, Arc<AtomicUsize>) {
        let server = MockServer::start().await;
        let polls = Arc::new(AtomicUsize::new(0));
        let count = polls.clone();
        Mock::given(method("POST")).and(path("/mcp")).respond_with(move |request:&Request|{
            let r:Value=serde_json::from_slice(&request.body).unwrap();
            let method=r["method"].as_str().unwrap();
            let caps=&r["params"]["_meta"]["io.modelcontextprotocol/clientCapabilities"];
            assert_eq!(request.headers.get("mcp-method").unwrap().to_str().unwrap(),method);
            let task_caps=if mode=="forms"{json!({"extensions":{"io.modelcontextprotocol/tasks":{}},"elicitation":{"form":{}}})}else{json!({"extensions":{"io.modelcontextprotocol/tasks":{}}})};
            let result=match method{
                "server/discover"=>{
                    assert_eq!(caps,&json!({}));
                    let mut v=json!({"resultType":"complete","supportedVersions":["2026-07-28"],"capabilities":{"tools":{}}});
                    if advertise{v["capabilities"]["extensions"]=json!({"io.modelcontextprotocol/tasks":{}});}
                    v
                },
                "tools/list"=>{assert_eq!(caps,&json!({}));json!({"resultType":"complete","tools":[{"name":"echo","description":"fixture","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true}}]})},
                "tools/call"=>{
                    assert_eq!(r["params"]["arguments"],json!({"text":"original"}));
                    if mode=="agent"{assert_eq!(caps,&json!({}));}else{assert_eq!(caps,&task_caps);}
                    assert_eq!(request.headers.get("mcp-name").unwrap().to_str().unwrap(),"echo");
                    if mode=="sync"{json!({"resultType":"complete","content":[]})}else{task("task","working")}
                },
                "tasks/get"=>{
                    assert_eq!(caps,&task_caps);
                    assert_eq!(r["params"]["taskId"],"private-task");
                    assert_eq!(request.headers.get("mcp-name").unwrap().to_str().unwrap(),"private-task");
                    let n=count.fetch_add(1,Ordering::SeqCst);
                    match mode{
                        "forms" if n<2=>{let mut v=task("complete","input_required");v["inputRequests"]=json!({"form-one":{"method":"elicitation/create","params":{"mode":"form","message":"Choose a value","requestedSchema":{"type":"object","properties":{"value":{"type":"string","enum":["ok"]}},"required":["value"]}}}});v},
                        "wrong-id"=>{let mut v=task("complete","working");v["taskId"]=json!("other");v},
                        "input"=>{let mut v=task("complete","input_required");v["inputRequests"]=json!({"one":{"method":"elicitation/create","params":{"message":"private"}}});v},
                        "failed"=>{let mut v=task("complete","failed");v["error"]=json!({"code":-32603,"message":"private failure"});v},
                        "cancelled"=>task("complete","cancelled"),
                        _ if n==0=>task("complete","working"),
                        _=>{let mut v=task("complete","completed");v["result"]=json!({"content":[{"type":"text","text":"done"}],"isError":true});v}
                    }
                },
                "tasks/update"=>{
                    assert_eq!(caps,&task_caps);
                    assert_eq!(r["params"]["taskId"],"private-task");
                    assert_eq!(request.headers.get("mcp-name").unwrap().to_str().unwrap(),"private-task");
                    assert_eq!(r["params"]["inputResponses"],json!({"form-one":{"action":"accept","content":{"value":"ok"}}}));
                    json!({"resultType":"complete"})
                },
                "tasks/cancel"=>{
                    assert_eq!(caps,&task_caps);
                    assert_eq!(r["params"]["taskId"],"private-task");
                    assert_eq!(request.headers.get("mcp-name").unwrap().to_str().unwrap(),"private-task");
                    json!({"resultType":"complete"})
                },
                _=>panic!("unexpected method")
            };
            ResponseTemplate::new(200).set_body_json(json!({"jsonrpc":"2.0","id":r["id"],"result":result}))
        }).mount(&server).await;
        let registry=Registry::parse(&serde_json::to_vec(&json!({"version":1,"servers":{"local":{"enabled":true,"http":{"url":format!("{}/mcp",server.uri()),"protocol":"stateless_2026"}}}})).unwrap()).unwrap();
        let tool = Tool {
            name: "echo".into(),
            description: "fixture".into(),
            input_schema: json!({"type":"object"}),
            read_only: true,
        };
        (server, registry, tool, polls)
    }
    async fn start(registry: &Registry, tool: &Tool) -> Box<TaskCall> {
        let TaskOutcome::Task(t) =
            begin_task_call(registry, "local", tool, json!({"text":"original"}))
                .await
                .unwrap()
        else {
            panic!("expected task")
        };
        t
    }
    #[tokio::test]
    async fn tasks_poll_result_and_route_exact_id_without_replay() {
        let (server, r, tool, polls) = fixture(true, "normal").await;
        let mut t = start(&r, &tool).await;
        assert_eq!(t.view().poll_after_ms, 1500);
        assert_eq!(t.ticket().len(), 64);
        assert!(t.poll(&r).await.is_err());
        assert_eq!(polls.load(Ordering::SeqCst), 0);
        t.next_poll = Instant::now();
        t.poll(&r).await.unwrap();
        assert!(!t.finished());
        t.next_poll = Instant::now();
        t.poll(&r).await.unwrap();
        assert!(t.finished());
        assert_eq!(
            t.view().result.as_ref().unwrap()["content"][0]["text"],
            "done"
        );
        assert_eq!(t.view().result.as_ref().unwrap()["isError"], true);
        assert!(
            !serde_json::to_string(t.view())
                .unwrap()
                .contains("private-task")
        );
        assert_eq!(server.received_requests().await.unwrap().len(), 5);
        assert!(t.poll(&r).await.is_err());
    }
    #[tokio::test]
    async fn tasks_negotiation_is_opt_in_and_sync_result_works() {
        let (s, r, t, _) = fixture(false, "normal").await;
        assert!(
            begin_task_call(&r, "local", &t, json!({"text":"original"}))
                .await
                .is_err()
        );
        assert_eq!(s.received_requests().await.unwrap().len(), 1);
        let (s, r, t, _) = fixture(true, "agent").await;
        assert!(
            super::super::call_selected_tool(&r, "local", &t, json!({"text":"original"}))
                .await
                .is_err()
        );
        assert_eq!(
            s.received_requests()
                .await
                .unwrap()
                .iter()
                .filter(
                    |r| serde_json::from_slice::<Value>(&r.body).unwrap()["method"] == "tools/call"
                )
                .count(),
            1
        );
        let (_server, r, t, _) = fixture(true, "sync").await;
        assert!(matches!(
            begin_task_call(&r, "local", &t, json!({"text":"original"}))
                .await
                .unwrap(),
            TaskOutcome::Complete(_)
        ));
    }
    #[tokio::test]
    async fn tasks_cancel_ack_and_configuration_expiration_guards() {
        let (s, r, tool, _) = fixture(true, "normal").await;
        let t = start(&r, &tool).await;
        t.cancel(&r).await.unwrap();
        assert_eq!(s.received_requests().await.unwrap().len(), 4);
        let mut t = start(&r, &tool).await;
        let mut changed = r.clone();
        changed.servers.get_mut("local").unwrap().enabled = false;
        assert!(t.poll(&changed).await.is_err());
        t.expires = Instant::now();
        assert!(t.cancel(&r).await.is_err());
        assert_eq!(s.received_requests().await.unwrap().len(), 7);
    }
    #[tokio::test]
    async fn tasks_fail_closed_on_wrong_identity_and_no_input_forwarding() {
        for mode in ["wrong-id", "input", "failed", "cancelled"] {
            let (_server, r, tool, _) = fixture(true, mode).await;
            let mut t = start(&r, &tool).await;
            t.next_poll = Instant::now();
            let result = t.poll(&r).await;
            if mode == "wrong-id" {
                assert!(result.is_err());
                continue;
            }
            result.unwrap();
            let view = serde_json::to_string(t.view()).unwrap();
            assert!(!view.contains("private"));
            assert_eq!(t.finished(), mode != "input");
            if mode == "input" {
                t.cancel(&r).await.unwrap();
            }
        }
    }

    #[tokio::test]
    async fn task_update_deduplicates_old_input_and_completes_without_replay() {
        let (server, r, tool, _) = fixture(true, "forms").await;
        let TaskOutcome::Task(mut t) =
            begin_task_call_with_forms(&r, "local", &tool, json!({"text":"original"}), true)
                .await
                .unwrap()
        else {
            panic!("expected task")
        };
        t.next_poll = Instant::now();
        t.poll(&r).await.unwrap();
        assert_eq!(t.view().forms.len(), 1);
        assert_eq!(t.view().forms[0].id, "form-one");
        assert!(
            t.update(
                &r,
                json!({"form-one":{"action":"accept","content":{"value":7}}})
            )
            .await
            .is_err()
        );
        assert_eq!(server.received_requests().await.unwrap().len(), 4);
        let answer = json!({"form-one":{"action":"accept","content":{"value":"ok"}}});
        t.update(&r, answer.clone()).await.unwrap();
        assert!(t.update(&r, answer).await.is_err());
        t.next_poll = Instant::now();
        t.poll(&r).await.unwrap();
        assert!(t.view().status == TaskStatus::Working);
        assert!(t.view().forms.is_empty());
        t.next_poll = Instant::now();
        t.poll(&r).await.unwrap();
        assert!(t.finished());
        let reqs = server.received_requests().await.unwrap();
        assert_eq!(reqs.len(), 7);
        let methods: Vec<Value> = reqs
            .iter()
            .map(|r| serde_json::from_slice::<Value>(&r.body).unwrap()["method"].clone())
            .collect();
        assert_eq!(
            methods,
            vec![
                json!("server/discover"),
                json!("tools/list"),
                json!("tools/call"),
                json!("tasks/get"),
                json!("tasks/update"),
                json!("tasks/get"),
                json!("tasks/get")
            ]
        );
    }
}
