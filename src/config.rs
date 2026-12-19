use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;

use anyhow::{Context, Result, bail};
use dialoguer::{Confirm, Input, Password, Select};
use serde::{Deserialize, Serialize};

use crate::llm::Summarizer;
use crate::llm::ollama::OllamaClient;
use crate::llm::openai_compat::OpenAiCompatClient;
#[cfg(windows)]
use crate::setup::write_windows_user_env;
use crate::setup::{
    download_file_with_progress, ensure_ffmpeg_binary, ensure_installed_in_user_path,
    ensure_ollama_binary, ensure_whisper_binary, find_on_path, paths_equal,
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

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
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
        find_on_path("ollama.exe")
            .unwrap_or_else(|| Self::default_tools_root().join("ollama").join("ollama.exe"))
    }

    pub fn defaults() -> Self {
        Self::defaults_for_tools_root(&Self::default_tools_root())
    }

    pub fn defaults_for_tools_root(tools: &Path) -> Self {
        Self {
            config_version: CURRENT_CONFIG_VERSION,
            vault_dir: Self::default_vault_dir(),
            whisper_bin: tools.join("whisper").join("whisper-cli.exe"),
            whisper_model: tools.join("models").join(DEFAULT_WHISPER_MODEL),
            whisper_vad_model: Some(tools.join("models").join(DEFAULT_WHISPER_VAD_MODEL)),
            whisper_language: DEFAULT_LANGUAGE.to_string(),
            ffmpeg_bin: tools.join("bin").join("ffmpeg.exe"),
            ollama_bin: find_on_path("ollama.exe")
                .unwrap_or_else(|| tools.join("ollama").join("ollama.exe")),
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
    mut screen: Option<&mut PinnedScreen>,
) -> Result<Option<Config>> {
    let base = existing.cloned().unwrap_or_else(Config::defaults);
    let gpu = detect_nvidia_gpu();

    if existing.is_none() {
        let tools_root = Config::default_tools_root();
        let flavor = if gpu.is_some() { "CUDA GPU" } else { "CPU" };
        let rec_whisper = recommended_whisper_model(gpu.as_ref());
        let rec_ollama = recommended_ollama_model(gpu.as_ref());

        let express_preview = vec![
            PanelLine::gold("Express install (recommended)"),
            PanelLine::empty(),
            PanelLine::normal(gpu_summary_line(gpu.as_ref())),
            PanelLine::empty(),
            PanelLine::normal(format!(
                "  • Binary  : {}",
                tools_root.join("bin").display()
            )),
            PanelLine::normal("  • PATH    : Windows User PATH + Apps"),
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

        let mode = if let Some(s) = screen.as_deref_mut() {
            s.select_with_preview("Choose installation mode", &options, 0)?
        } else {
            let labels: Vec<&str> = options.iter().map(|o| o.label.as_str()).collect();
            Select::new()
                .with_prompt("Installation mode")
                .items(&labels)
                .default(0)
                .interact()?
        };

        if mode == 0 {
            return run_express_setup(&base, gpu.as_ref(), screen);
        }
    }

    run_custom_setup(&base, gpu.as_ref(), screen).map(Some)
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
    let tools_root = Config::default_tools_root();
    let models_dir = tools_root.join("models");
    let whisper_filename = recommended_whisper_model(gpu);
    let whisper_model = models_dir.join(whisper_filename);
    let vad_path = models_dir.join(DEFAULT_WHISPER_VAD_MODEL);
    let ollama_model = recommended_ollama_model(gpu).to_string();
    let flavor = if gpu.is_some() { "CUDA GPU" } else { "CPU" };

    let plan_panel = vec![
        PanelLine::bold("Express installation plan"),
        PanelLine::empty(),
        PanelLine::normal(format!("Install : {}", tools_root.display())),
        PanelLine::normal(format!("Vault   : {}", base.vault_dir.display())),
        PanelLine::normal(format!("Whisper : {flavor} + {whisper_filename}")),
        PanelLine::normal("VAD     : Silero v6.2.0"),
        PanelLine::normal(format!("LLM     : Ollama + {ollama_model}")),
        PanelLine::empty(),
        PanelLine::dim("Downloads ~7–10 GB total on first run."),
    ];
    if let Some(s) = screen.as_deref_mut() {
        s.render_panel(&plan_panel);
    }

    let confirm = Confirm::new()
        .with_prompt("Start Express installation now?")
        .default(true)
        .interact()?;
    if !confirm {
        return Ok(None);
    }

    let mut steps = vec![
        StepItem::pending("Install thoth.exe & Windows User PATH"),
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
    ensure_installed_in_user_path(&tools_root, true)?;
    steps[0].state = StepState::Done;

    steps[1].state = StepState::Active;
    render(&steps);
    let whisper_bin = ensure_whisper_binary(&base.whisper_bin, gpu.is_some(), true)?;
    steps[1].state = StepState::Done;

    steps[2].state = StepState::Active;
    render(&steps);
    let ffmpeg_bin = ensure_ffmpeg_binary(&base.ffmpeg_bin, true)?;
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
    let ollama_bin = ensure_ollama_binary(&base.ollama_bin, true)?;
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
        vault_dir: base.vault_dir.clone(),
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
) -> Result<Config> {
    let mut steps = vec![
        StepItem::pending("Installation & Binaries"),
        StepItem::pending("Vault & Profile"),
        StepItem::pending("LLM Provider"),
        StepItem::pending("Transcription & Language"),
    ];

    let render_custom = |screen: &mut Option<&mut PinnedScreen>, steps: &[StepItem], note: &str| {
        if let Some(s) = screen.as_deref_mut() {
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
            s.render_panel(&lines);
        }
    };

    steps[0].state = StepState::Active;
    render_custom(
        &mut screen,
        &steps,
        "Choose install folder for tools & models.",
    );
    let default_tools = Config::default_tools_root();
    let tools_str: String = Input::new()
        .with_prompt("Install folder for tools & models (e.g. D:\\tools\\thoth)")
        .default(default_tools.to_string_lossy().to_string())
        .interact_text()?;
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

    render_custom(&mut screen, &steps, "Checking PATH & Windows Apps...");
    ensure_installed_in_user_path(&chosen_tools_root, false)?;

    render_custom(&mut screen, &steps, "Checking whisper-cli.exe...");
    let whisper_bin = ensure_whisper_binary(&effective_base.whisper_bin, gpu.is_some(), false)?;

    render_custom(&mut screen, &steps, "Checking ffmpeg.exe...");
    let ffmpeg_bin = ensure_ffmpeg_binary(&effective_base.ffmpeg_bin, false)?;
    steps[0].state = StepState::Done;

    steps[1].state = StepState::Active;
    render_custom(&mut screen, &steps, "Choose your Obsidian vault & name.");
    let vault_str: String = Input::new()
        .with_prompt("Obsidian vault path")
        .default(base.vault_dir.to_string_lossy().to_string())
        .interact_text()?;
    let vault_dir = PathBuf::from(vault_str.trim());

    render_custom(&mut screen, &steps, "Your display name in transcripts.");
    let speaker_name: String = Input::new()
        .with_prompt("Your display name (microphone track)")
        .default(base.speaker_name.clone())
        .interact_text()?;
    steps[1].state = StepState::Done;

    steps[2].state = StepState::Active;
    render_custom(&mut screen, &steps, "Choose local Ollama or cloud API.");
    let provider_items = [
        "Ollama (local, offline on your GPU)",
        "DeepSeek API (OpenAI-compatible, cloud)",
        "OpenAI / Groq / OpenRouter / Custom API",
    ];
    let provider_default = match base.llm_provider {
        LlmProvider::Ollama => 0,
        LlmProvider::OpenaiCompatible if base.llm_base_url.contains("deepseek") => 1,
        LlmProvider::OpenaiCompatible => 2,
    };
    let provider_choice = Select::new()
        .with_prompt("LLM provider for summaries")
        .items(&provider_items)
        .default(provider_default)
        .interact()?;

    render_custom(&mut screen, &steps, "Configuring LLM provider...");
    let llm = match provider_choice {
        0 => configure_ollama(&effective_base, gpu)?,
        1 => configure_openai_compat(
            DEFAULT_DEEPSEEK_URL,
            DEFAULT_DEEPSEEK_MODEL,
            "DEEPSEEK_API_KEY",
            effective_base.llm_api_key.as_deref(),
            &effective_base.ollama_bin,
        )?,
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
            )?
        }
    };
    steps[2].state = StepState::Done;

    steps[3].state = StepState::Active;
    render_custom(&mut screen, &steps, "Choose Whisper model & languages.");
    let (whisper_model, whisper_vad_model) = configure_whisper_models(&effective_base)?;

    render_custom(&mut screen, &steps, "Spoken & summary languages.");
    let whisper_language: String = Input::new()
        .with_prompt("Spoken language code (e.g. pt, en, auto)")
        .default(base.whisper_language.clone())
        .interact_text()?;

    let summary_language: String = Input::new()
        .with_prompt("Summary Markdown language (e.g. pt-BR, en)")
        .default(base.summary_language.clone())
        .interact_text()?;
    steps[3].state = StepState::Done;

    Ok(Config {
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

    let ollama_bin = if ollama_url.contains("127.0.0.1") || ollama_url.contains("localhost") {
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
            client.pull_model(&model)?;
        }
    }

    Ok(LlmChoice {
        provider: LlmProvider::Ollama,
        base_url: ollama_url.trim().trim_end_matches('/').to_string(),
        model,
        api_key_env: None,
        api_key: None,
        ollama_bin,
    })
}

fn configure_openai_compat(
    default_url: &str,
    default_model: &str,
    default_env: &str,
    existing_key: Option<&str>,
    ollama_bin: &Path,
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
        ollama_bin: ollama_bin.to_path_buf(),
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
            custom_root.join("whisper").join("whisper-cli.exe")
        );
        assert_eq!(cfg.ffmpeg_bin, custom_root.join("bin").join("ffmpeg.exe"));
        assert_eq!(
            cfg.whisper_model,
            custom_root.join("models").join(DEFAULT_WHISPER_MODEL)
        );
        assert_eq!(
            cfg.whisper_vad_model,
            Some(custom_root.join("models").join(DEFAULT_WHISPER_VAD_MODEL))
        );
    }
}
