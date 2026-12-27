//! Where the mod enters the renderer (Unreal Engine 4.23, deferred shading, render thread).
//!
//! `FDeferredShadingSceneRenderer::Render` calls one function per stage. This module leads some of these calls to the
//! mod, which then calls the engine's function itself, before or after its own work:
//! - `RenderDiffuseIndirectAndAmbientOcclusion`: the G-buffer is complete, no light is drawn yet. Everything is traced here.
//!   Inside it, `RenderScreenSpaceDiffuseIndirect` takes the mod's ambient light instead.
//! - `RenderShadowProjections`, called by `RenderLights` for each light with shadows: the sun's shadow mask.
//! - `AddTemporalAAPass`, called by `FRCPassPostProcessTemporalAA::Process`: FSR makes the picture instead.
//! - `FPostProcessing::Process`: after it the picture is complete, except for the menus.
//! - `RenderScreenSpaceReflections`, called by `RenderDeferredReflectionsAndSkyLighting`: the reflections.
//!
//! Functions are found by their first bytes, each of which is unique in the exe, and a call is only redirected if there is
//! exactly one from the expected caller to the expected function. Offsets into the engine's objects are checked against
//! what they must hold before anything is used.

use std::{
    ffi::c_void,
    sync::{
        OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use windows::{
    Win32::Graphics::Direct3D11::{D3D11_TEXTURE2D_DESC, ID3D11Resource, ID3D11ShaderResourceView, ID3D11Texture2D},
    core::{Interface, PCWSTR, w},
};

use crate::{log, pause, settings, ue};

const RENDER: &str = "40 55 53 56 57 41 56 41 57 48 8D AC 24 78 FA FF FF";
const INDIRECT: &str = "40 55 53 57 41 55 48 8D AC 24 18 FC FF FF";
const LIGHTS: &str = "4C 8B DC 55 41 56 49 8D AB 28 F6 FF FF";
const SHADOW_PROJECTIONS: &str = "4C 89 4C 24 20 53 55 56 57 41 54 41 56 41 57 48 83 EC 50";
const REFLECTIONS_AND_SKY: &str = "40 55 53 56 41 54 41 56 48 8D AC 24 30 FA FF FF";
const REFLECTIONS: &str = "48 8B C4 48 89 58 18 55 56 57 41 54 41 55 41 56 41 57 48 8D A8 38 FE FF FF 48 81 EC 90 02 00 00 0F 29 70 B8 0F 29 78 A8 44 0F 29 40 98";
const SCREEN_INDIRECT: &str = "48 8B C4 48 89 58 08 48 89 70 10 48 89 78 18 55 41 54 41 55 41 56 41 57 48 8D 68 A9";
const HAS_SCREEN_INDIRECT: &str = "48 89 5C 24 08 57 48 83 EC 20 48 8B 05 ?? ?? ?? ?? 48 8B F9 83 78 04 00";
const SORT_LIGHTS: &str = "48 8B C4 48 89 50 10 48 89 48 08 55 56 41 56 41 57";
const HAS_SHADOWS: &str = "48 89 5C 24 08 48 89 6C 24 10 48 89 74 24 18 57 41 54 41 55 41 56 41 57 48 83 EC 20 4C 8B E9 48 8B DA";
const TEMPORAL_AA: &str = "48 89 5C 24 18 55 56 57 41 54 41 55 41 56 41 57 48 8D AC 24 80 FD FF FF 48 81 EC 80 03 00 00 48 8B 05 ?? ?? ?? ??";
const ADD_TEMPORAL_AA: &str = "48 8B C4 55 53 56 57 41 54 41 55 41 56 41 57 48 8D A8 98 FC FF FF 48 81 EC 28 04 00 00 0F 29 70 A8 0F 29 78 98 44 0F 29 40 88 44 0F 29 88 78 FF FF FF 44 0F 29 90 68 FF FF FF 44 0F 29 98 58 FF FF FF 44 0F 29 A0 48 FF FF FF 44 0F 29 A8 38 FF FF FF 48 8B 05 ?? ?? ?? ?? 48 33 C4 48 89 85 90 02 00 00 8B 01";
const POST_PROCESSING: &str = "4C 8B DC 55 49 8D AB 08 F6 FF FF 48 81 EC F0 0A 00 00";
const REGISTER_TEXTURE: &str = "48 89 5C 24 18 55 56 57 41 56 41 57 48 83 EC 30 48 8B 1A";
const FIND_FREE_ELEMENT: &str = "40 55 53 56 57 41 54 41 55 41 56 48 8D AC 24 00 FF FF FF";
/// cmp [r14+14h], ecx; jbe +15; mov rdx, r14; lea rcx, [GRHICommandList]; call ExecuteList
const FLUSH: &str = "41 39 4E 14 76 0F 49 8B D6 48 8D 0D ?? ?? ?? ?? E8";
/// mov rdx, x; ...; the pool, as the first argument of the function that finds a free element.
const LEA_RCX: [u8; 3] = [0x48, 0x8D, 0x0D];

/// Pixel formats and texture flags of the engine.
pub const PF_FLOAT_RGBA: u32 = 10;
pub const PF_R16F: u32 = 21;
/// The mod's targets, in the engine's tools.
const NAME: PCWSTR = w!("nuts");
const RENDER_TARGET_SHADER_RESOURCE_UAV: u32 = 1 | 1 << 3 | 1 << 16;

/// Offsets into `FSceneRenderTargets`, `FSceneRenderer` and `FViewInfo`.
const DEPTH: usize = 0x58;
const VELOCITY: usize = 0x68;
const GBUFFER_A: usize = 0x90;
const RENDERER_SCENE: usize = 0x8;
const RENDERER_VIEWS: usize = 0xA0;
const VIEW_SIZE: usize = 0x4900;
const VIEW_RECT: usize = 0x1548;
const VIEW_STATE: usize = 0x1558;
const VIEW_PARAMETERS: usize = 0x1560;
/// `FTAAPassParameters`: which pass, the input's and the output's rectangle (minimum and maximum), and the picture.
const TAA_PASS: usize = 0x0;
const TAA_INPUT: usize = 0xC;
const TAA_OUTPUT: usize = 0x1C;
const TAA_DIVISOR: usize = 0x2C;
const TAA_COLOR: usize = 0x30;
/// `ETAAPassConfig`: the picture as a whole, at the size it was drawn in or at another.
const TAA_MAIN: i32 = 0;
const TAA_MAIN_UPSAMPLING: i32 = 1;
/// `FRDGTexture`: the pooled target of one that comes from outside, and its size.
const GRAPH_TEXTURE_SIZE: usize = 0x3C;
const GRAPH_TEXTURE_TARGET: usize = 0x78;
/// `FSceneTextureParameters`.
const TEXTURES_DEPTH: usize = 0x8;
const TEXTURES_VELOCITY: usize = 0x10;
/// Methods of `IPooledRenderTarget`.
const SLOT_ADD_REF: usize = 6;
const SLOT_RELEASE: usize = 7;
/// `FViewUniformShaderParameters`: size, and where the view's size in pixels is in it.
pub const PARAMETERS_SIZE: usize = 0xC60;
const PARAMETERS_VIEW_SIZE: usize = 0x7E0;

type StageFn = unsafe extern "system" fn(*mut c_void, *mut c_void);
type ProjectionsFn = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void, *mut c_void) -> usize;
type ReflectionsFn = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void, u32, bool, *mut [usize; 3]);
type ScreenIndirectFn = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void, *mut [usize; 3]);
type HasScreenIndirectFn = unsafe extern "system" fn(*mut c_void) -> bool;
type HasShadowsFn = unsafe extern "system" fn(*mut c_void, *mut c_void) -> bool;
type RegisterFn = unsafe extern "system" fn(*mut c_void, *const usize, *const u16) -> usize;
type FindFreeFn = unsafe extern "system" fn(usize, *mut c_void, *const TargetDescription, *mut usize, *const u16, bool, u32, bool) -> bool;
type TemporalAaFn = unsafe extern "system" fn(
    *mut c_void, *mut [usize; 3], *mut c_void, *mut c_void, *mut c_void, *mut c_void, *mut History,
) -> *mut [usize; 3];
type PostProcessingFn = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void);
type FlushFn = unsafe extern "system" fn(usize, *mut c_void);

