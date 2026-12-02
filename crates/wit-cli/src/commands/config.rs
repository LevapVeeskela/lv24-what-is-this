#![forbid(unsafe_code)]

//! The `config` subcommand: `path|show|get|set|validate|edit`.
//!
//! Notes on the contract (Task 12 brief + advisor rulings):
//!
//! - `path` never loads or validates the config, so it works on broken setups.
//! - `show`/`get` print the merged config without validating, so a broken
//!   config (e.g. a dangling `default_provider`) can still be inspected
//!   (TOML parse errors still fail); `set`/`validate` validate, and `get`
//!   prints scalars unquoted (strings without quotes) and tables/arrays as
//!   a TOML fragment, with no extra lines on stdout. `show` additionally
//!   prints a sanitized `# project overlay: <path>` comment when a project
//!   file was merged in, so the user can see why a value differs.
//! - `set` edits the user file with `toml_edit` (comments and formatting are
//!   preserved), parses the value as a TOML scalar when possible and falls
//!   back to a quoted string, validates before writing, and writes atomically.
//!   When a project overlay is in effect the merged config is re-verified
//!   after the write and rolled back on failure (the overlay merge lives in
//!   `wit-core`, so the true merged result can only be observed post-write);
//!   on success a warning says the overlay may shadow the edited key, but
//!   only for keys the overlay schema can actually carry. A serialized
//!   result larger than `wit_core::config::MAX_CONFIG_BYTES` is rejected
//!   before `atomic_write`, so the tool never writes a config its own
//!   loader would refuse.
//! - After a successful write the secret-free menu cache is refreshed
//!   from the freshly reloaded merged config (`wit_core::menu`),
//!   so project overlays are reflected; a cache failure warns on stderr
//!   instead of failing the command.
//! - `edit` is best-effort and prints nothing on success.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use serde_json::Value as Json;
use toml_edit::{Array, DocumentMut, InlineTable, Item, Table, Value};
use wit_core::{Config, WitError};

use super::common;
use crate::cli::{Cli, ConfigAction};

/// Run a `config` action.
pub async fn run(action: &ConfigAction, cli: &Cli) -> wit_core::Result<()> {
    match action {
        ConfigAction::Path => cmd_path(cli),
        ConfigAction::Show => cmd_show(cli),
        ConfigAction::Get { key } => cmd_get(cli, key),
        ConfigAction::Set { key, value } => cmd_set(cli, key, value),
        ConfigAction::Validate => cmd_validate(cli),
        ConfigAction::Edit => cmd_edit(cli).await,
    }
}

/// Print the user config file path; never loads or validates.
fn cmd_path(cli: &Cli) -> wit_core::Result<()> {
    let paths = common::paths_for(cli)?;
    println!("{}", paths.config_file().display());
    Ok(())
}

/// Print the resolved (merged) config as TOML, without validating so a
/// broken config can still be inspected (parse errors still fail).
///
/// When a project overlay was applied, a sanitized TOML comment naming it
/// is printed first: the merged values alone cannot explain why a provider
/// or context setting differs from the user file.
fn cmd_show(cli: &Cli) -> wit_core::Result<()> {
    let (_, loaded) = common::load_config(cli)?;
    if let Some(path) = &loaded.project_path {
        println!("# project overlay: {}", common::path_on_one_line(path));
    }
    let json = serde_json::to_value(&loaded.config)?;
    let doc = json_to_doc(&json)?;
    print!("{doc}");
    Ok(())
}

/// Print one dotted key without validating, so a broken config can still be
/// inspected: scalars unquoted, tables/arrays as a TOML fragment.
fn cmd_get(cli: &Cli, key: &str) -> wit_core::Result<()> {
    let (_, loaded) = common::load_config(cli)?;
    let json = serde_json::to_value(&loaded.config)?;
    let target = lookup_key(&json, key)?;
    match target {
        Json::Null => Err(WitError::Config(format!("config key {key:?} is not set"))),
        Json::String(text) => {
            println!("{text}");
            Ok(())
        }
        Json::Number(_) | Json::Bool(_) => {
            println!("{target}");
            Ok(())
        }
        Json::Array(_) | Json::Object(_) => {
            println!("{}", json_to_item(target).to_string().trim_end());
            Ok(())
        }
    }
}

