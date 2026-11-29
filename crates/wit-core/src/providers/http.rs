//! Shared HTTP client and error mapping for provider adapters.
//!
//! Never logs request or response bodies; error text is capped at 8 KiB
//! and any occurrence of the resolved key is replaced with `<redacted>`.

use std::collections::BTreeMap;
use std::time::Duration;

use crate::VERSION;
use crate::error::{Result, WitError};
use crate::secrets::SecretString;

/// Maximum number of response-body bytes inspected when mapping an error.
pub(crate) const MAX_ERROR_BODY_BYTES: usize = 8192;

/// Maximum number of response-body bytes buffered for a successful
/// model-listing response.
pub(crate) const MAX_MODELS_BODY_BYTES: usize = 1_048_576;

/// Placeholder substituted for the API key in provider error text.
const REDACTED: &str = "<redacted>";

/// Build the shared HTTP client: `user_agent("what-is-this/<VERSION>")`,
/// 10 s connect timeout, no total timeout.
pub(crate) fn http_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .user_agent(format!("what-is-this/{VERSION}"))
        .connect_timeout(Duration::from_secs(10))
        .build()
        .map_err(|error| WitError::Provider(format!("cannot build HTTP client: {error}")))
}

/// Read at most `limit` bytes of `response` without ever buffering more.
///
/// Loops over `response.chunk()`, appends until `limit` is reached and then
/// stops polling, so a huge or slow body is never fully buffered. Transport
/// failures become `WitError::Provider`; the message cannot contain the API
/// key because request auth is never echoed in body-stream errors.
pub(crate) async fn read_body_capped(
    mut response: reqwest::Response,
    limit: usize,
) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                let remaining = limit.saturating_sub(body.len());
                if remaining == 0 {
                    break;
                }
                let take = chunk.len().min(remaining);
                body.extend_from_slice(&chunk[..take]);
                if body.len() >= limit {
                    break;
                }
            }
            Ok(None) => break,
            Err(error) => {
                return Err(WitError::Provider(format!(
                    "failed to read response body: {error}"
                )));
            }
        }
    }
    Ok(body)
}

/// Strip trailing `/` characters so `{base}/models` never doubles a slash.
pub(crate) fn normalize_base_url(base_url: &str) -> &str {
    base_url.trim_end_matches('/')
}

/// Apply caller-configured headers to `builder`.
///
/// Reserved names (`Authorization`, …) were already rejected by config
/// validation; an entry that is not a valid header name/value becomes a
/// [`WitError::Provider`] naming the header name only — never its value.
pub(crate) fn apply_headers(
    builder: reqwest::RequestBuilder,
    headers: &BTreeMap<String, String>,
) -> Result<reqwest::RequestBuilder> {
    let mut builder = builder;
    for (name, value) in headers {
        let header_name = reqwest::header::HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| WitError::Provider(format!("invalid header name {name:?}")))?;
        let header_value = reqwest::header::HeaderValue::from_str(value)
            .map_err(|_| WitError::Provider(format!("invalid header value for {name:?}")))?;
        builder = builder.header(header_name, header_value);
    }
    Ok(builder)
}

/// Replace every occurrence of the resolved key with `<redacted>`.
pub(crate) fn redact(message: &str, key: Option<&SecretString>) -> String {
    match key {
        Some(secret) if !secret.expose().is_empty() => message.replace(secret.expose(), REDACTED),
        _ => message.to_string(),
    }
}

/// Extract the human message from a (possibly truncated) error body.
///
/// Understands `{"error": {"message": "…"}}` and `{"error": "…"}`;
/// anything else falls back to the raw trimmed text.
fn extract_error_message(text: &str) -> Option<String> {
    let parsed: serde_json::Value = serde_json::from_str(text).ok()?;
    match parsed.get("error") {
        Some(serde_json::Value::String(text)) => Some(text.clone()),
        Some(entry) => entry
            .get("message")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        None => None,
    }
}

/// Map a non-2xx response to `WitError::Provider("[HTTP {status}] {message}")`.
///
/// The `body` slice is already capped by the caller (see
/// [`read_body_capped`], invoked with [`MAX_ERROR_BODY_BYTES`]);
/// this function only extracts `error.message` (or string `error`, or the
/// trimmed raw text) and redacts the resolved key. Never logs the body.
pub(crate) fn provider_http_error(
    status: reqwest::StatusCode,
    body: &[u8],
    key: Option<&SecretString>,
) -> WitError {
    let text = String::from_utf8_lossy(body);
    let message = extract_error_message(&text)
        .map(|message| message.trim().to_string())
        .filter(|message| !message.is_empty())
        .unwrap_or_else(|| text.trim().to_string());
    let message = if message.is_empty() {
        status
            .canonical_reason()
            .unwrap_or("request failed")
            .to_string()
    } else {
        message
    };
    WitError::Provider(format!(
        "[HTTP {}] {}",
        status.as_u16(),
        redact(&message, key)
    ))
}

/// Map a transport failure to `WitError::Provider`, redacting the key in
/// case it ever appears in the underlying message.
pub(crate) fn transport_error(error: reqwest::Error, key: Option<&SecretString>) -> WitError {
    WitError::Provider(redact(&error.to_string(), key))
}
