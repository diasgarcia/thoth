#[cfg(windows)]
pub mod wasapi_capture;

#[cfg(target_os = "linux")]
pub mod linux_capture;

#[cfg(target_os = "macos")]
pub mod macos_capture;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};
use hound::WavReader;
use rubato::{FftFixedIn, Resampler};

pub const TARGET_SAMPLE_RATE: u32 = 16_000;
pub const MIN_NONEMPTY_WAV_BYTES: u64 = 3_200;
pub const MIC_WAV_NAME: &str = "mic.wav";
pub const SYSTEM_WAV_NAME: &str = "system.wav";

pub struct Mono16kResampler {
    channels: usize,
    inner: Option<FftFixedIn<f32>>,
    pending: Vec<f32>,
    delay_to_skip: usize,
}

impl Mono16kResampler {
    pub fn new(src_rate: u32, channels: usize) -> Result<Self> {
        if channels == 0 || src_rate == 0 {
            bail!("invalid audio format: {src_rate} Hz, {channels} channel(s)");
        }
        if src_rate == TARGET_SAMPLE_RATE {
            return Ok(Self {
                channels,
                inner: None,
                pending: Vec::new(),
                delay_to_skip: 0,
            });
        }

        let resampler = FftFixedIn::<f32>::new(
            src_rate as usize,
            TARGET_SAMPLE_RATE as usize,
            1024,
            2,
            1,
        )
        .with_context(|| {
            format!(
                "failed to initialize rubato resampler ({src_rate} Hz -> {TARGET_SAMPLE_RATE} Hz)"
            )
        })?;
        let delay_to_skip = resampler.output_delay();

        Ok(Self {
            channels,
            inner: Some(resampler),
            pending: Vec::with_capacity(2048),
            delay_to_skip,
        })
    }

    pub fn push_interleaved(&mut self, samples_f32: &[f32]) -> Result<Vec<i16>> {
        let frame_count = samples_f32.len() / self.channels;
        if frame_count == 0 {
            return Ok(Vec::new());
        }

        let ch_f = self.channels as f32;
        if self.inner.is_none() {
            let mut out = Vec::with_capacity(frame_count);
            for frame in samples_f32.chunks_exact(self.channels) {
                let mono = frame.iter().copied().sum::<f32>() / ch_f;
                out.push(f32_to_i16(mono));
            }
            return Ok(out);
        }

        self.pending.reserve(frame_count);
        for frame in samples_f32.chunks_exact(self.channels) {
            self.pending.push(frame.iter().copied().sum::<f32>() / ch_f);
        }

        let mut out = Vec::new();
        if let Some(resampler) = self.inner.as_mut() {
            loop {
                let needed = resampler.input_frames_next();
                if self.pending.len() < needed {
                    break;
                }
                let chunk: Vec<f32> = self.pending.drain(..needed).collect();
                let resampled = resampler
                    .process(&[chunk], None)
                    .context("rubato resampling failed")?;
                append_skipping_delay(&resampled[0], &mut self.delay_to_skip, &mut out);
            }
        }
        Ok(out)
    }

    pub fn flush(&mut self) -> Result<Vec<i16>> {
        let mut out = Vec::new();
        if let Some(resampler) = self.inner.as_mut()
            && !self.pending.is_empty()
        {
            let tail = std::mem::take(&mut self.pending);
            let resampled = resampler
                .process_partial(Some(&[tail]), None)
                .context("rubato flush failed")?;
            append_skipping_delay(&resampled[0], &mut self.delay_to_skip, &mut out);
        }
        Ok(out)
    }
}

fn append_skipping_delay(samples: &[f32], delay_to_skip: &mut usize, out: &mut Vec<i16>) {
    if *delay_to_skip >= samples.len() {
        *delay_to_skip -= samples.len();
        return;
    }
    let slice = &samples[*delay_to_skip..];
    *delay_to_skip = 0;
    out.reserve(slice.len());
    for &s in slice {
        out.push(f32_to_i16(s));
    }
}

fn f32_to_i16(sample: f32) -> i16 {
    (sample.clamp(-1.0, 1.0) * i16::MAX as f32) as i16
}

pub fn downsample_to_mono_16k(
    samples_f32: &[f32],
    channels: usize,
    src_rate: u32,
) -> Result<Vec<i16>> {
    if samples_f32.is_empty() || channels == 0 || src_rate == 0 {
        return Ok(Vec::new());
    }
    let mut resampler = Mono16kResampler::new(src_rate, channels)?;
    let mut out = resampler.push_interleaved(samples_f32)?;
    out.extend(resampler.flush()?);
    Ok(out)
}

pub fn resolve_ffmpeg_bin(configured: &Path) -> Result<PathBuf> {
    if configured.is_file() {
        return Ok(configured.to_path_buf());
    }
    let bin_name = crate::platform::exe_name("ffmpeg");
    if let Some(found) = crate::setup::find_on_path(&bin_name) {
        return Ok(found);
    }
    #[cfg(target_os = "macos")]
    {
        for candidate in ["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg"] {
            let path = Path::new(candidate);
            if path.is_file() {
                return Ok(path.to_path_buf());
            }
        }
    }
    bail!(
        "ffmpeg not found at {} or on PATH (run `thoth config` to install it)",
        configured.display()
    );
}

