//! Ray tracing for a renderer that has none: the sun's shadows, reflections and ambient light, traced on a Direct3D 12
//! device against the level's own shapes.
//!
//! Once per frame, when the engine has drawn its G-buffer and before it draws lights, the G-buffer goes to the ray tracing
//! device (`bridge`), which knows the level (`level`, `scene`, `materials`), traces and smooths everything at once, and hands
//! the results back. The engine picks them up where it would use its own (`engine`).

mod dump;
mod level;
mod materials;
mod scene;
mod sky;
mod sun;

use std::sync::Mutex;

use windows::Win32::Graphics::{
    Direct3D11::*,
    Direct3D12::*,
    Dxgi::Common::*,
};

use crate::{
    config,
    engine::{Effects, Frame, PF_FLOAT_RGBA, PF_R16F, Target},
    gfx::{
        MainView,
        bridge::{self, Bridge, Shared},
        gpu::{Gpu, Pass, Texture, text},
    },
    log, pause, screen, settings, ue, uobject,
};
use dump::Dump;
use scene::{Scene, Traced};
use sun::Suns;

const NOTHING: u32 = u32::MAX;
/// Cells of space whose light is remembered, 16 bytes each.
const MEMORY_ENTRIES: u32 = 1 << 21;

/// `FViewUniformShaderParameters`.
const VIEW_TO_CLIP: usize = 0x1C0;
const PRE_VIEW_TRANSLATION: usize = 0x420;
const PRE_EXPOSURE: usize = 0x814;
const CAMERA_CUT: usize = 0x8AC;
const SUN_COLOR: usize = 0x8C0;
const SUN_DIRECTION: usize = 0x8D0;

macro_rules! pipelines {
    ($($name:ident),*) => {
        struct Pipelines { $($name: Pass),* }
        impl Pipelines {
            /// `newer` may have another version of a shader, for development.
            fn new(gpu: &mut Gpu, newer: impl Fn(&str) -> Option<Vec<u8>>) -> Result<Pipelines, String> {
                Ok(Pipelines { $($name: {
                    let code = newer(stringify!($name));
                    let built_in: &[u8] = include_bytes!(concat!("../../shaders/bin/", stringify!($name), ".dxil"));
                    let uses: &[u8; 16] = include_bytes!(concat!("../../shaders/bin/", stringify!($name), ".uses"));
                    gpu.pipeline(stringify!($name), code.as_deref().unwrap_or(built_in), uses)?
                }),* })
            }
        }
    };
}
pipelines!(
    check, prepare, learn, shadow, shadow_tiles, shadow_blur, shadow_time, ambient, ambient_time, ambient_smooth, reflect, mirror_time, mirror_smooth, finish
);

/// Everything that depends on the size of the picture. Pairs take turns: one is this frame's, the other the last one's.
struct Targets {
    size: [u32; 2],
    depth: Shared,
    surface: Shared,
    color: Shared,
    velocity: Shared,
    picture: Shared,
    shadow_out: Shared,
    light_out: Shared,
    open_out: Shared,
    mirror_out: Shared,
    guide: [Texture; 2],
    motion: Texture,
    tiles: Texture,
    shadow: [Texture; 3],
    shadow_history: [Texture; 2],
    ambient: [Texture; 3],
    ambient_history: [Texture; 2],
    ambient_age: [Texture; 2],
    mirror: [Texture; 3],
    mirror_history: [Texture; 2],
    mirror_age: [Texture; 2],
    debug: Texture,
    /// Where the sun's light was the same all around, per 8 x 8 pixels.
    calm: [Texture; 2],
    mirror_rays: RayList,
    sun_rays: RayList,
}

/// How many rays there are in this frame, and the pixels they belong to.
struct RayList {
    buffer: ID3D12Resource,
    uav: u32,
    srv: u32,
    state: std::cell::Cell<D3D12_RESOURCE_STATES>,
}

impl RayList {
    const READ: D3D12_RESOURCE_STATES =
        D3D12_RESOURCE_STATES(D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT.0 | D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE.0);

