//! Playing the queue: starting songs, Next and Back, pausing and seeking, picking up
//! after a dropped download, SponsorBlock, the art and lyrics that follow a song, and
//! the session kept across launches and devices.

use std::sync::atomic::Ordering;
use std::time::Duration;

use crate::audio::AudioCmd;
use crate::backend::{self, Req};
use crate::lyrics::Lyrics;
use crate::model::Track;

use super::queue::QueueFill;
use super::{App, PlayingAs, Repeat, Session, jam, lyric_prefs};

impl App {
    pub fn current(&self) -> Option<&Track> {
        self.queue.current()
    }

    /// The lyrics shown for the current song: the song's pick, then the listener's order.
    fn lyric_choice(&self) -> Option<&Lyrics> {
        let (id, set) = self.lyrics.as_ref()?;
        set.get(self.lyric_prefs.choose(id, set)?)
    }

    /// Lyrics have loaded, and no enabled source has any.
    pub(super) fn no_lyrics(&self) -> bool {
        self.lyrics.is_some() && self.lyric_choice().is_none()
    }

    /// Ask for romanization/translation of the shown source once, when they're switched on
    /// and some line needs one the lyrics don't ship.
    pub(super) fn request_lyric_extras(&mut self) {
        if !(self.show_roman || self.show_trans) {
            return;
        }
        let Some(l) = self.lyric_choice() else { return };
        let Some((id, _)) = &self.lyrics else { return };
        let target = self.lyric_prefs.target.clone();
        let want = (id.clone(), l.provider.key().to_owned(), target.clone());
        if self.extras_asked.as_ref() == Some(&want) {
            return;
        }
        let needs = l.lines.iter().any(|x| {
            !x.instrumental
                && !x.text.trim().is_empty()
                && ((self.show_roman && x.romanization.is_none() && crate::translate::non_latin(&x.text))
                    || (self.show_trans && lyric_prefs::shipped_translation(x, &target).is_none()))
        });
        let req = needs.then(|| Req::LyricsExtras {
            video_id: id.clone(),
            source: l.provider.key().to_owned(),
            lines: l.lines.iter().map(|x| if x.instrumental { String::new() } else { x.text.clone() }).collect(),
            lang: l.language.clone(),
            target,
        });
        if let Some(r) = req {
            self.extras_asked = Some(want);
            self.backend.request(r);
        }
    }

    pub(super) fn current_id(&self) -> Option<&str> {
        self.current().map(|t| t.id.as_str())
    }

    /// The song version standing in for the current music video, or the music video
    /// standing in for the current song. Only for the play it came with: a new play, or a
    /// queue that changed under it, leaves it behind.
    pub(super) fn playing_as(&self) -> Option<&Track> {
        self.playing_as.as_ref().filter(|p| p.generation == self.generation && self.current_id() == Some(p.listed.as_str())).map(|p| &p.song)
    }

    /// What actually plays: the current track, or the song version standing in for it.
    /// Lyrics, SponsorBlock, Last.fm, Discord, media controls and Now playing's actions go
    /// by this (timing, length and title are the upload's own); lists and the queue keep
    /// the track as listed.
    pub(super) fn playing_track(&self) -> Option<&Track> {
        self.playing_as().or(self.current())
    }

    /// The heart for what's playing. YouTube Music keeps a music video's like and its
    /// song's apart, so a liked music video keeps its heart while its song version plays.
    pub(super) fn heard_liked(&self) -> bool {
        [self.playing_as(), self.current()].into_iter().flatten().any(|t| self.liked.contains(&t.id))
    }

    pub(super) fn playing_id(&self) -> Option<&str> {
        self.playing_track().map(|t| t.id.as_str())
    }

    /// The song of what's playing, for scrobbles: the song version standing in for a
    /// music video, or the song a music video stands in for.
    pub(super) fn heard_song(&self) -> Option<&Track> {
        self.playing_as().filter(|t| !t.has_video()).or(self.current())
    }

    /// Play the current track as itself again, from where its stand-in is now: a music
    /// video rather than its song (a jam plays everyone the host's exact upload), or a
    /// song rather than its music video.
    pub(super) fn play_listed_upload(&mut self) {
        self.resume_as_song = false;
        if self.playing_as().is_none() {
            return;
        }
        let at = shifted(self.current_at(), -self.video_offset());
        self.playing_as = None;
        if self.playing() || self.buffering {
            self.start_current(at, false, true);
        } else {
            self.resume_at = Some(at);
            self.audio.status.position_ms.store(at.as_millis() as u64, Ordering::Relaxed);
            if let Some(t) = self.current().cloned() {
                self.audio.status.duration_ms.store(t.duration.map_or(0, |d| d as u64 * 1000), Ordering::Relaxed);
                self.show_in_media(&t);
            }
        }
    }

