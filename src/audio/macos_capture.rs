use std::ffi::c_void;
use std::fs::File;
use std::io::BufWriter;
use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicI32, Ordering};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use hound::{SampleFormat, WavSpec, WavWriter};

use crate::audio::{MIC_WAV_NAME, Mono16kResampler, SYSTEM_WAV_NAME, TARGET_SAMPLE_RATE};
use crate::vault::STOP_FILE_NAME;

type ThothAudioCallback = unsafe extern "C" fn(
    ctx: *mut c_void,
    interleaved_samples: *const f32,
    sample_count: usize,
    sample_rate: u32,
    channels: u32,
);

unsafe extern "C" {
    fn thoth_macos_record_dual_tracks(
        mic_ctx: *mut c_void,
        on_mic_samples: ThothAudioCallback,
        sys_ctx: *mut c_void,
        on_sys_samples: ThothAudioCallback,
        stop_flag: *const AtomicI32,
    ) -> i32;
}

struct TrackSink {
    writer: WavWriter<BufWriter<File>>,
    resampler: Option<Mono16kResampler>,
    configured_rate: u32,
    configured_channels: u32,
}

impl TrackSink {
    fn create(wav_path: &Path) -> Result<Self> {
        let spec = WavSpec {
            channels: 1,
            sample_rate: TARGET_SAMPLE_RATE,
            bits_per_sample: 16,
            sample_format: SampleFormat::Int,
        };
        let writer = WavWriter::create(wav_path, spec)
            .with_context(|| format!("failed to create {}", wav_path.display()))?;
        Ok(Self {
            writer,
            resampler: None,
            configured_rate: 0,
            configured_channels: 0,
        })
    }

    fn push_samples(&mut self, samples: &[f32], sample_rate: u32, channels: u32) {
        if samples.is_empty() || sample_rate == 0 || channels == 0 {
            return;
        }
        if self.resampler.is_none()
            || self.configured_rate != sample_rate
            || self.configured_channels != channels
        {
            if let Ok(resampler) = Mono16kResampler::new(sample_rate, channels as usize) {
                self.resampler = Some(resampler);
                self.configured_rate = sample_rate;
                self.configured_channels = channels;
            } else {
                return;
            }
        }
        if let Some(resampler) = self.resampler.as_mut()
            && let Ok(pcm) = resampler.push_interleaved(samples)
        {
            for s in pcm {
                let _ = self.writer.write_sample(s);
            }
        }
    }

    fn finalize(mut self) -> Result<()> {
        if let Some(resampler) = self.resampler.as_mut()
            && let Ok(tail) = resampler.flush()
        {
            for s in tail {
                let _ = self.writer.write_sample(s);
            }
        }
        self.writer
            .finalize()
            .context("failed to finalize WAV writer")
    }
}

unsafe extern "C" fn on_audio_samples(
    ctx: *mut c_void,
    interleaved_samples: *const f32,
    sample_count: usize,
    sample_rate: u32,
    channels: u32,
) {
    if ctx.is_null() || interleaved_samples.is_null() || sample_count == 0 {
        return;
    }
    // SAFETY: `ctx` is a valid pointer to `Mutex<TrackSink>` alive for the entire
    // duration of `thoth_macos_record_dual_tracks`, and `interleaved_samples` points
    // to `sample_count` contiguous floats for this callback invocation.
    let sink_mutex = unsafe { &*(ctx as *const Mutex<TrackSink>) };
    let samples = unsafe { std::slice::from_raw_parts(interleaved_samples, sample_count) };
    if let Ok(mut sink) = sink_mutex.lock() {
        sink.push_samples(samples, sample_rate, channels);
    }
}

pub fn record_dual_tracks(session_dir: &Path) -> Result<()> {
    let mic_sink = Box::new(Mutex::new(TrackSink::create(
        &session_dir.join(MIC_WAV_NAME),
    )?));
    let sys_sink = Box::new(Mutex::new(TrackSink::create(
        &session_dir.join(SYSTEM_WAV_NAME),
    )?));

    let stop_flag = Arc::new(AtomicI32::new(0));
    let watcher_flag = Arc::clone(&stop_flag);
    let stop_file = session_dir.join(STOP_FILE_NAME);
    let watcher_done = Arc::new(AtomicI32::new(0));
    let watcher_done_clone = Arc::clone(&watcher_done);

    let watcher = thread::spawn(move || {
        while watcher_done_clone.load(Ordering::Relaxed) == 0 {
            if stop_file.exists() {
                watcher_flag.store(1, Ordering::SeqCst);
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
    });

    let mic_ptr = (&*mic_sink as *const Mutex<TrackSink>) as *mut c_void;
    let sys_ptr = (&*sys_sink as *const Mutex<TrackSink>) as *mut c_void;
    let flag_ptr = &*stop_flag as *const AtomicI32;

    // SAFETY: Both `mic_sink` and `sys_sink` remain pinned in heap boxes and alive
    // until `thoth_macos_record_dual_tracks` returns after tearing down both audio taps.
    let rc = unsafe {
        thoth_macos_record_dual_tracks(
            mic_ptr,
            on_audio_samples,
            sys_ptr,
            on_audio_samples,
            flag_ptr,
        )
    };

    watcher_done.store(1, Ordering::SeqCst);
    let _ = watcher.join();

    if let Ok(sink) = mic_sink.into_inner() {
        let _ = sink.finalize();
    }
    if let Ok(sink) = sys_sink.into_inner() {
        let _ = sink.finalize();
    }

    if rc != 0 {
        bail!(
            "macOS audio capture failed to start both microphone and system audio tap \
             (check System Settings → Privacy & Security → Microphone and System Audio Recording Only)"
        );
    }

    Ok(())
}
