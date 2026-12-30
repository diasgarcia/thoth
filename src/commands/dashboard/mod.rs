mod queue;
mod recording;
mod status;

use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::commands::import;
use crate::commands::record::{StatusSnapshot, inspect_status};
use crate::commands::reprocess;
use crate::commands::uninstall::{self, format_bytes};
use crate::commands::update::{
    current_version_tag, run_update_interactive, spawn_background_update_check,
};
use crate::config::{Config, LlmProvider, run_config_editor};
use crate::platform;
use crate::ui::{PanelLine, PinnedScreen, SelectOutcome, wrap_text};
use crate::vault::markdown::format_duration;

pub use queue::{delete_queued_sessions, session_audio_bytes, session_duration_secs};

use queue::handle_process_queue;
use recording::{
    active_elapsed_secs, handle_start_recording, run_live_recording_screen, session_display_name,
};
use status::handle_status_screen;

#[derive(Debug, Default)]
pub struct DashboardOutcome {
    pub deferred_cleanup_paths: Vec<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MainMenuAction {
    Update,
    RecordOrMonitor,
    ProcessQueue,
    ImportAudio,
    Reprocess,
    Status,
    Config,
    Uninstall,
    Exit,
}

pub fn run_dashboard(initial_cfg: Config, own_console: bool) -> Result<DashboardOutcome> {
    let mut cfg = initial_cfg;
    let mut screen = PinnedScreen::new("Control Center", own_console);
    let update_slot = spawn_background_update_check();
    let mut last_action: Option<MainMenuAction> = None;

    loop {
        screen.set_subtitle("Control Center");
        let snap = inspect_status(&cfg)?;
        let is_recording = snap.active.is_some();

        let update_state = update_slot.lock().map(|g| g.clone()).unwrap_or_default();
        let available_update = update_state.available.clone();
        let check_finished = update_state.finished;
        let badge = available_update
            .as_ref()
            .map(|latest| format!("↑ Update available: {} → {latest}", current_version_tag()));
        screen.set_badge(badge);

        let (labels, actions) = main_menu_entries(&snap, available_update.as_deref());
        let default_idx = last_action
            .and_then(|act| actions.iter().position(|a| *a == act))
            .unwrap_or(0);
        let refresh = if is_recording {
            Some(500)
        } else if !check_finished {
            Some(200)
        } else {
            None
        };
        let outcome = screen.select_with_live_panel_watch(
            "Main menu",
            &labels,
            default_idx,
            refresh,
            || {
                update_slot
                    .lock()
                    .map(|g| g.finished != check_finished || g.available != available_update)
                    .unwrap_or(false)
            },
            |hovered| {
                let latest_now = update_slot.lock().ok().and_then(|g| g.available.clone());
                build_main_menu_preview(&cfg, &snap, actions[hovered], latest_now.as_deref())
            },
        )?;

        let choice = match outcome {
            SelectOutcome::Selected(idx) => idx,
            SelectOutcome::Cancelled => return Ok(DashboardOutcome::default()),
            SelectOutcome::Reload(hovered) => {
                last_action = Some(actions[hovered]);
                continue;
            }
        };
        last_action = Some(actions[choice]);

        let step_result = match actions[choice] {
            MainMenuAction::Update => {
                let outcome = run_update_interactive(&mut screen)?;
                if let Ok(mut guard) = update_slot.lock() {
                    guard.available = outcome.available_update.clone();
                    guard.finished = true;
                }
                if outcome.updated_to.is_some() {
                    if own_console {
                        std::thread::sleep(std::time::Duration::from_millis(2000));
                    }
                    return Ok(DashboardOutcome {
                        deferred_cleanup_paths: outcome.deferred_cleanup_paths,
                    });
                }
                Ok(())
            }
            MainMenuAction::RecordOrMonitor => {
                if let Some(active) = snap.active {
                    run_live_recording_screen(&cfg, &mut screen, active)
                } else {
                    handle_start_recording(&cfg, &mut screen)
                }
            }
            MainMenuAction::ProcessQueue => handle_process_queue(&cfg, &mut screen),
            MainMenuAction::ImportAudio => import::run_import_interactive(&cfg, &mut screen),
            MainMenuAction::Reprocess => reprocess::run_reprocess_interactive(&cfg, &mut screen),
            MainMenuAction::Status => handle_status_screen(&cfg, &mut screen),
            MainMenuAction::Config => handle_config_screen(&mut cfg, &mut screen),
            MainMenuAction::Uninstall => {
                screen.set_subtitle("Interactive Uninstaller");
                screen.set_badge(None);
                let uninstall_outcome = uninstall::run_uninstall(&mut screen)?;
                if uninstall_outcome.completed {
                    if own_console {
                        std::thread::sleep(std::time::Duration::from_millis(1800));
                    }
                    return Ok(DashboardOutcome {
                        deferred_cleanup_paths: uninstall_outcome.deferred_cleanup_paths,
                    });
                }
                Ok(())
            }
            MainMenuAction::Exit => return Ok(DashboardOutcome::default()),
        };

        if let Err(err) = step_result {
            screen.set_subtitle("Error");
            let mut lines = vec![PanelLine::red("Action failed"), PanelLine::empty()];
            for wrapped in format_bounded_error_lines(&format!("{err:#}"), 54, 12) {
                lines.push(PanelLine::normal(wrapped));
            }
            lines.push(PanelLine::empty());
            lines.push(PanelLine::dim("Press Enter to return to the main menu."));
            screen.render_panel(&lines);
            screen.wait_enter_to_continue("Press Enter to continue...");
        }
    }
}

fn main_menu_entries(
    snap: &StatusSnapshot,
    available_update: Option<&str>,
) -> (Vec<String>, Vec<MainMenuAction>) {
    let mut labels = Vec::new();
    let mut actions = Vec::new();

    if let Some(latest) = available_update {
        labels.push(format!(
            "↑ Update thoth ({} → {latest})",
            current_version_tag()
        ));
        actions.push(MainMenuAction::Update);
    }

    let first = if snap.active.is_some() {
        "● Active recording — Live monitor & Stop".to_string()
    } else {
        "Start recording (mic + system audio)".to_string()
    };
    labels.push(first);
    actions.push(MainMenuAction::RecordOrMonitor);

    let process_label = if snap.pending.is_empty() {
        "Process queue (empty)".to_string()
    } else {
        format!("Process queue ({} pending)", snap.pending.len())
    };
    labels.push(process_label);
    actions.push(MainMenuAction::ProcessQueue);

    labels.push("Import external audio file".to_string());
    actions.push(MainMenuAction::ImportAudio);

    labels.push("Reprocess existing notes (LLM / full audio)".to_string());
    actions.push(MainMenuAction::Reprocess);

    labels.push("Status & overview".to_string());
    actions.push(MainMenuAction::Status);

    labels.push("Configuration (thoth config)".to_string());
    actions.push(MainMenuAction::Config);

    if available_update.is_none() {
        labels.push("Check for updates (thoth update)".to_string());
        actions.push(MainMenuAction::Update);
    }

    labels.push("Uninstall thoth".to_string());
    actions.push(MainMenuAction::Uninstall);

    labels.push("Exit".to_string());
    actions.push(MainMenuAction::Exit);

    (labels, actions)
}

fn build_main_menu_preview(
    cfg: &Config,
    snap: &StatusSnapshot,
    action: MainMenuAction,
    available_update: Option<&str>,
) -> Vec<PanelLine> {
    match action {
        MainMenuAction::Update => {
            let cur = current_version_tag();
            if let Some(latest) = available_update {
                vec![
                    PanelLine::green("Update available!"),
                    PanelLine::empty(),
                    PanelLine::normal(format!("Current : {cur}")),
                    PanelLine::green(format!("Latest  : {latest}")),
                    PanelLine::empty(),
                    PanelLine::dim(format!(
                        "Downloads the latest {} release from GitHub",
                        platform::os_display_name()
                    )),
                    PanelLine::dim(format!(
                        "and replaces {} safely (keeps config & notes).",
                        platform::exe_name("thoth")
                    )),
                ]
            } else {
                vec![
                    PanelLine::cyan("Check for updates"),
                    PanelLine::empty(),
                    PanelLine::normal(format!("Current : {cur}")),
                    PanelLine::empty(),
                    PanelLine::dim("Checks GitHub Releases for a newer version of thoth."),
                    PanelLine::dim("Your config, models, and Obsidian notes stay intact."),
                ]
            }
        }
        MainMenuAction::RecordOrMonitor => {
            if let Some(ref active) = snap.active {
                let elapsed = active_elapsed_secs(active);
                let session = session_display_name(active);
                let pulse = if elapsed.is_multiple_of(2) {
                    "●"
                } else {
                    "○"
                };
                vec![
                    PanelLine::red(format!("{pulse} RECORDING IN PROGRESS")),
                    PanelLine::empty(),
                    PanelLine::cyan(format!("Elapsed : {}", format_duration(elapsed))),
                    PanelLine::normal(format!("Session : {session}")),
                    PanelLine::normal(format!("PID     : {}", active.pid)),
                    PanelLine::empty(),
                    PanelLine::dim("Open live monitor to stop & enqueue."),
                ]
            } else {
                vec![
                    PanelLine::gold("Start background recording"),
                    PanelLine::empty(),
                    PanelLine::normal(format!("Mic     : {}", cfg.speaker_name)),
                    PanelLine::normal("System  : Loopback (Call)"),
                    PanelLine::normal(format!("Vault   : {}", cfg.vault_dir.display())),
                    PanelLine::empty(),
                    PanelLine::dim("Shows live elapsed timer with one-key stop."),
                ]
            }
        }
        MainMenuAction::ProcessQueue => {
            let mut lines = vec![
                PanelLine::cyan(format!(
                    "Pending queue ({} recording(s))",
                    snap.pending.len()
                )),
                PanelLine::empty(),
            ];
            if snap.pending.is_empty() {
                lines.push(PanelLine::dim("No recordings waiting to be processed."));
                lines.push(PanelLine::dim(
                    "Start and stop a recording to add one here.",
                ));
            } else {
                for session in snap.pending.iter().rev().take(6) {
                    let dur = format_duration(session_duration_secs(session));
                    let size = format_bytes(session_audio_bytes(&session.dir));
                    lines.push(PanelLine::normal(format!(
                        "  • {} ({dur}, {size})",
                        session.meta.id
                    )));
                }
                if snap.pending.len() > 6 {
                    lines.push(PanelLine::dim(format!(
                        "  … and {} more",
                        snap.pending.len() - 6
                    )));
                }
                lines.push(PanelLine::empty());
                lines.push(PanelLine::dim(
                    "Choose to process all, latest, or a specific one.",
                ));
            }
            lines
        }
        MainMenuAction::ImportAudio => vec![
            PanelLine::gold("Import external audio file"),
            PanelLine::empty(),
            PanelLine::normal("Formats : .m4a, .mp3, .ogg, .wav, .mp4, ..."),
            PanelLine::normal(format!(
                "Whisper : {}",
                file_name_or_full(&cfg.whisper_model)
            )),
            PanelLine::normal(format!("LLM     : {}", cfg.llm_model)),
            PanelLine::empty(),
            PanelLine::dim("Import phone voice notes or recorded meetings."),
            PanelLine::dim("Original file is never moved or deleted."),
        ],
        MainMenuAction::Reprocess => {
            let existing = reprocess::list_existing_sessions(&cfg.vault_dir).unwrap_or_default();
            let audio_count = existing.iter().filter(|s| s.has_audio()).count();
            let mut lines = vec![
                PanelLine::gold("Reprocess existing notes"),
                PanelLine::empty(),
                PanelLine::normal(format!("Notes   : {} in vault", existing.len())),
                PanelLine::normal(format!("Audio   : {audio_count} with archived .ogg")),
                PanelLine::normal(format!("LLM     : {}", cfg.llm_model)),
                PanelLine::empty(),
            ];
            if existing.is_empty() {
                lines.push(PanelLine::dim("No processed notes in vault yet."));
            } else {
                for s in existing.iter().take(4) {
                    let mark = if s.has_audio() { "♪ " } else { "· " };
                    lines.push(PanelLine::dim(format!("  {mark}{}", s.display_label)));
                }
                lines.push(PanelLine::empty());
                lines.push(PanelLine::dim(
                    "Pick 1, several, or all notes (LLM-only or full audio).",
                ));
            }
            lines
        }
        MainMenuAction::Status => {
            let mut lines = vec![PanelLine::bold("Status & Overview"), PanelLine::empty()];
            if let Some(ref active) = snap.active {
                let elapsed = active_elapsed_secs(active);
                lines.push(PanelLine::red(format!(
                    "State   : ● Recording ({})",
                    format_duration(elapsed)
                )));
            } else {
                lines.push(PanelLine::green("State   : Idle"));
            }
            lines.push(PanelLine::normal(format!(
                "Queue   : {} pending",
                snap.pending.len()
            )));
            lines.push(PanelLine::normal(format!(
                "Whisper : {}",
                file_name_or_full(&cfg.whisper_model)
            )));
            lines.push(PanelLine::normal(format!(
                "LLM     : {} ({})",
                cfg.llm_model,
                provider_label(cfg.llm_provider)
            )));
            lines.push(PanelLine::normal(format!(
                "Vault   : {}",
                cfg.vault_dir.display()
            )));
            lines
        }
        MainMenuAction::Config => vec![
            PanelLine::gold("Configuration Wizard"),
            PanelLine::empty(),
            PanelLine::normal(format!("Vault   : {}", cfg.vault_dir.display())),
            PanelLine::normal(format!("Speaker : {}", cfg.speaker_name)),
            PanelLine::normal(format!(
                "Whisper : {}",
                file_name_or_full(&cfg.whisper_model)
            )),
            PanelLine::normal(format!("LLM     : {}", cfg.llm_model)),
            PanelLine::normal(format!(
                "Langs   : {} -> {}",
                cfg.whisper_language, cfg.summary_language
            )),
            PanelLine::empty(),
            PanelLine::dim("Change vault, models, API provider, or language."),
        ],
        MainMenuAction::Uninstall => vec![
            PanelLine::red("Interactive Uninstaller"),
            PanelLine::empty(),
            PanelLine::dim(format!(
                "Remove tools, models, config, and {}.",
                platform::path_env_display_name()
            )),
            PanelLine::empty(),
            PanelLine::green("Your Obsidian notes are kept safe by default."),
        ],
        MainMenuAction::Exit => vec![
            PanelLine::bold("Exit Control Center"),
            PanelLine::empty(),
            if snap.active.is_some() {
                PanelLine::gold("Note: active recording keeps running in background.")
            } else {
                PanelLine::dim("Close this window. CLI commands remain available.")
            },
        ],
    }
}

fn handle_config_screen(cfg: &mut Config, screen: &mut PinnedScreen) -> Result<()> {
    screen.set_subtitle("Configuration");
    let path = Config::default_config_path()?;
    if let Some(updated) = run_config_editor(Some(cfg), Some(&path), Some(screen))? {
        *cfg = updated;
    }
    Ok(())
}

pub(super) fn file_name_or_full(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string())
}

pub(super) fn provider_label(provider: LlmProvider) -> &'static str {
    match provider {
        LlmProvider::Ollama => "Ollama local",
        LlmProvider::OpenaiCompatible => "API",
    }
}

fn format_bounded_error_lines(message: &str, max_width: usize, max_lines: usize) -> Vec<String> {
    let wrapped = wrap_text(message, max_width);
    if wrapped.len() <= max_lines || max_lines < 4 {
        return wrapped;
    }
    let head_count = 2;
    let tail_count = max_lines - head_count - 1;
    let mut out = Vec::with_capacity(max_lines);
    out.extend_from_slice(&wrapped[..head_count]);
    out.push("...".to_string());
    out.extend_from_slice(&wrapped[wrapped.len() - tail_count..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_head_and_tail_when_error_exceeds_panel_height() {
        let message = (0..30)
            .map(|i| format!("token{i:02}"))
            .collect::<Vec<_>>()
            .join(" ");

        let lines = format_bounded_error_lines(&message, 15, 6);

        assert_eq!(lines.len(), 6);
        assert!(lines[0].starts_with("token00"));
        assert_eq!(lines[2], "...");
        assert!(lines[5].ends_with("token29"));
    }
}
