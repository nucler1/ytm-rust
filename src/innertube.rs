//! Direct InnerTube `/player` call using the visionOS client.
//!
//! As of Oct 2026 this client returns plain (unciphered) stream URLs that need neither
//! signature deobfuscation nor a PO token, and googlevideo serves every byte range for
//! them; the web clients' streams need a PO token or get cut off after 1 MiB, so this
//! is the path for everyone except signed-in Premium accounts (see `webmusic.rs`).
//! Some networks get a YouTube experiment that cuts this client's file URLs off at
//! 1 MiB too (Nov 2026); its HLS segments still play there (`hls_audio`, `hls.rs`).
//! Mirrors yt-dlp's `visionos` client definition; update together if YouTube changes it.

use serde_json::{Value, json};

pub const UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15";

pub struct Stream {
    pub url: String,
    pub size: u64,
    pub duration_ms: u64,
    /// dB above YouTube's -14 LUFS loudness target (positive = louder).
    pub loudness_db: Option<f32>,
    /// Opus in WebM; otherwise AAC in MP4.
    pub opus: bool,
}

/// A stream's loudness in dB above YouTube's -14 LUFS target (positive = louder).
///
/// Prefer `trackAbsoluteLoudnessLkfs` (absolute LKFS, identical across clients and
/// Song/Video), then `format.loudnessDb` / `audioConfig.loudnessDb` converted from the
/// client's `loudnessTargetLkfs` (e.g. -7 on WEB_REMIX vs -14 on visionOS) to -14 LUFS,
/// and finally `perceptualLoudnessDb` (already relative to -14 LUFS, not absolute LKFS).
pub fn loudness(resp: &Value, format: &Value) -> Option<f32> {
    const TARGET_LUFS: f64 = -14.0;
    let a = &resp["playerConfig"]["audioConfig"];
    if let Some(abs_lkfs) = a["trackAbsoluteLoudnessLkfs"].as_f64() {
        return Some((abs_lkfs - TARGET_LUFS) as f32);
    }
    let client_target = a["loudnessTargetLkfs"].as_f64().unwrap_or(TARGET_LUFS);
    if let Some(rel) = format["loudnessDb"].as_f64().or_else(|| a["loudnessDb"].as_f64()) {
        return Some((rel + (client_target - TARGET_LUFS)) as f32);
    }
    a["perceptualLoudnessDb"].as_f64().map(|v| v as f32)
}

/// The Android VR client's queue for an album's playlist (`OLAK5uy_…`). Unlike the web
/// clients, which list a track's music video when it has one, it lists the album's songs.
/// Needs no sign-in or PO token. Mirrors Morphe's "Play albums songs" patch; update together.
pub async fn album_queue(http: &reqwest::Client, playlist_id: &str) -> anyhow::Result<Value> {
    const VERSION: &str = "1.73.21";
    let body = json!({
        "context": {"client": {
            "clientName": "ANDROID_VR",
            "clientVersion": VERSION,
            "deviceMake": "Pico",
            "deviceModel": "A8110",
            "osName": "Android",
            "osVersion": "10",
            "androidSdkVersion": 29,
            // English, so the playlist's title says "Album - …".
            "hl": "en",
            "gl": "US",
        }},
        "playlistId": playlist_id,
        "contentCheckOk": true,
        "racyCheckOk": true,
    });
    Ok(http
        .post("https://youtubei.googleapis.com/youtubei/v1/next?prettyPrint=false")
        .header("User-Agent", format!("com.google.android.apps.youtube.vr.pico/{VERSION} (Linux; U; Android 10; A8110 Build/QKQ1) gzip"))
        .header("X-YouTube-Client-Name", "28")
        .header("X-YouTube-Client-Version", VERSION)
        .timeout(std::time::Duration::from_secs(8))
        .json(&body)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?)
}

/// Audio streaming quality tier (High / Normal / Low).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum AudioQuality {
    /// ~48–70 kbps (Opus 249/250 or HE-AAC 139) — lowest data usage.
    Low,
    /// ~128 kbps (Opus 251 or AAC-LC 140) — balanced quality and bandwidth.
    Normal,
    /// Best available: up to ~256 kbps on Premium (Opus 774 / AAC 141), else ~128–160 kbps.
    #[default]
    High,
}

