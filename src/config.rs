//! nuts.toml. A missing file is written with the defaults; a broken one is reported and ignored.
use std::{collections::BTreeMap, fs, path::Path};

use serde::Deserialize;

const DEFAULT_CONFIG: &str = include_str!("../nuts.toml");

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase", deny_unknown_fields)]
pub struct Config {
    pub general: General,
    pub fixes: Fixes,
    pub ray_tracing: RayTracing,
    pub upscaling: Upscaling,
    pub frame_generation: FrameGeneration,
    pub picture: Picture,
    pub bench: Bench,
    pub profile: Profile,
    pub console: Console,
    #[serde(rename = "CVars")]
    pub cvars: BTreeMap<String, toml::Value>,
}

#[derive(Deserialize)]
#[serde(default, rename_all = "PascalCase", deny_unknown_fields)]
pub struct General {
    pub enabled: bool,
    pub drop_log: bool,
}

impl Default for General {
    fn default() -> Self {
        Self { enabled: true, drop_log: true }
    }
}

#[derive(Deserialize)]
#[serde(default, rename_all = "PascalCase", deny_unknown_fields)]
pub struct Fixes {
    pub shaders_at_loading: bool,
    pub textures_in_memory: bool,
    pub memory_release: bool,
    pub message_polling: bool,
    pub sharp_switch: bool,
    pub lamp_shadows: bool,
}

impl Default for Fixes {
    fn default() -> Self {
        Self { shaders_at_loading: true, textures_in_memory: true, memory_release: true, message_polling: true, sharp_switch: true, lamp_shadows: true }
    }
}

impl Fixes {
    /// The console variables of the repairs that are nothing but that.
    pub fn cvars(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let mut set = |name: &str, value: &str| out.push((name.to_owned(), value.to_owned()));
        if self.shaders_at_loading {
            set("r.CreateShadersOnLoad", "1");
        }
        if self.textures_in_memory {
            set("r.TextureStreaming", "0");
        }
        if self.lamp_shadows {
            set("r.Shadow.MaxResolution", "1024");
        }
        out
    }
}

#[derive(Deserialize, Clone, PartialEq)]
#[serde(default, rename_all = "PascalCase", deny_unknown_fields)]
pub struct RayTracing {
    pub enabled: bool,
    pub shadows: bool,
    pub reflections: bool,
    pub ambient: bool,
    /// How wide the sun is, as a multiple of what the level says. A wider one has softer shadows.
    pub sun_size: f32,
    /// How far away things still darken the ambient light, in centimeters.
    pub ambient_reach: f32,
    /// Surfaces rougher than this keep the engine's reflections.
    pub roughness_limit: f32,
    /// How much of the engine's own reflections the ball keeps, so that it stays visible in the dark.
    pub ball_shine: f32,
    /// For development: compares what rays hit with the engine's own depth.
    pub check: bool,
    /// For development: how long each step takes on the graphics card.
    pub stats: bool,
}

impl Default for RayTracing {
    fn default() -> Self {
        Self {
            enabled: true,
            shadows: true,
            reflections: true,
            ambient: true,
            sun_size: 1.0,
            ambient_reach: 300.0,
            roughness_limit: 0.65,
            ball_shine: 0.25,
            check: false,
            stats: false,
        }
    }
}

/// How many pixels are drawn before FSR makes the full picture of them.
#[derive(Deserialize, Clone, Copy, PartialEq, Debug, Default)]
#[serde(rename_all = "PascalCase")]
pub enum Mode {
    Off,
    /// All of them: FSR only smooths edges.
    Native,
    UltraQuality,
    #[default]
    Quality,
    Balanced,
    Performance,
    UltraPerformance,
}

impl Mode {
    /// Width of the picture to the width that is drawn.
    pub fn ratio(self) -> Option<f32> {
        match self {
            Mode::Off => None,
            Mode::Native => Some(1.0),
            Mode::UltraQuality => Some(1.3),
            Mode::Quality => Some(1.5),
            Mode::Balanced => Some(1.7),
            Mode::Performance => Some(2.0),
            Mode::UltraPerformance => Some(3.0),
        }
    }
}

#[derive(Deserialize, Clone, PartialEq)]
#[serde(default, rename_all = "PascalCase", deny_unknown_fields)]
pub struct Upscaling {
    pub mode: Mode,
    /// 0 to 1.
    pub sharpness: f32,
    /// "" is what AMD's library thinks best, else the beginning of a version, as in "3.1".
    pub version: String,
}