struct Engine {
    indirect: usize,
    projections: usize,
    reflections: usize,
    screen_indirect: usize,
    has_screen_indirect: usize,
    has_shadows: usize,
    temporal_aa: usize,
    post_processing: usize,
    /// Offset of the picture that temporal anti-aliasing kept from the previous frame, in `FViewInfo`.
    old_picture: usize,
    register: usize,
    find_free: usize,
    pool: usize,
    scene_targets: usize,
    flush: usize,
    command_list: usize,
}

static ENGINE: OnceLock<Engine> = OnceLock::new();

/// What the mod does at each stage. All of it runs on the render thread, and a panic in it ends the effect, not the game.
pub trait Effects: Sync {
    /// Everything that comes before the lights. True if there is ambient light for `indirect` to pick up.
    fn before_lights(&self, frame: &Frame) -> bool;
    /// The ambient light: a color target and an occlusion target.
    fn indirect(&self) -> Option<[usize; 2]>;
    /// Whether the mod has the shadows of this light (`FLightSceneInfo`), so that the engine doesn't leave them out.
    fn has_shadows(&self, light: usize) -> bool;
    /// The shadows of a light are complete in `mask`.
    fn shadows(&self, frame: &Frame, light: usize, mask: &ID3D11Texture2D);
    /// The reflections, in a color target.
    fn reflections(&self) -> Option<usize>;
}