    fn new(gpu: &mut Gpu, most: u32) -> Result<RayList, String> {
        let size = 16 + most * 4;
        let buffer = gpu.buffer(u64::from(size), D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON)?;
        Ok(RayList { uav: gpu.raw_uav(&buffer, size), srv: gpu.raw_srv(&buffer, size), buffer, state: D3D12_RESOURCE_STATE_COMMON.into() })
    }

    fn change(lists: [&RayList; 2], gpu: &Gpu, to: D3D12_RESOURCE_STATES) {
        gpu.transitions(&lists.map(|list| (&list.buffer, list.state.replace(to), to)));
    }

    /// Empty and ready to be filled.
    fn open(lists: [&RayList; 2], gpu: &mut Gpu) {
        let Some(zero) = gpu.upload(16, 16) else { return };
        zero.write(0, &[0u32, 1, 1, 0]);
        Self::change(lists, gpu, D3D12_RESOURCE_STATE_COPY_DEST);
        for list in lists {
            // SAFETY: own buffers.
            unsafe { gpu.list.CopyBufferRegion(&list.buffer, 0, &zero.resource, zero.offset, 16) };
        }
        Self::change(lists, gpu, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
    }

    fn retire(self, gpu: &mut Gpu) {
        gpu.retire(self.buffer);
        gpu.retire_descriptor(self.uav);
        gpu.retire_descriptor(self.srv);
    }
}

impl Targets {
    fn new(bridge: &Bridge, gpu: &mut Gpu, size: [u32; 2]) -> Result<Targets, String> {
        const LIGHT: DXGI_FORMAT = DXGI_FORMAT_R16G16B16A16_FLOAT;
        fn some<const N: usize>(gpu: &mut Gpu, size: [u32; 2], format: DXGI_FORMAT) -> Result<[Texture; N], String> {
            let list = (0..N).map(|_| gpu.texture(size, format)).collect::<Result<Vec<_>, _>>()?;
            list.try_into().map_err(|_| "textures".into())
        }
        let half = size.map(|s| s.div_ceil(2));
        let small = size.map(|s| s.div_ceil(8));
        Ok(Targets {
            mirror_rays: RayList::new(gpu, size[0] * size[1])?,
            sun_rays: RayList::new(gpu, size[0] * size[1])?,
            calm: some(gpu, small, DXGI_FORMAT_R8_UNORM)?,
            size,
            depth: bridge.shared(gpu, size, DXGI_FORMAT_R32_FLOAT)?,
            surface: bridge.shared(gpu, size, DXGI_FORMAT_R16G16B16A16_UNORM)?,
            color: bridge.shared(gpu, size, DXGI_FORMAT_R8G8B8A8_UNORM)?,
            velocity: bridge.shared(gpu, size, DXGI_FORMAT_R16G16_UNORM)?,
            picture: bridge.shared(gpu, size, LIGHT)?,
            shadow_out: bridge.shared(gpu, size, DXGI_FORMAT_R16G16_FLOAT)?,
            light_out: bridge.shared(gpu, size, LIGHT)?,
            open_out: bridge.shared(gpu, size, DXGI_FORMAT_R16_FLOAT)?,
            mirror_out: bridge.shared(gpu, size, LIGHT)?,
            guide: some(gpu, size, DXGI_FORMAT_R32G32_UINT)?,
            motion: gpu.texture(size, LIGHT)?,
            tiles: gpu.texture(small, DXGI_FORMAT_R16G16_FLOAT)?,
            shadow: some(gpu, size, DXGI_FORMAT_R16G16_FLOAT)?,
            shadow_history: some(gpu, size, DXGI_FORMAT_R16G16_FLOAT)?,
            ambient: some(gpu, half, LIGHT)?,
            ambient_history: some(gpu, half, LIGHT)?,
            ambient_age: some(gpu, half, DXGI_FORMAT_R8_UNORM)?,
            mirror: some(gpu, size, LIGHT)?,
            mirror_history: some(gpu, size, LIGHT)?,
            mirror_age: some(gpu, size, DXGI_FORMAT_R8_UNORM)?,
            debug: gpu.texture(size, DXGI_FORMAT_R8G8B8A8_UNORM)?,
        })
    }

