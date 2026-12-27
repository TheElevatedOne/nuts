//! The Direct3D 12 device next to the game's Direct3D 11 one, and the way between them. Ray tracing, FSR and frame generation
//! run on it.

pub mod bridge;
pub mod card;
pub mod gpu;
pub mod vulkan;

use crate::engine::Frame;

/// Which of the views is the player's. Mirrors and other pictures in the level are drawn by the same code, but smaller.
#[derive(Default)]
pub struct MainView {
    state: usize,
    area: i64,
    unseen: u32,
}

impl MainView {
    pub fn is(&mut self, frame: &Frame) -> bool {
        let area = i64::from(frame.rect[2]) * i64::from(frame.rect[3]);
        if frame.state == 0 {
            return false;
        }
        if frame.state == self.state {
            (self.area, self.unseen) = (area, 0);
            return true;
        }
        self.unseen += 1;
        if area > self.area || self.unseen > 60 {
            *self = MainView { state: frame.state, area, unseen: 0 };
            return true;
        }
        false
    }
}
