//! Shared HTTP client and error mapping for provider adapters.
//!
//! Never logs request or response bodies; error text is capped at 8 KiB
//! and any occurrence of the resolved key is replaced with `<redacted>`.
//!
//! The shared client connects within 10 s, fails a request when no bytes
//! arrive for 120 s (so a server that accepts and stalls cannot hang the
//! CLI or MCP forever) and follows same-origin redirects only, so auth
//! headers never leak to another origin.

use std::collections::BTreeMap;
use std::time::Duration;

use url::Url;

use super::sse::{SseDecoder, SseEvent};
use crate::VERSION;
use crate::error::{Result, WitError};
use crate::secrets::SecretString;

/// Maximum number of response-body bytes inspected when mapping an error.
pub(crate) const MAX_ERROR_BODY_BYTES: usize = 8192;

/// Maximum number of response-body bytes buffered for a successful
/// model-listing response.
pub(crate) const MAX_MODELS_BODY_BYTES: usize = 1_048_576;

/// Maximum total bytes accepted from one streamed chat response.
///
/// Bounds memory and bandwidth for a gateway that ignores
/// `max_tokens`; one 4 MiB SSE event cap still applies on top of it.
pub(crate) const MAX_STREAM_BODY_BYTES: usize = 256 * 1024 * 1024;

/// Connect timeout for provider requests.
pub(crate) const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Idle read timeout: the longest gap between response bytes, whether
/// waiting for headers or for the next body chunk.
///
/// There is deliberately no total request timeout: a long generation that
/// keeps producing data is legitimate, a server that goes silent is not.
pub(crate) const READ_TIMEOUT: Duration = Duration::from_secs(120);

/// Placeholder substituted for the API key in provider error text.
const REDACTED: &str = "<redacted>";

/// Maximum redirect hops followed within the original origin.
const MAX_REDIRECTS: usize = 10;

/// Maximum characters of redirect detail kept in an error message.
const MAX_REDIRECT_DETAIL_CHARS: usize = 256;

/// Maximum bytes of a non-redirect transport detail kept in an error message.
///
/// Matches the module-level 8 KiB cap; the request URL is stripped before
/// this bound is applied, so the URL can never make the message grow.
const MAX_TRANSPORT_DETAIL_BYTES: usize = 8192;

/// Reason attached to a refused cross-origin redirect.
const CROSS_ORIGIN_REDIRECT_REFUSED: &str =
    "cross-origin redirect refused (scheme, host and port must match)";

/// Reason attached to a redirect chain that never reaches a final response.
const TOO_MANY_REDIRECTS: &str = "too many redirects";

/// Build the shared HTTP client: `user_agent("what-is-this/<VERSION>")`,
/// [`CONNECT_TIMEOUT`], [`READ_TIMEOUT`], same-origin redirects only.
pub(crate) fn provider_http_client(cfg: &crate::ProviderConfig) -> Result<reqwest::Client> {
    build_http_client(CONNECT_TIMEOUT, READ_TIMEOUT, super::is_local_provider(cfg))
}

#[cfg(test)]
fn http_client() -> Result<reqwest::Client> {
    http_client_with_timeouts(CONNECT_TIMEOUT, READ_TIMEOUT)
}

/// Build the shared HTTP client with explicit timeouts.
///
/// Split out so tests can use a short read timeout to prove that a server
/// which accepts and never answers cannot stall a request forever.
#[cfg(test)]
fn http_client_with_timeouts(connect: Duration, read: Duration) -> Result<reqwest::Client> {
    build_http_client(connect, read, true)
}

fn build_http_client(connect: Duration, read: Duration, local: bool) -> Result<reqwest::Client> {
    let builder = reqwest::Client::builder()
        .user_agent(format!("what-is-this/{VERSION}"))
        .connect_timeout(connect)
        .read_timeout(read)
        .redirect(same_origin_redirect_policy());
    let builder = if local { builder.no_proxy() } else { builder };
    builder
        .build()
        .map_err(|error| WitError::Provider(format!("cannot build HTTP client: {error}")))
}

