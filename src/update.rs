//! Automatic updates from GitHub Releases (`nucler1/ytm-rust`).
//!
//! The installed app (Inno Setup, per-user) checks the latest release at startup and
//! every few hours, downloads a newer installer in the background, and runs it
//! silently when the app closes, or right away when the user picks "Restart to
//! update". The portable build (a `portable.txt` beside the exe) downloads the new
//! portable zip instead and swaps the exe in place as it closes. On Linux, a copy
//! put in place by `install.sh` (an `install.txt` beside the binary) downloads the new
//! tarball and renames the new binary over itself as it closes. On macOS, the copy
//! installed from the disk image downloads the new one and puts the app from it in
//! place of its own as it closes. A copy from the Linux .deb (a `deb.txt` beside the
//! binary, in /usr/lib/ytm-rs) can't replace itself: it only says a new version is out
//! ([`State::Available`]), and the new .deb installs over it. The Arch package (a
//! `pacman.txt` there instead) does the same with the new package. Every platform has a portable build too (a
//! `portable.txt` marker; inside the app bundle on macOS), which updates from the
//! portable download. Dev builds never update themselves.
//!
//! Nothing waits a fixed time for the app to exit. The installer is run by a copy of
//! this exe staged in the updates folder ([`apply_main`]), which waits for this process
//! to exit, runs the installer, and starts the app again. A relaunch is passed this
//! process's id ([`start_after_exit`]) and waits for it to exit before going on.
//!
//! Release notes (the release's Markdown body) are kept per version: the one a check
//! finds, and any other on request ([`Updater::notes`]), for the update dialog, the
//! card shown after updating and Settings.
//!
//! Two channels: stable follows the latest published release; nightly also takes the
//! prereleases built from main every night there are new changes (tagged
//! `v<version>-nightly.<date>`, see the release workflow), whichever is newer. A nightly
//! build knows it is one from `YTM_NIGHTLY`, set when it was built. Switching back to
//! stable from a nightly installs the latest stable release, though its version is lower.
//!
//! Dev hooks: `YTM_UPDATE_FORCE=1` treats any build as installed; `YTM_UPDATE_AS=<ver>`
//! pretends to be that version; `YTM_UPDATE_DRYRUN=1` logs the install command
//! instead of running it; `YTM_UPDATE_FEED=<url>` reads the release (or the list of
//! releases) from there.

use std::cmp::Ordering;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

#[allow(dead_code)]
const LATEST: &str = "https://api.github.com/repos/nucler1/ytm-rust/releases/latest";
const ALL_RELEASES: &str = "https://api.github.com/repos/nucler1/ytm-rust/releases";
const BY_TAG: &str = "https://api.github.com/repos/nucler1/ytm-rust/releases/tags/v";
#[allow(dead_code)]
pub const RELEASES: &str = "https://github.com/nucler1/ytm-rust/releases";

/// The first argument of the staged helper (see [`apply_main`]).
const APPLY_FLAG: &str = "--apply-update";
/// `--after=<pid>`: wait for that process to exit first (see [`wait_for_predecessor`]).
const AFTER_FLAG: &str = "--after=";
/// The staged helper, and the note it leaves when an install fails, in the updates folder.
#[cfg_attr(not(windows), allow(dead_code))]
const HELPER: &str = "update.exe";
const FAILED: &str = "install-failed.txt";

/// Release notes by version: `None` while fetching or when there are none.
type Notes = Arc<Mutex<std::collections::HashMap<String, Option<String>>>>;

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Idle,
    Checking,
    UpToDate,
    Downloading { version: String, percent: u8 },
    /// `installer` is the setup exe, or for the portable build the new ytm-rs.exe.
    Ready { version: String, installer: PathBuf },
    /// A newer version is out, for a copy that can't install it itself (the .deb):
    /// `url` is its .deb.
    Available { version: String, url: String },
    Failed(String),
}

#[derive(Clone)]
pub struct Updater {
    state: Arc<Mutex<State>>,
    dir: PathBuf,
    wake: Arc<dyn Fn() + Send + Sync>,
    notes: Notes,
    /// Total downloads of every release asset: None until asked, Some(None) while fetching.
    #[allow(dead_code)]
    downloads: Arc<Mutex<Option<Option<u64>>>>,
    /// The nightly channel, rather than stable.
    nightly: Arc<AtomicBool>,
}

/// What a nightly's version has between the base version and its build number.
const NIGHTLY: &str = "-nightly.";

/// The version this was built as: a nightly build adds its build number.
pub fn build_version() -> String {
    match option_env!("YTM_NIGHTLY").filter(|n| !n.is_empty()) {
        Some(n) => format!("{}{NIGHTLY}{n}", env!("CARGO_PKG_VERSION")),
        None => env!("CARGO_PKG_VERSION").to_owned(),
    }
}

pub fn current_version() -> String {
    std::env::var("YTM_UPDATE_AS").unwrap_or_else(|_| build_version())
}

/// Whether `version` is a nightly build's.
pub fn is_nightly(version: &str) -> bool {
    version.contains(NIGHTLY)
}

/// Whether this copy was installed by the installer (which leaves its uninstaller
/// beside the exe, or on Linux `install.sh` its `install.txt`), or on macOS runs from
/// an app bundle that isn't the portable one, so it's safe to update in place.
pub fn installed() -> bool {
    if std::env::var_os("YTM_UPDATE_FORCE").is_some() {
        return true;
    }
    let Ok(exe) = std::env::current_exe() else { return false };
    if cfg!(target_os = "macos") {
        return bundle_of(&exe).is_some() && portable_dir().is_none();
    }
    if cfg!(windows) && portable_dir().is_none() {
        return true;
    }
    let marker = if cfg!(windows) { "unins000.exe" } else { "install.txt" };
    exe.parent().is_some_and(|d| d.join(marker).exists())
}

