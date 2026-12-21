use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Local};
use indicatif::{ProgressBar, ProgressStyle};
use tempfile::tempdir;

use crate::audio::{
    MIC_WAV_NAME, MIN_NONEMPTY_WAV_BYTES, SYSTEM_WAV_NAME, decode_audio_to_wav_16k,
    read_wav_duration_secs, resolve_ffmpeg_bin,
};
use crate::commands::process::{
    ProcessedSession, SessionOutputInput, archive_single_wav_track, build_diarizer,
    build_transcriber, synthesize_and_write_session,
};
use crate::commands::uninstall::format_bytes;
use crate::config::Config;
use crate::llm::Summarizer;
use crate::transcribe::diarize::{Diarizer, assign_speakers_to_segments};
use crate::transcribe::{Transcriber, merge_segments};
use crate::ui::{
    PanelLine, PinnedScreen, SelectOption, StepItem, StepState, truncate_chars, wrap_text,
};
use crate::vault::ensure_vault_layout;
use crate::vault::index::VaultIndex;
use crate::vault::markdown::format_duration;

const MIC_OGG_NAME: &str = "mic.ogg";
const SYSTEM_OGG_NAME: &str = "system.ogg";
const MULTI_SPEAKER_FALLBACK: &str = "Speaker";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportMode {
    MultiSpeaker,
    Solo,
}

impl ImportMode {
    pub fn wav_name(self) -> &'static str {
        match self {
            Self::MultiSpeaker => SYSTEM_WAV_NAME,
            Self::Solo => MIC_WAV_NAME,
        }
    }

    pub fn ogg_name(self) -> &'static str {
        match self {
            Self::MultiSpeaker => SYSTEM_OGG_NAME,
            Self::Solo => MIC_OGG_NAME,
        }
    }
}

pub struct ImportWavParams<'a> {
    pub wav_path: &'a Path,
    pub started_at: DateTime<Local>,
    pub duration_secs: u64,
    pub name: Option<&'a str>,
    pub mode: ImportMode,
}

pub fn normalize_input_path(raw: &str) -> PathBuf {
    let mut trimmed = raw.trim();
    if let Some(after_amp) = trimmed.strip_prefix("& ") {
        let candidate = after_amp.trim();
        if candidate.starts_with('"') || candidate.starts_with('\'') {
            trimmed = candidate;
        }
    }
    let was_quoted = trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')));
    if was_quoted {
        trimmed = trimmed[1..trimmed.len() - 1].trim();
    }

    #[cfg(unix)]
    let owned = if !was_quoted && trimmed.contains('\\') && !Path::new(trimmed).exists() {
        unescape_posix_path(trimmed)
    } else {
        trimmed.to_string()
    };
    #[cfg(not(unix))]
    let owned = trimmed.to_string();

    let cleaned = owned.as_str();
    if let Some(rest) = cleaned
        .strip_prefix("~/")
        .or_else(|| cleaned.strip_prefix("~\\"))
        && let Some(home) = dirs::home_dir()
    {
        return home.join(rest);
    }

    if cleaned == "~"
        && let Some(home) = dirs::home_dir()
    {
        return home;
    }

    PathBuf::from(cleaned)
}

pub fn unescape_posix_path(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(next) = chars.next() {
                out.push(next);
            } else {
                out.push('\\');
            }
        } else {
            out.push(ch);
        }
    }
    out
}

pub fn validate_source_file(path: &Path) -> Result<PathBuf> {
    if !path.exists() {
        bail!("audio file not found: {}", path.display());
    }
    if !path.is_file() {
        bail!("expected a file path, got a directory: {}", path.display());
    }
    Ok(path.to_path_buf())
}

pub fn resolve_file_started_at(path: &Path) -> DateTime<Local> {
    fs::metadata(path)
        .ok()
        .and_then(|meta| meta.modified().ok())
        .map(DateTime::<Local>::from)
        .unwrap_or_else(Local::now)
}

