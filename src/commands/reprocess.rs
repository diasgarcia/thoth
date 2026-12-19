use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use chrono::{DateTime, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone};
use tempfile::tempdir;

use crate::audio::{MIC_WAV_NAME, SYSTEM_WAV_NAME, decode_ogg_to_wav_16k};
use crate::commands::process::{ProcessingTimings, build_diarizer, build_transcriber};
use crate::config::Config;
use crate::llm::{Summarizer, SummaryRequest};
use crate::transcribe::diarize::{Diarizer, assign_speakers_to_segments};
use crate::transcribe::{
    Transcriber, merge_segments, render_plain_transcript, render_raw_markdown,
};
use crate::ui::{PanelLine, PinnedScreen, SelectOption, StepItem, StepState, truncate_chars};
use crate::vault::AUDIO_ARCHIVE_DIR_NAME;
use crate::vault::index::{NoteEntry, VaultIndex, normalize_tag};
use crate::vault::markdown::{render_summary_markdown, summary_note_stem, validate_related_links};

const MIC_OGG_NAME: &str = "mic.ogg";
const SYSTEM_OGG_NAME: &str = "system.ogg";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReprocessMode {
    Resummarize,
    FullAudio,
}

#[derive(Debug, Clone)]
pub struct ExistingSession {
    pub session_dir: PathBuf,
    pub session_id: String,
    pub raw_path: PathBuf,
    pub summary_path: Option<PathBuf>,
    pub summary_stem: Option<String>,
    pub display_label: String,
    pub audio_dir: Option<PathBuf>,
    pub started_at: DateTime<Local>,
    pub duration_secs: u64,
}

impl ExistingSession {
    pub fn has_audio(&self) -> bool {
        self.audio_dir.is_some()
    }
}

#[derive(Debug, Clone)]
pub struct ReprocessResult {
    pub raw_path: PathBuf,
    pub summary_path: PathBuf,
    pub title: String,
    pub timings: ProcessingTimings,
}

pub fn list_existing_sessions(vault_dir: &Path) -> Result<Vec<ExistingSession>> {
    let mut sessions = Vec::new();
    if !vault_dir.exists() {
        return Ok(sessions);
    }
    scan_sessions_recursive(vault_dir, vault_dir, &mut sessions)?;
    sessions.sort_by(|a, b| {
        b.started_at
            .cmp(&a.started_at)
            .then_with(|| b.session_id.cmp(&a.session_id))
    });
    Ok(sessions)
}

fn scan_sessions_recursive(
    vault_dir: &Path,
    dir: &Path,
    out: &mut Vec<ExistingSession>,
) -> Result<()> {
    let raw_path = dir.join("raw.md");
    if raw_path.is_file() {
        if let Some(session) = build_existing_session(vault_dir, dir, &raw_path) {
            out.push(session);
        }
        return Ok(());
    }

    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        if let Some(name) = path.file_name().and_then(|n| n.to_str())
            && name.starts_with('.')
        {
            continue;
        }
        scan_sessions_recursive(vault_dir, &path, out)?;
    }
    Ok(())
}

fn build_existing_session(
    vault_dir: &Path,
    session_dir: &Path,
    raw_path: &Path,
) -> Option<ExistingSession> {
    let session_id = session_dir
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "session".to_string());

    let summary_path = find_summary_markdown(session_dir);
    let summary_stem = summary_path
        .as_ref()
        .and_then(|p| p.file_stem())
        .map(|s| s.to_string_lossy().to_string());

    let display_label = summary_path
        .as_ref()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| format!("{session_id}/raw.md"));

    let raw_content = fs::read_to_string(raw_path).unwrap_or_default();
    let started_at = parse_started_at(&raw_content, &session_id).unwrap_or_else(Local::now);
    let duration_secs = summary_path
        .as_ref()
        .and_then(|p| fs::read_to_string(p).ok())
        .and_then(|content| extract_frontmatter_field(&content, "duration"))
        .and_then(|dur| parse_duration_str(&dur))
        .unwrap_or(0);

    let audio_dir = session_dir.strip_prefix(vault_dir).ok().and_then(|rel| {
        let candidate = vault_dir.join(AUDIO_ARCHIVE_DIR_NAME).join(rel);
        if candidate.join(MIC_OGG_NAME).is_file() || candidate.join(SYSTEM_OGG_NAME).is_file() {
            Some(candidate)
        } else {
            None
        }
    });

    Some(ExistingSession {
        session_dir: session_dir.to_path_buf(),
        session_id,
        raw_path: raw_path.to_path_buf(),
        summary_path,
        summary_stem,
        display_label,
        audio_dir,
        started_at,
        duration_secs,
    })
}