/// Retry only idempotent model-list GETs; never duplicate chat generation.
pub(crate) async fn send_models(
    request: reqwest::RequestBuilder,
) -> std::result::Result<reqwest::Response, reqwest::Error> {
    let retry = request.try_clone();
    let first = request.send().await;
    let delay = match &first {
        Ok(response) if matches!(response.status().as_u16(), 429 | 502 | 503 | 504) => {
            match response.headers().get(reqwest::header::RETRY_AFTER) {
                None => Some(Duration::from_millis(250)),
                Some(header) => header
                    .to_str()
                    .ok()
                    .and_then(|s| s.parse::<u64>().ok())
                    .filter(|seconds| *seconds <= 2)
                    .map(Duration::from_secs),
            }
        }
        Err(error) if error.is_connect() => Some(Duration::from_millis(250)),
        _ => None,
    };
    if let (Some(retry), Some(delay)) = (retry, delay) {
        drop(first);
        tokio::time::sleep(delay).await;
        retry.send().await
    } else {
        first
    }
}

/// Follow redirects only while scheme, host and effective port stay the
/// same as the initial request.
///
/// The policy is consulted before a redirected request is sent, so a
/// cross-origin hop — including an HTTPS→HTTP downgrade — is refused while
/// `Authorization`, `x-api-key`, `x-goog-api-key` and caller headers are
/// still confined to the configured origin.
fn same_origin_redirect_policy() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() > MAX_REDIRECTS {
            return attempt.error(TOO_MANY_REDIRECTS);
        }
        // `previous[0]` is the initial request URL, so every hop is compared
        // with the configured origin rather than the immediately prior hop.
        let Some(origin) = attempt.previous().first() else {
            return attempt.error(CROSS_ORIGIN_REDIRECT_REFUSED);
        };
        if same_origin(origin, attempt.url()) {
            attempt.follow()
        } else {
            attempt.error(CROSS_ORIGIN_REDIRECT_REFUSED)
        }
    })
}

/// True when `a` and `b` share scheme, host and effective port.
///
/// Default ports are normalized (`https://host` equals `https://host:443`).
/// Scheme equality also treats an HTTPS→HTTP downgrade as cross-origin.
fn same_origin(a: &Url, b: &Url) -> bool {
    a.scheme().eq_ignore_ascii_case(b.scheme())
        && a.host_str()
            .zip(b.host_str())
            .is_some_and(|(a_host, b_host)| a_host.eq_ignore_ascii_case(b_host))
        && a.port_or_known_default() == b.port_or_known_default()
}

/// Running byte budget for one streamed response.
///
/// Every adapter feeds each received chunk through [`Self::record`], so the
/// total streamed body stays bounded even when individual chunks are small
/// and the SSE event cap never trips.
#[derive(Debug)]
pub(crate) struct StreamBudget {
    limit: usize,
    consumed: usize,
}

impl StreamBudget {
    /// Create a budget that accepts at most `limit` bytes in total.
    pub(crate) fn new(limit: usize) -> Self {
        Self { limit, consumed: 0 }
    }

    /// Account for one chunk; errors once the total exceeds the budget.
    pub(crate) fn record(&mut self, bytes: usize) -> Result<()> {
        // Compare before adding so no arithmetic can wrap, even for a
        // hostile chunk length near `usize::MAX`.
        if bytes > self.limit - self.consumed {
            return Err(WitError::Provider(format!(
                "streamed response exceeded the {} byte cap",
                self.limit
            )));
        }
        self.consumed += bytes;
        Ok(())
    }
}

/// Read and decode SSE batches with identical body/event limits for every
/// provider. The terminal batch may contain a final unterminated event.
pub(crate) struct SseStream {
    response: reqwest::Response,
    decoder: SseDecoder,
    budget: StreamBudget,
    finished: bool,
}

impl SseStream {
    pub(crate) fn new(response: reqwest::Response) -> Self {
        Self {
            response,
            decoder: SseDecoder::default(),
            budget: StreamBudget::new(MAX_STREAM_BODY_BYTES),
            finished: false,
        }
    }

