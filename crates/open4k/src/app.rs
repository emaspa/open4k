//! Application state and per-frame logic (capture → GPU → present).

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui;
use gstreamer as gst;
use gst::prelude::*;
use gstreamer_video::prelude::*;

use crate::config::{Config, FrameGen, FrameGenEngine, OutputSize, RecordSource, Upscaler};
use crate::control::{Command, Controller, Event, Setting};
use crate::gpu::readback::Readback;
use crate::gpu::{FrameMeta, Processor, Tex};
use crate::media::audio::AudioMonitor;
use crate::media::capture::{CaptureSession, SessionEvent, SourceSpec};
use crate::media::devices::{self, AudioDevice, CardKind, VideoDevice, VideoMode};
use crate::media::recorder::{self, EncoderInfo, Recorder};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Device,
    Picture,
    Enhance,
    Audio,
    Record,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Success,
    Warning,
    Error,
}

pub struct Toast {
    pub text: String,
    pub kind: ToastKind,
    pub until: Instant,
}

/// What the user picked as the source.
#[derive(Debug, Clone, PartialEq)]
pub enum SourceChoice {
    None,
    Device { path: String },
    TestPattern,
    File(PathBuf),
}

/// Moving-average rate counter.
#[derive(Default)]
pub struct RateMeter {
    stamps: std::collections::VecDeque<Instant>,
}

impl RateMeter {
    pub fn tick(&mut self, t: Instant) {
        self.stamps.push_back(t);
        while self.stamps.front().is_some_and(|s| t.duration_since(*s) > Duration::from_secs(1)) {
            self.stamps.pop_front();
        }
    }
    pub fn rate(&self) -> f64 {
        if self.stamps.len() < 2 {
            return 0.0;
        }
        let span = self.stamps.back().unwrap().duration_since(*self.stamps.front().unwrap()).as_secs_f64();
        if span <= 0.0 { 0.0 } else { (self.stamps.len() - 1) as f64 / span }
    }
    pub fn clear(&mut self) {
        self.stamps.clear();
    }
}

/// Pending work after a USB reset / libusb setting change.
enum Pending {
    /// Restart capture on the device at this USB port once it reappears.
    Restart { at: Instant, sysfs: Option<PathBuf>, then_apply: Option<Setting> },
}

pub struct EnhancedRec {
    pub rb: Readback<Option<gst::ClockTime>>,
    pub scratch: Tex,
    pub out: Tex,
}

pub struct App {
    pub cfg: Config,
    pub processor: Processor,
    pub render_state: egui_wgpu::RenderState,
    pub tex_id: Option<egui::TextureId>,
    tex_gen: u64,
    pub gpu_name: String,
    pub gpu_backend: String,

    pub devices: Vec<VideoDevice>,
    pub audio_devices: Vec<AudioDevice>,
    pub choice: SourceChoice,
    pub mode: Option<VideoMode>,
    pub session: Option<CaptureSession>,
    pub session_kind: CardKind,
    pub audio: Option<AudioMonitor>,
    pub audio_choice: Option<String>,
    last_device_scan: Instant,

    pub recorder: Option<Arc<Recorder>>,
    finishing: Vec<Arc<Recorder>>,
    pub enhanced_rec: Option<EnhancedRec>,
    pub encoders: Vec<EncoderInfo>,
    screenshot_rb: Option<Readback<PathBuf>>,
    pub screenshot_requested: bool,

    pub controller: Controller,
    pub device_status: Option<elgato4k_linux::DeviceStatus>,
    pub signal: Option<Result<elgato4k_linux::HdmiSignal, String>>,
    signal_supported: Option<bool>,
    last_signal_poll: Instant,
    pending: Option<Pending>,
    streamed_ports: HashSet<PathBuf>,
    /// V4L2 devices whose MJPEG the hardware JPEG decoder couldn't decode
    /// (nvjpegdec rejects 4:2:2, which the 4K S sends); they use jpegdec.
    sw_jpeg_devices: HashSet<String>,
    last_reset: Option<Instant>,
    /// Watchdog resets since frames last flowed; it gives up after `WATCHDOG_TRIES`.
    watchdog_resets: u32,
    /// Automatic reconnect after a device error: (when, attempts so far).
    reconnect_at: Option<Instant>,
    reconnect_attempts: u32,
    pub busy: Option<String>,

    pub toasts: Vec<Toast>,
    pub input_rate: RateMeter,
    pub output_rate: RateMeter,
    last_presented: Option<(u64, u32)>,
    source_interval: f64,
    /// Seconds between display refreshes (egui's stable frame time).
    pub display_interval: f64,
    shown_messages: std::collections::HashSet<String>,
    last_arrival: Option<Instant>,
    pub tab: Tab,
    pub fullscreen: bool,
    pub preview_px: (u32, u32),
    pub status_line: String,
    pub cli_screenshot: Option<(PathBuf, Instant)>,
    pub udev_installed: bool,
    repaint_ctx: egui::Context,
    /// CLI automation: (seconds, started-at).
    auto_record: Option<(f64, Option<Instant>)>,
    pub quit_requested: bool,
    /// Config as last written, so autosave only writes on change.
    saved_config: Option<String>,
    last_autosave: Instant,
    /// Text in the profile picker's "save as" field.
    pub profile_name: String,
    /// A profile overwrite or delete waiting for its confirm click.
    pub profile_confirm: Option<ProfileConfirm>,
    persist_config: bool,
}

