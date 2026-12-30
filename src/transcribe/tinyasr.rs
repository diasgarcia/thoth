use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use flate2::read::GzDecoder;
use indicatif::{ProgressBar, ProgressStyle};
use tinyasr::{DEFAULT_BEAM, Files, Models, Transcription, Word};

use crate::transcribe::{Segment, Transcriber};

const MIN_WAV_BYTES: u64 = 3_200;
const EXPECTED_SAMPLE_RATE: u32 = 16_000;
const MAX_TINYASR_THREADS: usize = 8;

pub struct TinyAsrTranscriber {
    pub model_path: PathBuf,
    pub vad_model_path: PathBuf,
    pub language: String,
    loaded: OnceLock<Models>,
}

impl TinyAsrTranscriber {
    pub fn new(model_path: PathBuf, vad_model_path: PathBuf, language: String) -> Self {
        Self {
            model_path,
            vad_model_path,
            language,
            loaded: OnceLock::new(),
        }
    }

    fn models(&self) -> Result<&Models> {
        if let Some(m) = self.loaded.get() {
            return Ok(m);
        }

        if !self.model_path.exists() {
            bail!(
                "TinyASR model not found at {} (run `thoth config` to download it)",
                self.model_path.display()
            );
        }
        if !self.vad_model_path.exists() {
            bail!(
                "TinyASR Silero VAD model not found at {} (run `thoth config` to download it)",
                self.vad_model_path.display()
            );
        }

        let asr_bytes = read_maybe_gzipped(&self.model_path).with_context(|| {
            format!(
                "failed to load TinyASR model from {}",
                self.model_path.display()
            )
        })?;
        let vad_bytes = read_maybe_gzipped(&self.vad_model_path).with_context(|| {
            format!(
                "failed to load TinyASR Silero VAD from {}",
                self.vad_model_path.display()
            )
        })?;

        let mut models = Models::load(Files {
            asr: &asr_bytes,
            vad: &vad_bytes,
        })
        .map_err(|err| anyhow!("failed to initialize TinyASR models: {err}"))?;

        let threads = std::thread::available_parallelism()
            .map(|n| n.get().min(MAX_TINYASR_THREADS))
            .unwrap_or(4);
        models.set_threads(threads);

        let _ = self.loaded.set(models);
        self.loaded
            .get()
            .context("TinyASR model failed to cache after load")
    }
}

pub(crate) fn read_maybe_gzipped(path: &Path) -> Result<Vec<u8>> {
    let raw = fs::read(path).with_context(|| format!("failed to read {}", path.display()))?;
    if raw.len() >= 2 && raw[0] == 0x1f && raw[1] == 0x8b {
        let mut decoder = GzDecoder::new(&raw[..]);
        let mut out = Vec::new();
        decoder
            .read_to_end(&mut out)
            .with_context(|| format!("failed to decompress gzip file {}", path.display()))?;
        return Ok(out);
    }
    Ok(raw)
}

pub(crate) fn normalize_tinyasr_language(lang: &str) -> Option<String> {
    let trimmed = lang.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        return None;
    }
    let primary = trimmed.split(['-', '_']).next().unwrap_or(trimmed).trim();
    if primary.is_empty() {
        None
    } else {
        Some(primary.to_ascii_lowercase())
    }
}

pub(crate) fn format_tinyasr_words(words: &[Word]) -> String {
    let mut out = String::new();
    for (idx, word) in words.iter().enumerate() {
        if idx > 0 && !word.join {
            out.push(' ');
        }
        out.push_str(&word.text);
    }
    out.trim().to_string()
}

fn read_mono_16k_wav(wav_path: &Path) -> Result<Vec<f32>> {
    let mut reader = hound::WavReader::open(wav_path)
        .with_context(|| format!("failed to open WAV at {}", wav_path.display()))?;
    let spec = reader.spec();
    if spec.sample_rate != EXPECTED_SAMPLE_RATE || spec.channels != 1 {
        bail!(
            "TinyASR expects 16 kHz mono WAV (got {} Hz, {} channel(s) at {})",
            spec.sample_rate,
            spec.channels,
            wav_path.display()
        );
    }

    match spec.sample_format {
        hound::SampleFormat::Int => {
            let scale = (1_i64 << (spec.bits_per_sample.saturating_sub(1))) as f32;
            reader
                .samples::<i32>()
                .map(|s| s.map(|v| (v as f32 / scale).clamp(-1.0, 1.0)))
                .collect::<std::result::Result<Vec<_>, _>>()
                .context("failed decoding integer PCM samples")
        }
        hound::SampleFormat::Float => reader
            .samples::<f32>()
            .map(|s| s.map(|v| v.clamp(-1.0, 1.0)))
            .collect::<std::result::Result<Vec<_>, _>>()
            .context("failed decoding float PCM samples"),
    }
}

