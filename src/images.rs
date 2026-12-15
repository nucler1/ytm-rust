//! egui loaders for `https://` thumbnails: the download (on the backend runtime), and
//! the textures made from them, kept under a memory budget.
//!
//! Reusing the backend's reqwest client avoids a second HTTP/TLS stack in the binary.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::load::{Bytes, BytesLoadResult, BytesLoader, BytesPoll, ImagePoll, LoadError, SizeHint, SizedTexture, TextureLoadResult, TextureLoader, TexturePoll};
use egui::{TextureHandle, TextureOptions, Vec2};

use crate::backend::Backend;

/// A failed download is tried again when it's next needed after this long.
const RETRY_AFTER: Duration = Duration::from_secs(30);
/// Thumbnails up to this size are also kept on disk, so the next launch shows them at
/// once (the account picture, playlist covers, the home feed).
const DISK_MAX_FILE: usize = 256 * 1024;
/// The disk cache is trimmed to this, oldest first, at launch.
const DISK_BUDGET: u64 = 64 * 1024 * 1024;
/// A page full of covers doesn't ask for them all at once.
const MAX_DOWNLOADS: usize = 4;
/// Downloaded pictures not made into textures yet, kept in memory.
const BYTES_BUDGET: usize = 256 * 1024;
/// Maximum size of a single downloaded cover/banner image (separate from the in-memory eviction budget).
const MAX_IMAGE_BYTES: usize = 2 * 1024 * 1024;

enum Entry {
    Pending,
    Ready(Arc<[u8]>, Option<String>),
    Failed(String, Instant),
}

fn is_http(uri: &str) -> bool {
    uri.starts_with("https://") || uri.starts_with("http://")
}

/// A downloaded song's cover, read from its file: this and the song's id.
pub const FILE_COVER: &str = "song-cover://";

pub struct HttpImages {
    backend: Backend,
    cache: Arc<Mutex<HashMap<String, Entry>>>,
    dir: std::path::PathBuf,
    /// Downloads wait for one of these.
    turns: Arc<tokio::sync::Semaphore>,
}

impl HttpImages {
    pub fn new(backend: Backend) -> Self {
        let dir = backend.data_dir().join("thumbs");
        let dir_init = dir.clone();
        std::thread::Builder::new().name("thumbs-trim".into()).stack_size(256 * 1024).spawn(move || {
            let _ = std::fs::create_dir_all(&dir_init);
            trim(&dir_init);
        }).ok();
        Self { backend, cache: Default::default(), dir, turns: Arc::new(tokio::sync::Semaphore::new(MAX_DOWNLOADS)) }
    }
}

/// A download's outcome, unless `uri` was forgotten while in flight. Pictures that never
/// become a texture (one that can't be decoded) would otherwise stay: past the budget,
/// others go. One still wanted just comes again, mostly from the disk.
fn store(cache: &Mutex<HashMap<String, Entry>>, uri: &str, entry: Entry) {
    let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
    let Some(slot) = cache.get_mut(uri) else { return };
    *slot = entry;
    let mut total: usize = cache.values().map(|e| if let Entry::Ready(b, _) = e { b.len() } else { 0 }).sum();
    if total <= BYTES_BUDGET {
        return;
    }
    cache.retain(|k, e| {
        let Entry::Ready(b, _) = e else { return true };
        if total <= BYTES_BUDGET || k == uri {
            return true;
        }
        total = total.saturating_sub(b.len());
        false
    });
}

/// Where `uri` is kept on disk. Thumbnail URLs change when the picture does.
fn disk_path(dir: &std::path::Path, uri: &str) -> std::path::PathBuf {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    uri.hash(&mut h);
    dir.join(format!("{:016x}", h.finish()))
}

/// Keep the disk cache under its budget, dropping the least recently used files.
fn trim(dir: &std::path::Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<_> = rd
        .flatten()
        .filter_map(|f| {
            let m = f.metadata().ok()?;
            Some((m.modified().ok()?, m.len(), f.path()))
        })
        .collect();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    files.sort();
    for (_, len, path) in files {
        if total <= DISK_BUDGET {
            break;
        }
        if std::fs::remove_file(path).is_ok() {
            total = total.saturating_sub(len);
        }
    }
}

