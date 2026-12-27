//! FSR in place of the engine's temporal anti-aliasing: it makes the full picture of one that is drawn with fewer pixels.
//!
//! The engine draws smaller by itself (`r.ScreenPercentage` with `r.TemporalAA.Upsampling`), shakes the camera by parts of a
//! pixel for it and expects the full size back. AMD's library runs on the Direct3D 12 device.

mod ffx;
mod generation;

use std::{
    sync::{Mutex, MutexGuard, OnceLock},
    time::Instant,
};

use windows::{
    Win32::Graphics::{
        Direct3D11::{ID3D11ComputeShader, ID3D11Texture2D},
        Direct3D12::{D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_UNORDERED_ACCESS},
        Dxgi::{Common::*, DXGI_SWAP_CHAIN_DESC, IDXGIFactory, IDXGISwapChain4},
    },
    core::Interface,
};

use generation::{Generator, Inputs};

use crate::{
    config::{FrameGeneration, Upscaling},
    engine::{Frame, PF_FLOAT_RGBA, Picture, Target, Upscaler},
    gfx::{
        MainView,
        bridge::{self, Bridge, Shared},
        gpu::Gpu,
    },
    log, pause, screen, settings,
};

static INPUTS: &[u8] = include_bytes!("../../shaders/bin/fsr_inputs.dxbc");

/// `FViewUniformShaderParameters`.
const VIEW_TO_CLIP: usize = 0x1C0;
const VIEW_FORWARD: usize = 0x380;
const VIEW_UP: usize = 0x390;
const VIEW_RIGHT: usize = 0x3A0;
const CAMERA: usize = 0x3F0;
const JITTER: usize = 0x7A0;
const PRE_EXPOSURE: usize = 0x814;
const CAMERA_CUT: usize = 0x8AC;

struct Targets {
    input: [u32; 2],
    output: [u32; 2],
    color: Shared,
    depth: Shared,
    motion: Shared,
    result: Shared,
}

struct Context {
    context: ffx::Context,
    version: String,
}

struct State {
    gpu: Gpu,
    bridge: Bridge,
    inputs: ID3D11ComputeShader,
    main: MainView,
    targets: Option<Targets>,
    context: Option<Context>,
    /// Once frame generation has been on.
    generator: Option<Generator>,
    /// The engine's texture for the result.
    target: Target,
    last: Instant,
    jitter: [f32; 4],
    timings: (f64, u32, Instant),
}

// SAFETY: only the render thread uses it.
unsafe impl Send for State {}

pub struct Fsr {
    state: Mutex<Option<Result<State, ()>>>,
}

static FSR: Fsr = Fsr { state: Mutex::new(None) };

/// The versions that work with this card, best first; known once FSR has run.
static VERSIONS: OnceLock<Vec<String>> = OnceLock::new();

/// The full name of the version that is used for one from the settings.
pub fn version(wanted: &str) -> String {
    let known = VERSIONS.get().and_then(|names| names.iter().find(|name| name.starts_with(wanted)));
    known.cloned().unwrap_or_else(|| if wanted.is_empty() { "best".into() } else { wanted.into() })
}

/// What the renderer's hook calls.
pub fn upscaler() -> &'static dyn Upscaler {
    &FSR
}

impl State {
    fn new(picture: &Picture) -> Result<State, String> {
        if std::env::var_os("NUTS_NO_FSR").is_some() {
            return Err("switched off for a test (NUTS_NO_FSR)".into());
        }
        // SAFETY: a live texture of the engine.
        let device = unsafe { picture.color.GetDevice() }.map_err(crate::gfx::gpu::text)?;
        let gpu = Gpu::new(&bridge::adapter(&device)?, 1 << 16)?;
        let bridge = Bridge::new(&device, &gpu)?;
        let versions = ffx::versions(ffx::api()?, ffx::CREATE_UPSCALE, gpu.device.as_raw());
        let names: Vec<String> = versions.into_iter().map(|(_, name)| name).collect();
        log!("FSR: {} can be used here", names.join(", "));
        let _ = VERSIONS.set(names);
        Ok(State {
            inputs: bridge.shader(INPUTS)?,
            gpu,
            bridge,
            main: MainView::default(),
            targets: None,
            context: None,
            generator: None,
            target: Target::default(),
            last: Instant::now(),
            jitter: [0.0; 4],
            timings: (0.0, 0, Instant::now()),
        })
    }