impl Default for Upscaling {
    fn default() -> Self {
        Self { mode: Mode::Quality, sharpness: 0.0, version: String::new() }
    }
}

/// A computed picture between every two that the game draws.
#[derive(Deserialize, Clone, PartialEq)]
#[serde(default, rename_all = "PascalCase", deny_unknown_fields)]
pub struct FrameGeneration {
    pub enabled: bool,
    /// Whether the game's pictures go through the mod, so that frame generation can be switched on while it runs.
    pub ready: bool,
    /// For development: AMD's debug flags, and no pictures of the game at all.
    pub debug: u32,
    pub only_generated: bool,
}

impl Default for FrameGeneration {
    fn default() -> Self {
        Self { enabled: false, ready: true, debug: 0, only_generated: false }
    }
}

#[derive(Deserialize, Clone, PartialEq)]
#[serde(default, rename_all = "PascalCase", deny_unknown_fields)]
pub struct Picture {
    /// The game's own colour fringes towards the edges of the screen.
    pub color_fringes: bool,
    /// Larger textures and more bump maps.
    pub textures: bool,
}

impl Default for Picture {
    fn default() -> Self {
        Self { color_fringes: false, textures: true }
    }
}

/// Writes values into the text of a config file; everything else in it stays, comments too. A value is (section, key, value).
pub fn with_values(text: &str, values: &[(&str, &str, String)]) -> String {
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    for (section, key, value) in values {
        let header = format!("[{section}]");
        let Some(start) = lines.iter().position(|line| line.trim() == header) else {
            if lines.last().is_some_and(|line| !line.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.extend([header, format!("{key} = {value}")]);
            continue;
        };
        let end = lines[start + 1..].iter().position(|line| line.trim_start().starts_with('[')).map_or(lines.len(), |n| start + 1 + n);
        let line = lines[start + 1..end].iter().position(|line| line.split('=').next().is_some_and(|name| name.trim() == *key) && line.contains('='));
        match line {
            Some(n) => lines[start + 1 + n] = format!("{key} = {value}"),
            None => {
                // Behind the section's last line that says something.
                let last = lines[start..end].iter().rposition(|line| !line.trim().is_empty() && !line.trim_start().starts_with('#')).unwrap_or(0);
                lines.insert(start + last + 1, format!("{key} = {value}"));
            }
        }
    }
    // The line ends stay as they were: Windows' own editor shows a file better that has its kind.
    let end = if text.contains("\r\n") { "\r\n" } else { "\n" };
    lines.join(end) + end
}

/// How a console variable's value is meant: kept exactly, or as a limit on one side.
#[derive(Clone, Copy, PartialEq, Debug)]
#[allow(dead_code)]
pub enum Kind {
    Exact,
    AtLeast,
    AtMost,
}

#[derive(Deserialize)]
#[serde(default, rename_all = "PascalCase", deny_unknown_fields)]
pub struct Bench {
    /// 0 is off.
    pub stats_every_seconds: f64,
    pub uncap: bool,
    /// "r.Name=value" or the key of a fix, one or a list; empty is off.
    #[serde(deserialize_with = "one_or_many")]
    pub compare: Vec<String>,
    pub compare_seconds: f64,
    /// Turns per entry of a list; 0 stays with the first entry.
    pub compare_turns: u32,
    pub compare_after_seconds: f64,
}

/// A string or a list of strings.
fn one_or_many<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Either {
        One(String),
        Many(Vec<String>),
    }
    Ok(match Either::deserialize(deserializer)? {
        Either::One(one) if one.trim().is_empty() => Vec::new(),
        Either::One(one) => vec![one],
        Either::Many(many) => many,
    })
}

impl Default for Bench {
    fn default() -> Self {
        Self { stats_every_seconds: 0.0, uncap: false, compare: Vec::new(), compare_seconds: 4.0, compare_turns: 0, compare_after_seconds: 100.0 }
    }
}