impl AudioQuality {
    pub const ALL: [Self; 3] = [Self::High, Self::Normal, Self::Low];

    pub fn label(self) -> &'static str {
        match self {
            Self::High => "High",
            Self::Normal => "Normal",
            Self::Low => "Low",
        }
    }

    pub fn detail(self) -> &'static str {
        match self {
            Self::High => "Best available (up to 256 kbps with Premium, 128–160 kbps otherwise).",
            Self::Normal => "Standard ~128 kbps Opus/AAC for balanced quality and data usage.",
            Self::Low => "Data saver (~48–70 kbps) for slower or metered connections.",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::High => "high",
            Self::Normal => "normal",
            Self::Low => "low",
        }
    }

    pub fn from_str_or_legacy(quality: Option<&str>, legacy_hq: Option<&str>) -> Self {
        match quality {
            Some("low") => Self::Low,
            Some("normal") => Self::Normal,
            Some("high") => Self::High,
            _ => match legacy_hq {
                Some("0") => Self::Normal,
                _ => Self::High,
            },
        }
    }

    pub fn to_u8(self) -> u8 {
        match self {
            Self::Low => 0,
            Self::Normal => 1,
            Self::High => 2,
        }
    }

    pub fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Low,
            1 => Self::Normal,
            _ => Self::High,
        }
    }
}

/// `opus`: Opus in WebM (251/250/249) when the song has it, else AAC (140/139).
pub async fn audio_stream(http: &reqwest::Client, video_id: &str, visitor_data: &str, opus: bool, quality: AudioQuality) -> anyhow::Result<Stream> {
    let resp = player(http, video_id, visitor_data).await?;
    let formats = resp["streamingData"]["adaptiveFormats"].as_array().map(Vec::as_slice).unwrap_or_default();
    let itags: &[u64] = match (quality, opus) {
        (AudioQuality::Low, true) => &[249, 250, 139, 140, 251],
        (AudioQuality::Low, false) => &[139, 140],
        (AudioQuality::Normal | AudioQuality::High, true) => &[251, 140, 250, 139, 249],
        (AudioQuality::Normal | AudioQuality::High, false) => &[140, 139],
    };
    itags
        .iter()
        .find_map(|itag| {
            let f = formats.iter().find(|f| f["itag"] == *itag)?;
            log::info!("visionOS: {video_id} itag {itag} ({} kbps)", f["averageBitrate"].as_u64().or(f["bitrate"].as_u64()).unwrap_or(0) / 1000);
            Some(Stream {
                url: f["url"].as_str()?.to_owned(),
                size: f["contentLength"].as_str()?.parse().ok()?,
                duration_ms: f["approxDurationMs"].as_str().and_then(|d| d.parse().ok()).unwrap_or(0),
                loudness_db: loudness(&resp, f),
                opus: matches!(*itag, 774 | 251 | 250 | 249),
            })
        })
        .ok_or_else(|| anyhow::anyhow!("no audio stream in visionOS player response"))
}

/// The AAC stream as HLS segments: what plays where YouTube cuts the visionOS player's
/// progressive URLs off at 1 MiB without a PO token (see `hls.rs`).
pub struct HlsStream {
    /// Each segment's start (s) and URL.
    pub segments: Vec<(f64, String)>,
    pub duration_ms: u64,
    pub loudness_db: Option<f32>,
}

