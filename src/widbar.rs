//! Ultra-fast native integration with WidBar ("WidBar - Widget Taskbar system") and its Media widget.
//!
//! Launches WidBar in parallel at the very top of `main()` (before wgpu/egui init) using
//! direct Win32 `ShellExecuteW` + a local cache of WidBar's `AppID` & `InstallLocation`,
//! then tucks its dashboard window straight into the system tray ("Show hidden icons").

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub const WIDBAR_STORE_URL: &str = "https://apps.microsoft.com/detail/9pkldnm83tp9?hl=en-US&gl=CY";
pub const MEDIA_WIDGET_STORE_URL: &str = "https://apps.microsoft.com/detail/9nbvchs7jr0c?hl=en-US&gl=CY";

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

static AUTO_START_DISPATCHED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    /// Exact Windows StartApps AppID (e.g. `<PackageFamilyName>!<AppEntryId>`), used to launch WidBar.
    pub widbar_app_id: Option<String>,
    /// Package install directory (for fast native Win32 process matching).
    pub install_location: Option<String>,
    pub media_installed: bool,
}

pub type WidBarStatus = Status;

impl Status {
    pub fn widbar_installed(&self) -> bool {
        self.widbar_app_id.is_some()
    }
}

#[cfg(windows)]
#[derive(Default)]
struct CacheFile {
    status: Status,
    auto_start: bool,
}

#[cfg(windows)]
static CACHE_LOCK: Mutex<()> = Mutex::new(());
#[cfg(windows)]
static TMP_SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(windows)]
fn system_exe(rel: &str, fallback: &str) -> std::path::PathBuf {
    std::env::var_os("SystemRoot")
        .map(|root| std::path::PathBuf::from(root).join(rel))
        .filter(|p| p.exists())
        .unwrap_or_else(|| std::path::PathBuf::from(fallback))
}

#[cfg(windows)]
fn cache_path() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    Some(base.join("ytm_widbar_cache.txt"))
}

#[cfg(windows)]
fn parse_cache_file(path: &std::path::Path) -> CacheFile {
    let mut cf = CacheFile::default();
    let Ok(text) = std::fs::read_to_string(path) else {
        return cf;
    };
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("APP=")
            && !v.trim().is_empty()
        {
            cf.status.widbar_app_id = Some(v.trim().to_owned());
        } else if let Some(v) = line.strip_prefix("LOC=")
            && !v.trim().is_empty()
        {
            cf.status.install_location = Some(v.trim().to_owned());
        } else if line.trim() == "MEDIA=1" {
            cf.status.media_installed = true;
        } else if line.trim() == "AUTO_START=1" {
            cf.auto_start = true;
        }
    }
    if let Some(loc) = &cf.status.install_location
        && !std::path::Path::new(loc).exists()
    {
        cf.status.widbar_app_id = None;
        cf.status.install_location = None;
        cf.status.media_installed = false;
    }
    cf
}

#[cfg(windows)]
fn load_cache_file() -> CacheFile {
    let _guard = CACHE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(path) = cache_path() else {
        return CacheFile::default();
    };
    parse_cache_file(&path)
}

#[cfg(windows)]
fn write_cache_file(path: &std::path::Path, cf: &CacheFile) {
    let mut out = String::new();
    if let Some(app_id) = &cf.status.widbar_app_id {
        out.push_str(&format!("APP={app_id}\n"));
    }
    if let Some(loc) = &cf.status.install_location {
        out.push_str(&format!("LOC={loc}\n"));
    }
    if cf.status.media_installed {
        out.push_str("MEDIA=1\n");
    }
    if cf.auto_start {
        out.push_str("AUTO_START=1\n");
    }
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("txt.tmp.{}.{}", std::process::id(), seq));
    if std::fs::write(&tmp, &out).is_ok() {
        if std::fs::rename(&tmp, path).is_err() {
            let _ = std::fs::remove_file(&tmp);
            let _ = std::fs::write(path, &out);
        }
    } else {
        let _ = std::fs::write(path, &out);
    }
}

#[cfg(windows)]
fn load_cache() -> Option<Status> {
    let cf = load_cache_file();
    cf.status.widbar_app_id.as_ref()?;
    Some(cf.status)
}

#[cfg(windows)]
fn save_cache(st: &Status) {
    let _guard = CACHE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Some(path) = cache_path() else {
        return;
    };
    let mut cf = parse_cache_file(&path);
    cf.status = st.clone();
    write_cache_file(&path, &cf);
}

/// Persist the `Auto-start WidBar` toggle to the fast cache file so `early_auto_start()`
/// can launch WidBar at line 1 of `main()` before eframe loads `app.ron`.
pub fn set_auto_start_pref(enabled: bool) {
    #[cfg(windows)]
    {
        let _guard = CACHE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let Some(path) = cache_path() else {
            return;
        };
        let mut cf = parse_cache_file(&path);
        if cf.auto_start != enabled {
            cf.auto_start = enabled;
            write_cache_file(&path, &cf);
        }
    }
    #[cfg(not(windows))]
    {
        let _ = enabled;
    }
}

