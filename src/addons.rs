//! Modular power-user addons: AutoEQ .txt import, per-device EQ/volume profiles,
//! per-song audio bookmarks, OBS now-playing export, Windows Game Mode detection,
//! scheduled alarm with fade-in, settings backup/restore (.zip), and Recap PNG export.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// Standard 10-band equalizer center frequencies (Hz) matching `crate::audio::eq`.
const EQ_BANDS_HZ: [f32; 10] = [32.0, 64.0, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0];

// -----------------------------------------------------------------------------
// 1. AutoEQ / EqualizerAPO .txt parser
// -----------------------------------------------------------------------------

/// Parse an AutoEQ or EqualizerAPO `.txt` file (Parametric `Filter N: ON PK Fc ... Gain ...`
/// or `GraphicEQ: <hz> <db>; ...`) into 10-band gains clamped to `-12.0..=12.0` dB.
fn parse_eq_num(s: &str) -> Option<f32> {
    let cleaned = s.trim()
        .trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == ';')
        .replace(',', ".");
    cleaned.parse::<f32>().ok().filter(|v| v.is_finite())
}

pub fn parse_autoeq_txt(text: &str) -> Option<[f32; 10]> {
    let mut points: Vec<(f32, f32)> = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("GraphicEQ:") {
            for pair in rest.split(';') {
                let mut it = pair.split_whitespace();
                if let (Some(f_s), Some(g_s)) = (it.next(), it.next())
                    && let (Some(hz), Some(db)) = (parse_eq_num(f_s), parse_eq_num(g_s))
                    && hz > 0.0
                {
                    points.push((hz, db));
                }
            }
            continue;
        }
        // Parametric filter line: "Filter 1: ON PK Fc 105 Hz Gain -2.3 dB Q 0.70"
        if line.starts_with("Filter") && line.contains(" ON ") {
            let tokens: Vec<&str> = line.split_whitespace().collect();
            let mut fc: Option<f32> = None;
            let mut gain: Option<f32> = None;
            for w in tokens.windows(2) {
                if w[0].eq_ignore_ascii_case("Fc") {
                    fc = parse_eq_num(w[1]);
                } else if w[0].eq_ignore_ascii_case("Gain") {
                    gain = parse_eq_num(w[1]);
                }
            }
            if let (Some(hz), Some(db)) = (fc, gain)
                && hz > 0.0
            {
                points.push((hz, db));
            }
        }
    }
    if points.is_empty() {
        return None;
    }
    let mut gains = [0.0f32; 10];
    for (i, &band_hz) in EQ_BANDS_HZ.iter().enumerate() {
        let log_b = band_hz.log2();
        let mut num = 0.0f32;
        let mut den = 0.0f32;
        for &(hz, db) in &points {
            let dist = (hz.log2() - log_b).abs();
            // Gaussian weighting in octave space (~0.65 octave radius).
            if dist <= 1.5 {
                let w = (-dist * dist / 0.35).exp();
                num += db * w;
                den += w;
            }
        }
        if den > 0.001 {
            gains[i] = (num / den).clamp(-12.0, 12.0);
        }
    }
    Some(gains)
}

// -----------------------------------------------------------------------------
// 2. Per-Output-Device EQ & Volume Memory
// -----------------------------------------------------------------------------

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct DeviceProfile {
    pub volume: f32,
    pub eq_on: bool,
    pub eq_gains: [f32; 10],
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct DeviceProfiles {
    pub profiles: HashMap<String, DeviceProfile>,
}

impl DeviceProfiles {
    fn path(data_dir: &Path) -> PathBuf {
        data_dir.join("device_profiles.json")
    }

    pub fn load(data_dir: &Path) -> Self {
        read_capped_json(&Self::path(data_dir))
    }

    pub fn save(&self, data_dir: &Path) {
        if let Ok(bytes) = serde_json::to_vec_pretty(self) {
            let _ = write_atomic(&Self::path(data_dir), &bytes);
        }
    }
}

// -----------------------------------------------------------------------------
// 3. Per-Song Audio Bookmarks
// -----------------------------------------------------------------------------

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Bookmark {
    pub label: String,
    pub pos_ms: u64,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Bookmarks {
    pub by_song: HashMap<String, Vec<Bookmark>>,
}

impl Bookmarks {
    fn path(data_dir: &Path) -> PathBuf {
        data_dir.join("bookmarks.json")
    }

    pub fn load(data_dir: &Path) -> Self {
        read_capped_json(&Self::path(data_dir))
    }

    pub fn save(&self, data_dir: &Path) {
        if let Ok(bytes) = serde_json::to_vec(self) {
            let _ = write_atomic(&Self::path(data_dir), &bytes);
        }
    }

    pub fn add(&mut self, video_id: &str, label: String, pos_ms: u64, data_dir: &Path) {
        if video_id.is_empty() {
            return;
        }
        let list = self.by_song.entry(video_id.to_owned()).or_default();
        if list.len() >= 20 {
            list.remove(0);
        }
        list.push(Bookmark { label, pos_ms });
        list.sort_by_key(|b| b.pos_ms);
        self.save(data_dir);
    }

    pub fn remove(&mut self, video_id: &str, idx: usize, data_dir: &Path) {
        if let Some(list) = self.by_song.get_mut(video_id)
            && idx < list.len()
        {
            list.remove(idx);
            if list.is_empty() {
                self.by_song.remove(video_id);
            }
            self.save(data_dir);
        }
    }
}

// -----------------------------------------------------------------------------
// 4. OBS / Streamer Now-Playing File Export
// -----------------------------------------------------------------------------

pub fn obs_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("obs")
}

/// Write `now_playing.txt` (`Title — Artist`) into `<data_dir>/obs/` for OBS / Streamlabs.
pub fn write_obs_now_playing(data_dir: &Path, title: &str, artist: &str, playing: bool) {
    let dir = obs_dir(data_dir);
    let _ = std::fs::create_dir_all(&dir);
    let text = if !playing || title.is_empty() {
        String::new()
    } else if artist.is_empty() {
        title.to_owned()
    } else {
        format!("{title} — {artist}")
    };
    let _ = write_atomic(&dir.join("now_playing.txt"), text.as_bytes());
}

// -----------------------------------------------------------------------------
// 5. Windows Game Mode (Fullscreen App Detection)
// -----------------------------------------------------------------------------

/// Returns `true` if another application currently occupies the full monitor bounds
/// (typical of fullscreen DirectX/Vulkan games or fullscreen video).
#[cfg(windows)]
pub fn is_fullscreen_other_app() -> bool {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
    use windows::Win32::UI::WindowsAndMessaging::{GetDesktopWindow, GetForegroundWindow, GetShellWindow, GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindowVisible};
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() || fg == GetDesktopWindow() || fg == GetShellWindow() || !IsWindowVisible(fg).as_bool() || IsIconic(fg).as_bool() {
            return false;
        }
        let mut fg_pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut fg_pid));
        if fg_pid == std::process::id() {
            return false;
        }
        let mut wr = RECT::default();
        if GetWindowRect(fg, &mut wr).is_err() {
            return false;
        }
        let mon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(mon, &mut mi).as_bool() {
            return false;
        }
        let mr = mi.rcMonitor;
        mr.right > mr.left && mr.bottom > mr.top && wr.left <= mr.left && wr.top <= mr.top && wr.right >= mr.right && wr.bottom >= mr.bottom
    }
}

