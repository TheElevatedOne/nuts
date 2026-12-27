//! Between the game and its window.
//!
//! The game asks for a Direct3D 11 swap chain and gets this module's. It draws into a texture of the mod, which goes to a swap
//! chain of the same kind, or to AMD's while frame generation is on. So the two can change places while the game runs, and the
//! game never notices.

use std::{
    ffi::c_void,
    sync::{
        Condvar, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{E_FAIL, E_NOINTERFACE, HWND},
        Graphics::{
            Direct3D11::*,
            Dxgi::{Common::*, *},
            Gdi::{DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW, GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFOEXW, MonitorFromWindow},
        },
    },
    core::{BOOL, GUID, HRESULT, IUnknown, Interface, OutRef, PCWSTR, Ref, Result, implement},
};

use crate::{fsr, gfx::gpu::text, log, settings, ue};

/// Methods of `IDXGIFactory`, `IDXGIFactory2` and `IDXGISwapChain`.
const SLOT_CREATE: usize = 10;
const SLOT_CREATE_FOR_WINDOW: usize = 15;
const SLOT_PRESENT: usize = 8;

type CreateFn = unsafe extern "system" fn(*mut c_void, *mut c_void, *const DXGI_SWAP_CHAIN_DESC, *mut *mut c_void) -> HRESULT;
type CreateForWindowFn =
    unsafe extern "system" fn(*mut c_void, *mut c_void, HWND, *const c_void, *const c_void, *mut c_void, *mut *mut c_void) -> HRESULT;
type PresentFn = unsafe extern "system" fn(*mut c_void, u32, u32) -> HRESULT;

/// Whether the game's swap chain is to be replaced, once that is known.
static ALLOWED: (Mutex<Option<bool>>, Condvar) = (Mutex::new(None), Condvar::new());
static CREATE: AtomicUsize = AtomicUsize::new(0);
static WINDOW: AtomicUsize = AtomicUsize::new(0);
static GENERATES: AtomicBool = AtomicBool::new(false);
static SCREEN: Mutex<Option<Screen>> = Mutex::new(None);

struct Screen {
    factory: IDXGIFactory,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    /// What the game asked for.
    game: DXGI_SWAP_CHAIN_DESC,
    /// What the game draws into.
    picture: Option<ID3D11Texture2D>,
    /// One of the two shows it.
    plain: Option<IDXGISwapChain>,
    generated: Option<IDXGISwapChain4>,
    /// AMD's swap chain has shown pictures in the window.
    flipped: bool,
    failed: bool,
}

// SAFETY: the game uses its swap chain on one thread at a time.
unsafe impl Send for Screen {}

/// The renderer is hooked and the settings want it, or not. The first answer counts.
pub fn allow(yes: bool) {
    ALLOWED.0.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert(yes);
    ALLOWED.1.notify_all();
}

/// The game may be faster than the mod, which needs about a second to find its way in the exe.
fn allowed() -> bool {
    let answer = ALLOWED.0.lock().unwrap_or_else(|e| e.into_inner());
    let answer = ALLOWED.1.wait_timeout_while(answer, Duration::from_secs(20), |a| a.is_none());
    answer.unwrap_or_else(|e| e.into_inner()).0.unwrap_or(false)
}

fn screen() -> MutexGuard<'static, Option<Screen>> {
    SCREEN.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether AMD's swap chain has the window.
pub fn generates() -> bool {
    GENERATES.load(Ordering::Relaxed)
}

/// The texture that the game draws into.
pub fn with_picture(work: impl FnOnce(&ID3D11Texture2D)) {
    if let Some(picture) = screen().as_ref().and_then(|s| s.picture.clone()) {
        work(&picture);
    }
}