/// Whether this copy was installed from the .deb, which marks it with `deb.txt` beside
/// the binary. Apt owns it, so it never replaces itself.
pub fn deb() -> bool {
    static DEB: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *DEB.get_or_init(|| cfg!(target_os = "linux") && std::env::current_exe().ok().and_then(|e| Some(e.parent()?.join("deb.txt").exists())).unwrap_or(false))
}

/// Whether this copy was installed from the Arch package, which marks it with
/// `pacman.txt` beside the binary. Pacman owns it, so like the .deb it never replaces
/// itself.
pub fn pacman() -> bool {
    static PACMAN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *PACMAN.get_or_init(|| cfg!(target_os = "linux") && std::env::current_exe().ok().and_then(|e| Some(e.parent()?.join("pacman.txt").exists())).unwrap_or(false))
}

/// Whether a package manager owns this copy (the .deb or the Arch package): it only
/// says a new version is out.
pub fn packaged() -> bool {
    deb() || pacman()
}

/// What to do with the new version, for a copy a package manager owns.
pub fn package_step() -> &'static str {
    if pacman() {
        "Download the new package and install it over this one with sudo pacman -U."
    } else {
        "Download the new .deb and open it to install it over this one."
    }
}

/// On Linux, another copy installed the other way (one from install.sh beside the
/// .deb's or the Arch package's, or the other way round), which would otherwise be left
/// behind: the menu and the `ytm-rs` command open the install.sh one. What it's from,
/// and the command that removes it.
pub fn other_copy() -> Option<(&'static str, &'static str)> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    if packaged() {
        home.join(".local/lib/youtube-music/install.txt").exists().then_some(("install.sh", "~/.local/lib/youtube-music/install.sh --uninstall"))
    } else if !installed() {
        None
    } else if Path::new("/usr/lib/youtube-music/deb.txt").exists() {
        Some(("the .deb", "sudo apt remove youtube-music"))
    } else {
        Path::new("/usr/lib/youtube-music/pacman.txt").exists().then_some(("the Arch package", "sudo pacman -R youtube-music"))
    }
}

/// A version as the .deb has it: a nightly (`0.3.0-nightly.20261111`) comes after its
/// version there too (`0.3.0+nightly.20261111`).
pub fn deb_version(version: &str) -> String {
    version.replacen(NIGHTLY, "+nightly.", 1)
}

/// The Arch package's file, as linux/arch.sh builds it: pkgver can't have a hyphen, so
/// a nightly (`0.3.0-nightly.20261111`) is `0.3.0.nightly.20261111`, which pacman puts
/// after its version too.
fn pacman_package(version: &str, arch: &str) -> String {
    format!("ytm-rs-{}-1-{arch}.pkg.tar.zst", version.replace('-', "."))
}

/// The `.app` bundle a binary is in (`X.app/Contents/MacOS/ytm-rs`).
fn bundle_of(exe: &Path) -> Option<&Path> {
    exe.ancestors().nth(3).filter(|a| a.extension().is_some_and(|x| x == "app"))
}

/// The release asset this copy updates from.
fn asset_name(version: &str) -> String {
    let portable = portable_dir().is_some();
    let arch = std::env::consts::ARCH;
    if cfg!(target_os = "linux") && pacman() {
        return pacman_package(version, arch);
    }
    if cfg!(target_os = "linux") && deb() {
        let arch = if arch == "x86_64" { "amd64" } else if arch == "aarch64" { "arm64" } else { arch };
        return format!("ytm-rs_{}_{arch}.deb", deb_version(version));
    }
    if cfg!(target_os = "linux") {
        let kind = if portable { "portable-" } else { "" };
        return format!("ytm-rs-{kind}{version}-linux-{arch}.tar.gz");
    }
    // ARM64 Windows builds have their own assets; x64 keeps the original names.
    let (suffix, setup) = if cfg!(target_os = "macos") {
        (format!("-macos-{arch}"), "dmg")
    } else {
        (if cfg!(target_arch = "aarch64") { "-arm64" } else { "" }.to_owned(), "exe")
    };
    if portable { format!("ytm-rs-portable-{version}{suffix}.zip") } else { format!("ytm-rs-setup-{version}{suffix}.{setup}") }
}

fn valid_asset_filename(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains(':')
}

/// Find the release asset for this build: exact `want` first, then Windows installer/portable
/// naming variants (such as `YouTube.Music.Setup.exe`).
fn pick_asset<'a>(assets: &'a [serde_json::Value], want: &str, portable: bool) -> Option<&'a serde_json::Value> {
    if let Some(exact) = assets.iter().find(|x| x["name"].as_str() == Some(want)) {
        return Some(exact);
    }
    if cfg!(windows) {
        let is_arm64 = cfg!(target_arch = "aarch64");
        let arch_ok = |lower: &str| {
            let has_arm64 = lower.contains("arm64") || lower.contains("aarch64");
            has_arm64 == is_arm64
        };
        if portable {
            return assets
                .iter()
                .find(|x| {
                    x["name"].as_str().is_some_and(|n| {
                        let lower = n.to_ascii_lowercase();
                        arch_ok(&lower) && lower.ends_with(".zip") && lower.contains("portable")
                    })
                })
                .or_else(|| {
                    assets.iter().find(|x| {
                        x["name"].as_str().is_some_and(|n| {
                            let lower = n.to_ascii_lowercase();
                            arch_ok(&lower) && lower.ends_with(".zip")
                        })
                    })
                })
                .or_else(|| {
                    assets.iter().find(|x| {
                        x["name"].as_str().is_some_and(|n| {
                            let lower = n.to_ascii_lowercase();
                            arch_ok(&lower) && lower.ends_with(".exe") && !lower.starts_with("unins")
                        })
                    })
                });
        }
        return assets
            .iter()
            .find(|x| {
                x["name"].as_str().is_some_and(|n| {
                    let lower = n.to_ascii_lowercase();
                    arch_ok(&lower) && lower.ends_with(".exe") && (lower.contains("setup") || lower.contains("installer"))
                })
            })
            .or_else(|| {
                assets.iter().find(|x| {
                    x["name"].as_str().is_some_and(|n| {
                        let lower = n.to_ascii_lowercase();
                        arch_ok(&lower) && lower.ends_with(".exe") && !lower.starts_with("unins")
                    })
                })
            });
    }
    None
}

