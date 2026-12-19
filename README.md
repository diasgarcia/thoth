<div align="center">
  <p>
    <img src="assets/thoth.png" alt="thoth" height="54" align="absmiddle" />
    &nbsp;
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="assets/wordmark-dark.svg" />
      <source media="(prefers-color-scheme: light)" srcset="assets/wordmark-light.svg" />
      <img src="assets/wordmark-dark.svg" alt="thoth" height="54" align="absmiddle" />
    </picture>
  </p>

  <p>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-8957e5?style=flat-square&labelColor=242428" alt="license MIT" /></a>
    <a href="Cargo.toml"><img src="https://img.shields.io/badge/rust-2024-ce422b?style=flat-square&labelColor=242428" alt="rust 2024" /></a>
    <a href="#prerequisites"><img src="https://img.shields.io/badge/platform-Windows-0078d4?style=flat-square&labelColor=242428" alt="platform Windows" /></a>
    <a href="#vault-layout"><img src="https://img.shields.io/badge/obsidian-local--first-3fb950?style=flat-square&labelColor=242428" alt="obsidian local-first" /></a>
  </p>

  <p>
    Local-first call recorder, GPU transcriber, and Obsidian<br />
    knowledge synthesizer running straight from your terminal.
  </p>

  <p>
    <a href="#commands">Commands</a> ·
    <a href="#prerequisites">Prerequisites</a> ·
    <a href="#vault-layout">Vault Layout</a> ·
    <a href="#development">Development</a>
  </p>
</div>

<br />

Record calls in the background with separate microphone and system audio tracks, transcribe on your NVIDIA GPU with `whisper.cpp` and Silero VAD, and generate structured Obsidian Markdown notes with reusable tags and validated `[[wikilinks]]` — powered by local **Ollama** models or any **OpenAI-compatible API** (DeepSeek, OpenAI, Groq, OpenRouter).

## Features

- **Dual-track WASAPI capture (Windows):** records your microphone and system loopback simultaneously in the background, resampled to 16 kHz mono via `rubato` FFT anti-aliasing and clock-aligned across silent loopback periods.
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
