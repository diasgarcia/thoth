use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use dialoguer::Confirm;
use indicatif::{ProgressBar, ProgressStyle};
use serde::Deserialize;
use zip::ZipArchive;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const WHISPER_RELEASES_API: &str =
    "https://api.github.com/repos/ggml-org/whisper.cpp/releases?per_page=10";
const OLLAMA_LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/ollama/ollama/releases/latest";
const FFMPEG_ESSENTIALS_URL: &str =
    "https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip";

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
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(binary_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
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

pub fn select_ollama_asset(assets: &[ReleaseAsset]) -> Option<&ReleaseAsset> {
    assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case("ollama-windows-amd64.zip"))
}

pub fn path_contains_dir(path_env: &str, dir: &Path) -> bool {
    let normalize = |p: &Path| -> String {
        let s = p.to_string_lossy().trim().replace('/', "\\");
        let trimmed = s.trim_end_matches('\\');
        if cfg!(windows) {
            trimmed.to_lowercase()
        } else {
            trimmed.to_string()
        }
    };

    let target = normalize(dir);
    if target.is_empty() {
        return true;
    }

    std::env::split_paths(path_env).any(|entry| normalize(&entry) == target)
}

pub fn ensure_whisper_binary(target_bin: &Path, has_nvidia_gpu: bool) -> Result<PathBuf> {
    if target_bin.is_file() {
        return Ok(target_bin.to_path_buf());
    }
    if let Some(found) = find_on_path("whisper-cli.exe") {
        return Ok(found);
    }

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

    let releases: Vec<GithubRelease> = fetch_github_json(WHISPER_RELEASES_API)?;
    let asset = releases
        .iter()
        .find_map(|rel| select_whisper_asset(&rel.assets, has_nvidia_gpu))
        .context("could not find a Windows x64 whisper.cpp asset in recent GitHub releases")?;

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

pub fn ensure_ffmpeg_binary(target_bin: &Path) -> Result<PathBuf> {
    if target_bin.is_file() {
        return Ok(target_bin.to_path_buf());
    }
    if let Some(found) = find_on_path("ffmpeg.exe") {
        return Ok(found);
    }

    let should_download = Confirm::new()
        .with_prompt("ffmpeg.exe (for .ogg audio archiving) was not found. Download automatically?")
        .default(true)
        .interact()?;
    if !should_download {
        return Ok(target_bin.to_path_buf());
    }

    let dest_dir = target_bin
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    fs::create_dir_all(&dest_dir)?;

    let zip_path = dest_dir.join(".ffmpeg-download.zip");
    download_file_with_progress(
        FFMPEG_ESSENTIALS_URL,
        &zip_path,
        "ffmpeg-release-essentials.zip",
    )?;
    let extract_res = extract_single_file_by_name(&zip_path, "ffmpeg.exe", target_bin);
    let _ = fs::remove_file(&zip_path);
    extract_res?;

    Ok(target_bin.to_path_buf())
}

pub fn ensure_ollama_binary(target_bin: &Path) -> Result<PathBuf> {
    if target_bin.is_file() {
        return Ok(target_bin.to_path_buf());
    }
    if let Some(found) = find_on_path("ollama.exe") {
        return Ok(found);
    }

    let should_download = Confirm::new()
        .with_prompt("ollama.exe was not found. Download portable Ollama (~1.7 GB) automatically?")
        .default(true)
        .interact()?;
    if !should_download {
        return Ok(target_bin.to_path_buf());
    }

    let release: GithubRelease = fetch_github_json(OLLAMA_LATEST_RELEASE_API)?;
    let asset = select_ollama_asset(&release.assets)
        .context("could not find ollama-windows-amd64.zip in latest Ollama GitHub release")?;

    let dest_dir = target_bin
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    fs::create_dir_all(&dest_dir)?;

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

pub fn maybe_add_exe_dir_to_user_path() -> Result<()> {
    #[cfg(not(windows))]
    {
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

        let current_proc_path = std::env::var("PATH").unwrap_or_default();
        let user_path = read_windows_user_path().unwrap_or_default();
        if path_contains_dir(&user_path, exe_dir) || path_contains_dir(&current_proc_path, exe_dir)
        {
            return Ok(());
        }

        let should_add = Confirm::new()
            .with_prompt(format!(
                "Add '{}' to your Windows User PATH so you can run `thoth` from any terminal?",
                exe_dir.display()
            ))
            .default(true)
            .interact()?;
        if !should_add {
            return Ok(());
        }

        add_dir_to_windows_user_path(exe_dir, &user_path)?;
        println!(
            "  ✓ Added {} to Windows User PATH (open a new terminal to run `thoth` anywhere).",
            exe_dir.display()
        );
        Ok(())
    }
}

#[cfg(windows)]
fn read_windows_user_path() -> Result<String> {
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
fn add_dir_to_windows_user_path(dir: &Path, existing_user_path: &str) -> Result<()> {
    let dir_str = dir.to_string_lossy();
    let new_path = if existing_user_path.trim().is_empty() {
        dir_str.to_string()
    } else {
        format!("{};{}", existing_user_path.trim_end_matches(';'), dir_str)
    };

    let status = Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            "[Environment]::SetEnvironmentVariable('Path', $env:THOTH_NEW_USER_PATH, 'User')",
        ])
        .env("THOTH_NEW_USER_PATH", &new_path)
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .context("failed to update Windows User PATH")?;
    if !status.success() {
        bail!("PowerShell exited with {status} while updating User PATH");
    }
    Ok(())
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
        .with_context(|| format!("failed to move downloaded file to {}", dest.display()))?;
    println!("  ✓ Downloaded {label} -> {}", dest.display());
    Ok(())
}

// Flatten all .exe and .dll entries into dest_dir so whisper-cli.exe always finds its runtime DLLs.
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
    println!("  ✓ Extracted whisper.cpp -> {}", dest_dir.display());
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
    println!("  ✓ Extracted {target_filename} -> {}", dest_file.display());
    Ok(())
}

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
    println!("  ✓ Extracted Ollama -> {}", dest_dir.display());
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
    fn selects_windows_amd64_ollama_asset_ignoring_rocm_and_mlx() {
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
        ];

        let pick = select_ollama_asset(&assets);

        assert_eq!(
            pick.map(|a| a.name.as_str()),
            Some("ollama-windows-amd64.zip")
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
}
