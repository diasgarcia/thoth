use std::fs;
use std::path::Path;

use anyhow::Result;
use chrono::{Local, TimeZone};
use tempfile::tempdir;

use thoth::commands::import::{ImportMode, ImportWavParams, process_imported_wav};
use thoth::commands::process::{process_single_session, process_single_session_with_diarizer};
use thoth::commands::reprocess::list_existing_sessions;
use thoth::config::Config;
use thoth::llm::{Summarizer, SummaryOutput, SummaryRequest};
use thoth::transcribe::diarize::{DiarizationTurn, Diarizer};
use thoth::transcribe::{Segment, Transcriber};
use thoth::vault::index::{TagEntry, VaultIndex};
use thoth::vault::{
    QueuedSession, SessionMeta, SessionStatus, build_audio_archive_dir_for_output,
    ensure_vault_layout,
};

struct FakeTranscriber;

impl Transcriber for FakeTranscriber {
    fn transcribe(&self, _wav_path: &Path, speaker: &str) -> Result<Vec<Segment>> {
        if speaker == "Call" {
            Ok(vec![Segment {
                start_ms: 1_000,
                end_ms: 4_000,
                speaker: "Call".to_string(),
                text: "Let's finalize the database choice today.".to_string(),
            }])
        } else {
            Ok(vec![Segment {
                start_ms: 5_000,
                end_ms: 9_000,
                speaker: speaker.to_string(),
                text: "Agreed, we are going with Postgres.".to_string(),
            }])
        }
    }
}

struct FakeSummarizer {
    output: SummaryOutput,
}

impl Summarizer for FakeSummarizer {
    fn summarize(&self, _req: &SummaryRequest<'_>) -> Result<SummaryOutput> {
        Ok(self.output.clone())
    }
}

#[test]
fn processes_two_sessions_and_links_second_to_first_via_vault_index() {
    let temp = tempdir().expect("tempdir");
    let vault_dir = temp.path().join("vault");
    ensure_vault_layout(&vault_dir).expect("vault layout");

    let mut cfg = Config::defaults();
    cfg.vault_dir = vault_dir.clone();
    cfg.speaker_name = "Alice".to_string();

    let dt1 = Local.with_ymd_and_hms(2026, 12, 18, 10, 0, 0).unwrap();
    let q1 = vault_dir.join(".queue").join("rec-20261218_100000");
    fs::create_dir_all(&q1).expect("mkdir q1");
    let session1 = QueuedSession {
        dir: q1,
        meta: SessionMeta {
            id: "rec-20261218_100000".to_string(),
            started_at: dt1,
            ended_at: Some(Local.with_ymd_and_hms(2026, 12, 18, 10, 15, 0).unwrap()),
            name: None,
            status: SessionStatus::Pending,
        },
    };
    let llm1 = FakeSummarizer {
        output: SummaryOutput {
            title: "Database Decision".to_string(),
            overview: "Chose Postgres for the core service.".to_string(),
            key_points: vec!["Postgres selected".to_string()],
            decisions: vec!["Adopt Postgres 16".to_string()],
            action_items: vec!["Alice: provision schema".to_string()],
            tags: vec!["architecture".to_string()],
            new_tags: vec![TagEntry {
                name: "architecture".to_string(),
                description: "System design and database choices".to_string(),
            }],
            related: vec!["2026-01-01 - Nonexistent".to_string()],
        },
    };
    let mut index = VaultIndex::load_or_rebuild(&vault_dir).expect("load empty index");

    let first = process_single_session(&cfg, &session1, &FakeTranscriber, &llm1, &mut index)
        .expect("process session 1");
    index.save(&vault_dir).expect("save index");

    let dt2 = Local.with_ymd_and_hms(2026, 12, 18, 15, 0, 0).unwrap();
    let q2 = vault_dir
        .join(".queue")
        .join("rec-20261218_150000-followup");
    fs::create_dir_all(&q2).expect("mkdir q2");
    let session2 = QueuedSession {
        dir: q2,
        meta: SessionMeta {
            id: "rec-20261218_150000-followup".to_string(),
            started_at: dt2,
            ended_at: Some(Local.with_ymd_and_hms(2026, 12, 18, 15, 20, 0).unwrap()),
            name: Some("followup".to_string()),
            status: SessionStatus::Pending,
        },
    };
    let llm2 = FakeSummarizer {
        output: SummaryOutput {
            title: "Schema Followup".to_string(),
            overview: "Followed up on the Postgres schema.".to_string(),
            key_points: vec!["Reviewed initial tables".to_string()],
            decisions: vec![],
            action_items: vec![],
            tags: vec!["architecture".to_string()],
            new_tags: vec![],
            related: vec![
                "2026-12-18 - Database Decision".to_string(),
                "2026-12-18 - Hallucinated Note".to_string(),
            ],
        },
    };

    let mut reloaded = VaultIndex::load_or_rebuild(&vault_dir).expect("reload index");
    let second = process_single_session(&cfg, &session2, &FakeTranscriber, &llm2, &mut reloaded)
        .expect("process session 2");
    reloaded.save(&vault_dir).expect("save index 2");

    let first_raw = fs::read_to_string(&first.raw_path).expect("read raw 1");
    let first_summary = fs::read_to_string(&first.summary_path).expect("read summary 1");
    let second_summary = fs::read_to_string(&second.summary_path).expect("read summary 2");

    assert!(first.output_dir.ends_with(Path::new(
        "2026/12/18/rec-20261218_100000-database-decision"
    )));
    assert!(first_raw.contains("[00:01] **Call**: Let's finalize the database choice today."));
    assert!(first_raw.contains("[00:05] **Alice**: Agreed, we are going with Postgres."));
    assert!(!first_summary.contains("Nonexistent"));
    assert!(second_summary.contains("[[2026-12-18 - Database Decision]]"));
    assert!(!second_summary.contains("Hallucinated Note"));
    assert_eq!(reloaded.notes.len(), 2);
    assert_eq!(reloaded.tags[0].name, "architecture");
    assert_eq!(
        reloaded.tags[0].description,
        "System design and database choices"
    );
}

