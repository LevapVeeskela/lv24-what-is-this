#![forbid(unsafe_code)]

//! The `ask` command: one-shot question over selected paths.
//!
//! Plain mode prints deltas immediately (flushed) and a final newline; when
//! files were skipped or truncated it prints one `warn:` summary line to
//! stderr before streaming (stdout stays pure answer text). `--json` prints
//! exactly one JSON object and never deltas or warnings. Errors after
//! partial output go to stderr; the exit code still maps through `main`
//! (config/context/`NoProvider` 3, secret/provider 4, `NoUsableContext` 5).
//! A missing selected path is rejected before the walk as a config error
//! (exit 3).

use std::collections::BTreeMap;
use std::path::PathBuf;

use wit_core::{
    ChatRequest, ContextBundle, ContextFileStatus, ProviderClient, SkipReason, Usage, assemble,
    checked_opening_messages, prioritize_paths, walk,
};

use super::common;
use crate::cli::Cli;

/// Explicit CLI output contract.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Ranking<'a> {
    Default,
    Path,
    Content,
    Semantic(&'a str),
}

pub struct Options<'a> {
    pub ranking: Ranking<'a>,
    pub local_tokenizer: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum OutputMode {
    Plain,
    Json,
    Ndjson,
}

fn record(value: serde_json::Value) -> wit_core::Result<()> {
    use std::io::Write as _;
    let mut stdout = std::io::stdout().lock();
    serde_json::to_writer(&mut stdout, &value)?;
    stdout.write_all(b"\n")?;
    stdout.flush()?;
    Ok(())
}

/// Run `ask`: resolve provider/model/key, build context, stream the answer.
pub async fn run(
    question: &str,
    provider: Option<&str>,
    model: Option<&str>,
    output: OutputMode,
    options: Options<'_>,
    paths: &[PathBuf],
    cli: &Cli,
) -> wit_core::Result<()> {
    let (_, loaded) = common::load_config(cli)?;
    loaded.config.validate()?;
    // Reject a missing selection before the walk so it is a config-class
    // error (exit 3), symmetric with `open`, instead of a context error.
    wit_core::validate_question(question)?;
    common::validate_selections(paths)?;

    let (provider_id, pcfg) = match provider {
        Some(id) => common::lookup_provider(&loaded, id)?,
        None => common::resolve_provider(&loaded)?,
    };
    let model = model.unwrap_or(&pcfg.model).to_string();

    let key = common::resolve_key_or_none_if_local(&pcfg, &provider_id)?;
    if key.is_none() && !common::is_local_provider(&pcfg) {
        return Err(common::missing_key_error(&provider_id));
    }

    let tokenizer = options
        .local_tokenizer
        .then(|| wit_core::LocalInference::new(&pcfg, &model))
        .transpose()?;
    let mut walked = walk(paths, &loaded.config.context)?;
    match options.ranking {
        Ranking::Default => {}
        Ranking::Path => prioritize_paths(&mut walked, question),
        Ranking::Content => {
            wit_core::prioritize_content(&mut walked, &loaded.config.context, question, &|| false)?;
        }
        Ranking::Semantic(id) => {
            let (_, cfg) = common::lookup_provider(&loaded, id)?;
            let embed = wit_core::LocalInference::new(&cfg, &cfg.model)?;
            walked = wit_core::SemanticInput::prepare(
                walked,
                &loaded.config.context,
                question,
                &|| false,
            )?
            .rank(&embed)
            .await?;
        }
    }
    let bundle = assemble(
        &walked,
        &loaded.config.context,
        pcfg.context_window,
        pcfg.max_output_tokens,
    )?;
    let messages = if let Some(tokenizer) = tokenizer {
        let messages = wit_core::build_messages(&bundle, question);
        tokenizer
            .check_chat_budget(&messages, pcfg.context_window, pcfg.max_output_tokens)
            .await?;
        messages
    } else {
        checked_opening_messages(
            &bundle,
            question,
            pcfg.context_window,
            pcfg.max_output_tokens,
        )?
    };

    let client = ProviderClient::build(&pcfg, key)?;
    let client = if options.local_tokenizer {
        client.with_stream_usage()
    } else {
        client
    };
    let req = ChatRequest {
        model: model.clone(),
        messages,
        max_output_tokens: pcfg.max_output_tokens,
        reasoning_effort: None,
    };
    if output == OutputMode::Ndjson {
        record(serde_json::json!({
            "version": 1, "type": "start", "provider": provider_id, "model": model,
            "context": {"files": bundle.files, "total_bytes": bundle.total_bytes,
                "estimated_tokens": bundle.estimated_tokens, "truncated": bundle.truncated},
        }))?;
        let (_, usage) = common::collect_stream_with(client, req, false, |piece| {
            record(serde_json::json!({"version":1,"type":"delta","text":piece}))
        })
        .await?;
        record(serde_json::json!({"version":1,"type":"done","usage":{
            "input_tokens":usage.as_ref().and_then(|u|u.input_tokens),
            "output_tokens":usage.as_ref().and_then(|u|u.output_tokens),
        }}))?;
    } else if output == OutputMode::Json {
        let (answer, usage) = common::collect_stream(client, req, false).await?;
        println!(
            "{}",
            answer_json(&provider_id, &model, &answer, &usage, &bundle)
        );
    } else {
        // A truncated/skipped context succeeds with a warning (spec §9).
        // The machine contract carries per-file detail, so point at
        // `--json` instead of printing a report here. stdout stays pure
        // answer text and stderr gets exactly one line.
        if let Some(summary) = context_summary(&bundle) {
            eprintln!("{summary}");
        }
        common::collect_stream(client, req, true).await?;
        println!();
    }
    Ok(())
}

