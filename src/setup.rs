use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use dialoguer::Confirm;
use flate2::read::GzDecoder;
use indicatif::{ProgressBar, ProgressStyle};
use serde::Deserialize;
use zip::ZipArchive;

use crate::platform;
use crate::ui::truncate_chars;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[cfg(windows)]
const UNINSTALL_REG_PATH: &str = r"HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Thoth";

#[cfg(any(windows, target_os = "linux", test))]
const WHISPER_REPO: &str = "ggml-org/whisper.cpp";
#[cfg(any(windows, target_os = "linux"))]
const WHISPER_RELEASES_ATOM: &str = "https://github.com/ggml-org/whisper.cpp/releases.atom";
#[cfg(any(windows, target_os = "linux"))]
const WHISPER_RELEASES_API: &str =
    "https://api.github.com/repos/ggml-org/whisper.cpp/releases?per_page=10";
#[cfg(any(windows, target_os = "linux"))]
const WHISPER_FALLBACK_TAG: &str = "b5907";
const OLLAMA_LATEST_RELEASE_WEB: &str = "https://github.com/ollama/ollama/releases/latest";
const OLLAMA_LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/ollama/ollama/releases/latest";
#[cfg(windows)]
const FFMPEG_GYAN_LATEST_WEB: &str = "https://github.com/GyanD/codexffmpeg/releases/latest";
#[cfg(windows)]
const FFMPEG_BTBN_DIRECT_URL: &str = "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip";
#[cfg(target_os = "linux")]
const FFMPEG_BTBN_LINUX_DIRECT_URL: &str = "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-linux64-gpl.tar.xz";
#[cfg(target_os = "macos")]
const FFMPEG_MACOS_EVERMEET_URL: &str = "https://evermeet.cx/ffmpeg/getrelease/zip";
#[cfg(windows)]
const FFMPEG_ESSENTIALS_FALLBACK_URL: &str =
    "https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip";
const SHERPA_ONNX_LATEST_RELEASE_WEB: &str =
    "https://github.com/k2-fsa/sherpa-onnx/releases/latest";
const SHERPA_ONNX_DOWNLOAD_BASE: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download";
const SHERPA_ONNX_FALLBACK_TAG: &str = "v2.0.4";
const PYANNOTE_SEG_ARCHIVE_URL: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/speaker-segmentation-models/sherpa-onnx-pyannote-segmentation-3-0.tar.bz2";
const WESPEAKER_EMB_MODEL_URL: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/speaker-recongition-models/wespeaker_en_voxceleb_resnet34_LM.onnx";

pub const DIARIZATION_BIN_NAME: &str = if cfg!(windows) {
    "sherpa-onnx-offline-speaker-diarization.exe"
} else {
    "sherpa-onnx-offline-speaker-diarization"
};

#[derive(Debug, Clone, Deserialize)]
pub struct ReleaseAsset {
    pub name: String,
    pub browser_download_url: String,
}

#[derive(Debug, Deserialize)]
struct GithubRelease {
    #[serde(default)]
    assets: Vec<ReleaseAsset>,
}

pub fn find_on_path(binary_name: &str) -> Option<PathBuf> {
    find_all_on_path(binary_name).into_iter().next()
}

pub fn find_all_on_path(binary_name: &str) -> Vec<PathBuf> {
    let Some(path_var) = std::env::var_os("PATH") else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(binary_name);
        if candidate.is_file() && !found.iter().any(|p: &PathBuf| paths_equal(p, &candidate)) {
            found.push(candidate);
        }
    }
    found
}

pub fn select_whisper_asset(
    assets: &[ReleaseAsset],
    has_nvidia_gpu: bool,
) -> Option<&ReleaseAsset> {
    if has_nvidia_gpu {
        if let Some(a) = assets.iter().find(|a| {
            let n = a.name.to_lowercase();
            n.contains("cuda-12") && n.contains("x64") && n.ends_with(".zip")
        }) {
            return Some(a);
        }
        if let Some(a) = assets.iter().find(|a| {
            let n = a.name.to_lowercase();
            (n.contains("cublas-12") || n.contains("cuda"))
                && n.contains("x64")
                && n.ends_with(".zip")
        }) {
            return Some(a);
        }
    }

    assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case("whisper-bin-x64.zip"))
        .or_else(|| {
            assets.iter().find(|a| {
                let n = a.name.to_lowercase();
                n.contains("win") && n.contains("x64") && n.ends_with(".zip")
            })
        })
}

pub fn select_whisper_asset_for_linux(assets: &[ReleaseAsset]) -> Option<&ReleaseAsset> {
    assets
        .iter()
        .find(|a| {
            let n = a.name.to_lowercase();
            n.contains("ubuntu") && n.contains("x64") && n.ends_with(".tar.gz")
        })
        .or_else(|| {
            assets.iter().find(|a| {
                let n = a.name.to_lowercase();
                n.contains("linux") && n.contains("x64") && n.ends_with(".tar.gz")
            })
        })
}

pub fn select_ollama_asset(assets: &[ReleaseAsset]) -> Option<&ReleaseAsset> {
    if cfg!(target_os = "macos") {
        assets
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case("ollama-darwin.tgz"))
    } else if cfg!(target_os = "linux") {
        assets
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case("ollama-linux-amd64.tar.zst"))
    } else {
        assets
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case("ollama-windows-amd64.zip"))
    }
}

pub fn select_ffmpeg_asset(assets: &[ReleaseAsset]) -> Option<&ReleaseAsset> {
    assets
        .iter()
        .find(|a| {
            let n = a.name.to_lowercase();
            n.contains("essentials") && !n.contains("shared") && n.ends_with(".zip")
        })
        .or_else(|| {
            assets.iter().find(|a| {
                let n = a.name.to_lowercase();
                n.contains("win64")
                    && n.contains("gpl")
                    && !n.contains("shared")
                    && n.ends_with(".zip")
            })
        })
}

pub fn is_own_console_window() -> bool {
    platform::is_own_console_window()
}

pub fn wait_for_enter_to_close() {
    print!("  Press Enter to close...");
    let _ = io::stdout().flush();
    let mut buf = String::new();
    let _ = io::stdin().read_line(&mut buf);
}

pub fn normalize_path_key(path: &Path) -> String {
    let raw = path.to_string_lossy().trim().replace('/', "\\");
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    let trimmed = stripped.trim_end_matches('\\');
    if cfg!(windows) {
        trimmed.to_lowercase()
    } else {
        trimmed.to_string()
    }
}

pub fn paths_equal(a: &Path, b: &Path) -> bool {
    normalize_path_key(a) == normalize_path_key(b)
}

pub fn is_path_inside(path: &Path, root: &Path) -> bool {
    let p = normalize_path_key(path);
    let r = normalize_path_key(root);
    if p.is_empty() || r.is_empty() {
        return false;
    }
    p == r || p.starts_with(&format!("{r}\\"))
}

pub fn path_contains_dir(path_env: &str, dir: &Path) -> bool {
    let target = normalize_path_key(dir);
    if target.is_empty() {
        return true;
    }

    std::env::split_paths(path_env).any(|entry| normalize_path_key(&entry) == target)
}

pub fn find_matching_path_entries(path_env: &str, roots: &[PathBuf]) -> Vec<String> {
    let valid_roots: Vec<&Path> = roots
        .iter()
        .map(PathBuf::as_path)
        .filter(|r| !normalize_path_key(r).is_empty())
        .collect();
    if valid_roots.is_empty() {
        return Vec::new();
    }

    let sep = if cfg!(windows) { ';' } else { ':' };
    path_env
        .split(sep)
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .filter(|entry| {
            let entry_path = Path::new(entry);
            valid_roots
                .iter()
                .any(|root| is_path_inside(entry_path, root))
        })
        .map(ToString::to_string)
        .collect()
}

pub fn remove_dirs_from_path(path_env: &str, roots_to_remove: &[PathBuf]) -> (String, Vec<String>) {
    let valid_roots: Vec<&Path> = roots_to_remove
        .iter()
        .map(PathBuf::as_path)
        .filter(|r| !normalize_path_key(r).is_empty())
        .collect();
    let sep = if cfg!(windows) { ';' } else { ':' };

    let mut kept = Vec::new();
    let mut removed = Vec::new();

    for raw in path_env.split(sep) {
        let entry = raw.trim();
        if entry.is_empty() {
            continue;
        }
        let entry_path = Path::new(entry);
        if valid_roots
            .iter()
            .any(|root| is_path_inside(entry_path, root))
        {
            removed.push(entry.to_string());
        } else {
            kept.push(entry.to_string());
        }
    }

    (kept.join(&sep.to_string()), removed)
}

