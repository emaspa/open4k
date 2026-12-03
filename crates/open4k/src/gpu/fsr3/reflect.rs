//! Just enough SPIR-V reflection to bind the FSR 3 passes by name.
//!
//! dxc keeps HLSL variable names as `OpName`, so each pass's resources can be
//! looked up the way the FidelityFX backends do it (by name), and the bind
//! group layout built from what is actually bound.

use anyhow::{Result, bail};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scalar {
    Float,
    Uint,
    Sint,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Uniform { size: u32 },
    Sampler,
    /// Sampled texture (SRV).
    Texture(Scalar),
    /// Storage image (UAV).
    Storage(Scalar),
    StorageBuffer { read_only: bool },
}

#[derive(Clone, Debug)]
pub struct Binding {
    pub name: String,
    /// Binding number in the module (after [`compact`], 0..n in order).
    pub binding: u32,
    pub kind: Kind,
    /// Word index of the `Binding` decoration's operand.
    operand: usize,
}

#[derive(Clone, Debug)]
pub struct Reflection {
    pub bindings: Vec<Binding>,
    pub local_size: [u32; 3],
}

const OP_NAME: u32 = 5;
const OP_EXECUTION_MODE: u32 = 16;
const OP_TYPE_INT: u32 = 21;
const OP_TYPE_FLOAT: u32 = 22;
const OP_TYPE_VECTOR: u32 = 23;
const OP_TYPE_IMAGE: u32 = 25;
const OP_TYPE_SAMPLER: u32 = 26;
const OP_TYPE_STRUCT: u32 = 30;
const OP_TYPE_POINTER: u32 = 32;
const OP_VARIABLE: u32 = 59;
const OP_DECORATE: u32 = 71;
const OP_MEMBER_DECORATE: u32 = 72;

const DEC_BLOCK: u32 = 2;
const DEC_BUFFER_BLOCK: u32 = 3;
const DEC_NON_WRITABLE: u32 = 24;
const DEC_BINDING: u32 = 33;
const DEC_DESCRIPTOR_SET: u32 = 34;
const DEC_OFFSET: u32 = 35;

const SC_UNIFORM_CONSTANT: u32 = 0;
const SC_UNIFORM: u32 = 2;
const SC_STORAGE_BUFFER: u32 = 12;

#[derive(Clone, Copy)]
enum Ty {
    Int(bool),
    Float,
    Vector(u32),
    Image { sampled_type: u32, sampled: u32 },
    Sampler,
    Struct,
    Pointer { class: u32, pointee: u32 },
}

fn string(words: &[u32]) -> String {
    let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).take_while(|&b| b != 0).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