fn find_summary_markdown(session_dir: &Path) -> Option<PathBuf> {
    let mut md_files: Vec<PathBuf> = fs::read_dir(session_dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| !n.eq_ignore_ascii_case("raw.md"))
        })
        .collect();
    md_files.sort();
    md_files.into_iter().next()
}

pub fn extract_plain_transcript_from_raw_md(raw_md: &str) -> String {
    let mut lines = raw_md.lines();
    let mut body_lines: Vec<&str> = Vec::new();

    if let Some(first) = lines.next() {
        if first.trim() == "---" {
            for line in lines.by_ref() {
                if line.trim() == "---" {
                    break;
                }
            }
        } else {
            body_lines.push(first);
        }
    }
    body_lines.extend(lines);

    let mut out = Vec::new();
    for line in body_lines {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("# Raw Transcript")
            || trimmed == "_No speech detected._"
        {
            continue;
        }
        out.push(strip_markdown_bold_speaker(trimmed));
    }
    out.join("\n")
}

fn strip_markdown_bold_speaker(line: &str) -> String {
    if let Some(after_ts) = line.strip_prefix('[')
        && let Some((ts, rest)) = after_ts.split_once("] **")
        && let Some((speaker, text)) = rest.split_once("**: ")
    {
        return format!("[{ts}] {speaker}: {text}");
    }
    line.to_string()
}

pub fn parse_duration_str(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    if trimmed.contains(':') {
        let parts: Vec<u64> = trimmed
            .split(':')
            .map(|p| p.trim().parse::<u64>().ok())
            .collect::<Option<Vec<_>>>()?;
        return match parts.as_slice() {
            [m, s] => Some(m * 60 + s),
            [h, m, s] => Some(h * 3600 + m * 60 + s),
            _ => None,
        };
    }

    let mut total = 0u64;
    let mut found = false;
    for token in trimmed.split_whitespace() {
        if let Some(h) = token.strip_suffix('h').and_then(|v| v.parse::<u64>().ok()) {
            total += h * 3600;
            found = true;
        } else if let Some(m) = token.strip_suffix('m').and_then(|v| v.parse::<u64>().ok()) {
            total += m * 60;
            found = true;
        } else if let Some(s) = token.strip_suffix('s').and_then(|v| v.parse::<u64>().ok()) {
            total += s;
            found = true;
        }
    }
    found.then_some(total)
}

fn extract_frontmatter_field(content: &str, key: &str) -> Option<String> {
    let mut lines = content.lines();
    if lines.next()?.trim() != "---" {
        return None;
    }
    let prefix = format!("{key}:");
    for line in lines {
        let trimmed = line.trim();
        if trimmed == "---" {
            break;
        }
        if let Some(val) = trimmed.strip_prefix(&prefix) {
            return Some(val.trim().trim_matches('"').trim_matches('\'').to_string());
        }
    }
    None
}

fn parse_started_at(raw_md: &str, session_id: &str) -> Option<DateTime<Local>> {
    if let (Some(date_str), Some(time_str)) = (
        extract_frontmatter_field(raw_md, "date"),
        extract_frontmatter_field(raw_md, "time"),
    ) && let (Ok(d), Ok(t)) = (
        NaiveDate::parse_from_str(&date_str, "%Y-%m-%d"),
        NaiveTime::parse_from_str(&time_str, "%H:%M:%S"),
    ) {
        let naive = NaiveDateTime::new(d, t);
        if let Some(dt) = Local.from_local_datetime(&naive).earliest() {
            return Some(dt);
        }
    }

    if let Some(rest) = session_id.strip_prefix("rec-")
        && rest.len() >= 15
        && let Ok(naive) = NaiveDateTime::parse_from_str(&rest[..15], "%Y%m%d_%H%M%S")
        && let Some(dt) = Local.from_local_datetime(&naive).earliest()
    {
        return Some(dt);
    }

    None
}