    fn retire(self, gpu: &mut Gpu) {
        for shared in [
            self.depth, self.surface, self.color, self.velocity, self.picture, self.shadow_out, self.light_out, self.open_out, self.mirror_out,
        ] {
            gpu.retire_descriptor(shared.srv);
            gpu.retire_descriptor(shared.uav);
        }
        self.mirror_rays.retire(gpu);
        self.sun_rays.retire(gpu);
        let pairs = [self.guide, self.calm, self.shadow_history, self.ambient_history, self.ambient_age, self.mirror_history, self.mirror_age];
        let triples = [self.shadow, self.ambient, self.mirror];
        for texture in pairs.into_iter().flatten().chain(triples.into_iter().flatten()).chain([self.motion, self.tiles, self.debug]) {
            gpu.retire_texture(texture);
        }
    }
}

/// The constants of the frame, as `Own` in common.hlsli.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Own {
    depth: u32,
    surface: u32,
    color: u32,
    velocity: u32,
    guide: u32,
    motion: u32,
    old_guide: u32,
    calm: u32,
    noise: u32,
    old_picture: u32,
    sky: u32,
    count: u32,
    sun_to: [f32; 3],
    sun_spread: f32,
    sun: [f32; 3],
    sun_bounce: f32,
    ball: [f32; 4],
    ball_move: [f32; 3],
    pixel_size: f32,
    old_exposure: f32,
    ambient_reach: f32,
    roughness_limit: f32,
    sky_mips: f32,
    size: [u32; 2],
    old_valid: [f32; 2],
    memory: u32,
    memory_size: u32,
    learned: u32,
    epoch: u32,
    ball_shine: f32,
}

struct State {
    settings: config::RayTracing,
    version: u32,
    gpu: Gpu,
    bridge: Bridge,
    /// Where the Direct3D 11 library is.
    module: std::ops::Range<usize>,
    pipelines: Pipelines,
    targets: Option<Targets>,
    scene: Scene,
    suns: Suns,
    noise: Texture,
    noise_ready: bool,
    /// Textures of the engine's own kind, for its passes to read.
    light: Target,
    open: Target,
    mirror: Target,
    memory: (ID3D12Resource, u32),
    counts: ID3D12Resource,
    counts_uav: u32,
    counts_back: ID3D12Resource,
    dump: Option<Dump>,
    frame: u64,
    main: MainView,
    /// The view whose results are ready in this frame.
    ready: usize,
    old_exposure: f32,
    old_scene: usize,
    timings: std::collections::BTreeMap<&'static str, (f64, u32)>,
    since: std::time::Instant,
}

pub struct RayTracing {
    /// Nothing before the first frame with ray tracing; an error for good if there can't be any.
    state: Mutex<Option<Result<State, ()>>>,
}

static RAY_TRACING: RayTracing = RayTracing { state: Mutex::new(None) };

/// What the renderer's hooks call.
pub fn effects() -> &'static dyn Effects {
    &RAY_TRACING
}

impl State {
    fn new(sample: &ID3D11Texture2D) -> Result<State, String> {
        // SAFETY: a live texture of the engine.
        let device = unsafe { sample.GetDevice() }.map_err(text)?;
        let adapter = bridge::adapter(&device)?;
        let mut gpu = Gpu::new(&adapter, 48 << 20)?;
        if let Some(lack) = gpu.card.lacks_for_rays() {
            return Err(format!("the graphics card, its driver or this Windows has no {lack}"));
        }
        let bridge = Bridge::new(&device, &gpu)?;
        let dump = Dump::from_environment();
        let pipelines = Pipelines::new(&mut gpu, |name| dump.as_ref()?.shader(name))?;
        let counts = gpu.buffer(256, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON)?;
        let counts_uav = gpu.raw_uav(&counts, 64);
        let counts_back = gpu.readback_buffer(256)?;
        let memory = gpu.buffer(u64::from(MEMORY_ENTRIES) * 16, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COMMON)?;
        let memory_uav = gpu.raw_uav(&memory, MEMORY_ENTRIES * 16);
        let noise = gpu.texture([64, 64], DXGI_FORMAT_R16G16B16A16_UNORM)?;
        Ok(State {
            module: module_of(&device).ok_or("the Direct3D 11 library was not found")?,
            settings: settings::get().ray_tracing,
            version: settings::version(),
            bridge,
            pipelines,
            targets: None,
            scene: Scene::new(),
            suns: Suns::default(),
            noise,
            noise_ready: false,
            light: Target::default(),
            open: Target::default(),
            mirror: Target::default(),
            memory: (memory, memory_uav),
            counts,
            counts_uav,
            counts_back,
            dump,
            frame: 0,
            main: MainView::default(),
            ready: 0,
            old_exposure: 0.0,
            old_scene: 0,
            timings: Default::default(),
            since: std::time::Instant::now(),
            gpu,
        })
    }

