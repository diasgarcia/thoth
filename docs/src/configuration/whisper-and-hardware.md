# Transcription Engines & Hardware (Whisper.cpp & TinyASR)

Transcription runs 100% locally with **Silero VAD** using either:

- **TinyASR (built-in pure Rust, CPU):** quantized INT4 Zipformer models (~31 MB language packs + 1.85 MB Silero VAD) that run at 130×+ real-time directly on CPU with zero external binaries or GPU required.
- **Whisper.cpp (`whisper-cli`, GPU/CPU):** CUDA (Windows NVIDIA), Metal (Apple Silicon), or CPU builds with full FP16 / Q5 GGML models for maximum accuracy on heavy technical jargon.

## Automatic Hardware Recommendations

During setup, `thoth` inspects your system hardware and picks the best default—without ever blocking you from choosing or downloading the other engine in Custom Setup or `thoth config`:

| Detected Hardware | Recommended Engine | Why |
| --- | --- | --- |
| **No GPU / < 3 GB VRAM** | **TinyASR** (`en-es-it-pt.tzf.gz`, ~33 MB) | 130×+ real-time on CPU, no `whisper-cli` binary needed |
| **3–5 GB VRAM** | **Whisper.cpp** (`ggml-large-v3-q5_0.bin`, 1.01 GB) | Strong GPU accuracy while staying within VRAM budget |
| **6 GB+ VRAM (CUDA / Metal)** | **Whisper.cpp** (`ggml-large-v3.bin`, 2.88 GB) | Highest accuracy for dense technical jargon and code-switching |

## TinyASR Language Packs

TinyASR models are downloaded from `TelegramMessenger/TinyASR` (~30–37 MB gzipped each) alongside `silero_vad.onnx.gz` (~1.85 MB):

| Pack | Size | Languages |
| --- | ---: | --- |
| `en-es-it-pt.tzf.gz` | 30.7 MB | English, Spanish, Italian, Portuguese |
| `fr-de.tzf.gz` | 30.8 MB | French, German |
| `en-ru-uk.tzf.gz` | 31.9 MB | English, Russian, Ukrainian |
| `nl-sv-no-da-is-af.tzf.gz` | 36.5 MB | Dutch, Swedish, Norwegian, Danish, Icelandic, Afrikaans |
| `pl-cs-sk.tzf.gz` | 30.3 MB | Polish, Czech, Slovak |
| `ja.tzf.gz` / `zh.tzf.gz` | ~36 MB | Japanese / Chinese |

Custom `.tzf` / `.tzf.gz` files are also supported via `thoth config`.

## Whisper Model Presets

| Model File | Size | Recommended Hardware | Trade-off |
| --- | ---: | --- | --- |
| `ggml-large-v3.bin` | 2.88 GB | 6 GB+ VRAM | Highest accuracy (full FP16) |
| `ggml-large-v3-q5_0.bin` | 1.01 GB | 3–5 GB VRAM | Strong accuracy, ~3× smaller |
| `ggml-large-v3-turbo-q5_0.bin` | 547 MB | CPU / low VRAM | Fastest Whisper option |

You can also point `whisper_model` to any custom GGML model file on disk through `thoth config`.

## Silero VAD (Voice Activity Detection)

Both engines use Silero VAD:
- Strips long silence gaps from microphone and system loopback tracks.
- Prevents silence hallucinations during quiet stretches of a call.
- Produces cleaner, tighter timestamps when merging `[Your Name]` and `[Call]` tracks into `raw.md`.

## Spoken Language vs. Summary Language

`thoth` separates the two language settings so you can record a call in one language and take notes in another (or keep both identical):
- `whisper_language`: ISO code passed to Whisper or TinyASR (e.g., `"pt"`, `"en"`, `"es"`, or `"auto"` for automatic detection).
- `summary_language`: language used by the LLM to write the Obsidian summary and choose localized headings (`en`, `pt-BR`, `es`).