/// The portable build's folder: the download ships a `portable.txt` beside the exe
/// (on macOS inside the app bundle, where code signing allows it), which keeps
/// settings in `data` next to it (next to the bundle) and has updates replace it in place.
pub fn portable_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    if let Some(app) = bundle_of(&exe) {
        // Opened without being moved out of quarantine, macOS runs the app from a
        // random read-only copy; there's no folder beside it to keep data in.
        if app.to_string_lossy().contains("/AppTranslocation/") {
            return None;
        }
        if !app.join("Contents/Resources/portable.txt").exists() {
            return None;
        }
        return app.parent().map(Path::to_path_buf);
    }
    let dir = exe.parent()?.to_path_buf();
    dir.join("portable.txt").exists().then_some(dir)
}

/// Remove the exe a portable update replaced (it was still running then), and any
/// new one a failed swap left beside it.
pub fn clean_portable() {
    if portable_dir().is_some()
        && let Ok(exe) = std::env::current_exe()
    {
        let _ = std::fs::remove_file(exe.with_extension("exe.old"));
        let _ = std::fs::remove_file(exe.with_extension("exe.new"));
    }
}

/// A relaunch (`--after=<pid>`) waits for the copy that started it to exit, so the two
/// never run at once. Before anything else, even the single-instance handoff.
pub fn wait_for_predecessor() {
    let pid = std::env::args_os().skip(1).find_map(|a| a.to_str()?.strip_prefix(AFTER_FLAG)?.parse().ok());
    if let Some(pid) = pid {
        wait_for_exit(pid);
    }
}

/// Start `exe` once this process has exited: it waits for this one
/// ([`wait_for_predecessor`]), so this process can take as long as it needs to close.
pub fn start_after_exit(exe: &Path) -> bool {
    let after = format!("{AFTER_FLAG}{}", std::process::id());
    #[cfg(target_os = "macos")]
    if let Some(app) = bundle_of(exe) {
        // Through Launch Services; `-n` starts a new copy while this one is still up.
        return spawn(Command::new("open").arg("-n").arg(app).arg("--args").arg(&after));
    }
    spawn(Command::new(exe).arg(after))
}

/// Wait for process `pid` to exit, however long it takes: going ahead early would run
/// two copies at once (or hand off to one that's closing).
#[cfg(windows)]
fn wait_for_exit(pid: u32) {
    use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE};
    use windows::Win32::System::Threading::{
        GetCurrentProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };
    const WAIT_TIMEOUT_MS: u32 = 30_000;
    // SAFETY: out-params of the right types, and a handle opened, waited on and closed
    // here. One that can't be opened belongs to a process that has already exited.
    unsafe {
        let started = |h: HANDLE| -> Option<u64> {
            let [mut created, mut exited, mut kernel, mut user] = [FILETIME::default(); 4];
            GetProcessTimes(h, &mut created, &mut exited, &mut kernel, &mut user).ok()?;
            Some((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
        };
        if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            // One started after this process has the id only because ours has exited.
            if let (Some(old), Some(cur)) = (started(h), started(GetCurrentProcess()))
                && old <= cur
            {
                let _ = WaitForSingleObject(h, WAIT_TIMEOUT_MS);
            }
            let _ = CloseHandle(h);
        }
    }
}