/// Set a dotted key in the user config file.
fn cmd_set(cli: &Cli, key: &str, value: &str) -> wit_core::Result<()> {
    let (paths, _) = common::load_config(cli)?;
    let user_path = paths.config_file();
    let existed = user_path.is_file();
    let raw = read_user_file(&user_path)?;
    let mut doc: DocumentMut = raw
        .parse()
        .map_err(|e| WitError::Config(format!("failed to parse {}: {e}", user_path.display())))?;
    let parts: Vec<&str> = key.split('.').collect();
    if parts.iter().any(|segment| segment.is_empty()) {
        return Err(WitError::Config(format!(
            "invalid config key {key:?}: use dotted paths like context.max_files"
        )));
    }
    insert_dotted(doc.as_table_mut(), key, &parts, parse_set_value(value))?;
    let edited_json = item_to_json(&Item::Table(doc.as_table().clone()));
    // Format-preserving minimal write when the edited file stands alone;
    // otherwise complete only the edited top-level section from defaults
    // (fresh/minimal files) and write the document, preserving the rest of
    // the file (comments, formatting, other tables).
    let standalone_valid = serde_json::from_value::<Config>(edited_json.clone())
        .is_ok_and(|cfg| cfg.validate().is_ok());
    let bytes_to_write: Vec<u8> = if standalone_valid {
        doc.to_string().into_bytes()
    } else {
        complete_section(&mut doc, parts[0])?;
        let completed_json = item_to_json(&Item::Table(doc.as_table().clone()));
        let candidate: Config = serde_json::from_value(completed_json).map_err(|e| {
            WitError::Config(format!("invalid config in {}: {e}", user_path.display()))
        })?;
        candidate.validate()?;
        doc.to_string().into_bytes()
    };
    // Refuse to write a config the capped loader would then reject: the
    // user would be locked out of every command until a manual edit. The
    // check runs before `atomic_write`, so a rejected edit never touches
    // the file.
    if bytes_to_write.len() > wit_core::config::MAX_CONFIG_BYTES {
        return Err(WitError::Config(format!(
            "refusing to write {}: {} bytes exceeds the {} byte config limit",
            user_path.display(),
            bytes_to_write.len(),
            wit_core::config::MAX_CONFIG_BYTES
        )));
    }
    let previous = existed.then(|| raw.into_bytes());
    atomic_write(&user_path, &bytes_to_write)?;
    // Reload the merged config once: verify it when a project overlay is in
    // effect (rolling back when the merge turns invalid), then refresh the
    // secret-free menu cache from the same merged value.
    let cwd = std::env::current_dir()
        .map_err(|e| WitError::Config(format!("cannot determine working directory: {e}")))?;
    let merged = Config::load(&paths, &cwd)?;
    // With a project overlay in effect, verify the merged result and roll
    // back when the merge turns invalid (e.g. the overlay overrides the key).
    if merged.project_path.is_some()
        && let Err(err) = merged.config.validate()
    {
        match previous {
            Some(bytes) => {
                let _ = atomic_write(&user_path, &bytes);
            }
            None => {
                let _ = fs::remove_file(&user_path);
            }
        }
        return Err(err);
    }
    // The overlay wins over the user file, but only keys the overlay schema
    // can carry can actually be shadowed. Warn (exit stays 0) instead of
    // silently reporting success; stay quiet for user-only keys (`ui.*`,
    // `menu.*`, `update.*`, provider endpoints/keys).
    if overlay_can_shadow(key)
        && let Some(overlay) = &merged.project_path
    {
        eprintln!(
            "warn: project overlay {} may shadow the edited key {key}",
            common::path_on_one_line(overlay)
        );
    }
    // Refresh the secret-free menu cache from the freshly reloaded
    // merged config, so project overlays are reflected. A stale cache is
    // worse than a warning, so a cache failure warns instead of failing.
    if let Err(err) = wit_core::menu::write_menu_cache(
        &paths,
        &merged.config,
        &common::key_presence(&merged.config),
    ) {
        eprintln!("warn: could not refresh the menu cache: {err}");
    }
    Ok(())
}