impl BytesLoader for HttpImages {
    fn id(&self) -> &str {
        egui::generate_loader_id!(HttpImages)
    }

    fn load(&self, _ctx: &egui::Context, uri: &str) -> BytesLoadResult {
        if !is_http(uri) && !uri.starts_with(FILE_COVER) {
            return Err(LoadError::NotSupported);
        }
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        match cache.get(uri) {
            Some(Entry::Ready(bytes, mime)) => {
                return Ok(BytesPoll::Ready {
                    size: None,
                    bytes: Bytes::Shared(bytes.clone()),
                    mime: mime.clone(),
                });
            }
            Some(Entry::Pending) => return Ok(BytesPoll::Pending { size: None }),
            Some(Entry::Failed(e, at)) if at.elapsed() < RETRY_AFTER => return Err(LoadError::Loading(e.clone())),
            Some(Entry::Failed(..)) | None => {}
        }
        cache.insert(uri.to_owned(), Entry::Pending);
        drop(cache);

        let (http, cache, uri, backend) =
            (self.backend.http(), self.cache.clone(), uri.to_owned(), self.backend.clone());
        let turns = self.turns.clone();
        let file = disk_path(&self.dir, &uri);
        self.backend.spawn(async move {
            // From the song's file, which is kept anyway: not copied to the disk cache.
            if let Some(id) = uri.strip_prefix(FILE_COVER).map(str::to_owned) {
                let entry = match tokio::task::spawn_blocking(move || crate::downloads::cover(&id)).await {
                    Ok(Some(bytes)) => Entry::Ready(Arc::from(bytes), None),
                    _ => Entry::Failed("no cover in the file".into(), Instant::now()),
                };
                store(&cache, &uri, entry);
                backend.wake();
                return;
            }
            let file_read = file.clone();
            if let Ok(Some(bytes)) = tokio::task::spawn_blocking(move || {
                if std::fs::metadata(&file_read).is_ok_and(|m| m.len() <= BYTES_BUDGET as u64)
                    && let Ok(bytes) = std::fs::read(&file_read)
                {
                    // Touch it, so trimming drops pictures that aren't used any more.
                    let _ = std::fs::File::options().write(true).open(&file_read).and_then(|f| f.set_modified(std::time::SystemTime::now()));
                    Some(bytes)
                } else {
                    None
                }
            })
            .await
            {
                store(&cache, &uri, Entry::Ready(Arc::from(bytes), None));
                backend.wake();
                return;
            }
            let res = async {
                let _turn = turns.acquire().await;
                let mut resp = http.get(&uri).timeout(Duration::from_secs(15)).send().await?.error_for_status()?;
                let mime = resp
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned);
                if resp.content_length().is_some_and(|l| l > MAX_IMAGE_BYTES as u64) {
                    anyhow::bail!("image exceeds {MAX_IMAGE_BYTES} byte limit");
                }
                let mut buf = Vec::new();
                while let Some(chunk) = resp.chunk().await? {
                    if buf.len().saturating_add(chunk.len()) > MAX_IMAGE_BYTES {
                        anyhow::bail!("image exceeds {MAX_IMAGE_BYTES} byte limit");
                    }
                    buf.extend_from_slice(&chunk);
                }
                anyhow::Ok((buf, mime))
            }
            .await;
            let entry = match res {
                Ok((bytes, mime)) => {
                    let shared: Arc<[u8]> = Arc::from(bytes);
                    if shared.len() <= DISK_MAX_FILE {
                        let disk_bytes = shared.clone();
                        let _ = tokio::task::spawn_blocking(move || write_atomic(&file, &disk_bytes)).await;
                    }
                    Entry::Ready(shared, mime)
                }
                Err(e) => Entry::Failed(e.to_string(), Instant::now()),
            };
            store(&cache, &uri, entry);
            backend.wake();
        });
        Ok(BytesPoll::Pending { size: None })
    }

    fn forget(&self, uri: &str) {
        self.cache.lock().unwrap_or_else(|e| e.into_inner()).remove(uri);
    }

    fn forget_all(&self) {
        let mut c = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        c.clear();
        c.shrink_to_fit();
    }

    fn byte_size(&self) -> usize {
        self.cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .map(|e| match e {
                Entry::Ready(b, _) => b.len(),
                _ => 0,
            })
            .sum()
    }

    fn has_pending(&self) -> bool {
        self.cache.lock().unwrap_or_else(|e| e.into_inner()).values().any(|e| matches!(e, Entry::Pending))
    }
}

