//! On Linux: puts the work of Direct3D 11 and Direct3D 12 in order without the processor.
//!
//! There both are translated to Vulkan, and a fence that the two share is watched by a thread of Wine: each time the work goes
//! from one side to the other, the graphics card runs dry until that thread has noticed. DXVK and vkd3d-proton hand out their
//! Vulkan queues, so the mod shares a semaphore of its own between them, for which the graphics card waits by itself.
//! On Windows there are no such queues, and Direct3D's own fences do the same.

use std::ffi::c_void;

use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE},
        Graphics::{
            Direct3D11::ID3D11Device,
            Direct3D12::{ID3D12CommandQueue, ID3D12Device5},
        },
        System::LibraryLoader::{GetProcAddress, LoadLibraryW},
    },
    core::{GUID, HRESULT, IUnknown, Interface, s, w},
};

use super::gpu::text;

/// `IDXGIVkInteropDevice` of DXVK, and its methods.
const DXVK: GUID = GUID::from_u128(0xe2ef5fa5_dc21_4af7_90c4_f67ef6a09323);
const DXVK_HANDLES: usize = 3;
const DXVK_QUEUE: usize = 4;
const DXVK_FLUSH: usize = 6;
const DXVK_LOCK: usize = 7;
const DXVK_UNLOCK: usize = 8;

/// `ID3D12DXVKInteropDevice` of vkd3d-proton, and its methods.
const VKD3D: GUID = GUID::from_u128(0x39da4e09_bd1c_4198_9fae_86bbe3be41fd);
const VKD3D_HANDLES: usize = 7;
const VKD3D_QUEUE: usize = 8;
const VKD3D_LOCK: usize = 11;
const VKD3D_UNLOCK: usize = 12;

const SEMAPHORE_CREATE_INFO: u32 = 9;
const SEMAPHORE_TYPE_CREATE_INFO: u32 = 1_000_207_002;
const EXPORT_SEMAPHORE_CREATE_INFO: u32 = 1_000_077_000;
const IMPORT_SEMAPHORE_WIN32_HANDLE_INFO: u32 = 1_000_078_000;
const SEMAPHORE_GET_WIN32_HANDLE_INFO: u32 = 1_000_078_003;
const SUBMIT_INFO_2: u32 = 1_000_314_004;
const SEMAPHORE_SUBMIT_INFO: u32 = 1_000_314_005;
const TIMELINE: u32 = 1;
const OPAQUE_WIN32: u32 = 2;
const ALL_COMMANDS: u64 = 0x10000;

#[repr(C)]
struct SemaphoreType {
    kind: u32,
    next: *const c_void,
    semaphore_type: u32,
    value: u64,
}

#[repr(C)]
struct Export {
    kind: u32,
    next: *const c_void,
    handle_types: u32,
}

#[repr(C)]
struct SemaphoreCreate {
    kind: u32,
    next: *const c_void,
    flags: u32,
}

#[repr(C)]
struct GetHandle {
    kind: u32,
    next: *const c_void,
    semaphore: u64,
    handle_type: u32,
}

#[repr(C)]
struct Import {
    kind: u32,
    next: *const c_void,
    semaphore: u64,
    flags: u32,
    handle_type: u32,
    handle: HANDLE,
    name: *const u16,
}

#[repr(C)]
struct SemaphoreSubmit {
    kind: u32,
    next: *const c_void,
    semaphore: u64,
    value: u64,
    stages: u64,
    device: u32,
}

#[repr(C)]
struct Submit {
    kind: u32,
    next: *const c_void,
    flags: u32,
    waits: u32,
    wait: *const SemaphoreSubmit,
    commands: u32,
    command: *const c_void,
    signals: u32,
    signal: *const SemaphoreSubmit,
}

type GetProcFn = unsafe extern "system" fn(usize, *const u8) -> usize;
type CreateSemaphoreFn = unsafe extern "system" fn(usize, *const SemaphoreCreate, *const c_void, *mut u64) -> i32;
type DestroySemaphoreFn = unsafe extern "system" fn(usize, u64, *const c_void);
type GetHandleFn = unsafe extern "system" fn(usize, *const GetHandle, *mut HANDLE) -> i32;
type ImportFn = unsafe extern "system" fn(usize, *const Import) -> i32;
type SubmitFn = unsafe extern "system" fn(usize, u32, *const Submit, u64) -> i32;

/// One of the two Vulkan devices, with its queue and its view of the semaphore.
struct Side {
    device: usize,
    queue: usize,
    semaphore: u64,
    destroy: DestroySemaphoreFn,
    submit: SubmitFn,
}

