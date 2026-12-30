use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use indicatif::{ProgressBar, ProgressStyle};
use serde::Deserialize;
use tempfile::{Builder, TempDir};

use crate::config::Config;
use crate::platform;
use crate::transcribe::{Segment, Transcriber};

const STDERR_TAIL_MAX_LINES: usize = 6;
const WHISPER_OUT_PREFIX: &str = "out";

pub struct WhisperCliTranscriber {
    pub whisper_bin: PathBuf,
    pub model_path: PathBuf,
    pub vad_model: Option<PathBuf>,
    pub language: String,
}

impl WhisperCliTranscriber {
    pub fn new(
        whisper_bin: PathBuf,
        model_path: PathBuf,
        vad_model: Option<PathBuf>,
        language: String,
    ) -> Self {
        Self {
            whisper_bin,
            model_path,
            vad_model,
            language,
        }
    }
}

#[derive(Debug, Deserialize)]
struct WhisperJsonOutput {
    #[serde(default)]
    transcription: Vec<WhisperJsonSegment>,
}

#[derive(Debug, Deserialize)]
struct WhisperJsonSegment {
    offsets: WhisperOffsets,
    text: String,
}

#[derive(Debug, Deserialize)]
struct WhisperOffsets {
    from: u64,
    to: u64,
}

pub fn parse_whisper_json(json_str: &str, speaker: &str) -> Result<Vec<Segment>> {
    let parsed: WhisperJsonOutput =
        serde_json::from_str(json_str).context("failed to parse whisper-cli JSON output")?;

    let mut segments = Vec::new();
    for item in parsed.transcription {
        let cleaned = item.text.trim();
        if cleaned.is_empty() || is_hallucinated_silence(cleaned) {
            continue;
        }
        segments.push(Segment {
            start_ms: item.offsets.from,
            end_ms: item.offsets.to,
            speaker: speaker.to_string(),
            text: cleaned.to_string(),
        });
    }
    Ok(segments)
}

fn is_hallucinated_silence(text: &str) -> bool {
    let lower = text.trim().to_lowercase();
    matches!(
        lower.as_str(),
        "[blank_audio]" | "(blank audio)" | "[music]" | "[silence]" | "(silence)" | "[silêncio]"
    )
}

pub fn parse_whisper_progress_line(line: &str) -> Option<u64> {
    let marker = "progress =";
    let idx = line.find(marker)?;
    let rest = line[idx + marker.len()..].trim_start();
    let pct_end = rest.find('%')?;
    let pct: u64 = rest[..pct_end].trim().parse().ok()?;
    Some(pct.min(100))
}

pub(crate) fn is_whisper_noise_line(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.starts_with("whisper_vad: vad_segment_info:")
        || trimmed.starts_with("whisper_print_progress_callback:")
}

pub(crate) fn push_stderr_tail_line(tail: &mut Vec<String>, line: &str) {
    let trimmed = line.trim();
    if trimmed.is_empty() || is_whisper_noise_line(trimmed) {
        return;
    }
    if tail.len() >= STDERR_TAIL_MAX_LINES {
        tail.remove(0);
    }
    tail.push(trimmed.to_string());
}

fn create_whisper_scratch_dir() -> Result<TempDir> {
    let preferred = Config::default_tools_root().join("tmp");
    if fs::create_dir_all(&preferred).is_ok()
        && let Ok(dir) = Builder::new().prefix("whisper-").tempdir_in(&preferred)
    {
        return Ok(dir);
    }
    Builder::new()
        .prefix("thoth-whisper-")
        .tempdir()
        .context("failed to create temporary directory for whisper-cli output")
}

