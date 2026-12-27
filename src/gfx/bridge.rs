//! The game's Direct3D 11 side: textures that both devices see, a fence that puts the work of the two in
//! order on the graphics card, and the few shaders that hand data over.
//!
//! The mod borrows the game's immediate context. Between `enter` and `leave` the context has a state object of the mod's
//! own, so the engine's idea of what is bound stays true.

use std::collections::HashMap;

use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE},
        Graphics::{
            Direct3D::*,
            Direct3D11::*,
            Direct3D12::{ID3D12CommandList, ID3D12CommandQueue, ID3D12Fence, ID3D12Resource},
            Dxgi::{Common::*, IDXGIAdapter, IDXGIDevice, IDXGIResource1},
        },
    },
    core::Interface,
};

use super::{
    gpu::{Gpu, text},
    vulkan::Relay,
};
use crate::log;

const NO_DESCRIPTOR: u32 = u32::MAX;
const READ_WRITE: u32 = 0x8000_0000 | 1; // DXGI_SHARED_RESOURCE_READ | DXGI_SHARED_RESOURCE_WRITE

static PACK: &[u8] = include_bytes!("../../shaders/bin/pack.dxbc");
static SCREEN: &[u8] = include_bytes!("../../shaders/bin/screen.dxbc");
static MASK: &[u8] = include_bytes!("../../shaders/bin/mask.dxbc");

/// Numbers that a shader gets, at most.
const CONSTANTS: usize = 64;

/// A texture on both devices.
pub struct Shared {
    pub texture: ID3D11Texture2D,
    pub view: Option<ID3D11ShaderResourceView>,
    pub write: Option<ID3D11UnorderedAccessView>,
    pub resource: ID3D12Resource,
    /// Descriptors on the Direct3D 12 side.
    pub srv: u32,
    pub uav: u32,
}

pub struct Bridge {
    pub device: ID3D11Device5,
    pub context: ID3D11DeviceContext4,
    state: ID3DDeviceContextState,
    game_state: Option<ID3DDeviceContextState>,
    order: Order,
    /// Direct3D 12 is translated to Vulkan, where AMD's queue for showing pictures and a queue for drawing are the same one.
    translated: bool,
    value: u64,
    pack: ID3D11ComputeShader,
    screen: ID3D11VertexShader,
    mask: ID3D11PixelShader,
    constants: ID3D11Buffer,
    sampler: ID3D11SamplerState,
    targets: HashMap<usize, ID3D11RenderTargetView>,
}

// SAFETY: only the render thread uses it.
unsafe impl Send for Bridge {}

/// How the graphics card knows which work of one device comes before which of the other.
enum Order {
    Fences(ID3D11Fence, ID3D12Fence),
    Vulkan(Relay),
}

impl Order {
    fn new(device: &ID3D11Device5, gpu: &Gpu) -> Result<Order, String> {
        if std::env::var_os("NUTS_NO_VULKAN").is_none() {
            match Relay::new(&device.cast().map_err(text)?, &gpu.device, &gpu.queue) {
                Ok(Some(relay)) => return Ok(Order::Vulkan(relay)),
                Ok(None) => {}
                Err(e) => log!("the way between the devices is the slower one: {e}"),
            }
        }
        // SAFETY: as in `Bridge::new`.
        unsafe {
            let mut fence: Option<ID3D11Fence> = None;
            device.CreateFence(0, D3D11_FENCE_FLAG_SHARED, &mut fence).map_err(|e| format!("fence: {}", text(e)))?;
            let fence = fence.ok_or("no fence")?;
            let handle = fence.CreateSharedHandle(None, 0x1000_0000, None).map_err(|e| format!("the fence's handle: {}", text(e)))?;
            let mut fence12: Option<ID3D12Fence> = None;
            let opened = gpu.device.OpenSharedHandle(handle, &mut fence12);
            let _ = CloseHandle(handle);
            opened.map_err(|e| format!("the fence on Direct3D 12: {}", text(e)))?;
            log!("Direct3D 11 and 12 keep their work in order with a fence that both share");
            Ok(Order::Fences(fence, fence12.ok_or("no fence on Direct3D 12")?))
        }
    }
}

