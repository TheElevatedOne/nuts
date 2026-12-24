//! For development only: lets a script on this machine read the game's memory while it runs (`tools/live.py`).
//! Off unless `NUTS_PEEK` holds a port number. Reads only, from this machine only.
use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
};

use windows::Win32::System::{Diagnostics::Debug::ReadProcessMemory, Threading::GetCurrentProcess};

use crate::{log, ue};

const LARGEST: usize = 64 << 20;

pub fn start() {
    let Some(port) = std::env::var("NUTS_PEEK").ok().and_then(|p| p.parse::<u16>().ok()) else { return };
    std::thread::spawn(move || match TcpListener::bind(("127.0.0.1", port)) {
        Ok(listener) => {
            log!("memory can be read on port {port}");
            for client in listener.incoming().flatten() {
                std::thread::spawn(move || serve(client));
            }
        }
        Err(e) => log!("memory on port {port}: {e}"),
    });
}

/// A request is an address and a size (address 0: the exe's base). The answer is the number of bytes read and the bytes.
fn serve(mut client: TcpStream) -> Option<()> {
    let _ = client.set_nodelay(true);
    loop {
        let mut request = [0u8; 16];
        client.read_exact(&mut request).ok()?;
        let address = u64::from_le_bytes(request[..8].try_into().ok()?) as usize;
        let size = (u64::from_le_bytes(request[8..].try_into().ok()?) as usize).min(LARGEST);
        let data = if address == 0 { ue::image_base().to_le_bytes().to_vec() } else { read(address, size) };
        client.write_all(&(data.len() as u64).to_le_bytes()).ok()?;
        client.write_all(&data).ok()?;
    }
}

/// The bytes at `address`, or none if a part of them is not mapped.
pub fn read(address: usize, size: usize) -> Vec<u8> {
    let mut data = vec![0u8; size];
    let mut done = 0;
    // SAFETY: the buffer is as long as said; the system checks the source.
    let result = unsafe { ReadProcessMemory(GetCurrentProcess(), address as *const _, data.as_mut_ptr().cast(), size, Some(&mut done)) };
    if result.is_err() || done != size {
        data.clear();
    }
    data
}

/// New settings for the running game, from a file `set` in the folder that `NUTS_DUMP` names. For tests.
pub fn new_settings() {
    static FOLDER: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    let Some(folder) = FOLDER.get_or_init(|| std::env::var_os("NUTS_DUMP").map(Into::into)) else { return };
    let path = folder.join("set");
    let Ok(text) = std::fs::read_to_string(&path) else { return };
    let _ = std::fs::remove_file(&path);
    match toml::from_str::<crate::config::Config>(&text) {
        Ok(config) => {
            crate::log!("new settings: {}", text.trim().replace('\n', ", "));
            crate::settings::set(crate::settings::Settings {
                ray_tracing: config.ray_tracing,
                upscaling: config.upscaling,
                frame_generation: config.frame_generation,
                picture: config.picture,
            });
        }
        Err(e) => crate::log!("new settings: {e}"),
    }
}
