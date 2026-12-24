//! The level's sun: which of the lights it is, how wide, and whether its light is baked into the level.
//!
//! The engine uses its shadow mask only up to a distance from the camera and baked shadows beyond. While the mod traces the
//! sun's shadows, that distance is out of reach.

use super::level::{Reader, get};
use crate::uobject::{self, Object};

/// `FLightSceneInfo::Proxy`.
const INFO_PROXY: usize = 0x28;
/// `FLightSceneProxy`: the component, the matrix whose first column is the light's direction, and `FarShadowDistance`.
const PROXY_COMPONENT: usize = 0x10;
const PROXY_WORLD_TO_LIGHT: usize = 0x40;
const PROXY_FAR_DISTANCE: usize = 0x150;
const FAR: f32 = 2e7;
const MOVABLE: u8 = 2;

#[derive(Clone, Copy)]
pub struct Sun {
    scene: usize,
    light: usize,
    /// Tangent of its radius as seen from the ground.
    pub spread: f32,
    pub movable: bool,
}

#[derive(Default)]
pub struct Suns {
    sun: Option<Sun>,
    reader: Reader,
    /// The proxy whose distance was changed, and what it was.
    changed: Option<(usize, f32)>,
}

impl Suns {
    /// What is known about the sun of a scene. Before the first frame with it: a usual sun.
    pub fn current(&self, scene: usize) -> Sun {
        self.sun.filter(|s| s.scene == scene).unwrap_or(Sun { scene, light: 0, spread: 0.00467, movable: false })
    }

    pub fn is_sun(&self, light: usize) -> bool {
        self.sun.is_some_and(|s| s.light == light)
    }

    /// Looks at a light whose shadows are being drawn. `to_sun` is what the view says about its sun. True if it is this light.
    ///
    /// # Safety
    /// On the render thread, with a live `FLightSceneInfo`.
    pub unsafe fn meet(&mut self, scene: usize, light: usize, to_sun: [f32; 3]) -> bool {
        unsafe {
            let proxy = get::<usize>(light + INFO_PROXY);
            if proxy == 0 {
                return false;
            }
            let direction = [0, 1, 2].map(|row| get::<f32>(proxy + PROXY_WORLD_TO_LIGHT + row * 16));
            let same = (0..3).all(|i| (direction[i] + to_sun[i]).abs() < 1e-3);
            if !same {
                return false;
            }
            if self.is_sun(light) && self.sun.is_some_and(|s| s.scene == scene) {
                return true;
            }
            let component = get::<usize>(proxy + PROXY_COMPONENT);
            if !uobject::is_live(component) || !Object(component).is_a("DirectionalLightComponent") {
                return false;
            }
            let component = Object(component);
            let angle = self.reader.value::<f32>(component, "LightSourceAngle").unwrap_or(0.5357).clamp(0.1, 10.0);
            let movable = self.reader.value::<u8>(component, "Mobility") == Some(MOVABLE);
            self.sun = Some(Sun { scene, light, spread: (angle.to_radians() * 0.5).tan(), movable });
            crate::log!("ray tracing: the sun is {angle:.2} degrees wide and {}", if movable { "not baked in" } else { "baked in" });
            // The old one belonged to a light that is gone.
            let before = get::<f32>(proxy + PROXY_FAR_DISTANCE);
            if (0.0..1e8).contains(&before) {
                self.changed = Some((proxy, before));
                ((proxy + PROXY_FAR_DISTANCE) as *mut f32).write(FAR);
            }
            true
        }
    }

    /// Gives the engine its distance back.
    pub fn restore(&mut self) {
        if let Some((proxy, before)) = self.changed.take() {
            // The light may be gone with its level; its component's place says whether it is still there.
            if uobject::read_usize(proxy + PROXY_COMPONENT).is_some_and(uobject::is_live) {
                // SAFETY: still the light's proxy.
                unsafe { ((proxy + PROXY_FAR_DISTANCE) as *mut f32).write(before) };
            }
        }
        self.sun = None;
    }
}
