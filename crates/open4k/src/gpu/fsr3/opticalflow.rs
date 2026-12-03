//! FSR 3 optical flow (the motion estimate frame interpolation uses
//! alongside the game motion vectors): host side of `ffx_opticalflow.cpp`.

use bytemuck::{Pod, Zeroable};

use super::exec::{Exec, Image, Res, Shader};
use super::{spd_setup, spv};

use wgpu::TextureFormat as F;

const LEVELS: usize = 7;
const HISTOGRAM_BINS: u32 = 256;
const HISTOGRAMS_PER_DIM: u32 = 3;
const HISTOGRAM_SHIFTS: u32 = 3;
pub(super) const BLOCK_SIZE: u32 = 8;

/// `cbOF`.
#[repr(C)]
#[derive(Clone, Copy, Default, Pod, Zeroable)]
struct Constants {
    input_luma_resolution: [i32; 2],
    pyramid_level: u32,
    pyramid_level_count: u32,
    frame_index: i32,
    backbuffer_transfer_function: u32,
    min_max_luminance: [f32; 2],
}

struct Shaders {
    prepare_luma: Shader,
    luminance_pyramid: Shader,
    scd_histogram: Shader,
    scd_divergence: Shader,
    search: Shader,
    filter: Shader,
    scale: Shader,
}

pub(super) struct OpticalFlow {
    sh: Shaders,
    display: (u32, u32),
    /// Luma pyramids of the current and previous frame (mip = level).
    input: [Image; 2],
    /// Per-level flow, ping-ponged.
    flow: [Vec<Image>; 2],
    histogram: Image,
    previous_histogram: Image,
    scd_temp: Image,
    /// Shared outputs read by frame interpolation.
    pub vector: Image,
    pub scd: Image,
    constants: Constants,
    resource_frame: u32,
    first: bool,
}

pub(super) fn flow_size(display: (u32, u32)) -> (u32, u32) {
    (display.0.div_ceil(BLOCK_SIZE), display.1.div_ceil(BLOCK_SIZE))
}

impl OpticalFlow {
    pub fn new(device: &wgpu::Device, display: (u32, u32)) -> anyhow::Result<Self> {
        let s = |name, bytes| Shader::load(device, name, bytes);
        let sh = Shaders {
            prepare_luma: s("of_prepare_luma", spv::OF_PREPARE_LUMA)?,
            luminance_pyramid: s("of_compute_luminance_pyramid", spv::OF_COMPUTE_LUMINANCE_PYRAMID)?,
            scd_histogram: s("of_generate_scd_histogram", spv::OF_GENERATE_SCD_HISTOGRAM)?,
            scd_divergence: s("of_compute_scd_divergence", spv::OF_COMPUTE_SCD_DIVERGENCE)?,
            search: s("of_compute_optical_flow_v5", spv::OF_COMPUTE_OPTICAL_FLOW_V5)?,
            filter: s("of_filter_optical_flow_v5", spv::OF_FILTER_OPTICAL_FLOW_V5)?,
            scale: s("of_scale_optical_flow_v5", spv::OF_SCALE_OPTICAL_FLOW_V5)?,
        };
        let mut sizes = vec![flow_size(display)];
        for i in 1..LEVELS {
            let (w, h) = sizes[i - 1];
            sizes.push((w.div_ceil(2), h.div_ceil(2)));
        }
        let flow = |n: usize| -> Vec<Image> {
            sizes.iter().enumerate().map(|(l, &sz)| Image::new(device, &format!("of flow {n} level {l}"), sz, F::Rg16Sint, 1)).collect()
        };
        let hist_w = HISTOGRAM_BINS * HISTOGRAMS_PER_DIM * HISTOGRAMS_PER_DIM;
        Ok(Self {
            sh,
            display,
            input: [
                Image::new(device, "of input 1", display, F::R8Uint, LEVELS as u32),
                Image::new(device, "of input 2", display, F::R8Uint, LEVELS as u32),
            ],
            flow: [flow(1), flow(2)],
            histogram: Image::new(device, "of scd histogram", (hist_w, 1), F::R32Uint, 1),
            previous_histogram: Image::new(device, "of scd previous histogram", (hist_w, 1), F::R32Float, 1),
            scd_temp: Image::new(device, "of scd temp", (3, 1), F::R32Uint, 1),
            vector: Image::new(device, "of vector", flow_size(display), F::Rg16Sint, 1),
            scd: Image::new(device, "of scd output", (3, 1), F::R32Uint, 1),
            constants: Constants { input_luma_resolution: [display.0 as i32, display.1 as i32], ..Default::default() },
            resource_frame: 0,
            first: true,
        })
    }