    /// `t`, when it's a music video to play as its song version. Not in a jam: everyone
    /// there plays the host's exact upload at the host's position.
    pub(super) fn song_of(&self, t: &Track) -> Option<Track> {
        (self.play_songs && !self.wants_video() && t.music_video && !self.jam.active()).then(|| t.clone())
    }

    pub(super) fn playing(&self) -> bool {
        self.audio.status.playing.load(Ordering::Relaxed)
    }

    /// Fetch the current song's art for the background and accent.
    pub(super) fn request_art(&mut self) {
        let Some(track) = self.current() else { return };
        if self.art_key.as_deref() == Some(track.id.as_str()) {
            return;
        }
        if let Some(url) = backend::art_url(track) {
            let key = track.id.clone();
            self.backend.request(Req::Art { key, url });
        }
    }

    pub(super) fn play_list(&mut self, tracks: Vec<Track>, start: usize) -> bool {
        self.play_list_filling(tracks, start, None)
    }

    /// `fill`: the queue is a playlist still coming in, and its other songs follow.
    pub(super) fn play_list_filling(&mut self, tracks: Vec<Track>, start: usize, fill: Option<QueueFill>) -> bool {
        // A song opened from a link, say: the next one that isn't explicit plays, if any.
        let hidden = tracks.get(start).is_some_and(|t| self.hide_explicit && t.explicit);
        let played = if self.queue.shuffled() {
            self.queue.replace_keeping_shuffle(tracks, start, fill)
        } else {
            self.queue.replace(tracks, start, fill)
        };
        if hidden {
            self.toast(if played { "Skipped an explicit song" } else { "Nothing to play that isn't explicit" });
        }
        self.auto_skip_streak = 0;
        if !self.rating_settings.show_auto_skip_button {
            self.rating_settings.auto_skip_active = true;
        }
        self.start_queue(played);
        played
    }

    /// Play `tracks` shuffled, with shuffle on; `fill` as for `play_list_filling`.
    pub(super) fn play_shuffled(&mut self, tracks: Vec<Track>, fill: Option<QueueFill>) -> bool {
        let hidden = self.hide_explicit && !tracks.is_empty() && tracks.iter().all(|t| t.explicit);
        let played = self.queue.replace_shuffled(tracks, fill);
        if hidden {
            self.toast("Nothing to play that isn't explicit");
        }
        self.auto_skip_streak = 0;
        if !self.rating_settings.show_auto_skip_button {
            self.rating_settings.auto_skip_active = true;
        }
        self.start_queue(played);
        played
    }

    /// The queue was replaced (`played`): its song starts.
    fn start_queue(&mut self, played: bool) {
        if !played {
            return;
        }
        self.dedupe_last_len = usize::MAX;
        // Whatever was about to play doesn't.
        self.play_pending = None;
        self.play_current();
    }

    /// Put last session's queue back, paused at the saved position, without loading audio.
    pub(super) fn restore_session(&mut self, json: &str) {
        let Ok(s) = serde_json::from_str::<Session>(json) else { return };
        let Some(track) = s.queue.get(s.index).cloned() else { return };
        // It stopped on a song that's hidden now: nothing to pick up.
        if self.hide_explicit && track.explicit {
            return;
        }
        self.queue.adopt(s.queue, s.index);
        let shown = s.playing_as.clone().unwrap_or_else(|| track.clone());
        self.playing_as = s.playing_as.map(|song| PlayingAs { generation: self.generation, listed: track.id.clone(), song });
        self.resume_as_song = self.playing_as.is_some();
        let dur = shown.duration.map_or(s.duration_ms, |d| d as u64 * 1000);
        self.audio.status.duration_ms.store(dur, Ordering::Relaxed);
        self.audio.status.position_ms.store(s.position_ms, Ordering::Relaxed);
        self.resume_at = Some(Duration::from_millis(s.position_ms));
        self.listened_at = s.listened_at;
        self.sync_song_eq();
        self.request_art();
        self.show_in_media(&shown);
        self.backend.request(Req::Lyrics(shown));
    }

