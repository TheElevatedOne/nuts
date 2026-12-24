//! The level on the ray tracing device: a bottom level acceleration structure per mesh, one top level structure per frame.
//!
//! Shapes come from the engine's own vertex buffers. They are copied once through memory the CPU can read, a few frames after
//! a mesh is first seen, so nothing waits. Everything belongs to one `FScene`; when the level changes, it all goes.

use std::collections::{HashMap, HashSet};

use windows::{
    Win32::Graphics::{
        Direct3D11::*,
        Direct3D12::*,
        Dxgi::Common::*,
    },
    core::Interface,
};

use super::level::{self, Arrays, Landscape, Mesh, Part, Reader, Shape, Sides, Spline};
use crate::{
    engine::Frame,
    gfx::gpu::{Gpu, text},
    log,
};

const GEOMETRY_SIZE: u64 = 160 << 20;
const STRUCTURES_SIZE: u64 = 64 << 20;
const SCRATCH_SIZE: u64 = 48 << 20;
/// How much of a frame's upload memory shapes may take.
const UPLOAD_PER_FRAME: u64 = 24 << 20;
const MAX_INSTANCES: usize = 16384;
/// Triangles whose structures are built in one frame.
const TRIANGLES_PER_FRAME: usize = 700_000;
const NONE: u32 = u32::MAX;

/// Who a ray can see: the bits of an instance's mask.
pub const MASK_SHADOW: u32 = 1;
pub const MASK_VISIBLE: u32 = 2;
pub const MASK_BALL: u32 = 4;
/// Only for the check against the engine's picture.
const MASK_SKY: u32 = 8;

/// A shape in the geometry buffer, with its structure.
struct Built {
    address: u64,
    vertices: u32,
    indices: u32,
    wide: bool,
    sections: Vec<(u32, u32)>,
}

/// Positions and indices on the CPU.
struct Data {
    positions: Vec<[f32; 3]>,
    indices: Vec<u32>,
    sections: Vec<(u32, u32)>,
}

impl Data {
    /// A copy in which the sections with a bit in `hidden` have no triangles.
    fn without(&self, hidden: u32) -> Data {
        let mut sections = self.sections.clone();
        for (i, section) in sections.iter_mut().enumerate().take(32) {
            if hidden >> i & 1 != 0 {
                section.1 = 0;
            }
        }
        Data { positions: self.positions.clone(), indices: self.indices.clone(), sections }
    }
}

enum State {
    Wanted,
    /// Being copied: which batch, and where in it.
    Copying { batch: u64, at: usize, vertices: usize, index_at: usize, indices: usize, index_size: usize, sections: Vec<(u32, u32)> },
    Ready(Data),
    Failed,
}

struct Batch {
    id: u64,
    buffer: ID3D11Buffer,
}

/// The heights of landscape components, side by side in one texture that the CPU can read.
struct Heights {
    texture: ID3D11Texture2D,
    cell: usize,
    columns: usize,
    /// Record and the component's size in quads.
    components: Vec<(u32, Landscape)>,
}

/// A mesh without some of its sections: what the engine keeps of it, and a bit for each section that rays pass through.
type Shown = (usize, u32);

enum Body {
    Mesh { shown: Shown },
    Spline { shown: Shown, spline: Spline, built: u32 },
    Instanced { shown: Shown, transforms: Vec<[[f32; 4]; 4]> },
    Landscape { built: u32, asked: bool, landscape: Landscape },
    Ball { center: [f32; 3], extent: [f32; 3] },
}

struct Record {
    body: Body,
    materials: Vec<u32>,
    mask: u32,
    /// `D3D12_RAYTRACING_INSTANCE_FLAGS`.
    flags: u32,
}

/// One entry per section of each instance, as the shaders read it.
#[repr(C)]
#[derive(Clone, Copy)]
struct Surface {
    vertices: u32,
    /// In bytes, at the section's first triangle.
    indices: u32,
    /// Bit 0: 32-bit indices.
    flags: u32,
    material: u32,
}

pub struct Scene {
    /// Development only: rays of the check see the sky's dome.
    pub with_sky: bool,
    key: usize,
    arrays_at: Option<usize>,
    reader: Reader,
    infos: Vec<usize>,
    proxies: Vec<usize>,
    /// Per primitive: index into `records`, or NONE.
    rows: Vec<u32>,
    known: HashMap<(usize, usize), u32>,
    records: Vec<Record>,
    free_records: Vec<u32>,
    meshes: HashMap<usize, State>,
    built_meshes: HashMap<Shown, u32>,
    /// What of which mesh rays need.
    wanted: HashSet<Shown>,
    built: Vec<Built>,
    ball: u32,
    ball_at: Option<BallAt>,
    batches: Vec<Batch>,
    next_batch: u64,
    heights: Vec<Heights>,
    geometry: Option<ID3D12Resource>,
    geometry_used: u64,
    structures: Vec<(ID3D12Resource, u64)>,
    scratch: Option<ID3D12Resource>,
    scratch_used: u64,
    top: Option<ID3D12Resource>,
    /// Indices of a landscape component, by its size in quads.
    grids: HashMap<usize, (u32, u32)>,
    pub materials: super::materials::Materials,
    pub sky: super::sky::Sky,
    /// Counts the levels.
    pub epoch: u32,
    triangles_built: usize,
    pub waiting: usize,
    reported: bool,
}

