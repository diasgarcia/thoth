use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Result;
use chrono::Local;

use crate::audio::{MIC_WAV_NAME, SYSTEM_WAV_NAME};
use crate::commands::import;
use crate::commands::process::{
    AudioDisposition, ProcessedSession, build_transcriber, finalize_session_audio,
    process_single_session,
};
use crate::commands::record::{StatusSnapshot, inspect_status, start_recording, stop_recording};
use crate::commands::reprocess;
use crate::commands::uninstall::{self, format_bytes};
use crate::commands::update::{
    current_version_tag, run_update_interactive, spawn_background_update_check,
};
use crate::config::{Config, LlmProvider, run_config_editor};
use crate::platform;
use crate::ui::{PanelLine, PinnedScreen, SelectOption, SelectOutcome, StepItem, StepState};
use crate::vault::index::VaultIndex;
use crate::vault::markdown::format_duration;
use crate::vault::{ActiveRecording, QueuedSession, ensure_vault_layout, list_pending_sessions};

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
            screen.render_panel(&[
                PanelLine::red("Action failed"),
                PanelLine::empty(),
                PanelLine::normal(format!("{err:#}")),
                PanelLine::empty(),
                PanelLine::dim("Press Enter to return to the main menu."),
            ]);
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

fn handle_start_recording(cfg: &Config, screen: &mut PinnedScreen) -> Result<()> {
    screen.set_subtitle("New Recording");
    let panel = [
        PanelLine::gold("Start a new recording"),
        PanelLine::empty(),
        PanelLine::normal(format!("Mic     : {}", cfg.speaker_name)),
        PanelLine::normal("System  : Loopback audio (Call)"),
        PanelLine::empty(),
        PanelLine::dim("Type an optional short name (e.g. sprint-review)"),
        PanelLine::dim("or press Enter to let the LLM generate a title."),
        PanelLine::dim("Press Esc to return to the main menu."),
    ];

    let Some(raw_name) =
        screen.input_cancellable("Recording name (optional)", &panel, None, true, false)?
    else {
        return Ok(());
    };
    let trimmed = raw_name.trim();
    let name = if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    };

    let active = start_recording(cfg, name)?;
    run_live_recording_screen(cfg, screen, active)
}

