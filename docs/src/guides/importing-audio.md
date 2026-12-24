# Importing External Audio

You don't have to record a call with `thoth` to turn it into an Obsidian note. `thoth import` feeds any existing audio or video file supported by `ffmpeg` (`.m4a`, `.mp3`, `.ogg`, `.wav`, `.flac`, `.mp4`, `.mkv`, `.webm`, etc.) into the exact same Whisper + Obsidian pipeline.

## CLI Usage

```bash
# Import a meeting recording (attributed to [Call])
thoth import path/to/meeting.m4a

# Provide an explicit title hint
thoth import meeting.mp3 --name "q3-roadmap"

# Import a solo voice memo (attributed to your configured speaker_name)
thoth import voice-note.m4a --solo

# Keep a compressed .ogg copy in <vault>/.audio/ for future `thoth reprocess --full`
thoth import meeting.m4a --keep-audio
```

## Interactive Import

You can also import files directly from `thoth ui` → **Import Audio**:
- Paste a path or drag-and-drop a file into your terminal window.
- `thoth` automatically strips surrounding quotes, PowerShell's `& "..."` drag-and-drop prefix, POSIX backslash escapes (`\ `), and expands `~`.
- Choose between **Meeting / Call** (`[Call]`) and **Solo Voice Note** (`[Your Name]`), and decide whether to archive an `.ogg` copy.

## How Imported Sessions Work

1. `ffmpeg` decodes the input file into a temporary 16 kHz mono WAV.
2. `whisper-cli` + Silero VAD transcribes the audio.
3. The LLM synthesizes the Obsidian note using the same vault tag vocabulary and `[[wikilinks]]` index as recorded calls.
4. Notes are saved under `<vault>/YYYY/MM/DD/rec-.../` with both `raw.md` and `YYYY-MM-DD - <Title>.md`, so imported notes are 100% compatible with `thoth reprocess`.
