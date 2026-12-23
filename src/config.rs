use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use dialoguer::{Confirm, Input, Password, Select};
use serde::{Deserialize, Serialize};

use crate::llm::Summarizer;
use crate::llm::ollama::OllamaClient;
use crate::llm::openai_compat::OpenAiCompatClient;
use crate::platform;
#[cfg(windows)]
use crate::setup::write_windows_user_env;
use crate::setup::{
    download_file_with_progress, ensure_ffmpeg_binary, ensure_installed_in_user_path,
    ensure_installed_with_options, ensure_ollama_binary, ensure_whisper_binary, find_on_path,
    paths_equal,
};
use crate::ui::{PanelLine, PinnedScreen, SelectOption, StepItem, StepState};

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
pub const CURRENT_CONFIG_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum LlmProvider {
    #[default]
    Ollama,
    OpenaiCompatible,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Config {
    #[serde(default = "Config::current_config_version")]
    pub config_version: u32,
    pub vault_dir: PathBuf,
    pub whisper_bin: PathBuf,
    pub whisper_model: PathBuf,
    #[serde(default = "Config::default_whisper_vad_model")]
    pub whisper_vad_model: Option<PathBuf>,
    pub whisper_language: String,
    pub ffmpeg_bin: PathBuf,
    #[serde(default = "Config::default_ollama_bin")]
    pub ollama_bin: PathBuf,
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
    pub fn current_config_version() -> u32 {
        CURRENT_CONFIG_VERSION
    }

    pub fn default_config_path() -> Result<PathBuf> {
        let base = dirs::config_dir().context("could not resolve user config directory")?;
        Ok(base.join("thoth").join("config.toml"))
    }

    pub fn default_vault_dir() -> PathBuf {
        dirs::document_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("thoth-vault")
    }

    pub fn default_local_tools_root() -> PathBuf {
        dirs::data_local_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("thoth")
    }

    pub fn default_tools_root() -> PathBuf {
        std::env::var_os("THOTH_HOME")
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(Self::default_local_tools_root)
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

    pub fn default_ollama_bin() -> PathBuf {
        let exe = platform::exe_name("ollama");
        find_on_path(&exe).unwrap_or_else(|| Self::default_tools_root().join("ollama").join(exe))
    }

    pub fn defaults() -> Self {
        Self::defaults_for_tools_root(&Self::default_tools_root())
    }

    pub fn defaults_for_tools_root(tools: &Path) -> Self {
        let whisper_exe = platform::exe_name("whisper-cli");
        let ffmpeg_exe = platform::exe_name("ffmpeg");
        let ollama_exe = platform::exe_name("ollama");
        Self {
            config_version: CURRENT_CONFIG_VERSION,
            vault_dir: Self::default_vault_dir(),
            whisper_bin: tools.join("whisper").join(whisper_exe),
            whisper_model: tools.join("models").join(DEFAULT_WHISPER_MODEL),
            whisper_vad_model: Some(tools.join("models").join(DEFAULT_WHISPER_VAD_MODEL)),
            whisper_language: DEFAULT_LANGUAGE.to_string(),
            ffmpeg_bin: tools.join("bin").join(ffmpeg_exe),
            ollama_bin: find_on_path(&ollama_exe)
                .unwrap_or_else(|| tools.join("ollama").join(ollama_exe)),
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
        let mut screen = PinnedScreen::new("Interactive Setup & Installer", false);
        let Some(cfg) = run_setup_wizard(None, Some(&mut screen))? else {
            bail!("first-time setup was cancelled");
        };
        cfg.save(&path)?;
        screen.render_panel(&[
            PanelLine::green("✓ Configuration saved"),
            PanelLine::dim(path.display().to_string()),
        ]);
        Ok(cfg)
    }

    pub fn build_summarizer(&self) -> Result<Box<dyn Summarizer>> {
        match self.llm_provider {
            LlmProvider::Ollama => Ok(Box::new(OllamaClient::new(
                &self.llm_base_url,
                &self.llm_model,
                self.ollama_bin.clone(),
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
    platform::detect_nvidia_gpu()
}

pub fn parse_nvidia_smi_line(line: &str) -> Option<GpuInfo> {
    platform::parse_nvidia_smi_line(line)
}

fn gpu_acceleration_label(gpu: Option<&GpuInfo>) -> &'static str {
    if gpu.is_none() {
        return "CPU";
    }
    if cfg!(target_os = "macos") {
        "Metal GPU"
    } else if cfg!(windows) {
        "CUDA GPU"
    } else {
        "Linux GPU/CPU"
    }
}

pub fn recommended_ollama_model(gpu: Option<&GpuInfo>) -> &'static str {
    match gpu {
        Some(g) if g.vram_mib >= 10_000 => "qwen2.5:14b",
        Some(g) if g.vram_mib >= 5_500 => "qwen2.5:7b",
        _ => "gemma3:4b",
    }
}

pub fn recommended_whisper_model(gpu: Option<&GpuInfo>) -> &'static str {
    match gpu {
        Some(g) if g.vram_mib >= 5_500 => "ggml-large-v3.bin",
        Some(g) if g.vram_mib >= 3_000 => "ggml-large-v3-q5_0.bin",
        _ => "ggml-large-v3-turbo-q5_0.bin",
    }
}

struct LlmChoice {
    provider: LlmProvider,
    base_url: String,
    model: String,
    api_key_env: Option<String>,
    api_key: Option<String>,
    ollama_bin: PathBuf,
}

pub fn run_setup_wizard(
    existing: Option<&Config>,
    screen: Option<&mut PinnedScreen>,
) -> Result<Option<Config>> {
    run_config_editor(existing, None, screen)
}

pub fn run_config_editor(
    existing: Option<&Config>,
    save_path: Option<&Path>,
    mut screen: Option<&mut PinnedScreen>,
) -> Result<Option<Config>> {
    let base = existing.cloned().unwrap_or_else(Config::defaults);
    let gpu = platform::detect_hardware_gpu();

    if existing.is_none() {
        let tools_root = Config::default_tools_root();
        let flavor = gpu_acceleration_label(gpu.as_ref());
        let rec_whisper = recommended_whisper_model(gpu.as_ref());
        let rec_ollama = recommended_ollama_model(gpu.as_ref());
        let path_summary = if cfg!(windows) {
            "Windows User PATH + Apps"
        } else {
            "Shell PATH (~/.zshrc / ~/.bashrc)"
        };

        let express_preview = vec![
            PanelLine::gold("Express install (recommended)"),
            PanelLine::empty(),
            PanelLine::normal(gpu_summary_line(gpu.as_ref())),
            PanelLine::empty(),
            PanelLine::normal(format!(
                "  • Binary  : {}",
                tools_root.join("bin").display()
            )),
            PanelLine::normal(format!("  • PATH    : {path_summary}")),
            PanelLine::normal(format!("  • Vault   : {}", base.vault_dir.display())),
            PanelLine::normal(format!("  • Whisper : {flavor} + {rec_whisper}")),
            PanelLine::normal("  • VAD     : Silero v6.2.0 + FFmpeg"),
            PanelLine::normal(format!("  • LLM     : Portable Ollama + {rec_ollama}")),
            PanelLine::empty(),
            PanelLine::dim("Fully automatic (~7–10 GB download, 100% offline)."),
        ];

        let custom_preview = vec![
            PanelLine::cyan("Custom install (step by step)"),
            PanelLine::empty(),
            PanelLine::normal(gpu_summary_line(gpu.as_ref())),
            PanelLine::empty(),
            PanelLine::normal("  • Choose custom Obsidian vault / Git repo path"),
            PanelLine::normal("  • Pick LLM backend: local Ollama, DeepSeek API,"),
            PanelLine::normal("    OpenAI, Groq, OpenRouter, or custom endpoint"),
            PanelLine::normal("  • Choose Whisper model (large-v3 / q5 / turbo)"),
            PanelLine::normal("  • Configure spoken & Markdown summary languages"),
            PanelLine::empty(),
            PanelLine::dim("Recommended if you use cloud APIs or custom paths."),
        ];

        let options = [
            SelectOption::new("Express install (recommended — automatic)", express_preview),
            SelectOption::new("Custom install (choose every option)", custom_preview),
        ];

        loop {
            let mode = if let Some(s) = screen.as_deref_mut() {
                let Some(pick) =
                    s.select_with_preview_cancellable("Choose installation mode", &options, 0)?
                else {
                    return Ok(None);
                };
                pick
            } else {
                let labels: Vec<&str> = options.iter().map(|o| o.label.as_str()).collect();
                let Some(pick) = Select::new()
                    .with_prompt("Installation mode")
                    .items(&labels)
                    .default(0)
                    .interact_opt()?
                else {
                    return Ok(None);
                };
                pick
            };

            let result = if mode == 0 {
                run_express_setup(&base, gpu.as_ref(), screen.as_deref_mut())?
            } else {
                run_custom_setup(&base, gpu.as_ref(), screen.as_deref_mut())?
            };
            if result.is_some() {
                return Ok(result);
            }
        }
    }

    run_modular_config_menu(&base, save_path, gpu.as_ref(), screen)
}

fn run_modular_config_menu(
    base: &Config,
    save_path: Option<&Path>,
    gpu: Option<&GpuInfo>,
    mut screen: Option<&mut PinnedScreen>,
) -> Result<Option<Config>> {
    let mut cfg = base.clone();
    let mut changed = false;
    let mut status_banner: Option<String> = None;

    let persist = |cfg: &Config| -> Result<()> {
        if let Some(path) = save_path {
            cfg.save(path)?;
        }
        Ok(())
    };

    loop {
        let provider_name = match cfg.llm_provider {
            LlmProvider::Ollama => "Ollama (local)",
            LlmProvider::OpenaiCompatible => "OpenAI-compatible API",
        };
        let whisper_name = cfg
            .whisper_model
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| cfg.whisper_model.display().to_string());

        let prepend_banner = |mut lines: Vec<PanelLine>| {
            if let Some(ref msg) = status_banner {
                lines.insert(0, PanelLine::empty());
                lines.insert(0, PanelLine::green(msg.clone()));
            }
            lines
        };

        let llm_preview = prepend_banner(vec![
            PanelLine::gold("LLM provider & model"),
            PanelLine::empty(),
            PanelLine::normal(format!("Provider : {provider_name}")),
            PanelLine::normal(format!("Model    : {}", cfg.llm_model)),
            PanelLine::normal(format!("Endpoint : {}", cfg.llm_base_url)),
            PanelLine::empty(),
            PanelLine::dim("Changes save immediately — press Esc when done."),
        ]);

        let whisper_preview = prepend_banner(vec![
            PanelLine::gold("Whisper & transcription"),
            PanelLine::empty(),
            PanelLine::normal(format!("Model    : {whisper_name}")),
            PanelLine::normal(format!("Language : {}", cfg.whisper_language)),
            PanelLine::normal(format!(
                "VAD      : {}",
                if cfg.whisper_vad_model.is_some() {
                    "Silero VAD"
                } else {
                    "Disabled"
                }
            )),
            PanelLine::empty(),
            PanelLine::dim("Changes save immediately — press Esc when done."),
        ]);

        let general_preview = prepend_banner(vec![
            PanelLine::gold("General & vault profile"),
            PanelLine::empty(),
            PanelLine::normal(format!("Vault    : {}", cfg.vault_dir.display())),
            PanelLine::normal(format!("Speaker  : {}", cfg.speaker_name)),
            PanelLine::normal(format!("Summary  : {}", cfg.summary_language)),
            PanelLine::empty(),
            PanelLine::dim("Changes save immediately — press Esc when done."),
        ]);

        let full_wizard_preview = prepend_banner(vec![
            PanelLine::cyan("Run full setup wizard"),
            PanelLine::empty(),
            PanelLine::dim("Re-run the complete step-by-step setup (install folder,"),
            PanelLine::dim("PATH, FFmpeg, Whisper, and LLM backend)."),
        ]);

        let options = [
            SelectOption::new(
                format!("LLM provider & model ({})", cfg.llm_model),
                llm_preview,
            ),
            SelectOption::new(
                format!("Whisper & spoken language ({})", cfg.whisper_language),
                whisper_preview,
            ),
            SelectOption::new(
                "General (vault, speaker name, summary language)",
                general_preview,
            ),
            SelectOption::new("Run full setup wizard (all steps)", full_wizard_preview),
        ];

        let pick = if let Some(s) = screen.as_deref_mut() {
            s.select_with_preview_cancellable("Configure section (auto-saves)", &options, 0)?
        } else {
            let labels: Vec<&str> = options.iter().map(|o| o.label.as_str()).collect();
            Select::new()
                .with_prompt("Configure section (auto-saves, Esc to exit)")
                .items(&labels)
                .default(0)
                .interact_opt()?
        };

        let Some(choice) = pick else {
            return Ok(changed.then_some(cfg));
        };

        match choice {
            0 => {
                let panel = vec![
                    PanelLine::gold("LLM provider & model"),
                    PanelLine::dim(gpu_summary_line(gpu)),
                    PanelLine::empty(),
                    PanelLine::normal(format!("Current : {} ({provider_name})", cfg.llm_model)),
                    PanelLine::empty(),
                    PanelLine::dim("Choose local Ollama or an OpenAI-compatible API."),
                ];
                if let Some(llm) = prompt_llm_choice(&cfg, gpu, &mut screen, &panel)? {
                    cfg.llm_provider = llm.provider;
                    cfg.llm_base_url = llm.base_url;
                    cfg.llm_model = llm.model;
                    cfg.llm_api_key_env = llm.api_key_env;
                    cfg.llm_api_key = llm.api_key;
                    cfg.ollama_bin = llm.ollama_bin;
                    persist(&cfg)?;
                    changed = true;
                    status_banner = Some(format!("✓ Saved: LLM set to {}", cfg.llm_model));
                }
            }
            1 => {
                let panel = vec![
                    PanelLine::gold("Whisper & transcription"),
                    PanelLine::dim(gpu_summary_line(gpu)),
                    PanelLine::empty(),
                    PanelLine::normal(format!("Model    : {whisper_name}")),
                    PanelLine::normal(format!("Language : {}", cfg.whisper_language)),
                ];
                if let Some((whisper_model, whisper_vad_model)) =
                    configure_whisper_models(&cfg, &mut screen, &panel)?
                    && let Some(whisper_language) = prompt_text(
                        &mut screen,
                        &panel,
                        "Spoken language code (e.g. pt, en, auto)",
                        Some(&cfg.whisper_language),
                        false,
                    )?
                {
                    cfg.whisper_model = whisper_model;
                    cfg.whisper_vad_model = whisper_vad_model;
                    cfg.whisper_language = whisper_language.trim().to_string();
                    persist(&cfg)?;
                    changed = true;
                    status_banner = Some("✓ Saved: Whisper settings updated".to_string());
                }
            }
            2 => {
                if configure_general_section(&mut cfg, &mut screen)? {
                    persist(&cfg)?;
                    changed = true;
                    status_banner = Some("✓ Saved: General settings updated".to_string());
                }
            }
            _ => {
                if let Some(full_cfg) = run_custom_setup(&cfg, gpu, screen.as_deref_mut())? {
                    persist(&full_cfg)?;
                    return Ok(Some(full_cfg));
                }
            }
        }
    }
}

fn configure_general_section(
    cfg: &mut Config,
    screen: &mut Option<&mut PinnedScreen>,
) -> Result<bool> {
    let vault_default = cfg.vault_dir.to_string_lossy().to_string();
    let panel = vec![
        PanelLine::gold("General & vault profile"),
        PanelLine::empty(),
        PanelLine::normal(format!("Vault   : {}", cfg.vault_dir.display())),
        PanelLine::normal(format!("Speaker : {}", cfg.speaker_name)),
        PanelLine::normal(format!("Summary : {}", cfg.summary_language)),
    ];

    let Some(vault_str) = prompt_text(
        screen,
        &panel,
        "Obsidian vault path",
        Some(&vault_default),
        false,
    )?
    else {
        return Ok(false);
    };

    let Some(speaker_name) = prompt_text(
        screen,
        &panel,
        "Your display name (microphone track)",
        Some(&cfg.speaker_name),
        false,
    )?
    else {
        return Ok(false);
    };

    let Some(summary_language) = prompt_text(
        screen,
        &panel,
        "Summary Markdown language (e.g. pt-BR, en)",
        Some(&cfg.summary_language),
        false,
    )?
    else {
        return Ok(false);
    };

    cfg.vault_dir = PathBuf::from(vault_str.trim());
    cfg.speaker_name = speaker_name.trim().to_string();
    cfg.summary_language = summary_language.trim().to_string();
    Ok(true)
}

fn prompt_llm_choice(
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

fn custom_setup_panel(gpu: Option<&GpuInfo>, steps: &[StepItem], note: &str) -> Vec<PanelLine> {
    let mut lines = vec![
        PanelLine::bold("Custom Setup"),
        PanelLine::dim(gpu_summary_line(gpu)),
        PanelLine::empty(),
    ];
    for step in steps {
        let line = match step.state {
            StepState::Done => PanelLine::green(format!("✓ {}", step.label)),
            StepState::Active => PanelLine::cyan(format!("▶ {}", step.label)),
            StepState::Skipped => PanelLine::dim(format!("– {}", step.label)),
            StepState::Pending => PanelLine::dim(format!("· {}", step.label)),
        };
        lines.push(line);
    }
    lines.push(PanelLine::empty());
    lines.push(PanelLine::dim(note));
    lines
}

fn prompt_text(
    screen: &mut Option<&mut PinnedScreen>,
    panel: &[PanelLine],
    prompt: &str,
    default_val: Option<&str>,
    allow_empty: bool,
) -> Result<Option<String>> {
    if let Some(s) = screen.as_deref_mut() {
        return s.input_cancellable(prompt, panel, default_val, allow_empty, false);
    }
    let mut inp = Input::<String>::new().with_prompt(prompt);
    if let Some(def) = default_val {
        inp = inp.default(def.to_string());
    } else if allow_empty {
        inp = inp.allow_empty(true);
    }
    Ok(Some(inp.interact_text()?))
}

fn prompt_secret(
    screen: &mut Option<&mut PinnedScreen>,
    panel: &[PanelLine],
    prompt: &str,
    allow_empty: bool,
) -> Result<Option<String>> {
    if let Some(s) = screen.as_deref_mut() {
        return s.input_cancellable(prompt, panel, None, allow_empty, true);
    }
    Ok(Some(
        Password::new()
            .with_prompt(prompt)
            .allow_empty_password(allow_empty)
            .interact()?,
    ))
}

fn prompt_confirm(
    screen: &mut Option<&mut PinnedScreen>,
    panel: &[PanelLine],
    prompt: &str,
    default_yes: bool,
) -> Result<Option<bool>> {
    if let Some(s) = screen.as_deref_mut() {
        return s.confirm_cancellable(prompt, panel, default_yes);
    }
    Ok(Confirm::new()
        .with_prompt(prompt)
        .default(default_yes)
        .interact_opt()?)
}

fn prompt_select(
    screen: &mut Option<&mut PinnedScreen>,
    panel: &[PanelLine],
    prompt: &str,
    items: &[String],
    default_idx: usize,
) -> Result<Option<usize>> {
    if let Some(s) = screen.as_deref_mut() {
        let options: Vec<SelectOption> = items
            .iter()
            .map(|label| SelectOption::new(label.clone(), panel.to_vec()))
            .collect();
        return s.select_with_preview_cancellable(prompt, &options, default_idx);
    }
    Ok(Select::new()
        .with_prompt(prompt)
        .items(items)
        .default(default_idx)
        .interact_opt()?)
}

fn gpu_summary_line(gpu: Option<&GpuInfo>) -> String {
    if let Some(g) = gpu {
        format!("GPU: {} ({:.1} GB)", g.name, g.vram_mib as f64 / 1024.0)
    } else {
        "GPU: None detected (CPU fallback)".to_string()
    }
}

fn run_express_setup(
    base: &Config,
    gpu: Option<&GpuInfo>,
    mut screen: Option<&mut PinnedScreen>,
) -> Result<Option<Config>> {
    let default_tools = Config::default_tools_root();
    let default_tools_str = default_tools.to_string_lossy().to_string();
    let flavor = gpu_acceleration_label(gpu);
    let whisper_filename = recommended_whisper_model(gpu);
    let ollama_model = recommended_ollama_model(gpu).to_string();

    let dir_panel = vec![
        PanelLine::gold("Express Setup — Folders & PATH"),
        PanelLine::dim(gpu_summary_line(gpu)),
        PanelLine::empty(),
        PanelLine::normal("Choose where tools, models, and your Obsidian vault live."),
        PanelLine::dim("All models (Whisper, Silero VAD, Ollama) install"),
        PanelLine::dim("automatically with zero extra questions."),
        PanelLine::empty(),
        PanelLine::dim("Press Enter to keep defaults, or Esc to go back."),
    ];

    let Some(tools_str) = prompt_text(
        &mut screen,
        &dir_panel,
        "Install folder for tools & models",
        Some(&default_tools_str),
        true,
    )?
    else {
        return Ok(None);
    };
    let trimmed_tools = tools_str.trim();
    let tools_root = if trimmed_tools.is_empty() {
        default_tools.clone()
    } else {
        PathBuf::from(trimmed_tools)
    };

    let default_vault_str = base.vault_dir.to_string_lossy().to_string();
    let Some(vault_str) = prompt_text(
        &mut screen,
        &dir_panel,
        "Obsidian vault folder",
        Some(&default_vault_str),
        false,
    )?
    else {
        return Ok(None);
    };
    let vault_dir = PathBuf::from(vault_str.trim());

    let path_env_name = platform::path_env_display_name();
    let path_panel = vec![
        PanelLine::gold(format!("Express Setup — {path_env_name}")),
        PanelLine::empty(),
        PanelLine::normal(format!("Install : {}", tools_root.display())),
        PanelLine::normal(format!("Vault   : {}", vault_dir.display())),
        PanelLine::empty(),
        PanelLine::dim("Lets you run `thoth` from any terminal window."),
    ];
    let path_choices = if cfg!(windows) {
        vec![
            "Yes — add to Windows User PATH (recommended)".to_string(),
            "No — Start Menu shortcut only".to_string(),
        ]
    } else {
        vec![
            "Yes — add to shell PATH (~/.zshrc / ~/.bashrc) (recommended)".to_string(),
            "No — install binary only (no PATH changes)".to_string(),
        ]
    };
    let Some(path_pick) = prompt_select(
        &mut screen,
        &path_panel,
        &format!("Add thoth to {path_env_name}?"),
        &path_choices,
        0,
    )?
    else {
        return Ok(None);
    };
    let add_to_path = path_pick == 0;

    let effective_base = Config::defaults_for_tools_root(&tools_root);
    let models_dir = tools_root.join("models");
    let whisper_model = models_dir.join(whisper_filename);
    let vad_path = models_dir.join(DEFAULT_WHISPER_VAD_MODEL);

    let path_plan_text = if cfg!(windows) {
        if add_to_path {
            "Windows User PATH + Start Menu"
        } else {
            "Start Menu shortcut only (no PATH)"
        }
    } else if add_to_path {
        "Shell PATH (~/.zshrc / ~/.bashrc)"
    } else {
        "Binary only (no PATH)"
    };
    let plan_panel = vec![
        PanelLine::bold("Express installation plan"),
        PanelLine::empty(),
        PanelLine::normal(format!("Install : {}", tools_root.display())),
        PanelLine::normal(format!("Vault   : {}", vault_dir.display())),
        PanelLine::normal(format!("PATH    : {path_plan_text}")),
        PanelLine::normal(format!("Whisper : {flavor} + {whisper_filename}")),
        PanelLine::normal("VAD     : Silero v6.2.0"),
        PanelLine::normal(format!("LLM     : Ollama + {ollama_model}")),
        PanelLine::empty(),
        PanelLine::dim("Downloads ~9–10 GB total on first run (100% offline)."),
    ];
    if prompt_confirm(
        &mut screen,
        &plan_panel,
        "Start Express installation now?",
        true,
    )? != Some(true)
    {
        return Ok(None);
    }

    #[cfg(windows)]
    if !paths_equal(&tools_root, &Config::default_local_tools_root()) {
        let _ = write_windows_user_env("THOTH_HOME", &tools_root.to_string_lossy());
    }

    let thoth_bin_name = platform::exe_name("thoth");
    let path_step_label = if cfg!(windows) {
        if add_to_path {
            format!("Install {thoth_bin_name}, Start Menu & User PATH")
        } else {
            format!("Install {thoth_bin_name} & Start Menu shortcut")
        }
    } else if add_to_path {
        format!("Install {thoth_bin_name} & add to shell PATH")
    } else {
        format!("Install {thoth_bin_name} binary")
    };
    let mut steps = vec![
        StepItem::pending(path_step_label),
        StepItem::pending(format!("Install whisper.cpp ({flavor})")),
        StepItem::pending("Install FFmpeg (audio archiving)"),
        StepItem::pending(format!("Download {whisper_filename} & VAD")),
        StepItem::pending("Install portable Ollama"),
        StepItem::pending(format!("Pull Ollama model ({ollama_model})")),
    ];

    let mut render = |steps: &[StepItem]| {
        if let Some(s) = screen.as_deref_mut() {
            s.render_steps("Installing thoth (Express)...", steps);
        }
    };

    steps[0].state = StepState::Active;
    render(&steps);
    ensure_installed_with_options(&tools_root, true, add_to_path)?;
    steps[0].state = StepState::Done;

    steps[1].state = StepState::Active;
    render(&steps);
    let whisper_bin = ensure_whisper_binary(&effective_base.whisper_bin, gpu.is_some(), true)?;
    steps[1].state = StepState::Done;

    steps[2].state = StepState::Active;
    render(&steps);
    let ffmpeg_bin = ensure_ffmpeg_binary(&effective_base.ffmpeg_bin, true)?;
    steps[2].state = StepState::Done;

    steps[3].state = StepState::Active;
    render(&steps);
    if !whisper_model.exists()
        && let Some(url) = whisper_model_download_url(whisper_filename)
    {
        download_file_with_progress(&url, &whisper_model, whisper_filename)?;
    }
    if !vad_path.exists() {
        download_file_with_progress(SILERO_VAD_HF_URL, &vad_path, DEFAULT_WHISPER_VAD_MODEL)?;
    }
    steps[3].state = StepState::Done;

    steps[4].state = StepState::Active;
    render(&steps);
    let ollama_bin = ensure_ollama_binary(&effective_base.ollama_bin, true)?;
    steps[4].state = StepState::Done;

    steps[5].state = StepState::Active;
    render(&steps);
    let client = OllamaClient::new(DEFAULT_OLLAMA_URL, &ollama_model, ollama_bin.clone());
    client.ensure_running()?;
    let installed = client.list_models().unwrap_or_default();
    if !installed.iter().any(|m| m == &ollama_model) {
        client.pull_model(&ollama_model)?;
    }
    steps[5].state = StepState::Done;
    render(&steps);

    Ok(Some(Config {
        config_version: CURRENT_CONFIG_VERSION,
        vault_dir,
        whisper_bin,
        whisper_model,
        whisper_vad_model: Some(vad_path),
        whisper_language: base.whisper_language.clone(),
        ffmpeg_bin,
        ollama_bin,
        llm_provider: LlmProvider::Ollama,
        llm_base_url: DEFAULT_OLLAMA_URL.to_string(),
        llm_model: ollama_model,
        llm_api_key_env: None,
        llm_api_key: None,
        summary_language: base.summary_language.clone(),
        speaker_name: base.speaker_name.clone(),
    }))
}

fn run_custom_setup(
    base: &Config,
    gpu: Option<&GpuInfo>,
    mut screen: Option<&mut PinnedScreen>,
) -> Result<Option<Config>> {
    let mut steps = vec![
        StepItem::pending("Installation & Binaries"),
        StepItem::pending("Vault & Profile"),
        StepItem::pending("LLM Provider"),
        StepItem::pending("Transcription & Language"),
    ];

    let render_custom = |screen: &mut Option<&mut PinnedScreen>, steps: &[StepItem], note: &str| {
        if let Some(s) = screen.as_deref_mut() {
            s.render_panel(&custom_setup_panel(gpu, steps, note));
        }
    };

    steps[0].state = StepState::Active;
    let default_tools = Config::default_tools_root();
    let default_tools_str = default_tools.to_string_lossy().to_string();
    let panel = custom_setup_panel(gpu, &steps, "Choose install folder for tools & models.");
    let Some(tools_str) = prompt_text(
        &mut screen,
        &panel,
        "Install folder for tools & models",
        Some(&default_tools_str),
        true,
    )?
    else {
        return Ok(None);
    };
    let trimmed_tools = tools_str.trim();
    let chosen_tools_root = if trimmed_tools.is_empty() {
        default_tools.clone()
    } else {
        PathBuf::from(trimmed_tools)
    };
    let tools_changed = !paths_equal(&chosen_tools_root, &default_tools);

    #[cfg(windows)]
    if !paths_equal(&chosen_tools_root, &Config::default_local_tools_root()) {
        let _ = write_windows_user_env("THOTH_HOME", &chosen_tools_root.to_string_lossy());
    }

    let mut effective_base = base.clone();
    if tools_changed {
        let rebased = Config::defaults_for_tools_root(&chosen_tools_root);
        effective_base.whisper_bin = rebased.whisper_bin;
        effective_base.ffmpeg_bin = rebased.ffmpeg_bin;
        effective_base.whisper_model = rebased.whisper_model;
        effective_base.whisper_vad_model = rebased.whisper_vad_model;
        effective_base.ollama_bin = rebased.ollama_bin;
    }

    render_custom(&mut screen, &steps, "Checking PATH & installation...");
    ensure_installed_in_user_path(&chosen_tools_root, false)?;

    render_custom(
        &mut screen,
        &steps,
        &format!("Checking {}...", platform::exe_name("whisper-cli")),
    );
    let whisper_bin = ensure_whisper_binary(&effective_base.whisper_bin, gpu.is_some(), false)?;

    render_custom(
        &mut screen,
        &steps,
        &format!("Checking {}...", platform::exe_name("ffmpeg")),
    );
    let ffmpeg_bin = ensure_ffmpeg_binary(&effective_base.ffmpeg_bin, false)?;
    steps[0].state = StepState::Done;

    steps[1].state = StepState::Active;
    let default_vault_str = base.vault_dir.to_string_lossy().to_string();
    let panel = custom_setup_panel(gpu, &steps, "Choose your Obsidian vault & name.");
    let Some(vault_str) = prompt_text(
        &mut screen,
        &panel,
        "Obsidian vault path",
        Some(&default_vault_str),
        false,
    )?
    else {
        return Ok(None);
    };
    let vault_dir = PathBuf::from(vault_str.trim());

    let panel = custom_setup_panel(gpu, &steps, "Your display name in transcripts.");
    let Some(speaker_name) = prompt_text(
        &mut screen,
        &panel,
        "Your display name (microphone track)",
        Some(&base.speaker_name),
        false,
    )?
    else {
        return Ok(None);
    };
    steps[1].state = StepState::Done;

    steps[2].state = StepState::Active;
    let llm_panel = custom_setup_panel(gpu, &steps, "Choose local Ollama or cloud API.");
    let Some(llm) = prompt_llm_choice(&effective_base, gpu, &mut screen, &llm_panel)? else {
        return Ok(None);
    };
    steps[2].state = StepState::Done;

    steps[3].state = StepState::Active;
    let whisper_panel = custom_setup_panel(gpu, &steps, "Choose Whisper model & languages.");
    let Some((whisper_model, whisper_vad_model)) =
        configure_whisper_models(&effective_base, &mut screen, &whisper_panel)?
    else {
        return Ok(None);
    };

    let lang_panel = custom_setup_panel(gpu, &steps, "Spoken & summary languages.");
    let Some(whisper_language) = prompt_text(
        &mut screen,
        &lang_panel,
        "Spoken language code (e.g. pt, en, auto)",
        Some(&base.whisper_language),
        false,
    )?
    else {
        return Ok(None);
    };

    let Some(summary_language) = prompt_text(
        &mut screen,
        &lang_panel,
        "Summary Markdown language (e.g. pt-BR, en)",
        Some(&base.summary_language),
        false,
    )?
    else {
        return Ok(None);
    };
    steps[3].state = StepState::Done;

    Ok(Some(Config {
        config_version: CURRENT_CONFIG_VERSION,
        vault_dir,
        whisper_bin,
        whisper_model,
        whisper_vad_model,
        whisper_language: whisper_language.trim().to_string(),
        ffmpeg_bin,
        ollama_bin: llm.ollama_bin,
        llm_provider: llm.provider,
        llm_base_url: llm.base_url,
        llm_model: llm.model,
        llm_api_key_env: llm.api_key_env,
        llm_api_key: llm.api_key,
        summary_language: summary_language.trim().to_string(),
        speaker_name: speaker_name.trim().to_string(),
    }))
}

pub fn whisper_model_download_url(filename: &str) -> Option<String> {
    match filename {
        "ggml-large-v3.bin" | "ggml-large-v3-q5_0.bin" | "ggml-large-v3-turbo-q5_0.bin" => {
            Some(format!("{WHISPER_HF_BASE}/{filename}"))
        }
        _ => None,
    }
}

fn configure_whisper_models(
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
    fn recommends_whisper_model_based_on_vram() {
        let gpu_6gb = GpuInfo {
            name: "RTX 3050".to_string(),
            vram_mib: 6144,
        };
        let gpu_4gb = GpuInfo {
            name: "GTX 1650".to_string(),
            vram_mib: 4096,
        };

        let pick_6gb = recommended_whisper_model(Some(&gpu_6gb));
        let pick_4gb = recommended_whisper_model(Some(&gpu_4gb));
        let pick_cpu = recommended_whisper_model(None);

        assert_eq!(pick_6gb, "ggml-large-v3.bin");
        assert_eq!(pick_4gb, "ggml-large-v3-q5_0.bin");
        assert_eq!(pick_cpu, "ggml-large-v3-turbo-q5_0.bin");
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

    #[test]
    fn builds_tool_paths_under_custom_tools_root() {
        let custom_root = PathBuf::from(r"D:\tools\thoth");

        let cfg = Config::defaults_for_tools_root(&custom_root);

        assert_eq!(
            cfg.whisper_bin,
            custom_root
                .join("whisper")
                .join(platform::exe_name("whisper-cli"))
        );
        assert_eq!(
            cfg.ffmpeg_bin,
            custom_root.join("bin").join(platform::exe_name("ffmpeg"))
        );
        assert_eq!(
            cfg.whisper_model,
            custom_root.join("models").join(DEFAULT_WHISPER_MODEL)
        );
        assert_eq!(
            cfg.whisper_vad_model,
            Some(custom_root.join("models").join(DEFAULT_WHISPER_VAD_MODEL))
        );
    }

    #[test]
    fn loads_legacy_config_with_removed_diarization_fields_cleanly() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("config.toml");
        let legacy_toml = r#"
vault_dir = "D:\\vault"
whisper_bin = "D:\\tools\\whisper-cli.exe"
whisper_model = "D:\\tools\\ggml-large-v3.bin"
whisper_language = "pt"
ffmpeg_bin = "D:\\tools\\ffmpeg.exe"
llm_base_url = "http://127.0.0.1:11434"
llm_model = "qwen2.5:7b"
summary_language = "pt-BR"
speaker_name = "Alice"
diarization_enabled = true
diarization_threshold = 0.9
diarization_threads = 6
"#;
        fs::write(&path, legacy_toml).expect("write legacy config");

        let loaded = Config::load(&path)
            .expect("load legacy")
            .expect("config present");

        assert_eq!(loaded.speaker_name, "Alice");
        assert_eq!(loaded.llm_model, "qwen2.5:7b");
    }
}
