use std::collections::HashSet;

use chrono::{DateTime, Local};

use crate::llm::SummaryOutput;
use crate::vault::index::normalize_tag;

pub fn slugify(input: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;

    for ch in input.chars() {
        let mapped = match ch.to_ascii_lowercase() {
            'á' | 'à' | 'â' | 'ã' | 'ä' => Some('a'),
            'é' | 'è' | 'ê' | 'ë' => Some('e'),
            'í' | 'ì' | 'î' | 'ï' => Some('i'),
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => Some('o'),
            'ú' | 'ù' | 'û' | 'ü' => Some('u'),
            'ç' => Some('c'),
            'ñ' => Some('n'),
            c if c.is_ascii_alphanumeric() => Some(c),
            _ => None,
        };

        match mapped {
            Some(c) => {
                out.push(c);
                prev_dash = false;
            }
            None if !prev_dash && !out.is_empty() => {
                out.push('-');
                prev_dash = true;
            }
            None => {}
        }
    }

    let trimmed = out.trim_matches('-');
    trimmed
        .chars()
        .take(48)
        .collect::<String>()
        .trim_end_matches('-')
        .to_string()
}

pub fn sanitize_filename_title(title: &str) -> String {
    let cleaned: String = title
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => ' ',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();

    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let truncated: String = collapsed.chars().take(80).collect();
    let result = truncated.trim().trim_end_matches('.').to_string();
    if result.is_empty() {
        "Untitled Session".to_string()
    } else {
        result
    }
}

pub fn summary_note_stem(started_at: DateTime<Local>, title: &str) -> String {
    let date = started_at.format("%Y-%m-%d");
    let safe_title = sanitize_filename_title(title);
    format!("{date} - {safe_title}")
}

pub fn validate_related_links(proposed: &[String], known_files: &[&str]) -> Vec<String> {
    let known: HashSet<&str> = known_files.iter().copied().collect();
    let mut seen = HashSet::new();
    let mut valid = Vec::new();

    for raw in proposed {
        let stripped = raw
            .trim()
            .trim_start_matches("[[")
            .trim_end_matches("]]")
            .split('|')
            .next()
            .unwrap_or("")
            .trim()
            .trim_end_matches(".md");

        if known.contains(stripped) && seen.insert(stripped.to_string()) {
            valid.push(stripped.to_string());
        }
    }

    valid
}

struct NoteLabels {
    topics: &'static str,
    decisions: &'static str,
    action_items: &'static str,
    waiting_on: &'static str,
    related: &'static str,
    source_prefix: &'static str,
    raw_link_text: &'static str,
}

fn labels_for_language(summary_language: &str) -> NoteLabels {
    let lower = summary_language.trim().to_ascii_lowercase();
    if lower.starts_with("pt") {
        NoteLabels {
            topics: "Tópicos",
            decisions: "Decisões",
            action_items: "Próximos Passos",
            waiting_on: "Aguardando",
            related: "Relacionadas",
            source_prefix: "Fonte",
            raw_link_text: "Transcrição bruta",
        }
    } else if lower.starts_with("es") {
        NoteLabels {
            topics: "Temas",
            decisions: "Decisiones",
            action_items: "Próximos Pasos",
            waiting_on: "Pendiente de Terceros",
            related: "Relacionadas",
            source_prefix: "Fuente",
            raw_link_text: "Transcripción original",
        }
    } else {
        NoteLabels {
            topics: "Topics",
            decisions: "Decisions",
            action_items: "Action Items",
            waiting_on: "Waiting On",
            related: "Related",
            source_prefix: "Source",
            raw_link_text: "Raw transcript",
        }
    }
}