#[cfg(not(windows))]
pub fn is_fullscreen_other_app() -> bool {
    false
}

// -----------------------------------------------------------------------------
// 6. Backup & Restore All Settings (.zip)
// -----------------------------------------------------------------------------

const BACKUP_FILES: &[&str] = &[
    "listening_stats.json",
    "song_eq.json",
    "bookmarks.json",
    "device_profiles.json",
    "track_trims.json",
    "play_history.json",
    "song_tags.json",
    "artist_eq.json",
    "playlist_profiles.json",
    "blocked_filters.json",
    "app_icon",
    "app_icon_names.json",
    "spotify_sync.json",
    "queue_snapshots.json",
];

const BACKUP_DIRS: &[&str] = &["playlist_covers", "custom_icons"];

pub fn export_backup_zip(data_dir: &Path, dst_zip: &Path) -> anyhow::Result<usize> {
    let file = std::fs::File::create(dst_zip)?;
    let mut zip = zip::ZipWriter::new(file);
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let mut count = 0usize;
    for &name in BACKUP_FILES {
        let src = data_dir.join(name);
        if let Ok(bytes) = std::fs::read(&src) {
            zip.start_file(name, opts)?;
            zip.write_all(&bytes)?;
            count += 1;
        }
    }
    const MAX_EXPORT_ENTRY: u64 = 16 * 1024 * 1024;
    for &dir_name in BACKUP_DIRS {
        let dir = data_dir.join(dir_name);
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for entry in rd.flatten() {
                let p = entry.path();
                if p.is_file()
                    && entry.metadata().is_ok_and(|m| m.len() <= MAX_EXPORT_ENTRY)
                    && let Some(fname) = p.file_name().and_then(|n| n.to_str())
                    && let Ok(bytes) = std::fs::read(&p)
                {
                    zip.start_file(format!("{dir_name}/{fname}"), opts)?;
                    zip.write_all(&bytes)?;
                    count += 1;
                }
            }
        }
    }
    zip.finish()?;
    Ok(count)
}

pub fn import_backup_zip(src_zip: &Path, data_dir: &Path) -> anyhow::Result<usize> {
    let file = std::fs::File::open(src_zip)?;
    let mut archive = zip::ZipArchive::new(file)?;
    let _ = std::fs::create_dir_all(data_dir);
    let mut count = 0usize;
    for i in 0..archive.len() {
        let entry = archive.by_index(i)?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name()?.replace('\\', "/");
        // Reject path traversal, drive letters, or unexpected paths.
        if name.contains("..") || name.contains(':') || name.starts_with('/') {
            continue;
        }
        let allowed = BACKUP_FILES.contains(&name.as_str())
            || BACKUP_DIRS.iter().any(|d| name.starts_with(&format!("{d}/")) && name.matches('/').count() == 1);
        if !allowed {
            continue;
        }
        let mut buf = Vec::new();
        // Bound each restored file to 16 MiB.
        const MAX_ENTRY: usize = 16 * 1024 * 1024;
        entry.take(MAX_ENTRY as u64 + 1).read_to_end(&mut buf)?;
        if buf.len() > MAX_ENTRY {
            continue;
        }
        // Reject corrupted JSON files so a broken archive cannot wipe existing user data.
        if name.ends_with(".json") && serde_json::from_slice::<serde_json::Value>(&buf).is_err() {
            continue;
        }
        let dst = data_dir.join(&name);
        if let Some(parent) = dst.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        write_atomic(&dst, &buf)?;
        count += 1;
    }
    Ok(count)
}

// -----------------------------------------------------------------------------
// 7. Export Local Recap Summary Card (.png)
// -----------------------------------------------------------------------------

/// Render a clean 800x440 visual Recap PNG showing the 24-hour listening clock
/// and top-track share bars, saved to `dst`.
pub fn export_recap_png(dst: &Path, stats: &crate::stats::Stats) -> anyhow::Result<()> {
    let (w, h) = (800u32, 440u32);
    let mut img = image::RgbaImage::new(w, h);
    // Dark vertical gradient backdrop.
    for y in 0..h {
        let t = y as f32 / h as f32;
        let r = (18.0 + t * 10.0) as u8;
        let g = (18.0 + t * 8.0) as u8;
        let b = (24.0 + t * 16.0) as u8;
        for x in 0..w {
            img.put_pixel(x, y, image::Rgba([r, g, b, 255]));
        }
    }
    let fill_rect = |im: &mut image::RgbaImage, x0: u32, y0: u32, rw: u32, rh: u32, col: [u8; 4]| {
        for y in y0..(y0 + rh).min(h) {
            for x in x0..(x0 + rw).min(w) {
                im.put_pixel(x, y, image::Rgba(col));
            }
        }
    };
    // Accent header bar.
    fill_rect(&mut img, 40, 36, 720, 6, [255, 68, 92, 255]);
    // 24-hour activity histogram card.
    fill_rect(&mut img, 40, 66, 720, 150, [30, 31, 40, 255]);
    let max_hr = stats.hourly_secs.iter().copied().max().unwrap_or(1).max(1);
    for (hr, &secs) in stats.hourly_secs.iter().enumerate() {
        let bar_h = ((secs as f32 / max_hr as f32) * 110.0).round().clamp(4.0, 110.0) as u32;
        let bx = 56 + (hr as u32) * 29;
        fill_rect(&mut img, bx, 198 - bar_h, 20, bar_h, [255, 68, 92, 255]);
    }
    // Top 5 tracks horizontal share bars.
    fill_rect(&mut img, 40, 236, 720, 170, [30, 31, 40, 255]);
    let top = stats.top_tracks(5);
    let max_t = top.first().map_or(1, |t| t.3.max(1));
    for (i, &(_, _, _, secs)) in top.iter().enumerate() {
        let frac = (secs as f32 / max_t as f32).clamp(0.05, 1.0);
        let by = 256 + (i as u32) * 28;
        fill_rect(&mut img, 60, by, 680, 16, [44, 46, 58, 255]);
        fill_rect(&mut img, 60, by, (680.0 * frac) as u32, 16, [255, 68, 92, 255]);
    }
    img.save(dst)?;
    Ok(())
}

