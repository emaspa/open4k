//! Video capture session: GStreamer pipeline → appsink → frames for the GPU.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use anyhow::{Context as _, Result, anyhow};
use crossbeam_channel::{Receiver, Sender, bounded};
use gstreamer as gst;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;
use gst::prelude::*;
use gst_video::prelude::*;
use parking_lot::Mutex;

use super::devices::{ModeFormat, VideoMode};
use crate::config::{Matrix, Transfer};
use crate::gpu::{Colorimetry, FrameData, PixFmt};

#[derive(Debug, Clone, PartialEq)]
pub enum SourceSpec {
    V4l2 { path: String, mode: Option<VideoMode> },
    TestPattern { pattern: String, width: u32, height: u32, fps: u32 },
    File { path: String },
}

impl SourceSpec {
    pub fn label(&self) -> String {
        match self {
            Self::V4l2 { path, .. } => path.clone(),
            Self::TestPattern { pattern, width, height, fps } => format!("Test pattern ({pattern}, {width}×{height}@{fps})"),
            Self::File { path } => std::path::Path::new(path).file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default(),
        }
    }
}

/// A captured frame, mapped for reading.
pub struct CapturedFrame {
    pub frame: gst_video::VideoFrame<gst_video::video_frame::Readable>,
    pub arrival: Instant,
    /// Absolute system-clock time of the frame (for recording sync).
    pub clock_time: Option<gst::ClockTime>,
    pub seq: u64,
}

fn pixfmt(f: gst_video::VideoFormat) -> Option<PixFmt> {
    use gst_video::VideoFormat as V;
    Some(match f {
        V::Nv12 => PixFmt::Nv12,
        V::Yuy2 => PixFmt::Yuy2,
        V::Uyvy => PixFmt::Uyvy,
        V::I420 => PixFmt::I420,
        V::P01010le => PixFmt::P010,
        V::Rgba | V::Rgbx => PixFmt::Rgba,
        V::Bgra | V::Bgrx => PixFmt::Bgra,
        _ => return None,
    })
}

impl CapturedFrame {
    pub fn as_frame_data(&self) -> Option<FrameData<'_>> {
        let info = self.frame.info();
        let format = pixfmt(info.format())?;
        let n = info.n_planes() as usize;
        let mut planes = Vec::with_capacity(n);
        for i in 0..n {
            let data = self.frame.plane_data(i as u32).ok()?;
            planes.push((data, info.stride()[i] as u32));
        }
        let c = info.colorimetry();
        let matrix = match c.matrix() {
            gst_video::VideoColorMatrix::Bt601 | gst_video::VideoColorMatrix::Smpte240m | gst_video::VideoColorMatrix::Fcc => Matrix::Bt601,
            gst_video::VideoColorMatrix::Bt2020 => Matrix::Bt2020,
            gst_video::VideoColorMatrix::Bt709 => Matrix::Bt709,
            // Unknown: SD sizes are usually 601, everything else 709.
            _ if info.height() <= 576 => Matrix::Bt601,
            _ => Matrix::Bt709,
        };
        let transfer = match c.transfer() {
            gst_video::VideoTransferFunction::Smpte2084 => Transfer::Pq,
            gst_video::VideoTransferFunction::AribStdB67 => Transfer::Hlg,
            _ => Transfer::Sdr,
        };
        let full_range = c.range() == gst_video::VideoColorRange::Range0_255;
        Some(FrameData {
            format,
            width: info.width(),
            height: info.height(),
            planes,
            colorimetry: Colorimetry { matrix, full_range, transfer },
        })
    }
}

/// Called with every captured buffer (for recording original video).
pub type BufferTap = Box<dyn Fn(&gst::Buffer, &gst::Caps, Option<gst::ClockTime>) + Send + Sync>;

#[derive(Default)]
pub struct CaptureStats {
    pub frames: AtomicU64,
    pub dropped: AtomicU64,
    /// Nanoseconds since `started` of the last frame.
    pub last_frame_ns: AtomicU64,
}

pub enum SessionEvent {
    Error(String),
    Warning(String),
    Eos,
    Playing,
}

pub struct CaptureSession {
    pub spec: SourceSpec,
    pipeline: gst::Pipeline,
    pub frames: Receiver<CapturedFrame>,
    pub stats: Arc<CaptureStats>,
    pub started: Instant,
    pub caps: Arc<Mutex<Option<gst::Caps>>>,
    pub tap: Arc<Mutex<Option<BufferTap>>>,
    pub decoder: Option<String>,
}