/// HLS audio: itag 234, the AAC-LC of itag 140. (233, HE-AAC, needs SBR, which
/// Symphonia's decoder doesn't do.)
pub async fn hls_audio(http: &reqwest::Client, video_id: &str, visitor_data: &str) -> anyhow::Result<HlsStream> {
    let resp = player(http, video_id, visitor_data).await?;
    let master_url = resp["streamingData"]["hlsManifestUrl"].as_str().ok_or_else(|| anyhow::anyhow!("no HLS manifest in visionOS player response"))?;
    let get = |url: String| async move {
        const MAX_HLS_PLAYLIST_BYTES: usize = 4 * 1024 * 1024;
        let parsed = reqwest::Url::parse(&url)?;
        anyhow::ensure!(
            parsed.scheme() == "https"
                && parsed.host_str().is_some_and(|h| h == "googlevideo.com" || h.ends_with(".googlevideo.com") || h == "youtube.com" || h.ends_with(".youtube.com")),
            "untrusted HLS playlist URL"
        );
        let mut r = http.get(url).header("User-Agent", UA).timeout(std::time::Duration::from_secs(8)).send().await?.error_for_status()?;
        if r.content_length().is_some_and(|n| n > MAX_HLS_PLAYLIST_BYTES as u64) {
            anyhow::bail!("HLS playlist exceeds size limit");
        }
        let mut buf = Vec::new();
        while let Some(chunk) = r.chunk().await? {
            if buf.len().saturating_add(chunk.len()) > MAX_HLS_PLAYLIST_BYTES {
                anyhow::bail!("HLS playlist exceeds size limit");
            }
            buf.extend_from_slice(&chunk);
        }
        anyhow::Ok(String::from_utf8(buf)?)
    };
    let master = get(master_url.to_owned()).await?;
    let media_url = hls_audio_playlist(&master, "234").ok_or_else(|| anyhow::anyhow!("no AAC audio (234) in the HLS manifest"))?;
    let (segments, listed) = hls_segments(&get(media_url).await?);
    anyhow::ensure!(!segments.is_empty(), "empty HLS audio playlist");
    let formats = resp["streamingData"]["adaptiveFormats"].as_array().map(Vec::as_slice).unwrap_or_default();
    let aac = formats.iter().find(|f| f["itag"] == 140);
    let fallback_ms = if listed.is_finite() && listed >= 0.0 { (listed * 1000.0).min(u64::MAX as f64) as u64 } else { 0 };
    let duration_ms = aac.and_then(|f| f["approxDurationMs"].as_str()?.parse().ok()).unwrap_or(fallback_ms);
    log::info!("visionOS: {video_id} HLS itag 234 ({} segments)", segments.len());
    Ok(HlsStream { segments, duration_ms, loudness_db: loudness(&resp, aac.unwrap_or(&Value::Null)) })
}

/// The URI of an HLS master playlist's audio rendition in `group`.
fn hls_audio_playlist(master: &str, group: &str) -> Option<String> {
    let group = format!("GROUP-ID=\"{group}\"");
    master.lines().filter(|l| l.starts_with("#EXT-X-MEDIA:") && l.contains("TYPE=AUDIO") && l.contains(&group)).find_map(|l| {
        let uri = &l[l.find("URI=\"")? + 5..];
        Some(uri[..uri.find('"')?].to_owned())
    })
}

/// A media playlist's segments, each one's start (s, the `#EXTINF` durations before it)
/// and URL, and their length in all.
fn hls_segments(media: &str) -> (Vec<(f64, String)>, f64) {
    let (mut out, mut at, mut dur) = (Vec::new(), 0.0, 0.0);
    for line in media.lines().map(str::trim) {
        if let Some(d) = line.strip_prefix("#EXTINF:") {
            dur = d.split(',').next().and_then(|d| d.trim().parse::<f64>().ok()).filter(|v| v.is_finite() && *v >= 0.0).unwrap_or(0.0);
        } else if !line.is_empty() && !line.starts_with('#') {
            out.push((at, line.to_owned()));
            at += dur;
            dur = 0.0;
        }
    }
    (out, at)
}

/// A video's H.264 in fragmented MP4, the only video this app decodes.
#[derive(Clone, Debug, PartialEq)]
pub struct VideoStream {
    pub url: String,
    pub width: u32,
    pub height: u32,
    /// Last byte of the header.
    pub init_end: u64,
    /// First and last byte of the fragment index.
    pub index: (u64, u64),
}

