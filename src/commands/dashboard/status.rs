use anyhow::Result;

use crate::commands::record::inspect_status;
use crate::config::Config;
use crate::ui::{PanelLine, PinnedScreen};
use crate::vault::count_markdown_notes;
use crate::vault::markdown::format_duration;

use super::queue::{handle_process_queue, session_duration_secs};
use super::recording::{active_elapsed_secs, run_live_recording_screen, session_display_name};
use super::{file_name_or_full, provider_label};

pub(super) fn handle_status_screen(cfg: &Config, screen: &mut PinnedScreen) -> Result<()> {
    screen.set_subtitle("Status");
    let snap = inspect_status(cfg)?;
    let notes_count = count_markdown_notes(&cfg.vault_dir);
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
