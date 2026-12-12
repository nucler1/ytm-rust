# YouTube Music

A fast, lightweight native desktop client for YouTube Music written in Rust (`v0.4.2`), built with `eframe` / `egui`, `rodio`, and `tokio`.

This is a fork of https://github.com/grapedjuice/ytm-rs
---

## Features

### Browsing, Discovery & Personal Mixes
- **Home, Explore & Library** — Browse quick picks, new releases, moods & genres, liked songs, playlists, albums, artists, uploads, podcasts, and offline downloads.
- **Daily Mix 1–3 & Monthly Mix** — Locally generated artist-clustered Daily Mixes and monthly top-listened mixes with dedicated mix pages, Play, Shuffle, Add to queue, Refresh, and playlist export (`.csv`, `.m3u`, `.txt`).
- **Command Palette (`Ctrl+K` / `Cmd+K`)** — Jump to pages, playlists, settings sections, search queries, and quick actions from anywhere in the app.
- **Search & Find in List** — Global search (`Ctrl+F`) plus in-list filtering (`Ctrl+Shift+F`) and sorting across playlists, library tabs, and grids.

### Audio Engine & DSP
- **Gapless Playback & Crossfade** — Smooth track transitions with configurable crossfade duration, optional crossfade on skip, volume normalization, logarithmic volume scaling, pause fade, and silence skipping.
- **10-Band Equalizer (`32 Hz – 16 kHz`)** — Built-in presets, custom saved EQ loadouts, **per-song custom EQ**, **per-output-device EQ & volume profiles**, anti-clipping gain compensation, live output peak meter, and **AutoEQ / EqualizerAPO `.txt` import**.
- **Playback Effects** — Independent playback speed and pitch preservation, semitone transpose, room reverb, stereo controls, **8D Audio auto-pan**, **Night Mode** soft dynamic compression, and **Micro-fade** on play/skip.
- **Playback Guards & Timers** — **A–B section loop**, **Sleep timer** (15m / 30m / 60m / end of track), **Track start/end trims**, **Volume safe-guard cap**, **Pomodoro focus timer**, and **Scheduled auto-play alarm** with 30s fade-in.

### Lyrics, Music Videos & Song Recognition
- **Synced & Karaoke Lyrics** — Word-by-word synced lyrics via Better Lyrics / Unison with translation, romanization, and per-song timing offsets.
- **Floating Lyrics Strip** — Minimal transparent always-on-top synced lyrics overlay (auto-hides when paused or in Game Mode).
- **Music Videos & SponsorBlock** — In-app H.264 music video playback (`openh264`), Ambient Light backdrop, and automatic skipping of non-music video segments via SponsorBlock.
- **Recognize Song** — Shazam-compatible audio fingerprinting to identify playing audio.

### Queue, Offline Downloads & Library Tools
- **Offline Downloads** — Download songs and playlists for offline playback with embedded metadata and cover art (`.m4a` / `.opus`).
- **Queue Management** — Drag-and-drop reordering, **Queue duplicate remover**, **Smart artist shuffle** (spaces out same-artist tracks), **Freshness filter (24h)**, and **Saved queue snapshots** (up to 20 local snapshots).
- **Filtering & Organization** — Blocked artists & title-keyword auto-skip, audio bookmarks, custom playlist covers, Spotify playlist transfer (**Transfer from Spotify**), and local `.zip` backup & restore.

### Casting, Social & Desktop Integration
- **Listen Together (Jam)** — Shared real-time listening rooms with host queue and playback sync.
- **Local Network Casting** — Stream audio to **AirPlay 2** and **Chromecast** speakers.
- **Scrobbling & Rich Presence** — **Last.fm**, **ListenBrainz**, and **Discord Rich Presence**.
- **Streamer & Hardware Tools** — **OBS / Streamer Now-Playing** file export (`obs/now_playing.txt`, JSON, cover art), Stream Deck / WebSocket remote control, OS media controls (SMTC / MPRIS / Now Playing), and customizable system-wide hotkeys.
- **Windows & Desktop UX** — Automatic Light/Dark theme matching, Mix & match theme customization, Mini player (standard and pill modes), custom app icon & system tray support, taskbar playback progress, Windows 11 **WidBar** widget integration, **Auto-pause** on headphone disconnect / Windows lock (plus optional auto-resume on unlock), **Auto-duck** during microphone / voice calls, **Game Mode** low-resource pause, and local **Recap** listening statistics with PNG export.

### Localization
UI translations are built into `locales/` across **21 languages**:
`ar`, `de-DE`, `en-US`, `es-ES`, `fr-FR`, `hi-IN`, `id-ID`, `it-IT`, `ja-JP`, `ko-KR`, `nl-NL`, `pl-PL`, `pt-BR`, `pt-PT`, `ru-RU`, `th-TH`, `tr-TR`, `uk-UA`, `vi-VN`, `zh-CN`, `zh-TW`.

See [TRANSLATING.md](TRANSLATING.md) to contribute or test translations.

---

## Keyboard Shortcuts

| Action | Default Shortcut |
| --- | --- |
| Play / Pause | `Space` |
| Next / Previous song | `Ctrl + → / ←` |
| Volume up / down | `Ctrl + ↑ / ↓` |
| Seek | `← / →` |
| Command palette | `Ctrl + K` |
| Search | `Ctrl + F` |
| Find in list | `Ctrl + Shift + F` |
| Lyrics & Now Playing | `L` |
| Queue | `Q` |
| Full screen | `F` / `F11` |
| Video fill | `Z` |
| Mini player on / off | `Ctrl + M` |
| Back / Forward | `Alt + ← / →` (or mouse side buttons) |
| Refresh page | `F5` / `Ctrl + R` |
| Zoom in / out / reset | `Ctrl + + / −` · `Ctrl + 0` |
| Quick Like | `Ctrl + G` *(customizable in Settings)* |
| Dislike & Skip | `Ctrl + H` *(customizable in Settings)* |
| Leave view / dialog | `Esc` |

Global system-wide shortcuts can also be configured in **Settings › Keyboard shortcuts**.

---

## Building from Source

### Prerequisites
- [Rust](https://rustup.rs/) (Edition 2024 toolchain)
- Optional: `nasm` (speeds up building `openh264` from source)
- On Linux: GTK 3, D-Bus, and OpenSSL build dependencies if not using a packaged environment (`OPENSSL_NO_VENDOR` can link system OpenSSL)

### Commands

```bash
# Type-check all targets
cargo check --all-targets

# Lint with Clippy
cargo clippy --all-targets

# Run tests
cargo test

# Build optimized release binary
cargo build --release
```

---

## Documentation & Policies
- [Privacy](PRIVACY.md) — Details every external service contacted and confirms zero telemetry or analytics.
- [Security](SECURITY.md) — Supported versions and responsible vulnerability reporting.
- [Translating](TRANSLATING.md) — Guide for contributing Fluent (`.ftl`) translations.
- [License](LICENSE) — Licensed under the GNU General Public License v3.0 (`GPL-3.0-only`).
