//! One-shot loopback callback transport for native OAuth clients.
use crate::mcp_oauth::PendingAuthorization;
use crate::mcp_oauth_authorization::{AuthorizationGrant, consume_callback};
use crate::{Result, WitError};
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use url::Url;

const MAX_REQUEST: usize = 16 * 1024;
const CALLBACK_PATH: &str = "/oauth/callback";

fn failed() -> WitError {
    WitError::Provider("OAuth loopback callback failed or expired".into())
}

/// Owns an ephemeral IPv4 loopback listener. Dropping it cancels the flow.
pub struct LoopbackCallback {
    listener: TcpListener,
    redirect: Url,
}

impl LoopbackCallback {
    pub async fn bind() -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|_| failed())?;
        let port = listener.local_addr().map_err(|_| failed())?.port();
        let redirect =
            Url::parse(&format!("http://127.0.0.1:{port}{CALLBACK_PATH}")).map_err(|_| failed())?;
        Ok(Self { listener, redirect })
    }

    pub fn redirect(&self) -> &Url {
        &self.redirect
    }

    /// Consume the listener and pending flow, including on error. A first
    /// invalid request terminates the flow rather than accepting more input.
    pub async fn receive(self, flow: PendingAuthorization) -> Result<AuthorizationGrant> {
        if flow.redirect() != &self.redirect {
            return Err(failed());
        }
        let (mut stream, peer) =
            tokio::time::timeout(Duration::from_secs(300), self.listener.accept())
                .await
                .map_err(|_| failed())?
                .map_err(|_| failed())?;
        drop(self.listener);
        if !peer.ip().is_loopback() {
            return Err(failed());
        }
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            read_request(&mut stream, &self.redirect),
        )
        .await
        .map_err(|_| failed())
        .and_then(|v| v)
        .and_then(|query| consume_callback(flow, &query));
        let (status, body) = if result.is_ok() {
            (
                "200 OK",
                "Authorization response received. Return to the application.",
            )
        } else {
            (
                "400 Bad Request",
                "Authorization response rejected. Return to the application.",
            )
        };
        // No untrusted values, credentials, redirects, or external assets.
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nContent-Security-Policy: default-src 'none'\r\n\r\n{body}",
            body.len()
        );
        // The browser may disconnect. Do not discard a valid grant on a failed
        // courtesy response.
        let _ = tokio::time::timeout(
            Duration::from_secs(2),
            stream.write_all(response.as_bytes()),
        )
        .await;
        result
    }
}

async fn read_request(stream: &mut TcpStream, redirect: &Url) -> Result<String> {
    let mut data = Vec::new();
    let mut buffer = [0u8; 1024];
    loop {
        let n = stream.read(&mut buffer).await.map_err(|_| failed())?;
        if n == 0 || n > MAX_REQUEST - data.len() {
            return Err(failed());
        }
        data.extend_from_slice(&buffer[..n]);
        if data.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    parse_request(&data, redirect)
}

fn parse_request(data: &[u8], redirect: &Url) -> Result<String> {
    if data.len() > MAX_REQUEST || !data.is_ascii() {
        return Err(failed());
    }
    let text = std::str::from_utf8(data).map_err(|_| failed())?;
    let (head, rest) = text.split_once("\r\n\r\n").ok_or_else(failed)?;
    if !rest.is_empty() {
        return Err(failed());
    }
    let mut lines = head.split("\r\n");
    let line = lines.next().ok_or_else(failed)?;
    let mut parts = line.split(' ');
    if parts.next() != Some("GET") {
        return Err(failed());
    }
    let target = parts.next().ok_or_else(failed)?;
    if parts.next() != Some("HTTP/1.1") || parts.next().is_some() {
        return Err(failed());
    }
    let (path, query) = target.split_once('?').ok_or_else(failed)?;
    if path != CALLBACK_PATH || query.is_empty() || target.contains('#') {
        return Err(failed());
    }
    let expected_host = format!("127.0.0.1:{}", redirect.port().ok_or_else(failed)?);
    let mut host = false;
    let mut length = false;
    for line in lines {
        let (key, value) = line.split_once(':').ok_or_else(failed)?;
        if key.is_empty()
            || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || value.bytes().any(|b| b.is_ascii_control() && b != b'\t')
        {
            return Err(failed());
        }
        let value = value.trim_matches([' ', '\t']);
        if key.eq_ignore_ascii_case("host") {
            if host || value != expected_host {
                return Err(failed());
            }
            host = true;
        } else if key.eq_ignore_ascii_case("transfer-encoding") {
            return Err(failed());
        } else if key.eq_ignore_ascii_case("content-length") {
            if length || value != "0" {
                return Err(failed());
            }
            length = true;
        }
    }
    if !host {
        return Err(failed());
    }
    Ok(query.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request(target: &str, extra: &str) -> String {
        format!("GET {target} HTTP/1.1\r\nHost: 127.0.0.1:49152\r\n{extra}\r\n")
    }
    #[test]
    fn rejects_ambiguous_http_requests() {
        let redirect = Url::parse("http://127.0.0.1:49152/oauth/callback").unwrap();
        let good = request("/oauth/callback?code=abc", "");
        assert_eq!(
            parse_request(good.as_bytes(), &redirect).unwrap(),
            "code=abc"
        );
        for bad in [
            request("/other?code=abc", ""),
            request("http://127.0.0.1:49152/oauth/callback?code=abc", ""),
            request("/oauth/callback?code=abc", "Host: 127.0.0.1:49152\r\n"),
            request("/oauth/callback?code=abc", "Transfer-Encoding: chunked\r\n"),
            request("/oauth/callback?code=abc", "Content-Length: 1\r\n"),
            good.replace("GET ", "POST "),
            good.replace("127.0.0.1:49152", "evil.example"),
            format!("{good}extra"),
        ] {
            assert!(parse_request(bad.as_bytes(), &redirect).is_err());
        }
    }
    #[tokio::test]
    async fn real_loopback_callback_is_one_shot() {
        let callback = LoopbackCallback::bind().await.unwrap();
        let redirect = callback.redirect().clone();
        let flow = PendingAuthorization::new(
            Url::parse("https://auth.example/").unwrap(),
            Url::parse("https://mcp.example/mcp").unwrap(),
            redirect.clone(),
        )
        .unwrap();
        let query = format!(
            "state={}&iss=https%3A%2F%2Fauth.example%2F&code=secret-example",
            flow.state()
        );
        let port = redirect.port().unwrap();
        let client = tokio::spawn(async move {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            stream
                .write_all(
                    format!(
                        "GET /oauth/callback?{query} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            let mut body = String::new();
            stream.read_to_string(&mut body).await.unwrap();
            body
        });
        let grant = callback.receive(flow).await.unwrap();
        assert_eq!(grant.code.expose(), "secret-example");
        let body = client.await.unwrap();
        assert!(body.starts_with("HTTP/1.1 200 OK"));
        assert!(!body.contains("secret-example"));
        assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());
    }
    #[tokio::test]
    async fn mismatched_redirect_closes_listener() {
        let callback = LoopbackCallback::bind().await.unwrap();
        let port = callback.redirect().port().unwrap();
        let flow = PendingAuthorization::new(
            Url::parse("https://auth.example/").unwrap(),
            Url::parse("https://mcp.example/mcp").unwrap(),
            Url::parse(&format!("http://127.0.0.1:{port}/wrong")).unwrap(),
        )
        .unwrap();
        assert!(callback.receive(flow).await.is_err());
        assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());
    }
}