/// True when a project overlay can shadow `key`.
///
/// The overlay schema carries only `default_provider`, `[context]`, and
/// `[providers.<id>]` `label`/`model`/`context_window`/`max_output_tokens`.
/// Everything else (`ui.*`, `menu.*`, `update.*`, provider endpoints, keys
/// and headers, `version`, ...) is user-layer only, so editing it cannot be
/// shadowed by a project file.
fn overlay_can_shadow(key: &str) -> bool {
    if key == "default_provider" {
        return true;
    }
    if let Some(rest) = key.strip_prefix("context.") {
        return !rest.is_empty();
    }
    let mut segments = key.split('.');
    let (Some("providers"), Some(_id), Some(field)) =
        (segments.next(), segments.next(), segments.next())
    else {
        return false;
    };
    segments.next().is_none()
        && matches!(
            field,
            "label" | "model" | "context_window" | "max_output_tokens"
        )
}

/// Validate the resolved config.
fn cmd_validate(cli: &Cli) -> wit_core::Result<()> {
    let (paths, loaded) = common::load_config(cli)?;
    loaded.config.validate()?;
    println!("config is valid: {}", paths.config_file().display());
    Ok(())
}

/// Open the user config file in `$VISUAL`/`$EDITOR` (`notepad.exe` on Windows).
async fn cmd_edit(cli: &Cli) -> wit_core::Result<()> {
    let paths = common::paths_for(cli)?;
    let file = paths.config_file();
    if let Some(parent) = file.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| WitError::Config(format!("cannot create {}: {e}", parent.display())))?;
    }
    let editor = find_editor().ok_or_else(|| {
        WitError::Config("no editor configured: set VISUAL or EDITOR".to_string())
    })?;
    let (program, args) = split_editor(&editor);
    let status = tokio::process::Command::new(program)
        .args(args)
        .arg(&file)
        .status()
        .await?;
    if !status.success() {
        return Err(WitError::Config(format!(
            "editor exited with status {status}"
        )));
    }
    Ok(())
}

/// First non-empty `$VISUAL`/`$EDITOR`, else `notepad.exe` on Windows.
fn find_editor() -> Option<String> {
    for name in ["VISUAL", "EDITOR"] {
        if let Ok(value) = std::env::var(name)
            && !value.trim().is_empty()
        {
            return Some(value);
        }
    }
    #[cfg(windows)]
    {
        Some("notepad.exe".to_string())
    }
    #[cfg(not(windows))]
    {
        return None;
    }
}

/// Split an editor command into program plus leading args.
fn split_editor(editor: &str) -> (String, Vec<String>) {
    let mut words = editor.split_whitespace();
    let program = words.next().unwrap_or(editor).to_string();
    let args: Vec<String> = words.map(ToString::to_string).collect();
    (program, args)
}

/// Read the user file; a missing file means "start from defaults".
fn read_user_file(path: &Path) -> wit_core::Result<String> {
    match fs::read_to_string(path) {
        Ok(raw) => Ok(raw),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(WitError::Config(format!(
            "cannot read {}: {e}",
            path.display()
        ))),
    }
}

/// Parse a `set` value: a TOML integer, float, bool or quoted string when
/// the text round-trips exactly as one, otherwise a plain (quoted on write)
/// string. Datetimes are deliberately excluded: no config field is a
/// datetime, and a bare `2026-11-30` written as a datetime literal would
/// parse for validation yet fail to load as a string field afterwards.
fn parse_set_value(raw: &str) -> Value {
    let trimmed = raw.trim();
    if !trimmed.is_empty()
        && let Ok(parsed) = trimmed.parse::<Value>()
        && (parsed.is_integer() || parsed.is_float() || parsed.is_bool() || parsed.is_str())
        && parsed.to_string() == trimmed
    {
        return parsed;
    }
    Value::from(raw.to_string())
}

