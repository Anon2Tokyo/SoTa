<div align="center">

# SoTa

**An ultra-lightweight terminal client for SodaMusic (汽水音乐), written in Rust.**

[![Rust](https://img.shields.io/badge/Rust-2021-orange?logo=rust)](https://www.rust-lang.org/)
[![Platform](https://img.shields.io/badge/Platform-Windows-0078D6?logo=windows)](https://github.com/Anon2Tokyo/SoTa)
[![License: MIT](https://img.shields.io/badge/License-MIT-green.svg)](./LICENSE)

English | [简体中文](./README_ZH.md)

</div>

---

## Features

- **Minimal Footprint** — ~10–30 MB RAM during playback (compared to ~480 MB+ for the official Electron client), single ~4.4 MB release binary.
- **HTTP Range Streaming & Read-Ahead** — Plays encrypted M4A/FLAC streams on the fly via 512 KB HTTP Range chunks with background read-ahead prefetching (capped at 3 MB RAM cache).
- **Pure Rust Decryption & Audio Pipeline** — In-process CENC AES-128-CTR decryption (`aes`/`ctr`), container demuxing & decoding (`symphonia`), and WASAPI playback (`rodio`).
- **Full Core Workflow** — Search tracks, personalized radio feed with auto-refill, user playlists, synced lyrics, play modes (Order / Repeat One / Shuffle), favorites, and background track download.
- **QR Code & Cookie Auth** — Terminal QR code login with an on-demand browser verification bridge for `2046` human verification, plus manual Cookie input.
- **Live Telemetry** — Real-time process WorkingSet / Private memory display in the header.

## Prerequisites

- **Windows 10 / 11**
- **Rust** (1.75+) & **Cargo** (only needed if building from source)
- **Node.js** (18+) — invoked transiently only when signing API requests (0 MB resident memory during playback)
- **Local SodaMusic signing module** — either keep the official SodaMusic desktop client installed (does **not** need to run; auto-detected via Registry), **or** run `.\scripts\setup-signer.cmd` to extract only the ~7 MB signing files (`bdms.node` + `metasecml.dll`) into `runtime/`. No proprietary binaries are bundled in this repository.

## Quick Start

### Option 1: Prebuilt Binary (Recommended)

Download `SoTa-windows-x64.zip` from [GitHub Releases](https://github.com/Anon2Tokyo/SoTa/releases), extract it, and run:

```powershell
# Optional: extract minimal ~7 MB runtime/ if SodaMusic is not installed (or to uninstall it afterward)
.\scripts\setup-signer.cmd

.\sota.exe
```

### Option 2: Build from Source

```powershell
git clone https://github.com/Anon2Tokyo/SoTa.git
cd SoTa
cargo build --release
.\target\release\sota.exe
```

Optional CLI smoke test:

```powershell
.\target\release\sota.exe --smoke-test "Beautiful World"
```

## Keybindings

| Key | Action |
| --- | --- |
| `/` | Search tracks (`Enter` to submit, `Esc` to cancel) |
| `f` | Start / refresh personalized radio feed |
| `Tab` | Switch between Track List and Playlists |
| `j` / `k` or `↑` / `↓` | Move selection |
| `Enter` | Play selected track / open selected playlist |
| `Space` | Play / Pause |
| `←` / `→` | Seek -5s / +5s |
| `n` / `p` | Next / Previous track |
| `m` | Cycle play mode (Order / Repeat One / Shuffle) |
| `+` / `-` | Volume up / down |
| `s` | Toggle favorite (like / unlike) |
| `d` | Download current track to `downloads/` |
| `L` | QR code login |
| `c` | Set Cookie manually |
| `r` | Refresh account & playlists |
| `q` | Quit |

## Configuration

SoTa automatically creates `sota.json` in the working directory on first launch (never commit this file).

| Field / Env | Description |
| --- | --- |
| `cookie` / `SODA_COOKIE` | Account session cookie (populated automatically after QR login) |
| `bdms_path` / `QISHUI_BDMS_PATH` | Optional custom path to local `bdms.node` (auto-detected by default) |
| `volume` | Persisted playback volume (`0.0` – `1.5`) |

## Architecture

```text
sota.exe (Rust)
├── TUI (ratatui + crossterm) ── Live lyrics, playlists, RAM monitor
├── API & Auth (reqwest + tokio) ── Spawns bridge/bdms-signer.mjs on demand
├── Stream Engine (RangeReader + Read-Ahead) ── 512 KB chunks, 3 MB LRU cap
└── Audio Engine (AES-128-CTR + Symphonia + Rodio) ── On-the-fly decrypt & decode
```

## Disclaimer

This project is an independent, non-commercial study client for personal use. It does **not** distribute any proprietary ByteDance/SodaMusic binaries or bypass any paywalls, DRM restrictions, or human verification checks. Please respect the copyright of music creators and the Terms of Service of SodaMusic.

## License

Licensed under the [MIT License](./LICENSE).