/// GPU memory the thumbnails may keep before the least recently drawn are dropped.
const TEXTURE_BUDGET: usize = 768 * 1024;
/// Maximum dimension (px) for uploaded cover/banner textures: downscaling 1200x1200 covers
/// to 384x384 cuts RGBA memory & GL shadow copies from 5.76 MB to 576 KB (-90%) with sharp visuals.
const MAX_TEXTURE_DIM: usize = 384;
/// A big picture not drawn for this long is dropped even under the budget: one per song
/// played would otherwise pile up until it. It comes back from the disk cache when next shown.
const BIG: usize = 128 * 1024;
const BIG_UNUSED: Duration = Duration::from_secs(4);

fn downscale_if_large(image: Arc<egui::ColorImage>, max_dim: usize) -> Arc<egui::ColorImage> {
    let [w, h] = image.size;
    let longest = w.max(h);
    if longest <= max_dim || w == 0 || h == 0 || image.pixels.len() < w * h {
        return image;
    }
    let nw = ((w * max_dim) / longest).max(1);
    let nh = ((h * max_dim) / longest).max(1);
    let mut pixels = Vec::with_capacity(nw * nh);
    for ny in 0..nh {
        let y0 = (ny * h) / nh;
        let y1 = (((ny + 1) * h) / nh).max(y0 + 1).min(h);
        for nx in 0..nw {
            let x0 = (nx * w) / nw;
            let x1 = (((nx + 1) * w) / nw).max(x0 + 1).min(w);
            let (mut r, mut g, mut b, mut a, mut count) = (0u32, 0u32, 0u32, 0u32, 0u32);
            for y in y0..y1 {
                let row = y * w;
                for x in x0..x1 {
                    let c = image.pixels[row + x];
                    r += u32::from(c.r());
                    g += u32::from(c.g());
                    b += u32::from(c.b());
                    a += u32::from(c.a());
                    count += 1;
                }
            }
            let c = count.max(1);
            pixels.push(egui::Color32::from_rgba_premultiplied(
                (r / c) as u8,
                (g / c) as u8,
                (b / c) as u8,
                (a / c) as u8,
            ));
        }
    }
    Arc::new(egui::ColorImage {
        size: [nw, nh],
        source_size: image.source_size,
        pixels,
    })
}

struct Texture {
    handle: TextureHandle,
    options: TextureOptions,
    size: Vec2,
    last_used: u64,
    /// When it was last drawn.
    drawn: Instant,
}

#[derive(Default)]
struct TextureState {
    pass: u64,
    cache: HashMap<String, Texture>,
}

/// Texture loader for `https://` images (and bundled previews). Unlike egui's default one it drops the
/// downloaded and decoded copies once the texture exists (only the GPU copy is
/// needed), and it keeps the textures under [`TEXTURE_BUDGET`] by evicting the ones
/// not drawn for longest, so browsing for hours doesn't grow without bound and nothing
/// on screen is ever thrown away.
#[derive(Default)]
pub struct Textures {
    state: Mutex<TextureState>,
}

impl TextureLoader for Textures {
    fn id(&self) -> &str {
        egui::generate_loader_id!(Textures)
    }