pub fn reprocess_session(
    cfg: &Config,
    session: &ExistingSession,
    mode: ReprocessMode,
    transcriber: Option<&dyn Transcriber>,
    diarizer: Option<&dyn Diarizer>,
    summarizer: &dyn Summarizer,
    index: &mut VaultIndex,
) -> Result<ReprocessResult> {
    let total_start = Instant::now();
    let mut whisper_elapsed = Duration::ZERO;
    let mut diarization_elapsed = Duration::ZERO;

    let plain_transcript = match mode {
        ReprocessMode::Resummarize => {
            let raw_md = fs::read_to_string(&session.raw_path)
                .with_context(|| format!("failed to read {}", session.raw_path.display()))?;
            extract_plain_transcript_from_raw_md(&raw_md)
        }
        ReprocessMode::FullAudio => {
            let audio_dir = session.audio_dir.as_ref().with_context(|| {
                format!(
                    "no archived .ogg audio found for '{}' in .audio/",
                    session.display_label
                )
            })?;
            let transcriber =
                transcriber.context("transcriber is required for full audio reprocessing")?;
            let temp = tempdir().context("failed to create temp folder for audio decode")?;
            let mic_wav = temp.path().join(MIC_WAV_NAME);
            let sys_wav = temp.path().join(SYSTEM_WAV_NAME);

            let mic_ogg = audio_dir.join(MIC_OGG_NAME);
            let sys_ogg = audio_dir.join(SYSTEM_OGG_NAME);
            decode_ogg_to_wav_16k(&cfg.ffmpeg_bin, &mic_ogg, &mic_wav)?;
            decode_ogg_to_wav_16k(&cfg.ffmpeg_bin, &sys_ogg, &sys_wav)?;

            let whisper_start = Instant::now();
            let mic_segments = if mic_wav.is_file() {
                transcriber.transcribe(&mic_wav, &cfg.speaker_name)?
            } else {
                Vec::new()
            };
            let mut sys_segments = if sys_wav.is_file() {
                transcriber.transcribe(&sys_wav, "Call")?
            } else {
                Vec::new()
            };
            whisper_elapsed = whisper_start.elapsed();

            if let Some(diarizer) = diarizer
                && !sys_segments.is_empty()
                && sys_wav.is_file()
            {
                let diarize_start = Instant::now();
                match diarizer.diarize(&sys_wav) {
                    Ok(turns) => {
                        sys_segments = assign_speakers_to_segments(sys_segments, &turns, "Call");
                        diarization_elapsed = diarize_start.elapsed();
                    }
                    Err(err) => {
                        eprintln!("  ⚠ Speaker diarization skipped: {err:#}");
                    }
                }
            }

            let merged = merge_segments(mic_segments, sys_segments);
            let raw_md = render_raw_markdown(session.started_at, &session.session_id, &merged);
            fs::write(&session.raw_path, raw_md)
                .with_context(|| format!("failed to update {}", session.raw_path.display()))?;

            render_plain_transcript(&merged)
        }
    };

    let old_stem = session.summary_stem.as_deref();
    let recent: Vec<&NoteEntry> = index
        .recent_notes(50)
        .into_iter()
        .filter(|n| old_stem.is_none_or(|old| n.file != old))
        .collect();
    let known_files: Vec<String> = index
        .known_note_files()
        .into_iter()
        .filter(|f| old_stem.is_none_or(|old| *f != old))
        .map(ToString::to_string)
        .collect();
    let known_refs: Vec<&str> = known_files.iter().map(String::as_str).collect();

    let llm_start = Instant::now();
    let req = SummaryRequest {
        transcript: if plain_transcript.is_empty() {
            "(empty recording)"
        } else {
            &plain_transcript
        },
        user_title_hint: None,
        summary_language: &cfg.summary_language,
        existing_tags: &index.tags,
        recent_notes: &recent,
    };
    let summary = summarizer.summarize(&req)?;
    let llm_elapsed = llm_start.elapsed();

    let valid_related = validate_related_links(&summary.related, &known_refs);
    let note_stem = summary_note_stem(session.started_at, &summary.title);
    let summary_md = render_summary_markdown(
        session.started_at,
        session.duration_secs,
        &summary,
        &valid_related,
    );
    let new_summary_path = session.session_dir.join(format!("{note_stem}.md"));
    fs::write(&new_summary_path, summary_md)
        .with_context(|| format!("failed to write {}", new_summary_path.display()))?;

    if let Some(ref old_path) = session.summary_path
        && old_path != &new_summary_path
        && old_path.is_file()
    {
        let _ = fs::remove_file(old_path);
    }
    if let Some(old) = old_stem
        && old != note_stem
    {
        index.remove_note_by_file(old);
    }

    let clean_tags: Vec<String> = summary
        .tags
        .iter()
        .map(|t| normalize_tag(t))
        .filter(|t| !t.is_empty())
        .collect();

    index.upsert_note(
        NoteEntry {
            title: summary.title.clone(),
            file: note_stem,
            date: session.started_at.format("%Y-%m-%d").to_string(),
            tags: clean_tags,
        },
        &summary.new_tags,
    );

    Ok(ReprocessResult {
        raw_path: session.raw_path.clone(),
        summary_path: new_summary_path,
        title: summary.title,
        timings: ProcessingTimings {
            whisper: whisper_elapsed,
            diarization: diarization_elapsed,
            llm: llm_elapsed,
            total: total_start.elapsed(),
        },
    })
}