pub fn installed_bin_dir(tools_root: &Path) -> PathBuf {
    tools_root.join("bin")
}

pub fn installed_exe_path(tools_root: &Path) -> PathBuf {
    let exe_name = if cfg!(windows) { "thoth.exe" } else { "thoth" };
    installed_bin_dir(tools_root).join(exe_name)
}

pub fn install_binary_to_dir(current_exe: &Path, install_dir: &Path) -> Result<PathBuf> {
    let default_name = platform::exe_name("thoth");
    let exe_name = current_exe
        .file_name()
        .unwrap_or_else(|| std::ffi::OsStr::new(&default_name));
    let target = install_dir.join(exe_name);

    if paths_equal(current_exe, &target) {
        platform::set_executable_permission(&target);
        return Ok(target);
    }

    fs::create_dir_all(install_dir)
        .with_context(|| format!("failed to create install dir {}", install_dir.display()))?;
    fs::copy(current_exe, &target).with_context(|| {
        format!(
            "failed to copy {} to {}",
            current_exe.display(),
            target.display()
        )
    })?;
    platform::set_executable_permission(&target);
    Ok(target)
}

pub fn ensure_whisper_binary(
    target_bin: &Path,
    has_nvidia_gpu: bool,
    auto_confirm: bool,
) -> Result<PathBuf> {
    let bin_name = platform::exe_name("whisper-cli");
    if target_bin.is_file() {
        return Ok(target_bin.to_path_buf());
    }
    if let Some(found) = find_on_path(&bin_name) {
        return Ok(found);
    }

    #[cfg(target_os = "macos")]
    {
        let _ = has_nvidia_gpu;
        for candidate in [
            "/opt/homebrew/bin/whisper-cli",
            "/usr/local/bin/whisper-cli",
        ] {
            let p = PathBuf::from(candidate);
            if p.is_file() {
                return Ok(p);
            }
        }
        if let Some(brew) = find_on_path("brew") {
            let should_install = auto_confirm
                || Confirm::new()
                    .with_prompt(
                        "whisper-cli was not found. Install via Homebrew (`brew install whisper-cpp`)?",
                    )
                    .default(true)
                    .interact()?;
            if should_install {
                let status = Command::new(brew)
                    .args(["install", "whisper-cpp"])
                    .status()
                    .context("failed to run `brew install whisper-cpp`")?;
                if status.success() {
                    if let Some(found) = find_on_path("whisper-cli") {
                        return Ok(found);
                    }
                    let opt = PathBuf::from("/opt/homebrew/bin/whisper-cli");
                    if opt.is_file() {
                        return Ok(opt);
                    }
                }
            }
        } else if !auto_confirm {
            eprintln!("  ! Install whisper-cpp via Homebrew: `brew install whisper-cpp`");
        }
        Ok(target_bin.to_path_buf())
    }

    #[cfg(target_os = "linux")]
    {
        let _ = has_nvidia_gpu;
        if !auto_confirm {
            let should_download = Confirm::new()
                .with_prompt(
                    "whisper-cli was not found. Download whisper.cpp Linux build automatically?",
                )
                .default(true)
                .interact()?;
            if !should_download {
                return Ok(target_bin.to_path_buf());
            }
        }

        let asset = resolve_linux_whisper_asset();
        let dest_dir = target_bin
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        fs::create_dir_all(&dest_dir)?;

        let archive_path = dest_dir.join(".whisper-download.tar.gz");
        download_file_with_progress(&asset.browser_download_url, &archive_path, &asset.name)?;
        let extract_res = extract_tar_gz_matching(&archive_path, |entry_path| {
            let name = entry_path.file_name()?.to_str()?;
            if name == "whisper-cli" || is_shared_lib_filename(name) {
                Some(dest_dir.join(name))
            } else {
                None
            }
        });
        let _ = fs::remove_file(&archive_path);
        extract_res?;

        let final_bin = dest_dir.join("whisper-cli");
        if !final_bin.is_file() {
            bail!(
                "downloaded {} but whisper-cli was not found inside the archive",
                asset.name
            );
        }
        platform::set_executable_permission(&final_bin);
        Ok(final_bin)
    }

    #[cfg(windows)]
    {
        if !auto_confirm {
            let flavor = if has_nvidia_gpu { "CUDA GPU" } else { "CPU" };
            let should_download = Confirm::new()
                .with_prompt(format!(
                    "whisper-cli.exe was not found. Download whisper.cpp ({flavor} build) automatically?"
                ))
                .default(true)
                .interact()?;
            if !should_download {
                return Ok(target_bin.to_path_buf());
            }
        }

        let asset = resolve_whisper_asset(has_nvidia_gpu);

        let dest_dir = target_bin
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        fs::create_dir_all(&dest_dir)?;

        let zip_path = dest_dir.join(".whisper-download.zip");
        download_file_with_progress(&asset.browser_download_url, &zip_path, &asset.name)?;
        let extract_res = extract_flat_binaries(&zip_path, &dest_dir);
        let _ = fs::remove_file(&zip_path);
        extract_res?;

        let final_bin = dest_dir.join("whisper-cli.exe");
        if !final_bin.is_file() {
            bail!(
                "downloaded {} but whisper-cli.exe was not found inside the archive",
                asset.name
            );
        }
        Ok(final_bin)
    }
}

pub fn ensure_ffmpeg_binary(target_bin: &Path, auto_confirm: bool) -> Result<PathBuf> {
    let bin_name = platform::exe_name("ffmpeg");
    if target_bin.is_file() {
        return Ok(target_bin.to_path_buf());
    }
    if let Some(found) = find_on_path(&bin_name) {
        return Ok(found);
    }

    if !auto_confirm {
        let should_download = Confirm::new()
            .with_prompt(format!(
                "{bin_name} (for .ogg audio archiving) was not found. Download automatically?"
            ))
            .default(true)
            .interact()?;
        if !should_download {
            return Ok(target_bin.to_path_buf());
        }
    }

    let dest_dir = target_bin
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    fs::create_dir_all(&dest_dir)?;

    #[cfg(windows)]
    {
        let zip_path = dest_dir.join(".ffmpeg-download.zip");
        download_ffmpeg_archive_with_fallback(&zip_path)?;
        let extract_res = extract_single_file_by_name(&zip_path, "ffmpeg.exe", target_bin);
        let _ = fs::remove_file(&zip_path);
        extract_res?;
        Ok(target_bin.to_path_buf())
    }

    #[cfg(target_os = "macos")]
    {
        let zip_path = dest_dir.join(".ffmpeg-download.zip");
        download_file_with_progress(FFMPEG_MACOS_EVERMEET_URL, &zip_path, "ffmpeg-macos.zip")?;
        let extract_res = extract_single_file_by_name(&zip_path, "ffmpeg", target_bin);
        let _ = fs::remove_file(&zip_path);
        extract_res?;
        platform::set_executable_permission(target_bin);
        Ok(target_bin.to_path_buf())
    }

    #[cfg(target_os = "linux")]
    {
        let archive_path = dest_dir.join(".ffmpeg-download.tar.xz");
        download_file_with_progress(
            FFMPEG_BTBN_LINUX_DIRECT_URL,
            &archive_path,
            "ffmpeg-master-latest-linux64-gpl.tar.xz",
        )?;
        let extract_res = extract_single_file_via_system_tar(&archive_path, "ffmpeg", target_bin);
        let _ = fs::remove_file(&archive_path);
        extract_res?;
        platform::set_executable_permission(target_bin);
        Ok(target_bin.to_path_buf())
    }
}

#[cfg(windows)]
fn download_ffmpeg_archive_with_fallback(zip_path: &Path) -> Result<()> {
    let mut errors: Vec<String> = Vec::new();

    if let Some(tag) = resolve_github_latest_tag(FFMPEG_GYAN_LATEST_WEB) {
        let name = format!("ffmpeg-{tag}-essentials_build.zip");
        let url = format!("https://github.com/GyanD/codexffmpeg/releases/download/{tag}/{name}");
        match download_file_with_progress(&url, zip_path, &name) {
            Ok(()) => return Ok(()),
            Err(err) => errors.push(format!("{name}: {err:#}")),
        }
    } else {
        errors.push("could not resolve latest GyanD/codexffmpeg release tag".to_string());
    }

    match download_file_with_progress(
        FFMPEG_BTBN_DIRECT_URL,
        zip_path,
        "ffmpeg-master-latest-win64-gpl.zip",
    ) {
        Ok(()) => return Ok(()),
        Err(err) => errors.push(format!("BtbN/FFmpeg-Builds: {err:#}")),
    }

    match download_file_with_progress(
        FFMPEG_ESSENTIALS_FALLBACK_URL,
        zip_path,
        "ffmpeg-release-essentials.zip",
    ) {
        Ok(()) => Ok(()),
        Err(err) => {
            errors.push(format!("gyan.dev: {err:#}"));
            bail!(
                "failed to download ffmpeg.exe from all mirrors:\n  - {}",
                errors.join("\n  - ")
            );
        }
    }
}