/// Where the ball is in the world, and how far it came since the last frame.
#[derive(Clone, Copy)]
pub struct BallAt {
    pub center: [f32; 3],
    pub radius: f32,
    pub moved: [f32; 3],
}

/// What the shaders need to trace.
pub struct Traced {
    pub top: u64,
    pub surfaces: u64,
    pub geometry: u64,
}

fn align(value: u64, to: u64) -> u64 {
    value.next_multiple_of(to)
}

impl Scene {
    pub fn new() -> Scene {
        Scene {
            with_sky: false,
            key: 0,
            arrays_at: None,
            reader: Reader::default(),
            infos: Vec::new(),
            proxies: Vec::new(),
            rows: Vec::new(),
            known: HashMap::new(),
            records: Vec::new(),
            free_records: Vec::new(),
            meshes: HashMap::new(),
            built_meshes: HashMap::new(),
            wanted: HashSet::new(),
            built: Vec::new(),
            ball: NONE,
            ball_at: None,
            batches: Vec::new(),
            next_batch: 1,
            heights: Vec::new(),
            geometry: None,
            geometry_used: 0,
            structures: Vec::new(),
            scratch: None,
            scratch_used: 0,
            top: None,
            grids: HashMap::new(),
            materials: super::materials::Materials::default(),
            sky: super::sky::Sky::default(),
            epoch: 0,
            triangles_built: 0,
            waiting: 0,
            reported: false,
        }
    }

    fn reset(&mut self, gpu: &mut Gpu) {
        for (buffer, _) in self.structures.drain(..) {
            gpu.retire(buffer);
        }
        if let Some(geometry) = self.geometry.take() {
            gpu.retire(geometry);
        }
        self.materials.reset(gpu);
        self.sky.reset(gpu);
        self.epoch += 1;
        self.infos.clear();
        self.proxies.clear();
        self.rows.clear();
        self.known.clear();
        self.records.clear();
        self.free_records.clear();
        self.meshes.clear();
        self.built_meshes.clear();
        self.wanted.clear();
        self.built.clear();
        self.ball = NONE;
        self.ball_at = None;
        self.batches.clear();
        self.heights.clear();
        self.geometry_used = 0;
        self.grids.clear();
        self.reported = false;
    }

    /// Brings the structures up to date with the frame and builds the top level one. The list must be open.
    pub fn update(&mut self, gpu: &mut Gpu, device: &ID3D11Device5, context: &ID3D11DeviceContext4, module: &std::ops::Range<usize>, frame: &Frame) -> Result<Option<Traced>, String> {
        if frame.scene != self.key {
            self.reset(gpu);
            self.key = frame.scene;
        }
        let offset = match self.arrays_at {
            Some(offset) => offset,
            None => match level::find_arrays(frame.scene) {
                Some(offset) => {
                    log!("ray tracing: the scene's primitives are at +{offset:#x}");
                    self.arrays_at = Some(offset);
                    offset
                }
                None => return Ok(None),
            },
        };
        // SAFETY: the render thread changes the scene only between frames.
        let arrays = unsafe { Arrays::read(frame.scene, offset) };
        if arrays.count == 0 {
            return Ok(None);
        }
        if arrays.infos() != self.infos.as_slice() || arrays.proxies() != self.proxies.as_slice() {
            self.sort(gpu, &arrays);
        }
        self.scratch_used = 0;
        self.triangles_built = 0;
        self.fetch(device, context, module)?;
        self.receive(context);
        self.build(gpu)?;
        self.materials.update(gpu, device, context)?;
        self.sky.update(gpu, device, context, frame.scene, offset)?;
        self.top_level(gpu, &arrays, frame)
    }

    pub fn ball_now(&self) -> Option<BallAt> {
        self.ball_at
    }

    /// Gives every primitive its record; new ones are read, those of vanished primitives become free.
    fn sort(&mut self, gpu: &mut Gpu, arrays: &Arrays) {
        let mut known = HashMap::with_capacity(arrays.count);
        let mut rows = Vec::with_capacity(arrays.count);
        for (&info, &proxy) in arrays.infos().iter().zip(arrays.proxies()) {
            let row = match self.known.remove(&(info, proxy)) {
                Some(row) => row,
                None => {
                    // SAFETY: the primitive is in the scene.
                    let part = unsafe { self.reader.part(info, proxy) };
                    part.map_or(NONE, |part| self.add(gpu, part))
                }
            };
            known.insert((info, proxy), row);
            rows.push(row);
        }
        for row in self.known.drain().map(|(_, row)| row).filter(|row| *row != NONE) {
            self.free_records.push(row);
        }
        self.known = known;
        self.rows = rows;
        self.infos = arrays.infos().to_vec();
        self.proxies = arrays.proxies().to_vec();
    }

