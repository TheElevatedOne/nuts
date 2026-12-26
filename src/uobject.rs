//! The engine's objects and names, read straight from memory (Unreal Engine 4.23 layouts), and calls of their functions.
//!
//! Neither the name pool nor the object array is found by a code pattern. Both are globals of the exe with a
//! shape nothing else has, so the exe's data is searched for that shape:
//! - the name pool's first block starts with the names `None` and `ByteProperty`;
//! - the object array's counts fit each other and its first objects carry the indices 0 and 1.
//!
//! Layouts used: `UObjectBase` { vtable, flags, index +0xC, class +0x10, name +0x18, outer +0x20 },
//! `UField::Next` +0x28, `UStruct` { super +0x40, children +0x48, size +0x50 }, `UFunction` { flags +0x98, size of the
//! parameters +0x9E, offset of the result +0xA0 }, `UProperty` { size of an element +0x34, offset +0x44 },
//! `FNameEntry` { u16 header: bit 0 wide, bits 6.. length; text }. `UObject::ProcessEvent` is slot 66 of the vtable.

use std::{
    ffi::c_void,
    sync::atomic::{AtomicUsize, Ordering},
};

use crate::ue;

const OBJECT_INDEX: usize = 0xC;
const OBJECT_CLASS: usize = 0x10;
const OBJECT_NAME: usize = 0x18;
const OBJECT_OUTER: usize = 0x20;
const FIELD_NEXT: usize = 0x28;
const STRUCT_SUPER: usize = 0x40;
const STRUCT_CHILDREN: usize = 0x48;
const FUNCTION_FLAGS: usize = 0x98;
const FUNCTION_PARAMS_SIZE: usize = 0x9E;
const PROPERTY_SIZE: usize = 0x34;
const PROPERTY_OFFSET: usize = 0x44;
/// `UObject::ProcessEvent` in every object's vtable.
const PROCESS_EVENT: usize = 66;
/// `FUNC_BlueprintCallable`, `FUNC_Native`, ...: the bits a function may have are below this; more means a wrong layout.
const FUNCTION_NATIVE: u32 = 0x400;
const ITEMS_PER_CHUNK: usize = 64 * 1024;
const ITEM_SIZE: usize = 0x18;

/// `FNamePool`'s array of blocks.
static NAME_BLOCKS: AtomicUsize = AtomicUsize::new(0);
/// `GUObjectArray.ObjObjects`.
static OBJECTS: AtomicUsize = AtomicUsize::new(0);

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcess() -> isize;
    fn ReadProcessMemory(process: isize, address: *const c_void, buffer: *mut c_void, size: usize, read: *mut usize) -> i32;
}

/// Reads memory that may not be there. Only for the search; everything after it reads directly.
pub fn read<const N: usize>(address: usize) -> Option<[u8; N]> {
    let mut buffer = [0u8; N];
    let mut done = 0usize;
    // SAFETY: the system checks the address; the buffer is N bytes.
    let ok = unsafe { ReadProcessMemory(GetCurrentProcess(), address as *const c_void, buffer.as_mut_ptr().cast(), N, &mut done) };
    (ok != 0 && done == N).then_some(buffer)
}

pub fn read_usize(address: usize) -> Option<usize> {
    read::<8>(address).map(usize::from_le_bytes)
}

pub fn plausible_pointer(value: usize) -> bool {
    value > 0x10000 && value < 0x7FFF_FFFF_0000 && value % 8 == 0
}

fn is_name_block(block: usize) -> bool {
    let Some(bytes) = read::<20>(block) else { return false };
    let header = |at: usize| u16::from_le_bytes([bytes[at], bytes[at + 1]]);
    header(0) >> 6 == 4 && header(0) & 1 == 0 && &bytes[2..6] == b"None" && header(6) >> 6 == 12 && &bytes[8..20] == b"ByteProperty"
}