    pub(crate) async fn next_batch(
        &mut self,
        key: Option<&SecretString>,
    ) -> Result<Option<Vec<SseEvent>>> {
        if self.finished {
            return Ok(None);
        }
        match self
            .response
            .chunk()
            .await
            .map_err(|error| transport_error(error, key))?
        {
            Some(bytes) => {
                self.budget.record(bytes.len())?;
                Ok(Some(self.decoder.push(&bytes)?))
            }
            None => {
                self.finished = true;
                Ok(Some(self.decoder.finish()?))
            }
        }
    }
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

/// Read a complete success response under a strict byte cap. Unlike error
/// previews, a syntactically valid JSON prefix of an oversized body is not
/// accepted as the complete response.
pub(crate) async fn read_body_strict(
    mut response: reqwest::Response,
    limit: usize,
) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| WitError::Provider("failed to read complete response body".into()))?
    {
        if chunk.len() > limit.saturating_sub(body.len()) {
            return Err(WitError::Provider(format!(
                "response exceeded the {limit} byte cap"
            )));
        }
        body.extend_from_slice(&chunk);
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
///
/// A redirect refused by the same-origin policy becomes a clear message
/// carrying the policy's reason; the request URL, headers and body are
/// never echoed. Other transport failures are reported without the request
/// URL, with timeouts and connection failures reduced to short reasons, and
/// the final detail capped by [`MAX_TRANSPORT_DETAIL_BYTES`].
pub(crate) fn transport_error(error: reqwest::Error, key: Option<&SecretString>) -> WitError {
    if error.is_redirect() {
        return redirect_error(&error, key);
    }
    if error.is_timeout() {
        return WitError::Provider("provider request timed out".to_string());
    }
    if error.is_connect() {
        return WitError::Provider("provider connection failed".to_string());
    }
    let detail = redact(&error.without_url().to_string(), key);
    let detail = truncate_bytes(
        &format!("provider request failed: {detail}"),
        MAX_TRANSPORT_DETAIL_BYTES,
    );
    WitError::Provider(detail)
}

/// Truncate `value` to at most `max` bytes without splitting UTF-8.
fn truncate_bytes(value: &str, max: usize) -> String {
    if value.len() <= max {
        return value.to_string();
    }
    let mut end = max;
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].to_string()
}

/// Map a redirect error produced by the same-origin policy.
fn redirect_error(error: &reqwest::Error, key: Option<&SecretString>) -> WitError {
    let detail = std::error::Error::source(error)
        .map(ToString::to_string)
        .map(|detail| detail.trim().to_string())
        .filter(|detail| !detail.is_empty())
        .map(|detail| redact(&detail, key))
        .unwrap_or_else(|| "redirect refused".to_string());
    let detail: String = detail.chars().take(MAX_REDIRECT_DETAIL_CHARS).collect();
    WitError::Provider(format!("provider redirect refused: {detail}"))
}

#[cfg(test)]
mod tests {
    use std::io::Read as _;
    use std::io::Write as _;
    use std::net::TcpListener;
    use std::time::Instant;

    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;

    #[test]
    fn same_origin_normalizes_default_ports_and_rejects_downgrades() {
        let parse = |value: &str| Url::parse(value).expect("test URL");

        for (a, b) in [
            ("https://api.example.com/v1", "https://api.example.com/v2"),
            (
                "https://api.example.com/v1",
                "https://api.example.com:443/v1",
            ),
            ("http://api.example.com/v1", "http://api.example.com:80/x"),
            ("http://127.0.0.1:11434/v1", "http://127.0.0.1:11434/models"),
        ] {
            assert!(same_origin(&parse(a), &parse(b)), "{a} vs {b}");
        }
        for (a, b) in [
            // HTTPS → HTTP downgrade is cross-origin.
            ("https://api.example.com/v1", "http://api.example.com/v1"),
            (
                "https://api.example.com/v1",
                "https://api.example.com:8443/v1",
            ),
            ("https://api.example.com/v1", "https://api.other.com/v1"),
            ("http://127.0.0.1:8741/v1", "http://127.0.0.1:8742/v1"),
        ] {
            assert!(!same_origin(&parse(a), &parse(b)), "{a} vs {b}");
        }
    }

    #[tokio::test]
    async fn stalled_server_hits_the_idle_read_timeout() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let address = listener.local_addr().expect("local address");
        // Accept one connection, read the request, never answer: only the
        // client-side idle read timeout can end the wait. The thread exits
        // when the client gives up and closes the connection.
        let _server = std::thread::spawn(move || {
            let Ok((mut socket, _)) = listener.accept() else {
                return;
            };
            let mut buffer = [0_u8; 1024];
            loop {
                match socket.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        });

        let client = http_client_with_timeouts(Duration::from_secs(2), Duration::from_millis(100))
            .expect("client builds");
        let key = SecretString::new("SENTINEL");
        let started = Instant::now();
        let request = client
            .get(format!("http://{address}/v1/models"))
            .header("x-api-key", key.expose());
        let error = tokio::time::timeout(Duration::from_secs(3), request.send())
            .await
            .expect("the idle read timeout must not hang the test")
            .expect_err("a stalled server must not hang forever");
        let elapsed = started.elapsed();

        assert!(error.is_timeout(), "must be a timeout, got: {error}");
        assert!(
            elapsed < Duration::from_secs(5),
            "the idle read timeout must fire quickly, took {elapsed:?}"
        );
        let mapped = transport_error(error, Some(&key));
        assert!(matches!(mapped, WitError::Provider(_)), "{mapped}");
        assert!(
            mapped.to_string().contains("timed out"),
            "must name the timeout: {mapped}"
        );
        assert!(
            !mapped.to_string().contains("SENTINEL"),
            "errors must never echo request headers or the key: {mapped}"
        );
    }