    fn resize(&mut self, input: [u32; 2], output: [u32; 2], settings: &Upscaling) -> Result<(), String> {
        self.gpu.idle();
        self.drop_context();
        if let Some(old) = self.targets.take() {
            for shared in [old.color, old.depth, old.motion, old.result] {
                self.gpu.retire_descriptor(shared.srv);
                self.gpu.retire_descriptor(shared.uav);
            }
        }
        const COLOR: DXGI_FORMAT = DXGI_FORMAT_R16G16B16A16_FLOAT;
        self.targets = Some(Targets {
            input,
            output,
            color: self.bridge.shared(&mut self.gpu, input, COLOR)?,
            depth: self.bridge.shared(&mut self.gpu, input, DXGI_FORMAT_R32_FLOAT)?,
            motion: self.bridge.shared(&mut self.gpu, input, DXGI_FORMAT_R16G16_FLOAT)?,
            result: self.bridge.shared(&mut self.gpu, output, COLOR)?,
        });
        if settings.mode.ratio().is_none() {
            return Ok(());
        }
        let api = ffx::api()?;
        let versions = ffx::versions(api, ffx::CREATE_UPSCALE, self.gpu.device.as_raw());
        let wanted = versions.iter().find(|(_, name)| !settings.version.is_empty() && name.starts_with(&settings.version));
        if wanted.is_none() && !settings.version.is_empty() {
            log!("FSR: there is no version {}", settings.version);
        }
        let mut chosen = ffx::OverrideVersion { header: ffx::Header::new(ffx::OVERRIDE_VERSION), id: wanted.map_or(0, |(id, _)| *id) };
        let mut built_for = ffx::CreateUpscaleVersion { header: ffx::Header::new(ffx::CREATE_UPSCALE_VERSION), version: ffx::UPSCALER_VERSION };
        if wanted.is_some() {
            built_for.header.next = &mut chosen.header;
        }
        let mut backend = ffx::CreateBackendDx12 { header: ffx::Header::new(ffx::CREATE_BACKEND_DX12), device: self.gpu.device.as_raw() };
        backend.header.next = &mut built_for.header;
        let dim = |size: [u32; 2]| ffx::Dim { width: size[0], height: size[1] };
        let mut create = ffx::CreateUpscale {
            header: ffx::Header { ty: ffx::CREATE_UPSCALE, next: &mut backend.header },
            flags: ffx::UPSCALE_HDR | ffx::UPSCALE_DEPTH_INVERTED | ffx::UPSCALE_DEPTH_INFINITE | ffx::UPSCALE_AUTO_EXPOSURE,
            max_render_size: dim(input),
            max_upscale_size: dim(output),
            message: Some(ffx::on_message),
        };
        let mut context: ffx::Context = std::ptr::null_mut();
        // SAFETY: a complete chain of structures that lives through the calls.
        unsafe {
            let result = (api.create)(&mut context, &mut create.header, std::ptr::null());
            if result != ffx::RETURN_OK {
                return Err(format!("AMD's library refused ({result})"));
            }
            log!("FSR {}: {}x{} to {}x{}", ffx::provider(api, &mut context), input[0], input[1], output[0], output[1]);
            self.context = Some(Context { context, version: settings.version.clone() });
        }
        Ok(())
    }

    fn drop_context(&mut self) {
        if let (Some(mut old), Ok(api)) = (self.context.take(), ffx::api()) {
            // SAFETY: the GPU is idle.
            unsafe { (api.destroy)(&mut old.context, std::ptr::null()) };
        }
    }

