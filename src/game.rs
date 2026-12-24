//! The part that runs inside the game: start-up and the frame hook.
use std::{
    ffi::c_void,
    path::{Path, PathBuf},
    sync::{Mutex, atomic::Ordering},
};

use windows::Win32::{Foundation::HMODULE, System::LibraryLoader::GetModuleFileNameW};

use crate::{
    bench::Bench,
    config::{self, Config},
    console,
    cvars::Pinned,
    drops, engine, fsr, log, memory, menu, messages, pad, peek, profile, proxy, rt, screen,
    settings::{self, Settings},
    textures,
    tour::{self, Tour},
    ue, uobject,
};

const DLL_PROCESS_ATTACH: u32 = 1;
/// When the console commands run: the engine is up, the title screen shows.
const COMMANDS_AT_FRAME: u64 = 600;

#[unsafe(no_mangle)]
pub unsafe extern "system" fn DllMain(module: HMODULE, reason: u32, _reserved: *mut c_void) -> i32 {
    if reason == DLL_PROCESS_ATTACH {
        // The loader lock is held here: nothing that loads other libraries or waits for a thread.
        profile::watch_thread_names();
        let dir = module_dir(module);
        // This can't wait: the engine opens its files right after.
        let file = dir.join("nuts.toml");
        let (config, problem) = Config::load(&file);
        settings::keep_in(file);
        let textures = textures::prepare(&dir, !config.general.enabled || config.picture.textures).err();
        std::thread::spawn(move || {
            run(&dir, config, problem.into_iter().chain(textures));
            screen::allow(false);
        });
    }
    1
}

struct State {
    frame: u64,
    pinned: Pinned,
    /// Console variables: of the fixes, and the user's own, which win over all others.
    fixed: Vec<(String, String)>,
    own: Vec<(String, String)>,
    /// Whether the mod is in the renderer, so that the settings can do something.
    hooked: bool,
    /// Of the settings whose console variables are set.
    version: u32,
    bench: Bench,
    tour: Option<Tour>,
    commands: Vec<String>,
    report: Vec<String>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn module_dir(module: HMODULE) -> PathBuf {
    let mut buffer = [0u16; 1024];
    // SAFETY: the buffer is valid for its length.
    let length = unsafe { GetModuleFileNameW(Some(module), &mut buffer) } as usize;
    let path = PathBuf::from(String::from_utf16_lossy(&buffer[..length]));
    path.parent().map(Path::to_path_buf).unwrap_or_default()
}

fn run(dir: &Path, config: Config, problems: impl Iterator<Item = String>) {
    log::init(&dir.join("nuts.log"));
    std::panic::set_hook(Box::new(|info| log!("error: {info}")));
    log!("nuts {}, in front of {}", env!("CARGO_PKG_VERSION"), proxy::real_path().display());
    peek::start();
    match pad::install() {
        Ok(true) => log!("controller 1 is the script in NUTS_FAKE_PAD"),
        Ok(false) => {}
        Err(e) => log!("scripted controller: {e}"),
    }

    for problem in problems {
        log!("{problem}");
    }
    if !config.general.enabled {
        log!("disabled in the config");
        return;
    }

    if config.fixes.memory_release {
        if let Err(e) = memory::install() {
            log!("memory release: left as it is: {e}");
        }
    }
    if config.fixes.sharp_switch {
        menu::repair_sharp_switch();
    }
    if config.fixes.message_polling {
        if let Err(e) = messages::install() {
            log!("message polling: left as it is: {e}");
        }
    }

    let hooked = match engine::install(rt::effects(), fsr::upscaler()) {
        Ok(()) => {
            log!("hooked the renderer");
            true
        }
        Err(e) => {
            log!("no ray tracing and no FSR: {e}");
            false
        }
    };
    settings::set(Settings {
        ray_tracing: config.ray_tracing.clone(),
        upscaling: config.upscaling.clone(),
        frame_generation: config.frame_generation.clone(),
        picture: config.picture.clone(),
    });
    log!("larger textures and bump maps: {}", if textures::active() { "yes" } else { "no" });
    screen::allow(hooked && config.frame_generation.ready);

    let mut fixed = config.fixes.cvars();
    fixed.extend(config.bench.cvars());
    let own: Vec<(String, String)> = config.cvars.iter().map(|(name, value)| (name.clone(), config::value_text(value))).collect();

    let singleton = match ue::find_singleton() {
        Ok(s) => s,
        Err(e) => {
            log!("error: {e}. The mod does nothing.");
            return;
        }
    };
    *STATE.lock().unwrap_or_else(|e| e.into_inner()) = Some(State {
        frame: 0,
        pinned: Pinned::new(Vec::new(), Vec::new(), ue::SET_BY_CONSOLE),
        fixed,
        own,
        hooked,
        version: 0,
        bench: Bench::new(&config.bench),
        tour: Tour::from_environment(dir),
        commands: config.console.commands.clone(),
        report: config.console.report.clone(),
    });
    match ue::hook(singleton, on_frame) {
        Ok(()) => log!("hooked the frame update"),
        Err(e) => {
            log!("error: {e}. The mod does nothing.");
            return;
        }
    }
    if config.general.drop_log {
        drops::start();
    }
    if config.profile.enabled {
        let (settings, dir) = (config.profile.clone(), dir.to_path_buf());
        std::thread::spawn(move || profile::run(settings, &dir));
    }
}

/// Runs on the game thread once per frame.
fn on_frame() {
    let mut guard = match STATE.try_lock() {
        Ok(guard) => guard,
        Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return,
    };
    let Some(state) = guard.as_mut() else { return };
    let ms = state.bench.frame();
    if ms.is_none() && state.frame > 0 {
        return;
    }
    if state.frame == 0 {
        // SAFETY: no arguments, no failure.
        profile::GAME_THREAD.store(unsafe { windows::Win32::System::Threading::GetCurrentThreadId() }, Ordering::Relaxed);
    }
    profile::FRAMES.fetch_add(1, Ordering::Relaxed);
    state.frame += 1;
    if state.frame.is_multiple_of(20) {
        peek::new_settings();
    }
    let version = settings::version();
    if version != state.version {
        state.version = version;
        let mut values = state.fixed.clone();
        if state.hooked {
            values.extend(settings::get().cvars());
        }
        values.retain(|(name, _)| !state.own.iter().any(|(own, _)| own.eq_ignore_ascii_case(name)));
        values.extend(state.own.iter().cloned());
        state.pinned.replace(values);
    }
    state.pinned.tick(state.frame);
    if state.hooked {
        menu::frame(state.frame);
    }
    if let Some(ms) = ms {
        drops::frame(ms);
    }
    if let (Some(tour), Some(ms)) = (&mut state.tour, ms) {
        tour.frame(ms, &state.bench.switched());
    }
    if state.frame == COMMANDS_AT_FRAME {
        match uobject::init() {
            Ok(()) => {
                let (names, objects) = uobject::found();
                log!("engine objects: names +{names:#x}, objects +{objects:#x}");
            }
            Err(e) => log!("{e}"),
        }
        for command in &state.commands {
            // SAFETY: this is the game thread.
            match unsafe { tour::execute(command) } {
                Ok(()) => log!("> {command}"),
                Err(e) => log!("> {command}: not run: {e}"),
            }
        }
        for name in &state.report {
            match console::exec(name) {
                Ok(text) => log!("  {text}"),
                Err(e) => log!("  {name}: {e}"),
            }
        }
    }
}