fn is_object_array(address: usize) -> bool {
    let Some(bytes) = read::<0x20>(address) else { return false };
    let int = |at: usize| i32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as i64;
    let (max_elements, elements, max_chunks, chunks) = (int(0x10), int(0x14), int(0x18), int(0x1C));
    let per_chunk = ITEMS_PER_CHUNK as i64;
    if !(1000..=0x400_0000).contains(&max_elements) || !(1000..=max_elements).contains(&elements) {
        return false;
    }
    if chunks != elements / per_chunk + 1 || max_chunks < chunks || max_chunks > max_elements / per_chunk + 1 {
        return false;
    }
    let chunk = usize::from_le_bytes(bytes[0..8].try_into().unwrap());
    let Some(first) = read_usize(chunk).filter(|p| plausible_pointer(*p)) else { return false };
    (0..2).all(|i| {
        read_usize(first + i * ITEM_SIZE)
            .filter(|p| plausible_pointer(*p))
            .and_then(|object| read::<4>(object + OBJECT_INDEX))
            .is_some_and(|index| u32::from_le_bytes(index) as usize == i)
    })
}

/// Finds the name pool and the object array. Call once the engine has created its first objects.
pub fn init() -> Result<(), String> {
    if NAME_BLOCKS.load(Ordering::Acquire) != 0 && OBJECTS.load(Ordering::Acquire) != 0 {
        return Ok(());
    }
    let (start, size) = ue::section(b".data").ok_or("no .data section in the exe")?;
    let (mut names, mut objects) = (0, 0);
    for address in (start..start + size - 0x20).step_by(8) {
        // SAFETY: inside the exe's data section.
        let value = unsafe { (address as *const usize).read() };
        if !plausible_pointer(value) {
            continue;
        }
        if names == 0 && is_name_block(value) {
            names = address;
        } else if objects == 0 && is_object_array(address) {
            objects = address;
        }
        if names != 0 && objects != 0 {
            break;
        }
    }
    if names == 0 || objects == 0 {
        return Err(format!("engine globals not found (name pool {names:#x}, object array {objects:#x})"));
    }
    NAME_BLOCKS.store(names, Ordering::Release);
    OBJECTS.store(objects, Ordering::Release);
    Ok(())
}

/// The addresses found, relative to the exe, for the log.
pub fn found() -> (usize, usize) {
    let base = ue::image_base();
    (NAME_BLOCKS.load(Ordering::Acquire).wrapping_sub(base), OBJECTS.load(Ordering::Acquire).wrapping_sub(base))
}

/// # Safety
/// `address` must be readable.
unsafe fn field(address: usize, offset: usize) -> usize {
    unsafe { ((address + offset) as *const usize).read_unaligned() }
}

/// The text of a name, with its number if it has one.
///
/// # Safety
/// `init` must have succeeded and the pair must come from a live object.
pub unsafe fn name_text(index: u32, number: u32) -> String {
    let blocks = NAME_BLOCKS.load(Ordering::Acquire);
    if blocks == 0 {
        return String::new();
    }
    // SAFETY: an index of a live name points at an entry in an allocated block.
    let mut text = unsafe {
        let block = field(blocks, (index >> 16) as usize * 8);
        if block == 0 {
            return String::new();
        }
        let entry = (block + (index & 0xFFFF) as usize * 2) as *const u8;
        let header = entry.cast::<u16>().read_unaligned();
        let length = (header >> 6) as usize;
        if header & 1 != 0 {
            let wide: Vec<u16> = (0..length).map(|i| entry.add(2 + i * 2).cast::<u16>().read_unaligned()).collect();
            String::from_utf16_lossy(&wide)
        } else {
            String::from_utf8_lossy(std::slice::from_raw_parts(entry.add(2), length)).into_owned()
        }
    };
    if number != 0 {
        text.push_str(&format!("_{}", number - 1));
    }
    text
}

/// A `UObject`. Only valid while the object lives: use it on the game thread, at once.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Object(pub usize);

impl Object {
    pub fn is_null(self) -> bool {
        self.0 == 0
    }

    /// # Safety
    /// The object must be alive.
    pub unsafe fn class(self) -> Object {
        Object(unsafe { field(self.0, OBJECT_CLASS) })
    }

    /// # Safety
    /// The object must be alive.
    pub unsafe fn outer(self) -> Object {
        Object(unsafe { field(self.0, OBJECT_OUTER) })
    }