pub fn run_reprocess_cli(cfg: &Config, full: bool, all: bool, last: Option<usize>) -> Result<()> {
    let mode = if full {
        ReprocessMode::FullAudio
    } else {
        ReprocessMode::Resummarize
    };
    let mut sessions = list_existing_sessions(&cfg.vault_dir)?;
    if mode == ReprocessMode::FullAudio {
        sessions.retain(ExistingSession::has_audio);
    }
    if sessions.is_empty() {
        if mode == ReprocessMode::FullAudio {
            println!("No existing notes with archived .ogg audio found in .audio/.");
        } else {
            println!("No processed notes (raw.md) found in vault.");
        }
        return Ok(());
    }

    let selected: Vec<ExistingSession> = if all {
        sessions
    } else if let Some(n) = last {
        sessions.into_iter().take(n.max(1)).collect()
    } else {
        let labels: Vec<String> = sessions
            .iter()
            .map(|s| format_session_picker_label(s, mode))
            .collect();
        let Some(indices) = dialoguer::MultiSelect::new()
            .with_prompt("Select notes to reprocess (Space to toggle, Enter to confirm)")
            .items(&labels)
            .interact_opt()?
        else {
            println!("Reprocess cancelled.");
            return Ok(());
        };
        if indices.is_empty() {
            println!("No notes selected.");
            return Ok(());
        }
        indices
            .into_iter()
            .filter_map(|i| sessions.get(i).cloned())
            .collect()
    };

    let transcriber = (mode == ReprocessMode::FullAudio).then(|| build_transcriber(cfg));
    let diarizer = (mode == ReprocessMode::FullAudio)
        .then(|| build_diarizer(cfg))
        .flatten();
    let summarizer = cfg.build_summarizer()?;
    let mut index = VaultIndex::load_or_rebuild(&cfg.vault_dir)?;

    let total = selected.len();
    for (idx, session) in selected.iter().enumerate() {
        println!(
            "\n[{}/{}] Reprocessing {}...",
            idx + 1,
            total,
            session.display_label
        );
        let res = reprocess_session(
            cfg,
            session,
            mode,
            transcriber.as_ref().map(|t| t as &dyn Transcriber),
            diarizer.as_ref().map(|d| d as &dyn Diarizer),
            summarizer.as_ref(),
            &mut index,
        )?;
        index.save(&cfg.vault_dir)?;
        println!("  Summary: {}", res.summary_path.display());
        println!(
            "  Timing:  {:.1}s total (Whisper {:.1}s · Diarize {:.1}s · LLM {:.1}s)",
            res.timings.total.as_secs_f64(),
            res.timings.whisper.as_secs_f64(),
            res.timings.diarization.as_secs_f64(),
            res.timings.llm.as_secs_f64(),
        );
    }

    println!("\nDone.");
    Ok(())
}

