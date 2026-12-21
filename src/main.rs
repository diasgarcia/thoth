use std::process::ExitCode;

use clap::Parser;
use thoth::cli::Cli;
use thoth::commands;
use thoth::commands::uninstall::schedule_deferred_removals;
use thoth::commands::update::cleanup_stale_old_binary;
use thoth::platform;
use thoth::setup::{is_own_console_window, wait_for_enter_to_close};

fn main() -> ExitCode {
    let _utf8_console = platform::enable_utf8_console();
    cleanup_stale_old_binary();
    let own_console = is_own_console_window();
    let cli = Cli::parse();

    match commands::run(cli, own_console) {
        Ok(outcome) => {
            if outcome.pause_on_exit {
                wait_for_enter_to_close();
            }
            if !outcome.deferred_cleanup_paths.is_empty() {
                schedule_deferred_removals(&outcome.deferred_cleanup_paths);
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: {err:#}");
            if own_console {
                wait_for_enter_to_close();
            }
            ExitCode::FAILURE
        }
    }
}
