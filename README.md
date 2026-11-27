<div align="center">
  <img src="assets/icon/icon.png" alt="YouTube Music app icon" width="96">
  <h1>YouTube Music</h1>
  <p><strong>YouTube Music in a fast, native desktop app.</strong></p>
  <p>Built in Rust with egui and rodio. No Electron, no browser wrapper, and low memory usage (~190–230 MB) while playing.</p>
  <p><em>AI was used in making this project.</em></p>
</div>

## Features

- **Performance:** Lightweight, fast startup, and native UI rendering using egui and rodio audio engine.
- **Synced Karaoke Lyrics:** Word-by-word synced karaoke-style lyrics compatible with Better Lyrics sources, complete with translations, romanization, and custom timing offsets.
- **Themes:** Over 30 native themes (including Apple Music, Material 3, Fluent, and community favorites) that restyle the entire application.
- **Audio & Playback:** High-quality playback, volume normalization, pre-fetching tracks for instant skipping, local file uploads, and offline downloading of songs as tagged `.m4a` files with cover art.
- **SponsorBlock Integration:** Automatically skips non-music sections, skits, and sponsor breaks in music videos.
- **Listen Together:** Real-time room playback allowing friends to sync and listen together via a shared code.
- **Spotify Migration:** Built-in tool to import your Spotify playlists and Liked Songs into YouTube Music.
- **System Controls:** System media key controls, volume normalizer, 10-band equalizer, and Windows taskbar controls.

## Usage

| To… | Do this |
| --- | --- |
| **Sign in** | **Settings › Account › Sign in with Google.** Unlocks your feed, library, likes and history. |
| **Listen together** | Click **Listen together** in the sidebar, start a jam and share the code. |
| **Transfer from Spotify** | **Settings › General › Transfer from Spotify**, then sign in to Spotify or paste a public playlist link. |
| **Upload music** | **Library › Uploads › Upload music**, or drop MP3, M4A, FLAC, OGG or WMA files on the window. |
| **Download songs** | Open a song's menu and click **Download**. Files go to `Music\YouTube Music`. |
| **Scrobble to Last.fm** | **Settings › Connections**, click **Connect** next to Last.fm. |
| **Send listens to ListenBrainz** | In **Settings › Connections**, paste your token under ListenBrainz and click **Connect**. |
| **Change the theme** | **Settings › Appearance**, click a theme card. |
| **Shape the sound** | **Settings › Playback** has the equalizer, crossfade and volume normalization. |

## Building from source

You need the Rust toolchain and MSVC C++ build tools installed.

```powershell
cargo build --release
```

The compiled binary will be placed at `target\release\YouTube Music.exe`.

## Acknowledgements

> **Note:** AI was used in making and developing this project.

## Contributors

- **Gemini**
- **Antigravity**

## License

YouTube Music is licensed under the GPL-3.0 License.
