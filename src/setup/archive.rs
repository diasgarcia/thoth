use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
#[cfg(target_os = "linux")]
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use flate2::read::GzDecoder;
use indicatif::{ProgressBar, ProgressStyle};
use zip::ZipArchive;

use crate::ui::truncate_chars;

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
pub(super) fn extract_full_tar_gz(archive_path: &Path, dest_dir: &Path) -> Result<()> {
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
pub(super) fn extract_single_file_via_system_tar(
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

// Flatten all .exe and .dll entries into dest_dir so whisper-cli.exe always finds its runtime DLLs.
#[cfg(windows)]
pub(super) fn extract_flat_binaries(zip_path: &Path, dest_dir: &Path) -> Result<()> {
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
pub(super) fn extract_full_archive(zip_path: &Path, dest_dir: &Path) -> Result<()> {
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

pub(super) fn extraction_spinner(message: &str) -> ProgressBar {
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
    use crate::setup::paths::is_shared_lib_filename;
    use tempfile::tempdir;
    use zip::write::SimpleFileOptions;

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
    fn extracts_only_matching_binary_and_shared_libs_from_tar_stream() {
        let dir = tempdir().expect("tempdir");
        let dest = dir.path().join("whisper");
        let target_bin = dest.join("whisper-cli");
        let lib_name = if cfg!(windows) {
            "whisper.dll"
        } else if cfg!(target_os = "macos") {
            "libwhisper.dylib"
        } else {
            "libwhisper.so"
        };
        let lib_entry = format!("bundle/lib/{lib_name}");
        let mut tar_bytes = Vec::new();
        {
            let mut builder = tar::Builder::new(&mut tar_bytes);
            let files: &[(&str, &[u8])] = &[
                ("bundle/bin/whisper-cli", b"fake-whisper"),
                (&lib_entry, b"fake-lib"),
                ("bundle/bin/other-unused-tool", b"ignore-me"),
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
            if name == "whisper-cli" {
                Some(target_bin.clone())
            } else if is_shared_lib_filename(name) {
                Some(dest.join(name))
            } else {
                None
            }
        })
        .expect("extract tar");

        assert_eq!(count, 2);
        assert_eq!(fs::read(&target_bin).expect("read bin"), b"fake-whisper");
        assert_eq!(
            fs::read(dest.join(lib_name)).expect("read lib"),
            b"fake-lib"
        );
        assert!(!dest.join("other-unused-tool").exists());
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
}
