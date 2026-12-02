#![forbid(unsafe_code)]

mod cli;
mod commands;

use clap::Parser;
use wit_core::WitError;

/// Map errors to process exit codes: 0 ok, 2 clap usage (handled by clap
/// itself), 3 config/context/`NoProvider`, 4 secret/provider, 5 no usable
/// context, 1 everything else.
///
/// Context errors are config-class: a path that disappears between the CLI
/// pre-validation and the walk (or any other config-derived context failure)
/// must still exit 3, not the generic 1.
fn exit_code(err: &WitError) -> i32 {
    match err {
        WitError::Config(_) | WitError::Context(_) | WitError::NoProvider => 3,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_codes_keep_the_documented_classes() {
        assert_eq!(exit_code(&WitError::Config("x".into())), 3);
        assert_eq!(exit_code(&WitError::Context("x".into())), 3);
        assert_eq!(exit_code(&WitError::NoProvider), 3);
        assert_eq!(exit_code(&WitError::Secret("x".into())), 4);
        assert_eq!(exit_code(&WitError::Provider("x".into())), 4);
        assert_eq!(exit_code(&WitError::NoUsableContext), 5);
        assert_eq!(exit_code(&WitError::Io(std::io::Error::other("x"))), 1);
    }
}