/// Called near the very top of `main()` (right after single-instance check, before wgpu/egui init)
/// so WidBar boots in parallel with YT Music instead of waiting ~1–1.5s for UI initialization.
pub fn early_auto_start() {
    #[cfg(windows)]
    {
        if load_cache_file().auto_start && !AUTO_START_DISPATCHED.swap(true, Ordering::AcqRel) {
            std::thread::spawn(launch_if_not_running_inner);
        }
    }
}

#[cfg(windows)]
fn run_ps(script: &str) -> Option<String> {
    use std::os::windows::process::CommandExt;
    let ps = system_exe(r"System32\WindowsPowerShell\v1.0\powershell.exe", "powershell.exe");
    let out = std::process::Command::new(ps)
        .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", script])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Instant non-blocking lookup (< 0.2 ms): checks our cached `AppID` first, then `%LOCALAPPDATA%\Packages`.
pub fn detect_fast() -> Status {
    #[cfg(windows)]
    {
        if let Some(cached) = load_cache() {
            return cached;
        }
        let mut status = Status::default();
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let pkgs = std::path::PathBuf::from(local).join("Packages");
            if let Ok(entries) = std::fs::read_dir(pkgs) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    let lower = name.to_ascii_lowercase();
                    if lower.contains("widbar") || lower.contains("widgettaskbar") {
                        if lower.contains("media") {
                            status.media_installed = true;
                        } else if !lower.contains("claude") && !lower.contains("weather") {
                            let replace = status.widbar_app_id.as_ref().is_none_or(|cur| name.len() < cur.len());
                            if replace {
                                status.widbar_app_id = Some(format!("{name}!App"));
                            }
                        }
                    }
                }
            }
        }
        status
    }
    #[cfg(not(windows))]
    {
        Status::default()
    }
}

/// Authoritative detection using Windows `Get-StartApps` + `Get-AppxPackage`.
/// Resolves and caches WidBar's exact `AppID` and `InstallLocation` so future launches are instant.
pub fn detect_full() -> Status {
    #[cfg(windows)]
    {
        let script = r#"
$apps = @(Get-StartApps | Where-Object {
    $_.Name -like '*WidBar*' -or $_.Name -like '*Widget Taskbar*' -or $_.AppID -like '*WidBar*' -or $_.AppID -like '*WidgetTaskbar*'
})
$main = $apps | Where-Object {
    $_.Name -eq 'WidBar' -or $_.Name -like 'WidBar - Widget Taskbar*' -or $_.Name -like '*Widget Taskbar system*'
} | Select-Object -First 1
if (-not $main) {
    $main = $apps | Where-Object {
        $_.Name -notlike '*Media*' -and $_.Name -notlike '*Claude*' -and $_.Name -notlike '*Weather*'
    } | Sort-Object { $_.Name.Length } | Select-Object -First 1
}
$media = $apps | Where-Object { $_.Name -like '*Media*' -or $_.AppID -like '*Media*' } | Select-Object -First 1
if (-not $media) {
    $media = Get-AppxPackage | Where-Object {
        ($_.Name -like '*WidBar*' -and $_.Name -like '*Media*') -or $_.PackageFamilyName -like '*WidBar*Media*'
    } | Select-Object -First 1
}
if ($main) {
    Write-Output ("MAIN=" + $main.AppID)
    $pfn = ($main.AppID -split '!')[0]
    $pkg = Get-AppxPackage | Where-Object { $_.PackageFamilyName -eq $pfn } | Select-Object -First 1
    if ($pkg -and $pkg.InstallLocation) { Write-Output ("LOC=" + $pkg.InstallLocation) }
}
if ($media) { Write-Output "MEDIA=1" }
"#;
        let mut status = Status::default();
        if let Some(out) = run_ps(script) {
            for line in out.lines() {
                let line = line.trim();
                if let Some(id) = line.strip_prefix("MAIN=") {
                    if !id.is_empty() {
                        status.widbar_app_id = Some(id.to_owned());
                    }
                } else if let Some(loc) = line.strip_prefix("LOC=") {
                    if !loc.is_empty() {
                        status.install_location = Some(loc.to_owned());
                    }
                } else if line == "MEDIA=1" {
                    status.media_installed = true;
                }
            }
        }
        if status.widbar_app_id.is_none() {
            let fast = detect_fast();
            status.widbar_app_id = fast.widbar_app_id;
            status.install_location = fast.install_location;
            status.media_installed |= fast.media_installed;
        }
        if status.widbar_app_id.is_some() {
            save_cache(&status);
        }
        status
    }
    #[cfg(not(windows))]
    {
        Status::default()
    }
}

