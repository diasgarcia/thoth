# CLI Commands

Running `thoth` with no subcommand opens the interactive Control Center (equivalent to `thoth ui`).

## Command Summary

| Command | Description |
| --- | --- |
| `thoth` / `thoth ui` | Open the interactive Control Center |
| `thoth start [name]` | Start background dual-track recording (mic + system audio) |
| `thoth status` | Show active recording state and pending queue count |
| `thoth stop` | Stop the active recording cleanly and enqueue it |
| `thoth process [flags]` | Transcribe and summarize pending recordings into Obsidian Markdown |
| `thoth import <path> [flags]` | Import an external audio/video file into the pipeline |
| `thoth reprocess [flags]` | Re-summarize existing notes or re-transcribe archived `.ogg` audio |
| `thoth config` | Run first-time setup wizard or modular auto-saving config menu |
| `thoth update [--check]` | Check GitHub Releases and update `thoth` in place |
| `thoth uninstall` | Interactive uninstaller (keeps Obsidian notes safe by default) |

---

## `thoth start [name]`

Starts a detached background recording daemon capturing microphone and system loopback audio.

- `name` *(optional)* — short title hint (e.g., `thoth start api-alignment`). If omitted, the LLM generates a title during processing.

## `thoth status`

Prints whether a recording is currently running (with elapsed duration) and how many sessions are waiting in `<vault>/.queue/`.

## `thoth stop`

Signals the background recording daemon to flush both WAV tracks and exit cleanly, leaving the session ready in `<vault>/.queue/`.

## `thoth process`

Transcribes and summarizes queued recordings into Obsidian notes.

| Flag | Description |
| --- | --- |
| `--last [COUNT]` | Process only the last `COUNT` pending recordings (defaults to `1` when passed without a number). |
| `--keep-audio` | Skip the interactive prompt and archive compressed `.ogg` copies in `<vault>/.audio/`. |
| `--delete-audio` | Skip the interactive prompt and delete raw WAV files after processing. Conflicts with `--keep-audio`. |

```bash
thoth process
thoth process --last
thoth process --last 2 --keep-audio
```

## `thoth import <path>`

Decodes a local audio or video file with `ffmpeg`, transcribes it with Whisper + Silero VAD, and generates an Obsidian note compatible with `thoth reprocess`.

| Argument / Flag | Description |
| --- | --- |
| `<path>` | Path to the local audio or video file (`.m4a`, `.mp3`, `.ogg`, `.wav`, `.mp4`, etc.). |
| `--name <NAME>` | Optional short title hint. |
| `--solo` | Treat as a solo voice memo (attributes speech to your configured `speaker_name` instead of `[Call]`). |
| `--keep-audio` | Archive a compressed `.ogg` copy in `<vault>/.audio/` for future `thoth reprocess --full`. |

```bash
thoth import ./call.m4a
thoth import ./memo.m4a --solo --name "architecture-notes" --keep-audio
```

## `thoth reprocess`

Re-generates Obsidian notes from existing transcripts or archived audio.

| Flag | Description |
| --- | --- |
| `--full` | Re-run Whisper + LLM from archived `<vault>/.audio/*.ogg` files instead of only re-summarizing `raw.md`. |
| `--all` | Reprocess all matching notes without opening the interactive picker. Conflicts with `--last`. |
| `--last [COUNT]` | Reprocess only the last `COUNT` matching notes (defaults to `1` when omitted). Conflicts with `--all`. |

```bash
thoth reprocess
thoth reprocess --last 3
thoth reprocess --full --all
```

## `thoth config`

- If no `config.toml` exists yet: launches the first-time **Express / Custom** setup wizard.
- If `config.toml` already exists: launches the **modular auto-saving config menu** where you can edit Vault, LLM, Whisper, Languages, Speaker Name, or re-run full setup.

## `thoth update`

Checks GitHub Releases (using redirect resolution without hitting GitHub REST API rate limits) and replaces the binary in place.

| Flag | Description |
| --- | --- |
| `--check` | Only check whether a newer release is available without installing. |

## `thoth uninstall`

Opens the interactive uninstaller to selectively remove the binary, downloaded tools/models, `PATH`/OS integration, config file, and (optionally, disabled by default) vault data.