    /// Ask for the queue YouTube Music keeps across devices when the app starts and
    /// whenever its window comes back into focus with nothing playing, so a song
    /// started on the phone is here to carry on with.
    pub(super) fn sync_server_queue(&mut self, refocused: bool, now: f64) {
        if self.playing() {
            self.listened_at = unix_now();
        }
        let idle = !self.playing() && !self.buffering && !self.jam.active() && self.smoke.is_none();
        let due = self.queue_checked.is_none_or(|t| refocused && now - t > 60.0);
        if self.logged_in && idle && due && std::env::var_os("YTM_SMOKE").is_none() {
            self.queue_checked = Some(now);
            self.backend.request(Req::ServerQueue);
        }
    }

    /// Take up what another device was playing, paused at its start like a restored
    /// session, when it played there after anything played here.
    pub(super) fn adopt_server_queue(&mut self, q: crate::ytm::ServerQueue) {
        let Some(track) = q.tracks.get(q.index).cloned() else { return };
        let idle = !self.playing() && !self.buffering && !self.jam.active();
        // A minute's slack: this app's own plays reach that queue too.
        let hidden = self.hide_explicit && track.explicit;
        if !idle || hidden || q.watched_at <= self.listened_at + 60 || self.current_id() == Some(track.id.as_str()) {
            return;
        }
        log::info!("picking up {} from another device ({} in its queue)", track.id, q.tracks.len());
        self.dedupe_last_len = usize::MAX;
        self.queue.adopt(q.tracks, q.index);
        self.ended = false;
        self.play_pending = None;
        // Not a new play: an old song version mustn't come back with its video.
        self.playing_as = None;
        self.resume_as_song = false;
        self.queue_source = None;
        self.listened_at = q.watched_at;
        self.generation += 1;
        self.audio.status.wanted_gen.store(self.generation, Ordering::Relaxed);
        self.audio.send(AudioCmd::Stop);
        self.audio.status.duration_ms.store(track.duration.map_or(0, |d| d as u64 * 1000), Ordering::Relaxed);
        self.audio.status.position_ms.store(0, Ordering::Relaxed);
        self.resume_at = Some(Duration::ZERO);
        self.resume_counts = true;
        self.sync_song_eq();
        self.request_art();
        self.show_in_media(&track);
        self.refresh_lyrics(track.clone());
        self.toast(format!("Picked up \"{}\" from your other device. Press play to carry on.", track.title));
    }

    pub(super) fn session_json(&self) -> Option<String> {
        let (queue, index) = self.queue.saved()?;
        serde_json::to_string(&Session {
            queue: queue.to_vec(),
            index,
            position_ms: self.audio.status.position().as_millis() as u64,
            duration_ms: self.audio.status.duration_ms.load(Ordering::Relaxed),
            listened_at: if self.playing() { unix_now() } else { self.listened_at },
            playing_as: self.playing_as().cloned(),
        })
        .ok()
    }

    /// The song's download failed partway: pick it up where it stopped from a fresh
    /// stream, rather than letting it end early and skip to the next one. If that keeps
    /// failing, stay on the song, ready to resume from there.
    pub(super) fn recover(&mut self, at: Duration, reason: &str) {
        const MAX_RECOVERIES: u32 = 3;
        if self.recoveries < MAX_RECOVERIES {
            self.recoveries += 1;
            log::warn!("playback interrupted at {at:?} ({reason}); reopening (try {})", self.recoveries);
            self.play_current_at(at, false);
            return;
        }
        log::warn!("playback interrupted at {at:?} ({reason}); giving up");
        // The player has already run dry; Stop would also reset the position to 0:00.
        self.audio.status.position_ms.store(at.as_millis() as u64, Ordering::Relaxed);
        self.resume_at = Some(at);
        self.buffering = false;
        let title = self.current().map(|t| t.title.clone()).unwrap_or_default();
        self.toast(format!("Lost the connection while playing \"{title}\". Press play to pick up where it stopped."));
    }

    pub(super) fn play_current(&mut self) {
        self.recoveries = 0;
        self.play_current_at(Duration::ZERO, true);
    }

    /// Start the current track, opened directly at `at` so nothing plays from 0:00 first.
    /// `report`: a new play for the account's history (not picking up last session's song).
    pub(super) fn play_current_at(&mut self, at: Duration, report: bool) {
        self.start_current(at, report, false);
    }

    /// Whether video is wanted for the current track (per-track Song/Video override, else Settings › Show music videos).
    pub(super) fn wants_video(&self) -> bool {
        if let Some((id, want)) = &self.video_override
            && self.current_id() == Some(id.as_str())
        {
            return *want;
        }
        self.show_video
    }