pub fn reflect(spirv: &[u32]) -> Result<Reflection> {
    use std::collections::HashMap;
    if spirv.len() < 5 || spirv[0] != 0x0723_0203 {
        bail!("not SPIR-V");
    }
    let mut names: HashMap<u32, String> = HashMap::new();
    let mut binding: HashMap<u32, (u32, usize)> = HashMap::new();
    let mut set: HashMap<u32, u32> = HashMap::new();
    let mut block: HashMap<u32, u32> = HashMap::new(); // struct -> Block/BufferBlock
    let mut non_writable: HashMap<u32, bool> = HashMap::new(); // struct or variable
    let mut member_offset_max: HashMap<u32, u32> = HashMap::new();
    let mut types: HashMap<u32, Ty> = HashMap::new();
    let mut vars: Vec<(u32, u32, u32)> = Vec::new(); // (id, pointer type, storage class)
    let mut local_size = [1, 1, 1];

    let mut i = 5;
    while i < spirv.len() {
        let count = (spirv[i] >> 16) as usize;
        let op = spirv[i] & 0xffff;
        if count == 0 || i + count > spirv.len() {
            bail!("truncated SPIR-V");
        }
        let w = &spirv[i + 1..i + count];
        match op {
            OP_NAME => {
                names.insert(w[0], string(&w[1..]));
            }
            OP_EXECUTION_MODE if w[1] == 17 => local_size = [w[2], w[3], w[4]],
            OP_DECORATE => match w[1] {
                DEC_BINDING => {
                    binding.insert(w[0], (w[2], i + 3));
                }
                DEC_DESCRIPTOR_SET => {
                    set.insert(w[0], w[2]);
                }
                DEC_BLOCK | DEC_BUFFER_BLOCK => {
                    block.insert(w[0], w[1]);
                }
                DEC_NON_WRITABLE => {
                    non_writable.insert(w[0], true);
                }
                _ => {}
            },
            OP_MEMBER_DECORATE => match w[2] {
                DEC_NON_WRITABLE => {
                    non_writable.entry(w[0]).or_insert(true);
                }
                DEC_OFFSET => {
                    let m = member_offset_max.entry(w[0]).or_insert(0);
                    *m = (*m).max(w[3]);
                }
                _ => {}
            },
            OP_TYPE_INT => {
                types.insert(w[0], Ty::Int(w[2] != 0));
            }
            OP_TYPE_FLOAT => {
                types.insert(w[0], Ty::Float);
            }
            OP_TYPE_VECTOR => {
                types.insert(w[0], Ty::Vector(w[1]));
            }
            OP_TYPE_IMAGE => {
                types.insert(w[0], Ty::Image { sampled_type: w[1], sampled: w[6] });
            }
            OP_TYPE_SAMPLER => {
                types.insert(w[0], Ty::Sampler);
            }
            OP_TYPE_STRUCT => {
                types.insert(w[0], Ty::Struct);
            }
            OP_TYPE_POINTER => {
                types.insert(w[0], Ty::Pointer { class: w[1], pointee: w[2] });
            }
            OP_VARIABLE => vars.push((w[1], w[0], w[2])),
            _ => {}
        }
        i += count;
    }

    let scalar_of = |mut id: u32| -> Result<Scalar> {
        loop {
            match types.get(&id) {
                Some(Ty::Vector(c)) => id = *c,
                Some(Ty::Float) => return Ok(Scalar::Float),
                Some(Ty::Int(true)) => return Ok(Scalar::Sint),
                Some(Ty::Int(false)) => return Ok(Scalar::Uint),
                _ => bail!("unknown image component type"),
            }
        }
    };

    let mut bindings = Vec::new();
    for (id, ptr, class) in vars {
        if !matches!(class, SC_UNIFORM_CONSTANT | SC_UNIFORM | SC_STORAGE_BUFFER) {
            continue;
        }
        let Some(&(b, operand)) = binding.get(&id) else { continue };
        if set.get(&id).copied().unwrap_or(0) != 0 {
            bail!("binding {b} is not in descriptor set 0");
        }
        let Some(Ty::Pointer { pointee, .. }) = types.get(&ptr).copied() else { bail!("variable {id} is not a pointer") };
        let name = names.get(&id).cloned().unwrap_or_else(|| format!("binding{b}"));
        let kind = match types.get(&pointee).copied() {
            Some(Ty::Image { sampled_type, sampled: 1 }) => Kind::Texture(scalar_of(sampled_type)?),
            Some(Ty::Image { sampled_type, sampled: 2 }) => Kind::Storage(scalar_of(sampled_type)?),
            Some(Ty::Sampler) => Kind::Sampler,
            Some(Ty::Struct) => {
                let buffer_block = block.get(&pointee) == Some(&DEC_BUFFER_BLOCK) || class == SC_STORAGE_BUFFER;
                if buffer_block {
                    let read_only = non_writable.contains_key(&id) || non_writable.contains_key(&pointee);
                    Kind::StorageBuffer { read_only }
                } else {
                    // Size of the last member is unknown here; offset + 16 bounds it.
                    Kind::Uniform { size: member_offset_max.get(&pointee).copied().unwrap_or(0) + 16 }
                }
            }
            _ => bail!("unsupported resource type for {name}"),
        };
        bindings.push(Binding { name, binding: b, kind, operand });
    }
    bindings.sort_by_key(|b| b.binding);
    Ok(Reflection { bindings, local_size })
}

/// Renumber the bindings 0..n in their original order, in the module and in
/// `refl`. wgpu-hal's Vulkan backend packs each bind group layout's entries
/// into consecutive Vulkan bindings (and patches naga-generated SPIR-V to
/// match); passthrough SPIR-V isn't patched, so it must already use the
/// packed numbers. Using them as the wgpu binding numbers too keeps both
/// sides identical whatever the packing does.
pub fn compact(spirv: &mut [u32], refl: &mut Reflection) {
    for (slot, b) in refl.bindings.iter_mut().enumerate() {
        spirv[b.operand] = slot as u32;
        b.binding = slot as u32;
    }
}

pub fn words(bytes: &[u8]) -> Vec<u32> {
    bytes.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}
