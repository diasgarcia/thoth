use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use chrono::Local;

use crate::audio::record_session_until_stop;
use crate::config::Config;
use crate::vault::markdown::format_duration;
use crate::vault::{
    ActiveRecording, QUEUE_DIR_NAME, STOP_FILE_NAME, SessionMeta, SessionStatus, build_session_id,
    clear_active_recording, ensure_vault_layout, list_pending_sessions, read_active_recording,
    read_session_meta, write_active_recording, write_session_meta,
};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const DETACHED_FLAGS: u32 = 0x0000_0200 | 0x0000_0008 | 0x0800_0000;

pub fn start(cfg: &Config, name: Option<String>) -> Result<()> {
    ensure_vault_layout(&cfg.vault_dir)?;

    if let Some(active) = read_active_recording(&cfg.vault_dir)? {
        if is_process_alive(active.pid) {
            bail!(
                "a recording is already active (pid {}, started at {}). Run `thoth stop` first.",
                active.pid,
                active.started_at.format("%H:%M:%S")
            );
        }
        clear_active_recording(&cfg.vault_dir)?;
    }

    let started_at = Local::now();
    let session_id = build_session_id(started_at, name.as_deref());
    let session_dir = cfg.vault_dir.join(QUEUE_DIR_NAME).join(&session_id);
    fs::create_dir_all(&session_dir)
        .with_context(|| format!("failed to create session dir {}", session_dir.display()))?;

    let meta = SessionMeta {
        id: session_id.clone(),
        started_at,
        ended_at: None,
        name: name.clone(),
        status: SessionStatus::Recording,
    };
    write_session_meta(&session_dir, &meta)?;

    let exe = std::env::current_exe().context("failed to resolve current thoth executable")?;
    let mut cmd = Command::new(exe);
    cmd.args(["_record-daemon", "--session-dir"])
        .arg(&session_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    #[cfg(windows)]
    cmd.creation_flags(DETACHED_FLAGS);

    let child = cmd
        .spawn()
        .context("failed to spawn background recording daemon")?;

    let active = ActiveRecording {
        pid: child.id(),
        session_dir: session_dir.clone(),
        started_at,
        name,
    };
    write_active_recording(&cfg.vault_dir, &active)?;

    println!("Recording started: {session_id}");
    println!(
        "Capturing microphone ({}) + system audio in background.",
        cfg.speaker_name
    );
    println!("Run `thoth stop` when finished.");
    Ok(())
}

pub fn status(cfg: &Config) -> Result<()> {
    ensure_vault_layout(&cfg.vault_dir)?;

    match read_active_recording(&cfg.vault_dir)? {
        Some(active) if is_process_alive(active.pid) => {
            let elapsed = (Local::now() - active.started_at).num_seconds().max(0) as u64;
            println!(
                "Active recording: {} (elapsed: {}, pid: {})",
                active
                    .session_dir
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| active.session_dir.display().to_string()),
                format_duration(elapsed),
                active.pid
            );
        }
        Some(_) => {
            clear_active_recording(&cfg.vault_dir)?;
            println!("Active recording: none (cleaned up stale state)");
        }
        None => {
            println!("Active recording: none");
        }
    }

    let pending = list_pending_sessions(&cfg.vault_dir)?;
    println!("Pending queue: {} recording(s)", pending.len());
    for s in &pending {
        println!("  - {}", s.meta.id);
    }
    Ok(())
}

pub fn stop(cfg: &Config) -> Result<()> {
    ensure_vault_layout(&cfg.vault_dir)?;

    let Some(active) = read_active_recording(&cfg.vault_dir)? else {
        bail!("no active recording found");
    };

    let stop_file = active.session_dir.join(STOP_FILE_NAME);
    fs::write(&stop_file, b"stop")
        .with_context(|| format!("failed to write stop signal at {}", stop_file.display()))?;

    let deadline = Instant::now() + Duration::from_secs(6);
    while is_process_alive(active.pid) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(100));
    }

    if let Ok(mut meta) = read_session_meta(&active.session_dir)
        && meta.status != SessionStatus::Pending
    {
        meta.ended_at = Some(Local::now());
        meta.status = SessionStatus::Pending;
        let _ = write_session_meta(&active.session_dir, &meta);
    }

    let _ = fs::remove_file(&stop_file);
    clear_active_recording(&cfg.vault_dir)?;

    let elapsed = (Local::now() - active.started_at).num_seconds().max(0) as u64;
    let name = active
        .session_dir
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();

    println!(
        "Recording stopped: {name} (duration: {})",
        format_duration(elapsed)
    );
    println!("Run `thoth process` (or `thoth process --last`) to transcribe and summarize.");
    Ok(())
}

pub fn run_daemon(session_dir: &Path) -> Result<()> {
    let capture_res = record_session_until_stop(session_dir);

    if let Ok(mut meta) = read_session_meta(session_dir) {
        meta.ended_at = Some(Local::now());
        meta.status = SessionStatus::Pending;
        let _ = write_session_meta(session_dir, &meta);
    }

    capture_res
}

fn is_process_alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        let output = Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
            .output();
        match output {
            Ok(out) => {
                let text = String::from_utf8_lossy(&out.stdout);
                text.contains(&format!("\"{pid}\""))
            }
            Err(_) => false,
        }
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        false
    }
}
