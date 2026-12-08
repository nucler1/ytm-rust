//! Which GPU API draws the window. OpenGL unless the user picks wgpu (Vulkan; Metal on
//! macOS) in Settings › Window. The UI is a few thousand 2D triangles that only redraw
//! when something changes, so wgpu brings no visible speedup here, and it was measured
//! at about three times the memory and five times the video memory (issue #42). It's
//! there for drivers whose OpenGL misdraws, or for whoever prefers it.

use std::path::Path;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Renderer {
    OpenGl,
    Wgpu,
}

/// Which GPU adapter wgpu prefers on hybrid/multi-GPU systems (defaults to Integrated for low power).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GpuPreference {
    /// Prefer integrated graphics (Intel UHD/Iris, AMD Radeon iGPU) to save battery and keep dGPU idle.
    #[default]
    Integrated,
    /// Let the driver/OS choose automatically.
    Auto,
    /// Prefer a dedicated/discrete GPU when available.
    Dedicated,
}

impl GpuPreference {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Integrated => "integrated",
            Self::Auto => "auto",
            Self::Dedicated => "dedicated",
        }
    }

    pub fn from_str_opt(s: &str) -> Self {
        match s.trim() {
            "auto" => Self::Auto,
            "dedicated" => Self::Dedicated,
            _ => Self::Integrated,
        }
    }

    pub fn power_preference(self) -> wgpu::PowerPreference {
        match self {
            Self::Integrated => wgpu::PowerPreference::LowPower,
            Self::Auto => wgpu::PowerPreference::None,
            Self::Dedicated => wgpu::PowerPreference::HighPerformance,
        }
    }
}

static ACTIVE: OnceLock<Renderer> = OnceLock::new();
static ACTIVE_GPU: OnceLock<GpuPreference> = OnceLock::new();

/// A one-time relaunch after OpenGL could not create a window.
pub const RETRY_FLAG: &str = "--renderer-retry";
/// A one-time relaunch after wgpu could not create a window.
pub const OPENGL_RETRY_FLAG: &str = "--renderer-opengl-retry";

pub fn retrying() -> bool {
    std::env::args_os().skip(1).any(|a| a == RETRY_FLAG)
}

pub fn retrying_opengl() -> bool {
    std::env::args_os().skip(1).any(|a| a == OPENGL_RETRY_FLAG)
}

/// The relaunch's arguments: this launch's own (a jam link to join, say), without the
/// predecessor's `--after=` or prior retry flags, plus `flag`.
fn retry_args_with(args: impl Iterator<Item = std::ffi::OsString>, flag: &str) -> Vec<String> {
    let mut out: Vec<String> = args
        .filter_map(|a| a.into_string().ok())
        .filter(|a| !a.starts_with("--after=") && a != RETRY_FLAG && a != OPENGL_RETRY_FLAG)
        .collect();
    out.push(flag.into());
    out
}

pub fn retry_args(args: impl Iterator<Item = std::ffi::OsString>) -> Vec<String> {
    retry_args_with(args, RETRY_FLAG)
}

pub fn opengl_retry_args(args: impl Iterator<Item = std::ffi::OsString>) -> Vec<String> {
    retry_args_with(args, OPENGL_RETRY_FLAG)
}

/// The saved choice; wgpu falls back to OpenGL when no adapter for it answers, since a
/// window that fails to open can't be switched back from inside the app.
fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, text).is_ok() && std::fs::rename(&tmp, path).is_ok() {
        return Ok(());
    }
    let _ = std::fs::remove_file(&tmp);
    std::fs::write(path, text)
}

pub fn init(data_dir: &Path) -> Renderer {
    let gpu = load_gpu_pref(data_dir);
    let _ = ACTIVE_GPU.set(gpu);
    let mut r = if retrying_opengl() { Renderer::OpenGl } else if retrying() { Renderer::Wgpu } else { load(data_dir) };
    if r == Renderer::Wgpu && !available() {
        log::warn!("renderer: no {} adapter; drawing with OpenGL", api_name());
        r = Renderer::OpenGl;
    }
    let _ = ACTIVE.set(r);
    r
}

/// The renderer this run draws with.
pub fn active() -> Renderer {
    *ACTIVE.get_or_init(|| Renderer::OpenGl)
}