/// Pictures per second of the monitor that the game is on.
pub fn refresh_rate() -> u32 {
    let mut monitor = MONITORINFOEXW::default();
    monitor.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    let mut mode = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
    // SAFETY: structures with their sizes set; a window that is gone gives the main monitor.
    let known = unsafe {
        let handle = MonitorFromWindow(HWND(WINDOW.load(Ordering::Relaxed) as *mut c_void), MONITOR_DEFAULTTOPRIMARY);
        let name = GetMonitorInfoW(handle, (&raw mut monitor).cast()).as_bool().then(|| PCWSTR(monitor.szDevice.as_ptr()));
        EnumDisplaySettingsW(name.unwrap_or(PCWSTR::null()), ENUM_CURRENT_SETTINGS, &mut mode).as_bool()
    };
    if known && (30..=1000).contains(&mode.dmDisplayFrequency) { mode.dmDisplayFrequency } else { 60 }
}

/// Looks after the swap chains that this factory makes, and with it all others: they are of one class.
///
/// # Safety
/// `factory` must be a live `IDXGIFactory`.
pub unsafe fn watch(factory: *mut c_void, identifier: *const GUID) {
    // On Windows Direct3D itself comes through here for factories of its own. Only these kinds are known to make swap chains
    // where this module looks.
    let known = [
        IDXGIFactory::IID, IDXGIFactory1::IID, IDXGIFactory2::IID, IDXGIFactory3::IID, IDXGIFactory4::IID, IDXGIFactory5::IID, IDXGIFactory6::IID,
        IDXGIFactory7::IID,
    ];
    // SAFETY: the caller's identifier.
    if identifier.is_null() || !known.contains(unsafe { &*identifier }) {
        return;
    }
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // SAFETY: the vtable of a live object, whose methods have the same places in every version of the interface.
        unsafe {
            let vtable = *(factory as *const *mut usize);
            CREATE.store(*vtable.add(SLOT_CREATE), Ordering::Release);
            if ue::write_pointer(vtable.add(SLOT_CREATE), create as *const () as usize).is_none() {
                log!("the game's swap chain stays its own: the factory can't be changed");
            }
            if std::env::var_os("NUTS_DUMP").is_some() {
                clock::watch(vtable.add(SLOT_CREATE_FOR_WINDOW));
            }
        }
    });
}

unsafe extern "system" fn create(factory: *mut c_void, device: *mut c_void, description: *const DXGI_SWAP_CHAIN_DESC, out: *mut *mut c_void) -> HRESULT {
    // SAFETY: the function that was in this slot, with its own arguments.
    let result = unsafe { std::mem::transmute::<usize, CreateFn>(CREATE.load(Ordering::Acquire))(factory, device, description, out) };
    if result.is_ok() {
        // SAFETY: the swap chain that was just made.
        unsafe { clock::started(*out) };
    }
    if result.is_err() || !allowed() {
        return result;
    }
    // SAFETY: what the game passed and got.
    let replaced = std::panic::catch_unwind(|| unsafe {
        let device: ID3D11Device = IUnknown::from_raw_borrowed(&device)?.cast().ok()?;
        let mut current = screen();
        if current.is_some() {
            return None;
        }
        let factory = IDXGIFactory::from_raw_borrowed(&factory)?.clone();
        let mut game = *description;
        let plain = IDXGISwapChain::from_raw_borrowed(&*out)?.clone();
        // A size of 0 is the window's.
        let real = plain.GetDesc().ok()?;
        (game.BufferDesc.Width, game.BufferDesc.Height) = (real.BufferDesc.Width, real.BufferDesc.Height);
        let mut screen = Screen {
            factory,
            context: device.GetImmediateContext().ok()?,
            device,
            game,
            picture: None,
            plain: Some(plain),
            generated: None,
            flipped: false,
            failed: false,
        };
        if let Err(e) = screen.picture() {
            log!("the game's swap chain stays its own: {}", text(e));
            return None;
        }
        log!(
            "the game's pictures go through the mod: {}x{}, format {}, {} buffers, swap effect {}, flags {:#x}",
            game.BufferDesc.Width, game.BufferDesc.Height, game.BufferDesc.Format.0, game.BufferCount, game.SwapEffect.0, game.Flags
        );
        WINDOW.store(game.OutputWindow.0 as usize, Ordering::Relaxed);
        *current = Some(screen);
        Some(IDXGISwapChain::from(Chain))
    });
    if let Ok(Some(chain)) = replaced {
        // SAFETY: the game's reference to the real one goes, and it gets one to the mod's.
        unsafe { drop(IDXGISwapChain::from_raw(std::mem::replace(&mut *out, chain.into_raw()))) };
    }
    result
}

