//! Persisted user configuration.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Upscaler {
    /// No scaling or sharpening: the frame stays at source resolution and the
    /// display stretches it to fit.
    Off,
    /// Nearest neighbour (integer scaling for pixel art / retro consoles).
    Nearest,
    Bilinear,
    Bicubic,
    Lanczos,
    /// AMD FidelityFX Super Resolution 1 (EASU + RCAS).
    Fsr1,
    /// NVIDIA DLSS Super Resolution (temporal, RTX GPUs).
    Dlss,
    /// AMD FSR 3 upscaler (temporal, any GPU).
    Fsr3,
}

impl Upscaler {
    pub const ALL: [Upscaler; 8] =
        [Self::Off, Self::Dlss, Self::Fsr3, Self::Fsr1, Self::Lanczos, Self::Bicubic, Self::Bilinear, Self::Nearest];
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off (source resolution)",
            Self::Nearest => "Nearest (pixel-perfect)",
            Self::Bilinear => "Bilinear",
            Self::Bicubic => "Bicubic (Catmull-Rom)",
            Self::Lanczos => "Lanczos-3",
            Self::Fsr1 => "AMD FSR 1 (EASU)",
            Self::Dlss => "NVIDIA DLSS",
            Self::Fsr3 => "AMD FSR 3",
        }
    }
    /// Accumulates detail over several frames using motion vectors.
    pub fn is_temporal(self) -> bool {
        matches!(self, Self::Dlss | Self::Fsr3)
    }
}

/// Which implementation generates the in-between frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum FrameGenEngine {
    /// Open4K's own motion-compensated interpolation (any GPU, any phase).
    #[default]
    Builtin,
    /// NVIDIA DLSS Frame Generation (RTX 40 and newer; multi-frame on RTX 50).
    Dlss,
    /// AMD FSR 3 frame generation (any GPU, 2× only).
    Fsr3,
}