    fn add(&mut self, _gpu: &mut Gpu, part: Part) -> u32 {
        if part.sky && !self.with_sky {
            return NONE;
        }
        let materials: Vec<u32> = part.materials.iter().map(|m| self.materials.index(*m)).collect();
        // Glass, water, the sky and light effects: the engine blends them over the picture, rays pass through.
        if !materials.is_empty() && materials.iter().all(|m| !self.materials.is_solid(*m)) {
            return NONE;
        }
        let hidden = materials.iter().take(32).enumerate().filter(|(_, m)| !self.materials.is_solid(**m)).fold(0, |bits, (i, _)| bits | 1 << i);
        let flags = match part.sides {
            Sides::Front if !materials.iter().any(|m| self.materials.is_two_sided(*m)) => D3D12_RAYTRACING_INSTANCE_FLAG_TRIANGLE_FRONT_COUNTERCLOCKWISE,
            Sides::Back if !materials.iter().any(|m| self.materials.is_two_sided(*m)) => D3D12_RAYTRACING_INSTANCE_FLAG_NONE,
            _ => D3D12_RAYTRACING_INSTANCE_FLAG_TRIANGLE_CULL_DISABLE,
        };
        let mut mask = if part.sky { MASK_SKY } else { 0 };
        if !part.sky && !part.hidden {
            mask |= MASK_VISIBLE;
        }
        if !part.sky && part.casts_shadow {
            mask |= MASK_SHADOW;
        }
        let body = match part.shape {
            Shape::Mesh(data) => {
                self.meshes.entry(data).or_insert(State::Wanted);
                self.wanted.insert((data, hidden));
                Body::Mesh { shown: (data, hidden) }
            }
            Shape::Spline { mesh, spline } => {
                self.meshes.entry(mesh).or_insert(State::Wanted);
                Body::Spline { shown: (mesh, hidden), spline, built: NONE }
            }
            Shape::Instanced { mesh, transforms } => {
                self.meshes.entry(mesh).or_insert(State::Wanted);
                self.wanted.insert((mesh, hidden));
                Body::Instanced { shown: (mesh, hidden), transforms }
            }
            Shape::Landscape(landscape) => Body::Landscape { built: NONE, asked: false, landscape },
            Shape::Ball { center, extent } => {
                mask = MASK_BALL;
                Body::Ball { center, extent }
            }
        };
        let record = Record { body, materials, mask, flags: flags.0 as u32 };
        match self.free_records.pop() {
            Some(row) => {
                self.records[row as usize] = record;
                row
            }
            None => {
                self.records.push(record);
                self.records.len() as u32 - 1
            }
        }
    }

    /// Asks Direct3D 11 for copies of the shapes that are new.
    fn fetch(&mut self, device: &ID3D11Device5, context: &ID3D11DeviceContext4, module: &std::ops::Range<usize>) -> Result<(), String> {
        let mut wanted = Vec::new();
        let mut size = 0usize;
        for (&data, state) in self.meshes.iter_mut().filter(|(_, s)| matches!(s, State::Wanted)) {
            // SAFETY: a record of the current scene uses this mesh.
            let Some(mesh) = (unsafe { Mesh::read(data, module) }) else {
                *state = State::Failed;
                continue;
            };
            let bytes = mesh.vertex_count * 12 + (mesh.index_count * mesh.index_size).next_multiple_of(4);
            if size + bytes > 32 << 20 && size > 0 {
                break;
            }
            size += bytes;
            wanted.push((data, mesh));
        }
        if !wanted.is_empty() {
            let mut buffer = None;
            let description =
                D3D11_BUFFER_DESC { ByteWidth: size as u32, Usage: D3D11_USAGE_STAGING, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, ..Default::default() };
            // SAFETY: live buffers of the engine, copied inside their sizes, which `Mesh::read` has checked.
            unsafe {
                device.CreateBuffer(&description, None, Some(&mut buffer)).map_err(|e| format!("a buffer for shapes: {}", text(e)))?;
                let buffer: ID3D11Buffer = buffer.ok_or("no buffer for shapes")?;
                let mut at = 0u32;
                for (data, mesh) in wanted {
                    let mut copy = |source: usize, bytes: u32| {
                        let start = at;
                        if let Some(source) = ID3D11Resource::from_raw_borrowed(&(source as *mut _)) {
                            let region = D3D11_BOX { left: 0, top: 0, front: 0, right: bytes, bottom: 1, back: 1 };
                            context.CopySubresourceRegion(&buffer, 0, start, 0, 0, source, 0, Some(&region));
                        }
                        at += bytes.next_multiple_of(4);
                        start as usize
                    };
                    let vertices_at = copy(mesh.positions, mesh.vertex_count as u32 * 12);
                    let index_at = copy(mesh.indices, (mesh.index_count * mesh.index_size) as u32);
                    self.meshes.insert(
                        data,
                        State::Copying {
                            batch: self.next_batch,
                            at: vertices_at,
                            vertices: mesh.vertex_count,
                            index_at,
                            indices: mesh.index_count,
                            index_size: mesh.index_size,
                            sections: mesh.sections,
                        },
                    );
                }
                self.batches.push(Batch { id: self.next_batch, buffer });
                self.next_batch += 1;
            }
        }
        self.fetch_heights(device, context)
    }

