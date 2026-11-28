//! The command grammar.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};

const EXIT_CODES: &str = "Exit codes:
  0   PASS          all mandatory checks passed within the stated coverage
  1   FAIL          a compatibility or integrity problem was observed
  2   INCONCLUSIVE  the evidence does not support a conclusion
  3   BLOCKED       the rehearsal could not safely begin or continue
  4   CANCELLED     the run was interrupted
  64  usage or configuration error
  70  internal or engine error";

/// Rehearse stateful application upgrades on an isolated copy of your deployment.
#[derive(Debug, Parser)]
#[command(name = "lifeboat", version, after_help = EXIT_CODES)]
pub(crate) struct Cli {
    #[command(flatten)]
    pub(crate) global: Global,
    #[command(subcommand)]
    pub(crate) command: Command,
}

/// Options accepted by every command.
#[derive(Debug, Args)]
pub(crate) struct Global {
    /// Configuration file [default: ./lifeboat.toml when present]
    #[arg(long, global = true, env = "LIFEBOAT_CONFIG")]
    pub(crate) config: Option<PathBuf>,
    /// Where runs, reports and temporary snapshots are kept
    #[arg(long, global = true, env = "LIFEBOAT_STATE_DIR")]
    pub(crate) state_dir: Option<PathBuf>,
    /// Print machine-readable JSON on stdout
    #[arg(long, global = true)]
    pub(crate) json: bool,
    /// Suppress progress messages
    #[arg(long, short, global = true, conflicts_with = "verbose")]
    pub(crate) quiet: bool,
    /// Show more detail (repeatable)
    #[arg(long, short, global = true, action = clap::ArgAction::Count)]
    pub(crate) verbose: u8,
    /// When to use colour
    #[arg(long, global = true, value_enum, default_value_t = ColorChoice::Auto)]
    pub(crate) color: ColorChoice,
}

/// Colour policy.
#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum ColorChoice {
    Auto,
    Always,
    Never,
}

/// Selects the deployment and the proposed change.
#[derive(Debug, Args, Clone, Default)]
pub(crate) struct Target {
    /// Compose file; repeat for overrides
    #[arg(long = "compose", short = 'f', value_name = "FILE")]
    pub(crate) compose: Vec<PathBuf>,
    /// Compose project name
    #[arg(long, short)]
    pub(crate) project: Option<String>,
    /// Image to rehearse, as SERVICE=IMAGE; repeatable
    #[arg(long, value_name = "SERVICE=IMAGE", value_parser = parse_candidate)]
    pub(crate) candidate: Vec<(String, String)>,
}

fn parse_candidate(value: &str) -> Result<(String, String), String> {
    match value.split_once('=') {
        Some((service, image)) if !service.is_empty() && !image.is_empty() => {
            Ok((service.to_owned(), image.to_owned()))
        }
        _ => Err("expected SERVICE=IMAGE, for example app=ghcr.io/example/app:2.0".into()),
    }
}

#[derive(Debug, Subcommand)]
pub(crate) enum Command {
    /// Write a commented lifeboat.toml
    Init {
        /// Replace an existing file
        #[arg(long)]
        force: bool,
    },
    /// Check that this machine can run rehearsals
    Doctor,
    /// Show the discovered deployment (read-only, no secrets)
    Inspect(Target),
    /// Show what a rehearsal would do and whether it is safe (read-only)
    Plan(Target),
    /// Rehearse an upgrade and report the result
    Check {
        #[command(flatten)]
        target: Target,
        /// Do not ask for confirmation (required when not interactive)
        #[arg(long, short)]
        yes: bool,
    },
    /// Manage runs
    #[command(subcommand)]
    Runs(RunsCommand),
    /// Print or export the report of a run
    Report {
        /// Run ID [default: the latest run]
        run: Option<String>,
        /// Output format
        #[arg(long, value_enum, default_value_t = Format::Terminal)]
        format: Format,
        /// Write to a file instead of stdout
        #[arg(long, short)]
        output: Option<PathBuf>,
    },
    /// Remove the resources and snapshot data of a run
    Cleanup {
        /// Run ID
        #[arg(required_unless_present = "all", conflicts_with = "all")]
        run: Option<String>,
        /// Every run that is not currently executing
        #[arg(long)]
        all: bool,
    },
    /// Application adapters
    #[command(subcommand)]
    Adapters(AdaptersCommand),
    /// Configuration tools
    #[command(subcommand, name = "config")]
    ConfigTools(ConfigCommand),
    /// Print a shell completion script
    Completions {
        /// Shell
        shell: clap_complete::Shell,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum RunsCommand {
    /// List runs, newest first
    List {
        /// Maximum number of runs
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
    /// Show one run and its timeline
    Show { run: String },
    /// Stop a running rehearsal and clean it up
    Cancel { run: String },
    /// Continue an interrupted run from its completed snapshot
    Resume { run: String },
}

#[derive(Debug, Subcommand)]
pub(crate) enum AdaptersCommand {
    /// List available adapters
    List,
}

#[derive(Debug, Subcommand)]
pub(crate) enum ConfigCommand {
    /// Check a configuration file
    Validate,
}

#[derive(Debug, Clone, Copy, ValueEnum, PartialEq, Eq)]
pub(crate) enum Format {
    Terminal,
    Json,
    Html,
    Junit,
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn grammar_is_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn candidate_requires_both_halves() {
        assert!(parse_candidate("app=img:2").is_ok());
        for bad in ["app", "=img", "app=", ""] {
            assert!(parse_candidate(bad).is_err(), "{bad:?}");
        }
    }
}
