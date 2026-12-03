#![forbid(unsafe_code)]

//! `what-is-this-mcp`: standalone MCP server over stdio.
//!
//! Serves the same server as `what-is-this mcp`. Accepts an optional
//! `--config <FILE>` override (otherwise `WIT_CONFIG_DIR` or platform
//! discovery); stdout carries only JSON-RPC, diagnostics go to stderr.

use std::env;
use std::path::PathBuf;

use wit_core::{AppPaths, Config};
use wit_mcp::{AppContext, run};

/// Parse `--config <FILE>` / `--config=<FILE>` (plus `-h`/`--help`) with
/// std-only parsing: this binary deliberately avoids a `clap` dependency.
fn config_file_arg(args: &[String]) -> anyhow::Result<(Option<PathBuf>, bool)> {
    const USAGE: &str =
        "usage: what-is-this-mcp [--config <FILE>] [--modern] or --searxng <SEARCH_URL>";
    let mut out = None;
    let mut modern = false;
    let mut iter = args.iter().skip(1);
    while let Some(arg) = iter.next() {
        if arg == "--config" {
            let value = iter
                .next()
                .ok_or_else(|| anyhow::anyhow!("--config requires a FILE argument ({USAGE})"))?;
            out = Some(PathBuf::from(value));
        } else if let Some(value) = arg.strip_prefix("--config=") {
            if value.is_empty() {
                return Err(anyhow::anyhow!(
                    "--config requires a FILE argument ({USAGE})"
                ));
            }
            out = Some(PathBuf::from(value));
        } else if arg == "--modern" {
            if modern {
                return Err(anyhow::anyhow!("duplicate --modern"));
            }
            modern = true;
        } else if arg == "--help" || arg == "-h" {
            eprintln!("{USAGE}");
            std::process::exit(0);
        } else {
            return Err(anyhow::anyhow!("unexpected argument {arg:?} ({USAGE})"));
        }
    }
    Ok((out, modern))
}

#[tokio::main]
async fn main() {
    if let Err(err) = real_main().await {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}

async fn real_main() -> anyhow::Result<()> {
    let args = env::args().collect::<Vec<_>>();
    if args.get(1).is_some_and(|a| a == "--searxng") {
        if args.len() != 3 {
            return Err(anyhow::anyhow!(
                "usage: what-is-this-mcp --searxng <SEARCH_URL>"
            ));
        }
        return wit_mcp::run_search(&args[2]).await;
    }
    let (config_arg, modern) = config_file_arg(&args)?;
    let paths = match config_arg {
        Some(path) => AppPaths::from_config_file(path),
        None => AppPaths::discover()?,
    };
    let cwd = env::current_dir()?;
    let loaded = Config::load(&paths, &cwd)?;
    let app = AppContext {
        paths,
        config: loaded.config,
    };
    if modern {
        wit_mcp::run_modern(app).await
    } else {
        run(app).await
    }
}
