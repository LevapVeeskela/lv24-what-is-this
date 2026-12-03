#![forbid(unsafe_code)]

//! Command-line surface for `what-is-this`.
//!
//! The binary takes a global `--config <FILE>` override plus one subcommand:
//! `setup`, `config`, `providers`, `doctor`, `ask`, `open`, `menu`, `mcp` or
//! `context` or `update`.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

/// Global CLI options.
#[derive(Debug, Parser)]
#[command(
    name = "what-is-this",
    version,
    about = "Explain files and selections with an LLM provider"
)]
pub struct Cli {
    /// Use this config file instead of discovery (`WIT_CONFIG_DIR` or platform dirs).
    #[arg(long, global = true, value_name = "FILE")]
    pub config: Option<PathBuf>,

    /// Command to run.
    #[command(subcommand)]
    pub command: Command,
}

/// Top-level subcommands.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Run the provider setup wizard (interactive, or non-interactive with
    /// `--preset` + `--provider`).
    Setup(SetupArgs),
    /// Inspect and modify the user configuration.
    Config {
        /// Config action to run.
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Inspect providers and cached model lists.
    Providers {
        /// Provider action to run.
        #[command(subcommand)]
        action: ProvidersAction,
    },
    /// Check the configuration, keys and (optionally) the network.
    Doctor {
        /// Also check that each provider's model endpoint is reachable.
        #[arg(long)]
        network: bool,
    },
    /// Open files or Settings in the desktop app via a request file.
    Open {
        /// Provider id for the chat (chat mode only).
        #[arg(long, value_name = "ID", conflicts_with = "request_stdin")]
        provider: Option<String>,
        /// Open the Settings view instead of starting a chat.
        #[arg(long, conflicts_with = "request_stdin")]
        settings: bool,
        /// Read a complete `LaunchRequest` JSON document from stdin
        /// (authoritative; conflicts with paths and chat flags).
        #[arg(long, conflicts_with_all = ["provider", "settings", "paths"])]
        request_stdin: bool,
        /// Files or directories to open in the desktop app.
        #[arg(
            value_name = "PATH",
            num_args(0..),
            required_unless_present_any = ["settings", "request_stdin"],
            conflicts_with = "request_stdin"
        )]
        paths: Vec<PathBuf>,
    },
    /// Serve the MCP server over stdio (`wit_ask`, `wit_list_providers`,
    /// `wit_list_models`, `wit_context_preview`).
    Mcp {
        /// Require modern stateless MCP 2026-07-28, rejecting legacy initialize.
        #[arg(long)]
        modern: bool,
    },
    /// Install, inspect or remove the Windows shell-menu integration
    /// (registry fallback verb plus the sparse-MSIX top-level menu).
    Menu {
        /// Menu action to run.
        #[command(subcommand)]
        action: MenuAction,
    },
    /// Ask a question about the selected files or directories.
    Ask {
        /// Question to answer.
        #[arg(short, long, value_name = "QUESTION")]
        question: String,
        /// Provider id (defaults to the configured default provider).
        #[arg(long, value_name = "ID")]
        provider: Option<String>,
        /// Model id (defaults to the provider's model).
        #[arg(long, value_name = "MODEL")]
        model: Option<String>,
        /// Print exactly one JSON object instead of streaming text.
        #[arg(long, conflicts_with = "ndjson")]
        json: bool,
        /// Stream versioned newline-delimited JSON records.
        #[arg(long, conflicts_with = "json")]
        ndjson: bool,
        /// Prefer files whose paths match the question.
        #[arg(long, conflicts_with_all = ["content_relevant", "embedding_provider"])]
        relevant: bool,
        /// Rank by path and bounded local content-prefix matches.
        #[arg(long, conflicts_with_all = ["relevant", "embedding_provider"])]
        content_relevant: bool,
        /// Explicit local keyless embedding provider id; sends bounded candidate text to it.
        #[arg(long, value_name = "ID", conflicts_with_all = ["relevant", "content_relevant"])]
        embedding_provider: Option<String>,
        /// Count the chat prompt via a local single-model llama.cpp-compatible tokenizer.
        #[arg(long)]
        local_tokenizer: bool,
        /// Files or directories to ask about.
        #[arg(value_name = "PATH", num_args(1..), required = true)]
        paths: Vec<PathBuf>,
    },
    /// Run a multi-turn chat over a fixed local context snapshot.
    Chat {
        #[arg(long, value_name = "ID")]
        provider: Option<String>,
        #[arg(long, value_name = "MODEL")]
        model: Option<String>,
        /// Count the projected chat prompt using the local server tokenizer.
        #[arg(long)]
        local_tokenizer: bool,
        /// Fit bounded verbatim excerpts of older complete turns in remaining history budget.
        #[arg(long)]
        compact_history: bool,
        #[arg(value_name = "PATH", num_args(1..), required = true)]
        paths: Vec<PathBuf>,
    },
    /// Inspect context without contacting an LLM or resolving keys.
    Context {
        #[command(subcommand)]
        action: ContextAction,
    },
    /// Generate an offline shell completion script on stdout.
    Completions {
        #[arg(value_enum)]
        shell: clap_complete::Shell,
    },
    /// Check for, apply or roll back a release update.
    Update(UpdateArgs),
}

