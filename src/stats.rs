//! Lightweight local listening statistics stored in `<data_dir>/listening_stats.json`.
//!
//! Opt-in via Settings › Playback › Addons. Bounded to `MAX_TRACKS` entries so RAM and
//! disk footprint stay tiny.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Returns `(local_day_index, local_hour_0_to_23)` using the OS local clock on Windows
/// (falling back to UTC on other platforms) so "Today", streaks, and the 24h clock match local time.
fn local_day_and_hour() -> (u32, usize) {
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
        // SAFETY: `st` is a valid writable repr(C) SYSTEMTIME struct.
        unsafe { GetLocalTime(&mut st) };
        // Howard Hinnant's civil-from-days inverse (days since 1970-01-01).
        let y = i64::from(st.year) - if st.month <= 2 { 1 } else { 0 };
        let era = if y >= 0 { y } else { y - 399 } / 400;
        let yoe = (y - era * 400) as u64;
        let m = u64::from(st.month);
        let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + u64::from(st.day).saturating_sub(1);
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        let days = (era * 146097 + doe as i64 - 719468).max(0) as u32;
        (days, usize::from(st.hour).min(23))
    }
    #[cfg(not(windows))]
    {
        let now_s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        ((now_s / 86_400) as u32, ((now_s / 3_600) % 24) as usize)
    }
}

