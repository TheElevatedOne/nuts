//! For development only: writes textures of a frame to files, which `tools/dump.py` turns into pictures.
//! `NUTS_DUMP` names a folder; a file `now` in it asks for the next frame.
use std::path::PathBuf;

use windows::Win32::Graphics::{Direct3D12::*, Dxgi::Common::DXGI_FORMAT_UNKNOWN};

use crate::{
    gfx::gpu::{FRAMES, Gpu, Texture},
    log,
};

struct Pending {
    name: String,
    buffer: ID3D12Resource,
    footprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    size: u64,
    frames: usize,
}

pub struct Dump {
    folder: PathBuf,
    wanted: bool,
    pending: Vec<Pending>,
}

impl Dump {
    pub fn from_environment() -> Option<Dump> {
        let folder = PathBuf::from(std::env::var_os("NUTS_DUMP")?);
        Some(Dump { folder, wanted: false, pending: Vec::new() })
    }

    /// At the start of a frame: writes what has arrived and looks for a request.
    pub fn frame(&mut self) {
        for p in &mut self.pending {
            p.frames += 1;
        }
        let (done, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.pending).into_iter().partition(|p| p.frames > FRAMES + 1);
        self.pending = rest;
        for p in done {
            if let Err(e) = self.write(&p) {
                log!("dump {}: {e}", p.name);
            }
        }
        let request = self.folder.join("now");
        self.wanted = request.exists() && std::fs::remove_file(&request).is_ok();
    }

    fn write(&self, p: &Pending) -> Result<(), String> {
        let f = &p.footprint.Footprint;
        let mut out: Vec<u8> = Vec::new();
        for v in [f.Width, f.Height, f.Format.0 as u32, f.RowPitch] {
            out.extend(v.to_le_bytes());
        }
        // SAFETY: a readback buffer of this size that the GPU is through with.
        unsafe {
            let mut data = std::ptr::null_mut();
            p.buffer.Map(0, None, Some(&mut data)).map_err(|e| e.message())?;
            out.extend_from_slice(std::slice::from_raw_parts(data.cast::<u8>(), p.size as usize));
            p.buffer.Unmap(0, None);
        }
        std::fs::write(self.folder.join(format!("{}.part", p.name)), &out).map_err(|e| e.to_string())?;
        std::fs::rename(self.folder.join(format!("{}.part", p.name)), self.folder.join(format!("{}.raw", p.name))).map_err(|e| e.to_string())
    }

    /// A newer version of a shader than the built-in one.
    pub fn shader(&self, name: &str) -> Option<Vec<u8>> {
        std::fs::read(self.folder.join("shaders").join(format!("{name}.dxil"))).ok()
    }

    pub fn is_wanted(&self) -> bool {
        self.wanted
    }

    pub fn texture(&mut self, gpu: &mut Gpu, name: &str, texture: &Texture) {
        self.resource(gpu, name, &texture.resource, D3D12_RESOURCE_STATE_COMMON);
    }

    /// `state` is the one that a buffer is in. The common state stands for a texture, whose state the list keeps track of.
    pub fn resource(&mut self, gpu: &mut Gpu, name: &str, resource: &ID3D12Resource, state: D3D12_RESOURCE_STATES) {
        if !self.wanted {
            return;
        }
        // SAFETY: a live texture; the buffer gets the size that the device names.
        unsafe {
            let description = resource.GetDesc();
            let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
            let mut size = 0;
            gpu.device.GetCopyableFootprints(&description, 0, 1, 0, Some(&mut footprint), None, None, Some(&mut size));
            if footprint.Footprint.Format == DXGI_FORMAT_UNKNOWN {
                return;
            }
            let Ok(buffer) = gpu.readback_buffer(size) else { return };
            if state != D3D12_RESOURCE_STATE_COMMON {
                gpu.transition(resource, state, D3D12_RESOURCE_STATE_COPY_SOURCE);
            } else {
                gpu.want(resource, D3D12_RESOURCE_STATE_COPY_SOURCE);
            }
            let mut from = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::ManuallyDrop::new(Some(resource.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            let mut to = D3D12_TEXTURE_COPY_LOCATION {
                pResource: std::mem::ManuallyDrop::new(Some(buffer.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: footprint },
            };
            gpu.list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
            std::mem::ManuallyDrop::drop(&mut from.pResource);
            std::mem::ManuallyDrop::drop(&mut to.pResource);
            if state != D3D12_RESOURCE_STATE_COMMON {
                gpu.transition(resource, D3D12_RESOURCE_STATE_COPY_SOURCE, state);
            }
            self.pending.push(Pending { name: name.to_owned(), buffer, footprint, size, frames: 0 });
        }
    }
}
