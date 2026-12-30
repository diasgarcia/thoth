mod editor;
mod hardware;
mod prompts;
mod providers;
mod wizard;

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::llm::Summarizer;
use crate::llm::ollama::OllamaClient;
use crate::llm::openai_compat::OpenAiCompatClient;
use crate::platform;
use crate::setup::find_on_path;
use crate::transcribe::Transcriber;
use crate::transcribe::tinyasr::TinyAsrTranscriber;
use crate::transcribe::whisper::WhisperCliTranscriber;
use crate::ui::{PanelLine, PinnedScreen};

pub use editor::{run_config_editor, run_setup_wizard};
pub use hardware::{
    GpuInfo, detect_nvidia_gpu, parse_nvidia_smi_line, recommended_ollama_model,
    recommended_transcription_engine, recommended_whisper_model, tinyasr_model_download_url,
    tinyasr_pack_for_language, tinyasr_vad_download_url, whisper_model_download_url,
};

pub(super) const DEFAULT_OLLAMA_URL: &str = "http://127.0.0.1:11434";
pub(super) const DEFAULT_OLLAMA_MODEL: &str = "qwen2.5:7b";
pub(super) const DEFAULT_DEEPSEEK_URL: &str = "https://api.deepseek.com";
pub(super) const DEFAULT_DEEPSEEK_MODEL: &str = "deepseek-flash";
pub(super) const DEFAULT_WHISPER_MODEL: &str = "ggml-large-v3.bin";
pub(super) const DEFAULT_WHISPER_VAD_MODEL: &str = "ggml-silero-v6.2.0.bin";
pub(super) const DEFAULT_TINYASR_MODEL: &str = "en-es-it-pt.tzf.gz";
pub(super) const DEFAULT_TINYASR_VAD_MODEL: &str = "silero_vad.onnx.gz";
pub(super) const SILERO_VAD_HF_URL: &str =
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

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum TranscriptionEngine {
    #[default]
    Whisper,
    Tinyasr,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Config {
    #[serde(default = "Config::current_config_version")]
    pub config_version: u32,
    pub vault_dir: PathBuf,
    #[serde(default)]
    pub transcription_engine: TranscriptionEngine,
    pub whisper_bin: PathBuf,
    pub whisper_model: PathBuf,
    #[serde(default = "Config::default_whisper_vad_model")]
    pub whisper_vad_model: Option<PathBuf>,
    #[serde(default = "Config::default_tinyasr_model")]
    pub tinyasr_model: PathBuf,
    #[serde(default = "Config::default_tinyasr_vad_model")]
    pub tinyasr_vad_model: PathBuf,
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

    pub fn default_tinyasr_model() -> PathBuf {
        Self::default_tools_root()
            .join("models")
            .join(DEFAULT_TINYASR_MODEL)
    }

    pub fn default_tinyasr_vad_model() -> PathBuf {
        Self::default_tools_root()
            .join("models")
            .join(DEFAULT_TINYASR_VAD_MODEL)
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
            transcription_engine: TranscriptionEngine::Whisper,
            whisper_bin: tools.join("whisper").join(whisper_exe),
            whisper_model: tools.join("models").join(DEFAULT_WHISPER_MODEL),
            whisper_vad_model: Some(tools.join("models").join(DEFAULT_WHISPER_VAD_MODEL)),
            tinyasr_model: tools.join("models").join(DEFAULT_TINYASR_MODEL),
            tinyasr_vad_model: tools.join("models").join(DEFAULT_TINYASR_VAD_MODEL),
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

    pub fn transcription_display_label(&self) -> String {
        let model_path = match self.transcription_engine {
            TranscriptionEngine::Whisper => &self.whisper_model,
            TranscriptionEngine::Tinyasr => &self.tinyasr_model,
        };
        let file = model_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| model_path.display().to_string());
        match self.transcription_engine {
            TranscriptionEngine::Whisper => format!("Whisper ({file})"),
            TranscriptionEngine::Tinyasr => format!("TinyASR ({file})"),
        }
    }

    pub fn build_transcriber(&self) -> Box<dyn Transcriber> {
        match self.transcription_engine {
            TranscriptionEngine::Whisper => Box::new(WhisperCliTranscriber::new(
                self.whisper_bin.clone(),
                self.whisper_model.clone(),
                self.whisper_vad_model.clone(),
                self.whisper_language.clone(),
            )),
            TranscriptionEngine::Tinyasr => Box::new(TinyAsrTranscriber::new(
                self.tinyasr_model.clone(),
                self.tinyasr_vad_model.clone(),
                self.whisper_language.clone(),
            )),
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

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
        assert_eq!(loaded.transcription_engine, TranscriptionEngine::Whisper);
    }
}