fn read_capped_json<T: serde::de::DeserializeOwned + Default>(path: &Path) -> T {
    const MAX_ADDON_JSON_BYTES: u64 = 16 * 1024 * 1024;
    if std::fs::metadata(path).is_ok_and(|m| m.len() > MAX_ADDON_JSON_BYTES) {
        return T::default();
    }
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut tmp_os = path.as_os_str().to_os_string();
    tmp_os.push(".tmp");
    let tmp = PathBuf::from(tmp_os);
    if std::fs::write(&tmp, bytes).is_ok() && std::fs::rename(&tmp, path).is_ok() {
        return Ok(());
    }
    let _ = std::fs::remove_file(&tmp);
    std::fs::write(path, bytes)
}


// -----------------------------------------------------------------------------
// 8. Per-Song Start / End Trim (Skip Intro / Outro)
// -----------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct TrackTrim {
    pub start_ms: Option<u64>,
    pub end_ms: Option<u64>,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct TrackTrims {
    pub by_song: HashMap<String, TrackTrim>,
}

impl TrackTrims {
    fn path(data_dir: &Path) -> PathBuf {
        data_dir.join("track_trims.json")
    }

    pub fn load(data_dir: &Path) -> Self {
        read_capped_json(&Self::path(data_dir))
    }

    pub fn save(&self, data_dir: &Path) {
        if let Ok(bytes) = serde_json::to_vec(self) {
            let _ = write_atomic(&Self::path(data_dir), &bytes);
        }
    }

    pub fn set_start(&mut self, video_id: &str, ms: u64, data_dir: &Path) {
        if video_id.is_empty() {
            return;
        }
        let e = self.by_song.entry(video_id.to_owned()).or_default();
        e.start_ms = Some(ms);
        if e.end_ms.is_some_and(|end| end <= ms.saturating_add(1000)) {
            e.end_ms = None;
        }
        self.save(data_dir);
    }

    pub fn set_end(&mut self, video_id: &str, ms: u64, data_dir: &Path) -> bool {
        if video_id.is_empty() {
            return false;
        }
        let start = self.by_song.get(video_id).and_then(|e| e.start_ms).unwrap_or(0);
        if ms <= start.saturating_add(1000) {
            return false;
        }
        let e = self.by_song.entry(video_id.to_owned()).or_default();
        e.end_ms = Some(ms);
        self.save(data_dir);
        true
    }

    pub fn clear(&mut self, video_id: &str, data_dir: &Path) {
        if self.by_song.remove(video_id).is_some() {
            self.save(data_dir);
        }
    }
}

// -----------------------------------------------------------------------------
// 9. Playback History Timeline (Last 100 Tracks)
// -----------------------------------------------------------------------------

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct HistoryEntry {
    pub track: crate::model::Track,
    pub played_at_secs: u64,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct PlayHistory {
    pub entries: Vec<HistoryEntry>,
}

impl PlayHistory {
    fn path(data_dir: &Path) -> PathBuf {
        data_dir.join("play_history.json")
    }

    pub fn load(data_dir: &Path) -> Self {
        read_capped_json(&Self::path(data_dir))
    }

    pub fn save(&self, data_dir: &Path) {
        if let Ok(bytes) = serde_json::to_vec(self) {
            let _ = write_atomic(&Self::path(data_dir), &bytes);
        }
    }

    pub fn push(&mut self, track: crate::model::Track, data_dir: &Path) {
        if self.entries.first().is_some_and(|e| e.track.id == track.id) {
            return;
        }
        let now_s = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        self.entries.insert(0, HistoryEntry { track, played_at_secs: now_s });
        self.entries.truncate(100);
        self.save(data_dir);
    }

    pub fn clear(&mut self, data_dir: &Path) {
        self.entries.clear();
        let _ = std::fs::remove_file(Self::path(data_dir));
    }
}

// -----------------------------------------------------------------------------
// 10. Personal Song Mood Tags (#gym, #chill, #coding, ...)
// -----------------------------------------------------------------------------

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct SongTags {
    pub by_song: HashMap<String, Vec<String>>,
    #[serde(default)]
    pub tracks: HashMap<String, crate::model::Track>,
}

impl SongTags {
    fn path(data_dir: &Path) -> PathBuf {
        data_dir.join("song_tags.json")
    }

    pub fn load(data_dir: &Path) -> Self {
        read_capped_json(&Self::path(data_dir))
    }

    pub fn save(&self, data_dir: &Path) {
        if let Ok(bytes) = serde_json::to_vec(self) {
            let _ = write_atomic(&Self::path(data_dir), &bytes);
        }
    }

    pub fn add(&mut self, video_id: &str, raw_tag: &str, data_dir: &Path) {
        let cleaned = raw_tag.trim().trim_start_matches('#').trim();
        if video_id.is_empty() || cleaned.is_empty() {
            return;
        }
        let tag = format!("#{}", cleaned.chars().take(24).collect::<String>());
        let list = self.by_song.entry(video_id.to_owned()).or_default();
        if !list.iter().any(|t| t.eq_ignore_ascii_case(&tag)) && list.len() < 12 {
            list.push(tag);
            self.save(data_dir);
        }
    }

    pub fn add_with_track(&mut self, track: &crate::model::Track, raw_tag: &str, data_dir: &Path) {
        self.add(&track.id, raw_tag, data_dir);
        if !track.id.is_empty() && self.by_song.contains_key(&track.id) {
            self.tracks.insert(track.id.clone(), track.clone());
            self.save(data_dir);
        }
    }

    pub fn tracks_for_tag(&self, tag: &str) -> Vec<crate::model::Track> {
        let mut out = Vec::new();
        for (id, tags) in &self.by_song {
            if tags.iter().any(|t| t.eq_ignore_ascii_case(tag))
                && let Some(tr) = self.tracks.get(id)
            {
                out.push(tr.clone());
            }
        }
        out
    }

    pub fn remove(&mut self, video_id: &str, idx: usize, data_dir: &Path) {
        if let Some(list) = self.by_song.get_mut(video_id)
            && idx < list.len()
        {
            list.remove(idx);
            if list.is_empty() {
                self.by_song.remove(video_id);
                self.tracks.remove(video_id);
            }
            self.save(data_dir);
        }
    }
}

// -----------------------------------------------------------------------------
// 11. Per-Artist Default EQ Profiles
// -----------------------------------------------------------------------------

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct ArtistEqProfiles {
    pub by_artist: HashMap<String, [f32; 10]>,
}

impl ArtistEqProfiles {
    fn path(data_dir: &Path) -> PathBuf {
        data_dir.join("artist_eq.json")
    }

    pub fn load(data_dir: &Path) -> Self {
        read_capped_json(&Self::path(data_dir))
    }

    pub fn save(&self, data_dir: &Path) {
        if let Ok(bytes) = serde_json::to_vec(self) {
            let _ = write_atomic(&Self::path(data_dir), &bytes);
        }
    }

    pub fn get(&self, artist: &str) -> Option<[f32; 10]> {
        let key = artist.trim().to_lowercase();
        (!key.is_empty()).then(|| self.by_artist.get(&key).copied()).flatten()
    }

    pub fn set(&mut self, artist: &str, gains: [f32; 10], data_dir: &Path) {
        let key = artist.trim().to_lowercase();
        if !key.is_empty() {
            self.by_artist.insert(key, gains);
            self.save(data_dir);
        }
    }

    pub fn remove(&mut self, artist: &str, data_dir: &Path) {
        let key = artist.trim().to_lowercase();
        if self.by_artist.remove(&key).is_some() {
            self.save(data_dir);
        }
    }
}

// -----------------------------------------------------------------------------
// 12. Pomodoro / Focus Timer & Scheduled Daily Alarm
// -----------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PomodoroPhase {
    Off,
    Work,
    Break,
}