    /// Traces the frame. True if there is ambient light for the engine.
    fn frame(&mut self, frame: &Frame) -> Result<bool, String> {
        self.ready = 0;
        self.new_settings();
        if !self.settings.enabled || !self.main.is(frame) {
            return Ok(false);
        }
        let size = [frame.rect[2] as u32, frame.rect[3] as u32];
        let picture = frame.old_picture();
        // Where the view was in it, and how much of it a pixel of this frame covers: the picture may be bigger than what is
        // drawn.
        let part = picture.as_ref().map_or([0.0; 4], |(_, whole, rect)| {
            let [w, h] = whole.map(|w| w as f32);
            [rect[0] as f32 / w, rect[1] as f32 / h, rect[2] as f32 / size[0] as f32 / w, rect[3] as f32 / size[1] as f32 / h]
        });
        let sources = [
            frame.depth_view(), frame.gbuffer_view(0), frame.gbuffer_view(1), frame.gbuffer_view(2), frame.velocity_view(), picture.map(|(view, _, _)| view),
        ];
        if sources[..4].iter().any(Option::is_none) {
            return Ok(false);
        }
        if self.targets.as_ref().is_none_or(|t| t.size != size) {
            self.gpu.idle();
            if let Some(old) = self.targets.take() {
                old.retire(&mut self.gpu);
            }
            self.targets = Some(Targets::new(&self.bridge, &mut self.gpu, size)?);
            self.old_exposure = 0.0;
            log!("ray tracing: {}x{}", size[0], size[1]);
        }
        self.frame += 1;
        if let Some(dump) = &mut self.dump {
            dump.frame();
        }
        self.bridge.compute_queue(&mut self.gpu, screen::generates())?;
        self.gpu.begin()?;
        self.collect_timings();
        self.bring_noise()?;
        let Some(targets) = &self.targets else { return Ok(false) };
        self.bridge.enter();
        self.bridge.pack(&sources, [&targets.depth, &targets.surface, &targets.color, &targets.velocity, &targets.picture], frame.rect, part);
        self.bridge.leave();
        self.scene.with_sky = settings::get().ray_tracing.check;
        let traced = self.scene.update(&mut self.gpu, &self.bridge.device, &self.bridge.context, &self.module, frame)?;
        self.bridge.hand_over()?;
        if let Some(traced) = &traced {
            self.trace(frame, traced, sources[5].is_some());
        }
        self.gpu.end(&mut self.bridge)?;
        self.bridge.take_back()?;
        if traced.is_none() {
            return Ok(false);
        }

        let whole = {
            let mut description = D3D11_TEXTURE2D_DESC::default();
            // SAFETY: a live texture.
            unsafe { frame.depth().ok_or("no depth")?.GetDesc(&mut description) };
            [description.Width as i32, description.Height as i32]
        };
        // SAFETY: render thread, with this frame's command list.
        let made = unsafe {
            self.light.ensure(frame.commands, whole, PF_FLOAT_RGBA)
                && self.open.ensure(frame.commands, whole, PF_R16F)
                && self.mirror.ensure(frame.commands, whole, PF_FLOAT_RGBA)
        };
        if !made {
            return Err("the engine gave no targets".into());
        }
        frame.flush();
        let Some(targets) = &self.targets else { return Ok(false) };
        for (to, from) in [(&self.light, &targets.light_out), (&self.open, &targets.open_out), (&self.mirror, &targets.mirror_out)] {
            if let Some(texture) = to.texture() {
                self.bridge.copy_out(&texture, from, frame.rect);
            }
        }
        self.ready = frame.view;
        Ok(self.settings.ambient)
    }

