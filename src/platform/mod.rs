#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::*;

use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::process::Command;

use crate::config::GpuInfo;

pub const EXE_SUFFIX: &str = if cfg!(windows) { ".exe" } else { "" };

pub const THOTH_SHELL_BEGIN: &str = "# >>> thoth >>>";
pub const THOTH_SHELL_END: &str = "# <<< thoth <<<";

pub fn exe_name(base: &str) -> String {
    format!("{base}{EXE_SUFFIX}")
}

pub fn os_display_name() -> &'static str {
    if cfg!(windows) {
        "Windows"
    } else if cfg!(target_os = "macos") {
        "macOS"
    } else {
        "Linux"
    }
}

pub fn path_env_display_name() -> &'static str {
    if cfg!(windows) {
        "Windows User PATH"
    } else {
        "shell PATH"
    }
}

pub fn detect_hardware_gpu() -> Option<GpuInfo> {
    #[cfg(target_os = "macos")]
    {
        detect_apple_silicon_gpu()
    }
    #[cfg(not(target_os = "macos"))]
    {
        detect_nvidia_gpu()
    }
}

pub fn detect_nvidia_gpu() -> Option<GpuInfo> {
    let mut cmd = Command::new("nvidia-smi");
    cmd.args([
        "--query-gpu=name,memory.total",
        "--format=csv,noheader,nounits",
    ]);
    configure_background_cmd(&mut cmd);
    let output = cmd.output().ok()?;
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

pub fn parse_apple_silicon_gpu(brand: &str, memsize_bytes_str: &str) -> Option<GpuInfo> {
    let bytes = memsize_bytes_str.trim().parse::<u64>().ok()?;
    if bytes == 0 {
        return None;
    }
    let total_mib = bytes / (1024 * 1024);
    // macOS Metal exposes roughly 75% of unified memory to GPU workloads.
    let gpu_mib = (total_mib * 3) / 4;
    let clean_brand = brand.trim();
    let name = if clean_brand.is_empty() {
        "Apple Silicon (Unified Memory)".to_string()
    } else {
        format!("{clean_brand} (Unified Memory)")
    };
    Some(GpuInfo {
        name,
        vram_mib: gpu_mib,
    })
}

#[cfg(target_os = "macos")]
fn detect_apple_silicon_gpu() -> Option<GpuInfo> {
    let mem_out = Command::new("sysctl")
        .args(["-n", "hw.memsize"])
        .output()
        .ok()?;
    if !mem_out.status.success() {
        return None;
    }
    let brand_out = Command::new("sysctl")
        .args(["-n", "machdep.cpu.brand_string"])
        .output()
        .ok();
    let brand = brand_out
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    let mem_str = String::from_utf8_lossy(&mem_out.stdout);
    parse_apple_silicon_gpu(&brand, &mem_str)
}

pub fn prepend_env_search_path(existing: Option<&OsStr>, dir: &Path, sep: &str) -> OsString {
    let mut val = dir.as_os_str().to_os_string();
    if let Some(prev) = existing
        && !prev.is_empty()
    {
        val.push(sep);
        val.push(prev);
    }
    val
}

pub fn has_shell_path_block(content: &str) -> bool {
    content.contains(THOTH_SHELL_BEGIN) && content.contains(THOTH_SHELL_END)
}

pub fn upsert_shell_path_block(content: &str, dir: &Path) -> String {
    let stripped = strip_shell_path_block(content);
    let escaped_dir = dir.to_string_lossy().replace('"', "\\\"");
    let block =
        format!("{THOTH_SHELL_BEGIN}\nexport PATH=\"{escaped_dir}:$PATH\"\n{THOTH_SHELL_END}\n");
    if stripped.is_empty() {
        block
    } else if stripped.ends_with('\n') {
        format!("{stripped}\n{block}")
    } else {
        format!("{stripped}\n\n{block}")
    }
}

pub fn strip_shell_path_block(content: &str) -> String {
    let mut out = Vec::new();
    let mut inside = false;
    for line in content.lines() {
        if line.trim() == THOTH_SHELL_BEGIN {
            inside = true;
            continue;
        }
        if inside {
            if line.trim() == THOTH_SHELL_END {
                inside = false;
            }
            continue;
        }
        out.push(line);
    }
    while out.last().is_some_and(|l| l.trim().is_empty()) {
        out.pop();
    }
    if out.is_empty() {
        String::new()
    } else {
        format!("{}\n", out.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn builds_platform_executable_name() {
        let name = exe_name("whisper-cli");

        if cfg!(windows) {
            assert_eq!(name, "whisper-cli.exe");
        } else {
            assert_eq!(name, "whisper-cli");
        }
    }

    #[test]
    fn parses_apple_silicon_unified_memory_into_gpu_info() {
        let bytes_16gb = (16u64 * 1024 * 1024 * 1024).to_string();

        let gpu = parse_apple_silicon_gpu("Apple M3 Pro\n", &bytes_16gb);

        assert_eq!(
            gpu,
            Some(GpuInfo {
                name: "Apple M3 Pro (Unified Memory)".to_string(),
                vram_mib: 12_288,
            })
        );
    }

    #[test]
    fn prepends_library_directory_preserving_existing_search_path() {
        let dir = PathBuf::from("/opt/thoth/diarization");

        let with_prev = prepend_env_search_path(Some(OsStr::new("/usr/lib")), &dir, ":");
        let without_prev = prepend_env_search_path(None, &dir, ":");

        assert_eq!(with_prev, OsString::from("/opt/thoth/diarization:/usr/lib"));
        assert_eq!(without_prev, OsString::from("/opt/thoth/diarization"));
    }

    #[test]
    fn upserts_and_strips_marked_thoth_shell_path_block_idempotently() {
        let original = "export EDITOR=vim\n";
        let dir1 = PathBuf::from("/home/alice/.local/share/thoth/bin");
        let dir2 = PathBuf::from("/opt/thoth/bin");

        let added = upsert_shell_path_block(original, &dir1);
        let updated = upsert_shell_path_block(&added, &dir2);
        let cleaned = strip_shell_path_block(&updated);

        assert!(has_shell_path_block(&added));
        assert!(updated.contains("/opt/thoth/bin"));
        assert!(!updated.contains("/home/alice/.local/share/thoth/bin"));
        assert!(!has_shell_path_block(&cleaned));
        assert_eq!(cleaned, "export EDITOR=vim\n");
    }
}
