//! Bounded interpretation of modern MCP polymorphic results.
//!
//! Deliberately does not advertise any input or task capability. This gate
//! separates complete results from requests that would need another explicit
//! authorization step. Opaque request state is never emitted in errors.
//! Normative: 2026-07-28 basic/patterns/mrtr and Tasks extension.

use crate::{Result, WitError};
use serde_json::Value;

const MAX_STATE: usize = 64 * 1024;
const MAX_INPUTS: usize = 16;
const MAX_INPUT_ID: usize = 128;
const MAX_INPUT_BYTES: usize = 128 * 1024;
const MAX_TASK_ID: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModernResultKind {
    Complete,
    InputRequired,
    Task,
}

fn invalid() -> WitError {
    WitError::Config("MCP: invalid or unsupported modern result envelope".into())
}

fn bounded_id(value: &str, cap: usize) -> bool {
    !value.is_empty() && value.len() <= cap && !value.chars().any(char::is_control)
}

fn input_requests(value: &Value) -> bool {
    let Some(requests) = value.as_object() else {
        return false;
    };
    !requests.is_empty()
        && requests.len() <= MAX_INPUTS
        && serde_json::to_vec(value).is_ok_and(|bytes| bytes.len() <= MAX_INPUT_BYTES)
        && requests.iter().all(|(id, request)| {
            bounded_id(id, MAX_INPUT_ID)
                && request.is_object()
                && matches!(
                    request["method"].as_str(),
                    Some("elicitation/create" | "sampling/createMessage" | "roots/list")
                )
                && request.get("params").is_none_or(Value::is_object)
                && request.get("id").is_none()
                && request.get("jsonrpc").is_none()
        })
}

/// Classify without exposing or interpreting server-controlled state.
/// Local limits are deliberately stricter than the protocol. Classification
/// is NOT capability negotiation or permission to perform a continuation.
pub fn classify(method: &str, value: &Value) -> Result<ModernResultKind> {
    if !value.is_object() {
        return Err(invalid());
    }
    let has_input = value.get("inputRequests").is_some();
    let has_state = value.get("requestState").is_some();
    let has_task = value.get("taskId").is_some() || value.get("task").is_some();
    match value["resultType"].as_str() {
        Some("complete") if !has_input && !has_state && !has_task => Ok(ModernResultKind::Complete),
        Some("input_required")
            if matches!(method, "tools/call" | "prompts/get" | "resources/read")
                && !has_task
                && (has_input || has_state) =>
        {
            if has_input && !input_requests(&value["inputRequests"]) {
                return Err(invalid());
            }
            // Opaque strings may contain arbitrary UTF-8: only bound their
            // size, never parse, decode, normalize or log their contents.
            if has_state
                && value["requestState"]
                    .as_str()
                    .is_none_or(|s| s.len() > MAX_STATE)
            {
                return Err(invalid());
            }
            Ok(ModernResultKind::InputRequired)
        }
        Some("task")
            if method == "tools/call"
                && !has_state
                && !has_input
                && value.get("task").is_none()
                && value["taskId"]
                    .as_str()
                    .is_some_and(|s| bounded_id(s, MAX_TASK_ID))
                && matches!(
                    value["status"].as_str(),
                    Some("working" | "input_required" | "completed" | "cancelled" | "failed")
                )
                && ["createdAt", "lastUpdatedAt"]
                    .iter()
                    .all(|key| value[*key].as_str().is_some_and(|s| bounded_id(s, 128)))
                && value
                    .get("ttlMs")
                    .is_some_and(|v| v.is_null() || v.as_u64().is_some())
                && value
                    .get("pollIntervalMs")
                    .is_none_or(|v| v.as_u64().is_some()) =>
        {
            Ok(ModernResultKind::Task)
        }
        _ => Err(invalid()),
    }
}

/// The currently negotiated client supports complete results only. A valid
/// continuation is a distinct error, not a successful tool response or retry.
pub(crate) fn require_complete(method: &str, value: Value) -> Result<Value> {
    match classify(method, &value)? {
        ModernResultKind::Complete => Ok(value),
        ModernResultKind::InputRequired => Err(WitError::Config(
            "MCP: server requires additional input; continuation not enabled; no automatic retry"
                .into(),
        )),
        ModernResultKind::Task => Err(WitError::Config(
            "MCP: server returned a task without negotiated support; no automatic retry".into(),
        )),
    }
}