    fn new_settings(&mut self) {
        let version = settings::version();
        if version == self.version {
            return;
        }
        self.version = version;
        self.settings = settings::get().ray_tracing;
        if !self.settings.enabled || !self.settings.shadows {
            self.suns.restore();
        }
        self.old_exposure = 0.0;
        // In tests, new settings also bring new shaders.
        if let Some(dump) = &self.dump {
            self.gpu.idle();
            match Pipelines::new(&mut self.gpu, |name| dump.shader(name)) {
                Ok(pipelines) => self.pipelines = pipelines,
                Err(e) => log!("ray tracing: {e}"),
            }
        }
    }

    /// The noise texture is filled once.
    fn bring_noise(&mut self) -> Result<(), String> {
        static NOISE: &[u8] = include_bytes!("../../shaders/bin/noise.bin");
        if self.noise_ready {
            return Ok(());
        }
        let footprint = D3D12_SUBRESOURCE_FOOTPRINT { Format: DXGI_FORMAT_R16G16B16A16_UNORM, Width: 64, Height: 64, Depth: 1, RowPitch: 512 };
        let upload = self.gpu.upload(NOISE.len() as u64, 512).ok_or("no upload memory")?;
        upload.write(0, NOISE);
        self.gpu.copy_to_texture(&upload, footprint, &self.noise.resource, 0);
        self.noise_ready = true;
        Ok(())
    }

