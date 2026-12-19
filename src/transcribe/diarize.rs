use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use indicatif::{ProgressBar, ProgressStyle};

use crate::transcribe::Segment;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const NEAREST_TURN_MAX_GAP_MS: u64 = 1_500;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiarizationTurn {
    pub start_ms: u64,
    pub end_ms: u64,
    pub speaker_id: u32,
}

pub trait Diarizer {
    fn diarize(&self, wav_path: &Path) -> Result<Vec<DiarizationTurn>>;
}

#[derive(Debug, Clone)]
pub struct SherpaDiarizer {
    pub bin: PathBuf,
    pub seg_model: PathBuf,
    pub emb_model: PathBuf,
    pub threshold: f32,
}

impl SherpaDiarizer {
    pub fn is_ready(&self) -> bool {
        self.bin.is_file() && self.seg_model.is_file() && self.emb_model.is_file()
    }
}

impl Diarizer for SherpaDiarizer {
    fn diarize(&self, wav_path: &Path) -> Result<Vec<DiarizationTurn>> {
        if !wav_path.exists() {
            return Ok(Vec::new());
        }
        if !self.bin.is_file() {
            bail!(
                "diarization binary not found at {} (enable/download it via `thoth config`)",
                self.bin.display()
            );
        }
        if !self.seg_model.is_file() {
            bail!(
                "segmentation model not found at {}",
                self.seg_model.display()
            );
        }
        if !self.emb_model.is_file() {
            bail!(
                "speaker embedding model not found at {}",
                self.emb_model.display()
            );
        }

        let started = Instant::now();
        let pb = ProgressBar::new(100);
        pb.set_style(
            ProgressStyle::with_template(
                "  {spinner:.cyan} Diarizing remote voices [{bar:20.cyan/dim}] {pos}% ({elapsed})",
            )
            .unwrap_or_else(|_| ProgressStyle::default_bar())
            .progress_chars("=> "),
        );
        pb.enable_steady_tick(Duration::from_millis(120));

        let work_dir = self
            .bin
            .parent()
            .filter(|p| p.is_dir())
            .map(Path::to_path_buf)
            .unwrap_or_else(std::env::temp_dir);

        let mut cmd = Command::new(&self.bin);
        cmd.arg(format!(
            "--segmentation.pyannote-model={}",
            self.seg_model.display()
        ))
        .arg(format!("--embedding.model={}", self.emb_model.display()))
        .arg(format!(
            "--clustering.cluster-threshold={:.2}",
            self.threshold
        ))
        .arg("--min-duration-on=0.3")
        .arg("--min-duration-off=0.5")
        .arg(wav_path)
        .current_dir(work_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        let mut child = cmd.spawn().with_context(|| {
            format!(
                "failed to spawn diarizer `{}` on {}",
                self.bin.display(),
                wav_path.display()
            )
        })?;

        let mut stdout_pipe = child
            .stdout
            .take()
            .context("diarizer stdout pipe unavailable")?;
        let stderr_pipe = child
            .stderr
            .take()
            .context("diarizer stderr pipe unavailable")?;

        let stdout_handle = thread::spawn(move || {
            let mut buf = String::new();
            let _ = stdout_pipe.read_to_string(&mut buf);
            buf
        });

        let mut stderr_tail: Vec<String> = Vec::new();
        for line in BufReader::new(stderr_pipe).lines().map_while(Result::ok) {
            if let Some(pct) = parse_diarization_progress(&line) {
                pb.set_position(pct);
            }
            if !line.trim().is_empty() {
                if stderr_tail.len() >= 12 {
                    stderr_tail.remove(0);
                }
                stderr_tail.push(line);
            }
        }

        let status = child
            .wait()
            .context("failed waiting for diarizer process")?;
        let stdout = stdout_handle.join().unwrap_or_default();
        pb.finish_and_clear();

        if !status.success() {
            bail!(
                "speaker diarizer exited with {status}:\n{}",
                stderr_tail.join("\n")
            );
        }

        let turns = parse_diarization_output(&stdout);
        let speaker_count = distinct_speaker_count(&turns);
        println!(
            "  ✓ Diarized call track ({speaker_count} remote speaker(s), {} turn(s)) in {:.1}s",
            turns.len(),
            started.elapsed().as_secs_f64()
        );

        Ok(turns)
    }
}

pub fn parse_diarization_progress(line: &str) -> Option<u64> {
    let trimmed = line.trim();
    let rest = trimmed.strip_prefix("progress ")?;
    let pct_str = rest.trim().strip_suffix('%')?.trim();
    let pct = pct_str.parse::<f64>().ok()?;
    if !pct.is_finite() {
        return None;
    }
    Some(pct.round().clamp(0.0, 100.0) as u64)
}

pub fn parse_diarization_line(line: &str) -> Option<DiarizationTurn> {
    let mut parts = line.split_whitespace();
    let start_s = parts.next()?.parse::<f64>().ok()?;
    let sep = parts.next()?;
    if sep != "--" {
        return None;
    }
    let end_s = parts.next()?.parse::<f64>().ok()?;
    let speaker_tok = parts.next()?;
    let id_str = speaker_tok.strip_prefix("speaker_")?;
    let speaker_id = id_str.parse::<u32>().ok()?;

    if !start_s.is_finite() || !end_s.is_finite() || end_s < start_s {
        return None;
    }

    Some(DiarizationTurn {
        start_ms: (start_s.max(0.0) * 1000.0).round() as u64,
        end_ms: (end_s.max(0.0) * 1000.0).round() as u64,
        speaker_id,
    })
}

pub fn parse_diarization_output(stdout: &str) -> Vec<DiarizationTurn> {
    stdout.lines().filter_map(parse_diarization_line).collect()
}

pub fn assign_speakers_to_segments(
    segments: Vec<Segment>,
    turns: &[DiarizationTurn],
    fallback_speaker: &str,
) -> Vec<Segment> {
    if turns.is_empty() {
        return segments;
    }

    let mut id_to_display: HashMap<u32, usize> = HashMap::new();
    let mut next_display_num = 1usize;

    segments
        .into_iter()
        .map(|mut seg| {
            let matched = match_speaker_id(seg.start_ms, seg.end_ms, turns);
            if let Some(raw_id) = matched {
                let display_num = *id_to_display.entry(raw_id).or_insert_with(|| {
                    let assigned = next_display_num;
                    next_display_num += 1;
                    assigned
                });
                seg.speaker = format!("Speaker {display_num}");
            } else {
                seg.speaker = fallback_speaker.to_string();
            }
            seg
        })
        .collect()
}

fn match_speaker_id(start_ms: u64, end_ms: u64, turns: &[DiarizationTurn]) -> Option<u32> {
    let seg_end = end_ms.max(start_ms);
    let mut overlap_by_speaker: HashMap<u32, u64> = HashMap::new();

    for turn in turns {
        let lo = start_ms.max(turn.start_ms);
        let hi = seg_end.min(turn.end_ms);
        if hi > lo {
            *overlap_by_speaker.entry(turn.speaker_id).or_insert(0) += hi - lo;
        }
    }

    if let Some((best_id, _)) = overlap_by_speaker
        .into_iter()
        .max_by(|(id_a, dur_a), (id_b, dur_b)| dur_a.cmp(dur_b).then_with(|| id_b.cmp(id_a)))
    {
        return Some(best_id);
    }

    let mut nearest: Option<(u64, u32)> = None;
    for turn in turns {
        let gap = if seg_end < turn.start_ms {
            turn.start_ms - seg_end
        } else {
            start_ms.saturating_sub(turn.end_ms)
        };
        if gap <= NEAREST_TURN_MAX_GAP_MS
            && nearest.is_none_or(|(best_gap, best_id)| {
                gap < best_gap || (gap == best_gap && turn.speaker_id < best_id)
            })
        {
            nearest = Some((gap, turn.speaker_id));
        }
    }

    nearest.map(|(_, id)| id)
}

fn distinct_speaker_count(turns: &[DiarizationTurn]) -> usize {
    let mut ids: Vec<u32> = turns.iter().map(|t| t.speaker_id).collect();
    ids.sort_unstable();
    ids.dedup();
    ids.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sherpa_onnx_diarization_output_ignoring_headers() {
        let stdout = "\
OfflineSpeakerDiarizationConfig(segmentation=...)
Started
0.420 -- 3.180 speaker_00
3.250 -- 7.890 speaker_01 confidence=0.812
invalid line
8.000 -- 10.500 speaker_00
";

        let turns = parse_diarization_output(stdout);

        assert_eq!(
            turns,
            vec![
                DiarizationTurn {
                    start_ms: 420,
                    end_ms: 3_180,
                    speaker_id: 0,
                },
                DiarizationTurn {
                    start_ms: 3_250,
                    end_ms: 7_890,
                    speaker_id: 1,
                },
                DiarizationTurn {
                    start_ms: 8_000,
                    end_ms: 10_500,
                    speaker_id: 0,
                },
            ]
        );
    }

    #[test]
    fn parses_diarization_stderr_progress_percentage() {
        let mid = parse_diarization_progress("progress 42.60%");
        let full = parse_diarization_progress("progress 100.00%");
        let unrelated = parse_diarization_progress("Elapsed seconds: 1.234 s");

        assert_eq!(mid, Some(43));
        assert_eq!(full, Some(100));
        assert_eq!(unrelated, None);
    }

    #[test]
    fn assigns_sequential_speakers_by_maximum_overlap_and_first_appearance() {
        let segments = vec![
            Segment {
                start_ms: 1_000,
                end_ms: 4_000,
                speaker: "Call".to_string(),
                text: "First remote speaker.".to_string(),
            },
            Segment {
                start_ms: 4_200,
                end_ms: 8_000,
                speaker: "Call".to_string(),
                text: "Second remote speaker.".to_string(),
            },
            Segment {
                start_ms: 8_500,
                end_ms: 11_000,
                speaker: "Call".to_string(),
                text: "First speaker returns.".to_string(),
            },
        ];
        let turns = vec![
            DiarizationTurn {
                start_ms: 800,
                end_ms: 3_900,
                speaker_id: 2,
            },
            DiarizationTurn {
                start_ms: 4_000,
                end_ms: 4_300,
                speaker_id: 2,
            },
            DiarizationTurn {
                start_ms: 4_300,
                end_ms: 8_100,
                speaker_id: 0,
            },
            DiarizationTurn {
                start_ms: 8_400,
                end_ms: 11_200,
                speaker_id: 2,
            },
        ];

        let labeled = assign_speakers_to_segments(segments, &turns, "Call");

        assert_eq!(labeled[0].speaker, "Speaker 1");
        assert_eq!(labeled[1].speaker, "Speaker 2");
        assert_eq!(labeled[2].speaker, "Speaker 1");
    }

    #[test]
    fn uses_nearest_turn_within_gap_and_falls_back_when_far_away() {
        let segments = vec![
            Segment {
                start_ms: 5_000,
                end_ms: 5_500,
                speaker: "Call".to_string(),
                text: "Slight drift.".to_string(),
            },
            Segment {
                start_ms: 20_000,
                end_ms: 21_000,
                speaker: "Call".to_string(),
                text: "Isolated segment.".to_string(),
            },
        ];
        let turns = vec![DiarizationTurn {
            start_ms: 3_900,
            end_ms: 4_400,
            speaker_id: 1,
        }];

        let labeled = assign_speakers_to_segments(segments, &turns, "Call");

        assert_eq!(labeled[0].speaker, "Speaker 1");
        assert_eq!(labeled[1].speaker, "Call");
    }

    #[test]
    fn preserves_original_speaker_when_diarization_returns_no_turns() {
        let segments = vec![Segment {
            start_ms: 0,
            end_ms: 2_000,
            speaker: "Call".to_string(),
            text: "Hello.".to_string(),
        }];

        let labeled = assign_speakers_to_segments(segments, &[], "Call");

        assert_eq!(labeled[0].speaker, "Call");
    }
}