pub fn compress_wav_to_ogg(ffmpeg_bin: &Path, wav_path: &Path, ogg_path: &Path) -> Result<()> {
    if !wav_path.exists() {
        return Ok(());
    }
    if let Some(parent) = ogg_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let mut cmd = Command::new(ffmpeg_bin);
    cmd.args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(wav_path)
        .args([
            "-c:a",
            "libopus",
            "-b:a",
            "48k",
            "-vbr",
            "on",
            "-application",
            "voip",
        ])
        .arg(ogg_path)
        .stdin(Stdio::null());
    crate::platform::configure_background_cmd(&mut cmd);
    let output = cmd
        .output()
        .with_context(|| format!("failed to launch ffmpeg at {}", ffmpeg_bin.display()))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!("ffmpeg exited with {}: {}", output.status, stderr.trim());
    }

    Ok(())
}

pub fn decode_audio_to_wav_16k(
    ffmpeg_bin: &Path,
    input_path: &Path,
    wav_path: &Path,
) -> Result<()> {
    if !input_path.is_file() {
        bail!("audio file not found: {}", input_path.display());
    }
    if let Some(parent) = wav_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let mut cmd = Command::new(ffmpeg_bin);
    cmd.args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(input_path)
        .args([
            "-vn",
            "-sn",
            "-dn",
            "-ar",
            "16000",
            "-ac",
            "1",
            "-c:a",
            "pcm_s16le",
        ])
        .arg(wav_path)
        .stdin(Stdio::null());

    crate::platform::configure_background_cmd(&mut cmd);

    let output = cmd
        .output()
        .with_context(|| format!("failed to launch ffmpeg at {}", ffmpeg_bin.display()))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "ffmpeg decode exited with {}: {}",
            output.status,
            stderr.trim()
        );
    }

    Ok(())
}

pub fn decode_ogg_to_wav_16k(ffmpeg_bin: &Path, ogg_path: &Path, wav_path: &Path) -> Result<()> {
    if !ogg_path.exists() {
        return Ok(());
    }
    decode_audio_to_wav_16k(ffmpeg_bin, ogg_path, wav_path)
}

pub fn read_wav_duration_secs(wav_path: &Path) -> Result<u64> {
    let reader = WavReader::open(wav_path)
        .with_context(|| format!("failed to read decoded WAV {}", wav_path.display()))?;
    let spec = reader.spec();
    if spec.sample_rate == 0 {
        bail!("invalid WAV sample rate (0 Hz) in {}", wav_path.display());
    }
    let frames = u64::from(reader.duration());
    let sample_rate = u64::from(spec.sample_rate);
    Ok((frames + sample_rate / 2) / sample_rate)
}

pub fn record_session_until_stop(session_dir: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        wasapi_capture::record_dual_tracks(session_dir)
    }
    #[cfg(target_os = "linux")]
    {
        linux_capture::record_dual_tracks(session_dir)
    }
    #[cfg(target_os = "macos")]
    {
        macos_capture::record_dual_tracks(session_dir)
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = session_dir;
        bail!("audio capture is not supported on this operating system")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downsamples_stereo_48khz_to_mono_16khz() {
        let stereo_48k: Vec<f32> = vec![0.5; 48_000 * 2];

        let mono_16k = downsample_to_mono_16k(&stereo_48k, 2, 48_000).expect("resample");

        assert!(mono_16k.len() >= 15_500 && mono_16k.len() <= 16_100);
        let mid = mono_16k[mono_16k.len() / 2];
        assert!((mid - 16_383).abs() <= 50);
    }

    #[test]
    fn clamps_out_of_range_float_samples() {
        let hot = vec![2.5, 2.5, -2.5, -2.5];

        let pcm = downsample_to_mono_16k(&hot, 2, 16_000).expect("resample");

        assert_eq!(pcm, vec![i16::MAX, -i16::MAX]);
    }

    #[test]
    fn reads_exact_duration_from_16khz_mono_wav() {
        let dir = tempfile::tempdir().expect("tempdir");
        let wav_path = dir.path().join("sample.wav");
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: TARGET_SAMPLE_RATE,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(&wav_path, spec).expect("create wav");
        for _ in 0..(TARGET_SAMPLE_RATE * 3) {
            writer.write_sample(0i16).expect("write sample");
        }
        writer.finalize().expect("finalize wav");

        let secs = read_wav_duration_secs(&wav_path).expect("read duration");

        assert_eq!(secs, 3);
    }

    #[test]
    fn rejects_invalid_wav_when_reading_duration() {
        let dir = tempfile::tempdir().expect("tempdir");
        let bad_wav = dir.path().join("corrupt.wav");
        fs::write(&bad_wav, b"not-a-wav").expect("write");

        let result = read_wav_duration_secs(&bad_wav);

        assert!(result.is_err());
    }

    #[test]
    fn resolves_existing_configured_ffmpeg_binary() {
        let dir = tempfile::tempdir().expect("tempdir");
        let fake_ffmpeg = dir.path().join(crate::platform::exe_name("ffmpeg"));
        fs::write(&fake_ffmpeg, b"stub").expect("write");

        let resolved = resolve_ffmpeg_bin(&fake_ffmpeg).expect("resolve");

        assert_eq!(resolved, fake_ffmpeg);
    }
}
