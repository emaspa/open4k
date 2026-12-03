//! A small FidelityFX-style backend on wgpu: passes are SPIR-V passthrough
//! modules, resources are bound by their HLSL names, and the bind group
//! layout of each pass is derived from the formats actually bound to it.

use std::borrow::Cow;
use std::collections::HashMap;

use super::reflect::{self, Kind, Reflection, Scalar};

pub(super) const USAGE: wgpu::TextureUsages = wgpu::TextureUsages::STORAGE_BINDING
    .union(wgpu::TextureUsages::TEXTURE_BINDING)
    .union(wgpu::TextureUsages::COPY_SRC)
    .union(wgpu::TextureUsages::COPY_DST);

/// An internal texture with one view per mip (storage bindings need
/// single-mip views) plus a view of the whole chain for sampling.
pub(super) struct Image {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub mips: Vec<wgpu::TextureView>,
}

impl Image {
    pub fn new(device: &wgpu::Device, label: &str, (w, h): (u32, u32), format: wgpu::TextureFormat, mips: u32) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d { width: w.max(1), height: h.max(1), depth_or_array_layers: 1 },
            mip_level_count: mips.max(1),
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: USAGE,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        let mips = (0..mips.max(1))
            .map(|m| {
                texture.create_view(&wgpu::TextureViewDescriptor {
                    base_mip_level: m,
                    mip_level_count: Some(1),
                    ..Default::default()
                })
            })
            .collect();
        Self { texture, view, mips }
    }

    /// Storage view of mip `m`, clamped to the last mip like the FFX
    /// backends do for pyramids with fewer levels than bindings.
    pub fn mip(&self, m: usize) -> &wgpu::TextureView {
        &self.mips[m.min(self.mips.len() - 1)]
    }

    pub fn size(&self) -> (u32, u32) {
        (self.texture.width(), self.texture.height())
    }
}

/// Number of mips in a full chain for this size.
pub(super) fn mip_count(w: u32, h: u32) -> u32 {
    32 - w.max(h).max(1).leading_zeros()
}

/// Constants staged for this encode: offset and size in the uniform arena.
#[derive(Clone, Copy)]
pub(super) struct Cb {
    offset: u64,
    size: u64,
}

#[derive(Clone, Copy)]
pub(super) enum Res<'a> {
    View(&'a wgpu::TextureView),
    Buffer(&'a wgpu::Buffer),
    Cb(Cb),
}

/// Whole-texture binding of an internal image.
pub(super) fn v(i: &Image) -> Res<'_> {
    Res::View(&i.view)
}

pub(super) struct Shader {
    name: &'static str,
    module: wgpu::ShaderModule,
    refl: Reflection,
    pipelines: HashMap<Vec<wgpu::BindGroupLayoutEntry>, (wgpu::BindGroupLayout, wgpu::ComputePipeline)>,
}

impl Shader {
    pub fn load(device: &wgpu::Device, name: &'static str, bytes: &[u8]) -> anyhow::Result<Self> {
        let mut words = reflect::words(bytes);
        let mut refl = reflect::reflect(&words).map_err(|e| anyhow::anyhow!("{name}: {e}"))?;
        reflect::compact(&mut words, &mut refl);
        // SAFETY: the SPIR-V was produced by dxc from the vendored FidelityFX
        // sources and validated by spirv-val in the dxc pipeline; bindings are
        // matched to explicit layouts derived from that same module.
        let module = unsafe {
            device.create_shader_module_passthrough(wgpu::ShaderModuleDescriptorPassthrough {
                label: Some(name),
                entry_points: Cow::Owned(vec![wgpu::PassthroughShaderEntryPoint {
                    name: Cow::Borrowed("CS"),
                    workgroup_size: (refl.local_size[0], refl.local_size[1], refl.local_size[2]),
                }]),
                spirv: Some(Cow::Owned(words)),
                ..Default::default()
            })
        };
        Ok(Self { name, module, refl, pipelines: HashMap::new() })
    }

    pub fn local_size(&self) -> [u32; 3] {
        self.refl.local_size
    }

    #[cfg(test)]
    pub fn reflection(&self) -> &Reflection {
        &self.refl
    }
}

const ARENA: u64 = 128 * 1024;
const ALIGN: usize = 256;

pub(super) struct Exec {
    device: wgpu::Device,
    arena: wgpu::Buffer,
    staged: Vec<u8>,
    point: wgpu::Sampler,
    linear: wgpu::Sampler,
    clears: HashMap<wgpu::TextureFormat, (wgpu::BindGroupLayout, wgpu::ComputePipeline)>,
}