#[cfg(unix)]
fn wait_for_exit(pid: u32) {
    if pid == 0 || pid > i32::MAX as u32 {
        return;
    }
    // Started straight from it (always, but for `open` on macOS), this process is its
    // child until it exits: as a zombie it would still answer `kill`. Through `open`,
    // it's gone once `kill` can't find it.
    let child = cfg!(not(target_os = "macos")) || std::os::unix::process::parent_id() == pid;
    // SAFETY: signal 0 only checks that the process exists.
    let alive = || if child { std::os::unix::process::parent_id() == pid } else { unsafe { libc::kill(pid as libc::pid_t, 0) == 0 } };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while alive() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// The staged helper: when this process was started as one, apply the update and
/// return true (the caller exits). Arguments: the old process's id, the installer, the
/// folder to install to, `/ALLUSERS` or `/CURRENTUSER`, and `1` to start the app after.
pub fn apply_main() -> bool {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if args.first().is_none_or(|a| a != APPLY_FLAG) {
        return false;
    }
    #[cfg(windows)]
    if let [pid, installer, dir, scope, relaunch] = &args[1..] {
        wait_for_exit(pid.to_str().and_then(|p| p.parse().ok()).unwrap_or(0));
        let installer = Path::new(installer);
        let updates = installer.parent().unwrap_or(Path::new("."));
        let arg = |name: &str, value: &std::ffi::OsStr| {
            let mut a = OsString::from(name);
            a.push(value);
            a
        };
        let status = Command::new(installer)
            .args(["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART"])
            .arg(scope)
            .arg(arg("/DIR=", dir.as_os_str()))
            .arg(arg("/LOG=", updates.join("install.log").as_os_str()))
            .status();
        // The next launch logs it (this process has no log of its own).
        let failed = match status {
            Ok(s) if s.success() => None,
            Ok(s) => Some(format!("the installer exited with {s}")),
            Err(e) => Some(format!("couldn't run the installer: {e}")),
        };
        if let Some(why) = failed {
            let _ = std::fs::write(updates.join(FAILED), why);
        }
        // Even after a failure: the installer rolls back, so the old version is still there.
        // After this helper exits, so the next launch can delete it.
        let installed_default = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .map(|p| p.join("Programs").join("YouTube Music").join("YouTube Music.exe"));
        let exe = if !Path::new(dir).join("unins000.exe").exists()
            && let Some(def) = installed_default.filter(|p| p.exists())
        {
            Some(def)
        } else {
            [Path::new(dir).join("YouTube Music.exe"), Path::new(dir).join("youtube_music.exe")]
                .into_iter()
                .find(|p| p.exists())
        };
        if relaunch == "1"
            && let Some(exe) = exe
        {
            start_after_exit(&exe);
        }
    }
    true
}

/// Start a program that outlives this process; false if it couldn't be.
fn spawn(cmd: &mut Command) -> bool {
    cmd.stdin(std::process::Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Its own process group, so it isn't taken down with this one.
        cmd.process_group(0);
    }
    cmd.spawn().inspect_err(|e| log::warn!("update: couldn't start {}: {e}", cmd.get_program().display())).is_ok()
}

/// `a` is newer than `b` (dotted numeric versions, a leading "v" ignored). A nightly
/// (`0.2.34-nightly.20261110`) is built from main after that version's release, so it's
/// newer than the release and older than the next one.
pub fn newer(a: &str, b: &str) -> bool {
    let nums = |s: &str| s.split('.').map(|p| p.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    let parse = |v: &str| {
        let v = v.trim_start_matches('v');
        match v.split_once(NIGHTLY) {
            Some((base, build)) => (nums(base), Some(nums(build))),
            None => (nums(v), None),
        }
    };
    let cmp = |a: &[u64], b: &[u64]| {
        (0..a.len().max(b.len())).map(|i| a.get(i).copied().unwrap_or(0).cmp(&b.get(i).copied().unwrap_or(0))).find(|o| o.is_ne()).unwrap_or(Ordering::Equal)
    };
    let (a, b) = (parse(a), parse(b));
    match cmp(&a.0, &b.0) {
        Ordering::Equal => match (a.1, b.1) {
            (Some(x), Some(y)) => cmp(&x, &y).is_gt(),
            (Some(_), None) => true,
            _ => false,
        },
        o => o.is_gt(),
    }
}

/// The release to update to from what the feed returned: a single release, or the
/// list of them, from which the newest stable one, or on the nightly channel the newest
/// stable or nightly one. Other prereleases (test builds) are never picked.
fn pick_release(feed: serde_json::Value, nightly: bool) -> Option<serde_json::Value> {
    let serde_json::Value::Array(list) = feed else { return Some(feed) };
    let tag = |r: &serde_json::Value| r["tag_name"].as_str().unwrap_or_default().to_owned();
    list.into_iter()
        .filter(|r| !r["draft"].as_bool().unwrap_or(false))
        .filter(|r| if r["prerelease"].as_bool().unwrap_or(false) { nightly && is_nightly(&tag(r)) } else { true })
        .reduce(|best, r| if newer(&tag(&r), &tag(&best)) { r } else { best })
}

/// Whether `tag` is the one to install over `current`: strictly newer only (never downgrades
/// a newer local or nightly build to an older release in the repo).
fn wanted(tag: &str, current: &str, _nightly: bool) -> bool {
    newer(tag, current)
}

impl Updater {
    pub fn new(data_dir: &Path, nightly: bool, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let dir = data_dir.join("updates");
        // What the last install's helper left behind.
        #[cfg(windows)]
        let _ = std::fs::remove_file(dir.join(HELPER));
        if let Ok(why) = std::fs::read_to_string(dir.join(FAILED)) {
            log::warn!("update: the last update didn't install: {why} (see {})", dir.join("install.log").display());
            let _ = std::fs::remove_file(dir.join(FAILED));
        }
        Self {
            state: Arc::new(Mutex::new(State::Idle)),
            dir,
            wake: Arc::new(wake),
            notes: Default::default(),
            downloads: Default::default(),
            nightly: Arc::new(AtomicBool::new(nightly)),
        }
    }

    /// Switch channel. What was found or downloaded for the other one is dropped; a
    /// check under way starts over on the new channel when it ends.
    pub fn set_nightly(&self, nightly: bool) {
        if self.nightly.swap(nightly, Relaxed) == nightly {
            return;
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if !matches!(*state, State::Checking | State::Downloading { .. }) {
            *state = State::Idle;
        }
        drop(state);
        (self.wake)();
    }

    pub fn state(&self) -> State {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn set(&self, s: State) {
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = s;
        (self.wake)();
    }

    /// Release notes (Markdown) for `version`, fetched in the background the first time
    /// they're asked for; `None` until they arrive, or if the release has none.
    pub fn notes(&self, version: &str) -> Option<String> {
        let v = version.trim_start_matches('v');
        if !valid_version(v) {
            return None;
        }
        let mut map = self.notes.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cached) = map.get(v) {
            return cached.clone();
        }
        map.insert(v.to_owned(), None);
        drop(map);
        let notes = self.notes.clone();
        let wake = self.wake.clone();
        let ver = v.to_owned();
        let _ = std::thread::Builder::new().name("update-notes".into()).spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
            let body: Option<String> = rt.block_on(async {
                let http = client().ok()?;
                let urls = [format!("{BY_TAG}{ver}"), format!("{ALL_RELEASES}/tags/{ver}")];
                for url in urls {
                    let Ok(resp) = http.get(url).send().await else { continue };
                    let Ok(resp) = resp.error_for_status() else { continue };
                    let Ok(json) = resp.json::<serde_json::Value>().await else { continue };
                    if let Some(b) = json["body"].as_str().map(str::trim).filter(|b| !b.is_empty()) {
                        return Some(b.to_owned());
                    }
                    return None;
                }
                None
            });
            if let Some(body) = body {
                notes.lock().unwrap_or_else(|e| e.into_inner()).insert(ver, Some(body));
                (wake)();
            }
        });
        None
    }

    /// How many times YouTube Music has been downloaded across GitHub releases.
    #[allow(dead_code)]
    pub fn downloads(&self) -> Option<u64> {
        let mut guard = self.downloads.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(cached) = *guard {
            return cached;
        }
        *guard = Some(None);
        drop(guard);
        let slot = self.downloads.clone();
        let wake = self.wake.clone();
        let _ = std::thread::Builder::new().name("update-downloads".into()).spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
            let total: Option<u64> = rt.block_on(async {
                let http = client().ok()?;
                let list: serde_json::Value = http.get(format!("{ALL_RELEASES}?per_page=100")).send().await.ok()?.error_for_status().ok()?.json().await.ok()?;
                let arr = list.as_array()?;
                let sum = arr
                    .iter()
                    .filter_map(|r| r["assets"].as_array())
                    .flatten()
                    .filter_map(|a| a["download_count"].as_u64())
                    .sum();
                Some(sum)
            });
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(total);
            if total.is_some() {
                (wake)();
            }
        });
        None
    }

    /// Check for a newer release and download it, in the background.
    pub fn check(&self) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(*state, State::Checking | State::Downloading { .. }) {
            return;
        }
        *state = State::Checking;
        drop(state);
        (self.wake)();
        let u = self.clone();
        let spawned = std::thread::Builder::new().name("updater".into()).spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
                u.set(State::Failed("couldn't start update runtime".to_owned()));
                return;
            };
            loop {
                let nightly = u.nightly.load(Relaxed);
                let next = match rt.block_on(u.run(nightly)) {
                    Ok(s) => s,
                    Err(e) => {
                        log::warn!("update: {e:#}");
                        State::Failed(e.to_string())
                    }
                };
                if u.nightly.load(Relaxed) != nightly {
                    u.set(State::Checking);
                    continue;
                }
                u.set(next);
                break;
            }
        });
        if let Err(e) = spawned {
            log::warn!("update: couldn't spawn updater thread: {e}");
            self.set(State::Failed(e.to_string()));
        }
    }

    async fn run(&self, nightly: bool) -> anyhow::Result<State> {
        let http = client()?;
        // Nightlies are prereleases, which the latest release never is: they're in the list.
        let feed_url = std::env::var("YTM_UPDATE_FEED").unwrap_or_else(|_| format!("{ALL_RELEASES}?per_page=30"));
        let resp = http
            .get(feed_url)
            .header(reqwest::header::ACCEPT, "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28")
            .send()
            .await?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            log::info!("update: no published releases found yet");
            return Ok(State::UpToDate);
        }
        let feed: serde_json::Value = resp.error_for_status()?.json().await?;
        let Some(release) = pick_release(feed, nightly) else {
            log::info!("update: no matching releases found");
            return Ok(State::UpToDate);
        };
        let tag = release["tag_name"].as_str().unwrap_or_default();
        if let Some(body) = release["body"].as_str() {
            self.notes.lock().unwrap_or_else(|e| e.into_inner()).insert(tag.trim_start_matches('v').to_owned(), Some(body.to_owned()));
        }
        let current = current_version();
        if !wanted(tag, &current, nightly) {
            log::info!("update: {current} is current (latest {tag}, {} channel)", if nightly { "nightly" } else { "stable" });
            return Ok(State::UpToDate);
        }
        let version = tag.trim_start_matches('v').to_owned();
        anyhow::ensure!(valid_version(&version), "invalid release version: {version}");
        let portable = portable_dir().is_some();
        let want = asset_name(&version);
        // A release published before its installer was built: nothing to install
        // yet, so this isn't an error. The next check picks it up.
        let Some(asset) = release["assets"].as_array().and_then(|a| pick_asset(a, &want, portable)) else {
            log::warn!("update: release {tag} has no matching asset for {want}");
            return Ok(State::Failed(format!("Release {tag} has no compatible download asset")));
        };
        let file_name = asset["name"].as_str().unwrap_or(want.as_str());
        anyhow::ensure!(valid_asset_filename(file_name), "invalid release asset filename: {file_name}");
        let url = asset["browser_download_url"].as_str().ok_or_else(|| anyhow::anyhow!("asset has no URL"))?;
        anyhow::ensure!(valid_download_url(url), "untrusted release download URL");
        if packaged() {
            log::info!("update: {version} is out");
            return Ok(State::Available { version, url: url.to_owned() });
        }
        let size = asset["size"].as_u64().unwrap_or(0);
        const MAX_UPDATE_BYTES: u64 = 256 * 1024 * 1024;
    anyhow::ensure!(size > 0 && size <= MAX_UPDATE_BYTES, "release asset has invalid size");
        // Enforce the GitHub release asset SHA-256 digest when provided (`sha256:<hex>`).
        let expected_sha256 = asset["digest"]
            .as_str()
            .and_then(|d| d.strip_prefix("sha256:"))
            .map(str::trim)
            .filter(|h| !h.is_empty());
        std::fs::create_dir_all(&self.dir)?;
        let path = self.dir.join(file_name);
        let cached_ok = std::fs::metadata(&path).map(|m| m.len()).ok() == Some(size)
            && expected_sha256.is_none_or(|exp| file_sha256(&path).is_ok_and(|got| got.eq_ignore_ascii_case(exp)));
        if !cached_ok {
            use sha2::{Digest, Sha256};
            log::info!("update: downloading {version} ({size} bytes)");
            self.set(State::Downloading { version: version.clone(), percent: 0 });
            let mut resp = http.get(url).send().await?.error_for_status()?;
            anyhow::ensure!(valid_download_url(resp.url().as_str()), "untrusted release download redirect");
            // Stream to a file beside, then rename, so a half-written file is never taken as ready.
            let part = path.with_extension("part");
            let mut file = std::io::BufWriter::new(std::fs::File::create(&part)?);
            let mut hasher = Sha256::new();
            let (mut got, mut shown) = (0u64, 0u8);
            while let Some(chunk) = resp.chunk().await? {
                std::io::Write::write_all(&mut file, &chunk)?;
                hasher.update(&chunk);
                got += chunk.len() as u64;
                if got > size {
                    drop(file);
                    let _ = std::fs::remove_file(&part);
                    anyhow::bail!("download exceeded expected size ({got} > {size} bytes)");
                }
                let percent = got.saturating_mul(100).checked_div(size).map_or(0, |p| p.min(100) as u8);
                if percent != shown {
                    shown = percent;
                    self.set(State::Downloading { version: version.clone(), percent });
                }
            }
            std::io::Write::flush(&mut file)?;
            drop(file);
            if got != size {
                let _ = std::fs::remove_file(&part);
                anyhow::bail!("download incomplete ({got} of {size} bytes)");
            }
            if let Some(exp) = expected_sha256 {
                let actual: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
                if !actual.eq_ignore_ascii_case(exp) {
                    let _ = std::fs::remove_file(&part);
                    anyhow::bail!("download SHA-256 mismatch (expected {exp}, got {actual})");
                }
            }
            let _ = std::fs::remove_file(&path);
            std::fs::rename(&part, &path)?;
        }
        // Old downloads are no longer needed.
        if let Ok(rd) = std::fs::read_dir(&self.dir) {
            for e in rd.flatten() {
                let p = e.path();
                if p != path {
                    let _ = if p.is_dir() { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
                }
            }
        }
        let unpacked = self.dir.join(format!("ytm-rs-{version}"));
        let is_archive = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("zip") || e.eq_ignore_ascii_case("gz") || e.eq_ignore_ascii_case("tgz"));
        let ready = if cfg!(target_os = "macos") && !portable {
            open_dmg(&path, &unpacked)?
        } else if is_archive || (cfg!(unix) && !cfg!(target_os = "macos")) {
            unzip_exe(&path, &unpacked)?
        } else {
            path
        };
        log::info!("update: {version} ready at {}", ready.display());
        Ok(State::Ready { version, installer: ready })
    }

    /// Run the downloaded installer silently once this process has exited, then
    /// (if `relaunch`) start the updated app.
    pub fn install(&self, relaunch: bool) {
        let State::Ready { version, installer } = self.state() else { return };
        let current = current_version();
        if !newer(&version, &current) {
            log::warn!("update: refusing downgrade from {current} to {version}");
            return;
        }
        let exe = std::env::current_exe().unwrap_or_default();
        if !self.apply(&installer, &exe, relaunch) && relaunch {
            // Nothing changed: start this version again.
            start_after_exit(&exe);
        }
    }

    /// Replace the app (and start it after, if `relaunch`); false if it couldn't be.
    #[cfg(unix)]
    fn apply(&self, installer: &Path, exe: &Path, relaunch: bool) -> bool {
        #[cfg(target_os = "macos")]
        if let (Some(new), Some(app)) = (bundle_of(installer), bundle_of(exe)) {
            return replace_bundle(new, app, relaunch);
        }
        replace_binary(installer, exe, relaunch)
    }

    #[cfg(windows)]
    fn apply(&self, installer: &Path, exe: &Path, relaunch: bool) -> bool {
        if portable_dir().is_some() {
            return swap_exe(installer, exe, relaunch);
        }
        // Update the copy that's running, where it is (an all-users install asks for
        // admin rights).
        let Some(dir) = exe.parent() else { return false };
        let scope = if all_users(dir) { "/ALLUSERS" } else { "/CURRENTUSER" };
        // A copy of this exe runs it, as this one can't be replaced while it runs.
        let helper = self.dir.join(HELPER);
        let mut cmd = Command::new(&helper);
        cmd.arg(APPLY_FLAG).arg(std::process::id().to_string()).arg(installer).arg(dir).arg(scope).arg(if relaunch { "1" } else { "0" });
        if std::env::var_os("YTM_UPDATE_DRYRUN").is_some() {
            log::info!("update (dry run): {cmd:?}");
            return true;
        }
        let _ = std::fs::remove_file(&helper);
        if let Err(e) = std::fs::copy(exe, &helper) {
            log::warn!("update: couldn't stage the updater: {e}");
            return false;
        }
        log::info!("update: installing {}", installer.display());
        spawn(&mut cmd)
    }
}

