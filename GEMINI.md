# YouTube Music Project Guidelines & Workflow

## Build & Release Protocol
- **Version Source of Truth:** Always inspect `Cargo.toml` (`version` on line 3) as the single source of truth for the release version. Tag and publish all releases with that exact version (e.g. tag `v<version>`).
- **Release Assets (No Portable Zip):** Do NOT release or package Portable Zip (`ytm-rs-portable-*.zip`). The release executable asset MUST be named `Youtube Music Rust <version>.exe` (e.g. `Youtube Music Rust 0.3.8.exe`).
- **Release Output Placement:** Whenever compiling release builds (`cargo build --release`), always copy the output binary `youtube-music\target\release\youtube_music.exe` to `..\YouTube Music Setup.exe` (in `C:\Users\smpm5\Desktop\Youtube music\YouTube Music Setup.exe`).
- **Disk Space Cleanup (`cargo clean`):** Always run `cargo clean` (or delete `target\`) immediately after finishing verification/builds so intermediate compilation artifacts do not accumulate and consume 6+ GB of disk space.
- **No Loose Duplicate Binaries:** Never leave loose `.exe` files in the `youtube-music\` source directory or duplicate binaries in the workspace root.

## Hard Constraints
- **RAM Cap:** Keep RAM strictly under 500 MB (idle ~50–60 MB). Avoid background polling loops, heavy runtime caches, or spawning PowerShell repeatedly.
- **Auto-Pause Default:** Keep Auto-pause on headphones disconnect / screen lock ON by default (`addon_auto_pause`).
- **Taskbar Widget:** Do NOT add a custom Win32 taskbar widget; taskbar widgets are handled via native Windows 11 WidBar (`src/widbar.rs`). Keep `widbar::early_auto_start()` at the top of `src/main.rs`.
- **Windows UX Quality:**
  - Match Windows light/dark theme.
  - Never flash console windows (`CREATE_NO_WINDOW = 0x0800_0000`).
  - Never block the egui UI thread with slow OS/shell calls.
  - Avoid `.lock().unwrap()` panics on UI/audio threads; use `.unwrap_or_else(|e| e.into_inner())`.

## Verification Workflow
After code changes, verify with:
```powershell
cd youtube-music; cargo check --all-targets; if ($?) { cargo clippy --all-targets }; if ($?) { cargo test }
```
When releasing:
```powershell
cargo build --release
Copy-Item "target\release\youtube_music.exe" "..\YouTube Music Setup.exe" -Force
cargo clean
```
