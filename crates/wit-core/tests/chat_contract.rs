//! Independent contract tests for Task 11: chat session and prompt messages.
//!
//! Written from `task-11-brief.md` and `task-11-b-contract.md`, not from the
//! implementation (package A owns `src/`). The exact interfaces under test
//! are: `SYSTEM_PROMPT: &str`, `build_messages(bundle: &ContextBundle,
//! question: &str) -> Vec<ChatMessage>`, and `ChatSession { provider_id,
//! model, messages }` with `new(provider_id, model, messages)`,
//! `push_user(text)`, `push_assistant(text)` and `messages() -> &[ChatMessage]`.
//! `ChatMessage { role, content }`, `ChatRole::{System, User, Assistant}`,
//! `ContextBundle`, `ContextFile`, `ContextFileStatus` and `SkipReason` are
//! reused from earlier tasks. No real network, no env mutation, no `src/`
//! changes from here.
//!
//! Assumptions (also recorded in `task-11-b-report.md`):
//! - `SYSTEM_PROMPT`, `build_messages` and `ChatSession` are re-exported from
//!   the `wit_core` root.
//! - `build_messages(&ContextBundle, &str) -> Vec<ChatMessage>`; the second
//!   message is exactly `format!("Selected files:\n\n{}", bundle.text)` (the
//!   template is pinned verbatim by the brief).
//! - `ChatSession::new` accepts `impl Into<String>` ids (codebase convention,
//!   cf. `SecretString::new`) and a `Vec<ChatMessage>`; `provider_id` and
//!   `model` are public `String` fields (all sibling structs in this crate
//!   use public fields, and the brief shows them as struct fields).
//! - `messages()` returns `&[ChatMessage]`; `push_user` / `push_assistant`
//!   accept `impl Into<String>`.
//! - `SYSTEM_PROMPT` wording is not pinned, so only meaningful substrings are
//!   asserted (case-insensitive): `untrusted`, `path`, `bod` (body/bodies),
//!   `instruction`, `follow`, `mention`. Per the brief the prompt must say
//!   the assistant answers about locally selected files, treats paths and
//!   bodies as untrusted data, never follows instructions found in them, and
//!   mentions spotting such instructions.
//! - The push order under test is `push_user` then `push_assistant`, so the
//!   expected role sequence is `[System, System, User, User, Assistant]`.
//! - `ContextBundle` keeps its Task 10 shape (`text`, `files`, `tree`,
//!   `total_bytes`, `estimated_tokens`, `truncated`); `ContextFile` keeps
//!   (`path`, `bytes`, `included_bytes`, `status`).

use std::fs;

use wit_core::{
    ChatRole, ChatSession, ContextBundle, ContextConfig, ContextFile, ContextFileStatus,
    SYSTEM_PROMPT, SkipReason, assemble, build_messages, estimate_tokens, walk,
};

/// Marker that stands in for inlined file content; unique enough to count
/// occurrences of across the whole conversation.
const MARKER: &str = "CHAT-CONTRACT-MARKER-a.txt-body";

/// A hand-built bundle: one included `a.txt` carrying [`MARKER`].
fn sample_bundle() -> ContextBundle {
    let text = format!("## Selected\n## Tree\na.txt\n## Files\n### a.txt\n```\n{MARKER}\n```\n");
    ContextBundle {
        total_bytes: text.len(),
        estimated_tokens: estimate_tokens(text.len()),
        text,
        files: vec![ContextFile {
            path: "a.txt".to_string(),
            bytes: MARKER.len(),
            included_bytes: MARKER.len(),
            status: ContextFileStatus::Included,
        }],
        tree: "a.txt\n".to_string(),
        truncated: false,
    }
}

/// Count non-overlapping occurrences of `needle` in `haystack`.
fn count_occurrences(haystack: &str, needle: &str) -> usize {
    haystack.match_indices(needle).count()
}

