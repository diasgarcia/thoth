pub mod dashboard;
pub mod import;
pub mod process;
pub mod record;
pub mod reprocess;
pub mod uninstall;
pub mod update;

use std::path::{Path, PathBuf};

use anyhow::Result;
use clap::CommandFactory;

use crate::cli::{Cli, Command};
use crate::config::{Config, run_config_editor, run_setup_wizard};
use crate::ui::{PanelLine, PinnedScreen};

#[derive(Debug, Default)]
pub struct RunOutcome {
    pub pause_on_exit: bool,
    pub deferred_cleanup_paths: Vec<PathBuf>,
}

pub fn run(cli: Cli, own_console: bool) -> Result<RunOutcome> {
    match cli.command {
        None => run_no_subcommand(own_console),
        Some(Command::Ui) => {
            let cfg = Config::load_or_run_wizard()?;
            let outcome = dashboard::run_dashboard(cfg, own_console)?;
            Ok(RunOutcome {
                pause_on_exit: false,
                deferred_cleanup_paths: outcome.deferred_cleanup_paths,
            })
        }
        Some(Command::Config) => {
            let mut screen = PinnedScreen::new("Interactive Setup & Installer", own_console);
            run_config_command(&mut screen)?;
            Ok(RunOutcome {
                pause_on_exit: own_console,
                deferred_cleanup_paths: Vec::new(),
            })
        }
        Some(Command::Update { check }) => {
            let outcome = update::run_update_cli(check)?;
            Ok(RunOutcome {
                pause_on_exit: own_console,
                deferred_cleanup_paths: outcome.deferred_cleanup_paths,
            })
        }
        Some(Command::Uninstall) => {
            let mut screen = PinnedScreen::new("Interactive Uninstaller", own_console);
            let uninstall_outcome = uninstall::run_uninstall(&mut screen)?;
            if uninstall_outcome.completed && own_console {
                std::thread::sleep(std::time::Duration::from_millis(1800));
            }
            Ok(RunOutcome {
                pause_on_exit: own_console && !uninstall_outcome.completed,
                deferred_cleanup_paths: uninstall_outcome.deferred_cleanup_paths,
            })
        }
        Some(Command::Start { name }) => {
            let cfg = Config::load_or_run_wizard()?;
            record::start(&cfg, name)?;
            Ok(RunOutcome::default())
        }
        Some(Command::Status) => {
            let cfg = Config::load_or_run_wizard()?;
            record::status(&cfg)?;
            Ok(RunOutcome::default())
        }
        Some(Command::Stop) => {
            let cfg = Config::load_or_run_wizard()?;
            record::stop(&cfg)?;
            Ok(RunOutcome::default())
        }
        Some(Command::Process {
            last,
            keep_audio,
            delete_audio,
        }) => {
            let cfg = Config::load_or_run_wizard()?;
            process::run_process(&cfg, last, keep_audio, delete_audio)?;
            Ok(RunOutcome::default())
        }
        Some(Command::Import {
            path,
            name,
            solo,
            keep_audio,
        }) => {
            let cfg = Config::load_or_run_wizard()?;
            import::run_import_cli(&cfg, &path, name, solo, keep_audio)?;
            Ok(RunOutcome::default())
        }
        Some(Command::Reprocess { full, all, last }) => {
            let cfg = Config::load_or_run_wizard()?;
            reprocess::run_reprocess_cli(&cfg, full, all, last)?;
            Ok(RunOutcome::default())
        }
        Some(Command::RecordDaemon { session_dir }) => {
            record::run_daemon(&session_dir)?;
            Ok(RunOutcome::default())
        }
    }
}

fn run_no_subcommand(own_console: bool) -> Result<RunOutcome> {
    if !own_console {
        Cli::command().print_help()?;
        println!();
        return Ok(RunOutcome::default());
    }

    let config_path = Config::default_config_path()?;
    let existing = Config::load(&config_path)?;

    let Some(cfg) = existing else {
        let mut screen = PinnedScreen::new("Interactive Setup & Installer", true);
        if let Some(updated) = run_setup_wizard(None, Some(&mut screen))? {
            updated.save(&config_path)?;
            screen.render_panel(&quick_start_panel("✓ Installation complete!", &config_path));
        } else {
            screen.render_panel(&[PanelLine::dim("Setup cancelled. Nothing was modified.")]);
        }
        return Ok(RunOutcome {
            pause_on_exit: true,
            deferred_cleanup_paths: Vec::new(),
        });
    };

    update::maybe_upgrade_installed_binary(true)?;

    let outcome = dashboard::run_dashboard(cfg, true)?;
    Ok(RunOutcome {
        pause_on_exit: false,
        deferred_cleanup_paths: outcome.deferred_cleanup_paths,
    })
}

fn run_config_command(screen: &mut PinnedScreen) -> Result<()> {
    let path = Config::default_config_path()?;
    let existing = Config::load(&path)?;
    let is_first_time = existing.is_none();
    if let Some(updated) = run_config_editor(existing.as_ref(), Some(&path), Some(screen))? {
        if is_first_time {
            updated.save(&path)?;
            screen.render_panel(&quick_start_panel("✓ Configuration saved!", &path));
        }
    } else if is_first_time {
        screen.render_panel(&[PanelLine::dim("Setup cancelled. Nothing was modified.")]);
    }
    Ok(())
}

fn quick_start_panel(heading: &str, config_path: &Path) -> Vec<PanelLine> {
    vec![
        PanelLine::green(heading),
        PanelLine::dim(format!("Config: {}", config_path.display())),
        PanelLine::empty(),
        PanelLine::bold("Quick start (open a new terminal):"),
        PanelLine::normal("  thoth ui            Interactive Control Center"),
        PanelLine::normal("  thoth start [name]  Record mic + call"),
        PanelLine::normal("  thoth status        Active rec & queue"),
        PanelLine::normal("  thoth stop          Stop & enqueue"),
        PanelLine::normal("  thoth process       Transcribe + Obsidian"),
        PanelLine::normal("  thoth import <file> Import external audio"),
        PanelLine::normal("  thoth reprocess     Re-summarize / re-transcribe"),
        PanelLine::normal("  thoth uninstall     Remove thoth"),
    ]
}