fn element_exists(name: &str) -> bool {
    gst::ElementFactory::find(name).is_some()
}

/// Appsink formats the GPU converter understands; anything else is converted on CPU.
const SINK_CAPS: &str = "video/x-raw,format={NV12,YUY2,UYVY,I420,P010_10LE,RGBA,BGRA,RGBx,BGRx}";

fn pick_jpeg_decoder(prefer_hw: bool) -> &'static str {
    if prefer_hw {
        for d in ["nvjpegdec", "vajpegdec"] {
            if element_exists(d) {
                return d;
            }
        }
    }
    "jpegdec"
}

impl CaptureSession {
    pub fn start(spec: SourceSpec, repaint: impl Fn() + Send + Sync + 'static, hw_decode: bool) -> Result<Self> {
        let mut decoder = None;
        let src = match &spec {
            SourceSpec::V4l2 { path, mode } => {
                let mut s = format!("v4l2src name=src device=\"{path}\" do-timestamp=true");
                if let Some(m) = mode {
                    s.push_str(&format!(" ! {}", m.caps_string()));
                    if m.format == ModeFormat::Mjpeg {
                        let d = pick_jpeg_decoder(hw_decode);
                        decoder = Some(d.to_string());
                        s.push_str(&format!(" ! jpegparse ! {d}"));
                    }
                }
                s
            }
            SourceSpec::TestPattern { pattern, width, height, fps } => format!(
                "videotestsrc name=src is-live=true pattern={pattern} ! video/x-raw,format=NV12,width={width},height={height},framerate={fps}/1"
            ),
            SourceSpec::File { path } => {
                let uri = gst::glib::filename_to_uri(path, None).map_err(|e| anyhow!("bad path: {e}"))?;
                // playbin3 handles demuxing/decoding and plays the file's audio.
                format!(
                    "playbin3 uri=\"{uri}\" video-sink=\"videoconvert n-threads=0 ! {SINK_CAPS} ! appsink name=sink sync=true max-buffers=2 drop=true\""
                )
            }
        };
        // V4L2 drivers lend out a small fixed pool of mmap buffers (uvcvideo and
        // v4l2loopback often only 4). Each frame is copied out of the pool in
        // the appsink callback, so nothing downstream (frame queue, GPU upload,
        // recorder) can starve the driver, and no queue sits in front of it.
        let copy_out = matches!(spec, SourceSpec::V4l2 { .. });
        let desc = if matches!(spec, SourceSpec::File { .. }) {
            src
        } else if copy_out {
            format!("{src} ! videoconvert n-threads=0 ! {SINK_CAPS} ! appsink name=sink sync=false max-buffers=1 drop=true")
        } else {
            format!(
                "{src} ! queue max-size-buffers=2 max-size-time=0 max-size-bytes=0 leaky=downstream \
                 ! videoconvert n-threads=0 ! {SINK_CAPS} ! appsink name=sink sync=false max-buffers=2 drop=true"
            )
        };
        tracing::info!("capture pipeline: {desc}");
        let element = gst::parse::launch(&desc).context("building capture pipeline")?;
        let pipeline = match element.downcast::<gst::Pipeline>() {
            Ok(p) => p,
            Err(e) => {
                let p = gst::Pipeline::new();
                p.add(&e)?;
                p
            }
        };
        // A shared system clock lets the recorder align audio and video timestamps.
        pipeline.use_clock(Some(&gst::SystemClock::obtain()));

        let sink = pipeline
            .by_name("sink")
            .or_else(|| {
                // playbin3: the appsink lives inside the `video-sink` bin.
                pipeline.find_property("video-sink")?;
                let vs = pipeline.property::<Option<gst::Element>>("video-sink")?;
                vs.downcast::<gst::Bin>().ok()?.by_name("sink")
            })
            .and_then(|e| e.downcast::<gst_app::AppSink>().ok())
            .ok_or_else(|| anyhow!("appsink missing"))?;

        let (tx, rx): (Sender<CapturedFrame>, Receiver<CapturedFrame>) = bounded(2);
        let rx_evict = rx.clone();
        let stats = Arc::new(CaptureStats::default());
        let caps_slot: Arc<Mutex<Option<gst::Caps>>> = Arc::new(Mutex::new(None));
        let tap: Arc<Mutex<Option<BufferTap>>> = Arc::new(Mutex::new(None));
        let started = Instant::now();
        let seq = AtomicU64::new(0);
        let info_cache: Mutex<Option<(gst::Caps, gst_video::VideoInfo)>> = Mutex::new(None);
        {
            let stats = stats.clone();
            let caps_slot = caps_slot.clone();
            let tap = tap.clone();
            let weak_pipeline = pipeline.downgrade();
            sink.set_callbacks(
                gst_app::AppSinkCallbacks::builder()
                    .new_sample(move |sink| {
                        let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                        let arrival = Instant::now();
                        let caps = sample.caps().ok_or(gst::FlowError::Error)?.to_owned();
                        let mut buffer = sample.buffer_owned().ok_or(gst::FlowError::Error)?;
                        drop(sample);
                        if copy_out {
                            buffer = buffer.copy_deep().map_err(|_| gst::FlowError::Error)?;
                        }
                        let info = {
                            let mut cache = info_cache.lock();
                            match &*cache {
                                Some((c, i)) if *c == caps => i.clone(),
                                _ => {
                                    let i = gst_video::VideoInfo::from_caps(&caps).map_err(|_| gst::FlowError::NotNegotiated)?;
                                    *cache = Some((caps.clone(), i.clone()));
                                    *caps_slot.lock() = Some(caps.clone());
                                    i
                                }
                            }
                        };
                        let clock_time = weak_pipeline.upgrade().and_then(|p| {
                            let base = p.base_time()?;
                            buffer.pts().map(|pts| base + pts)
                        });
                        if let Some(tap) = &*tap.lock() {
                            tap(&buffer, &caps, clock_time);
                        }
                        let frame = gst_video::VideoFrame::from_buffer_readable(buffer, &info).map_err(|_| gst::FlowError::Error)?;
                        let n = seq.fetch_add(1, Ordering::Relaxed);
                        stats.frames.fetch_add(1, Ordering::Relaxed);
                        stats.last_frame_ns.store(arrival.duration_since(started).as_nanos() as u64, Ordering::Relaxed);
                        // Newest wins: if the UI fell behind, evict the oldest queued frame.
                        if let Err(crossbeam_channel::TrySendError::Full(f)) =
                            tx.try_send(CapturedFrame { frame, arrival, clock_time, seq: n })
                        {
                            stats.dropped.fetch_add(1, Ordering::Relaxed);
                            let _ = rx_evict.try_recv();
                            let _ = tx.try_send(f);
                        }
                        repaint();
                        Ok(gst::FlowSuccess::Ok)
                    })
                    .build(),
            );
        }

        pipeline.set_state(gst::State::Playing).context("starting capture pipeline")?;
        Ok(Self { spec, pipeline, frames: rx, stats, started, caps: caps_slot, tap, decoder })
    }