#[derive(Clone, Debug)]
pub struct Pomodoro {
    pub phase: PomodoroPhase,
    pub work_mins: u32,
    pub break_mins: u32,
    pub ends_at: Option<std::time::Instant>,
}

impl Default for Pomodoro {
    fn default() -> Self {
        Self { phase: PomodoroPhase::Off, work_mins: 25, break_mins: 5, ends_at: None }
    }
}

impl Pomodoro {
    pub fn start_work(&mut self) {
        self.phase = PomodoroPhase::Work;
        self.ends_at = Some(std::time::Instant::now() + std::time::Duration::from_secs(u64::from(self.work_mins) * 60));
    }

    pub fn start_break(&mut self) {
        self.phase = PomodoroPhase::Break;
        self.ends_at = Some(std::time::Instant::now() + std::time::Duration::from_secs(u64::from(self.break_mins) * 60));
    }

    pub fn stop(&mut self) {
        self.phase = PomodoroPhase::Off;
        self.ends_at = None;
    }

    pub fn remaining_secs(&self) -> u64 {
        self.ends_at.map_or(0, |at| at.saturating_duration_since(std::time::Instant::now()).as_secs())
    }
}

#[derive(Clone, Debug)]
pub struct AlarmState {
    pub enabled: bool,
    pub hour: u8,
    pub minute: u8,
    pub last_fired_day: u32,
    pub fade_start: Option<(std::time::Instant, f32)>,
}

impl Default for AlarmState {
    fn default() -> Self {
        Self { enabled: false, hour: 7, minute: 30, last_fired_day: 0, fade_start: None }
    }
}

/// Returns `(local_day_index, hour, minute)` from Windows `GetLocalTime` (UTC fallback elsewhere).
pub fn local_day_hour_min() -> (u32, u8, u8) {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct SystemTimeWin {
            year: u16,
            month: u16,
            day_of_week: u16,
            day: u16,
            hour: u16,
            minute: u16,
            second: u16,
            millis: u16,
        }
        unsafe extern "system" {
            fn GetLocalTime(lp_system_time: *mut SystemTimeWin);
        }
        let mut st = SystemTimeWin { year: 1970, month: 1, day_of_week: 0, day: 1, hour: 0, minute: 0, second: 0, millis: 0 };
        unsafe { GetLocalTime(&mut st) };
        let y = i64::from(st.year) - if st.month <= 2 { 1 } else { 0 };
        let era = if y >= 0 { y } else { y - 399 } / 400;
        let yoe = (y - era * 400) as u64;
        let m = u64::from(st.month);
        let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + u64::from(st.day).saturating_sub(1);
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        let days = (era * 146097 + doe as i64 - 719468).max(0) as u32;
        (days, (st.hour as u8).min(23), (st.minute as u8).min(59))
    }
    #[cfg(not(windows))]
    {
        let now_s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        ((now_s / 86_400) as u32, ((now_s / 3_600) % 24) as u8, ((now_s / 60) % 60) as u8)
    }
}

// -----------------------------------------------------------------------------
// 13. Export Playlist to .csv / .m3u / .txt & Drag-and-Drop .url Parser
// -----------------------------------------------------------------------------

