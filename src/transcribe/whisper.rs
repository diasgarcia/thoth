use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use indicatif::{ProgressBar, ProgressStyle};
use serde::Deserialize;

use crate::platform;
use crate::transcribe::{Segment, Transcriber};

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

        let out_prefix = wav_path.with_extension("whisper_out");
        let json_path = PathBuf::from(format!("{}.json", out_prefix.display()));
        if json_path.exists() {
            let _ = fs::remove_file(&json_path);
        }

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
        cmd.arg("-m")
            .arg(&self.model_path)
            .arg("-f")
            .arg(wav_path)
            .arg("-l")
            .arg(&self.language)
            .arg("-oj")
            .arg("-of")
            .arg(&out_prefix)
            .arg("-pp");

        if let Some(vad_path) = self.vad_model.as_deref().filter(|p| p.exists()) {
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
                                if stderr_tail.len() >= 20 {
                                    stderr_tail.remove(0);
                                }
                                stderr_tail.push(line.to_string());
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
                    stderr_tail.push(tail.to_string());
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
        let _ = fs::remove_file(&json_path);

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
}
