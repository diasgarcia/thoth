use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use hound::{SampleFormat, WavSpec, WavWriter};
use wasapi::{Direction, SampleType, ShareMode, WaveFormat, get_default_device, initialize_mta};

use crate::audio::{MIC_WAV_NAME, Mono16kResampler, SYSTEM_WAV_NAME, TARGET_SAMPLE_RATE};
use crate::vault::STOP_FILE_NAME;

// Ignore small OS scheduling jitter (<80 ms) so normal continuous streams are never padded.
const SILENCE_GAP_THRESHOLD_SAMPLES: u64 = (TARGET_SAMPLE_RATE as u64 * 80) / 1000;

pub fn record_dual_tracks(session_dir: &Path) -> Result<()> {
    let stop_flag = Arc::new(AtomicBool::new(false));
    let stop_file = session_dir.join(STOP_FILE_NAME);
    let started_at = Instant::now();

    let mic_path = session_dir.join(MIC_WAV_NAME);
    let sys_path = session_dir.join(SYSTEM_WAV_NAME);

    let mic_stop = Arc::clone(&stop_flag);
    let mic_handle = thread::spawn(move || {
        capture_track(Direction::Capture, false, &mic_path, started_at, mic_stop)
    });

    let sys_stop = Arc::clone(&stop_flag);
    let sys_handle = thread::spawn(move || {
        capture_track(Direction::Render, true, &sys_path, started_at, sys_stop)
    });

    while !stop_file.exists() {
        thread::sleep(Duration::from_millis(100));
    }
    stop_flag.store(true, Ordering::SeqCst);

    let mic_res = mic_handle
        .join()
        .map_err(|_| anyhow::anyhow!("microphone capture thread panicked"))?;
    let sys_res = sys_handle
        .join()
        .map_err(|_| anyhow::anyhow!("system audio capture thread panicked"))?;

    // Only fail if both tracks failed; single-track capture still produces usable transcripts.
    if mic_res.is_err() && sys_res.is_err() {
        mic_res.context("both microphone and system audio capture failed")?;
    }

    Ok(())
}

// WASAPI loopback emits no packets while the system mixer is completely silent;
// pad missing elapsed time with zeros so mic and system tracks stay clock-aligned.
pub fn compute_silence_gap_samples(
    elapsed: Duration,
    written_samples: u64,
    incoming_samples: usize,
) -> usize {
    let expected = (elapsed.as_secs_f64() * TARGET_SAMPLE_RATE as f64).round() as u64;
    let covered = written_samples.saturating_add(incoming_samples as u64);
    if expected > covered.saturating_add(SILENCE_GAP_THRESHOLD_SAMPLES) {
        (expected - covered) as usize
    } else {
        0
    }
}

fn capture_track(
    direction: Direction,
    loopback: bool,
    output_path: &PathBuf,
    started_at: Instant,
    stop_flag: Arc<AtomicBool>,
) -> Result<()> {
    let _ = initialize_mta();

    let device = get_default_device(&direction)
        .with_context(|| format!("failed to open default audio device ({direction:?})"))?;
    let mut audio_client = device
        .get_iaudioclient()
        .context("failed to obtain IAudioClient")?;

    let mix_format = audio_client
        .get_mixformat()
        .context("failed to query device mix format")?;
    let src_rate = mix_format.get_samplespersec();
    let channels = mix_format.get_nchannels() as usize;

    // Request 32-bit float at the device's native rate/channels so shared-mode WASAPI always accepts it.
    let desired = WaveFormat::new(
        32,
        32,
        &SampleType::Float,
        src_rate as usize,
        channels,
        None,
    );

    let capture_direction = if loopback {
        Direction::Capture
    } else {
        direction
    };

    let (_def_time, min_time) = audio_client.get_periods()?;
    audio_client
        .initialize_client(
            &desired,
            min_time,
            &capture_direction,
            &ShareMode::Shared,
            false,
        )
        .context("failed to initialize WASAPI shared-mode client")?;

    let event_handle = audio_client
        .set_get_eventhandle()
        .context("failed to create WASAPI event handle")?;
    let capture_client = audio_client
        .get_audiocaptureclient()
        .context("failed to obtain IAudioCaptureClient")?;

    let spec = WavSpec {
        channels: 1,
        sample_rate: TARGET_SAMPLE_RATE,
        bits_per_sample: 16,
        sample_format: SampleFormat::Int,
    };
    let mut writer = WavWriter::create(output_path, spec)
        .with_context(|| format!("failed to create {}", output_path.display()))?;

    let mut resampler = Mono16kResampler::new(src_rate, channels)?;
    let mut raw_queue: VecDeque<u8> = VecDeque::with_capacity(65_536);
    let mut written_samples: u64 = 0;

    audio_client
        .start_stream()
        .context("failed to start WASAPI stream")?;

    while !stop_flag.load(Ordering::SeqCst) {
        let _ = event_handle.wait_for_event(100);
        drain_packets(
            &capture_client,
            started_at,
            &mut resampler,
            &mut raw_queue,
            &mut written_samples,
            &mut writer,
        )?;
    }

    let _ = audio_client.stop_stream();
    let _ = drain_packets(
        &capture_client,
        started_at,
        &mut resampler,
        &mut raw_queue,
        &mut written_samples,
        &mut writer,
    );
    if let Ok(tail) = resampler.flush() {
        for sample in tail {
            writer.write_sample(sample)?;
            written_samples += 1;
        }
    }
    if written_samples > 0 {
        let trailing_gap = compute_silence_gap_samples(started_at.elapsed(), written_samples, 0);
        for _ in 0..trailing_gap {
            writer.write_sample(0i16)?;
        }
    }
    writer.finalize().context("failed to finalize WAV header")?;
    Ok(())
}

fn drain_packets(
    capture_client: &wasapi::AudioCaptureClient,
    started_at: Instant,
    resampler: &mut Mono16kResampler,
    raw_queue: &mut VecDeque<u8>,
    written_samples: &mut u64,
    writer: &mut WavWriter<std::io::BufWriter<std::fs::File>>,
) -> Result<()> {
    while let Some(frames) = capture_client.get_next_nbr_frames()? {
        if frames == 0 {
            break;
        }
        raw_queue.clear();
        let _ = capture_client.read_from_device_to_deque(raw_queue)?;
        if raw_queue.is_empty() {
            continue;
        }
        let bytes: Vec<u8> = raw_queue.drain(..).collect();
        let floats: Vec<f32> = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&c| f32::from_le_bytes(c))
            .collect();
        let pcm = resampler.push_interleaved(&floats)?;
        if pcm.is_empty() {
            continue;
        }
        let gap = compute_silence_gap_samples(started_at.elapsed(), *written_samples, pcm.len());
        for _ in 0..gap {
            writer.write_sample(0i16)?;
            *written_samples += 1;
        }
        for sample in pcm {
            writer.write_sample(sample)?;
            *written_samples += 1;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignores_small_jitter_and_pads_large_loopback_silence_gaps() {
        let small_jitter = compute_silence_gap_samples(Duration::from_millis(530), 8_000, 160);
        let real_gap = compute_silence_gap_samples(Duration::from_secs(10), 0, 1_600);

        assert_eq!(small_jitter, 0);
        assert_eq!(real_gap, 158_400);
    }
}
