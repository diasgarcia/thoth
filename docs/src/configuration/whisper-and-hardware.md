# Whisper Models & Hardware

Transcription runs 100% locally via `whisper.cpp` (`whisper-cli`) paired with **Silero VAD** (`ggml-silero-v6.2.0.bin`).

## Hardware Acceleration

During setup, `thoth` inspects your system hardware:

- **Windows with NVIDIA GPU:** queries `nvidia-smi` for VRAM and installs the CUDA-accelerated `whisper-cli` build.
- **macOS (Apple Silicon):** detects unified memory and uses Metal GPU acceleration.
- **Linux / Systems without NVIDIA GPU:** uses the CPU build (or your system-installed GPU-enabled `whisper-cli` if configured).

## Whisper Model Presets

| Model File | Size | Recommended Hardware | Trade-off |
| --- | ---: | --- | --- |
| `ggml-large-v3.bin` | 2.88 GB | 6 GB+ VRAM | Highest accuracy (full FP16) |
| `ggml-large-v3-q5_0.bin` | 1.01 GB | 3–5 GB VRAM | Strong accuracy, ~3× smaller |
| `ggml-large-v3-turbo-q5_0.bin` | 547 MB | CPU / low VRAM | Fastest transcription |

You can also point `whisper_model` to any custom GGML model file on disk through `thoth config`.

## Silero VAD (Voice Activity Detection)

`thoth` downloads the lightweight Silero VAD model (`ggml-silero-v6.2.0.bin`, ~885 KB) alongside Whisper. Passing VAD to `whisper-cli`:
- Strips long silence gaps from microphone and system loopback tracks.
- Prevents classic Whisper silence hallucinations (repeated filler phrases during quiet stretches of a call).
- Produces cleaner, tighter timestamps when merging `[Your Name]` and `[Call]` tracks into `raw.md`.

## Spoken Language vs. Summary Language

`thoth` separates the two language settings so you can record a call in one language and take notes in another (or keep both identical):
- `whisper_language`: ISO code passed to `whisper-cli` (e.g., `"pt"`, `"en"`, `"es"`, or `"auto"` for automatic detection).
- `summary_language`: language used by the LLM to write the Obsidian summary and choose localized headings (`en`, `pt-BR`, `es`).
