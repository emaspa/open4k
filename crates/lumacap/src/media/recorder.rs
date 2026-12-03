//! Recording: appsrc-fed encode + mux pipeline.
//!
//! Capture and audio pipelines run on the shared system clock and hand their
//! buffers over with absolute clock times; the recorder rebases them to the
//! moment recording started, so audio and video stay in sync without the
//! recorder touching the live pipelines.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow};
use gstreamer as gst;
use gstreamer_app as gst_app;
use gst::prelude::*;
use parking_lot::Mutex;

use super::audio::AUDIO_CAPS;
use crate::config::{Container, RecordSettings};

#[derive(Debug, Clone)]
pub struct EncoderInfo {
    pub factory: &'static str,
    pub label: &'static str,
    pub codec: Codec,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    H264,
    H265,
    Av1,
}

impl Codec {
    fn parser(self) -> &'static str {
        match self {
            Self::H264 => "h264parse",
            Self::H265 => "h265parse",
            Self::Av1 => "av1parse",
        }
    }
}

const ENCODERS: &[(&str, &str, Codec)] = &[
    ("nvh265enc", "NVIDIA NVENC · HEVC", Codec::H265),
    ("nvh264enc", "NVIDIA NVENC · H.264", Codec::H264),
    ("nvav1enc", "NVIDIA NVENC · AV1", Codec::Av1),
    ("vah265enc", "VA-API (AMD/Intel) · HEVC", Codec::H265),
    ("vah264enc", "VA-API (AMD/Intel) · H.264", Codec::H264),
    ("vaav1enc", "VA-API (AMD/Intel) · AV1", Codec::Av1),
    ("vah265lpenc", "VA-API low-power · HEVC", Codec::H265),
    ("vah264lpenc", "VA-API low-power · H.264", Codec::H264),
    ("x264enc", "Software x264 · H.264", Codec::H264),
    ("x265enc", "Software x265 · HEVC", Codec::H265),
    ("svtav1enc", "Software SVT-AV1 · AV1", Codec::Av1),
];

/// Encoders whose GStreamer element exists and can open a session.
pub fn available_encoders() -> Vec<EncoderInfo> {
    ENCODERS
        .iter()
        .filter(|(f, _, _)| {
            gst::ElementFactory::find(f).is_some_and(|fac| {
                // Hardware plugins register elements even when the device is
                // missing; try to reach READY to be sure.
                fac.create().build().is_ok_and(|e| {
                    let ok = e.set_state(gst::State::Ready).is_ok();
                    let _ = e.set_state(gst::State::Null);
                    ok
                })
            })
        })
        .map(|&(factory, label, codec)| EncoderInfo { factory, label, codec })
        .collect()
}

fn configure_encoder(enc: &gst::Element, kbps: u32) {
    let has = |p: &str| enc.find_property(p).is_some();
    if has("bitrate") {
        // nvcodec / va / x264 / x265 all take kbit/s (svtav1enc too).
        let spec = enc.find_property("bitrate").unwrap();
        if spec.value_type() == u32::static_type() {
            enc.set_property("bitrate", kbps);
        } else if spec.value_type() == i32::static_type() {
            enc.set_property("bitrate", kbps as i32);
        }
    } else if has("target-bitrate") {
        enc.set_property("target-bitrate", kbps);
    }
    if enc.factory().is_some_and(|f| f.name() == "x264enc") {
        enc.set_property_from_str("speed-preset", "veryfast");
        enc.set_property_from_str("tune", "zerolatency");
    }
    if enc.factory().is_some_and(|f| f.name() == "x265enc") {
        enc.set_property_from_str("speed-preset", "veryfast");
    }
    // Keyframe every 2 s keeps files seekable without hurting quality.
    for p in ["gop-size", "key-int-max"] {
        if has(p) {
            let spec = enc.find_property(p).unwrap();
            if spec.value_type() == i32::static_type() {
                enc.set_property(p, 120i32);
            } else if spec.value_type() == u32::static_type() {
                enc.set_property(p, 120u32);
            }
        }
    }
}

fn audio_encoder(container: Container) -> Option<&'static str> {
    let candidates: &[&str] = match container {
        Container::Mkv => &["opusenc", "avenc_aac", "fdkaacenc", "voaacenc"],
        Container::Mp4 => &["avenc_aac", "fdkaacenc", "voaacenc", "opusenc"],
    };
    candidates.iter().copied().find(|e| gst::ElementFactory::find(e).is_some())
}

