#![forbid(unsafe_code)]

//! The `ask` command: one-shot question over selected paths.
//!
//! Plain mode prints deltas immediately (flushed) and a final newline.
//! `--json` prints exactly one JSON object and never deltas. Errors after
//! partial output go to stderr; the exit code still maps through `main`
//! (config/`NoProvider` 3, secret/provider 4, `NoUsableContext` 5).

use std::path::PathBuf;

use wit_core::{ChatRequest, ContextBundle, ProviderClient, Usage, assemble, build_messages, walk};

use super::common;
use crate::cli::Cli;

/// Run `ask`: resolve provider/model/key, build context, stream the answer.
pub async fn run(
    question: &str,
    provider: Option<&str>,
    model: Option<&str>,
    json: bool,
    paths: &[PathBuf],
    cli: &Cli,
) -> wit_core::Result<()> {
    let (_, loaded) = common::load_config(cli)?;
    loaded.config.validate()?;

    let (provider_id, pcfg) = match provider {
        Some(id) => common::lookup_provider(&loaded, id)?,
        None => common::resolve_provider(&loaded)?,
    };
    let model = model.unwrap_or(&pcfg.model).to_string();

    let key = common::resolve_key_or_none_if_local(&pcfg, &provider_id)?;
    if key.is_none() && !common::is_local_provider(&pcfg) {
        return Err(common::missing_key_error(&provider_id));
    }

    let selections: Vec<PathBuf> = paths.to_vec();
    let walked = walk(&selections, &loaded.config.context)?;
    let bundle = assemble(
        &walked,
        &loaded.config.context,
        pcfg.context_window,
        pcfg.max_output_tokens,
    )?;
    let messages = build_messages(&bundle, question);

    let client = ProviderClient::build(&pcfg, key)?;
    let req = ChatRequest {
        model: model.clone(),
        messages,
        max_output_tokens: pcfg.max_output_tokens,
        reasoning_effort: None,
    };
    if json {
        let (answer, usage) = common::collect_stream(client, req, false).await?;
        println!(
            "{}",
            answer_json(&provider_id, &model, &answer, &usage, &bundle)
        );
    } else {
        common::collect_stream(client, req, true).await?;
        println!();
    }
    Ok(())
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
