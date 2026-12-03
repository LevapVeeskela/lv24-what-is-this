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
}