    /// # Safety
    /// The object must be alive.
    pub unsafe fn name(self) -> String {
        unsafe {
            let name = field(self.0, OBJECT_NAME);
            name_text(name as u32, (name >> 32) as u32)
        }
    }

    /// The class this class or struct derives from.
    ///
    /// # Safety
    /// The object must be a live `UStruct`.
    pub unsafe fn super_struct(self) -> Object {
        Object(unsafe { field(self.0, STRUCT_SUPER) })
    }
}

/// Whether `init` has found the engine's names and objects.
pub fn ready() -> bool {
    OBJECTS.load(Ordering::Acquire) != 0
}

/// Whether there is an object at `address`: the index in it leads back to it.
pub fn is_live(address: usize) -> bool {
    let array = OBJECTS.load(Ordering::Acquire);
    if array == 0 || address < 0x10000 || address & 7 != 0 {
        return false;
    }
    let Some(index) = read::<4>(address + OBJECT_INDEX).map(|b| i32::from_le_bytes(b) as usize) else { return false };
    (|| {
        let count = i32::from_le_bytes(read::<4>(array + 0x14)?) as usize;
        if index >= count {
            return None;
        }
        let chunk = read_usize(read_usize(array)? + index / ITEMS_PER_CHUNK * 8)?;
        read_usize(chunk + index % ITEMS_PER_CHUNK * ITEM_SIZE)
    })() == Some(address)
}

/// Calls `visit` for every object the engine has.
///
/// # Safety
/// Game thread only, and `init` must have succeeded.
pub unsafe fn for_each_object(mut visit: impl FnMut(Object)) {
    let array = OBJECTS.load(Ordering::Acquire);
    if array == 0 {
        return;
    }
    unsafe {
        let chunks = field(array, 0);
        let count = ((array + 0x14) as *const i32).read() as usize;
        for index in 0..count {
            let chunk = field(chunks, index / ITEMS_PER_CHUNK * 8);
            if chunk == 0 {
                continue;
            }
            let object = field(chunk, index % ITEMS_PER_CHUNK * ITEM_SIZE);
            if object != 0 {
                visit(Object(object));
            }
        }
    }
}

/// The name (`FName`) for a text, through the engine's own conversion.
///
/// # Safety
/// Game thread only, and `init` must have succeeded.
pub unsafe fn name_of(text: &str) -> Result<u64, String> {
    // SAFETY: game thread, live objects.
    unsafe {
        let strings = library("KismetStringLibrary").ok_or("no KismetStringLibrary")?;
        let wide = crate::ue::wide(text);
        // { FString, FName result }
        let mut params = [wide.as_ptr() as u64, (wide.len() as u64) << 32 | wide.len() as u64, 0];
        strings.call("Conv_StringToName", &mut params)?;
        Ok(params[2])
    }
}

impl Object {
    /// The name as the engine keeps it, for quick comparisons.
    ///
    /// # Safety
    /// The object must be alive.
    pub unsafe fn raw_name(self) -> u64 {
        // SAFETY: a field of every object.
        unsafe { ((self.0 + OBJECT_NAME) as *const u64).read() }
    }

    /// Whether the object is of this class or one derived from it.
    ///
    /// # Safety
    /// The object must be alive.
    pub unsafe fn is_a(self, class: &str) -> bool {
        let mut at = unsafe { self.class() };
        for _ in 0..64 {
            if at.is_null() {
                return false;
            }
            if unsafe { at.name() } == class {
                return true;
            }
            at = unsafe { at.super_struct() };
        }
        false
    }

    /// A function or property of this class, or of one it derives from, by name.
    ///
    /// # Safety
    /// The object must be a live `UStruct`.
    pub unsafe fn member(self, name: &str) -> Option<Object> {
        unsafe { self.member_where(|other| other == name) }
    }

