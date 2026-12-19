use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use std::time::Duration;

use anyhow::{Context, Result};
use dialoguer::{Confirm, Input, Password, Select};
use indicatif::{ProgressBar, ProgressStyle};
use serde::{Deserialize, Serialize};

use crate::llm::Summarizer;
use crate::llm::ollama::OllamaClient;
use crate::llm::openai_compat::OpenAiCompatClient;

const DEFAULT_OLLAMA_URL: &str = "http://127.0.0.1:11434";
const DEFAULT_OLLAMA_MODEL: &str = "qwen2.5:7b";
const DEFAULT_DEEPSEEK_URL: &str = "https://api.deepseek.com";
const DEFAULT_DEEPSEEK_MODEL: &str = "deepseek-flash";
const DEFAULT_WHISPER_MODEL: &str = "ggml-large-v3.bin";
const DEFAULT_WHISPER_VAD_MODEL: &str = "ggml-silero-v6.2.0.bin";
const WHISPER_HF_BASE: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main";
const SILERO_VAD_HF_URL: &str =
    "https://huggingface.co/ggml-org/whisper-vad/resolve/main/ggml-silero-v6.2.0.bin";
const DEFAULT_LANGUAGE: &str = "pt";
const DEFAULT_SUMMARY_LANGUAGE: &str = "pt-BR";
const FALLBACK_SPEAKER_NAME: &str = "Me";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum LlmProvider {
    #[default]
    Ollama,
    OpenaiCompatible,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Config {
    pub vault_dir: PathBuf,
    pub whisper_bin: PathBuf,
    pub whisper_model: PathBuf,
    #[serde(default = "Config::default_whisper_vad_model")]
    pub whisper_vad_model: Option<PathBuf>,
    pub whisper_language: String,
    pub ffmpeg_bin: PathBuf,
    #[serde(default)]
    pub llm_provider: LlmProvider,
    pub llm_base_url: String,
    pub llm_model: String,
    #[serde(default)]
    pub llm_api_key_env: Option<String>,
    #[serde(default)]
    pub llm_api_key: Option<String>,
    pub summary_language: String,
    pub speaker_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuInfo {
    pub name: String,
    pub vram_mib: u64,
}

impl Config {
    pub fn default_config_path() -> Result<PathBuf> {
        let base = dirs::config_dir().context("could not resolve user config directory")?;
        Ok(base.join("thoth").join("config.toml"))
    }

    pub fn default_vault_dir() -> PathBuf {
        dirs::document_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("thoth-vault")
    }

    pub fn default_tools_root() -> PathBuf {
        std::env::var_os("THOTH_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                dirs::data_local_dir()
                    .unwrap_or_else(|| PathBuf::from("."))
                    .join("thoth")
            })
    }

    pub fn default_speaker_name() -> String {
        std::env::var("USERNAME")
            .or_else(|_| std::env::var("USER"))
            .ok()
            .map(|raw| raw.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| FALLBACK_SPEAKER_NAME.to_string())
    }

    pub fn default_whisper_vad_model() -> Option<PathBuf> {
        Some(
            Self::default_tools_root()
                .join("models")
                .join(DEFAULT_WHISPER_VAD_MODEL),
        )
    }

    pub fn defaults() -> Self {
        let tools = Self::default_tools_root();
        Self {
            vault_dir: Self::default_vault_dir(),
            whisper_bin: tools.join("whisper").join("whisper-cli.exe"),
            whisper_model: tools.join("models").join(DEFAULT_WHISPER_MODEL),
            whisper_vad_model: Self::default_whisper_vad_model(),
            whisper_language: DEFAULT_LANGUAGE.to_string(),
            ffmpeg_bin: tools.join("bin").join("ffmpeg.exe"),
            llm_provider: LlmProvider::Ollama,
            llm_base_url: DEFAULT_OLLAMA_URL.to_string(),
            llm_model: DEFAULT_OLLAMA_MODEL.to_string(),
            llm_api_key_env: None,
            llm_api_key: None,
            summary_language: DEFAULT_SUMMARY_LANGUAGE.to_string(),
            speaker_name: Self::default_speaker_name(),
        }
    }

    pub fn load(path: &Path) -> Result<Option<Self>> {
        if !path.exists() {
            return Ok(None);
        }
        let content = fs::read_to_string(path)
            .with_context(|| format!("failed to read config at {}", path.display()))?;
        let cfg: Self = toml::from_str(&content)
            .with_context(|| format!("failed to parse config at {}", path.display()))?;
        Ok(Some(cfg))
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to create config dir {}", parent.display()))?;
        }
        let body = toml::to_string_pretty(self).context("failed to serialize config")?;
        fs::write(path, body)
            .with_context(|| format!("failed to write config at {}", path.display()))?;
        Ok(())
    }

    pub fn load_or_run_wizard() -> Result<Self> {
        let path = Self::default_config_path()?;
        if let Some(cfg) = Self::load(&path)? {
            return Ok(cfg);
        }
        println!("Welcome to thoth! Let's run a quick first-time setup.\n");
        let cfg = run_setup_wizard(None)?;
        cfg.save(&path)?;
        println!("\nConfiguration saved to {}", path.display());
        Ok(cfg)
    }

    pub fn build_summarizer(&self) -> Result<Box<dyn Summarizer>> {
        match self.llm_provider {
            LlmProvider::Ollama => Ok(Box::new(OllamaClient::new(
                &self.llm_base_url,
                &self.llm_model,
            ))),
            LlmProvider::OpenaiCompatible => {
                let key = OpenAiCompatClient::resolve_api_key(
                    self.llm_api_key.as_deref(),
                    self.llm_api_key_env.as_deref(),
                )?;
                Ok(Box::new(OpenAiCompatClient::new(
                    &self.llm_base_url,
                    &self.llm_model,
                    &key,
                )))
            }
        }
    }
}