pub fn run_reprocess_interactive(cfg: &Config, screen: &mut PinnedScreen) -> Result<()> {
    screen.set_subtitle("Reprocess Notes");
    let all_sessions = list_existing_sessions(&cfg.vault_dir)?;
    if all_sessions.is_empty() {
        screen.render_panel(&[
            PanelLine::bold("No processed notes found"),
            PanelLine::empty(),
            PanelLine::dim(format!("Vault: {}", cfg.vault_dir.display())),
            PanelLine::dim("Process a recording first to generate notes."),
        ]);
        screen.wait_enter_to_continue("Press Enter or Esc to return...");
        return Ok(());
    }

    let audio_sessions: Vec<ExistingSession> = all_sessions
        .iter()
        .filter(|s| s.has_audio())
        .cloned()
        .collect();

    loop {
        let llm_preview = build_mode_preview(
            "Re-summarize from raw.md (LLM only)",
            &format!("Model: {}", cfg.llm_model),
            &all_sessions,
            "Fast: keeps raw.md and regenerates summary, tags & links.",
        );
        let full_preview = build_mode_preview(
            "Full reprocess from archived .ogg audio",
            &format!(
                "Whisper + {} + {}",
                if cfg.diarization_enabled {
                    "Diarization"
                } else {
                    "No diarize"
                },
                cfg.llm_model
            ),
            &audio_sessions,
            if audio_sessions.is_empty() {
                "No recordings have saved .ogg audio in .audio/."
            } else {
                "Re-runs Whisper + Diarization + LLM and updates raw.md."
            },
        );

        let mode_options = [
            SelectOption::new(
                format!(
                    "Re-summarize with LLM only ({} note(s))",
                    all_sessions.len()
                ),
                llm_preview,
            ),
            SelectOption::new(
                format!(
                    "Full reprocess from .audio/*.ogg ({} with audio)",
                    audio_sessions.len()
                ),
                full_preview,
            ),
            SelectOption::new(
                "← Back to main menu",
                vec![PanelLine::dim("Return to Control Center.")],
            ),
        ];

        let Some(mode_choice) =
            screen.select_with_preview_cancellable("Choose reprocess mode", &mode_options, 0)?
        else {
            return Ok(());
        };
        let (mode, candidates) = match mode_choice {
            0 => (ReprocessMode::Resummarize, all_sessions.clone()),
            1 => {
                if audio_sessions.is_empty() {
                    screen.render_panel(&[
                        PanelLine::gold("No archived .ogg audio available"),
                        PanelLine::empty(),
                        PanelLine::dim("Keep audio as .ogg when processing to enable"),
                        PanelLine::dim("full Whisper + Diarization reprocessing later."),
                    ]);
                    screen.wait_enter_to_continue("Press Enter or Esc to go back...");
                    continue;
                }
                (ReprocessMode::FullAudio, audio_sessions.clone())
            }
            _ => return Ok(()),
        };

        let labels: Vec<String> = candidates
            .iter()
            .map(|s| format_session_picker_label(s, mode))
            .collect();

        let Some(picked_indices) =
            screen.multi_select_with_live_panel("Select notes", &labels, |hovered, checked| {
                build_notes_multiselect_panel(&candidates, mode, hovered, checked)
            })?
        else {
            continue;
        };
        if picked_indices.is_empty() {
            continue;
        }

        let selected: Vec<ExistingSession> = picked_indices
            .into_iter()
            .filter_map(|i| candidates.get(i).cloned())
            .collect();

        let confirm_panel = build_confirm_reprocess_panel(cfg, mode, &selected);
        if screen.confirm_cancellable(
            &format!("Reprocess {} selected note(s) now?", selected.len()),
            &confirm_panel,
            true,
        )? != Some(true)
        {
            continue;
        }

        let transcriber = (mode == ReprocessMode::FullAudio).then(|| build_transcriber(cfg));
        let diarizer = (mode == ReprocessMode::FullAudio)
            .then(|| build_diarizer(cfg))
            .flatten();
        let summarizer = cfg.build_summarizer()?;
        let mut index = VaultIndex::load_or_rebuild(&cfg.vault_dir)?;

        let mut steps: Vec<StepItem> = selected
            .iter()
            .map(|s| StepItem::pending(truncate_chars(&s.display_label, 42)))
            .collect();
        let mut results: Vec<ReprocessResult> = Vec::with_capacity(selected.len());

        for (idx, session) in selected.iter().enumerate() {
            steps[idx].state = StepState::Active;
            screen.render_steps(
                &format!("Reprocessing ({}/{})...", idx + 1, steps.len()),
                &steps,
            );

            let res = reprocess_session(
                cfg,
                session,
                mode,
                transcriber.as_ref().map(|t| t as &dyn Transcriber),
                diarizer.as_ref().map(|d| d as &dyn Diarizer),
                summarizer.as_ref(),
                &mut index,
            )?;
            index.save(&cfg.vault_dir)?;

            steps[idx].label = format!(
                "{} ({:.1}s)",
                truncate_chars(&res.title, 34),
                res.timings.total.as_secs_f64()
            );
            steps[idx].state = StepState::Done;
            results.push(res);
        }

        let mut summary = vec![
            PanelLine::green(format!("✓ Reprocessed {} note(s)!", results.len())),
            PanelLine::empty(),
        ];
        for res in results.iter().take(5) {
            summary.push(PanelLine::bold(format!("• {}", res.title)));
            let timing = if res.timings.whisper > Duration::ZERO {
                format!(
                    "  Whisper {:.1}s · Diarize {:.1}s · LLM {:.1}s",
                    res.timings.whisper.as_secs_f64(),
                    res.timings.diarization.as_secs_f64(),
                    res.timings.llm.as_secs_f64()
                )
            } else {
                format!("  LLM {:.1}s", res.timings.llm.as_secs_f64())
            };
            summary.push(PanelLine::dim(timing));
        }
        if results.len() > 5 {
            summary.push(PanelLine::dim(format!(
                "… and {} more note(s)",
                results.len() - 5
            )));
        }
        screen.render_panel(&summary);
        screen.wait_enter_to_continue("Press Enter or Esc to return to menu...");
        return Ok(());
    }
}

