use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::vault::INDEX_FILE_NAME;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TagEntry {
    pub name: String,
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NoteEntry {
    pub title: String,
    pub file: String,
    pub date: String,
    pub tags: Vec<String>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VaultIndex {
    #[serde(default)]
    pub tags: Vec<TagEntry>,
    #[serde(default)]
    pub notes: Vec<NoteEntry>,
}

impl VaultIndex {
    pub fn load_or_rebuild(vault_dir: &Path) -> Result<Self> {
        let path = vault_dir.join(INDEX_FILE_NAME);
        if path.exists() {
            let content = fs::read_to_string(&path)
                .with_context(|| format!("failed to read {}", path.display()))?;
            let index: Self = toml::from_str(&content)
                .with_context(|| format!("failed to parse {}", path.display()))?;
            return Ok(index);
        }
        let rebuilt = Self::rebuild_from_vault(vault_dir)?;
        if !rebuilt.notes.is_empty() || !rebuilt.tags.is_empty() {
            rebuilt.save(vault_dir)?;
        }
        Ok(rebuilt)
    }

    pub fn save(&self, vault_dir: &Path) -> Result<()> {
        let path = vault_dir.join(INDEX_FILE_NAME);
        let content = toml::to_string_pretty(self).context("failed to serialize vault index")?;
        fs::write(&path, content).with_context(|| format!("failed to write {}", path.display()))?;
        Ok(())
    }

    pub fn upsert_note(&mut self, note: NoteEntry, new_tags: &[TagEntry]) {
        let mut tag_map: BTreeMap<String, String> = self
            .tags
            .drain(..)
            .map(|t| (t.name.to_lowercase(), t.description))
            .collect();

        for tag in new_tags {
            let key = normalize_tag(&tag.name);
            if key.is_empty() {
                continue;
            }
            tag_map
                .entry(key)
                .and_modify(|desc| {
                    if desc.is_empty() && !tag.description.is_empty() {
                        *desc = tag.description.clone();
                    }
                })
                .or_insert_with(|| tag.description.clone());
        }

        for tag_name in &note.tags {
            let key = normalize_tag(tag_name);
            if !key.is_empty() {
                tag_map.entry(key).or_default();
            }
        }

        self.tags = tag_map
            .into_iter()
            .map(|(name, description)| TagEntry { name, description })
            .collect();

        if let Some(existing) = self.notes.iter_mut().find(|n| n.file == note.file) {
            *existing = note;
        } else {
            self.notes.push(note);
        }
        self.notes
            .sort_by(|a, b| a.date.cmp(&b.date).then(a.file.cmp(&b.file)));
    }

    pub fn remove_note_by_file(&mut self, file: &str) {
        self.notes.retain(|n| n.file != file);
    }

    pub fn recent_notes(&self, limit: usize) -> Vec<&NoteEntry> {
        let skip = self.notes.len().saturating_sub(limit);
        self.notes.iter().skip(skip).collect()
    }

    pub fn known_note_files(&self) -> Vec<&str> {
        self.notes.iter().map(|n| n.file.as_str()).collect()
    }

    pub fn rebuild_from_vault(vault_dir: &Path) -> Result<Self> {
        let mut index = Self::default();
        if !vault_dir.exists() {
            return Ok(index);
        }
        scan_dir(vault_dir, &mut index)?;
        Ok(index)
    }
}

pub fn normalize_tag(raw: &str) -> String {
    raw.trim()
        .trim_start_matches('#')
        .to_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else if c.is_whitespace() {
                '-'
            } else {
                '\0'
            }
        })
        .filter(|&c| c != '\0')
        .collect::<String>()
        .trim_matches('-')
        .to_string()
}