    fn trace(&mut self, frame: &Frame, traced: &Traced, has_picture: bool) {
        let Some(t) = &self.targets else { return };
        let gpu = &mut self.gpu;
        let (new, old) = ((self.frame & 1) as usize, (self.frame & 1 ^ 1) as usize);
        let exposure: f32 = frame.parameter(PRE_EXPOSURE);
        let fresh = self.old_exposure <= 0.0 || self.old_scene != frame.scene || frame.parameter::<f32>(CAMERA_CUT) != 0.0;
        let shift: [f32; 3] = frame.parameter(PRE_VIEW_TRANSLATION);
        let sun = self.suns.current(frame.scene);
        let ball = self.scene.ball_now();
        let own = Own {
            depth: t.depth.srv,
            surface: t.surface.srv,
            color: t.color.srv,
            velocity: t.velocity.srv,
            guide: t.guide[new].srv,
            motion: t.motion.srv,
            old_guide: t.guide[old].srv,
            calm: t.calm[old].srv,
            noise: self.noise.srv,
            old_picture: if has_picture { t.picture.srv } else { NOTHING },
            sky: self.scene.sky.map().map_or(NOTHING, |(view, _)| view),
            count: self.frame as u32,
            sun_to: frame.parameter(SUN_DIRECTION),
            sun_spread: sun.spread * self.settings.sun_size,
            sun: frame.parameter(SUN_COLOR),
            sun_bounce: if sun.movable { 1.0 } else { 0.0 },
            ball: ball.map_or([0.0; 4], |b| [b.center[0] + shift[0], b.center[1] + shift[1], b.center[2] + shift[2], b.radius]),
            ball_move: ball.map_or([0.0; 3], |b| b.moved),
            pixel_size: 2.0 / (frame.parameter::<f32>(VIEW_TO_CLIP) * t.size[0] as f32),
            old_exposure: if fresh { 1.0 } else { exposure / self.old_exposure },
            ambient_reach: self.settings.ambient_reach,
            roughness_limit: self.settings.roughness_limit,
            sky_mips: self.scene.sky.map().map_or(0.0, |(_, mips)| mips),
            size: t.size,
            old_valid: [if fresh { 0.0 } else { 1.0 }; 2],
            memory: self.memory.1,
            memory_size: MEMORY_ENTRIES,
            learned: self.scene.materials.learned(),
            epoch: self.scene.epoch,
            ball_shine: self.settings.ball_shine.clamp(0.0, 1.0),
        };
        self.old_exposure = exposure;
        self.old_scene = frame.scene;
        let mut view = *frame.parameter_bytes();
        for (bytes, value) in view[pause::CLIP_TO_OLD_CLIP..].chunks_exact_mut(4).zip(frame.clip_to_old_clip()) {
            bytes.copy_from_slice(&value.to_le_bytes());
        }
        gpu.read_by_all(&[
            own.depth, own.surface, own.color, own.velocity, own.guide, own.motion, own.old_guide, own.calm, own.noise, own.old_picture, own.sky,
        ]);
        let view = gpu.constants(&view);
        let own = gpu.constants(&[own]);
        // SAFETY: the root signature of the shaders, with addresses of live buffers.
        unsafe {
            let list = &gpu.list;
            list.SetComputeRootConstantBufferView(1, view);
            list.SetComputeRootConstantBufferView(2, own);
            list.SetComputeRootShaderResourceView(3, traced.top);
            list.SetComputeRootShaderResourceView(4, traced.surfaces);
            list.SetComputeRootShaderResourceView(5, traced.geometry);
        }
        let (p, size, s) = (&self.pipelines, t.size, &self.settings);
        // Which pixel of each 2 x 2 gets a ray: another one in each frame.
        const ORDER: [[u32; 2]; 4] = [[0, 0], [1, 1], [1, 0], [0, 1]];
        let [now, before] = [ORDER[(self.frame & 3) as usize], ORDER[((self.frame + 3) & 3) as usize]];
        let half = size.map(|s| s.div_ceil(2));
        let lists = [&t.mirror_rays, &t.sun_rays];
        RayList::open(lists, gpu);
        let list = |list: &RayList, on: bool| if on { list.uav } else { NOTHING };
        let numbers = [
            t.guide[new].uav, t.motion.uav, t.mirror[0].uav, t.shadow[0].uav,
            list(&t.mirror_rays, s.reflections), list(&t.sun_rays, s.shadows), now[0] | now[1] << 1,
        ];
        gpu.run("prepare", &p.prepare, &numbers, size);
        RayList::change(lists, gpu, RayList::READ);
        if s.reflections || s.ambient {
            gpu.run("learn", &p.learn, &[], [size[0].div_ceil(4), size[1].div_ceil(4)]);
        }
        let rays = |gpu: &mut Gpu| {
            if s.shadows {
                gpu.run_counted("shadow", &p.shadow, &[t.shadow[0].uav, t.sun_rays.srv], &t.sun_rays.buffer);
            }
            if s.ambient {
                gpu.run("ambient", &p.ambient, &[t.ambient[0].uav, 0, 0, 0, 0, 0, 0, 0, now[0], now[1]], half);
            }
            if s.reflections {
                gpu.run_counted("reflect", &p.reflect, &[t.mirror[0].uav, t.mirror_rays.srv], &t.mirror_rays.buffer);
            }
        };
        if s.stats { rays(gpu) } else { gpu.beside("rays", rays) }
        if s.shadows {
            gpu.run("shadow tiles", &p.shadow_tiles, &[t.shadow[0].srv, t.tiles.uav], size);
        }

        let smooth = |gpu: &mut Gpu| {
            if s.shadows {
                gpu.run("shadow blur", &p.shadow_blur, &[t.shadow[0].srv, t.shadow[1].uav, t.tiles.srv, t.calm[new].uav], size);
            }
            if s.ambient {
                let [age, old_age] = [&t.ambient_age[new], &t.ambient_age[old]];
                let numbers = [t.ambient[0].srv, t.ambient_history[old].srv, old_age.srv, t.ambient[1].uav, 30, age.uav, 0, 0, now[0], now[1], before[0], before[1]];
                gpu.run("ambient time", &p.ambient_time, &numbers, half);
            }
            if s.reflections {
                let [age, old_age] = [&t.mirror_age[new], &t.mirror_age[old]];
                gpu.run("mirror time", &p.mirror_time, &[t.mirror[0].srv, t.mirror_history[old].srv, old_age.srv, t.mirror_history[new].uav, 16, age.uav], size);
            }
        };
        if s.stats { smooth(gpu) } else { gpu.beside("time", smooth) }
        let smooth = |gpu: &mut Gpu| {
            if s.shadows {
                gpu.run("shadow time", &p.shadow_time, &[t.shadow[1].srv, t.shadow_history[old].srv, t.shadow_history[new].uav], size);
            }
            if s.ambient {
                let step = |from: &Texture, to: &Texture, step: u32| [from.srv, to.uav, t.ambient_age[new].srv, step, 0, 0, 0, 0, now[0], now[1]];
                gpu.run("ambient smooth", &p.ambient_smooth, &step(&t.ambient[1], &t.ambient_history[new], 1), half);
            }
            if s.reflections {
                gpu.run("mirror smooth", &p.mirror_smooth, &[t.mirror_history[new].srv, t.mirror[1].uav, t.mirror_age[new].srv, 0, 0], size);
            }
        };
        if s.stats { smooth(gpu) } else { gpu.beside("smooth", smooth) }
        let step = |from: &Texture, to: &Texture, step: u32| [from.srv, to.uav, t.ambient_age[new].srv, step, 0, 0, 0, 0, now[0], now[1]];
        let smooth = |gpu: &mut Gpu| {
            if s.ambient {
                gpu.run("ambient smooth", &p.ambient_smooth, &step(&t.ambient_history[new], &t.ambient[2], 2), half);
            }
            if s.reflections {
                gpu.run("mirror smooth", &p.mirror_smooth, &[t.mirror[1].srv, t.mirror[2].uav, t.mirror_age[new].srv, 0, 1], size);
            }
        };
        if s.stats { smooth(gpu) } else { gpu.beside("smooth", smooth) }
        if s.ambient {
            gpu.run("ambient smooth", &p.ambient_smooth, &step(&t.ambient[2], &t.ambient[1], 4), half);
        }
        let numbers = [
            t.shadow_history[new].srv, t.ambient[1].srv, t.mirror[2].srv, 0,
            t.shadow_out.uav, t.light_out.uav, t.open_out.uav, t.mirror_out.uav,
            now[0], now[1],
        ];
        gpu.run("finish", &p.finish, &numbers, size);
        if s.check {
            gpu.run("check", &p.check, &[t.depth.srv, t.debug.uav, self.counts_uav], size);
            gpu.transition(&self.counts, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE);
            // SAFETY: own buffers.
            unsafe { gpu.list.CopyBufferRegion(&self.counts_back, 0, &self.counts, 0, 64) };
            gpu.transition(&self.counts, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        }
        if let Some(dump) = self.dump.as_mut().filter(|d| d.is_wanted()) {
            let shared = [
                ("depth", &t.depth), ("surface", &t.surface), ("color", &t.color), ("velocity", &t.velocity), ("picture", &t.picture),
                ("shadow", &t.shadow_out), ("light", &t.light_out), ("open", &t.open_out), ("mirror", &t.mirror_out),
            ];
            for (name, texture) in shared {
                dump.resource(gpu, name, &texture.resource, D3D12_RESOURCE_STATE_COMMON);
            }
            for (name, texture) in [("debug", &t.debug), ("motion", &t.motion), ("shadow_raw", &t.shadow[0]), ("ambient_raw", &t.ambient[0]), ("mirror_raw", &t.mirror[0]), ("mirror_time", &t.mirror_history[new]), ("ambient_time", &t.ambient_history[new])] {
                dump.texture(gpu, name, texture);
            }
        }
        if s.check && self.frame.is_multiple_of(120) {
            self.report_check();
        }
    }

    /// The counters only grow; the difference to the last report is what counts.
    fn report_check(&mut self) {
        static LAST: Mutex<[u32; 5]> = Mutex::new([0; 5]);
        let mut now = [0u32; 5];
        // SAFETY: own readback buffer; a torn value only spoils one line of the log.
        unsafe {
            let mut data = std::ptr::null_mut();
            if self.counts_back.Map(0, None, Some(&mut data)).is_ok() {
                std::ptr::copy_nonoverlapping(data.cast::<u32>(), now.as_mut_ptr(), 5);
                self.counts_back.Unmap(0, None);
            }
        }
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        let d: Vec<f64> = now.iter().zip(last.iter()).map(|(n, l)| f64::from(n.wrapping_sub(*l))).collect();
        *last = now;
        let solid = (d[1] + d[2] + d[4]).max(1.0);
        log!(
            "check: {:.2}% of the solid pixels match, {:.2}% missing, {:.2}% in front; {:.2}% of the sky covered",
            d[1] / solid * 100.0, d[2] / solid * 100.0, d[4] / solid * 100.0, d[3] / (d[0] + d[3]).max(1.0) * 100.0
        );
    }

    fn collect_timings(&mut self) {
        let mut whole = 0.0;
        for (name, ms) in &self.gpu.timings {
            let entry = self.timings.entry(name).or_default();
            entry.0 += ms;
            whole += ms;
        }
        let entry = self.timings.entry("(all)").or_default();
        entry.0 += whole;
        entry.1 += 1;
        if self.settings.stats && self.since.elapsed().as_secs_f64() > 2.0 {
            let count = f64::from(self.timings.get("(all)").map_or(1, |e| e.1).max(1));
            let text: Vec<String> = self.timings.iter().map(|(name, (sum, _))| format!("{name} {:.2}", sum / count)).collect();
            let fps = count / self.since.elapsed().as_secs_f64();
            log!("ray tracing at {fps:.1} fps, ms: {}", text.join(", "));
            self.since = std::time::Instant::now();
            self.timings.clear();
        }
    }
}

impl RayTracing {
    fn with<T>(&self, work: impl FnOnce(&mut State) -> Result<T, String>) -> Option<T> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(Ok(state)) = guard.as_mut() else { return None };
        match work(state) {
            Ok(value) => Some(value),
            Err(e) => {
                settings::rule_out(settings::Part::RayTracing, &e);
                state.suns.restore();
                *guard = Some(Err(()));
                None
            }
        }
    }
}

