# Troubleshooting & Uninstall

## Common Issues

### `thoth` is not recognized after installation
- **Windows:** close and reopen your terminal window so the updated User `PATH` (`%LOCALAPPDATA%\thoth\bin`) takes effect.
- **Linux / macOS:** open a new shell or reload your profile (`source ~/.bashrc` or `source ~/.zshrc`).

### No system audio captured on Linux
Make sure PipeWire (`pipewire-pulse` / `pw-record`) or PulseAudio (`parec` from `pulseaudio-utils`) is installed and that a default audio output sink with a monitor source is active:

```bash
pactl info | grep "Default Sink"
```

### macOS Gatekeeper warning ("cannot be verified")
The experimental `macos-aarch64` release binary is currently unsigned. Clear the quarantine attribute after extracting:

```bash
xattr -d com.apple.quarantine ./thoth
```

Also ensure your terminal app has **Microphone** and **System Audio Recording** permissions granted in macOS System Settings.

### Local Ollama runs slowly or runs out of VRAM
Run `thoth config` → **LLM Provider** and switch to a smaller model for your GPU (`qwen2.5:7b` for 6 GB VRAM, `gemma3:4b` for 4 GB VRAM / CPU), or switch to a cloud OpenAI-compatible API such as DeepSeek or Groq.

### Whisper transcription is slow on CPU
Run `thoth config` → **Whisper Model** and switch to `ggml-large-v3-turbo-q5_0.bin` (547 MB), which is dramatically faster on CPU-only machines while keeping Silero VAD active.

### GitHub download rate limits
Both `thoth update` and the tool installers resolve release tags via direct HTTP redirects rather than unauthenticated GitHub REST API calls, avoiding the 60 req/hr IP rate limit. If a download is interrupted, simply re-run `thoth config` or `thoth update`.

---

## Uninstalling `thoth`

Run the interactive uninstaller from the CLI or Control Center:

```bash
thoth uninstall
```

![Interactive Uninstaller](../images/control-center-uninstall.png)

The uninstaller scans your system and lets you choose exactly what to remove:
- `thoth` binary and `PATH` / Start Menu / Windows Installed Apps entries.
- Downloaded tools and models (`whisper-cli`, `ffmpeg`, portable `ollama`, Whisper/VAD models).
- Configuration file (`config.toml`).
- **Your Obsidian vault notes are preserved by default** and are never deleted unless you explicitly opt in.