fn resolve_absolute_path(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

impl Transcriber for WhisperCliTranscriber {
    fn transcribe(&self, wav_path: &Path, speaker: &str) -> Result<Vec<Segment>> {
        if !wav_path.exists() {
            println!("  - Skipped {speaker} (no audio)");
            return Ok(Vec::new());
        }
        let metadata = fs::metadata(wav_path)?;
        // A 16 kHz mono WAV header is 44 bytes; skip empty tracks (< ~0.1s of audio).
        if metadata.len() < 3_200 {
            println!("  - Skipped {speaker} (no audio)");
            return Ok(Vec::new());
        }

        if !self.whisper_bin.exists() {
            bail!(
                "whisper binary not found at {} (run `thoth config` to update path)",
                self.whisper_bin.display()
            );
        }
        if !self.model_path.exists() {
            bail!(
                "whisper model not found at {} (run `thoth config` to update path)",
                self.model_path.display()
            );
        }

        // Run whisper-cli inside a dedicated temp directory and pass a short pure-ASCII
        // relative `-of out` prefix so Windows C++ `std::ofstream` never trips on vault
        // locks, non-ASCII characters, or MAX_PATH limits.
        let scratch_dir = create_whisper_scratch_dir()?;
        let json_path = scratch_dir
            .path()
            .join(format!("{WHISPER_OUT_PREFIX}.json"));
        let abs_model = resolve_absolute_path(&self.model_path);
        let abs_wav = resolve_absolute_path(wav_path);
        let abs_vad = self
            .vad_model
            .as_deref()
            .filter(|p| p.exists())
            .map(resolve_absolute_path);

        let started = Instant::now();
        let pb = ProgressBar::new(100);
        let style = ProgressStyle::with_template(
            "  {spinner:.cyan} [{elapsed_precise}] {msg} [{bar:24.cyan/dim}] {pos:>3}% (ETA {eta})",
        )
        .unwrap_or_else(|_| ProgressStyle::default_bar())
        .progress_chars("=> ");
        pb.set_style(style);
        pb.set_message(format!("Transcribing {speaker}"));
        pb.enable_steady_tick(Duration::from_millis(120));

        let mut cmd = Command::new(&self.whisper_bin);
        cmd.current_dir(scratch_dir.path())
            .arg("-m")
            .arg(&abs_model)
            .arg("-f")
            .arg(&abs_wav)
            .arg("-l")
            .arg(&self.language)
            .arg("-oj")
            .arg("-of")
            .arg(WHISPER_OUT_PREFIX)
            .arg("-pp");

        if let Some(vad_path) = abs_vad.as_deref() {
            cmd.arg("--vad")
                .arg("--vad-model")
                .arg(vad_path)
                .arg("--vad-speech-pad-ms")
                .arg("100");
        }

        if let Some(bin_dir) = self.whisper_bin.parent().filter(|p| p.is_dir()) {
            platform::configure_shared_lib_env(&mut cmd, bin_dir);
        }
        platform::configure_background_cmd(&mut cmd);

        let mut child = cmd
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("failed to launch {}", self.whisper_bin.display()))?;

        let mut stderr_tail: Vec<String> = Vec::new();
        if let Some(mut stderr) = child.stderr.take() {
            let mut buf = [0u8; 512];
            let mut line_buf = String::new();
            while let Ok(n) = stderr.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let chunk = String::from_utf8_lossy(&buf[..n]);
                for ch in chunk.chars() {
                    if ch == '\n' || ch == '\r' {
                        let line = line_buf.trim();
                        if !line.is_empty() {
                            if let Some(pct) = parse_whisper_progress_line(line) {
                                pb.set_position(pct);
                            } else {
                                push_stderr_tail_line(&mut stderr_tail, line);
                            }
                        }
                        line_buf.clear();
                    } else {
                        line_buf.push(ch);
                    }
                }
            }
            let tail = line_buf.trim();
            if !tail.is_empty() {
                if let Some(pct) = parse_whisper_progress_line(tail) {
                    pb.set_position(pct);
                } else {
                    push_stderr_tail_line(&mut stderr_tail, tail);
                }
            }
        }

        let status = child
            .wait()
            .with_context(|| format!("failed waiting for {}", self.whisper_bin.display()))?;
        pb.finish_and_clear();

        if !status.success() {
            bail!(
                "whisper-cli exited with {}: {}",
                status,
                stderr_tail.join(" | ")
            );
        }

        let raw_json = fs::read_to_string(&json_path)
            .with_context(|| format!("whisper-cli did not produce {}", json_path.display()))?;

        let segments = parse_whisper_json(&raw_json, speaker)?;
        println!(
            "  ✓ Transcribed {speaker} ({} segments) in {:.1}s",
            segments.len(),
            started.elapsed().as_secs_f64()
        );
        Ok(segments)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_whisper_json_and_filters_blank_audio_markers() {
        let json = r#"{
            "transcription": [
                { "offsets": { "from": 0, "to": 1200 }, "text": " [BLANK_AUDIO] " },
                { "offsets": { "from": 1500, "to": 4200 }, "text": " Bom dia pessoal. " },
                { "offsets": { "from": 5000, "to": 7100 }, "text": " Vamos revisar a sprint." }
            ]
        }"#;

        let segments = parse_whisper_json(json, "Rafael").expect("parse json");

        assert_eq!(segments.len(), 2);
        assert_eq!(segments[0].start_ms, 1500);
        assert_eq!(segments[0].text, "Bom dia pessoal.");
        assert_eq!(segments[1].speaker, "Rafael");
    }

    #[test]
    fn parses_whisper_progress_lines_and_ignores_unrelated_output() {
        let mid = "whisper_print_progress_callback: progress =  35%";
        let done = "whisper_print_progress_callback: progress = 100%";
        let noise = "whisper_init_from_file_with_params_no_state: loading model";

        let mid_pct = parse_whisper_progress_line(mid);
        let done_pct = parse_whisper_progress_line(done);
        let noise_pct = parse_whisper_progress_line(noise);

        assert_eq!(mid_pct, Some(35));
        assert_eq!(done_pct, Some(100));
        assert_eq!(noise_pct, None);
    }

    #[test]
    fn filters_vad_segment_spam_from_stderr_tail_keeping_actual_error() {
        let mut tail = Vec::new();
        for idx in 0..30 {
            push_stderr_tail_line(
                &mut tail,
                &format!("whisper_vad: vad_segment_info: orig_start: {idx}.00"),
            );
        }
        push_stderr_tail_line(
            &mut tail,
            "whisper_vad: Reduced audio from 18504805 to 7961120 samples (57.0% reduction)",
        );
        push_stderr_tail_line(&mut tail, "open: failed to open 'out.json' for writing");

        assert_eq!(tail.len(), 2);
        assert!(!tail.iter().any(|l| l.contains("vad_segment_info")));
        assert_eq!(
            tail.last().map(String::as_str),
            Some("open: failed to open 'out.json' for writing")
        );
    }
}
