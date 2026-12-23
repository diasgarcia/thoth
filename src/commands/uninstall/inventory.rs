use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::config::Config;
#[cfg(any(unix, test))]
use crate::platform;
use crate::setup::{find_all_on_path, is_path_inside, paths_equal};
#[cfg(windows)]
use crate::setup::{
    find_matching_path_entries, has_windows_uninstaller_registration, read_windows_user_env,
    read_windows_user_path,
};
use crate::vault::{AUDIO_ARCHIVE_DIR_NAME, INDEX_FILE_NAME, QUEUE_DIR_NAME, count_markdown_notes};

#[derive(Debug)]
pub(super) struct UninstallInventory {
    pub(super) tools_root: PathBuf,
    pub(super) tools_exists: bool,
    pub(super) tools_bytes: u64,
    pub(super) extra_binaries: Vec<PathBuf>,
    pub(super) config_dir: PathBuf,
    pub(super) config_exists: bool,
    pub(super) config_bytes: u64,
    pub(super) vault_dir: PathBuf,
    pub(super) vault_exists: bool,
    pub(super) vault_bytes: u64,
    pub(super) vault_notes_count: usize,
    pub(super) vault_internal_bytes: u64,
    pub(super) has_vault_internals: bool,
    #[cfg(windows)]
    pub(super) path_roots_to_remove: Vec<PathBuf>,
    pub(super) matching_path_entries: Vec<String>,
    pub(super) thoth_home_env: Option<String>,
    pub(super) has_windows_app_entry: bool,
}

impl UninstallInventory {
    pub(super) fn has_anything_installed(&self) -> bool {
        self.tools_exists
            || !self.extra_binaries.is_empty()
            || self.config_exists
            || !self.matching_path_entries.is_empty()
            || self.thoth_home_env.is_some()
            || self.has_windows_app_entry
            || self.vault_exists
    }
}

pub(super) fn scan_inventory() -> Result<UninstallInventory> {
    let config_path = Config::default_config_path()?;
    let config_dir = config_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let loaded_config = Config::load(&config_path).ok().flatten();

    #[cfg(windows)]
    let thoth_home_env = read_windows_user_env("THOTH_HOME");
    #[cfg(not(windows))]
    let thoth_home_env = None;

    let tools_root = thoth_home_env
        .as_deref()
        .map(PathBuf::from)
        .unwrap_or_else(Config::default_tools_root);
    let tools_exists = tools_root.exists();
    let tools_bytes = if tools_exists {
        dir_size_bytes(&tools_root)
    } else {
        0
    };

    let exe_name = if cfg!(windows) { "thoth.exe" } else { "thoth" };
    let extra_binaries: Vec<PathBuf> = find_all_on_path(exe_name)
        .into_iter()
        .filter(|bin| !is_path_inside(bin, &tools_root))
        .collect();

    let config_exists = config_dir.exists();
    let config_bytes = if config_exists {
        dir_size_bytes(&config_dir)
    } else {
        0
    };

    let vault_dir = loaded_config
        .as_ref()
        .map(|c| c.vault_dir.clone())
        .unwrap_or_else(Config::default_vault_dir);
    let vault_exists = vault_dir.exists();
    let (vault_bytes, vault_notes_count, vault_internal_bytes, has_vault_internals) =
        if vault_exists {
            let total = dir_size_bytes(&vault_dir);
            let notes = count_markdown_notes(&vault_dir);
            let audio = vault_dir.join(AUDIO_ARCHIVE_DIR_NAME);
            let queue = vault_dir.join(QUEUE_DIR_NAME);
            let index = vault_dir.join(INDEX_FILE_NAME);
            let internal_exists = audio.exists() || queue.exists() || index.exists();
            let internal_size = dir_size_bytes(&audio)
                + dir_size_bytes(&queue)
                + fs::metadata(&index).map(|m| m.len()).unwrap_or(0);
            (total, notes, internal_size, internal_exists)
        } else {
            (0, 0, 0, false)
        };

    let current_exe = std::env::current_exe().ok();
    #[cfg(windows)]
    let path_roots_to_remove = {
        let default_local_root = dirs::data_local_dir().map(|d| d.join("thoth"));
        collect_candidate_path_roots(
            &tools_root,
            default_local_root.as_deref(),
            current_exe.as_deref(),
        )
    };
    #[cfg(not(windows))]
    let _ = &current_exe;

    #[cfg(windows)]
    let matching_path_entries = read_windows_user_path()
        .map(|p| find_matching_path_entries(&p, &path_roots_to_remove))
        .unwrap_or_default();
    #[cfg(unix)]
    let matching_path_entries: Vec<String> = platform::find_unix_shell_rc_with_thoth()
        .into_iter()
        .map(|p| p.display().to_string())
        .collect();

    #[cfg(windows)]
    let has_windows_app_entry = has_windows_uninstaller_registration();
    #[cfg(not(windows))]
    let has_windows_app_entry = false;

    Ok(UninstallInventory {
        tools_root,
        tools_exists,
        tools_bytes,
        extra_binaries,
        config_dir,
        config_exists,
        config_bytes,
        vault_dir,
        vault_exists,
        vault_bytes,
        vault_notes_count,
        vault_internal_bytes,
        has_vault_internals,
        #[cfg(windows)]
        path_roots_to_remove,
        matching_path_entries,
        thoth_home_env,
        has_windows_app_entry,
    })
}

