//! Audio monitoring: capture-card audio → level meter → speakers, with a tap
//! for the recorder.

use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow};
use gstreamer as gst;
use gstreamer_app as gst_app;
use gst::prelude::*;
use parking_lot::Mutex;

pub const AUDIO_CAPS: &str = "audio/x-raw,format=F32LE,rate=48000,channels=2,layout=interleaved";

pub type AudioTap = Box<dyn Fn(&gst::Buffer, Option<gst::ClockTime>) + Send + Sync>;

#[derive(Default, Clone, Copy)]
pub struct Levels {
    /// Peak per channel in dBFS.
    pub peak_db: [f32; 2],
    pub rms_db: [f32; 2],
}

pub struct AudioMonitor {
    pipeline: gst::Pipeline,
    volume: gst::Element,
    pub levels: Arc<Mutex<Levels>>,
    pub tap: Arc<Mutex<Option<AudioTap>>>,
    pub name: String,
}

impl AudioMonitor {
    pub fn start(source: gst::Element, name: String, volume: f64, muted: bool) -> Result<Self> {
        let pipeline = gst::Pipeline::new();
        pipeline.use_clock(Some(&gst::SystemClock::obtain()));
        let bin = gst::parse::bin_from_description(
            &format!(
                "audioconvert ! audioresample ! {AUDIO_CAPS} ! tee name=t \
                 t. ! queue max-size-time=100000000 leaky=downstream ! level name=level interval=50000000 post-messages=true \
                    ! volume name=vol ! audioconvert ! autoaudiosink sync=false \
                 t. ! queue max-size-time=500000000 leaky=downstream ! appsink name=rec sync=false max-buffers=50 drop=true"
            ),
            true,
        )
        .context("building audio bin")?;
        pipeline.add_many([&source, bin.upcast_ref()])?;
        source.link(&bin).context("linking audio source")?;

        let volume_el = bin.by_name("vol").ok_or_else(|| anyhow!("volume missing"))?;
        volume_el.set_property("volume", volume);
        volume_el.set_property("mute", muted);

        let tap: Arc<Mutex<Option<AudioTap>>> = Arc::new(Mutex::new(None));
        let rec = bin
            .by_name("rec")
            .and_then(|e| e.downcast::<gst_app::AppSink>().ok())
            .ok_or_else(|| anyhow!("appsink missing"))?;
        {
            let tap = tap.clone();
            let weak = pipeline.downgrade();
            rec.set_callbacks(
                gst_app::AppSinkCallbacks::builder()
                    .new_sample(move |sink| {
                        let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                        if let Some(tap) = &*tap.lock()
                            && let Some(buf) = sample.buffer_owned() {
                                let t = weak.upgrade().and_then(|p| Some(p.base_time()? + buf.pts()?));
                                tap(&buf, t);
                            }
                        Ok(gst::FlowSuccess::Ok)
                    })
                    .build(),
            );
        }
        pipeline.set_state(gst::State::Playing).context("starting audio")?;
        Ok(Self { pipeline, volume: volume_el, levels: Arc::new(Mutex::new(Levels::default())), tap, name })
    }

    pub fn set_volume(&self, volume: f64, muted: bool) {
        self.volume.set_property("volume", volume);
        self.volume.set_property("mute", muted);
    }

    /// Process bus messages; returns an error string if the pipeline failed.
    pub fn poll(&self) -> Option<String> {
        let bus = self.pipeline.bus()?;
        let mut err = None;
        while let Some(msg) = bus.pop() {
            use gst::MessageView;
            match msg.view() {
                MessageView::Element(e) => {
                    if let Some(s) = e.structure()
                        && s.name() == "level" {
                            let mut lv = self.levels.lock();
                            read_db(s, "peak", &mut lv.peak_db);
                            read_db(s, "rms", &mut lv.rms_db);
                        }
                }
                MessageView::Error(e) => err = Some(e.error().to_string()),
                _ => {}
            }
        }
        err
    }
}

fn read_db(s: &gst::StructureRef, field: &str, out: &mut [f32; 2]) {
    let Ok(v) = s.value(field) else { return };
    let vals: Vec<f64> = if let Ok(arr) = v.get::<gst::glib::ValueArray>() {
        arr.iter().filter_map(|x| x.get::<f64>().ok()).collect()
    } else if let Ok(arr) = v.get::<gst::Array>() {
        arr.iter().filter_map(|x| x.get::<f64>().ok()).collect()
    } else {
        return;
    };
    for (i, d) in vals.iter().take(2).enumerate() {
        out[i] = *d as f32;
    }
    if vals.len() == 1 {
        out[1] = out[0];
    }
}

impl Drop for AudioMonitor {
    fn drop(&mut self) {
        *self.tap.lock() = None;
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}