/// One-line stderr summary of the assembled context's per-file outcomes.
///
/// Counts included, truncated and skipped files and groups skips by
/// [`SkipReason`], so a `max_files` cap or a tree cap is never misreported
/// as a model-budget cut. Returns `None` when nothing was skipped or
/// truncated. A tree-only truncation (the file statuses are all
/// `Included`) is reported explicitly instead of pretending nothing was
/// cut.
pub fn context_summary(bundle: &ContextBundle) -> Option<String> {
    let mut included = 0usize;
    let mut truncated = 0usize;
    let mut skipped = 0usize;
    let mut reasons: BTreeMap<&'static str, usize> = BTreeMap::new();
    for file in &bundle.files {
        match file.status {
            ContextFileStatus::Included => included += 1,
            ContextFileStatus::Truncated => truncated += 1,
            ContextFileStatus::Skipped(reason) => {
                skipped += 1;
                *reasons.entry(skip_reason_label(reason)).or_insert(0) += 1;
            }
        }
    }
    // `bundle.truncated` also covers a tree cap, which touches no file
    // status. With no file-level cut or skip it can only be that tree cap.
    let tree_truncated = bundle.truncated && truncated == 0 && skipped == 0;
    if truncated == 0 && skipped == 0 && !tree_truncated {
        return None;
    }
    let mut line =
        format!("warn: context: {included} included, {truncated} truncated, {skipped} skipped");
    if !reasons.is_empty() {
        line.push_str(" (");
        for (index, (label, count)) in reasons.iter().enumerate() {
            if index > 0 {
                line.push_str(", ");
            }
            line.push_str(&format!("{label} {count}"));
        }
        line.push(')');
    }
    if tree_truncated {
        line.push_str("; tree truncated");
    }
    line.push_str("; use --json for per-file details");
    Some(line)
}

/// Stable human label for a [`SkipReason`] (matches its JSON snake_case name).
fn skip_reason_label(reason: SkipReason) -> &'static str {
    match reason {
        SkipReason::Binary => "binary",
        SkipReason::TooLarge => "too_large",
        SkipReason::Secret => "secret",
        SkipReason::Ignored => "ignored",
        SkipReason::Symlink => "symlink",
        SkipReason::Unreadable => "unreadable",
        SkipReason::Budget => "budget",
        SkipReason::TooManyFiles => "too_many_files",
    }
}