struct MultiSpeakerFakeTranscriber;

impl Transcriber for MultiSpeakerFakeTranscriber {
    fn transcribe(&self, _wav_path: &Path, speaker: &str) -> Result<Vec<Segment>> {
        if speaker == "Call" {
            Ok(vec![
                Segment {
                    start_ms: 1_000,
                    end_ms: 4_000,
                    speaker: "Call".to_string(),
                    text: "Hi, I'm Bob. Let's review the release.".to_string(),
                },
                Segment {
                    start_ms: 4_500,
                    end_ms: 8_000,
                    speaker: "Call".to_string(),
                    text: "Thanks Bob, I'll handle the QA pass.".to_string(),
                },
            ])
        } else {
            Ok(vec![Segment {
                start_ms: 8_500,
                end_ms: 11_000,
                speaker: speaker.to_string(),
                text: "Sounds great, shipping Friday.".to_string(),
            }])
        }
    }
}

struct FakeDiarizer;

impl Diarizer for FakeDiarizer {
    fn diarize(&self, _wav_path: &Path) -> Result<Vec<DiarizationTurn>> {
        Ok(vec![
            DiarizationTurn {
                start_ms: 900,
                end_ms: 4_100,
                speaker_id: 1,
            },
            DiarizationTurn {
                start_ms: 4_400,
                end_ms: 8_100,
                speaker_id: 0,
            },
        ])
    }
}

#[test]
fn diarizes_remote_call_speakers_while_keeping_mic_speaker_name() {
    let temp = tempdir().expect("tempdir");
    let vault_dir = temp.path().join("vault");
    ensure_vault_layout(&vault_dir).expect("vault layout");

    let mut cfg = Config::defaults();
    cfg.vault_dir = vault_dir.clone();
    cfg.speaker_name = "Rafael".to_string();
    cfg.diarization_enabled = true;

    let dt = Local.with_ymd_and_hms(2026, 12, 19, 14, 0, 0).unwrap();
    let q = vault_dir.join(".queue").join("rec-20261219_140000");
    fs::create_dir_all(&q).expect("mkdir queue");
    fs::write(q.join("system.wav"), b"fake-wav").expect("write system wav");

    let session = QueuedSession {
        dir: q,
        meta: SessionMeta {
            id: "rec-20261219_140000".to_string(),
            started_at: dt,
            ended_at: Some(Local.with_ymd_and_hms(2026, 12, 19, 14, 10, 0).unwrap()),
            name: Some("release-sync".to_string()),
            status: SessionStatus::Pending,
        },
    };
    let llm = FakeSummarizer {
        output: SummaryOutput {
            title: "Release Sync".to_string(),
            overview: "Team aligned on QA and Friday release.".to_string(),
            key_points: vec!["Bob kicked off release review".to_string()],
            decisions: vec!["Ship on Friday".to_string()],
            action_items: vec!["Speaker 2: run QA pass".to_string()],
            tags: vec!["release".to_string()],
            new_tags: vec![],
            related: vec![],
        },
    };
    let mut index = VaultIndex::load_or_rebuild(&vault_dir).expect("load index");

    let processed = process_single_session_with_diarizer(
        &cfg,
        &session,
        &MultiSpeakerFakeTranscriber,
        Some(&FakeDiarizer),
        &llm,
        &mut index,
    )
    .expect("process with diarizer");
    let raw = fs::read_to_string(&processed.raw_path).expect("read raw");

    assert!(raw.contains("[00:01] **Speaker 1**: Hi, I'm Bob. Let's review the release."));
    assert!(raw.contains("[00:04] **Speaker 2**: Thanks Bob, I'll handle the QA pass."));
    assert!(raw.contains("[00:08] **Rafael**: Sounds great, shipping Friday."));
}