/// Insert `value` at a dotted path, creating intermediate tables as needed.
fn insert_dotted(
    table: &mut Table,
    full_key: &str,
    parts: &[&str],
    value: Value,
) -> wit_core::Result<()> {
    let (&head, tail) = parts.split_first().expect("non-empty key parts");
    if tail.is_empty() {
        table.insert(head, Item::Value(value));
        return Ok(());
    }
    let slot = table.entry(head).or_insert(Item::Table(Table::new()));
    match slot {
        Item::Table(inner) => insert_dotted(inner, full_key, tail, value),
        _ => Err(WitError::Config(format!(
            "cannot set {full_key:?}: {head:?} is not a table"
        ))),
    }
}

/// Complete only the edited top-level `section` in `doc` from defaults.
///
/// Whole missing tables are filled with [`Default`]; fields inside a present
/// table are required, so a partial section (e.g. a lone
/// `context.max_files` in a fresh file) cannot stand alone. Filling just
/// the edited section keeps the rest of the file (comments, formatting,
/// other tables) untouched, unlike regenerating the whole document.
fn complete_section(doc: &mut DocumentMut, section: &str) -> wit_core::Result<()> {
    let defaults_json = serde_json::to_value(Config::default())?;
    let Json::Object(defaults_map) = &defaults_json else {
        return Err(WitError::Config(
            "internal error: config defaults are not a table".to_string(),
        ));
    };
    let Some(default_section) = defaults_map.get(section) else {
        return Ok(()); // Unknown top-level key: validation below reports it.
    };
    if !default_section.is_object() {
        return Ok(()); // Scalars/options (`version`, `default_provider`): nothing to fill.
    }
    let edited_json = item_to_json(&Item::Table(doc.as_table().clone()));
    let edited_section = edited_json.get(section).cloned().unwrap_or(Json::Null);
    if !edited_section.is_object() {
        return Ok(()); // Non-table overlay (e.g. `context = 5`): validation rejects it.
    }
    let merged = deep_merge(default_section.clone(), edited_section);
    let Json::Object(merged_map) = &merged else {
        return Ok(());
    };
    let slot = doc
        .as_table_mut()
        .entry(section)
        .or_insert(Item::Table(Table::new()));
    let Item::Table(table) = slot else {
        return Ok(());
    };
    complete_table(table, merged_map);
    Ok(())
}

/// Fill keys missing from `table` with their already-merged defaults,
/// recursing into nested tables; present user values (and their
/// formatting) always win.
fn complete_table(table: &mut Table, merged: &serde_json::Map<String, Json>) {
    for (key, value) in merged {
        match table.get_mut(key) {
            None => {
                table.insert(key, json_to_item_block(value));
            }
            Some(Item::Table(inner)) => {
                if let Json::Object(nested) = value {
                    complete_table(inner, nested);
                }
            }
            Some(_) => {}
        }
    }
}

/// Deep-merge `overlay` over `base`: objects recurse, everything else
/// (including arrays) is replaced by the overlay value.
fn deep_merge(base: Json, overlay: Json) -> Json {
    match (base, overlay) {
        (Json::Object(mut base_map), Json::Object(overlay_map)) => {
            for (key, value) in overlay_map {
                let merged = match base_map.remove(&key) {
                    Some(existing) => deep_merge(existing, value),
                    None => value,
                };
                base_map.insert(key, merged);
            }
            Json::Object(base_map)
        }
        (_, overlay) => overlay,
    }
}

