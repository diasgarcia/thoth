# thoth

Local-first Rust CLI to record calls (separate microphone + Windows WASAPI loopback tracks), transcribe on GPU with `whisper.cpp` + Silero VAD, and synthesize Obsidian-ready Markdown notes via **Ollama** (local) or any **OpenAI-compatible API** (DeepSeek, OpenAI, Groq, OpenRouter).

## Features

- **Dual-track WASAPI capture (Windows):** records your microphone and system audio simultaneously in the background, resampled to 16 kHz mono via `rubato` FFT anti-aliasing and clock-aligned across silent loopback periods.
- **GPU transcription + VAD:** runs `whisper-cli` with Silero VAD for accurate speaker timeline alignment and real-time progress bars.
- **Obsidian-native synthesis:** generates structured notes (`Overview`, `Key Points`, `Decisions`, `Action Items`, `Related`) with YAML frontmatter, reusable tags tracked with descriptions in `.thoth-index.toml`, and validated `[[wikilinks]]`.
- **Flexible LLM backends:**
  - **Ollama (local, offline):** auto-starts and cleanly stops `ollama serve`, streams tokens live (`tok/s`), and scales `num_ctx` dynamically for 6 GB+ GPUs.
  - **OpenAI-compatible APIs:** supports DeepSeek (`deepseek-flash`), OpenAI, Groq, OpenRouter, or custom endpoints over HTTPS (`rustls`).
- **Optional audio archiving:** after processing, prompts to either compress tracks to `.ogg` (Opus 48 kbps via `ffmpeg`) inside a gitignored `.audio/` folder or permanently delete them (with confirmation).

## Commands

```text
thoth start [name]            Start background dual-track recording (mic + system audio)
thoth status                  Show active recording duration and pending queue
thoth stop                    Stop active recording cleanly and enqueue it
thoth process                 Transcribe and summarize all pending recordings
thoth process --last          Process only the most recent recording
thoth process --last 2        Process the 2 most recent recordings
thoth config                  Interactive setup (vault, LLM, Whisper & VAD auto-download, language)
thoth --help                  Show full CLI help
```

## Prerequisites

- **Windows 10/11** (WASAPI microphone + loopback capture)
- **`whisper-cli.exe`** (`whisper.cpp`, CUDA recommended on NVIDIA GPUs)
- **`ffmpeg.exe`** (for `.ogg` Opus audio archiving)
- **`ollama.exe`** (only if using local Ollama models; not required for cloud APIs)

Whisper GGML models (`ggml-large-v3.bin`, `ggml-large-v3-q5_0.bin`, `ggml-large-v3-turbo-q5_0.bin`), Silero VAD (`ggml-silero-v6.2.0.bin`), and Ollama models can be selected and downloaded automatically during `thoth config`.

## Vault Layout

```text
<vault>/
├── .gitignore                                # ignores .audio/, .queue/, .thoth-index.toml
├── .audio/                                   # optional compressed .ogg recordings (untracked)
├── .queue/                                   # recordings waiting for `thoth process` (untracked)
├── .thoth-index.toml                         # untracked tag vocabulary (with descriptions) + note index
└── YYYY/
    └── MM/
        └── DD/
            └── rec-YYYYMMDD_HHMMSS-<slug>/
                ├── raw.md                    # chronological [Speaker] / [Call] transcript
                └── YYYY-MM-DD - <Title>.md   # Obsidian summary with frontmatter, tags, and [[wikilinks]]
```

## Development

```powershell
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
```

## License

MIT — see [LICENSE](./LICENSE).
