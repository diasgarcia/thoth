pub mod ollama;
pub mod openai_compat;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Deserializer, Serialize};

use crate::vault::index::{NoteEntry, TagEntry};

#[derive(Debug, Clone)]
pub struct SummaryRequest<'a> {
    pub transcript: &'a str,
    pub user_title_hint: Option<&'a str>,
    pub summary_language: &'a str,
    pub existing_tags: &'a [TagEntry],
    pub recent_notes: &'a [&'a NoteEntry],
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SummaryOutput {
    #[serde(default, deserialize_with = "deserialize_null_or_string")]
    pub title: String,
    #[serde(default, deserialize_with = "deserialize_null_or_string")]
    pub overview: String,
    #[serde(default, deserialize_with = "deserialize_string_or_vec")]
    pub key_points: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_string_or_vec")]
    pub decisions: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_string_or_vec")]
    pub action_items: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_string_or_vec")]
    pub tags: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_new_tags")]
    pub new_tags: Vec<TagEntry>,
    #[serde(default, deserialize_with = "deserialize_string_or_vec")]
    pub related: Vec<String>,
}

fn deserialize_null_or_string<'de, D>(deserializer: D) -> std::result::Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(match value {
        Some(serde_json::Value::String(s)) => s.trim().to_string(),
        _ => String::new(),
    })
}

// Small local LLMs occasionally emit a single string or null where an array was requested.
fn deserialize_string_or_vec<'de, D>(deserializer: D) -> std::result::Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    let raw = match value {
        Some(serde_json::Value::String(s)) => vec![s],
        Some(serde_json::Value::Array(arr)) => arr
            .into_iter()
            .filter_map(|v| match v {
                serde_json::Value::String(s) => Some(s),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    };
    Ok(raw
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect())
}