pub fn ensure_ollama_binary(target_bin: &Path, auto_confirm: bool) -> Result<PathBuf> {
    let bin_name = platform::exe_name("ollama");
    if target_bin.is_file() {
        return Ok(target_bin.to_path_buf());
    }
    if let Some(found) = find_on_path(&bin_name) {
        return Ok(found);
    }

    if !auto_confirm {
        let should_download = Confirm::new()
            .with_prompt(format!(
                "{bin_name} was not found. Download portable Ollama automatically?"
            ))
            .default(true)
            .interact()?;
        if !should_download {
            return Ok(target_bin.to_path_buf());
        }
    }

    let dest_dir = target_bin
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    fs::create_dir_all(&dest_dir)?;

    #[cfg(windows)]
    {
        let asset = if let Some(tag) = resolve_github_latest_tag(OLLAMA_LATEST_RELEASE_WEB) {
            ReleaseAsset {
                name: "ollama-windows-amd64.zip".to_string(),
                browser_download_url: format!(
                    "https://github.com/ollama/ollama/releases/download/{tag}/ollama-windows-amd64.zip"
                ),
            }
        } else {
            let release: GithubRelease = fetch_github_json(OLLAMA_LATEST_RELEASE_API)?;
            select_ollama_asset(&release.assets)
                .context("could not find ollama-windows-amd64.zip in latest Ollama GitHub release")?
                .clone()
        };

        let zip_path = dest_dir.join(".ollama-download.zip");
        download_file_with_progress(&asset.browser_download_url, &zip_path, &asset.name)?;
        let extract_res = extract_full_archive(&zip_path, &dest_dir);
        let _ = fs::remove_file(&zip_path);
        extract_res?;

        let final_bin = dest_dir.join("ollama.exe");
        if !final_bin.is_file() {
            bail!(
                "downloaded {} but ollama.exe was not found inside the archive",
                asset.name
            );
        }
        Ok(final_bin)
    }

    #[cfg(target_os = "macos")]
    {
        let asset = if let Some(tag) = resolve_github_latest_tag(OLLAMA_LATEST_RELEASE_WEB) {
            ReleaseAsset {
                name: "ollama-darwin.tgz".to_string(),
                browser_download_url: format!(
                    "https://github.com/ollama/ollama/releases/download/{tag}/ollama-darwin.tgz"
                ),
            }
        } else {
            let release: GithubRelease = fetch_github_json(OLLAMA_LATEST_RELEASE_API)?;
            select_ollama_asset(&release.assets)
                .context("could not find ollama-darwin.tgz in latest Ollama GitHub release")?
                .clone()
        };

        let archive_path = dest_dir.join(".ollama-download.tgz");
        download_file_with_progress(&asset.browser_download_url, &archive_path, &asset.name)?;
        let extract_res = extract_full_tar_gz(&archive_path, &dest_dir);
        let _ = fs::remove_file(&archive_path);
        extract_res?;

        let final_bin = dest_dir.join("ollama");
        if !final_bin.is_file() {
            bail!(
                "downloaded {} but ollama binary was not found inside the archive",
                asset.name
            );
        }
        platform::set_executable_permission(&final_bin);
        Ok(final_bin)
    }

    #[cfg(target_os = "linux")]
    {
        if find_on_path("zstd").is_none() {
            if !auto_confirm {
                eprintln!(
                    "  ! Install Ollama on Linux with: curl -fsSL https://ollama.com/install.sh | sh"
                );
            }
            return Ok(target_bin.to_path_buf());
        }

        let asset = if let Some(tag) = resolve_github_latest_tag(OLLAMA_LATEST_RELEASE_WEB) {
            ReleaseAsset {
                name: "ollama-linux-amd64.tar.zst".to_string(),
                browser_download_url: format!(
                    "https://github.com/ollama/ollama/releases/download/{tag}/ollama-linux-amd64.tar.zst"
                ),
            }
        } else {
            let release: GithubRelease = fetch_github_json(OLLAMA_LATEST_RELEASE_API)?;
            select_ollama_asset(&release.assets)
                .context(
                    "could not find ollama-linux-amd64.tar.zst in latest Ollama GitHub release",
                )?
                .clone()
        };

        let archive_path = dest_dir.join(".ollama-download.tar.zst");
        download_file_with_progress(&asset.browser_download_url, &archive_path, &asset.name)?;
        let spinner = extraction_spinner("Extracting portable Ollama...");
        let status = Command::new("tar")
            .args(["--zstd", "-xf"])
            .arg(&archive_path)
            .arg("-C")
            .arg(&dest_dir)
            .status()
            .context("failed to run `tar --zstd` to extract Ollama")?;
        spinner.finish_and_clear();
        let _ = fs::remove_file(&archive_path);
        if !status.success() {
            bail!("`tar --zstd` exited with {status} while extracting Ollama");
        }

        let candidate = if dest_dir.join("bin").join("ollama").is_file() {
            dest_dir.join("bin").join("ollama")
        } else {
            dest_dir.join("ollama")
        };
        if !candidate.is_file() {
            bail!(
                "downloaded {} but ollama binary was not found inside the archive",
                asset.name
            );
        }
        platform::set_executable_permission(&candidate);
        Ok(candidate)
    }
}

pub fn is_shared_lib_filename(name: &str) -> bool {
    let lower = name.to_lowercase();
    if cfg!(windows) {
        lower.ends_with(".dll")
    } else if cfg!(target_os = "macos") {
        lower.ends_with(".dylib")
    } else {
        lower.ends_with(".so") || lower.contains(".so.")
    }
}

pub fn extract_release_tag_from_url(url: &str) -> Option<String> {
    let (_, after) = url.split_once("/releases/tag/")?;
    let tag = after.split(['/', '?', '#']).next()?.trim();
    if tag.is_empty() {
        return None;
    }
    Some(tag.to_string())
}

pub fn sherpa_onnx_windows_archive_name(tag: &str) -> String {
    format!("sherpa-onnx-{tag}-win-x64-shared-MT-Release-no-tts.tar.bz2")
}

pub fn sherpa_onnx_archive_name_for_platform(tag: &str) -> String {
    if cfg!(windows) {
        sherpa_onnx_windows_archive_name(tag)
    } else if cfg!(target_os = "macos") {
        format!("sherpa-onnx-{tag}-osx-arm64-shared-no-tts.tar.bz2")
    } else {
        format!("sherpa-onnx-{tag}-linux-x64-shared-no-tts.tar.bz2")
    }
}

fn resolve_github_latest_tag(latest_web_url: &str) -> Option<String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(10))
        .redirects(0)
        .build();
    let resp = agent
        .head(latest_web_url)
        .set("User-Agent", "thoth-cli")
        .call()
        .ok()?;
    let target = resp.header("location").unwrap_or_else(|| resp.get_url());
    extract_release_tag_from_url(target)
}

#[cfg(any(windows, target_os = "linux"))]
fn fetch_text_url(url: &str) -> Result<String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(30))
        .build();
    let resp = agent
        .get(url)
        .set("User-Agent", "thoth-cli")
        .call()
        .with_context(|| format!("HTTP GET failed for {url}"))?;
    resp.into_string()
        .with_context(|| format!("failed reading response body from {url}"))
}

pub fn parse_release_tags_from_atom(atom_xml: &str, repo: &str) -> Vec<String> {
    let needle = format!("href=\"https://github.com/{repo}/releases/tag/");
    let mut tags = Vec::new();
    let mut rest = atom_xml;
    while let Some((_, after)) = rest.split_once(&needle) {
        if let Some((tag, tail)) = after.split_once('"') {
            let clean = tag.trim();
            if !clean.is_empty()
                && !clean.contains(['/', '&', '<', '>'])
                && !tags.iter().any(|t| t == clean)
            {
                tags.push(clean.to_string());
            }
            rest = tail;
        } else {
            break;
        }
    }
    tags
}

