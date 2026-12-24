//! FSR frame generation: AMD's swap chain shows a computed picture between every two of the game's.
//!
//! It is a Direct3D 12 one, so the game's finished picture is copied over to it. The computed picture comes from the depth and
//! motion that FSR gets as well. A copy of the picture from before the menus were drawn tells the library what belongs to them.

use std::ffi::c_void;

use windows::{
    Win32::{
        Graphics::{
            Direct3D11::ID3D11Texture2D,
            Direct3D12::*,
            Dxgi::{Common::*, *},
        },
    },
    core::Interface,
};

use super::ffx;
use crate::{
    config::FrameGeneration,
    gfx::{
        bridge::{Bridge, Shared},
        gpu::{Gpu, text},
    },
    log,
};

/// Lists for the copies: AMD's swap chain lets the game get this many pictures ahead.
const COPIES: usize = 4;

/// Milliseconds that a picture is shown before the middle between two frames.
const PACING_MARGIN: f32 = 0.05;

/// What the library needs to know about a frame before it is shown.
pub struct Inputs {
    pub depth: ffx::Resource,
    pub motion: ffx::Resource,
    pub render: [u32; 2],
    pub jitter: ffx::Float2,
    pub milliseconds: f32,
    pub reset: bool,
    pub angle: f32,
    pub position: [f32; 3],
    pub up: [f32; 3],
    pub right: [f32; 3],
    pub forward: [f32; 3],
}

pub struct Generator {
    pub chain: IDXGISwapChain4,
    chain_context: ffx::Context,
    /// The library keeps its address.
    effect: Box<ffx::Context>,
    size: [u32; 2],
    lists: Vec<(ID3D12CommandAllocator, u64)>,
    list: ID3D12GraphicsCommandList,
    next: usize,
    fence: ID3D12Fence,
    sent: u64,
    /// The game's picture, and the one without the menus.
    picture: Shared,
    clean: Shared,
    has_clean: bool,
    frame: u64,
    prepared: bool,
    /// What the swap chain was told last.
    on: bool,
}

/// Runs inside `Present`, on the same thread.
unsafe extern "C" fn generate(parameters: *mut ffx::DispatchFrameGeneration, context: *mut c_void) -> u32 {
    // SAFETY: the library's own description, and the context from `configure`.
    match ffx::api() {
        Ok(api) => unsafe { (api.dispatch)(context.cast(), &(*parameters).header) },
        Err(_) => 1,
    }
}

fn checked(what: &str, code: u32) -> Result<(), String> {
    if code == ffx::RETURN_OK { Ok(()) } else { Err(format!("{what} failed ({code})")) }
}