/// Write atomically: unique temp file in the target dir, then rename.
pub(super) fn atomic_write(path: &Path, content: &[u8]) -> wit_core::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| WitError::Config(format!("cannot create {}: {e}", parent.display())))?;
    }
    let pid = std::process::id();
    let mut last_err = String::new();
    for attempt in 0..100u32 {
        let tmp = path.with_extension(format!("tmp.{pid}.{attempt}"));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
        {
            Ok(mut file) => {
                let result = (|| {
                    use std::io::Write as _;
                    file.write_all(content).map_err(|e| {
                        WitError::Config(format!("cannot write {}: {e}", path.display()))
                    })?;
                    drop(file);
                    fs::rename(&tmp, path).map_err(|e| {
                        WitError::Config(format!("cannot write {}: {e}", path.display()))
                    })?;
                    Ok(())
                })();
                if result.is_err() {
                    let _ = fs::remove_file(&tmp);
                }
                return result;
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                last_err = e.to_string();
            }
            Err(e) => {
                return Err(WitError::Config(format!(
                    "cannot write {}: {e}",
                    path.display()
                )));
            }
        }
    }
    Err(WitError::Config(format!(
        "cannot write {}: {last_err}",
        path.display()
    )))
}

/// Walk a dotted key through a JSON object; missing keys and descents
/// through non-tables are config errors.
fn lookup_key<'v>(root: &'v Json, key: &str) -> wit_core::Result<&'v Json> {
    let mut current = root;
    for segment in key.split('.') {
        if segment.is_empty() {
            return Err(WitError::Config(format!(
                "invalid config key {key:?}: use dotted paths like context.max_files"
            )));
        }
        match current {
            Json::Object(map) => {
                current = map
                    .get(segment)
                    .ok_or_else(|| WitError::Config(format!("unknown config key {key:?}")))?;
            }
            _ => {
                return Err(WitError::Config(format!("unknown config key {key:?}")));
            }
        }
    }
    Ok(current)
}

/// Build a TOML document from a JSON object (used by `show`).
///
/// Block tables at every level so the output is readable multi-line TOML;
/// nulls (unset optionals) are omitted, mirroring TOML serialization.
fn json_to_doc(value: &Json) -> wit_core::Result<DocumentMut> {
    let Json::Object(map) = value else {
        return Err(WitError::Config(
            "internal error: config root is not a table".to_string(),
        ));
    };
    let mut doc = DocumentMut::new();
    for (key, item) in map {
        if !item.is_null() {
            doc.as_table_mut().insert(key, json_to_item_block(item));
        }
    }
    Ok(doc)
}

/// Convert JSON to a block-table item tree (objects become [`Table`]s).
fn json_to_item_block(value: &Json) -> Item {
    match value {
        Json::Object(map) => {
            let mut table = Table::new();
            for (key, item) in map {
                if !item.is_null() {
                    table.insert(key, json_to_item_block(item));
                }
            }
            Item::Table(table)
        }
        Json::Array(items) => {
            let mut array = Array::new();
            for item in items {
                array.push(json_to_value(item));
            }
            Item::Value(Value::Array(array))
        }
        Json::Null => Item::None,
        Json::Bool(flag) => Item::Value(Value::from(*flag)),
        Json::Number(number) => Item::Value(number_to_toml(number)),
        Json::String(text) => Item::Value(Value::from(text.clone())),
    }
}

/// Convert JSON to a `toml_edit` value for inline positions: objects become
/// inline tables (TOML arrays cannot nest block tables).
fn json_to_value(value: &Json) -> Value {
    match json_to_item_inline(value) {
        Item::Value(value) => value,
        Item::Table(_) | Item::ArrayOfTables(_) => Value::from(String::new()),
        Item::None => Value::from(String::new()),
    }
}

/// Convert JSON to an item where objects are inline tables.
///
/// Used for `get` fragments and inside arrays.
fn json_to_item_inline(value: &Json) -> Item {
    match value {
        Json::Object(map) => {
            let mut table = InlineTable::new();
            for (key, item) in map {
                if !item.is_null() {
                    table.insert(key, json_to_value(item));
                }
            }
            Item::Value(Value::InlineTable(table))
        }
        Json::Array(items) => {
            let mut array = Array::new();
            for item in items {
                array.push(json_to_value(item));
            }
            Item::Value(Value::Array(array))
        }
        Json::Null => Item::None,
        Json::Bool(flag) => Item::Value(Value::from(*flag)),
        Json::Number(number) => Item::Value(number_to_toml(number)),
        Json::String(text) => Item::Value(Value::from(text.clone())),
    }
}