/// The scene is drawn, without the lens effects and what comes on top.
pub struct Picture {
    pub frame: Frame,
    /// The view in the output, minimum and size, and the size that the output has to have.
    pub output: [i32; 4],
    pub extent: [i32; 2],
    pub color: ID3D11ShaderResourceView,
    pub depth: ID3D11ShaderResourceView,
    /// Only where something moved; nothing if nothing did.
    pub velocity: Option<ID3D11ShaderResourceView>,
    /// Nothing is left of the previous frame.
    pub cut: bool,
}

pub trait Upscaler: Sync {
    /// The finished picture, as a pooled target of the size `extent`. Nothing: the engine does it itself.
    fn upscale(&self, picture: &Picture) -> Option<usize>;
    /// The picture is in the game's window, still without the menus.
    fn drawn(&self, frame: &Frame);
}

static EFFECTS: OnceLock<&'static dyn Effects> = OnceLock::new();
static UPSCALER: OnceLock<&'static dyn Upscaler> = OnceLock::new();
static FAILED: AtomicBool = AtomicBool::new(false);
static UPSCALER_FAILED: AtomicBool = AtomicBool::new(false);
static HAS_INDIRECT: AtomicBool = AtomicBool::new(false);
/// The renderer that is drawing, for the stages that don't get it.
static RENDERER: AtomicUsize = AtomicUsize::new(0);

fn engine() -> &'static Engine {
    ENGINE.get().expect("the hooks are installed after the engine is found")
}

/// Runs a part of the mod inside the engine. After a panic, which the log has, nothing of the mod runs in here again.
fn guarded<T>(work: impl FnOnce(&'static dyn Effects) -> T) -> Option<T> {
    if FAILED.load(Ordering::Relaxed) {
        return None;
    }
    let effects = *EFFECTS.get()?;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(effects)));
    if result.is_err() {
        FAILED.store(true, Ordering::Relaxed);
        settings::rule_out(settings::Part::RayTracing, "it failed, see above");
    }
    result.ok()
}

fn found(name: &str, code: Option<usize>) -> Result<usize, String> {
    code.ok_or_else(|| format!("{name} not found"))
}

