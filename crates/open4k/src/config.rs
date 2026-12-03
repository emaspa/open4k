//! Persisted user configuration.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Upscaler {
    /// Nearest neighbour (integer scaling for pixel art / retro consoles).
    Nearest,
    Bilinear,
    Bicubic,
    Lanczos,
    /// AMD FidelityFX Super Resolution 1 (EASU + RCAS).
    Fsr1,
}

impl Upscaler {
    pub const ALL: [Upscaler; 5] = [Self::Fsr1, Self::Lanczos, Self::Bicubic, Self::Bilinear, Self::Nearest];
    pub fn label(self) -> &'static str {
        match self {
            Self::Nearest => "Nearest (pixel-perfect)",
            Self::Bilinear => "Bilinear",
            Self::Bicubic => "Bicubic (Catmull-Rom)",
            Self::Lanczos => "Lanczos-3",
            Self::Fsr1 => "AMD FSR 1 (EASU)",
        }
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
}

impl FrameGen {
    pub const ALL: [FrameGen; 5] = [Self::Off, Self::Adaptive, Self::X2, Self::X3, Self::X4];
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Adaptive => "Adaptive (match display)",
            Self::X2 => "2× frame rate",
            Self::X3 => "3× frame rate",
            Self::X4 => "4× frame rate",
        }
    }
    pub fn multiplier(self) -> Option<u32> {
        match self {
            Self::X2 => Some(2),
            Self::X3 => Some(3),
            Self::X4 => Some(4),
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

#[derive(Debug, Clone, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct EnhanceSettings {
    pub upscaler: Upscaler,
    pub output: OutputSize,
    /// 0 = off, 1 = strongest.
    pub sharpness: f32,
    pub framegen: FrameGen,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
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
    pub reset_4kx_before_stream: bool,
    pub stall_watchdog: bool,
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
            reset_4kx_before_stream: true,
            stall_watchdog: true,
        }
    }
}

impl Config {
    fn path() -> Option<PathBuf> {
        directories::ProjectDirs::from("io.github", "emaspa", "open4k").map(|d| d.config_dir().join("config.toml"))
    }

    pub fn load() -> Self {
        Self::path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| toml::from_str(&s).map_err(|e| tracing::warn!("config parse error: {e}")).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let Some(path) = Self::path() else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        match toml::to_string_pretty(self) {
            Ok(s) => {
                if let Err(e) = std::fs::write(&path, s) {
                    tracing::warn!("failed to save config: {e}");
                }
            }
            Err(e) => tracing::warn!("failed to serialise config: {e}"),
        }
    }
}
