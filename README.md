<div align="center">
  <img src="assets/icon/icon.png" alt="YouTube Music app icon" width="96">
  <h1>YouTube Music</h1>
  <p><strong>YouTube Music in a fast, native desktop app.</strong></p>
  <p>Built in Rust with egui and rodio. No Electron, no browser wrapper, and low memory usage (~5–150 MB) while playing.</p>
  <p><em>This is a fork of <a href="https://github.com/grapedjuice/ytm-rs">grapedjuice/ytm-rs</a> (this works better and has more features).</em></p>
  <p><em>AI was used in making this project.</em></p>
</div>

## Features

### Playback & Audio

- **3-tier audio quality:** Choose High, Normal, or Low audio quality in Settings › Playback › Sound.
- **10-band equalizer & saved loadouts:** Built-in presets, per-song custom EQ, a Quick EQ popup right in the player bar, and custom saved equalizer profiles (`eq_loadouts.json`).
- **Audio DSP controls:** Loudness normalization, crossfade (including gapless/skip crossfade), playback speed/tempo control, Skip Silence, stereo balance & Bauer crossfeed, and audio output device switching.
- **Music videos & per-track Song/Video switch:** Play official music videos (with selectable quality up to 1080p, ambient light glow, fullscreen, and PiP) plus a per-track Song / Video switch that doesn't override your global Show music videos setting.
- **Playback tools:** A–B loop, sleep timer (15 / 30 / 60 min or end of track), SponsorBlock segment skipping, and automatic pause on headphones disconnect or Windows screen lock (on by default).

### Queue, Shuffle & Playlists

- **Spotify-style queue system:** Structured into Now playing → Next in queue → Next from: [Playlist], with Clear queue, drag-and-drop reordering, and automatic preservation of manually queued tracks when you click another song or jump to a playlist track.
- **Persistent smart shuffle:** Artist- and album-spread shuffle that stays enabled when clicking a new song and keeps Next in queue intact when toggling shuffle off.
- **Queue tools:** Queue duplicate remover, local Queue snapshots (save/restore/delete), and Radio / Autoplay continuation.
- **Playlist management:** Create, edit, sort, delete, and collaborate on playlists, upload local songs, customize local playlist cover images, and pin playlists to the sidebar or Home › Pinned.
- **Drag-and-drop rearranging:** Drag pinned playlists, normal playlists (sidebar & Spotify quick grid), and Home › Pinned songs/playlists left-to-right to reorder them, plus drag songs onto sidebar playlists to add them.

### Home, Layouts & Appearance

- **Two desktop layouts:** Switch between the default YouTube Music layout and the 3-pane Spotify desktop layout (rounded cards, centered search, Home quick-pick grid, and collapsible right-side Now Playing panel).
- **Home Pinned section:** Pin both songs and playlists to a dedicated Pinned shelf at the top of Home with left-to-right drag-and-drop ordering.
- **31 built-in themes + Custom Theme Mixer:** Choose from 31 presets (including Spotify, Apple Music, Material 3, Fluent, Classic, Glassy Blur, and more) and mix-and-match App UI & cards, Player bar, Now Playing & cover, Lyrics style, Background & blur, and Theme accent live without restarting.
- **Visual customization:** Dark / Light / System mode, custom or cover-sampled accent colors, animated cover-art backgrounds, Windows backdrop materials, custom fonts, UI zoom, and 15 customizable app icon slots (with drag-and-drop image replacement and renaming).
- **Mini player:** Compact always-on-top mini player / PiP mode (Ctrl+M) with hover controls and video support.

### Lyrics, Recap & Discovery

- **Synced & karaoke lyrics:** Word-by-word karaoke sweep, multi-source lyrics with customizable priority, timing offset/trim, romanization, and translation.
- **Local Recap (Settings › Recap):** Private on-PC listening tracker with KPI cards (Listening time, Total plays, Unique songs), Top 10 Songs (click-to-play), and Top 10 Artists with rank badges and progress bars.
- **Search & navigation:** Live search suggestions, in-list filter & sort, Ctrl+K command palette, top-bar Back / Forward navigation, and Alt+← / Alt+→ shortcuts.
- **Offline downloads:** Download individual songs, albums, or playlists for offline playback, with progress overlays and local folder access.

### Integrations & Desktop

- **Spotify transfer:** Sign in to Spotify and batch-import playlists (including automatic playlist cover import) and Liked Songs into YouTube Music.
- **Listen together (Jams):** Host or join synchronized listening sessions via invite links or room codes.
- **Scrobbling & Rich Presence:** Last.fm, ListenBrainz, and customizable Discord Rich Presence.
- **Windows desktop integration:** System-wide global hotkeys, Windows media controls & taskbar thumbnail buttons, system-theme tray icon, Start with Windows (in tray), WidBar taskbar media widget integration, multi-channel Google sign-in stored in Windows Credential Manager, and self-updater.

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

- This project is a fork of [grapedjuice/ytm-rs](https://github.com/grapedjuice/ytm-rs) (enhanced to work better and include significantly more features).
- **Note:** AI was used in making and developing this project.

## Contributors

- **Gemini**
- **Antigravity**

## License

YouTube Music is licensed under the GPL-3.0 License.
