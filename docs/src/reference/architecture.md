# Architecture

`thoth` is structured around **Ports & Adapters** in Rust (Edition 2024), keeping OS-specific capture/process logic, LLM clients, transcription runners, and TUI presentation cleanly separated and unit-testable.

## Module Layout

```text
src/
├── main.rs / lib.rs / cli.rs    # Entrypoint & clap CLI argument definitions
├── platform/                    # OS adapters (processes, daemons, PATH, GPU detection)
│   ├── mod.rs
│   ├── windows.rs               # Win32 detached process flags, nvidia-smi, PATH
│   └── unix.rs                  # setsid daemons, chmod 0755, Apple Silicon / Linux GPU
├── audio/                       # Native dual-track capture + ffmpeg decoding/archiving
│   ├── mod.rs                   # Track metadata, 16 kHz resampling (rubato), ffmpeg helpers
│   ├── wasapi_capture.rs        # Windows WASAPI mic + loopback
│   ├── linux_capture.rs         # PipeWire (pw-record) / PulseAudio (parec)
│   ├── macos_capture.rs         # macOS AVAudioEngine + CoreAudio Process Taps bridge
│   └── macos_tap.m              # Objective-C CoreAudio Process Tap implementation
├── transcribe/                  # Transcriber trait + whisper.cpp CLI adapter + timeline merge
│   ├── mod.rs
│   └── whisper.rs
├── llm/                         # Summarizer trait, Map-Reduce orchestration & JSON parsing
│   ├── mod.rs
│   ├── ollama.rs                # Local Ollama client + auto-managed `ollama serve`
│   └── openai_compat.rs         # DeepSeek / OpenAI / Groq / OpenRouter / custom API client
├── vault/                       # Obsidian vault persistence
│   ├── mod.rs                   # Layout creation, .gitignore, note scanning
│   ├── index.rs                 # .thoth-index.toml tag vocabulary + recent notes index
│   └── markdown.rs              # Frontmatter, localized sections, validated [[wikilinks]]
├── setup/                       # First-time installer & external tool downloads
│   ├── mod.rs
│   ├── paths.rs                 # PATH inspection/modification & binary copy
│   ├── archive.rs               # Streaming HTTP downloads + .zip / .tar.gz extraction
│   ├── github.rs                # Rate-limit-free release tag & asset resolution
│   ├── tools.rs                 # whisper-cli, ffmpeg, and portable ollama installers
│   └── install.rs               # User install, Windows Registry / Start Menu integration
├── config/                      # Config model, hardware recommendations & setup UI
│   ├── mod.rs                   # Config struct, load/save, summarizer factory
│   ├── hardware.rs              # GPU/VRAM detection & model recommendations
│   ├── prompts.rs               # Interactive prompt helpers
│   ├── providers.rs             # Whisper, Ollama, and OpenAI-compatible configurators
│   ├── wizard.rs                # Express & Custom first-time installation flows
│   └── editor.rs                # Modular auto-saving config menu
├── ui/                          # Cross-platform crossterm TUI framework
│   ├── mod.rs                   # Public panel & selection types
│   ├── render.rs                # ANSI layout, split frame, text wrapping
│   ├── input.rs                 # Raw input guards, bracketed paste, key mapping
│   └── screen.rs                # PinnedScreen widgets (select, multi-select, input, confirm)
└── commands/                    # High-level CLI & TUI command handlers
    ├── record.rs                # Background recording lifecycle (start, stop, daemon)
    ├── process.rs               # End-to-end transcription, summarization & archival pipeline
    ├── import.rs                # External audio/video import workflow
    ├── reprocess.rs             # Re-summarize & full audio reprocess workflows
    ├── update.rs                # Self-updater from GitHub Releases
    ├── dashboard/               # Interactive Control Center (mod, recording, queue, status)
    └── uninstall/               # Interactive uninstaller (mod, inventory, cleanup)
```

## Processing Pipeline

```text
[Mic + System Audio]  ──▶  16 kHz Mono WAVs (in <vault>/.queue/)
                                │
                                ▼
                    whisper-cli + Silero VAD
                                │
                                ▼
               Chronological merge ──▶ raw.md
                                │
                                ▼
      .thoth-index.toml + LLM (single-pass or Map-Reduce)
                                │
                                ▼
     Validate [[wikilinks]] & tags ──▶ YYYY-MM-DD - <Title>.md
                                │
                                ▼
       Optional ffmpeg archival ──▶ <vault>/.audio/*.ogg
```

## Development & Testing

All core modules are covered by unit and integration tests that run offline without requiring a GPU, network access, or live LLM:

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --locked
```