pub fn parse_download_assets_from_expanded_html(html: &str, repo: &str) -> Vec<ReleaseAsset> {
    let needle = format!("href=\"/{repo}/releases/download/");
    let mut assets = Vec::new();
    let mut rest = html;
    while let Some((_, after)) = rest.split_once(&needle) {
        if let Some((rel, tail)) = after.split_once('"') {
            if let Some((_, file_name)) = rel.rsplit_once('/')
                && !file_name.is_empty()
                && !assets.iter().any(|a: &ReleaseAsset| a.name == file_name)
            {
                assets.push(ReleaseAsset {
                    name: file_name.to_string(),
                    browser_download_url: format!(
                        "https://github.com/{repo}/releases/download/{rel}"
                    ),
                });
            }
            rest = tail;
        } else {
            break;
        }
    }
    assets
}

#[cfg(windows)]
fn resolve_whisper_asset(has_nvidia_gpu: bool) -> ReleaseAsset {
    if let Ok(atom) = fetch_text_url(WHISPER_RELEASES_ATOM) {
        for tag in parse_release_tags_from_atom(&atom, WHISPER_REPO)
            .into_iter()
            .take(6)
        {
            let url = format!("https://github.com/{WHISPER_REPO}/releases/expanded_assets/{tag}");
            if let Ok(html) = fetch_text_url(&url) {
                let assets = parse_download_assets_from_expanded_html(&html, WHISPER_REPO);
                if let Some(asset) = select_whisper_asset(&assets, has_nvidia_gpu) {
                    return asset.clone();
                }
            }
        }
    }

    if let Ok(releases) = fetch_github_json::<Vec<GithubRelease>>(WHISPER_RELEASES_API)
        && let Some(asset) = releases
            .iter()
            .find_map(|rel| select_whisper_asset(&rel.assets, has_nvidia_gpu))
    {
        return asset.clone();
    }

    let name = if has_nvidia_gpu {
        "whisper-bin-win-cuda-12.4.0-x64.zip"
    } else {
        "whisper-bin-x64.zip"
    };
    ReleaseAsset {
        name: name.to_string(),
        browser_download_url: format!(
            "https://github.com/{WHISPER_REPO}/releases/download/{WHISPER_FALLBACK_TAG}/{name}"
        ),
    }
}

#[cfg(target_os = "linux")]
fn resolve_linux_whisper_asset() -> ReleaseAsset {
    if let Ok(atom) = fetch_text_url(WHISPER_RELEASES_ATOM) {
        for tag in parse_release_tags_from_atom(&atom, WHISPER_REPO)
            .into_iter()
            .take(6)
        {
            let url = format!("https://github.com/{WHISPER_REPO}/releases/expanded_assets/{tag}");
            if let Ok(html) = fetch_text_url(&url) {
                let assets = parse_download_assets_from_expanded_html(&html, WHISPER_REPO);
                if let Some(asset) = select_whisper_asset_for_linux(&assets) {
                    return asset.clone();
                }
            }
        }
    }

    if let Ok(releases) = fetch_github_json::<Vec<GithubRelease>>(WHISPER_RELEASES_API)
        && let Some(asset) = releases
            .iter()
            .find_map(|rel| select_whisper_asset_for_linux(&rel.assets))
    {
        return asset.clone();
    }

    let name = "whisper-bin-ubuntu-x64.tar.gz";
    ReleaseAsset {
        name: name.to_string(),
        browser_download_url: format!(
            "https://github.com/{WHISPER_REPO}/releases/download/{WHISPER_FALLBACK_TAG}/{name}"
        ),
    }
}

fn resolve_sherpa_onnx_latest_tag() -> String {
    resolve_github_latest_tag(SHERPA_ONNX_LATEST_RELEASE_WEB)
        .unwrap_or_else(|| SHERPA_ONNX_FALLBACK_TAG.to_string())
}

pub fn extract_tar_reader_matching<R, F>(reader: R, mut filter: F) -> Result<usize>
where
    R: Read,
    F: FnMut(&Path) -> Option<PathBuf>,
{
    let mut archive = tar::Archive::new(reader);
    let mut extracted = 0usize;

    for entry in archive.entries().context("failed reading tar entries")? {
        let mut entry = entry.context("corrupted tar entry")?;
        let entry_type = entry.header().entry_type();
        let is_file = entry_type.is_file();
        let is_symlink = entry_type.is_symlink();
        if !is_file && !is_symlink {
            continue;
        }
        let path = entry
            .path()
            .context("invalid path in tar archive")?
            .into_owned();
        let Some(dest_path) = filter(&path) else {
            continue;
        };
        if let Some(parent) = dest_path.parent() {
            fs::create_dir_all(parent)?;
        }
        if is_file {
            if dest_path.exists() {
                let _ = fs::remove_file(&dest_path);
            }
            let mut out = File::create(&dest_path)
                .with_context(|| format!("failed to create {}", dest_path.display()))?;
            io::copy(&mut entry, &mut out)?;
            extracted += 1;
        } else if is_symlink {
            #[cfg(unix)]
            if let Ok(Some(link_target)) = entry.link_name() {
                let target_name = link_target
                    .file_name()
                    .map(PathBuf::from)
                    .unwrap_or_else(|| link_target.into_owned());
                if dest_path.exists() || dest_path.symlink_metadata().is_ok() {
                    let _ = fs::remove_file(&dest_path);
                }
                let _ = std::os::unix::fs::symlink(target_name, &dest_path);
                extracted += 1;
            }
        }
    }

    Ok(extracted)
}

pub fn extract_tar_bz2_matching<F>(archive_path: &Path, filter: F) -> Result<usize>
where
    F: FnMut(&Path) -> Option<PathBuf>,
{
    let file = File::open(archive_path)
        .with_context(|| format!("failed to open archive {}", archive_path.display()))?;
    let decoder = bzip2_rs::DecoderReader::new(file);
    extract_tar_reader_matching(decoder, filter)
}

pub fn extract_tar_gz_matching<F>(archive_path: &Path, filter: F) -> Result<usize>
where
    F: FnMut(&Path) -> Option<PathBuf>,
{
    let file = File::open(archive_path)
        .with_context(|| format!("failed to open archive {}", archive_path.display()))?;
    let decoder = GzDecoder::new(file);
    extract_tar_reader_matching(decoder, filter)
}

pub fn extract_single_file_from_tar_gz(
    archive_path: &Path,
    target_filename: &str,
    dest_file: &Path,
) -> Result<()> {
    let spinner = extraction_spinner(&format!("Extracting {target_filename}..."));
    let count = extract_tar_gz_matching(archive_path, |entry_path| {
        let name = entry_path.file_name()?.to_str()?;
        if name.eq_ignore_ascii_case(target_filename) {
            Some(dest_file.to_path_buf())
        } else {
            None
        }
    });
    spinner.finish_and_clear();
    if count? == 0 || !dest_file.is_file() {
        bail!(
            "{target_filename} was not found inside {}",
            archive_path.display()
        );
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn extract_full_tar_gz(archive_path: &Path, dest_dir: &Path) -> Result<()> {
    let spinner = extraction_spinner("Extracting portable Ollama...");
    let res = (|| -> Result<()> {
        let file = File::open(archive_path)?;
        let decoder = GzDecoder::new(file);
        let mut archive = tar::Archive::new(decoder);
        archive
            .unpack(dest_dir)
            .context("failed to unpack .tgz archive")?;
        Ok(())
    })();
    spinner.finish_and_clear();
    res
}

#[cfg(target_os = "linux")]
fn extract_single_file_via_system_tar(
    archive_path: &Path,
    target_filename: &str,
    dest_file: &Path,
) -> Result<()> {
    let spinner = extraction_spinner(&format!("Extracting {target_filename}..."));
    let tmp = tempfile::tempdir().context("failed to create temp extraction dir")?;
    let status = Command::new("tar")
        .arg("-xf")
        .arg(archive_path)
        .arg("-C")
        .arg(tmp.path())
        .status()
        .context("failed to run `tar` to extract archive")?;
    spinner.finish_and_clear();
    if !status.success() {
        bail!("`tar` exited with {status} while extracting {target_filename}");
    }
    let found = find_file_recursive(tmp.path(), target_filename).with_context(|| {
        format!(
            "{target_filename} was not found inside {}",
            archive_path.display()
        )
    })?;
    if let Some(parent) = dest_file.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::copy(&found, dest_file).with_context(|| {
        format!(
            "failed to copy extracted {} to {}",
            found.display(),
            dest_file.display()
        )
    })?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn find_file_recursive(root: &Path, target_filename: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(root).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_file_recursive(&path, target_filename) {
                return Some(found);
            }
        } else if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n == target_filename)
        {
            return Some(path);
        }
    }
    None
}

