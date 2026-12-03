//! Offline context inspection, using the same assembly engine as ask.
#![forbid(unsafe_code)]

use crate::cli::{Cli, ContextAction};
use crate::commands::common;

pub fn run(action: &ContextAction, cli: &Cli) -> wit_core::Result<()> {
    match action {
        ContextAction::Preview {
            provider,
            question,
            content_relevant,
            paths,
        } => {
            let (_, loaded) = common::load_config(cli)?;
            loaded.config.validate()?;
            common::validate_selections(paths)?;
            let (window, output) = if let Some(id) = provider {
                let (_, cfg) = common::lookup_provider(&loaded, id)?;
                (cfg.context_window, cfg.max_output_tokens)
            } else {
                (None, 0)
            };
            let mut walked = wit_core::walk(paths, &loaded.config.context)?;
            if let Some(question) = question {
                if *content_relevant {
                    wit_core::prioritize_content(
                        &mut walked,
                        &loaded.config.context,
                        question,
                        &|| false,
                    )?;
                } else {
                    wit_core::prioritize_paths(&mut walked, question);
                }
            }
            let bundle = wit_core::assemble(&walked, &loaded.config.context, window, output)?;
            println!(
                "{}",
                serde_json::json!({
                    "files": bundle.files,
                    "tree": bundle.tree,
                    "total_bytes": bundle.total_bytes,
                    "estimated_tokens": bundle.estimated_tokens,
                    "truncated": bundle.truncated,
                })
            );
            Ok(())
        }
    }
}