    fn fetch_heights(&mut self, device: &ID3D11Device5, context: &ID3D11DeviceContext4) -> Result<(), String> {
        let mut components = Vec::new();
        let mut cell = 0;
        for &row in &self.rows {
            if row == NONE {
                continue;
            }
            if let Body::Landscape { asked: false, landscape, .. } = &self.records[row as usize].body {
                let size = (landscape.section_quads + 1) * landscape.sections;
                if cell == 0 {
                    cell = size;
                }
                if cell == size && components.len() < 1024 {
                    components.push((row, *landscape));
                }
            }
        }
        if components.is_empty() {
            return Ok(());
        }
        let columns = 32.min(components.len());
        let lines = components.len().div_ceil(columns);
        // SAFETY: live textures of the engine, copied inside their sizes.
        unsafe {
            let mut texture: Option<ID3D11Texture2D> = None;
            let mut copied = Vec::new();
            for (row, landscape) in components {
                let Some(source) = texture_of(landscape.heights) else { continue };
                let mut from = D3D11_TEXTURE2D_DESC::default();
                source.GetDesc(&mut from);
                // Until the engine has loaded the whole texture its size doesn't fit the component's scale.
                if (from.Width as f32 * landscape.scale_bias[0] - 1.0).abs() > 0.01 {
                    continue;
                }
                if texture.is_none() {
                    let description = D3D11_TEXTURE2D_DESC {
                        Width: (columns * cell) as u32,
                        Height: (lines * cell) as u32,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: from.Format,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Usage: D3D11_USAGE_STAGING,
                        BindFlags: 0,
                        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                        MiscFlags: 0,
                    };
                    device.CreateTexture2D(&description, None, Some(&mut texture)).map_err(|e| format!("a texture for heights: {}", text(e)))?;
                }
                let Some(texture) = &texture else { break };
                let (x, y) = (landscape.scale_bias[2] * from.Width as f32, landscape.scale_bias[3] * from.Height as f32);
                let (x, y) = (x.round() as u32, y.round() as u32);
                if x + cell as u32 > from.Width || y + cell as u32 > from.Height {
                    continue;
                }
                let region = D3D11_BOX { left: x, top: y, front: 0, right: x + cell as u32, bottom: y + cell as u32, back: 1 };
                let n = copied.len();
                context.CopySubresourceRegion(texture, 0, (n % columns * cell) as u32, (n / columns * cell) as u32, 0, &source, 0, Some(&region));
                if let Body::Landscape { asked, .. } = &mut self.records[row as usize].body {
                    *asked = true;
                }
                copied.push((row, landscape));
            }
            if let Some(texture) = texture {
                self.heights.push(Heights { texture, cell, columns, components: copied });
            }
        }
        Ok(())
    }

    /// Takes the copies that have arrived.
    fn receive(&mut self, context: &ID3D11DeviceContext4) {
        // SAFETY: own buffers; mapping fails, without waiting, while the graphics card is not done with them.
        unsafe {
            let flags = D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32;
            let mut arrived = Vec::new();
            for batch in &self.batches {
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                if context.Map(&batch.buffer, 0, D3D11_MAP_READ, flags, Some(&mut mapped)).is_err() {
                    break;
                }
                let base = mapped.pData as usize;
                for state in self.meshes.values_mut() {
                    let State::Copying { batch: id, at, vertices, index_at, indices, index_size, sections } = state else { continue };
                    if *id != batch.id {
                        continue;
                    }
                    let positions = std::slice::from_raw_parts((base + *at) as *const [f32; 3], *vertices).to_vec();
                    let list: Vec<u32> = if *index_size == 4 {
                        std::slice::from_raw_parts((base + *index_at) as *const u32, *indices).to_vec()
                    } else {
                        std::slice::from_raw_parts((base + *index_at) as *const u16, *indices).iter().map(|i| u32::from(*i)).collect()
                    };
                    let sound = list.iter().all(|i| (*i as usize) < positions.len()) && positions.iter().flatten().all(|v| v.is_finite());
                    *state = if sound { State::Ready(Data { positions, indices: list, sections: std::mem::take(sections) }) } else { State::Failed };
                }
                context.Unmap(&batch.buffer, 0);
                arrived.push(batch.id);
            }
            self.batches.retain(|b| !arrived.contains(&b.id));
        }
    }

