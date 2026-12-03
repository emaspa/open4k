//! Asynchronous GPU → CPU texture readback with a small buffer ring.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use super::Tex;

const FREE: u8 = 0;
const COPIED: u8 = 1;
const MAPPING: u8 = 2;
const READY: u8 = 3;
const FAILED: u8 = 4;

struct Slot<T> {
    buffer: wgpu::Buffer,
    state: Arc<AtomicU8>,
    tag: Option<T>,
    order: u64,
}

pub struct Readback<T> {
    slots: Vec<Slot<T>>,
    pub width: u32,
    pub height: u32,
    padded_bpr: u32,
    next_order: u64,
}

/// A tightly packed RGBA8 image read back from the GPU.
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl<T> Readback<T> {
    pub fn new(device: &wgpu::Device, width: u32, height: u32, count: usize) -> Self {
        let padded_bpr = (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let slots = (0..count)
            .map(|i| Slot {
                buffer: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(&format!("readback{i}")),
                    size: (padded_bpr * height) as u64,
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                }),
                state: Arc::new(AtomicU8::new(FREE)),
                tag: None,
                order: 0,
            })
            .collect();
        Self { slots, width, height, padded_bpr, next_order: 0 }
    }

    pub fn matches(&self, w: u32, h: u32) -> bool {
        self.width == w && self.height == h
    }

    pub fn in_flight(&self) -> usize {
        self.slots.iter().filter(|s| s.state.load(Ordering::Acquire) != FREE).count()
    }

    /// Record a copy of `tex` (RGBA8, same size). Returns false when every
    /// buffer is busy (the caller should drop the frame).
    pub fn enqueue(&mut self, enc: &mut wgpu::CommandEncoder, tex: &Tex, tag: T) -> bool {
        let Some(slot) = self.slots.iter_mut().find(|s| s.state.load(Ordering::Acquire) == FREE) else {
            return false;
        };
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &tex.texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &slot.buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(self.padded_bpr),
                    rows_per_image: Some(self.height),
                },
            },
            wgpu::Extent3d { width: self.width, height: self.height, depth_or_array_layers: 1 },
        );
        slot.state.store(COPIED, Ordering::Release);
        slot.tag = Some(tag);
        slot.order = self.next_order;
        self.next_order += 1;
        true
    }

    /// Start mapping buffers whose copies have been submitted.
    pub fn after_submit(&mut self) {
        for slot in &mut self.slots {
            if slot.state.load(Ordering::Acquire) == COPIED {
                slot.state.store(MAPPING, Ordering::Release);
                let state = slot.state.clone();
                slot.buffer.slice(..).map_async(wgpu::MapMode::Read, move |r| {
                    state.store(if r.is_ok() { READY } else { FAILED }, Ordering::Release);
                });
            }
        }
    }

    /// Collect finished readbacks in submission order.
    pub fn collect(&mut self, device: &wgpu::Device, wait: bool) -> Vec<(T, Image)> {
        let _ = device.poll(if wait { wgpu::PollType::wait_indefinitely() } else { wgpu::PollType::Poll });
        let mut ready: Vec<usize> = (0..self.slots.len())
            .filter(|&i| matches!(self.slots[i].state.load(Ordering::Acquire), READY | FAILED))
            .collect();
        ready.sort_by_key(|&i| self.slots[i].order);
        let mut out = Vec::new();
        for i in ready {
            let slot = &mut self.slots[i];
            let ok = slot.state.load(Ordering::Acquire) == READY;
            let tag = slot.tag.take();
            if ok {
                let rgba = {
                    let Ok(view) = slot.buffer.slice(..).get_mapped_range() else {
                    slot.state.store(FREE, Ordering::Release);
                    continue;
                };
                    let row = (self.width * 4) as usize;
                    let mut rgba = Vec::with_capacity(row * self.height as usize);
                    for y in 0..self.height as usize {
                        let start = y * self.padded_bpr as usize;
                        rgba.extend_from_slice(&view[start..start + row]);
                    }
                    rgba
                };
                slot.buffer.unmap();
                if let Some(tag) = tag {
                    out.push((tag, Image { width: self.width, height: self.height, rgba }));
                }
            }
            slot.state.store(FREE, Ordering::Release);
        }
        out
    }
}