/// Finds the engine's functions and leads the calls to the mod. Call it before the engine draws.
pub fn install(effects: &'static dyn Effects, upscaler: &'static dyn Upscaler) -> Result<(), String> {
    let function = |name: &str, code: &str| found(name, ue::find_code(&ue::pattern(code)));
    let render = function("Render", RENDER)?;
    let indirect = function("RenderDiffuseIndirectAndAmbientOcclusion", INDIRECT)?;
    let lights = function("RenderLights", LIGHTS)?;
    let projections = function("RenderShadowProjections", SHADOW_PROJECTIONS)?;
    let reflections_and_sky = function("RenderDeferredReflectionsAndSkyLighting", REFLECTIONS_AND_SKY)?;
    let reflections = function("RenderScreenSpaceReflections", REFLECTIONS)?;
    let screen_indirect = function("RenderScreenSpaceDiffuseIndirect", SCREEN_INDIRECT)?;
    let has_screen_indirect = function("ShouldRenderScreenSpaceDiffuseIndirect", HAS_SCREEN_INDIRECT)?;
    let sort_lights = function("GatherAndSortLights", SORT_LIGHTS)?;
    let has_shadows = function("CheckForProjectedShadows", HAS_SHADOWS)?;
    let process_temporal_aa = function("FRCPassPostProcessTemporalAA::Process", TEMPORAL_AA)?;
    let temporal_aa = function("AddTemporalAAPass", ADD_TEMPORAL_AA)?;
    let post_processing = function("FPostProcessing::Process", POST_PROCESSING)?;
    let register = function("RegisterExternalTexture", REGISTER_TEXTURE)?;
    let find_free = function("FindFreeElement", FIND_FREE_ELEMENT)?;

    let body = |start: usize| -> Result<(usize, &'static [u8]), String> {
        let end = ue::function_end(start).ok_or("a function has no end")?;
        // SAFETY: code of the exe between the start and the end that its own table gives.
        Ok((start, unsafe { std::slice::from_raw_parts(start as *const u8, end - start) }))
    };
    let call = |name: &str, from: usize, to: usize| -> Result<usize, String> {
        let (start, code) = body(from)?;
        let mut calls = (0..code.len().saturating_sub(5)).filter(|&i| code[i] == 0xE8 && ue::operand(start + i + 1) == to);
        match (calls.next(), calls.next()) {
            (Some(one), None) => Ok(start + one),
            _ => Err(format!("the call of {name} is not where it should be")),
        }
    };
    let calls = [
        (call("RenderDiffuseIndirectAndAmbientOcclusion", render, indirect)?, on_indirect as *const () as usize),
        (call("RenderShadowProjections", lights, projections)?, on_projections as *const () as usize),
        (call("RenderScreenSpaceReflections", reflections_and_sky, reflections)?, on_reflections as *const () as usize),
        (call("RenderScreenSpaceDiffuseIndirect", indirect, screen_indirect)?, on_screen_indirect as *const () as usize),
        (call("ShouldRenderScreenSpaceDiffuseIndirect", indirect, has_screen_indirect)?, on_has_screen_indirect as *const () as usize),
        (call("CheckForProjectedShadows", sort_lights, has_shadows)?, on_has_shadows as *const () as usize),
        (call("AddTemporalAAPass", process_temporal_aa, temporal_aa)?, on_temporal_aa as *const () as usize),
        (call("FPostProcessing::Process", render, post_processing)?, on_post_processing as *const () as usize),
    ];
    // Ends with: return View.PrevViewInfo.TemporalAAHistory.IsValid(), as cmp qword [rdi + x], 0.
    let (start, code) = body(has_screen_indirect)?;
    let at = start + ue::find_first(code, &ue::pattern("48 83 BF ?? ?? ?? ?? 00")).ok_or("the previous picture was not found")?;
    // SAFETY: inside the function.
    let old_picture = unsafe { ((at + 3) as *const i32).read_unaligned() } as usize;
    if old_picture >= VIEW_SIZE {
        return Err("the previous picture is outside the view".into());
    }

    let (start, code) = body(render)?;
    let at = start + ue::find_first(code, &ue::pattern(FLUSH)).ok_or("the flush of the command list was not found")?;
    let (command_list, flush) = (ue::operand(at + 12), ue::operand(at + 17));

    // `FSceneRenderTargets::Get` is the first function that the indirect lighting calls: lea rax, [global]; ret.
    let (start, code) = body(indirect)?;
    let (text, bytes) = ue::section_bytes(b".text").ok_or("no code")?;
    let get = (0..code.len().min(0x100))
        .filter(|&i| code[i] == 0xE8)
        .map(|i| ue::operand(start + i + 1))
        .find(|target| {
            let head = target.checked_sub(text).and_then(|at| bytes.get(at..at + 8));
            head.is_some_and(|head| head[..3] == [0x48, 0x8D, 0x05] && head[7] == 0xC3)
        })
        .ok_or("FSceneRenderTargets::Get was not found")?;
    let scene_targets = ue::operand(get + 3);

    // The pool: the first argument of a call of FindFreeElement that sets it right before.
    let pool = (0x40..bytes.len() - 5)
        .filter(|&i| bytes[i] == 0xE8 && ue::operand(text + i + 1) == find_free)
        .find_map(|i| (i - 0x40..i).rev().find(|&k| bytes[k..k + 3] == LEA_RCX).map(|k| ue::operand(text + k + 3)))
        .ok_or("the pool of render targets was not found")?;

    let found = Engine {
        indirect,
        projections,
        reflections,
        screen_indirect,
        has_screen_indirect,
        has_shadows,
        temporal_aa,
        post_processing,
        old_picture,
        register,
        find_free,
        pool,
        scene_targets,
        flush,
        command_list,
    };
    ENGINE.set(found).map_err(|_| "installed twice")?;
    pause::install();
    let _ = EFFECTS.set(effects);
    let _ = UPSCALER.set(upscaler);
    for (at, hook) in calls {
        if !ue::redirect_call(at, hook) {
            return Err(format!("the call at +{:#x} can't be changed", at - ue::image_base()));
        }
    }
    Ok(())
}