pub fn render_summary_markdown(
    started_at: DateTime<Local>,
    duration_secs: u64,
    summary: &SummaryOutput,
    valid_related: &[String],
    summary_language: &str,
) -> String {
    let labels = labels_for_language(summary_language);
    let date = started_at.format("%Y-%m-%d").to_string();
    let time = started_at.format("%H:%M").to_string();
    let duration = format_duration(duration_secs);

    let mut clean_tags: Vec<String> = Vec::new();
    for tag in &summary.tags {
        let norm = normalize_tag(tag);
        if !norm.is_empty() && !clean_tags.contains(&norm) {
            clean_tags.push(norm);
        }
    }

    let mut out = String::new();
    out.push_str("---\n");
    out.push_str(&format!("date: {date}\n"));
    out.push_str(&format!("time: \"{time}\"\n"));
    out.push_str(&format!("duration: \"{duration}\"\n"));
    out.push_str("type: recording\n");
    out.push_str(&format!("tags: [{}]\n", clean_tags.join(", ")));
    if !valid_related.is_empty() {
        out.push_str("related:\n");
        for link in valid_related {
            out.push_str(&format!("  - \"[[{link}]]\"\n"));
        }
    }
    out.push_str("---\n\n");

    out.push_str(&format!("# {}\n\n", summary.title.trim()));

    let overview = summary.overview.trim();
    if !overview.is_empty() {
        out.push_str("> [!summary]\n");
        for line in overview.lines() {
            out.push_str(&format!("> {}\n", line.trim()));
        }
        out.push('\n');
    }

    if !summary.topics.is_empty() {
        out.push_str(&format!("## {}\n\n", labels.topics));
        let show_subheadings =
            summary.topics.len() > 1 || !summary.topics[0].heading.trim().is_empty();
        for section in &summary.topics {
            let heading = section.heading.trim();
            if show_subheadings && !heading.is_empty() {
                out.push_str(&format!("### {heading}\n\n"));
            }
            for point in &section.points {
                let p = point.trim();
                if !p.is_empty() {
                    out.push_str(&format!("- {p}\n"));
                }
            }
            out.push('\n');
        }
    } else if !summary.key_points.is_empty() {
        out.push_str(&format!("## {}\n\n", labels.topics));
        for point in &summary.key_points {
            let p = point.trim();
            if !p.is_empty() {
                out.push_str(&format!("- {p}\n"));
            }
        }
        out.push('\n');
    }

    if !summary.decisions.is_empty() {
        out.push_str(&format!("## {}\n\n", labels.decisions));
        for decision in &summary.decisions {
            let d = decision.trim();
            if !d.is_empty() {
                out.push_str(&format!("- {d}\n"));
            }
        }
        out.push('\n');
    }

    if !summary.action_items.is_empty() {
        out.push_str(&format!("## {}\n\n", labels.action_items));
        for item in &summary.action_items {
            let a = item.trim();
            if !a.is_empty() {
                out.push_str(&format!("- [ ] {a}\n"));
            }
        }
        out.push('\n');
    }

    if !summary.waiting_on.is_empty() {
        out.push_str(&format!("## {}\n\n", labels.waiting_on));
        for item in &summary.waiting_on {
            let w = item.trim();
            if !w.is_empty() {
                out.push_str(&format!("- {w}\n"));
            }
        }
        out.push('\n');
    }

    if !valid_related.is_empty() {
        out.push_str(&format!("## {}\n\n", labels.related));
        for link in valid_related {
            out.push_str(&format!("- [[{link}]]\n"));
        }
        out.push('\n');
    }

    out.push_str("---\n\n");
    out.push_str(&format!(
        "{}: [{}](./raw.md)\n",
        labels.source_prefix, labels.raw_link_text
    ));
    out
}

pub fn format_duration(secs: u64) -> String {
    let hours = secs / 3600;
    let mins = (secs % 3600) / 60;
    let rem_secs = secs % 60;
    if hours > 0 {
        format!("{hours:02}:{mins:02}:{rem_secs:02}")
    } else {
        format!("{mins:02}:{rem_secs:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn slugifies_portuguese_accents_and_punctuation() {
        let raw = "Reunião: Definição de Arquitetura & Banco!";

        let slug = slugify(raw);

        assert_eq!(slug, "reuniao-definicao-de-arquitetura-banco");
    }

    #[test]
    fn validates_related_wikilinks_dropping_hallucinated_notes() {
        let proposed = vec![
            "[[2026-12-10 - API Design]]".to_string(),
            "2026-12-11 - Invented Note".to_string(),
            "[[2026-12-10 - API Design|alias]]".to_string(),
        ];
        let known = vec!["2026-12-10 - API Design", "2026-12-12 - Sprint Review"];

        let valid = validate_related_links(&proposed, &known);

        assert_eq!(valid, vec!["2026-12-10 - API Design"]);
    }

    #[test]
    fn renders_obsidian_summary_markdown_with_localized_headings_callout_and_waiting_on() {
        let dt = Local.with_ymd_and_hms(2026, 12, 18, 14, 30, 0).unwrap();
        let summary = SummaryOutput {
            title: "API v2 Alignment".to_string(),
            overview: "Aligned migration scope and timeline.".to_string(),
            topics: vec![
                crate::llm::TopicSection {
                    heading: "Database".to_string(),
                    points: vec!["Postgres chosen over MongoDB".to_string()],
                },
                crate::llm::TopicSection {
                    heading: "Rollout".to_string(),
                    points: vec!["Gradual rollout behind feature flag".to_string()],
                },
            ],
            key_points: Vec::new(),
            decisions: vec!["Ship v2 behind feature flag".to_string()],
            action_items: vec!["Create initial migration script".to_string()],
            waiting_on: vec!["E2E videos shared for review".to_string()],
            tags: vec!["#Architecture".to_string(), "api".to_string()],
            new_tags: Vec::new(),
            related: vec!["2026-12-10 - API Design".to_string()],
        };
        let valid_links = vec!["2026-12-10 - API Design".to_string()];

        let md_pt = render_summary_markdown(dt, 185, &summary, &valid_links, "pt-BR");
        let md_en = render_summary_markdown(dt, 185, &summary, &valid_links, "en");

        assert!(md_pt.contains("date: 2026-12-18"));
        assert!(md_pt.contains("duration: \"03:05\""));
        assert!(md_pt.contains("tags: [architecture, api]"));
        assert!(md_pt.contains("> [!summary]\n> Aligned migration scope and timeline."));
        assert!(md_pt.contains("## Tópicos"));
        assert!(md_pt.contains("### Database"));
        assert!(md_pt.contains("## Próximos Passos\n\n- [ ] Create initial migration script"));
        assert!(md_pt.contains("## Aguardando\n\n- E2E videos shared for review"));
        assert!(md_pt.contains("Fonte: [Transcrição bruta](./raw.md)"));
        assert!(md_en.contains("## Topics"));
        assert!(md_en.contains("## Action Items"));
        assert!(md_en.contains("## Waiting On"));
        assert!(md_en.contains("Source: [Raw transcript](./raw.md)"));
    }
}