pub fn ensure_diarization_tools(
    target_bin: &Path,
    seg_model: &Path,
    emb_model: &Path,
) -> Result<(PathBuf, PathBuf, PathBuf)> {
    if !target_bin.is_file() {
        let dest_dir = target_bin
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        fs::create_dir_all(&dest_dir)?;

        let tag = resolve_sherpa_onnx_latest_tag();
        let archive_name = sherpa_onnx_archive_name_for_platform(&tag);
        let url = format!("{SHERPA_ONNX_DOWNLOAD_BASE}/{tag}/{archive_name}");
        let archive_path = dest_dir.join(".sherpa-onnx-download.tar.bz2");

        download_file_with_progress(&url, &archive_path, &archive_name)?;
        let extract_res = extract_tar_bz2_matching(&archive_path, |entry_path| {
            let name = entry_path.file_name()?.to_str()?;
            if name.eq_ignore_ascii_case(DIARIZATION_BIN_NAME) {
                Some(target_bin.to_path_buf())
            } else if is_shared_lib_filename(name) {
                Some(dest_dir.join(name))
            } else {
                None
            }
        });
        let _ = fs::remove_file(&archive_path);
        extract_res?;

        if !target_bin.is_file() {
            bail!(
                "downloaded {archive_name} but {DIARIZATION_BIN_NAME} was not found inside the archive"
            );
        }
        platform::set_executable_permission(target_bin);
    }

    if !seg_model.is_file() {
        let models_dir = seg_model
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        fs::create_dir_all(&models_dir)?;

        let archive_path = models_dir.join(".pyannote-seg-download.tar.bz2");
        download_file_with_progress(
            PYANNOTE_SEG_ARCHIVE_URL,
            &archive_path,
            "pyannote-segmentation-3.0.tar.bz2",
        )?;
        let extract_res = extract_tar_bz2_matching(&archive_path, |entry_path| {
            let name = entry_path.file_name()?.to_str()?;
            if name.eq_ignore_ascii_case("model.onnx") {
                Some(seg_model.to_path_buf())
            } else {
                None
            }
        });
        let _ = fs::remove_file(&archive_path);
        extract_res?;

        if !seg_model.is_file() {
            bail!("downloaded PyAnnote segmentation archive but model.onnx was not found");
        }
    }

    if !emb_model.is_file() {
        if let Some(parent) = emb_model.parent() {
            fs::create_dir_all(parent)?;
        }
        download_file_with_progress(
            WESPEAKER_EMB_MODEL_URL,
            emb_model,
            "wespeaker-resnet34-lm.onnx",
        )?;
    }

    Ok((
        target_bin.to_path_buf(),
        seg_model.to_path_buf(),
        emb_model.to_path_buf(),
    ))
}

pub fn ensure_installed_in_user_path(tools_root: &Path, auto_confirm: bool) -> Result<()> {
    ensure_installed_with_options(tools_root, auto_confirm, true)
}

pub fn ensure_installed_with_options(
    tools_root: &Path,
    auto_confirm: bool,
    add_to_path: bool,
) -> Result<()> {
    #[cfg(unix)]
    {
        let Ok(exe) = std::env::current_exe() else {
            return Ok(());
        };
        let install_dir = installed_bin_dir(tools_root);
        let install_bin = installed_exe_path(tools_root);
        let running_from_install_dir = paths_equal(&exe, &install_bin);
        let current_proc_path = std::env::var("PATH").unwrap_or_default();
        let install_dir_on_path = path_contains_dir(&current_proc_path, &install_dir);

        if !running_from_install_dir {
            let should_install = auto_confirm
                || Confirm::new()
                    .with_prompt(format!("Install thoth into '{}'?", install_dir.display()))
                    .default(true)
                    .interact()?;
            if should_install {
                let installed = install_binary_to_dir(&exe, &install_dir)?;
                if !auto_confirm {
                    println!("  ✓ Installed thoth -> {}", installed.display());
                }
            }
        }

        if add_to_path && !install_dir_on_path {
            let should_add = auto_confirm
                || Confirm::new()
                    .with_prompt(format!(
                        "Add '{}' to your shell PATH (~/.zshrc / ~/.bashrc)?",
                        install_dir.display()
                    ))
                    .default(true)
                    .interact()?;
            if should_add {
                let updated = platform::add_dir_to_unix_shell_path(&install_dir)?;
                if !auto_confirm && !updated.is_empty() {
                    println!(
                        "  ✓ Added {} to shell PATH (open a new terminal to run `thoth` anywhere).",
                        install_dir.display()
                    );
                }
            }
        }
        Ok(())
    }

    #[cfg(windows)]
    {
        let Ok(exe) = std::env::current_exe() else {
            return Ok(());
        };
        let Some(exe_dir) = exe.parent() else {
            return Ok(());
        };

        let install_dir = installed_bin_dir(tools_root);
        let install_bin = installed_exe_path(tools_root);
        let running_from_install_dir = paths_equal(&exe, &install_bin);

        let current_proc_path = std::env::var("PATH").unwrap_or_default();
        let user_path = read_windows_user_path().unwrap_or_default();
        let install_dir_on_path = path_contains_dir(&user_path, &install_dir);
        let exe_dir_on_path = path_contains_dir(&user_path, exe_dir)
            || path_contains_dir(&current_proc_path, exe_dir);

        if running_from_install_dir {
            if add_to_path && !install_dir_on_path {
                let should_add = auto_confirm
                    || Confirm::new()
                        .with_prompt(format!(
                            "Add '{}' to your Windows User PATH so you can run `thoth` from any terminal?",
                            install_dir.display()
                        ))
                        .default(true)
                        .interact()?;
                if should_add {
                    add_dir_to_windows_user_path(&install_dir, &user_path)?;
                    if !auto_confirm {
                        println!(
                            "  ✓ Added {} to Windows User PATH (open a new terminal to run `thoth` anywhere).",
                            install_dir.display()
                        );
                    }
                }
            }
            let _ = register_windows_uninstaller(tools_root, &install_bin);
            return Ok(());
        }

        if exe_dir_on_path && !auto_confirm {
            return Ok(());
        }

        if !auto_confirm {
            let prompt = if install_dir_on_path {
                format!(
                    "Copy thoth.exe into '{}' (already in your User PATH)?",
                    install_dir.display()
                )
            } else {
                format!(
                    "Install thoth.exe to '{}' and add it to your Windows User PATH?",
                    install_dir.display()
                )
            };

            let should_install = Confirm::new()
                .with_prompt(prompt)
                .default(true)
                .interact()?;
            if !should_install {
                return Ok(());
            }
        }

        let installed = install_binary_to_dir(&exe, &install_dir)?;
        if !auto_confirm {
            println!("  ✓ Installed thoth.exe -> {}", installed.display());
        }

        if add_to_path && !install_dir_on_path {
            add_dir_to_windows_user_path(&install_dir, &user_path)?;
            if !auto_confirm {
                println!(
                    "  ✓ Added {} to Windows User PATH (you can safely delete the downloaded folder and run `thoth` from any new terminal).",
                    install_dir.display()
                );
            }
        }

        if let Err(err) = register_windows_uninstaller(tools_root, &installed)
            && !auto_confirm
        {
            eprintln!("  ! Could not register Windows Apps uninstaller entry: {err:#}");
        }
        Ok(())
    }
}

#[cfg(windows)]
pub fn read_windows_user_env(name: &str) -> Option<String> {
    let output = Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            "[Environment]::GetEnvironmentVariable($env:THOTH_ENV_NAME, 'User')",
        ])
        .env("THOTH_ENV_NAME", name)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    let val = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if val.is_empty() { None } else { Some(val) }
}

#[cfg(windows)]
pub fn write_windows_user_env(name: &str, value: &str) -> Result<()> {
    let status = Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            "[Environment]::SetEnvironmentVariable($env:THOTH_ENV_NAME, $env:THOTH_ENV_VALUE, 'User')",
        ])
        .env("THOTH_ENV_NAME", name)
        .env("THOTH_ENV_VALUE", value)
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .with_context(|| format!("failed to set Windows User env var {name}"))?;
    if !status.success() {
        bail!("PowerShell exited with {status} while setting User env var {name}");
    }
    Ok(())
}

#[cfg(windows)]
pub fn remove_windows_user_env(name: &str) -> Result<bool> {
    if read_windows_user_env(name).is_none() {
        return Ok(false);
    }
    let status = Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            "[Environment]::SetEnvironmentVariable($env:THOTH_ENV_NAME, $null, 'User')",
        ])
        .env("THOTH_ENV_NAME", name)
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .with_context(|| format!("failed to remove Windows User env var {name}"))?;
    if !status.success() {
        bail!("PowerShell exited with {status} while removing User env var {name}");
    }
    Ok(true)
}

