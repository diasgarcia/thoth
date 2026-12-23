pub mod index;
pub mod markdown;

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};

use crate::vault::markdown::slugify;

pub const QUEUE_DIR_NAME: &str = ".queue";
pub const AUDIO_ARCHIVE_DIR_NAME: &str = ".audio";
pub const INDEX_FILE_NAME: &str = ".thoth-index.toml";
pub const ACTIVE_FILE_NAME: &str = ".active.toml";
pub const META_FILE_NAME: &str = "meta.toml";
pub const STOP_FILE_NAME: &str = ".stop";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ActiveRecording {
    pub pid: u32,
    pub session_dir: PathBuf,
    pub started_at: DateTime<Local>,
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionMeta {
    pub id: String,
    pub started_at: DateTime<Local>,
    pub ended_at: Option<DateTime<Local>>,
    pub name: Option<String>,
    pub status: SessionStatus,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SessionStatus {
    Recording,
    Pending,
}

#[derive(Debug, Clone)]
pub struct QueuedSession {
    pub dir: PathBuf,
    pub meta: SessionMeta,
}

pub fn ensure_vault_layout(vault_dir: &Path) -> Result<()> {
    fs::create_dir_all(vault_dir.join(QUEUE_DIR_NAME))
        .with_context(|| format!("failed to create queue dir in {}", vault_dir.display()))?;
    ensure_gitignore_entries(vault_dir)?;
    Ok(())
}

pub fn ensure_gitignore_entries(vault_dir: &Path) -> Result<()> {
    let gitignore_path = vault_dir.join(".gitignore");
    let existing = if gitignore_path.exists() {
        fs::read_to_string(&gitignore_path)?
    } else {
        String::new()
    };

    let required = [".audio/", ".queue/", ".thoth-index.toml", "*.wav", "*.ogg"];

    let mut lines: Vec<String> = existing.lines().map(ToString::to_string).collect();
    let mut changed = !gitignore_path.exists();

    for entry in required {
        if !lines.iter().any(|l| l.trim() == entry) {
            lines.push(entry.to_string());
            changed = true;
        }
    }

    if changed {
        let mut content = lines.join("\n");
        if !content.ends_with('\n') {
            content.push('\n');
        }
        fs::write(&gitignore_path, content)
            .with_context(|| format!("failed to write {}", gitignore_path.display()))?;
    }

    Ok(())
}

pub fn build_session_id(started_at: DateTime<Local>, name: Option<&str>) -> String {
    let stamp = started_at.format("%Y%m%d_%H%M%S");
    match name.map(slugify).filter(|s| !s.is_empty()) {
        Some(slug) => format!("rec-{stamp}-{slug}"),
        None => format!("rec-{stamp}"),
    }
}

pub fn build_output_dir(vault_dir: &Path, started_at: DateTime<Local>, slug: &str) -> PathBuf {
    let year = started_at.format("%Y").to_string();
    let month = started_at.format("%m").to_string();
    let day = started_at.format("%d").to_string();
    let folder = build_session_id(started_at, Some(slug));
    vault_dir.join(year).join(month).join(day).join(folder)
}

pub fn build_unique_output_dir(
    vault_dir: &Path,
    started_at: DateTime<Local>,
    slug: &str,
) -> PathBuf {
    let base = build_output_dir(vault_dir, started_at, slug);
    if !base.exists() {
        return base;
    }

    let parent = base.parent().unwrap_or(vault_dir);
    let base_name = base
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| build_session_id(started_at, Some(slug)));

    for suffix in 2u32.. {
        let candidate = parent.join(format!("{base_name}-{suffix}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    base
}

pub fn build_audio_archive_dir(
    vault_dir: &Path,
    started_at: DateTime<Local>,
    slug: &str,
) -> PathBuf {
    let year = started_at.format("%Y").to_string();
    let month = started_at.format("%m").to_string();
    let day = started_at.format("%d").to_string();
    let folder = build_session_id(started_at, Some(slug));
    vault_dir
        .join(AUDIO_ARCHIVE_DIR_NAME)
        .join(year)
        .join(month)
        .join(day)
        .join(folder)
}

pub fn build_audio_archive_dir_for_output(vault_dir: &Path, output_dir: &Path) -> PathBuf {
    if let Ok(rel) = output_dir.strip_prefix(vault_dir) {
        return vault_dir.join(AUDIO_ARCHIVE_DIR_NAME).join(rel);
    }
    let fallback = output_dir
        .file_name()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("session"));
    vault_dir.join(AUDIO_ARCHIVE_DIR_NAME).join(fallback)
}

pub fn active_file_path(vault_dir: &Path) -> PathBuf {
    vault_dir.join(QUEUE_DIR_NAME).join(ACTIVE_FILE_NAME)
}

pub fn read_active_recording(vault_dir: &Path) -> Result<Option<ActiveRecording>> {
    let path = active_file_path(vault_dir);
    if !path.exists() {
        return Ok(None);
    }
    let content = fs::read_to_string(&path)?;
    let active: ActiveRecording =
        toml::from_str(&content).with_context(|| format!("failed to parse {}", path.display()))?;
    Ok(Some(active))
}

pub fn write_active_recording(vault_dir: &Path, active: &ActiveRecording) -> Result<()> {
    let path = active_file_path(vault_dir);
    let content = toml::to_string_pretty(active)?;
    fs::write(&path, content)?;
    Ok(())
}

pub fn clear_active_recording(vault_dir: &Path) -> Result<()> {
    let path = active_file_path(vault_dir);
    if path.exists() {
        fs::remove_file(path)?;
    }
    Ok(())
}

pub fn write_session_meta(session_dir: &Path, meta: &SessionMeta) -> Result<()> {
    let path = session_dir.join(META_FILE_NAME);
    let content = toml::to_string_pretty(meta)?;
    fs::write(path, content)?;
    Ok(())
}

pub fn read_session_meta(session_dir: &Path) -> Result<SessionMeta> {
    let path = session_dir.join(META_FILE_NAME);
    let content =
        fs::read_to_string(&path).with_context(|| format!("failed to read {}", path.display()))?;
    let meta: SessionMeta =
        toml::from_str(&content).with_context(|| format!("failed to parse {}", path.display()))?;
    Ok(meta)
}

pub fn list_pending_sessions(vault_dir: &Path) -> Result<Vec<QueuedSession>> {
    let queue_dir = vault_dir.join(QUEUE_DIR_NAME);
    if !queue_dir.exists() {
        return Ok(Vec::new());
    }

    let mut sessions = Vec::new();
    for entry in fs::read_dir(&queue_dir)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let meta_path = path.join(META_FILE_NAME);
        if !meta_path.exists() {
            continue;
        }
        let meta = read_session_meta(&path)?;
        if meta.status == SessionStatus::Pending {
            sessions.push(QueuedSession { dir: path, meta });
        }
    }

    sessions.sort_by_key(|s| s.meta.started_at);
    Ok(sessions)
}

pub fn select_sessions(sessions: Vec<QueuedSession>, last: Option<usize>) -> Vec<QueuedSession> {
    match last {
        None => sessions,
        Some(0) => Vec::new(),
        Some(n) => {
            let skip = sessions.len().saturating_sub(n);
            sessions.into_iter().skip(skip).collect()
        }
    }
}

pub fn count_markdown_notes(dir: &Path) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut count = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        if entry
            .file_name()
            .to_str()
            .is_some_and(|s| s.starts_with('.'))
        {
            continue;
        }
        if path.is_dir() {
            count += count_markdown_notes(&path);
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("md"))
        {
            count += 1;
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use tempfile::tempdir;

    #[test]
    fn builds_session_id_without_and_with_name() {
        let dt = Local.with_ymd_and_hms(2026, 12, 18, 21, 5, 9).unwrap();

        let unnamed = build_session_id(dt, None);
        let named = build_session_id(dt, Some("Alinhamento API v2!"));

        assert_eq!(unnamed, "rec-20261218_210509");
        assert_eq!(named, "rec-20261218_210509-alinhamento-api-v2");
    }

    #[test]
    fn builds_nested_date_output_path() {
        let root = Path::new("vault");
        let dt = Local.with_ymd_and_hms(2026, 12, 18, 9, 30, 0).unwrap();

        let output = build_output_dir(root, dt, "daily-sync");

        assert_eq!(
            output,
            PathBuf::from("vault")
                .join("2026")
                .join("12")
                .join("18")
                .join("rec-20261218_093000-daily-sync")
        );
    }

    #[test]
    fn selects_last_n_pending_sessions_in_chronological_order() {
        let make = |hour: u32, id: &str| QueuedSession {
            dir: PathBuf::from(id),
            meta: SessionMeta {
                id: id.to_string(),
                started_at: Local.with_ymd_and_hms(2026, 12, 18, hour, 0, 0).unwrap(),
                ended_at: None,
                name: None,
                status: SessionStatus::Pending,
            },
        };
        let all = vec![make(9, "a"), make(14, "b"), make(18, "c")];

        let selected = select_sessions(all, Some(2));
        let ids: Vec<&str> = selected.iter().map(|s| s.meta.id.as_str()).collect();

        assert_eq!(ids, vec!["b", "c"]);
    }

    #[test]
    fn ensures_gitignore_includes_thoth_ignored_paths_without_duplicates() {
        let dir = tempdir().expect("tempdir");
        fs::write(dir.path().join(".gitignore"), ".audio/\ncustom.tmp\n").expect("write");

        ensure_gitignore_entries(dir.path()).expect("ensure gitignore");
        let content = fs::read_to_string(dir.path().join(".gitignore")).expect("read");

        assert_eq!(content.matches(".audio/").count(), 1);
        assert!(content.contains(".queue/"));
        assert!(content.contains(".thoth-index.toml"));
        assert!(content.contains("custom.tmp"));
    }

    #[test]
    fn builds_unique_output_dir_with_numeric_suffix_on_collision() {
        let dir = tempdir().expect("tempdir");
        let dt = Local.with_ymd_and_hms(2026, 12, 20, 14, 0, 0).unwrap();
        let first = build_unique_output_dir(dir.path(), dt, "voice-note");
        fs::create_dir_all(&first).expect("mkdir first");
        let second = build_unique_output_dir(dir.path(), dt, "voice-note");
        fs::create_dir_all(&second).expect("mkdir second");

        let third = build_unique_output_dir(dir.path(), dt, "voice-note");

        assert!(first.ends_with("rec-20261220_140000-voice-note"));
        assert!(second.ends_with("rec-20261220_140000-voice-note-2"));
        assert!(third.ends_with("rec-20261220_140000-voice-note-3"));
    }

    #[test]
    fn maps_output_dir_to_matching_audio_archive_dir() {
        let vault = Path::new("vault");
        let output = vault
            .join("2026")
            .join("12")
            .join("20")
            .join("rec-20261220_140000-voice-note-2");

        let archive = build_audio_archive_dir_for_output(vault, &output);

        assert_eq!(
            archive,
            vault
                .join(AUDIO_ARCHIVE_DIR_NAME)
                .join("2026")
                .join("12")
                .join("20")
                .join("rec-20261220_140000-voice-note-2")
        );
    }

    #[test]
    fn counts_markdown_notes_recursively_skipping_hidden_directories() {
        let dir = tempdir().expect("tempdir");
        let note_dir = dir.path().join("2026").join("12");
        let hidden_dir = dir.path().join(".queue").join("rec-1");
        fs::create_dir_all(&note_dir).expect("mkdir note_dir");
        fs::create_dir_all(&hidden_dir).expect("mkdir hidden_dir");
        fs::write(note_dir.join("summary.md"), "# Summary").expect("write summary");
        fs::write(note_dir.join("raw.md"), "# Raw").expect("write raw");
        fs::write(note_dir.join("audio.ogg"), b"ogg").expect("write ogg");
        fs::write(hidden_dir.join("ignored.md"), "# Ignored").expect("write hidden");

        let count = count_markdown_notes(dir.path());

        assert_eq!(count, 2);
    }
}
