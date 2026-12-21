use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use chrono::{DateTime, Local};
use dialoguer::{Confirm, Select};
use indicatif::{ProgressBar, ProgressStyle};

use crate::audio::{MIC_WAV_NAME, MIN_NONEMPTY_WAV_BYTES, SYSTEM_WAV_NAME, compress_wav_to_ogg};
use crate::config::Config;
use crate::llm::{Summarizer, SummaryRequest};
use crate::transcribe::diarize::{Diarizer, SherpaDiarizer, assign_speakers_to_segments};
use crate::transcribe::whisper::WhisperCliTranscriber;
use crate::transcribe::{
    Segment, Transcriber, merge_segments, render_plain_transcript, render_raw_markdown,
};
use crate::vault::index::{NoteEntry, VaultIndex, normalize_tag};
use crate::vault::markdown::{
    render_summary_markdown, slugify, summary_note_stem, validate_related_links,
};
use crate::vault::{
    QueuedSession, build_audio_archive_dir, build_audio_archive_dir_for_output,
    build_unique_output_dir, ensure_vault_layout, list_pending_sessions, select_sessions,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioDisposition {
    Ask,
    KeepOgg,
    Delete,
}

#[derive(Debug, Clone, Copy)]
pub struct ProcessingTimings {
    pub whisper: Duration,
    pub diarization: Duration,
    pub llm: Duration,
    pub total: Duration,
}

#[derive(Debug, Clone)]
pub struct ProcessedSession {
    pub output_dir: PathBuf,
    pub raw_path: PathBuf,
    pub summary_path: PathBuf,
    pub title: String,
    pub slug: String,
    pub timings: ProcessingTimings,
}

pub fn build_transcriber(cfg: &Config) -> WhisperCliTranscriber {
    WhisperCliTranscriber::new(
        cfg.whisper_bin.clone(),
        cfg.whisper_model.clone(),
        cfg.whisper_vad_model.clone(),
        cfg.whisper_language.clone(),
    )
}

pub fn build_diarizer(cfg: &Config) -> Option<SherpaDiarizer> {
    if !cfg.diarization_enabled {
        return None;
    }
    Some(SherpaDiarizer {
        bin: cfg.diarization_bin.clone(),
        seg_model: cfg.diarization_seg_model.clone(),
        emb_model: cfg.diarization_emb_model.clone(),
        threshold: cfg.diarization_threshold,
    })
}

pub fn run_process(
    cfg: &Config,
    last: Option<usize>,
    keep_audio: bool,
    delete_audio: bool,
) -> Result<()> {
    ensure_vault_layout(&cfg.vault_dir)?;

    let pending = list_pending_sessions(&cfg.vault_dir)?;
    let selected = select_sessions(pending, last);
    if selected.is_empty() {
        println!("No pending recordings in queue.");
        return Ok(());
    }

    let transcriber = build_transcriber(cfg);
    let summarizer = cfg.build_summarizer()?;

    let disposition = if keep_audio {
        AudioDisposition::KeepOgg
    } else if delete_audio {
        AudioDisposition::Delete
    } else {
        AudioDisposition::Ask
    };

    let mut index = VaultIndex::load_or_rebuild(&cfg.vault_dir)?;
    let total = selected.len();

    for (idx, session) in selected.into_iter().enumerate() {
        println!(
            "\n[{}/{}] Processing {}...",
            idx + 1,
            total,
            session.meta.id
        );
        let result =
            process_single_session(cfg, &session, &transcriber, summarizer.as_ref(), &mut index)?;
        index.save(&cfg.vault_dir)?;

        println!("  Raw:     {}", result.raw_path.display());
        println!("  Summary: {}", result.summary_path.display());
        if result.timings.diarization > Duration::ZERO {
            println!(
                "  Timing:  {:.1}s total (Whisper {:.1}s · Diarize {:.1}s · LLM {:.1}s)",
                result.timings.total.as_secs_f64(),
                result.timings.whisper.as_secs_f64(),
                result.timings.diarization.as_secs_f64(),
                result.timings.llm.as_secs_f64(),
            );
        } else {
            println!(
                "  Timing:  {:.1}s total (Whisper {:.1}s · LLM {:.1}s)",
                result.timings.total.as_secs_f64(),
                result.timings.whisper.as_secs_f64(),
                result.timings.llm.as_secs_f64(),
            );
        }

        handle_audio_after_process(cfg, &session, &result.slug, disposition)?;
    }

    println!("\nDone.");
    Ok(())
}

pub fn process_single_session(
    cfg: &Config,
    session: &QueuedSession,
    transcriber: &dyn Transcriber,
    summarizer: &dyn Summarizer,
    index: &mut VaultIndex,
) -> Result<ProcessedSession> {
    let diarizer = build_diarizer(cfg);
    process_single_session_with_diarizer(
        cfg,
        session,
        transcriber,
        diarizer.as_ref().map(|d| d as &dyn Diarizer),
        summarizer,
        index,
    )
}

pub fn process_single_session_with_diarizer(
    cfg: &Config,
    session: &QueuedSession,
    transcriber: &dyn Transcriber,
    diarizer: Option<&dyn Diarizer>,
    summarizer: &dyn Summarizer,
    index: &mut VaultIndex,
) -> Result<ProcessedSession> {
    let total_start = Instant::now();
    let mic_wav = session.dir.join(MIC_WAV_NAME);
    let sys_wav = session.dir.join(SYSTEM_WAV_NAME);

    let whisper_start = Instant::now();
    let mic_segments = transcriber.transcribe(&mic_wav, &cfg.speaker_name)?;
    let mut sys_segments = transcriber.transcribe(&sys_wav, "Call")?;
    let whisper_elapsed = whisper_start.elapsed();

    let diarization_elapsed = if let Some(diarizer) = diarizer
        && !sys_segments.is_empty()
        && sys_wav.is_file()
    {
        let diarize_start = Instant::now();
        match diarizer.diarize(&sys_wav) {
            Ok(turns) => {
                sys_segments = assign_speakers_to_segments(sys_segments, &turns, "Call");
                diarize_start.elapsed()
            }
            Err(err) => {
                eprintln!("  ⚠ Speaker diarization skipped: {err:#}");
                Duration::ZERO
            }
        }
    } else {
        Duration::ZERO
    };

    let merged = merge_segments(mic_segments, sys_segments);
    let duration_secs = session
        .meta
        .ended_at
        .map(|end| (end - session.meta.started_at).num_seconds().max(0) as u64)
        .unwrap_or(0);

    synthesize_and_write_session(
        cfg,
        &SessionOutputInput {
            started_at: session.meta.started_at,
            duration_secs,
            user_title_hint: session.meta.name.as_deref(),
            fallback_session_id: &session.meta.id,
            segments: &merged,
            whisper_elapsed,
            diarization_elapsed,
            total_start,
        },
        summarizer,
        index,
    )
}

pub struct SessionOutputInput<'a> {
    pub started_at: DateTime<Local>,
    pub duration_secs: u64,
    pub user_title_hint: Option<&'a str>,
    pub fallback_session_id: &'a str,
    pub segments: &'a [Segment],
    pub whisper_elapsed: Duration,
    pub diarization_elapsed: Duration,
    pub total_start: Instant,
}

