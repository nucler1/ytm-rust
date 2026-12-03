//! Self-installer and Windows app registration.
//!
//! When the executable is launched from outside the standard install location
//! (e.g., from Downloads, Desktop, or a folder) without `--portable`, it
//! installs itself into `%LOCALAPPDATA%\Programs\YouTube Music\YouTube Music.exe`,
//! creates Start Menu and Desktop shortcuts, registers in Windows Settings as an
//! installed app (with icon, version, and uninstaller support), registers App Paths
//! and URL protocol, and launches the installed application.

use std::path::{Path, PathBuf};

#[cfg(windows)]
const APP_NAME: &str = "YouTube Music";
#[cfg(windows)]
const EXE_NAME: &str = "YouTube Music.exe";
#[cfg(windows)]
const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Checks if installation or uninstallation is needed.
///
/// Returns `true` if the installer handled the request (e.g., copied and launched
/// the installed version, or uninstalled) and the current process should exit.
/// Returns `false` if the process should continue normal execution.
/// True when running from the self-installed `%LOCALAPPDATA%\Programs\YouTube Music` location.
#[allow(dead_code)]
pub fn is_installed() -> bool {
    #[cfg(not(windows))]
    {
        false
    }
    #[cfg(windows)]
    {
        std::env::current_exe()
            .ok()
            .zip(default_install_dir())
            .is_some_and(|(cur, dir)| is_same_file(&cur, &dir.join(EXE_NAME)))
    }
}

/// True when YouTube Music is registered to launch automatically on Windows sign-in.
pub fn run_on_startup() -> bool {
    #[cfg(not(windows))]
    {
        false
    }
    #[cfg(windows)]
    {
        use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
        let wide_key: Vec<u16> = r"Software\Microsoft\Windows\CurrentVersion\Run".encode_utf16().chain(Some(0)).collect();
        let wide_val: Vec<u16> = APP_NAME.encode_utf16().chain(Some(0)).collect();
        let mut size: u32 = 0;
        // SAFETY: valid null-terminated UTF-16 registry subkey and value name.
        unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                windows::core::PCWSTR(wide_key.as_ptr()),
                windows::core::PCWSTR(wide_val.as_ptr()),
                RRF_RT_REG_SZ,
                None,
                None,
                Some(&mut size),
            )
            .is_ok()
        }
    }
}

/// Enable or disable launching YouTube Music minimized to the tray on Windows sign-in.
pub fn set_run_on_startup(enabled: bool) -> anyhow::Result<()> {
    #[cfg(not(windows))]
    {
        let _ = enabled;
        Ok(())
    }
    #[cfg(windows)]
    {
        use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RegDeleteKeyValueW};
        use windows::core::HSTRING;
        const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
        if enabled {
            let exe = std::env::current_exe()?;
            let cmd = format!("\"{}\" --minimized", exe.display());
            set_reg_sz(HKEY_CURRENT_USER, RUN_KEY, APP_NAME, &cmd)?;
        } else {
            // SAFETY: valid UTF-16 HSTRING subkey and value name under HKCU.
            unsafe {
                let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(RUN_KEY), &HSTRING::from(APP_NAME));
            }
        }
        Ok(())
    }
}

pub fn check_install() -> bool {
    #[cfg(not(windows))]
    {
        false
    }
    #[cfg(windows)]
    {
        win_check_install()
    }
}

