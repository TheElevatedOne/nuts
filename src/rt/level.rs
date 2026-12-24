//! Reads the engine's scene on the render thread: which primitives there are, where, of what shape and material.
//!
//! `FScene` keeps parallel arrays with an entry per primitive. They are found by their shape: nine arrays of the same
//! length in a row, the first of which holds `FPrimitiveSceneInfo`s that point at the entries of the third, the
//! `FPrimitiveSceneProxy`s. What a primitive is, its component says: properties are looked up by name.

use std::collections::HashMap;

use crate::uobject::{self, Object};

/// Offsets into `FPrimitiveSceneInfo`.
const INFO_PROXY: usize = 0x8;
/// `FStaticMeshLODResources`, checked for each mesh by `Mesh::read`.
const LOD_POSITIONS: usize = 0xD0;
const LOD_INDICES: usize = 0x180;
const LOD_SECTIONS: usize = 0x2A8;
const SECTION_SIZE: usize = 0x18;
/// `FStaticMeshSceneProxy::LODs[0].Sections` and `{ material, first culled index, count }` in it.
const PROXY_SECTIONS: usize = 0x30;
const PROXY_SECTION_SIZE: usize = 0x10;

/// # Safety
/// `address` must be readable.
pub unsafe fn get<T: Copy>(address: usize) -> T {
    unsafe { (address as *const T).read_unaligned() }
}

/// A `TArray`: data and length.
///
/// # Safety
/// `address` must be a live array.
pub unsafe fn array(address: usize) -> (usize, usize) {
    unsafe { (get::<usize>(address), get::<i32>(address + 8).max(0) as usize) }
}

/// The parallel arrays of a scene.
#[derive(Clone, Copy)]
pub struct Arrays {
    pub count: usize,
    infos: usize,
    transforms: usize,
    proxies: usize,
}

/// Where the arrays are in `FScene`, once found.
pub fn find_arrays(scene: usize) -> Option<usize> {
    let read = |at: usize| uobject::read_usize(at);
    let length = |at: usize| -> Option<(i32, i32)> {
        let both = read(at + 8)?;
        Some((both as i32, (both >> 32) as i32))
    };
    (0x100..0x1000).step_by(8).map(|o| scene + o).find(|&at| {
        let Some((count, _)) = length(at) else { return false };
        if !(8..200_000).contains(&count) {
            return false;
        }
        let alike = (0..9).all(|i| {
            read(at + i * 16).is_some_and(|data| data > 0x10000) && length(at + i * 16).is_some_and(|(n, max)| n == count && max >= n)
        });
        alike && (|| Some(read(read(read(at)?)? + INFO_PROXY)? == read(read(at + 32)?)?))() == Some(true)
    }).map(|at| at - scene)
}

impl Arrays {
    /// # Safety
    /// On the render thread, with the offset from `find_arrays`.
    pub unsafe fn read(scene: usize, offset: usize) -> Arrays {
        unsafe {
            let at = |i: usize| get::<usize>(scene + offset + i * 16);
            Arrays { count: get::<i32>(scene + offset + 8).max(0) as usize, infos: at(0), transforms: at(1), proxies: at(2) }
        }
    }

    pub fn infos(&self) -> &[usize] {
        // SAFETY: an array of the live scene.
        unsafe { std::slice::from_raw_parts(self.infos as *const usize, self.count) }
    }

    pub fn proxies(&self) -> &[usize] {
        // SAFETY: as above.
        unsafe { std::slice::from_raw_parts(self.proxies as *const usize, self.count) }
    }