unsafe extern "system" fn on_indirect(renderer: *mut c_void, commands: *mut c_void) {
    RENDERER.store(renderer as usize, Ordering::Relaxed);
    // SAFETY: the render thread's own renderer and command list, during the frame.
    let frame = unsafe { Frame::read(renderer as usize, commands) };
    if let Some(frame) = &frame {
        pause::frame(frame);
    }
    let ready = guarded(|effects| {
        frame.is_some_and(|frame| effects.before_lights(&frame))
    });
    HAS_INDIRECT.store(ready == Some(true), Ordering::Relaxed);
    // SAFETY: the function this call led to, with its own arguments.
    unsafe { std::mem::transmute::<usize, StageFn>(engine().indirect)(renderer, commands) }
}

unsafe extern "system" fn on_has_screen_indirect(view: *mut c_void) -> bool {
    // SAFETY: as above.
    HAS_INDIRECT.load(Ordering::Relaxed) || unsafe { std::mem::transmute::<usize, HasScreenIndirectFn>(engine().has_screen_indirect)(view) }
}

unsafe extern "system" fn on_has_shadows(renderer: *mut c_void, light: *mut c_void) -> bool {
    // SAFETY: as above.
    guarded(|effects| effects.has_shadows(light as usize)) == Some(true)
        || unsafe { std::mem::transmute::<usize, HasShadowsFn>(engine().has_shadows)(renderer, light) }
}

unsafe extern "system" fn on_screen_indirect(builder: *mut c_void, textures: *mut c_void, color: *mut c_void, view: *mut c_void, out: *mut [usize; 3]) {
    if HAS_INDIRECT.load(Ordering::Relaxed) {
        if let Some(Some(targets)) = guarded(|effects| effects.indirect()) {
            // SAFETY: the engine passes its structure for the results; the first two are color and occlusion.
            unsafe {
                (*out)[0] = register(builder, targets[0]);
                (*out)[1] = register(builder, targets[1]);
            }
            return;
        }
    }
    // SAFETY: as above.
    unsafe { std::mem::transmute::<usize, ScreenIndirectFn>(engine().screen_indirect)(builder, textures, color, view, out) }
}

unsafe extern "system" fn on_projections(renderer: *mut c_void, commands: *mut c_void, light: *mut c_void, mask: *mut c_void, injected: *mut c_void) -> usize {
    // SAFETY: as above. Light in fog and glass still comes from the engine's own shadow maps.
    let result = unsafe { std::mem::transmute::<usize, ProjectionsFn>(engine().projections)(renderer, commands, light, mask, injected) };
    guarded(|effects| {
        // SAFETY: `mask` is the pooled target of the shadows.
        unsafe {
            let Some(frame) = Frame::read(renderer as usize, commands) else { return };
            if let Some(texture) = native_texture(mask as usize) {
                effects.shadows(&frame, light as usize, &texture);
            }
        }
    });
    result
}

unsafe extern "system" fn on_reflections(
    builder: *mut c_void, textures: *mut c_void, color: *mut c_void, view: *mut c_void, quality: u32, denoise: bool, out: *mut [usize; 3],
) {
    if let Some(Some(target)) = guarded(|effects| effects.reflections()) {
        // SAFETY: the first result is the color.
        unsafe { (*out)[0] = register(builder, target) };
        return;
    }
    // SAFETY: as above.
    unsafe { std::mem::transmute::<usize, ReflectionsFn>(engine().reflections)(builder, textures, color, view, quality, denoise, out) }
}

/// `FTemporalAAHistory`: what the engine keeps of the picture for the next frame.
#[repr(C)]
struct History {
    targets: [usize; 2],
    size: [i32; 2],
    /// Minimum and maximum.
    rect: [i32; 4],
}

unsafe extern "system" fn on_temporal_aa(
    parameters: *mut c_void, out: *mut [usize; 3], builder: *mut c_void, textures: *mut c_void, view: *mut c_void, old: *mut c_void, new: *mut History,
) -> *mut [usize; 3] {
    if !UPSCALER_FAILED.load(Ordering::Relaxed) {
        let done = std::panic::catch_unwind(|| {
            // SAFETY: the engine's own arguments, on the render thread.
            unsafe { upscale(parameters as usize, builder as usize, textures as usize, view as usize, old as *const History) }
        });
        match done {
            Ok(Some((target, picture))) => {
                // SAFETY: the engine passes its structures for the results; it takes them like those of its own pass.
                unsafe {
                    *out = [register(builder, target), 0, 0];
                    let [x, y, w, h] = picture.output;
                    let before = std::mem::replace(&mut *new, History { targets: [target, 0], size: picture.extent, rect: [x, y, x + w, y + h] });
                    count_reference(target, SLOT_ADD_REF);
                    for target in before.targets {
                        count_reference(target, SLOT_RELEASE);
                    }
                }
                return out;
            }
            Ok(None) => {}
            Err(_) => {
                UPSCALER_FAILED.store(true, Ordering::Relaxed);
                settings::rule_out(settings::Part::Upscaling, "it failed, see above");
                settings::rule_out(settings::Part::FrameGeneration, "FSR failed");
            }
        }
    }
    // SAFETY: the function this call led to, with its own arguments.
    unsafe { std::mem::transmute::<usize, TemporalAaFn>(engine().temporal_aa)(parameters, out, builder, textures, view, old, new) }
}

