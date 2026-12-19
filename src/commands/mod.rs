pub mod process;
pub mod record;

use anyhow::Result;

use crate::cli::{Cli, Command};
use crate::config::{Config, run_setup_wizard};

pub fn run(cli: Cli) -> Result<()> {
    match cli.command {
        Command::Config => {
            let path = Config::default_config_path()?;
            let existing = Config::load(&path)?;
            let updated = run_setup_wizard(existing.as_ref())?;
            updated.save(&path)?;
            println!("\nConfiguration saved to {}", path.display());
            Ok(())
        }
        Command::Start { name } => {
            let cfg = Config::load_or_run_wizard()?;
            record::start(&cfg, name)
        }
        Command::Status => {
            let cfg = Config::load_or_run_wizard()?;
            record::status(&cfg)
        }
        Command::Stop => {
            let cfg = Config::load_or_run_wizard()?;
            record::stop(&cfg)
        }
        Command::Process {
            last,
            keep_audio,
            delete_audio,
        } => {
            let cfg = Config::load_or_run_wizard()?;
            process::run_process(&cfg, last, keep_audio, delete_audio)
        }
        Command::RecordDaemon { session_dir } => record::run_daemon(&session_dir),
    }
}
