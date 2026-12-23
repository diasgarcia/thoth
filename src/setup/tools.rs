use std::fs;
use std::path::{Path, PathBuf};
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::process::Command;

use anyhow::{Context, Result, bail};
use dialoguer::Confirm;

use crate::platform;

use super::archive::download_file_with_progress;
#[cfg(windows)]
use super::archive::{extract_flat_binaries, extract_full_archive, extract_single_file_by_name};
#[cfg(target_os = "macos")]
use super::archive::{extract_full_tar_gz, extract_single_file_by_name};
#[cfg(target_os = "linux")]
use super::archive::{
    extract_single_file_via_system_tar, extract_tar_gz_matching, extraction_spinner,
};
#[cfg(target_os = "linux")]
use super::github::resolve_linux_whisper_asset;
#[cfg(windows)]
use super::github::resolve_whisper_asset;
use super::github::{
    GithubRelease, ReleaseAsset, fetch_github_json, resolve_github_latest_tag, select_ollama_asset,
};
use super::paths::find_on_path;
#[cfg(target_os = "linux")]
use super::paths::is_shared_lib_filename;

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
