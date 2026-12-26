# @diasgarcia/thoth

Local-first call recorder, GPU transcriber (`whisper.cpp` + Silero VAD), and Obsidian knowledge synthesizer powered by **Ollama** or OpenAI-compatible APIs.

## Quick Start

Run directly with `npx` (launches the interactive setup wizard and Control Center):

```bash
npx @diasgarcia/thoth
```

Or install globally:

```bash
npm install -g @diasgarcia/thoth
thoth ui
```

## Supported Platforms

Prebuilt native Rust binaries are delivered automatically via OS-specific optional dependencies (zero compilation required):

| Platform | Package |
| --- | --- |
| Windows (`x86_64`) | `@diasgarcia/thoth-win32-x64` |
| Linux (`x86_64`) | `@diasgarcia/thoth-linux-x64` |
| macOS Apple Silicon (`arm64`, experimental) | `@diasgarcia/thoth-darwin-arm64` |

## Documentation & Source

- **Documentation:** https://diasgarcia.github.io/thoth/
- **GitHub Repository:** https://github.com/diasgarcia/thoth
- **License:** GNU AGPL-3.0