pub fn validate_decoded_wav(wav_path: &Path) -> Result<u64> {
    let meta = fs::metadata(wav_path)
        .with_context(|| format!("decoded WAV not found at {}", wav_path.display()))?;
    if meta.len() < MIN_NONEMPTY_WAV_BYTES {
        bail!("no decodable audio stream found in input file");
    }
    let duration_secs = read_wav_duration_secs(wav_path)?;
    if duration_secs == 0 {
        bail!("decoded audio is too short (< 1s) to transcribe");
    }
    Ok(duration_secs)
}

pub fn process_imported_wav(
    cfg: &Config,
    params: &ImportWavParams<'_>,
    transcriber: &dyn Transcriber,
    diarizer: Option<&dyn Diarizer>,
    summarizer: &dyn Summarizer,
    index: &mut VaultIndex,
) -> Result<ProcessedSession> {
    let total_start = Instant::now();
    let base_speaker = match params.mode {
        ImportMode::Solo => cfg.speaker_name.as_str(),
        ImportMode::MultiSpeaker => MULTI_SPEAKER_FALLBACK,
    };

    let whisper_start = Instant::now();
    let mut segments = transcriber.transcribe(params.wav_path, base_speaker)?;
    let whisper_elapsed = whisper_start.elapsed();

    let diarization_elapsed = if params.mode == ImportMode::MultiSpeaker
        && let Some(diarizer) = diarizer
        && !segments.is_empty()
        && params.wav_path.is_file()
    {
        let diarize_start = Instant::now();
        match diarizer.diarize(params.wav_path) {
            Ok(turns) => {
                segments = assign_speakers_to_segments(segments, &turns, MULTI_SPEAKER_FALLBACK);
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

    let merged = merge_segments(Vec::new(), segments);
    let fallback_id = format!("rec-{}", params.started_at.format("%Y%m%d_%H%M%S"));

    synthesize_and_write_session(
        cfg,
        &SessionOutputInput {
            started_at: params.started_at,
            duration_secs: params.duration_secs,
            user_title_hint: params.name,
            fallback_session_id: &fallback_id,
            segments: &merged,
            whisper_elapsed,
            diarization_elapsed,
            total_start,
        },
        summarizer,
        index,
    )
}

pub fn run_import_cli(
    cfg: &Config,
    path: &Path,
    name: Option<String>,
    solo: bool,
    keep_audio: bool,
) -> Result<()> {
    ensure_vault_layout(&cfg.vault_dir)?;

    let source = validate_source_file(path)?;
    let ffmpeg_bin = resolve_ffmpeg_bin(&cfg.ffmpeg_bin)?;
    let started_at = resolve_file_started_at(&source);
    let mode = if solo {
        ImportMode::Solo
    } else {
        ImportMode::MultiSpeaker
    };

    let display_name = file_name_display(&source);
    println!("Importing {display_name}...");

    let temp = tempdir().context("failed to create temp folder for audio decode")?;
    let wav_path = temp.path().join(mode.wav_name());

    let decode_started = Instant::now();
    let spinner = ProgressBar::new_spinner();
    let style = ProgressStyle::with_template("  {spinner:.cyan} [{elapsed_precise}] {msg}")
        .unwrap_or_else(|_| ProgressStyle::default_spinner());
    spinner.set_style(style);
    spinner.set_message("Decoding audio to 16 kHz mono WAV...".to_string());
    spinner.enable_steady_tick(Duration::from_millis(120));

    let decode_res = decode_audio_to_wav_16k(&ffmpeg_bin, &source, &wav_path);
    spinner.finish_and_clear();
    decode_res?;

    let duration_secs = validate_decoded_wav(&wav_path)?;
    println!(
        "  ✓ Decoded audio ({}) in {:.1}s",
        format_duration(duration_secs),
        decode_started.elapsed().as_secs_f64()
    );

    let transcriber = build_transcriber(cfg);
    let diarizer = (mode == ImportMode::MultiSpeaker)
        .then(|| build_diarizer(cfg))
        .flatten();
    let summarizer = cfg.build_summarizer()?;
    let mut index = VaultIndex::load_or_rebuild(&cfg.vault_dir)?;

    let result = process_imported_wav(
        cfg,
        &ImportWavParams {
            wav_path: &wav_path,
            started_at,
            duration_secs,
            name: name.as_deref(),
            mode,
        },
        &transcriber,
        diarizer.as_ref().map(|d| d as &dyn Diarizer),
        summarizer.as_ref(),
        &mut index,
    )?;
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

    if keep_audio {
        archive_single_wav_track(
            &ffmpeg_bin,
            &wav_path,
            &result.output_dir,
            &cfg.vault_dir,
            mode.ogg_name(),
            true,
        )?;
    }

    println!("\nDone.");
    Ok(())
}

pub fn run_import_interactive(cfg: &Config, screen: &mut PinnedScreen) -> Result<()> {
    screen.set_subtitle("Import Audio");
    ensure_vault_layout(&cfg.vault_dir)?;
    let ffmpeg_bin = resolve_ffmpeg_bin(&cfg.ffmpeg_bin)?;

    loop {
        let path_panel = [
            PanelLine::gold("Import an external audio file"),
            PanelLine::empty(),
            PanelLine::normal("Formats : .m4a, .mp3, .ogg, .wav, .mp4, .webm, ..."),
            PanelLine::normal(format!("Vault   : {}", cfg.vault_dir.display())),
            PanelLine::empty(),
            PanelLine::dim("Type or drag-and-drop a file path here."),
            PanelLine::dim("Your original file is never moved or modified."),
            PanelLine::dim("Press Esc to return to the main menu."),
        ];

        let Some(raw_input) =
            screen.input_cancellable("Audio file path", &path_panel, None, false, false)?
        else {
            return Ok(());
        };

        let normalized = normalize_input_path(&raw_input);
        let source = match validate_source_file(&normalized) {
            Ok(valid) => valid,
            Err(err) => {
                let mut err_panel = vec![PanelLine::red("Invalid audio file"), PanelLine::empty()];
                for line in wrap_text(&format!("{err:#}"), 54) {
                    err_panel.push(PanelLine::normal(line));
                }
                err_panel.push(PanelLine::empty());
                err_panel.push(PanelLine::dim("Press Enter or Esc to try another path."));
                screen.render_panel(&err_panel);
                screen.wait_enter_to_continue("Press Enter or Esc to continue...");
                continue;
            }
        };

        let file_name = file_name_display(&source);
        let file_size = fs::metadata(&source).map(|m| m.len()).unwrap_or(0);
        let started_at = resolve_file_started_at(&source);

        let mode = match ask_import_mode_interactive(cfg, screen, &file_name, file_size)? {
            Some(mode) => mode,
            None => continue,
        };

        let name_panel = [
            PanelLine::gold("Optional title / session name"),
            PanelLine::empty(),
            PanelLine::normal(format!("File : {}", truncate_chars(&file_name, 42))),
            PanelLine::normal(format!(
                "Mode : {}",
                match mode {
                    ImportMode::MultiSpeaker => "Meeting (multi-speaker)",
                    ImportMode::Solo => "Voice note (solo)",
                }
            )),
            PanelLine::empty(),
            PanelLine::dim("Type an optional short name (e.g. product-sync)"),
            PanelLine::dim("or press Enter to let the LLM generate a title."),
            PanelLine::dim("Press Esc to go back."),
        ];

        let Some(raw_name) = screen.input_cancellable(
            "Recording name (optional)",
            &name_panel,
            None,
            true,
            false,
        )?
        else {
            continue;
        };
        let name = {
            let trimmed = raw_name.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        };

        let temp = tempdir().context("failed to create temp folder for audio decode")?;
        let wav_path = temp.path().join(mode.wav_name());
        let will_diarize = mode == ImportMode::MultiSpeaker && cfg.diarization_enabled;

        let mut steps = vec![
            StepItem::pending("Decode audio to 16 kHz mono WAV (FFmpeg)"),
            StepItem::pending("Transcribe with Whisper + Silero VAD"),
            StepItem {
                label: "Diarize speakers (ONNX)".to_string(),
                state: if will_diarize {
                    StepState::Pending
                } else {
                    StepState::Skipped
                },
            },
            StepItem::pending("Summarize & link Obsidian note (LLM)"),
        ];

        steps[0].state = StepState::Active;
        screen.render_steps("Importing audio...", &steps);
        decode_audio_to_wav_16k(&ffmpeg_bin, &source, &wav_path)?;
        let duration_secs = validate_decoded_wav(&wav_path)?;
        steps[0].label = format!("Decoded audio ({})", format_duration(duration_secs));
        steps[0].state = StepState::Done;

        let total_start = Instant::now();
        let transcriber = build_transcriber(cfg);
        let diarizer = (mode == ImportMode::MultiSpeaker)
            .then(|| build_diarizer(cfg))
            .flatten();
        let summarizer = cfg.build_summarizer()?;
        let mut index = VaultIndex::load_or_rebuild(&cfg.vault_dir)?;

        let base_speaker = match mode {
            ImportMode::Solo => cfg.speaker_name.as_str(),
            ImportMode::MultiSpeaker => MULTI_SPEAKER_FALLBACK,
        };

        steps[1].state = StepState::Active;
        screen.render_steps("Transcribing audio...", &steps);
        let whisper_start = Instant::now();
        let mut segments = transcriber.transcribe(&wav_path, base_speaker)?;
        let whisper_elapsed = whisper_start.elapsed();
        steps[1].label = format!(
            "Transcribed {} segment(s) ({:.1}s)",
            segments.len(),
            whisper_elapsed.as_secs_f64()
        );
        steps[1].state = StepState::Done;

        let diarization_elapsed = if let Some(ref diarizer) = diarizer
            && !segments.is_empty()
            && wav_path.is_file()
        {
            steps[2].state = StepState::Active;
            screen.render_steps("Diarizing speakers...", &steps);
            let diarize_start = Instant::now();
            match diarizer.diarize(&wav_path) {
                Ok(turns) => {
                    segments =
                        assign_speakers_to_segments(segments, &turns, MULTI_SPEAKER_FALLBACK);
                    let elapsed = diarize_start.elapsed();
                    steps[2].label = format!("Diarized speakers ({:.1}s)", elapsed.as_secs_f64());
                    steps[2].state = StepState::Done;
                    elapsed
                }
                Err(_) => {
                    steps[2].label = "Diarization skipped (error)".to_string();
                    steps[2].state = StepState::Skipped;
                    Duration::ZERO
                }
            }
        } else {
            Duration::ZERO
        };

        steps[3].state = StepState::Active;
        screen.render_steps("Generating Obsidian note...", &steps);
        let merged = merge_segments(Vec::new(), segments);
        let fallback_id = format!("rec-{}", started_at.format("%Y%m%d_%H%M%S"));
        let result = synthesize_and_write_session(
            cfg,
            &SessionOutputInput {
                started_at,
                duration_secs,
                user_title_hint: name.as_deref(),
                fallback_session_id: &fallback_id,
                segments: &merged,
                whisper_elapsed,
                diarization_elapsed,
                total_start,
            },
            summarizer.as_ref(),
            &mut index,
        )?;
        index.save(&cfg.vault_dir)?;
        steps[3].label = format!("Summarized ({:.1}s)", result.timings.llm.as_secs_f64());
        steps[3].state = StepState::Done;

        let archived_dir = if ask_archive_imported_audio_interactive(screen, &result)? {
            steps.push(StepItem {
                label: "Archiving compressed .ogg audio...".to_string(),
                state: StepState::Active,
            });
            screen.render_steps("Archiving audio...", &steps);
            let dir = archive_single_wav_track(
                &ffmpeg_bin,
                &wav_path,
                &result.output_dir,
                &cfg.vault_dir,
                mode.ogg_name(),
                false,
            )?;
            if let Some(last) = steps.last_mut() {
                last.label = "Archived compressed .ogg".to_string();
                last.state = StepState::Done;
            }
            Some(dir)
        } else {
            None
        };

        let timing_line = if result.timings.diarization > Duration::ZERO {
            format!(
                "Timing  : {:.1}s (Whisper {:.1}s · Diarize {:.1}s · LLM {:.1}s)",
                result.timings.total.as_secs_f64(),
                result.timings.whisper.as_secs_f64(),
                result.timings.diarization.as_secs_f64(),
                result.timings.llm.as_secs_f64(),
            )
        } else {
            format!(
                "Timing  : {:.1}s (Whisper {:.1}s · LLM {:.1}s)",
                result.timings.total.as_secs_f64(),
                result.timings.whisper.as_secs_f64(),
                result.timings.llm.as_secs_f64(),
            )
        };

        let mut summary = vec![
            PanelLine::green(format!("✓ Imported: {}", result.title)),
            PanelLine::empty(),
            PanelLine::normal(format!(
                "Note    : {}",
                file_name_display(&result.summary_path)
            )),
            PanelLine::normal(format!("Length  : {}", format_duration(duration_secs))),
            PanelLine::dim(timing_line),
            PanelLine::empty(),
        ];
        if let Some(archive) = archived_dir {
            summary.push(PanelLine::cyan(format!(
                "Audio   : archived .ogg ({})",
                truncate_chars(&archive.display().to_string(), 34)
            )));
        } else {
            summary.push(PanelLine::dim(
                "Audio   : not archived (original file stays untouched)",
            ));
        }

        screen.render_panel(&summary);
        screen.wait_enter_to_continue("Press Enter or Esc to return to menu...");
        return Ok(());
    }
}

fn ask_import_mode_interactive(
    cfg: &Config,
    screen: &mut PinnedScreen,
    file_name: &str,
    file_size: u64,
) -> Result<Option<ImportMode>> {
    let header = vec![
        PanelLine::normal(format!("File : {}", truncate_chars(file_name, 42))),
        PanelLine::normal(format!("Size : {}", format_bytes(file_size))),
        PanelLine::empty(),
    ];

    let mut meeting_preview = vec![PanelLine::gold("Meeting / multiple speakers")];
    meeting_preview.extend(header.clone());
    if cfg.diarization_enabled {
        meeting_preview.push(PanelLine::cyan(
            "Runs ONNX speaker diarization (Speaker 1, Speaker 2, ...).",
        ));
    } else {
        meeting_preview.push(PanelLine::dim(
            "Diarization is disabled in config — labels speech as Speaker.",
        ));
    }
    meeting_preview.push(PanelLine::dim(
        "Best for in-person meetings, interviews, or external calls.",
    ));

    let mut solo_preview = vec![PanelLine::gold("Voice note / solo")];
    solo_preview.extend(header);
    solo_preview.push(PanelLine::cyan(format!(
        "Attributes all speech to {} and skips diarization.",
        cfg.speaker_name
    )));
    solo_preview.push(PanelLine::dim(
        "Best for personal voice memos or solo recordings.",
    ));

    let options = [
        SelectOption::new("Meeting / multiple speakers (diarization)", meeting_preview),
        SelectOption::new(
            format!("Voice note / solo ({}, no diarization)", cfg.speaker_name),
            solo_preview,
        ),
    ];

    let Some(choice) = screen.select_with_preview_cancellable("Audio type", &options, 0)? else {
        return Ok(None);
    };

    Ok(Some(if choice == 0 {
        ImportMode::MultiSpeaker
    } else {
        ImportMode::Solo
    }))
}

fn ask_archive_imported_audio_interactive(
    screen: &mut PinnedScreen,
    result: &ProcessedSession,
) -> Result<bool> {
    let timing = if result.timings.diarization > Duration::ZERO {
        format!(
            "Timing: {:.1}s (Whisper {:.1}s · Diarize {:.1}s · LLM {:.1}s)",
            result.timings.total.as_secs_f64(),
            result.timings.whisper.as_secs_f64(),
            result.timings.diarization.as_secs_f64(),
            result.timings.llm.as_secs_f64(),
        )
    } else {
        format!(
            "Timing: {:.1}s (Whisper {:.1}s · LLM {:.1}s)",
            result.timings.total.as_secs_f64(),
            result.timings.whisper.as_secs_f64(),
            result.timings.llm.as_secs_f64(),
        )
    };

    let base_info = vec![
        PanelLine::green(format!("✓ Note generated: {}", result.title)),
        PanelLine::dim(timing),
        PanelLine::empty(),
    ];

    let mut keep_preview = base_info.clone();
    keep_preview.push(PanelLine::normal(
        "Saves a compressed .ogg copy in <vault>/.audio/ (gitignored).",
    ));
    keep_preview.push(PanelLine::dim(
        "Enables `thoth reprocess --full` even if you delete the original.",
    ));

    let mut skip_preview = base_info;
    skip_preview.push(PanelLine::normal(
        "Skips archiving in .audio/ and discards only the temp WAV.",
    ));
    skip_preview.push(PanelLine::green(
        "Your original audio file stays completely untouched.",
    ));

    let options = [
        SelectOption::new("Archive compressed .ogg in .audio/", keep_preview),
        SelectOption::new("Skip archiving (original stays untouched)", skip_preview),
    ];

    let Some(choice) =
        screen.select_with_preview_cancellable("Archive audio in vault?", &options, 0)?
    else {
        return Ok(false);
    };

    Ok(choice == 0)
}

fn file_name_display(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    use chrono::TimeZone;

    use crate::llm::{SummaryOutput, SummaryRequest};
    use crate::transcribe::Segment;
    use crate::transcribe::diarize::DiarizationTurn;

    struct StubTranscriber;

    impl Transcriber for StubTranscriber {
        fn transcribe(&self, _wav_path: &Path, speaker: &str) -> Result<Vec<Segment>> {
            Ok(vec![
                Segment {
                    start_ms: 1_000,
                    end_ms: 4_000,
                    speaker: speaker.to_string(),
                    text: "First statement.".to_string(),
                },
                Segment {
                    start_ms: 4_500,
                    end_ms: 8_000,
                    speaker: speaker.to_string(),
                    text: "Second statement.".to_string(),
                },
            ])
        }
    }

    struct TrackingDiarizer {
        called: AtomicBool,
    }

    impl Diarizer for TrackingDiarizer {
        fn diarize(&self, _wav_path: &Path) -> Result<Vec<DiarizationTurn>> {
            self.called.store(true, Ordering::SeqCst);
            Ok(vec![
                DiarizationTurn {
                    start_ms: 900,
                    end_ms: 4_100,
                    speaker_id: 0,
                },
                DiarizationTurn {
                    start_ms: 4_400,
                    end_ms: 8_100,
                    speaker_id: 1,
                },
            ])
        }
    }

    struct StubSummarizer;

    impl Summarizer for StubSummarizer {
        fn summarize(&self, _req: &SummaryRequest<'_>) -> Result<SummaryOutput> {
            Ok(SummaryOutput {
                title: "Imported Meeting".to_string(),
                overview: "Summary of imported audio.".to_string(),
                key_points: vec!["Point one".to_string()],
                decisions: vec![],
                action_items: vec![],
                tags: vec!["imported".to_string()],
                new_tags: vec![],
                related: vec![],
            })
        }
    }

    #[test]
    fn normalizes_drag_and_drop_quoted_paths_and_whitespace() {
        let double_quoted = r#"  "D:\recordings\voice note.m4a"  "#;
        let single_quoted = "  '/tmp/meeting.ogg' ";
        let ps_drag = r#"& 'C:\Users\rafael\Documents\Gravações de som\memo.m4a'"#;

        let normalized_double = normalize_input_path(double_quoted);
        let normalized_single = normalize_input_path(single_quoted);
        let normalized_ps = normalize_input_path(ps_drag);

        assert_eq!(
            normalized_double,
            PathBuf::from(r"D:\recordings\voice note.m4a")
        );
        assert_eq!(normalized_single, PathBuf::from("/tmp/meeting.ogg"));
        assert_eq!(
            normalized_ps,
            PathBuf::from(r"C:\Users\rafael\Documents\Gravações de som\memo.m4a")
        );
    }

    #[test]
    fn unescapes_posix_drag_and_drop_backslashes_for_macos_and_linux() {
        let escaped = r"/Users/rafael/Voice\ Memos/Sync\ \(1\).m4a";

        let unescaped = unescape_posix_path(escaped);

        assert_eq!(unescaped, "/Users/rafael/Voice Memos/Sync (1).m4a");
    }

    #[test]
    fn validates_missing_path_and_directory_as_errors() {
        let dir = tempdir().expect("tempdir");
        let missing = dir.path().join("does-not-exist.m4a");

        let missing_res = validate_source_file(&missing);
        let dir_res = validate_source_file(dir.path());

        assert!(missing_res.is_err());
        assert!(dir_res.is_err());
    }

    #[test]
    fn rejects_empty_decoded_wav_file() {
        let dir = tempdir().expect("tempdir");
        let tiny_wav = dir.path().join("tiny.wav");
        fs::write(&tiny_wav, vec![0u8; 44]).expect("write");

        let result = validate_decoded_wav(&tiny_wav);

        assert!(result.is_err());
    }

    #[test]
    fn maps_import_modes_to_expected_wav_and_ogg_track_names() {
        let meeting = ImportMode::MultiSpeaker;
        let solo = ImportMode::Solo;

        let meeting_names = (meeting.wav_name(), meeting.ogg_name());
        let solo_names = (solo.wav_name(), solo.ogg_name());

        assert_eq!(meeting_names, ("system.wav", "system.ogg"));
        assert_eq!(solo_names, ("mic.wav", "mic.ogg"));
    }

    #[test]
    fn diarizes_imported_audio_in_multi_speaker_mode() {
        let dir = tempdir().expect("tempdir");
        let vault_dir = dir.path().join("vault");
        ensure_vault_layout(&vault_dir).expect("vault");
        let wav_path = dir.path().join("system.wav");
        fs::write(&wav_path, vec![0u8; 4_096]).expect("write wav");
        let mut cfg = Config::defaults();
        cfg.vault_dir = vault_dir.clone();
        cfg.speaker_name = "Rafael".to_string();
        let diarizer = TrackingDiarizer {
            called: AtomicBool::new(false),
        };
        let mut index = VaultIndex::load_or_rebuild(&vault_dir).expect("index");
        let started_at = Local.with_ymd_and_hms(2026, 12, 20, 10, 0, 0).unwrap();

        let processed = process_imported_wav(
            &cfg,
            &ImportWavParams {
                wav_path: &wav_path,
                started_at,
                duration_secs: 95,
                name: None,
                mode: ImportMode::MultiSpeaker,
            },
            &StubTranscriber,
            Some(&diarizer),
            &StubSummarizer,
            &mut index,
        )
        .expect("process multi-speaker import");
        let raw = fs::read_to_string(&processed.raw_path).expect("read raw");
        let summary = fs::read_to_string(&processed.summary_path).expect("read summary");

        assert!(diarizer.called.load(Ordering::SeqCst));
        assert!(raw.contains("[00:01] **Speaker 1**: First statement."));
        assert!(raw.contains("[00:04] **Speaker 2**: Second statement."));
        assert!(summary.contains("duration: \"01:35\""));
    }

    #[test]
    fn skips_diarization_and_uses_speaker_name_in_solo_mode() {
        let dir = tempdir().expect("tempdir");
        let vault_dir = dir.path().join("vault");
        ensure_vault_layout(&vault_dir).expect("vault");
        let wav_path = dir.path().join("mic.wav");
        fs::write(&wav_path, vec![0u8; 4_096]).expect("write wav");
        let mut cfg = Config::defaults();
        cfg.vault_dir = vault_dir.clone();
        cfg.speaker_name = "Rafael".to_string();
        let diarizer = TrackingDiarizer {
            called: AtomicBool::new(false),
        };
        let mut index = VaultIndex::load_or_rebuild(&vault_dir).expect("index");
        let started_at = Local.with_ymd_and_hms(2026, 12, 20, 11, 30, 0).unwrap();

        let processed = process_imported_wav(
            &cfg,
            &ImportWavParams {
                wav_path: &wav_path,
                started_at,
                duration_secs: 45,
                name: Some("voice-memo"),
                mode: ImportMode::Solo,
            },
            &StubTranscriber,
            Some(&diarizer),
            &StubSummarizer,
            &mut index,
        )
        .expect("process solo import");
        let raw = fs::read_to_string(&processed.raw_path).expect("read raw");

        assert!(!diarizer.called.load(Ordering::SeqCst));
        assert!(raw.contains("[00:01] **Rafael**: First statement."));
        assert!(raw.contains("[00:04] **Rafael**: Second statement."));
        assert!(
            processed
                .output_dir
                .ends_with(Path::new("2026/12/20/rec-20261220_113000-voice-memo"))
        );
    }
}
