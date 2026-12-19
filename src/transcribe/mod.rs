pub mod diarize;
pub mod whisper;

use std::path::Path;

use anyhow::Result;
use chrono::{DateTime, Local};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub start_ms: u64,
    pub end_ms: u64,
    pub speaker: String,
    pub text: String,
}

pub trait Transcriber {
    fn transcribe(&self, wav_path: &Path, speaker: &str) -> Result<Vec<Segment>>;
}

pub fn merge_segments(
    mut mic_segments: Vec<Segment>,
    mut system_segments: Vec<Segment>,
) -> Vec<Segment> {
    let mut merged = Vec::with_capacity(mic_segments.len() + system_segments.len());
    merged.append(&mut mic_segments);
    merged.append(&mut system_segments);
    merged.retain(|s| !s.text.trim().is_empty());
    merged.sort_by_key(|s| (s.start_ms, s.end_ms));
    merged
}

pub fn render_raw_markdown(
    started_at: DateTime<Local>,
    session_id: &str,
    segments: &[Segment],
) -> String {
    let mut out = String::new();
    out.push_str("---\n");
    out.push_str(&format!("date: {}\n", started_at.format("%Y-%m-%d")));
    out.push_str(&format!("time: \"{}\"\n", started_at.format("%H:%M:%S")));
    out.push_str(&format!("session_id: \"{session_id}\"\n"));
    out.push_str("type: raw-transcript\n");
    out.push_str("---\n\n");
    out.push_str(&format!("# Raw Transcript — {session_id}\n\n"));

    if segments.is_empty() {
        out.push_str("_No speech detected._\n");
        return out;
    }

    for seg in segments {
        let ts = format_timestamp(seg.start_ms);
        out.push_str(&format!(
            "[{ts}] **{}**: {}\n",
            seg.speaker,
            seg.text.trim()
        ));
    }

    out
}

pub fn render_plain_transcript(segments: &[Segment]) -> String {
    segments
        .iter()
        .map(|seg| {
            format!(
                "[{}] {}: {}",
                format_timestamp(seg.start_ms),
                seg.speaker,
                seg.text.trim()
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn format_timestamp(ms: u64) -> String {
    let total_secs = ms / 1000;
    let hours = total_secs / 3600;
    let mins = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    if hours > 0 {
        format!("{hours:02}:{mins:02}:{secs:02}")
    } else {
        format!("{mins:02}:{secs:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn merges_mic_and_system_segments_in_chronological_order() {
        let mic = vec![
            Segment {
                start_ms: 5_000,
                end_ms: 8_000,
                speaker: "Rafael".to_string(),
                text: "Sounds good, let's use Postgres.".to_string(),
            },
            Segment {
                start_ms: 15_000,
                end_ms: 16_000,
                speaker: "Rafael".to_string(),
                text: "   ".to_string(),
            },
        ];
        let system = vec![Segment {
            start_ms: 1_200,
            end_ms: 4_500,
            speaker: "Call".to_string(),
            text: "Should we pick Postgres or Mongo?".to_string(),
        }];

        let merged = merge_segments(mic, system);

        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].speaker, "Call");
        assert_eq!(merged[1].speaker, "Rafael");
    }

    #[test]
    fn renders_raw_markdown_with_timestamps_and_speakers() {
        let dt = Local.with_ymd_and_hms(2026, 12, 18, 21, 0, 0).unwrap();
        let segments = vec![
            Segment {
                start_ms: 12_000,
                end_ms: 15_000,
                speaker: "Call".to_string(),
                text: "Hello everyone.".to_string(),
            },
            Segment {
                start_ms: 65_000,
                end_ms: 69_000,
                speaker: "Rafael".to_string(),
                text: "Hey, let's get started.".to_string(),
            },
        ];

        let md = render_raw_markdown(dt, "rec-20261218_210000", &segments);

        assert!(md.contains("type: raw-transcript"));
        assert!(md.contains("[00:12] **Call**: Hello everyone."));
        assert!(md.contains("[01:05] **Rafael**: Hey, let's get started."));
    }
}