impl Screen {
    fn picture(&mut self) -> Result<ID3D11Texture2D> {
        if let Some(picture) = &self.picture {
            return Ok(picture.clone());
        }
        let description = D3D11_TEXTURE2D_DESC {
            Width: self.game.BufferDesc.Width,
            Height: self.game.BufferDesc.Height,
            MipLevels: 1,
            ArraySize: 1,
            Format: self.game.BufferDesc.Format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut picture = None;
        // SAFETY: a complete description.
        unsafe { self.device.CreateTexture2D(&description, None, Some(&mut picture))? };
        self.picture = picture;
        self.picture.clone().ok_or_else(|| E_FAIL.into())
    }

    /// The swap chain that shows the pictures.
    fn chain(&self) -> Result<IDXGISwapChain> {
        match (&self.generated, &self.plain) {
            (Some(generated), _) => generated.cast(),
            (None, Some(plain)) => Ok(plain.clone()),
            _ => Err(E_FAIL.into()),
        }
    }

    fn create_plain(&mut self) -> Result<()> {
        let mut chain = std::ptr::null_mut();
        let mut description = self.game;
        // AMD's swap chain flips its pictures into the window, and Windows takes no pictures of the older kind for such a
        // window afterwards.
        if self.flipped && ![DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, DXGI_SWAP_EFFECT_FLIP_DISCARD].contains(&description.SwapEffect) {
            description.SwapEffect = DXGI_SWAP_EFFECT_FLIP_DISCARD;
            description.BufferCount = description.BufferCount.max(2);
        }
        // SAFETY: the factory's own function, as the game called it.
        unsafe {
            std::mem::transmute::<usize, CreateFn>(CREATE.load(Ordering::Acquire))(self.factory.as_raw(), self.device.as_raw(), &description, &mut chain).ok()?;
            self.plain = Some(IDXGISwapChain::from_raw(chain));
        }
        Ok(())
    }

    /// Whether the window is a full screen of its own, and on which output.
    fn fullscreen(&self) -> (bool, Option<IDXGIOutput>) {
        let (mut on, mut output) = (BOOL(0), None);
        // SAFETY: two results.
        let known = self.chain().and_then(|chain| unsafe { chain.GetFullscreenState(Some(&mut on), Some(&mut output)) });
        (known.is_ok() && on.as_bool(), output)
    }

    fn set_fullscreen(&self, on: bool, output: Option<&IDXGIOutput>) {
        // SAFETY: a live swap chain.
        if let Err(e) = self.chain().and_then(|chain| unsafe { chain.SetFullscreenState(on, output) }) {
            log!("full screen: {}", text(e));
        }
    }

    /// Changes from the plain swap chain to AMD's.
    fn start_generation(&mut self) {
        let (fullscreen, output) = self.fullscreen();
        let mut plain = self.plain.take();
        let context = self.context.clone();
        let started = fsr::start_generation(&self.factory, &self.game, || {
            // Only one swap chain may have the window, and none may go while it has the screen for itself.
            // SAFETY: a live swap chain.
            unsafe {
                if let (true, Some(plain)) = (fullscreen, &plain) {
                    let _ = plain.SetFullscreenState(false, None);
                }
                plain = None;
                context.Flush();
            }
        });
        match started {
            None => self.plain = plain,
            Some(Ok(chain)) => {
                self.generated = Some(chain);
                self.flipped = true;
                GENERATES.store(true, Ordering::Relaxed);
                if fullscreen {
                    self.set_fullscreen(true, output.as_ref());
                }
                log!("frame generation shows the pictures now, at {} per second at most", refresh_rate());
            }
            Some(Err(e)) => {
                self.give_up(&e);
                if fullscreen {
                    self.set_fullscreen(true, output.as_ref());
                }
            }
        }
    }

    /// Back to the plain swap chain.
    fn stop_generation(&mut self) {
        let (fullscreen, output) = self.fullscreen();
        if fullscreen {
            self.set_fullscreen(false, None);
        }
        self.generated = None;
        fsr::stop_generation();
        GENERATES.store(false, Ordering::Relaxed);
        if self.plain.is_none() {
            if let Err(e) = self.create_plain() {
                log!("error: the game's swap chain can't be made again: {}", text(e));
            }
        }
        if fullscreen {
            self.set_fullscreen(true, output.as_ref());
        }
    }

    /// The same, for good.
    fn give_up(&mut self, reason: &str) {
        settings::rule_out(settings::Part::FrameGeneration, reason);
        self.failed = true;
        self.stop_generation();
    }

    fn present(&mut self, sync: u32, flags: DXGI_PRESENT) -> HRESULT {
        let settings = settings::get().frame_generation;
        let picture = match self.picture() {
            Ok(picture) => picture,
            Err(e) => return e.code(),
        };
        if settings.enabled && self.generated.is_none() && !self.failed {
            self.start_generation();
        } else if !settings.enabled && self.generated.is_some() {
            log!("frame generation is off");
            self.stop_generation();
        }
        if self.generated.is_some() {
            match fsr::present(&picture, sync, &settings) {
                Ok(()) => return HRESULT(0),
                Err(e) => self.give_up(&e),
            }
        }
        let Some(plain) = &self.plain else { return E_FAIL };
        // SAFETY: both have the same size and format.
        unsafe {
            match plain.GetBuffer::<ID3D11Texture2D>(0) {
                Ok(back) => self.context.CopyResource(&back, &picture),
                Err(e) => return e.code(),
            }
            plain.Present(sync, flags)
        }
    }

    fn resize(&mut self, count: u32, size: [u32; 2], format: DXGI_FORMAT, flags: DXGI_SWAP_CHAIN_FLAG) -> Result<()> {
        // The game has let go of its picture.
        self.picture = None;
        let mut game = self.game;
        (game.BufferDesc.Width, game.BufferDesc.Height, game.Flags) = (size[0], size[1], flags.0 as u32);
        if format != DXGI_FORMAT_UNKNOWN {
            game.BufferDesc.Format = format;
        }
        if count != 0 {
            game.BufferCount = count;
        }
        if self.generated.is_some() && size[0] != 0 && size[1] != 0 {
            self.game = game;
            if let Err(e) = fsr::resize_generation(&game) {
                self.give_up(&e);
            }
            return Ok(());
        }
        let chain = self.chain()?;
        // SAFETY: nothing holds the old buffers.
        unsafe {
            chain.ResizeBuffers(count, size[0], size[1], format, flags)?;
            let real = chain.GetDesc()?;
            (game.BufferDesc.Width, game.BufferDesc.Height) = (real.BufferDesc.Width, real.BufferDesc.Height);
        }
        self.game = game;
        Ok(())
    }
}

/// What the game holds.
#[implement(IDXGISwapChain)]
struct Chain;

impl Drop for Chain {
    fn drop(&mut self) {
        let gone = screen().take();
        if gone.is_some_and(|s| s.generated.is_some()) {
            fsr::stop_generation();
        }
    }
}

fn with<T>(work: impl FnOnce(&mut Screen) -> Result<T>) -> Result<T> {
    match screen().as_mut() {
        Some(screen) => work(screen),
        None => Err(E_FAIL.into()),
    }
}

/// `QueryInterface` as the methods want it that give another object.
unsafe fn query(object: &impl Interface, identifier: *const GUID, out: *mut *mut c_void) -> Result<()> {
    if identifier.is_null() || out.is_null() {
        return Err(E_NOINTERFACE.into());
    }
    // SAFETY: the caller's pointers.
    unsafe { object.query(identifier, out).ok() }
}

#[allow(non_snake_case)]
impl IDXGIObject_Impl for Chain_Impl {
    fn SetPrivateData(&self, name: *const GUID, size: u32, data: *const c_void) -> Result<()> {
        // SAFETY: the caller's arguments.
        with(|s| unsafe { s.chain()?.SetPrivateData(name, size, data) })
    }
    fn SetPrivateDataInterface(&self, name: *const GUID, object: Ref<'_, IUnknown>) -> Result<()> {
        // SAFETY: as above.
        with(|s| unsafe { s.chain()?.SetPrivateDataInterface(name, object.as_ref()) })
    }
    fn GetPrivateData(&self, name: *const GUID, size: *mut u32, data: *mut c_void) -> Result<()> {
        // SAFETY: as above.
        with(|s| unsafe { s.chain()?.GetPrivateData(name, size, data) })
    }
    fn GetParent(&self, identifier: *const GUID, parent: *mut *mut c_void) -> Result<()> {
        // SAFETY: as above.
        with(|s| unsafe { query(&s.factory, identifier, parent) })
    }
}

#[allow(non_snake_case)]
impl IDXGIDeviceSubObject_Impl for Chain_Impl {
    fn GetDevice(&self, identifier: *const GUID, device: *mut *mut c_void) -> Result<()> {
        // SAFETY: the caller's pointers.
        with(|s| unsafe { query(&s.device, identifier, device) })
    }
}

#[allow(non_snake_case)]
impl IDXGISwapChain_Impl for Chain_Impl {
    fn Present(&self, sync: u32, flags: DXGI_PRESENT) -> HRESULT {
        match std::panic::catch_unwind(|| screen().as_mut().map_or(E_FAIL, |s| s.present(sync, flags))) {
            Ok(result) => result,
            Err(_) => {
                if let Some(screen) = screen().as_mut() {
                    screen.give_up("an error");
                }
                HRESULT(0)
            }
        }
    }