fn scan_dir(dir: &Path, index: &mut VaultIndex) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.starts_with('.') {
            continue;
        }
        if path.is_dir() {
            scan_dir(&path, index)?;
            continue;
        }
        if path.extension().and_then(|e| e.to_str()) != Some("md") || name_str == "raw.md" {
            continue;
        }
        if let Some(note) = parse_note_frontmatter(&path) {
            index.upsert_note(note, &[]);
        }
    }
    Ok(())
}

fn parse_note_frontmatter(path: &Path) -> Option<NoteEntry> {
    let content = fs::read_to_string(path).ok()?;
    let rest = content
        .strip_prefix("---\n")
        .or_else(|| content.strip_prefix("---\r\n"))?;
    let end = rest.find("\n---").or_else(|| rest.find("\r\n---"))?;
    let fm = &rest[..end];
    let body = &rest[end..];

    let mut date = String::new();
    let mut tags = Vec::new();
    for line in fm.lines() {
        let trimmed = line.trim();
        if let Some(val) = trimmed.strip_prefix("date:") {
            date = val.trim().trim_matches('"').to_string();
        } else if let Some(val) = trimmed.strip_prefix("tags:") {
            let inner = val.trim().trim_start_matches('[').trim_end_matches(']');
            for part in inner.split(',') {
                let tag = normalize_tag(part.trim().trim_matches('"'));
                if !tag.is_empty() {
                    tags.push(tag);
                }
            }
        }
    }

    let file = path.file_stem()?.to_string_lossy().to_string();
    let title = body
        .lines()
        .find_map(|l| l.trim().strip_prefix("# ").map(ToString::to_string))
        .unwrap_or_else(|| file.clone());

    Some(NoteEntry {
        title,
        file,
        date,
        tags,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn normalizes_tags_consistently() {
        let raw_hash = "#Backend API";
        let raw_upper = "  Architecture  ";

        let first = normalize_tag(raw_hash);
        let second = normalize_tag(raw_upper);

        assert_eq!(first, "backend-api");
        assert_eq!(second, "architecture");
    }

    #[test]
    fn upserts_tags_with_descriptions_and_persists_index() {
        let dir = tempdir().expect("tempdir");
        let mut index = VaultIndex::default();
        let note = NoteEntry {
            title: "API Alignment".to_string(),
            file: "2026-12-18 - API Alignment".to_string(),
            date: "2026-12-18".to_string(),
            tags: vec!["architecture".to_string(), "api".to_string()],
        };
        let tag_defs = vec![TagEntry {
            name: "architecture".to_string(),
            description: "System design and structural decisions".to_string(),
        }];

        index.upsert_note(note.clone(), &tag_defs);
        index.save(dir.path()).expect("save index");
        let loaded = VaultIndex::load_or_rebuild(dir.path()).expect("load index");

        assert_eq!(loaded.notes, vec![note]);
        assert_eq!(loaded.tags.len(), 2);
        assert_eq!(loaded.tags[1].name, "architecture");
        assert_eq!(
            loaded.tags[1].description,
            "System design and structural decisions"
        );
    }

    #[test]
    fn rebuilds_index_from_existing_markdown_notes_ignoring_raw() {
        let dir = tempdir().expect("tempdir");
        let session = dir
            .path()
            .join("2026")
            .join("12")
            .join("18")
            .join("rec-20261218_100000-sync");
        fs::create_dir_all(&session).expect("mkdir");
        fs::write(session.join("raw.md"), "# Raw transcript\nhello").expect("write raw");
        fs::write(
            session.join("2026-12-18 - Team Sync.md"),
            "---\ndate: 2026-12-18\ntags: [daily, backend]\n---\n\n# Team Sync\n",
        )
        .expect("write summary");

        let index = VaultIndex::load_or_rebuild(dir.path()).expect("rebuild");

        assert_eq!(index.notes.len(), 1);
        assert_eq!(index.notes[0].file, "2026-12-18 - Team Sync");
        assert_eq!(index.notes[0].title, "Team Sync");
        assert_eq!(index.notes[0].tags, vec!["daily", "backend"]);
    }
}
