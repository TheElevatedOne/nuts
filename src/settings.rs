//! What is switched on right now: at first what the config says, later what the player chose in the game.

use std::{
    path::PathBuf,
    sync::{
        OnceLock, RwLock,
        atomic::{AtomicU32, Ordering},
    },
};

use crate::{
    config::{self, FrameGeneration, Mode, Picture, RayTracing, Upscaling},
    log, menu, screen,
};

#[derive(Clone, Default, PartialEq)]
pub struct Settings {
    pub ray_tracing: RayTracing,
    pub upscaling: Upscaling,
    pub frame_generation: FrameGeneration,
    pub picture: Picture,
}

/// Settings that go together.
#[derive(Clone, Copy, PartialEq)]
pub enum Preset {
    /// What the game looks like without the mod.
    Original,
    /// Everything that costs next to nothing.
    Enhanced,
    RayTraced,
}

impl Preset {
    pub const ALL: [Preset; 3] = [Preset::Original, Preset::Enhanced, Preset::RayTraced];

    pub fn name(self) -> &'static str {
        match self {
            Preset::Original => "original",
            Preset::Enhanced => "enhanced",
            Preset::RayTraced => "ray traced",
        }
    }
}

static NOW: RwLock<Option<Settings>> = RwLock::new(None);
static VERSION: AtomicU32 = AtomicU32::new(0);

/// The parts of the mod that not every graphics card, driver or Windows can run.
#[derive(Clone, Copy, PartialEq)]
pub enum Part {
    RayTracing,
    Upscaling,
    FrameGeneration,
}

/// Why a part doesn't run here.
static MISSING: RwLock<[Option<String>; 3]> = RwLock::new([None, None, None]);

/// This part can't run here, or it failed. From now on the settings count as if it were switched off, so the game does that
/// work itself again.
pub fn rule_out(part: Part, reason: &str) {
    let name = ["ray tracing", "FSR", "frame generation"][part as usize];
    {
        let mut missing = MISSING.write().unwrap_or_else(|e| e.into_inner());
        if missing[part as usize].is_some() {
            return;
        }
        missing[part as usize] = Some(reason.to_owned());
    }
    log!("no {name}: {reason}");
    VERSION.fetch_add(1, Ordering::Release);
}

pub fn missing(part: Part) -> bool {
    MISSING.read().unwrap_or_else(|e| e.into_inner())[part as usize].is_some()
}

/// What the player wants, whether it can run here or not.
fn wanted() -> Settings {
    NOW.read().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_default()
}

/// What is switched on, of the things that can run here.
pub fn get() -> Settings {
    let mut now = wanted();
    let missing = MISSING.read().unwrap_or_else(|e| e.into_inner());
    now.ray_tracing.enabled &= missing[Part::RayTracing as usize].is_none();
    if missing[Part::Upscaling as usize].is_some() {
        now.upscaling.mode = Mode::Off;
    }
    now.frame_generation.enabled &= missing[Part::FrameGeneration as usize].is_none();
    now
}

pub fn set(settings: Settings) {
    *NOW.write().unwrap_or_else(|e| e.into_inner()) = Some(settings);
    VERSION.fetch_add(1, Ordering::Release);
}

static FILE: OnceLock<PathBuf> = OnceLock::new();

/// Where the player's choices are kept.
pub fn keep_in(file: PathBuf) {
    let _ = FILE.set(file);
}

/// What the player chose in the game: used from now on, and written down for the next time.
pub fn choose(mut settings: Settings) {
    // What only counts as off because it can't run here stays in the file as the player wanted it.
    let before = wanted();
    if missing(Part::RayTracing) && !settings.ray_tracing.enabled {
        settings.ray_tracing.enabled = before.ray_tracing.enabled;
    }
    if missing(Part::Upscaling) && settings.upscaling.mode == Mode::Off {
        settings.upscaling.mode = before.upscaling.mode;
    }
    if missing(Part::FrameGeneration) && !settings.frame_generation.enabled {
        settings.frame_generation.enabled = before.frame_generation.enabled;
    }
    if let Some(file) = FILE.get() {
        let text = std::fs::read_to_string(file).unwrap_or_default();
        let new = config::with_values(&text, &settings.values());
        let part = file.with_extension("toml.new");
        if let Err(e) = std::fs::write(&part, new).and_then(|()| std::fs::rename(&part, file)) {
            log!("the settings can't be written: {e}");
        }
    }
    set(settings);
}