    fn GetBuffer(&self, _buffer: u32, identifier: *const GUID, surface: *mut *mut c_void) -> Result<()> {
        // SAFETY: the caller's pointers.
        with(|s| unsafe { query(&s.picture()?, identifier, surface) })
    }

    fn SetFullscreenState(&self, on: BOOL, target: Ref<'_, IDXGIOutput>) -> Result<()> {
        // SAFETY: a live swap chain.
        with(|s| unsafe { s.chain()?.SetFullscreenState(on.as_bool(), target.as_ref()) })
    }

    fn GetFullscreenState(&self, on: *mut BOOL, target: OutRef<'_, IDXGIOutput>) -> Result<()> {
        let (state, output) = with(|s| Ok(s.fullscreen()))?;
        if !on.is_null() {
            // SAFETY: the caller's pointer.
            unsafe { *on = BOOL::from(state) };
        }
        if !target.is_null() {
            target.write(output)?;
        }
        Ok(())
    }

    fn GetDesc(&self) -> Result<DXGI_SWAP_CHAIN_DESC> {
        with(|s| Ok(DXGI_SWAP_CHAIN_DESC { Windowed: BOOL::from(!s.fullscreen().0), ..s.game }))
    }

    fn ResizeBuffers(&self, count: u32, width: u32, height: u32, format: DXGI_FORMAT, flags: &DXGI_SWAP_CHAIN_FLAG) -> Result<()> {
        with(|s| s.resize(count, [width, height], format, *flags))
    }

