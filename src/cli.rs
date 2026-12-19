use std::path::PathBuf;

use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "thoth",
    version,
    about = "Record calls locally, transcribe with Whisper, and synthesize Obsidian Markdown via Ollama",
    long_about = None,
    after_help = "Examples:\n  thoth ui                     Open the interactive Control Center (record, process, status, config)\n  thoth start                  Start a background recording (mic + system audio)\n  thoth start api-alignment    Start a named recording\n  thoth status                 Show active recording and pending queue\n  thoth stop                   Stop the active recording cleanly\n  thoth process                Transcribe and summarize all pending recordings\n  thoth process --last         Process only the most recent recording\n  thoth process --last 2       Process the 2 most recent recordings\n  thoth reprocess              Re-summarize existing notes (or --full to re-run Whisper & Diarize)\n  thoth config                 Re-run interactive setup (vault, models, language)\n  thoth update                 Check GitHub Releases and update thoth in place\n  thoth uninstall              Interactive uninstaller (tools, config, PATH, and optional vault)"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand, PartialEq, Eq)]
pub enum Command {
    /// Open interactive Control Center (live recording timer, queue picker, status, config)
    Ui,

    /// Run interactive setup (vault path, Whisper & Ollama models, language)
    Config,

    /// Check for a newer GitHub release and update thoth.exe in place
    Update {
        /// Only check whether a newer release is available without installing
        #[arg(long)]
        check: bool,
    },

    /// Uninstall thoth (remove tools, config, PATH entry, and optionally vault data)
    Uninstall,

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

    /// Re-summarize existing vault notes or reprocess from archived .ogg audio
    Reprocess {
        /// Re-run Whisper + ONNX Diarization + LLM from archived .audio/*.ogg files
        #[arg(long)]
        full: bool,

        /// Reprocess all matching notes without prompting
        #[arg(long, conflicts_with = "last")]
        all: bool,

        /// Reprocess only the last N notes (defaults to 1 when passed without a number)
        #[arg(long, num_args = 0..=1, default_missing_value = "1", value_name = "COUNT")]
        last: Option<usize>,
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
    fn parses_no_subcommand_as_none() {
        let cli = Cli::try_parse_from(["thoth"]).expect("should parse");

        assert_eq!(cli.command, None);
    }

    #[test]
    fn parses_uninstall_subcommand() {
        let cli = Cli::try_parse_from(["thoth", "uninstall"]).expect("should parse");

        assert_eq!(cli.command, Some(Command::Uninstall));
    }

    #[test]
    fn parses_ui_subcommand() {
        let cli = Cli::try_parse_from(["thoth", "ui"]).expect("should parse");

        assert_eq!(cli.command, Some(Command::Ui));
    }

    #[test]
    fn parses_update_subcommand_with_and_without_check_flag() {
        let install = Cli::try_parse_from(["thoth", "update"]).expect("should parse");
        let check_only = Cli::try_parse_from(["thoth", "update", "--check"]).expect("should parse");

        assert_eq!(install.command, Some(Command::Update { check: false }));
        assert_eq!(check_only.command, Some(Command::Update { check: true }));
    }

    #[test]
    fn parses_start_without_name() {
        let cli = Cli::try_parse_from(["thoth", "start"]).expect("should parse");

        assert_eq!(cli.command, Some(Command::Start { name: None }));
    }

    #[test]
    fn parses_start_with_optional_name() {
        let cli = Cli::try_parse_from(["thoth", "start", "sprint-review"]).expect("should parse");

        assert_eq!(
            cli.command,
            Some(Command::Start {
                name: Some("sprint-review".to_string())
            })
        );
    }

    #[test]
    fn parses_process_without_flags() {
        let cli = Cli::try_parse_from(["thoth", "process"]).expect("should parse");

        assert_eq!(
            cli.command,
            Some(Command::Process {
                last: None,
                keep_audio: false,
                delete_audio: false,
            })
        );
    }

    #[test]
    fn parses_process_last_without_count_as_one() {
        let cli = Cli::try_parse_from(["thoth", "process", "--last"]).expect("should parse");

        assert_eq!(
            cli.command,
            Some(Command::Process {
                last: Some(1),
                keep_audio: false,
                delete_audio: false,
            })
        );
    }

    #[test]
    fn parses_reprocess_subcommand_flags() {
        let interactive = Cli::try_parse_from(["thoth", "reprocess"]).expect("should parse");
        let full_all =
            Cli::try_parse_from(["thoth", "reprocess", "--full", "--all"]).expect("should parse");
        let last_two =
            Cli::try_parse_from(["thoth", "reprocess", "--last", "2"]).expect("should parse");

        assert_eq!(
            interactive.command,
            Some(Command::Reprocess {
                full: false,
                all: false,
                last: None,
            })
        );
        assert_eq!(
            full_all.command,
            Some(Command::Reprocess {
                full: true,
                all: true,
                last: None,
            })
        );
        assert_eq!(
            last_two.command,
            Some(Command::Reprocess {
                full: false,
                all: false,
                last: Some(2),
            })
        );
    }

    #[test]
    fn parses_process_last_with_explicit_count() {
        let cli = Cli::try_parse_from(["thoth", "process", "--last", "3"]).expect("should parse");

        assert_eq!(
            cli.command,
            Some(Command::Process {
                last: Some(3),
                keep_audio: false,
                delete_audio: false,
            })
        );
    }
}