/// The graphics card a Direct3D 11 device is on.
pub fn adapter(device: &ID3D11Device) -> Result<IDXGIAdapter, String> {
    // SAFETY: a live device.
    unsafe { device.cast::<IDXGIDevice>().and_then(|d| d.GetAdapter()).map_err(text) }
}

impl Bridge {
    pub fn new(device: &ID3D11Device, gpu: &Gpu) -> Result<Bridge, String> {
        // SAFETY: plain Direct3D calls on live objects; every result is checked.
        unsafe {
            let device: ID3D11Device5 = device.cast().map_err(|e| format!("ID3D11Device5: {}", text(e)))?;
            let context: ID3D11DeviceContext4 =
                device.GetImmediateContext().and_then(|c| c.cast()).map_err(|e| format!("ID3D11DeviceContext4: {}", text(e)))?;
            let flags = if device.GetCreationFlags() & D3D11_CREATE_DEVICE_SINGLETHREADED.0 as u32 != 0 {
                D3D11_1_CREATE_DEVICE_CONTEXT_STATE_SINGLETHREADED.0 as u32
            } else {
                0
            };
            let mut state = None;
            device
                .CreateDeviceContextState(flags, &[device.GetFeatureLevel()], D3D11_SDK_VERSION, &ID3D11Device1::IID, None, Some(&mut state))
                .map_err(|e| format!("context state: {}", text(e)))?;

            let order = Order::new(&device, gpu)?;

            let (mut pack, mut screen, mut mask, mut constants, mut sampler) = (None, None, None, None, None);
            device.CreateComputeShader(PACK, None, Some(&mut pack)).map_err(text)?;
            device.CreateVertexShader(SCREEN, None, Some(&mut screen)).map_err(text)?;
            device.CreatePixelShader(MASK, None, Some(&mut mask)).map_err(text)?;
            let description = D3D11_BUFFER_DESC {
                ByteWidth: CONSTANTS as u32 * 4,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            };
            device.CreateBuffer(&description, None, Some(&mut constants)).map_err(text)?;
            let smooth = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            device.CreateSamplerState(&smooth, Some(&mut sampler)).map_err(text)?;
            Ok(Bridge {
                state: state.ok_or("no context state")?,
                game_state: None,
                order,
                translated: Relay::translated(&gpu.device),
                value: 0,
                pack: pack.ok_or("no shader")?,
                screen: screen.ok_or("no shader")?,
                mask: mask.ok_or("no shader")?,
                constants: constants.ok_or("no buffer")?,
                sampler: sampler.ok_or("no sampler")?,
                targets: HashMap::new(),
                device,
                context,
            })
        }
    }

    /// Takes the context over from the engine.
    pub fn enter(&mut self) {
        let mut previous = None;
        // SAFETY: the engine has flushed its commands and waits on this thread.
        unsafe { self.context.SwapDeviceContextState(&self.state, Some(&mut previous)) };
        self.game_state = previous;
    }

    /// Gives it back as it was.
    pub fn leave(&mut self) {
        if let Some(state) = self.game_state.take() {
            // SAFETY: the state from `enter`. Nothing of the mod stays bound in its own state.
            unsafe {
                self.context.ClearState();
                self.context.SwapDeviceContextState(&state, None);
            }
        }
    }

    /// A texture that shaders on both sides read and write.
    pub fn shared(&self, gpu: &mut Gpu, size: [u32; 2], format: DXGI_FORMAT) -> Result<Shared, String> {
        let plain = self.shared_plain(gpu, size, format)?;
        let what = |e| format!("a view of a shared texture (format {}): {}", format.0, text(e));
        let (mut view, mut write) = (None, None);
        // SAFETY: as in `new`.
        unsafe {
            self.device.CreateShaderResourceView(&plain.texture, None, Some(&mut view)).map_err(what)?;
            self.device.CreateUnorderedAccessView(&plain.texture, None, Some(&mut write)).map_err(what)?;
        }
        let (srv, uav) = (gpu.srv(&plain.resource, None), gpu.uav(&plain.resource));
        Ok(Shared { view, write, srv, uav, ..plain })
    }