/// Whether the copy in `dir` is the all-users install: the installer records where it
/// put that one under HKLM (else it's under Program Files, where per-user ones aren't).
#[cfg(windows)]
fn all_users(dir: &Path) -> bool {
    use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
    use windows::core::w;
    let mut buf = [0u16; 1024];
    let mut size = std::mem::size_of_val(&buf) as u32;
    // SAFETY: an out-buffer of the size passed; the strings are static. The key is the
    // installer's AppId.
    let read = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{6E0B7C4A-2D1F-4C8E-9B3A-7F5D1E2A9C40}_is1"),
            w!("InstallLocation"),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut size),
        )
    };
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let recorded = String::from_utf16_lossy(&buf[..len]);
    let here = dir.to_string_lossy();
    let program_files = std::env::var_os("ProgramFiles").map(PathBuf::from);
    (read.is_ok() && recorded.trim_end_matches('\\').eq_ignore_ascii_case(here.trim_end_matches('\\'))) || program_files.is_some_and(|p| dir.starts_with(p))
}

/// The portable update: Windows lets a running exe be renamed, so move this one aside
/// and put the new one in its place (the next launch deletes the old one). The new one
/// is copied beside it first, so the exe is only ever renamed: never missing or half
/// written.
#[cfg(windows)]
fn swap_exe(new: &Path, exe: &Path, relaunch: bool) -> bool {
    let (old, next) = (exe.with_extension("exe.old"), exe.with_extension("exe.new"));
    if std::env::var_os("YTM_UPDATE_DRYRUN").is_some() {
        log::info!("update (dry run): {} aside to {}, {} in its place", exe.display(), old.display(), new.display());
        return true;
    }
    let _ = std::fs::remove_file(&old);
    if let Err(e) = std::fs::copy(new, &next) {
        let _ = std::fs::remove_file(&next);
        log::warn!("update: couldn't copy the new version: {e}");
        return false;
    }
    if let Err(e) = std::fs::rename(exe, &old) {
        let _ = std::fs::remove_file(&next);
        log::warn!("update: couldn't move {} aside: {e}", exe.display());
        return false;
    }
    if let Err(e) = std::fs::rename(&next, exe) {
        let _ = std::fs::rename(&old, exe);
        let _ = std::fs::remove_file(&next);
        log::warn!("update: couldn't put the new version in place: {e}");
        return false;
    }
    log::info!("update: replaced {}", exe.display());
    if relaunch {
        start_after_exit(exe);
    }
    true
}