#[cfg(windows)]
pub fn read_windows_user_path() -> Result<String> {
    let output = Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            "[Environment]::GetEnvironmentVariable('Path', 'User')",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .context("failed to read Windows User PATH")?;
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

#[cfg(windows)]
pub fn write_windows_user_path(new_path: &str) -> Result<()> {
    let status = Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            "[Environment]::SetEnvironmentVariable('Path', $env:THOTH_NEW_USER_PATH, 'User')",
        ])
        .env("THOTH_NEW_USER_PATH", new_path)
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .context("failed to update Windows User PATH")?;
    if !status.success() {
        bail!("PowerShell exited with {status} while updating User PATH");
    }
    Ok(())
}

#[cfg(windows)]
fn add_dir_to_windows_user_path(dir: &Path, existing_user_path: &str) -> Result<()> {
    let dir_str = dir.to_string_lossy();
    let new_path = if existing_user_path.trim().is_empty() {
        dir_str.to_string()
    } else {
        format!("{};{}", existing_user_path.trim_end_matches(';'), dir_str)
    };
    write_windows_user_path(&new_path)
}

#[cfg(windows)]
pub fn windows_start_menu_shortcut_path() -> Option<PathBuf> {
    let appdata = dirs::config_dir()?;
    Some(
        appdata
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join("Thoth.lnk"),
    )
}

#[cfg(windows)]
pub fn create_windows_start_menu_shortcut(install_bin: &Path) -> Result<PathBuf> {
    let shortcut = windows_start_menu_shortcut_path()
        .context("could not resolve Windows Start Menu Programs directory")?;
    if let Some(parent) = shortcut.parent() {
        fs::create_dir_all(parent)?;
    }

    let work_dir = install_bin
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let icon_loc = format!("{},0", install_bin.display());
    let script = concat!(
        "$ws = New-Object -ComObject WScript.Shell; ",
        "$sc = $ws.CreateShortcut($env:THOTH_LNK_PATH); ",
        "$sc.TargetPath = $env:THOTH_LNK_TARGET; ",
        "$sc.WorkingDirectory = $env:THOTH_LNK_WORKDIR; ",
        "$sc.IconLocation = $env:THOTH_LNK_ICON; ",
        "$sc.Description = 'Thoth'; ",
        "$sc.Save()"
    );

    let status = Command::new("powershell")
        .args(["-NoProfile", "-Command", script])
        .env("THOTH_LNK_PATH", shortcut.as_os_str())
        .env("THOTH_LNK_TARGET", install_bin.as_os_str())
        .env("THOTH_LNK_WORKDIR", work_dir.as_os_str())
        .env("THOTH_LNK_ICON", &icon_loc)
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .context("failed to create Windows Start Menu shortcut")?;
    if !status.success() {
        bail!("PowerShell exited with {status} while creating Start Menu shortcut");
    }
    Ok(shortcut)
}

#[cfg(windows)]
pub fn remove_windows_start_menu_shortcut() -> bool {
    let Some(shortcut) = windows_start_menu_shortcut_path() else {
        return false;
    };
    if !shortcut.exists() {
        return false;
    }
    fs::remove_file(shortcut).is_ok()
}

#[cfg(windows)]
pub fn register_windows_uninstaller(tools_root: &Path, install_bin: &Path) -> Result<()> {
    register_windows_uninstaller_with_version(tools_root, install_bin, env!("CARGO_PKG_VERSION"))
}

#[cfg(windows)]
pub fn register_windows_uninstaller_with_version(
    tools_root: &Path,
    install_bin: &Path,
    version: &str,
) -> Result<()> {
    let script = format!(
        concat!(
            "$p = '{reg}'; ",
            "New-Item -Path $p -Force | Out-Null; ",
            "Set-ItemProperty -Path $p -Name 'DisplayName' -Value 'Thoth'; ",
            "Set-ItemProperty -Path $p -Name 'DisplayVersion' -Value $env:THOTH_REG_VERSION; ",
            "Set-ItemProperty -Path $p -Name 'Publisher' -Value 'Rafael Dias Garcia'; ",
            "Set-ItemProperty -Path $p -Name 'DisplayIcon' -Value $env:THOTH_REG_ICON; ",
            "Set-ItemProperty -Path $p -Name 'InstallLocation' -Value $env:THOTH_REG_LOC; ",
            "Set-ItemProperty -Path $p -Name 'UninstallString' -Value $env:THOTH_REG_UNINSTALL; ",
            "Set-ItemProperty -Path $p -Name 'NoModify' -Type DWord -Value 1; ",
            "Set-ItemProperty -Path $p -Name 'NoRepair' -Type DWord -Value 1"
        ),
        reg = UNINSTALL_REG_PATH
    );

    let uninstall_cmd = format!("\"{}\" uninstall", install_bin.display());
    let status = Command::new("powershell")
        .args(["-NoProfile", "-Command", &script])
        .env("THOTH_REG_VERSION", version.trim_start_matches('v'))
        .env("THOTH_REG_ICON", install_bin.as_os_str())
        .env("THOTH_REG_LOC", tools_root.as_os_str())
        .env("THOTH_REG_UNINSTALL", &uninstall_cmd)
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .context("failed to write Windows Uninstall registry entry")?;
    if !status.success() {
        bail!("PowerShell exited with {status} while writing Uninstall registry entry");
    }
    let _ = create_windows_start_menu_shortcut(install_bin);
    Ok(())
}

#[cfg(windows)]
pub fn has_windows_uninstaller_registration() -> bool {
    let shortcut_exists = windows_start_menu_shortcut_path().is_some_and(|p| p.exists());
    let script = format!("if (Test-Path '{UNINSTALL_REG_PATH}') {{ exit 0 }} else {{ exit 1 }}");
    let reg_exists = Command::new("powershell")
        .args(["-NoProfile", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .is_ok_and(|s| s.success());
    reg_exists || shortcut_exists
}

#[cfg(windows)]
pub fn unregister_windows_uninstaller() -> Result<bool> {
    let removed_shortcut = remove_windows_start_menu_shortcut();
    let reg_exists = {
        let script =
            format!("if (Test-Path '{UNINSTALL_REG_PATH}') {{ exit 0 }} else {{ exit 1 }}");
        Command::new("powershell")
            .args(["-NoProfile", "-Command", &script])
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .is_ok_and(|s| s.success())
    };
    if !reg_exists {
        return Ok(removed_shortcut);
    }
    let script =
        format!("Remove-Item -Path '{UNINSTALL_REG_PATH}' -Recurse -Force -ErrorAction Stop");
    let status = Command::new("powershell")
        .args(["-NoProfile", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .context("failed to remove Windows Uninstall registry entry")?;
    if !status.success() {
        bail!("PowerShell exited with {status} while removing Uninstall registry entry");
    }
    Ok(true)
}

fn fetch_github_json<T: for<'de> Deserialize<'de>>(url: &str) -> Result<T> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(30))
        .build();
    let resp = agent
        .get(url)
        .set("User-Agent", "thoth-cli")
        .set("Accept", "application/vnd.github+json")
        .call()
        .with_context(|| format!("GitHub API request failed for {url}"))?;
    resp.into_json()
        .with_context(|| format!("invalid JSON response from {url}"))
}

pub fn download_file_with_progress(url: &str, dest: &Path, label: &str) -> Result<()> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }

    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(120))
        .build();
    let resp = agent
        .get(url)
        .set("User-Agent", "thoth-cli")
        .call()
        .with_context(|| format!("failed to download {label} from {url}"))?;

    let total_bytes = resp
        .header("Content-Length")
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(0);

    let pb = if total_bytes > 0 {
        let bar = ProgressBar::new(total_bytes);
        let style = ProgressStyle::with_template(
            "  {spinner:.cyan} {msg} [{bar:18.cyan/dim}] {bytes}/{total_bytes} ({bytes_per_sec}, {eta})",
        )
        .unwrap_or_else(|_| ProgressStyle::default_bar())
        .progress_chars("=> ");
        bar.set_style(style);
        bar
    } else {
        let bar = ProgressBar::new_spinner();
        let style =
            ProgressStyle::with_template("  {spinner:.cyan} {msg} {bytes} ({bytes_per_sec})")
                .unwrap_or_else(|_| ProgressStyle::default_spinner());
        bar.set_style(style);
        bar
    };
    pb.set_message(format!("Downloading {}", truncate_chars(label, 24)));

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
        .with_context(|| format!("failed to move downloaded file to {}", dest.display()))?;
    Ok(())
}