fn run_live_recording_screen(
    cfg: &Config,
    screen: &mut PinnedScreen,
    active: ActiveRecording,
) -> Result<()> {
    screen.set_subtitle("Recording");
    let session = session_display_name(&active);
    let started_str = active.started_at.format("%H:%M:%S").to_string();

    let labels = vec![
        "Stop recording & enqueue".to_string(),
        "Keep recording in background (back to menu)".to_string(),
    ];

    let choice =
        screen.select_with_live_panel("Recording controls", &labels, 0, Some(250), |hovered| {
            let elapsed = active_elapsed_secs(&active);
            let pulse = if elapsed.is_multiple_of(2) {
                "●"
            } else {
                "○"
            };
            let hint = if hovered == 0 {
                "Stops capture cleanly and queues for processing."
            } else {
                "Leaves recording daemon running in background."
            };
            vec![
                PanelLine::red(format!("{pulse} RECORDING")),
                PanelLine::empty(),
                PanelLine::cyan(format!("Elapsed : {}", format_duration(elapsed))),
                PanelLine::normal(format!("Session : {session}")),
                PanelLine::normal(format!("Started : {started_str}")),
                PanelLine::normal(format!("Tracks  : {} (mic) + Call", cfg.speaker_name)),
                PanelLine::normal(format!("PID     : {}", active.pid)),
                PanelLine::empty(),
                PanelLine::dim(hint),
            ]
        })?;

    match choice {
        Some(0) => {
            screen.render_panel(&[
                PanelLine::cyan("▶ Stopping recording and finalizing WAV tracks..."),
                PanelLine::empty(),
                PanelLine::dim(format!("Session: {session}")),
            ]);
            let (stopped_name, elapsed) = stop_recording(cfg)?;

            let post_options = [
                SelectOption::new(
                    "Process this recording now",
                    vec![
                        PanelLine::green("✓ Recording stopped & queued"),
                        PanelLine::empty(),
                        PanelLine::normal(format!("Session  : {stopped_name}")),
                        PanelLine::normal(format!("Duration : {}", format_duration(elapsed))),
                        PanelLine::empty(),
                        PanelLine::cyan("Transcribe with Whisper and summarize now."),
                    ],
                ),
                SelectOption::new(
                    "Back to main menu (keep in queue)",
                    vec![
                        PanelLine::green("✓ Recording stopped & queued"),
                        PanelLine::empty(),
                        PanelLine::normal(format!("Session  : {stopped_name}")),
                        PanelLine::normal(format!("Duration : {}", format_duration(elapsed))),
                        PanelLine::empty(),
                        PanelLine::dim("Saved in .queue/ — process whenever you want."),
                    ],
                ),
                SelectOption::new(
                    "Discard recording (delete audio)",
                    vec![
                        PanelLine::red("Discard this recording"),
                        PanelLine::empty(),
                        PanelLine::normal(format!("Session  : {stopped_name}")),
                        PanelLine::normal(format!("Duration : {}", format_duration(elapsed))),
                        PanelLine::empty(),
                        PanelLine::dim("Permanently deletes raw WAV tracks from .queue/."),
                    ],
                ),
            ];

            loop {
                match screen.select_with_preview_cancellable("Next step", &post_options, 0)? {
                    Some(0) => {
                        let pending = list_pending_sessions(&cfg.vault_dir)?;
                        if let Some(target) =
                            pending.into_iter().find(|s| s.meta.id == stopped_name)
                        {
                            process_sessions_interactive(cfg, screen, vec![target])?;
                        }
                        break;
                    }
                    Some(2) => {
                        let confirm_panel = [
                            PanelLine::red("Confirm recording discard"),
                            PanelLine::empty(),
                            PanelLine::normal(format!("Session  : {stopped_name}")),
                            PanelLine::normal(format!("Duration : {}", format_duration(elapsed))),
                            PanelLine::empty(),
                            PanelLine::dim("This removes the queued WAV files permanently."),
                        ];
                        if screen.confirm_cancellable(
                            "Permanently delete this recording?",
                            &confirm_panel,
                            false,
                        )? == Some(true)
                        {
                            let pending = list_pending_sessions(&cfg.vault_dir)?;
                            if let Some(target) =
                                pending.into_iter().find(|s| s.meta.id == stopped_name)
                            {
                                delete_queued_sessions(&[target])?;
                            }
                            screen.render_panel(&[
                                PanelLine::green("✓ Recording discarded"),
                                PanelLine::empty(),
                                PanelLine::dim(format!("Removed {stopped_name} from queue.")),
                            ]);
                            screen
                                .wait_enter_to_continue("Press Enter or Esc to return to menu...");
                            break;
                        }
                    }
                    _ => break,
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn handle_process_queue(cfg: &Config, screen: &mut PinnedScreen) -> Result<()> {
    screen.set_subtitle("Process Queue");
    ensure_vault_layout(&cfg.vault_dir)?;

    loop {
        let pending = list_pending_sessions(&cfg.vault_dir)?;

        if pending.is_empty() {
            screen.render_panel(&[
                PanelLine::bold("Queue is empty"),
                PanelLine::empty(),
                PanelLine::dim("No pending recordings found in .queue/."),
                PanelLine::dim("Start and stop a recording first."),
            ]);
            screen.wait_enter_to_continue("Press Enter to return to menu...");
            return Ok(());
        }

        let (options, actions) = build_queue_picker(cfg, &pending);
        let Some(pick) =
            screen.select_with_preview_cancellable("Choose what to process", &options, 0)?
        else {
            return Ok(());
        };

        match &actions[pick] {
            QueueAction::All => return process_sessions_interactive(cfg, screen, pending),
            QueueAction::Single(idx) => {
                return process_sessions_interactive(cfg, screen, vec![pending[*idx].clone()]);
            }
            QueueAction::Delete => {
                handle_delete_pending_recordings(screen, &pending)?;
            }
            QueueAction::Back => return Ok(()),
        }
    }
}

fn handle_delete_pending_recordings(
    screen: &mut PinnedScreen,
    pending: &[QueuedSession],
) -> Result<()> {
    let newest_first: Vec<QueuedSession> = pending.iter().rev().cloned().collect();
    let labels: Vec<String> = newest_first
        .iter()
        .map(|s| {
            let dur = format_duration(session_duration_secs(s));
            let size = format_bytes(session_audio_bytes(&s.dir));
            format!("{} ({dur}, {size})", s.meta.id)
        })
        .collect();

    let Some(picked_indices) = screen.multi_select_with_live_panel(
        "Select recordings to delete",
        &labels,
        |hovered, checked| {
            let count = checked.iter().filter(|&&c| c).count();
            let mut lines = vec![
                PanelLine::red("Delete pending recordings"),
                PanelLine::cyan(if count == 0 {
                    format!("Selected: current item (of {})", newest_first.len())
                } else {
                    format!("Selected: {count} / {} recording(s)", newest_first.len())
                }),
                PanelLine::empty(),
            ];
            let max_list = 9usize;
            let total = newest_first.len();
            let start = if total <= max_list || hovered < max_list / 2 {
                0
            } else {
                (hovered - max_list / 2).min(total - max_list)
            };
            let end = (start + max_list).min(total);
            for i in start..end {
                let mark = if checked[i] { "[x]" } else { "[ ]" };
                let ptr = if i == hovered { "❯" } else { " " };
                let text = format!("{ptr} {mark} {}", labels[i]);
                if i == hovered {
                    lines.push(PanelLine::cyan(text));
                } else if checked[i] {
                    lines.push(PanelLine::red(text));
                } else {
                    lines.push(PanelLine::normal(text));
                }
            }
            lines.push(PanelLine::empty());
            lines.push(PanelLine::dim(
                "Only deletes raw WAVs in .queue/ (processed notes stay safe).",
            ));
            lines
        },
    )?
    else {
        return Ok(());
    };

    if picked_indices.is_empty() {
        return Ok(());
    }

    let targets: Vec<QueuedSession> = picked_indices
        .into_iter()
        .filter_map(|i| newest_first.get(i).cloned())
        .collect();
    let total_bytes: u64 = targets.iter().map(|s| session_audio_bytes(&s.dir)).sum();

    let mut confirm_panel = vec![
        PanelLine::red(format!(
            "Confirm deletion of {} recording(s)",
            targets.len()
        )),
        PanelLine::normal(format!("Audio size : {}", format_bytes(total_bytes))),
        PanelLine::empty(),
    ];
    for s in targets.iter().take(5) {
        confirm_panel.push(PanelLine::normal(format!("  • {}", s.meta.id)));
    }
    if targets.len() > 5 {
        confirm_panel.push(PanelLine::dim(format!(
            "  … and {} more",
            targets.len() - 5
        )));
    }
    confirm_panel.push(PanelLine::empty());
    confirm_panel.push(PanelLine::dim(
        "Raw WAV files in .queue/ will be deleted permanently.",
    ));

    if screen.confirm_cancellable(
        &format!("Permanently delete {} pending recording(s)?", targets.len()),
        &confirm_panel,
        false,
    )? != Some(true)
    {
        return Ok(());
    }

    let deleted = delete_queued_sessions(&targets)?;
    screen.render_panel(&[
        PanelLine::green(format!("✓ Deleted {deleted} pending recording(s)")),
        PanelLine::empty(),
        PanelLine::dim(format!("Freed {} from .queue/.", format_bytes(total_bytes))),
    ]);
    screen.wait_enter_to_continue("Press Enter or Esc to continue...");
    Ok(())
}

pub fn delete_queued_sessions(sessions: &[QueuedSession]) -> Result<usize> {
    let mut removed = 0usize;
    for session in sessions {
        if session.dir.exists() {
            fs::remove_dir_all(&session.dir)?;
            removed += 1;
        }
    }
    Ok(removed)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum QueueAction {
    All,
    Single(usize),
    Delete,
    Back,
}

fn build_queue_picker(
    cfg: &Config,
    pending: &[QueuedSession],
) -> (Vec<SelectOption>, Vec<QueueAction>) {
    let mut options = Vec::new();
    let mut actions = Vec::new();

    if pending.len() > 1 {
        let total_bytes: u64 = pending.iter().map(|s| session_audio_bytes(&s.dir)).sum();
        let total_secs: u64 = pending.iter().map(session_duration_secs).sum();
        let mut all_preview = vec![
            PanelLine::gold(format!("Process ALL ({} recordings)", pending.len())),
            PanelLine::empty(),
            PanelLine::normal(format!("Total duration : {}", format_duration(total_secs))),
            PanelLine::normal(format!("Total audio    : {}", format_bytes(total_bytes))),
            PanelLine::normal(format!(
                "Whisper        : {}",
                file_name_or_full(&cfg.whisper_model)
            )),
            PanelLine::normal(format!("LLM            : {}", cfg.llm_model)),
            PanelLine::empty(),
        ];
        for s in pending.iter().rev().take(4) {
            all_preview.push(PanelLine::dim(format!("  • {}", s.meta.id)));
        }
        options.push(SelectOption::new(
            format!("Process ALL ({} recordings)", pending.len()),
            all_preview,
        ));
        actions.push(QueueAction::All);
    }

    // List newest recordings first so the most recent one is immediately reachable.
    for (idx, session) in pending.iter().enumerate().rev() {
        let dur = format_duration(session_duration_secs(session));
        let size = format_bytes(session_audio_bytes(&session.dir));
        let started = session.meta.started_at.format("%Y-%m-%d %H:%M:%S");
        let title_hint = session
            .meta
            .name
            .as_deref()
            .unwrap_or("(auto-generated by LLM)");
        let preview = vec![
            PanelLine::cyan("Recording details"),
            PanelLine::empty(),
            PanelLine::normal(format!("Session  : {}", session.meta.id)),
            PanelLine::normal(format!("Recorded : {started}")),
            PanelLine::normal(format!("Duration : {dur}")),
            PanelLine::normal(format!("Audio    : {size}")),
            PanelLine::normal(format!("Title    : {title_hint}")),
            PanelLine::empty(),
            PanelLine::dim(format!(
                "Uses {} + {}",
                file_name_or_full(&cfg.whisper_model),
                cfg.llm_model
            )),
        ];
        options.push(SelectOption::new(
            format!("{} ({dur}, {size})", session.meta.id),
            preview,
        ));
        actions.push(QueueAction::Single(idx));
    }

    options.push(SelectOption::new(
        "Delete pending recording(s)...",
        vec![
            PanelLine::red("Delete pending recording(s)"),
            PanelLine::empty(),
            PanelLine::dim("Select one or more accidental recordings in .queue/"),
            PanelLine::dim("to permanently remove without processing them."),
        ],
    ));
    actions.push(QueueAction::Delete);

    options.push(SelectOption::new(
        "← Back to main menu",
        vec![
            PanelLine::bold("Back to main menu"),
            PanelLine::empty(),
            PanelLine::dim("Leave recordings queued for later."),
        ],
    ));
    actions.push(QueueAction::Back);

    (options, actions)
}

fn process_sessions_interactive(
    cfg: &Config,
    screen: &mut PinnedScreen,
    sessions: Vec<QueuedSession>,
) -> Result<()> {
    let audio_options = [
        SelectOption::new(
            "Ask after each recording",
            vec![
                PanelLine::gold("Audio handling"),
                PanelLine::empty(),
                PanelLine::normal(format!("Selected : {} recording(s)", sessions.len())),
                PanelLine::empty(),
                PanelLine::dim("Prompt after each note whether to archive"),
                PanelLine::dim("compressed .ogg audio or delete raw WAVs."),
            ],
        ),
        SelectOption::new(
            "Keep compressed .ogg audio (automatic)",
            vec![
                PanelLine::green("Archive compressed .ogg"),
                PanelLine::empty(),
                PanelLine::normal(format!("Selected : {} recording(s)", sessions.len())),
                PanelLine::empty(),
                PanelLine::dim("Compresses tracks to Opus 48 kbps inside"),
                PanelLine::dim("<vault>/.audio/ (gitignored) automatically."),
            ],
        ),
        SelectOption::new(
            "Delete raw audio after processing (automatic)",
            vec![
                PanelLine::red("Delete raw audio"),
                PanelLine::empty(),
                PanelLine::normal(format!("Selected : {} recording(s)", sessions.len())),
                PanelLine::empty(),
                PanelLine::dim("Deletes raw WAV files once raw.md and the"),
                PanelLine::dim("Obsidian summary note have been written."),
            ],
        ),
        SelectOption::new(
            "← Cancel",
            vec![
                PanelLine::bold("Cancel processing"),
                PanelLine::empty(),
                PanelLine::dim("Return to main menu without processing."),
            ],
        ),
    ];

    let Some(disp_choice) =
        screen.select_with_preview_cancellable("Audio after processing", &audio_options, 0)?
    else {
        return Ok(());
    };

    let disposition = match disp_choice {
        0 => AudioDisposition::Ask,
        1 => AudioDisposition::KeepOgg,
        2 => {
            let warn_panel = [
                PanelLine::red("Confirm automatic audio deletion"),
                PanelLine::empty(),
                PanelLine::dim("Raw WAV tracks will be deleted after processing."),
            ];
            let ok = screen.confirm_cancellable(
                "Delete raw audio automatically after each note?",
                &warn_panel,
                false,
            )?;
            if ok != Some(true) {
                return Ok(());
            }
            AudioDisposition::Delete
        }
        _ => return Ok(()),
    };

    let transcriber = build_transcriber(cfg);
    let summarizer = cfg.build_summarizer()?;
    let mut index = VaultIndex::load_or_rebuild(&cfg.vault_dir)?;

    let mut steps: Vec<StepItem> = sessions
        .iter()
        .map(|s| StepItem::pending(s.meta.id.clone()))
        .collect();
    let mut results: Vec<ProcessedSession> = Vec::with_capacity(sessions.len());

    for (idx, session) in sessions.into_iter().enumerate() {
        steps[idx].state = StepState::Active;
        screen.render_steps(
            &format!("Processing ({}/{})...", idx + 1, steps.len()),
            &steps,
        );

        let result =
            process_single_session(cfg, &session, &transcriber, summarizer.as_ref(), &mut index)?;
        index.save(&cfg.vault_dir)?;

        let keep = match disposition {
            AudioDisposition::KeepOgg => true,
            AudioDisposition::Delete => false,
            AudioDisposition::Ask => ask_keep_audio_interactive(screen, &result)?,
        };

        screen.render_steps(
            if keep {
                "Archiving compressed .ogg audio..."
            } else {
                "Cleaning queue files..."
            },
            &steps,
        );
        finalize_session_audio(cfg, &session, &result.slug, keep, false)?;

        steps[idx].label = format!(
            "{} ({:.1}s)",
            result.title,
            result.timings.total.as_secs_f64()
        );
        steps[idx].state = StepState::Done;
        results.push(result);
    }

    let mut summary = vec![
        PanelLine::green(format!("✓ Processed {} recording(s)!", results.len())),
        PanelLine::empty(),
    ];
    for res in results.iter().take(5) {
        summary.push(PanelLine::bold(format!("• {}", res.title)));
        summary.push(PanelLine::dim(format!(
            "  Whisper {:.1}s · LLM {:.1}s · {}",
            res.timings.whisper.as_secs_f64(),
            res.timings.llm.as_secs_f64(),
            file_name_or_full(&res.summary_path)
        )));
    }
    if results.len() > 5 {
        summary.push(PanelLine::dim(format!(
            "… and {} more note(s)",
            results.len() - 5
        )));
    }
    screen.render_panel(&summary);
    screen.wait_enter_to_continue("Press Enter to return to menu...");
    Ok(())
}

fn ask_keep_audio_interactive(
    screen: &mut PinnedScreen,
    result: &ProcessedSession,
) -> Result<bool> {
    let base_info = vec![
        PanelLine::green(format!("✓ Note generated: {}", result.title)),
        PanelLine::dim(format!(
            "Timing: {:.1}s (Whisper {:.1}s · LLM {:.1}s)",
            result.timings.total.as_secs_f64(),
            result.timings.whisper.as_secs_f64(),
            result.timings.llm.as_secs_f64(),
        )),
        PanelLine::empty(),
    ];

    let mut keep_preview = base_info.clone();
    keep_preview.push(PanelLine::normal(
        "Compresses tracks to .ogg (Opus 48 kbps)",
    ));
    keep_preview.push(PanelLine::dim("Stored in <vault>/.audio/ (gitignored)."));

    let mut del_preview = base_info;
    del_preview.push(PanelLine::red("Permanently deletes raw WAV audio files."));
    del_preview.push(PanelLine::dim("Markdown transcript & summary stay safe."));

    let options = [
        SelectOption::new("Keep compressed audio (.ogg in .audio/)", keep_preview),
        SelectOption::new("Delete audio permanently", del_preview),
    ];

    loop {
        let Some(choice) =
            screen.select_with_preview_cancellable("Audio for this recording", &options, 0)?
        else {
            return Ok(true);
        };
        if choice == 0 {
            return Ok(true);
        }

        let confirm_panel = [
            PanelLine::red("Confirm audio deletion"),
            PanelLine::empty(),
            PanelLine::normal(format!("Note: {}", result.title)),
            PanelLine::dim("Your Markdown notes will not be touched."),
        ];
        match screen.confirm_cancellable(
            "Permanently delete raw audio files?",
            &confirm_panel,
            false,
        )? {
            Some(true) => return Ok(false),
            Some(false) => return Ok(true),
            None => continue,
        }
    }
}

fn handle_status_screen(cfg: &Config, screen: &mut PinnedScreen) -> Result<()> {
    screen.set_subtitle("Status");
    let snap = inspect_status(cfg)?;
    let notes_count = count_vault_notes(&cfg.vault_dir);
    let refresh = if snap.active.is_some() {
        Some(500)
    } else {
        None
    };

    let mut labels = Vec::new();
    if snap.active.is_some() {
        labels.push("Open live recording monitor".to_string());
    } else if !snap.pending.is_empty() {
        labels.push(format!("Process queue ({} pending)", snap.pending.len()));
    }
    labels.push("← Back to main menu".to_string());

    let choice = screen.select_with_live_panel("Status", &labels, 0, refresh, |_| {
        let mut lines = vec![PanelLine::bold("System Status"), PanelLine::empty()];
        if let Some(ref active) = snap.active {
            let elapsed = active_elapsed_secs(active);
            let pulse = if elapsed.is_multiple_of(2) {
                "●"
            } else {
                "○"
            };
            lines.push(PanelLine::red(format!(
                "State   : {pulse} Recording ({})",
                format_duration(elapsed)
            )));
            lines.push(PanelLine::normal(format!(
                "Session : {}",
                session_display_name(active)
            )));
            lines.push(PanelLine::normal(format!("PID     : {}", active.pid)));
        } else {
            lines.push(PanelLine::green("State   : Idle (no active recording)"));
        }

        lines.push(PanelLine::normal(format!(
            "Queue   : {} pending recording(s)",
            snap.pending.len()
        )));
        lines.push(PanelLine::normal(format!(
            "Vault   : {} ({notes_count} note(s))",
            cfg.vault_dir.display()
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
        if !snap.pending.is_empty() {
            lines.push(PanelLine::empty());
            for s in snap.pending.iter().rev().take(3) {
                let dur = format_duration(session_duration_secs(s));
                lines.push(PanelLine::dim(format!("  • {} ({dur})", s.meta.id)));
            }
        }
        lines
    })?;

    if choice == Some(0) && labels.len() > 1 {
        if let Some(active) = snap.active {
            return run_live_recording_screen(cfg, screen, active);
        }
        if !snap.pending.is_empty() {
            return handle_process_queue(cfg, screen);
        }
    }
    Ok(())
}

fn handle_config_screen(cfg: &mut Config, screen: &mut PinnedScreen) -> Result<()> {
    screen.set_subtitle("Configuration");
    let path = Config::default_config_path()?;
    if let Some(updated) = run_config_editor(Some(cfg), Some(&path), Some(screen))? {
        *cfg = updated;
    }
    Ok(())
}

fn active_elapsed_secs(active: &ActiveRecording) -> u64 {
    (Local::now() - active.started_at).num_seconds().max(0) as u64
}

fn session_display_name(active: &ActiveRecording) -> String {
    active
        .session_dir
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| active.session_dir.display().to_string())
}

pub fn session_duration_secs(session: &QueuedSession) -> u64 {
    session
        .meta
        .ended_at
        .map(|end| (end - session.meta.started_at).num_seconds().max(0) as u64)
        .unwrap_or(0)
}

pub fn session_audio_bytes(session_dir: &Path) -> u64 {
    let mic = fs::metadata(session_dir.join(MIC_WAV_NAME))
        .map(|m| m.len())
        .unwrap_or(0);
    let sys = fs::metadata(session_dir.join(SYSTEM_WAV_NAME))
        .map(|m| m.len())
        .unwrap_or(0);
    mic + sys
}

fn file_name_or_full(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string())
}

fn provider_label(provider: LlmProvider) -> &'static str {
    match provider {
        LlmProvider::Ollama => "Ollama local",
        LlmProvider::OpenaiCompatible => "API",
    }
}

fn count_vault_notes(dir: &Path) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut count = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        if entry
            .file_name()
            .to_str()
            .is_some_and(|s| s.starts_with('.'))
        {
            continue;
        }
        if path.is_dir() {
            count += count_vault_notes(&path);
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("md"))
        {
            count += 1;
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::{SessionMeta, SessionStatus};
    use chrono::TimeZone;
    use tempfile::tempdir;

    #[test]
    fn computes_session_duration_and_combined_wav_size() {
        let dir = tempdir().expect("tempdir");
        fs::write(dir.path().join(MIC_WAV_NAME), vec![0u8; 4096]).expect("write mic");
        fs::write(dir.path().join(SYSTEM_WAV_NAME), vec![0u8; 2048]).expect("write sys");
        let start = Local.with_ymd_and_hms(2026, 12, 19, 10, 0, 0).unwrap();
        let end = Local.with_ymd_and_hms(2026, 12, 19, 10, 2, 15).unwrap();
        let session = QueuedSession {
            dir: dir.path().to_path_buf(),
            meta: SessionMeta {
                id: "rec-20261219_100000".to_string(),
                started_at: start,
                ended_at: Some(end),
                name: None,
                status: SessionStatus::Pending,
            },
        };

        let secs = session_duration_secs(&session);
        let bytes = session_audio_bytes(&session.dir);

        assert_eq!(secs, 135);
        assert_eq!(bytes, 6144);
    }

    #[test]
    fn builds_queue_picker_with_all_option_only_when_multiple_sessions_exist() {
        let cfg = Config::defaults();
        let start = Local.with_ymd_and_hms(2026, 12, 19, 10, 0, 0).unwrap();
        let s1 = QueuedSession {
            dir: PathBuf::from("s1"),
            meta: SessionMeta {
                id: "rec-20261219_100000".to_string(),
                started_at: start,
                ended_at: None,
                name: None,
                status: SessionStatus::Pending,
            },
        };
        let s2 = QueuedSession {
            dir: PathBuf::from("s2"),
            meta: SessionMeta {
                id: "rec-20261219_110000".to_string(),
                started_at: start,
                ended_at: None,
                name: Some("daily".to_string()),
                status: SessionStatus::Pending,
            },
        };

        let (_, single_actions) = build_queue_picker(&cfg, std::slice::from_ref(&s1));
        let (_, multi_actions) = build_queue_picker(&cfg, &[s1, s2]);

        assert_eq!(
            single_actions,
            vec![
                QueueAction::Single(0),
                QueueAction::Delete,
                QueueAction::Back,
            ]
        );
        assert_eq!(
            multi_actions,
            vec![
                QueueAction::All,
                QueueAction::Single(1),
                QueueAction::Single(0),
                QueueAction::Delete,
                QueueAction::Back,
            ]
        );
    }

    #[test]
    fn deletes_selected_queued_sessions_leaving_others_intact() {
        let dir = tempdir().expect("tempdir");
        let keep_dir = dir.path().join("rec-keep");
        let drop_dir = dir.path().join("rec-drop");
        fs::create_dir_all(&keep_dir).expect("mkdir keep");
        fs::create_dir_all(&drop_dir).expect("mkdir drop");
        fs::write(drop_dir.join(MIC_WAV_NAME), b"wav").expect("write wav");
        let start = Local.with_ymd_and_hms(2026, 12, 19, 10, 0, 0).unwrap();
        let target = QueuedSession {
            dir: drop_dir.clone(),
            meta: SessionMeta {
                id: "rec-drop".to_string(),
                started_at: start,
                ended_at: None,
                name: None,
                status: SessionStatus::Pending,
            },
        };

        let removed = delete_queued_sessions(&[target]).expect("delete queued");

        assert_eq!(removed, 1);
        assert!(!drop_dir.exists());
        assert!(keep_dir.exists());
    }
}