impl Exec {
    pub fn new(device: &wgpu::Device) -> Self {
        let sampler = |filter| {
            device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some("fsr3 sampler"),
                mag_filter: filter,
                min_filter: filter,
                mipmap_filter: match filter {
                    wgpu::FilterMode::Linear => wgpu::MipmapFilterMode::Linear,
                    wgpu::FilterMode::Nearest => wgpu::MipmapFilterMode::Nearest,
                },
                ..Default::default()
            })
        };
        Self {
            device: device.clone(),
            arena: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("fsr3 constants"),
                size: ARENA,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            staged: Vec::new(),
            point: sampler(wgpu::FilterMode::Nearest),
            linear: sampler(wgpu::FilterMode::Linear),
            clears: HashMap::new(),
        }
    }

    /// Stage a constant block for this encode.
    pub fn constants<T: bytemuck::Pod>(&mut self, v: &T) -> Cb {
        let bytes = bytemuck::bytes_of(v);
        let offset = self.staged.len();
        assert!((offset + bytes.len()) as u64 <= ARENA, "fsr3: constant arena full");
        self.staged.extend_from_slice(bytes);
        self.staged.resize(self.staged.len().next_multiple_of(ALIGN), 0);
        Cb { offset: offset as u64, size: bytes.len().next_multiple_of(16) as u64 }
    }

    /// Upload the constants staged since the last flush. Must be called once
    /// at the end of each encode; the commands must be submitted before the
    /// same context encodes again.
    pub fn flush(&mut self, queue: &wgpu::Queue) {
        if !self.staged.is_empty() {
            queue.write_buffer(&self.arena, 0, &self.staged);
            self.staged.clear();
        }
    }

    fn entry(&self, b: &reflect::Binding, res: Res<'_>, shader: &str) -> wgpu::BindGroupLayoutEntry {
        let ty = match (b.kind, res) {
            (Kind::Uniform { .. }, Res::Cb(_)) => {
                wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None }
            }
            (Kind::StorageBuffer { read_only }, Res::Buffer(_)) => wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Storage { read_only },
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            (Kind::Sampler, _) => wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            (Kind::Texture(scalar), Res::View(v)) => {
                let format = v.texture().format();
                let sample_type = match scalar {
                    Scalar::Float => match format.sample_type(None, Some(self.device.features())) {
                        Some(t @ wgpu::TextureSampleType::Float { .. }) => t,
                        _ => panic!("fsr3 {shader}: {} expects a float texture, got {format:?}", b.name),
                    },
                    Scalar::Uint => wgpu::TextureSampleType::Uint,
                    Scalar::Sint => wgpu::TextureSampleType::Sint,
                };
                wgpu::BindingType::Texture { sample_type, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false }
            }
            (Kind::Storage(_), Res::View(v)) => wgpu::BindingType::StorageTexture {
                access: wgpu::StorageTextureAccess::ReadWrite,
                format: v.texture().format(),
                view_dimension: wgpu::TextureViewDimension::D2,
            },
            (k, _) => panic!("fsr3 {shader}: resource bound to {} does not match {k:?}", b.name),
        };
        wgpu::BindGroupLayoutEntry { binding: b.binding, visibility: wgpu::ShaderStages::COMPUTE, ty, count: None }
    }

    /// Dispatch `shader` with `groups` workgroups. Every resource the pass
    /// uses is looked up by name in `table`; samplers are bound automatically.
    pub fn dispatch(&mut self, enc: &mut wgpu::CommandEncoder, shader: &mut Shader, table: &[(&str, Res<'_>)], groups: (u32, u32, u32)) {
        if groups.0 == 0 || groups.1 == 0 || groups.2 == 0 {
            return;
        }
        let mut resolved = Vec::with_capacity(shader.refl.bindings.len());
        for b in &shader.refl.bindings {
            let res = if b.kind == Kind::Sampler {
                Res::Cb(Cb { offset: 0, size: 0 }) // placeholder, samplers resolve below
            } else {
                match table.iter().find(|(n, _)| *n == b.name) {
                    Some((_, r)) => *r,
                    None => panic!("fsr3 {}: nothing bound to {}", shader.name, b.name),
                }
            };
            resolved.push(res);
        }
        let key: Vec<wgpu::BindGroupLayoutEntry> =
            shader.refl.bindings.iter().zip(&resolved).map(|(b, r)| self.entry(b, *r, shader.name)).collect();
        let device = &self.device;
        let (layout, pipeline) = shader.pipelines.entry(key.clone()).or_insert_with(|| {
            let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some(shader.name), entries: &key });
            let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(shader.name),
                bind_group_layouts: &[Some(&bgl)],
                immediate_size: 0,
            });
            let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(shader.name),
                layout: Some(&pl),
                module: &shader.module,
                entry_point: Some("CS"),
                compilation_options: Default::default(),
                cache: None,
            });
            (bgl, pipeline)
        });
        let entries: Vec<wgpu::BindGroupEntry> = shader
            .refl
            .bindings
            .iter()
            .zip(&resolved)
            .map(|(b, r)| {
                let resource = match (b.kind, r) {
                    (Kind::Sampler, _) => wgpu::BindingResource::Sampler(if b.name.contains("Linear") { &self.linear } else { &self.point }),
                    (_, Res::View(v)) => wgpu::BindingResource::TextureView(v),
                    (_, Res::Buffer(buf)) => buf.as_entire_binding(),
                    (_, Res::Cb(cb)) => wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &self.arena,
                        offset: cb.offset,
                        size: wgpu::BufferSize::new(cb.size),
                    }),
                };
                wgpu::BindGroupEntry { binding: b.binding, resource }
            })
            .collect();
        let bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor { label: Some(shader.name), layout, entries: &entries });
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some(shader.name), timestamp_writes: None });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &bg, &[]);
        pass.dispatch_workgroups(groups.0, groups.1, groups.2);
    }

    /// Fill every mip of `img` with `bits`, the raw 32-bit pattern of each
    /// channel (FFX clears integer images with float bit patterns too).
    pub fn clear(&mut self, enc: &mut wgpu::CommandEncoder, img: &Image, bits: [u32; 4]) {
        let (w, h) = img.size();
        for (m, view) in img.mips.iter().enumerate() {
            self.clear_view(enc, view, ((w >> m).max(1), (h >> m).max(1)), bits);
        }
    }

    pub fn clear_view(&mut self, enc: &mut wgpu::CommandEncoder, view: &wgpu::TextureView, size: (u32, u32), bits: [u32; 4]) {
        let format = view.texture().format();
        let cb = self.constants(&bits);
        let device = &self.device;
        let (layout, pipeline) = self.clears.entry(format).or_insert_with(|| clear_pipeline(device, format));
        let bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("fsr3 clear"),
            layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(view) },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &self.arena,
                        offset: cb.offset,
                        size: wgpu::BufferSize::new(16),
                    }),
                },
            ],
        });
        let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some("fsr3 clear"), timestamp_writes: None });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &bg, &[]);
        pass.dispatch_workgroups(size.0.div_ceil(8), size.1.div_ceil(8), 1);
    }
}