// Flatten all .exe and .dll entries into dest_dir so whisper-cli.exe always finds its runtime DLLs.
#[cfg(windows)]
fn extract_flat_binaries(zip_path: &Path, dest_dir: &Path) -> Result<()> {
    let spinner = extraction_spinner("Extracting whisper.cpp binaries...");
    let result = (|| -> Result<()> {
        let file = File::open(zip_path)?;
        let mut archive = ZipArchive::new(file).context("failed to open zip archive")?;
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i)?;
            if entry.is_dir() {
                continue;
            }
            let Some(rel_path) = entry.enclosed_name() else {
                continue;
            };
            let Some(file_name) = rel_path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let lower = file_name.to_lowercase();
            if lower.ends_with(".exe") || lower.ends_with(".dll") {
                let out_path = dest_dir.join(file_name);
                let mut out_file = File::create(&out_path)?;
                io::copy(&mut entry, &mut out_file)?;
            }
        }
        Ok(())
    })();
    spinner.finish_and_clear();
    result?;
    Ok(())
}

pub fn extract_single_file_by_name(
    zip_path: &Path,
    target_filename: &str,
    dest_file: &Path,
) -> Result<()> {
    let spinner = extraction_spinner(&format!("Extracting {target_filename}..."));
    let result = (|| -> Result<()> {
        let file = File::open(zip_path)?;
        let mut archive = ZipArchive::new(file).context("failed to open zip archive")?;
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i)?;
            if entry.is_dir() {
                continue;
            }
            let Some(rel_path) = entry.enclosed_name() else {
                continue;
            };
            if rel_path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|name| name.eq_ignore_ascii_case(target_filename))
            {
                if let Some(parent) = dest_file.parent() {
                    fs::create_dir_all(parent)?;
                }
                let mut out_file = File::create(dest_file)?;
                io::copy(&mut entry, &mut out_file)?;
                return Ok(());
            }
        }
        bail!(
            "{target_filename} was not found inside {}",
            zip_path.display()
        )
    })();
    spinner.finish_and_clear();
    result?;
    Ok(())
}

#[cfg(windows)]
fn extract_full_archive(zip_path: &Path, dest_dir: &Path) -> Result<()> {
    let spinner = extraction_spinner("Extracting portable Ollama...");
    let result = (|| -> Result<()> {
        let file = File::open(zip_path)?;
        let mut archive = ZipArchive::new(file).context("failed to open zip archive")?;
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i)?;
            let Some(rel_path) = entry.enclosed_name() else {
                continue;
            };
            let out_path = dest_dir.join(rel_path);
            if entry.is_dir() {
                fs::create_dir_all(&out_path)?;
            } else {
                if let Some(parent) = out_path.parent() {
                    fs::create_dir_all(parent)?;
                }
                let mut out_file = File::create(&out_path)?;
                io::copy(&mut entry, &mut out_file)?;
            }
        }
        Ok(())
    })();
    spinner.finish_and_clear();
    result?;
    Ok(())
}

