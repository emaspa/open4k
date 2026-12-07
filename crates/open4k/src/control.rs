//! Capture-card control (HDR tone mapping, EDID, colour range, ...), run on a
//! worker thread so USB transfers never stall the UI.
//!
//! Transport rules:
//! * 4K S: HID on interface 7; independent of the video interfaces, so it is
//!   always safe while streaming.
//! * 4K X: first try `UVCIOC_CTRL_QUERY` through the bound uvcvideo driver
//!   (keeps streaming). Kernels without variable-length XU support reject
//!   that with ENOBUFS; then libusb has to detach uvcvideo, which tears the
//!   stream down. The app stops capture first and restarts it afterwards.

use std::path::PathBuf;
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, unbounded};
use elgato4k_linux as ek;

use crate::media::devices::CardKind;

#[derive(Debug, Clone)]
pub enum Setting {
    Hdr(ek::HdrToneMapping),
    Range(ek::EdidRangePolicy),
    EdidSource(ek::EdidSource),
    AudioInput(ek::AudioInput),
    Scaler(ek::VideoScaler),
    UsbSpeed(ek::UsbSpeed),
    /// Release HDMI hot-plug, wait, assert it again: the source re-reads the EDID.
    Replug,
}

impl Setting {
    pub fn describe(&self) -> String {
        match self {
            Self::Hdr(v) => format!("HDR tone mapping: {v}"),
            Self::Range(v) => format!("HDMI colour range: {v}"),
            Self::EdidSource(v) => format!("EDID source: {v}"),
            Self::AudioInput(v) => format!("Audio input: {v}"),
            Self::Scaler(v) => format!("Video scaler: {v}"),
            Self::UsbSpeed(v) => format!("USB speed: {v}"),
            Self::Replug => "HDMI re-plug".into(),
        }
    }

    /// Fixed 4K X payload that can go through the V4L2 path.
    fn payload_4kx(&self) -> Option<&'static [u8]> {
        match self {
            Self::Hdr(v) => Some(v.payload_4kx()),
            Self::Range(v) => Some(v.payload_4kx()),
            Self::EdidSource(v) => Some(v.payload_4kx()),
            _ => None,
        }
    }
}

#[derive(Debug)]
pub enum Command {
    ReadStatus,
    ReadSignal { video_path: String },
    Apply { setting: Setting, kind: CardKind, video_path: Option<String>, allow_libusb: bool },
    UploadEdid { slot: u8, path: PathBuf },
    UsbReset { busnum: u32, devnum: u32 },
}

#[derive(Debug)]
pub enum Event {
    Status(Result<ek::DeviceStatus, String>),
    Signal(Result<ek::HdmiSignal, String>),
    /// Setting applied; `interrupted` = went through libusb (capture must
    /// restart); `reset` = the card must be reset for it to take effect.
    Applied { what: String, interrupted: bool, reset: bool },
    /// The setting needs libusb and the stream must be stopped first.
    NeedsCaptureStop(Setting),
    Failed { what: String, error: String },
    EdidUploaded(Result<(), String>),
    ResetDone(Result<(), String>),
}

pub struct Controller {
    tx: Sender<Command>,
    pub events: Receiver<Event>,
}

impl Controller {
    pub fn new(repaint: impl Fn() + Send + 'static) -> Self {
        let (tx, rx) = unbounded::<Command>();
        let (etx, erx) = unbounded::<Event>();
        std::thread::Builder::new()
            .name("control".into())
            .spawn(move || {
                let mut v4l2_writes_work: Option<bool> = None;
                for cmd in rx {
                    let ev = run(cmd, &mut v4l2_writes_work);
                    let _ = etx.send(ev);
                    repaint();
                }
            })
            .expect("spawn control thread");
        Self { tx, events: erx }
    }

    pub fn send(&self, cmd: Command) {
        let _ = self.tx.send(cmd);
    }
}

fn err(e: impl std::fmt::Display) -> String {
    let s = e.to_string();
    if s.contains("Access denied") || s.contains("Permission denied") {
        format!("{s}. Install the udev rule (see README) or run `open4k --install-udev`")
    } else {
        s
    }
}

