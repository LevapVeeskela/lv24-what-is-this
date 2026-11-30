#![forbid(unsafe_code)]

//! The `providers` command: `list`, `models`, `test`.
//!
//! Key state is resolved through [`common::key_state`]; a keychain failure
//! reports `keyring (unavailable)` and never fails the command, and values
//! are never printed.

use std::time::{SystemTime, UNIX_EPOCH};

use wit_core::{
    ChatMessage, ChatRequest, ChatRole, ProviderClient, ProviderKind, list_models_cached,
};

use super::common;
use crate::cli::{Cli, ProvidersAction};

/// Run a `providers` action.
pub async fn run(action: &ProvidersAction, cli: &Cli) -> wit_core::Result<()> {
    match action {
        ProvidersAction::List => cmd_list(cli),
        ProvidersAction::Models { id, refresh } => cmd_models(cli, id, *refresh).await,
        ProvidersAction::Test { id, chat } => cmd_test(cli, id, *chat).await,
    }
}

/// Print the fixed-width provider table.
fn cmd_list(cli: &Cli) -> wit_core::Result<()> {
    let (_, loaded) = common::load_config(cli)?;
    loaded.config.validate()?;
    let mut rows = Vec::new();
    for (id, cfg) in &loaded.config.providers {
        rows.push(vec![
            id.clone(),
            provider_kind_label(&cfg.kind),
            cfg.label.clone(),
            cfg.model.clone(),
            common::key_state_label(&common::key_state(cfg, id)),
        ]);
    }
    print!(
        "{}",
        format_table(&["id", "kind", "label", "model", "key"], &rows)
    );
    Ok(())
}

/// Print cached model ids for one provider.
async fn cmd_models(cli: &Cli, id: &str, refresh: bool) -> wit_core::Result<()> {
    let (paths, loaded) = common::load_config(cli)?;
    loaded.config.validate()?;
    let (_, cfg) = common::lookup_provider(&loaded, id)?;
    // Lenient: a broken keychain must not hard-fail the listing; the fetch
    // then proceeds without a key and any failure is a provider error.
    let key = common::resolve_api_key(&cfg, id).unwrap_or(None);
    let now_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    let (models, _) =
        list_models_cached(&cfg, id, key, &paths.models_cache_file(), now_unix, refresh).await?;
    for model in &models {
        println!("{}", model.id);
    }
    Ok(())
}

/// Check that a provider is reachable; with `--chat`, send a test prompt.
async fn cmd_test(cli: &Cli, id: &str, chat: bool) -> wit_core::Result<()> {
    let (_, loaded) = common::load_config(cli)?;
    loaded.config.validate()?;
    let (_, cfg) = common::lookup_provider(&loaded, id)?;
    let key = common::resolve_api_key(&cfg, id).unwrap_or(None);
    if key.is_none() && !common::is_local_provider(&cfg) {
        return Err(common::missing_key_error(id));
    }
    let client = ProviderClient::build(&cfg, key)?;
    if chat {
        let req = ChatRequest {
            model: cfg.model.clone(),
            messages: vec![ChatMessage {
                role: ChatRole::User,
                content: "Reply with exactly: OK".to_string(),
            }],
            max_output_tokens: 8,
        };
        let (answer, _) = common::with_timeout(
            &format!("provider {id:?} chat"),
            common::collect_stream(client, req, false),
        )
        .await?;
        println!("{answer}");
        return Ok(());
    }
    let models =
        common::with_timeout(&format!("provider {id:?} model list"), client.list_models()).await?;
    println!("ok: provider {id:?} reachable ({} models)", models.len());
    Ok(())
}

/// Adapter kind as configured (`openai_compat`, `anthropic`, `gemini`).
fn provider_kind_label(kind: &ProviderKind) -> String {
    match kind {
        ProviderKind::OpenAiCompat => "openai_compat".to_string(),
        ProviderKind::Anthropic => "anthropic".to_string(),
        ProviderKind::Gemini => "gemini".to_string(),
    }
}

/// Fixed-width table: every column padded to its widest cell, two spaces
/// between columns, no trailing whitespace. Header included; empty rows
/// print the header only.
fn format_table(header: &[&str], rows: &[Vec<String>]) -> String {
    let mut widths: Vec<usize> = header.iter().map(|cell| cell.len()).collect();
    for row in rows {
        for (index, cell) in row.iter().enumerate() {
            if index < widths.len() {
                widths[index] = widths[index].max(cell.len());
            }
        }
    }
    let mut out = String::new();
    let mut line = String::new();
    for (index, cell) in header.iter().enumerate() {
        if index > 0 {
            line.push_str("  ");
        }
        line.push_str(&format!("{:<width$}", cell, width = widths[index]));
    }
    out.push_str(line.trim_end());
    out.push('\n');
    for row in rows {
        line.clear();
        for (index, cell) in row.iter().enumerate() {
            if index > 0 {
                line.push_str("  ");
            }
            let width = widths.get(index).copied().unwrap_or(cell.len());
            line.push_str(&format!("{:<width$}", cell, width = width));
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_aligns_columns_without_trailing_spaces() {
        let out = format_table(
            &["id", "key"],
            &[
                vec!["openai".to_string(), "keyring".to_string()],
                vec!["o".to_string(), "none".to_string()],
            ],
        );
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(lines.iter().all(|line| !line.ends_with(' ')), "{out}");
        // The short row's second column starts where the long row's does.
        let key_col = lines[0].find("key").expect("header");
        assert_eq!(&lines[1][key_col..], "keyring");
        assert_eq!(&lines[2][key_col..], "none");
        assert!(lines[1].starts_with("openai"));
    }

    #[test]
    fn empty_table_prints_header_only() {
        assert_eq!(format_table(&["id", "key"], &[]), "id  key\n");
    }
}