    fn load(&self, ctx: &egui::Context, uri: &str, options: TextureOptions, size_hint: SizeHint) -> TextureLoadResult {
        // Also the bundled theme covers and icon previews: egui's own loader would keep
        // each one decoded, as well as its texture, until the app closes.
        if !is_http(uri) && !uri.starts_with(FILE_COVER) && !uri.starts_with(PLAYLIST_COVER_PREFIX) && !uri.starts_with("bytes://theme-cover/") && !uri.starts_with("bytes://app-icon/") {
            return Err(LoadError::NotSupported);
        }
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let pass = state.pass;
            if let Some(t) = state.cache.get_mut(uri).filter(|t| t.options == options) {
                t.last_used = pass;
                t.drawn = Instant::now();
                return Ok(TexturePoll::Ready { texture: SizedTexture::new(t.handle.id(), t.size) });
            }
        }
        let polled = match ctx.try_load_image(uri, size_hint) {
            Ok(p) => p,
            Err(e) => {
                let loaders = ctx.loaders();
                for l in loaders.bytes.lock().iter() {
                    l.forget(uri);
                }
                for l in loaders.image.lock().iter() {
                    l.forget(uri);
                }
                return Err(e);
            }
        };
        match polled {
            ImagePoll::Pending { size } => Ok(TexturePoll::Pending { size }),
            ImagePoll::Ready { image } => {
                let size = image.source_size;
                let image = downscale_if_large(image, MAX_TEXTURE_DIM);
                let handle = ctx.load_texture(uri, image, options);
                let texture = SizedTexture::new(handle.id(), size);
                let loaders = ctx.loaders();
                for l in loaders.bytes.lock().iter() {
                    l.forget(uri);
                }
                for l in loaders.image.lock().iter() {
                    l.forget(uri);
                }
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                let last_used = state.pass;
                state.cache.insert(uri.to_owned(), Texture { handle, options, size, last_used, drawn: Instant::now() });
                Ok(TexturePoll::Ready { texture })
            }
        }
    }

    fn forget(&self, uri: &str) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).cache.remove(uri);
    }

    fn forget_all(&self) {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        s.cache.clear();
        s.cache.shrink_to_fit();
    }

    fn end_pass(&self, pass_index: u64) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.pass = pass_index;
        state.cache.retain(|_, t| t.handle.byte_size() < BIG || t.drawn.elapsed() < BIG_UNUSED);
        let mut total = state.cache.values().map(|t| t.handle.byte_size()).sum::<usize>();
        if total <= TEXTURE_BUDGET {
            return;
        }
        // Oldest first; anything drawn in the last couple of frames stays.
        let mut old: Vec<(u64, String)> = state.cache.iter().filter(|(_, t)| t.last_used + 2 < pass_index).map(|(k, t)| (t.last_used, k.clone())).collect();
        old.sort_unstable();
        for (_, uri) in old {
            if total <= TEXTURE_BUDGET * 3 / 4 {
                break;
            }
            if let Some(t) = state.cache.remove(&uri) {
                total = total.saturating_sub(t.handle.byte_size());
            }
        }
    }

    fn byte_size(&self) -> usize {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).cache.values().map(|t| t.handle.byte_size()).sum()
    }
}


fn write_atomic(file: &std::path::Path, bytes: &[u8]) -> bool {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT_TMP: AtomicU64 = AtomicU64::new(0);
    let Some(dir) = file.parent() else { return false };
    let tmp = dir.join(format!(".tmp-{}-{}", std::process::id(), NEXT_TMP.fetch_add(1, Ordering::Relaxed)));
    if std::fs::write(&tmp, bytes).is_ok() {
        if std::fs::rename(&tmp, file).is_ok() {
            return true;
        }
        #[cfg(windows)]
        {
            let _ = std::fs::remove_file(file);
            if std::fs::rename(&tmp, file).is_ok() {
                return true;
            }
        }
        let _ = std::fs::remove_file(&tmp);
    }
    std::fs::write(file, bytes).is_ok()
}

// ------------------------------------------------------------ custom playlist covers

const PLAYLIST_COVER_PREFIX: &str = "playlist-cover://";
const PLAYLIST_COVER_MAX_PX: u32 = 512;

