//! nuts: a Venineth mod loaded as `dxgi.dll`.
//!
//! The game is Unreal Engine 4.23 on Direct3D 11. The mod hooks the function the engine calls on the game thread once per
//! frame, sets console variables and repairs from there, and stands between the engine and Direct3D 11 for the rest:
//! FSR, frame generation and ray tracing run on a Direct3D 12 device next to the game's own.
#![allow(non_snake_case)]

// The settings file has no Windows in it, so its tests run on the build machine (`make test`).
mod config;
// So does what they decide by.
#[cfg(any(windows, test))]
mod drops;

#[cfg(windows)]
mod bench;
#[cfg(windows)]
mod console;
#[cfg(windows)]
mod cvars;
#[cfg(windows)]
mod engine;
#[cfg(windows)]
mod fsr;
#[cfg(windows)]
mod game;
#[cfg(windows)]
mod gfx;
#[cfg(windows)]
mod log;
mod matrix;
#[cfg(windows)]
mod memory;
#[cfg(windows)]
mod menu;
#[cfg(windows)]
mod messages;
#[cfg(windows)]
mod pad;
#[cfg(windows)]
mod pause;
#[cfg(windows)]
mod peek;
#[cfg(windows)]
mod profile;
#[cfg(windows)]
mod proxy;
#[cfg(windows)]
mod rt;
#[cfg(windows)]
mod screen;
#[cfg(windows)]
mod settings;
#[cfg(windows)]
mod textures;
#[cfg(windows)]
mod tour;
#[cfg(windows)]
mod ue;
#[cfg(windows)]
mod uobject;