pub fn detect_nvidia_gpu() -> Option<GpuInfo> {
    let output = ProcessCommand::new("nvidia-smi")
        .args([
            "--query-gpu=name,memory.total",
            "--format=csv,noheader,nounits",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_nvidia_smi_line(stdout.lines().next()?)
}

pub fn parse_nvidia_smi_line(line: &str) -> Option<GpuInfo> {
    let mut parts = line.split(',');
    let name = parts.next()?.trim().to_string();
    let vram_mib = parts.next()?.trim().parse::<u64>().ok()?;
    if name.is_empty() {
        return None;
    }
    Some(GpuInfo { name, vram_mib })
}

pub fn recommended_ollama_model(gpu: Option<&GpuInfo>) -> &'static str {
    match gpu {
        Some(g) if g.vram_mib >= 10_000 => "qwen2.5:14b",
        Some(g) if g.vram_mib >= 5_500 => "qwen2.5:7b",
        _ => "gemma3:4b",
    }
}

struct LlmChoice {
    provider: LlmProvider,
    base_url: String,
    model: String,
    api_key_env: Option<String>,
    api_key: Option<String>,
}

pub fn run_setup_wizard(existing: Option<&Config>) -> Result<Config> {
    let base = existing.cloned().unwrap_or_else(Config::defaults);

    let gpu = detect_nvidia_gpu();
    if let Some(ref g) = gpu {
        println!(
            "Detected GPU: {} ({:.1} GB VRAM)",
            g.name,
            g.vram_mib as f64 / 1024.0
        );
    } else {
        println!("No NVIDIA GPU detected via nvidia-smi (CPU/fallback mode).");
    }

    let vault_str: String = Input::new()
        .with_prompt("Obsidian vault path (Enter for Documents default, or another repo path)")
        .default(base.vault_dir.to_string_lossy().to_string())
        .interact_text()?;
    let vault_dir = PathBuf::from(vault_str.trim());

    let speaker_name: String = Input::new()
        .with_prompt("Your display name in transcripts (microphone track)")
        .default(base.speaker_name.clone())
        .interact_text()?;

    let provider_items = [
        "Ollama (local, offline on your GPU — recommended default)",
        "DeepSeek API (OpenAI-compatible, cloud)",
        "OpenAI / Groq / OpenRouter / Custom OpenAI-compatible API",
    ];
    let provider_default = match base.llm_provider {
        LlmProvider::Ollama => 0,
        LlmProvider::OpenaiCompatible if base.llm_base_url.contains("deepseek") => 1,
        LlmProvider::OpenaiCompatible => 2,
    };
    let provider_choice = Select::new()
        .with_prompt("Choose LLM provider for summaries")
        .items(&provider_items)
        .default(provider_default)
        .interact()?;

    let llm = match provider_choice {
        0 => configure_ollama(&base, gpu.as_ref())?,
        1 => configure_openai_compat(
            DEFAULT_DEEPSEEK_URL,
            DEFAULT_DEEPSEEK_MODEL,
            "DEEPSEEK_API_KEY",
            base.llm_api_key.as_deref(),
        )?,
        _ => {
            let default_url = if base.llm_provider == LlmProvider::OpenaiCompatible {
                base.llm_base_url.as_str()
            } else {
                "https://api.openai.com/v1"
            };
            let default_model = if base.llm_provider == LlmProvider::OpenaiCompatible {
                base.llm_model.as_str()
            } else {
                "gpt-4o-mini"
            };
            let default_env = base.llm_api_key_env.as_deref().unwrap_or("OPENAI_API_KEY");
            configure_openai_compat(
                default_url,
                default_model,
                default_env,
                base.llm_api_key.as_deref(),
            )?
        }
    };

    let (whisper_model, whisper_vad_model) = configure_whisper_models(&base)?;

    let whisper_language: String = Input::new()
        .with_prompt("Spoken language code for Whisper (e.g. pt, en, auto)")
        .default(base.whisper_language)
        .interact_text()?;

    let summary_language: String = Input::new()
        .with_prompt("Language for generated Markdown summaries (e.g. pt-BR, en)")
        .default(base.summary_language)
        .interact_text()?;

    Ok(Config {
        vault_dir,
        whisper_bin: base.whisper_bin,
        whisper_model,
        whisper_vad_model,
        whisper_language: whisper_language.trim().to_string(),
        ffmpeg_bin: base.ffmpeg_bin,
        llm_provider: llm.provider,
        llm_base_url: llm.base_url,
        llm_model: llm.model,
        llm_api_key_env: llm.api_key_env,
        llm_api_key: llm.api_key,
        summary_language: summary_language.trim().to_string(),
        speaker_name: speaker_name.trim().to_string(),
    })
}

pub fn whisper_model_download_url(filename: &str) -> Option<String> {
    match filename {
        "ggml-large-v3.bin" | "ggml-large-v3-q5_0.bin" | "ggml-large-v3-turbo-q5_0.bin" => {
            Some(format!("{WHISPER_HF_BASE}/{filename}"))
        }
        _ => None,
    }
}

fn configure_whisper_models(base: &Config) -> Result<(PathBuf, Option<PathBuf>)> {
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

    let choice = Select::new()
        .with_prompt("Choose Whisper model for transcription")
        .items(&labels)
        .default(default_idx)
        .interact()?;

    let whisper_model = if choice < presets.len() {
        let filename = presets[choice].0;
        let path = models_dir.join(filename);
        if !path.exists()
            && let Some(url) = whisper_model_download_url(filename)
        {
            let should_download = Confirm::new()
                .with_prompt(format!(
                    "Whisper model '{filename}' was not found locally. Download it now?"
                ))
                .default(true)
                .interact()?;
            if should_download {
                download_file_with_progress(&url, &path, filename)?;
            }
        }
        path
    } else {
        let custom: String = Input::new()
            .with_prompt("Whisper GGML model path")
            .default(base.whisper_model.to_string_lossy().to_string())
            .interact_text()?;
        PathBuf::from(custom.trim())
    };

    let vad_path = base
        .whisper_vad_model
        .clone()
        .unwrap_or_else(|| models_dir.join(DEFAULT_WHISPER_VAD_MODEL));
    if !vad_path.exists() {
        let should_download = Confirm::new()
            .with_prompt("Silero VAD model (~885 KB, improves sync & cuts silence) was not found. Download it now?")
            .default(true)
            .interact()?;
        if should_download {
            download_file_with_progress(SILERO_VAD_HF_URL, &vad_path, DEFAULT_WHISPER_VAD_MODEL)?;
        }
    }

    Ok((whisper_model, Some(vad_path)))
}

fn download_file_with_progress(url: &str, dest: &Path, label: &str) -> Result<()> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }

    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(120))
        .build();
    let resp = agent
        .get(url)
        .call()
        .with_context(|| format!("failed to download {label} from {url}"))?;

    let total_bytes = resp
        .header("Content-Length")
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);

    let pb = if total_bytes > 0 {
        let bar = ProgressBar::new(total_bytes);
        let style = ProgressStyle::with_template(
            "  {spinner:.cyan} [{elapsed_precise}] {msg} [{bar:24.cyan/dim}] {bytes}/{total_bytes} ({bytes_per_sec}, ETA {eta})",
        )
        .unwrap_or_else(|_| ProgressStyle::default_bar())
        .progress_chars("=> ");
        bar.set_style(style);
        bar
    } else {
        let bar = ProgressBar::new_spinner();
        let style = ProgressStyle::with_template(
            "  {spinner:.cyan} [{elapsed_precise}] {msg} {bytes} ({bytes_per_sec})",
        )
        .unwrap_or_else(|_| ProgressStyle::default_spinner());
        bar.set_style(style);
        bar
    };
    pb.set_message(format!("Downloading {label}"));

    let tmp_path = dest.with_extension("part");
    let mut file = File::create(&tmp_path)
        .with_context(|| format!("failed to create {}", tmp_path.display()))?;
    let mut reader = resp.into_reader();
    let mut buf = [0u8; 64 * 1024];

    let copy_res = (|| -> Result<()> {
        loop {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            file.write_all(&buf[..n])?;
            pb.inc(n as u64);
        }
        file.flush()?;
        Ok(())
    })();

    pb.finish_and_clear();
    if let Err(err) = copy_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err).with_context(|| format!("download interrupted for {label}"));
    }

    fs::rename(&tmp_path, dest)
        .with_context(|| format!("failed to move downloaded model to {}", dest.display()))?;
    println!("  ✓ Downloaded {label} -> {}", dest.display());
    Ok(())
}