pub fn export_playlist_file(path: &Path, title: &str, tracks: &[crate::model::Track]) -> anyhow::Result<usize> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("txt").to_ascii_lowercase();
    let mut out = String::new();
    match ext.as_str() {
        "csv" => {
            out.push('\u{FEFF}');
            out.push_str("Title,Artist,Album,DurationSec,URL\n");
            for t in tracks {
                let esc = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
                let album = t.album.as_ref().map_or("", |a| a.name.as_str());
                let dur = t.duration.unwrap_or(0);
                out.push_str(&format!(
                    "{},{},{},{},https://music.youtube.com/watch?v={}\n",
                    esc(&t.title),
                    esc(&t.artist_line()),
                    esc(album),
                    dur,
                    t.id
                ));
            }
        }
        "m3u" | "m3u8" => {
            let clean = |s: &str| s.replace(['\r', '\n'], " ");
            out.push_str("#EXTM3U\n");
            out.push_str(&format!("#PLAYLIST:{}\n", clean(title)));
            for t in tracks {
                let dur = t.duration.unwrap_or(0);
                out.push_str(&format!(
                    "#EXTINF:{dur},{} - {}\nhttps://music.youtube.com/watch?v={}\n",
                    clean(&t.artist_line()),
                    clean(&t.title),
                    t.id
                ));
            }
        }
        _ => {
            out.push_str(&format!("{title} ({} tracks)\n\n", tracks.len()));
            for (i, t) in tracks.iter().enumerate() {
                out.push_str(&format!("{}. {} — {} (https://music.youtube.com/watch?v={})\n", i + 1, t.title, t.artist_line(), t.id));
            }
        }
    }
    write_atomic(path, out.as_bytes())?;
    Ok(tracks.len())
}

/// Extract a URL from a Windows `.url` Internet Shortcut file dropped onto the window.
pub fn extract_url_from_shortcut(path: &Path) -> Option<String> {
    if !path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("url")) {
        return None;
    }
    let mut buf = Vec::new();
    std::fs::File::open(path).ok()?.take(64 * 1024).read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    for line in text.lines() {
        let trimmed = line.trim().trim_start_matches('\u{FEFF}');
        if trimmed.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("URL=")) {
            let rest = &trimmed[4..];
            let u = rest.trim();
            if !u.is_empty() {
                return Some(u.to_owned());
            }
        }
    }
    None
}

// -----------------------------------------------------------------------------
// 14. OBS JSON + Cover Art Export
// -----------------------------------------------------------------------------

pub fn write_obs_json(data_dir: &Path, video_id: &str, title: &str, artist: &str, pos_ms: u64, dur_ms: u64, playing: bool) {
    let dir = obs_dir(data_dir);
    let _ = std::fs::create_dir_all(&dir);
    let payload = serde_json::json!({
        "video_id": video_id,
        "title": title,
        "artist": artist,
        "position_ms": pos_ms,
        "duration_ms": dur_ms,
        "playing": playing,
    });
    if let Ok(bytes) = serde_json::to_vec_pretty(&payload) {
        let _ = write_atomic(&dir.join("now_playing.json"), &bytes);
    }
}

pub fn sync_obs_cover(data_dir: &Path, video_id: &str) {
    if video_id.is_empty() {
        return;
    }
    let dir = obs_dir(data_dir);
    let _ = std::fs::create_dir_all(&dir);
    for ext in ["jpg", "png", "webp"] {
        let _ = std::fs::remove_file(dir.join(format!("cover.{ext}")));
    }
    for sub in ["art", "covers", "cache"] {
        for ext in ["jpg", "png", "webp"] {
            let cand = data_dir.join(sub).join(format!("{video_id}.{ext}"));
            if let Ok(bytes) = std::fs::read(&cand) {
                let _ = write_atomic(&dir.join(format!("cover.{ext}")), &bytes);
                return;
            }
        }
    }
}

// -----------------------------------------------------------------------------
// 15. Per-Playlist Default EQ & Audio Preset
// -----------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct PlaylistProfile {
    pub eq_on: bool,
    pub eq_gains: [f32; 10],
    pub speed: f32,
    pub transpose: i32,
    pub reverb: u8,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct PlaylistProfiles {
    pub by_playlist: HashMap<String, PlaylistProfile>,
}

impl PlaylistProfiles {
    fn path(data_dir: &Path) -> PathBuf {
        data_dir.join("playlist_profiles.json")
    }

    pub fn load(data_dir: &Path) -> Self {
        read_capped_json(&Self::path(data_dir))
    }

    pub fn save(&self, data_dir: &Path) {
        if let Ok(bytes) = serde_json::to_vec(self) {
            let _ = write_atomic(&Self::path(data_dir), &bytes);
        }
    }

    pub fn get(&self, id: &str) -> Option<PlaylistProfile> {
        self.by_playlist.get(id).copied()
    }

    pub fn set(&mut self, id: &str, profile: PlaylistProfile, data_dir: &Path) {
        if !id.is_empty() {
            self.by_playlist.insert(id.to_owned(), profile);
            self.save(data_dir);
        }
    }

    pub fn remove(&mut self, id: &str, data_dir: &Path) {
        if self.by_playlist.remove(id).is_some() {
            self.save(data_dir);
        }
    }
}

// -----------------------------------------------------------------------------
// 16. Blocked Artists & Title Keywords Auto-Skip
// -----------------------------------------------------------------------------

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct BlockedFilters {
    #[serde(default)]
    pub artists: Vec<String>,
    #[serde(default)]
    pub keywords: Vec<String>,
}

impl BlockedFilters {
    fn path(data_dir: &Path) -> PathBuf {
        data_dir.join("blocked_filters.json")
    }

    pub fn load(data_dir: &Path) -> Self {
        read_capped_json(&Self::path(data_dir))
    }

    pub fn save(&self, data_dir: &Path) {
        if let Ok(bytes) = serde_json::to_vec(self) {
            let _ = write_atomic(&Self::path(data_dir), &bytes);
        }
    }

    pub fn add_artist(&mut self, raw: &str, data_dir: &Path) {
        let s = raw.trim();
        if !s.is_empty() && !self.artists.iter().any(|a| a.eq_ignore_ascii_case(s)) && self.artists.len() < 100 {
            self.artists.push(s.to_owned());
            self.save(data_dir);
        }
    }

    pub fn add_keyword(&mut self, raw: &str, data_dir: &Path) {
        let s = raw.trim();
        if !s.is_empty() && !self.keywords.iter().any(|k| k.eq_ignore_ascii_case(s)) && self.keywords.len() < 100 {
            self.keywords.push(s.to_owned());
            self.save(data_dir);
        }
    }

    pub fn remove_artist(&mut self, idx: usize, data_dir: &Path) {
        if idx < self.artists.len() {
            self.artists.remove(idx);
            self.save(data_dir);
        }
    }