pub fn synthesize_and_write_session(
    cfg: &Config,
    input: &SessionOutputInput<'_>,
    summarizer: &dyn Summarizer,
    index: &mut VaultIndex,
) -> Result<ProcessedSession> {
    let plain_transcript = render_plain_transcript(input.segments);

    let recent = index.recent_notes(50);
    let known_files = index.known_note_files();

    let llm_start = Instant::now();
    let req = SummaryRequest {
        transcript: if plain_transcript.is_empty() {
            "(empty recording)"
        } else {
            &plain_transcript
        },
        user_title_hint: input.user_title_hint,
        summary_language: &cfg.summary_language,
        existing_tags: &index.tags,
        recent_notes: &recent,
    };
    let summary = summarizer.summarize(&req)?;
    let llm_elapsed = llm_start.elapsed();

    let slug_source = input
        .user_title_hint
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&summary.title);
    let slug = slugify(slug_source);

    let output_dir = build_unique_output_dir(&cfg.vault_dir, input.started_at, &slug);
    fs::create_dir_all(&output_dir)
        .with_context(|| format!("failed to create output dir {}", output_dir.display()))?;

    let final_session_id = output_dir
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| input.fallback_session_id.to_string());

    let raw_md = render_raw_markdown(input.started_at, &final_session_id, input.segments);
    let raw_path = output_dir.join("raw.md");
    fs::write(&raw_path, raw_md)?;

    let valid_related = validate_related_links(&summary.related, &known_files);

    let note_stem = summary_note_stem(input.started_at, &summary.title);
    let summary_md = render_summary_markdown(
        input.started_at,
        input.duration_secs,
        &summary,
        &valid_related,
    );
    let summary_path = output_dir.join(format!("{note_stem}.md"));
    fs::write(&summary_path, summary_md)?;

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
            date: input.started_at.format("%Y-%m-%d").to_string(),
            tags: clean_tags,
        },
        &summary.new_tags,
    );

    Ok(ProcessedSession {
        output_dir,
        raw_path,
        summary_path,
        title: summary.title,
        slug,
        timings: ProcessingTimings {
            whisper: input.whisper_elapsed,
            diarization: input.diarization_elapsed,
            llm: llm_elapsed,
            total: input.total_start.elapsed(),
        },
    })
}

