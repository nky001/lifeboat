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
    /// Also rehearse going back: start the current versions on the upgraded
    /// data. Without a value, the result is reported; `require` fails the run
    /// when going back is not safe
    #[arg(
        long,
        value_enum,
        value_name = "MODE",
        num_args = 0..=1,
        default_missing_value = "check"
    )]
    pub(crate) rollback: Option<RollbackArg>,
}

/// How `--rollback` treats the result.
#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum RollbackArg {
    /// Do not rehearse a rollback.
    Off,
    /// Report whether going back is safe.
    Check,
    /// Fail the run when going back is not safe.
    Require,
}

impl From<RollbackArg> for lifeboat_config::RollbackMode {
    fn from(arg: RollbackArg) -> Self {
        match arg {
            RollbackArg::Off => Self::Off,
            RollbackArg::Check => Self::Check,
            RollbackArg::Require => Self::Require,
        }
    }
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
        /// Use this run ID (set by `lifeboat mcp` so it can report it before the run ends)
        #[arg(long, hide = true)]
        run_id: Option<String>,
    },
    /// Rehearse a PostgreSQL upgrade by export and restore, and write the
    /// script that performs it
    Upgrade {
        /// The Compose service running PostgreSQL
        service: String,
        /// The image to move to, for example postgres:18
        #[arg(long, value_name = "IMAGE")]
        to: String,
        #[command(flatten)]
        target: Target,
        /// Also copy the upgrade script and its override into this directory
        #[arg(long, short, value_name = "DIR")]
        output: Option<PathBuf>,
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
    /// Serve Lifeboat to AI agents over the Model Context Protocol (stdio)
    Mcp,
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
    /// The complete report, with all evidence
    Json,
    /// A short decision-ready JSON: verdict, reasons, gaps and next actions
    Summary,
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
    fn rollback_may_be_given_with_or_without_a_mode() {
        let parse = |args: &[&str]| {
            let mut full = vec!["lifeboat", "plan"];
            full.extend_from_slice(args);
            Cli::try_parse_from(full).map(|cli| match cli.command {
                Command::Plan(target) => target.rollback,
                _ => unreachable!(),
            })
        };
        assert!(matches!(parse(&[]), Ok(None)));
        assert!(matches!(
            parse(&["--rollback"]),
            Ok(Some(RollbackArg::Check))
        ));
        assert!(matches!(
            parse(&["--rollback", "--candidate", "a=b:2"]),
            Ok(Some(RollbackArg::Check))
        ));
        assert!(matches!(
            parse(&["--rollback=require"]),
            Ok(Some(RollbackArg::Require))
        ));
        assert!(parse(&["--rollback=sometimes"]).is_err());
    }

    #[test]
    fn upgrade_needs_a_service_and_an_image() {
        let parse = |args: &[&str]| {
            let mut full = vec!["lifeboat", "upgrade"];
            full.extend_from_slice(args);
            Cli::try_parse_from(full)
        };
        assert!(parse(&["db", "--to", "postgres:18"]).is_ok());
        assert!(parse(&["db"]).is_err());
        assert!(parse(&["--to", "postgres:18"]).is_err());
    }

    #[test]
    fn candidate_requires_both_halves() {
        assert!(parse_candidate("app=img:2").is_ok());
        for bad in ["app", "=img", "app=", ""] {
            assert!(parse_candidate(bad).is_err(), "{bad:?}");
        }
    }
}
