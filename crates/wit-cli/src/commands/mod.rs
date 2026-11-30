#![forbid(unsafe_code)]

//! Subcommand implementations.

pub mod common;
pub mod config;

use crate::cli::{Cli, Command};

/// Run the subcommand selected on the command line.
pub async fn dispatch(cli: &Cli) -> wit_core::Result<()> {
    match &cli.command {
        Command::Config { action } => config::run(action, cli).await,
    }
}
