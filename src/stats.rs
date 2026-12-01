//! Lightweight local listening statistics stored in `<data_dir>/listening_stats.json`.
//!
//! Opt-in via Settings › Playback › Addons. Bounded to `MAX_TRACKS` entries so RAM and
//! disk footprint stay tiny.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

const FILE_NAME: &str = "listening_stats.json";
const MAX_TRACKS: usize = 5_000;

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct TrackStat {
    pub title: String,
    pub artist: String,
    pub plays: u64,
    pub secs: u64,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Stats {
    pub total_secs: u64,
    pub total_plays: u64,
    pub tracks: HashMap<String, TrackStat>,
}

impl Stats {
    fn path(data_dir: &Path) -> PathBuf {
        data_dir.join(FILE_NAME)
    }

    pub fn load(data_dir: &Path) -> Self {
        let Ok(bytes) = std::fs::read(Self::path(data_dir)) else {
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
        });
        if !title.is_empty() {
            entry.title = title.to_owned();
        }
        if !artist.is_empty() {
            entry.artist = artist.to_owned();
        }
        let prev_secs = entry.secs;
        entry.secs = entry.secs.saturating_add(delta_secs);
        if is_full_play || (prev_secs < 30 && entry.secs >= 30) {
            entry.plays = entry.plays.saturating_add(1);
            self.total_plays = self.total_plays.saturating_add(1);
        }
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