    /// The video on show, when one is: the music video playing, or the one picked on a
    /// song's switch. Lyrics are timed to the song, so they don't go with it.
    pub(super) fn shown_video(&self) -> Option<&Track> {
        let t = self.playing_track().filter(|t| t.has_video() && !self.jam.active())?;
        (self.wants_video() || self.playing_as().is_some()).then_some(t)
    }

    /// What the Song/Video switch shows picked: on a song, whether its music video plays
    /// in its place; on a video, whether video is wanted for this track.
    pub(super) fn video_picked(&self) -> bool {
        match self.current() {
            Some(t) if !t.has_video() => self.playing_as().is_some(),
            _ => self.wants_video(),
        }
    }

    /// The current song's music video, for its Song/Video switch. Asked for the first
    /// time it's wanted, once per song.
    pub(super) fn song_video(&mut self) -> Option<&crate::ytm::MusicVideo> {
        let t = self.current().filter(|t| !t.has_video() && !self.jam.active())?;
        if !self.music_videos.contains_key(&t.id) {
            let t = t.clone();
            if self.music_videos.len() >= 1000 {
                self.music_videos.clear();
            }
            if let Some(id) = &t.stands_for {
                // A video liked on YouTube, listed as its matched song: that video is its own.
                let video = Track { id: id.clone(), video: true, stands_for: None, ..t.clone() };
                self.music_videos.insert(t.id, Some(crate::ytm::MusicVideo { video, offset_ms: 0 }));
            } else {
                self.music_videos.insert(t.id.clone(), None);
                self.backend.request(Req::MusicVideo(t));
                return None;
            }
        }
        let found = self.current().and_then(|t| self.music_videos.get(&t.id))?.as_ref()?;
        (!(self.hide_explicit && found.video.explicit)).then_some(found)
    }

    /// Where the current track is: where it's to start from when it's waiting to (a
    /// switch made while paused), or the player's position.
    fn current_at(&self) -> Duration {
        self.resume_at.unwrap_or_else(|| self.audio.status.position())
    }

    /// How far the music video playing for the current song runs ahead of the song.
    fn video_offset(&self) -> i64 {
        let (Some(song), Some(video)) = (self.current(), self.playing_as()) else { return 0 };
        self.music_videos.get(&song.id).and_then(Option::as_ref).filter(|m| m.video.id == video.id).map_or(0, |m| m.offset_ms)
    }

    /// From its video to its song version, at about the same place.
    pub(super) fn play_song_version(&mut self) {
        let at = self.audio.status.position();
        if self.playing() || self.buffering {
            self.start_current(at, false, true);
        } else {
            self.resume_at = Some(at);
            self.resume_as_song = true;
        }
    }

    /// From a song to its music video, at the same place in the song: the video stands
    /// in for it as a song version does for a video, so it's the same play.
    pub(super) fn play_music_video(&mut self) {
        if self.playing_as().is_some() {
            return;
        }
        let Some(found) = self.song_video().cloned() else { return };
        let Some(listed) = self.current_id().map(str::to_owned) else { return };
        let at = shifted(self.current_at(), found.offset_ms);
        let video_for_media = found.video.clone();
        self.playing_as = Some(PlayingAs { generation: self.generation, listed, song: found.video });
        if self.playing() || self.buffering {
            self.start_current(at, false, true);
        } else {
            self.resume_at = Some(at);
            self.resume_as_song = true;
            self.audio.status.position_ms.store(at.as_millis() as u64, Ordering::Relaxed);
            self.audio.status.duration_ms.store(video_for_media.duration.map_or(0, |d| d as u64 * 1000), Ordering::Relaxed);
            self.show_in_media(&video_for_media);
        }
    }

