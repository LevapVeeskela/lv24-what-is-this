use std::sync::atomic::{AtomicUsize, Ordering};
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};
use wit_core::{ApiKeySource, ProviderClient, ProviderConfig, ProviderKind};

fn cfg(server: &MockServer, kind: ProviderKind) -> ProviderConfig {
    ProviderConfig {
        kind,
        label: "test".into(),
        base_url: format!("{}/v1", server.uri()),
        model: "m".into(),
        api_key: ApiKeySource::None,
        context_window: None,
        max_output_tokens: 128,
        allow_insecure_http: false,
        headers: Default::default(),
    }
}
struct Recover {
    calls: AtomicUsize,
    success: serde_json::Value,
}
impl Respond for Recover {
    fn respond(&self, _: &Request) -> ResponseTemplate {
        if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            ResponseTemplate::new(503).insert_header("Retry-After", "0")
        } else {
            ResponseTemplate::new(200).set_body_json(&self.success)
        }
    }
}

#[tokio::test]
async fn all_adapters_retry_transient_model_listing_once() {
    for (kind, body) in [
        (
            ProviderKind::OpenAiCompat,
            serde_json::json!({"data":[{"id":"m"}]}),
        ),
        (
            ProviderKind::Anthropic,
            serde_json::json!({"data":[{"id":"m"}],"has_more":false}),
        ),
        (
            ProviderKind::Gemini,
            serde_json::json!({"models":[{"name":"models/m","supportedGenerationMethods":["generateContent"]}]}),
        ),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(Recover {
                calls: AtomicUsize::new(0),
                success: body,
            })
            .expect(2)
            .mount(&server)
            .await;
        let client = ProviderClient::build(&cfg(&server, kind), None).unwrap();
        let models = client.list_models().await.unwrap();
        assert_eq!(models[0].id, "m");
    }
}

#[tokio::test]
async fn long_retry_after_and_chat_posts_are_not_retried() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "60"))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(503).insert_header("Retry-After", "0"))
        .expect(1)
        .mount(&server)
        .await;
    let client = ProviderClient::build(&cfg(&server, ProviderKind::OpenAiCompat), None).unwrap();
    assert!(client.list_models().await.is_err());
    let (tx, _rx) = tokio::sync::mpsc::channel(8);
    assert!(
        client
            .stream_chat(
                wit_core::ChatRequest {
                    model: "m".into(),
                    messages: vec![],
                    max_output_tokens: 128,
                    reasoning_effort: None
                },
                tx
            )
            .await
            .is_err()
    );
}
