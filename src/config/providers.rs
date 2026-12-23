use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::llm::ollama::OllamaClient;
use crate::setup::{download_file_with_progress, ensure_ollama_binary};
use crate::ui::{PanelLine, PinnedScreen};

use super::hardware::{GpuInfo, recommended_ollama_model, whisper_model_download_url};
use super::prompts::{prompt_confirm, prompt_secret, prompt_select, prompt_text};
use super::{
    Config, DEFAULT_DEEPSEEK_MODEL, DEFAULT_DEEPSEEK_URL, DEFAULT_OLLAMA_MODEL, DEFAULT_OLLAMA_URL,
    DEFAULT_WHISPER_MODEL, DEFAULT_WHISPER_VAD_MODEL, LlmProvider, SILERO_VAD_HF_URL,
};

pub(super) struct LlmChoice {
    pub(super) provider: LlmProvider,
    pub(super) base_url: String,
    pub(super) model: String,
    pub(super) api_key_env: Option<String>,
    pub(super) api_key: Option<String>,
    pub(super) ollama_bin: PathBuf,
}

pub(super) fn prompt_llm_choice(
    effective_base: &Config,
    gpu: Option<&GpuInfo>,
    screen: &mut Option<&mut PinnedScreen>,
    panel: &[PanelLine],
) -> Result<Option<LlmChoice>> {
    let provider_items = vec![
        "Ollama (local, offline on your GPU)".to_string(),
        "DeepSeek API (OpenAI-compatible, cloud)".to_string(),
        "OpenAI / Groq / OpenRouter / Custom API".to_string(),
    ];
    let provider_default = match effective_base.llm_provider {
        LlmProvider::Ollama => 0,
        LlmProvider::OpenaiCompatible if effective_base.llm_base_url.contains("deepseek") => 1,
        LlmProvider::OpenaiCompatible => 2,
    };
    let Some(provider_choice) = prompt_select(
        screen,
        panel,
        "LLM provider for summaries",
        &provider_items,
        provider_default,
    )?
    else {
        return Ok(None);
    };

    match provider_choice {
        0 => configure_ollama(effective_base, gpu, screen, panel),
        1 => configure_openai_compat(
            DEFAULT_DEEPSEEK_URL,
            DEFAULT_DEEPSEEK_MODEL,
            "DEEPSEEK_API_KEY",
            effective_base.llm_api_key.as_deref(),
            &effective_base.ollama_bin,
            screen,
            panel,
        ),
        _ => {
            let default_url = if effective_base.llm_provider == LlmProvider::OpenaiCompatible {
                effective_base.llm_base_url.as_str()
            } else {
                "https://api.openai.com/v1"
            };
            let default_model = if effective_base.llm_provider == LlmProvider::OpenaiCompatible {
                effective_base.llm_model.as_str()
            } else {
                "gpt-4o-mini"
            };
            let default_env = effective_base
                .llm_api_key_env
                .as_deref()
                .unwrap_or("OPENAI_API_KEY");
            configure_openai_compat(
                default_url,
                default_model,
                default_env,
                effective_base.llm_api_key.as_deref(),
                &effective_base.ollama_bin,
                screen,
                panel,
            )
        }
    }
}

