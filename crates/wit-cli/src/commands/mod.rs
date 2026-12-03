#![forbid(unsafe_code)]

//! Subcommand implementations.

pub mod ask;
mod chat;
pub mod common;
pub mod config;
pub mod context;
pub mod doctor;
pub mod mcp;
pub mod menu;
pub mod open;
mod open_menu;
pub mod providers;
pub mod setup;
pub mod update;

use crate::cli::{Cli, Command};

/// Run the subcommand selected on the command line.
pub async fn dispatch(cli: &Cli) -> wit_core::Result<()> {
    match &cli.command {
        Command::Setup(args) => setup::run(args, cli).await,
        Command::Config { action } => config::run(action, cli).await,
        Command::Context { action } => context::run(action, cli),
        Command::Chat {
            provider,
            model,
            local_tokenizer,
            compact_history,
            paths,
        } => {
            chat::run(
                provider.as_deref(),
                model.as_deref(),
                *local_tokenizer,
                *compact_history,
                paths,
                cli,
            )
            .await
        }
        Command::Providers { action } => providers::run(action, cli).await,
        Command::Doctor { network } => doctor::run(cli, *network).await,
        Command::Mcp { modern } => mcp::run(cli, *modern).await,
        Command::Menu { action } => menu::run(action, cli.config.as_deref()).await,
        Command::Completions { shell } => {
            use clap::CommandFactory as _;
            clap_complete::generate(
                *shell,
                &mut Cli::command(),
                "what-is-this",
                &mut std::io::stdout().lock(),
            );
            Ok(())
        }
        Command::Update(args) => update::run(args, cli).await,
        Command::Open {
            provider,
            settings,
            request_stdin,
            paths,
        } => open::run(provider.as_deref(), *settings, *request_stdin, paths).await,
        Command::Ask {
            question,
            provider,
            model,
            json,
            ndjson,
            relevant,
            content_relevant,
            embedding_provider,
            local_tokenizer,
            paths,
        } => {
            ask::run(
                question,
                provider.as_deref(),
                model.as_deref(),
                if *ndjson {
                    ask::OutputMode::Ndjson
                } else if *json {
                    ask::OutputMode::Json
                } else {
                    ask::OutputMode::Plain
                },
                ask::Options {
                    ranking: if let Some(id) = embedding_provider {
                        ask::Ranking::Semantic(id)
                    } else if *content_relevant {
                        ask::Ranking::Content
                    } else if *relevant {
                        ask::Ranking::Path
                    } else {
                        ask::Ranking::Default
                    },
                    local_tokenizer: *local_tokenizer,
                },
                paths,
                cli,
            )
            .await
        }
    }
}