unsafe extern "system" fn on_post_processing(this: *mut c_void, commands: *mut c_void, view: *mut c_void, velocity: *mut c_void) {
    // SAFETY: the function this call led to, with its own arguments.
    unsafe { std::mem::transmute::<usize, PostProcessingFn>(engine().post_processing)(this, commands, view, velocity) };
    if UPSCALER_FAILED.load(Ordering::Relaxed) {
        return;
    }
    let done = std::panic::catch_unwind(|| {
        // SAFETY: the engine's own arguments, on the render thread.
        if let (Some(upscaler), Some(frame)) = (UPSCALER.get(), unsafe { Frame::of_view(view as usize, 0, commands) }) {
            upscaler.drawn(&frame);
        }
    });
    if done.is_err() {
        UPSCALER_FAILED.store(true, Ordering::Relaxed);
        log!("frame generation is off after this error");
    }
}

/// # Safety
/// `target` must be null or a live `IPooledRenderTarget`.
unsafe fn count_reference(target: usize, slot: usize) {
    if target != 0 {
        unsafe {
            let vtable = *(target as *const *const usize);
            std::mem::transmute::<usize, unsafe extern "system" fn(usize) -> u32>(*vtable.add(slot))(target);
        }
    }
}

/// # Safety
/// The arguments of `AddTemporalAAPass`.
unsafe fn upscale(parameters: usize, builder: usize, textures: usize, view: usize, old: *const History) -> Option<(usize, Picture)> {
    let upscaler = *UPSCALER.get()?;
    unsafe {
        let at = |address: usize| (address as *const usize).read();
        let rect = |offset: usize| {
            let r = ((parameters + offset) as *const [i32; 4]).read_unaligned();
            [r[0], r[1], r[2] - r[0], r[3] - r[1]]
        };
        let pass = ((parameters + TAA_PASS) as *const i32).read();
        if (pass != TAA_MAIN && pass != TAA_MAIN_UPSAMPLING) || ((parameters + TAA_DIVISOR) as *const i32).read() != 1 {
            return None;
        }
        // The command list is the first thing in the graph's builder.
        let frame = Frame::of_view(view, 0, at(builder) as *mut c_void)?;
        if rect(TAA_INPUT) != frame.rect {
            return None;
        }
        let target = |texture: usize| if texture == 0 { 0 } else { at(texture + GRAPH_TEXTURE_TARGET) };
        let color = at(parameters + TAA_COLOR);
        if color == 0 {
            return None;
        }
        let output = rect(TAA_OUTPUT);
        let input_size = ((color + GRAPH_TEXTURE_SIZE) as *const [i32; 2]).read_unaligned();
        // As the engine reckons it: in steps of four, and never smaller than the input.
        let extent = if pass == TAA_MAIN { input_size } else { [0, 1].map(|i| input_size[i].max((output[i + 2] + 3) & !3)) };
        let velocity = target(at(textures + TEXTURES_VELOCITY));
        // Where nothing moves the engine binds a black dot.
        let velocity = native_texture(velocity).filter(|texture| {
            let mut description = D3D11_TEXTURE2D_DESC::default();
            texture.GetDesc(&mut description);
            description.Width as i32 >= input_size[0] && pause::motion_in_pause().is_none()
        }).and_then(|_| native_view(velocity));
        let picture = Picture {
            output,
            extent,
            color: native_view(target(color))?,
            depth: native_view(target(at(textures + TEXTURES_DEPTH)))?,
            velocity,
            cut: (*old).targets[0] == 0,
            frame,
        };
        upscaler.upscale(&picture).map(|target| (target, picture))
    }
}

/// # Safety
/// `target` must be a live pooled target and `builder` the one that is being filled.
unsafe fn register(builder: *mut c_void, target: usize) -> usize {
    unsafe { std::mem::transmute::<usize, RegisterFn>(engine().register)(builder, &target, NAME.0) }
}