    /// The first function or property of this class, or of one it derives from, whose name `accept` takes.
    ///
    /// # Safety
    /// The object must be a live `UStruct`.
    pub unsafe fn member_where(self, accept: impl Fn(&str) -> bool) -> Option<Object> {
        let mut class = self;
        for _ in 0..64 {
            if class.is_null() {
                return None;
            }
            let mut child = Object(unsafe { field(class.0, STRUCT_CHILDREN) });
            while !child.is_null() {
                if accept(&unsafe { child.name() }) {
                    return Some(child);
                }
                child = Object(unsafe { field(child.0, FIELD_NEXT) });
            }
            class = unsafe { class.super_struct() };
        }
        None
    }

    /// Where a property's value is in this object, and how big it is.
    ///
    /// # Safety
    /// The object must be alive.
    pub unsafe fn property(self, name: &str) -> Option<(usize, usize)> {
        unsafe {
            let property = self.class().member(name)?;
            let offset = ((property.0 + PROPERTY_OFFSET) as *const u32).read() as usize;
            let size = ((property.0 + PROPERTY_SIZE) as *const u32).read() as usize;
            (offset < 0x10000 && size < 0x10000).then_some((self.0 + offset, size))
        }
    }

    /// The value of a property that holds an object.
    ///
    /// # Safety
    /// The object must be alive.
    pub unsafe fn object(self, name: &str) -> Option<Object> {
        unsafe {
            let (at, size) = self.property(name)?;
            (size == 8).then(|| Object((at as *const usize).read())).filter(|o| !o.is_null())
        }
    }

    /// Calls a function of the object by name. `params` is the memory of its parameters and its result, as
    /// Blueprints lay it out.
    ///
    /// # Safety
    /// Game thread only, the object must be alive, and `params` must have the parameters' types.
    pub unsafe fn call<T>(self, function: &str, params: &mut T) -> Result<(), String> {
        unsafe {
            let found = self.class().member(function).ok_or_else(|| format!("no function {function}"))?;
            self.call_function(found, params)
        }
    }

    /// The same with the function already looked up.
    ///
    /// # Safety
    /// As `call`, and `function` must be a function of the object's class.
    pub unsafe fn call_function<T>(self, function: Object, params: &mut T) -> Result<(), String> {
        type ProcessEvent = unsafe extern "system" fn(usize, usize, *mut c_void);
        unsafe {
            let size = ((function.0 + FUNCTION_PARAMS_SIZE) as *const u16).read() as usize;
            if size > size_of::<T>() {
                return Err(format!("{} takes {size} bytes, {} given", function.name(), size_of::<T>()));
            }
            let process_event = ((field(self.0, 0) + PROCESS_EVENT * 8) as *const usize).read();
            std::mem::transmute::<usize, ProcessEvent>(process_event)(self.0, function.0, (params as *mut T).cast());
        }
        Ok(())
    }

    /// Whether this looks like a function: for checking the layout once.
    ///
    /// # Safety
    /// The object must be a live `UFunction`.
    pub unsafe fn is_native_function(self) -> bool {
        unsafe { ((self.0 + FUNCTION_FLAGS) as *const u32).read() & FUNCTION_NATIVE != 0 }
    }

    /// Whether the engine calls this function as machine code, also from Blueprints: those call each other without looking at a
    /// function's code otherwise.
    ///
    /// # Safety
    /// Game thread only, and the object must be a live `UFunction` whose code can take such a call.
    pub unsafe fn set_native_function(self, native: bool) {
        unsafe {
            let flags = (self.0 + FUNCTION_FLAGS) as *mut u32;
            flags.write(if native { flags.read() | FUNCTION_NATIVE } else { flags.read() & !FUNCTION_NATIVE });
        }
    }
}

/// The first object that `accept` takes.
///
/// # Safety
/// Game thread only, and `init` must have succeeded.
pub unsafe fn find_object(mut accept: impl FnMut(Object) -> bool) -> Option<Object> {
    let mut found = None;
    unsafe {
        for_each_object(|object| {
            if found.is_none() && accept(object) {
                found = Some(object);
            }
        })
    };
    found
}

/// The default object of a native class: functions that need no object are called on it.
///
/// # Safety
/// Game thread only, and `init` must have succeeded.
pub unsafe fn library(class: &str) -> Option<Object> {
    let name = format!("Default__{class}");
    unsafe { find_object(|object| object.name() == name) }
}