    /// `swap`: the same play going on as its song version or its music video, from `at`.
    fn start_current(&mut self, at: Duration, report: bool, swap: bool) {
        let swap = std::mem::take(&mut self.resume_as_song) || swap;
        let Some(track) = self.current().cloned() else { return };
        if (!swap && at.is_zero()) || self.video_override.as_ref().is_some_and(|(id, _)| id != &track.id) {
            self.video_override = None;
        }
        // Picking up mid-song (a resume, a download that broke off): the position is the
        // song version's when one was playing, so that goes on; a music video stays one.
        // Likewise a song's music video.
        let carried = if (at.is_zero() && !swap) || self.jam.active() { None } else { self.playing_as().cloned() };
        self.queue.started();
        self.resume_at = None;
        self.resume_counts = false;
        self.ended = false;
        let before = self.generation;
        self.generation += 1;
        // The same play going on (a download that broke off, a video swapped for its song):
        // Last.fm and ListenBrainz have heard of it, and it may have been scrobbled.
        if !report
            && let Some((g, _)) = &mut self.scrobble
            && *g == before
        {
            *g = self.generation;
        }
        self.audio.status.wanted_gen.store(self.generation, Ordering::Relaxed);
        let shown = carried.clone().unwrap_or_else(|| track.clone());
        self.audio.status.duration_ms.store(shown.duration.map_or(0, |d| d as u64 * 1000), Ordering::Relaxed);
        // A song running into the next crossfades (so does Next, when that's switched
        // on); swapping Song <-> Video keeps the current audio playing until the alternate
        // stream is ready, avoiding a silent buffering gap.
        if !(swap && (self.playing() || self.buffering)) {
            let use_handoff = at.is_zero() && (self.handoff || (self.crossfade && self.crossfade_skips));
            self.audio.send(if use_handoff { AudioCmd::Handoff } else { AudioCmd::Stop });
        }
        self.audio.send(AudioCmd::Warm);
        self.buffering = true;
        self.seek_drag = None;
        // A carried song version goes with its music video, which plays if the song won't.
        let song_of = if carried.is_none() && (at.is_zero() || swap) { self.song_of(&track) } else { None };
        let carried_none = carried.is_none();
        self.playing_as = carried.clone().map(|song| PlayingAs { generation: self.generation, listed: track.id.clone(), song });
        self.backend.request(Req::Play { video_id: track.id.clone(), generation: self.generation, at, report, song_of, song: carried, swap });
        self.show_in_media(&shown);
        if let Some(m) = &mut self.media {
            m.start(at);
        }
        self.sync_song_eq();
        // Background art follows the track; lyrics and segments, what plays.
        self.request_art();
        self.refresh_lyrics(shown);
        self.top_up();
        if self.wants_video() && !swap && carried_none && !track.has_video() && !self.jam.active()
            && self.song_video().is_some()
        {
            self.play_music_video();
        }
    }

    /// The playing track's title, artist and length for the system's media controls,
    /// with the listed track's art (what the app shows too).
    pub(super) fn show_in_media(&mut self, shown: &Track) {
        let Some(track) = self.current().cloned() else { return };
        let Some(m) = &mut self.media else { return };
        // Windows fetches a cover URL on its own, through its own proxy setting only.
        let by_url = matches!(crate::proxy::active(), crate::proxy::Setting::System);
        let art = backend::art_url(&track);
        m.set_track(&shown.title, &shown.artist_line(), shown.album.as_ref().map(|a| a.name.as_str()), art.as_deref().filter(|_| by_url), shown.duration);
        if !by_url && let Some(url) = art {
            self.fetch_media_cover(track.id.clone(), url);
        }
    }

    /// Lyrics and SponsorBlock segments for `playing`, which timing is its own.
    pub(super) fn refresh_lyrics(&mut self, playing: Track) {
        self.lyrics = None;
        self.lyrics_extras = None;
        self.extras_asked = None;
        self.lyric_view.reset();
        self.backend.request(Req::Lyrics(playing));
        self.segments = None;
        self.request_segments();
    }

    /// Keep the queue topped up so autoplay never stalls at the end; a playlist still
    /// coming in goes first.
    pub(super) fn top_up(&mut self) {
        if self.autoplay && !self.radio_pending && !self.jam.guest() && self.queue.fill.is_none() && self.queue.at_end() && self.queue.repeat != Repeat::All
            && let Some(t) = self.current().cloned()
        {
            self.radio_pending = true;
            self.backend.request(Req::Radio { song_of: self.song_of(&t), seed: t.id });
        }
    }

    pub(crate) fn set_eq(&self) {
        self.audio.set_eq(self.eq_on, &self.eq_gains, self.eq_no_clip);
    }

    /// Apply the current song's saved custom EQ when per-song EQ is enabled, or fall back to global default.
    pub(crate) fn sync_song_eq(&mut self) {
        if self.eq_per_song
            && let Some(id) = self.current_id()
            && let Some(&gains) = self.song_eq.get(id)
        {
            self.eq_gains = gains;
        } else {
            self.eq_gains = self.eq_default_gains;
        }
        self.set_eq();
    }


    /// Clear the current song's custom EQ and restore the global default bands.
    pub(crate) fn clear_current_song_eq(&mut self) {
        if let Some(id) = self.current_id().map(str::to_owned)
            && self.song_eq.remove(&id).is_some()
        {
            super::save_song_eq(self.backend.data_dir(), &self.song_eq);
        }
        self.eq_gains = self.eq_default_gains;
        self.set_eq();
    }