fn deserialize_new_tags<'de, D>(deserializer: D) -> std::result::Result<Vec<TagEntry>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    let items = match value {
        Some(serde_json::Value::Array(arr)) => arr,
        Some(obj @ serde_json::Value::Object(_)) => vec![obj],
        _ => Vec::new(),
    };

    let mut out = Vec::new();
    for item in items {
        match item {
            serde_json::Value::String(name) => {
                let clean = name.trim().to_string();
                if !clean.is_empty() {
                    out.push(TagEntry {
                        name: clean,
                        description: String::new(),
                    });
                }
            }
            serde_json::Value::Object(map) => {
                let name = map
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let description = map
                    .get("description")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if !name.is_empty() {
                    out.push(TagEntry { name, description });
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

pub trait Summarizer {
    fn summarize(&self, req: &SummaryRequest<'_>) -> Result<SummaryOutput>;
}

pub fn build_prompt(req: &SummaryRequest<'_>) -> String {
    let mut prompt = String::new();
    prompt.push_str(
        "You are an expert technical note-taker producing Obsidian Markdown summaries from call transcripts.\n",
    );
    prompt.push_str(
        "Preserve speaker attribution in key_points, decisions, and action_items. If remote participants appear as generic labels (Speaker 1, Speaker 2, ...), replace a label with a participant's real name ONLY when they are clearly introduced or addressed in the transcript; otherwise keep the Speaker N label.\n",
    );
    prompt.push_str(&format!(
        "Write all prose fields (title, overview, key_points, decisions, action_items, new_tags descriptions) in {}.\n",
        req.summary_language
    ));
    let related_schema = if req.recent_notes.is_empty() {
        "[]"
    } else {
        "[\"exact file name from Existing Notes below, or empty array\"]"
    };
    prompt.push_str(&format!(
        "Respond ONLY with a single valid JSON object matching this exact schema (no markdown fences, no commentary). Every list field MUST be a JSON array (use [] when empty, never a string or null). Pick 1-4 concise, reusable topic/domain tags (never generic labels like 'reuniao-importante') and include every brand-new tag in `new_tags` with a brief description:\n\
{{\n\
  \"title\": \"Short descriptive title (3-7 words, no date prefix)\",\n\
  \"overview\": \"1-2 sentence executive summary\",\n\
  \"key_points\": [\"concise bullet point\"],\n\
  \"decisions\": [\"explicit decision made (empty array if none)\"],\n\
  \"action_items\": [\"Owner: concrete next step (empty array if none)\"],\n\
  \"tags\": [\"lowercase-kebab-tag\"],\n\
  \"new_tags\": [{{\"name\": \"lowercase-kebab-tag\", \"description\": \"Brief 1-sentence meaning of this new tag\"}}],\n\
  \"related\": {related_schema}\n\
}}\n\n"
    ));

    if let Some(hint) = req.user_title_hint {
        prompt.push_str(&format!(
            "User-provided topic hint (keep the title aligned with this): {hint}\n\n"
        ));
    }

    if !req.existing_tags.is_empty() {
        prompt.push_str("Existing Vault Tags (reuse these whenever applicable; only add to `new_tags` if no existing tag fits):\n");
        for tag in req.existing_tags {
            if tag.description.trim().is_empty() {
                prompt.push_str(&format!("- {}\n", tag.name));
            } else {
                prompt.push_str(&format!("- {}: {}\n", tag.name, tag.description));
            }
        }
        prompt.push('\n');
    }

    if req.recent_notes.is_empty() {
        prompt.push_str("There are no existing notes in the vault yet; set \"related\" to [].\n\n");
    } else {
        prompt.push_str("Existing Notes (ONLY reference exact `file` values in `related` if directly referenced or continued; never invent note names):\n");
        for note in req.recent_notes {
            prompt.push_str(&format!(
                "- file=\"{}\" | date={} | title=\"{}\" | tags=[{}]\n",
                note.file,
                note.date,
                note.title,
                note.tags.join(", ")
            ));
        }
        prompt.push('\n');
    }

    prompt.push_str("Transcript:\n");
    prompt.push_str(req.transcript);
    prompt
}

pub fn parse_summary_json(raw: &str) -> Result<SummaryOutput> {
    let cleaned =
        extract_json_object(raw).context("LLM response did not contain a valid JSON object")?;
    let mut parsed: SummaryOutput =
        serde_json::from_str(cleaned).context("failed to deserialize LLM summary JSON")?;

    if parsed.title.trim().is_empty() {
        bail!("LLM returned an empty title");
    }
    parsed.title = parsed.title.trim().to_string();
    Ok(parsed)
}

fn extract_json_object(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    let start = trimmed.find('{')?;
    let end = trimmed.rfind('}')?;
    if end < start {
        return None;
    }
    Some(&trimmed[start..=end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_prompt_with_existing_tag_descriptions_and_notes() {
        let tags = vec![TagEntry {
            name: "architecture".to_string(),
            description: "System design and database choices".to_string(),
        }];
        let note = NoteEntry {
            title: "API v1 Kickoff".to_string(),
            file: "2026-12-10 - API v1 Kickoff".to_string(),
            date: "2026-12-10".to_string(),
            tags: vec!["architecture".to_string()],
        };
        let notes = vec![&note];
        let req = SummaryRequest {
            transcript: "[00:01] Rafael: Let's review API v1.",
            user_title_hint: Some("api-v2"),
            summary_language: "pt-BR",
            existing_tags: &tags,
            recent_notes: &notes,
        };

        let prompt = build_prompt(&req);

        assert!(prompt.contains("architecture: System design and database choices"));
        assert!(prompt.contains("file=\"2026-12-10 - API v1 Kickoff\""));
        assert!(prompt.contains("api-v2"));
    }

    #[test]
    fn parses_summary_json_even_when_wrapped_in_markdown_fences() {
        let raw = "```json\n{\n  \"title\": \"Sprint Planning\",\n  \"overview\": \"Defined sprint goals.\",\n  \"key_points\": [\"Finish auth module\"],\n  \"decisions\": [],\n  \"action_items\": [\"Rafael: open PR\"],\n  \"tags\": [\"sprint\"],\n  \"new_tags\": [{\"name\": \"sprint\", \"description\": \"Agile sprint planning and reviews\"}],\n  \"related\": []\n}\n```";

        let parsed = parse_summary_json(raw).expect("parse summary");

        assert_eq!(parsed.title, "Sprint Planning");
        assert_eq!(parsed.key_points, vec!["Finish auth module"]);
        assert_eq!(parsed.new_tags.len(), 1);
        assert_eq!(parsed.new_tags[0].name, "sprint");
    }

    #[test]
    fn parses_summary_json_tolerating_string_and_null_for_list_fields() {
        let raw = r#"{
            "title": "Quick Sync",
            "overview": null,
            "key_points": "Single bullet point",
            "decisions": null,
            "action_items": ["Follow up tomorrow"],
            "tags": "backend",
            "new_tags": {"name": "backend", "description": "Server-side services"},
            "related": "Existing_Notes.md"
        }"#;

        let parsed = parse_summary_json(raw).expect("parse tolerant summary");

        assert_eq!(parsed.title, "Quick Sync");
        assert_eq!(parsed.overview, "");
        assert_eq!(parsed.key_points, vec!["Single bullet point"]);
        assert!(parsed.decisions.is_empty());
        assert_eq!(parsed.tags, vec!["backend"]);
        assert_eq!(parsed.new_tags.len(), 1);
        assert_eq!(parsed.new_tags[0].name, "backend");
        assert_eq!(parsed.related, vec!["Existing_Notes.md"]);
    }

    #[test]
    fn prompts_empty_related_array_when_vault_has_no_notes() {
        let req = SummaryRequest {
            transcript: "[00:01] Alice: Hello.",
            user_title_hint: None,
            summary_language: "pt-BR",
            existing_tags: &[],
            recent_notes: &[],
        };

        let prompt = build_prompt(&req);

        assert!(prompt.contains("\"related\": []"));
        assert!(prompt.contains("no existing notes in the vault yet"));
    }
}