impl Bench {
    /// What `Uncap` sets: no vsync and a frame limit out of reach (without any, the engine smooths to 62 fps), so the
    /// numbers show what the machine can do.
    pub fn cvars(&self) -> Vec<(String, String)> {
        if !self.uncap {
            return Vec::new();
        }
        vec![("t.MaxFPS".into(), "2000".into()), ("r.VSync".into(), "0".into())]
    }
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase", deny_unknown_fields)]
pub struct Console {
    /// Run once the title screen shows.
    pub commands: Vec<String>,
    /// The values of these variables go to the log then.
    pub report: Vec<String>,
}

#[derive(Deserialize, Clone)]
#[serde(default, rename_all = "PascalCase", deny_unknown_fields)]
pub struct Profile {
    pub enabled: bool,
    pub start_after_seconds: f64,
    pub seconds: f64,
    pub samples_per_second: f64,
    pub threads: usize,
    pub drops: bool,
}

impl Default for Profile {
    fn default() -> Self {
        Self { enabled: false, start_after_seconds: 30.0, seconds: 60.0, samples_per_second: 500.0, threads: 10, drops: false }
    }
}

/// A [CVars] value as the console takes it.
pub fn value_text(value: &toml::Value) -> String {
    match value {
        toml::Value::String(s) => s.clone(),
        toml::Value::Boolean(b) => if *b { "1" } else { "0" }.to_owned(),
        other => other.to_string(),
    }
}

impl Config {
    /// Returns the config and a problem to log, because the log isn't open yet this early.
    pub fn load(path: &Path) -> (Self, Option<String>) {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(_) => {
                let _ = fs::write(path, DEFAULT_CONFIG);
                DEFAULT_CONFIG.to_owned()
            }
        };
        match toml::from_str(&text) {
            Ok(config) => (config, None),
            Err(e) => {
                let problem = format!("config error, using the defaults: {}", e.to_string().trim().replace('\n', " | "));
                (toml::from_str(DEFAULT_CONFIG).unwrap_or_default(), Some(problem))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shipped_config_is_the_default() {
        let config: Config = toml::from_str(DEFAULT_CONFIG).expect("nuts.toml parses");
        assert!(config.general.enabled && config.general.drop_log);
        assert_eq!(config.fixes.cvars(), Fixes::default().cvars());
        assert!(config.fixes.memory_release && config.fixes.message_polling && config.fixes.sharp_switch);
        assert!(config.ray_tracing == RayTracing::default() && config.upscaling == Upscaling::default());
        assert!(config.frame_generation == FrameGeneration::default() && config.picture == Picture::default());
        assert!(config.cvars.is_empty() && config.bench.cvars().is_empty() && !config.profile.enabled);
    }

    #[test]
    fn values_change_and_the_rest_stays() {
        let old = "# top\n[RayTracing]\n# why\nEnabled = true\nSunSize = 1.0\n\n[Upscaling]\nMode = \"Quality\"\n\n# about these\n[CVars]\n\"r.X\" = 1\n";
        let values = [("RayTracing", "Enabled", "false".to_owned()), ("Upscaling", "Sharpness", "0.5".to_owned()), ("Picture", "Textures", "false".to_owned())];
        let new = with_values(old, &values);
        let expected = "# top\n[RayTracing]\n# why\nEnabled = false\nSunSize = 1.0\n\n[Upscaling]\nMode = \"Quality\"\nSharpness = 0.5\n\n# about these\n[CVars]\n\"r.X\" = 1\n\n[Picture]\nTextures = false\n";
        assert_eq!(new, expected);
        let config: Config = toml::from_str(&new).unwrap();
        assert!(!config.ray_tracing.enabled && config.upscaling.sharpness == 0.5 && !config.picture.textures && config.cvars.len() == 1);
        assert_eq!(with_values(&new, &values), new);
    }

    #[test]
    fn windows_line_ends_stay() {
        let new = with_values("[RayTracing]\r\nEnabled = true\r\n", &[("RayTracing", "Enabled", "false".to_owned())]);
        assert_eq!(new, "[RayTracing]\r\nEnabled = false\r\n");
        assert!(!toml::from_str::<Config>(&new).unwrap().ray_tracing.enabled);
    }

    #[test]
    fn broken_config_is_reported_not_fatal() {
        let dir = std::env::temp_dir().join(format!("nuts-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("nuts.toml");
        fs::write(&path, "[Bench]\nSweepKey = \"F9\"\n").unwrap();
        let (config, problem) = Config::load(&path);
        assert!(problem.is_some_and(|p| p.contains("config error")) && config.general.enabled);
        let _ = fs::remove_dir_all(&dir);
    }
}
