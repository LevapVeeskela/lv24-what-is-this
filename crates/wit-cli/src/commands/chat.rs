//! Bounded, in-memory multi-turn chat over an explicitly selected snapshot.
use super::{ask, common};
use crate::cli::Cli;
use std::io::{BufRead, IsTerminal, Read, Write};
use std::path::PathBuf;
use wit_core::{ChatMessage, ChatRequest, ChatRole, ProviderClient, Result, WitError};

const MAX_HISTORY_BYTES: usize = 4 * 1024 * 1024;
const MAX_TURNS: usize = 64;

pub async fn run(
    provider: Option<&str>,
    model: Option<&str>,
    local_tokenizer: bool,
    compact_history: bool,
    paths: &[PathBuf],
    cli: &Cli,
) -> Result<()> {
    let (_, loaded) = common::load_config(cli)?;
    loaded.config.validate()?;
    common::validate_selections(paths)?;
    let (id, cfg) = match provider {
        Some(id) => common::lookup_provider(&loaded, id)?,
        None => common::resolve_provider(&loaded)?,
    };
    let model = model.unwrap_or(&cfg.model).to_string();
    let key = common::resolve_key_or_none_if_local(&cfg, &id)?;
    if key.is_none() && !common::is_local_provider(&cfg) {
        return Err(common::missing_key_error(&id));
    }
    let tokenizer = local_tokenizer
        .then(|| wit_core::LocalInference::new(&cfg, &model))
        .transpose()?;
    let client = ProviderClient::build(&cfg, key)?;
    let client = if local_tokenizer {
        client.with_stream_usage()
    } else {
        client
    };
    let walked = wit_core::walk(paths, &loaded.config.context)?;
    let bundle = wit_core::assemble(
        &walked,
        &loaded.config.context,
        cfg.context_window,
        cfg.max_output_tokens,
    )?;
    if let Some(summary) = ask::context_summary(&bundle) {
        eprintln!("{summary}");
    }
    let mut history = wit_core::build_messages(&bundle, "");
    history.pop();
    drop(bundle);
    let system_count = history.len();
    let stdin = std::io::stdin();
    let interactive = stdin.is_terminal();
    let mut input = stdin.lock();
    loop {
        if interactive {
            eprint!("you (:reset / :quit)> ");
            std::io::stderr().flush()?;
        }
        // Limit before allocation, including a possible CRLF. Reject the
        // entire oversized input instead of treating a prefix as a question.
        let mut line = String::new();
        let read = (&mut input)
            .take((wit_core::MAX_QUESTION_BYTES + 3) as u64)
            .read_line(&mut line)?;
        if read == 0 {
            break;
        }
        let question = line.strip_suffix('\n').unwrap_or(&line);
        let question = question.strip_suffix('\r').unwrap_or(question);
        if question.len() > wit_core::MAX_QUESTION_BYTES {
            return Err(WitError::Context(
                "question exceeds the UTF-8 byte limit".into(),
            ));
        }
        match question.trim() {
            ":quit" => break,
            ":reset" => {
                history.truncate(system_count);
                continue;
            }
            "" => continue,
            _ => {}
        }
        wit_core::validate_question(question)?;
        let projection = if compact_history {
            let compact = wit_core::project_chat_turn_compact(
                &history,
                question,
                cfg.context_window,
                cfg.max_output_tokens,
            )?;
            if compact.compacted_messages > 0 {
                eprintln!(
                    "warn: {} older history messages excerpted",
                    compact.compacted_messages
                );
            }
            compact.projection
        } else {
            wit_core::project_chat_turn(
                &history,
                question,
                cfg.context_window,
                cfg.max_output_tokens,
            )?
        };
        if let Some(tokenizer) = &tokenizer {
            tokenizer
                .check_chat_budget(
                    &projection.messages,
                    cfg.context_window,
                    cfg.max_output_tokens,
                )
                .await?;
        }
        if projection.omitted_messages > 0 {
            eprintln!(
                "warn: {} older messages omitted from this request",
                projection.omitted_messages
            );
        }
        let req = ChatRequest {
            model: model.clone(),
            messages: projection.messages,
            max_output_tokens: cfg.max_output_tokens,
            reasoning_effort: None,
        };
        // Reuse the same client/connection pool across turns. Commit a pair
        // only after complete success. No retries or saved transcript.
        let (answer, _) = common::collect_stream(client.clone(), req, true).await?;
        println!();
        history.push(ChatMessage {
            role: ChatRole::User,
            content: question.to_owned(),
        });
        history.push(ChatMessage {
            role: ChatRole::Assistant,
            content: answer,
        });
        trim_history(&mut history, system_count);
    }
    Ok(())
}

fn trim_history(history: &mut Vec<ChatMessage>, system_count: usize) {
    while history.len() > system_count {
        let turns = (history.len() - system_count) / 2;
        let bytes = history[system_count..]
            .iter()
            .map(|m| m.content.len())
            .fold(0usize, usize::saturating_add);
        if turns <= MAX_TURNS && bytes <= MAX_HISTORY_BYTES {
            break;
        }
        history.drain(system_count..system_count + 2);
    }
}