/// The best of `formats` at most `max_height` tall. Of two as tall, the lower frame rate:
/// a 60 fps video takes twice the decoding, which 720p already can't keep up with.
fn pick_video(formats: &[Value], max_height: u64) -> Option<VideoStream> {
    let range = |v: &Value| Some((v["start"].as_str()?.parse().ok()?, v["end"].as_str()?.parse().ok()?));
    formats
        .iter()
        .filter(|f| f["mimeType"].as_str().is_some_and(|m| m.starts_with("video/mp4") && m.contains("avc1")))
        .filter(|f| f["height"].as_u64().is_some_and(|h| h <= max_height))
        .filter_map(|f| {
            let (_, init_end) = range(&f["initRange"])?;
            let index = range(&f["indexRange"])?;
            let stream = VideoStream {
                url: f["url"].as_str()?.to_owned(),
                width: f["width"].as_u64()? as u32,
                height: f["height"].as_u64()? as u32,
                init_end,
                index,
            };
            let fps = f["fps"].as_u64().unwrap_or(u64::MAX);
            Some((stream, fps))
        })
        .max_by_key(|(s, fps)| (s.height as u64, std::cmp::Reverse(*fps)))
        .map(|(s, _)| s)
}

fn pick_lowest_video(formats: &[Value]) -> Option<VideoStream> {
    let range = |v: &Value| Some((v["start"].as_str()?.parse().ok()?, v["end"].as_str()?.parse().ok()?));
    formats
        .iter()
        .filter(|f| f["mimeType"].as_str().is_some_and(|m| m.starts_with("video/mp4") && m.contains("avc1")))
        .filter_map(|f| {
            let (_, init_end) = range(&f["initRange"])?;
            let index = range(&f["indexRange"])?;
            let stream = VideoStream {
                url: f["url"].as_str()?.to_owned(),
                width: f["width"].as_u64()? as u32,
                height: f["height"].as_u64()? as u32,
                init_end,
                index,
            };
            let fps = f["fps"].as_u64().unwrap_or(u64::MAX);
            Some((stream, fps))
        })
        .min_by_key(|(s, fps)| (s.height as u64, *fps))
        .map(|(s, _)| s)
}

pub async fn video_stream(http: &reqwest::Client, video_id: &str, visitor_data: &str, max_height: u64) -> anyhow::Result<VideoStream> {
    let resp = player(http, video_id, visitor_data).await?;
    let formats = resp["streamingData"]["adaptiveFormats"].as_array().map(Vec::as_slice).unwrap_or_default();
    pick_video(formats, max_height)
        .or_else(|| pick_lowest_video(formats))
        .ok_or_else(|| anyhow::anyhow!("no H.264 video in visionOS player response"))
}

async fn player(http: &reqwest::Client, video_id: &str, visitor_data: &str) -> anyhow::Result<Value> {
    let body = json!({
        "context": {"client": {
            "clientName": "VISIONOS",
            "clientVersion": "1.02",
            "deviceMake": "Apple",
            "deviceModel": "RealityDevice17,1",
            "userAgent": UA,
            "osName": "visionOS",
            "osVersion": "26.5.23O471",
            "hl": "en",
            "gl": "US",
            "visitorData": visitor_data,
        }},
        "videoId": video_id,
        "contentCheckOk": true,
        "racyCheckOk": true,
    });
    let resp: Value = http
        .post("https://www.youtube.com/youtubei/v1/player?prettyPrint=false")
        .header("User-Agent", UA)
        .header("X-YouTube-Client-Name", "101")
        .header("X-YouTube-Client-Version", "1.02")
        .header("X-Goog-Visitor-Id", visitor_data)
        .header("Origin", "https://www.youtube.com")
        .timeout(std::time::Duration::from_secs(8))
        .json(&body)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    let status = &resp["playabilityStatus"];
    if status["status"] != "OK" {
        return Err(Refused {
            status: status["status"].as_str().unwrap_or("UNPLAYABLE").to_owned(),
            reason: status["reason"].as_str().unwrap_or("no reason given").to_owned(),
        }
        .into());
    }
    Ok(resp)
}

/// The player's `playabilityStatus` when it won't play the video: `status` is
/// LOGIN_REQUIRED, UNPLAYABLE, ERROR and so on, `reason` the words it gives.
#[derive(Debug)]
pub struct Refused {
    pub status: String,
    pub reason: String,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.status, self.reason)
    }
}