fn configure_ollama(base: &Config, gpu: Option<&GpuInfo>) -> Result<LlmChoice> {
    let default_url = if base.llm_provider == LlmProvider::Ollama {
        base.llm_base_url.clone()
    } else {
        DEFAULT_OLLAMA_URL.to_string()
    };
    let ollama_url: String = Input::new()
        .with_prompt("Ollama base URL")
        .default(default_url)
        .interact_text()?;

    let recommended = recommended_ollama_model(gpu);
    let client = OllamaClient::new(&ollama_url, "");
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

    let selected = Select::new()
        .with_prompt("Choose Ollama model for summaries")
        .items(&choices)
        .default(default_idx)
        .interact()?;

    let model = if selected == choices.len() - 1 {
        Input::new()
            .with_prompt("Enter Ollama model name (e.g. qwen2.5:14b)")
            .default(base.llm_model.clone())
            .interact_text()?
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
        let should_pull = Confirm::new()
            .with_prompt(format!(
                "Model '{model}' is not installed yet. Pull it now via `ollama pull`?"
            ))
            .default(true)
            .interact()?;
        if should_pull {
            OllamaClient::pull_model(&model)?;
        }
    }

    Ok(LlmChoice {
        provider: LlmProvider::Ollama,
        base_url: ollama_url.trim().trim_end_matches('/').to_string(),
        model,
        api_key_env: None,
        api_key: None,
    })
}