    /// One that is only copied to and from here.
    pub fn shared_plain(&self, gpu: &Gpu, size: [u32; 2], format: DXGI_FORMAT) -> Result<Shared, String> {
        let description = D3D11_TEXTURE2D_DESC {
            Width: size[0],
            Height: size[1],
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_UNORDERED_ACCESS.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: (D3D11_RESOURCE_MISC_SHARED.0 | D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0) as u32,
        };
        let what = format!("a shared texture ({}x{}, format {})", size[0], size[1], format.0);
        // SAFETY: as in `new`.
        unsafe {
            let mut texture = None;
            self.device.CreateTexture2D(&description, None, Some(&mut texture)).map_err(|e| format!("{what}: {}", text(e)))?;
            let texture = texture.ok_or_else(|| what.clone())?;
            let handle: HANDLE = texture
                .cast::<IDXGIResource1>()
                .and_then(|r| r.CreateSharedHandle(None, READ_WRITE, None))
                .map_err(|e| format!("the handle of {what}: {}", text(e)))?;
            let mut resource: Option<ID3D12Resource> = None;
            let opened = gpu.device.OpenSharedHandle(handle, &mut resource);
            let _ = CloseHandle(handle);
            opened.map_err(|e| format!("{what} on Direct3D 12: {}", text(e)))?;
            Ok(Shared { texture, view: None, write: None, resource: resource.ok_or(what)?, srv: NO_DESCRIPTOR, uav: NO_DESCRIPTOR })
        }
    }

    /// Lets the Direct3D 12 work go to the queue for computing, or back to the one for graphics.
    pub fn compute_queue(&mut self, gpu: &mut Gpu, on: bool) -> Result<(), String> {
        // On Windows itself the queues are apart, and the one for drawing is what AMD's library expects.
        if !self.translated {
            return Ok(());
        }
        if gpu.compute_queue(on)? {
            if let Order::Vulkan(relay) = &mut self.order {
                relay.use_queue(&gpu.queue)?;
            }
        }
        Ok(())
    }

    /// Sends the context's work so far to the graphics card.
    pub fn hand_over(&mut self) -> Result<(), String> {
        // SAFETY: own fence. Sending the signal also sends everything before it.
        unsafe {
            match &self.order {
                Order::Fences(fence, _) => self.context.Signal(fence, self.value + 1).map_err(text)?,
                Order::Vulkan(_) => self.context.Flush(),
            }
        }
        Ok(())
    }

    /// Runs a list on the Direct3D 12 queue, after what was handed over.
    pub fn execute(&mut self, queue: &ID3D12CommandQueue, list: &ID3D12CommandList) -> Result<(), String> {
        let (wait, signal) = (self.value + 1, self.value + 2);
        self.value = signal;
        let lists = [Some(list.clone())];
        // SAFETY: a closed list and own fences.
        unsafe {
            match &self.order {
                Order::Fences(_, fence) => {
                    queue.Wait(fence, wait).map_err(text)?;
                    queue.ExecuteCommandLists(&lists);
                    queue.Signal(fence, signal).map_err(text)
                }
                Order::Vulkan(relay) => {
                    relay.old_signals(wait)?;
                    relay.new_waits(queue, wait)?;
                    queue.ExecuteCommandLists(&lists);
                    relay.new_signals(queue, signal)
                }
            }
        }
    }

    /// What the context gets from here on comes after the Direct3D 12 work.
    pub fn take_back(&self) -> Result<(), String> {
        match &self.order {
            // SAFETY: own fence.
            Order::Fences(fence, _) => unsafe { self.context.Wait(fence, self.value).map_err(text) },
            Order::Vulkan(relay) => relay.old_waits(self.value),
        }
    }

    pub fn shader(&self, code: &[u8]) -> Result<ID3D11ComputeShader, String> {
        let mut shader = None;
        // SAFETY: a complete shader.
        unsafe { self.device.CreateComputeShader(code, None, Some(&mut shader)).map_err(text)? };
        shader.ok_or_else(|| "no shader".into())
    }

