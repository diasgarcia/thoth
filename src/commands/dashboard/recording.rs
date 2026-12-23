use anyhow::Result;
use chrono::Local;

use crate::commands::record::{start_recording, stop_recording};
use crate::config::Config;
use crate::ui::{PanelLine, PinnedScreen, SelectOption};
use crate::vault::markdown::format_duration;
use crate::vault::{ActiveRecording, list_pending_sessions};

use super::queue::{delete_queued_sessions, process_sessions_interactive};

pub(super) fn handle_start_recording(cfg: &Config, screen: &mut PinnedScreen) -> Result<()> {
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

pub(super) fn run_live_recording_screen(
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

pub(super) fn active_elapsed_secs(active: &ActiveRecording) -> u64 {
    (Local::now() - active.started_at).num_seconds().max(0) as u64
}

pub(super) fn session_display_name(active: &ActiveRecording) -> String {
    active
        .session_dir
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| active.session_dir.display().to_string())
}