    pub fn remove_keyword(&mut self, idx: usize, data_dir: &Path) {
        if idx < self.keywords.len() {
            self.keywords.remove(idx);
            self.save(data_dir);
        }
    }

    pub fn matches(&self, title: &str, artist_line: &str) -> bool {
        if self.artists.is_empty() && self.keywords.is_empty() {
            return false;
        }
        let a_low = artist_line.to_lowercase();
        if self.artists.iter().any(|a| !a.is_empty() && a_low.contains(&a.to_lowercase())) {
            return true;
        }
        let t_low = title.to_lowercase();
        self.keywords.iter().any(|k| !k.is_empty() && t_low.contains(&k.to_lowercase()))
    }
}

// -----------------------------------------------------------------------------
// 17. Playlist Health Check (Duplicates & Missing Duration)
// -----------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default)]
pub struct PlaylistHealth {
    pub total: usize,
    pub exact_dupes: usize,
    pub similar_dupes: usize,
    pub missing_duration: usize,
}

pub fn check_playlist_health(tracks: &[crate::model::Track]) -> PlaylistHealth {
    let mut seen_ids = std::collections::HashSet::new();
    let mut seen_names = std::collections::HashSet::new();
    let mut h = PlaylistHealth { total: tracks.len(), ..Default::default() };
    for t in tracks {
        if !seen_ids.insert(t.id.as_str()) {
            h.exact_dupes += 1;
        } else {
            let key = format!("{}|{}", t.title.trim().to_lowercase(), t.artist_line().trim().to_lowercase());
            if !seen_names.insert(key) {
                h.similar_dupes += 1;
            }
        }
        if t.duration.unwrap_or(0) == 0 {
            h.missing_duration += 1;
        }
    }
    h
}

// -----------------------------------------------------------------------------
// 18. Windows Auto-Duck on Active Microphone / Voice Call
// -----------------------------------------------------------------------------

/// Lightweight background WASAPI microphone monitor.
///
/// Running WASAPI on a dedicated low-frequency background thread (reusing a single
/// `IMMDeviceEnumerator` COM instance) avoids waking `eframe`/OpenGL while hidden
/// (keeping background RAM at ~0.5–2.5 MB) and avoids per-second COM heap churn while open.
/// Only wakes the UI when the active-microphone state actually changes.
#[cfg(windows)]
pub fn poll_microphone_in_use(ctx: &eframe::egui::Context, enabled: bool, playing: bool) -> bool {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Mutex, OnceLock};

    static WANTED: AtomicBool = AtomicBool::new(false);
    static ACTIVE: AtomicBool = AtomicBool::new(false);
    static STARTED: OnceLock<()> = OnceLock::new();
    static CTX_SLOT: OnceLock<Mutex<Option<eframe::egui::Context>>> = OnceLock::new();

    let want = enabled && playing;
    WANTED.store(want, Ordering::Relaxed);
    if !want {
        ACTIVE.store(false, Ordering::Relaxed);
        return false;
    }

    if let Some(mut guard) = CTX_SLOT.get_or_init(|| Mutex::new(None)).try_lock().ok()
        && guard.is_none()
    {
        *guard = Some(ctx.clone());
    }

    STARTED.get_or_init(|| {
        let _ = std::thread::Builder::new().name("wasapi-mic-watch".into()).stack_size(512 * 1024).spawn(|| {
            use windows::Win32::Foundation::CloseHandle;
            use windows::Win32::Media::Audio::{
                AudioSessionStateActive, DEVICE_STATE_ACTIVE, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator, eCapture,
            };
            use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
            use windows::Win32::System::Threading::{GetCurrentProcessId, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
            use windows::core::{GUID, Interface, PWSTR};

            const CLSID_MMDEVICE_ENUMERATOR: GUID = GUID::from_u128(0xBCDE0395_E52F_467C_8E3D_C457_9291_692E);

            fn is_ignored_capture_pid(pid: u32) -> bool {
                let Ok(handle) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else {
                    // Elevated process (e.g. Admin Discord/game): do NOT ignore it.
                    return false;
                };
                let mut buf = [0u16; 512];
                let mut len = buf.len() as u32;
                let ok = unsafe { QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len) }.is_ok();
                unsafe {
                    let _ = CloseHandle(handle);
                }
                if !ok || len == 0 {
                    return false;
                }
                let path = String::from_utf16_lossy(&buf[..len as usize]).to_ascii_lowercase();
                let name = path.rsplit(['\\', '/']).next().unwrap_or(&path);
                matches!(
                    name,
                    "youtube-music.exe"
                        | "youtube_music.exe"
                        | "youtube music.exe"
                        | "ytm-rs.exe"
                        | "audiodg.exe"
                        | "nvcontainer.exe"
                        | "speechruntime.exe"
                        | "voiceaccess.exe"
                        | "searchhost.exe"
                        | "searchapp.exe"
                )
            }

            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            let my_pid = unsafe { GetCurrentProcessId() };
            let mut enumerator: Option<IMMDeviceEnumerator> = None;
            let mut last_pid: Option<u32> = None;

            loop {
                if !WANTED.load(Ordering::Relaxed) {
                    if ACTIVE.swap(false, Ordering::Relaxed) {
                        last_pid = None;
                    }
                    // Release COM enumerator while auto-duck is idle/off.
                    enumerator = None;
                    std::thread::sleep(std::time::Duration::from_secs(3));
                    continue;
                }

                if enumerator.is_none() {
                    enumerator = unsafe { CoCreateInstance(&CLSID_MMDEVICE_ENUMERATOR, None, CLSCTX_ALL) }.ok();
                }

                let mut active_pid: Option<u32> = None;
                if let Some(ref enumr) = enumerator
                    && let Ok(collection) = (unsafe { enumr.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE) })
                {
                    let dev_count = unsafe { collection.GetCount() }.unwrap_or(0);
                    'devices: for i in 0..dev_count {
                        let Ok(device) = (unsafe { collection.Item(i) }) else { continue };
                        let Ok(mgr): windows::core::Result<IAudioSessionManager2> = (unsafe { device.Activate(CLSCTX_ALL, None) }) else {
                            continue;
                        };
                        let Ok(sessions) = (unsafe { mgr.GetSessionEnumerator() }) else { continue };
                        let sess_count = unsafe { sessions.GetCount() }.unwrap_or(0);
                        for j in 0..sess_count {
                            let Ok(ctrl) = (unsafe { sessions.GetSession(j) }) else { continue };
                            if unsafe { ctrl.GetState() }.ok() != Some(AudioSessionStateActive) {
                                continue;
                            }
                            let pid = ctrl
                                .cast::<IAudioSessionControl2>()
                                .ok()
                                .and_then(|c2| unsafe { c2.GetProcessId() }.ok())
                                .unwrap_or(0);
                            if pid == my_pid {
                                continue;
                            }
                            if pid != 0 && is_ignored_capture_pid(pid) {
                                continue;
                            }
                            active_pid = Some(pid);
                            break 'devices;
                        }
                    }
                }

                if last_pid != active_pid {
                    match active_pid {
                        Some(pid) => log::info!("auto-duck: active WASAPI microphone capture detected (pid={pid})"),
                        None => log::info!("auto-duck: microphone capture ended"),
                    }
                    last_pid = active_pid;
                }

                let now_active = active_pid.is_some();
                let prev = ACTIVE.swap(now_active, Ordering::Relaxed);
                if prev != now_active
                    && let Some(guard) = CTX_SLOT.get().and_then(|m| m.lock().ok())
                    && let Some(ref c) = *guard
                {
                    c.request_repaint();
                }

                let sleep_secs = if crate::is_window_hidden() { 4 } else { 2 };
                std::thread::sleep(std::time::Duration::from_secs(sleep_secs));
            }
        });
    });

    ACTIVE.load(Ordering::Relaxed)
}