/// The same settings count as new, because something outside them that they depend on has changed.
pub fn refresh() {
    VERSION.fetch_add(1, Ordering::Release);
}

/// How many frames per second the game draws while frame generation doubles them: half of what the player wants to see, and at
/// most half of what the monitor shows, because more would only be thrown away.
pub fn drawn_rate() -> u32 {
    let most = (screen::refresh_rate() / 2).max(1);
    (menu::frame_target().unwrap_or(u32::MAX) / 2).max(30).min(most)
}

/// Another number after each change. 0 before the first.
pub fn version() -> u32 {
    VERSION.load(Ordering::Acquire)
}

impl Settings {
    fn with(&self, preset: Preset) -> Settings {
        let mut new = self.clone();
        let original = preset == Preset::Original;
        new.ray_tracing.enabled = preset == Preset::RayTraced;
        if new.ray_tracing.enabled {
            (new.ray_tracing.shadows, new.ray_tracing.reflections, new.ray_tracing.ambient) = (true, true, true);
        }
        new.upscaling.mode = match preset {
            Preset::Original => Mode::Off,
            Preset::Enhanced => Mode::Native,
            Preset::RayTraced => Mode::Quality,
        };
        new.frame_generation.enabled &= !original;
        new.picture = Picture { color_fringes: original, textures: !original };
        new
    }

    pub fn use_preset(&mut self, preset: Preset) {
        *self = self.with(preset);
    }

    /// The preset that these are, if they are one.
    pub fn preset(&self) -> Option<Preset> {
        Preset::ALL.into_iter().find(|&preset| self.with(preset) == *self)
    }

    /// Those that the player can change in the game, as they are in the file.
    fn values(&self) -> Vec<(&'static str, &'static str, String)> {
        let (tracing, upscaling) = (&self.ray_tracing, &self.upscaling);
        vec![
            ("RayTracing", "Enabled", tracing.enabled.to_string()),
            ("RayTracing", "Shadows", tracing.shadows.to_string()),
            ("RayTracing", "Reflections", tracing.reflections.to_string()),
            ("RayTracing", "Ambient", tracing.ambient.to_string()),
            ("Upscaling", "Mode", format!("\"{:?}\"", upscaling.mode)),
            ("Upscaling", "Sharpness", format!("{:.1}", upscaling.sharpness)),
            ("Upscaling", "Version", format!("\"{}\"", upscaling.version)),
            ("FrameGeneration", "Enabled", self.frame_generation.enabled.to_string()),
            ("Picture", "ColorFringes", self.picture.color_fringes.to_string()),
            ("Picture", "Textures", self.picture.textures.to_string()),
        ]
    }

    /// The console variables that go with the settings: what the engine has to do for the mod, and what it needn't do any more.
    pub fn cvars(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let mut set = |name: &str, value: String| out.push((name.to_owned(), value));
        let tracing = &self.ray_tracing;
        if tracing.enabled {
            if tracing.shadows {
                // Fog still takes the sun's shadows from the engine's map; one is enough for it.
                set("r.Shadow.CSM.MaxCascades", "1".into());
            }
            if tracing.ambient {
                set("r.AmbientOcclusionLevels", "0".into());
            }
            if tracing.reflections {
                // The stage has to run for the mod to take it over.
                set("r.SSR.Quality", "1".into());
            }
        }
        if let Some(ratio) = self.upscaling.mode.ratio() {
            set("r.TemporalAA.Upsampling", "1".into());
            set("r.TemporalAA.AllowDownsampling", "0".into());
            set("r.TemporalAA.HistoryScreenPercentage", "100".into());
            // A bit less, because the engine rounds up: 1280 x 720 of 1920 x 1080, not 1281 x 721.
            set("r.ScreenPercentage", format!("{:.4}", 100.0 / ratio - if ratio > 1.0 { 0.005 } else { 0.0 }));
        }
        if !self.picture.color_fringes {
            set("r.SceneColorFringeQuality", "0".into());
        }
        if self.picture.textures {
            set("r.MaxAnisotropy", "16".into());
        }
        if self.upscaling.mode.ratio().is_some() || self.frame_generation.enabled {
            // The stage that FSR replaces. Frame generation gets its data there as well.
            set("r.DefaultFeature.AntiAliasing", "2".into());
            set("r.PostProcessAAQuality", "4".into());
        }
        if self.frame_generation.enabled {
            // Two pictures are shown per frame.
            set("t.MaxFPS", format!("{}", drawn_rate()));
        }
        out
    }
}