/// Accept only the deliberately narrow, state-only continuation subset.
pub(crate) fn complete_or_state(method: &str, value: Value) -> Result<Value> {
    match classify(method, &value)? {
        ModernResultKind::Complete => Ok(value),
        ModernResultKind::InputRequired
            if method == "tools/call"
                && value.get("inputRequests").is_none()
                && value["requestState"].is_string() =>
        {
            Ok(value)
        }
        _ => require_complete(method, value),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn classifies_complete_and_refuses_mixed_envelopes() {
        let complete = json!({"resultType":"complete","content":[]});
        assert_eq!(
            require_complete("tools/call", complete.clone()).unwrap(),
            complete
        );
        for key in ["inputRequests", "requestState", "task", "taskId"] {
            let mut mixed = complete.clone();
            mixed[key] = json!("PRIVATE");
            assert!(require_complete("tools/call", mixed).is_err());
        }
        for value in [
            json!(null),
            json!([]),
            json!({}),
            json!({"resultType":"future-extension"}),
        ] {
            assert!(classify("tools/call", &value).is_err());
        }
    }

    #[test]
    fn mrtr_envelope_is_bounded_and_never_exposes_state() {
        let state = "opaque PRIVATE state \u{0000} \u{1f642}";
        let pending = json!({"resultType":"input_required","requestState":state,
            "inputRequests":{"one":{"method":"elicitation/create","params":{"mode":"form","message":"fixture"}}}});
        assert_eq!(
            classify("tools/call", &pending).unwrap(),
            ModernResultKind::InputRequired
        );
        assert_eq!(
            classify("prompts/get", &pending).unwrap(),
            ModernResultKind::InputRequired
        );
        assert!(classify("tools/list", &pending).is_err());
        let error = require_complete("tools/call", pending)
            .unwrap_err()
            .to_string();
        assert!(error.contains("no automatic retry"));
        assert!(!error.contains("PRIVATE"));
        assert_eq!(
            classify(
                "tools/call",
                &json!({"resultType":"input_required","requestState":""})
            )
            .unwrap(),
            ModernResultKind::InputRequired
        );
        for bad in [
            json!({"resultType":"input_required"}),
            json!({"resultType":"input_required","requestState":null}),
            json!({"resultType":"input_required","requestState":"x".repeat(MAX_STATE+1)}),
            json!({"resultType":"input_required","inputRequests":{}}),
            json!({"resultType":"input_required","inputRequests":{"x":{"method":"unknown"}}}),
            json!({"resultType":"input_required","inputRequests":{"x":{"method":"roots/list","id":1}}}),
            json!({"resultType":"input_required","inputRequests":{"x":{"method":"roots/list","params":[]}}}),
        ] {
            assert!(classify("tools/call", &bad).is_err());
        }
    }

    #[test]
    fn task_is_flat_and_requires_extension_before_followup() {
        let task = json!({"resultType":"task","taskId":"PRIVATE-task","status":"working",
            "createdAt":"2026-12-03T00:00:00Z","lastUpdatedAt":"2026-12-03T00:00:00Z",
            "ttlMs":null,"pollIntervalMs":1000});
        assert_eq!(
            classify("tools/call", &task).unwrap(),
            ModernResultKind::Task
        );
        assert!(classify("tools/list", &task).is_err());
        let error = require_complete("tools/call", task.clone())
            .unwrap_err()
            .to_string();
        assert!(error.contains("without negotiated support"));
        assert!(!error.contains("PRIVATE"));
        for (key, value) in [
            ("taskId", json!("")),
            ("status", json!("unknown")),
            ("ttlMs", json!(-1)),
            ("pollIntervalMs", json!("fast")),
        ] {
            let mut malformed = task.clone();
            malformed[key] = value;
            assert!(classify("tools/call", &malformed).is_err());
        }
    }

    #[test]
    fn input_request_count_and_body_bounds() {
        let requests: serde_json::Map<String, Value> = (0..=MAX_INPUTS)
            .map(|i| (format!("r{i}"), json!({"method":"roots/list"})))
            .collect();
        assert!(
            classify(
                "tools/call",
                &json!({"resultType":"input_required","inputRequests":requests})
            )
            .is_err()
        );
        let oversized = json!({"resultType":"input_required","inputRequests":{
            "x":{"method":"elicitation/create","params":{"message":"x".repeat(MAX_INPUT_BYTES)}}}});
        assert!(classify("tools/call", &oversized).is_err());
    }
}
