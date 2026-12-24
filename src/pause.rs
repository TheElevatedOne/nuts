//! While the game is paused the engine draws the same frame again and again: the same offset inside the pixels, and motion that
//! happened before the pause. What the mod collects over many frames would go wrong by that. So here the offset goes on, and the
//! motion is what the camera really did, which matters for the game's photo mode.
use std::sync::{
    Mutex, MutexGuard,
    atomic::{AtomicU32, AtomicUsize, Ordering},
};

use crate::{
    engine::Frame,
    log,
    matrix::{Matrix, motion, multiply},
    ue,
};

/// In `FViewUniformShaderParameters`.
const TRANSLATED_WORLD_TO_VIEW: usize = 0xC0;
const VIEW_TO_CLIP_WITHOUT_OFFSET: usize = 0x200;
const PRE_VIEW_TRANSLATION: usize = 0x420;
pub const CLIP_TO_OLD_CLIP: usize = 0x760;
const GAME_TIME: usize = 0x888;

/// `FSceneViewState::GetCurrentTemporalAASampleIndex`: movsx eax, byte [rcx + x]; ret. Nothing else in the game looks like it.
const SAMPLE_INDEX: &str = "0F BE 81 ?? ?? 00 00 C3";
/// `r.TemporalAASamples`, which the game leaves alone.
const SAMPLES: f32 = 8.0;

static INDEX_OFFSET: AtomicUsize = AtomicUsize::new(0);
/// Width of the picture that is made from the frame, or 0 if the engine does that.
static OUTPUT: AtomicU32 = AtomicU32::new(0);

struct Seen {
    time: f32,
    to_clip: Matrix,
    shift: [f64; 3],
    /// While the game is paused: from this frame's clip space to the last one's.
    motion: Option<[f32; 16]>,
}

static SEEN: Mutex<Option<Seen>> = Mutex::new(None);

fn seen() -> MutexGuard<'static, Option<Seen>> {
    SEEN.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn install() {
    match ue::find_code(&ue::pattern(SAMPLE_INDEX)) {
        // SAFETY: inside the code that was found.
        Some(code) => INDEX_OFFSET.store(unsafe { ((code + 3) as *const u32).read_unaligned() } as usize, Ordering::Relaxed),
        None => log!("pause: the place of the offset inside the pixels was not found; paused pictures stay a bit rougher"),
    }
}

/// The mod makes the picture itself, in this width.
pub fn makes_picture(width: u32) {
    OUTPUT.store(width, Ordering::Relaxed);
}

/// Once per frame, before anything asks for its motion.
pub fn frame(frame: &Frame) {
    let time = frame.parameter::<f32>(GAME_TIME);
    let to_view = frame.parameter::<[f32; 16]>(TRANSLATED_WORLD_TO_VIEW).map(f64::from);
    let view_to_clip = frame.parameter::<[f32; 16]>(VIEW_TO_CLIP_WITHOUT_OFFSET).map(f64::from);
    let shift = frame.parameter::<[f32; 3]>(PRE_VIEW_TRANSLATION).map(f64::from);
    let to_clip = multiply(&to_view, &view_to_clip);
    let mut seen = seen();
    let motion = seen.as_ref().filter(|old| old.time == time).and_then(|old| motion(&to_clip, shift, &old.to_clip, old.shift));
    if motion.is_some() {
        next_sample(frame);
    }
    *seen = Some(Seen { time, to_clip, shift, motion });
}

/// Set while the game is paused.
pub fn motion_in_pause() -> Option<[f32; 16]> {
    seen().as_ref().and_then(|s| s.motion)
}

/// The engine takes the next offset from this number, but in a pause it doesn't count on.
fn next_sample(frame: &Frame) {
    let (offset, output) = (INDEX_OFFSET.load(Ordering::Relaxed), OUTPUT.load(Ordering::Relaxed));
    if offset == 0 || output == 0 || frame.state == 0 {
        return;
    }
    let ratio = output as f32 / frame.rect[2] as f32;
    let samples = ((SAMPLES * (ratio * ratio).max(1.0)) as i32).clamp(1, 127);
    // SAFETY: a byte of the view's live state, which only the render thread uses.
    unsafe {
        let index = (frame.state + offset) as *mut i8;
        let next = i32::from(index.read()) + 1;
        index.write(if next >= samples || next < 0 { 0 } else { next as i8 });
    }
}