pub(super) fn configure_whisper_models(
    base: &Config,
    screen: &mut Option<&mut PinnedScreen>,
    panel: &[PanelLine],
) -> Result<Option<(PathBuf, Option<PathBuf>)>> {
    let models_dir = base
        .whisper_model
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| Config::default_tools_root().join("models"));

    let presets = [
        (
            "ggml-large-v3.bin",
            "ggml-large-v3.bin (2.88 GB, FP16 full — highest accuracy, 6 GB+ VRAM)",
        ),
        (
            "ggml-large-v3-q5_0.bin",
            "ggml-large-v3-q5_0.bin (1.01 GB, 5-bit — strong accuracy, smaller)",
        ),
        (
            "ggml-large-v3-turbo-q5_0.bin",
            "ggml-large-v3-turbo-q5_0.bin (547 MB, fastest — lower accuracy)",
        ),
    ];

    let mut labels: Vec<String> = presets
        .iter()
        .map(|(file, desc)| {
            if models_dir.join(file).exists() {
                format!("{desc} [installed]")
            } else {
                (*desc).to_string()
            }
        })
        .collect();
    labels.push("Custom local Whisper GGML model path...".to_string());

    let current_name = base
        .whisper_model
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(DEFAULT_WHISPER_MODEL);
    let default_idx = presets
        .iter()
        .position(|(file, _)| *file == current_name)
        .unwrap_or(0);

    let Some(choice) = prompt_select(
        screen,
        panel,
        "Choose Whisper model for transcription",
        &labels,
        default_idx,
    )?
    else {
        return Ok(None);
    };

    let whisper_model = if choice < presets.len() {
        let filename = presets[choice].0;
        let path = models_dir.join(filename);
        if !path.exists()
            && let Some(url) = whisper_model_download_url(filename)
        {
            let prompt = format!("Whisper model '{filename}' not found locally. Download now?");
            let Some(should_download) = prompt_confirm(screen, panel, &prompt, true)? else {
                return Ok(None);
            };
            if should_download {
                if let Some(s) = screen.as_deref_mut() {
                    s.render_panel(panel);
                }
                download_file_with_progress(&url, &path, filename)?;
            }
        }
        path
    } else {
        let default_path = base.whisper_model.to_string_lossy().to_string();
        let Some(custom) = prompt_text(
            screen,
            panel,
            "Whisper GGML model path",
            Some(&default_path),
            false,
        )?
        else {
            return Ok(None);
        };
        PathBuf::from(custom.trim())
    };

    let vad_path = base
        .whisper_vad_model
        .clone()
        .unwrap_or_else(|| models_dir.join(DEFAULT_WHISPER_VAD_MODEL));
    if !vad_path.exists() {
        let Some(should_download) = prompt_confirm(
            screen,
            panel,
            "Silero VAD (~885 KB, cuts silence) not found. Download now?",
            true,
        )?
        else {
            return Ok(None);
        };
        if should_download {
            if let Some(s) = screen.as_deref_mut() {
                s.render_panel(panel);
            }
            download_file_with_progress(SILERO_VAD_HF_URL, &vad_path, DEFAULT_WHISPER_VAD_MODEL)?;
        }
    }

    Ok(Some((whisper_model, Some(vad_path))))
}