/// The GPU preference this run uses.
pub fn active_gpu_pref() -> GpuPreference {
    *ACTIVE_GPU.get_or_init(|| GpuPreference::Integrated)
}

pub fn load(data_dir: &Path) -> Renderer {
    match std::fs::read_to_string(data_dir.join("renderer")).unwrap_or_default().trim() {
        "wgpu" => Renderer::Wgpu,
        _ => Renderer::OpenGl,
    }
}

pub fn save(data_dir: &Path, r: Renderer) -> std::io::Result<()> {
    write_atomic(&data_dir.join("renderer"), if r == Renderer::Wgpu { "wgpu" } else { "opengl" })
}

pub fn load_gpu_pref(data_dir: &Path) -> GpuPreference {
    std::fs::read_to_string(data_dir.join("gpu_pref"))
        .map(|s| GpuPreference::from_str_opt(&s))
        .unwrap_or(GpuPreference::Integrated)
}

pub fn save_gpu_pref(data_dir: &Path, pref: GpuPreference) -> std::io::Result<()> {
    write_atomic(&data_dir.join("gpu_pref"), pref.as_str())
}

/// The API wgpu draws through here.
pub fn api_name() -> &'static str {
    if cfg!(target_os = "macos") { "Metal" } else { "Vulkan" }
}

pub fn backends() -> wgpu::Backends {
    if cfg!(target_os = "macos") { wgpu::Backends::METAL } else { wgpu::Backends::VULKAN }
}

/// eframe's wgpu settings: only [`backends`], so "Vulkan" never quietly means DX12 or GL.
/// And memory over speed (#154): wgpu's default sets aside big blocks of video memory up
/// front, and eframe's keeps three window-sized images in flight. At a Retina window's
/// size that was over 1.2 GB of video memory, which a Mac counts as the app's own; the
/// UI needs neither.
pub fn wgpu_options() -> eframe::egui_wgpu::WgpuConfiguration {
    let mut setup = eframe::egui_wgpu::WgpuSetupCreateNew::without_display_handle();
    setup.instance_descriptor.backends = backends();
    setup.power_preference = active_gpu_pref().power_preference();
    let device = setup.device_descriptor.clone();
    setup.device_descriptor = std::sync::Arc::new(move |adapter| {
        let mut d = device(adapter);
        d.memory_hints = wgpu::MemoryHints::MemoryUsage;
        // Downlevel limits intersected with adapter resolution ensure older Intel/AMD integrated GPUs never fail device init.
        d.required_limits = wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits());
        d
    });
    eframe::egui_wgpu::WgpuConfiguration {
        surface: eframe::egui_wgpu::SurfaceConfig::LOW_LATENCY,
        wgpu_setup: eframe::egui_wgpu::WgpuSetup::CreateNew(setup),
        ..Default::default()
    }
}

pub fn available() -> bool {
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = backends();
    let instance = wgpu::Instance::new(desc);
    let Ok(rt) = tokio::runtime::Builder::new_current_thread().build() else { return false };
    let opts = wgpu::RequestAdapterOptions {
        power_preference: active_gpu_pref().power_preference(),
        ..Default::default()
    };
    rt.block_on(instance.request_adapter(&opts)).is_ok()
}

#[cfg(test)]
mod tests {
    #[test]
    fn retry_args_keep_the_launch_and_add_the_flag() {
        let args = ["--after=42", "ytm-rs://jam/ABC123"].map(std::ffi::OsString::from);
        assert_eq!(super::retry_args(args.into_iter()), ["ytm-rs://jam/ABC123", super::RETRY_FLAG]);
        assert_eq!(super::retry_args(std::iter::empty()), [super::RETRY_FLAG]);
    }

    #[test]
    fn gpu_preference_defaults_to_integrated_low_power() {
        use super::GpuPreference;
        assert_eq!(GpuPreference::default(), GpuPreference::Integrated);
        assert_eq!(GpuPreference::Integrated.power_preference(), wgpu::PowerPreference::LowPower);
        assert_eq!(GpuPreference::Auto.power_preference(), wgpu::PowerPreference::None);
        assert_eq!(GpuPreference::Dedicated.power_preference(), wgpu::PowerPreference::HighPerformance);
        assert_eq!(GpuPreference::from_str_opt("unknown"), GpuPreference::Integrated);
        assert_eq!(GpuPreference::from_str_opt("dedicated"), GpuPreference::Dedicated);
    }
}
