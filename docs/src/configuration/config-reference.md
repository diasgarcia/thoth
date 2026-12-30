# Configuration File (`config.toml`)

`thoth` stores its configuration outside your Obsidian vault so local binary paths and optional API keys never leak into a synced vault repository.

## Config Locations

| Platform | Default `config.toml` Path | Default Tools Root (`THOTH_HOME`) |
| --- | --- | --- |
| **Windows** | `%APPDATA%\thoth\config.toml` | `%LOCALAPPDATA%\thoth` |
| **Linux** | `~/.config/thoth/config.toml` | `~/.local/share/thoth` |
| **macOS** | `~/Library/Application Support/thoth/config.toml` | `~/Library/Application Support/thoth` |

Set the `THOTH_HOME` environment variable before setup if you want downloaded tools (`whisper-cli`, `ffmpeg`, `ollama`) and models stored in another directory.

## Example `config.toml`

### Local Ollama (Offline)

```toml
config_version = 1
vault_dir = "/Users/alice/Documents/thoth-vault"
whisper_bin = "/Users/alice/.local/share/thoth/whisper/whisper-cli"
whisper_model = "/Users/alice/.local/share/thoth/models/ggml-large-v3.bin"
whisper_vad_model = "/Users/alice/.local/share/thoth/models/ggml-silero-v6.2.0.bin"
whisper_language = "pt"
ffmpeg_bin = "/Users/alice/.local/share/thoth/bin/ffmpeg"
ollama_bin = "/Users/alice/.local/share/thoth/ollama/ollama"
llm_provider = "ollama"
llm_base_url = "http://127.0.0.1:11434"
llm_model = "qwen2.5:7b"
summary_language = "pt-BR"
speaker_name = "Alice"
```

### Cloud OpenAI-Compatible API (e.g., DeepSeek)

```toml
config_version = 1
vault_dir = "D:\\Obsidian\\Meetings"
whisper_bin = "C:\\Users\\alice\\AppData\\Local\\thoth\\whisper\\whisper-cli.exe"
whisper_model = "C:\\Users\\alice\\AppData\\Local\\thoth\\models\\ggml-large-v3.bin"
whisper_vad_model = "C:\\Users\\alice\\AppData\\Local\\thoth\\models\\ggml-silero-v6.2.0.bin"
whisper_language = "en"
ffmpeg_bin = "C:\\Users\\alice\\AppData\\Local\\thoth\\bin\\ffmpeg.exe"
ollama_bin = "C:\\Users\\alice\\AppData\\Local\\thoth\\ollama\\ollama.exe"
llm_provider = "openai-compatible"
llm_base_url = "https://api.deepseek.com"
llm_model = "deepseek-flash"
llm_api_key_env = "DEEPSEEK_API_KEY"
summary_language = "en"
speaker_name = "Alice"
```

## Field Reference

| Field | Type | Description |
| --- | --- | --- |
| `config_version` | integer | Schema version (currently `1`). |
| `vault_dir` | path | Root directory of your Obsidian vault. |
| `transcription_engine` | `"whisper"` \| `"tinyasr"` | Active local ASR backend (defaults to `"whisper"` for backward compatibility). |
| `whisper_bin` | path | Path to `whisper-cli` (or `whisper-cli.exe`) when using `"whisper"`. |
| `whisper_model` | path | Path to the GGML Whisper model file. |
| `whisper_vad_model` | optional path | Path to the Silero VAD GGML model (`ggml-silero-v6.2.0.bin`). |
| `tinyasr_model` | path | Path to the TinyASR `.tzf` / `.tzf.gz` language pack when using `"tinyasr"`. |
| `tinyasr_vad_model` | path | Path to the TinyASR Silero VAD ONNX model (`silero_vad.onnx.gz`). |
| `whisper_language` | string | Spoken language code passed to Whisper or TinyASR (e.g., `"pt"`, `"en"`, `"es"`, or `"auto"`). |
| `ffmpeg_bin` | path | Path to `ffmpeg` used for `.ogg` archiving and `thoth import` decoding. |
| `ollama_bin` | path | Path to `ollama` binary used when `llm_provider = "ollama"` with a local URL. |
| `llm_provider` | `"ollama"` \| `"openai-compatible"` | Summarization backend. |
| `llm_base_url` | string | Base URL for Ollama (`http://127.0.0.1:11434`) or OpenAI-compatible API (`https://api.deepseek.com`, `https://api.openai.com/v1`, etc.). |
| `llm_model` | string | Model identifier (e.g., `qwen2.5:7b`, `deepseek-flash`, `gpt-4o-mini`). |
| `llm_api_key_env` | optional string | Environment variable name holding your API key (e.g., `DEEPSEEK_API_KEY`). |
| `llm_api_key` | optional string | Direct API key stored locally in `config.toml` (outside the vault). Takes precedence if set; omit to read exclusively from `llm_api_key_env`. |
| `summary_language` | string | Output language for Markdown notes and localized section headings (e.g., `"en"`, `"pt-BR"`, `"es"`). |
| `speaker_name` | string | Display name used in `raw.md` for your microphone track and `--solo` imports. |
