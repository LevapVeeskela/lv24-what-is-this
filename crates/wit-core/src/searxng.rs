//! Read-only SearXNG JSON search. The user configures one trusted endpoint;
//! a model cannot change the destination or request arbitrary URLs.
use crate::{Result, WitError, mcp_host::HttpConfig};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use url::Url;

fn err(message: &str) -> WitError {
    WitError::Provider(format!("SearXNG: {message}"))
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchHit {
    pub title: String,
    pub url: String,
    pub snippet: String,
}
#[derive(Debug, Clone)]
pub struct SearchClient {
    endpoint: Url,
    client: reqwest::Client,
}
fn clip(text: &str, max: usize) -> String {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}
impl SearchClient {
    pub fn new(endpoint: &str) -> Result<Self> {
        let endpoint = HttpConfig {
            url: endpoint.into(),
            bearer_env: None,
            oauth: None,
            protocol: crate::mcp_host::HttpProtocol::Legacy,
        }
        .endpoint()?;
        if endpoint.path() != "/search" {
            return Err(err("endpoint must end with /search"));
        }
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(12))
            .build()
            .map_err(|_| err("cannot create search client"))?;
        Ok(Self { endpoint, client })
    }
    pub async fn search(&self, query: &str, limit: usize) -> Result<Vec<SearchHit>> {
        let query = query.trim();
        if query.is_empty()
            || query.len() > 1024
            || query.chars().any(char::is_control)
            || !(1..=10).contains(&limit)
        {
            return Err(err("query must be 1–1024 bytes; limit must be 1–10"));
        }
        let mut endpoint = self.endpoint.clone();
        endpoint
            .query_pairs_mut()
            .append_pair("q", query)
            .append_pair("format", "json")
            .append_pair("categories", "general");
        let mut response = self
            .client
            .get(endpoint)
            .send()
            .await
            .map_err(|_| err("search service unavailable"))?;
        if !response.status().is_success() {
            return Err(err(if response.status().as_u16() == 403 {
                "JSON format forbidden; enable json on your instance"
            } else {
                "search service returned an error"
            }));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| err("search response failed"))?
        {
            if bytes.len() + chunk.len() > 1024 * 1024 {
                return Err(err("search response exceeds 1 MiB"));
            }
            bytes.extend_from_slice(&chunk);
        }
        let data: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|_| err("invalid search JSON"))?;
        let rows = data["results"]
            .as_array()
            .ok_or_else(|| err("missing results array"))?;
        let mut found = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for row in rows.iter().take(100) {
            let Some(raw) = row["url"].as_str().filter(|s| s.len() <= 2048) else {
                continue;
            };
            let Ok(url) = Url::parse(raw) else {
                continue;
            };
            if !matches!(url.scheme(), "http" | "https")
                || url.host().is_none()
                || !url.username().is_empty()
                || url.password().is_some()
            {
                continue;
            }
            if !seen.insert(url.to_string()) {
                continue;
            }
            found.push(SearchHit {
                title: clip(row["title"].as_str().unwrap_or_default(), 300),
                url: url.to_string(),
                snippet: clip(row["content"].as_str().unwrap_or_default(), 1500),
            });
            if found.len() >= limit {
                break;
            }
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{method, path, query_param},
    };
    #[tokio::test]
    async fn search_uses_fixed_endpoint_and_filters_results() {
        let mock = MockServer::start().await;
        Mock::given(method("GET")).and(path("/search")).and(query_param("q","fixture & test"))
            .and(query_param("format","json")).and(query_param("categories","general"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"results":[
                {"url":"file:///private","title":"invalid"},
                {"url":"https://example.org/a","title":"Fixture","content":"Synthetic evidence"},
                {"url":"https://example.org/a","title":"Duplicate"},
                {"url":"https://example.org/b","title":"Second"}
            ]}))).expect(1).mount(&mock).await;
        let client = SearchClient::new(&format!("{}/search", mock.uri())).unwrap();
        assert!(client.search("", 5).await.is_err());
        assert!(client.search("fixture", 11).await.is_err());
        let results = client.search("fixture & test", 2).await.unwrap();
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].snippet, "Synthetic evidence");
        assert_eq!(results[1].url, "https://example.org/b");
        mock.verify().await;
    }
    #[tokio::test]
    async fn refuses_unsafe_endpoint_and_redirects() {
        assert!(SearchClient::new("http://example.org/search").is_err());
        assert!(SearchClient::new("https://example.org/search?secret=x").is_err());
        assert!(SearchClient::new("https://example.org/other").is_err());
        let mock = MockServer::start().await;
        let target = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/search"))
            .respond_with(
                ResponseTemplate::new(302)
                    .insert_header("location", format!("{}/search", target.uri()).as_str()),
            )
            .expect(1)
            .mount(&mock)
            .await;
        let client = SearchClient::new(&format!("{}/search", mock.uri())).unwrap();
        assert!(client.search("fixture", 3).await.is_err());
        mock.verify().await;
        assert!(target.received_requests().await.unwrap().is_empty());
    }
    #[tokio::test]
    async fn returns_json_disabled_error_on_403() {
        let mock = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/search"))
            .respond_with(ResponseTemplate::new(403))
            .expect(1)
            .mount(&mock)
            .await;
        let client = SearchClient::new(&format!("{}/search", mock.uri())).unwrap();
        let err = client.search("fixture", 3).await.unwrap_err();
        assert_eq!(
            err.to_string(),
            "provider error: SearXNG: JSON format forbidden; enable json on your instance"
        );
        mock.verify().await;
    }
    #[tokio::test]
    async fn returns_generic_error_on_other_statuses() {
        let mock = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/search"))
            .respond_with(ResponseTemplate::new(500))
            .expect(1)
            .mount(&mock)
            .await;
        let client = SearchClient::new(&format!("{}/search", mock.uri())).unwrap();
        let err = client.search("fixture", 3).await.unwrap_err();
        assert_eq!(
            err.to_string(),
            "provider error: SearXNG: search service returned an error"
        );
        mock.verify().await;
    }
    #[tokio::test]
    async fn rejects_oversized_response_and_accepts_exact_cap() {
        let over = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/search"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![b' '; 1024 * 1024 + 1]))
            .expect(1)
            .mount(&over)
            .await;
        let client = SearchClient::new(&format!("{}/search", over.uri())).unwrap();
        let err = client.search("fixture", 3).await.unwrap_err();
        assert_eq!(
            err.to_string(),
            "provider error: SearXNG: search response exceeds 1 MiB"
        );
        over.verify().await;

        let exact = MockServer::start().await;
        let head = r#"{"results":[{"url":"https://a.example/x","content":""#;
        let tail = r#""}]}"#;
        let body = format!(
            "{head}{}{tail}",
            " ".repeat(1024 * 1024 - head.len() - tail.len())
        );
        Mock::given(method("GET"))
            .and(path("/search"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(body.into_bytes()))
            .expect(1)
            .mount(&exact)
            .await;
        let client = SearchClient::new(&format!("{}/search", exact.uri())).unwrap();
        let results = client.search("fixture", 3).await.unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].snippet.len(), 1500);
        exact.verify().await;
    }
    #[test]
    fn clips_multibyte_text_on_char_boundaries() {
        assert_eq!(clip("hello", 10), "hello");
        assert_eq!(clip("hello", 3), "hel");
        assert_eq!(clip("ααα", 5), "αα");
        assert_eq!(clip("aαβγ", 4), "aα");
        assert_eq!(clip("日本語", 7), "日本");
        assert_eq!(clip("x🙂", 3), "x");
        assert_eq!(clip("", 5), "");
    }
    #[tokio::test]
    async fn drops_result_urls_with_unsafe_schemes_or_credentials() {
        let mock = MockServer::start().await;
        let long = format!("https://example.org/{}", "a".repeat(2100));
        Mock::given(method("GET"))
            .and(path("/search"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"results":[
                    {},
                    {"url":"not a url"},
                    {"url": long},
                    {"url":"ftp://example.org/file"},
                    {"url":"mailto:someone@example.org"},
                    {"url":"https://user@example.org/x"},
                    {"url":"https://user:pw@example.org/x"},
                    {"url":"https://:pw@example.org/x"},
                    {"url":"https://example.org/ok"}
                ]})),
            )
            .expect(1)
            .mount(&mock)
            .await;
        let client = SearchClient::new(&format!("{}/search", mock.uri())).unwrap();
        let results = client.search("fixture", 10).await.unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].url, "https://example.org/ok");
        mock.verify().await;
    }
    #[tokio::test]
    async fn deduplicates_normalized_urls_keeping_first() {
        let mock = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/search"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"results":[
                    {"url":"https://example.org/dup","title":"first"},
                    {"url":"https://EXAMPLE.org:443/dup","title":"normalized-dup"},
                    {"url":"https://example.org/dup","title":"exact-dup"},
                    {"url":"https://example.org/other","title":"second"}
                ]})),
            )
            .expect(1)
            .mount(&mock)
            .await;
        let client = SearchClient::new(&format!("{}/search", mock.uri())).unwrap();
        let results = client.search("fixture", 2).await.unwrap();
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].title, "first");
        assert_eq!(results[0].url, "https://example.org/dup");
        assert_eq!(results[1].url, "https://example.org/other");
        mock.verify().await;
    }
}
