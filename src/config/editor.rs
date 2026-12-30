use std::path::{Path, PathBuf};

use anyhow::Result;
use dialoguer::Select;

use crate::platform;
use crate::ui::{PanelLine, PinnedScreen, SelectOption};

use super::hardware::{
    GpuInfo, gpu_acceleration_label, gpu_summary_line, recommended_ollama_model,
    recommended_transcription_engine, recommended_whisper_model, tinyasr_pack_for_language,
};
use super::prompts::prompt_text;
use super::providers::{prompt_llm_choice, prompt_transcription_choice};
use super::wizard::{run_custom_setup, run_express_setup};
use super::{Config, LlmProvider, TranscriptionEngine};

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
        let rec_engine = recommended_transcription_engine(gpu.as_ref());
        let rec_whisper = recommended_whisper_model(gpu.as_ref());
        let rec_tinyasr = tinyasr_pack_for_language(&base.whisper_language);
        let rec_ollama = recommended_ollama_model(gpu.as_ref());
        let path_summary = if cfg!(windows) {
            "Windows User PATH + Apps"
        } else {
            "Shell PATH (~/.zshrc / ~/.bashrc)"
        };

        let asr_line = match rec_engine {
            TranscriptionEngine::Tinyasr => {
                format!("  • ASR     : TinyASR CPU ({rec_tinyasr}, ~33 MB)")
            }
            TranscriptionEngine::Whisper => {
                format!("  • Whisper : {flavor} + {rec_whisper}")
            }
        };
        let express_note = match rec_engine {
            TranscriptionEngine::Tinyasr => "Fully automatic (~3.5–5 GB download, 100% offline).",
            TranscriptionEngine::Whisper => "Fully automatic (~7–10 GB download, 100% offline).",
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
            PanelLine::normal(asr_line),
            PanelLine::normal("  • VAD     : Silero VAD + FFmpeg"),
            PanelLine::normal(format!("  • LLM     : Portable Ollama + {rec_ollama}")),
            PanelLine::empty(),
            PanelLine::dim(express_note),
        ];

        let custom_preview = vec![
            PanelLine::cyan("Custom install (step by step)"),
            PanelLine::empty(),
            PanelLine::normal(gpu_summary_line(gpu.as_ref())),
            PanelLine::empty(),
            PanelLine::normal("  • Choose custom Obsidian vault / Git repo path"),
            PanelLine::normal("  • Pick LLM backend: local Ollama, DeepSeek API,"),
            PanelLine::normal("    OpenAI, Groq, OpenRouter, or custom endpoint"),
            PanelLine::normal("  • Choose ASR engine: TinyASR (CPU ~33 MB) or Whisper.cpp"),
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
        let asr_label = cfg.transcription_display_label();
        let vad_label = match cfg.transcription_engine {
            TranscriptionEngine::Tinyasr => "Silero VAD (built-in)",
            TranscriptionEngine::Whisper if cfg.whisper_vad_model.is_some() => "Silero VAD",
            TranscriptionEngine::Whisper => "Disabled",
        };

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

        let asr_preview = prepend_banner(vec![
            PanelLine::gold("Transcription (TinyASR / Whisper)"),
            PanelLine::empty(),
            PanelLine::normal(format!("Engine   : {asr_label}")),
            PanelLine::normal(format!("Language : {}", cfg.whisper_language)),
            PanelLine::normal(format!("VAD      : {vad_label}")),
            PanelLine::empty(),
            PanelLine::dim("Switch between TinyASR (CPU) and Whisper.cpp anytime."),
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
            PanelLine::dim("PATH, FFmpeg, ASR engine, and LLM backend)."),
        ]);

        let options = [
            SelectOption::new(
                format!("LLM provider & model ({})", cfg.llm_model),
                llm_preview,
            ),
            SelectOption::new(
                format!("Transcription & language ({asr_label})"),
                asr_preview,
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
                    PanelLine::gold("Transcription (TinyASR / Whisper)"),
                    PanelLine::dim(gpu_summary_line(gpu)),
                    PanelLine::empty(),
                    PanelLine::normal(format!("Current  : {asr_label}")),
                    PanelLine::normal(format!("Language : {}", cfg.whisper_language)),
                ];
                if let Some(asr) =
                    prompt_transcription_choice(&cfg, gpu, true, &mut screen, &panel)?
                    && let Some(whisper_language) = prompt_text(
                        &mut screen,
                        &panel,
                        "Spoken language code (e.g. pt, en, auto)",
                        Some(&cfg.whisper_language),
                        false,
                    )?
                {
                    cfg.transcription_engine = asr.engine;
                    cfg.whisper_bin = asr.whisper_bin;
                    cfg.whisper_model = asr.whisper_model;
                    cfg.whisper_vad_model = asr.whisper_vad_model;
                    cfg.tinyasr_model = asr.tinyasr_model;
                    cfg.tinyasr_vad_model = asr.tinyasr_vad_model;
                    cfg.whisper_language = whisper_language.trim().to_string();
                    persist(&cfg)?;
                    changed = true;
                    status_banner = Some(format!(
                        "✓ Saved: Transcription set to {}",
                        cfg.transcription_display_label()
                    ));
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