    /// Row vectors: x, y, z and the origin of the primitive in the world.
    pub fn transform(&self, index: usize) -> [[f32; 4]; 4] {
        assert!(index < self.count);
        // SAFETY: as above.
        unsafe { get(self.transforms + index * 64) }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Class {
    Mesh,
    Spline,
    Instanced,
    Landscape,
    Skeletal,
    Other,
}

/// What a primitive is made of.
pub enum Shape {
    Mesh(usize),
    Spline { mesh: usize, spline: Spline },
    Instanced { mesh: usize, transforms: Vec<[[f32; 4]; 4]> },
    Landscape(Landscape),
    /// The ball: center and half size of its mesh.
    Ball { center: [f32; 3], extent: [f32; 3] },
}

pub struct Part {
    pub shape: Shape,
    /// `UMaterialInterface`s, by section of the mesh.
    pub materials: Vec<usize>,
    pub casts_shadow: bool,
    /// Not drawn itself, but its shadow is.
    pub hidden: bool,
    pub sides: Sides,
    /// The dome with the sky's picture on it, which rays must not hit.
    pub sky: bool,
}

/// Which sides of the triangles there are. The engine doesn't draw the back of most surfaces.
#[derive(Clone, Copy, PartialEq)]
pub enum Sides {
    Front,
    /// The mesh is turned inside out.
    Back,
    Both,
}

#[derive(Clone, Copy, PartialEq)]
pub struct Spline {
    pub start: [f32; 3],
    pub start_tangent: [f32; 3],
    pub start_scale: [f32; 2],
    pub start_roll: f32,
    pub start_offset: [f32; 2],
    pub end: [f32; 3],
    pub end_tangent: [f32; 3],
    pub end_scale: [f32; 2],
    pub end_roll: f32,
    pub end_offset: [f32; 2],
    pub up: [f32; 3],
    pub smooth: bool,
    pub axis: usize,
    pub from: f32,
    pub length: f32,
}

#[derive(Clone, Copy)]
pub struct Landscape {
    /// `UTexture2D` with the heights.
    pub heights: usize,
    /// Scale and offset of the component in the texture.
    pub scale_bias: [f32; 4],
    pub quads: usize,
    pub section_quads: usize,
    pub sections: usize,
}

/// Looks properties up by name once per class.
#[derive(Default)]
pub struct Reader {
    classes: HashMap<usize, Class>,
    offsets: HashMap<(usize, &'static str), Option<Property>>,
    component: usize,
}

#[derive(Clone, Copy)]
pub struct Property {
    pub offset: usize,
    pub size: usize,
    /// For a flag: which bits of the byte.
    mask: u8,
}

impl Reader {
    /// The class's kind, from the names of its ancestors.
    unsafe fn class(&mut self, object: Object) -> Class {
        unsafe {
            let class = object.class();
            *self.classes.entry(class.0).or_insert_with(|| {
                let mut at = class;
                for _ in 0..64 {
                    if at.is_null() {
                        break;
                    }
                    match at.name().as_str() {
                        "SplineMeshComponent" => return Class::Spline,
                        "InstancedStaticMeshComponent" => return Class::Instanced,
                        "StaticMeshComponent" => return Class::Mesh,
                        "LandscapeComponent" => return Class::Landscape,
                        "SkeletalMeshComponent" => return Class::Skeletal,
                        _ => at = at.super_struct(),
                    }
                }
                Class::Other
            })
        }
    }

    /// # Safety
    /// The object must be alive.
    pub unsafe fn property(&mut self, object: Object, name: &'static str) -> Option<Property> {
        unsafe {
            let class = object.class();
            *self.offsets.entry((class.0, name)).or_insert_with(|| {
                let property = class.member(name)?;
                let kind = property.class().name();
                let (size, offset) = (get::<u32>(property.0 + 0x34) as usize, get::<u32>(property.0 + 0x44) as usize);
                if kind == "BoolProperty" {
                    // UBoolProperty: size of the field, offset of the byte, mask in the byte, mask of the field.
                    let [_, byte, mask, _] = get::<[u8; 4]>(property.0 + 0x70);
                    return Some(Property { offset: offset + byte as usize, size: 1, mask });
                }
                (offset < 0x10000).then_some(Property { offset, size, mask: 0 })
            })
        }
    }

    /// # Safety
    /// The object must be alive and the property of this type.
    pub unsafe fn value<T: Copy>(&mut self, object: Object, name: &'static str) -> Option<T> {
        unsafe {
            let property = self.property(object, name)?;
            (property.size >= size_of::<T>()).then(|| get(object.0 + property.offset))
        }
    }

    /// # Safety
    /// The object must be alive.
    pub unsafe fn flag(&mut self, object: Object, name: &'static str) -> Option<bool> {
        unsafe {
            let property = self.property(object, name)?;
            Some(get::<u8>(object.0 + property.offset) & property.mask != 0)
        }
    }

    /// A member of a structure that the object has as a property.
    unsafe fn inner(&mut self, object: Object, name: &'static str, member: &'static str) -> Option<(usize, Property)> {
        unsafe {
            let outer = self.property(object, name)?;
            // UStructProperty::Struct.
            let structure = Object(get(object.class().member(name)?.0 + 0x70));
            let property = *self.offsets.entry((structure.0, member)).or_insert_with(|| {
                let property = structure.member(member)?;
                let (size, offset) = (get::<u32>(property.0 + 0x34) as usize, get::<u32>(property.0 + 0x44) as usize);
                if property.class().name() == "BoolProperty" {
                    let [_, byte, mask, _] = get::<[u8; 4]>(property.0 + 0x70);
                    return Some(Property { offset: offset + byte as usize, size: 1, mask });
                }
                Some(Property { offset, size, mask: 0 })
            });
            property.map(|p| (object.0 + outer.offset + p.offset, p))
        }
    }

    /// # Safety
    /// The object must be alive.
    pub unsafe fn flag_in(&mut self, object: Object, name: &'static str, member: &'static str) -> Option<bool> {
        unsafe { self.inner(object, name, member).map(|(at, p)| get::<u8>(at) & p.mask != 0) }
    }

    /// # Safety
    /// The object must be alive and the member of this type.
    pub unsafe fn value_in<T: Copy>(&mut self, object: Object, name: &'static str, member: &'static str) -> Option<T> {
        unsafe { self.inner(object, name, member).filter(|(_, p)| p.size >= size_of::<T>()).map(|(at, _)| get(at)) }
    }

    /// The component of a primitive. Its place in `FPrimitiveSceneInfo` is where the first one has a component.
    unsafe fn component(&mut self, info: usize) -> Option<Object> {
        unsafe {
            if self.component == 0 {
                self.component = (0x80..0x180).step_by(8).find(|&o| {
                    uobject::read_usize(info + o).is_some_and(|p| uobject::is_live(p) && Object(p).is_a("PrimitiveComponent"))
                })?;
            }
            let object = get::<usize>(info + self.component);
            (object != 0).then_some(Object(object))
        }
    }

    /// What the primitive is, or nothing if rays don't need it.
    ///
    /// # Safety
    /// On the render thread, with a primitive that is in the scene.
    pub unsafe fn part(&mut self, info: usize, proxy: usize) -> Option<Part> {
        unsafe {
            let component = self.component(info)?;
            let class = self.class(component);
            if class == Class::Other {
                return None;
            }
            let casts_shadow = self.flag(component, "CastShadow").unwrap_or(true) && self.flag(component, "bCastDynamicShadow").unwrap_or(true);
            let owner = component.outer();
            let hidden = self.flag(component, "bVisible") == Some(false)
                || self.flag(component, "bHiddenInGame") == Some(true)
                || !owner.is_null() && self.flag(owner, "bHidden") == Some(true);
            let mut materials = Vec::new();
            let mut sky = false;
            let mut sides = Sides::Both;
            let shape = match class {
                Class::Landscape => {
                    let landscape = Landscape {
                        heights: self.value(component, "HeightmapTexture")?,
                        scale_bias: self.value(component, "HeightmapScaleBias")?,
                        quads: self.value::<i32>(component, "ComponentSizeQuads")? as usize,
                        section_quads: self.value::<i32>(component, "SubsectionSizeQuads")? as usize,
                        sections: self.value::<i32>(component, "NumSubsections")? as usize,
                    };
                    let sane = landscape.heights != 0 && (1..=255).contains(&landscape.quads) && landscape.section_quads * landscape.sections == landscape.quads;
                    if !sane {
                        return None;
                    }
                    Shape::Landscape(landscape)
                }
                Class::Skeletal => {
                    // Its own bounds take in parts that are hidden. The mesh it hangs on, the one that rolls, has its size.
                    let parent = Object(self.value::<usize>(component, "AttachParent")?);
                    if parent.is_null() || self.class(parent) != Class::Mesh {
                        return None;
                    }
                    let mesh = self.value::<usize>(parent, "StaticMesh").filter(|m| *m != 0)?;
                    let b: [f32; 6] = self.value(Object(mesh), "ExtendedBounds")?;
                    Shape::Ball { center: [b[0], b[1], b[2]], extent: [b[3], b[4], b[5]] }
                }
                Class::Mesh | Class::Spline | Class::Instanced | Class::Other => {
                    let mesh = self.value::<usize>(component, "StaticMesh")?;
                    let data = render_data(mesh, proxy)?;
                    sky = Object(mesh).name().to_lowercase().contains("sky");
                    materials = section_materials(proxy, data);
                    let spline = if class == Class::Spline { Some(self.spline(component, data)?) } else { None };
                    if self.flag(component, "bCastShadowAsTwoSided") != Some(true) {
                        let mirrored = spline.is_some_and(|s| (s.start_scale[0] < 0.0) != (s.start_scale[1] < 0.0));
                        let turned = self.flag(component, "bReverseCulling").unwrap_or(false) != mirrored;
                        sides = if turned { Sides::Back } else { Sides::Front };
                    }
                    match class {
                        Class::Spline => Shape::Spline { mesh: data, spline: spline? },
                        Class::Instanced => {
                            let list = self.property(component, "PerInstanceSMData")?;
                            let (data_at, count) = array(component.0 + list.offset);
                            let transforms = (0..count.min(20_000)).map(|i| get::<[[f32; 4]; 4]>(data_at + i * 64)).collect();
                            Shape::Instanced { mesh: data, transforms }
                        }
                        _ => Shape::Mesh(data),
                    }
                }
            };
            Some(Part { shape, materials, casts_shadow, hidden, sides, sky })
        }
    }

    unsafe fn spline(&mut self, component: Object, data: usize) -> Option<Spline> {
        unsafe {
            let p: [f32; 22] = self.value(component, "SplineParams")?;
            let axis = self.value::<u8>(component, "ForwardAxis").unwrap_or(0) as usize;
            if axis > 2 {
                return None;
            }
            let (from, to) = (self.value::<f32>(component, "SplineBoundaryMin").unwrap_or(0.0), self.value::<f32>(component, "SplineBoundaryMax").unwrap_or(0.0));
            let bounds: [f32; 6] = get(data + 0x40);
            let (from, length) = if (from - to).abs() > 1e-4 { (from, to - from) } else { (bounds[axis] - bounds[3 + axis], 2.0 * bounds[3 + axis]) };
            Some(Spline {
                start: [p[0], p[1], p[2]],
                start_tangent: [p[3], p[4], p[5]],
                start_scale: [p[6], p[7]],
                start_roll: p[8],
                start_offset: [p[9], p[10]],
                end: [p[11], p[12], p[13]],
                end_tangent: [p[14], p[15], p[16]],
                end_scale: [p[17], p[18]],
                end_roll: p[19],
                end_offset: [p[20], p[21]],
                up: self.value(component, "SplineUpDir").unwrap_or([0.0, 0.0, 1.0]),
                smooth: self.flag(component, "bSmoothInterpRollScale").unwrap_or(false),
                axis,
                from,
                length: if length.abs() > 1e-6 { length } else { 1.0 },
            })
        }
    }
}

/// `FStaticMeshRenderData`: the pointer that both the mesh and its proxy have, and that leads to a list of LODs.
unsafe fn render_data(mesh: usize, proxy: usize) -> Option<usize> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static OFFSETS: AtomicUsize = AtomicUsize::new(0);
    if mesh == 0 {
        return None;
    }
    unsafe {
        let known = OFFSETS.load(Ordering::Relaxed);
        if known != 0 {
            let (data, own) = (get::<usize>(mesh + (known >> 16)), get::<usize>(proxy + (known & 0xFFFF)));
            return (data != 0 && data == own).then_some(data);
        }
        for m in (0x28..0x100).step_by(8) {
            let data = uobject::read_usize(mesh + m)?;
            if data < 0x10000 || data & 7 != 0 {
                continue;
            }
            let lods = uobject::read_usize(data).zip(uobject::read_usize(data + 8));
            if !lods.is_some_and(|(list, count)| list > 0x10000 && (1..=8).contains(&(count as i32))) {
                continue;
            }
            for p in (0x100..0x240).step_by(8) {
                if uobject::read_usize(proxy + p) == Some(data) {
                    OFFSETS.store(m << 16 | p, Ordering::Relaxed);
                    return Some(data);
                }
            }
        }
        None
    }
}

/// The materials that the proxy draws the first LOD's sections with. The proxy's LODs come two fields after its render data.
unsafe fn section_materials(proxy: usize, data: usize) -> Vec<usize> {
    unsafe {
        let Some(at) = (0x100..0x240).step_by(8).find(|&p| get::<usize>(proxy + p) == data) else { return Vec::new() };
        let (lods, count) = array(proxy + at + 0x10);
        if count == 0 || lods == 0 {
            return Vec::new();
        }
        let first = get::<usize>(lods);
        if first == 0 {
            return Vec::new();
        }
        let (sections, count) = array(first + PROXY_SECTIONS);
        (0..count.min(64)).map(|i| get::<usize>(sections + i * PROXY_SECTION_SIZE)).collect()
    }
}

/// The first LOD of a static mesh, in the engine's Direct3D 11 buffers.
pub struct Mesh {
    /// `ID3D11Buffer`s.
    pub positions: usize,
    pub indices: usize,
    pub vertex_count: usize,
    pub index_count: usize,
    pub index_size: usize,
    /// First index and number of triangles.
    pub sections: Vec<(u32, u32)>,
}

impl Mesh {
    /// `module` is the range of addresses of the Direct3D 11 library, where every buffer's functions must be.
    ///
    /// # Safety
    /// On the render thread, with the render data of a mesh that is in the scene.
    pub unsafe fn read(data: usize, module: &std::ops::Range<usize>) -> Option<Mesh> {
        unsafe {
            let (lods, count) = array(data);
            if count == 0 {
                return None;
            }
            let lod = get::<usize>(lods);
            // FPositionVertexBuffer: resource +28h, stride +48h, count +4Ch. FRawStaticIndexBuffer: resource +28h, count +50h.
            let vertices = lod + LOD_POSITIONS;
            let (buffer, stride, vertex_count) = (get::<usize>(vertices + 0x28), get::<u32>(vertices + 0x48), get::<u32>(vertices + 0x4C) as usize);
            let indices = lod + LOD_INDICES;
            let (index_buffer, index_count) = (get::<usize>(indices + 0x28), get::<i32>(indices + 0x50).max(0) as usize);
            if buffer == 0 || index_buffer == 0 || stride != 12 || vertex_count == 0 || index_count < 3 {
                return None;
            }
            // FD3D11VertexBuffer: size +18h, ID3D11Buffer +38h. FD3D11IndexBuffer: stride +18h, size +1Ch, ID3D11Buffer +40h.
            let (size, positions) = (get::<u32>(buffer + 0x18) as usize, get::<usize>(buffer + 0x38));
            let (index_size, index_bytes, native_indices) =
                (get::<u32>(index_buffer + 0x18) as usize, get::<u32>(index_buffer + 0x1C) as usize, get::<usize>(index_buffer + 0x40));
            let native = |p: usize| p != 0 && uobject::read_usize(p).is_some_and(|vtable| module.contains(&vtable));
            if size < vertex_count * 12 || !matches!(index_size, 2 | 4) || index_bytes < index_count * index_size || !native(positions) || !native(native_indices) {
                return None;
            }
            let (list, count) = array(lod + LOD_SECTIONS);
            let mut sections = Vec::new();
            for i in 0..count.min(64) {
                let [_, first, triangles] = get::<[u32; 3]>(list + i * SECTION_SIZE);
                if (first + triangles * 3) as usize > index_count {
                    return None;
                }
                sections.push((first, triangles));
            }
            (!sections.is_empty()).then_some(Mesh { positions, indices: native_indices, vertex_count, index_count, index_size, sections })
        }
    }
}