    fn frame(&mut self, picture: &Picture, settings: &Upscaling) -> Result<Option<usize>, String> {
        let frame = &picture.frame;
        if !self.main.is(frame) {
            return Ok(None);
        }
        let input = [frame.rect[2] as u32, frame.rect[3] as u32];
        let output = [picture.output[2] as u32, picture.output[3] as u32];
        let mut reset = picture.cut || frame.parameter::<f32>(CAMERA_CUT) != 0.0;
        let upscales = settings.mode.ratio().is_some();
        if self.targets.as_ref().is_none_or(|t| t.input != input || t.output != output)
            || self.context.as_ref().map(|c| c.version.as_str()) != upscales.then_some(settings.version.as_str())
        {
            self.resize(input, output, settings)?;
            reset = true;
        }
        let Some(targets) = &self.targets else { return Ok(None) };

        let jitter: [f32; 4] = frame.parameter(JITTER);
        let time = self.last.elapsed().as_secs_f32().clamp(0.0005, 0.2);
        self.last = Instant::now();
        frame.flush();
        self.bridge.enter();
        let [x, y, w, h] = frame.rect.map(|r| r as u32);
        let mut numbers = vec![x, y, w, h, u32::from(picture.velocity.is_some()), 0, 0, 0];
        numbers.extend(frame.clip_to_old_clip().map(f32::to_bits));
        let sources = [Some(picture.color.clone()), Some(picture.depth.clone()), picture.velocity.clone()];
        self.bridge.run(&self.inputs, &numbers, &sources, &[&targets.color, &targets.depth, &targets.motion], input);
        self.bridge.leave();

        self.gpu.begin()?;
        for (name, ms) in &self.gpu.timings {
            if *name == "FSR" {
                self.timings.0 += ms;
                self.timings.1 += 1;
            }
        }
        self.bridge.hand_over()?;
        // AMD's library is told the states that the textures are in, so they have to be in them.
        for input in [&targets.color, &targets.depth, &targets.motion] {
            self.gpu.want(&input.resource, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
        }
        self.gpu.want(&targets.result.resource, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        let resource = |shared: &Shared, state: u32| {
            // SAFETY: a live texture.
            let description = unsafe { shared.resource.GetDesc() };
            ffx::resource(shared.resource.as_raw(), &description, state)
        };
        let view_to_clip: [f32; 16] = frame.parameter(VIEW_TO_CLIP);
        let angle = 2.0 * (1.0 / view_to_clip[5]).atan();
        // The engine gives it as a part of the clip space, which is two high and wide.
        let shift = ffx::Float2 { x: jitter[0] * w as f32 * 0.5, y: jitter[1] * h as f32 * -0.5 };
        if let Some(generator) = &mut self.generator {
            let inputs = Inputs {
                depth: resource(&targets.depth, ffx::STATE_COMPUTE_READ),
                motion: resource(&targets.motion, ffx::STATE_COMPUTE_READ),
                render: [w, h],
                jitter: shift,
                milliseconds: time * 1000.0,
                reset,
                angle,
                position: frame.parameter(CAMERA),
                up: frame.parameter(VIEW_UP),
                right: frame.parameter(VIEW_RIGHT),
                forward: frame.parameter(VIEW_FORWARD),
            };
            if let Err(e) = generator.prepare(&self.gpu.list, &inputs) {
                log!("frame generation: {e}");
            }
            self.gpu.mark("frame generation");
        }
        let Some(context) = &mut self.context else {
            self.gpu.end(&mut self.bridge)?;
            self.bridge.take_back()?;
            return Ok(None);
        };
        let mut dispatch = ffx::DispatchUpscale {
            header: ffx::Header::new(ffx::DISPATCH_UPSCALE),
            command_list: self.gpu.list.as_raw(),
            color: resource(&targets.color, ffx::STATE_COMPUTE_READ),
            depth: resource(&targets.depth, ffx::STATE_COMPUTE_READ),
            motion_vectors: resource(&targets.motion, ffx::STATE_COMPUTE_READ),
            exposure: ffx::Resource::default(),
            reactive: ffx::Resource::default(),
            transparency_and_composition: ffx::Resource::default(),
            output: resource(&targets.result, ffx::STATE_UNORDERED_ACCESS),
            jitter_offset: shift,
            motion_vector_scale: ffx::Float2 { x: w as f32, y: h as f32 },
            render_size: ffx::Dim { width: w, height: h },
            upscale_size: ffx::Dim { width: output[0], height: output[1] },
            enable_sharpening: settings.sharpness > 0.0,
            sharpness: settings.sharpness.clamp(0.0, 1.0),
            frame_time_delta: time * 1000.0,
            pre_exposure: frame.parameter::<f32>(PRE_EXPOSURE).max(1e-6),
            reset,
            camera_near: 10.0,
            camera_far: f32::MAX,
            camera_fov_angle_vertical: angle,
            view_space_to_meters_factor: 0.01,
            flags: 0,
        };
        // SAFETY: a complete description with live textures; the list is open.
        let result = unsafe { (ffx::api()?.dispatch)(&mut context.context, &mut dispatch.header) };
        self.gpu.mark("FSR");
        self.gpu.end(&mut self.bridge)?;
        self.bridge.take_back()?;
        if result != ffx::RETURN_OK {
            return Err(format!("AMD's library failed ({result})"));
        }
        self.jitter = jitter;

        // The engine keeps the last one for the next frame, so this one goes into another.
        self.target.let_go();
        // SAFETY: render thread, with this frame's command list.
        if !unsafe { self.target.ensure(frame.commands, picture.extent, PF_FLOAT_RGBA) } {
            return Err("the engine gave no target".into());
        }
        frame.flush();
        let texture = self.target.texture().ok_or("the engine's target has no texture")?;
        self.bridge.copy_out(&texture, &targets.result, picture.output);
        if self.timings.2.elapsed().as_secs_f64() > 2.0 && settings::get().ray_tracing.stats {
            log!("FSR takes {:.2} ms", self.timings.0 / f64::from(self.timings.1.max(1)));
            self.timings = (0.0, 0, Instant::now());
        }
        Ok(Some(self.target.pooled))
    }
}

impl Fsr {
    fn state(&self) -> MutexGuard<'_, Option<Result<State, ()>>> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn with<T>(&self, work: impl FnOnce(&mut State) -> T) -> Option<T> {
        Some(work(self.state().as_mut()?.as_mut().ok()?))
    }
}

/// Puts AMD's swap chain in front of the window. Nothing yet if no frame has been drawn; the game's own swap chain has to be
/// gone before `gone` returns.
pub fn start_generation(factory: &IDXGIFactory, game: &DXGI_SWAP_CHAIN_DESC, gone: impl FnOnce()) -> Option<Result<IDXGISwapChain4, String>> {
    FSR.with(|state| {
        state.gpu.idle();
        gone();
        state.bridge.compute_queue(&mut state.gpu, true)?;
        let generator = Generator::new(&mut state.gpu, &state.bridge, factory, game)?;
        Ok(state.generator.insert(generator).chain.clone())
    })
}

/// Shows a picture of the game through AMD's swap chain.
pub fn present(picture: &ID3D11Texture2D, sync: u32, settings: &FrameGeneration) -> Result<(), String> {
    FSR.with(|state| match &mut state.generator {
        Some(generator) => generator.present(&mut state.bridge, &state.gpu, picture, sync, settings.enabled, settings),
        None => Err("there is no swap chain".into()),
    })
    .unwrap_or_else(|| Err("Direct3D 12 is gone".into()))
}

pub fn resize_generation(game: &DXGI_SWAP_CHAIN_DESC) -> Result<(), String> {
    FSR.with(|state| match &mut state.generator {
        Some(generator) => generator.resize(&mut state.gpu, &state.bridge, game),
        None => Err("there is no swap chain".into()),
    })
    .unwrap_or_else(|| Err("Direct3D 12 is gone".into()))
}

pub fn stop_generation() {
    FSR.with(|state| {
        state.gpu.idle();
        state.generator = None;
        if let Err(e) = state.bridge.compute_queue(&mut state.gpu, false) {
            log!("FSR: {e}");
        }
    });
}

impl Upscaler for Fsr {
    fn upscale(&self, picture: &Picture) -> Option<usize> {
        let settings = settings::get();
        if settings.upscaling.mode.ratio().is_none() && !settings.frame_generation.enabled {
            pause::makes_picture(0);
            return None;
        }
        let settings = settings.upscaling;
        let mut guard = self.state();
        if guard.is_none() {
            *guard = Some(State::new(picture).map_err(|e| {
                settings::rule_out(settings::Part::Upscaling, &e);
                settings::rule_out(settings::Part::FrameGeneration, "it needs what FSR needs");
            }));
        }
        let state = guard.as_mut()?.as_mut().ok()?;
        match state.frame(picture, &settings) {
            Ok(target) => {
                pause::makes_picture(if target.is_some() { picture.output[2] as u32 } else { 0 });
                target
            }
            Err(e) => {
                pause::makes_picture(0);
                settings::rule_out(settings::Part::Upscaling, &e);
                settings::rule_out(settings::Part::FrameGeneration, "FSR failed");
                *guard = Some(Err(()));
                None
            }
        }
    }

    fn drawn(&self, frame: &Frame) {
        self.with(|state| {
            if let (Some(generator), true) = (&mut state.generator, state.main.is(frame)) {
                screen::with_picture(|picture| {
                    frame.flush();
                    generator.keep_clean(&state.bridge, picture);
                });
            }
        });
    }
}
