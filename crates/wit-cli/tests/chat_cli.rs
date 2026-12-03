//! Multi-turn CLI contract, real child process with a loopback mock.
mod common;
use common::{MockProvider, TestHome, chat_sse};
use wiremock::{
    Mock, ResponseTemplate,
    matchers::{method, path},
};

#[test]
fn interactive_chat_reuses_context_and_resets_history() {
    let server = MockProvider::start();
    let home = TestHome::new();
    home.write_mock_provider(
        "local",
        &format!("{}/v1", server.base_uri()),
        "test-model",
        "WIT_TEST_KEY",
    );
    let file = home.work_file("sample.txt", "CONTEXT_MARKER");
    for (question, answer, previous) in [
        ("first question", "FIRST_ANSWER", false),
        ("second question", "SECOND_ANSWER", true),
        ("third question", "THIRD_ANSWER", false),
    ] {
        server.mount(
            Mock::given(method("POST"))
                .and(path("/v1/chat/completions"))
                .and(move |request: &wiremock::Request| {
                    let Ok(body) = request.body_json::<serde_json::Value>() else {
                        return false;
                    };
                    let Some(messages) = body["messages"].as_array() else {
                        return false;
                    };
                    messages.len() == if previous { 5 } else { 3 }
                        && messages.last().is_some_and(|m| m["content"] == question)
                        && messages[1]["content"]
                            .as_str()
                            .is_some_and(|s| s.contains("CONTEXT_MARKER"))
                        && (!previous
                            || (messages[2]["content"] == "first question"
                                && messages[3]["content"] == "FIRST_ANSWER"))
                })
                .respond_with(ResponseTemplate::new(200).set_body_string(chat_sse(&[answer], None)))
                .expect(1),
        );
    }
    let output = home
        .cmd()
        .env("WIT_TEST_KEY", "fixture")
        .args(["chat", "--provider", "local"])
        .arg(&file)
        .write_stdin("first question\nsecond question\n:reset\nthird question\n:quit\nignored\n")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "FIRST_ANSWER\nSECOND_ANSWER\nTHIRD_ANSWER\n"
    );
    assert!(output.stderr.is_empty());
}

#[test]
fn chat_rejects_oversize_input_without_network() {
    let server = MockProvider::start();
    let home = TestHome::new();
    home.write_mock_provider(
        "local",
        &format!("{}/v1", server.base_uri()),
        "m",
        "WIT_TEST_KEY",
    );
    let file = home.work_file("a.txt", "fixture");
    server.mount(
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0),
    );
    home.cmd()
        .env("WIT_TEST_KEY", "fixture")
        .args(["chat", "--provider", "local"])
        .arg(file)
        .write_stdin(format!(
            "{}\n",
            "x".repeat(wit_core::MAX_QUESTION_BYTES + 1)
        ))
        .assert()
        .code(3)
        .stdout("");
}