    /// Update the global default EQ bands; applies immediately unless the current song has its own custom EQ.
    pub(crate) fn save_global_eq(&mut self, gains: crate::audio::eq::Gains) {
        self.eq_default_gains = gains;
        let has_song_override = self.eq_per_song
            && self.current_id().is_some_and(|id| self.song_eq.contains_key(id));
        if !has_song_override {
            self.eq_gains = gains;
            self.set_eq();
        }
    }

    /// Save custom EQ bands for a specific song ID and apply immediately if that song is playing.
    pub(crate) fn save_song_eq_gains(&mut self, id: &str, gains: crate::audio::eq::Gains) {
        if !self.song_eq.contains_key(id) && self.song_eq.len() >= super::MAX_SONG_EQ
            && let Some(evict) = self.song_eq.keys().next().cloned()
        {
            self.song_eq.remove(&evict);
        }
        self.song_eq.insert(id.to_owned(), gains);
        self.song_eq_dirty = true;
        if self.eq_per_song && self.current_id() == Some(id) {
            self.eq_gains = gains;
            self.set_eq();
        }
    }

    /// Name of a matching saved custom loadout or built-in EQ preset for `gains`.
    pub(crate) fn eq_label(&self, gains: &crate::audio::eq::Gains) -> String {
        if let Some(l) = self.eq_loadouts.iter().find(|l| l.gains.iter().zip(gains.iter()).all(|(a, b)| (a - b).abs() < 0.05)) {
            return l.name.clone();
        }
        crate::audio::eq::preset_name(gains).map(str::to_owned).unwrap_or_else(|| crate::tr!("settings-custom").to_owned())
    }

    /// Save (or overwrite by case-insensitive name) a custom equalizer loadout.
    pub(crate) fn save_eq_loadout(&mut self, raw_name: &str, gains: crate::audio::eq::Gains) -> bool {
        let name: String = raw_name.trim().chars().take(40).collect();
        let name = name.trim();
        if name.is_empty() {
            return false;
        }
        if let Some(existing) = self.eq_loadouts.iter_mut().find(|l| l.name.eq_ignore_ascii_case(name)) {
            existing.name = name.to_owned();
            existing.gains = gains;
        } else {
            if self.eq_loadouts.len() >= super::MAX_EQ_LOADOUTS {
                self.eq_loadouts.remove(0);
            }
            self.eq_loadouts.push(super::EqLoadout { name: name.to_owned(), gains });
        }
        super::save_eq_loadouts(self.backend.data_dir(), &self.eq_loadouts);
        true
    }

    /// Delete a saved custom equalizer loadout by index.
    pub(crate) fn delete_eq_loadout(&mut self, index: usize) {
        if index < self.eq_loadouts.len() {
            self.eq_loadouts.remove(index);
            super::save_eq_loadouts(self.backend.data_dir(), &self.eq_loadouts);
        }
    }

    /// Every frame: a jam starting or ending changes it too. Normal in a jam, where
    /// everyone hears the same song at the same moment.
    pub(super) fn sync_tempo(&self) {
        self.audio.set_speed(if self.jam.active() || !self.tempo_on { 1.0 } else { self.speed });
    }

    pub(crate) fn set_crossfade(&self) {
        self.audio.set_crossfade(if self.crossfade { self.crossfade_secs } else { 0 });
    }

    /// `t` is explicit while those are hidden: it won't play, and the toast says why.
    pub(super) fn explicit_hidden(&mut self, t: &Track) -> bool {
        let hidden = self.hide_explicit && t.explicit;
        if hidden {
            self.toast("Skipped an explicit song");
        }
        hidden
    }

    /// Repeat One replays the song, unless it's an explicit one left to finish when those
    /// were hidden.
    pub(super) fn repeats_one(&self) -> bool {
        self.queue.repeat == Repeat::One && !self.current().is_some_and(|t| self.hide_explicit && t.explicit)
    }

    /// Explicit songs hidden or shown again: queued ones go (all but the one playing; a
    /// jam guest's queue is the host's), and YouTube's Restricted Mode applies to what
    /// loads from now on.
    /// Settings › Playback › Show podcasts: Home and the library are asked for again, with
    /// or without them.
    pub(super) fn set_show_podcasts(&mut self) {
        crate::ytm::set_podcasts(self.show_podcasts);
        if !self.show_podcasts && self.page == super::Page::Library(super::LibTab::Podcasts) {
            self.page = super::Page::Library(super::LibTab::Playlists);
        }
        self.search = None;
        self.home_mood = false;
        self.backend.request(Req::Home(None));
        if self.logged_in {
            self.backend.request(Req::Library);
        }
    }

