# LLM Providers (Ollama & Cloud APIs)

`thoth` supports both **100% offline local inference** via Ollama and **cloud or self-hosted OpenAI-compatible APIs**. You can switch providers anytime with `thoth config` (or Control Center → **Settings**).

## Local Ollama (`llm_provider = "ollama"`)

When `llm_base_url` points to `127.0.0.1` or `localhost`, `thoth` automatically manages the Ollama daemon:
- If `ollama serve` is not already running, `thoth` starts it in the background on demand and checks readiness before sending requests.
- Requests include output guards (`num_predict` cap and repetition penalty) to prevent small 7B–8B local models from entering infinite repetition loops.

### Recommended Local Models

| Detected GPU VRAM | Recommended Model | Notes |
| --- | --- | --- |
| **10 GB+ VRAM** | `qwen2.5:14b` | Strongest local JSON structure, tags, and multilingual quality |
| **6 GB+ VRAM** | `qwen2.5:7b` | Fits completely in 6 GB VRAM; fast and reliable |
| **< 6 GB / CPU** | `gemma3:4b` | Lightweight fallback for 4 GB VRAM or CPU-only machines |

Other popular options in the setup menu include `gemma3:12b` and `llama3.1:8b`, or any custom model installed in Ollama.

## OpenAI-Compatible APIs (`llm_provider = "openai-compatible"`)

Works with any provider implementing `/v1/chat/completions` (or `/chat/completions`), including:

| Provider | Base URL | Example Model | Default Env Var |
| --- | --- | --- | --- |
| **DeepSeek** | `https://api.deepseek.com` | `deepseek-flash` | `DEEPSEEK_API_KEY` |
| **OpenAI** | `https://api.openai.com/v1` | `gpt-4o-mini` | `OPENAI_API_KEY` |
| **Groq** | `https://api.groq.com/openai/v1` | `llama-3.3-70b-versatile` | `GROQ_API_KEY` |
| **OpenRouter** | `https://openrouter.ai/api/v1` | `anthropic/claude-3.5-sonnet` | `OPENROUTER_API_KEY` |
| **Self-hosted (vLLM / LiteLLM / LM Studio)** | `http://localhost:8000/v1` | your served model | custom env var |

> **Reasoning models supported:** OpenAI-compatible requests do not impose a hard `max_tokens` ceiling, so hybrid/reasoning models (such as `deepseek-flash` or `o3`) are not truncated while thinking before emitting the final JSON summary.

### Authentication Options

You can authenticate in two ways via `thoth config`:
1. **Environment variable (recommended for shells):** set `llm_api_key_env = "DEEPSEEK_API_KEY"` and export `DEEPSEEK_API_KEY` in your shell or OS environment.
2. **Saved in local `config.toml`:** paste the key interactively (input is hidden). Because `config.toml` lives in your OS user config folder—never inside the Obsidian vault—it will not be committed with your notes.

## Long-Call Map-Reduce Chunking

Long meetings (1+ hour) can easily exceed a model's reliable single-pass summarization window. `thoth` automatically switches to a **Map-Reduce pipeline** based on transcript length:

| Backend | Single-Pass Threshold | Map Chunk Size |
| --- | ---: | ---: |
| **Ollama (local)** | 12,000 chars | 10,000 chars |
| **OpenAI-compatible** | 80,000 chars | 60,000 chars |

In Map-Reduce mode, `thoth` splits the transcript cleanly at line boundaries, extracts structured notes from each chunk, and runs a final Reduce synthesis step to produce one cohesive Obsidian note with deduplicated topics, decisions, action items, waiting-on items, tags, and `[[wikilinks]]`.