fn format_session_picker_label(session: &ExistingSession, mode: ReprocessMode) -> String {
    if mode == ReprocessMode::Resummarize && session.has_audio() {
        format!("{} [audio]", session.display_label)
    } else {
        session.display_label.clone()
    }
}

fn build_mode_preview(
    heading: &str,
    sub: &str,
    sessions: &[ExistingSession],
    footer: &str,
) -> Vec<PanelLine> {
    let mut lines = vec![
        PanelLine::gold(heading),
        PanelLine::cyan(sub),
        PanelLine::empty(),
    ];
    if sessions.is_empty() {
        lines.push(PanelLine::dim("No matching notes in vault."));
    } else {
        lines.push(PanelLine::bold(format!(
            "Vault notes ({} available):",
            sessions.len()
        )));
        for s in sessions.iter().take(6) {
            let mark = if s.has_audio() { "♪ " } else { "· " };
            lines.push(PanelLine::normal(format!("  {mark}{}", s.display_label)));
        }
        if sessions.len() > 6 {
            lines.push(PanelLine::dim(format!(
                "  … and {} more",
                sessions.len() - 6
            )));
        }
    }
    lines.push(PanelLine::empty());
    lines.push(PanelLine::dim(footer));
    lines
}

fn build_notes_multiselect_panel(
    candidates: &[ExistingSession],
    mode: ReprocessMode,
    hovered: usize,
    checked: &[bool],
) -> Vec<PanelLine> {
    let selected_count = checked.iter().filter(|&&c| c).count();
    let mode_tag = match mode {
        ReprocessMode::Resummarize => "Re-summarize (LLM only)",
        ReprocessMode::FullAudio => "Full reprocess (Whisper + Diarize + LLM)",
    };
    let mut lines = vec![
        PanelLine::gold(mode_tag),
        PanelLine::cyan(if selected_count == 0 {
            format!("Selected: current item (of {})", candidates.len())
        } else {
            format!("Selected: {selected_count} / {} note(s)", candidates.len())
        }),
        PanelLine::empty(),
    ];

    let max_list = 9usize;
    let total = candidates.len();
    let start = if total <= max_list || hovered < max_list / 2 {
        0
    } else {
        (hovered - max_list / 2).min(total - max_list)
    };
    let end = (start + max_list).min(total);

    for i in start..end {
        let s = &candidates[i];
        let box_str = if checked[i] { "[x]" } else { "[ ]" };
        let ptr = if i == hovered { "❯" } else { " " };
        let text = format!("{ptr} {box_str} {}", s.display_label);
        if i == hovered {
            lines.push(PanelLine::cyan(text));
        } else if checked[i] {
            lines.push(PanelLine::green(text));
        } else {
            lines.push(PanelLine::normal(text));
        }
    }
    if end < total {
        lines.push(PanelLine::dim(format!("  … {} more below", total - end)));
    }
    lines
}