struct SingleTrackFakeTranscriber;

impl Transcriber for SingleTrackFakeTranscriber {
    fn transcribe(&self, _wav_path: &Path, speaker: &str) -> Result<Vec<Segment>> {
        Ok(vec![
            Segment {
                start_ms: 1_000,
                end_ms: 4_000,
                speaker: speaker.to_string(),
                text: "Let's check the Q1 roadmap in person.".to_string(),
            },
            Segment {
                start_ms: 4_500,
                end_ms: 8_000,
                speaker: speaker.to_string(),
                text: "Sure, we should follow up on Database Decision.".to_string(),
            },
        ])
    }
}

#[test]
fn imports_external_audio_with_diarization_wikilinks_and_reprocess_compatibility() {
    let temp = tempdir().expect("tempdir");
    let vault_dir = temp.path().join("vault");
    ensure_vault_layout(&vault_dir).expect("vault layout");

    let mut cfg = Config::defaults();
    cfg.vault_dir = vault_dir.clone();
    cfg.speaker_name = "Rafael".to_string();
    cfg.diarization_enabled = true;

    let seed_dt = Local.with_ymd_and_hms(2026, 12, 18, 10, 0, 0).unwrap();
    let seed_queue = vault_dir.join(".queue").join("rec-20261218_100000");
    fs::create_dir_all(&seed_queue).expect("mkdir seed");
    let seed_session = QueuedSession {
        dir: seed_queue,
        meta: SessionMeta {
            id: "rec-20261218_100000".to_string(),
            started_at: seed_dt,
            ended_at: Some(Local.with_ymd_and_hms(2026, 12, 18, 10, 10, 0).unwrap()),
            name: None,
            status: SessionStatus::Pending,
        },
    };
    let seed_llm = FakeSummarizer {
        output: SummaryOutput {
            title: "Database Decision".to_string(),
            overview: "Adopted Postgres.".to_string(),
            key_points: vec![],
            decisions: vec![],
            action_items: vec![],
            tags: vec!["architecture".to_string()],
            new_tags: vec![],
            related: vec![],
        },
    };
    let mut index = VaultIndex::load_or_rebuild(&vault_dir).expect("load index");
    process_single_session(&cfg, &seed_session, &FakeTranscriber, &seed_llm, &mut index)
        .expect("process seed");
    index.save(&vault_dir).expect("save seed index");

    let imported_wav = temp.path().join("system.wav");
    fs::write(&imported_wav, vec![0u8; 4_096]).expect("write wav");
    let import_dt = Local.with_ymd_and_hms(2026, 12, 20, 16, 0, 0).unwrap();
    let import_llm = FakeSummarizer {
        output: SummaryOutput {
            title: "In-Person Roadmap Sync".to_string(),
            overview: "Discussed Q1 roadmap and database migration.".to_string(),
            key_points: vec!["Aligned on Q1 milestones".to_string()],
            decisions: vec![],
            action_items: vec![],
            tags: vec!["roadmap".to_string()],
            new_tags: vec![],
            related: vec![
                "2026-12-18 - Database Decision".to_string(),
                "2026-12-18 - Missing Note".to_string(),
            ],
        },
    };

    let mut reloaded = VaultIndex::load_or_rebuild(&vault_dir).expect("reload index");
    let imported = process_imported_wav(
        &cfg,
        &ImportWavParams {
            wav_path: &imported_wav,
            started_at: import_dt,
            duration_secs: 125,
            name: None,
            mode: ImportMode::MultiSpeaker,
        },
        &SingleTrackFakeTranscriber,
        Some(&FakeDiarizer),
        &import_llm,
        &mut reloaded,
    )
    .expect("import multi-speaker");
    reloaded.save(&vault_dir).expect("save imported index");
    let archive_dir = build_audio_archive_dir_for_output(&vault_dir, &imported.output_dir);
    fs::create_dir_all(&archive_dir).expect("mkdir archive");
    fs::write(
        archive_dir.join(ImportMode::MultiSpeaker.ogg_name()),
        b"ogg",
    )
    .expect("write ogg");
    let discovered = list_existing_sessions(&vault_dir).expect("list existing sessions");
    let raw = fs::read_to_string(&imported.raw_path).expect("read raw");
    let summary = fs::read_to_string(&imported.summary_path).expect("read summary");

    assert!(raw.contains("[00:01] **Speaker 1**: Let's check the Q1 roadmap in person."));
    assert!(raw.contains("[00:04] **Speaker 2**: Sure, we should follow up on Database Decision."));
    assert!(summary.contains("duration: \"02:05\""));
    assert!(summary.contains("[[2026-12-18 - Database Decision]]"));
    assert!(!summary.contains("Missing Note"));
    assert_eq!(reloaded.notes.len(), 2);
    assert!(
        discovered
            .iter()
            .any(|s| s.session_dir == imported.output_dir && s.has_audio())
    );
}