    fn set_constants(&self, numbers: &[u32]) {
        let mut constants = [0u32; CONSTANTS];
        constants[..numbers.len()].copy_from_slice(numbers);
        // SAFETY: the whole buffer.
        unsafe { self.context.UpdateSubresource(&self.constants, 0, None, constants.as_ptr().cast(), 0, 0) };
    }

    /// Runs a shader once per 8 x 8 pixels of `size`. Call it between `enter` and `leave`.
    pub fn run(&self, shader: &ID3D11ComputeShader, numbers: &[u32], sources: &[Option<ID3D11ShaderResourceView>], outputs: &[&Shared], size: [u32; 2]) {
        let views: Vec<_> = outputs.iter().map(|o| o.write.clone()).collect();
        self.set_constants(numbers);
        // SAFETY: live views; the engine's state is swapped out, so none of the sources is bound as a target.
        unsafe {
            self.context.CSSetShader(shader, None);
            self.context.CSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
            self.context.CSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            self.context.CSSetShaderResources(0, Some(sources));
            self.context.CSSetUnorderedAccessViews(0, views.len() as u32, Some(views.as_ptr()), None);
            self.context.Dispatch(size[0].div_ceil(8), size[1].div_ceil(8), 1);
            self.context.CSSetUnorderedAccessViews(0, views.len() as u32, Some(vec![None; views.len()].as_ptr()), None);
            self.context.CSSetShaderResources(0, Some(&vec![None; sources.len()]));
        }
    }

    /// Writes the G-buffer into the shared textures: depth, surface (normal, roughness, metal), base color, velocity, and
    /// the picture of the previous frame. The sources are depth, G-buffer A to C, velocity and that picture, of which
    /// `part` is the view's: where it begins and how big a pixel of the new view is, in texture coordinates.
    pub fn pack(&self, sources: &[Option<ID3D11ShaderResourceView>; 6], outputs: [&Shared; 5], rect: [i32; 4], part: [f32; 4]) {
        let [x, y, w, h] = rect.map(|r| r as u32);
        let [px, py, sx, sy] = part.map(f32::to_bits);
        let numbers = [x, y, w, h, u32::from(sources[4].is_some()), u32::from(sources[5].is_some()), sx, sy, px, py];
        self.run(&self.pack, &numbers, sources, &outputs, [w, h]);
    }

    /// Writes the traced shadows into the engine's shadow mask.
    pub fn write_mask(&mut self, mask: &ID3D11Texture2D, shadows: &Shared, rect: [i32; 4]) -> Result<(), String> {
        let key = mask.as_raw() as usize;
        // SAFETY: as above.
        unsafe {
            if !self.targets.contains_key(&key) {
                if self.targets.len() > 8 {
                    self.targets.clear();
                }
                let mut view = None;
                let description = D3D11_RENDER_TARGET_VIEW_DESC {
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
                    ..Default::default()
                };
                self.device.CreateRenderTargetView(mask, Some(&description), Some(&mut view)).map_err(|e| format!("the shadow mask: {}", text(e)))?;
                self.targets.insert(key, view.ok_or("no view of the shadow mask")?);
            }
            self.set_constants(&rect.map(|r| r as u32));
            self.context.OMSetRenderTargets(Some(&[self.targets.get(&key).cloned()]), None);
            let viewport = D3D11_VIEWPORT {
                TopLeftX: rect[0] as f32,
                TopLeftY: rect[1] as f32,
                Width: rect[2] as f32,
                Height: rect[3] as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            self.context.RSSetViewports(Some(&[viewport]));
            self.context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.context.VSSetShader(&self.screen, None);
            self.context.PSSetShader(&self.mask, None);
            self.context.PSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
            self.context.PSSetShaderResources(0, Some(&[shadows.view.clone()]));
            self.context.Draw(3, 0);
        }
        Ok(())
    }

    /// Copies a result into a texture of the engine, to the view's place in it.
    pub fn copy_out(&self, target: &ID3D11Texture2D, source: &Shared, rect: [i32; 4]) {
        // SAFETY: same format; the view is inside the target, which is as big as the engine's others.
        unsafe { self.context.CopySubresourceRegion(target, 0, rect[0] as u32, rect[1] as u32, 0, &source.texture, 0, None) };
    }
}