impl Side {
    /// # Safety
    /// `device` must be a live Vulkan device and `queue` one of its queues.
    unsafe fn new(get: GetProcFn, device: usize, queue: usize, exported: bool) -> Result<Side, String> {
        // SAFETY: Vulkan's functions as its registry declares them.
        unsafe {
            let create: CreateSemaphoreFn = std::mem::transmute(function(get, device, "vkCreateSemaphore\0")?);
            let destroy: DestroySemaphoreFn = std::mem::transmute(function(get, device, "vkDestroySemaphore\0")?);
            let submit: SubmitFn = std::mem::transmute(function(get, device, "vkQueueSubmit2\0").or_else(|_| function(get, device, "vkQueueSubmit2KHR\0"))?);
            let export = Export { kind: EXPORT_SEMAPHORE_CREATE_INFO, next: std::ptr::null(), handle_types: OPAQUE_WIN32 };
            let next = if exported { (&raw const export).cast() } else { std::ptr::null() };
            let timeline = SemaphoreType { kind: SEMAPHORE_TYPE_CREATE_INFO, next, semaphore_type: TIMELINE, value: 0 };
            let description = SemaphoreCreate { kind: SEMAPHORE_CREATE_INFO, next: (&raw const timeline).cast(), flags: 0 };
            let mut semaphore = 0;
            match create(device, &description, std::ptr::null(), &mut semaphore) {
                0 => Ok(Side { device, queue, semaphore, destroy, submit }),
                e => Err(format!("vkCreateSemaphore: {e}")),
            }
        }
    }

    /// The queue sets the semaphore after everything before, or everything after waits for it.
    ///
    /// # Safety
    /// The queue must be locked for this thread.
    unsafe fn put(&self, waits: bool, value: u64) -> Result<(), String> {
        let semaphore = SemaphoreSubmit { kind: SEMAPHORE_SUBMIT_INFO, next: std::ptr::null(), semaphore: self.semaphore, value, stages: ALL_COMMANDS, device: 0 };
        let submit = Submit {
            kind: SUBMIT_INFO_2,
            next: std::ptr::null(),
            flags: 0,
            waits: u32::from(waits),
            wait: &semaphore,
            commands: 0,
            command: std::ptr::null(),
            signals: u32::from(!waits),
            signal: &semaphore,
        };
        // SAFETY: a complete description.
        match unsafe { (self.submit)(self.queue, 1, &submit, 0) } {
            0 => Ok(()),
            e => Err(format!("vkQueueSubmit2: {e}")),
        }
    }
}

impl Drop for Side {
    fn drop(&mut self) {
        // SAFETY: the owner has waited for the queues.
        unsafe { (self.destroy)(self.device, self.semaphore, std::ptr::null()) };
    }
}

unsafe fn function(get: GetProcFn, device: usize, name: &str) -> Result<usize, String> {
    // SAFETY: a null-terminated name.
    match unsafe { get(device, name.as_ptr()) } {
        0 => Err(format!("no {}", name.trim_end_matches('\0'))),
        address => Ok(address),
    }
}

/// A method of a COM object.
///
/// # Safety
/// `F` must be the type of the method in this slot.
unsafe fn method<F: Copy>(object: &IUnknown, slot: usize) -> F {
    // SAFETY: the vtable of a live object.
    unsafe { std::mem::transmute_copy(&*(*(object.as_raw() as *const *const usize)).add(slot)) }
}

fn vkd3d_queue(vkd3d: &IUnknown, queue: &ID3D12CommandQueue) -> Result<usize, String> {
    type Queue = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut usize, *mut u32) -> HRESULT;
    let (mut found, mut family) = (0usize, 0u32);
    // SAFETY: the method as vkd3d-proton declares it.
    unsafe { method::<Queue>(vkd3d, VKD3D_QUEUE)(vkd3d.as_raw(), queue.as_raw(), &mut found, &mut family).ok().map_err(text)? };
    Ok(found)
}

pub struct Relay {
    dxvk: IUnknown,
    vkd3d: IUnknown,
    old: Side,
    new: Side,
}

// SAFETY: only the render thread uses it.
unsafe impl Send for Relay {}

impl Relay {
    /// Nothing if the two sides aren't DXVK and vkd3d-proton.
    /// Whether Direct3D 12 is translated to Vulkan here, by vkd3d-proton.
    pub fn translated(device: &ID3D12Device5) -> bool {
        let mut vkd3d = std::ptr::null_mut();
        // SAFETY: a live device; what comes back is let go of again.
        unsafe { device.query(&VKD3D, &mut vkd3d).is_ok() && !vkd3d.is_null() && { drop(IUnknown::from_raw(vkd3d)); true } }
    }

