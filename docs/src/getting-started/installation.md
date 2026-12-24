# Installation

Prebuilt binaries for Windows, Linux, and macOS (Apple Silicon) are published on [GitHub Releases](https://github.com/diasgarcia/thoth/releases/latest) along with `SHA256SUMS.txt`.

> **Tip (`THOTH_HOME`):** On all platforms, you can set the `THOTH_HOME` environment variable before running setup to store downloaded binaries (`whisper-cli`, `ffmpeg`, portable `ollama`) and models in a custom directory instead of the default local application data folder.

## Quick Install via npm / npx

If you have Node.js 18+ installed, you can run `thoth` immediately without downloading archives manually (prebuilt native Rust binaries are delivered via OS-specific optional dependencies):

```bash
# Run immediately (launches setup wizard / Control Center)
npx @diasgarcia/thoth

# Or install globally
npm install -g @diasgarcia/thoth
thoth ui
```

## Windows (x86_64) — Standalone Archive

1. Download `thoth-v*-windows-x86_64.zip` from [GitHub Releases](https://github.com/diasgarcia/thoth/releases/latest) and extract it.
2. **Double-click `thoth.exe`** (or run `.\thoth.exe config` in PowerShell).
3. Choose **Express install** (automatic) or **Custom install** (step-by-step).

During setup on Windows, `thoth` automatically:
- Copies `thoth.exe` into `%LOCALAPPDATA%\thoth\bin` (or `%THOTH_HOME%\bin`).
- Registers the directory in your User `PATH`.
- Adds a Start Menu shortcut and an entry in Windows Installed Apps (Add/Remove Programs).
- Downloads `whisper-cli.exe` (CUDA if an NVIDIA GPU is detected, or CPU fallback), `ffmpeg.exe`, your chosen Whisper + Silero VAD models, and portable `ollama.exe` (when using local Ollama).

Once setup finishes, you can safely delete the downloaded `.zip` and temporary extraction folder.

## Linux (x86_64)

### Audio Prerequisites

Linux dual-track recording uses PipeWire (`pw-record` / `pipewire-pulse`) or PulseAudio (`parec` from `pulseaudio-utils`):

```bash
# Debian / Ubuntu
sudo apt install pulseaudio-utils

# Arch Linux
sudo pacman -S pipewire-pulse

# Fedora
sudo dnf install pipewire-utils pulseaudio-utils
```

### Install `thoth`

```bash
tar -xzf thoth-*-linux-x86_64.tar.gz
chmod +x ./thoth
./thoth config
```

Setup installs `thoth` into `~/.local/share/thoth/bin` (or `$THOTH_HOME/bin`), updates your shell profile (`~/.bashrc` / `~/.zshrc`), and downloads the required tools and models. Open a new terminal (or `source` your shell profile) and run `thoth ui`.

## macOS (Apple Silicon — Experimental)

> **Experimental:** The `macos-aarch64` build compiles and passes CI tests, but has not yet been verified on physical Mac hardware. It requires **macOS 14.2+** for CoreAudio Process Taps and is currently unsigned. If you test it, please report your experience in [issue #26](https://github.com/diasgarcia/thoth/issues/26).

```bash
tar -xzf thoth-*-macos-aarch64.tar.gz
xattr -d com.apple.quarantine ./thoth
./thoth config
```

## Verify Checksums

Every release ships a `SHA256SUMS.txt` file:

```bash
# Linux
sha256sum -c SHA256SUMS.txt --ignore-missing

# macOS
shasum -a 256 -c SHA256SUMS.txt --ignore-missing
```

```powershell
# Windows (PowerShell)
Get-FileHash .\thoth-v*-windows-x86_64.zip -Algorithm SHA256
```

## Updating `thoth`

`thoth` can update itself in place directly from GitHub Releases:

```bash
thoth update --check   # Check if a newer release is available
thoth update           # Download and replace the binary in place
```

## Building from Source

Requires Rust (Edition 2024, stable toolchain):

```bash
git clone https://github.com/diasgarcia/thoth.git
cd thoth
cargo build --release --locked
```

The compiled binary will be placed at `target/release/thoth` (or `target\release\thoth.exe` on Windows).