impl Generator {
    /// Takes the window over. The game's own swap chain must be gone.
    pub fn new(gpu: &mut Gpu, bridge: &Bridge, factory: &IDXGIFactory, game: &DXGI_SWAP_CHAIN_DESC) -> Result<Generator, String> {
        let api = ffx::api()?;
        let size = [game.BufferDesc.Width, game.BufferDesc.Height];
        let format = game.BufferDesc.Format;
        let mut description = DXGI_SWAP_CHAIN_DESC1 {
            Width: size[0],
            Height: size[1],
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            Flags: game.Flags,
            ..Default::default()
        };
        let mut raw = std::ptr::null_mut();
        let mut chain_context: ffx::Context = std::ptr::null_mut();
        let mut version = ffx::SwapChainVersionDx12 { header: ffx::Header::new(ffx::CREATE_FG_SWAPCHAIN_VERSION_DX12), version: ffx::FG_SWAPCHAIN_VERSION };
        let mut create = ffx::CreateSwapChainForHwndDx12 {
            header: ffx::Header { ty: ffx::CREATE_FG_SWAPCHAIN_FOR_HWND_DX12, next: &mut version.header },
            swapchain: &mut raw,
            hwnd: game.OutputWindow.0,
            desc: (&raw mut description).cast(),
            fullscreen_desc: std::ptr::null_mut(),
            dxgi_factory: factory.as_raw(),
            game_queue: gpu.queue.as_raw(),
        };
        // SAFETY: a complete chain of structures that lives through the calls; the swap chain comes with a reference.
        unsafe {
            checked("AMD's swap chain", (api.create)(&mut chain_context, &mut create.header, std::ptr::null()))?;
            if raw.is_null() {
                return Err("AMD's library gave no swap chain".into());
            }
            let chain = IDXGISwapChain4::from_raw(raw);
            // The library shows its next picture earlier the more uneven the frames are. With a frame limit that makes them uneven
            // in the first place, so it is not to do that.
            let mut pacing = ffx::FramePacing { safety_margin_ms: PACING_MARGIN, variance_factor: 0.0, hybrid_spin: false, hybrid_spin_time: 2, sleep_on_fence: true };
            let configure = ffx::ConfigureKeyValue {
                header: ffx::Header::new(ffx::CONFIGURE_FG_SWAPCHAIN_KEYVALUE_DX12),
                key: ffx::KEY_FRAME_PACING,
                number: 0,
                pointer: (&raw mut pacing).cast(),
            };
            if let Err(e) = checked("the pacing of pictures", (api.configure)(&mut chain_context, &configure.header)) {
                log!("{e}");
            }
            let effect = match Self::effect(gpu, size, format) {
                Ok(effect) => effect,
                Err(e) => {
                    drop(chain);
                    (api.destroy)(&mut chain_context, std::ptr::null());
                    return Err(e);
                }
            };
            let mut lists = Vec::new();
            for _ in 0..COPIES {
                lists.push((gpu.device.CreateCommandAllocator(gpu.kind()).map_err(text)?, 0));
            }
            let list: ID3D12GraphicsCommandList =
                gpu.device.CreateCommandList1(0, gpu.kind(), D3D12_COMMAND_LIST_FLAG_NONE).map_err(text)?;
            Ok(Generator {
                chain,
                chain_context,
                effect,
                size,
                lists,
                list,
                next: 0,
                fence: gpu.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).map_err(text)?,
                sent: 0,
                picture: bridge.shared_plain(gpu, size, format)?,
                clean: bridge.shared_plain(gpu, size, format)?,
                has_clean: false,
                frame: 0,
                prepared: false,
                on: false,
            })
        }
    }

    fn effect(gpu: &Gpu, size: [u32; 2], format: DXGI_FORMAT) -> Result<Box<ffx::Context>, String> {
        let api = ffx::api()?;
        let whole = ffx::Dim { width: size[0], height: size[1] };
        let mut version = ffx::CreateFrameGenerationVersion { header: ffx::Header::new(ffx::CREATE_FRAMEGENERATION_VERSION), version: ffx::FRAMEGENERATION_VERSION };
        let mut backend = ffx::CreateBackendDx12 { header: ffx::Header::new(ffx::CREATE_BACKEND_DX12), device: gpu.device.as_raw() };
        backend.header.next = &mut version.header;
        let mut create = ffx::CreateFrameGeneration {
            header: ffx::Header { ty: ffx::CREATE_FRAMEGENERATION, next: &mut backend.header },
            flags: ffx::FG_DEPTH_INVERTED | ffx::FG_DEPTH_INFINITE,
            display_size: whole,
            // Never more than that, whatever FSR's mode is.
            max_render_size: whole,
            back_buffer_format: ffx::surface_format(format),
        };
        let mut effect: Box<ffx::Context> = Box::new(std::ptr::null_mut());
        // SAFETY: as above.
        unsafe {
            checked("frame generation", (api.create)(&mut *effect, &mut create.header, std::ptr::null()))?;
            log!("frame generation {}: {}x{}, format {}", ffx::provider(api, &mut effect), size[0], size[1], format.0);
        }
        Ok(effect)
    }

    /// Hands a frame's depth and motion over, on the list of FSR.
    pub fn prepare(&mut self, list: &ID3D12GraphicsCommandList4, inputs: &Inputs) -> Result<(), String> {
        self.frame += 1;
        let prepare = ffx::DispatchFrameGenerationPrepareV2 {
            header: ffx::Header::new(ffx::DISPATCH_FRAMEGENERATION_PREPARE_V2),
            frame_id: self.frame,
            flags: 0,
            command_list: list.as_raw(),
            render_size: ffx::Dim { width: inputs.render[0], height: inputs.render[1] },
            jitter_offset: inputs.jitter,
            motion_vector_scale: ffx::Float2 { x: inputs.render[0] as f32, y: inputs.render[1] as f32 },
            frame_time_delta: inputs.milliseconds,
            reset: inputs.reset,
            camera_near: 10.0,
            camera_far: f32::MAX,
            camera_fov_angle_vertical: inputs.angle,
            view_space_to_meters_factor: 0.01,
            depth: inputs.depth,
            motion_vectors: inputs.motion,
            camera_position: inputs.position,
            camera_up: inputs.up,
            camera_right: inputs.right,
            camera_forward: inputs.forward,
        };
        // SAFETY: a complete description with live textures; the list is open.
        checked("preparing a frame", unsafe { (ffx::api()?.dispatch)(&mut *self.effect, &prepare.header) })?;
        self.prepared = true;
        Ok(())
    }

    /// The picture is complete, except for the menus.
    pub fn keep_clean(&mut self, bridge: &Bridge, picture: &ID3D11Texture2D) {
        // SAFETY: both have the swap chain's size and format.
        unsafe { bridge.context.CopyResource(&self.clean.texture, picture) };
        self.has_clean = true;
    }

    /// Tells the swap chain about the frame that comes next.
    fn configure(&mut self, on: bool, settings: &FrameGeneration) -> Result<(), String> {
        let effect: *mut ffx::Context = &mut *self.effect;
        let hudless = if on && self.has_clean {
            // SAFETY: a live texture.
            ffx::resource(self.clean.resource.as_raw(), &unsafe { self.clean.resource.GetDesc() }, ffx::STATE_COMPUTE_READ)
        } else {
            ffx::Resource::default()
        };
        let configure = ffx::ConfigureFrameGeneration {
            header: ffx::Header::new(ffx::CONFIGURE_FRAMEGENERATION),
            swap_chain: self.chain.as_raw(),
            present_callback: None,
            present_callback_user_context: std::ptr::null_mut(),
            frame_generation_callback: Some(generate),
            frame_generation_callback_user_context: effect.cast(),
            frame_generation_enabled: on,
            allow_async_workloads: false,
            hudless_color: hudless,
            flags: settings.debug,
            only_present_generated: settings.only_generated,
            generation_rect: ffx::Rect { left: 0, top: 0, width: self.size[0] as i32, height: self.size[1] as i32 },
            frame_id: self.frame,
        };
        // SAFETY: as above.
        checked("setting frame generation", unsafe { (ffx::api()?.configure)(effect, &configure.header) })?;
        self.on = on;
        Ok(())
    }

    /// Shows the game's picture, and a computed one before it if frame generation is `on` and the frame was prepared.
    pub fn present(&mut self, bridge: &mut Bridge, gpu: &Gpu, picture: &ID3D11Texture2D, sync: u32, on: bool, settings: &FrameGeneration) -> Result<(), String> {
        // SAFETY: live objects of the same size; the allocator's commands are done before it is used again.
        unsafe {
            bridge.context.CopyResource(&self.picture.texture, picture);
            bridge.hand_over()?;
            let (allocator, used) = &mut self.lists[self.next];
            gpu.wait_for(&self.fence, *used)?;
            allocator.Reset().map_err(text)?;
            self.list.Reset(&*allocator, None).map_err(text)?;
            let back: ID3D12Resource = self.chain.GetBuffer(self.chain.GetCurrentBackBufferIndex()).map_err(text)?;
            let list: ID3D12GraphicsCommandList4 = self.list.cast().map_err(text)?;
            crate::gfx::gpu::transitions(&list, &[(&back, D3D12_RESOURCE_STATE_PRESENT, D3D12_RESOURCE_STATE_COPY_DEST)]);
            list.CopyResource(&back, &self.picture.resource);
            crate::gfx::gpu::transitions(&list, &[(&back, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_PRESENT)]);
            list.Close().map_err(text)?;
            bridge.execute(&gpu.queue, &list.cast().map_err(text)?)?;
            self.sent += 1;
            gpu.queue.Signal(&self.fence, self.sent).map_err(text)?;
            *used = self.sent;
            self.next = (self.next + 1) % COPIES;

            let on = on && self.prepared;
            if !on {
                self.frame += u64::from(!self.prepared);
            }
            self.configure(on, settings)?;
            (self.prepared, self.has_clean) = (false, false);
            self.chain.Present(sync, DXGI_PRESENT(0)).ok().map_err(text)?;
            bridge.take_back()?;
        }
        Ok(())
    }

    /// Waits until everything has been shown, so that the textures can go.
    pub fn idle(&mut self) {
        if self.on {
            let _ = self.configure(false, &FrameGeneration::default());
        }
        if let Ok(api) = ffx::api() {
            let wait = ffx::Header::new(ffx::DISPATCH_FG_SWAPCHAIN_WAIT_FOR_PRESENTS_DX12);
            // SAFETY: a request without any fields.
            unsafe { (api.dispatch)(&mut self.chain_context, &wait) };
        }
    }

    pub fn resize(&mut self, gpu: &mut Gpu, bridge: &Bridge, game: &DXGI_SWAP_CHAIN_DESC) -> Result<(), String> {
        self.idle();
        gpu.idle();
        let size = [game.BufferDesc.Width, game.BufferDesc.Height];
        let format = game.BufferDesc.Format;
        // SAFETY: nothing uses the old ones any more.
        unsafe {
            (ffx::api()?.destroy)(&mut *self.effect, std::ptr::null());
            *self.effect = std::ptr::null_mut();
            self.chain.ResizeBuffers(0, size[0], size[1], format, DXGI_SWAP_CHAIN_FLAG(game.Flags as i32)).map_err(text)?;
        }
        self.effect = Self::effect(gpu, size, format)?;
        self.picture = bridge.shared_plain(gpu, size, format)?;
        self.clean = bridge.shared_plain(gpu, size, format)?;
        (self.size, self.prepared, self.has_clean) = (size, false, false);
        Ok(())
    }
}

impl Drop for Generator {
    fn drop(&mut self) {
        self.idle();
        if let Ok(api) = ffx::api() {
            // SAFETY: both are idle; an empty context is ignored by the check.
            unsafe {
                if !self.effect.is_null() {
                    (api.destroy)(&mut *self.effect, std::ptr::null());
                }
                (api.destroy)(&mut self.chain_context, std::ptr::null());
            }
        }
    }
}
