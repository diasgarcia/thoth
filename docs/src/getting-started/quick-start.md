# Quick Start

Once `thoth` is installed and configured via `thoth config`, you can drive your workflow either from the **Interactive Control Center** or from the **command line**.

## Option 1: Interactive Control Center

Launch the TUI by running:

```bash
thoth ui
```

On Windows, you can also double-click `thoth.exe` (or open **thoth** from the Start Menu). Running `thoth` with no arguments opens the Control Center automatically.

From the Control Center you can:
- **Start a live recording** with an on-screen timer and stop it with a single keystroke.
- **Process pending recordings** from the queue (or delete unwanted ones).
- **Import an external audio file** by pasting or dragging its path.
- **Reprocess existing vault notes** with a different LLM or from archived `.ogg` audio.
- **Inspect status & metrics**, tweak settings, check for updates, or uninstall.

Press `Esc` on any screen to go back safely.

## Option 2: CLI Workflow

### Record a Call in the Background

```bash
# Start recording microphone + system audio (optional title hint)
thoth start api-alignment

# Check recording state and pending queue anytime
thoth status

# Stop recording cleanly and move it to the pending queue
thoth stop
```

If you omit the name (`thoth start`), the LLM generates a descriptive title automatically when the recording is processed.

### Transcribe and Summarize

```bash
# Process all queued recordings
thoth process

# Or process only the most recent recording
thoth process --last

# Non-interactive audio retention flags
thoth process --keep-audio     # Archive compressed .ogg in <vault>/.audio/
thoth process --delete-audio   # Delete raw WAVs after generating Markdown
```

### Import an Existing Audio File

```bash
# Import a call recording (.m4a, .mp3, .ogg, .wav, .mp4, etc.)
thoth import ./call-recording.m4a

# Import a solo voice memo attributed to your speaker name
thoth import ./voice-memo.m4a --solo --name "weekly-ideas"
```

### Open the Result in Obsidian

Point Obsidian to your configured vault directory (default: `~/Documents/thoth-vault`). Each processed session creates a dated folder containing:
- `raw.md` — chronological speaker-tagged transcript (`[Your Name]` and `[Call]`).
- `YYYY-MM-DD - <Title>.md` — structured summary with YAML frontmatter, tags, action items, and validated `[[wikilinks]]`.