pub struct RecorderStatus {
    pub frames: AtomicU64,
    pub dropped: AtomicU64,
    pub bytes: AtomicU64,
    pub failed: Mutex<Option<String>>,
    pub finished: AtomicBool,
}

pub struct Recorder {
    pipeline: gst::Pipeline,
    vsrc: gst_app::AppSrc,
    asrc: Option<gst_app::AppSrc>,
    start_clock: gst::ClockTime,
    pub path: PathBuf,
    pub started: Instant,
    pub status: Arc<RecorderStatus>,
    video_caps: Mutex<Option<gst::Caps>>,
    pub encoder: &'static str,
    last_video_pts: Mutex<Option<gst::ClockTime>>,
}

pub fn now_clock() -> gst::ClockTime {
    gst::SystemClock::obtain().time()
}

impl Recorder {
    pub fn start(settings: &RecordSettings, encoder: &EncoderInfo, with_audio: bool, prefix: &str) -> Result<Arc<Self>> {
        std::fs::create_dir_all(&settings.directory).with_context(|| format!("creating {}", settings.directory.display()))?;
        let ext = match settings.container {
            Container::Mkv => "mkv",
            Container::Mp4 => "mp4",
        };
        let stamp = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S");
        let path = settings.directory.join(format!("{prefix}_{stamp}.{ext}"));
        let mux = match settings.container {
            Container::Mkv => "matroskamux name=mux",
            // Fragmented MP4 survives crashes; mp4mux still finalises a normal index on EOS.
            Container::Mp4 => "mp4mux name=mux fragment-duration=2000",
        };
        let aenc = if with_audio { audio_encoder(settings.container) } else { None };
        let audio = aenc
            .map(|a| {
                format!(
                    "appsrc name=asrc format=time is-live=true do-timestamp=false caps=\"{AUDIO_CAPS}\" \
                     ! queue max-size-time=3000000000 max-size-buffers=0 max-size-bytes=0 \
                     ! audioconvert ! audioresample ! {a} ! queue ! mux."
                )
            })
            .unwrap_or_default();
        let desc = format!(
            "appsrc name=vsrc format=time is-live=true do-timestamp=false \
             ! queue max-size-time=3000000000 max-size-buffers=0 max-size-bytes=0 \
             ! videoconvert n-threads=0 ! {enc} name=venc ! {parser} ! queue ! {mux} ! filesink name=fsink sync=false \
             {audio}",
            enc = encoder.factory,
            parser = encoder.codec.parser(),
        );
        tracing::info!("recorder pipeline: {desc}");
        let pipeline = gst::parse::launch(&desc)?
            .downcast::<gst::Pipeline>()
            .map_err(|_| anyhow!("not a pipeline"))?;
        pipeline.use_clock(Some(&gst::SystemClock::obtain()));
        pipeline
            .by_name("fsink")
            .ok_or_else(|| anyhow!("filesink missing"))?
            .set_property("location", path.to_string_lossy().to_string());
        if let Some(venc) = pipeline.by_name("venc") {
            configure_encoder(&venc, settings.bitrate_kbps);
        }
        let vsrc = pipeline
            .by_name("vsrc")
            .and_then(|e| e.downcast::<gst_app::AppSrc>().ok())
            .ok_or_else(|| anyhow!("vsrc missing"))?;
        vsrc.set_max_bytes(512 * 1024 * 1024);
        let asrc = pipeline.by_name("asrc").and_then(|e| e.downcast::<gst_app::AppSrc>().ok());
        pipeline.set_state(gst::State::Playing).context("starting recorder")?;
        Ok(Arc::new(Self {
            pipeline,
            vsrc,
            asrc,
            start_clock: now_clock(),
            path,
            started: Instant::now(),
            status: Arc::new(RecorderStatus {
                frames: AtomicU64::new(0),
                dropped: AtomicU64::new(0),
                bytes: AtomicU64::new(0),
                failed: Mutex::new(None),
                finished: AtomicBool::new(false),
            }),
            video_caps: Mutex::new(None),
            encoder: encoder.factory,
            last_video_pts: Mutex::new(None),
        }))
    }

    fn rebase(&self, clock_time: Option<gst::ClockTime>) -> Option<gst::ClockTime> {
        let t = clock_time.unwrap_or_else(now_clock);
        t.checked_sub(self.start_clock)
    }