    #[tokio::test]
    async fn transport_error_strips_the_request_url_and_key() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let address = listener.local_addr().expect("local address");
        // Accept the request and close without a response: a fast request
        // error whose reqwest display would normally include the full URL.
        let _server = std::thread::spawn(move || {
            let Ok((mut socket, _)) = listener.accept() else {
                return;
            };
            let mut request = [0_u8; 1024];
            let _ = socket.read(&mut request);
        });

        let client = http_client_with_timeouts(Duration::from_secs(2), Duration::from_secs(2))
            .expect("client builds");
        let key = SecretString::new("SENTINEL");
        let error = client
            .get(format!("http://{address}/SENTINEL/v1/models"))
            .header("x-api-key", key.expose())
            .send()
            .await
            .expect_err("a closed connection must fail the request");
        assert!(
            !error.is_redirect(),
            "this test covers non-redirect transport errors"
        );
        assert!(
            !error.is_timeout(),
            "the test needs a non-timeout request error"
        );

        let mapped = transport_error(error, Some(&key));
        let text = mapped.to_string();
        assert!(
            !text.contains(&address.to_string()),
            "the URL authority must never be echoed: {text}"
        );
        assert!(
            !text.contains("SENTINEL"),
            "the URL path and key must never be echoed: {text}"
        );
        assert!(
            text.contains("provider request failed:"),
            "must keep the non-redirect detail: {text}"
        );
    }

    #[tokio::test]
    async fn body_chunk_stall_hits_the_idle_read_timeout() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let address = listener.local_addr().expect("local address");
        // Send valid headers and one body chunk, then stall. Only the
        // client-side per-chunk read timeout can end the second chunk read.
        let _server = std::thread::spawn(move || {
            let Ok((mut socket, _)) = listener.accept() else {
                return;
            };
            let mut request = [0_u8; 1024];
            let _ = socket.read(&mut request);
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n")
                .expect("write headers");
            socket.write_all(b"data:").expect("write first body chunk");
            socket.flush().expect("flush first body chunk");
            let mut buffer = [0_u8; 1024];
            loop {
                match socket.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        });

        let client = http_client_with_timeouts(Duration::from_secs(2), Duration::from_millis(100))
            .expect("client builds");
        let mut response = tokio::time::timeout(
            Duration::from_secs(3),
            client.get(format!("http://{address}/stream")).send(),
        )
        .await
        .expect("headers must not hang")
        .expect("headers must arrive");

        let first = tokio::time::timeout(Duration::from_secs(3), response.chunk())
            .await
            .expect("the first body chunk must not hang")
            .expect("the first body chunk must be readable")
            .expect("the first body chunk must not be EOF");
        assert_eq!(first.as_ref(), b"data:");

        let error = tokio::time::timeout(Duration::from_secs(3), response.chunk())
            .await
            .expect("a stalled body must not hang the test")
            .expect_err("a body stall must time out");
        assert!(error.is_timeout(), "must be a timeout, got: {error}");
        let mapped = transport_error(error, None);
        assert!(
            mapped.to_string().contains("timed out"),
            "must name the timeout: {mapped}"
        );
    }

    #[tokio::test]
    async fn same_origin_redirect_is_followed() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(
                ResponseTemplate::new(302)
                    .insert_header("location", format!("{}/v1/models-v2", server.uri())),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1/models-v2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"data": []})))
            .expect(1)
            .mount(&server)
            .await;

        let client = http_client().expect("client builds");
        let response = client
            .get(format!("{}/v1/models", server.uri()))
            .send()
            .await
            .expect("a same-origin redirect is followed");
        assert_eq!(response.status(), 200);
    }

    #[tokio::test]
    async fn cross_origin_redirect_is_refused_before_the_second_origin() {
        let origin = MockServer::start().await;
        let target = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(
                ResponseTemplate::new(302)
                    .insert_header("location", format!("{}/steal", target.uri())),
            )
            .mount(&origin)
            .await;

        let client = http_client().expect("client builds");
        let error = client
            .get(format!("{}/v1/models", origin.uri()))
            .header("x-api-key", "SENTINEL")
            .header("x-goog-api-key", "SENTINEL")
            .send()
            .await
            .expect_err("a cross-origin redirect must be refused");
        let mapped = transport_error(error, None);
        let text = mapped.to_string();

        assert!(matches!(mapped, WitError::Provider(_)), "{text}");
        assert!(text.contains("redirect"), "must name the redirect: {text}");
        assert!(
            text.contains("cross-origin"),
            "must say why the redirect was refused: {text}"
        );
        assert!(
            !text.contains("SENTINEL"),
            "must never echo request headers: {text}"
        );
        let requests = target
            .received_requests()
            .await
            .expect("request recording is enabled");
        assert!(
            requests.is_empty(),
            "the second origin must receive no request, got {}",
            requests.len()
        );
    }

    #[tokio::test]
    async fn eleventh_redirect_is_refused() {
        let server = MockServer::start().await;
        let origin = server.uri();
        for hop in 1..=11 {
            Mock::given(method("GET"))
                .and(path(format!("/hop/{hop}")))
                .respond_with(
                    ResponseTemplate::new(302)
                        .insert_header("location", format!("{origin}/hop/{}", hop + 1)),
                )
                .mount(&server)
                .await;
        }
        Mock::given(method("GET"))
            .and(path("/hop/12"))
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
            .mount(&server)
            .await;

        let client = http_client().expect("client builds");
        let error = client
            .get(format!("{origin}/hop/1"))
            .send()
            .await
            .expect_err("the eleventh redirect must be refused");
        let mapped = transport_error(error, None);
        assert!(
            mapped.to_string().contains("too many redirects"),
            "must name the hop limit: {mapped}"
        );
        let requests = server
            .received_requests()
            .await
            .expect("request recording is enabled");
        assert!(
            !requests
                .iter()
                .any(|request| request.url.path() == "/hop/12"),
            "the request after the eleventh redirect must never be sent"
        );
    }

    #[tokio::test]
    async fn cross_origin_redirect_after_a_same_origin_hop_is_refused() {
        let origin = MockServer::start().await;
        let target = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/start"))
            .respond_with(
                ResponseTemplate::new(302)
                    .insert_header("location", format!("{}/mid", origin.uri())),
            )
            .mount(&origin)
            .await;
        Mock::given(method("GET"))
            .and(path("/mid"))
            .respond_with(
                ResponseTemplate::new(302)
                    .insert_header("location", format!("{}/steal", target.uri())),
            )
            .mount(&origin)
            .await;

        let client = http_client().expect("client builds");
        let error = client
            .get(format!("{}/start", origin.uri()))
            .header("x-api-key", "SENTINEL")
            .send()
            .await
            .expect_err("the cross-origin hop after a same-origin hop must be refused");
        let mapped = transport_error(error, None);
        let text = mapped.to_string();
        assert!(
            text.contains("cross-origin"),
            "must say why the redirect was refused: {text}"
        );
        assert!(
            !text.contains("SENTINEL"),
            "must never echo request headers: {text}"
        );
        let requests = target
            .received_requests()
            .await
            .expect("request recording is enabled");
        assert!(
            requests.is_empty(),
            "the cross-origin target must receive no request, got {}",
            requests.len()
        );
    }

    #[test]
    fn transport_redaction_replaces_the_resolved_key() {
        let key = SecretString::new("SENTINEL");
        let detail = redact("provider detail: SENTINEL", Some(&key));
        assert!(detail.contains("<redacted>"), "{detail}");
        assert!(!detail.contains("SENTINEL"), "{detail}");
    }

    #[test]
    fn transport_detail_is_capped_without_splitting_utf8() {
        let value = "é".repeat(MAX_TRANSPORT_DETAIL_BYTES);
        let capped = truncate_bytes(&value, MAX_TRANSPORT_DETAIL_BYTES);
        assert!(capped.len() <= MAX_TRANSPORT_DETAIL_BYTES);
        assert_eq!(capped.chars().count(), MAX_TRANSPORT_DETAIL_BYTES / 2);
        assert!(capped.chars().all(|ch| ch == 'é'));
    }

    #[test]
    fn stream_budget_bounds_the_total_and_never_overflows() {
        let mut budget = StreamBudget::new(10);
        budget.record(4).expect("under the cap");
        budget.record(6).expect("exactly at the cap");
        let error = budget.record(1).expect_err("one byte over the cap");
        let text = error.to_string();
        assert!(text.contains("10 byte cap"), "must name the limit: {text}");

        // A hostile length at the top of the range must not wrap the
        // arithmetic and slip past the cap.
        let mut budget = StreamBudget::new(usize::MAX);
        assert!(budget.record(usize::MAX).is_ok());
        assert!(budget.record(1).is_err());
    }
}