struct PlaylistCoverState {
    dir: std::path::PathBuf,
    /// Map of sanitized playlist ID -> version counter (bumped on each update so egui reloads).
    versions: HashMap<String, u64>,
}

static PLAYLIST_COVERS: std::sync::OnceLock<Mutex<PlaylistCoverState>> = std::sync::OnceLock::new();

fn sanitize_playlist_id(id: &str) -> String {
    id.strip_prefix("VL")
        .unwrap_or(id)
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
        .collect()
}

fn cover_state() -> Option<&'static Mutex<PlaylistCoverState>> {
    PLAYLIST_COVERS.get()
}

/// Initialize the custom playlist cover registry from `<data_dir>/playlist_covers/`.
pub fn init_playlist_covers(data_dir: &std::path::Path) {
    let dir = data_dir.join("playlist_covers");
    let mut versions = HashMap::new();
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for entry in rd.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("png")
                && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
            {
                versions.insert(stem.to_owned(), 1);
            }
        }
    }
    let _ = PLAYLIST_COVERS.set(Mutex::new(PlaylistCoverState { dir, versions }));
}

/// Re-scan `<data_dir>/playlist_covers/` after a backup restore and bump versions so egui reloads.
pub fn reload_playlist_covers() {
    let Some(lock) = cover_state() else {
        return;
    };
    let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
    let mut found = std::collections::HashSet::new();
    if let Ok(rd) = std::fs::read_dir(&st.dir) {
        for entry in rd.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("png")
                && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
            {
                let key = sanitize_playlist_id(stem);
                if !key.is_empty() {
                    found.insert(key.clone());
                    let next = st.versions.get(&key).copied().unwrap_or(0) + 1;
                    st.versions.insert(key, next);
                }
            }
        }
    }
    st.versions.retain(|k, _| found.contains(k));
}

/// Return the `bytes://playlist-cover/...` URI if playlist `id` has a custom local cover.
pub fn playlist_cover_uri(id: &str) -> Option<String> {
    let key = sanitize_playlist_id(id);
    if key.is_empty() {
        return None;
    }
    let st = cover_state()?.lock().unwrap_or_else(|e| e.into_inner());
    let ver = *st.versions.get(&key)?;
    Some(format!("{PLAYLIST_COVER_PREFIX}{key}-v{ver}.png"))
}

/// Whether playlist `id` currently has a custom local cover image.
pub fn has_playlist_cover(id: &str) -> bool {
    playlist_cover_uri(id).is_some()
}

fn save_playlist_cover_img(id: &str, img: image::DynamicImage) -> anyhow::Result<(Option<String>, String)> {
    let key = sanitize_playlist_id(id);
    if key.is_empty() {
        anyhow::bail!("Invalid playlist ID");
    }
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        anyhow::bail!("Image has zero dimensions");
    }
    let side = w.min(h);
    let cropped = img.crop_imm((w - side) / 2, (h - side) / 2, side, side);
    let resized = if side > PLAYLIST_COVER_MAX_PX {
        cropped.resize_exact(PLAYLIST_COVER_MAX_PX, PLAYLIST_COVER_MAX_PX, image::imageops::FilterType::Lanczos3)
    } else {
        cropped
    };
    let mut png_bytes = Vec::new();
    resized.write_to(&mut std::io::Cursor::new(&mut png_bytes), image::ImageFormat::Png)?;

    let Some(lock) = cover_state() else {
        anyhow::bail!("Playlist cover storage not initialized");
    };
    let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
    std::fs::create_dir_all(&st.dir)?;
    let dest = st.dir.join(format!("{key}.png"));
    if !write_atomic(&dest, &png_bytes) {
        std::fs::write(&dest, &png_bytes)?;
    }
    let old_uri = st.versions.get(&key).map(|v| format!("{PLAYLIST_COVER_PREFIX}{key}-v{v}.png"));
    let next_ver = st.versions.get(&key).copied().unwrap_or(0) + 1;
    st.versions.insert(key.clone(), next_ver);
    let new_uri = format!("{PLAYLIST_COVER_PREFIX}{key}-v{next_ver}.png");
    Ok((old_uri, new_uri))
}