    fn ResizeTarget(&self, mode: *const DXGI_MODE_DESC) -> Result<()> {
        // SAFETY: the caller's pointer.
        with(|s| unsafe { s.chain()?.ResizeTarget(mode) })
    }

    fn GetContainingOutput(&self) -> Result<IDXGIOutput> {
        // SAFETY: a live swap chain.
        with(|s| unsafe { s.chain()?.GetContainingOutput() })
    }

    fn GetFrameStatistics(&self, statistics: *mut DXGI_FRAME_STATISTICS) -> Result<()> {
        // SAFETY: the caller's pointer.
        with(|s| unsafe { s.chain()?.GetFrameStatistics(statistics) })
    }

    fn GetLastPresentCount(&self) -> Result<u32> {
        // SAFETY: a live swap chain.
        with(|s| unsafe { s.chain()?.GetLastPresentCount() })
    }
}

/// For tests: when the pictures really go to the window, computed ones included.
mod clock {
    use super::*;

    static CREATE_FOR_WINDOW: AtomicUsize = AtomicUsize::new(0);
    static PRESENT: AtomicUsize = AtomicUsize::new(0);
    static TIMES: Mutex<Vec<Instant>> = Mutex::new(Vec::new());
    pub unsafe fn watch(slot: *mut usize) {
        // SAFETY: a slot of a live vtable.
        unsafe {
            CREATE_FOR_WINDOW.store(*slot, Ordering::Release);
            ue::write_pointer(slot, create as *const () as usize);
        }
    }

