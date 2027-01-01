//! One module per command group.

mod check;
mod discovery;
mod onboarding;
mod runs;
mod setup;

use crate::args::{AdaptersCommand, Cli, Command, ConfigCommand, RunsCommand};
use crate::error::CliError;
use crate::ui::Ui;

/// Runs the command and returns the process exit code.
pub(crate) async fn dispatch(cli: Cli, ui: &Ui) -> Result<u8, CliError> {
    let global = &cli.global;
    match cli.command {
        Command::Init { force } => setup::init(global, ui, force).await,
        Command::Doctor => setup::doctor(global, ui).await,
        Command::Completions { shell } => setup::completions(shell),
        Command::Adapters(AdaptersCommand::List) => setup::adapters(global, ui),
        Command::ConfigTools(ConfigCommand::Validate) => setup::validate_config(global, ui),
        Command::Inspect(target) => discovery::inspect(global, ui, &target).await,
        Command::Plan(target) => discovery::plan(global, ui, &target).await,
        Command::Check {
            target,
            yes,
            run_id,
        } => {
            let options = check::Options {
                yes,
                run_id: run_id.as_deref(),
                upgrade: None,
            };
            check::check(global, ui, &target, &options).await
        }
        Command::Upgrade {
            service,
            to,
            mut target,
            output,
            yes,
        } => {
            if target.rollback.is_some() {
                return Err(CliError::usage(
                    "--rollback does not apply to an upgrade: the old data is never changed",
                    "Remove --rollback.",
                ));
            }
            target.candidate.push((service.clone(), to));
            let options = check::Options {
                yes,
                run_id: None,
                upgrade: Some(check::Upgrade {
                    service: &service,
                    output: output.as_deref(),
                }),
            };
            check::check(global, ui, &target, &options).await
        }
        Command::Mcp => crate::mcp::serve(global).await,
        Command::Report {
            run,
            format,
            output,
        } => runs::report(global, ui, run.as_deref(), format, output.as_deref()),
        Command::Cleanup { run, all } => runs::cleanup(global, ui, run.as_deref(), all).await,
        Command::Runs(command) => match command {
            RunsCommand::List { limit } => runs::list(global, ui, limit),
            RunsCommand::Show { run } => runs::show(global, ui, &run),
            RunsCommand::Cancel { run } => runs::cancel(global, ui, &run).await,
            RunsCommand::Resume { run } => check::resume(global, ui, &run).await,
        },
    }
}
