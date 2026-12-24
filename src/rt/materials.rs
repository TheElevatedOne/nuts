//! What the surfaces that rays hit look like: colors, taken from the engine's materials.

use std::collections::HashMap;

use windows::Win32::Graphics::{Direct3D11::*, Direct3D12::*};

use super::level::Reader;
use crate::gfx::gpu::Gpu;
use crate::uobject::Object;

/// `EBlendMode`.
const BLEND_MASKED: u8 = 1;
const MATERIALS: usize = 4096;
/// Pictures with holes on flat shapes: plants, and asteroids far away. Other materials are "masked" too, but have no holes. Rays can't
/// see the holes, so they pass through all of it.
const HOLES: [&str; 3] = ["M_Plants_", "M_DeadTree", "M_AsteroidsFake"];

/// As the shaders read it.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Entry {
    pub color: [f32; 3],
    pub roughness: f32,
    pub glow: [f32; 3],
    pub metal: f32,
}

struct Material {
    solid: bool,
    two_sided: bool,
}

unsafe fn has_holes(material: Object) -> bool {
    // SAFETY: the caller's.
    let name = unsafe { material.name() };
    HOLES.iter().any(|start| name.starts_with(start))
}

#[derive(Default)]
pub struct Materials {
    known: HashMap<usize, u32>,
    list: Vec<Material>,
    entries: Vec<Entry>,
    reader: Reader,
    buffer: Option<ID3D12Resource>,
    /// Sums that the shaders make of what materials look like in the picture.
    sums: Option<(ID3D12Resource, u32)>,
    changed: bool,
}

impl Materials {
    pub fn reset(&mut self, gpu: &mut Gpu) {
        self.known.clear();
        self.list.clear();
        self.entries.clear();
        if let Some(buffer) = self.buffer.take() {
            gpu.retire(buffer);
        }
        if let Some((sums, view)) = self.sums.take() {
            gpu.retire(sums);
            gpu.retire_descriptor(view);
        }
    }

    /// The number of a `UMaterialInterface`, which must be in use in the scene.
    pub fn index(&mut self, material: usize) -> u32 {
        if let Some(index) = self.known.get(&material) {
            return *index;
        }
        // SAFETY: render thread; a primitive in the scene uses the material.
        let (blend, two_sided) = unsafe { self.modes(Object(material)) };
        // SAFETY: as above.
        let holes = blend == BLEND_MASKED && unsafe { has_holes(Object(material)) };
        let index = self.list.len() as u32;
        self.list.push(Material { solid: blend <= BLEND_MASKED && !holes, two_sided });
        self.entries.push(Entry { color: [0.35; 3], roughness: 0.6, glow: [0.0; 3], metal: 0.0 });
        self.known.insert(material, index);
        self.changed = true;
        index
    }

    pub fn is_solid(&self, index: u32) -> bool {
        self.list.get(index as usize).is_none_or(|m| m.solid)
    }

    pub fn is_two_sided(&self, index: u32) -> bool {
        self.list.get(index as usize).is_some_and(|m| m.two_sided)
    }

    /// Blend mode, and whether the back of its triangles is drawn, through the chain of instances.
    unsafe fn modes(&mut self, material: Object) -> (u8, bool) {
        unsafe {
            let mut at = material;
            let (mut blend, mut two_sided) = (None, None);
            for _ in 0..16 {
                if at.is_null() {
                    break;
                }
                if at.is_a("Material") {
                    let own = self.reader.value::<u8>(at, "BlendMode").unwrap_or(0);
                    let sides = self.reader.flag(at, "TwoSided").unwrap_or(false);
                    return (blend.unwrap_or(own), two_sided.unwrap_or(sides));
                }
                if blend.is_none() && self.reader.flag_in(at, "BasePropertyOverrides", "bOverride_BlendMode") == Some(true) {
                    blend = self.reader.value_in::<u8>(at, "BasePropertyOverrides", "BlendMode");
                }
                if two_sided.is_none() && self.reader.flag_in(at, "BasePropertyOverrides", "bOverride_TwoSided") == Some(true) {
                    two_sided = self.reader.flag_in(at, "BasePropertyOverrides", "TwoSided");
                }
                at = Object(self.reader.value::<usize>(at, "Parent").unwrap_or(0));
            }
            (blend.unwrap_or(0), two_sided.unwrap_or(false))
        }
    }

    /// Sends new materials to the graphics card.
    pub fn update(&mut self, gpu: &mut Gpu, _device: &ID3D11Device5, _context: &ID3D11DeviceContext4) -> Result<(), String> {
        if self.sums.is_none() {
            // New memory is empty.
            let sums = gpu.buffer((MATERIALS * 32) as u64, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON)?;
            let view = gpu.raw_uav(&sums, (MATERIALS * 32) as u32);
            self.sums = Some((sums, view));
        }
        let size = (MATERIALS * size_of::<Entry>()) as u64;
        if self.buffer.is_none() {
            self.buffer = Some(gpu.buffer(size, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COMMON)?);
            self.changed = true;
        }
        if !self.changed || self.entries.is_empty() {
            return Ok(());
        }
        let buffer = self.buffer.clone().ok_or("no buffer for materials")?;
        let count = self.entries.len().min(MATERIALS);
        let Some(upload) = gpu.upload((count * size_of::<Entry>()) as u64, 16) else { return Ok(()) };
        upload.write(0, &self.entries[..count]);
        // SAFETY: inside both buffers.
        unsafe { gpu.list.CopyBufferRegion(&buffer, 0, &upload.resource, upload.offset, (count * size_of::<Entry>()) as u64) };
        gpu.transition(&buffer, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
        self.changed = false;
        Ok(())
    }

    pub fn learned(&self) -> u32 {
        self.sums.as_ref().map_or(u32::MAX, |(_, view)| *view)
    }

    pub fn address(&self) -> u64 {
        // SAFETY: a live buffer.
        self.buffer.as_ref().map_or(0, |b| unsafe { b.GetGPUVirtualAddress() })
    }
}