    pub(super) fn set_hide_explicit(&mut self) {
        self.queue.hide_explicit = self.hide_explicit;
        self.find.hide_explicit = self.hide_explicit;
        if !self.jam.guest() {
            self.queue.drop_explicit();
            // What was fetched ahead may have gone.
            self.prefetch_next();
        }
        self.backend.set_hide_explicit(self.hide_explicit, self.restricted_mode);
    }

    /// Ask SponsorBlock about the playing song, when that's switched on.
    pub(super) fn request_segments(&mut self) {
        if !self.sponsorblock || self.segments.is_some() {
            return;
        }
        // What plays: a song version's segments are its own.
        let Some(video_id) = self.playing_id().map(str::to_owned) else { return };
        self.backend.request(Req::Segments { video_id });
    }

    /// Jump over a SponsorBlock segment once playback is inside it; one that runs to the
    /// end finishes the song. A guest in a jam follows the host, who does the skipping.
    pub(super) fn skip_segments(&mut self, ctx: &egui::Context, now: f64) {
        if !self.sponsorblock || self.jam.guest() || self.resume_at.is_some() || self.buffering || !self.playing() {
            return;
        }
        let Some((id, segs)) = &self.segments else { return };
        // A seek takes a moment to show in the position: don't send it twice.
        if self.playing_id() != Some(id.as_str()) || now - self.segment_skipped < 1.5 {
            return;
        }
        // The stream's own length: the song row's can be another cut's (the song's,
        // where the video plays), and a segment marked on another cut skips wrong.
        let Some(duration) = self.audio.status.duration().map(|d| d.as_secs_f64()) else { return };
        let pos = self.audio.status.position().as_secs_f64();
        let mut segs = segs.iter().filter(|s| s.fits(duration) && s.start.is_finite() && s.end.is_finite() && s.start >= 0.0 && s.end > s.start);
        let Some(seg) = segs.clone().find(|s| pos >= s.start && pos < s.end - 0.3).copied() else {
            // Wake up for the next one even when nothing else repaints.
            if let Some(next) = segs.find(|s| s.start > pos) {
                ctx.request_repaint_after(Duration::from_secs_f64((next.start - pos + 0.05).max(0.05)));
            }
            return;
        };
        self.segment_skipped = now;
        log::info!("sponsorblock: skipping {:.1}–{:.1} s", seg.start, seg.end);
        if seg.end >= duration - 1.0 {
            if self.repeats_one() {
                self.play_current();
            } else {
                self.next();
            }
        } else {
            self.audio.send(AudioCmd::Seek(Duration::from_secs_f64(seg.end)));
        }
    }

    /// Fetch whatever plays after the current track so skipping is instant.
    pub(super) fn prefetch_next(&self) {
        if let Some(t) = self.queue.upcoming() {
            self.backend.request(Req::Prefetch { video_id: t.id.clone(), song_of: self.song_of(t) });
        }
    }

    pub(super) fn next(&mut self) {
        if self.jam.guest() {
            return jam::request(self, crate::jam::Cmd::Skip);
        }
        if !self.queue.advance() {
            return;
        }
        let ending = self.handoff;
        self.handoff = ending || self.crossfade_skips;
        self.play_current();
        self.handoff = ending;
    }

    /// Automatically skip the playing track if it matches the enabled rating skip rules
    /// (Skip Liked and/or Skip Disliked), with a cooldown and streak guard against infinite loops.
    pub(super) fn check_auto_skip(&mut self, now: f64) {
        if self.jam.guest() || !self.rating_settings.auto_skip_running() {
            return;
        }
        if !(self.playing() || self.buffering) {
            return;
        }
        if self.generation == self.auto_skip_gen {
            return;
        }
        let liked = self.heard_liked()
            || self.playing_id().and_then(|id| self.ratings.get(id)) == Some(crate::ytm::SongRating::Like);
        let disliked = self.playing_id().and_then(|id| self.ratings.get(id)) == Some(crate::ytm::SongRating::Dislike)
            || self.current_id().and_then(|id| self.ratings.get(id)) == Some(crate::ytm::SongRating::Dislike);
        let should_skip = (self.rating_settings.skip_liked && liked) || (self.rating_settings.skip_disliked && disliked);
        if !should_skip {
            if self.playing() && self.audio.status.position() >= Duration::from_secs(3) {
                self.auto_skip_streak = 0;
            }
            return;
        }
        if now - self.auto_skip_last_at < 0.35 {
            return;
        }
        let limit = self.queue.tracks.len().clamp(1, 25);
        if self.auto_skip_streak >= limit {
            self.rating_settings.auto_skip_active = false;
            self.auto_skip_streak = 0;
            self.auto_skip_gen = self.generation;
            self.toast("Auto-skip paused — upcoming songs are all rated");
            return;
        }
        self.auto_skip_streak += 1;
        self.auto_skip_last_at = now;
        self.auto_skip_gen = self.generation;
        self.skip_disliked();
    }

