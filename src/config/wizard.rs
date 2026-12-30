use std::path::PathBuf;

use anyhow::Result;

use crate::llm::ollama::OllamaClient;
use crate::platform;
#[cfg(windows)]
use crate::setup::write_windows_user_env;
use crate::setup::{
    download_file_with_progress, ensure_ffmpeg_binary, ensure_installed_in_user_path,
    ensure_installed_with_options, ensure_ollama_binary, ensure_whisper_binary, paths_equal,
};
use crate::ui::{PanelLine, PinnedScreen, StepItem, StepState};

use super::hardware::{
    GpuInfo, gpu_acceleration_label, gpu_summary_line, recommended_ollama_model,
    recommended_transcription_engine, recommended_whisper_model, tinyasr_model_download_url,
    tinyasr_pack_for_language, tinyasr_vad_download_url, whisper_model_download_url,
};
use super::prompts::{prompt_confirm, prompt_select, prompt_text};
use super::providers::{prompt_llm_choice, prompt_transcription_choice};
use super::{
    CURRENT_CONFIG_VERSION, Config, DEFAULT_OLLAMA_URL, DEFAULT_TINYASR_VAD_MODEL,
    DEFAULT_WHISPER_VAD_MODEL, LlmProvider, SILERO_VAD_HF_URL, TranscriptionEngine,
};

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

pub(super) fn run_express_setup(
    base: &Config,
    gpu: Option<&GpuInfo>,
    mut screen: Option<&mut PinnedScreen>,
) -> Result<Option<Config>> {
    let default_tools = Config::default_tools_root();
    let default_tools_str = default_tools.to_string_lossy().to_string();
    let flavor = gpu_acceleration_label(gpu);
    let rec_engine = recommended_transcription_engine(gpu);
    let whisper_filename = recommended_whisper_model(gpu);
    let tinyasr_filename = tinyasr_pack_for_language(&base.whisper_language);
    let ollama_model = recommended_ollama_model(gpu).to_string();

    let dir_panel = vec![
        PanelLine::gold("Express Setup — Folders & PATH"),
        PanelLine::dim(gpu_summary_line(gpu)),
        PanelLine::empty(),
        PanelLine::normal("Choose where tools, models, and your Obsidian vault live."),
        PanelLine::dim("All models (ASR, Silero VAD, Ollama) install"),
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
    let tinyasr_model = models_dir.join(tinyasr_filename);
    let tinyasr_vad_path = models_dir.join(DEFAULT_TINYASR_VAD_MODEL);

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
    let asr_plan_line = match rec_engine {
        TranscriptionEngine::Tinyasr => {
            format!("ASR     : TinyASR CPU ({tinyasr_filename}, ~33 MB)")
        }
        TranscriptionEngine::Whisper => format!("Whisper : {flavor} + {whisper_filename}"),
    };
    let download_note = match rec_engine {
        TranscriptionEngine::Tinyasr => {
            "Downloads ~3.5–5 GB total (TinyASR ~33 MB + Ollama, 100% offline)."
        }
        TranscriptionEngine::Whisper => "Downloads ~9–10 GB total on first run (100% offline).",
    };
    let plan_panel = vec![
        PanelLine::bold("Express installation plan"),
        PanelLine::empty(),
        PanelLine::normal(format!("Install : {}", tools_root.display())),
        PanelLine::normal(format!("Vault   : {}", vault_dir.display())),
        PanelLine::normal(format!("PATH    : {path_plan_text}")),
        PanelLine::normal(asr_plan_line),
        PanelLine::normal("VAD     : Silero VAD"),
        PanelLine::normal(format!("LLM     : Ollama + {ollama_model}")),
        PanelLine::empty(),
        PanelLine::dim(download_note),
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
    let (asr_bin_step, asr_model_step) = match rec_engine {
        TranscriptionEngine::Tinyasr => (
            "TinyASR built-in engine (no external binary needed)".to_string(),
            format!("Download TinyASR ({tinyasr_filename}) & VAD"),
        ),
        TranscriptionEngine::Whisper => (
            format!("Install whisper.cpp ({flavor})"),
            format!("Download {whisper_filename} & VAD"),
        ),
    };
    let mut steps = vec![
        StepItem::pending(path_step_label),
        StepItem::pending(asr_bin_step),
        StepItem::pending("Install FFmpeg (audio archiving)"),
        StepItem::pending(asr_model_step),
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
    let whisper_bin = match rec_engine {
        TranscriptionEngine::Whisper => {
            ensure_whisper_binary(&effective_base.whisper_bin, gpu.is_some(), true)?
        }
        TranscriptionEngine::Tinyasr => effective_base.whisper_bin.clone(),
    };
    steps[1].state = StepState::Done;

    steps[2].state = StepState::Active;
    render(&steps);
    let ffmpeg_bin = ensure_ffmpeg_binary(&effective_base.ffmpeg_bin, true)?;
    steps[2].state = StepState::Done;

    steps[3].state = StepState::Active;
    render(&steps);
    match rec_engine {
        TranscriptionEngine::Whisper => {
            if !whisper_model.exists()
                && let Some(url) = whisper_model_download_url(whisper_filename)
            {
                download_file_with_progress(&url, &whisper_model, whisper_filename)?;
            }
            if !vad_path.exists() {
                download_file_with_progress(
                    SILERO_VAD_HF_URL,
                    &vad_path,
                    DEFAULT_WHISPER_VAD_MODEL,
                )?;
            }
        }
        TranscriptionEngine::Tinyasr => {
            if !tinyasr_model.exists() {
                let url = tinyasr_model_download_url(tinyasr_filename);
                download_file_with_progress(&url, &tinyasr_model, tinyasr_filename)?;
            }
            if !tinyasr_vad_path.exists() {
                let vad_url = tinyasr_vad_download_url();
                download_file_with_progress(
                    &vad_url,
                    &tinyasr_vad_path,
                    DEFAULT_TINYASR_VAD_MODEL,
                )?;
            }
        }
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
        transcription_engine: rec_engine,
        whisper_bin,
        whisper_model,
        whisper_vad_model: Some(vad_path),
        tinyasr_model,
        tinyasr_vad_model: tinyasr_vad_path,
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

pub(super) fn run_custom_setup(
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
        effective_base.tinyasr_model = rebased.tinyasr_model;
        effective_base.tinyasr_vad_model = rebased.tinyasr_vad_model;
        effective_base.ollama_bin = rebased.ollama_bin;
    }

    render_custom(&mut screen, &steps, "Checking PATH & installation...");
    ensure_installed_in_user_path(&chosen_tools_root, false)?;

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
    let asr_panel = custom_setup_panel(
        gpu,
        &steps,
        "Choose TinyASR (CPU) or Whisper.cpp (GPU/CPU) & languages.",
    );
    let Some(asr) =
        prompt_transcription_choice(&effective_base, gpu, false, &mut screen, &asr_panel)?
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
        transcription_engine: asr.engine,
        whisper_bin: asr.whisper_bin,
        whisper_model: asr.whisper_model,
        whisper_vad_model: asr.whisper_vad_model,
        tinyasr_model: asr.tinyasr_model,
        tinyasr_vad_model: asr.tinyasr_vad_model,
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