fn wgsl_format(format: wgpu::TextureFormat) -> (&'static str, &'static str) {
    use wgpu::TextureFormat as F;
    match format {
        F::R8Unorm => ("r8unorm", "f32"),
        F::Rg8Unorm => ("rg8unorm", "f32"),
        F::Rgba8Unorm => ("rgba8unorm", "f32"),
        F::R8Uint => ("r8uint", "u32"),
        F::R16Float => ("r16float", "f32"),
        F::Rg16Float => ("rg16float", "f32"),
        F::Rgba16Float => ("rgba16float", "f32"),
        F::R32Float => ("r32float", "f32"),
        F::Rg32Float => ("rg32float", "f32"),
        F::Rgba32Float => ("rgba32float", "f32"),
        F::R32Uint => ("r32uint", "u32"),
        F::Rg16Sint => ("rg16sint", "i32"),
        F::R16Snorm => ("r16snorm", "f32"),
        f => panic!("fsr3: no clear shader for {f:?}"),
    }
}

fn clear_pipeline(device: &wgpu::Device, format: wgpu::TextureFormat) -> (wgpu::BindGroupLayout, wgpu::ComputePipeline) {
    let (fmt, scalar) = wgsl_format(format);
    let src = format!(
        "@group(0) @binding(0) var dst: texture_storage_2d<{fmt}, write>;\n\
         @group(0) @binding(1) var<uniform> bits: vec4<u32>;\n\
         @compute @workgroup_size(8, 8)\n\
         fn main(@builtin(global_invocation_id) id: vec3<u32>) {{\n\
           let d = textureDimensions(dst);\n\
           if (id.x >= d.x || id.y >= d.y) {{ return; }}\n\
           textureStore(dst, id.xy, bitcast<vec4<{scalar}>>(bits));\n\
         }}\n"
    );
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("fsr3 clear"),
        source: wgpu::ShaderSource::Wgsl(src.into()),
    });
    let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("fsr3 clear"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::StorageTexture {
                    access: wgpu::StorageTextureAccess::WriteOnly,
                    format,
                    view_dimension: wgpu::TextureViewDimension::D2,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                count: None,
            },
        ],
    });
    let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("fsr3 clear"),
        bind_group_layouts: &[Some(&bgl)],
        immediate_size: 0,
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("fsr3 clear"),
        layout: Some(&pl),
        module: &module,
        entry_point: Some("main"),
        compilation_options: Default::default(),
        cache: None,
    });
    (bgl, pipeline)
}