/// `update` subcommand options.
///
/// Plain `update` and `update --check` report only; `--yes` downloads,
/// verifies and applies; `--rollback` restores the files saved as
/// `*.previous` by the last applied update.
#[derive(Debug, Args)]
pub struct UpdateArgs {
    /// Report the newest release without downloading (the default).
    #[arg(long, conflicts_with_all = ["yes", "rollback"])]
    pub check: bool,
    /// Download, verify and apply the newest release.
    #[arg(long, conflicts_with_all = ["check", "rollback"])]
    pub yes: bool,
    /// Restore the `.previous` files saved by the last applied update.
    #[arg(long, conflicts_with_all = ["check", "yes"])]
    pub rollback: bool,
    /// Release channel (`stable` or `beta`); defaults to `[update] channel`.
    #[arg(long, value_name = "CHANNEL")]
    pub channel: Option<String>,
}

/// `setup` subcommand options.
///
/// Without any flag `setup` runs interactively (preset picker, base-URL
/// prompt, key prompt, model picker). Passing any flag switches to
/// non-interactive mode, which requires `--preset` and `--provider`.
/// `--skip-verify` skips the model-list network check and requires
/// `--model` (a clap usage error, exit 2, otherwise).
#[derive(Debug, Args)]
pub struct SetupArgs {
    /// Built-in preset to configure from (e.g. `openai`, `ollama`, `custom`).
    #[arg(long, value_name = "ID")]
    pub preset: Option<String>,
    /// Provider id to write into the config.
    #[arg(long, value_name = "ID")]
    pub provider: Option<String>,
    /// Model id (defaults to the fetched list choice; required with
    /// `--skip-verify`).
    #[arg(long, value_name = "MODEL")]
    pub model: Option<String>,
    /// Override the preset's base URL (required for the `custom` preset).
    #[arg(long, value_name = "URL")]
    pub base_url: Option<String>,
    /// Record `api_key = "env:VAR"` without touching the keychain.
    #[arg(long, value_name = "VAR", conflicts_with = "api_key_stdin")]
    pub key_env: Option<String>,
    /// Read one line from stdin and store it in the keychain.
    #[arg(long, conflicts_with = "key_env")]
    pub api_key_stdin: bool,
    /// Skip the model-list network check (requires `--model`).
    #[arg(long, requires = "model")]
    pub skip_verify: bool,
    /// Allow plain HTTP to a non-loopback host (trusted private networks
    /// only; prefer HTTPS).
    #[arg(long)]
    pub allow_insecure_http: bool,
    /// Skip writing the secret-free menu cache.
    #[arg(long)]
    pub no_menu: bool,
}

/// Context inspection subcommands.
#[derive(Debug, Subcommand)]
pub enum ContextAction {
    /// Print a JSON context summary (never file bodies).
    Preview {
        /// Use this configured provider's context window and output reserve.
        #[arg(long, value_name = "ID")]
        provider: Option<String>,
        /// Prefer paths that match these question terms.
        #[arg(short, long, value_name = "QUESTION")]
        question: Option<String>,
        /// Include bounded local content-prefix matches in ranking.
        #[arg(long, requires = "question")]
        content_relevant: bool,
        /// Files or directories to preview.
        #[arg(value_name = "PATH", num_args(1..), required = true)]
        paths: Vec<PathBuf>,
    },
}

/// `config` subcommand actions.
#[derive(Debug, Subcommand)]
pub enum ConfigAction {
    /// Print the user config file path.
    Path,
    /// Print the resolved (merged) config as TOML.
    Show,
    /// Print a single dotted key (`context.max_files`, `providers.openai.model`).
    Get {
        /// Dotted config key.
        key: String,
    },
    /// Set a dotted key in the user config file.
    Set {
        /// Dotted config key.
        key: String,
        /// New value (parsed as a TOML scalar when possible, else a string).
        #[arg(allow_hyphen_values = true, value_name = "VALUE")]
        value: String,
    },
    /// Validate the resolved config.
    Validate,
    /// Open the user config file in `$VISUAL`/`$EDITOR` (`notepad.exe` on Windows).
    Edit,
}

/// `menu` subcommand actions (Windows shell-menu integration).
#[derive(Debug, Subcommand)]
pub enum MenuAction {
    /// Write the registry fallback verb and register the sparse-MSIX
    /// top-level menu. `--dev` selects the loose `-Register` dev path
    /// (Developer Mode required); without `--dev` only `--no-top-level`
    /// (registry fallback) is available in this build.
    Install {
        /// Use the loose `-Register` dev path (requires Developer Mode).
        #[arg(long)]
        dev: bool,
        /// External-location dir holding `WhatIsThis.exe`,
        /// `what-is-this.exe` and `WhatIsThis.Menu.dll` (default: the
        /// directory holding the running CLI).
        #[arg(long, value_name = "DIR")]
        external_dir: Option<PathBuf>,
        /// Manifest to register (default: discovered next to the external
        /// dir or under `packaging/windows/msix`).
        #[arg(long, value_name = "FILE")]
        manifest: Option<PathBuf>,
        /// Registry fallback verb only; skip the sparse-MSIX package.
        #[arg(long)]
        no_top_level: bool,
    },
    /// Print the shell-menu status (`installed`, `top-level`, `fallback`,
    /// `cache`, `gui`).
    Status,
    /// Remove the package, the registry verbs and the menu cache.
    Uninstall,
}

/// `providers` subcommand actions.
#[derive(Debug, Subcommand)]
pub enum ProvidersAction {
    /// Probe the fixed local provider presets without keys or configuration.
    Discover,
    /// List configured providers and their key state (never prints secrets).
    List,
    /// Print cached model ids for a provider (`--refresh` refetches).
    Models {
        /// Provider id.
        id: String,
        /// Ignore the cache and refetch from the network.
        #[arg(long)]
        refresh: bool,
    },
    /// Check that a provider is reachable (`--chat` sends a test prompt).
    Test {
        /// Provider id.
        id: String,
        /// Send `Reply with exactly: OK` and print the answer.
        #[arg(long)]
        chat: bool,
    },
}
