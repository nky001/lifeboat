//! The `lifeboat` command.
//!
//! This crate only parses arguments, wires adapters to the engine and presents
//! results. It contains no verification or safety logic.

mod args;
mod commands;
mod context;
mod error;
mod mcp;
mod ui;

use std::process::ExitCode;

use clap::Parser;
use clap::error::ErrorKind;

use crate::args::Cli;
use crate::error::{EXIT_USAGE, report_error};
use crate::ui::Ui;

#[tokio::main]
async fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => {
            let informational = matches!(
                error.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
            );
            let _ = error.print();
            // clap's default code, 2, means INCONCLUSIVE in Lifeboat's contract.
            return ExitCode::from(if informational { 0 } else { EXIT_USAGE });
        }
    };
    init_logging(cli.global.verbose);
    let ui = Ui::new(&cli.global);
    match commands::dispatch(cli, &ui).await {
        Ok(code) => ExitCode::from(code),
        Err(error) => ExitCode::from(report_error(&ui, &error)),
    }
}

/// Diagnostics go to stderr so that stdout stays machine-readable.
fn init_logging(verbose: u8) {
    let level = match verbose {
        0 => "warn",
        1 => "lifeboat_engine=info,lifeboat_docker=info,warn",
        _ => "lifeboat_engine=debug,lifeboat_docker=debug,info",
    };
    // Only fails if a subscriber is already set, which cannot happen here.
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("LIFEBOAT_LOG")
                .unwrap_or_else(|_| level.into()),
        )
        .with_writer(std::io::stderr)
        .try_init();
}