impl Effects for RayTracing {
    fn before_lights(&self, frame: &Frame) -> bool {
        if !uobject::ready() {
            return false;
        }
        if !settings::get().ray_tracing.enabled {
            // Whoever switched it off gets the engine's own light back.
            self.with(|state| {
                state.ready = 0;
                state.new_settings();
                Ok(())
            });
            return false;
        }
        frame.flush();
        {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.is_none() {
                let Some(sample) = frame.depth() else { return false };
                *guard = Some(State::new(&sample).map_err(|e| settings::rule_out(settings::Part::RayTracing, &e)));
            }
        }
        self.with(|state| state.frame(frame)).unwrap_or(false)
    }

    fn indirect(&self) -> Option<[usize; 2]> {
        self.with(|state| Ok((state.ready != 0 && state.settings.ambient).then_some([state.light.pooled, state.open.pooled]))).flatten()
    }

    fn has_shadows(&self, light: usize) -> bool {
        self.with(|state| Ok(state.settings.shadows && state.suns.is_sun(light))).unwrap_or(false)
    }

    fn shadows(&self, frame: &Frame, light: usize, mask: &ID3D11Texture2D) {
        self.with(|state| {
            let direction = frame.parameter(SUN_DIRECTION);
            // SAFETY: render thread, a light that is being drawn.
            if state.settings.shadows && !unsafe { state.suns.meet(frame.scene, light, direction) } {
                return Ok(());
            }
            if !state.settings.shadows || state.ready != frame.view {
                return Ok(());
            }
            let Some(targets) = &state.targets else { return Ok(()) };
            frame.flush();
            state.bridge.enter();
            let result = state.bridge.write_mask(mask, &targets.shadow_out, frame.rect);
            state.bridge.leave();
            result
        });
    }

    fn reflections(&self) -> Option<usize> {
        self.with(|state| Ok((state.ready != 0 && state.settings.reflections).then_some(state.mirror.pooled))).flatten()
    }
}

/// The addresses of the library that an object's functions are in.
fn module_of(device: &ID3D11Device) -> Option<std::ops::Range<usize>> {
    use windows::{
        Win32::{
            Foundation::HMODULE,
            System::LibraryLoader::{GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleHandleExW},
        },
        core::{Interface, PCWSTR},
    };
    // SAFETY: the first field of a COM object is its table of functions, which is inside a loaded library.
    unsafe {
        let vtable = *(device.as_raw() as *const usize);
        let mut module = HMODULE::default();
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(vtable as *const u16),
            &mut module,
        )
        .ok()?;
        let base = module.0 as usize;
        Some(base..base + ue::image_size(base))
    }
}
