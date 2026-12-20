use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use hound::{SampleFormat, WavSpec, WavWriter};

use crate::audio::{MIC_WAV_NAME, SYSTEM_WAV_NAME, TARGET_SAMPLE_RATE};
use crate::setup::find_on_path;
use crate::vault::STOP_FILE_NAME;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxAudioBackend {
    Parec,
    PwRecord,
    FfmpegPulse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackKind {
    Mic,
    SystemLoopback,
}

pub fn detect_linux_backend() -> Option<LinuxAudioBackend> {
    if find_on_path("parec").is_some() {
        Some(LinuxAudioBackend::Parec)
    } else if find_on_path("pw-record").is_some() {
        Some(LinuxAudioBackend::PwRecord)
    } else if find_on_path("ffmpeg").is_some() {
        Some(LinuxAudioBackend::FfmpegPulse)
    } else {
        None
    }
}

pub fn resolve_default_monitor_device() -> String {
    if let Ok(output) = Command::new("pactl")
        .arg("get-default-sink")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        && output.status.success()
    {
        let sink = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if !sink.is_empty() {
            return format!("{sink}.monitor");
        }
    }
    "@DEFAULT_SINK@.monitor".to_string()
}

pub fn build_capture_args(
    backend: LinuxAudioBackend,
    track: TrackKind,
    monitor_device: &str,
) -> (&'static str, Vec<String>) {
    let rate = TARGET_SAMPLE_RATE.to_string();
    match (backend, track) {
        (LinuxAudioBackend::Parec, TrackKind::Mic) => (
            "parec",
            vec![
                "--format=s16le".to_string(),
                format!("--rate={rate}"),
                "--channels=1".to_string(),
                "--latency-msec=40".to_string(),
                "-d".to_string(),
                "@DEFAULT_SOURCE@".to_string(),
            ],
        ),
        (LinuxAudioBackend::Parec, TrackKind::SystemLoopback) => (
            "parec",
            vec![
                "--format=s16le".to_string(),
                format!("--rate={rate}"),
                "--channels=1".to_string(),
                "--latency-msec=40".to_string(),
                "-d".to_string(),
                monitor_device.to_string(),
            ],
        ),
        (LinuxAudioBackend::PwRecord, TrackKind::Mic) => (
            "pw-record",
            vec![
                "--format".to_string(),
                "s16".to_string(),
                "--rate".to_string(),
                rate,
                "--channels".to_string(),
                "1".to_string(),
                "-".to_string(),
            ],
        ),
        (LinuxAudioBackend::PwRecord, TrackKind::SystemLoopback) => (
            "pw-record",
            vec![
                "-P".to_string(),
                "{ stream.capture.sink=true }".to_string(),
                "--format".to_string(),
                "s16".to_string(),
                "--rate".to_string(),
                rate,
                "--channels".to_string(),
                "1".to_string(),
                "-".to_string(),
            ],
        ),
        (LinuxAudioBackend::FfmpegPulse, TrackKind::Mic) => (
            "ffmpeg",
            vec![
                "-hide_banner".to_string(),
                "-loglevel".to_string(),
                "error".to_string(),
                "-f".to_string(),
                "pulse".to_string(),
                "-i".to_string(),
                "default".to_string(),
                "-ar".to_string(),
                rate,
                "-ac".to_string(),
                "1".to_string(),
                "-f".to_string(),
                "s16le".to_string(),
                "pipe:1".to_string(),
            ],
        ),
        (LinuxAudioBackend::FfmpegPulse, TrackKind::SystemLoopback) => (
            "ffmpeg",
            vec![
                "-hide_banner".to_string(),
                "-loglevel".to_string(),
                "error".to_string(),
                "-f".to_string(),
                "pulse".to_string(),
                "-i".to_string(),
                monitor_device.to_string(),
                "-ar".to_string(),
                rate,
                "-ac".to_string(),
                "1".to_string(),
                "-f".to_string(),
                "s16le".to_string(),
                "pipe:1".to_string(),
            ],
        ),
    }
}

pub fn record_dual_tracks(session_dir: &Path) -> Result<()> {
    let backend = detect_linux_backend().context(
        "no Linux audio capture tool found (install `pulseaudio-utils` for `parec`, `pipewire-audio-client-libraries` for `pw-record`, or `ffmpeg`)",
    )?;
    let monitor_device = resolve_default_monitor_device();

    let stop_flag = Arc::new(AtomicBool::new(false));
    let mic_path = session_dir.join(MIC_WAV_NAME);
    let sys_path = session_dir.join(SYSTEM_WAV_NAME);

    let mic_stop = Arc::clone(&stop_flag);
    let mic_monitor = monitor_device.clone();
    let mic_handle = thread::spawn(move || {
        capture_track(backend, TrackKind::Mic, &mic_monitor, &mic_path, &mic_stop)
    });

    let sys_stop = Arc::clone(&stop_flag);
    let sys_handle = thread::spawn(move || {
        capture_track(
            backend,
            TrackKind::SystemLoopback,
            &monitor_device,
            &sys_path,
            &sys_stop,
        )
    });

    let stop_file = session_dir.join(STOP_FILE_NAME);
    while !stop_file.exists() {
        if mic_handle.is_finished() && sys_handle.is_finished() {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    stop_flag.store(true, Ordering::SeqCst);

    let mic_res = mic_handle
        .join()
        .unwrap_or_else(|_| Err(anyhow::anyhow!("mic capture thread panicked")));
    let sys_res = sys_handle
        .join()
        .unwrap_or_else(|_| Err(anyhow::anyhow!("system audio capture thread panicked")));

    if mic_res.is_err() && sys_res.is_err() {
        bail!(
            "both audio capture tracks failed (mic: {:?}; system: {:?})",
            mic_res.err(),
            sys_res.err()
        );
    }

    Ok(())
}

fn capture_track(
    backend: LinuxAudioBackend,
    track: TrackKind,
    monitor_device: &str,
    out_wav: &PathBuf,
    stop_flag: &Arc<AtomicBool>,
) -> Result<()> {
    let (program, args) = build_capture_args(backend, track, monitor_device);
    let mut child = Command::new(program)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("failed to launch `{program}` for {track:?} capture"))?;

    let mut stdout = child
        .stdout
        .take()
        .context("audio capture stdout pipe unavailable")?;

    let spec = WavSpec {
        channels: 1,
        sample_rate: TARGET_SAMPLE_RATE,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };
    let mut writer = WavWriter::create(out_wav, spec)
        .with_context(|| format!("failed to create {}", out_wav.display()))?;

    let child_pid = child.id();
    let killer_stop = Arc::clone(stop_flag);
    let killer_done = Arc::new(AtomicBool::new(false));
    let killer_done_clone = Arc::clone(&killer_done);
    let killer_handle = thread::spawn(move || {
        while !killer_done_clone.load(Ordering::Relaxed) {
            if killer_stop.load(Ordering::Relaxed) {
                let _ = Command::new("kill")
                    .args(["-TERM", &child_pid.to_string()])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
                thread::sleep(Duration::from_millis(250));
                let _ = Command::new("kill")
                    .args(["-KILL", &child_pid.to_string()])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
                break;
            }
            thread::sleep(Duration::from_millis(40));
        }
    });

    // For `pw-record -`, strip the initial 44-byte RIFF/WAV header if present.
    let mut header_checked = backend != LinuxAudioBackend::PwRecord;
    let mut carry: Option<u8> = None;
    let mut buf = [0u8; 8192];

    while let Ok(n) = stdout.read(&mut buf) {
        if n == 0 {
            break;
        }
        let mut slice = &buf[..n];
        if !header_checked {
            header_checked = true;
            if slice.len() >= 44 && &slice[..4] == b"RIFF" {
                slice = &slice[44..];
            }
        }
        write_s16le_bytes(&mut writer, slice, &mut carry)?;
        if stop_flag.load(Ordering::Relaxed) {
            break;
        }
    }

    killer_done.store(true, Ordering::Relaxed);
    let _ = child.kill();
    let _ = child.wait();
    let _ = killer_handle.join();
    writer.finalize().context("failed to finalize WAV writer")?;
    Ok(())
}

fn write_s16le_bytes<W: std::io::Write + std::io::Seek>(
    writer: &mut WavWriter<W>,
    bytes: &[u8],
    carry: &mut Option<u8>,
) -> Result<()> {
    let mut idx = 0;
    if let Some(lo) = carry.take() {
        if let Some(&hi) = bytes.first() {
            let sample = i16::from_le_bytes([lo, hi]);
            writer.write_sample(sample)?;
            idx = 1;
        } else {
            *carry = Some(lo);
            return Ok(());
        }
    }

    let rest = &bytes[idx..];
    let pairs = rest.chunks_exact(2);
    let rem = pairs.remainder();
    for pair in pairs {
        let sample = i16::from_le_bytes([pair[0], pair[1]]);
        writer.write_sample(sample)?;
    }
    if let Some(&b) = rem.first() {
        *carry = Some(b);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn builds_parec_commands_for_mic_and_system_monitor() {
        let (mic_bin, mic_args) =
            build_capture_args(LinuxAudioBackend::Parec, TrackKind::Mic, "sink0.monitor");
        let (sys_bin, sys_args) = build_capture_args(
            LinuxAudioBackend::Parec,
            TrackKind::SystemLoopback,
            "sink0.monitor",
        );

        assert_eq!(mic_bin, "parec");
        assert!(mic_args.contains(&"@DEFAULT_SOURCE@".to_string()));
        assert_eq!(sys_bin, "parec");
        assert!(sys_args.contains(&"sink0.monitor".to_string()));
    }

    #[test]
    fn writes_split_s16le_byte_chunks_preserving_odd_byte_boundaries() {
        let dir = tempdir().expect("tempdir");
        let wav_path = dir.path().join("test.wav");
        let spec = WavSpec {
            channels: 1,
            sample_rate: TARGET_SAMPLE_RATE,
            bits_per_sample: 16,
            sample_format: SampleFormat::Int,
        };
        let mut writer = WavWriter::create(&wav_path, spec).expect("create wav");
        let mut carry = None;
        let expected: Vec<i16> = vec![1000, -2000, 32767];
        let raw: Vec<u8> = expected.iter().flat_map(|s| s.to_le_bytes()).collect();

        write_s16le_bytes(&mut writer, &raw[..3], &mut carry).expect("first half");
        write_s16le_bytes(&mut writer, &raw[3..], &mut carry).expect("second half");
        writer.finalize().expect("finalize");
        let samples: Vec<i16> = hound::WavReader::open(&wav_path)
            .expect("open wav")
            .samples::<i16>()
            .map(|r| r.expect("sample"))
            .collect();

        assert_eq!(carry, None);
        assert_eq!(samples, expected);
    }
}
