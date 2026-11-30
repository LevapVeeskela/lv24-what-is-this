#![forbid(unsafe_code)]

//! Command-line surface for `what-is-this`.
//!
//! The binary takes a global `--config <FILE>` override plus one subcommand.
//! Only `config` exists in Task 12; later tasks add their own subcommands.

use std::path::PathBuf;

use clap::{Parser, Subcommand};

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
        #[arg(long)]
        json: bool,
        /// Files or directories to ask about.
        #[arg(value_name = "PATH", num_args(1..))]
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

/// `providers` subcommand actions.
#[derive(Debug, Subcommand)]
pub enum ProvidersAction {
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