/// How long hot-plug stays released. Back-to-back off/on wasn't enough for a
/// PS5 to re-read the EDID; 2 s was (2026-12-07).
const REPLUG_HOLD: Duration = Duration::from_secs(2);

fn replug(dev: &ek::ElgatoDevice) -> Result<(), ek::ElgatoError> {
    dev.set_hdmi_hpd(false)?;
    std::thread::sleep(REPLUG_HOLD);
    dev.set_hdmi_hpd(true)
}

fn run(cmd: Command, v4l2_writes_work: &mut Option<bool>) -> Event {
    match cmd {
        Command::ReadStatus => Event::Status(ek::ElgatoDevice::open().and_then(|d| d.read_status()).map_err(err)),
        Command::ReadSignal { video_path } => Event::Signal(ek::read_hdmi_signal_v4l2(&video_path).map_err(err)),
        Command::Apply { setting, kind, video_path, allow_libusb } => {
            let what = setting.describe();
            // A 4K X only switches EDID source after a reset (2026-12-07: the
            // PS5 picture came back only once the card was reset).
            let reset = matches!(setting, Setting::EdidSource(_)) && kind == CardKind::Elgato4KX;
            // 4K X: try the live V4L2 path first.
            if let (Some(path), Some(payload)) = (&video_path, setting.payload_4kx())
                && *v4l2_writes_work != Some(false) {
                    match ek::write_setting_v4l2(path, payload) {
                        Ok(()) => {
                            *v4l2_writes_work = Some(true);
                            return Event::Applied { what, interrupted: false, reset };
                        }
                        Err(e) if ek::is_driver_length_error(&e) => {
                            tracing::info!("uvcvideo rejects variable-length XU writes; falling back to libusb");
                            *v4l2_writes_work = Some(false);
                        }
                        Err(e) => tracing::warn!("V4L2 XU write failed: {e}; trying libusb"),
                    }
                }
            // Opening a 4K X over libusb detaches uvcvideo, so decide before opening.
            let interrupts = kind == CardKind::Elgato4KX;
            if interrupts && !allow_libusb {
                return Event::NeedsCaptureStop(setting);
            }
            let dev = match ek::ElgatoDevice::open() {
                Ok(d) => d,
                Err(e) => return Event::Failed { what, error: err(e) },
            };
            let r = match &setting {
                Setting::Hdr(v) => dev.set_hdr_mapping(*v),
                Setting::Range(v) => dev.set_hdmi_range(*v),
                // The source only reads the 4K X's new EDID after a hot-plug
                // (hot-plug control is 4K X only).
                Setting::EdidSource(v) => dev.set_edid_source(*v).and_then(|()| if reset { replug(&dev) } else { Ok(()) }),
                Setting::AudioInput(v) => dev.set_audio_input(*v),
                Setting::Scaler(v) => dev.set_video_scaler(*v),
                Setting::UsbSpeed(v) => dev.set_usb_speed(*v),
                Setting::Replug => replug(&dev),
            };
            drop(dev);
            match r {
                Ok(()) => Event::Applied { what, interrupted: interrupts, reset },
                Err(e) => Event::Failed { what, error: err(e) },
            }
        }
        Command::UploadEdid { slot, path } => {
            let r = (|| -> Result<(), String> {
                let data = std::fs::read(&path).map_err(err)?;
                ek::validate_edid(&data).map_err(err)?;
                let dev = ek::ElgatoDevice::open().map_err(err)?;
                dev.upload_edid(slot, &data).map_err(err)?;
                // The card re-enumerates after an EDID update; finish it once it is back.
                for _ in 0..40 {
                    std::thread::sleep(Duration::from_millis(250));
                    if ek::ElgatoDevice::finalize_pending_edid_update().is_ok() {
                        return Ok(());
                    }
                }
                Ok(())
            })();
            Event::EdidUploaded(r)
        }
        Command::UsbReset { busnum, devnum } => Event::ResetDone(crate::usb::reset(busnum, devnum).map_err(err)),
    }
}