/// Linux: rename the new binary over this one. The running process keeps its copy
/// open until it exits; the next launch runs the new one.
#[cfg(unix)]
fn replace_binary(new: &Path, exe: &Path, relaunch: bool) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let tmp = exe.with_file_name(".ytm-rs.new");
    if std::env::var_os("YTM_UPDATE_DRYRUN").is_some() {
        log::info!("update (dry run): {} over {}", new.display(), exe.display());
        return true;
    }
    let done = std::fs::copy(new, &tmp)
        .and_then(|_| std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)))
        .and_then(|_| std::fs::rename(&tmp, exe));
    if let Err(e) = done {
        let _ = std::fs::remove_file(&tmp);
        log::warn!("update: couldn't replace {}: {e}", exe.display());
        return false;
    }
    log::info!("update: replaced {}", exe.display());
    if relaunch {
        start_after_exit(exe);
    }
    true
}

/// macOS: put the new app bundle where this one is, so its Info.plist and icon update
/// too. A running app's bundle can be moved; this process keeps running from the old
/// one until it exits.
#[cfg(target_os = "macos")]
fn replace_bundle(new: &Path, app: &Path, relaunch: bool) -> bool {
    let parent = app.parent().unwrap_or(Path::new("/"));
    let (tmp, old) = (parent.join(".ytm-rs.app.new"), parent.join(".ytm-rs.app.old"));
    if std::env::var_os("YTM_UPDATE_DRYRUN").is_some() {
        log::info!("update (dry run): {} in place of {}", new.display(), app.display());
        return true;
    }
    let _ = std::fs::remove_dir_all(&tmp);
    let _ = std::fs::remove_dir_all(&old);
    // ditto copies a bundle whole: symlinks, permissions, signature.
    let copied = std::process::Command::new("ditto").arg(new).arg(&tmp).status().is_ok_and(|s| s.success());
    if !copied {
        let _ = std::fs::remove_dir_all(&tmp);
        log::warn!("update: couldn't copy {} beside {}", new.display(), app.display());
        return false;
    }
    if let Err(e) = std::fs::rename(app, &old) {
        let _ = std::fs::remove_dir_all(&tmp);
        log::warn!("update: couldn't move {} aside: {e}", app.display());
        return false;
    }
    if let Err(e) = std::fs::rename(&tmp, app) {
        let _ = std::fs::rename(&old, app);
        let _ = std::fs::remove_dir_all(&tmp);
        log::warn!("update: couldn't put the new version in place: {e}");
        return false;
    }
    let _ = std::fs::remove_dir_all(&old);
    log::info!("update: replaced {}", app.display());
    if relaunch {
        start_after_exit(&app.join("Contents/MacOS/ytm-rs"));
    }
    true
}