#[cfg(windows)]
fn win_check_install() -> bool {
    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();

    // 1. Check for uninstall request
    if args.iter().any(|a| a == "--uninstall") {
        let quiet = args.iter().any(|a| a == "--quiet");
        uninstall(quiet);
        return true;
    }

    // 2. Check for portable mode
    if args.iter().any(|a| a == "--portable" || a == "--no-install")
        || std::env::var_os("YTM_PORTABLE").is_some()
        || std::env::var_os("YTM_NO_INSTALL").is_some()
    {
        return false;
    }

    let Ok(current_exe) = std::env::current_exe() else {
        return false;
    };

    // If a portable.txt marker exists beside the exe, stay portable
    if current_exe.parent().map(|p| p.join("portable.txt").exists()).unwrap_or(false) {
        return false;
    }

    let Some(install_dir) = default_install_dir() else {
        return false;
    };
    let target_exe = install_dir.join(EXE_NAME);

    // Check if we are already running from the installed directory
    if is_same_file(&current_exe, &target_exe) {
        // Only repair registration if the Uninstall entry is missing; avoids resetting
        // custom app icons or recreating a user-deleted Desktop shortcut on every launch.
        let uninstall_key = format!(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{APP_NAME}");
        if !reg_uninstall_exists(&uninstall_key) {
            let _ = register_app(&target_exe, &install_dir);
        } else {
            let _ = set_reg_sz(
                windows::Win32::System::Registry::HKEY_CURRENT_USER,
                &uninstall_key,
                "DisplayVersion",
                VERSION,
            );
        }
        return false;
    }

    // Running from outside (e.g. Downloads, Desktop, USB): perform self-installation / update
    log::info!("Installing YouTube Music to {}", install_dir.display());

    if let Err(e) = std::fs::create_dir_all(&install_dir) {
        log::warn!("Could not create install directory {}: {e}", install_dir.display());
        return false;
    }

    // 1. Terminate any currently running older instances to release file locks
    terminate_running_instances();

    // 2. Remove old executable and replace with new one
    if target_exe.exists()
        && let Err(e) = std::fs::remove_file(&target_exe)
    {
        log::warn!("Could not directly remove old exe {}: {e}; attempting rename", target_exe.display());
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let old_temp = install_dir.join(format!("{EXE_NAME}.old.{timestamp}"));
        if let Ok(()) = std::fs::rename(&target_exe, &old_temp) {
            let _ = std::fs::remove_file(&old_temp);
        }
    }

    // 3. Stage new executable to a temporary file, then atomically move it into place with retry
    let staged_exe = install_dir.join(format!("{EXE_NAME}.new.{}.tmp", std::process::id()));
    if let Err(e) = std::fs::copy(&current_exe, &staged_exe) {
        log::warn!("Could not stage exe to {}: {e}", staged_exe.display());
        let _ = std::fs::remove_file(&staged_exe);
        return false;
    }

    let mut installed = false;
    for attempt in 0..10 {
        match std::fs::rename(&staged_exe, &target_exe) {
            Ok(()) => {
                installed = true;
                break;
            }
            Err(e) => {
                if attempt < 9 {
                    std::thread::sleep(std::time::Duration::from_millis(200));
                } else {
                    log::warn!("Could not move staged exe to {}: {e}", target_exe.display());
                }
            }
        }
    }

    if !installed {
        let _ = std::fs::remove_file(&staged_exe);
        return false;
    }

    // 4. Clean up any leftover temporary files from previous updates
    cleanup_old_files(&install_dir);

    // Register shortcuts and registry entries
    if let Err(e) = register_app(&target_exe, &install_dir) {
        log::warn!("Registering installed app failed: {e}");
    }

    // When invoked silently by the auto-updater (`/VERYSILENT`), exit cleanly so the updater
    // helper controls whether to relaunch (avoiding a double launch or unexpected relaunch on quit).
    let silent = args.iter().any(|a| a.to_string_lossy().eq_ignore_ascii_case("/VERYSILENT"));
    if silent {
        return true;
    }

    // Launch the newly installed application with remaining non-installer args
    let mut cmd = std::process::Command::new(&target_exe);
    for a in std::env::args_os().skip(1) {
        let s = a.to_string_lossy();
        if s.eq_ignore_ascii_case("/SUPPRESSMSGBOXES")
            || s.eq_ignore_ascii_case("/NORESTART")
            || s.eq_ignore_ascii_case("/CURRENTUSER")
            || s.eq_ignore_ascii_case("/ALLUSERS")
            || s.to_ascii_uppercase().starts_with("/DIR=")
            || s.to_ascii_uppercase().starts_with("/LOG=")
        {
            continue;
        }
        cmd.arg(a);
    }
    match cmd.spawn() {
        Ok(_) => {
            log::info!("Successfully launched installed YouTube Music from {}", target_exe.display());
            true
        }
        Err(e) => {
            log::warn!("Failed to spawn installed copy {}: {e}", target_exe.display());
            false
        }
    }
}

#[cfg(windows)]
fn default_install_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .map(|p| p.join("Programs").join(APP_NAME))
}

