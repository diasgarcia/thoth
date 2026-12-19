use std::process::ExitCode;

use clap::Parser;
use thoth::cli::Cli;
use thoth::commands;

fn main() -> ExitCode {
    let cli = Cli::parse();
    if let Err(err) = commands::run(cli) {
        eprintln!("error: {err:#}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
