use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use anyhow::Result;

use crate::platform;
use crate::setup::{is_path_inside, paths_equal};
use crate::vault::{
    AUDIO_ARCHIVE_DIR_NAME, INDEX_FILE_NAME, QUEUE_DIR_NAME, STOP_FILE_NAME,
    clear_active_recording, read_active_recording,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultAction {
    KeepAll,
    CleanThothDataOnly,
    DeleteEntireVault,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UninstallPlan {
    pub remove_tools: bool,
    pub remove_extra_binaries: bool,
    pub remove_config: bool,
    pub remove_path: bool,
    pub remove_thoth_home_env: bool,
    pub remove_windows_app_entry: bool,
    pub vault_action: VaultAction,
}

impl UninstallPlan {
    pub fn is_empty(&self) -> bool {
        !self.remove_tools
            && !self.remove_extra_binaries
            && !self.remove_config
            && !self.remove_path
            && !self.remove_thoth_home_env
            && !self.remove_windows_app_entry
            && self.vault_action == VaultAction::KeepAll
    }
}

#[derive(Debug, Default)]
pub struct UninstallOutcome {
    pub completed: bool,
    pub deferred_cleanup_paths: Vec<PathBuf>,
}

pub fn execute_filesystem_cleanup(
    tools_root: &Path,
    extra_binaries: &[PathBuf],
    config_dir: &Path,
    vault_dir: &Path,
    plan: &UninstallPlan,
    current_exe: Option<&Path>,
) -> Result<UninstallOutcome> {
    let mut outcome = UninstallOutcome::default();

    if plan.remove_config && config_dir.exists() {
        fs::remove_dir_all(config_dir)?;
    }

    match plan.vault_action {
        VaultAction::KeepAll => {}
        VaultAction::CleanThothDataOnly => {
            for rel in [AUDIO_ARCHIVE_DIR_NAME, QUEUE_DIR_NAME] {
                let target = vault_dir.join(rel);
                if target.exists() {
                    fs::remove_dir_all(&target)?;
                }
            }
            let index_file = vault_dir.join(INDEX_FILE_NAME);
            if index_file.exists() {
                fs::remove_file(&index_file)?;
            }
        }
        VaultAction::DeleteEntireVault => {
            if vault_dir.exists() {
                fs::remove_dir_all(vault_dir)?;
            }
        }
    }

    if plan.remove_extra_binaries {
        for bin in extra_binaries {
            if !bin.exists() {
                continue;
            }
            if current_exe.is_some_and(|exe| paths_equal(exe, bin)) {
                outcome.deferred_cleanup_paths.push(bin.clone());
            } else {
                fs::remove_file(bin)?;
            }
        }
    }

    if plan.remove_tools && tools_root.exists() {
        let exe_inside_tools = current_exe.is_some_and(|exe| is_path_inside(exe, tools_root));
        if exe_inside_tools {
            remove_unlocked_contents(tools_root, current_exe);
            outcome
                .deferred_cleanup_paths
                .push(tools_root.to_path_buf());
        } else {
            fs::remove_dir_all(tools_root)?;
        }
    }

    Ok(outcome)
}

pub fn schedule_deferred_removals(paths: &[PathBuf]) {
    for path in paths {
        schedule_deferred_removal(path);
    }
}

fn schedule_deferred_removal(path: &Path) {
    platform::schedule_deferred_removal(path);
}

pub(super) fn stop_running_thoth_processes(tools_root: &Path, vault_dir: &Path) {
    let mut stopped_any = false;

    if let Ok(Some(active)) = read_active_recording(vault_dir) {
        let _ = fs::write(active.session_dir.join(STOP_FILE_NAME), b"stop");
        platform::kill_process_tree(active.pid);
        let _ = clear_active_recording(vault_dir);
        stopped_any = true;
    }

    if tools_root.exists() {
        platform::stop_processes_under_root(tools_root);
        stopped_any = true;
    }

    if stopped_any {
        thread::sleep(Duration::from_millis(350));
    }
}

fn remove_unlocked_contents(dir: &Path, keep_locked: Option<&Path>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if keep_locked.is_some_and(|locked| paths_equal(&path, locked)) {
            continue;
        }
        if path.is_dir() {
            if keep_locked.is_some_and(|locked| is_path_inside(locked, &path)) {
                remove_unlocked_contents(&path, keep_locked);
            } else {
                let _ = fs::remove_dir_all(&path);
            }
        } else {
            let _ = fs::remove_file(&path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn keeps_vault_notes_safe_when_uninstalling_app_and_config_only() {
        let dir = tempdir().expect("tempdir");
        let tools = dir.path().join("tools");
        let config = dir.path().join("config");
        let vault = dir.path().join("vault");
        let note = vault.join("2026").join("12").join("19").join("note.md");
        fs::create_dir_all(tools.join("models")).expect("mkdir tools");
        fs::create_dir_all(&config).expect("mkdir config");
        fs::create_dir_all(note.parent().expect("note parent")).expect("mkdir note");
        fs::create_dir_all(vault.join(AUDIO_ARCHIVE_DIR_NAME)).expect("mkdir audio");
        fs::write(tools.join("models").join("m.bin"), b"model").expect("write model");
        fs::write(config.join("config.toml"), b"cfg").expect("write cfg");
        fs::write(&note, b"# My Note").expect("write note");
        let plan = UninstallPlan {
            remove_tools: true,
            remove_extra_binaries: false,
            remove_config: true,
            remove_path: false,
            remove_thoth_home_env: false,
            remove_windows_app_entry: false,
            vault_action: VaultAction::KeepAll,
        };

        let outcome =
            execute_filesystem_cleanup(&tools, &[], &config, &vault, &plan, None).expect("cleanup");

        assert!(outcome.deferred_cleanup_paths.is_empty());
        assert!(!tools.exists());
        assert!(!config.exists());
        assert!(note.is_file());
        assert!(vault.join(AUDIO_ARCHIVE_DIR_NAME).is_dir());
    }

    #[test]
    fn cleans_thoth_vault_internals_while_preserving_markdown_notes() {
        let dir = tempdir().expect("tempdir");
        let tools = dir.path().join("tools");
        let config = dir.path().join("config");
        let vault = dir.path().join("vault");
        let note = vault.join("2026").join("meeting.md");
        fs::create_dir_all(note.parent().expect("note parent")).expect("mkdir note");
        fs::create_dir_all(vault.join(AUDIO_ARCHIVE_DIR_NAME)).expect("mkdir audio");
        fs::create_dir_all(vault.join(QUEUE_DIR_NAME)).expect("mkdir queue");
        fs::write(&note, b"# Important meeting").expect("write note");
        fs::write(vault.join(INDEX_FILE_NAME), b"index").expect("write index");
        let plan = UninstallPlan {
            remove_tools: false,
            remove_extra_binaries: false,
            remove_config: false,
            remove_path: false,
            remove_thoth_home_env: false,
            remove_windows_app_entry: false,
            vault_action: VaultAction::CleanThothDataOnly,
        };

        execute_filesystem_cleanup(&tools, &[], &config, &vault, &plan, None).expect("cleanup");

        assert!(note.is_file());
        assert!(!vault.join(AUDIO_ARCHIVE_DIR_NAME).exists());
        assert!(!vault.join(QUEUE_DIR_NAME).exists());
        assert!(!vault.join(INDEX_FILE_NAME).exists());
    }

    #[test]
    fn deletes_entire_vault_when_full_wipe_is_selected() {
        let dir = tempdir().expect("tempdir");
        let tools = dir.path().join("tools");
        let config = dir.path().join("config");
        let vault = dir.path().join("vault");
        fs::create_dir_all(&vault).expect("mkdir vault");
        fs::write(vault.join("note.md"), b"# Note").expect("write note");
        let plan = UninstallPlan {
            remove_tools: false,
            remove_extra_binaries: false,
            remove_config: false,
            remove_path: false,
            remove_thoth_home_env: false,
            remove_windows_app_entry: false,
            vault_action: VaultAction::DeleteEntireVault,
        };

        execute_filesystem_cleanup(&tools, &[], &config, &vault, &plan, None).expect("cleanup");

        assert!(!vault.exists());
    }

    #[test]
    fn removes_extra_binary_without_touching_sibling_files_or_parent_dir() {
        let dir = tempdir().expect("tempdir");
        let tools = dir.path().join("tools");
        let config = dir.path().join("config");
        let vault = dir.path().join("vault");
        let cargo_bin = dir.path().join("cargo").join("bin");
        let extra_thoth = cargo_bin.join("thoth.exe");
        let cargo_exe = cargo_bin.join("cargo.exe");
        fs::create_dir_all(&cargo_bin).expect("mkdir cargo bin");
        fs::write(&extra_thoth, b"thoth").expect("write thoth");
        fs::write(&cargo_exe, b"cargo").expect("write cargo");
        let plan = UninstallPlan {
            remove_tools: false,
            remove_extra_binaries: true,
            remove_config: false,
            remove_path: false,
            remove_thoth_home_env: false,
            remove_windows_app_entry: false,
            vault_action: VaultAction::KeepAll,
        };

        let outcome = execute_filesystem_cleanup(
            &tools,
            std::slice::from_ref(&extra_thoth),
            &config,
            &vault,
            &plan,
            None,
        )
        .expect("cleanup");

        assert!(outcome.deferred_cleanup_paths.is_empty());
        assert!(!extra_thoth.exists());
        assert!(cargo_exe.is_file());
    }

    #[test]
    fn defers_only_running_extra_binary_when_invoked_from_cargo_bin() {
        let dir = tempdir().expect("tempdir");
        let tools = dir.path().join("tools");
        let config = dir.path().join("config");
        let vault = dir.path().join("vault");
        let cargo_bin = dir.path().join("cargo").join("bin");
        let extra_thoth = cargo_bin.join("thoth.exe");
        fs::create_dir_all(&cargo_bin).expect("mkdir cargo bin");
        fs::write(&extra_thoth, b"thoth").expect("write thoth");
        let plan = UninstallPlan {
            remove_tools: false,
            remove_extra_binaries: true,
            remove_config: false,
            remove_path: false,
            remove_thoth_home_env: false,
            remove_windows_app_entry: false,
            vault_action: VaultAction::KeepAll,
        };

        let outcome = execute_filesystem_cleanup(
            &tools,
            std::slice::from_ref(&extra_thoth),
            &config,
            &vault,
            &plan,
            Some(&extra_thoth),
        )
        .expect("cleanup");

        assert_eq!(outcome.deferred_cleanup_paths, vec![extra_thoth]);
    }

    #[test]
    fn defers_tools_root_deletion_when_running_from_inside_tools_root() {
        let dir = tempdir().expect("tempdir");
        let tools = dir.path().join("tools");
        let config = dir.path().join("config");
        let vault = dir.path().join("vault");
        let exe = tools.join("bin").join("thoth.exe");
        let ffmpeg = tools.join("bin").join("ffmpeg.exe");
        let model = tools.join("models").join("ggml.bin");
        fs::create_dir_all(tools.join("bin")).expect("mkdir bin");
        fs::create_dir_all(tools.join("models")).expect("mkdir models");
        fs::write(&exe, b"running-exe").expect("write exe");
        fs::write(&ffmpeg, b"ffmpeg").expect("write ffmpeg");
        fs::write(&model, b"model").expect("write model");
        let plan = UninstallPlan {
            remove_tools: true,
            remove_extra_binaries: false,
            remove_config: false,
            remove_path: false,
            remove_thoth_home_env: false,
            remove_windows_app_entry: false,
            vault_action: VaultAction::KeepAll,
        };

        let outcome = execute_filesystem_cleanup(&tools, &[], &config, &vault, &plan, Some(&exe))
            .expect("cleanup");

        assert_eq!(outcome.deferred_cleanup_paths, vec![tools.clone()]);
        assert!(exe.is_file());
        assert!(!ffmpeg.exists());
        assert!(!tools.join("models").exists());
    }
}