/// `FPooledRenderTargetDesc`.
#[repr(C)]
struct TargetDescription {
    clear_binding: u32,
    clear_value: [f32; 4],
    extent: [i32; 2],
    depth: u32,
    array_size: u32,
    is_array: bool,
    is_cube: bool,
    mips: u16,
    samples: u16,
    format: u32,
    flags: u32,
    target_flags: u32,
    separate: bool,
    name: *const u16,
    auto_writable: bool,
    write_mask: bool,
}

/// A target from the engine's pool, which the engine's passes can read. Kept until the size changes.
#[derive(Default)]
pub struct Target {
    pub pooled: usize,
    size: [i32; 2],
}

impl Target {
    /// Makes sure that the target exists in this size.
    ///
    /// # Safety
    /// On the render thread, with the frame's command list.
    pub unsafe fn ensure(&mut self, commands: *mut c_void, size: [i32; 2], format: u32) -> bool {
        if self.pooled != 0 && self.size == size {
            return true;
        }
        let description = TargetDescription {
            clear_binding: 0,
            clear_value: [0.0; 4],
            extent: size,
            depth: 0,
            array_size: 1,
            is_array: false,
            is_cube: false,
            mips: 1,
            samples: 1,
            format,
            flags: 0,
            target_flags: RENDER_TARGET_SHADER_RESOURCE_UAV,
            separate: false,
            name: NAME.0,
            auto_writable: true,
            write_mask: false,
        };
        let engine = engine();
        // SAFETY: the engine's function with a complete description. It releases what `pooled` held before.
        unsafe {
            std::mem::transmute::<usize, FindFreeFn>(engine.find_free)(
                engine.pool, commands, &description, &mut self.pooled, NAME.0, true, 1, false,
            );
        }
        self.size = size;
        self.pooled != 0
    }

    /// Takes another target of the pool next time, because the engine still uses this one.
    pub fn let_go(&mut self) {
        // SAFETY: gives back the reference of `ensure`.
        unsafe { count_reference(std::mem::take(&mut self.pooled), SLOT_RELEASE) };
    }

    pub fn texture(&self) -> Option<ID3D11Texture2D> {
        // SAFETY: held by this reference.
        unsafe { native_texture(self.pooled) }
    }
}

/// The Direct3D texture of a pooled render target.
///
/// # Safety
/// `target` must be null or a live `IPooledRenderTarget`.
pub unsafe fn native_texture(target: usize) -> Option<ID3D11Texture2D> {
    if target == 0 {
        return None;
    }
    unsafe { rhi_texture(((target + 0x10) as *const usize).read()) }
}

/// The Direct3D texture of an `FRHITexture`.
///
/// # Safety
/// `texture` must be null or live.
pub unsafe fn rhi_texture(texture: usize) -> Option<ID3D11Texture2D> {
    if texture == 0 {
        return None;
    }
    // SAFETY: slot 7 is GetNativeResource. The reference it gives is borrowed, `cast` adds one.
    unsafe {
        let vtable = *(texture as *const *const usize);
        let native = std::mem::transmute::<usize, unsafe extern "system" fn(usize) -> *mut c_void>(*vtable.add(7))(texture);
        ID3D11Resource::from_raw_borrowed(&native)?.cast().ok()
    }
}

/// The view that the engine reads a pooled render target through.
///
/// # Safety
/// `target` must be null or a live `IPooledRenderTarget`.
unsafe fn native_view(target: usize) -> Option<ID3D11ShaderResourceView> {
    if target == 0 {
        return None;
    }
    // SAFETY: slot 8 is GetNativeShaderResourceView; borrowed as above.
    unsafe {
        let texture = ((target + 0x10) as *const usize).read();
        if texture == 0 {
            return None;
        }
        let vtable = *(texture as *const *const usize);
        let native = std::mem::transmute::<usize, unsafe extern "system" fn(usize) -> *mut c_void>(*vtable.add(8))(texture);
        ID3D11ShaderResourceView::from_raw_borrowed(&native).cloned()
    }
}

/// What the renderer has at a stage of the frame.
pub struct Frame {
    pub commands: *mut c_void,
    pub scene: usize,
    pub view: usize,
    /// `FSceneViewState`: what the engine remembers for this view from frame to frame. Null if it doesn't.
    pub state: usize,
    /// Minimum and size of the view in the targets, in pixels.
    pub rect: [i32; 4],
    /// `FViewUniformShaderParameters` of the view.
    pub parameters: usize,
}

impl Frame {
    /// The frame of a renderer with exactly one view, or nothing.
    ///
    /// # Safety
    /// On the render thread, while `renderer` draws.
    unsafe fn read(renderer: usize, commands: *mut c_void) -> Option<Frame> {
        // SAFETY: fields of live engine objects.
        unsafe {
            let at = |address: usize| (address as *const usize).read();
            let views = at(renderer + RENDERER_VIEWS);
            if ((renderer + RENDERER_VIEWS + 8) as *const i32).read() != 1 || views == 0 {
                return None;
            }
            Self::of_view(views, at(renderer + RENDERER_SCENE), commands)
        }
    }

