pub mod ollama;
pub mod openai_compat;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Deserializer, Serialize};

use crate::vault::index::{NoteEntry, TagEntry};

pub const OLLAMA_MAX_SINGLE_PASS_CHARS: usize = 12_000;
pub const OLLAMA_CHUNK_CHARS: usize = 10_000;
pub const OPENAI_MAX_SINGLE_PASS_CHARS: usize = 80_000;
pub const OPENAI_CHUNK_CHARS: usize = 60_000;
pub const FINAL_JSON_MAX_ATTEMPTS: usize = 2;

const JSON_RETRY_COMPACT_HINT: &str = "\n\nIMPORTANT: Your previous response was truncated or invalid JSON. Respond with a single, concise, complete JSON object only. Keep every bullet point brief and limit topics/points so the entire JSON object closes cleanly.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonCompletion {
    pub content: String,
    pub truncated: bool,
}

#[derive(Debug, Clone)]
pub struct SummaryRequest<'a> {
    pub transcript: &'a str,
    pub owner_name: &'a str,
    pub user_title_hint: Option<&'a str>,
    pub summary_language: &'a str,
    pub existing_tags: &'a [TagEntry],
    pub recent_notes: &'a [&'a NoteEntry],
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TopicSection {
    #[serde(default, deserialize_with = "deserialize_null_or_string")]
    pub heading: String,
    #[serde(default, deserialize_with = "deserialize_string_or_vec")]
    pub points: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SummaryOutput {
    #[serde(default, deserialize_with = "deserialize_null_or_string")]
    pub title: String,
    #[serde(default, deserialize_with = "deserialize_null_or_string")]
    pub overview: String,
    #[serde(default, deserialize_with = "deserialize_topics")]
    pub topics: Vec<TopicSection>,
    #[serde(default, deserialize_with = "deserialize_string_or_vec")]
    pub key_points: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_string_or_vec")]
    pub decisions: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_string_or_vec")]
    pub action_items: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_string_or_vec")]
    pub waiting_on: Vec<String>,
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

fn deserialize_topics<'de, D>(deserializer: D) -> std::result::Result<Vec<TopicSection>, D::Error>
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
        let serde_json::Value::Object(map) = item else {
            continue;
        };
        let heading = map
            .get("heading")
            .or_else(|| map.get("title"))
            .or_else(|| map.get("topic"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let points_val = map.get("points").or_else(|| map.get("items"));
        let points: Vec<String> = match points_val {
            Some(serde_json::Value::Array(arr)) => arr
                .iter()
                .filter_map(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect(),
            Some(serde_json::Value::String(s)) => {
                let t = s.trim().to_string();
                if t.is_empty() { Vec::new() } else { vec![t] }
            }
            _ => Vec::new(),
        };
        if !points.is_empty() {
            out.push(TopicSection { heading, points });
        }
    }
    Ok(out)
}

pub trait Summarizer {
    fn summarize(&self, req: &SummaryRequest<'_>) -> Result<SummaryOutput>;
}

pub fn split_transcript_into_chunks(transcript: &str, max_chunk_chars: usize) -> Vec<String> {
    if max_chunk_chars == 0 || transcript.chars().count() <= max_chunk_chars {
        return vec![transcript.to_string()];
    }

    let mut chunks = Vec::new();
    let mut current = String::new();
    let mut current_chars = 0usize;

    for line in transcript.lines() {
        let line_chars = line.chars().count();
        if line_chars > max_chunk_chars {
            if !current.is_empty() {
                chunks.push(std::mem::take(&mut current));
                current_chars = 0;
            }
            let mut piece = String::new();
            let mut piece_chars = 0usize;
            for ch in line.chars() {
                piece.push(ch);
                piece_chars += 1;
                if piece_chars >= max_chunk_chars {
                    chunks.push(std::mem::take(&mut piece));
                    piece_chars = 0;
                }
            }
            if !piece.is_empty() {
                current = piece;
                current_chars = piece_chars;
            }
            continue;
        }

        let added_chars = if current.is_empty() {
            line_chars
        } else {
            line_chars + 1
        };

        if !current.is_empty() && current_chars + added_chars > max_chunk_chars {
            chunks.push(std::mem::take(&mut current));
            current_chars = 0;
        }

        if !current.is_empty() {
            current.push('\n');
            current_chars += 1;
        }
        current.push_str(line);
        current_chars += line_chars;
    }

    if !current.is_empty() {
        chunks.push(current);
    }
    if chunks.is_empty() {
        chunks.push(String::new());
    }
    chunks
}

pub fn build_chunk_summary_prompt(
    chunk: &str,
    chunk_idx: usize,
    total_chunks: usize,
    owner_name: &str,
    summary_language: &str,
) -> String {
    let owner = if owner_name.trim().is_empty() {
        "the note owner"
    } else {
        owner_name.trim()
    };
    format!(
        "You are summarizing part {chunk_idx} of {total_chunks} from a longer call transcript for {owner}'s personal Obsidian notes.\n\
Important track meaning:\n\
- `{owner}` is the note owner (local microphone).\n\
- `Call` is NOT a person's name — it is the remote call audio track (one or more remote participants). Never refer to `Call` as a person.\n\
Write concise, factual bullet notes in {summary_language}, ignoring background/domestic interruptions.\n\
Capture:\n\
- Main topics and key technical/business points\n\
- Explicit decisions made\n\
- Action items specifically for {owner}\n\
- Follow-ups / commitments promised by remote participants (waiting on)\n\
Keep it compact (at most ~15-20 concise bullets) and do not repeat yourself.\n\n\
Transcript part {chunk_idx}/{total_chunks}:\n\
{chunk}"
    )
}

pub fn build_reduce_transcript(chunk_notes: &[String]) -> String {
    let total = chunk_notes.len();
    chunk_notes
        .iter()
        .enumerate()
        .map(|(i, note)| format!("=== Part {}/{total} ===\n{}", i + 1, note.trim()))
        .collect::<Vec<_>>()
        .join("\n\n")
}

pub fn summarize_with_chunking<FText, FJson>(
    req: &SummaryRequest<'_>,
    max_single_pass_chars: usize,
    chunk_chars: usize,
    mut summarize_chunk: FText,
    mut summarize_final: FJson,
) -> Result<SummaryOutput>
where
    FText: FnMut(usize, usize, &str) -> Result<String>,
    FJson: FnMut(&str) -> Result<SummaryOutput>,
{
    if req.transcript.chars().count() <= max_single_pass_chars {
        let prompt = build_prompt(req);
        return summarize_final(&prompt);
    }

    let mut working = req.transcript.to_string();
    for _round in 0..2 {
        let chunks = split_transcript_into_chunks(&working, chunk_chars);
        let total = chunks.len();
        let mut partial_notes = Vec::with_capacity(total);
        for (idx, chunk) in chunks.iter().enumerate() {
            let prompt = build_chunk_summary_prompt(
                chunk,
                idx + 1,
                total,
                req.owner_name,
                req.summary_language,
            );
            let note = summarize_chunk(idx + 1, total, &prompt)?;
            partial_notes.push(note);
        }
        working = build_reduce_transcript(&partial_notes);
        if working.chars().count() <= max_single_pass_chars {
            break;
        }
    }

    if working.chars().count() > max_single_pass_chars {
        working = working.chars().take(max_single_pass_chars).collect();
    }

    let reduced_req = SummaryRequest {
        transcript: &working,
        owner_name: req.owner_name,
        user_title_hint: req.user_title_hint,
        summary_language: req.summary_language,
        existing_tags: req.existing_tags,
        recent_notes: req.recent_notes,
    };
    let final_prompt = build_prompt(&reduced_req);
    summarize_final(&final_prompt)
}

pub fn build_prompt(req: &SummaryRequest<'_>) -> String {
    let owner = if req.owner_name.trim().is_empty() {
        "the note owner"
    } else {
        req.owner_name.trim()
    };
    let mut prompt = String::new();
    prompt.push_str(&format!(
        "You are an expert technical note-taker producing personal Obsidian Markdown notes for {owner} from a call transcript.\n"
    ));
    prompt.push_str(&format!(
        "Audio track rules:\n\
- `{owner}` is the note owner (local microphone).\n\
- `Call` is NOT a person's name — it is simply the remote call audio track (one or more people on the other end). NEVER write \"Call said\", \"Call will\", or treat \"Call\" as a human name. Phrase naturally (e.g. \"the colleague\", \"during the call\", \"it was presented\", or passive voice). Never invent participant names that are not clearly spoken in the transcript.\n\
- Focus on substantive technical, business, and career points; ignore background noise, domestic interruptions, and small talk.\n\
- Group discussion cleanly into thematic `topics` (each with a short `heading` and concise bullet `points`; 1 topic is fine for short calls).\n\
- `action_items` MUST contain ONLY concrete tasks that belong to {owner} (omit `{owner}:` prefix since all checkboxes are for {owner}).\n\
- `waiting_on` contains commitments or follow-ups promised by other people (not {owner}); use [] if none.\n"
    ));
    prompt.push_str(&format!(
        "Write all prose fields (title, overview, topics, decisions, action_items, waiting_on, new_tags descriptions) in {}.\n",
        req.summary_language
    ));
    let related_schema = if req.recent_notes.is_empty() {
        "[]"
    } else {
        "[\"exact file name from Existing Notes below, or empty array\"]"
    };
    prompt.push_str(&format!(
        "Respond ONLY with a single valid JSON object matching this exact schema (no markdown fences, no commentary). Keep lists concise and never repeat items. Every list field MUST be a JSON array (use [] when empty, never a string or null). Pick 1-4 concise, reusable topic/domain tags (never generic labels like 'reuniao-importante' or 'conversa-informal') and include every brand-new tag in `new_tags` with a brief description:\n\
{{\n\
  \"title\": \"Short descriptive title (3-7 words, no date prefix)\",\n\
  \"overview\": \"1-2 sentence executive summary focused on key takeaways\",\n\
  \"topics\": [{{\"heading\": \"Short theme title\", \"points\": [\"concise bullet point\"]}}],\n\
  \"decisions\": [\"explicit decision made (empty array if none)\"],\n\
  \"action_items\": [\"Concrete next step for {owner} ONLY (empty array if none)\"],\n\
  \"waiting_on\": [\"Commitment or follow-up expected from someone else (empty array if none)\"],\n\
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

pub fn summarize_json_with_retry<F>(
    base_prompt: &str,
    max_attempts: usize,
    mut fetch: F,
) -> Result<SummaryOutput>
where
    F: FnMut(usize, &str) -> Result<JsonCompletion>,
{
    let attempts = max_attempts.max(1);
    let mut last_err = None;

    for attempt in 1..=attempts {
        let prompt = if attempt == 1 {
            base_prompt.to_string()
        } else {
            format!("{base_prompt}{JSON_RETRY_COMPACT_HINT}")
        };
        let completion = fetch(attempt, &prompt)?;

        if completion.truncated {
            let received_chars = completion.content.trim().chars().count();
            last_err = Some(anyhow::anyhow!(
                "LLM truncated its JSON output at the token limit (received {received_chars} chars)"
            ));
            continue;
        }

        match parse_summary_json(&completion.content) {
            Ok(summary) => return Ok(summary),
            Err(err) => {
                last_err = Some(err);
            }
        }
    }

    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("LLM failed to produce a valid JSON summary")))
}

pub fn parse_summary_json(raw: &str) -> Result<SummaryOutput> {
    let cleaned = extract_json_object(raw).with_context(|| {
        let preview: String = raw.trim().chars().take(160).collect();
        if preview.is_empty() {
            "LLM returned an empty response (no JSON object)".to_string()
        } else {
            format!("LLM response did not contain a valid JSON object (got: {preview:?})")
        }
    })?;
    let mut parsed: SummaryOutput = serde_json::from_str(cleaned).with_context(|| {
        let tail = tail_preview(cleaned, 120);
        format!("failed to deserialize LLM summary JSON (tail: {tail:?})")
    })?;

    if parsed.title.trim().is_empty() {
        bail!("LLM returned an empty title");
    }
    parsed.title = parsed.title.trim().to_string();
    Ok(parsed)
}

fn tail_preview(text: &str, max_chars: usize) -> String {
    let total = text.chars().count();
    if total <= max_chars {
        return text.to_string();
    }
    let tail: String = text.chars().skip(total - max_chars).collect();
    format!("...{tail}")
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
            transcript: "[00:01] Alice: Let's review API v1.",
            owner_name: "Alice",
            user_title_hint: Some("api-v2"),
            summary_language: "pt-BR",
            existing_tags: &tags,
            recent_notes: &notes,
        };

        let prompt = build_prompt(&req);

        assert!(prompt.contains("architecture: System design and database choices"));
        assert!(prompt.contains("file=\"2026-12-10 - API v1 Kickoff\""));
        assert!(prompt.contains("api-v2"));
        assert!(prompt.contains("`Call` is NOT a person's name"));
        assert!(prompt.contains("ONLY concrete tasks that belong to Alice"));
    }

    #[test]
    fn parses_summary_json_even_when_wrapped_in_markdown_fences() {
        let raw = "```json\n{\n  \"title\": \"Sprint Planning\",\n  \"overview\": \"Defined sprint goals.\",\n  \"topics\": [{\"heading\": \"Auth\", \"points\": [\"Finish auth module\"]}],\n  \"decisions\": [],\n  \"action_items\": [\"Open PR for auth module\"],\n  \"waiting_on\": [\"Review of API contract from backend team\"],\n  \"tags\": [\"sprint\"],\n  \"new_tags\": [{\"name\": \"sprint\", \"description\": \"Agile sprint planning and reviews\"}],\n  \"related\": []\n}\n```";

        let parsed = parse_summary_json(raw).expect("parse summary");

        assert_eq!(parsed.title, "Sprint Planning");
        assert_eq!(parsed.topics.len(), 1);
        assert_eq!(parsed.topics[0].heading, "Auth");
        assert_eq!(parsed.topics[0].points, vec!["Finish auth module"]);
        assert_eq!(parsed.action_items, vec!["Open PR for auth module"]);
        assert_eq!(
            parsed.waiting_on,
            vec!["Review of API contract from backend team"]
        );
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
            owner_name: "Alice",
            user_title_hint: None,
            summary_language: "pt-BR",
            existing_tags: &[],
            recent_notes: &[],
        };

        let prompt = build_prompt(&req);

        assert!(prompt.contains("\"related\": []"));
        assert!(prompt.contains("no existing notes in the vault yet"));
    }

    #[test]
    fn splits_long_transcript_on_line_boundaries_and_runs_map_reduce_chunking() {
        let transcript = "[00:01] Alice: line one\n[00:05] Call: line two\n[00:10] Alice: line three\n[00:15] Call: line four";
        let req = SummaryRequest {
            transcript,
            owner_name: "Alice",
            user_title_hint: Some("sync"),
            summary_language: "pt-BR",
            existing_tags: &[],
            recent_notes: &[],
        };
        let mut chunk_calls = 0usize;
        let mut captured_final_prompt = String::new();

        let chunks = split_transcript_into_chunks(transcript, 52);
        let summary = summarize_with_chunking(
            &req,
            80,
            52,
            |idx, total, _prompt| {
                chunk_calls += 1;
                Ok(format!("- p{idx}/{total}"))
            },
            |final_prompt| {
                captured_final_prompt = final_prompt.to_string();
                Ok(SummaryOutput {
                    title: "Chunked Sync".to_string(),
                    ..Default::default()
                })
            },
        )
        .expect("chunked summary");

        assert_eq!(chunks.len(), 2);
        assert!(chunks.iter().all(|c| !c.starts_with("line")));
        assert_eq!(chunk_calls, 2);
        assert!(captured_final_prompt.contains("=== Part 1/2 ==="));
        assert_eq!(summary.title, "Chunked Sync");
    }

    #[test]
    fn retries_once_when_first_llm_json_is_truncated_and_succeeds_on_compact_retry() {
        let mut prompts = Vec::new();
        let valid_json = r#"{"title": "Compact Summary", "overview": "Done.", "topics": [], "decisions": [], "action_items": [], "waiting_on": [], "tags": ["sync"], "new_tags": [], "related": []}"#;

        let summary = summarize_json_with_retry("base prompt", 2, |attempt, prompt| {
            prompts.push(prompt.to_string());
            if attempt == 1 {
                Ok(JsonCompletion {
                    content: r#"{"title": "Cut Off", "topics": [{"heading": "A", "points": ["x"]}"#
                        .to_string(),
                    truncated: true,
                })
            } else {
                Ok(JsonCompletion {
                    content: valid_json.to_string(),
                    truncated: false,
                })
            }
        })
        .expect("retry should succeed");

        assert_eq!(summary.title, "Compact Summary");
        assert_eq!(prompts.len(), 2);
        assert_eq!(prompts[0], "base prompt");
        assert!(prompts[1].contains("truncated or invalid JSON"));
    }

    #[test]
    fn fails_immediately_on_transport_error_without_retrying() {
        let mut calls = 0usize;

        let err = summarize_json_with_retry("base prompt", 2, |_attempt, _prompt| {
            calls += 1;
            bail!("HTTP 401 unauthorized")
        })
        .expect_err("transport error must not retry");

        assert_eq!(calls, 1);
        assert!(err.to_string().contains("401"));
    }

    #[test]
    fn includes_tail_preview_when_summary_json_is_truncated() {
        let truncated = r#"{"title": "Sync", "topics": [{"heading": "Infra", "points": ["done"]}], "decisions": ["keep"#;

        let err = parse_summary_json(truncated).expect_err("truncated JSON should fail");
        let full = format!("{err:#}");

        assert!(full.contains("failed to deserialize LLM summary JSON"));
        assert!(full.contains("tail:"));
        assert!(full.contains("Infra"));
    }
}