#[cfg(windows)]
fn reg_uninstall_exists(subkey: &str) -> bool {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
    let wide_key: Vec<u16> = subkey.encode_utf16().chain(Some(0)).collect();
    let wide_val: Vec<u16> = "DisplayVersion".encode_utf16().chain(Some(0)).collect();
    let mut size: u32 = 0;
    // SAFETY: valid null-terminated UTF-16 registry subkey and value name.
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            windows::core::PCWSTR(wide_key.as_ptr()),
            windows::core::PCWSTR(wide_val.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut size),
        )
        .is_ok()
    }
}

fn is_same_file(p1: &Path, p2: &Path) -> bool {
    if let (Ok(c1), Ok(c2)) = (p1.canonicalize(), p2.canonicalize()) {
        c1 == c2
    } else {
        p1.to_string_lossy().eq_ignore_ascii_case(&p2.to_string_lossy())
    }
}

#[cfg(windows)]
fn register_app(target_exe: &Path, install_dir: &Path) -> anyhow::Result<()> {
    // 1. Start Menu shortcut
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let programs = PathBuf::from(appdata).join(r"Microsoft\Windows\Start Menu\Programs");
        let _ = std::fs::create_dir_all(&programs);
        let link_path = programs.join(format!("{APP_NAME}.lnk"));
        let _ = create_shortcut(target_exe, &link_path, APP_NAME);
    }

    // 2. Desktop shortcut
    if let Some(desktop) = desktop_dir() {
        let link_path = desktop.join(format!("{APP_NAME}.lnk"));
        let _ = create_shortcut(target_exe, &link_path, APP_NAME);
    }

    // 3. Windows Settings / Add or Remove Programs registration
    let uninstall_key = format!(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{APP_NAME}");
    let exe_str = target_exe.to_string_lossy();
    let dir_str = install_dir.to_string_lossy();

    set_reg_sz(windows::Win32::System::Registry::HKEY_CURRENT_USER, &uninstall_key, "DisplayName", APP_NAME)?;
    set_reg_sz(windows::Win32::System::Registry::HKEY_CURRENT_USER, &uninstall_key, "DisplayIcon", &format!("\"{exe_str}\",0"))?;
    set_reg_sz(windows::Win32::System::Registry::HKEY_CURRENT_USER, &uninstall_key, "DisplayVersion", VERSION)?;
    set_reg_sz(windows::Win32::System::Registry::HKEY_CURRENT_USER, &uninstall_key, "Publisher", APP_NAME)?;
    set_reg_sz(windows::Win32::System::Registry::HKEY_CURRENT_USER, &uninstall_key, "InstallLocation", &dir_str)?;
    set_reg_sz(windows::Win32::System::Registry::HKEY_CURRENT_USER, &uninstall_key, "UninstallString", &format!("\"{exe_str}\" --uninstall"))?;
    set_reg_sz(windows::Win32::System::Registry::HKEY_CURRENT_USER, &uninstall_key, "QuietUninstallString", &format!("\"{exe_str}\" --uninstall --quiet"))?;
    set_reg_dword(windows::Win32::System::Registry::HKEY_CURRENT_USER, &uninstall_key, "NoModify", 1)?;
    set_reg_dword(windows::Win32::System::Registry::HKEY_CURRENT_USER, &uninstall_key, "NoRepair", 1)?;

    let size_kb = std::fs::metadata(target_exe).map(|m| (m.len() / 1024) as u32).unwrap_or(36000);
    set_reg_dword(windows::Win32::System::Registry::HKEY_CURRENT_USER, &uninstall_key, "EstimatedSize", size_kb)?;

    // 4. App Paths registration (allows running `YouTube Music` from Run dialog or command line)
    let app_paths_key = format!(r"Software\Microsoft\Windows\CurrentVersion\App Paths\{EXE_NAME}");
    set_reg_sz(windows::Win32::System::Registry::HKEY_CURRENT_USER, &app_paths_key, "", &exe_str)?;
    set_reg_sz(windows::Win32::System::Registry::HKEY_CURRENT_USER, &app_paths_key, "Path", &dir_str)?;

    // 5. URL Protocol registration
    crate::deeplink::register_protocol_for(target_exe);

    Ok(())
}