    unsafe extern "system" fn create(
        factory: *mut c_void, device: *mut c_void, window: HWND, a: *const c_void, b: *const c_void, c: *mut c_void, out: *mut *mut c_void,
    ) -> HRESULT {
        // SAFETY: the function that was in this slot, with its own arguments; the result is a live swap chain.
        unsafe {
            let result = std::mem::transmute::<usize, CreateForWindowFn>(CREATE_FOR_WINDOW.load(Ordering::Acquire))(factory, device, window, a, b, c, out);
            if result.is_ok() {
                started(*out);
            }
            result
        }
    }

    /// # Safety
    /// `chain` must be a live swap chain.
    pub unsafe fn started(chain: *mut c_void) {
        if CREATE_FOR_WINDOW.load(Ordering::Acquire) != 0 && PRESENT.load(Ordering::Acquire) == 0 {
            // SAFETY: as above.
            unsafe {
                let slot = (*(chain as *const *mut usize)).add(SLOT_PRESENT);
                PRESENT.store(*slot, Ordering::Release);
                ue::write_pointer(slot, present as *const () as usize);
            }
        }
    }

    unsafe extern "system" fn present(this: *mut c_void, sync: u32, flags: u32) -> HRESULT {
        // SAFETY: as above.
        let result = unsafe { std::mem::transmute::<usize, PresentFn>(PRESENT.load(Ordering::Acquire))(this, sync, flags) };
        let mut times = TIMES.lock().unwrap_or_else(|e| e.into_inner());
        times.push(Instant::now());
        let span = times[times.len() - 1] - times[0];
        if span.as_secs_f64() > 3.0 {
            let gaps: Vec<f64> = times.windows(2).map(|w| (w[1] - w[0]).as_secs_f64() * 1000.0).collect();
            let mean = gaps.iter().sum::<f64>() / gaps.len() as f64;
            let spread = (gaps.iter().map(|g| (g - mean).powi(2)).sum::<f64>() / gaps.len() as f64).sqrt();
            // Computed and drawn pictures take turns, so the even gaps are of one kind and the odd ones of the other.
            let side = |odd: usize| gaps.iter().skip(odd).step_by(2).sum::<f64>() / (gaps.len() / 2).max(1) as f64;
            let mut sorted = gaps.clone();
            sorted.sort_by(f64::total_cmp);
            let at = |part: f64| sorted[((sorted.len() - 1) as f64 * part) as usize];
            log!(
                "shown: {:.1} pictures per second, {mean:.2} ms apart (spread {spread:.2}, 1% {:.2}, 99% {:.2}, worst {:.2}), turns {:.2} / {:.2}",
                1000.0 / mean, at(0.01), at(0.99), at(1.0), side(0), side(1)
            );
            times.clear();
        }
        result
    }
}