/// Exactly one JSON object for `--json`: identity, answer, usage and the
/// context *summary* (per-file accounting, never full text; paths are the
/// relative [`ContextBundle::files`] entries, so no absolute paths leak).
///
/// Never serialize `bundle.text` (the full prompt) here or anywhere on the
/// CLI/MCP path: the JSON carries the summary only. Keep [`ContextBundle`]
/// serialization out of any future MCP surface as well.
pub fn answer_json(
    provider_id: &str,
    model: &str,
    answer: &str,
    usage: &Option<Usage>,
    bundle: &ContextBundle,
) -> serde_json::Value {
    let usage_json = match usage {
        Some(usage) => serde_json::json!({
            "input_tokens": usage.input_tokens,
            "output_tokens": usage.output_tokens,
        }),
        None => serde_json::json!({
            "input_tokens": null,
            "output_tokens": null,
        }),
    };
    serde_json::json!({
        "version": 1,
        "provider": provider_id,
        "model": model,
        "answer": answer,
        "usage": usage_json,
        "context": {
            "files": bundle.files,
            "total_bytes": bundle.total_bytes,
            "estimated_tokens": bundle.estimated_tokens,
            "truncated": bundle.truncated,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bundle() -> ContextBundle {
        ContextBundle {
            text: "## Files\n".to_string(),
            files: vec![wit_core::ContextFile {
                path: "a.txt".to_string(),
                bytes: 3,
                included_bytes: 3,
                status: wit_core::ContextFileStatus::Included,
            }],
            tree: "a.txt\n".to_string(),
            total_bytes: 10,
            estimated_tokens: 3,
            truncated: false,
        }
    }

    fn context_file(path: &str, status: ContextFileStatus) -> wit_core::ContextFile {
        wit_core::ContextFile {
            path: path.to_string(),
            bytes: 10,
            included_bytes: 0,
            status,
        }
    }

    #[test]
    fn context_summary_is_none_without_skips_or_truncation() {
        assert!(context_summary(&bundle()).is_none());
    }

    #[test]
    fn context_summary_counts_included_truncated_and_skip_reasons() {
        let bundle = ContextBundle {
            text: String::new(),
            files: vec![
                context_file("a.txt", ContextFileStatus::Included),
                context_file("b.txt", ContextFileStatus::Truncated),
                context_file(".env", ContextFileStatus::Skipped(SkipReason::Secret)),
                context_file("big.bin", ContextFileStatus::Skipped(SkipReason::TooLarge)),
            ],
            tree: String::new(),
            total_bytes: 0,
            estimated_tokens: 0,
            truncated: true,
        };
        assert_eq!(
            context_summary(&bundle).as_deref(),
            Some(
                "warn: context: 1 included, 1 truncated, 2 skipped (secret 1, too_large 1); \
                 use --json for per-file details"
            )
        );
    }

    #[test]
    fn context_summary_reports_a_tree_only_truncation() {
        let mut bundle = bundle();
        bundle.truncated = true;
        assert_eq!(
            context_summary(&bundle).as_deref(),
            Some(
                "warn: context: 1 included, 0 truncated, 0 skipped; tree truncated; \
                 use --json for per-file details"
            )
        );
    }

    #[test]
    fn context_summary_names_the_max_files_cap_instead_of_a_budget() {
        let bundle = ContextBundle {
            text: String::new(),
            files: vec![
                context_file("a.txt", ContextFileStatus::Included),
                context_file(
                    "b.txt",
                    ContextFileStatus::Skipped(SkipReason::TooManyFiles),
                ),
            ],
            tree: String::new(),
            total_bytes: 0,
            estimated_tokens: 0,
            truncated: true,
        };
        let summary = context_summary(&bundle).expect("a skip is reported");
        assert!(summary.contains("too_many_files 1"), "{summary}");
        assert!(!summary.contains("budget"), "{summary}");
    }

    #[test]
    fn json_answer_is_one_object_with_summary_context() {
        let bundle = bundle();
        let value = answer_json(
            "openai",
            "gpt-x",
            "Hello",
            &Some(Usage {
                input_tokens: Some(3),
                output_tokens: Some(2),
            }),
            &bundle,
        );
        assert_eq!(value["version"], 1);
        assert_eq!(value["provider"], "openai");
        assert_eq!(value["model"], "gpt-x");
        assert_eq!(value["answer"], "Hello");
        assert_eq!(value["usage"]["input_tokens"], 3);
        assert_eq!(value["usage"]["output_tokens"], 2);
        assert_eq!(value["context"]["files"][0]["path"], "a.txt");
        assert_eq!(value["context"]["total_bytes"], 10);
        assert_eq!(value["context"]["truncated"], false);
        // Serializes as exactly one line with no full text.
        let rendered = serde_json::to_string(&value).expect("serializes");
        assert!(!rendered.contains('\n'), "{rendered}");
        assert!(!rendered.contains("Hello world"), "{rendered}");
    }

    #[test]
    fn json_answer_tolerates_missing_usage() {
        let value = answer_json("openai", "gpt-x", "", &None, &bundle());
        assert_eq!(value["usage"]["input_tokens"], serde_json::Value::Null);
    }
}