#[cfg(windows)]
fn shell_open(target_str: &str) -> bool {
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize};
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{HSTRING, w};

    struct ComGuard(bool);
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    // ShellExecuteW requires STA COM initialization on background threads for shell:AppsFolder.
    let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
    let _com = ComGuard(hr.is_ok());
    let target = HSTRING::from(target_str);
    let res = unsafe { ShellExecuteW(None, w!("open"), &target, None, None, SW_SHOWNORMAL) };
    (res.0 as isize) > 32
}

/// Launch WidBar directly via Win32 `ShellExecuteW` (`shell:AppsFolder\<AppID>`) with STA COM init,
/// avoiding a middleman `explorer.exe` spawn; falls back to `explorer.exe` only if needed.
pub fn launch_widbar(app_id: &str) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let target = format!("shell:AppsFolder\\{app_id}");
        if shell_open(&target) {
            return true;
        }
        let explorer = system_exe("explorer.exe", "explorer.exe");
        std::process::Command::new(explorer).arg(target).creation_flags(CREATE_NO_WINDOW).spawn().is_ok()
    }
    #[cfg(not(windows))]
    {
        let _ = app_id;
        false
    }
}

/// Instant click handler for the Settings buttons: if WidBar's `AppID` is already cached,
/// launches it immediately (< 5 ms) without waiting for PowerShell; only runs `detect_full()`
/// when the cache is cold or missing the requested package.
pub fn open_or_download_async(require_media: bool, store_url: &'static str, slot: Arc<Mutex<Option<String>>>, wake: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        #[cfg(windows)]
        if let Some(cached) = load_cache()
            && (!require_media || cached.media_installed)
            && cached.widbar_app_id.as_deref().is_some_and(launch_widbar)
        {
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some("Opening WidBar...".to_string());
            wake();
            return;
        }
        let fresh = detect_full();
        let should_launch = fresh.widbar_installed() && (!require_media || fresh.media_installed);
        let launched = if should_launch {
            fresh.widbar_app_id.as_deref().is_some_and(launch_widbar)
        } else {
            false
        };
        if launched {
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some("Opening WidBar...".to_string());
        } else {
            open_store_url(store_url);
            *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some("Opened Microsoft Store".to_string());
        }
        wake();
    });
}

fn open_store_url(url: &str) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        if !shell_open(url) {
            let explorer = system_exe("explorer.exe", "explorer.exe");
            let _ = std::process::Command::new(explorer).arg(url).creation_flags(CREATE_NO_WINDOW).spawn();
        }
    }
    #[cfg(not(windows))]
    {
        let _ = url;
    }
}

/// Native Win32 executable-path lookup for a PID (< 0.05 ms, zero PowerShell).
#[cfg(windows)]
fn process_image_path(pid: u32) -> Option<String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
    use windows::core::PWSTR;

    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let mut buf = [0u16; 512];
    let mut len = buf.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len) }.is_ok();
    unsafe {
        let _ = CloseHandle(handle);
    }
    if !ok || len == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..len as usize]))
}

#[cfg(windows)]
fn is_widbar_path(path: &str, loc_lower: Option<&str>) -> bool {
    let lower = path.to_ascii_lowercase();
    if lower.contains("widbar") || lower.contains("widgettaskbar") {
        return true;
    }
    loc_lower.is_some_and(|l| !l.is_empty() && lower.starts_with(l))
}

/// Pure native Win32 check (< 1 ms): returns whether any WidBar window/process is already running.
#[cfg(windows)]
fn is_widbar_running_native(loc: Option<&str>) -> bool {
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId};
    use windows::core::BOOL;

    struct Ctx<'a> {
        loc_lower: Option<&'a str>,
        found: bool,
    }

    unsafe extern "system" fn cb(hwnd: HWND, lp: LPARAM) -> BOOL {
        let ctx = unsafe { &mut *(lp.0 as *mut Ctx<'_>) };
        let mut pid = 0u32;
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }
        if pid != 0
            && let Some(path) = process_image_path(pid)
            && is_widbar_path(&path, ctx.loc_lower)
        {
            ctx.found = true;
            return BOOL(0);
        }
        BOOL(1)
    }

    let loc_lower = loc.map(str::to_ascii_lowercase);
    let mut ctx = Ctx { loc_lower: loc_lower.as_deref(), found: false };
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut ctx as *mut Ctx<'_> as isize));
    }
    ctx.found
}