#[cfg(not(windows))]
pub fn poll_microphone_in_use(_ctx: &eframe::egui::Context, _enabled: bool, _playing: bool) -> bool {
    false
}

// 19. Spotify-Style Daily Mixes (1-3) & Monthly Mix
// -----------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct PersonalMix {
    pub key: String,
    pub title: String,
    pub badge: String,
    pub subtitle: String,
    pub accent_rgb: [u8; 3],
    pub tracks: Vec<crate::model::Track>,
}

/// Returns `(year, month_1_to_12, day_index)` in local time on Windows (UTC fallback elsewhere).
pub fn local_year_month_day() -> (u16, u8, u32) {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct SystemTimeWin {
            year: u16,
            month: u16,
            day_of_week: u16,
            day: u16,
            hour: u16,
            minute: u16,
            second: u16,
            millis: u16,
        }
        unsafe extern "system" {
            fn GetLocalTime(lp_system_time: *mut SystemTimeWin);
        }
        let mut st = SystemTimeWin { year: 2026, month: 1, day_of_week: 0, day: 1, hour: 0, minute: 0, second: 0, millis: 0 };
        unsafe { GetLocalTime(&mut st) };
        let y = i64::from(st.year) - if st.month <= 2 { 1 } else { 0 };
        let era = if y >= 0 { y } else { y - 399 } / 400;
        let yoe = (y - era * 400) as u64;
        let m = u64::from(st.month);
        let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + u64::from(st.day).saturating_sub(1);
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        let day_idx = (era * 146097 + doe as i64 - 719468).max(0) as u32;
        (st.year, (st.month as u8).clamp(1, 12), day_idx)
    }
    #[cfg(not(windows))]
    {
        let (day_idx, _, _) = local_day_hour_min();
        let z = i64::from(day_idx) + 719468;
        let era = if z >= 0 { z } else { z - 146096 } / 146097;
        let doe = (z - era * 146097) as u64;
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
        let y = yoe as i64 + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = (y + i64::from(m <= 2)).max(1970) as u16;
        (year, (m as u8).clamp(1, 12), day_idx)
    }
}

fn month_name(m: u8) -> &'static str {
    match m {
        1 => "January",
        2 => "February",
        3 => "March",
        4 => "April",
        5 => "May",
        6 => "June",
        7 => "July",
        8 => "August",
        9 => "September",
        10 => "October",
        11 => "November",
        _ => "December",
    }
}

fn det_hash(seed: u64, id: &str) -> u64 {
    let mut h = seed ^ 0x9E37_79B9_7F4A_7C15;
    for b in id.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
        h ^= h >> 31;
    }
    h
}

fn mix_subtitle(tracks: &[crate::model::Track]) -> String {
    let mut names: Vec<String> = Vec::new();
    for t in tracks {
        if let Some(a) = t.artists.first() {
            let n = a.name.trim();
            if !n.is_empty() && !names.iter().any(|x| x.eq_ignore_ascii_case(n)) {
                names.push(n.to_owned());
                if names.len() == 3 {
                    break;
                }
            }
        }
    }
    if names.is_empty() {
        "Personalized mix from your listening".to_owned()
    } else if names.len() == 1 {
        format!("{} and more", names[0])
    } else {
        format!("{} and more", names.join(", "))
    }
}