fn build_confirm_reprocess_panel(
    cfg: &Config,
    mode: ReprocessMode,
    selected: &[ExistingSession],
) -> Vec<PanelLine> {
    let mut lines = vec![
        PanelLine::bold(match mode {
            ReprocessMode::Resummarize => "Confirm LLM re-summarization",
            ReprocessMode::FullAudio => "Confirm full audio reprocessing",
        }),
        PanelLine::empty(),
        PanelLine::normal(format!("LLM     : {}", cfg.llm_model)),
    ];
    if mode == ReprocessMode::FullAudio {
        lines.push(PanelLine::normal(format!(
            "Diarize : {}",
            if cfg.diarization_enabled {
                "Enabled (ONNX)"
            } else {
                "Disabled"
            }
        )));
    }
    lines.push(PanelLine::empty());
    for s in selected.iter().take(5) {
        lines.push(PanelLine::cyan(format!("  • {}", s.display_label)));
    }
    if selected.len() > 5 {
        lines.push(PanelLine::dim(format!(
            "  … and {} more",
            selected.len() - 5
        )));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::SummaryOutput;
    use crate::vault::ensure_vault_layout;

    struct FakeLlm {
        title: String,
    }

    impl Summarizer for FakeLlm {
        fn summarize(&self, _req: &SummaryRequest<'_>) -> Result<SummaryOutput> {
            Ok(SummaryOutput {
                title: self.title.clone(),
                overview: "Updated overview from newer model.".to_string(),
                key_points: vec!["Reprocessed key point".to_string()],
                decisions: vec![],
                action_items: vec![],
                tags: vec!["architecture".to_string()],
                new_tags: vec![],
                related: vec![],
            })
        }
    }

    #[test]
    fn extracts_plain_transcript_stripping_frontmatter_and_bold_speakers() {
        let raw_md = "\
---
date: 2026-12-19
time: \"14:00:00\"
session_id: \"rec-20261219_140000\"
type: raw-transcript
---

# Raw Transcript — rec-20261219_140000

[00:12] **Speaker 1**: Let's ship today.
[00:25] **Rafael**: Agreed!
";

        let plain = extract_plain_transcript_from_raw_md(raw_md);

        assert_eq!(
            plain,
            "[00:12] Speaker 1: Let's ship today.\n[00:25] Rafael: Agreed!"
        );
    }

    #[test]
    fn parses_human_duration_strings_into_seconds() {
        let mm_ss = parse_duration_str("05:00");
        let hh_mm_ss = parse_duration_str("01:05:10");
        let secs_only = parse_duration_str("45s");
        let mins_secs = parse_duration_str("12m 30s");

        assert_eq!(mm_ss, Some(300));
        assert_eq!(hh_mm_ss, Some(3910));
        assert_eq!(secs_only, Some(45));
        assert_eq!(mins_secs, Some(750));
    }

    #[test]
    fn discovers_processed_sessions_and_detects_matching_ogg_audio() {
        let dir = tempdir().expect("tempdir");
        let vault = dir.path();
        ensure_vault_layout(vault).expect("layout");

        let s1 = vault.join("2026/12/18/rec-20261218_100000-alpha");
        let s2 = vault.join("2026/12/19/rec-20261219_150000-beta");
        fs::create_dir_all(&s1).expect("mkdir s1");
        fs::create_dir_all(&s2).expect("mkdir s2");
        fs::write(
            s1.join("raw.md"),
            "---\ndate: 2026-12-18\ntime: \"10:00:00\"\n---\n[00:01] **Call**: Old call\n",
        )
        .expect("write raw 1");
        fs::write(s1.join("2026-12-18 - Alpha Sync.md"), "# Alpha").expect("write md 1");
        fs::write(
            s2.join("raw.md"),
            "---\ndate: 2026-12-19\ntime: \"15:00:00\"\n---\n[00:01] **Call**: New call\n",
        )
        .expect("write raw 2");
        fs::write(s2.join("2026-12-19 - Beta Sync.md"), "# Beta").expect("write md 2");

        let audio2 = vault.join(".audio/2026/12/19/rec-20261219_150000-beta");
        fs::create_dir_all(&audio2).expect("mkdir audio2");
        fs::write(audio2.join("system.ogg"), b"fake-ogg").expect("write ogg");

        let found = list_existing_sessions(vault).expect("list sessions");

        assert_eq!(found.len(), 2);
        assert_eq!(found[0].display_label, "2026-12-19 - Beta Sync.md");
        assert!(found[0].has_audio());
        assert_eq!(found[1].display_label, "2026-12-18 - Alpha Sync.md");
        assert!(!found[1].has_audio());
    }

    #[test]
    fn resummarizes_existing_note_and_replaces_old_summary_file_and_index_entry() {
        let dir = tempdir().expect("tempdir");
        let vault = dir.path();
        ensure_vault_layout(vault).expect("layout");
        let session_dir = vault.join("2026/12/19/rec-20261219_140000-old");
        fs::create_dir_all(&session_dir).expect("mkdir session");
        let raw_path = session_dir.join("raw.md");
        let old_summary = session_dir.join("2026-12-19 - Old Title.md");
        fs::write(
            &raw_path,
            "---\ndate: 2026-12-19\ntime: \"14:00:00\"\n---\n[00:05] **Rafael**: Let's migrate.\n",
        )
        .expect("write raw");
        fs::write(
            &old_summary,
            "---\ndate: 2026-12-19\nduration: \"05:00\"\ntags: [old]\n---\n# Old Title\n",
        )
        .expect("write old summary");

        let mut cfg = Config::defaults();
        cfg.vault_dir = vault.to_path_buf();
        let sessions = list_existing_sessions(vault).expect("list");
        let mut index = VaultIndex::load_or_rebuild(vault).expect("load index");
        let llm = FakeLlm {
            title: "Better Migration Summary".to_string(),
        };

        let result = reprocess_session(
            &cfg,
            &sessions[0],
            ReprocessMode::Resummarize,
            None,
            None,
            &llm,
            &mut index,
        )
        .expect("reprocess");

        assert!(!old_summary.exists());
        assert!(result.summary_path.exists());
        assert!(
            result
                .summary_path
                .ends_with("2026-12-19 - Better Migration Summary.md")
        );
        let body = fs::read_to_string(&result.summary_path).expect("read new summary");
        assert!(body.contains("duration: \"05:00\""));
        assert!(body.contains("Updated overview from newer model."));
        assert_eq!(index.notes.len(), 1);
        assert_eq!(index.notes[0].file, "2026-12-19 - Better Migration Summary");
    }
}