fn extraction_spinner(message: &str) -> ProgressBar {
    let pb = ProgressBar::new_spinner();
    let style = ProgressStyle::with_template("  {spinner:.cyan} [{elapsed_precise}] {msg}")
        .unwrap_or_else(|_| ProgressStyle::default_spinner());
    pb.set_style(style);
    pb.set_message(message.to_string());
    pb.enable_steady_tick(Duration::from_millis(120));
    pb
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;
    use zip::write::SimpleFileOptions;

    #[test]
    fn selects_cuda_whisper_asset_for_nvidia_and_cpu_otherwise() {
        let assets = vec![
            ReleaseAsset {
                name: "whisper-bin-x64.zip".to_string(),
                browser_download_url: "https://example.com/cpu.zip".to_string(),
            },
            ReleaseAsset {
                name: "whisper-bin-win-cuda-12.4.0-x64.zip".to_string(),
                browser_download_url: "https://example.com/cuda.zip".to_string(),
            },
        ];

        let gpu_pick = select_whisper_asset(&assets, true);
        let cpu_pick = select_whisper_asset(&assets, false);

        assert_eq!(
            gpu_pick.map(|a| a.name.as_str()),
            Some("whisper-bin-win-cuda-12.4.0-x64.zip")
        );
        assert_eq!(
            cpu_pick.map(|a| a.name.as_str()),
            Some("whisper-bin-x64.zip")
        );
    }

    #[test]
    fn selects_platform_ollama_asset_ignoring_rocm_and_mlx() {
        let assets = vec![
            ReleaseAsset {
                name: "ollama-windows-amd64-rocm.zip".to_string(),
                browser_download_url: "https://example.com/rocm.zip".to_string(),
            },
            ReleaseAsset {
                name: "ollama-windows-amd64-mlx.zip".to_string(),
                browser_download_url: "https://example.com/mlx.zip".to_string(),
            },
            ReleaseAsset {
                name: "ollama-windows-amd64.zip".to_string(),
                browser_download_url: "https://example.com/std.zip".to_string(),
            },
            ReleaseAsset {
                name: "ollama-darwin.tgz".to_string(),
                browser_download_url: "https://example.com/darwin.tgz".to_string(),
            },
            ReleaseAsset {
                name: "ollama-linux-amd64.tar.zst".to_string(),
                browser_download_url: "https://example.com/linux.tar.zst".to_string(),
            },
        ];

        let pick = select_ollama_asset(&assets);

        let expected = if cfg!(target_os = "macos") {
            "ollama-darwin.tgz"
        } else if cfg!(target_os = "linux") {
            "ollama-linux-amd64.tar.zst"
        } else {
            "ollama-windows-amd64.zip"
        };
        assert_eq!(pick.map(|a| a.name.as_str()), Some(expected));
    }

    #[test]
    fn selects_static_windows_ffmpeg_asset_ignoring_shared_builds() {
        let gyan_assets = vec![
            ReleaseAsset {
                name: "ffmpeg-9.1-full_build-shared.zip".to_string(),
                browser_download_url: "https://example.com/shared.zip".to_string(),
            },
            ReleaseAsset {
                name: "ffmpeg-9.1-essentials_build.zip".to_string(),
                browser_download_url: "https://example.com/essentials.zip".to_string(),
            },
        ];
        let btbn_assets = vec![
            ReleaseAsset {
                name: "ffmpeg-master-latest-win64-gpl-shared.zip".to_string(),
                browser_download_url: "https://example.com/btbn-shared.zip".to_string(),
            },
            ReleaseAsset {
                name: "ffmpeg-master-latest-win64-gpl.zip".to_string(),
                browser_download_url: "https://example.com/btbn-static.zip".to_string(),
            },
        ];

        let gyan_pick = select_ffmpeg_asset(&gyan_assets);
        let btbn_pick = select_ffmpeg_asset(&btbn_assets);

        assert_eq!(
            gyan_pick.map(|a| a.name.as_str()),
            Some("ffmpeg-9.1-essentials_build.zip")
        );
        assert_eq!(
            btbn_pick.map(|a| a.name.as_str()),
            Some("ffmpeg-master-latest-win64-gpl.zip")
        );
    }

    #[test]
    fn detects_directory_in_path_ignoring_trailing_slash() {
        let path_env = if cfg!(windows) {
            r"C:\Windows\System32;D:\tools\cargo\bin\"
        } else {
            "/usr/bin:/opt/thoth/bin/"
        };
        let target = if cfg!(windows) {
            Path::new(r"d:\tools\cargo\bin")
        } else {
            Path::new("/opt/thoth/bin")
        };
        let missing = if cfg!(windows) {
            Path::new(r"C:\missing\dir")
        } else {
            Path::new("/missing/dir")
        };

        let found = path_contains_dir(path_env, target);
        let not_found = path_contains_dir(path_env, missing);

        assert!(found);
        assert!(!not_found);
    }

    #[test]
    fn extracts_single_named_binary_from_nested_zip_path() {
        let dir = tempdir().expect("tempdir");
        let zip_path = dir.path().join("pkg.zip");
        let out_bin = dir.path().join("bin").join("ffmpeg.exe");
        let zip_file = File::create(&zip_path).expect("create zip");
        let mut writer = zip::ZipWriter::new(zip_file);
        writer
            .start_file(
                "ffmpeg-9.1-essentials/bin/ffmpeg.exe",
                SimpleFileOptions::default(),
            )
            .expect("start entry");
        writer
            .write_all(b"fake-ffmpeg-binary")
            .expect("write entry");
        writer.finish().expect("finish zip");

        extract_single_file_by_name(&zip_path, "ffmpeg.exe", &out_bin).expect("extract");
        let bytes = fs::read(&out_bin).expect("read extracted");

        assert_eq!(bytes, b"fake-ffmpeg-binary");
    }

    #[test]
    fn removes_matching_directories_and_subdirectories_from_path_preserving_others() {
        let path_env = if cfg!(windows) {
            r"C:\Windows\System32;D:\tools\thoth\bin\;D:\tools\thoth\whisper;D:\tools\cargo\bin;D:\tools\ollama;d:\tools\thoth"
        } else {
            "/usr/bin:/opt/thoth/bin/:/opt/thoth/whisper:/usr/local/bin:/opt/thoth"
        };
        let to_remove = if cfg!(windows) {
            vec![PathBuf::from(r"D:\tools\thoth")]
        } else {
            vec![PathBuf::from("/opt/thoth")]
        };

        let (cleaned, removed) = remove_dirs_from_path(path_env, &to_remove);

        let expected = if cfg!(windows) {
            r"C:\Windows\System32;D:\tools\cargo\bin;D:\tools\ollama"
        } else {
            "/usr/bin:/usr/local/bin"
        };
        assert_eq!(cleaned, expected);
        assert_eq!(removed.len(), 3);
    }

    #[test]
    fn finds_matching_path_entries_case_insensitively_on_windows() {
        let path_env = if cfg!(windows) {
            r"C:\Windows\System32;C:\Users\Alice\AppData\Local\thoth\bin\"
        } else {
            "/usr/bin:/opt/thoth/bin/"
        };
        let candidates = if cfg!(windows) {
            vec![
                PathBuf::from(r"c:\users\alice\appdata\local\thoth\bin"),
                PathBuf::from(r"C:\missing\dir"),
            ]
        } else {
            vec![
                PathBuf::from("/opt/thoth/bin"),
                PathBuf::from("/missing/dir"),
            ]
        };

        let matches = find_matching_path_entries(path_env, &candidates);

        assert_eq!(matches.len(), 1);
    }

    #[test]
    fn installs_binary_into_target_bin_directory() {
        let dir = tempdir().expect("tempdir");
        let src_exe = dir.path().join("downloads").join("thoth.exe");
        let install_dir = dir.path().join("tools").join("bin");
        fs::create_dir_all(src_exe.parent().expect("parent")).expect("mkdir src");
        fs::write(&src_exe, b"fake-thoth-exe").expect("write src");

        let installed = install_binary_to_dir(&src_exe, &install_dir).expect("install");
        let bytes = fs::read(&installed).expect("read installed");

        assert_eq!(installed, install_dir.join("thoth.exe"));
        assert_eq!(bytes, b"fake-thoth-exe");
    }

    #[test]
    fn skips_copy_when_binary_is_already_in_install_directory() {
        let dir = tempdir().expect("tempdir");
        let install_dir = dir.path().join("bin");
        let exe = install_dir.join("thoth.exe");
        fs::create_dir_all(&install_dir).expect("mkdir bin");
        fs::write(&exe, b"existing-binary").expect("write exe");

        let installed = install_binary_to_dir(&exe, &install_dir).expect("install");
        let bytes = fs::read(&installed).expect("read installed");

        assert_eq!(installed, exe);
        assert_eq!(bytes, b"existing-binary");
    }

    #[test]
    fn builds_sherpa_onnx_windows_archive_name_from_release_tag() {
        let url = "https://github.com/k2-fsa/sherpa-onnx/releases/tag/v2.0.4";

        let tag = extract_release_tag_from_url(url);
        let archive = tag.as_deref().map(sherpa_onnx_windows_archive_name);

        assert_eq!(tag.as_deref(), Some("v2.0.4"));
        assert_eq!(
            archive.as_deref(),
            Some("sherpa-onnx-v2.0.4-win-x64-shared-MT-Release-no-tts.tar.bz2")
        );
    }

    #[test]
    fn extracts_only_diarization_exe_and_dlls_from_tar_stream() {
        let dir = tempdir().expect("tempdir");
        let dest = dir.path().join("diarization");
        let target_bin = dest.join(DIARIZATION_BIN_NAME);
        let mut tar_bytes = Vec::new();
        {
            let mut builder = tar::Builder::new(&mut tar_bytes);
            let files: &[(&str, &[u8])] = &[
                (
                    &format!("sherpa/bin/{DIARIZATION_BIN_NAME}"),
                    b"fake-diarizer",
                ),
                ("sherpa/bin/onnxruntime.dll", b"fake-ort-dll"),
                ("sherpa/bin/other-unused-tool.exe", b"ignore-me"),
            ];
            for (path, data) in files {
                let mut header = tar::Header::new_gnu();
                header.set_size(data.len() as u64);
                header.set_mode(0o644);
                header.set_cksum();
                builder
                    .append_data(&mut header, path, *data)
                    .expect("append tar entry");
            }
            builder.finish().expect("finish tar");
        }

        let count = extract_tar_reader_matching(tar_bytes.as_slice(), |entry| {
            let name = entry.file_name()?.to_str()?;
            if name.eq_ignore_ascii_case(DIARIZATION_BIN_NAME) {
                Some(target_bin.clone())
            } else if name.to_lowercase().ends_with(".dll") {
                Some(dest.join(name))
            } else {
                None
            }
        })
        .expect("extract tar");

        assert_eq!(count, 2);
        assert_eq!(fs::read(&target_bin).expect("read bin"), b"fake-diarizer");
        assert_eq!(
            fs::read(dest.join("onnxruntime.dll")).expect("read dll"),
            b"fake-ort-dll"
        );
        assert!(!dest.join("other-unused-tool.exe").exists());
    }

    #[test]
    fn parses_release_tags_from_github_atom_feed_ignoring_changelog_links() {
        let xml = r#"
<feed>
  <entry>
    <link rel="alternate" href="https://github.com/ggml-org/whisper.cpp/releases/tag/v1.9.6"/>
    <content>&lt;a href=&quot;https://github.com/ggml-org/whisper.cpp/releases/tag/ignored&quot;&gt;</content>
  </entry>
  <entry>
    <link rel="alternate" href="https://github.com/ggml-org/whisper.cpp/releases/tag/b5907"/>
  </entry>
</feed>
"#;

        let tags = parse_release_tags_from_atom(xml, WHISPER_REPO);

        assert_eq!(tags, vec!["v1.9.6".to_string(), "b5907".to_string()]);
    }

    #[test]
    fn parses_download_assets_from_github_expanded_assets_html() {
        let html = r#"
<ul>
  <li><a href="/ggml-org/whisper.cpp/releases/download/b5907/whisper-bin-win-cuda-12.4.0-x64.zip">cuda</a></li>
  <li><a href="/ggml-org/whisper.cpp/releases/download/b5907/whisper-bin-x64.zip">cpu</a></li>
</ul>
"#;

        let assets = parse_download_assets_from_expanded_html(html, WHISPER_REPO);
        let cuda_pick = select_whisper_asset(&assets, true);

        assert_eq!(assets.len(), 2);
        assert_eq!(
            cuda_pick.map(|a| a.browser_download_url.as_str()),
            Some(
                "https://github.com/ggml-org/whisper.cpp/releases/download/b5907/whisper-bin-win-cuda-12.4.0-x64.zip"
            )
        );
    }

    #[test]
    fn extracts_single_binary_from_tar_gz_archive() {
        let dir = tempdir().expect("tempdir");
        let archive_path = dir.path().join("thoth-v0.6.0-linux-x86_64.tar.gz");
        let out_bin = dir.path().join("out").join("thoth");
        {
            let file = File::create(&archive_path).expect("create tar.gz");
            let encoder = flate2::write::GzEncoder::new(file, flate2::Compression::default());
            let mut builder = tar::Builder::new(encoder);
            let data = b"fake-elf-thoth";
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder
                .append_data(&mut header, "thoth-v0.6.0-linux-x86_64/thoth", &data[..])
                .expect("append entry");
            builder
                .into_inner()
                .expect("finish tar")
                .finish()
                .expect("finish gz");
        }

        extract_single_file_from_tar_gz(&archive_path, "thoth", &out_bin).expect("extract");
        let bytes = fs::read(&out_bin).expect("read extracted");

        assert_eq!(bytes, b"fake-elf-thoth");
    }

    #[test]
    fn selects_linux_whisper_tarball_asset() {
        let assets = vec![
            ReleaseAsset {
                name: "whisper-bin-x64.zip".to_string(),
                browser_download_url: "https://example.com/win.zip".to_string(),
            },
            ReleaseAsset {
                name: "whisper-bin-ubuntu-x64.tar.gz".to_string(),
                browser_download_url: "https://example.com/linux.tar.gz".to_string(),
            },
        ];

        let pick = select_whisper_asset_for_linux(&assets);

        assert_eq!(
            pick.map(|a| a.name.as_str()),
            Some("whisper-bin-ubuntu-x64.tar.gz")
        );
    }
}
