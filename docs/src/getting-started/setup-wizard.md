# Interactive Setup & Config

`thoth` separates **first-time installation** from **day-to-day configuration edits**.

## First-Time Setup

The first time you launch `thoth` (or run `thoth config` before a `config.toml` exists), the setup wizard detects your GPU hardware and offers two modes:

### Express Install (Recommended)

Best if you want a 100% offline setup with zero manual choices:
- Installs `thoth` into your user tools directory and updates `PATH`.
- Uses the default Obsidian vault location (`~/Documents/thoth-vault`).
- Picks the optimal Whisper GGML model and local Ollama model for your detected GPU VRAM (or CPU fallback).
- Downloads `whisper-cli`, Silero VAD (`ggml-silero-v6.2.0.bin`), `ffmpeg`, and portable `ollama`.
- Pulls the recommended Ollama model automatically.

### Custom Install

Best if you already have an Obsidian vault, want to use a cloud LLM (DeepSeek, OpenAI, Groq, OpenRouter), or want to pick exact models and languages:
1. Choose your Obsidian vault / Git repository directory.
2. Choose your LLM provider (Local Ollama, DeepSeek API, or OpenAI-compatible custom API).
3. Choose your Whisper model (`large-v3`, `large-v3-q5_0`, `large-v3-turbo-q5_0`, or custom GGML path) and Silero VAD.
4. Set transcription language (`whisper_language`), summary language (`summary_language`), and your speaker name (`speaker_name`).

## Modular Config Editor (`thoth config`)

Once `config.toml` exists, running `thoth config` (or opening **Settings** in `thoth ui`) opens a **modular auto-saving menu**. You can change a single setting—such as switching from local Ollama to DeepSeek, changing your Obsidian vault path, or downloading a smaller Whisper model—without walking through the whole wizard again.

Every change saves immediately to `config.toml`, and pressing `Esc` returns to the previous menu cleanly.

If you ever want to re-verify binaries or run the full setup from scratch, the modular menu includes an option to re-run the complete setup wizard.