fn configure_ollama(
    base: &Config,
    gpu: Option<&GpuInfo>,
    screen: &mut Option<&mut PinnedScreen>,
    panel: &[PanelLine],
) -> Result<Option<LlmChoice>> {
    let default_url = if base.llm_provider == LlmProvider::Ollama {
        base.llm_base_url.clone()
    } else {
        DEFAULT_OLLAMA_URL.to_string()
    };
    let Some(ollama_url) =
        prompt_text(screen, panel, "Ollama base URL", Some(&default_url), false)?
    else {
        return Ok(None);
    };

    let ollama_bin = if ollama_url.contains("127.0.0.1") || ollama_url.contains("localhost") {
        if let Some(s) = screen.as_deref_mut() {
            s.render_panel(panel);
        }
        ensure_ollama_binary(&base.ollama_bin, false)?
    } else {
        base.ollama_bin.clone()
    };

    let recommended = recommended_ollama_model(gpu);
    let client = OllamaClient::new(&ollama_url, "", ollama_bin.clone());
    let _ = client.ensure_running();
    let installed_result = client.list_models();
    let installed = installed_result.as_deref().unwrap_or(&[]);

    let catalog = [
        (
            "qwen2.5:7b",
            "4.7 GB — fits 100% in 6 GB VRAM, fast & solid Portuguese",
        ),
        (
            "qwen2.5:14b",
            "9.0 GB — best local JSON/tags (hybrid GPU+RAM on 6 GB VRAM)",
        ),
        (
            "gemma3:12b",
            "8.1 GB — strong Portuguese summaries (hybrid GPU+RAM on 6 GB VRAM)",
        ),
        ("llama3.1:8b", "4.9 GB — general purpose"),
        ("gemma3:4b", "3.3 GB — 4 GB VRAM / fastest"),
    ];

    let mut choices: Vec<String> = Vec::new();
    let rec_desc = catalog
        .iter()
        .find(|(m, _)| *m == recommended)
        .map(|(_, d)| *d)
        .unwrap_or("recommended for this hardware");
    choices.push(format!("{recommended} (recommended — {rec_desc})"));

    for (model_name, desc) in catalog {
        if model_name == recommended {
            continue;
        }
        let suffix = if installed.iter().any(|m| m == model_name) {
            " [installed]"
        } else {
            ""
        };
        choices.push(format!("{model_name} ({desc}){suffix}"));
    }
    for m in installed {
        if !choices.iter().any(|c| c.starts_with(m.as_str())) {
            choices.push(format!("{m} [installed]"));
        }
    }
    choices.push("Custom model name...".to_string());

    let default_idx = choices
        .iter()
        .position(|c| {
            c.split_whitespace()
                .next()
                .is_some_and(|name| name == base.llm_model)
        })
        .unwrap_or(0);

    let Some(selected) = prompt_select(
        screen,
        panel,
        "Choose Ollama model for summaries",
        &choices,
        default_idx,
    )?
    else {
        return Ok(None);
    };

    let model = if selected == choices.len() - 1 {
        let Some(custom) = prompt_text(
            screen,
            panel,
            "Enter Ollama model name (e.g. qwen2.5:14b)",
            Some(&base.llm_model),
            false,
        )?
        else {
            return Ok(None);
        };
        custom
    } else {
        choices[selected]
            .split_whitespace()
            .next()
            .unwrap_or(DEFAULT_OLLAMA_MODEL)
            .to_string()
    };

    if let Ok(installed_list) = installed_result
        && !installed_list.iter().any(|m| m == &model)
    {
        let prompt = format!("Model '{model}' is not installed yet. Pull via `ollama pull`?");
        let Some(should_pull) = prompt_confirm(screen, panel, &prompt, true)? else {
            return Ok(None);
        };
        if should_pull {
            if let Some(s) = screen.as_deref_mut() {
                s.render_panel(panel);
            }
            client.pull_model(&model)?;
        }
    }

    Ok(Some(LlmChoice {
        provider: LlmProvider::Ollama,
        base_url: ollama_url.trim().trim_end_matches('/').to_string(),
        model,
        api_key_env: None,
        api_key: None,
        ollama_bin,
    }))
}

fn configure_openai_compat(
    default_url: &str,
    default_model: &str,
    default_env: &str,
    existing_key: Option<&str>,
    ollama_bin: &Path,
    screen: &mut Option<&mut PinnedScreen>,
    panel: &[PanelLine],
) -> Result<Option<LlmChoice>> {
    let Some(base_url) = prompt_text(
        screen,
        panel,
        "API base URL (OpenAI-compatible)",
        Some(default_url),
        false,
    )?
    else {
        return Ok(None);
    };

    let Some(model) = prompt_text(screen, panel, "Model name", Some(default_model), false)? else {
        return Ok(None);
    };

    let auth_options = vec![
        "Paste API key now (saved in local config.toml, outside the vault)".to_string(),
        "Read API key from an environment variable (e.g. DEEPSEEK_API_KEY)".to_string(),
    ];
    let Some(auth_choice) = prompt_select(
        screen,
        panel,
        "How should thoth authenticate with this API?",
        &auth_options,
        0,
    )?
    else {
        return Ok(None);
    };

    let (api_key_env, api_key) = if auth_choice == 0 {
        let Some(entered) = prompt_secret(
            screen,
            panel,
            "Enter API key (input hidden)",
            existing_key.is_some(),
        )?
        else {
            return Ok(None);
        };
        let key = if entered.is_empty() {
            existing_key.map(ToString::to_string)
        } else {
            Some(entered)
        };
        (Some(default_env.to_string()), key)
    } else {
        let Some(key_env) = prompt_text(
            screen,
            panel,
            "Environment variable name (e.g. DEEPSEEK_API_KEY)",
            Some(default_env),
            false,
        )?
        else {
            return Ok(None);
        };
        (Some(key_env.trim().to_string()), None)
    };

    Ok(Some(LlmChoice {
        provider: LlmProvider::OpenaiCompatible,
        base_url: base_url.trim().trim_end_matches('/').to_string(),
        model: model.trim().to_string(),
        api_key_env,
        api_key,
        ollama_bin: ollama_bin.to_path_buf(),
    }))
}