/// Build Spotify-style **Daily Mix 1–3** (grouped by artist clusters, rotated daily)
/// and **Monthly Mix** (top listened & recent tracks for the current month).
pub fn generate_personal_mixes(
    pool: &[crate::model::Track],
    stats: &crate::stats::Stats,
    history: &PlayHistory,
    reroll_salt: u64,
) -> Vec<PersonalMix> {
    // Deduplicate track pool by video id.
    let mut seen = std::collections::HashSet::new();
    let mut unique: Vec<crate::model::Track> = Vec::new();
    for t in pool {
        if !t.id.is_empty() && seen.insert(t.id.clone()) {
            unique.push(t.clone());
        }
    }
    if unique.len() < 3 {
        return Vec::new();
    }
    let (year, month, day_idx) = local_year_month_day();
    let daily_seed = u64::from(day_idx).wrapping_mul(0x517C_C1B7_2722_0A95) ^ reroll_salt;
    let monthly_seed = (u64::from(year) * 16 + u64::from(month)).wrapping_mul(0x94D0_49BB_1331_11EB) ^ reroll_salt;

    // Group tracks by primary artist to build cohesive Daily Mix clusters.
    let mut by_artist: HashMap<String, Vec<crate::model::Track>> = HashMap::new();
    for t in &unique {
        let key = t
            .artists
            .first()
            .map_or_else(|| "various".to_owned(), |a| a.name.trim().to_lowercase());
        by_artist.entry(key).or_default().push(t.clone());
    }
    let mut artists: Vec<(String, Vec<crate::model::Track>, u64)> = by_artist
        .into_iter()
        .map(|(k, mut list)| {
            let weight: u64 = list
                .iter()
                .map(|t| stats.tracks.get(&t.id).map_or(1, |s| s.plays * 10 + s.secs / 30 + 2))
                .sum();
            list.sort_by_key(|t| det_hash(daily_seed, &t.id));
            (k, list, weight)
        })
        .collect();
    // Sort artists by listening affinity with gentle daily tie-breaking.
    artists.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| det_hash(daily_seed, &a.0).cmp(&det_hash(daily_seed, &b.0))));

    // Distribute artists round-robin across up to 3 Daily Mixes so each mix has its own vibe.
    let mix_count = if unique.len() >= 18 { 3 } else if unique.len() >= 10 { 2 } else { 1 };
    let mut buckets: Vec<Vec<crate::model::Track>> = vec![Vec::new(); mix_count];
    for (idx, (_, list, _)) in artists.into_iter().enumerate() {
        let target = idx % mix_count;
        buckets[target].extend(list);
    }
    // Keep Daily Mix 1, 2, and 3 distinct: track already-assigned song IDs across buckets.
    let mut used_in_daily: std::collections::HashSet<String> = std::collections::HashSet::new();
    for b in &buckets {
        for t in b {
            used_in_daily.insert(t.id.clone());
        }
    }
    let mut shuffled_all = unique.clone();
    shuffled_all.sort_by_key(|t| det_hash(daily_seed.wrapping_add(7), &t.id));
    for (bi, b) in buckets.iter_mut().enumerate() {
        b.sort_by_key(|t| det_hash(daily_seed.wrapping_add(bi as u64 * 31), &t.id));
        // First top up from tracks not yet in any Daily Mix, then fallback only if pool is tiny.
        if b.len() < 12 {
            for t in &shuffled_all {
                if !used_in_daily.contains(&t.id) && !b.iter().any(|x| x.id == t.id) {
                    used_in_daily.insert(t.id.clone());
                    b.push(t.clone());
                    if b.len() >= 15 {
                        break;
                    }
                }
            }
        }
        if b.len() < 8 {
            for t in &shuffled_all {
                if !b.iter().any(|x| x.id == t.id) {
                    b.push(t.clone());
                    if b.len() >= 12 {
                        break;
                    }
                }
            }
        }
        b.truncate(25);
    }

    let daily_palettes: [[u8; 3]; 3] = [
        [30, 215, 96],   // Emerald green (Daily Mix 1)
        [255, 94, 98],   // Coral sunset (Daily Mix 2)
        [56, 189, 248],  // Sky cyan (Daily Mix 3)
    ];

    let mut out = Vec::new();
    for (i, tracks) in buckets.into_iter().enumerate() {
        if tracks.is_empty() {
            continue;
        }
        let n = i + 1;
        out.push(PersonalMix {
            key: format!("daily-{n}"),
            title: format!("Daily Mix {n}"),
            badge: format!("DAILY MIX 0{n}"),
            subtitle: mix_subtitle(&tracks),
            accent_rgb: daily_palettes[i % daily_palettes.len()],
            tracks,
        });
    }

    // Monthly Mix ("December Mix"): rank by plays/time + 30-day recency.
    let now_s = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let mut recent_ids: HashMap<&str, u64> = HashMap::new();
    for e in &history.entries {
        if now_s.saturating_sub(e.played_at_secs) <= 30 * 86_400 {
            *recent_ids.entry(e.track.id.as_str()).or_insert(0) += 1;
        }
    }
    let score = |t: &crate::model::Track| -> u64 {
        let st = stats.tracks.get(&t.id);
        let recent_bonus = recent_ids.get(t.id.as_str()).copied().unwrap_or(0) * 50;
        let stat_score = st.map_or(0, |s| {
            let rec = if s.last_played_at > 0 && now_s.saturating_sub(s.last_played_at) <= 30 * 86_400 {
                40
            } else {
                0
            };
            s.plays * 25 + s.secs / 15 + rec
        });
        stat_score + recent_bonus
    };
    let mut monthly = unique;
    monthly.sort_by(|a, b| {
        score(b)
            .cmp(&score(a))
            .then_with(|| det_hash(monthly_seed, &a.id).cmp(&det_hash(monthly_seed, &b.id)))
    });
    // When user clicks "Refresh mix" (reroll_salt > 0), shuffle within top 60 monthly candidates so it actually refreshes!
    if reroll_salt > 0 {
        monthly.truncate(60);
        monthly.sort_by_key(|t| det_hash(monthly_seed, &t.id));
    }
    monthly.truncate(30);
    let mname = month_name(month);
    out.push(PersonalMix {
        key: "monthly".to_owned(),
        title: format!("{mname} Mix"),
        badge: "MONTHLY MIX".to_owned(),
        subtitle: String::new(),
        accent_rgb: [168, 85, 247], // Royal violet (Monthly Mix)
        tracks: monthly,
    });
    // Ensure each mix card displays a distinct lead cover art when possible, THEN compute subtitles.
    let mut used_covers: std::collections::HashSet<String> = std::collections::HashSet::new();
    for mix in &mut out {
        if let Some(pos) = mix.tracks.iter().position(|t| !t.thumbs.is_empty() && !used_covers.contains(&t.id)) {
            if pos > 0 {
                mix.tracks.swap(0, pos);
            }
            used_covers.insert(mix.tracks[0].id.clone());
        } else if let Some(first) = mix.tracks.first() {
            used_covers.insert(first.id.clone());
        }
        mix.subtitle = mix_subtitle(&mix.tracks);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_autoeq_parametric_and_graphic() {
        let para = "Preamp: -4.2 dB\nFilter 1: ON PK Fc 64 Hz Gain 4.0 dB Q 1.0\nFilter 2: ON PK Fc 1000 Hz Gain -2.0 dB Q 1.4";
        let g = parse_autoeq_txt(para).expect("parametric parsed");
        assert!(g[1] > 2.5, "64 Hz boosted");
        assert!(g[5] < -1.0, "1 kHz cut");

        let graphic = "GraphicEQ: 32 5.0; 1000 0.0; 8000 -3.0";
        let g2 = parse_autoeq_txt(graphic).expect("graphic parsed");
        assert!(g2[0] > 3.5);
        assert!(g2[8] < -2.0);
    }
}