    /// Estimate flow between the previous call's `color` and this one.
    pub fn encode(&mut self, ex: &mut Exec, enc: &mut wgpu::CommandEncoder, color: &wgpu::TextureView, reset: bool) {
        let (w, h) = self.display;
        let reset = reset || self.first;
        self.first = false;
        self.constants.frame_index = if reset { 0 } else { self.constants.frame_index + 1 };
        if reset {
            let zero = [0u32; 4];
            ex.clear(enc, &self.scd_temp, zero);
            ex.clear(enc, &self.scd, zero);
            ex.clear(enc, &self.histogram, zero);
            ex.clear(enc, &self.previous_histogram, zero);
            ex.clear(enc, &self.input[0], zero);
            ex.clear(enc, &self.input[1], zero);
        }
        let odd = self.resource_frame & 1 == 1;
        let (a, b) = if odd { (1, 0) } else { (0, 1) };
        self.constants.pyramid_level = 0;
        self.constants.pyramid_level_count = LEVELS as u32;
        let cb = ex.constants(&self.constants);
        let input = &self.input[a];
        let table = [
            ("cbOF", Res::Cb(cb)),
            ("r_input_color", Res::View(color)),
            ("rw_optical_flow_input", Res::View(input.mip(0))),
            ("r_optical_flow_input", Res::View(input.mip(0))),
            ("rw_optical_flow_input_level_1", Res::View(input.mip(1))),
            ("rw_optical_flow_input_level_2", Res::View(input.mip(2))),
            ("rw_optical_flow_input_level_3", Res::View(input.mip(3))),
            ("rw_optical_flow_input_level_4", Res::View(input.mip(4))),
            ("rw_optical_flow_input_level_5", Res::View(input.mip(5))),
            ("rw_optical_flow_input_level_6", Res::View(input.mip(6))),
            ("rw_optical_flow_scd_histogram", Res::View(&self.histogram.view)),
            ("rw_optical_flow_scd_previous_histogram", Res::View(&self.previous_histogram.view)),
            ("rw_optical_flow_scd_temp", Res::View(&self.scd_temp.view)),
            ("rw_optical_flow_scd_output", Res::View(&self.scd.view)),
        ];
        let sh = &mut self.sh;
        ex.dispatch(enc, &mut sh.prepare_luma, &table, (w.div_ceil(2).div_ceil(16), h.div_ceil(2).div_ceil(16), 1));
        let (groups, ..) = spd_setup([0, 0, w, h], Some(4));
        ex.dispatch(enc, &mut sh.luminance_pyramid, &table, (groups[0], groups[1], 1));
        let strata = (w / 4) / HISTOGRAMS_PER_DIM;
        ex.dispatch(enc, &mut sh.scd_histogram, &table, (strata.div_ceil(32), 16, HISTOGRAMS_PER_DIM * HISTOGRAMS_PER_DIM));
        ex.dispatch(enc, &mut sh.scd_divergence, &table, (HISTOGRAMS_PER_DIM * HISTOGRAMS_PER_DIM, HISTOGRAM_SHIFTS, 1));

        for level in (0..LEVELS).rev() {
            let odd_level = level & 1 == 1;
            let (fa, fb) = if odd != odd_level { (1, 0) } else { (0, 1) };
            self.constants.pyramid_level = level as u32;
            let cb = ex.constants(&self.constants);
            let cur = Res::View(self.input[a].mip(level));
            let prev = Res::View(self.input[b].mip(level));
            let scd = Res::View(&self.scd.view);

            let lw = (w >> level).max(1);
            let lh = (h >> level).max(1);
            let search = [
                ("cbOF", Res::Cb(cb)),
                ("r_optical_flow_input", cur),
                ("r_optical_flow_previous_input", prev),
                ("rw_optical_flow", Res::View(&self.flow[fa][level].view)),
                ("rw_optical_flow_scd_output", scd),
            ];
            ex.dispatch(enc, &mut sh.search, &search, ((lw.div_ceil(4) * 16).div_ceil(64), lh.div_ceil(16), 1));

            let out = if level == 0 { &self.vector.view } else { &self.flow[fb][level].view };
            let filter = [("r_optical_flow_previous", Res::View(&self.flow[fa][level].view)), ("rw_optical_flow", Res::View(out))];
            let (fw, fh) = self.flow[0][level].size();
            ex.dispatch(enc, &mut sh.filter, &filter, (fw.div_ceil(16), fh.div_ceil(4), 1));

            if level > 0 {
                let scale = [
                    ("cbOF", Res::Cb(cb)),
                    ("r_optical_flow_input", cur),
                    ("r_optical_flow_previous_input", prev),
                    ("r_optical_flow", Res::View(&self.flow[fb][level].view)),
                    ("rw_optical_flow_next_level", Res::View(&self.flow[fb][level - 1].view)),
                    ("rw_optical_flow_scd_output", scd),
                ];
                let (nw, nh) = self.flow[0][level - 1].size();
                ex.dispatch(enc, &mut sh.scale, &scale, (nw.div_ceil(4), nh.div_ceil(4), 1));
            }
        }
        self.resource_frame = self.resource_frame.wrapping_add(1);
    }
}