/// Convert a JSON value to a fragment item for `get` output.
fn json_to_item(value: &Json) -> Item {
    json_to_item_inline(value)
}

/// Convert a JSON number to a TOML number.
fn number_to_toml(number: &serde_json::Number) -> Value {
    if let Some(int) = number.as_i64() {
        Value::from(int)
    } else if let Some(uint) = number.as_u64() {
        i64::try_from(uint)
            .map(Value::from)
            .unwrap_or_else(|_| Value::from(uint as f64))
    } else if let Some(float) = number.as_f64() {
        Value::from(float)
    } else {
        Value::from(0i64)
    }
}

/// Convert a `toml_edit` item back to JSON (used for pre-write validation).
fn item_to_json(item: &Item) -> Json {
    match item {
        Item::None => Json::Null,
        Item::Value(value) => scalar_to_json(value),
        Item::Table(table) => {
            let mut map = serde_json::Map::new();
            for (key, member) in table.iter() {
                let json = item_to_json(member);
                if !json.is_null() {
                    map.insert(key.to_string(), json);
                }
            }
            Json::Object(map)
        }
        Item::ArrayOfTables(tables) => Json::Array(
            tables
                .iter()
                .map(|table| {
                    let mut map = serde_json::Map::new();
                    for (key, member) in table.iter() {
                        let json = item_to_json(member);
                        if !json.is_null() {
                            map.insert(key.to_string(), json);
                        }
                    }
                    Json::Object(map)
                })
                .collect(),
        ),
    }
}