    /// Builds structures for the shapes that have arrived, as many as fit in a frame.
    fn build(&mut self, gpu: &mut Gpu) -> Result<(), String> {
        if self.geometry.is_none() {
            self.geometry = Some(gpu.buffer(GEOMETRY_SIZE, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COMMON)?);
        }
        if self.scratch.is_none() {
            self.scratch = Some(gpu.buffer(SCRATCH_SIZE, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON)?);
        }
        let mut jobs: Vec<(Job, Data)> = Vec::new();
        let mut size = 0u64;
        let mut triangles = 0usize;
        let mut room = |data: &Data| {
            let bytes = (data.positions.len() * 12 + data.indices.len() * 4) as u64;
            if size > 0 && (size + bytes > UPLOAD_PER_FRAME || triangles > TRIANGLES_PER_FRAME) {
                return false;
            }
            size += bytes;
            triangles += data.indices.len() / 3;
            true
        };
        self.waiting = 0;
        if self.ball == NONE && self.records.iter().any(|r| matches!(r.body, Body::Ball { .. })) {
            let data = sphere(64, 32);
            if room(&data) {
                jobs.push((Job::Ball, data));
            }
        }
        for &shown in &self.wanted {
            if self.built_meshes.contains_key(&shown) {
                continue;
            }
            let Some(state) = self.meshes.get(&shown.0) else { continue };
            match state {
                State::Ready(data) => {
                    if room(data) {
                        jobs.push((Job::Mesh(shown), data.without(shown.1)));
                    } else {
                        self.waiting += 1;
                    }
                }
                State::Wanted | State::Copying { .. } => self.waiting += 1,
                State::Failed => {}
            }
        }
        for &row in &self.rows {
            if row == NONE {
                continue;
            }
            if let Body::Spline { shown: (data, hidden), spline, built: NONE } = &self.records[row as usize].body {
                if let Some(State::Ready(mesh)) = self.meshes.get(data) {
                    if room(mesh) {
                        jobs.push((Job::Record(row), bend(mesh, spline).without(*hidden)));
                    } else {
                        self.waiting += 1;
                    }
                }
            }
        }
        // Landscapes last: their heights are read straight from the copied texture.
        self.landscapes(&mut jobs, &mut room);
        if jobs.is_empty() {
            return Ok(());
        }

        let geometry = self.geometry.clone().ok_or("no geometry buffer")?;
        let mut placed = Vec::new();
        for (job, data) in jobs {
            let wide = data.positions.len() > 65536;
            let grid = if let Job::Landscape(_, quads) = job { self.grids.get(&quads).copied() } else { None };
            let vertex_bytes = data.positions.len() as u64 * 12;
            let index_bytes = if grid.is_some() { 0 } else { data.indices.len() as u64 * if wide { 4 } else { 2 } };
            let at = align(self.geometry_used, 16);
            let index_at = align(at + vertex_bytes, 16);
            if index_at + index_bytes > GEOMETRY_SIZE {
                static ONCE: std::sync::Once = std::sync::Once::new();
                ONCE.call_once(|| log!("ray tracing: the level has more shapes than fit; some are missing"));
                self.finish(&job, NONE);
                continue;
            }
            let Some(upload) = gpu.upload(align(vertex_bytes, 16) + index_bytes, 16) else { continue };
            upload.write(0, &data.positions);
            let mut indices_at = index_at as u32;
            if let Some((known, _)) = grid {
                indices_at = known;
            } else if wide {
                upload.write(align(vertex_bytes, 16) as usize, &data.indices);
            } else {
                let narrow: Vec<u16> = data.indices.iter().map(|i| *i as u16).collect();
                upload.write(align(vertex_bytes, 16) as usize, &narrow);
            }
            // SAFETY: inside both buffers.
            unsafe { gpu.list.CopyBufferRegion(&geometry, at, &upload.resource, upload.offset, align(vertex_bytes, 16) + index_bytes) };
            self.geometry_used = index_at + index_bytes;
            if let (Job::Landscape(_, quads), None) = (&job, grid) {
                self.grids.insert(*quads, (indices_at, data.indices.len() as u32));
            }
            placed.push((job, Built { address: 0, vertices: at as u32, indices: indices_at, wide, sections: data.sections.clone() }, data.positions.len() as u32));
        }
        gpu.transition(&geometry, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
        // SAFETY: a live buffer.
        let base = unsafe { geometry.GetGPUVirtualAddress() };
        for (job, mut built, vertices) in placed {
            built.address = self.bottom_level(gpu, base, &built, vertices)?;
            let index = self.built.len() as u32;
            self.built.push(built);
            self.finish(&job, index);
        }
        gpu.barrier();
        gpu.mark("shapes");
        Ok(())
    }

    fn finish(&mut self, job: &Job, index: u32) {
        match job {
            Job::Ball => self.ball = index,
            Job::Mesh(key) => {
                self.built_meshes.insert(*key, index);
            }
            Job::Record(row) | Job::Landscape(row, _) => {
                if let Body::Spline { built, .. } | Body::Landscape { built, .. } = &mut self.records[*row as usize].body {
                    *built = index;
                }
            }
        }
    }

    fn landscapes(&mut self, jobs: &mut Vec<(Job, Data)>, room: &mut impl FnMut(&Data) -> bool) {
        let mut left = Vec::new();
        for mut heights in std::mem::take(&mut self.heights) {
            // SAFETY: own staging texture.
            unsafe {
                let Ok(context) = heights.texture.GetDevice().and_then(|d| d.GetImmediateContext()) else { continue };
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                if context.Map(&heights.texture, 0, D3D11_MAP_READ, D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32, Some(&mut mapped)).is_err() {
                    self.waiting += heights.components.len();
                    left.push(heights);
                    continue;
                }
                let mut later = 0;
                for (n, (row, landscape)) in heights.components.iter().enumerate() {
                    if matches!(self.records[*row as usize].body, Body::Landscape { built, .. } if built != NONE) {
                        continue;
                    }
                    if later > 0 {
                        later += 1;
                        continue;
                    }
                    let (left_x, top) = (n % heights.columns * heights.cell, n / heights.columns * heights.cell);
                    let texel = |x: usize, y: usize| -> f32 {
                        // Blue, green, red, alpha: red is the high byte of the height, green the low one.
                        let at = mapped.pData as usize + (top + y) * mapped.RowPitch as usize + (left_x + x) * 4;
                        let [_, low, high, _] = level::get::<[u8; 4]>(at);
                        (f32::from(u16::from_be_bytes([high, low])) - 32768.0) / 128.0
                    };
                    let data = terrain(landscape, texel);
                    if room(&data) {
                        jobs.push((Job::Landscape(*row, landscape.quads), data));
                    } else {
                        later = 1;
                    }
                }
                context.Unmap(&heights.texture, 0);
                if later > 0 {
                    self.waiting += later;
                    heights.components.shrink_to_fit();
                    left.push(heights);
                }
            }
        }
        self.heights = left;
    }

    /// A place in the memory for structures.
    fn structure(&mut self, gpu: &Gpu, size: u64) -> Result<u64, String> {
        let size = align(size, 256);
        if !self.structures.last().is_some_and(|(_, used)| used + size <= STRUCTURES_SIZE) {
            let buffer = gpu.buffer(
                STRUCTURES_SIZE.max(size),
                D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE,
            )?;
            self.structures.push((buffer, 0));
        }
        let (buffer, used) = self.structures.last_mut().ok_or("no memory for structures")?;
        // SAFETY: a live buffer.
        let address = unsafe { buffer.GetGPUVirtualAddress() } + *used;
        *used += size;
        Ok(address)
    }

    /// Scratch memory for one build. When it is used up, the builds so far have to finish first.
    fn scratch(&mut self, gpu: &Gpu, size: u64) -> Result<u64, String> {
        let size = align(size, 256);
        if self.scratch_used + size > SCRATCH_SIZE {
            gpu.barrier();
            self.scratch_used = 0;
        }
        let buffer = self.scratch.as_ref().ok_or("no scratch memory")?;
        if size > SCRATCH_SIZE {
            return Err(format!("a structure needs {size} bytes of scratch memory"));
        }
        // SAFETY: a live buffer.
        let address = unsafe { buffer.GetGPUVirtualAddress() } + self.scratch_used;
        self.scratch_used += size;
        Ok(address)
    }

    fn bottom_level(&mut self, gpu: &Gpu, base: u64, built: &Built, vertices: u32) -> Result<u64, String> {
        let index_size = if built.wide { 4 } else { 2 };
        let geometry: Vec<_> = built
            .sections
            .iter()
            .map(|&(first, triangles)| D3D12_RAYTRACING_GEOMETRY_DESC {
                Type: D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
                Flags: D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE,
                Anonymous: D3D12_RAYTRACING_GEOMETRY_DESC_0 {
                    Triangles: D3D12_RAYTRACING_GEOMETRY_TRIANGLES_DESC {
                        Transform3x4: 0,
                        IndexFormat: if built.wide { DXGI_FORMAT_R32_UINT } else { DXGI_FORMAT_R16_UINT },
                        VertexFormat: DXGI_FORMAT_R32G32B32_FLOAT,
                        IndexCount: triangles * 3,
                        VertexCount: vertices,
                        IndexBuffer: base + u64::from(built.indices) + u64::from(first) * index_size,
                        VertexBuffer: D3D12_GPU_VIRTUAL_ADDRESS_AND_STRIDE { StartAddress: base + u64::from(built.vertices), StrideInBytes: 12 },
                    },
                },
            })
            .collect();
        let inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
            Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL,
            Flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE,
            NumDescs: geometry.len() as u32,
            DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
            Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 { pGeometryDescs: geometry.as_ptr() },
        };
        self.structure_from(gpu, inputs, None)
    }

