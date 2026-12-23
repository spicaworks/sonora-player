English | [简体中文](README.zh-CN.md)

# Sonora — High-Resolution Local Music Player for Windows

![Rust](https://img.shields.io/badge/Rust-2021-d97706)
![Tauri v2](https://img.shields.io/badge/Tauri-v2-2563eb)
![WASAPI Exclusive](https://img.shields.io/badge/Audio-WASAPI%20Exclusive-16a34a)
![Zero-npm Frontend](https://img.shields.io/badge/Frontend-Zero%20npm-0f766e)
![License: MIT](https://img.shields.io/badge/License-MIT-f59e0b)

A lightweight, audiophile-grade local Hi-Res music player built with **Rust + Tauri v2** and a **zero-npm vanilla ES Modules** frontend. Designed for bit-perfect Windows **WASAPI Exclusive** playback, native **DSD** demodulation, Roon-style **Signal Path** inspection, and offline acoustic intelligence — without Electron bloat.

---

## Highlights

- **Pure Rust Hi-Res Audio Core**
  - **WASAPI Exclusive Bit-Perfect output** with dual delivery modes (**Push** 100 ms hardware ring buffer and **Event** hardware-driven low latency) plus a **100% hardware volume pass-through lock**.
  - **Native DSD64 / DSD128 / DSD256** Sigma-Delta demodulation (`src-tauri/src/audio/dsd.rs`).
  - **Lossless multi-format decoding** via `symphonia` (FLAC, WAV, ALAC, AAC, MP3, OGG, and more), with optional external lossless decoder support for APE / TTA / TAK.
  - **Lock-free SPSC ring buffer** and high-precision resampling (`rubato`) to prevent glitches during high-rate 24-bit/96kHz+ playback.
- **Audiophile Visuals & Signal Path**
  - **Roon-style Signal Path popover** inspecting every stage from source file to DAC endpoint.
  - **60 fps Hi-DPI Spectrum Analyzer & Dual-Channel VU Meter** powered by `rustfft`.
  - **Dynamic album ambient lighting** extracted locally via Canvas color analysis (`color-extract.js`).
  - **Full-screen immersive lyrics view** with bilingual / multi-timestamp LRC support and **CUE sheet splitting** (automatic UTF-8 / GBK encoding detection).
- **Zero-npm Vanilla Frontend & Native Windows Integration**
  - 18 native ES Modules and CSS stylesheets — zero bundler, zero `node_modules`.
  - Native Windows **SMTC** media controls, system tray residency, dark/gallery dual themes, drag-and-drop playback, and hardened WebView2 CSP.
- **Offline Acoustic Intelligence & Spotify Mirroring**
  - Local acoustic fingerprinting (BPM, energy, dynamic range, spectral brightness) powering **Smart Shuffle** and **Private DJ** continuous radio.
  - Optional OpenAI-compatible endpoint support for polishing DJ commentary (runs fully offline when unconfigured).
  - Optional **Spotify OAuth / Exportify CSV** matching to mirror playlists into your local lossless library.

---

## Screenshots

### Album Gallery & Floating Dock
![Sonora Album Gallery](docs/screenshots/gallery-dark.png)

### Signal Path & Real-Time Spectrum Analyzer
![Sonora Signal Path](docs/screenshots/signal-path.png)

### Immersive Lyrics View
![Sonora Immersive Lyrics](docs/screenshots/immersive-lyrics.png)

---

## Architecture

```text
sonora-player/
├── frontend/                   # Zero-npm vanilla ES Modules + CSS UI
│   ├── index.html
│   ├── js/
│   │   ├── api.js              # Tauri IPC wrapper & custom cover protocol URLs
│   │   ├── color-extract.js    # Dynamic ambient color extraction
│   │   ├── main.js             # App shell, navigation & event wiring
│   │   └── views/              # Gallery, immersive lyrics, queue, signal path, DJ, Spotify
│   └── styles/                 # Design tokens & modular CSS sheets
├── src-tauri/
│   ├── Cargo.toml
│   ├── tauri.conf.json         # Window config & hardened CSP policy
│   └── src/
│       ├── audio/              # WASAPI Exclusive, DSD, Symphonia decoder, SPSC ring buffer, FFT
│       ├── intelligence/       # Acoustic Smart Shuffle & Private DJ curation
│       ├── library/            # SQLite catalog, scanner, CUE parser & LRC lyrics
│       ├── spotify/            # OAuth callback & local lossless track matcher
│       └── system/             # Windows SMTC & system tray integration
├── scripts/
│   └── generate_demo_tracks.py # Generate royalty-free 24-bit/96kHz WAV + CUE + LRC demo
└── .github/workflows/          # Windows CI tests & tagged Release packaging
```

---

## Getting Started

### Prerequisites

- Windows 10 / 11 (x64) with Microsoft Edge WebView2 Runtime
- Rust toolchain (`rustup` stable, MSVC target)
- Python 3 (optional, only for generating royalty-free demo audio)

### Run Tests

```powershell
cargo test --manifest-path src-tauri/Cargo.toml
```

### Build Release Binary

```powershell
cargo build --release --manifest-path src-tauri/Cargo.toml
```

The standalone executable will be produced at `src-tauri/target/release/sonora-player.exe`.

### Generate Royalty-Free Demo Tracks

Create a 3-second 24-bit / 96 kHz stereo chord test master (plus `.cue` and bilingual `.lrc`) locally with zero copyrighted media:

```powershell
python scripts/generate_demo_tracks.py
```

Files are generated under `sample_test_tracks/generated_demo/` (ignored by Git).

---

## Optional External Lossless Tests

Integration tests for APE / TTA / TAK formats gracefully skip when no external sample files are provided. To test with your own local samples, set `SONORA_TEST_AUDIO_DIR` to a directory containing `sample.ape`, `sample.tta`, and/or `sample.tak`, then run `cargo test`.

---

## License & Acknowledgments

- Project source code is licensed under the [MIT License](LICENSE).
- Audio decoding relies on [`symphonia`](https://github.com/pdeljanov/Symphonia) (MPL-2.0, file-level copyleft, compatible with MIT applications), along with `tauri`, `lofty`, `rubato`, `rustfft`, and `rusqlite`.