    /// Push a captured video buffer. Shares the memory (no copy): capture
    /// already copies V4L2 frames out of the driver pool.
    pub fn push_video(&self, buffer: &gst::Buffer, caps: &gst::Caps, clock_time: Option<gst::ClockTime>) {
        self.push_owned(buffer.copy(), caps, clock_time);
    }

    fn push_owned(&self, mut b: gst::Buffer, caps: &gst::Caps, clock_time: Option<gst::ClockTime>) {
        let Some(pts) = self.rebase(clock_time) else { return };
        {
            let mut last = self.last_video_pts.lock();
            if last.is_some_and(|l| pts <= l) {
                return;
            }
            *last = Some(pts);
        }
        {
            let mut vc = self.video_caps.lock();
            if vc.as_ref() != Some(caps) {
                self.vsrc.set_caps(Some(caps));
                *vc = Some(caps.clone());
            }
        }
        {
            let b = b.make_mut();
            b.set_pts(pts);
            b.set_dts(gst::ClockTime::NONE);
            b.set_duration(gst::ClockTime::NONE);
        }
        self.status.bytes.fetch_add(b.size() as u64, Ordering::Relaxed);
        match self.vsrc.push_buffer(b) {
            Ok(_) => {
                self.status.frames.fetch_add(1, Ordering::Relaxed);
            }
            Err(e) => {
                self.status.dropped.fetch_add(1, Ordering::Relaxed);
                tracing::debug!("recorder video push: {e:?}");
            }
        }
    }

    /// Push an RGBA image produced by the GPU (enhanced recording).
    pub fn push_rgba(&self, rgba: Vec<u8>, width: u32, height: u32, clock_time: Option<gst::ClockTime>) {
        let caps = gst::Caps::builder("video/x-raw")
            .field("format", "RGBA")
            .field("width", width as i32)
            .field("height", height as i32)
            .field("framerate", gst::Fraction::new(0, 1))
            .build();
        let buffer = gst::Buffer::from_mut_slice(rgba);
        self.push_owned(buffer, &caps, clock_time);
    }

    pub fn push_audio(&self, buffer: &gst::Buffer, clock_time: Option<gst::ClockTime>) {
        let Some(asrc) = &self.asrc else { return };
        let Some(pts) = self.rebase(clock_time) else { return };
        let mut b = buffer.copy();
        b.make_mut().set_pts(pts);
        let _ = asrc.push_buffer(b);
    }

    pub fn has_audio(&self) -> bool {
        self.asrc.is_some()
    }

    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    /// Poll for pipeline errors.
    pub fn poll(&self) {
        let Some(bus) = self.pipeline.bus() else { return };
        while let Some(msg) = bus.pop_filtered(&[gst::MessageType::Error]) {
            if let gst::MessageView::Error(e) = msg.view() {
                *self.status.failed.lock() = Some(e.error().to_string());
            }
        }
    }

    pub fn file_size(&self) -> u64 {
        std::fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0)
    }

    /// Finish the file: EOS through the encoders/muxer, then shut down.
    /// Runs on a background thread; `status.finished` flips when done.
    pub fn stop(self: &Arc<Self>) {
        let me = self.clone();
        std::thread::spawn(move || {
            let _ = me.vsrc.end_of_stream();
            if let Some(a) = &me.asrc {
                let _ = a.end_of_stream();
            }
            if let Some(bus) = me.pipeline.bus() {
                let deadline = gst::ClockTime::from_seconds(10);
                match bus.timed_pop_filtered(deadline, &[gst::MessageType::Eos, gst::MessageType::Error]) {
                    Some(m) => {
                        if let gst::MessageView::Error(e) = m.view() {
                            *me.status.failed.lock() = Some(e.error().to_string());
                        }
                    }
                    None => tracing::warn!("recorder: timed out waiting for EOS"),
                }
            }
            let _ = me.pipeline.set_state(gst::State::Null);
            me.status.finished.store(true, Ordering::Release);
            tracing::info!("recording finished: {}", me.path.display());
        });
    }
}

pub fn human_size(bytes: u64) -> String {
    let b = bytes as f64;
    if b > 1e9 {
        format!("{:.2} GB", b / 1e9)
    } else if b > 1e6 {
        format!("{:.1} MB", b / 1e6)
    } else {
        format!("{:.0} KB", b / 1e3)
    }
}

pub fn open_folder(path: &Path) {
    let _ = std::process::Command::new("xdg-open").arg(path).spawn();
}