    fn structure_from(&mut self, gpu: &Gpu, inputs: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS, to: Option<u64>) -> Result<u64, String> {
        // SAFETY: complete inputs whose buffers are alive.
        unsafe {
            let mut info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
            gpu.device.GetRaytracingAccelerationStructurePrebuildInfo(&inputs, &mut info);
            if info.ResultDataMaxSizeInBytes == 0 {
                return Err("the driver takes no such structure".into());
            }
            let address = match to {
                Some(address) => address,
                None => self.structure(gpu, info.ResultDataMaxSizeInBytes)?,
            };
            let description = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC {
                DestAccelerationStructureData: address,
                Inputs: inputs,
                SourceAccelerationStructureData: 0,
                ScratchAccelerationStructureData: self.scratch(gpu, info.ScratchDataSizeInBytes)?,
            };
            gpu.list.BuildRaytracingAccelerationStructure(&description, None);
            Ok(address)
        }
    }

    fn top_level(&mut self, gpu: &mut Gpu, arrays: &Arrays, frame: &Frame) -> Result<Option<Traced>, String> {
        if self.top.is_none() {
            // Room for the most instances, by the driver's own word.
            let inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
                Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL,
                Flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE,
                NumDescs: MAX_INSTANCES as u32,
                DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
                ..Default::default()
            };
            let mut info = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO::default();
            // SAFETY: sizes only.
            unsafe { gpu.device.GetRaytracingAccelerationStructurePrebuildInfo(&inputs, &mut info) };
            self.top = Some(gpu.buffer(
                info.ResultDataMaxSizeInBytes.max(256),
                D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE,
            )?);
        }
        // The structure is relative to the camera, as the engine's own positions are: exact near it at any place in the level.
        let shift: [f32; 3] = frame.parameter(PRE_VIEW_TRANSLATION);
        let mut ball_at = None;
        let mut instances: Vec<D3D12_RAYTRACING_INSTANCE_DESC> = Vec::with_capacity(self.rows.len());
        let mut surfaces: Vec<Surface> = Vec::with_capacity(self.rows.len() + 64);
        for (index, &row) in self.rows.iter().enumerate() {
            if row == NONE || instances.len() >= MAX_INSTANCES {
                continue;
            }
            let record = &self.records[row as usize];
            let built = match &record.body {
                Body::Mesh { shown } | Body::Instanced { shown, .. } => self.built_meshes.get(shown).copied().unwrap_or(NONE),
                Body::Spline { built, .. } | Body::Landscape { built, .. } => *built,
                Body::Ball { .. } => self.ball,
            };
            let Some(shape) = self.built.get(built as usize) else { continue };
            let first = surfaces.len() as u32;
            for (i, (start, _)) in shape.sections.iter().enumerate() {
                surfaces.push(Surface {
                    vertices: shape.vertices,
                    indices: shape.indices + start * if shape.wide { 4 } else { 2 },
                    flags: u32::from(shape.wide),
                    material: record.materials.get(i).or(record.materials.first()).copied().unwrap_or(0),
                });
            }
            let mut place = |m: &[[f32; 4]; 4]| {
                let mut t = [0f32; 12];
                for row in 0..3 {
                    t[row * 4] = m[0][row];
                    t[row * 4 + 1] = m[1][row];
                    t[row * 4 + 2] = m[2][row];
                    t[row * 4 + 3] = m[3][row] + shift[row];
                }
                if t.iter().all(|v| v.is_finite()) {
                    instances.push(D3D12_RAYTRACING_INSTANCE_DESC {
                        Transform: t,
                        _bitfield1: first & 0xFF_FFFF | record.mask << 24,
                        _bitfield2: record.flags << 24,
                        AccelerationStructure: shape.address,
                    });
                }
            };
            match &record.body {
                Body::Ball { center, extent } => {
                    let [x, y, z] = *extent;
                    let own = [[x, 0.0, 0.0, 0.0], [0.0, y, 0.0, 0.0], [0.0, 0.0, z, 0.0], [center[0], center[1], center[2], 1.0]];
                    let whole = multiply(&own, &arrays.transform(index));
                    place(&whole);
                    let at = [whole[3][0], whole[3][1], whole[3][2]];
                    let before = self.ball_at.map_or(at, |b| b.center);
                    let moved: [f32; 3] = std::array::from_fn(|i| at[i] - before[i]);
                    // Farther than it can roll in a frame: it was put there.
                    let moved = if moved.iter().any(|m| m.abs() > 1500.0) { [0.0; 3] } else { moved };
                    let radius = (whole[0][0].powi(2) + whole[0][1].powi(2) + whole[0][2].powi(2)).sqrt();
                    ball_at = Some(BallAt { center: at, radius, moved });
                }
                Body::Instanced { transforms, .. } => {
                    let whole = arrays.transform(index);
                    for part in transforms.iter().take(MAX_INSTANCES / 4) {
                        place(&multiply(part, &whole));
                    }
                }
                _ => place(&arrays.transform(index)),
            }
        }
        self.ball_at = ball_at;
        if instances.is_empty() {
            return Ok(None);
        }
        if !self.reported && self.waiting == 0 && !self.built.is_empty() {
            self.reported = true;
            let failed = self.meshes.values().filter(|s| matches!(s, State::Failed)).count();
            log!(
                "ray tracing: {} instances of {} shapes, {} MB of shapes, {} MB of structures{}",
                instances.len(), self.built.len(), self.geometry_used >> 20,
                self.structures.iter().map(|(_, used)| used).sum::<u64>() >> 20,
                if failed > 0 { format!(", {failed} meshes could not be read") } else { String::new() }
            );
        }
        let list = gpu.upload(size_of_val(instances.as_slice()) as u64, 16).ok_or("no upload memory for instances")?;
        list.write(0, &instances);
        let surface_list = gpu.upload(size_of_val(surfaces.as_slice()) as u64, 16).ok_or("no upload memory for surfaces")?;
        surface_list.write(0, &surfaces);
        let inputs = D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS {
            Type: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL,
            Flags: D3D12_RAYTRACING_ACCELERATION_STRUCTURE_BUILD_FLAG_PREFER_FAST_TRACE,
            NumDescs: instances.len() as u32,
            DescsLayout: D3D12_ELEMENTS_LAYOUT_ARRAY,
            Anonymous: D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS_0 { InstanceDescs: list.address },
        };
        let top = self.top.clone().ok_or("no top level structure")?;
        let geometry = self.geometry.clone().ok_or("no geometry buffer")?;
        // SAFETY: live buffers.
        let (address, geometry) = unsafe { (top.GetGPUVirtualAddress(), geometry.GetGPUVirtualAddress()) };
        self.structure_from(gpu, inputs, Some(address))?;
        gpu.barrier();
        gpu.mark("instances");
        Ok(Some(Traced { top: address, surfaces: surface_list.address, geometry }))
    }
}