/// Pure native Win32 (< 1 ms): finds WidBar's visible dashboard window (`> 240×140 px`,
/// leaving compact taskbar widgets untouched) and posts `WM_CLOSE` to tuck it into the system tray.
#[cfg(windows)]
fn dismiss_main_window_native(loc: Option<&str>) -> bool {
    use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowRect, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_CLOSE};
    use windows::core::BOOL;

    struct Ctx<'a> {
        loc_lower: Option<&'a str>,
        closed: bool,
    }

    unsafe extern "system" fn cb(hwnd: HWND, lp: LPARAM) -> BOOL {
        let ctx = unsafe { &mut *(lp.0 as *mut Ctx<'_>) };
        if !unsafe { IsWindowVisible(hwnd) }.as_bool() {
            return BOOL(1);
        }
        let mut r = RECT::default();
        if unsafe { GetWindowRect(hwnd, &mut r) }.is_err() || (r.right - r.left) <= 240 || (r.bottom - r.top) <= 140 {
            return BOOL(1);
        }
        let mut pid = 0u32;
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }
        if pid != 0
            && let Some(path) = process_image_path(pid)
            && is_widbar_path(&path, ctx.loc_lower)
        {
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            ctx.closed = true;
        }
        BOOL(1)
    }

    let loc_lower = loc.map(str::to_ascii_lowercase);
    let mut ctx = Ctx { loc_lower: loc_lower.as_deref(), closed: false };
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut ctx as *mut Ctx<'_> as isize));
    }
    ctx.closed
}

#[cfg(windows)]
fn launch_if_not_running_inner() {
    let status = load_cache().unwrap_or_else(detect_full);
    let Some(app_id) = status.widbar_app_id else {
        return;
    };
    let loc = status.install_location.as_deref();
    if is_widbar_running_native(loc) {
        return;
    }
    if !launch_widbar(&app_id) {
        return;
    }
    for _ in 0..60 {
        std::thread::sleep(std::time::Duration::from_millis(60));
        if dismiss_main_window_native(loc) {
            break;
        }
    }
}

/// Guarded startup entry point (called from `App::new` as fallback if `early_auto_start()`
/// hasn't already dispatched on this run, e.g., before the cache file existed).
pub fn launch_if_not_running_once() {
    #[cfg(windows)]
    {
        if !AUTO_START_DISPATCHED.swap(true, Ordering::AcqRel) {
            std::thread::spawn(launch_if_not_running_inner);
        }
    }
}

/// Immediate launch when the user flips the `Auto-start WidBar` toggle ON in Settings.
pub fn launch_if_not_running() {
    #[cfg(windows)]
    {
        launch_if_not_running_inner();
    }
}

pub fn on_app_exit(auto_close: bool) {
    if auto_close {
        close_widbar();
    }
}

/// Fast native Win32 close (< 5 ms when not running): posts `WM_CLOSE` to WidBar windows
/// first so its tray icon cleans up, waits briefly, then terminates any lingering processes.
/// Never runs PowerShell synchronously on the UI exit path.
pub fn close_widbar() {
    #[cfg(windows)]
    {
        use std::collections::HashSet;
        use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, WAIT_OBJECT_0, WPARAM};
        use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject};
        use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId, PostMessageW, WM_CLOSE};
        use windows::core::BOOL;

        let cached = load_cache();
        let loc_lower = cached.as_ref().and_then(|s| s.install_location.as_deref()).map(str::to_ascii_lowercase);

        struct Ctx<'a> {
            loc_lower: Option<&'a str>,
            pids: HashSet<u32>,
            windows: Vec<HWND>,
        }

        unsafe extern "system" fn cb(hwnd: HWND, lp: LPARAM) -> BOOL {
            let ctx = unsafe { &mut *(lp.0 as *mut Ctx<'_>) };
            let mut pid = 0u32;
            unsafe {
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
            }
            if pid != 0
                && let Some(path) = process_image_path(pid)
                && is_widbar_path(&path, ctx.loc_lower)
            {
                ctx.pids.insert(pid);
                ctx.windows.push(hwnd);
            }
            BOOL(1)
        }

        let mut ctx = Ctx { loc_lower: loc_lower.as_deref(), pids: HashSet::new(), windows: Vec::new() };
        unsafe {
            let _ = EnumWindows(Some(cb), LPARAM(&mut ctx as *mut Ctx<'_> as isize));
        }
        if ctx.pids.is_empty() {
            return;
        }
        for hwnd in ctx.windows {
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(250);
        for pid in ctx.pids {
            if let Ok(h) = unsafe { OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_TERMINATE, false, pid) } {
                let wait_ms = deadline.saturating_duration_since(std::time::Instant::now()).as_millis() as u32;
                let exited = unsafe { WaitForSingleObject(h, wait_ms) } == WAIT_OBJECT_0;
                if !exited {
                    unsafe {
                        let _ = TerminateProcess(h, 0);
                    }
                }
                unsafe {
                    let _ = CloseHandle(h);
                }
            }
        }
    }
}
