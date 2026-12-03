//! Native wire codecs; the existing ToolDialogue remains the authority for
//! allowed aliases, call IDs, argument limits and pending approvals.
use super::{MAX_CALLS, MAX_RESULT, MAX_TRANSCRIPT, ToolDialogue, ToolRound, invalid};
use crate::{Result, WitError};
use serde_json::{Value, json};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::providers) enum Protocol {
    OpenAi,
    Anthropic,
    Gemini,
}

pub(super) fn body(d: &ToolDialogue) -> Result<Value> {
    let anthropic = d.protocol == Protocol::Anthropic;
    let mut system = Vec::new();
    let mut messages = Vec::new();
    let mut last_call: Option<Value> = None;
    for m in &d.messages {
        match m["role"].as_str() {
            Some("system") => system.push(
                m["content"]
                    .as_str()
                    .ok_or_else(|| invalid("invalid system message"))?,
            ),
            Some("user" | "assistant") => {
                if let Some(native) = m.get("_native") {
                    messages.push(native.clone());
                    last_call = Some(m["tool_calls"][0].clone());
                } else {
                    let text = m["content"]
                        .as_str()
                        .ok_or_else(|| invalid("invalid text message"))?;
                    let role = m["role"].as_str().unwrap();
                    messages.push(if anthropic{json!({"role":role,"content":text})}
                        else{json!({"role":if role=="assistant"{"model"}else{"user"},"parts":[{"text":text}]})});
                }
            }
            Some("tool") => {
                let call = last_call
                    .take()
                    .ok_or_else(|| invalid("missing native call"))?;
                if call["id"] != m["tool_call_id"] {
                    return Err(invalid("mismatched result"));
                }
                let raw = m["content"]
                    .as_str()
                    .ok_or_else(|| invalid("invalid result"))?;
                let result: Value = serde_json::from_str(raw)?;
                let is_error = result["isError"] == true;
                if anthropic {
                    messages.push(json!({"role":"user","content":[{"type":"tool_result","tool_use_id":call["id"],"content":raw,"is_error":is_error}]}));
                } else {
                    let native = messages
                        .last()
                        .ok_or_else(|| invalid("missing model message"))?;
                    let fc = native["parts"]
                        .as_array()
                        .and_then(|parts| parts.iter().find_map(|p| p.get("functionCall")))
                        .ok_or_else(|| invalid("missing functionCall"))?;
                    let mut response = json!({"name":call["function"]["name"],"response":if is_error{json!({"error":result})}else{json!({"result":result})}});
                    if let Some(id) = fc.get("id") {
                        response["id"] = id.clone();
                    }
                    messages.push(json!({"role":"user","parts":[{"functionResponse":response}]}));
                }
            }
            _ => return Err(invalid("unknown transcript role")),
        }
    }
    let defs:Vec<Value>=d.definitions.iter().map(|def|{
        let f=&def["function"];
        if anthropic{json!({"name":f["name"],"description":f["description"],"input_schema":f["parameters"]})}
        else{json!({"name":f["name"],"description":f["description"],"parametersJsonSchema":f["parameters"]})}
    }).collect();
    let enabled = d.seen_ids.len() < MAX_CALLS;
    // Keep declarations for historical native calls, but explicitly forbid new
    // calls after the budget. The response validator independently enforces it.
    let body = if anthropic {
        json!({"model":d.model,"system":system.join("\n\n"),"messages":messages,"max_tokens":d.max_tokens,"stream":false,
            "tools":defs,"tool_choice":if enabled{json!({"type":"auto","disable_parallel_tool_use":true})}else{json!({"type":"none"})}})
    } else {
        json!({"systemInstruction":{"parts":[{"text":system.join("\n\n")}]},"contents":messages,
            "generationConfig":{"maxOutputTokens":d.max_tokens,"candidateCount":1},
            "tools":[{"functionDeclarations":defs}],"toolConfig":{"functionCallingConfig":{"mode":if enabled{"AUTO"}else{"NONE"}}}})
    };
    if serde_json::to_vec(&body)?.len() > MAX_TRANSCRIPT {
        return Err(invalid("native transcript exceeds byte budget"));
    }
    Ok(body)
}