    /// Drain bus messages (non-blocking).
    pub fn poll(&self) -> Vec<SessionEvent> {
        let mut out = Vec::new();
        let Some(bus) = self.pipeline.bus() else { return out };
        while let Some(msg) = bus.pop() {
            use gst::MessageView;
            match msg.view() {
                MessageView::Error(e) => out.push(SessionEvent::Error(format!(
                    "{}{}",
                    e.error(),
                    e.debug().map(|d| format!(" ({d})")).unwrap_or_default()
                ))),
                MessageView::Warning(w) => out.push(SessionEvent::Warning(w.error().to_string())),
                MessageView::Eos(_) => {
                    if matches!(self.spec, SourceSpec::File { .. }) {
                        // Loop files.
                        let _ = self.pipeline.seek_simple(gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT, gst::ClockTime::ZERO);
                    } else {
                        out.push(SessionEvent::Eos);
                    }
                }
                MessageView::StateChanged(s) if s.src() == Some(self.pipeline.upcast_ref()) && s.current() == gst::State::Playing => {
                    out.push(SessionEvent::Playing)
                }
                _ => {}
            }
        }
        out
    }

    /// Seconds since the last frame arrived (or since start if none).
    pub fn seconds_since_frame(&self) -> f64 {
        let last = self.stats.last_frame_ns.load(Ordering::Relaxed);
        let now = self.started.elapsed().as_nanos() as u64;
        (now.saturating_sub(last)) as f64 / 1e9
    }

    pub fn frame_count(&self) -> u64 {
        self.stats.frames.load(Ordering::Relaxed)
    }

    pub fn stop(&self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

impl Drop for CaptureSession {
    fn drop(&mut self) {
        *self.tap.lock() = None;
        self.stop();
    }
}
