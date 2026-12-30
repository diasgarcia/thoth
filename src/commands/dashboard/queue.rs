use std::fs;
use std::path::Path;

use anyhow::Result;

use crate::audio::{MIC_WAV_NAME, SYSTEM_WAV_NAME};
use crate::commands::process::{
    AudioDisposition, ProcessedSession, build_transcriber, finalize_session_audio,
    process_single_session,
};
use crate::commands::uninstall::format_bytes;
use crate::config::Config;
use crate::ui::{PanelLine, PinnedScreen, SelectOption, StepItem, StepState};
use crate::vault::index::VaultIndex;
use crate::vault::markdown::format_duration;
use crate::vault::{QueuedSession, ensure_vault_layout, list_pending_sessions};

use super::file_name_or_full;

#[derive(Debug, Clone, PartialEq, Eq)]
enum QueueAction {
    All,
    Single(usize),
    Delete,
    Back,
}

pub(super) fn handle_process_queue(cfg: &Config, screen: &mut PinnedScreen) -> Result<()> {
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
                "ASR            : {}",
                cfg.transcription_display_label()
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
                cfg.transcription_display_label(),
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

pub(super) fn process_sessions_interactive(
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

        let result = process_single_session(
            cfg,
            &session,
            transcriber.as_ref(),
            summarizer.as_ref(),
            &mut index,
        )?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vault::{SessionMeta, SessionStatus};
    use chrono::{Local, TimeZone};
    use std::path::PathBuf;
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