    pub fn new(old: &ID3D11Device, device: &ID3D12Device5, queue: &ID3D12CommandQueue) -> Result<Option<Relay>, String> {
        type Handles = unsafe extern "system" fn(*mut c_void, *mut usize, *mut usize, *mut usize) -> HRESULT;
        type OldHandles = unsafe extern "system" fn(*mut c_void, *mut usize, *mut usize, *mut usize);
        type OldQueue = unsafe extern "system" fn(*mut c_void, *mut usize, *mut u32);
        // SAFETY: the two interfaces' methods as their projects declare them.
        unsafe {
            let (mut dxvk, mut vkd3d) = (std::ptr::null_mut(), std::ptr::null_mut());
            if old.query(&DXVK, &mut dxvk).is_err() || dxvk.is_null() {
                return Ok(None);
            }
            let dxvk = IUnknown::from_raw(dxvk);
            if device.query(&VKD3D, &mut vkd3d).is_err() || vkd3d.is_null() {
                return Ok(None);
            }
            let vkd3d = IUnknown::from_raw(vkd3d);
            let (mut instance, mut card, mut family) = (0usize, 0usize, 0u32);
            let (mut old_device, mut old_queue, mut new_device) = (0usize, 0usize, 0usize);
            method::<OldHandles>(&dxvk, DXVK_HANDLES)(dxvk.as_raw(), &mut instance, &mut card, &mut old_device);
            method::<OldQueue>(&dxvk, DXVK_QUEUE)(dxvk.as_raw(), &mut old_queue, &mut family);
            method::<Handles>(&vkd3d, VKD3D_HANDLES)(vkd3d.as_raw(), &mut instance, &mut card, &mut new_device).ok().map_err(text)?;
            let new_queue = vkd3d_queue(&vkd3d, queue)?;
            if [old_device, old_queue, new_device, new_queue].contains(&0) {
                return Err("a Vulkan handle is missing".into());
            }
            let library = LoadLibraryW(w!("vulkan-1.dll")).or_else(|_| LoadLibraryW(w!("winevulkan.dll"))).map_err(text)?;
            let get = GetProcAddress(library, s!("vkGetDeviceProcAddr")).ok_or("no vkGetDeviceProcAddr")?;
            let get: GetProcFn = std::mem::transmute(get);

            let relay = Relay { dxvk, vkd3d, old: Side::new(get, old_device, old_queue, true)?, new: Side::new(get, new_device, new_queue, false)? };
            let export: GetHandleFn = std::mem::transmute(function(get, old_device, "vkGetSemaphoreWin32HandleKHR\0")?);
            let import: ImportFn = std::mem::transmute(function(get, new_device, "vkImportSemaphoreWin32HandleKHR\0")?);
            let wanted =
                GetHandle { kind: SEMAPHORE_GET_WIN32_HANDLE_INFO, next: std::ptr::null(), semaphore: relay.old.semaphore, handle_type: OPAQUE_WIN32 };
            let mut handle = HANDLE::default();
            match export(old_device, &wanted, &mut handle) {
                0 => {}
                e => return Err(format!("vkGetSemaphoreWin32HandleKHR: {e}")),
            }
            let source = Import {
                kind: IMPORT_SEMAPHORE_WIN32_HANDLE_INFO,
                next: std::ptr::null(),
                semaphore: relay.new.semaphore,
                flags: 0,
                handle_type: OPAQUE_WIN32,
                handle,
                name: std::ptr::null(),
            };
            let result = import(new_device, &source);
            let _ = CloseHandle(handle);
            if result != 0 {
                return Err(format!("vkImportSemaphoreWin32HandleKHR: {result}"));
            }
            Ok(Some(relay))
        }
    }

    /// The Direct3D 12 side has another queue now.
    pub fn use_queue(&mut self, queue: &ID3D12CommandQueue) -> Result<(), String> {
        self.new.queue = vkd3d_queue(&self.vkd3d, queue)?;
        Ok(())
    }

    /// Direct3D 11 sets the semaphore after all it got so far.
    pub fn old_signals(&self, value: u64) -> Result<(), String> {
        type Do = unsafe extern "system" fn(*mut c_void);
        // SAFETY: no arguments.
        unsafe { method::<Do>(&self.dxvk, DXVK_FLUSH)(self.dxvk.as_raw()) };
        self.on_old(false, value)
    }

    /// What Direct3D 11 gets from here on waits for the semaphore. It must have been sent what came before.
    pub fn old_waits(&self, value: u64) -> Result<(), String> {
        self.on_old(true, value)
    }

    fn on_old(&self, waits: bool, value: u64) -> Result<(), String> {
        type Do = unsafe extern "system" fn(*mut c_void);
        // SAFETY: the lock is for this thread, and lets nothing that was sent before stay behind.
        unsafe {
            method::<Do>(&self.dxvk, DXVK_LOCK)(self.dxvk.as_raw());
            let result = self.old.put(waits, value);
            method::<Do>(&self.dxvk, DXVK_UNLOCK)(self.dxvk.as_raw());
            result
        }
    }

    pub fn new_signals(&self, queue: &ID3D12CommandQueue, value: u64) -> Result<(), String> {
        self.on_new(queue, false, value)
    }

    pub fn new_waits(&self, queue: &ID3D12CommandQueue, value: u64) -> Result<(), String> {
        self.on_new(queue, true, value)
    }

    fn on_new(&self, queue: &ID3D12CommandQueue, waits: bool, value: u64) -> Result<(), String> {
        type Do = unsafe extern "system" fn(*mut c_void, *mut c_void) -> HRESULT;
        // SAFETY: as above.
        unsafe {
            method::<Do>(&self.vkd3d, VKD3D_LOCK)(self.vkd3d.as_raw(), queue.as_raw()).ok().map_err(text)?;
            let result = self.new.put(waits, value);
            method::<Do>(&self.vkd3d, VKD3D_UNLOCK)(self.vkd3d.as_raw(), queue.as_raw()).ok().map_err(text)?;
            result
        }
    }
}
