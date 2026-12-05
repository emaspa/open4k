//! Capture device discovery (V4L2 video, PulseAudio/PipeWire audio).

use std::fs;
use std::path::{Path, PathBuf};

use gstreamer as gst;
use gst::prelude::*;
use gst::glib;

/// Known Elgato hardware, keyed by USB product ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardKind {
    Elgato4KX,
    Elgato4KS,
    CamLink4K,
    Hd60X,
    OtherElgato,
    Generic,
}

impl CardKind {
    pub fn from_ids(vid: u16, pid: u16) -> Self {
        if vid != 0x0fd9 {
            return Self::Generic;
        }
        match pid {
            0x009b..=0x009d => Self::Elgato4KX,
            0x00ae | 0x00af => Self::Elgato4KS,
            0x0066 => Self::CamLink4K,
            0x008a => Self::Hd60X,
            _ => Self::OtherElgato,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Elgato4KX => "Elgato 4K X",
            Self::Elgato4KS => "Elgato 4K S",
            Self::CamLink4K => "Elgato Cam Link 4K",
            Self::Hd60X => "Elgato HD60 X",
            Self::OtherElgato => "Elgato device",
            Self::Generic => "UVC device",
        }
    }

    /// Supports vendor controls (HDR tone mapping, EDID, ...).
    pub fn has_controls(self) -> bool {
        matches!(self, Self::Elgato4KX | Self::Elgato4KS)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbInfo {
    pub vid: u16,
    pub pid: u16,
    pub busnum: u32,
    pub devnum: u32,
    pub speed_mbps: Option<u32>,
    pub sysfs: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ModeFormat {
    /// GStreamer raw format name, e.g. "NV12".
    Raw(String),
    Mjpeg,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct VideoMode {
    pub format: ModeFormat,
    pub width: u32,
    pub height: u32,
    pub fps_num: i32,
    pub fps_den: i32,
}

impl VideoMode {
    pub fn fps(&self) -> f64 {
        self.fps_num as f64 / self.fps_den.max(1) as f64
    }

    pub fn format_label(&self) -> String {
        match &self.format {
            ModeFormat::Raw(f) => match f.as_str() {
                "P010_10LE" => "P010 (10-bit HDR)".into(),
                "YUY2" => "YUY2 4:2:2".into(),
                "NV12" => "NV12 4:2:0".into(),
                other => other.into(),
            },
            ModeFormat::Mjpeg => "MJPEG".into(),
        }
    }

    pub fn label(&self) -> String {
        format!("{}×{} @ {:.2} fps · {}", self.width, self.height, self.fps(), self.format_label())
    }

    /// Stable key for persisting the selection.
    pub fn key(&self) -> String {
        format!("{:?}:{}x{}@{}/{}", self.format, self.width, self.height, self.fps_num, self.fps_den)
    }

    pub fn caps_string(&self) -> String {
        match &self.format {
            ModeFormat::Raw(f) => format!(
                "video/x-raw,format={f},width={},height={},framerate={}/{}",
                self.width, self.height, self.fps_num, self.fps_den
            ),
            ModeFormat::Mjpeg => format!(
                "image/jpeg,width={},height={},framerate={}/{}",
                self.width, self.height, self.fps_num, self.fps_den
            ),
        }
    }

    /// Ranking for picking a sensible default: prefer raw, then resolution, then fps.
    fn score(&self) -> (u64, u64, u64) {
        let raw = matches!(self.format, ModeFormat::Raw(_)) as u64;
        let px = self.width as u64 * self.height as u64;
        let fps = (self.fps() * 100.0) as u64;
        (px, fps, raw)
    }
}

#[derive(Debug, Clone)]
pub struct VideoDevice {
    pub name: String,
    pub path: String,
    pub modes: Vec<VideoMode>,
    pub usb: Option<UsbInfo>,
    pub kind: CardKind,
}

impl VideoDevice {
    pub fn best_mode(&self) -> Option<&VideoMode> {
        self.modes.iter().max_by_key(|m| m.score())
    }
}

#[derive(Debug, Clone)]
pub struct AudioDevice {
    pub name: String,
    pub id: String,
    pub device: gst::Device,
}

impl AudioDevice {
    /// Source elements to try, best first. GStreamer's PipeWire provider
    /// hides the PulseAudio one, so every device comes as pipewiresrc, which
    /// loses most of the audio once a queue sits downstream (the monitor's
    /// tee branches): 60-97% silence measured on a 4K S, where pulsesrc on
    /// the same node (through pipewire-pulse) is clean. Prefer pulsesrc and
    /// keep the device's own element as the fallback.
    pub fn source_elements(&self) -> Vec<gst::Element> {
        let mut out = Vec::new();
        let node = self.device.properties().and_then(|p| p.get::<String>("node.name").ok());
        if let Some(node) = node
            && let Ok(e) = gst::ElementFactory::make("pulsesrc").property("device", &node).build()
        {
            out.push(e);
        }
        if let Ok(e) = self.device.create_element(None) {
            out.push(e);
        }
        out
    }
}

fn read_hex(p: &Path) -> Option<u16> {
    u16::from_str_radix(fs::read_to_string(p).ok()?.trim(), 16).ok()
}

fn read_num(p: &Path) -> Option<u32> {
    fs::read_to_string(p).ok()?.trim().parse().ok()
}

/// Walk up from a /dev/videoN node to its USB device in sysfs.
pub fn usb_info_for_video(path: &str) -> Option<UsbInfo> {
    let node = Path::new(path).file_name()?.to_str()?;
    let dev = fs::canonicalize(format!("/sys/class/video4linux/{node}/device")).ok()?;
    for anc in dev.ancestors() {
        if let (Some(vid), Some(pid)) = (read_hex(&anc.join("idVendor")), read_hex(&anc.join("idProduct"))) {
            return Some(UsbInfo {
                vid,
                pid,
                busnum: read_num(&anc.join("busnum"))?,
                devnum: read_num(&anc.join("devnum"))?,
                speed_mbps: read_num(&anc.join("speed")),
                sysfs: anc.to_path_buf(),
            });
        }
    }
    None
}

fn fractions(v: &glib::SendValue) -> Vec<(i32, i32)> {
    if let Ok(f) = v.get::<gst::Fraction>() {
        return vec![(f.numer(), f.denom())];
    }
    if let Ok(list) = v.get::<gst::List>() {
        return list.iter().filter_map(|x| x.get::<gst::Fraction>().ok()).map(|f| (f.numer(), f.denom())).collect();
    }
    if let Ok(r) = v.get::<gst::FractionRange>() {
        // Offer the endpoints of a continuous range.
        let (a, b) = (r.min(), r.max());
        return vec![(a.numer(), a.denom()), (b.numer(), b.denom())];
    }
    Vec::new()
}

fn ints(v: &glib::SendValue) -> Vec<u32> {
    if let Ok(i) = v.get::<i32>() {
        return vec![i as u32];
    }
    if let Ok(list) = v.get::<gst::List>() {
        return list.iter().filter_map(|x| x.get::<i32>().ok()).map(|i| i as u32).collect();
    }
    if let Ok(r) = v.get::<gst::IntRange<i32>>() {
        return vec![r.max() as u32];
    }
    Vec::new()
}

fn strings(v: &glib::SendValue) -> Vec<String> {
    if let Ok(s) = v.get::<String>() {
        return vec![s];
    }
    if let Ok(list) = v.get::<gst::List>() {
        return list.iter().filter_map(|x| x.get::<String>().ok()).collect();
    }
    Vec::new()
}

pub fn modes_from_caps(caps: &gst::Caps) -> Vec<VideoMode> {
    let mut out = Vec::new();
    for (s, features) in caps.iter_with_features() {
        if !features.is_any() && features.contains("memory:DMABuf") {
            continue;
        }
        let formats: Vec<ModeFormat> = match s.name().as_str() {
            "video/x-raw" => s.value("format").map(strings).unwrap_or_default().into_iter().map(ModeFormat::Raw).collect(),
            "image/jpeg" => vec![ModeFormat::Mjpeg],
            _ => continue,
        };
        let widths = s.value("width").map(ints).unwrap_or_default();
        let heights = s.value("height").map(ints).unwrap_or_default();
        let rates = s.value("framerate").map(fractions).unwrap_or_default();
        for f in &formats {
            for &w in &widths {
                for &h in &heights {
                    for &(n, d) in &rates {
                        if n <= 0 {
                            continue;
                        }
                        let m = VideoMode { format: f.clone(), width: w, height: h, fps_num: n, fps_den: d };
                        if !out.contains(&m) {
                            out.push(m);
                        }
                    }
                }
            }
        }
    }
    out.sort_by_key(|m| std::cmp::Reverse(m.score()));
    out
}

/// Enumerate V4L2 capture devices.
pub fn list_video() -> Vec<VideoDevice> {
    let monitor = gst::DeviceMonitor::new();
    monitor.add_filter(Some("Video/Source"), None);
    let devices = match monitor.start() {
        Ok(()) => {
            let d = monitor.devices();
            monitor.stop();
            d
        }
        Err(e) => {
            tracing::warn!("device monitor failed: {e}");
            Default::default()
        }
    };
    let mut out: Vec<VideoDevice> = Vec::new();
    for dev in devices {
        let Some(props) = dev.properties() else { continue };
        let api = props.get::<String>("device.api").unwrap_or_default();
        let path = props
            .get::<String>("device.path")
            .or_else(|_| props.get::<String>("api.v4l2.path"))
            .unwrap_or_default();
        if api != "v4l2" || !path.starts_with("/dev/video") {
            continue;
        }
        if out.iter().any(|d| d.path == path) {
            continue;
        }
        let modes = dev.caps().map(|c| modes_from_caps(&c)).unwrap_or_default();
        if modes.is_empty() {
            continue;
        }
        let usb = usb_info_for_video(&path);
        let kind = usb.as_ref().map(|u| CardKind::from_ids(u.vid, u.pid)).unwrap_or(CardKind::Generic);
        out.push(VideoDevice { name: dev.display_name().to_string(), path, modes, usb, kind });
    }
    // Elgato devices first.
    out.sort_by_key(|d| (d.kind == CardKind::Generic, d.path.clone()));
    out
}

/// Enumerate audio capture sources.
pub fn list_audio() -> Vec<AudioDevice> {
    let monitor = gst::DeviceMonitor::new();
    monitor.add_filter(Some("Audio/Source"), None);
    let devices = match monitor.start() {
        Ok(()) => {
            let d = monitor.devices();
            monitor.stop();
            d
        }
        Err(e) => {
            tracing::warn!("audio device monitor failed: {e}");
            Default::default()
        }
    };
    let mut out = Vec::new();
    for dev in devices {
        let name = dev.display_name().to_string();
        let id = dev
            .properties()
            .and_then(|p| {
                p.get::<String>("node.name")
                    .or_else(|_| p.get::<String>("device.name"))
                    .or_else(|_| p.get::<String>("alsa.card_name"))
                    .ok()
            })
            .unwrap_or_else(|| name.clone());
        if out.iter().any(|a: &AudioDevice| a.id == id) {
            continue;
        }
        out.push(AudioDevice { name, id, device: dev });
    }
    out
}

/// Pick the audio source belonging to a capture card, by name similarity.
pub fn match_audio<'a>(video: &VideoDevice, audio: &'a [AudioDevice]) -> Option<&'a AudioDevice> {
    let key = video.name.to_lowercase();
    let words: Vec<&str> = key.split_whitespace().filter(|w| w.len() > 1).collect();
    audio
        .iter()
        .filter(|a| !a.name.to_lowercase().contains("monitor"))
        .max_by_key(|a| {
            let n = a.name.to_lowercase();
            words.iter().filter(|w| n.contains(*w)).count()
        })
        .filter(|a| {
            let n = a.name.to_lowercase();
            words.iter().filter(|w| n.contains(*w)).count() >= 2.min(words.len())
        })
}