pub fn finalize_session_audio(
    cfg: &Config,
    session: &QueuedSession,
    slug: &str,
    keep: bool,
    verbose: bool,
) -> Result<Option<PathBuf>> {
    let archived = if keep {
        Some(archive_session_audio(cfg, session, slug, verbose)?)
    } else {
        None
    };

    fs::remove_dir_all(&session.dir)
        .with_context(|| format!("failed to clean queue folder {}", session.dir.display()))?;

    if !keep && verbose {
        println!("  Audio deleted.");
    }
    Ok(archived)
}

fn handle_audio_after_process(
    cfg: &Config,
    session: &QueuedSession,
    slug: &str,
    disposition: AudioDisposition,
) -> Result<()> {
    let keep = match disposition {
        AudioDisposition::KeepOgg => true,
        AudioDisposition::Delete => false,
        AudioDisposition::Ask => {
            let options = [
                "Keep compressed audio (.ogg in .audio/, gitignored)",
                "Delete audio permanently",
            ];
            let choice = Select::new()
                .with_prompt("What should thoth do with this recording's audio?")
                .items(&options)
                .default(0)
                .interact()?;

            if choice == 0 {
                true
            } else {
                let confirmed = Confirm::new()
                    .with_prompt("Are you sure you want to permanently delete the audio files?")
                    .default(false)
                    .interact()?;
                !confirmed
            }
        }
    };

    finalize_session_audio(cfg, session, slug, keep, true)?;
    Ok(())
}

fn archive_session_audio(
    cfg: &Config,
    session: &QueuedSession,
    slug: &str,
    verbose: bool,
) -> Result<PathBuf> {
    let archive_dir = build_audio_archive_dir(&cfg.vault_dir, session.meta.started_at, slug);
    let mic_wav = session.dir.join(MIC_WAV_NAME);
    let sys_wav = session.dir.join(SYSTEM_WAV_NAME);

    let started = Instant::now();
    let spinner = ProgressBar::new_spinner();
    let style = ProgressStyle::with_template("  {spinner:.cyan} [{elapsed_precise}] {msg}")
        .unwrap_or_else(|_| ProgressStyle::default_spinner());
    spinner.set_style(style);
    spinner.set_message("Compressing audio to .ogg...".to_string());
    spinner.enable_steady_tick(Duration::from_millis(120));

    let result = (|| -> Result<()> {
        compress_if_nonempty(&cfg.ffmpeg_bin, &mic_wav, &archive_dir.join("mic.ogg"))?;
        compress_if_nonempty(&cfg.ffmpeg_bin, &sys_wav, &archive_dir.join("system.ogg"))?;
        Ok(())
    })();
    spinner.finish_and_clear();
    result?;

    if verbose {
        println!(
            "  ✓ Audio archived (.ogg) in {:.1}s: {}",
            started.elapsed().as_secs_f64(),
            archive_dir.display()
        );
    }
    Ok(archive_dir)
}

pub fn archive_single_wav_track(
    ffmpeg_bin: &Path,
    wav_path: &Path,
    output_dir: &Path,
    vault_dir: &Path,
    ogg_name: &str,
    verbose: bool,
) -> Result<PathBuf> {
    let archive_dir = build_audio_archive_dir_for_output(vault_dir, output_dir);
    let started = Instant::now();

    let spinner = if verbose {
        let pb = ProgressBar::new_spinner();
        let style = ProgressStyle::with_template("  {spinner:.cyan} [{elapsed_precise}] {msg}")
            .unwrap_or_else(|_| ProgressStyle::default_spinner());
        pb.set_style(style);
        pb.set_message("Compressing audio to .ogg...".to_string());
        pb.enable_steady_tick(Duration::from_millis(120));
        Some(pb)
    } else {
        None
    };

    let result = compress_if_nonempty(ffmpeg_bin, wav_path, &archive_dir.join(ogg_name));
    if let Some(pb) = spinner {
        pb.finish_and_clear();
    }
    result?;

    if verbose {
        println!(
            "  ✓ Audio archived (.ogg) in {:.1}s: {}",
            started.elapsed().as_secs_f64(),
            archive_dir.display()
        );
    }
    Ok(archive_dir)
}

fn compress_if_nonempty(ffmpeg_bin: &Path, wav: &Path, ogg: &Path) -> Result<()> {
    if wav.exists() && fs::metadata(wav)?.len() >= MIN_NONEMPTY_WAV_BYTES {
        compress_wav_to_ogg(ffmpeg_bin, wav, ogg)?;
    }
    Ok(())
}
