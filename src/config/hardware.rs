use crate::platform;

use super::{DEFAULT_TINYASR_VAD_MODEL, TranscriptionEngine};

const WHISPER_HF_BASE: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main";
const TINYASR_HF_BASE: &str =
    "https://huggingface.co/TelegramMessenger/TinyASR/resolve/main/models";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuInfo {
    pub name: String,
    pub vram_mib: u64,
}

pub fn detect_nvidia_gpu() -> Option<GpuInfo> {
    platform::detect_nvidia_gpu()
}

pub fn parse_nvidia_smi_line(line: &str) -> Option<GpuInfo> {
    platform::parse_nvidia_smi_line(line)
}

pub(super) fn gpu_acceleration_label(gpu: Option<&GpuInfo>) -> &'static str {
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

pub(super) fn gpu_summary_line(gpu: Option<&GpuInfo>) -> String {
    if let Some(g) = gpu {
        format!("GPU: {} ({:.1} GB)", g.name, g.vram_mib as f64 / 1024.0)
    } else {
        "GPU: None detected (CPU fallback)".to_string()
    }
}

pub fn recommended_transcription_engine(gpu: Option<&GpuInfo>) -> TranscriptionEngine {
    match gpu {
        Some(g) if g.vram_mib >= 3_000 => TranscriptionEngine::Whisper,
        _ => TranscriptionEngine::Tinyasr,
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

pub fn whisper_model_download_url(filename: &str) -> Option<String> {
    match filename {
        "ggml-large-v3.bin" | "ggml-large-v3-q5_0.bin" | "ggml-large-v3-turbo-q5_0.bin" => {
            Some(format!("{WHISPER_HF_BASE}/{filename}"))
        }
        _ => None,
    }
}

pub fn tinyasr_pack_for_language(lang: &str) -> &'static str {
    let primary = lang
        .trim()
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    match primary.as_str() {
        "fr" | "de" => "fr-de.tzf.gz",
        "ru" | "uk" => "en-ru-uk.tzf.gz",
        "nl" | "sv" | "no" | "da" | "is" | "af" => "nl-sv-no-da-is-af.tzf.gz",
        "pl" | "cs" | "sk" => "pl-cs-sk.tzf.gz",
        "ja" => "ja.tzf.gz",
        "ko" => "ko.tzf.gz",
        "zh" => "zh.tzf.gz",
        "ar" => "ar.tzf.gz",
        "hi" | "mr" | "ur" => "hi-mr-ur.tzf.gz",
        "tr" | "az" => "tr-az.tzf.gz",
        "vi" => "vi.tzf.gz",
        "ro" | "sq" => "ro-sq.tzf.gz",
        "hu" | "fi" | "et" => "hu-fi-et.tzf.gz",
        "id" | "ms" => "id-ms.tzf.gz",
        "el" => "el.tzf.gz",
        "he" => "he.tzf.gz",
        "th" | "lo" => "th-lo.tzf.gz",
        "bg" | "sr" | "hr" | "bs" | "sl" | "mk" => "bg-sr-hr-bs-sl-mk.tzf.gz",
        _ => "en-es-it-pt.tzf.gz",
    }
}

pub fn tinyasr_model_download_url(filename: &str) -> String {
    format!("{TINYASR_HF_BASE}/{filename}")
}

pub fn tinyasr_vad_download_url() -> String {
    format!("{TINYASR_HF_BASE}/{DEFAULT_TINYASR_VAD_MODEL}")
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn recommends_tinyasr_for_weak_or_missing_gpu_and_whisper_for_capable_gpu() {
        let weak_gpu = GpuInfo {
            name: "MX150".to_string(),
            vram_mib: 2048,
        };
        let capable_gpu = GpuInfo {
            name: "RTX 3050".to_string(),
            vram_mib: 6144,
        };

        let cpu_pick = recommended_transcription_engine(None);
        let weak_pick = recommended_transcription_engine(Some(&weak_gpu));
        let capable_pick = recommended_transcription_engine(Some(&capable_gpu));

        assert_eq!(cpu_pick, TranscriptionEngine::Tinyasr);
        assert_eq!(weak_pick, TranscriptionEngine::Tinyasr);
        assert_eq!(capable_pick, TranscriptionEngine::Whisper);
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
    fn resolves_download_urls_for_known_whisper_presets_only() {
        let full = whisper_model_download_url("ggml-large-v3.bin");
        let unknown = whisper_model_download_url("custom-model.bin");

        assert!(full.is_some_and(|u| u.ends_with("/ggml-large-v3.bin")));
        assert!(unknown.is_none());
    }

    #[test]
    fn maps_languages_to_expected_tinyasr_packs() {
        assert_eq!(tinyasr_pack_for_language("pt-BR"), "en-es-it-pt.tzf.gz");
        assert_eq!(tinyasr_pack_for_language("en"), "en-es-it-pt.tzf.gz");
        assert_eq!(tinyasr_pack_for_language("de"), "fr-de.tzf.gz");
        assert_eq!(tinyasr_pack_for_language("ja"), "ja.tzf.gz");
        assert_eq!(tinyasr_pack_for_language("auto"), "en-es-it-pt.tzf.gz");
    }
}
