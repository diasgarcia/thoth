# Reprocessing Existing Notes

`thoth reprocess` lets you upgrade existing vault notes whenever you switch to a better LLM, change your summary language, or want to re-transcribe archived audio with a larger Whisper model.

## Two Modes

### 1. Re-summarize Only (Default)

Reads the existing `raw.md` transcript from each selected note folder and re-runs the LLM summarization + Obsidian template rendering.

Use this when:
- You switched LLM providers (e.g., from local `qwen2.5:7b` to `deepseek-flash` or `qwen2.5:14b`).
- You changed `summary_language`.
- You want older notes updated to the latest structured Markdown template (`Topics`, `Waiting On`, callout summary, updated `[[wikilinks]]`).

```bash
thoth reprocess            # Interactive multi-select picker
thoth reprocess --last     # Re-summarize the most recent note
thoth reprocess --last 5   # Re-summarize the 5 most recent notes
thoth reprocess --all      # Re-summarize every note in the vault
```

### 2. Full Reprocess (`--full`)

Re-decodes archived `.ogg` audio files from `<vault>/.audio/<session-id>/`, re-runs `whisper-cli` + Silero VAD to regenerate `raw.md`, and then re-runs the LLM summary.

Use this when:
- You upgraded from `ggml-large-v3-turbo-q5_0.bin` to `ggml-large-v3.bin`.
- You fixed `whisper_language` after an initial transcription.

```bash
thoth reprocess --full          # Pick from notes that have archived .ogg audio
thoth reprocess --full --last   # Full reprocess of the latest archived session
thoth reprocess --full --all    # Full reprocess of all sessions with archived audio
```

> **Note:** `--full` only matches sessions whose audio was archived (via `--keep-audio` or by choosing to keep `.ogg` when processing).

## Safety & Index Updates

When reprocessing a note:
- If the LLM generates a new title, the old summary `.md` file is replaced cleanly so you don't end up with duplicate summary files in the same session folder.
- `.thoth-index.toml` is updated with refreshed titles, tags, and note metadata.
