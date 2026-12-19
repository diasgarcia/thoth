use std::path::PathBuf;

use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "thoth",
    version,
    about = "Record calls locally, transcribe with Whisper, and synthesize Obsidian Markdown via Ollama",
    long_about = None,
    after_help = "Examples:\n  thoth start                  Start a background recording (mic + system audio)\n  thoth start api-alignment    Start a named recording\n  thoth status                 Show active recording and pending queue\n  thoth stop                   Stop the active recording cleanly\n  thoth process                Transcribe and summarize all pending recordings\n  thoth process --last         Process only the most recent recording\n  thoth process --last 2       Process the 2 most recent recordings\n  thoth config                 Re-run interactive setup (vault, models, language)"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand, PartialEq, Eq)]
pub enum Command {
    /// Run interactive setup (vault path, Whisper & Ollama models, language)
    Config,

    /// Start recording microphone and system audio in the background
    Start {
        /// Optional short name for this recording (if omitted, the LLM generates a title)
        name: Option<String>,
    },

    /// Show active recording state and pending queue count
    Status,

    /// Stop the active recording cleanly
    Stop,

    /// Transcribe and summarize pending recordings into Obsidian Markdown
    Process {
        /// Process only the last N pending recordings (defaults to 1 when passed without a number)
        #[arg(long, num_args = 0..=1, default_missing_value = "1", value_name = "COUNT")]
        last: Option<usize>,

        /// Skip interactive audio prompt and automatically keep compressed .ogg audio
        #[arg(long, conflicts_with = "delete_audio")]
        keep_audio: bool,

        /// Skip interactive audio prompt and delete raw audio after processing
        #[arg(long, conflicts_with = "keep_audio")]
        delete_audio: bool,
    },

    #[command(name = "_record-daemon", hide = true)]
    RecordDaemon {
        #[arg(long)]
        session_dir: PathBuf,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_start_without_name() {
        let cli = Cli::try_parse_from(["thoth", "start"]).expect("should parse");

        assert_eq!(cli.command, Command::Start { name: None });
    }

    #[test]
    fn parses_start_with_optional_name() {
        let cli = Cli::try_parse_from(["thoth", "start", "sprint-review"]).expect("should parse");

        assert_eq!(
            cli.command,
            Command::Start {
                name: Some("sprint-review".to_string())
            }
        );
    }

    #[test]
    fn parses_process_without_flags() {
        let cli = Cli::try_parse_from(["thoth", "process"]).expect("should parse");

        assert_eq!(
            cli.command,
            Command::Process {
                last: None,
                keep_audio: false,
                delete_audio: false,
            }
        );
    }

    #[test]
    fn parses_process_last_without_count_as_one() {
        let cli = Cli::try_parse_from(["thoth", "process", "--last"]).expect("should parse");

        assert_eq!(
            cli.command,
            Command::Process {
                last: Some(1),
                keep_audio: false,
                delete_audio: false,
            }
        );
    }

    #[test]
    fn parses_process_last_with_explicit_count() {
        let cli = Cli::try_parse_from(["thoth", "process", "--last", "3"]).expect("should parse");

        assert_eq!(
            cli.command,
            Command::Process {
                last: Some(3),
                keep_audio: false,
                delete_audio: false,
            }
        );
    }
}
