#![forbid(unsafe_code)]

mod cli;
mod commands;

use clap::Parser;
use wit_core::WitError;

/// Map errors to process exit codes: 0 ok, 2 clap usage (handled by clap
/// itself), 3 config/`NoProvider`, 4 secret/provider, 5 no usable context,
/// 1 everything else.
fn exit_code(err: &WitError) -> i32 {
    match err {
        WitError::Config(_) | WitError::NoProvider => 3,
        WitError::Secret(_) | WitError::Provider(_) => 4,
        WitError::NoUsableContext => 5,
        _ => 1,
    }
}

#[tokio::main]
async fn main() {
    let cli = cli::Cli::parse();
    // Daily notify-only update check: at most one lookup per 24 h, bounded by
    // 3 s, never for `mcp`/`update`/`menu`/`open`, and never affecting the
    // exit code or stdout.
    if commands::update::should_run_daily_check(&cli.command) {
        commands::update::maybe_notify(&cli).await;
    }
    if let Err(err) = commands::dispatch(&cli).await {
        eprintln!("error: {err}");
        std::process::exit(exit_code(&err));
    }
}
