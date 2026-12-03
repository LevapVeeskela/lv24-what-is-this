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
        ProvidersAction::Discover => {
            let discovered = wit_core::discover_local_providers().await?;
            println!("{}", serde_json::to_string(&discovered)?);
            Ok(())
        }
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
    let (models, _) = common::with_timeout(
        &format!("provider {id:?} model list"),
        list_models_cached(&cfg, id, key, &paths.models_cache_file(), now_unix, refresh),
    )
    .await?;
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
            reasoning_effort: None,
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
/// print the header only. Widths are terminal display widths
/// ([`display_width`]), not byte lengths, so non-ASCII labels align.
fn format_table(header: &[&str], rows: &[Vec<String>]) -> String {
    let mut widths: Vec<usize> = header.iter().map(|cell| display_width(cell)).collect();
    for row in rows {
        for (index, cell) in row.iter().enumerate() {
            if index < widths.len() {
                widths[index] = widths[index].max(display_width(cell));
            }
        }
    }
    let mut out = String::new();
    let mut line = String::new();
    for (index, cell) in header.iter().enumerate() {
        if index > 0 {
            line.push_str("  ");
        }
        line.push_str(&pad_to(cell, widths[index]));
    }
    out.push_str(line.trim_end());
    out.push('\n');
    for row in rows {
        line.clear();
        for (index, cell) in row.iter().enumerate() {
            if index > 0 {
                line.push_str("  ");
            }
            let width = widths.get(index).copied().unwrap_or(display_width(cell));
            line.push_str(&pad_to(cell, width));
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

/// Pad a cell with spaces to a display width (never truncates).
fn pad_to(cell: &str, width: usize) -> String {
    let mut out = String::with_capacity(cell.len() + width);
    out.push_str(cell);
    for _ in display_width(cell)..width {
        out.push(' ');
    }
    out
}

/// Terminal display width of a string: 2 for East-Asian wide/fullwidth
/// characters, 0 for combining marks, 1 for everything else.
///
/// Byte length overcounts multi-byte labels and `chars().count()`
/// undercounts CJK labels (one char, two columns); without a `unicode-width`
/// dependency this heuristic keeps table columns aligned for the scripts we
/// expect (Latin, Cyrillic, CJK). Emoji/ZWJ sequences are out of scope.
fn display_width(text: &str) -> usize {
    text.chars().map(char_width).sum()
}

/// Display width of one character (see [`display_width`]).
fn char_width(ch: char) -> usize {
    let cp = ch as u32;
    if matches!(
        cp,
        0x0300..=0x036F
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x20D0..=0x20FF
            | 0xFE00..=0xFE0F
            | 0xFE20..=0xFE2F
    ) {
        return 0;
    }
    if matches!(
        cp,
        0x1100..=0x115F
            | 0x2329..=0x232A
            | 0x2E80..=0x303E
            | 0x3041..=0x33FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0xA4CF
            | 0xA960..=0xA97C
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE19
            | 0xFE30..=0xFE4F
            | 0xFF00..=0xFF60
            | 0xFFE0..=0xFFE6
    ) {
        return 2;
    }
    1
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

    #[test]
    fn display_width_counts_wide_and_combining() {
        assert_eq!(display_width("openai"), 6);
        // Cyrillic: one column per character.
        assert_eq!(display_width("Модель"), 6);
        // CJK: two columns per character.
        assert_eq!(display_width("日本"), 4);
        // Base letter plus a combining acute: the mark takes no column.
        assert_eq!(display_width("é"), 1);
        assert_eq!(display_width("e"), 1);
    }

    #[test]
    fn table_aligns_non_ascii_labels_by_display_width() {
        let out = format_table(
            &["id", "label"],
            &[
                vec!["a".to_string(), "Модель".to_string()],
                vec!["bb".to_string(), "日本".to_string()],
            ],
        );
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 3);
        // First column pads to display width 2 (all ASCII here, so byte 2);
        // the second column starts at the same column on every line.
        assert_eq!(&lines[0][4..], "label");
        assert_eq!(&lines[1][4..], "Модель");
        assert_eq!(&lines[2][4..], "日本");
        // Trailing padding is trimmed: ragged right edge, aligned left.
        assert_eq!(display_width(lines[0]), 2 + 2 + 5);
        assert_eq!(display_width(lines[1]), 2 + 2 + 6);
        assert_eq!(display_width(lines[2]), 2 + 2 + 4);
    }
}