pub fn collect_candidate_path_roots(
    tools_root: &Path,
    default_local_root: Option<&Path>,
    current_exe: Option<&Path>,
) -> Vec<PathBuf> {
    let mut roots = vec![tools_root.to_path_buf()];

    if let Some(local_root) = default_local_root
        && !roots.iter().any(|r| paths_equal(r, local_root))
    {
        roots.push(local_root.to_path_buf());
    }

    if let Some(exe_dir) = current_exe.and_then(Path::parent) {
        let dir_name_mentions_thoth = exe_dir
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.to_lowercase().contains("thoth"));
        let already_covered = roots.iter().any(|r| is_path_inside(exe_dir, r));
        if dir_name_mentions_thoth && !already_covered {
            roots.push(exe_dir.to_path_buf());
        }
    }

    roots
}

fn dir_size_bytes(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    if meta.is_file() {
        return meta.len();
    }
    if !meta.is_dir() {
        return 0;
    }
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| dir_size_bytes(&entry.path()))
        .sum()
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;

    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_byte_sizes_human_readably() {
        let small = format_bytes(512);
        let kb = format_bytes(2048);
        let mb = format_bytes(5 * 1024 * 1024);
        let gb = format_bytes(3 * 1024 * 1024 * 1024);

        assert_eq!(small, "512 B");
        assert_eq!(kb, "2 KB");
        assert_eq!(mb, "5.0 MB");
        assert_eq!(gb, "3.00 GB");
    }

    #[test]
    fn collects_thoth_path_roots_without_including_cargo_bin() {
        let base = if cfg!(windows) {
            PathBuf::from(r"D:\tools")
        } else {
            PathBuf::from("/opt/tools")
        };
        let home = if cfg!(windows) {
            PathBuf::from(r"C:\Users\Alice")
        } else {
            PathBuf::from("/home/alice")
        };
        let tools_root = base.join("thoth");
        let default_local = home.join("local").join("thoth");
        let cargo_exe = base
            .join("cargo")
            .join("bin")
            .join(platform::exe_name("thoth"));
        let extracted_dir = home.join("Downloads").join("thoth-v0.1.1");
        let extracted_exe = extracted_dir.join(platform::exe_name("thoth"));

        let from_cargo =
            collect_candidate_path_roots(&tools_root, Some(&default_local), Some(&cargo_exe));
        let from_extracted =
            collect_candidate_path_roots(&tools_root, Some(&default_local), Some(&extracted_exe));

        assert_eq!(from_cargo.len(), 2);
        assert_eq!(from_extracted.len(), 3);
        assert!(from_extracted.contains(&extracted_dir));
    }
}
