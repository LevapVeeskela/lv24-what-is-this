//! Shared, fail-closed form elicitation policy for explicit manual MCP flows.
//! No URL navigation, credential collection, automatic defaults or LLM input.
use crate::{Result, WitError};
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

const MAX_FORMS: usize = 4;
const MAX_FIELDS: usize = 12;
const MAX_BATCH: usize = 32 * 1024;
const MAX_TEXT: usize = 2048;
const MAX_STRING: usize = 1024;

fn invalid() -> WitError {
    WitError::Config("MCP: invalid or unsupported elicitation form or response".into())
}
fn text(v: &Value, max: usize) -> bool {
    v.as_str().is_some_and(|s| {
        s.len() <= max
            && !s
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
    })
}
fn identifier(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && !s.chars().any(char::is_control)
}
fn sensitive(name: &str) -> bool {
    let normalized: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    [
        "password",
        "passphrase",
        "apikey",
        "accesstoken",
        "refreshtoken",
        "secret",
        "credential",
        "cardnumber",
        "cvv",
        "pin",
        "privatekey",
        "otp",
        "onetimecode",
    ]
    .iter()
    .any(|p| normalized.contains(p))
}
fn keys(m: &Map<String, Value>, allowed: &[&str]) -> bool {
    m.keys().all(|k| allowed.contains(&k.as_str()))
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FormRequest {
    pub id: String,
    pub message: String,
    pub schema: Value,
}
#[derive(Clone)]
pub struct FormBatch {
    forms: Vec<FormRequest>,
}
impl FormBatch {
    /// Accept only a bounded flat subset: strings, booleans, finite numbers,
    /// integers and string enums. Reject unknown keywords instead of ignoring
    /// potentially significant constraints. Defaults are not automatically used.
    pub fn parse(input: &Value) -> Result<Self> {
        let requests = input.as_object().ok_or_else(invalid)?;
        if requests.is_empty()
            || requests.len() > MAX_FORMS
            || serde_json::to_vec(input)?.len() > MAX_BATCH
        {
            return Err(invalid());
        }
        let mut forms = Vec::new();
        for (id, req) in requests {
            if !identifier(id)
                || req["method"] != "elicitation/create"
                || req
                    .as_object()
                    .is_none_or(|m| !keys(m, &["method", "params"]))
            {
                return Err(invalid());
            }
            let p = req["params"].as_object().ok_or_else(invalid)?;
            if !keys(p, &["mode", "message", "requestedSchema", "_meta"])
                || p.get("mode").is_some_and(|v| v != "form")
            {
                return Err(invalid());
            }
            let message = &req["params"]["message"];
            if !text(message, MAX_TEXT)
                || message
                    .as_str()
                    .is_none_or(|m| m.is_empty() || sensitive(m))
            {
                return Err(invalid());
            }
            let schema = &req["params"]["requestedSchema"];
            validate_schema(schema)?;
            forms.push(FormRequest {
                id: id.clone(),
                message: message.as_str().ok_or_else(invalid)?.to_owned(),
                schema: schema.clone(),
            });
        }
        Ok(Self { forms })
    }
    pub fn forms(&self) -> &[FormRequest] {
        &self.forms
    }
    /// Validate all answers against the backend-owned original schema and
    /// request IDs; never forward arbitrary user-supplied request objects.
    pub fn responses(&self, input: &Value) -> Result<Value> {
        let responses = input.as_object().ok_or_else(invalid)?;
        if responses.len() != self.forms.len() || serde_json::to_vec(input)?.len() > MAX_BATCH {
            return Err(invalid());
        }
        let mut out = BTreeMap::new();
        for form in &self.forms {
            let response = responses
                .get(&form.id)
                .and_then(Value::as_object)
                .ok_or_else(invalid)?;
            if !keys(response, &["action", "content"]) {
                return Err(invalid());
            }
            let action = response
                .get("action")
                .and_then(Value::as_str)
                .ok_or_else(invalid)?;
            match action {
                "accept" => {
                    let content = response.get("content").ok_or_else(invalid)?;
                    validate_content(&form.schema, content)?;
                    out.insert(
                        form.id.clone(),
                        json!({"action":"accept","content":content}),
                    );
                }
                "decline" | "cancel" if !response.contains_key("content") => {
                    out.insert(form.id.clone(), json!({"action":action}));
                }
                _ => return Err(invalid()),
            }
        }
        Ok(serde_json::to_value(out)?)
    }
}

fn validate_schema(v: &Value) -> Result<()> {
    let schema = v.as_object().ok_or_else(invalid)?;
    if v["type"] != "object"
        || !keys(
            schema,
            &[
                "type",
                "properties",
                "required",
                "title",
                "description",
                "additionalProperties",
            ],
        )
    {
        return Err(invalid());
    }
    if schema
        .get("additionalProperties")
        .is_some_and(|v| v != false)
    {
        return Err(invalid());
    }
    for key in ["title", "description"] {
        if schema.get(key).is_some_and(|v| !text(v, MAX_TEXT)) {
            return Err(invalid());
        }
    }
    let props = v["properties"].as_object().ok_or_else(invalid)?;
    if props.len() > MAX_FIELDS {
        return Err(invalid());
    }
    let mut required = BTreeSet::new();
    if let Some(r) = schema.get("required") {
        for item in r.as_array().ok_or_else(invalid)? {
            let name = item.as_str().ok_or_else(invalid)?;
            if !props.contains_key(name) || !required.insert(name) {
                return Err(invalid());
            }
        }
    }
    for (name, field) in props {
        if !identifier(name) || sensitive(name) {
            return Err(invalid());
        }
        validate_field(field)?;
    }
    Ok(())
}
fn validate_field(v: &Value) -> Result<()> {
    let m = v.as_object().ok_or_else(invalid)?;
    for k in ["title", "description"] {
        if m.get(k)
            .is_some_and(|v| !text(v, MAX_TEXT) || v.as_str().is_some_and(sensitive))
        {
            return Err(invalid());
        }
    }
    match v["type"].as_str() {
        Some("string") => {
            if !keys(
                m,
                &[
                    "type",
                    "title",
                    "description",
                    "minLength",
                    "maxLength",
                    "enum",
                    "default",
                ],
            ) {
                return Err(invalid());
            }
            for k in ["minLength", "maxLength"] {
                if m.get(k)
                    .is_some_and(|n| n.as_u64().is_none_or(|n| n > MAX_STRING as u64))
                {
                    return Err(invalid());
                }
            }
            if v["minLength"].as_u64().unwrap_or(0)
                > v["maxLength"].as_u64().unwrap_or(MAX_STRING as u64)
            {
                return Err(invalid());
            }
            if let Some(e) = m.get("enum") {
                let list = e.as_array().ok_or_else(invalid)?;
                if list.is_empty() || list.len() > 32 {
                    return Err(invalid());
                }
                let mut seen = BTreeSet::new();
                for item in list {
                    if !text(item, MAX_STRING) || !seen.insert(item.as_str().ok_or_else(invalid)?) {
                        return Err(invalid());
                    }
                }
            }
        }
        Some("boolean") => {
            if !keys(m, &["type", "title", "description", "default"]) {
                return Err(invalid());
            }
        }
        Some("number" | "integer") => {
            if !keys(
                m,
                &[
                    "type",
                    "title",
                    "description",
                    "minimum",
                    "maximum",
                    "default",
                ],
            ) {
                return Err(invalid());
            }
            for k in ["minimum", "maximum"] {
                if m.get(k).is_some_and(|n| !safe_number(n)) {
                    return Err(invalid());
                }
            }
            if let (Some(lo), Some(hi)) = (v["minimum"].as_f64(), v["maximum"].as_f64())
                && lo > hi
            {
                return Err(invalid());
            }
        }
        _ => return Err(invalid()),
    }
    if let Some(default) = m.get("default") {
        validate_value(v, default)?;
    }
    Ok(())
}
fn safe_number(v: &Value) -> bool {
    v.as_f64()
        .is_some_and(|n| n.is_finite() && n.abs() <= 9_007_199_254_740_991.0)
}
fn validate_value(schema: &Value, v: &Value) -> Result<()> {
    let ok = match schema["type"].as_str() {
        Some("string") => v.as_str().is_some_and(|s| {
            let count = s.chars().count() as u64;
            text(v, MAX_STRING)
                && count >= schema["minLength"].as_u64().unwrap_or(0)
                && count <= schema["maxLength"].as_u64().unwrap_or(MAX_STRING as u64)
                && schema
                    .get("enum")
                    .is_none_or(|e| e.as_array().is_some_and(|l| l.contains(v)))
        }),
        Some("boolean") => v.is_boolean(),
        Some("number" | "integer") => {
            safe_number(v)
                && v.as_f64().is_some_and(|n| {
                    (schema["type"] != "integer" || n.fract() == 0.0)
                        && schema["minimum"].as_f64().is_none_or(|lo| n >= lo)
                        && schema["maximum"].as_f64().is_none_or(|hi| n <= hi)
                })
        }
        _ => false,
    };
    if !ok {
        return Err(invalid());
    }
    Ok(())
}
fn validate_content(schema: &Value, content: &Value) -> Result<()> {
    let data = content.as_object().ok_or_else(invalid)?;
    let fields = schema["properties"].as_object().ok_or_else(invalid)?;
    if let Some(required) = schema["required"].as_array()
        && required
            .iter()
            .any(|k| k.as_str().is_none_or(|k| !data.contains_key(k)))
    {
        return Err(invalid());
    }
    for (key, v) in data {
        validate_value(fields.get(key).ok_or_else(invalid)?, v)?;
    }
    Ok(())
}

/// A task's input IDs are unique over its lifetime. Keep fingerprints, not
/// previously submitted personal data. Observe repeated snapshots without
/// prompting again; reject changed meaning for a previously answered ID.
#[derive(Default)]
pub struct InputLedger {
    answered: BTreeMap<String, [u8; 32]>,
    outstanding: BTreeMap<String, [u8; 32]>,
    pending: Option<FormBatch>,
}
const MAX_LIFETIME_INPUTS: usize = 32;
fn fingerprint(value: &Value) -> Result<[u8; 32]> {
    use sha2::{Digest, Sha256};
    Ok(Sha256::digest(serde_json::to_vec(value)?).into())
}
impl InputLedger {
    pub fn observe(&mut self, input: &Value) -> Result<Option<&FormBatch>> {
        let requests = input.as_object().ok_or_else(invalid)?;
        if requests.is_empty()
            || requests.len() > MAX_FORMS
            || serde_json::to_vec(input)?.len() > MAX_BATCH
        {
            return Err(invalid());
        }
        let mut outstanding = BTreeMap::new();
        let mut new = Map::new();
        for (id, request) in requests {
            if !identifier(id) {
                return Err(invalid());
            }
            let digest = fingerprint(request)?;
            if let Some(previous) = self.answered.get(id) {
                if previous != &digest {
                    return Err(invalid());
                }
                continue;
            }
            if self
                .outstanding
                .get(id)
                .is_some_and(|previous| previous != &digest)
            {
                return Err(invalid());
            }
            outstanding.insert(id.clone(), digest);
            new.insert(id.clone(), request.clone());
        }
        if self.answered.len() + outstanding.len() > MAX_LIFETIME_INPUTS {
            return Err(invalid());
        }
        let pending = if new.is_empty() {
            None
        } else {
            Some(FormBatch::parse(&Value::Object(new))?)
        };
        self.outstanding = outstanding;
        self.pending = pending;
        Ok(self.pending.as_ref())
    }
    /// Consume before the network send, not on ACK. A failed or lost ACK
    /// never permits the client to resend the submitted data.
    pub fn check(&self, input: &Value) -> Result<()> {
        self.pending
            .as_ref()
            .ok_or_else(invalid)?
            .responses(input)
            .map(|_| ())
    }
    pub fn consume(&mut self, input: &Value) -> Result<Value> {
        let response = self
            .pending
            .as_ref()
            .ok_or_else(invalid)?
            .responses(input)?;
        self.answered.append(&mut self.outstanding);
        self.pending = None;
        Ok(response)
    }
    pub fn clear_outstanding(&mut self) {
        self.pending = None;
        self.outstanding.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request(schema: Value) -> Value {
        json!({"one":{"method":"elicitation/create","params":{"message":"Choose options","requestedSchema":schema}}})
    }
    fn schema() -> Value {
        json!({"type":"object","properties":{"choice":{"type":"string","enum":["a","b"]},"count":{"type":"integer","minimum":1,"maximum":3},"ok":{"type":"boolean"},"label":{"type":"string","minLength":1,"maxLength":2}},"required":["choice","count","ok"]})
    }
    #[test]
    fn valid_typed_response_and_explicit_actions() {
        let b = FormBatch::parse(&request(schema())).unwrap();
        let response = json!({"one":{"action":"accept","content":{"choice":"b","count":2,"ok":false,"label":"\u{1f642}"}}});
        assert_eq!(b.responses(&response).unwrap(), response);
        for action in ["decline", "cancel"] {
            let r = json!({"one":{"action":action}});
            assert_eq!(b.responses(&r).unwrap(), r);
        }
        assert_eq!(b.forms()[0].id, "one");
    }
    #[test]
    fn rejects_unknown_keys_invalid_types_bounds_and_unapproved_values() {
        let b = FormBatch::parse(&request(schema())).unwrap();
        for content in [
            json!({}),
            json!({"choice":"c","count":2,"ok":false}),
            json!({"choice":"a","count":1.5,"ok":false}),
            json!({"choice":"a","count":4,"ok":false}),
            json!({"choice":"a","count":2,"ok":"false"}),
            json!({"choice":"a","count":2,"ok":true,"extra":1}),
            json!({"choice":"a","count":2,"ok":true,"label":"abc"}),
        ] {
            assert!(
                b.responses(&json!({"one":{"action":"accept","content":content}}))
                    .is_err()
            );
        }
        for r in [
            json!({"other":{"action":"decline"}}),
            json!({"one":{"action":"cancel","content":{}}}),
            json!({"one":{"action":"decline"},"two":{"action":"accept"}}),
            json!({"one":{"action":"accept","content":null}}),
        ] {
            assert!(b.responses(&r).is_err());
        }
    }
    #[test]
    fn fails_closed_on_url_secrets_and_unsupported_schema() {
        let mut v = request(schema());
        v["one"]["params"]["mode"] = json!("url");
        assert!(FormBatch::parse(&v).is_err());
        for field in [
            json!({"type":"object"}),
            json!({"type":"string","format":"email"}),
            json!({"type":"string","pattern":".*"}),
            json!({"type":"string","default":"bad","enum":["ok"]}),
            json!({"type":"number","minimum":9,"maximum":1}),
            json!({"type":"string","description":"Enter API key"}),
        ] {
            let mut s = schema();
            s["properties"]["extra"] = field;
            assert!(FormBatch::parse(&request(s)).is_err());
        }
        let mut s = schema();
        s["properties"]["password"] = json!({"type":"string"});
        assert!(FormBatch::parse(&request(s)).is_err());
    }
    #[test]
    fn errors_never_echo_private_payload() {
        let mut v = request(schema());
        v["one"]["params"]["requestedSchema"]["properties"]["bad"] = json!({"type":"PRIVATE"});
        let e = FormBatch::parse(&v).err().unwrap().to_string();
        assert!(!e.contains("PRIVATE"));
        let b = FormBatch::parse(&request(schema())).unwrap();
        let e = b
            .responses(&json!({"one":{"action":"accept","content":{"PRIVATE":1}}}))
            .unwrap_err()
            .to_string();
        assert!(!e.contains("PRIVATE"));
    }

    #[test]
    fn ledger_deduplicates_eventually_consistent_snapshots_and_consumes_once() {
        let mut ledger = InputLedger::default();
        let input = request(schema());
        assert_eq!(ledger.observe(&input).unwrap().unwrap().forms().len(), 1);
        assert!(
            ledger
                .consume(&json!({"unknown":{"action":"decline"}}))
                .is_err()
        );
        let response = json!({"one":{"action":"decline"}});
        assert_eq!(ledger.consume(&response).unwrap(), response);
        assert!(ledger.consume(&response).is_err());
        assert!(ledger.observe(&input).unwrap().is_none());
        let mut mixed = input.clone();
        mixed["two"] = mixed["one"].clone();
        let forms = ledger.observe(&mixed).unwrap().unwrap().forms();
        assert_eq!(forms.len(), 1);
        assert_eq!(forms[0].id, "two");
        let mut changed = mixed.clone();
        changed["one"]["params"]["message"] = json!("Changed purpose");
        assert!(ledger.observe(&changed).is_err());
        changed = mixed.clone();
        changed["two"]["params"]["message"] = json!("Changed pending request");
        assert!(ledger.observe(&changed).is_err());
        assert!(ledger.consume(&json!({"two":{"action":"cancel"}})).is_ok());
        assert!(ledger.observe(&mixed).unwrap().is_none());
    }
    #[test]
    fn ledger_limits_total_answered_ids() {
        let mut ledger = InputLedger::default();
        for n in 0..MAX_LIFETIME_INPUTS {
            let id = format!("r{n}");
            let input = json!({id.clone():request(schema())["one"]});
            ledger.observe(&input).unwrap();
            ledger.consume(&json!({id:{"action":"decline"}})).unwrap();
        }
        assert!(ledger.observe(&request(schema())).is_err());
    }
}