/// macOS: the app from a downloaded installer disk image, copied out into `dir`.
fn open_dmg(dmg: &Path, dir: &Path) -> anyhow::Result<PathBuf> {
    let _ = std::fs::remove_dir_all(dir);
    let mnt = dir.join("mnt");
    std::fs::create_dir_all(&mnt)?;
    let attached = std::process::Command::new("hdiutil").args(["attach", "-nobrowse", "-readonly", "-noautoopen", "-quiet", "-mountpoint"]).arg(&mnt).arg(dmg).status()?;
    anyhow::ensure!(attached.success(), "couldn't open {}", dmg.display());
    let copied = std::process::Command::new("ditto").arg(mnt.join("ytm-rs.app")).arg(dir.join("ytm-rs.app")).status();
    let _ = std::process::Command::new("hdiutil").args(["detach", "-quiet"]).arg(&mnt).status();
    let exe = dir.join("ytm-rs.app/Contents/MacOS/ytm-rs");
    anyhow::ensure!(copied.is_ok_and(|s| s.success()) && exe.exists(), "couldn't copy the app out of {}", dmg.display());
    Ok(exe)
}

fn valid_version(v: &str) -> bool {
    !v.is_empty()
        && v != "."
        && !v.contains("..")
        && v.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

fn valid_download_url(raw: &str) -> bool {
    let Ok(parsed) = url::Url::parse(raw) else { return false };
    if parsed.scheme() != "https" {
        return false;
    }
    parsed.host_str().is_some_and(|h| {
        h == "github.com" || h.ends_with(".github.com") || h.ends_with(".githubusercontent.com")
    })
}

fn file_sha256(path: &Path) -> anyhow::Result<String> {
    use sha2::{Digest, Sha256};
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = std::io::Read::read(&mut file, &mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn tar_cmd() -> std::process::Command {
    #[cfg(windows)]
    let mut cmd = {
        let system = std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
        std::process::Command::new(system.join(r"System32\tar.exe"))
    };
    #[cfg(not(windows))]
    let cmd = std::process::Command::new("tar");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

fn valid_archive_entry(entry: &str) -> bool {
    if entry.is_empty() || entry.starts_with('/') || entry.starts_with('\\') {
        return false;
    }
    let bytes = entry.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return false;
    }
    !entry.split(['/', '\\']).any(|part| part == "..")
}

/// The new binary from a downloaded update (the portable zip, or on Linux the
/// tarball), unpacked into `dir` with tar (on Windows, its own; macOS's reads zips).
fn unzip_exe(zip: &Path, dir: &Path) -> anyhow::Result<PathBuf> {
    let list = tar_cmd().arg("-tf").arg(zip).output()?;
    anyhow::ensure!(list.status.success(), "couldn't inspect archive {}", zip.display());
    for raw in String::from_utf8_lossy(&list.stdout).lines() {
        let entry = raw.trim_end_matches('\r');
        if entry.is_empty() {
            continue;
        }
        anyhow::ensure!(valid_archive_entry(entry), "unsafe archive entry: {entry}");
    }
    let verbose = tar_cmd().arg("-tvf").arg(zip).output()?;
    anyhow::ensure!(verbose.status.success(), "couldn't inspect archive {}", zip.display());
    for raw in String::from_utf8_lossy(&verbose.stdout).lines() {
        let line = raw.trim_start();
        anyhow::ensure!(line.starts_with('-') || line.starts_with('d'), "archive contains unsupported entry: {line}");
    }

    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir)?;
    let status = tar_cmd().arg("-xf").arg(zip).arg("-C").arg(dir).status()?;
    #[cfg(windows)]
    let exe = [dir.join("YouTube Music.exe"), dir.join("youtube_music.exe")]
        .into_iter()
        .find(|p| p.is_file())
        .or_else(|| {
            std::fs::read_dir(dir)
                .ok()?
                .flatten()
                .flat_map(|e| [e.path().join("YouTube Music.exe"), e.path().join("youtube_music.exe")])
                .find(|p| p.is_file())
        })
        .unwrap_or_else(|| dir.join("YouTube Music.exe"));
    // Everything is in one top-level folder: the binary, or on macOS the app bundle.
    #[cfg(not(windows))]
    let exe = std::fs::read_dir(dir)?
        .flatten()
        .flat_map(|e| [e.path().join("ytm-rs"), e.path().join("ytm-rs.app/Contents/MacOS/ytm-rs")])
        .find(|p| p.is_file())
        .unwrap_or_else(|| dir.join("ytm-rs"));
    anyhow::ensure!(status.success() && exe.exists(), "couldn't unpack {}", zip.display());
    Ok(exe)
}

fn client() -> anyhow::Result<reqwest::Client> {
    Ok(crate::proxy::apply(reqwest::Client::builder()).user_agent(concat!("YouTube Music/", env!("CARGO_PKG_VERSION"))).connect_timeout(std::time::Duration::from_secs(10)).read_timeout(std::time::Duration::from_secs(30)).build()?)
}

#[cfg(test)]
mod tests {
    use super::{deb_version, newer, pacman_package, pick_release, wanted};
    use serde_json::json;

    #[test]
    fn deb_versions() {
        assert_eq!(deb_version("0.3.0"), "0.3.0");
        assert_eq!(deb_version("0.3.0-nightly.20261111"), "0.3.0+nightly.20261111");
        assert_eq!(deb_version("0.3.0-nightly.20261111.2"), "0.3.0+nightly.20261111.2");
    }

    /// The names makepkg gives linux/arch.sh's package, which the Arch copy looks for.
    #[test]
    fn pacman_packages() {
        assert_eq!(pacman_package("0.3.0", "x86_64"), "ytm-rs-0.3.0-1-x86_64.pkg.tar.zst");
        assert_eq!(pacman_package("0.3.0-nightly.20261111", "x86_64"), "ytm-rs-0.3.0.nightly.20261111-1-x86_64.pkg.tar.zst");
        assert_eq!(pacman_package("0.3.0-nightly.20261111.2", "x86_64"), "ytm-rs-0.3.0.nightly.20261111.2-1-x86_64.pkg.tar.zst");
    }

    #[test]
    fn version_order() {
        assert!(newer("v0.2.8", "0.2.7"));
        assert!(newer("v0.10.0", "0.9.9"));
        assert!(newer("1.0", "0.99.99"));
        assert!(!newer("v0.2.7", "0.2.7"));
        assert!(!newer("v0.2.6", "0.2.7"));
        assert!(!newer("", "0.2.7"));
    }

    #[test]
    fn nightly_order() {
        // After its version's release, before the next one.
        assert!(newer("v0.2.34-nightly.20261110", "0.2.34"));
        assert!(!newer("v0.2.34", "0.2.34-nightly.20261110"));
        assert!(newer("v0.2.35", "0.2.34-nightly.20261110"));
        assert!(!newer("v0.2.34-nightly.20261110", "0.2.35"));
        // By build, then a second build the same day.
        assert!(newer("v0.2.34-nightly.20261111", "0.2.34-nightly.20261110"));
        assert!(newer("v0.2.34-nightly.20261110.2", "0.2.34-nightly.20261110"));
        assert!(!newer("v0.2.34-nightly.20261110", "0.2.34-nightly.20261110"));
        assert!(newer("v0.2.35-nightly.20261101", "0.2.34-nightly.20261130"));
    }

    #[test]
    fn channels() {
        let r = |tag: &str, pre: bool| json!({ "tag_name": tag, "prerelease": pre, "draft": false });
        let list = json!([r("test-wayland-tray-1", true), r("v0.2.34-nightly.20261110", true), r("v0.2.34", false), r("v0.2.33", false)]);
        let tag = |nightly| pick_release(list.clone(), nightly).unwrap()["tag_name"].as_str().unwrap().to_owned();
        assert_eq!(tag(false), "v0.2.34");
        assert_eq!(tag(true), "v0.2.34-nightly.20261110");
        // A stable release after the nightly wins on the nightly channel too.
        let list = json!([r("v0.2.35", false), r("v0.2.34-nightly.20261110", true)]);
        assert_eq!(pick_release(list, true).unwrap()["tag_name"], "v0.2.35");
        // Never downgrade a newer local or nightly build to an older release.
        assert!(!wanted("v0.2.34", "0.2.34-nightly.20261110", false));
        assert!(!wanted("v0.2.34", "0.2.34-nightly.20261110", true));
        assert!(!wanted("v0.2.34", "0.2.35", false));
        assert!(!wanted("v0.2.34", "0.2.34", false));
        assert!(wanted("v0.2.35", "0.2.34-nightly.20261110", false));
        assert!(wanted("v0.2.34-nightly.20261111", "0.2.34-nightly.20261110", true));
    }
}