#[cfg(windows)]
fn uninstall(quiet: bool) {
    // 0. Terminate any other running instances so directory cleanup does not fail on locked files
    terminate_running_instances();

    // 1. Remove Start Menu shortcut
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let link = PathBuf::from(appdata).join(r"Microsoft\Windows\Start Menu\Programs").join(format!("{APP_NAME}.lnk"));
        let _ = std::fs::remove_file(link);
    }

    // 2. Remove Desktop shortcut
    if let Some(desktop) = desktop_dir() {
        let link = desktop.join(format!("{APP_NAME}.lnk"));
        let _ = std::fs::remove_file(link);
    }

    // 3. Remove Registry entries
    let uninstall_key = format!(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{APP_NAME}");
    delete_reg_tree(windows::Win32::System::Registry::HKEY_CURRENT_USER, &uninstall_key);

    let app_paths_key = format!(r"Software\Microsoft\Windows\CurrentVersion\App Paths\{EXE_NAME}");
    delete_reg_tree(windows::Win32::System::Registry::HKEY_CURRENT_USER, &app_paths_key);

    delete_reg_tree(windows::Win32::System::Registry::HKEY_CURRENT_USER, r"Software\Classes\youtube-music");
    delete_reg_tree(windows::Win32::System::Registry::HKEY_CURRENT_USER, r"Software\Classes\ytm-rs");

    // 4. Notify user before spawning the delayed directory removal so the modal dialog
    // doesn't hold the running executable locked while the cleanup script runs.
    if !quiet {
        use windows::core::HSTRING;
        use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONINFORMATION, MB_OK};
        unsafe {
            let msg = HSTRING::from(format!("{APP_NAME} has been uninstalled from your PC."));
            let title = HSTRING::from(APP_NAME);
            MessageBoxW(
                None,
                windows::core::PCWSTR(msg.as_ptr()),
                windows::core::PCWSTR(title.as_ptr()),
                MB_OK | MB_ICONINFORMATION,
            );
        }
    }

    // 5. Clean up install directory via detached PowerShell after process exits.
    // Pass the path through an environment variable with `-LiteralPath` to prevent shell injection.
    if let Some(install_dir) = default_install_dir()
        && install_dir.exists()
    {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            let system = std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
            let ps = system.join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
            let mut cmd = std::process::Command::new(ps);
            cmd.args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                "Start-Sleep -Seconds 1; if ($env:YTM_UNINSTALL_DIR) { Remove-Item -LiteralPath $env:YTM_UNINSTALL_DIR -Recurse -Force -ErrorAction SilentlyContinue }",
            ])
            .env("YTM_UNINSTALL_DIR", &install_dir)
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
            let _ = cmd.spawn();
    }
}

#[cfg(windows)]
fn set_reg_sz(root: windows::Win32::System::Registry::HKEY, key: &str, name: &str, value: &str) -> windows::core::Result<()> {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::System::Registry::{REG_SZ, RegSetKeyValueW};

    let data: Vec<u16> = value.encode_utf16().chain(Some(0)).collect();
    let name_hstr = HSTRING::from(name);
    unsafe {
        RegSetKeyValueW(
            root,
            &HSTRING::from(key),
            if name.is_empty() { PCWSTR::null() } else { PCWSTR(name_hstr.as_ptr()) },
            REG_SZ.0,
            Some(data.as_ptr().cast()),
            (data.len() * 2) as u32,
        )
    }
    .ok()
}

#[cfg(windows)]
fn set_reg_dword(root: windows::Win32::System::Registry::HKEY, key: &str, name: &str, value: u32) -> windows::core::Result<()> {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::System::Registry::{REG_DWORD, RegSetKeyValueW};

    let name_hstr = HSTRING::from(name);
    unsafe {
        RegSetKeyValueW(
            root,
            &HSTRING::from(key),
            PCWSTR(name_hstr.as_ptr()),
            REG_DWORD.0,
            Some((&value as *const u32).cast()),
            4,
        )
    }
    .ok()
}

#[cfg(windows)]
fn delete_reg_tree(root: windows::Win32::System::Registry::HKEY, key: &str) {
    use windows::core::HSTRING;
    use windows::Win32::System::Registry::RegDeleteTreeW;
    unsafe {
        let _ = RegDeleteTreeW(root, &HSTRING::from(key));
    }
}