const FILE_NAME: &str = "listening_stats.json";
const MAX_TRACKS: usize = 5_000;

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct TrackStat {
    pub title: String,
    pub artist: String,
    pub plays: u64,
    pub secs: u64,
    #[serde(default)]
    pub last_played_at: u64,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Stats {
    pub total_secs: u64,
    pub total_plays: u64,
    pub tracks: HashMap<String, TrackStat>,
    /// Listening seconds keyed by UTC day index (`unix_secs / 86400`).
    #[serde(default)]
    pub daily_secs: HashMap<u32, u64>,
    /// Listening seconds bucketed by hour of day (0..24).
    #[serde(default)]
    pub hourly_secs: [u64; 24],
}

impl Stats {
    fn path(data_dir: &Path) -> PathBuf {
        data_dir.join(FILE_NAME)
    }

    pub fn load(data_dir: &Path) -> Self {
        const MAX_STATS_BYTES: u64 = 16 * 1024 * 1024;
        let path = Self::path(data_dir);
        if std::fs::metadata(&path).is_ok_and(|m| m.len() > MAX_STATS_BYTES) {
            return Self::default();
        }
        let Ok(bytes) = std::fs::read(&path) else {
            return Self::default();
        };
        serde_json::from_slice(&bytes).unwrap_or_default()
    }

    pub fn save(&self, data_dir: &Path) {
        let path = Self::path(data_dir);
        let Ok(bytes) = serde_json::to_vec(self) else {
            return;
        };
        let _ = std::fs::create_dir_all(data_dir);
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, &bytes).is_err() || std::fs::rename(&tmp, &path).is_err() {
            let _ = std::fs::remove_file(&tmp);
            let _ = std::fs::write(&path, &bytes);
        }
    }

    pub fn clear(&mut self, data_dir: &Path) {
        self.total_secs = 0;
        self.total_plays = 0;
        self.tracks.clear();
        self.daily_secs.clear();
        self.hourly_secs = [0; 24];
        let _ = std::fs::remove_file(Self::path(data_dir));
    }

    /// Record `delta_secs` of active playback on `id`. Counts a play once a track has
    /// been listened to for at least 30 seconds in the current session.
    #[allow(dead_code)]
    pub fn record(&mut self, id: &str, title: &str, artist: &str, delta_secs: u64, track_secs: &mut u64, play_counted: &mut bool) {
        if id.is_empty() || delta_secs == 0 {
            return;
        }
        self.total_secs = self.total_secs.saturating_add(delta_secs);
        *track_secs = track_secs.saturating_add(delta_secs);
        if self.tracks.len() >= MAX_TRACKS
            && !self.tracks.contains_key(id)
            && let Some(drop_key) = self.tracks.iter().min_by_key(|(_, v)| v.secs).map(|(k, _)| k.clone())
        {
            self.tracks.remove(&drop_key);
        }
        let entry = self.tracks.entry(id.to_owned()).or_insert_with(|| TrackStat {
            title: title.to_owned(),
            artist: artist.to_owned(),
            plays: 0,
            secs: 0,
            last_played_at: 0,
        });
        if !title.is_empty() {
            entry.title = title.to_owned();
        }
        if !artist.is_empty() {
            entry.artist = artist.to_owned();
        }
        entry.secs = entry.secs.saturating_add(delta_secs);
        if !*play_counted && *track_secs >= 30 {
            *play_counted = true;
            entry.plays = entry.plays.saturating_add(1);
            self.total_plays = self.total_plays.saturating_add(1);
        }
    }

    /// Record `delta_secs` of active playback on `id` without requiring session tracking pointers.
    pub fn record_tick(&mut self, id: &str, title: &str, artist: &str, delta_secs: u64, is_full_play: bool) {
        if id.is_empty() || delta_secs == 0 {
            return;
        }
        self.total_secs = self.total_secs.saturating_add(delta_secs);
        let (day, hour) = local_day_and_hour();
        *self.daily_secs.entry(day).or_insert(0) = self.daily_secs.get(&day).copied().unwrap_or(0).saturating_add(delta_secs);
        if self.daily_secs.len() > 800 {
            let keep_from = day.saturating_sub(730);
            self.daily_secs.retain(|&d, _| d >= keep_from && d <= day.saturating_add(1));
        }
        self.hourly_secs[hour] = self.hourly_secs[hour].saturating_add(delta_secs);
        if self.tracks.len() >= MAX_TRACKS
            && !self.tracks.contains_key(id)
            && let Some(drop_key) = self.tracks.iter().min_by_key(|(_, v)| v.secs).map(|(k, _)| k.clone())
        {
            self.tracks.remove(&drop_key);
        }
        let entry = self.tracks.entry(id.to_owned()).or_insert_with(|| TrackStat {
            title: title.to_owned(),
            artist: artist.to_owned(),
            plays: 0,
            secs: 0,
            last_played_at: 0,
        });
        if !title.is_empty() {
            entry.title = title.to_owned();
        }
        if !artist.is_empty() {
            entry.artist = artist.to_owned();
        }
        entry.secs = entry.secs.saturating_add(delta_secs);
        entry.last_played_at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        if is_full_play {
            entry.plays = entry.plays.saturating_add(1);
            self.total_plays = self.total_plays.saturating_add(1);
        }
    }

    /// Stamp `last_played_at` for an alternate/listed track ID without double-counting listening time.
    pub fn touch_last_played(&mut self, id: &str, title: &str, artist: &str) {
        if id.is_empty() {
            return;
        }
        let now_s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        if self.tracks.len() >= MAX_TRACKS
            && !self.tracks.contains_key(id)
            && let Some(drop_key) = self.tracks.iter().min_by_key(|(_, v)| v.secs).map(|(k, _)| k.clone())
        {
            self.tracks.remove(&drop_key);
        }
        let entry = self.tracks.entry(id.to_owned()).or_insert_with(|| TrackStat {
            title: title.to_owned(),
            artist: artist.to_owned(),
            plays: 0,
            secs: 0,
            last_played_at: 0,
        });
        entry.last_played_at = now_s;
    }

    /// Returns true if `id` was played within the last `hours` hours.
    pub fn played_within_hours(&self, id: &str, hours: u64) -> bool {
        let now_s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        self.tracks.get(id).is_some_and(|t| t.last_played_at > 0 && now_s.saturating_sub(t.last_played_at) < hours.saturating_mul(3600))
    }

    pub fn today_secs(&self) -> u64 {
        let (day, _) = local_day_and_hour();
        self.daily_secs.get(&day).copied().unwrap_or(0)
    }

    pub fn secs_in_last_days(&self, days: u32) -> u64 {
        let (today, _) = local_day_and_hour();
        let min_day = today.saturating_sub(days.saturating_sub(1));
        self.daily_secs.iter().filter(|&(&d, _)| d >= min_day && d <= today).map(|(_, &s)| s).sum()
    }

    pub fn top_tracks_since(&self, max_age_secs: Option<u64>, limit: usize) -> Vec<(&str, &str, &str, u64, u64)> {
        let now_s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let mut list: Vec<(&str, &str, &str, u64, u64)> = self
            .tracks
            .iter()
            .filter(|(_, t)| {
                t.secs > 0
                    && max_age_secs.is_none_or(|age| t.last_played_at > 0 && now_s.saturating_sub(t.last_played_at) <= age)
            })
            .map(|(id, t)| (id.as_str(), t.title.as_str(), t.artist.as_str(), t.plays, t.secs))
            .collect();
        list.sort_by(|a, b| b.3.cmp(&a.3).then_with(|| b.4.cmp(&a.4)).then_with(|| a.1.cmp(b.1)));
        list.truncate(limit);
        list
    }

    pub fn top_artists_since(&self, max_age_secs: Option<u64>, limit: usize) -> Vec<(String, u64, u64)> {
        let now_s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let mut by_artist: HashMap<&str, (u64, u64)> = HashMap::new();
        for t in self.tracks.values() {
            if let Some(age) = max_age_secs
                && (t.last_played_at == 0 || now_s.saturating_sub(t.last_played_at) > age)
            {
                continue;
            }
            for part in t.artist.split(',') {
                let name = part.trim();
                if name.is_empty() {
                    continue;
                }
                let e = by_artist.entry(name).or_insert((0, 0));
                e.0 = e.0.saturating_add(t.plays);
                e.1 = e.1.saturating_add(t.secs);
            }
        }
        let mut list: Vec<(String, u64, u64)> = by_artist.into_iter().map(|(k, (p, s))| (k.to_owned(), p, s)).collect();
        list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.2.cmp(&a.2)).then_with(|| a.0.cmp(&b.0)));
        list.truncate(limit);
        list
    }

    pub fn streak_days(&self) -> u32 {
        let (mut day, _) = local_day_and_hour();
        if self.daily_secs.get(&day).copied().unwrap_or(0) == 0 {
            day = day.saturating_sub(1);
        }
        let mut streak = 0u32;
        while self.daily_secs.get(&day).copied().unwrap_or(0) > 0 {
            streak += 1;
            if day == 0 {
                break;
            }
            day -= 1;
        }
        streak
    }

    #[allow(dead_code)]
    pub fn top_tracks(&self, limit: usize) -> Vec<(&str, &str, u64, u64)> {
        self.top_tracks_with_id(limit)
            .into_iter()
            .map(|(_, title, artist, plays, secs)| (title, artist, plays, secs))
            .collect()
    }

    pub fn top_tracks_with_id(&self, limit: usize) -> Vec<(&str, &str, &str, u64, u64)> {
        let mut list: Vec<(&str, &str, &str, u64, u64)> = self
            .tracks
            .iter()
            .filter(|(_, t)| t.secs > 0)
            .map(|(id, t)| (id.as_str(), t.title.as_str(), t.artist.as_str(), t.plays, t.secs))
            .collect();
        list.sort_by(|a, b| b.3.cmp(&a.3).then_with(|| b.4.cmp(&a.4)).then_with(|| a.1.cmp(b.1)));
        list.truncate(limit);
        list
    }

    #[allow(dead_code)]
    pub fn top_artists(&self, limit: usize) -> Vec<(String, u64, u64)> {
        let mut by_artist: HashMap<&str, (u64, u64)> = HashMap::new();
        for t in self.tracks.values() {
            for part in t.artist.split(',') {
                let name = part.trim();
                if name.is_empty() {
                    continue;
                }
                let e = by_artist.entry(name).or_insert((0, 0));
                e.0 = e.0.saturating_add(t.plays);
                e.1 = e.1.saturating_add(t.secs);
            }
        }
        let mut list: Vec<(String, u64, u64)> = by_artist.into_iter().map(|(k, (p, s))| (k.to_owned(), p, s)).collect();
        list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.2.cmp(&a.2)).then_with(|| a.0.cmp(&b.0)));
        list.truncate(limit);
        list
    }
}

#[allow(dead_code)]
pub fn format_duration(secs: u64) -> String {
    let hours = secs / 3600;
    let mins = (secs % 3600) / 60;
    if hours > 0 {
        format!("{hours}h {mins}m")
    } else if mins > 0 {
        format!("{mins}m")
    } else {
        format!("{secs}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_play_after_30_seconds_and_ranks() {
        let mut st = Stats::default();
        let (mut secs, mut counted) = (0, false);
        st.record("id1", "Song A", "Artist X", 20, &mut secs, &mut counted);
        assert_eq!(st.total_plays, 0);
        assert_eq!(st.total_secs, 20);
        st.record("id1", "Song A", "Artist X", 15, &mut secs, &mut counted);
        assert_eq!(st.total_plays, 1);
        assert_eq!(st.total_secs, 35);
        assert_eq!(st.top_tracks(5).len(), 1);
        assert_eq!(st.top_artists(5)[0].0, "Artist X");
        assert_eq!(format_duration(3725), "1h 2m");
    }
}