/// Convert a `toml_edit` scalar (or nested array/inline table) to JSON.
fn scalar_to_json(value: &Value) -> Json {
    if let Some(text) = value.as_str() {
        Json::String(text.to_string())
    } else if let Some(int) = value.as_integer() {
        Json::Number(int.into())
    } else if let Some(float) = value.as_float() {
        Json::Number(
            serde_json::Number::from_f64(float).unwrap_or_else(|| serde_json::Number::from(0i64)),
        )
    } else if let Some(flag) = value.as_bool() {
        Json::Bool(flag)
    } else if value.as_datetime().is_some() {
        // No config field is a datetime; keep the text so a type mismatch
        // surfaces as a validation error rather than a conversion error.
        Json::String(value.to_string())
    } else if let Some(array) = value.as_array() {
        Json::Array(array.iter().map(scalar_to_json).collect())
    } else if let Some(table) = value.as_inline_table() {
        let mut map = serde_json::Map::new();
        for (key, member) in table.iter() {
            let json = scalar_to_json(member);
            if !json.is_null() {
                map.insert(key.to_string(), json);
            }
        }
        Json::Object(map)
    } else {
        Json::Null
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use wit_core::{ApiKeySource, ProviderConfig, ProviderKind};

    use super::*;

    fn valid_provider() -> ProviderConfig {
        ProviderConfig {
            kind: ProviderKind::OpenAiCompat,
            label: "OpenAI".to_string(),
            base_url: "https://api.openai.com/v1".to_string(),
            model: "gpt-4o".to_string(),
            api_key: ApiKeySource::None,
            context_window: None,
            max_output_tokens: 4096,
            allow_insecure_http: false,
            headers: BTreeMap::new(),
        }
    }

    #[test]
    fn set_value_parsing_prefers_scalars() {
        assert_eq!(parse_set_value("7").as_integer(), Some(7));
        assert_eq!(parse_set_value("true").as_bool(), Some(true));
        assert_eq!(parse_set_value("1.5").as_float(), Some(1.5));
        assert_eq!(parse_set_value("hello world").as_str(), Some("hello world"));
        assert_eq!(parse_set_value("\"quoted\"").as_str(), Some("quoted"));
        // Trailing garbage must not be silently dropped to a scalar.
        assert_eq!(parse_set_value("7 abc").as_str(), Some("7 abc"));
        // Non-scalars become quoted strings, never TOML composites.
        assert_eq!(parse_set_value("[1, 2]").as_str(), Some("[1, 2]"));
        // Strings with spaces are quoted on write.
        assert_eq!(parse_set_value("a b").to_string(), "\"a b\"");
    }

    #[test]
    fn date_like_values_parse_as_strings_and_load() {
        for raw in [
            "2026-11-30",
            "2026-11-30T12:00:00Z",
            "2026-11-30T12:00:00+03:00",
        ] {
            let value = parse_set_value(raw);
            assert_eq!(value.as_str(), Some(raw), "{raw}");
            assert!(!value.is_datetime(), "{raw} must not be a datetime");
        }
        // A date-like model written via `set` stays a quoted string in
        // TOML, so the file loads back as a string field instead of
        // bricking on a datetime literal.
        let mut cfg = Config::default();
        cfg.providers.insert("openai".to_string(), valid_provider());
        cfg.default_provider = Some("openai".to_string());
        let json = serde_json::to_value(&cfg).expect("config serializes");
        let mut doc = json_to_doc(&json).expect("doc renders");
        insert_dotted(
            doc.as_table_mut(),
            "providers.openai.model",
            &["providers", "openai", "model"],
            parse_set_value("2026-11-30"),
        )
        .expect("insert works");
        let rendered = doc.to_string();
        assert!(
            rendered.contains(r#"model = "2026-11-30""#),
            "date-like model must be quoted, got:\n{rendered}"
        );
        let reparsed: DocumentMut = rendered.parse().expect("rendered output is TOML");
        assert_eq!(
            reparsed["providers"]["openai"]["model"].as_str(),
            Some("2026-11-30"),
            "{rendered}"
        );
        assert!(
            reparsed["providers"]["openai"]["model"]
                .as_datetime()
                .is_none(),
            "{rendered}"
        );
        let back: Config =
            serde_json::from_value(item_to_json(&Item::Table(reparsed.as_table().clone())))
                .expect("edited config parses");
        back.validate().expect("edited config validates");
        assert_eq!(back.providers["openai"].model, "2026-11-30");
    }

    #[test]
    fn dotted_insert_creates_tables_and_rejects_non_tables() {
        let mut doc = "".parse::<DocumentMut>().expect("empty doc parses");
        insert_dotted(
            doc.as_table_mut(),
            "context.max_files",
            &["context", "max_files"],
            parse_set_value("7"),
        )
        .expect("insert works");
        let rendered = doc.to_string();
        assert!(rendered.contains("max_files = 7"), "{rendered}");

        insert_dotted(
            doc.as_table_mut(),
            "providers.openai.model",
            &["providers", "openai", "model"],
            parse_set_value("gpt-x"),
        )
        .expect("nested insert works");
        let rendered = doc.to_string();
        assert!(rendered.contains("gpt-x"), "{rendered}");

        let err = insert_dotted(
            doc.as_table_mut(),
            "context.max_files.deeper",
            &["context", "max_files", "deeper"],
            parse_set_value("1"),
        )
        .expect_err("descending into a scalar must fail");
        assert!(err.to_string().contains("is not a table"), "{err}");
    }

    #[test]
    fn overlay_shadow_warning_is_limited_to_overlay_keys() {
        for key in [
            "default_provider",
            "context.max_files",
            "context.max_context_tokens",
            "providers.openai.label",
            "providers.openai.model",
            "providers.openai.context_window",
            "providers.openai.max_output_tokens",
        ] {
            assert!(overlay_can_shadow(key), "{key} must be shadowable");
        }
        for key in [
            "ui.theme",
            "ui.locale",
            "menu.enabled",
            "update.channel",
            "providers.openai.base_url",
            "providers.openai.api_key",
            "providers.openai.kind",
            "providers.openai.headers",
            "providers.openai.model.extra",
            "version",
            "context",
            "default_provider.extra",
        ] {
            assert!(!overlay_can_shadow(key), "{key} must not warn");
        }
    }

    #[test]
    fn invalid_keys_are_rejected() {
        let json = Json::Object(serde_json::Map::new());
        assert!(lookup_key(&json, "").is_err());
        assert!(lookup_key(&json, "a..b").is_err());
        assert!(lookup_key(&json, "missing").is_err());
    }

    #[test]
    fn show_rendering_contains_providers_and_defaults() {
        let mut cfg = Config::default();
        cfg.providers.insert("openai".to_string(), valid_provider());
        cfg.default_provider = Some("openai".to_string());
        let json = serde_json::to_value(&cfg).expect("config serializes");
        let doc = json_to_doc(&json).expect("doc renders");
        let rendered = doc.to_string();
        assert!(rendered.contains("openai"), "{rendered}");
        assert!(rendered.contains("max_files = 500"), "{rendered}");
        assert!(rendered.contains("default_provider"), "{rendered}");
    }

    #[test]
    fn edited_doc_round_trips_through_validation() {
        let mut cfg = Config::default();
        cfg.providers.insert("openai".to_string(), valid_provider());
        cfg.default_provider = Some("openai".to_string());
        let json = serde_json::to_value(&cfg).expect("config serializes");
        let back = item_to_json(&json_to_item(&json));
        let restored: Config = serde_json::from_value(back).expect("round trip parses");
        assert_eq!(restored, cfg);
        restored.validate().expect("round trip validates");
    }

    #[test]
    fn set_on_empty_doc_completes_with_defaults() {
        let mut doc = "".parse::<DocumentMut>().expect("empty doc parses");
        insert_dotted(
            doc.as_table_mut(),
            "context.max_files",
            &["context", "max_files"],
            parse_set_value("7"),
        )
        .expect("insert works");
        let edited = item_to_json(&Item::Table(doc.as_table().clone()));
        // A lone partial table cannot stand alone ...
        assert!(serde_json::from_value::<Config>(edited.clone()).is_err());
        // ... but completes cleanly over defaults.
        let merged = deep_merge(
            serde_json::to_value(Config::default()).expect("defaults serialize"),
            edited,
        );
        let cfg: Config = serde_json::from_value(merged).expect("merged parses");
        assert_eq!(cfg.context.max_files, 7);
        cfg.validate().expect("merged validates");
        // And the rendered completion parses as TOML with the value typed.
        let completed = json_to_doc(&serde_json::to_value(&cfg).expect("round trip"))
            .expect("renders")
            .to_string();
        let reparsed: DocumentMut = completed.parse().expect("completed output is TOML");
        assert_eq!(
            reparsed["context"]["max_files"].as_integer(),
            Some(7),
            "{completed}"
        );
    }

    #[test]
    fn set_completion_is_section_scoped() {
        let raw = "# keep me\n[ui]\nlocale = \"ru\"\ntheme = \"dark\"\n";
        let mut doc: DocumentMut = raw.parse().expect("fixture parses");
        insert_dotted(
            doc.as_table_mut(),
            "context.max_files",
            &["context", "max_files"],
            parse_set_value("7"),
        )
        .expect("insert works");
        // A lone partial table cannot stand alone ...
        let edited = item_to_json(&Item::Table(doc.as_table().clone()));
        assert!(serde_json::from_value::<Config>(edited).is_err());
        // ... but section-scoped completion fixes just that section.
        complete_section(&mut doc, "context").expect("completion works");
        let rendered = doc.to_string();
        assert!(rendered.contains("# keep me"), "{rendered}");
        assert!(rendered.contains("locale = \"ru\""), "{rendered}");
        assert!(rendered.contains("theme = \"dark\""), "{rendered}");
        let reparsed: DocumentMut = rendered.parse().expect("completed output is TOML");
        assert_eq!(
            reparsed["context"]["max_files"].as_integer(),
            Some(7),
            "{rendered}"
        );
        let cfg: Config =
            serde_json::from_value(item_to_json(&Item::Table(reparsed.as_table().clone())))
                .expect("completed config parses");
        assert_eq!(cfg.context.max_files, 7);
        assert_eq!(cfg.ui.locale, "ru");
        assert_eq!(cfg.ui.theme, "dark");
        cfg.validate().expect("completed config validates");
    }
}