/// `FViewUniformShaderParameters::PreViewTranslation`.
const PRE_VIEW_TRANSLATION: usize = 0x420;

enum Job {
    Ball,
    Mesh(Shown),
    Record(u32),
    Landscape(u32, usize),
}

/// The Direct3D 11 texture of a `UTexture2D`.
///
/// # Safety
/// On the render thread, with a texture that something in the scene uses.
pub unsafe fn texture_of(texture: usize) -> Option<ID3D11Texture2D> {
    // UTexture::Resource, and in it FTexture::TextureRHI.
    const RESOURCE: usize = 0x78;
    const TEXTURE_RHI: usize = 0x28;
    unsafe {
        let resource = level::get::<usize>(texture + RESOURCE);
        if resource == 0 || !crate::ue::in_image(level::get::<usize>(resource)) {
            return None;
        }
        let rhi = level::get::<usize>(resource + TEXTURE_RHI);
        if rhi == 0 || !crate::ue::in_image(level::get::<usize>(rhi)) {
            return None;
        }
        crate::engine::rhi_texture(rhi)
    }
}

/// Row vectors: first `a`, then `b`.
fn multiply(a: &[[f32; 4]; 4], b: &[[f32; 4]; 4]) -> [[f32; 4]; 4] {
    std::array::from_fn(|r| std::array::from_fn(|c| (0..4).map(|k| a[r][k] * b[k][c]).sum()))
}