fn configure_openai_compat(
    default_url: &str,
    default_model: &str,
    default_env: &str,
    existing_key: Option<&str>,
) -> Result<LlmChoice> {
    let base_url: String = Input::new()
        .with_prompt("API base URL (OpenAI-compatible)")
        .default(default_url.to_string())
        .interact_text()?;

    let model: String = Input::new()
        .with_prompt("Model name")
        .default(default_model.to_string())
        .interact_text()?;

    let auth_options = [
        "Paste API key now (saved in local config.toml, outside the vault)",
        "Read API key from an environment variable (e.g. DEEPSEEK_API_KEY)",
    ];
    let auth_choice = Select::new()
        .with_prompt("How should thoth authenticate with this API?")
        .items(&auth_options)
        .default(0)
        .interact()?;

    let (api_key_env, api_key) = if auth_choice == 0 {
        let entered = Password::new()
            .with_prompt("Enter API key (input hidden)")
            .allow_empty_password(existing_key.is_some())
            .interact()?;
        let key = if entered.is_empty() {
            existing_key.map(ToString::to_string)
        } else {
            Some(entered)
        };
        (Some(default_env.to_string()), key)
    } else {
        let key_env: String = Input::new()
            .with_prompt("Environment variable name (e.g. DEEPSEEK_API_KEY)")
            .default(default_env.to_string())
            .interact_text()?;
        (Some(key_env.trim().to_string()), None)
    };

    Ok(LlmChoice {
        provider: LlmProvider::OpenaiCompatible,
        base_url: base_url.trim().trim_end_matches('/').to_string(),
        model: model.trim().to_string(),
        api_key_env,
        api_key,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn parses_nvidia_smi_csv_output() {
        let line = "NVIDIA GeForce RTX 3050 6GB Laptop GPU, 6144";

        let gpu = parse_nvidia_smi_line(line);

        assert_eq!(
            gpu,
            Some(GpuInfo {
                name: "NVIDIA GeForce RTX 3050 6GB Laptop GPU".to_string(),
                vram_mib: 6144,
            })
        );
    }

    #[test]
    fn recommends_qwen_7b_for_6gb_gpu() {
        let gpu = GpuInfo {
            name: "RTX 3050".to_string(),
            vram_mib: 6144,
        };

        let model = recommended_ollama_model(Some(&gpu));

        assert_eq!(model, "qwen2.5:7b");
    }

    #[test]
    fn saves_and_loads_config_round_trip() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("thoth").join("config.toml");
        let mut original = Config::defaults();
        original.llm_provider = LlmProvider::OpenaiCompatible;
        original.llm_base_url = DEFAULT_DEEPSEEK_URL.to_string();
        original.llm_model = DEFAULT_DEEPSEEK_MODEL.to_string();
        original.llm_api_key_env = Some("DEEPSEEK_API_KEY".to_string());

        original.save(&path).expect("save config");
        let loaded = Config::load(&path).expect("load config");

        assert_eq!(loaded, Some(original));
    }

    #[test]
    fn resolves_download_urls_for_known_whisper_presets_only() {
        let full = whisper_model_download_url("ggml-large-v3.bin");
        let unknown = whisper_model_download_url("custom-model.bin");

        assert!(full.is_some_and(|u| u.ends_with("/ggml-large-v3.bin")));
        assert!(unknown.is_none());
    }
}
