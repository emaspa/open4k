//! GPU video processing: colour conversion, motion-compensated frame
//! generation, upscaling and sharpening, all as wgpu compute passes.
//!
//! Data flow per source frame:
//!   planes → `convert` → slot.rgb (rgba16f, gamma-encoded) → luma pyramid
//!   (older, newer) pyramids → `motion` (coarse→fine, both directions) → `median`
//! Per displayed frame:
//!   [`interp` at phase t] → `easu` | `resample` → `rcas` → final (rgba8)

pub mod device;
pub mod fsr3;
pub mod ngx;
pub mod readback;
mod temporal;

use std::time::Instant;

use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

use crate::config::{ColorSettings, EnhanceSettings, Matrix, Override, Transfer, Upscaler};

/// Pixel layouts the converter understands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixFmt {
    Nv12,
    Yuy2,
    Uyvy,
    I420,
    P010,
    Rgba,
    Bgra,
}

impl PixFmt {
    fn code(self) -> u32 {
        match self {
            Self::Nv12 => 0,
            Self::Yuy2 => 1,
            Self::Uyvy => 2,
            Self::I420 => 3,
            Self::P010 => 4,
            Self::Rgba => 5,
            Self::Bgra => 6,
        }
    }

    /// (format, width divisor, height divisor) of each plane texture.
    fn planes(self) -> &'static [(wgpu::TextureFormat, u32, u32)] {
        use wgpu::TextureFormat as F;
        match self {
            Self::Nv12 => &[(F::R8Unorm, 1, 1), (F::Rg8Unorm, 2, 2)],
            Self::P010 => &[(F::R16Unorm, 1, 1), (F::Rg16Unorm, 2, 2)],
            Self::Yuy2 | Self::Uyvy => &[(F::Rgba8Unorm, 2, 1)],
            Self::I420 => &[(F::R8Unorm, 1, 1), (F::R8Unorm, 2, 2), (F::R8Unorm, 2, 2)],
            Self::Rgba | Self::Bgra => &[(F::Rgba8Unorm, 1, 1)],
        }
    }

    pub fn is_rgb(self) -> bool {
        matches!(self, Self::Rgba | Self::Bgra)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Colorimetry {
    pub matrix: Matrix,
    pub full_range: bool,
    pub transfer: Transfer,
}

impl Default for Colorimetry {
    fn default() -> Self {
        Self { matrix: Matrix::Bt709, full_range: false, transfer: Transfer::Sdr }
    }
}

/// A borrowed, CPU-resident video frame.
pub struct FrameData<'a> {
    pub format: PixFmt,
    pub width: u32,
    pub height: u32,
    /// (bytes, stride) per plane.
    pub planes: Vec<(&'a [u8], u32)>,
    pub colorimetry: Colorimetry,
}

#[derive(Clone, Copy, Debug)]
pub struct FrameMeta {
    pub arrival: Instant,
    pub seq: u64,
    /// Absolute system-clock time in ns (for recording timestamps).
    pub clock_ns: Option<u64>,
}

// ---------------------------------------------------------------------------
// Uniform layouts (must match the WGSL structs)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ConvertParams {
    size: [u32; 2],
    format: u32,
    matrix: u32,
    full_range: u32,
    transfer: u32,
    tonemap: u32,
    _pad0: u32,
    adjust: [f32; 4],
    hdr: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct LumaParams {
    out_size: [u32; 2],
    taps: u32,
    _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct MotionParams {
    grid: [u32; 2],
    coarse_grid: [u32; 2],
    level_size: [f32; 2],
    stride: f32,
    lambda: f32,
    radius: i32,
    has_coarse: u32,
    _pad: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct MedianParams {
    grid: [u32; 2],
    _pad: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct OcclusionParams {
    grid: [u32; 2],
    stride: f32,
    threshold: f32,
    radius: i32,
    _pad: [u32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct BilateralParams {
    grid: [u32; 2],
    level_size: [f32; 2],
    stride: f32,
    t: f32,
    lambda: f32,
    _pad: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct InterpParams {
    out_size: [u32; 2],
    grid: [u32; 2],
    level_size: [f32; 2],
    t: f32,
    stride: f32,
    tau: f32,
    cost_tau: f32,
    debug: u32,
    _pad: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct EasuParams {
    con0: [f32; 4],
    con1: [f32; 4],
    con2: [f32; 4],
    con3: [f32; 4],
    out_size: [u32; 2],
    _pad: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct ResampleParams {
    out_size: [u32; 2],
    in_size: [u32; 2],
    mode: u32,
    anti_ring: u32,
    _pad: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct MvExportParams {
    size: [u32; 2],
    grid: [u32; 2],
    level_size: [f32; 2],
    stride: f32,
    _pad: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct RcasParams {
    size: [u32; 2],
    sharpness: f32,
    _pad: f32,
}

// ---------------------------------------------------------------------------

const RGB_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
pub const FINAL_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const MOTION_STRIDE: f32 = 4.0;
const MIN_LEVEL_WIDTH: u32 = 80;

pub struct Tex {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub width: u32,
    pub height: u32,
}

impl Tex {
    fn new(device: &wgpu::Device, label: &str, w: u32, h: u32, format: wgpu::TextureFormat, usage: wgpu::TextureUsages) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width: w.max(1), height: h.max(1), depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        Self { texture, view, width: w.max(1), height: h.max(1) }
    }

    fn storage(device: &wgpu::Device, label: &str, w: u32, h: u32, format: wgpu::TextureFormat) -> Self {
        Self::new(
            device,
            label,
            w,
            h,
            format,
            wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
        )
    }
}

struct Pipelines {
    convert: wgpu::ComputePipeline,
    luma_down: wgpu::ComputePipeline,
    luma_reduce: wgpu::ComputePipeline,
    motion: wgpu::ComputePipeline,
    median: wgpu::ComputePipeline,
    bilateral: wgpu::ComputePipeline,
    occlusion: wgpu::ComputePipeline,
    interp: wgpu::ComputePipeline,
    easu: wgpu::ComputePipeline,
    resample: wgpu::ComputePipeline,
    rcas: wgpu::ComputePipeline,
    mvexport: wgpu::ComputePipeline,
}

fn compute(device: &wgpu::Device, label: &str, src: &str, entry: &str) -> wgpu::ComputePipeline {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(label),
        source: wgpu::ShaderSource::Wgsl(src.into()),
    });
    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some(label),
        layout: None,
        module: &module,
        entry_point: Some(entry),
        compilation_options: Default::default(),
        cache: None,
    })
}

impl Pipelines {
    fn new(device: &wgpu::Device) -> Self {
        let luma = include_str!("shaders/luma.wgsl");
        Self {
            convert: compute(device, "convert", include_str!("shaders/convert.wgsl"), "main"),
            luma_down: compute(device, "luma_down", luma, "downsample_rgb"),
            luma_reduce: compute(device, "luma_reduce", luma, "reduce"),
            motion: compute(device, "motion", include_str!("shaders/motion.wgsl"), "main"),
            median: compute(device, "median", include_str!("shaders/median.wgsl"), "main"),
            bilateral: compute(device, "bilateral", include_str!("shaders/bilateral.wgsl"), "main"),
            occlusion: compute(device, "occlusion", include_str!("shaders/occlusion.wgsl"), "main"),
            interp: compute(device, "interp", include_str!("shaders/interp.wgsl"), "main"),
            easu: compute(device, "easu", include_str!("shaders/easu.wgsl"), "main"),
            resample: compute(device, "resample", include_str!("shaders/resample.wgsl"), "main"),
            rcas: compute(device, "rcas", include_str!("shaders/rcas.wgsl"), "main"),
            mvexport: compute(device, "mvexport", include_str!("shaders/mvexport.wgsl"), "main"),
        }
    }
}

/// Converted source frame plus its luma pyramid.
struct Slot {
    rgb: Tex,
    pyramid: Vec<Tex>,
    meta: Option<FrameMeta>,
}

struct Upload {
    format: PixFmt,
    width: u32,
    height: u32,
    planes: Vec<Tex>,
}

struct Motion {
    /// Per level: (forward A→B, backward B→A).
    levels: Vec<(Tex, Tex)>,
    /// Median-filtered fields before occlusion repair.
    fwd_med: Tex,
    bwd_med: Tex,
    /// Final forward / backward fields.
    fwd: Tex,
    bwd: Tex,
    /// Bilateral field at the current phase (raw, then median-filtered).
    vt_raw: Tex,
    vt: Tex,
    level_sizes: Vec<(u32, u32)>,
}

/// Capabilities of the device the app runs on, set once at startup.
pub static CAPS: std::sync::OnceLock<device::GpuCaps> = std::sync::OnceLock::new();

pub fn caps() -> device::GpuCaps {
    CAPS.get().cloned().unwrap_or_default()
}

/// Set at startup: whether the device can run FSR 3.
pub static FSR3_OK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

/// Whether FSR 3 can run on this device.
pub fn fsr3_available() -> bool {
    FSR3_OK.get().copied().unwrap_or(false)
}

/// Device features the processor can take advantage of.
pub fn wanted_features(adapter: &wgpu::Adapter) -> wgpu::Features {
    // TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES: FSR 3 uses R8/R16F/RG16F/
    // RG16Sint/R8Uint storage images, which core wgpu doesn't allow.
    adapter.features()
        & (wgpu::Features::TEXTURE_FORMAT_16BIT_NORM
            | wgpu::Features::TIMESTAMP_QUERY
            | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS
            | wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES
            | wgpu::Features::FLOAT32_FILTERABLE)
}

#[derive(Default, Clone, Debug)]
pub struct Stats {
    pub source_size: (u32, u32),
    pub output_size: (u32, u32),
    pub frames_in: u64,
    pub interpolated: u64,
    pub last_phase: f32,
    pub cpu_upload_ms: f32,
    /// What the temporal stage actually ran (e.g. a fallback), if anything.
    pub upscaler_note: String,
    pub framegen_note: String,
}

pub struct Processor {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pipes: Pipelines,
    linear: wgpu::Sampler,
    dummy: Tex,
    upload: Option<Upload>,
    slots: Vec<Slot>,
    /// Index of the newest converted frame and the one before it.
    newest: Option<usize>,
    older: Option<usize>,
    motion: Option<Motion>,
    motion_valid: bool,
    motion_base_width: u32,
    mid: Option<Tex>,
    upscaled: Option<Tex>,
    final_tex: Option<Tex>,
    /// Bumped whenever `final_tex` is reallocated (egui must re-register it).
    pub final_generation: u64,
    pub stats: Stats,
    supports_p010: bool,
    /// Per-pixel motion vectors (newest → older, source pixels) and a
    /// constant depth plane, for DLSS / FSR 3.
    mv: Option<Tex>,
    depth: Option<Tex>,
    temporal: Option<temporal::Temporal>,
    /// Output size of the last repaint; the temporal stage renders at it.
    target: Option<(u32, u32)>,
    /// Generated frames per real frame for vendor frame generation.
    vendor_frames: u32,
    /// Time between the two newest source frames.
    frame_ms: f32,
    messages: Vec<String>,
}

impl Processor {
    pub fn new(device: wgpu::Device, queue: wgpu::Queue) -> Self {
        let pipes = Pipelines::new(&device);
        let linear = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("linear-clamp"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let dummy = Tex::new(&device, "dummy", 1, 1, wgpu::TextureFormat::R8Unorm, wgpu::TextureUsages::TEXTURE_BINDING);
        let supports_p010 = device.features().contains(wgpu::Features::TEXTURE_FORMAT_16BIT_NORM);
        Self {
            device,
            queue,
            pipes,
            linear,
            dummy,
            upload: None,
            slots: Vec::new(),
            newest: None,
            older: None,
            motion: None,
            motion_valid: false,
            motion_base_width: 0,
            mid: None,
            upscaled: None,
            final_tex: None,
            final_generation: 0,
            stats: Stats::default(),
            supports_p010,
            mv: None,
            depth: None,
            temporal: None,
            target: None,
            vendor_frames: 1,
            frame_ms: 16.7,
            messages: Vec::new(),
        }
    }

    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    pub fn source_size(&self) -> Option<(u32, u32)> {
        self.newest.map(|i| (self.slots[i].rgb.width, self.slots[i].rgb.height))
    }

    pub fn final_view(&self) -> Option<&wgpu::TextureView> {
        self.final_tex.as_ref().map(|t| &t.view)
    }

    pub fn final_texture(&self) -> Option<&Tex> {
        self.final_tex.as_ref()
    }

    pub fn newest_meta(&self) -> Option<FrameMeta> {
        self.newest.and_then(|i| self.slots[i].meta)
    }

    pub fn older_meta(&self) -> Option<FrameMeta> {
        self.older.and_then(|i| self.slots[i].meta)
    }

    pub fn has_motion(&self) -> bool {
        self.motion_valid
    }

    /// Drop all frames (e.g. on source change).
    pub fn reset(&mut self) {
        self.newest = None;
        self.older = None;
        self.motion_valid = false;
        self.stats = Stats::default();
        self.temporal = None;
    }

    /// Number of frames a vendor frame generator should make per real
    /// frame (multiplier − 1); clamped to what the engine supports.
    pub fn set_vendor_frames(&mut self, n: u32) {
        self.vendor_frames = n.max(1);
    }

    /// Problems worth telling the user about (each reported once).
    pub fn take_messages(&mut self) -> Vec<String> {
        std::mem::take(&mut self.messages)
    }

    fn report(&mut self, msg: String) {
        tracing::warn!("{msg}");
        self.messages.push(msg);
    }

    fn uniform<T: Pod>(&self, v: &T) -> wgpu::Buffer {
        self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: None,
            contents: bytemuck::bytes_of(v),
            usage: wgpu::BufferUsages::UNIFORM,
        })
    }

    fn bind(&self, pipeline: &wgpu::ComputePipeline, entries: &[(u32, wgpu::BindingResource<'_>)]) -> wgpu::BindGroup {
        let entries: Vec<wgpu::BindGroupEntry> = entries
            .iter()
            .map(|(b, r)| wgpu::BindGroupEntry { binding: *b, resource: r.clone() })
            .collect();
        self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &entries,
        })
    }

    fn dispatch(enc: &mut wgpu::CommandEncoder, pipeline: &wgpu::ComputePipeline, bg: &wgpu::BindGroup, w: u32, h: u32, wg: (u32, u32)) {
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor { label: None, timestamp_writes: None });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, bg, &[]);
        pass.dispatch_workgroups(w.div_ceil(wg.0), h.div_ceil(wg.1), 1);
    }

    fn ensure_upload(&mut self, format: PixFmt, w: u32, h: u32) {
        if let Some(u) = &self.upload
            && u.format == format && u.width == w && u.height == h {
                return;
            }
        let planes = format
            .planes()
            .iter()
            .enumerate()
            .map(|(i, &(f, dx, dy))| {
                Tex::new(
                    &self.device,
                    &format!("plane{i}"),
                    w.div_ceil(dx),
                    h.div_ceil(dy),
                    f,
                    wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                )
            })
            .collect();
        self.upload = Some(Upload { format, width: w, height: h, planes });
    }

    fn pyramid_sizes(&self, w: u32, h: u32, base_width: u32) -> Vec<(u32, u32)> {
        let bw = base_width.min(w).max(MIN_LEVEL_WIDTH);
        let bh = ((h as u64 * bw as u64) / w.max(1) as u64).max(16) as u32;
        let mut sizes = vec![(bw, bh)];
        let (mut cw, mut ch) = (bw, bh);
        while cw / 2 >= MIN_LEVEL_WIDTH && sizes.len() < 5 {
            cw /= 2;
            ch = (ch / 2).max(8);
            sizes.push((cw, ch));
        }
        sizes
    }

    fn ensure_slots(&mut self, w: u32, h: u32, base_width: u32) {
        let ok = self.slots.len() == 3
            && self.slots[0].rgb.width == w
            && self.slots[0].rgb.height == h
            && self.motion_base_width == base_width;
        if ok {
            return;
        }
        let sizes = self.pyramid_sizes(w, h, base_width);
        self.slots = (0..3)
            .map(|i| Slot {
                rgb: Tex::storage(&self.device, &format!("rgb{i}"), w, h, RGB_FORMAT),
                pyramid: sizes
                    .iter()
                    .enumerate()
                    .map(|(l, &(lw, lh))| Tex::storage(&self.device, &format!("luma{i}.{l}"), lw, lh, RGB_FORMAT))
                    .collect(),
                meta: None,
            })
            .collect();
        let grid = |(lw, lh): (u32, u32)| {
            ((lw as f32 / MOTION_STRIDE).ceil() as u32, (lh as f32 / MOTION_STRIDE).ceil() as u32)
        };
        let levels = sizes
            .iter()
            .enumerate()
            .map(|(l, &s)| {
                let (gw, gh) = grid(s);
                (
                    Tex::storage(&self.device, &format!("flow-f{l}"), gw, gh, RGB_FORMAT),
                    Tex::storage(&self.device, &format!("flow-b{l}"), gw, gh, RGB_FORMAT),
                )
            })
            .collect();
        let (gw, gh) = grid(sizes[0]);
        self.motion = Some(Motion {
            levels,
            fwd_med: Tex::storage(&self.device, "flow-fwd-med", gw, gh, RGB_FORMAT),
            bwd_med: Tex::storage(&self.device, "flow-bwd-med", gw, gh, RGB_FORMAT),
            fwd: Tex::storage(&self.device, "flow-fwd", gw, gh, RGB_FORMAT),
            bwd: Tex::storage(&self.device, "flow-bwd", gw, gh, RGB_FORMAT),
            vt_raw: Tex::storage(&self.device, "flow-t-raw", gw, gh, RGB_FORMAT),
            vt: Tex::storage(&self.device, "flow-t", gw, gh, RGB_FORMAT),
            level_sizes: sizes,
        });
        self.mid = Some(Tex::storage(&self.device, "interp", w, h, RGB_FORMAT));
        self.mv = Some(Tex::storage(&self.device, "motion-vectors", w, h, wgpu::TextureFormat::Rg32Float));
        let depth = Tex::new(
            &self.device,
            "depth",
            w,
            h,
            wgpu::TextureFormat::R32Float,
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        );
        let plane = vec![0.5f32; (w * h) as usize];
        self.queue.write_texture(
            depth.texture.as_image_copy(),
            bytemuck::cast_slice(&plane),
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        self.depth = Some(depth);
        self.temporal = None;
        self.motion_base_width = base_width;
        self.newest = None;
        self.older = None;
        self.motion_valid = false;
    }

    /// Upload and convert a new source frame; run motion estimation against
    /// the previous frame when frame generation is enabled.
    pub fn push_frame(&mut self, frame: &FrameData<'_>, meta: FrameMeta, color: &ColorSettings, enhance: &EnhanceSettings) {
        let t0 = Instant::now();
        let (w, h) = (frame.width, frame.height);
        if w == 0 || h == 0 {
            return;
        }
        if frame.format == PixFmt::P010 && !self.supports_p010 {
            tracing::warn!("P010 frame but GPU lacks 16-bit normalized textures");
            return;
        }
        self.ensure_upload(frame.format, w, h);
        self.ensure_slots(w, h, enhance.motion_quality.base_width());

        let upload = self.upload.as_ref().unwrap();
        for (i, tex) in upload.planes.iter().enumerate() {
            let Some(&(data, stride)) = frame.planes.get(i) else { break };
            let bpp = tex.texture.format().block_copy_size(None).unwrap_or(1);
            let need = stride as usize * (tex.height as usize - 1) + (tex.width * bpp) as usize;
            if data.len() < need {
                tracing::warn!("plane {i} too small: {} < {need}", data.len());
                return;
            }
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &tex.texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &data[..need],
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(stride), rows_per_image: Some(tex.height) },
                wgpu::Extent3d { width: tex.width, height: tex.height, depth_or_array_layers: 1 },
            );
        }

        // Pick the slot that is neither newest nor older.
        let target = (0..3).find(|i| Some(*i) != self.newest && Some(*i) != self.older).unwrap();

        let cm = frame.colorimetry;
        let matrix = match color.matrix {
            Override::Auto => cm.matrix,
            Override::Force(m) => m,
        };
        let full = match color.full_range {
            Override::Auto => cm.full_range || frame.format.is_rgb(),
            Override::Force(f) => f,
        };
        let transfer = match color.transfer {
            Override::Auto => cm.transfer,
            Override::Force(t) => t,
        };
        let params = ConvertParams {
            size: [w, h],
            format: frame.format.code(),
            matrix: match matrix {
                Matrix::Bt601 => 0,
                Matrix::Bt709 => 1,
                Matrix::Bt2020 => 2,
            },
            full_range: full as u32,
            transfer: match transfer {
                Transfer::Sdr => 0,
                Transfer::Pq => 1,
                Transfer::Hlg => 2,
            },
            tonemap: color.tonemap as u32,
            _pad0: 0,
            adjust: [color.brightness, color.contrast, color.saturation, 1.0 / color.gamma.max(0.1)],
            hdr: [color.hdr_peak_nits, color.sdr_white_nits, 0.0, 0.0],
        };
        let ub = self.uniform(&params);
        let upload = self.upload.as_ref().unwrap();
        let plane = |i: usize| -> &wgpu::TextureView { upload.planes.get(i).map(|t| &t.view).unwrap_or(&self.dummy.view) };
        let slot = &self.slots[target];
        let bg = self.bind(
            &self.pipes.convert,
            &[
                (0, ub.as_entire_binding()),
                (1, wgpu::BindingResource::TextureView(plane(0))),
                (2, wgpu::BindingResource::TextureView(plane(1))),
                (3, wgpu::BindingResource::TextureView(plane(2))),
                (4, wgpu::BindingResource::TextureView(&slot.rgb.view)),
            ],
        );
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("push") });
        Self::dispatch(&mut enc, &self.pipes.convert, &bg, w, h, (16, 8));

        // Luma pyramid.
        for l in 0..slot.pyramid.len() {
            let dst = &slot.pyramid[l];
            if l == 0 {
                let taps = (w as f32 / dst.width as f32).ceil().clamp(1.0, 4.0) as u32;
                let ub = self.uniform(&LumaParams { out_size: [dst.width, dst.height], taps, _pad: 0 });
                let bg = self.bind(
                    &self.pipes.luma_down,
                    &[
                        (0, ub.as_entire_binding()),
                        (1, wgpu::BindingResource::TextureView(&slot.rgb.view)),
                        (2, wgpu::BindingResource::Sampler(&self.linear)),
                        (3, wgpu::BindingResource::TextureView(&dst.view)),
                    ],
                );
                Self::dispatch(&mut enc, &self.pipes.luma_down, &bg, dst.width, dst.height, (16, 8));
            } else {
                let src = &slot.pyramid[l - 1];
                let ub = self.uniform(&LumaParams { out_size: [dst.width, dst.height], taps: 1, _pad: 0 });
                let bg = self.bind(
                    &self.pipes.luma_reduce,
                    &[
                        (0, ub.as_entire_binding()),
                        (1, wgpu::BindingResource::TextureView(&src.view)),
                        (2, wgpu::BindingResource::Sampler(&self.linear)),
                        (3, wgpu::BindingResource::TextureView(&dst.view)),
                    ],
                );
                Self::dispatch(&mut enc, &self.pipes.luma_reduce, &bg, dst.width, dst.height, (16, 8));
            }
        }

        if let Some(prev) = self.newest.and_then(|i| self.slots[i].meta) {
            let dt = meta.arrival.saturating_duration_since(prev.arrival).as_secs_f32() * 1000.0;
            if dt > 1.0 && dt < 500.0 {
                self.frame_ms = dt;
            }
        }
        self.slots[target].meta = Some(meta);
        self.older = self.newest;
        self.newest = Some(target);
        self.motion_valid = false;

        let temporal = self.temporal_mode(enhance) && !enhance.show_motion;
        if (enhance.framegen.enabled() || temporal)
            && let (Some(a), Some(b)) = (self.older, self.newest) {
                self.estimate_motion(&mut enc, a, b);
                self.motion_valid = true;
            }
        let cmds = if temporal {
            self.encode_mvexport(&mut enc, target);
            self.temporal_stage(enc, target, self.older, enhance)
        } else {
            self.temporal = None;
            vec![enc.finish()]
        };
        self.queue.submit(cmds);
        self.stats.frames_in += 1;
        self.stats.source_size = (w, h);
        self.stats.cpu_upload_ms = t0.elapsed().as_secs_f32() * 1000.0;
    }

    /// Dense motion vectors for the newest frame (zero without motion data).
    fn encode_mvexport(&self, enc: &mut wgpu::CommandEncoder, newest: usize) {
        let mv = self.mv.as_ref().unwrap();
        let motion = self.motion.as_ref().unwrap();
        let (lw, lh) = motion.level_sizes[0];
        let older = self.older.filter(|_| self.motion_valid).unwrap_or(newest);
        // Without motion, a zero field: bind a zero-sized grid reading the
        // (unused) backward field and the same frame twice.
        let (grid, flow) = if self.motion_valid { ([motion.bwd.width, motion.bwd.height], &motion.bwd.view) } else { ([1, 1], &self.dummy.view) };
        let ub = self.uniform(&MvExportParams { size: [mv.width, mv.height], grid, level_size: [lw as f32, lh as f32], stride: MOTION_STRIDE, _pad: 0.0 });
        let bg = self.bind(
            &self.pipes.mvexport,
            &[
                (0, ub.as_entire_binding()),
                (1, wgpu::BindingResource::TextureView(&self.slots[newest].rgb.view)),
                (2, wgpu::BindingResource::TextureView(&self.slots[older].rgb.view)),
                (3, wgpu::BindingResource::TextureView(flow)),
                (4, wgpu::BindingResource::Sampler(&self.linear)),
                (5, wgpu::BindingResource::TextureView(&mv.view)),
            ],
        );
        Self::dispatch(enc, &self.pipes.mvexport, &bg, mv.width, mv.height, (16, 8));
    }

    fn estimate_motion(&self, enc: &mut wgpu::CommandEncoder, a: usize, b: usize) {
        let motion = self.motion.as_ref().unwrap();
        let n = motion.level_sizes.len();
        for dir in 0..2 {
            let (sa, sb) = if dir == 0 { (a, b) } else { (b, a) };
            for l in (0..n).rev() {
                let (lw, lh) = motion.level_sizes[l];
                let out = if dir == 0 { &motion.levels[l].0 } else { &motion.levels[l].1 };
                let (coarse, coarse_grid, has_coarse) = if l + 1 < n {
                    let c = if dir == 0 { &motion.levels[l + 1].0 } else { &motion.levels[l + 1].1 };
                    (&c.view, [c.width, c.height], 1)
                } else {
                    (&self.dummy.view, [1, 1], 0)
                };
                let radius = if l + 1 == n { 6 } else { 2 };
                let ub = self.uniform(&MotionParams {
                    grid: [out.width, out.height],
                    coarse_grid,
                    level_size: [lw as f32, lh as f32],
                    stride: MOTION_STRIDE,
                    lambda: 0.002,
                    radius,
                    has_coarse,
                    _pad: [0; 2],
                });
                let bg = self.bind(
                    &self.pipes.motion,
                    &[
                        (0, ub.as_entire_binding()),
                        (1, wgpu::BindingResource::TextureView(&self.slots[sa].pyramid[l].view)),
                        (2, wgpu::BindingResource::TextureView(&self.slots[sb].pyramid[l].view)),
                        (3, wgpu::BindingResource::TextureView(coarse)),
                        (4, wgpu::BindingResource::Sampler(&self.linear)),
                        (5, wgpu::BindingResource::TextureView(&out.view)),
                    ],
                );
                Self::dispatch(enc, &self.pipes.motion, &bg, out.width, out.height, (8, 8));
            }
            let src = if dir == 0 { &motion.levels[0].0 } else { &motion.levels[0].1 };
            let dst = if dir == 0 { &motion.fwd_med } else { &motion.bwd_med };
            let ub = self.uniform(&MedianParams { grid: [dst.width, dst.height], _pad: [0; 2] });
            let bg = self.bind(
                &self.pipes.median,
                &[
                    (0, ub.as_entire_binding()),
                    (1, wgpu::BindingResource::TextureView(&src.view)),
                    (2, wgpu::BindingResource::TextureView(&dst.view)),
                ],
            );
            Self::dispatch(enc, &self.pipes.median, &bg, dst.width, dst.height, (8, 8));
        }
        for dir in 0..2 {
            let (a, b, dst) = if dir == 0 {
                (&motion.fwd_med, &motion.bwd_med, &motion.fwd)
            } else {
                (&motion.bwd_med, &motion.fwd_med, &motion.bwd)
            };
            let ub = self.uniform(&OcclusionParams {
                grid: [dst.width, dst.height],
                stride: MOTION_STRIDE,
                threshold: 2.0,
                radius: 16,
                _pad: [0; 3],
            });
            let bg = self.bind(
                &self.pipes.occlusion,
                &[
                    (0, ub.as_entire_binding()),
                    (1, wgpu::BindingResource::TextureView(&a.view)),
                    (2, wgpu::BindingResource::TextureView(&b.view)),
                    (3, wgpu::BindingResource::TextureView(&dst.view)),
                ],
            );
            Self::dispatch(enc, &self.pipes.occlusion, &bg, dst.width, dst.height, (8, 8));
        }
    }

    /// Compute the output size for a given target, preserving the source
    /// aspect ratio.
    pub fn fit_size(src: (u32, u32), bounds: (u32, u32)) -> (u32, u32) {
        let (sw, sh) = (src.0.max(1) as f64, src.1.max(1) as f64);
        let s = (bounds.0 as f64 / sw).min(bounds.1 as f64 / sh);
        (((sw * s).round() as u32).max(1), ((sh * s).round() as u32).max(1))
    }

    fn ensure_outputs(&mut self, w: u32, h: u32) {
        let same = self.final_tex.as_ref().is_some_and(|t| t.width == w && t.height == h);
        if same {
            return;
        }
        self.upscaled = Some(Tex::storage(&self.device, "upscaled", w, h, RGB_FORMAT));
        self.final_tex = Some(Tex::storage(&self.device, "final", w, h, FINAL_FORMAT));
        self.final_generation += 1;
    }

    /// Render a presentation frame.
    ///
    /// `phase`: `None` shows the newest frame; `Some(t)` shows the frame at
    /// time t between the older (0) and newest (1) source frames, generated
    /// when motion data is available.
    pub fn render(&mut self, phase: Option<f32>, out_size: (u32, u32), enhance: &EnhanceSettings) -> bool {
        let Some(newest) = self.newest else { return false };
        let (ow, oh) = (out_size.0.clamp(16, 8192), out_size.1.clamp(16, 8192));
        self.target = Some((ow, oh));
        self.ensure_outputs(ow, oh);
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("render") });
        let temporal = self.temporal_mode(enhance) && !enhance.show_motion;
        if temporal && let Some(sel) = self.temporal_source(&mut enc, phase, (ow, oh), enhance) {
            let src = self.temporal_tex(sel);
            self.encode_sharpen(&mut enc, src, self.final_tex.as_ref().unwrap(), enhance);
        } else {
            let src_view = self.encode_source(&mut enc, newest, phase, enhance);
            let src_view = match src_view {
                SourceSel::Slot(i) => &self.slots[i].rgb.view,
                SourceSel::Mid => &self.mid.as_ref().unwrap().view,
            };
            let (sw, sh) = (self.slots[newest].rgb.width, self.slots[newest].rgb.height);
            let upscaled = self.upscaled.as_ref().unwrap();
            let final_tex = self.final_tex.as_ref().unwrap();
            self.encode_scale(&mut enc, src_view, (sw, sh), upscaled, enhance.upscaler);
            self.encode_sharpen(&mut enc, upscaled, final_tex, enhance);
        }
        self.queue.submit([enc.finish()]);
        self.stats.output_size = (ow, oh);
        true
    }

    fn encode_source(&mut self, enc: &mut wgpu::CommandEncoder, newest: usize, phase: Option<f32>, enhance: &EnhanceSettings) -> SourceSel {
        let Some(t) = phase else { return SourceSel::Slot(newest) };
        let Some(older) = self.older else { return SourceSel::Slot(newest) };
        if enhance.show_motion && self.motion_valid {
            self.encode_interp(enc, older, newest, 0.5, true);
            return SourceSel::Mid;
        }
        if !self.motion_valid || t >= 0.999 {
            return SourceSel::Slot(newest);
        }
        if t <= 0.001 {
            return SourceSel::Slot(older);
        }
        self.encode_interp(enc, older, newest, t, false);
        self.stats.interpolated += 1;
        self.stats.last_phase = t;
        SourceSel::Mid
    }

    fn encode_interp(&self, enc: &mut wgpu::CommandEncoder, a: usize, b: usize, t: f32, debug: bool) {
        let mid = self.mid.as_ref().unwrap();
        self.encode_interp_views(enc, a, b, &self.slots[a].rgb.view, &self.slots[b].rgb.view, mid, t, debug);
    }

    /// Motion-compensated interpolation of `img_a` / `img_b` (any size; the
    /// motion comes from slots `a` and `b`) into `mid` at phase `t`.
    #[allow(clippy::too_many_arguments)]
    fn encode_interp_views(
        &self,
        enc: &mut wgpu::CommandEncoder,
        a: usize,
        b: usize,
        img_a: &wgpu::TextureView,
        img_b: &wgpu::TextureView,
        mid: &Tex,
        t: f32,
        debug: bool,
    ) {
        let motion = self.motion.as_ref().unwrap();
        let (lw, lh) = motion.level_sizes[0];
        let ub = self.uniform(&BilateralParams {
            grid: [motion.vt.width, motion.vt.height],
            level_size: [lw as f32, lh as f32],
            stride: MOTION_STRIDE,
            t,
            lambda: 0.04,
            _pad: 0.0,
        });
        let bg = self.bind(
            &self.pipes.bilateral,
            &[
                (0, ub.as_entire_binding()),
                (1, wgpu::BindingResource::TextureView(&self.slots[a].pyramid[0].view)),
                (2, wgpu::BindingResource::TextureView(&self.slots[b].pyramid[0].view)),
                (3, wgpu::BindingResource::TextureView(&motion.fwd.view)),
                (4, wgpu::BindingResource::TextureView(&motion.bwd.view)),
                (5, wgpu::BindingResource::Sampler(&self.linear)),
                (6, wgpu::BindingResource::TextureView(&motion.vt_raw.view)),
            ],
        );
        Self::dispatch(enc, &self.pipes.bilateral, &bg, motion.vt.width, motion.vt.height, (8, 8));
        let ub = self.uniform(&MedianParams { grid: [motion.vt.width, motion.vt.height], _pad: [0; 2] });
        let bg = self.bind(
            &self.pipes.median,
            &[
                (0, ub.as_entire_binding()),
                (1, wgpu::BindingResource::TextureView(&motion.vt_raw.view)),
                (2, wgpu::BindingResource::TextureView(&motion.vt.view)),
            ],
        );
        Self::dispatch(enc, &self.pipes.median, &bg, motion.vt.width, motion.vt.height, (8, 8));
        let ub = self.uniform(&InterpParams {
            out_size: [mid.width, mid.height],
            grid: [motion.fwd.width, motion.fwd.height],
            level_size: [lw as f32, lh as f32],
            t,
            stride: MOTION_STRIDE,
            tau: 1.0,
            cost_tau: 0.06,
            debug: debug as u32,
            _pad: 0,
        });
        let bg = self.bind(
            &self.pipes.interp,
            &[
                (0, ub.as_entire_binding()),
                (1, wgpu::BindingResource::TextureView(img_a)),
                (2, wgpu::BindingResource::TextureView(img_b)),
                (3, wgpu::BindingResource::TextureView(&motion.fwd.view)),
                (4, wgpu::BindingResource::TextureView(&motion.bwd.view)),
                (5, wgpu::BindingResource::Sampler(&self.linear)),
                (6, wgpu::BindingResource::TextureView(&mid.view)),
                (7, wgpu::BindingResource::TextureView(&motion.vt.view)),
            ],
        );
        Self::dispatch(enc, &self.pipes.interp, &bg, mid.width, mid.height, (16, 8));
    }

    fn encode_scale(&self, enc: &mut wgpu::CommandEncoder, src: &wgpu::TextureView, (sw, sh): (u32, u32), dst: &Tex, upscaler: Upscaler) {
        let upscaling = dst.width > sw || dst.height > sh;
        if upscaler == Upscaler::Fsr1 && upscaling {
            let (iw, ih, ow, oh) = (sw as f32, sh as f32, dst.width as f32, dst.height as f32);
            let p = EasuParams {
                con0: [iw / ow, ih / oh, 0.5 * iw / ow - 0.5, 0.5 * ih / oh - 0.5],
                con1: [1.0 / iw, 1.0 / ih, 1.0 / iw, -1.0 / ih],
                con2: [-1.0 / iw, 2.0 / ih, 1.0 / iw, 2.0 / ih],
                con3: [0.0, 4.0 / ih, 0.0, 0.0],
                out_size: [dst.width, dst.height],
                _pad: [0; 2],
            };
            let ub = self.uniform(&p);
            let bg = self.bind(
                &self.pipes.easu,
                &[
                    (0, ub.as_entire_binding()),
                    (1, wgpu::BindingResource::TextureView(src)),
                    (2, wgpu::BindingResource::Sampler(&self.linear)),
                    (3, wgpu::BindingResource::TextureView(&dst.view)),
                ],
            );
            Self::dispatch(enc, &self.pipes.easu, &bg, dst.width, dst.height, (16, 8));
            return;
        }
        let mode = match upscaler {
            Upscaler::Nearest => 0,
            // At 1:1 (the only size Off renders at) bilinear is an exact copy.
            Upscaler::Off => 1,
            Upscaler::Bilinear => 1,
            Upscaler::Bicubic => 2,
            // FSR is upscale-only; Lanczos handles downscaling well. The
            // temporal upscalers land here only before their first frame.
            Upscaler::Lanczos | Upscaler::Fsr1 | Upscaler::Dlss | Upscaler::Fsr3 => 3,
        };
        let ub = self.uniform(&ResampleParams {
            out_size: [dst.width, dst.height],
            in_size: [sw, sh],
            mode,
            anti_ring: 1,
            _pad: [0; 2],
        });
        let bg = self.bind(
            &self.pipes.resample,
            &[
                (0, ub.as_entire_binding()),
                (1, wgpu::BindingResource::TextureView(src)),
                (2, wgpu::BindingResource::Sampler(&self.linear)),
                (3, wgpu::BindingResource::TextureView(&dst.view)),
            ],
        );
        Self::dispatch(enc, &self.pipes.resample, &bg, dst.width, dst.height, (16, 8));
    }

    fn encode_sharpen(&self, enc: &mut wgpu::CommandEncoder, src: &Tex, dst: &Tex, enhance: &EnhanceSettings) {
        // UI sharpness 0..1 → RCAS stops 2..0 → linear exp2(-stops).
        let sharp = if enhance.sharpness <= 0.001 || matches!(enhance.upscaler, Upscaler::Nearest | Upscaler::Off) {
            0.0
        } else {
            (-(2.0 * (1.0 - enhance.sharpness.clamp(0.0, 1.0)))).exp2()
        };
        let ub = self.uniform(&RcasParams { size: [dst.width, dst.height], sharpness: sharp, _pad: 0.0 });
        let bg = self.bind(
            &self.pipes.rcas,
            &[
                (0, ub.as_entire_binding()),
                (1, wgpu::BindingResource::TextureView(&src.view)),
                (2, wgpu::BindingResource::TextureView(&dst.view)),
            ],
        );
        Self::dispatch(enc, &self.pipes.rcas, &bg, dst.width, dst.height, (16, 8));
    }

    /// Render a frame at phase `t` into caller-owned textures (used by the
    /// enhanced recorder, independent of the on-screen output).
    pub fn render_into(&mut self, phase: Option<f32>, scratch: &Tex, out: &Tex, enhance: &EnhanceSettings, enc: &mut wgpu::CommandEncoder) -> bool {
        let Some(newest) = self.newest else { return false };
        let temporal = self.temporal_mode(enhance) && !enhance.show_motion;
        if temporal && let Some(size) = self.temporal.as_ref().map(|t| t.size)
            && let Some(sel) = self.temporal_source(enc, phase, size, enhance) {
                let src = self.temporal_tex(sel);
                if (src.width, src.height) == (out.width, out.height) {
                    self.encode_sharpen(enc, src, out, enhance);
                } else {
                    self.encode_scale(enc, &src.view, (src.width, src.height), scratch, Upscaler::Lanczos);
                    self.encode_sharpen(enc, scratch, out, enhance);
                }
                return true;
            }
        let sel = self.encode_source(enc, newest, phase, enhance);
        let src_view = match sel {
            SourceSel::Slot(i) => &self.slots[i].rgb.view,
            SourceSel::Mid => &self.mid.as_ref().unwrap().view,
        };
        let src_size = (self.slots[newest].rgb.width, self.slots[newest].rgb.height);
        self.encode_scale(enc, src_view, src_size, scratch, enhance.upscaler);
        self.encode_sharpen(enc, scratch, out, enhance);
        true
    }

    pub fn make_target(&self, label: &str, w: u32, h: u32) -> (Tex, Tex) {
        (
            Tex::storage(&self.device, &format!("{label}-scratch"), w, h, RGB_FORMAT),
            Tex::storage(&self.device, label, w, h, FINAL_FORMAT),
        )
    }
}

enum SourceSel {
    Slot(usize),
    Mid,
}

#[cfg(test)]
mod tests;
#[cfg(all(test, has_dlss))]
mod ngx_tests;
