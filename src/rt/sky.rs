//! The sky as the level's sky light has captured it: what rays see that hit nothing.

use windows::Win32::Graphics::{
    Direct3D11::*,
    Direct3D12::*,
    Dxgi::Common::*,
};

use super::level::get;
use crate::{
    gfx::gpu::{Gpu, text, texture_description},
    log, ue,
    uobject::{self, Object},
};

/// `FSkyLightSceneProxy`: the component and the texture. `FTexture::TextureRHI`.
const PROXY_TEXTURE: usize = 0x8;
const TEXTURE_RHI: usize = 0x28;

struct Copy {
    texture: ID3D11Texture2D,
    size: u32,
    mips: u32,
    frames: u32,
}

#[derive(Default)]
pub struct Sky {
    /// Where `FScene` has its sky light.
    offset: Option<usize>,
    /// The texture that was copied last.
    source: usize,
    copy: Option<Copy>,
    cube: Option<(ID3D12Resource, u32, f32)>,
}

impl Sky {
    pub fn reset(&mut self, gpu: &mut Gpu) {
        self.source = 0;
        self.copy = None;
        self.drop_cube(gpu);
    }

    fn drop_cube(&mut self, gpu: &mut Gpu) {
        if let Some((cube, view, _)) = self.cube.take() {
            gpu.retire(cube);
            gpu.retire_descriptor(view);
        }
    }

    /// Descriptor and highest mip of the sky, if there is one.
    pub fn map(&self) -> Option<(u32, f32)> {
        self.cube.as_ref().map(|(_, view, mips)| (*view, *mips))
    }

    /// `arrays` is where the primitives are in the scene; the sky light comes after them.
    pub fn update(&mut self, gpu: &mut Gpu, device: &ID3D11Device5, context: &ID3D11DeviceContext4, scene: usize, arrays: usize) -> Result<(), String> {
        if self.offset.is_none() {
            self.offset = (arrays + 0x90..arrays + 0x400).step_by(8).find(|o| {
                uobject::read_usize(scene + o).filter(|p| *p > 0x10000 && p & 7 == 0).and_then(uobject::read_usize).is_some_and(|component| {
                    // SAFETY: a live object.
                    uobject::is_live(component) && unsafe { Object(component).is_a("SkyLightComponent") }
                })
            });
        }
        let Some(offset) = self.offset else { return Ok(()) };
        // SAFETY: render thread; fields of the live scene. Everything else is checked before it is used.
        unsafe {
            let light = get::<usize>(scene + offset);
            let texture = if light != 0 { get::<usize>(light + PROXY_TEXTURE) } else { 0 };
            let rhi = if texture != 0 && ue::in_image(get::<usize>(texture)) { get::<usize>(texture + TEXTURE_RHI) } else { 0 };
            if rhi != self.source {
                self.source = rhi;
                self.copy = None;
                if rhi == 0 {
                    self.drop_cube(gpu);
                } else if ue::in_image(get::<usize>(rhi)) {
                    self.copy = self.ask(device, context, rhi)?;
                }
            }
            let Some(copy) = &mut self.copy else { return Ok(()) };
            copy.frames += 1;
            if copy.frames > 3 && self.take(gpu, context)? {
                self.copy = None;
            }
        }
        Ok(())
    }

    unsafe fn ask(&self, device: &ID3D11Device5, context: &ID3D11DeviceContext4, rhi: usize) -> Result<Option<Copy>, String> {
        unsafe {
            let Some(source) = crate::engine::rhi_texture(rhi) else { return Ok(None) };
            let mut description = D3D11_TEXTURE2D_DESC::default();
            source.GetDesc(&mut description);
            let half = matches!(description.Format, DXGI_FORMAT_R16G16B16A16_FLOAT | DXGI_FORMAT_R16G16B16A16_TYPELESS);
            if description.ArraySize != 6 || !half {
                log!("ray tracing: the sky light has a texture of format {}, not used", description.Format.0);
                return Ok(None);
            }
            description.Usage = D3D11_USAGE_STAGING;
            description.BindFlags = 0;
            description.MiscFlags = 0;
            description.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            let mut texture = None;
            device.CreateTexture2D(&description, None, Some(&mut texture)).map_err(|e| format!("a copy of the sky: {}", text(e)))?;
            let texture = texture.ok_or("no copy of the sky")?;
            context.CopyResource(&texture, &source);
            Ok(Some(Copy { texture, size: description.Width, mips: description.MipLevels, frames: 0 }))
        }
    }

    unsafe fn take(&mut self, gpu: &mut Gpu, context: &ID3D11DeviceContext4) -> Result<bool, String> {
        let Some(copy) = &self.copy else { return Ok(true) };
        let (size, mips, source) = (copy.size, copy.mips, copy.texture.clone());
        unsafe {
            let flags = D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32;
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            if context.Map(&source, 0, D3D11_MAP_READ, flags, Some(&mut mapped)).is_err() {
                return Ok(false);
            }
            context.Unmap(&source, 0);
            self.drop_cube(gpu);
            let description = texture_description([size, size], DXGI_FORMAT_R16G16B16A16_FLOAT, mips as u16, 6, D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS);
            let cube = gpu.committed(&description, D3D12_RESOURCE_STATE_COMMON)?;
            for part in 0..mips * 6 {
                let width = (size >> (part % mips)).max(1);
                let pitch = (width * 8).next_multiple_of(256);
                let Some(upload) = gpu.upload(u64::from(pitch * width), 512) else { return Ok(false) };
                context.Map(&source, part, D3D11_MAP_READ, 0, Some(&mut mapped)).map_err(text)?;
                for row in 0..width as usize {
                    let from = std::slice::from_raw_parts((mapped.pData as *const u8).add(row * mapped.RowPitch as usize), width as usize * 8);
                    upload.write(row * pitch as usize, from);
                }
                context.Unmap(&source, part);
                let footprint =
                    D3D12_SUBRESOURCE_FOOTPRINT { Format: DXGI_FORMAT_R16G16B16A16_FLOAT, Width: width, Height: width, Depth: 1, RowPitch: pitch };
                gpu.copy_to_texture(&upload, footprint, &cube, part);
            }
            let view = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURECUBE,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                    TextureCube: D3D12_TEXCUBE_SRV { MostDetailedMip: 0, MipLevels: mips, ResourceMinLODClamp: 0.0 },
                },
            };
            let view = gpu.srv(&cube, Some(&view));
            self.cube = Some((cube, view, (mips - 1) as f32));
            log!("ray tracing: the sky light's picture is {size} x {size}");
        }
        Ok(true)
    }
}
