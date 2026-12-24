# Recording & Queue Workflow

`thoth` decouples **capturing audio** from **transcribing and summarizing**. Recording runs lightweight in the background with minimal CPU/RAM overhead so it never slows down your video call; GPU-intensive Whisper transcription and LLM summarization run afterward when you trigger processing.

## Dual-Track Native Capture

When you start a recording, `thoth` launches a detached background daemon (`_record-daemon`) that captures two streams simultaneously:

1. **Microphone track (`mic.wav`)** — your own voice.
2. **System loopback track (`system.wav`)** — everyone else in the call.

Both streams are resampled in real time to **16 kHz mono PCM WAV** using `rubato`, which is the native format expected by `whisper.cpp`.

### Platform Backends

- **Windows:** Native WASAPI (microphone + loopback capture).
- **Linux:** PipeWire (`pw-record`) or PulseAudio (`parec`) capturing default input and default monitor source.
- **macOS (14.2+, Experimental):** `AVAudioEngine` for microphone + CoreAudio Process Taps (`macos_tap.m`) for system audio.

## Session Lifecycle

1. **Start (`thoth start [name]` or Control Center → Record):**
   Creates a staging folder under `<vault>/.queue/rec-YYYYMMDD_HHMMSS-<slug>/` and writes `session.json` + PID/lock metadata.
2. **Stop (`thoth stop` or Control Center → Stop):**
   Signals the daemon to flush both WAV writers cleanly and marks the session as queued.
3. **Process (`thoth process`):**
   - Runs `whisper-cli` + Silero VAD on `mic.wav` (attributed to `[speaker_name]`) and `system.wav` (attributed to `[Call]`).
   - Merges both timelines chronologically into `raw.md`.
   - Reads `.thoth-index.toml` for existing tags and recent notes, sends the transcript to your configured LLM (using Map-Reduce chunking automatically for long calls), validates `[[wikilinks]]`, and writes `YYYY-MM-DD - <Title>.md`.
   - Updates `.thoth-index.toml`.
4. **Audio Retention:**
   After processing, you can choose to:
   - **Archive compressed `.ogg`** (`--keep-audio`): compresses `mic.wav` and `system.wav` via `ffmpeg` into `<vault>/.audio/<session-id>/` (typically 10–15× smaller than WAV) so you can run `thoth reprocess --full` later.
   - **Delete raw audio** (`--delete-audio`): removes the WAV files immediately, keeping only Markdown notes.

## Managing the Queue

From the Control Center (**Process Queue**), you can:
- Process all queued sessions or only the most recent ones.
- Delete unwanted or accidental recordings using multi-select (`Space` to toggle, `Enter` to confirm).

From the CLI:

```bash
thoth status                  # View active recording and pending queue
thoth process                 # Process every pending recording
thoth process --last          # Process only the latest recording
thoth process --last 3        # Process the 3 most recent recordings
thoth process --keep-audio    # Non-interactive: archive .ogg copies
thoth process --delete-audio  # Non-interactive: remove raw WAVs
```