impl Transcriber for TinyAsrTranscriber {
    fn transcribe(&self, wav_path: &Path, speaker: &str) -> Result<Vec<Segment>> {
        if !wav_path.exists() {
            println!("  - Skipped {speaker} (no audio)");
            return Ok(Vec::new());
        }
        let metadata = fs::metadata(wav_path)?;
        if metadata.len() < MIN_WAV_BYTES {
            println!("  - Skipped {speaker} (no audio)");
            return Ok(Vec::new());
        }

        let started = Instant::now();
        let pb = ProgressBar::new(100);
        let style = ProgressStyle::with_template(
            "  {spinner:.cyan} [{elapsed_precise}] {msg} [{bar:24.cyan/dim}] {pos:>3}% (ETA {eta})",
        )
        .unwrap_or_else(|_| ProgressStyle::default_bar())
        .progress_chars("=> ");
        pb.set_style(style);
        pb.set_message(format!("Transcribing {speaker} (TinyASR)"));
        pb.enable_steady_tick(Duration::from_millis(120));

        let models = match self.models() {
            Ok(m) => m,
            Err(err) => {
                pb.finish_and_clear();
                return Err(err);
            }
        };

        let samples = match read_mono_16k_wav(wav_path) {
            Ok(s) => s,
            Err(err) => {
                pb.finish_and_clear();
                return Err(err);
            }
        };
        if samples.is_empty() {
            pb.finish_and_clear();
            println!("  - Skipped {speaker} (no audio)");
            return Ok(Vec::new());
        }

        let audio_secs = samples.len() as f64 / EXPECTED_SAMPLE_RATE as f64;
        let requested_lang = normalize_tinyasr_language(&self.language);
        let langs_storage: Vec<&str> = match requested_lang.as_deref() {
            Some(code) => vec![code],
            None => Vec::new(),
        };

        let tx = Transcription::new(models, &samples, &langs_storage, DEFAULT_BEAM);
        let mut segments = Vec::new();
        for words in tx {
            let (Some(first), Some(last)) = (words.first(), words.last()) else {
                continue;
            };
            let text = format_tinyasr_words(&words);
            if text.is_empty() {
                continue;
            }
            let start_ms = (first.start.max(0.0) as f64 * 1000.0).round() as u64;
            let end_ms = (last.end.max(first.start.max(0.0)) as f64 * 1000.0).round() as u64;
            if audio_secs > 0.0 {
                let pct = ((last.end.max(0.0) as f64 / audio_secs) * 100.0).clamp(0.0, 100.0);
                pb.set_position(pct as u64);
            }
            segments.push(Segment {
                start_ms,
                end_ms,
                speaker: speaker.to_string(),
                text,
            });
        }

        pb.set_position(100);
        pb.finish_and_clear();

        println!(
            "  ✓ Transcribed {speaker} with TinyASR ({} segments) in {:.1}s",
            segments.len(),
            started.elapsed().as_secs_f64()
        );
        Ok(segments)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write;
    use tempfile::tempdir;

    #[test]
    fn normalizes_language_codes_for_tinyasr_and_maps_auto_to_none() {
        assert_eq!(normalize_tinyasr_language("pt-BR"), Some("pt".to_string()));
        assert_eq!(normalize_tinyasr_language("EN_US"), Some("en".to_string()));
        assert_eq!(normalize_tinyasr_language("auto"), None);
        assert_eq!(normalize_tinyasr_language("   "), None);
    }

    #[test]
    fn formats_tinyasr_words_respecting_join_flag() {
        let words = vec![
            Word {
                text: "Olá,".to_string(),
                start: 0.1,
                end: 0.4,
                join: false,
            },
            Word {
                text: "mundo".to_string(),
                start: 0.5,
                end: 0.9,
                join: false,
            },
            Word {
                text: "!".to_string(),
                start: 0.9,
                end: 1.0,
                join: true,
            },
        ];

        let rendered = format_tinyasr_words(&words);

        assert_eq!(rendered, "Olá, mundo!");
    }

    #[test]
    fn reads_both_plain_and_gzipped_model_files_transparently() {
        let dir = tempdir().expect("tempdir");
        let plain_path = dir.path().join("model.tzf");
        let gz_path = dir.path().join("model.tzf.gz");
        let payload = b"TZF3-sample-model-bytes";
        fs::write(&plain_path, payload).expect("write plain");
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(payload).expect("encode");
        let compressed = encoder.finish().expect("finish gz");
        fs::write(&gz_path, compressed).expect("write gz");

        let plain_read = read_maybe_gzipped(&plain_path).expect("read plain");
        let gz_read = read_maybe_gzipped(&gz_path).expect("read gz");

        assert_eq!(plain_read, payload);
        assert_eq!(gz_read, payload);
    }
}