impl std::error::Error for Refused {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hls_audio_rendition_and_segments() {
        let master = "#EXTM3U\n\
            #EXT-X-MEDIA:URI=\"https://m/itag/233/index.m3u8\",TYPE=AUDIO,GROUP-ID=\"233\",NAME=\"Default\"\n\
            #EXT-X-MEDIA:URI=\"https://m/itag/234/index.m3u8\",TYPE=AUDIO,GROUP-ID=\"234\",NAME=\"Default\",DEFAULT=YES\n\
            #EXT-X-STREAM-INF:BANDWIDTH=149344,CODECS=\"avc1.4D400C,mp4a.40.2\",AUDIO=\"234\"\n\
            https://m/video.m3u8\n";
        assert_eq!(hls_audio_playlist(master, "234").as_deref(), Some("https://m/itag/234/index.m3u8"));
        assert_eq!(hls_audio_playlist(master, "140"), None);
        let media = "#EXTM3U\n#EXT-X-TARGETDURATION:7\n#EXTINF:7.0,\nhttps://s/0\n#EXTINF:7.0,\nhttps://s/1\n#EXTINF:5.04,\nhttps://s/2\n#EXT-X-ENDLIST\n";
        assert_eq!(hls_segments(media), (vec![(0.0, "https://s/0".to_owned()), (7.0, "https://s/1".to_owned()), (14.0, "https://s/2".to_owned())], 19.04));
    }

    #[test]
    fn video_is_the_tallest_h264_within_the_limit() {
        let format = |itag: u64, mime: &str, height: u64| json!({"itag": itag, "mimeType": mime, "height": height, "width": height * 16 / 9, "url": format!("u{itag}"), "initRange": {"start": "0", "end": "740"}, "indexRange": {"start": "741", "end": "2000"}});
        let formats = [format(137, "video/mp4; codecs=\"avc1.640028\"", 1080), format(136, "video/mp4; codecs=\"avc1.4D401F\"", 720), format(135, "video/mp4; codecs=\"avc1.4D401E\"", 480), format(247, "video/webm; codecs=\"vp9\"", 720), format(398, "video/mp4; codecs=\"av01.0.05M.08\"", 720)];
        let v = pick_video(&formats, 720).unwrap();
        assert_eq!((v.url.as_str(), v.height, v.init_end, v.index), ("u136", 720, 740, (741, 2000)));
        assert_eq!(pick_video(&formats, 480).unwrap().url, "u135");
        assert_eq!(pick_video(&formats, 100), None);
        assert_eq!(pick_video(&formats[3..], 1080), None);
        // The 30 fps one of the same height, whichever comes first.
        let at = |itag: u64, fps: u64| {
            let mut f = format(itag, "video/mp4; codecs=\"avc1.4D401F\"", 720);
            f["fps"] = json!(fps);
            f
        };
        assert_eq!(pick_video(&[at(298, 60), at(136, 30)], 720).unwrap().url, "u136");
        assert_eq!(pick_video(&[at(136, 30), at(298, 60)], 720).unwrap().url, "u136");
    }

    #[test]
    fn loudness_matches_song_and_video_across_clients() {
        // 1. Absolute LKFS: identical across -14 and -7 client targets
        let song_vision = json!({"playerConfig": {"audioConfig": {"trackAbsoluteLoudnessLkfs": -8.5, "loudnessTargetLkfs": -14.0}}});
        let song_web = json!({"playerConfig": {"audioConfig": {"trackAbsoluteLoudnessLkfs": -8.5, "loudnessTargetLkfs": -7.0}}});
        assert!((loudness(&song_vision, &Value::Null).unwrap() - 5.5).abs() < 0.001);
        assert!((loudness(&song_web, &Value::Null).unwrap() - 5.5).abs() < 0.001);

        // 2. Relative loudnessDb adjusted from WEB_REMIX (-7 LUFS) to -14 LUFS
        let web_rel = json!({"playerConfig": {"audioConfig": {"loudnessDb": -5.0, "loudnessTargetLkfs": -7.0}}});
        assert!((loudness(&web_rel, &Value::Null).unwrap() - 2.0).abs() < 0.001);

        // 3. Music video with only perceptualLoudnessDb (already relative to -14 LUFS, must NOT subtract -14)
        let video_perceptual = json!({"playerConfig": {"audioConfig": {"perceptualLoudnessDb": -1.0}}});
        assert!((loudness(&video_perceptual, &Value::Null).unwrap() - (-1.0)).abs() < 0.001);
    }
}