    pub(super) fn skip_disliked(&mut self) {
        if self.jam.guest() {
            return;
        }
        let generation = self.generation;
        // With just this track in the queue, Repeat all would play it again.
        // Cut immediately instead of crossfading a disliked or auto-skipped track.
        if self.queue.repeat != Repeat::All || self.queue.tracks.len() > 1 || self.queue.fill.is_some() {
            let prev = std::mem::replace(&mut self.crossfade_skips, false);
            self.next();
            self.crossfade_skips = prev;
        }
        if self.generation == generation {
            // Nothing to advance to yet. Cancel a buffered play too, and carry on
            // if more of the playlist or an autoplay queue arrives.
            self.generation += 1;
            self.audio.status.wanted_gen.store(self.generation, Ordering::Relaxed);
            self.audio.send(AudioCmd::Stop);
            self.buffering = false;
            self.seek_drag = None;
            self.resume_at = Some(Duration::ZERO);
            self.resume_counts = true;
            self.ended = true;
            self.top_up();
        }
    }

    pub(super) fn prev(&mut self) {
        if self.jam.guest() {
            return jam::request(self, crate::jam::Cmd::Prev);
        }
        let pos = self.resume_at.unwrap_or_else(|| self.audio.status.position());
        if pos > Duration::from_secs(3) {
            self.seek_to(Duration::ZERO);
            return;
        }
        if self.queue.back() {
            self.play_current();
        } else if self.queue.current().is_some() {
            self.seek_to(Duration::ZERO);
        }
    }

    pub(super) fn seek_to(&mut self, at: Duration) {
        // Reflect the requested position immediately so rapid double-clicks on Previous
        // never see a stale >3s position while AudioCmd::Seek is still settling.
        self.audio.status.position_ms.store(at.as_millis() as u64, Ordering::Relaxed);
        if self.resume_at.is_some() {
            // Restored but not loaded yet (nothing for the player to seek): move the start point instead.
            self.resume_at = Some(at);
        } else {
            self.audio.send(AudioCmd::Seek(at));
        }
    }

    pub(super) fn toggle(&mut self) {
        if self.queue.index.is_none() {
            return;
        }
        if self.jam.guest() {
            return jam::request(self, crate::jam::Cmd::Toggle);
        }
        if let Some(at) = self.resume_at {
            // Last session's song, already counted when it started then (unless it was
            // another device's).
            let report = std::mem::take(&mut self.resume_counts);
            self.recoveries = 0;
            self.play_current_at(at, report);
            return;
        }
        let playing = self.playing();
        // The media controls catch up in `logic` once the player has switched.
        self.audio.send(if playing { AudioCmd::Pause } else { AudioCmd::Resume });
    }

    /// The Shuffle button: on, or off putting the queue back in order (see `Queue::toggle_shuffle`).
    pub(super) fn toggle_shuffle(&mut self) {
        if self.jam.guest() {
            return self.toast("Only the host can shuffle the jam");
        }
        self.queue.toggle_shuffle();
        // Waiting at the end for a playlist's next page, with songs after this one now.
        if !self.queue.at_end() && self.queue.fill.as_mut().is_some_and(|f| std::mem::take(&mut f.ran_out)) {
            return self.next();
        }
        // Off can leave the song playing last, so autoplay's songs are wanted now.
        self.top_up();
        self.prefetch_next();
    }

    pub(super) fn set_repeat(&mut self, repeat: crate::ui::queue::Repeat) {
        if self.jam.guest() {
            return self.toast("Only the host can change repeat in the jam");
        }
        self.queue.repeat = repeat;
        self.top_up();
        self.prefetch_next();
    }
}

/// `at` moved by `ms`, not before the start.
fn shifted(at: Duration, ms: i64) -> Duration {
    Duration::from_millis((at.as_millis() as i64).saturating_add(ms).max(0) as u64)
}

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}