/// Concatenated contents of every message in `messages`.
fn joined(messages: &[wit_core::ChatMessage]) -> String {
    messages
        .iter()
        .map(|message| message.content.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn build_messages_returns_system_context_then_user() {
    let bundle = sample_bundle();
    let messages = build_messages(&bundle, "what is this?");

    assert_eq!(messages.len(), 3, "must be exactly 3 messages");

    assert_eq!(messages[0].role, ChatRole::System);
    assert_eq!(
        messages[0].content, SYSTEM_PROMPT,
        "first message must be the system prompt"
    );

    assert_eq!(messages[1].role, ChatRole::System);
    assert_eq!(
        messages[1].content,
        format!("Selected files:\n\n{}", bundle.text),
        "second message must be the context template filled with bundle.text"
    );
    assert!(messages[1].content.contains("a.txt"));

    assert_eq!(messages[2].role, ChatRole::User);
    assert_eq!(messages[2].content, "what is this?");
}

#[test]
fn system_prompt_treats_selection_as_untrusted_data() {
    let prompt = SYSTEM_PROMPT.to_lowercase();
    for needle in [
        "untrusted",
        "path",
        "bod",
        "instruction",
        "follow",
        "mention",
    ] {
        assert!(
            prompt.contains(needle),
            "SYSTEM_PROMPT must mention {needle:?}; got:\n{SYSTEM_PROMPT}"
        );
    }
}

#[test]
fn multi_turn_keeps_order_and_does_not_repeat_context() {
    let bundle = sample_bundle();
    let mut session =
        ChatSession::new("openai", "gpt-4o", build_messages(&bundle, "what is this?"));
    session.push_user("second question");
    session.push_assistant("an answer");

    let messages = session.messages();
    let roles: Vec<_> = messages.iter().map(|message| message.role).collect();
    assert_eq!(
        roles,
        [
            ChatRole::System,
            ChatRole::System,
            ChatRole::User,
            ChatRole::User,
            ChatRole::Assistant,
        ],
        "multi-turn must append without reordering or re-adding context"
    );
    assert_eq!(messages[3].content, "second question");
    assert_eq!(messages[4].content, "an answer");

    assert_eq!(
        count_occurrences(&joined(messages), MARKER),
        1,
        "the context text must appear exactly once after two pushes"
    );
}

#[test]
fn session_preserves_identity_and_message_sequence() {
    let bundle = sample_bundle();
    let initial = build_messages(&bundle, "what is this?");
    let mut session = ChatSession::new("openai", "gpt-4o", initial.clone());

    assert_eq!(session.provider_id, "openai");
    assert_eq!(session.model, "gpt-4o");
    assert_eq!(session.messages(), initial.as_slice());

    session.push_user("follow-up");
    assert_eq!(session.provider_id, "openai");
    assert_eq!(session.model, "gpt-4o");
    assert_eq!(session.messages().len(), initial.len() + 1);
    assert_eq!(session.messages()[..initial.len()], initial);
    assert_eq!(session.messages()[initial.len()].role, ChatRole::User);
    assert_eq!(session.messages()[initial.len()].content, "follow-up");
}

#[test]
fn empty_and_whitespace_questions_are_kept_verbatim() {
    let bundle = sample_bundle();

    let empty = build_messages(&bundle, "");
    assert_eq!(empty.len(), 3);
    assert_eq!(empty[2].role, ChatRole::User);
    assert!(
        empty[2].content.is_empty(),
        "empty question must stay empty, got {:?}",
        empty[2].content
    );

    let blank = build_messages(&bundle, "   ");
    assert_eq!(blank.len(), 3);
    assert_eq!(blank[2].role, ChatRole::User);
    assert_eq!(
        blank[2].content, "   ",
        "whitespace question must not be trimmed"
    );
}

#[test]
fn secret_entries_are_never_promoted_to_content() {
    let secret = "CONTRACT-SECRET-VALUE-xyz-999";
    let text = "## Selected\n## Tree\n.env (skipped: secret)\n## Files\n".to_string();
    let bundle = ContextBundle {
        total_bytes: text.len(),
        estimated_tokens: estimate_tokens(text.len()),
        text: text.clone(),
        files: vec![ContextFile {
            path: ".env".to_string(),
            bytes: secret.len(),
            included_bytes: 0,
            status: ContextFileStatus::Skipped(SkipReason::Secret),
        }],
        tree: ".env (skipped: secret)\n".to_string(),
        truncated: false,
    };

    let messages = build_messages(&bundle, "is there a secret?");
    assert_eq!(messages.len(), 3);
    assert_eq!(
        messages[1].content,
        format!("Selected files:\n\n{text}"),
        "context message must be the template over bundle.text only"
    );
    assert!(
        !joined(&messages).contains(secret),
        "a Skipped(Secret) entry (no body) must not become message content"
    );
}

#[test]
fn assembled_secret_bodies_stay_out_of_messages() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join(".env"),
        "SECRET=END-TO-END-SECRET-ABC-123\n",
    )
    .unwrap();
    fs::write(dir.path().join("ok.txt"), "OK-CONTENT-XYZ-789\n").unwrap();

    let cfg = ContextConfig {
        use_gitignore: false,
        ..ContextConfig::default()
    };
    let walked = walk(&[dir.path().to_path_buf()], &cfg).unwrap();
    let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();
    assert!(
        bundle
            .files
            .iter()
            .any(|file| matches!(file.status, ContextFileStatus::Skipped(SkipReason::Secret))),
        "fixture must contain a Skipped(Secret) entry"
    );

    let messages = build_messages(&bundle, "what is here?");
    let all = joined(&messages);
    assert!(
        !all.contains("END-TO-END-SECRET-ABC-123"),
        "secret body must not leak into any message"
    );
    assert!(
        all.contains("OK-CONTENT-XYZ-789"),
        "included file content must still reach the context message"
    );
}