impl FrameGenEngine {
    pub const ALL: [FrameGenEngine; 3] = [Self::Builtin, Self::Dlss, Self::Fsr3];
    pub fn label(self) -> &'static str {
        match self {
            Self::Builtin => "Open4K interpolation",
            Self::Dlss => "NVIDIA DLSS Frame Generation",
            Self::Fsr3 => "AMD FSR 3 Frame Generation",
        }
    }
    pub fn short(self) -> &'static str {
        match self {
            Self::Builtin => "Open4K",
            Self::Dlss => "DLSS FG",
            Self::Fsr3 => "FSR 3 FG",
        }
    }
    /// Runs once per source frame at fixed phases (vendor engines), rather
    /// than at whatever phase the display asks for.
    pub fn is_vendor(self) -> bool {
        self != Self::Builtin
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FrameGen {
    Off,
    /// Interpolate to whatever the display refreshes at.
    Adaptive,
    X2,
    X3,
    X4,
    X6,
}

impl FrameGen {
    pub const ALL: [FrameGen; 6] = [Self::Off, Self::Adaptive, Self::X2, Self::X3, Self::X4, Self::X6];
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Adaptive => "Adaptive (match display)",
            Self::X2 => "2× frame rate",
            Self::X3 => "3× frame rate",
            Self::X4 => "4× frame rate",
            Self::X6 => "6× frame rate",
        }
    }
    pub fn multiplier(self) -> Option<u32> {
        match self {
            Self::X2 => Some(2),
            Self::X3 => Some(3),
            Self::X4 => Some(4),
            Self::X6 => Some(6),
            _ => None,
        }
    }
    pub fn enabled(self) -> bool {
        self != Self::Off
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MotionQuality {
    Fast,
    Balanced,
    Quality,
}

impl MotionQuality {
    pub const ALL: [MotionQuality; 3] = [Self::Fast, Self::Balanced, Self::Quality];
    /// Width of the base motion-estimation level.
    pub fn base_width(self) -> u32 {
        match self {
            Self::Fast => 640,
            Self::Balanced => 960,
            Self::Quality => 1440,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Fast => "Fast",
            Self::Balanced => "Balanced",
            Self::Quality => "Quality",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OutputSize {
    /// Render at the preview's physical pixel size.
    Window,
    Source,
    P1080,
    P1440,
    P2160,
}

impl OutputSize {
    pub const ALL: [OutputSize; 5] = [Self::Window, Self::Source, Self::P1080, Self::P1440, Self::P2160];
    pub fn label(self) -> &'static str {
        match self {
            Self::Window => "Fit window",
            Self::Source => "Source resolution",
            Self::P1080 => "1080p",
            Self::P1440 => "1440p",
            Self::P2160 => "2160p (4K)",
        }
    }
    pub fn height(self) -> Option<u32> {
        match self {
            Self::P1080 => Some(1080),
            Self::P1440 => Some(1440),
            Self::P2160 => Some(2160),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Override<T> {
    Auto,
    Force(T),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Matrix {
    Bt601,
    Bt709,
    Bt2020,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Transfer {
    Sdr,
    Pq,
    Hlg,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ColorSettings {
    pub brightness: f32,
    pub contrast: f32,
    pub saturation: f32,
    pub gamma: f32,
    pub matrix: Override<Matrix>,
    pub full_range: Override<bool>,
    pub transfer: Override<Transfer>,
    pub tonemap: bool,
    pub hdr_peak_nits: f32,
    pub sdr_white_nits: f32,
}

impl Default for ColorSettings {
    fn default() -> Self {
        Self {
            brightness: 0.0,
            contrast: 1.0,
            saturation: 1.0,
            gamma: 1.0,
            matrix: Override::Auto,
            full_range: Override::Auto,
            transfer: Override::Auto,
            tonemap: true,
            hdr_peak_nits: 1000.0,
            sdr_white_nits: 203.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EnhanceSettings {
    pub upscaler: Upscaler,
    pub output: OutputSize,
    /// 0 = off, 1 = strongest.
    pub sharpness: f32,
    pub framegen: FrameGen,
    pub framegen_engine: FrameGenEngine,
    pub motion_quality: MotionQuality,
    pub show_motion: bool,
}

impl Default for EnhanceSettings {
    fn default() -> Self {
        Self {
            upscaler: Upscaler::Fsr1,
            output: OutputSize::Window,
            sharpness: 0.25,
            framegen: FrameGen::Off,
            framegen_engine: FrameGenEngine::Builtin,
            motion_quality: MotionQuality::Balanced,
            show_motion: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Container {
    Mkv,
    Mp4,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecordSource {
    /// Exactly what the card delivers.
    Original,
    /// The upscaled / frame-generated output.
    Enhanced,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecordSettings {
    pub directory: PathBuf,
    pub container: Container,
    /// GStreamer element factory name; empty = best available.
    pub encoder: String,
    pub bitrate_kbps: u32,
    pub source: RecordSource,
    pub record_audio: bool,
}

impl Default for RecordSettings {
    fn default() -> Self {
        let dir = directories::UserDirs::new()
            .and_then(|d| d.video_dir().map(|p| p.join("Open4K")))
            .unwrap_or_else(|| PathBuf::from("."));
        Self {
            directory: dir,
            container: Container::Mkv,
            encoder: String::new(),
            bitrate_kbps: 40_000,
            source: RecordSource::Original,
            record_audio: true,
        }
    }
}

/// A named snapshot of the Picture, Enhance and Record settings. Source,
/// mode and audio device stay per-machine and aren't part of a profile.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Profile {
    pub color: ColorSettings,
    pub enhance: EnhanceSettings,
    pub record: RecordSettings,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub last_video_device: Option<String>,
    pub last_audio_device: Option<String>,
    pub last_mode: Option<String>,
    pub enhance: EnhanceSettings,
    pub color: ColorSettings,
    pub record: RecordSettings,
    pub monitor_volume: f32,
    pub monitor_muted: bool,
    pub show_stats: bool,
    pub inspector_open: bool,
    /// Reset a 4K X before restarting a stream (works around firmware that
    /// stops delivering video after a stream is closed; upstream issue #8).
    /// Off by default: firmware 25.08.15 reopens fine without it, and every
    /// 4K X setting change ends in a reopen.
    pub reset_4kx_before_stream: bool,
    pub stall_watchdog: bool,
    /// EDID source last chosen for the 4K X ("display", "merged", "internal").
    /// The card can't report it, so the Device tab shows this instead.
    pub edid_source_4kx: Option<String>,
    pub profiles: BTreeMap<String, Profile>,
    /// The profile last loaded or saved; the settings may have changed since.
    pub active_profile: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            last_video_device: None,
            last_audio_device: None,
            last_mode: None,
            enhance: EnhanceSettings::default(),
            color: ColorSettings::default(),
            record: RecordSettings::default(),
            monitor_volume: 1.0,
            monitor_muted: false,
            show_stats: true,
            inspector_open: true,
            reset_4kx_before_stream: false,
            stall_watchdog: true,
            edid_source_4kx: None,
            profiles: BTreeMap::new(),
            active_profile: None,
        }
    }
}

impl Config {
    pub fn edid_source_4kx(&self) -> Option<elgato4k_linux::EdidSource> {
        self.edid_source_4kx.as_deref().and_then(|s| s.parse().ok())
    }

    fn path() -> Option<PathBuf> {
        directories::ProjectDirs::from("io.github", "emaspa", "open4k").map(|d| d.config_dir().join("config.toml"))
    }

    pub fn load() -> Self {
        Self::path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| toml::from_str(&s).map_err(|e| tracing::warn!("config parse error: {e}")).ok())
            .unwrap_or_default()
    }

    pub fn to_toml(&self) -> Option<String> {
        toml::to_string_pretty(self).map_err(|e| tracing::warn!("failed to serialise config: {e}")).ok()
    }

    /// Write serialised config, through a temporary file so a crash mid-write
    /// can't leave a truncated config behind.
    pub fn write(toml: &str) {
        let Some(path) = Self::path() else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("toml.tmp");
        if let Err(e) = std::fs::write(&tmp, toml).and_then(|()| std::fs::rename(&tmp, &path)) {
            tracing::warn!("failed to save config: {e}");
        }
    }

    pub fn current_profile(&self) -> Profile {
        Profile { color: self.color.clone(), enhance: self.enhance.clone(), record: self.record.clone() }
    }

    /// Whether the settings differ from the active profile.
    pub fn profile_modified(&self) -> bool {
        self.active_profile
            .as_ref()
            .and_then(|n| self.profiles.get(n))
            .is_some_and(|p| *p != self.current_profile())
    }

    pub fn save_profile(&mut self, name: &str) {
        self.profiles.insert(name.to_string(), self.current_profile());
        self.active_profile = Some(name.to_string());
    }

    pub fn load_profile(&mut self, name: &str) -> bool {
        let Some(p) = self.profiles.get(name).cloned() else { return false };
        self.color = p.color;
        self.enhance = p.enhance;
        self.record = p.record;
        self.active_profile = Some(name.to_string());
        true
    }

    pub fn delete_profile(&mut self, name: &str) {
        self.profiles.remove(name);
        if self.active_profile.as_deref() == Some(name) {
            self.active_profile = None;
        }
    }
}

#[cfg(test)]
mod profile_tests {
    use super::*;

    #[test]
    fn save_modify_load_delete() {
        let mut c = Config::default();
        c.enhance.upscaler = Upscaler::Lanczos;
        c.save_profile("PS5");
        assert_eq!(c.active_profile.as_deref(), Some("PS5"));
        assert!(!c.profile_modified());

        c.enhance.upscaler = Upscaler::Off;
        c.color.brightness = 0.2;
        assert!(c.profile_modified());

        assert!(c.load_profile("PS5"));
        assert_eq!(c.enhance.upscaler, Upscaler::Lanczos);
        assert_eq!(c.color.brightness, ColorSettings::default().brightness);
        assert!(!c.profile_modified());
        assert!(!c.load_profile("missing"));

        c.delete_profile("PS5");
        assert!(c.profiles.is_empty());
        assert_eq!(c.active_profile, None);
    }

    #[test]
    fn profiles_survive_toml_round_trip() {
        let mut c = Config::default();
        c.enhance.upscaler = Upscaler::Dlss;
        c.save_profile("DLSS 4K");
        c.enhance.upscaler = Upscaler::Off;
        c.save_profile("Raw");
        let back: Config = toml::from_str(&c.to_toml().unwrap()).unwrap();
        assert_eq!(back.profiles, c.profiles);
        assert_eq!(back.active_profile.as_deref(), Some("Raw"));
        assert_eq!(back.profiles["DLSS 4K"].enhance.upscaler, Upscaler::Dlss);
    }

    #[test]
    fn old_config_without_profiles_still_loads() {
        let old = "last_mode = \"x\"\nmonitor_volume = 0.5\n";
        let c: Config = toml::from_str(old).unwrap();
        assert!(c.profiles.is_empty());
        assert_eq!(c.active_profile, None);
        assert_eq!(c.monitor_volume, 0.5);
    }
}