pub(super) fn accept(d: &mut ToolDialogue, response: Value) -> Result<ToolRound> {
    d.body()?;
    let anthropic = d.protocol == Protocol::Anthropic;
    let (native, stop) = if anthropic {
        if response["role"] != "assistant" || response["type"] != "message" {
            return Err(invalid("expected Anthropic assistant message"));
        }
        (
            json!({"role":"assistant","content":response["content"]}),
            response["stop_reason"].as_str(),
        )
    } else {
        let candidate = response["candidates"]
            .as_array()
            .filter(|a| a.len() == 1)
            .ok_or_else(|| invalid("expected one Gemini candidate"))?;
        if candidate[0]["content"]["role"] != "model" {
            return Err(invalid("expected Gemini model content"));
        }
        (
            candidate[0]["content"].clone(),
            candidate[0]["finishReason"].as_str(),
        )
    };
    let parts = native[if anthropic { "content" } else { "parts" }]
        .as_array()
        .filter(|a| !a.is_empty() && a.len() <= 128)
        .ok_or_else(|| invalid("invalid native response blocks"))?;
    let mut text = String::new();
    let mut calls = Vec::new();
    for p in parts {
        if anthropic {
            match p["type"].as_str() {
                Some("text") => text.push_str(
                    p["text"]
                        .as_str()
                        .ok_or_else(|| invalid("invalid text block"))?,
                ),
                Some("thinking" | "redacted_thinking") => {}
                Some("tool_use") => {
                    if p.get("toolset_name").is_some() {
                        return Err(invalid("unsupported toolset"));
                    }
                    calls.push((
                        p["id"]
                            .as_str()
                            .ok_or_else(|| invalid("missing tool ID"))?
                            .to_owned(),
                        p["name"].clone(),
                        p["input"].clone(),
                    ));
                }
                _ => return Err(invalid("unsupported Anthropic content block")),
            }
        } else {
            let fields = p
                .as_object()
                .ok_or_else(|| invalid("invalid Gemini part"))?;
            if fields.keys().any(|k| {
                !matches!(
                    k.as_str(),
                    "text" | "thought" | "thoughtSignature" | "functionCall"
                )
            }) {
                return Err(invalid("unsupported Gemini part"));
            }
            if let Some(fc) = p.get("functionCall") {
                if p.get("text").is_some() || p["thought"] == true {
                    return Err(invalid("ambiguous function call part"));
                }
                let id = match fc.get("id") {
                    Some(v) => v
                        .as_str()
                        .ok_or_else(|| invalid("invalid function call ID"))?
                        .to_owned(),
                    None => format!("wit_internal_{}", d.seen_ids.len()),
                };
                let args = fc.get("args").cloned().unwrap_or_else(|| json!({}));
                calls.push((id, fc["name"].clone(), args));
            } else if let Some(t) = p.get("text") {
                let t = t.as_str().ok_or_else(|| invalid("invalid text part"))?;
                if p["thought"] != true {
                    text.push_str(t);
                }
            } else {
                return Err(invalid("unsupported empty Gemini part"));
            }
        }
    }
    if calls.is_empty() {
        if stop != Some(if anthropic { "end_turn" } else { "STOP" }) {
            return Err(invalid("incomplete native response"));
        }
        return d.accept(json!({"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":text}}]}));
    }
    if calls.len() != 1 || stop != Some(if anthropic { "tool_use" } else { "STOP" }) {
        return Err(invalid("parallel or incomplete native call"));
    }
    // Native signed blocks are retained privately for the same provider and
    // same turn. Never display or persist reasoning blocks as chat text.
    if serde_json::to_vec(&native)?.len() > MAX_RESULT {
        return Err(invalid("native assistant turn exceeds byte budget"));
    }
    let (id, name, args) = calls.pop().unwrap();
    let raw = serde_json::to_string(&args)?;
    let result=d.accept(json!({"choices":[{"finish_reason":"tool_calls","message":{"role":"assistant","content":text,"tool_calls":[{"id":id,"type":"function","function":{"name":name,"arguments":raw}}]}}]}))?;
    d.pending
        .as_mut()
        .ok_or_else(|| invalid("missing pending call"))?
        .assistant["_native"] = native;
    Ok(result)
}

/// Shared bounded request execution. Never surface provider error bodies.
pub(in crate::providers) async fn send(request: reqwest::RequestBuilder) -> Result<Value> {
    let bytes = tokio::time::timeout(std::time::Duration::from_secs(180), async {
        let response = request
            .send()
            .await
            .map_err(|_| WitError::Provider("tool round transport failed".into()))?;
        let status = response.status();
        if !status.is_success() {
            return Err(WitError::Provider(format!("tool round HTTP {status}")));
        }
        crate::providers::http::read_body_strict(response, super::MAX_ROUND_BODY).await
    })
    .await
    .map_err(|_| WitError::Provider("tool round timed out".into()))??;
    serde_json::from_slice(&bytes)
        .map_err(|_| WitError::Provider("invalid tool round response JSON".into()))
}