/// A ball of radius 1.
fn sphere(around: u32, down: u32) -> Data {
    let mut positions = Vec::new();
    for y in 0..=down {
        let (s, c) = (y as f32 / down as f32 * std::f32::consts::PI).sin_cos();
        for x in 0..=around {
            let (a, b) = (x as f32 / around as f32 * std::f32::consts::TAU).sin_cos();
            positions.push([s * b, s * a, c]);
        }
    }
    let mut indices = Vec::new();
    for y in 0..down {
        for x in 0..around {
            let i = y * (around + 1) + x;
            indices.extend([i, i + around + 1, i + 1, i + 1, i + around + 1, i + around + 2]);
        }
    }
    let triangles = indices.len() as u32 / 3;
    Data { positions, indices, sections: vec![(0, triangles)] }
}

/// A landscape component in its own space, a vertex per texel.
fn terrain(landscape: &Landscape, height: impl Fn(usize, usize) -> f32) -> Data {
    let n = landscape.quads + 1;
    let texel = |i: usize| {
        let section = (i / landscape.section_quads).min(landscape.sections - 1);
        section * (landscape.section_quads + 1) + (i - section * landscape.section_quads)
    };
    let mut positions = Vec::with_capacity(n * n);
    for y in 0..n {
        for x in 0..n {
            positions.push([x as f32, y as f32, height(texel(x), texel(y))]);
        }
    }
    let mut indices = Vec::with_capacity((n - 1) * (n - 1) * 6);
    for y in 0..n as u32 - 1 {
        for x in 0..n as u32 - 1 {
            let i = y * n as u32 + x;
            // The same diagonal as FLandscapeSharedBuffers uses: 00-11.
            indices.extend([i, i + n as u32 + 1, i + 1, i, i + n as u32, i + n as u32 + 1]);
        }
    }
    let triangles = indices.len() as u32 / 3;
    Data { positions, indices, sections: vec![(0, triangles)] }
}

/// A mesh along a spline, as the engine's vertex shader bends it.
fn bend(mesh: &Data, s: &Spline) -> Data {
    let cross = |a: [f32; 3], b: [f32; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let normal = |v: [f32; 3]| {
        let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        if l > 1e-8 { v.map(|x| x / l) } else { [0.0; 3] }
    };
    let mix = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let positions = mesh
        .positions
        .iter()
        .map(|p| {
            let t = (p[s.axis] - s.from) / s.length;
            let smooth = if s.smooth { let c = t.clamp(0.0, 1.0); c * c * (3.0 - 2.0 * c) } else { t };
            let (t2, t3) = (t * t, t * t * t);
            let mut at: [f32; 3] = std::array::from_fn(|i| {
                (2.0 * t3 - 3.0 * t2 + 1.0) * s.start[i] + (t3 - 2.0 * t2 + t) * s.start_tangent[i] + (t3 - t2) * s.end_tangent[i] + (3.0 * t2 - 2.0 * t3) * s.end[i]
            });
            let along = normal(std::array::from_fn(|i| {
                let c = 6.0 * s.start[i] + 3.0 * s.start_tangent[i] + 3.0 * s.end_tangent[i] - 6.0 * s.end[i];
                let d = -6.0 * s.start[i] - 4.0 * s.start_tangent[i] - 2.0 * s.end_tangent[i] + 6.0 * s.end[i];
                c * t2 + d * t + s.start_tangent[i]
            }));
            let base_x = normal(cross(s.up, along));
            let base_y = normal(cross(along, base_x));
            let offset = [mix(s.start_offset[0], s.end_offset[0], smooth), mix(s.start_offset[1], s.end_offset[1], smooth)];
            let (sin, cos) = mix(s.start_roll, s.end_roll, smooth).sin_cos();
            let scale = [mix(s.start_scale[0], s.end_scale[0], smooth), mix(s.start_scale[1], s.end_scale[1], smooth)];
            // The two axes across: x takes the axis after the forward one, y the one after that.
            let (u, v) = (p[(s.axis + 1) % 3] * scale[0], p[(s.axis + 2) % 3] * scale[1]);
            for i in 0..3 {
                let x = cos * base_x[i] - sin * base_y[i];
                let y = cos * base_y[i] + sin * base_x[i];
                at[i] += offset[0] * base_x[i] + offset[1] * base_y[i] + u * x + v * y;
            }
            at
        })
        .collect();
    Data { positions, indices: mesh.indices.clone(), sections: mesh.sections.clone() }
}