/// Stall-watchdog resets in a row before it gives up.
const WATCHDOG_TRIES: u32 = 2;

#[derive(Debug, Clone, PartialEq)]
pub enum ProfileConfirm {
    Overwrite(String),
    Delete(String),
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, cli: crate::Cli) -> Self {
        // Command-line overrides and automation runs (screenshot/record) are
        // one-off: never write them back to the user's config file.
        let persist_config = cli.screenshot.is_none()
            && cli.record_secs.is_none()
            && !cli.record_enhanced
            && cli.upscaler.is_none()
            && cli.output.is_none()
            && cli.framegen.is_none()
            && cli.fg_engine.is_none();
        crate::ui::theme::apply(&cc.egui_ctx);
        let rs = cc.wgpu_render_state.clone().expect("open4k requires the wgpu renderer");
        let info = rs.adapter.get_info();
        let processor = Processor::new(rs.device.clone(), rs.queue.clone());
        let repaint_ctx = cc.egui_ctx.clone();
        let controller = Controller::new(move || repaint_ctx.request_repaint());
        let mut cfg = Config::load();
        let encoders = recorder::available_encoders();
        if !cfg.record.encoder.is_empty() && !encoders.iter().any(|e| e.factory == cfg.record.encoder) {
            cfg.record.encoder.clear();
        }
        let mut app = Self {
            cfg,
            processor,
            render_state: rs,
            tex_id: None,
            tex_gen: 0,
            gpu_name: info.name.clone(),
            gpu_backend: format!("{:?} · {}", info.backend, info.driver_info),
            devices: Vec::new(),
            audio_devices: Vec::new(),
            choice: SourceChoice::None,
            mode: None,
            session: None,
            session_kind: CardKind::Generic,
            audio: None,
            audio_choice: None,
            last_device_scan: Instant::now() - Duration::from_secs(60),
            recorder: None,
            finishing: Vec::new(),
            enhanced_rec: None,
            encoders,
            screenshot_rb: None,
            screenshot_requested: false,
            controller,
            device_status: None,
            signal: None,
            signal_supported: None,
            last_signal_poll: Instant::now(),
            pending: None,
            streamed_ports: HashSet::new(),
            sw_jpeg_devices: HashSet::new(),
            last_reset: None,
            watchdog_resets: 0,
            reconnect_at: None,
            reconnect_attempts: 0,
            busy: None,
            toasts: Vec::new(),
            input_rate: RateMeter::default(),
            output_rate: RateMeter::default(),
            last_presented: None,
            source_interval: 1.0 / 60.0,
            display_interval: 1.0 / 60.0,
            shown_messages: Default::default(),
            last_arrival: None,
            tab: Tab::Enhance,
            fullscreen: false,
            preview_px: (1280, 720),
            status_line: String::new(),
            cli_screenshot: cli.screenshot.map(|p| (p, Instant::now() + Duration::from_secs_f64(cli.screenshot_delay))),
            udev_installed: crate::usb::udev_rules_installed(),
            repaint_ctx: cc.egui_ctx.clone(),
            auto_record: cli.record_secs.map(|s| (s, None)),
            quit_requested: false,
            saved_config: None,
            last_autosave: Instant::now(),
            profile_name: String::new(),
            profile_confirm: None,
            persist_config,
        };
        if cli.record_enhanced {
            app.cfg.record.source = RecordSource::Enhanced;
        } else if cli.record_secs.is_some() {
            app.cfg.record.source = RecordSource::Original;
        }
        if let Some(u) = cli.upscaler {
            app.cfg.enhance.upscaler = u;
        }
        if let Some(o) = cli.output {
            app.cfg.enhance.output = o;
        }
        app.scan_devices();
        if let Some(t) = cli.tab {
            app.tab = t;
        }
        if let Some(fg) = cli.framegen {
            app.cfg.enhance.framegen = fg;
        }
        if let Some(e) = cli.fg_engine {
            app.cfg.enhance.framegen_engine = e;
        }
        // Initial source: CLI, then the last used device, then the first Elgato.
        let initial = match cli.source.as_deref() {
            Some("test") => SourceChoice::TestPattern,
            Some(p) if p.starts_with("/dev/video") => SourceChoice::Device { path: p.to_string() },
            Some(p) => SourceChoice::File(PathBuf::from(p)),
            None => app
                .cfg
                .last_video_device
                .clone()
                .filter(|p| app.devices.iter().any(|d| &d.path == p))
                .or_else(|| app.devices.first().map(|d| d.path.clone()))
                .map(|path| SourceChoice::Device { path })
                .unwrap_or(SourceChoice::None),
        };
        app.select_source(initial);
        app
    }

    // ------------------------------------------------------------------
    // Notifications
    // ------------------------------------------------------------------

    pub fn toast(&mut self, kind: ToastKind, text: impl Into<String>) {
        let text = text.into();
        match kind {
            ToastKind::Error => tracing::error!("{text}"),
            ToastKind::Warning => tracing::warn!("{text}"),
            _ => tracing::info!("{text}"),
        }
        let secs = if kind == ToastKind::Error { 8 } else { 4 };
        self.toasts.push(Toast { text, kind, until: Instant::now() + Duration::from_secs(secs) });
        if self.toasts.len() > 5 {
            self.toasts.remove(0);
        }
    }

    // ------------------------------------------------------------------
    // Devices and sources
    // ------------------------------------------------------------------

    pub fn scan_devices(&mut self) {
        self.devices = devices::list_video();
        self.audio_devices = devices::list_audio();
        self.last_device_scan = Instant::now();
    }

    pub fn current_device(&self) -> Option<&VideoDevice> {
        match &self.choice {
            SourceChoice::Device { path } => self.devices.iter().find(|d| &d.path == path),
            _ => None,
        }
    }

    pub fn current_kind(&self) -> CardKind {
        self.current_device().map(|d| d.kind).unwrap_or(CardKind::Generic)
    }

    pub fn select_source(&mut self, choice: SourceChoice) {
        self.reconnect_at = None;
        self.reconnect_attempts = 0;
        self.watchdog_resets = 0;
        self.stop_capture();
        self.device_status = None;
        self.signal = None;
        self.signal_supported = None;
        self.choice = choice.clone();
        self.mode = None;
        if let SourceChoice::Device { path } = &choice {
            self.cfg.last_video_device = Some(path.clone());
            if let Some(dev) = self.devices.iter().find(|d| &d.path == path) {
                let saved = self.cfg.last_mode.clone();
                self.mode = dev
                    .modes
                    .iter()
                    .find(|m| Some(m.key()) == saved)
                    .or_else(|| dev.best_mode())
                    .cloned();
                // Auto-pick the card's own audio interface.
                let auto = devices::match_audio(dev, &self.audio_devices).map(|a| a.id.clone());
                self.audio_choice = self
                    .cfg
                    .last_audio_device
                    .clone()
                    .filter(|id| self.audio_devices.iter().any(|a| &a.id == id))
                    .or(auto);
            }
        }
        self.start_capture();
        // The 4K S answers over HID without touching the stream, so read its
        // settings up front; the Device tab otherwise shows defaults. (A 4K X
        // read pauses capture, so that stays on the "Read from card" button.)
        if self.current_kind() == CardKind::Elgato4KS {
            self.read_device_status();
        }
    }

    pub fn select_mode(&mut self, mode: VideoMode) {
        self.cfg.last_mode = Some(mode.key());
        self.mode = Some(mode);
        self.restart_capture();
    }

    pub fn restart_capture(&mut self) {
        self.reconnect_at = None;
        self.reconnect_attempts = 0;
        self.watchdog_resets = 0;
        self.stop_capture();
        self.start_capture();
    }

    fn spec(&self) -> Option<SourceSpec> {
        Some(match &self.choice {
            SourceChoice::None => return None,
            SourceChoice::Device { path } => SourceSpec::V4l2 { path: path.clone(), mode: self.mode.clone() },
            SourceChoice::TestPattern => {
                SourceSpec::TestPattern { pattern: "ball".into(), width: 1920, height: 1080, fps: 60 }
            }
            SourceChoice::File(p) => SourceSpec::File { path: p.to_string_lossy().into_owned() },
        })
    }

    pub fn start_capture(&mut self) {
        let Some(spec) = self.spec() else { return };
        // 4K X firmware stops delivering video after a stream is closed until
        // the device is reset (upstream issue #8); reset before re-opening.
        if let Some(dev) = self.current_device().cloned()
            && dev.kind == CardKind::Elgato4KX && self.cfg.reset_4kx_before_stream
                && let Some(usb) = &dev.usb
                    && self.streamed_ports.contains(&usb.sysfs) {
                        self.streamed_ports.remove(&usb.sysfs);
                        self.reset_and_restart(None);
                        return;
                    }
        self.processor.reset();
        self.input_rate.clear();
        self.output_rate.clear();
        self.last_arrival = None;
        if let Some(m) = &self.mode {
            self.source_interval = 1.0 / m.fps().max(1.0);
        }
        let ctx_repaint = self.repaint_handle();
        let hw_jpeg = match &spec {
            SourceSpec::V4l2 { path, .. } => !self.sw_jpeg_devices.contains(path),
            _ => true,
        };
        match CaptureSession::start(spec.clone(), ctx_repaint, hw_jpeg) {
            Ok(s) => {
                self.session_kind = self.current_kind();
                self.session = Some(s);
                self.status_line = format!("Capturing {}", spec.label());
            }
            Err(e) => {
                // Retry MJPEG with the software decoder before giving up.
                let ctx_repaint = self.repaint_handle();
                match CaptureSession::start(spec.clone(), ctx_repaint, false) {
                    Ok(s) => {
                        self.session_kind = self.current_kind();
                        self.session = Some(s);
                    }
                    Err(_) => self.toast(ToastKind::Error, format!("Could not start capture: {e:#}")),
                }
            }
        }
        self.start_audio();
        if self.recorder.is_some() {
            self.attach_recorder_taps();
        }
    }

    /// Record an EDID source chosen in the Device tab, so the menu can show
    /// it (the 4K X can't report it).
    pub fn remember_edid_source(&mut self, edid: elgato4k_linux::EdidSource) {
        self.cfg.edid_source_4kx = Some(edid.to_string().to_lowercase());
    }

    pub fn stop_capture(&mut self) {
        if let Some(s) = self.session.take() {
            if s.frame_count() > 0
                && let Some(usb) = self.current_device().and_then(|d| d.usb.clone()) {
                    self.streamed_ports.insert(usb.sysfs);
                }
            drop(s);
        }
    }

    pub fn start_audio(&mut self) {
        self.audio = None;
        let source = match (&self.choice, &self.audio_choice) {
            (_, Some(id)) => match self.audio_devices.iter().find(|a| &a.id == id) {
                Some(dev) => {
                    let mut last_err = None;
                    for el in dev.source_elements() {
                        let factory = el.factory().map(|f| f.name().to_string()).unwrap_or_default();
                        match AudioMonitor::start(el, dev.name.clone(), self.cfg.monitor_volume as f64, self.cfg.monitor_muted) {
                            Ok(a) => {
                                tracing::info!("audio: {} via {factory}", dev.name);
                                self.audio = Some(a);
                                return;
                            }
                            Err(e) => {
                                tracing::info!("audio: {factory} failed for {}: {e:#}", dev.name);
                                last_err = Some(e);
                            }
                        }
                    }
                    if let Some(e) = last_err {
                        self.toast(ToastKind::Warning, format!("Audio unavailable: {e:#}"));
                    }
                    return;
                }
                None => None,
            },
            (SourceChoice::TestPattern, None) => gst::ElementFactory::make("audiotestsrc")
                .property("is-live", true)
                .property("volume", 0.05f64)
                .build()
                .ok()
                .map(|e| (e, "Test tone".to_string())),
            _ => None,
        };
        let Some((el, name)) = source else { return };
        match AudioMonitor::start(el, name, self.cfg.monitor_volume as f64, self.cfg.monitor_muted) {
            Ok(a) => self.audio = Some(a),
            Err(e) => self.toast(ToastKind::Warning, format!("Audio unavailable: {e:#}")),
        }
    }

    pub fn select_audio(&mut self, id: Option<String>) {
        self.cfg.last_audio_device = id.clone();
        self.audio_choice = id;
        self.start_audio();
        if self.recorder.is_some() {
            self.attach_recorder_taps();
        }
    }

    fn repaint_handle(&self) -> impl Fn() + Send + Sync + 'static {
        let ctx = self.repaint_ctx.clone();
        move || ctx.request_repaint()
    }

    // ------------------------------------------------------------------
    // Device control
    // ------------------------------------------------------------------

    pub fn apply_setting(&mut self, setting: Setting) {
        let kind = self.current_kind();
        let video_path = match (&self.choice, kind) {
            (SourceChoice::Device { path }, CardKind::Elgato4KX) => Some(path.clone()),
            _ => None,
        };
        self.busy = Some(setting.describe());
        // Without a running stream, libusb is harmless.
        let allow_libusb = self.session.is_none();
        self.controller.send(Command::Apply { setting, kind, video_path, allow_libusb });
    }

    pub fn read_device_status(&mut self) {
        if !self.current_kind().has_controls() {
            return;
        }
        if self.current_kind() == CardKind::Elgato4KX && self.session.is_some() {
            // Reading over libusb interrupts the 4K X stream: pause, read, resume.
            let sysfs = self.current_device().and_then(|d| d.usb.as_ref().map(|u| u.sysfs.clone()));
            self.stop_capture();
            self.controller.send(Command::ReadStatus);
            self.pending = Some(Pending::Restart { at: Instant::now() + Duration::from_millis(1500), sysfs, then_apply: None });
        } else {
            self.controller.send(Command::ReadStatus);
        }
        self.busy = Some("Reading card settings".into());
    }

    pub fn reset_and_restart(&mut self, then_apply: Option<Setting>) {
        let Some(dev) = self.current_device().cloned() else { return };
        let Some(usb) = dev.usb.clone() else { return };
        self.stop_capture();
        self.last_reset = Some(Instant::now());
        self.busy = Some("Resetting capture card".into());
        self.controller.send(Command::UsbReset { busnum: usb.busnum, devnum: usb.devnum });
        self.pending = Some(Pending::Restart {
            at: Instant::now() + Duration::from_millis(2500),
            sysfs: Some(usb.sysfs.clone()),
            then_apply,
        });
    }

    fn handle_control_events(&mut self) {
        while let Ok(ev) = self.controller.events.try_recv() {
            match ev {
                Event::Status(Ok(s)) => {
                    self.busy = None;
                    self.device_status = Some(s);
                }
                Event::Status(Err(e)) => {
                    self.busy = None;
                    self.toast(ToastKind::Error, format!("Reading card settings failed: {e}"));
                }
                Event::Signal(r) => {
                    if let Err(e) = &r {
                        if e.contains("No buffer space") || e.contains("variable-length") {
                            self.signal_supported = Some(false);
                        }
                    } else {
                        self.signal_supported = Some(true);
                    }
                    self.signal = Some(r);
                }
                Event::Applied { what, interrupted, reset } => {
                    self.busy = None;
                    self.toast(ToastKind::Success, what);
                    if reset {
                        self.reset_and_restart(None);
                    } else if interrupted {
                        // libusb detached uvcvideo; let the device settle, then restart.
                        let sysfs = self.current_device().and_then(|d| d.usb.as_ref().map(|u| u.sysfs.clone()));
                        self.pending = Some(Pending::Restart { at: Instant::now() + Duration::from_millis(1200), sysfs, then_apply: None });
                    }
                }
                Event::NeedsCaptureStop(setting) => {
                    // 4K X on a kernel without variable-length XU support: pause the stream.
                    let kind = self.current_kind();
                    let sysfs = self.current_device().and_then(|d| d.usb.as_ref().map(|u| u.sysfs.clone()));
                    self.stop_capture();
                    self.busy = Some(format!("{} (pausing stream)", setting.describe()));
                    self.controller.send(Command::Apply { setting, kind, video_path: None, allow_libusb: true });
                    self.pending = Some(Pending::Restart { at: Instant::now() + Duration::from_secs(60), sysfs, then_apply: None });
                }
                Event::Failed { what, error } => {
                    self.busy = None;
                    self.toast(ToastKind::Error, format!("{what} failed: {error}"));
                    if self.session.is_none()
                        && let Some(Pending::Restart { at, .. }) = &mut self.pending {
                            *at = Instant::now();
                        }
                }
                Event::EdidUploaded(r) => {
                    self.busy = None;
                    match r {
                        Ok(()) => self.toast(ToastKind::Success, "Custom EDID uploaded"),
                        Err(e) => self.toast(ToastKind::Error, format!("EDID upload failed: {e}")),
                    }
                    let sysfs = self.current_device().and_then(|d| d.usb.as_ref().map(|u| u.sysfs.clone()));
                    self.pending = Some(Pending::Restart { at: Instant::now() + Duration::from_secs(2), sysfs, then_apply: None });
                }
                Event::ResetDone(r) => {
                    if let Err(e) = r {
                        self.busy = None;
                        self.toast(ToastKind::Error, format!("USB reset failed: {e}"));
                    }
                }
            }
        }
    }

    fn run_pending(&mut self) {
        let Some(Pending::Restart { at, sysfs, then_apply }) = &self.pending else { return };
        if Instant::now() < *at {
            return;
        }
        let (sysfs, then_apply) = (sysfs.clone(), then_apply.clone());
        self.pending = None;
        self.busy = None;
        // The node may have been renumbered by re-enumeration: find it by USB port.
        self.scan_devices();
        if let Some(port) = sysfs {
            let node = self.devices.iter().find(|d| d.usb.as_ref().is_some_and(|u| u.sysfs == port)).map(|d| d.path.clone());
            match node {
                Some(path) => self.choice = SourceChoice::Device { path },
                None => {
                    self.toast(ToastKind::Warning, "Capture card has not come back yet; retrying");
                    self.pending = Some(Pending::Restart { at: Instant::now() + Duration::from_secs(1), sysfs: Some(port), then_apply });
                    return;
                }
            }
        }
        self.start_capture();
        if let Some(s) = then_apply {
            self.apply_setting(s);
        }
    }

    fn watchdog(&mut self) {
        let Some(s) = &self.session else { return };
        if !self.cfg.stall_watchdog || self.session_kind != CardKind::Elgato4KX || self.pending.is_some() {
            return;
        }
        if s.frame_count() > 0 && s.seconds_since_frame() < 1.0 {
            self.watchdog_resets = 0;
        }
        let stalled = s.seconds_since_frame() > 4.0;
        let cooled = self.last_reset.is_none_or(|t| t.elapsed() > Duration::from_secs(20));
        if !(stalled && cooled) {
            return;
        }
        // A source that is off or asleep sends nothing however often the card
        // is reset, so stop after a few tries instead of resetting forever.
        match self.watchdog_resets {
            n if n < WATCHDOG_TRIES => {
                self.watchdog_resets += 1;
                self.toast(ToastKind::Warning, "No video from the 4K X for 4 s, resetting the card");
                self.reset_and_restart(None);
            }
            WATCHDOG_TRIES => {
                self.watchdog_resets += 1;
                self.toast(
                    ToastKind::Warning,
                    format!("Still no video from the 4K X after {WATCHDOG_TRIES} resets; not resetting it again. Check the HDMI source, and the EDID source on the Device tab."),
                );
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------------
    // Recording and screenshots
    // ------------------------------------------------------------------

    pub fn encoder(&self) -> Option<EncoderInfo> {
        if self.cfg.record.encoder.is_empty() {
            self.encoders.first().cloned()
        } else {
            self.encoders.iter().find(|e| e.factory == self.cfg.record.encoder).cloned()
        }
    }

    pub fn toggle_recording(&mut self) {
        if let Some(r) = self.recorder.take() {
            self.detach_recorder_taps();
            r.stop();
            self.enhanced_rec = None;
            self.toast(ToastKind::Info, format!("Saving {}", r.path.display()));
            self.finishing.push(r);
            return;
        }
        if self.session.is_none() {
            self.toast(ToastKind::Warning, "Nothing to record, no source is active");
            return;
        }
        let Some(enc) = self.encoder() else {
            self.toast(ToastKind::Error, "No video encoder found (install gstreamer1.0-plugins-bad / -ugly)");
            return;
        };
        let with_audio = self.cfg.record.record_audio && self.audio.is_some();
        match Recorder::start(&self.cfg.record, &enc, with_audio, "Open4K") {
            Ok(r) => {
                self.toast(ToastKind::Info, format!("Recording with {}", enc.label));
                self.recorder = Some(r);
                if self.cfg.record.source == RecordSource::Enhanced {
                    let (w, h) = self.processor.stats.output_size;
                    let (w, h) = (w.max(16) & !1, h.max(16) & !1);
                    let (scratch, out) = self.processor.make_target("record", w, h);
                    self.enhanced_rec = Some(EnhancedRec { rb: Readback::new(self.processor.device(), w, h, 8), scratch, out });
                }
                self.attach_recorder_taps();
            }
            Err(e) => self.toast(ToastKind::Error, format!("Could not start recording: {e:#}")),
        }
    }

    fn attach_recorder_taps(&mut self) {
        let Some(rec) = self.recorder.clone() else { return };
        if self.cfg.record.source == RecordSource::Original
            && let Some(s) = &self.session {
                let r = rec.clone();
                *s.tap.lock() = Some(Box::new(move |b, c, t| r.push_video(b, c, t)));
            }
        if rec.has_audio()
            && let Some(a) = &self.audio {
                let r = rec.clone();
                *a.tap.lock() = Some(Box::new(move |b, t| r.push_audio(b, t)));
            }
    }

    fn detach_recorder_taps(&mut self) {
        if let Some(s) = &self.session {
            *s.tap.lock() = None;
        }
        if let Some(a) = &self.audio {
            *a.tap.lock() = None;
        }
    }

    fn poll_recorders(&mut self) {
        if let Some(r) = &self.recorder {
            r.poll();
            let failed = r.status.failed.lock().take();
            if let Some(e) = failed {
                self.toast(ToastKind::Error, format!("Recording failed: {e}"));
                self.toggle_recording();
            }
        }
        let mut done = Vec::new();
        self.finishing.retain(|r| {
            if r.status.finished.load(std::sync::atomic::Ordering::Acquire) {
                done.push((r.path.clone(), r.status.failed.lock().take()));
                false
            } else {
                true
            }
        });
        for (path, err) in done {
            match err {
                Some(e) => self.toast(ToastKind::Error, format!("Finishing {} failed: {e}", path.display())),
                None => self.toast(ToastKind::Success, format!("Saved {}", path.display())),
            }
        }
    }

    /// Feed enhanced-recording frames for the newest source frame pair.
    fn record_enhanced(&mut self) {
        let n = match self.fg_multiplier() {
            Some(n) => n,
            // Adaptive has no fixed rate; record at 2× for files.
            None if self.cfg.enhance.framegen == FrameGen::Adaptive => 2,
            None => 1,
        };
        let Some(rec) = self.recorder.clone() else { return };
        let Some(er) = &mut self.enhanced_rec else { return };
        let (Some(newest), older) = (self.processor.newest_meta(), self.processor.older_meta()) else { return };
        let enhance = self.cfg.enhance.clone();
        let device = self.processor.device().clone();
        for k in 0..n {
            let (phase, clock) = if n > 1 && self.processor.has_motion() {
                let Some(older) = older else { continue };
                let t = k as f32 / n as f32;
                let clock = match (older.clock_ns, newest.clock_ns) {
                    (Some(a), Some(b)) if b > a => Some(gst::ClockTime::from_nseconds(a + ((b - a) as f64 * t as f64) as u64)),
                    _ => None,
                };
                (Some(t), clock)
            } else if k == 0 {
                (None, newest.clock_ns.map(gst::ClockTime::from_nseconds))
            } else {
                continue;
            };
            let mut enc = device.create_command_encoder(&Default::default());
            if !self.processor.render_into(phase, &er.scratch, &er.out, &enhance, &mut enc) {
                continue;
            }
            if !er.rb.enqueue(&mut enc, &er.out, clock) {
                rec.status.dropped.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            self.processor.queue().submit([enc.finish()]);
            er.rb.after_submit();
        }
    }

    fn collect_enhanced(&mut self) {
        let Some(rec) = self.recorder.clone() else { return };
        let Some(er) = &mut self.enhanced_rec else { return };
        for (clock, img) in er.rb.collect(self.processor.device(), false) {
            rec.push_rgba(img.rgba, img.width, img.height, clock);
        }
    }

    pub fn take_screenshot(&mut self) {
        self.screenshot_requested = true;
    }

    fn handle_screenshot(&mut self) {
        if self.screenshot_requested {
            self.screenshot_requested = false;
            let Some(tex) = self.processor.final_texture() else { return };
            let rb = match &mut self.screenshot_rb {
                Some(rb) if rb.matches(tex.width, tex.height) && rb.in_flight() == 0 => rb,
                _ => self.screenshot_rb.insert(Readback::new(self.processor.device(), tex.width, tex.height, 1)),
            };
            let stamp = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S%.3f");
            let path = self.cfg.record.directory.join(format!("Open4K_{stamp}.png"));
            let mut enc = self.processor.device().create_command_encoder(&Default::default());
            rb.enqueue(&mut enc, tex, path);
            self.processor.queue().submit([enc.finish()]);
            rb.after_submit();
        }
        if let Some(rb) = &mut self.screenshot_rb {
            for (path, img) in rb.collect(self.processor.device(), false) {
                let dir = self.cfg.record.directory.clone();
                let shown = path.display().to_string();
                std::thread::spawn(move || {
                    let _ = std::fs::create_dir_all(&dir);
                    if let Err(e) = image::save_buffer(&path, &img.rgba, img.width, img.height, image::ExtendedColorType::Rgba8) {
                        tracing::error!("screenshot: {e}");
                    }
                });
                self.toast(ToastKind::Success, format!("Screenshot saved to {shown}"));
            }
        }
    }

    // ------------------------------------------------------------------
    // Per-frame pipeline
    // ------------------------------------------------------------------

    /// Pull new frames into the GPU and keep the background machinery going.
    pub fn update_media(&mut self) {
        self.handle_control_events();
        self.run_pending();
        self.watchdog();
        self.poll_recorders();

        let mut events = Vec::new();
        if let Some(s) = &self.session {
            events = s.poll();
        }
        for e in events {
            match e {
                SessionEvent::Error(msg) => {
                    tracing::error!("Capture error: {msg}");
                    // A hardware JPEG decoder that fails before decoding a single
                    // frame can't handle this stream (nvjpegdec and 4:2:2 MJPEG):
                    // switch to jpegdec right away instead of retrying it.
                    if let Some(s) = &self.session
                        && s.frame_count() == 0
                        && s.decoder.as_deref().is_some_and(|d| d != "jpegdec")
                        && let SourceSpec::V4l2 { path, .. } = &s.spec
                    {
                        tracing::warn!("{} failed on {path}; using jpegdec", s.decoder.as_deref().unwrap_or_default());
                        self.sw_jpeg_devices.insert(path.clone());
                        self.stop_capture();
                        self.start_capture();
                        break;
                    }
                    // stop_capture (not just dropping the session) so a 4K X
                    // gets its pre-stream reset on reconnect.
                    self.stop_capture();
                    let device = matches!(self.choice, SourceChoice::Device { .. });
                    if device && self.reconnect_attempts < 5 {
                        // Signal loss, cable bumps and re-enumeration all surface as
                        // stream errors; retry with backoff and keep any recording open.
                        let delay = Duration::from_secs(1 << self.reconnect_attempts);
                        self.reconnect_attempts += 1;
                        self.reconnect_at = Some(Instant::now() + delay);
                        let first = msg.split(" (").next().unwrap_or(&msg).to_string();
                        self.toast(ToastKind::Warning, format!("Capture interrupted ({first}); reconnecting in {} s", delay.as_secs()));
                    } else {
                        self.toast(ToastKind::Error, format!("Capture error: {msg}"));
                        if self.recorder.is_some() {
                            self.toggle_recording();
                        }
                    }
                    break;
                }
                SessionEvent::Warning(msg) => tracing::warn!("capture: {msg}"),
                SessionEvent::Eos => self.status_line = "Source ended".into(),
                SessionEvent::Playing => {}
            }
        }
        if self.reconnect_at.is_some_and(|t| Instant::now() >= t) && self.session.is_none() {
            self.reconnect_at = None;
            self.start_capture();
        }
        if self.reconnect_attempts > 0 && self.session.as_ref().is_some_and(|s| s.frame_count() > 60) {
            self.reconnect_attempts = 0;
        }
        if let Some(a) = &self.audio
            && let Some(e) = a.poll() {
                self.toast(ToastKind::Warning, format!("Audio error: {e}"));
                self.audio = None;
            }

        // Frames.
        if let Some(n) = self.fg_multiplier() {
            self.processor.set_vendor_frames(n.saturating_sub(1));
        }
        let frames: Vec<_> = self.session.as_ref().map(|s| s.frames.try_iter().collect()).unwrap_or_default();
        for f in frames {
            let Some(data) = f.as_frame_data() else {
                self.status_line = format!("Unsupported pixel format {:?}", f.frame.format());
                continue;
            };
            if let Some(prev) = self.last_arrival {
                let dt = f.arrival.duration_since(prev).as_secs_f64();
                if dt > 0.002 && dt < 0.5 {
                    self.source_interval = self.source_interval * 0.9 + dt * 0.1;
                }
            }
            self.last_arrival = Some(f.arrival);
            self.input_rate.tick(f.arrival);
            let meta = FrameMeta { arrival: f.arrival, seq: f.seq, clock_ns: f.clock_time.map(|c| c.nseconds()) };
            self.processor.push_frame(&data, meta, &self.cfg.color, &self.cfg.enhance);
            if self.enhanced_rec.is_some() {
                self.record_enhanced();
            }
        }
        self.collect_enhanced();
        for msg in self.processor.take_messages() {
            if self.shown_messages.insert(msg.clone()) {
                self.toast(ToastKind::Warning, msg);
            }
        }

        // Live HDMI signal info on a 4K X (needs a uvcvideo with variable-length XU support).
        if self.session_kind == CardKind::Elgato4KX
            && self.signal_supported != Some(false)
            && self.last_signal_poll.elapsed() > Duration::from_secs(2)
        {
            if let SourceChoice::Device { path } = &self.choice {
                self.controller.send(Command::ReadSignal { video_path: path.clone() });
            }
            self.last_signal_poll = Instant::now();
        }

        if self.session.is_none() && self.pending.is_none() && self.last_device_scan.elapsed() > Duration::from_secs(5) {
            self.scan_devices();
        }
        self.toasts.retain(|t| t.until > Instant::now());
        self.run_auto_record();
    }

    fn run_auto_record(&mut self) {
        let Some((secs, started)) = self.auto_record else { return };
        match started {
            None => {
                let ready = self.session.as_ref().is_some_and(|s| s.frame_count() > 10) && self.processor.stats.output_size.0 > 0;
                if ready {
                    self.toggle_recording();
                    self.auto_record = Some((secs, Some(Instant::now())));
                }
            }
            Some(t) if self.recorder.is_some() && t.elapsed().as_secs_f64() >= secs => self.toggle_recording(),
            Some(_) if self.recorder.is_none() && self.finishing.is_empty() => {
                self.auto_record = None;
                self.quit_requested = true;
            }
            _ => {}
        }
    }

    /// Phase for frame generation, or None to show the newest frame.
    fn presentation_phase(&self) -> Option<f32> {
        if !self.cfg.enhance.framegen.enabled() || !self.processor.has_motion() {
            return None;
        }
        let newest = self.processor.newest_meta()?;
        let dt = self.source_interval.max(1.0 / 240.0);
        // Display lags one source frame: phase 0 = older frame, 1 = newest.
        let mut t = (newest.arrival.elapsed().as_secs_f64() / dt).clamp(0.0, 1.0) as f32;
        if let Some(n) = self.fg_multiplier() {
            t = (t * n as f32).floor() / n as f32;
        }
        Some(t)
    }

    /// Fixed frame-rate multiplier in effect, or None for continuous
    /// (built-in adaptive) or off. Vendor engines always run at a fixed
    /// multiplier; "Adaptive" picks the one nearest the display rate.
    fn fg_multiplier(&self) -> Option<u32> {
        let e = &self.cfg.enhance;
        if !e.framegen.enabled() {
            return None;
        }
        let max = match e.framegen_engine {
            FrameGenEngine::Builtin => return e.framegen.multiplier(),
            FrameGenEngine::Dlss => crate::gpu::ngx::info().mfg_max.max(1) + 1,
            FrameGenEngine::Fsr3 => 2,
        };
        let n = match e.framegen.multiplier() {
            Some(n) => n,
            None => (self.source_interval / self.display_interval.max(1.0 / 500.0)).round() as u32,
        };
        Some(n.clamp(2, max))
    }

    /// Render the processed frame for a preview area of `size` physical pixels.
    pub fn render_preview(&mut self, size: (u32, u32)) -> Option<(egui::TextureId, (u32, u32))> {
        let src = self.processor.source_size()?;
        let out = match self.cfg.enhance.output {
            _ if self.cfg.enhance.upscaler == Upscaler::Off => src,
            OutputSize::Window => Processor::fit_size(src, size),
            OutputSize::Source => src,
            other => {
                let h = other.height().unwrap();
                ((src.0 as u64 * h as u64 / src.1.max(1) as u64) as u32, h)
            }
        };
        let phase = self.presentation_phase();
        self.processor.render(phase, out, &self.cfg.enhance);

        // Distinct presented images per second.
        let key = (self.processor.newest_meta().map(|m| m.seq).unwrap_or(0), phase.map(|p| (p * 1000.0) as u32).unwrap_or(u32::MAX));
        if self.last_presented != Some(key) {
            self.last_presented = Some(key);
            self.output_rate.tick(Instant::now());
        }

        let view = self.processor.final_view()?;
        let mut renderer = self.render_state.renderer.write();
        match self.tex_id {
            Some(id) if self.tex_gen == self.processor.final_generation => {
                let _ = id;
            }
            Some(id) => {
                renderer.update_egui_texture_from_wgpu_texture(&self.render_state.device, view, wgpu::FilterMode::Linear, id);
                self.tex_gen = self.processor.final_generation;
            }
            None => {
                self.tex_id = Some(renderer.register_native_texture(&self.render_state.device, view, wgpu::FilterMode::Linear));
                self.tex_gen = self.processor.final_generation;
            }
        }
        drop(renderer);
        self.handle_screenshot();
        Some((self.tex_id?, out))
    }

    /// Seconds until the next automatic reconnect attempt, if one is pending.
    pub fn reconnecting_in(&self) -> Option<f32> {
        self.reconnect_at.map(|t| t.saturating_duration_since(Instant::now()).as_secs_f32())
    }

    pub fn wants_continuous_repaint(&self) -> bool {
        self.cfg.enhance.framegen.enabled() && self.session.is_some()
    }

    /// Write the config when it has changed, at most once a second (or now,
    /// with `force`). Saving only on exit lost everything when the app was
    /// killed or the session crashed.
    pub fn autosave(&mut self, force: bool) {
        if !self.persist_config || (!force && self.last_autosave.elapsed() < Duration::from_secs(1)) {
            return;
        }
        self.last_autosave = Instant::now();
        let Some(s) = self.cfg.to_toml() else { return };
        if self.saved_config.as_deref() != Some(s.as_str()) {
            Config::write(&s);
            self.saved_config = Some(s);
        }
    }

    pub fn load_profile(&mut self, name: &str) {
        if !self.cfg.load_profile(name) {
            return;
        }
        // The profile may name an encoder this machine doesn't have.
        if !self.cfg.record.encoder.is_empty() && !self.encoders.iter().any(|e| e.factory == self.cfg.record.encoder) {
            self.cfg.record.encoder.clear();
        }
        self.toast(ToastKind::Success, format!("Loaded profile “{name}”"));
    }

    pub fn on_exit(&mut self) {
        if let Some(r) = self.recorder.take() {
            self.detach_recorder_taps();
            r.stop();
            // Give the muxer a moment to write the index.
            let t = Instant::now();
            while !r.status.finished.load(std::sync::atomic::Ordering::Acquire) && t.elapsed() < Duration::from_secs(8) {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        self.stop_capture();
        self.audio = None;
        // Release DLSS features, then NGX, before eframe destroys the device.
        self.processor.reset();
        crate::gpu::ngx::shutdown();
        self.autosave(true);
    }
}