    /// # Safety
    /// On the render thread, with a live `FViewInfo`.
    unsafe fn of_view(view: usize, scene: usize, commands: *mut c_void) -> Option<Frame> {
        // SAFETY: fields of a live engine object.
        unsafe {
            let at = |address: usize| (address as *const usize).read();
            let rect = ((view + VIEW_RECT) as *const [i32; 4]).read();
            let size = [rect[2] - rect[0], rect[3] - rect[1]];
            let parameters = at(view + VIEW_PARAMETERS);
            if parameters == 0 || size[0] < 64 || size[1] < 64 {
                return None;
            }
            let said = ((parameters + PARAMETERS_VIEW_SIZE) as *const [f32; 2]).read();
            if said != [size[0] as f32, size[1] as f32] {
                static ONCE: std::sync::Once = std::sync::Once::new();
                ONCE.call_once(|| log!("the view's parameters are not where they should be: {said:?} for a view of {size:?}"));
                return None;
            }
            Some(Frame { commands, scene, view, state: at(view + VIEW_STATE), rect: [rect[0], rect[1], size[0], size[1]], parameters })
        }
    }

    /// Everything the engine has recorded so far reaches Direct3D, so the mod can use the context itself.
    pub fn flush(&self) {
        // SAFETY: the engine does the same in several places of the frame.
        unsafe {
            if ((self.commands as usize + 0x14) as *const u32).read() != 0 {
                let engine = engine();
                std::mem::transmute::<usize, FlushFn>(engine.flush)(engine.command_list, self.commands);
            }
        }
    }

    fn scene_target(&self, offset: usize) -> Option<ID3D11Texture2D> {
        // SAFETY: the global object of the scene's targets; each field is a reference to a pooled target or null.
        unsafe { native_texture(((engine().scene_targets + offset) as *const usize).read()) }
    }

    fn scene_view(&self, offset: usize) -> Option<ID3D11ShaderResourceView> {
        // SAFETY: as above.
        unsafe { native_view(((engine().scene_targets + offset) as *const usize).read()) }
    }

    pub fn depth_view(&self) -> Option<ID3D11ShaderResourceView> {
        self.scene_view(DEPTH)
    }

    /// How things moved that move by themselves; nothing does while the game is paused.
    pub fn velocity_view(&self) -> Option<ID3D11ShaderResourceView> {
        self.scene_view(VELOCITY).filter(|_| pause::motion_in_pause().is_none())
    }

    /// 0 to 4 for the targets A to E.
    pub fn gbuffer_view(&self, index: usize) -> Option<ID3D11ShaderResourceView> {
        self.scene_view(GBUFFER_A + index * 8)
    }

    /// The finished picture of the previous frame before the lens effects, its size, and where the view is in it.
    pub fn old_picture(&self) -> Option<(ID3D11ShaderResourceView, [u32; 2], [i32; 4])> {
        // SAFETY: a structure in the view, with null if there is none.
        unsafe {
            let history = &*((self.view + engine().old_picture) as *const History);
            let target = history.targets[0];
            let mut description = D3D11_TEXTURE2D_DESC::default();
            native_texture(target)?.GetDesc(&mut description);
            let [x, y, right, bottom] = history.rect;
            Some((native_view(target)?, [description.Width, description.Height], [x, y, right - x, bottom - y]))
        }
    }

    pub fn depth(&self) -> Option<ID3D11Texture2D> {
        self.scene_target(DEPTH)
    }

    /// The view's parameters as the shaders get them.
    pub fn parameter_bytes(&self) -> &[u8; PARAMETERS_SIZE] {
        // SAFETY: checked in `read`; lives as long as the view.
        unsafe { &*(self.parameters as *const [u8; PARAMETERS_SIZE]) }
    }

    /// Where a point of the picture was in the last one, for what doesn't move by itself.
    pub fn clip_to_old_clip(&self) -> [f32; 16] {
        pause::motion_in_pause().unwrap_or_else(|| self.parameter(pause::CLIP_TO_OLD_CLIP))
    }

    pub fn parameter<T: Copy>(&self, offset: usize) -> T {
        assert!(offset + size_of::<T>() <= PARAMETERS_SIZE);
        // SAFETY: inside the parameters.
        unsafe { ((self.parameters + offset) as *const T).read_unaligned() }
    }
}