/// Center-crop and resize `src_path` (PNG/JPEG/WebP) to at most 512x512 PNG, save it under
/// `<data_dir>/playlist_covers/<id>.png`, and return `(old_uri_to_forget, new_uri)`.
fn cover_decode_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(64 * 1024 * 1024);
    limits
}

pub fn set_playlist_cover(id: &str, src_path: &std::path::Path) -> anyhow::Result<(Option<String>, String)> {
    const MAX_COVER_BYTES: u64 = 24 * 1024 * 1024;
    let meta = std::fs::metadata(src_path)?;
    anyhow::ensure!(meta.len() <= MAX_COVER_BYTES, "Cover image is too large (max 24 MB)");
    let mut reader = image::ImageReader::open(src_path)?.with_guessed_format()?;
    reader.limits(cover_decode_limits());
    let img = reader.decode()?;
    save_playlist_cover_img(id, img)
}

/// Decode image `bytes` (PNG/JPEG/WebP), center-crop and resize to at most 512x512 PNG, and save
/// as the custom cover for playlist `id` (used when importing playlists from Spotify).
pub fn set_playlist_cover_bytes(id: &str, bytes: &[u8]) -> anyhow::Result<(Option<String>, String)> {
    const MAX_COVER_BYTES: usize = 24 * 1024 * 1024;
    anyhow::ensure!(bytes.len() <= MAX_COVER_BYTES, "Cover image is too large (max 24 MB)");
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
    reader.limits(cover_decode_limits());
    let img = reader.decode()?;
    save_playlist_cover_img(id, img)
}

/// Remove the custom cover image for playlist `id`, returning the old URI to evict from egui.
pub fn remove_playlist_cover(id: &str) -> Option<String> {
    let key = sanitize_playlist_id(id);
    let lock = cover_state()?;
    let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
    let ver = st.versions.remove(&key)?;
    let _ = std::fs::remove_file(st.dir.join(format!("{key}.png")));
    Some(format!("{PLAYLIST_COVER_PREFIX}{key}-v{ver}.png"))
}

/// Memory-efficient `BytesLoader` serving `bytes://playlist-cover/<key>-v<ver>.png` directly
/// from disk on demand; `Textures` uploads the GPU texture and immediately forgets the bytes.
pub struct PlaylistCoverLoader {
    dir: std::path::PathBuf,
}

impl PlaylistCoverLoader {
    pub fn new(data_dir: &std::path::Path) -> Self {
        init_playlist_covers(data_dir);
        Self { dir: data_dir.join("playlist_covers") }
    }
}

impl BytesLoader for PlaylistCoverLoader {
    fn id(&self) -> &str {
        egui::generate_loader_id!(PlaylistCoverLoader)
    }

    fn load(&self, _ctx: &egui::Context, uri: &str) -> BytesLoadResult {
        let Some(rest) = uri.strip_prefix(PLAYLIST_COVER_PREFIX) else {
            return Err(LoadError::NotSupported);
        };
        let stem = rest.strip_suffix(".png").unwrap_or(rest);
        let key = match stem.rsplit_once("-v") {
            Some((k, _)) => k,
            None => stem,
        };
        if key.is_empty() || key.contains(['/', '\\', '.']) {
            return Err(LoadError::Loading("Invalid playlist cover key".into()));
        }
        let path = self.dir.join(format!("{key}.png"));
        match std::fs::read(&path) {
            Ok(bytes) => Ok(BytesPoll::Ready {
                size: None,
                bytes: Bytes::Shared(Arc::from(bytes)),
                mime: Some("image/png".to_owned()),
            }),
            Err(e) => Err(LoadError::Loading(format!("Failed to read playlist cover: {e}"))),
        }
    }

    fn forget(&self, _uri: &str) {}
    fn forget_all(&self) {}
    fn byte_size(&self) -> usize { 0 }
}