#[cfg(windows)]
fn create_shortcut(target: &Path, shortcut_path: &Path, description: &str) -> anyhow::Result<()> {
    use windows::core::{HSTRING, Interface, PCWSTR};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED, IPersistFile,
    };
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};

    unsafe {
        let init_ok = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        struct CoUninit(bool);
        impl Drop for CoUninit {
            fn drop(&mut self) {
                if self.0 {
                    unsafe { CoUninitialize() };
                }
            }
        }
        let _guard = CoUninit(init_ok);

        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        let target_hstr = HSTRING::from(target.as_os_str());
        link.SetPath(PCWSTR(target_hstr.as_ptr()))?;

        if let Some(parent) = target.parent() {
            let dir_hstr = HSTRING::from(parent.as_os_str());
            link.SetWorkingDirectory(PCWSTR(dir_hstr.as_ptr()))?;
        }

        let desc_hstr = HSTRING::from(description);
        link.SetDescription(PCWSTR(desc_hstr.as_ptr()))?;

        let icon_hstr = HSTRING::from(target.as_os_str());
        link.SetIconLocation(PCWSTR(icon_hstr.as_ptr()), 0)?;

        let persist: IPersistFile = link.cast()?;
        let path_hstr = HSTRING::from(shortcut_path.as_os_str());
        persist.Save(PCWSTR(path_hstr.as_ptr()), true)?;
    }
    Ok(())
}

#[cfg(windows)]
fn desktop_dir() -> Option<PathBuf> {
    // 1. Check User Shell Folders\Desktop (handles OneDrive redirection on Windows 10/11)
    if let Some(p) = get_user_shell_folder("Desktop")
        && p.exists()
    {
        return Some(p);
    }
    // 2. Check %ONEDRIVE%\Desktop
    if let Some(onedrive) = std::env::var_os("ONEDRIVE") {
        let p = PathBuf::from(onedrive).join("Desktop");
        if p.exists() {
            return Some(p);
        }
    }
    // 3. Check %USERPROFILE%\Desktop
    if let Some(userprofile) = std::env::var_os("USERPROFILE") {
        let p = PathBuf::from(userprofile).join("Desktop");
        if p.exists() {
            return Some(p);
        }
    }
    None
}

#[cfg(windows)]
fn get_user_shell_folder(name: &str) -> Option<PathBuf> {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::System::Registry::{
        HKEY_CURRENT_USER, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegGetValueW,
    };

    let key = HSTRING::from(r"Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders");
    let name_hstr = HSTRING::from(name);
    let mut buf = [0u16; 512];
    let mut len = (buf.len() * 2) as u32;

    unsafe {
        let status = RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR(name_hstr.as_ptr()),
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut len),
        );
        if status.is_ok() {
            let u16_len = (len / 2).saturating_sub(1) as usize;
            let path_str = String::from_utf16_lossy(&buf[..u16_len]);
            let expanded = shellexpand(&path_str);
            return Some(PathBuf::from(expanded));
        }
    }
    None
}

#[cfg(windows)]
fn shellexpand(path: &str) -> String {
    if let Some(stripped) = path.strip_prefix("%USERPROFILE%")
        && let Some(userprofile) = std::env::var_os("USERPROFILE")
    {
        return format!("{}{stripped}", userprofile.to_string_lossy());
    }
    path.to_string()
}

#[cfg(windows)]
fn terminate_running_instances() {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let my_pid = std::process::id();
    let system = std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
    let taskkill = system.join(r"System32\taskkill.exe");

    let mut killed = false;
    for name in [EXE_NAME, "youtube_music.exe"] {
        if std::process::Command::new(&taskkill)
            .args(["/F", "/FI", &format!("PID ne {my_pid}"), "/IM", name])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
        {
            killed = true;
        }
    }
    if killed {
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
}

#[cfg(windows)]
fn cleanup_old_files(install_dir: &Path) {
    let old_prefix = format!("{EXE_NAME}.old.");
    let new_prefix = format!("{EXE_NAME}.new.");
    if let Ok(entries) = std::fs::read_dir(install_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if name_str.starts_with(&old_prefix) || name_str.starts_with(&new_prefix) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}
