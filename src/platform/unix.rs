use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use anyhow::Result;

use crate::platform::{
    has_shell_path_block, prepend_env_search_path, strip_shell_path_block, upsert_shell_path_block,
};

unsafe extern "C" {
    fn setsid() -> i32;
}

pub struct Utf8ConsoleGuard;

pub fn enable_utf8_console() -> Utf8ConsoleGuard {
    Utf8ConsoleGuard
}

pub fn is_own_console_window() -> bool {
    false
}

pub fn configure_background_cmd(_cmd: &mut Command) {}

pub fn configure_detached_daemon_cmd(cmd: &mut Command) {
    // SAFETY: `setsid()` is async-signal-safe per POSIX.1-2008 and detaches the
    // recording daemon from the controlling terminal so closing the shell keeps it running.
    unsafe {
        cmd.pre_exec(|| {
            let _ = setsid();
            Ok(())
        });
    }
}

pub fn set_executable_permission(path: &Path) {
    if let Ok(meta) = fs::metadata(path) {
        let mut perms = meta.permissions();
        perms.set_mode(0o755);
        let _ = fs::set_permissions(path, perms);
    }
}

pub fn configure_shared_lib_env(cmd: &mut Command, lib_dir: &Path) {
    let var_name = if cfg!(target_os = "macos") {
        "DYLD_LIBRARY_PATH"
    } else {
        "LD_LIBRARY_PATH"
    };
    let existing = std::env::var_os(var_name);
    let merged = prepend_env_search_path(existing.as_deref(), lib_dir, ":");
    cmd.env(var_name, merged);
}

pub fn is_process_alive(pid: u32) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

pub fn kill_process_tree(pid: u32) {
    let pid_str = pid.to_string();
    let _ = Command::new("pkill")
        .args(["-TERM", "-P", &pid_str])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = Command::new("kill")
        .args(["-TERM", &pid_str])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    thread::sleep(Duration::from_millis(150));
    if is_process_alive(pid) {
        let _ = Command::new("pkill")
            .args(["-KILL", "-P", &pid_str])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        let _ = Command::new("kill")
            .args(["-KILL", &pid_str])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

pub fn schedule_deferred_removal(path: &Path) {
    if path.is_dir() {
        let _ = fs::remove_dir_all(path);
    } else {
        let _ = fs::remove_file(path);
    }
}

pub fn stop_processes_under_root(_tools_root: &Path) {}

pub fn candidate_shell_rc_files() -> Vec<PathBuf> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    let shell = std::env::var("SHELL").unwrap_or_default();
    let mut files = Vec::new();
    if shell.ends_with("zsh") || cfg!(target_os = "macos") {
        files.push(home.join(".zshrc"));
    }
    if shell.ends_with("bash") || home.join(".bashrc").exists() {
        let bashrc = home.join(".bashrc");
        if !files.contains(&bashrc) {
            files.push(bashrc);
        }
    }
    if files.is_empty() {
        files.push(home.join(".profile"));
    }
    files
}

pub fn add_dir_to_unix_shell_path(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut updated = Vec::new();
    for rc in candidate_shell_rc_files() {
        let existing = fs::read_to_string(&rc).unwrap_or_default();
        let next = upsert_shell_path_block(&existing, dir);
        fs::write(&rc, next)?;
        updated.push(rc);
    }
    Ok(updated)
}

pub fn find_unix_shell_rc_with_thoth() -> Vec<PathBuf> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    [".zshrc", ".bashrc", ".profile"]
        .into_iter()
        .map(|name| home.join(name))
        .filter(|path| {
            fs::read_to_string(path)
                .map(|c| has_shell_path_block(&c))
                .unwrap_or(false)
        })
        .collect()
}

pub fn remove_unix_shell_path_entries() -> Result<Vec<PathBuf>> {
    let mut cleaned = Vec::new();
    for rc in find_unix_shell_rc_with_thoth() {
        let existing = fs::read_to_string(&rc)?;
        let next = strip_shell_path_block(&existing);
        fs::write(&rc, next)?;
        cleaned.push(rc);
    }
    Ok(cleaned)
}
