[English](README.md) | 简体中文

# Sonora — Windows 高解析纯音本地音乐播放器

![Rust](https://img.shields.io/badge/Rust-2021-d97706)
![Tauri v2](https://img.shields.io/badge/Tauri-v2-2563eb)
![WASAPI Exclusive](https://img.shields.io/badge/Audio-WASAPI%20Exclusive-16a34a)
![Zero-npm Frontend](https://img.shields.io/badge/Frontend-Zero%20npm-0f766e)
![License: MIT](https://img.shields.io/badge/License-MIT-f59e0b)

一款基于 **Rust + Tauri v2** 与**零 npm 原生前端**打造的轻量高解析本地音乐播放器。专注于 Windows **WASAPI 独占 Bit-Perfect 直通播放**、原生 **DSD** 解调、Roon 风格 **Signal Path** 信号链路诊断与离线声学智能推荐——告别 Electron 的臃肿开销。

---

## 核心特性

- **纯 Rust 高解析音频内核**
  - **WASAPI 独占 Bit-Perfect 输出**：支持 **Push**（100ms 硬件环形大缓冲，抗抖动推荐）与 **Event**（硬件事件驱动低延迟）双传输模式，以及 **100% 硬件音量直通锁**。
  - **原生 DSD64 / DSD128 / DSD256 解调**：内置 Sigma-Delta 解调引擎（`src-tauri/src/audio/dsd.rs`）。
  - **全格式无损解码**：基于 `symphonia` 支持 FLAC、WAV、ALAC、AAC、MP3、OGG 等格式，并可选通过外部无损解码器支持 APE / TTA / TAK。
  - **无锁 SPSC 环形缓冲 + 高精度重采样**：基于 `rubato` 与无锁缓冲确保 24-bit/96kHz+ 高码率播放零爆音断流。
- **发烧友级视觉与信号链路**
  - **Roon 风格阶梯式 Signal Path 诊断面板**：逐级展示源文件、解码、重采样到终端设备的完整路径。
  - **60fps Hi-DPI 实时频谱仪与双声道 VU 表**：基于 `rustfft` 实时渲染。
  - **封面动态环境光取色**：纯本地 Canvas 分析专辑主副色调，随切歌平滑过渡。
  - **全屏沉浸大歌词视界与 CUE 分轨**：支持双语/多时间标签 LRC 歌词，CUE 文件自动侦测 UTF-8 / GBK 编码。
- **零 npm 原生前端与系统集成**
  - 仅 18 个原生 ES Modules 与 CSS 样式文件，零构建工具、零 `node_modules`。
  - 原生支持 Windows **SMTC** 系统媒体控制、托盘驻留、暗房/美术馆双主题、文件拖放即播与收紧后的 WebView2 CSP 安全策略。
- **离线声学智能与 Spotify 歌单镜像**
  - 离线提取曲库 BPM、能量、动态范围与频谱明亮度，驱动**智能随机**与**私人 DJ** 无限电台。
  - 可选接入任意 OpenAI 兼容接口润色 DJ 导赏词（不配置时 100% 离线运行）。
  - 可选通过 **Spotify OAuth 或 Exportify CSV** 匹配并生成本地无损镜像歌单。

---

## 界面预览

### 专辑画廊与悬浮播控台
![Sonora 专辑画廊](docs/screenshots/gallery-dark.png)

### Signal Path 信号链路与实时频谱仪
![Sonora Signal Path](docs/screenshots/signal-path.png)

### 全屏沉浸大歌词视界
![Sonora 沉浸大歌词视界](docs/screenshots/immersive-lyrics.png)

---

## 项目结构

```text
sonora-player/
├── frontend/                   # 零 npm 原生 ES Modules + CSS 前端
│   ├── index.html
│   ├── js/
│   │   ├── api.js              # Tauri IPC 封装与本地封面自定义协议
│   │   ├── color-extract.js    # 专辑封面动态环境光取色
│   │   ├── main.js             # 应用框架、导航与事件绑定
│   │   └── views/              # 画廊、沉浸歌词、队列、信号链路、DJ、Spotify
│   └── styles/                 # 设计令牌与模块化样式表
├── src-tauri/
│   ├── Cargo.toml
│   ├── tauri.conf.json         # 窗口配置与收紧后的 CSP 策略
│   └── src/
│       ├── audio/              # WASAPI 独占、DSD、Symphonia 解码、环形缓冲、FFT
│       ├── intelligence/       # 声学智能随机与私人 DJ 编排
│       ├── library/            # SQLite 曲库、扫描器、CUE 与 LRC 解析
│       ├── spotify/            # OAuth 回调与本地无损曲目匹配
│       └── system/             # Windows SMTC 与系统托盘集成
├── scripts/
│   └── generate_demo_tracks.py # 一键生成免版权 24-bit/96kHz WAV + CUE + LRC
└── .github/workflows/          # Windows CI 测试与 tag 自动发布工作流
```

---

## 快速开始

### 环境要求

- Windows 10 / 11 (x64) 及 Microsoft Edge WebView2 Runtime
- Rust 工具链（`rustup` stable，MSVC 目标）
- Python 3（可选，仅用于生成免版权试音文件）

### 运行单元测试

```powershell
cargo test --manifest-path src-tauri/Cargo.toml
```

### 编译 Release 可执行文件

```powershell
cargo build --release --manifest-path src-tauri/Cargo.toml
```

编译产物位于 `src-tauri/target/release/sonora-player.exe`。

### 生成免版权试音母带

零版权顾虑一键生成 3 秒 24-bit / 96 kHz 立体声和弦试音轨及配套 `.cue`、双语 `.lrc`：

```powershell
python scripts/generate_demo_tracks.py
```

输出目录为 `sample_test_tracks/generated_demo/`（已被 `.gitignore` 忽略，不进入仓库）。

---

## 可选的外部无损格式测试

APE / TTA / TAK 外部样本测试在未提供文件时会自动安全跳过。如需本地验证，可将环境变量 `SONORA_TEST_AUDIO_DIR` 指向包含 `sample.ape`、`sample.tta` 和/或 `sample.tak` 的目录后执行 `cargo test`。

---

## 开源许可与致谢

- 本项目源码基于 [MIT License](LICENSE) 开源。
- 音频解码使用了 [`symphonia`](https://github.com/pdeljanov/Symphonia)（MPL-2.0 文件级弱著佐权许可，与 MIT 主仓兼容），同时感谢 `tauri`、`lofty`、`rubato`、`rustfft`、`rusqlite` 等优秀上游生态。
