//! The mod's own pages in the game's options menu. They are made of the menu's own rings, lines and letters, so mouse, keyboard
//! and controller work on them as on the rest.
//!
//! The menu is a Blueprint whose `Tick` runs once per frame while it is open. The mod runs right behind it.
use std::{
    collections::HashMap,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
    },
    time::Instant,
};

use crate::{
    config::Mode,
    fsr, log, pause,
    settings::{self, Preset, Settings},
    textures, tour, ue,
    uobject::{self, Object},
};

const MENU: &str = "SimpleMenu_OptionsWBP_C";
/// In a `UFunction`: the event graph it leads to if it does nothing else, and the code that runs it.
const FUNCTION_EVENT_GRAPH: usize = 0xB0;
const FUNCTION_CODE: usize = 0xC0;

const VISIBLE: u8 = 0;
const COLLAPSED: u8 = 1;
/// Seen, but the mouse goes through.
const NO_HIT: u8 = 3;
const LEFT: u8 = 0;
const RIGHT: u8 = 2;

/// Layout, in the units of the menu's canvas, which is 1920 x 1080. Taken from the rows that the game has.
const ROWS: usize = 7;
const FIRST_ROW: f32 = 496.0;
const ROW: f32 = 58.0;
const LABEL_X: f32 = 1000.0;
const VALUE_END: f32 = 1430.0;
const LESS_X: f32 = 1448.0;
const MORE_X: f32 = 1504.0;
const ALONE_X: f32 = 1477.0;

type Native = unsafe extern "system" fn(usize, usize, usize);

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static BROKEN: AtomicBool = AtomicBool::new(false);
static WATCH: Mutex<Option<Watch>> = Mutex::new(None);
static MENU_NOW: Mutex<Option<Menu>> = Mutex::new(None);

// SAFETY: only the game thread uses these.
unsafe impl Send for Watch {}
unsafe impl Send for Menu {}

/// The game's own options by number, a `TMap<u8, i32>` of the game instance.
static OPTIONS: AtomicUsize = AtomicUsize::new(0);
/// The number of the "sharp" switch, and what the game does with it.
const SHARP: u8 = 0x13;
const SHARP_ON: &str = "r.MaterialQualityLevel 1";

static FIX_SHARP: AtomicBool = AtomicBool::new(false);

/// The game notes when the "sharp" switch goes off, but not when it goes on again. The mod does it then.
pub fn repair_sharp_switch() {
    FIX_SHARP.store(true, Ordering::Relaxed);
}

/// The number of the game's own "fps" option, and the frames per second that its values stand for.
const MAX_FPS: u8 = 0x10;
const RATES: [u32; 6] = [30, 60, 90, 120, 144, 200];
/// What is chosen there; 0 while that is not known.
static TARGET: AtomicU32 = AtomicU32::new(0);

/// The frames per second that the player wants to see, from the game's own options.
pub fn frame_target() -> Option<u32> {
    Some(TARGET.load(Ordering::Relaxed)).filter(|&rate| rate != 0)
}

/// Reads the target again. A new one changes what the mod asks of the engine.
unsafe fn watch_target() {
    // SAFETY: game thread.
    let chosen = unsafe { option_value(MAX_FPS).map(|value| value.read()) };
    let rate = chosen.and_then(|i| RATES.get(i as usize).copied()).unwrap_or(0);
    if TARGET.swap(rate, Ordering::Relaxed) != rate {
        settings::refresh();
    }
}

/// The game's own save, as the tick button of its options does it. Without it the game takes a change of its options back
/// when the menu closes, and the mod's settings all hold at once.
unsafe fn save_options() {
    // SAFETY: game thread; the game instance is looked up anew, and its function takes nothing.
    unsafe {
        let instance = uobject::find_object(|o| !o.class().is_null() && o.class().name() == "VGameInstance_C" && !o.name().starts_with("Default__"));
        let saved = instance.and_then(|instance| Some((instance, instance.class().member("SaveGame")?)));
        match saved.map(|(instance, save)| instance.call_function(save, &mut [0u64; 2])) {
            Some(Ok(())) => {}
            Some(Err(e)) => log!("settings page: the target is not saved, {e}"),
            None => log!("settings page: the target is not saved, the game's save is not found"),
        }
    }
}

/// The menu's own `Back` while the mod has it, and whether it can't be had.
static TAKEN: AtomicUsize = AtomicUsize::new(0);
static NO_BACK: AtomicBool = AtomicBool::new(false);
/// `FFrame::Code`: how far the Blueprint that calls a function has come in its own code.
const FRAME_CODE: usize = 0x20;
/// What stands there after the last parameter of a call.
const END_OF_PARAMETERS: u8 = 0x16;

/// From now on the game's "back" (B on a controller) comes to the mod instead of closing the whole options menu.
///
/// The player's Blueprint calls the menu's `Back`. Blueprints call each other without looking at a function's code, unless the
/// function is marked as machine code; so it is marked while one of the mod's pages is open.
unsafe fn take_back(widget: Object) {
    if NO_BACK.load(Ordering::Relaxed) || TAKEN.load(Ordering::Relaxed) != 0 {
        return;
    }
    // SAFETY: game thread, a live widget; the function is checked before it is changed.
    unsafe {
        let original = ORIGINAL.load(Ordering::Acquire);
        let back = widget.class().member("Back").filter(|back| {
            original != 0 && !back.is_native_function() && ((back.0 + FUNCTION_CODE) as *const usize).read() == original
        });
        let Some(back) = back else {
            log!("the back button still closes the whole options menu: the menu's Back is not as expected");
            NO_BACK.store(true, Ordering::Relaxed);
            return;
        };
        ((back.0 + FUNCTION_CODE) as *mut usize).write(on_back as Native as usize);
        back.set_native_function(true);
        TAKEN.store(back.0, Ordering::Relaxed);
    }
}

/// The game's "back" is its own again.
unsafe fn give_back() {
    let back = Object(TAKEN.swap(0, Ordering::Relaxed));
    if back.is_null() || !uobject::is_live(back.0) {
        return;
    }
    // SAFETY: game thread; a live object that still has the mod's code is the function that `take_back` changed.
    unsafe {
        let slot = (back.0 + FUNCTION_CODE) as *mut usize;
        if slot.read() == on_back as Native as usize {
            back.set_native_function(false);
            slot.write(ORIGINAL.load(Ordering::Acquire));
        }
    }
}

unsafe extern "system" fn on_back(widget: usize, stack: usize, _result: usize) {
    // Machine code takes its parameters off the caller's code itself. This function has none, only the mark at their end.
    if let Some(code) = uobject::read_usize(stack + FRAME_CODE).filter(|&code| uobject::read::<1>(code) == Some([END_OF_PARAMETERS])) {
        // SAFETY: the engine's own frame of the calling Blueprint, which is just at that mark.
        unsafe { ((stack + FRAME_CODE) as *mut usize).write(code + 1) };
    }
    // SAFETY: game thread, called by the engine for a live menu.
    let done = std::panic::catch_unwind(|| unsafe { back(Object(widget)) });
    let problem = match done {
        Ok(Ok(())) => return,
        Ok(Err(e)) => e,
        Err(_) => "an error inside the mod".into(),
    };
    log!("the settings page is off: {problem}");
    BROKEN.store(true, Ordering::Relaxed);
}

/// One page up if one of the mod's pages is open; otherwise what the game does.
unsafe fn back(widget: Object) -> Result<(), String> {
    let Ok(mut now) = MENU_NOW.try_lock() else { return Ok(()) };
    // SAFETY: as for `on_back`.
    unsafe {
        match now.as_mut() {
            Some(menu) if menu.widget == widget && menu.page.is_some() && !BROKEN.load(Ordering::Relaxed) => menu.up(),
            _ => {
                let function = Object(TAKEN.load(Ordering::Relaxed));
                give_back();
                drop(now);
                if function.is_null() { Ok(()) } else { widget.call_function(function, &mut [0u64; 2]) }
            }
        }
    }
}

/// Where the value of one of the game's own options is.
unsafe fn option_value(number: u8) -> Option<*mut i32> {
    let map = OPTIONS.load(Ordering::Relaxed);
    if map == 0 {
        return None;
    }
    // SAFETY: game thread. An entry is { key, value, next in its bucket, bucket }.
    unsafe {
        let (list, count) = ((map as *const usize).read(), ((map + 8) as *const i32).read());
        let mut entries = (0..count.clamp(0, 64) as usize).map(|i| list + i * 16);
        entries.find(|&at| (at as *const u8).read() == number).map(|at| (at + 4) as *mut i32)
    }
}

/// Waits for the menu's class, which the engine may drop and load again with every level.
struct Watch {
    /// The game's own flags for an open menu.
    flags: Vec<usize>,
    name: u64,
    class: Object,
    next: u64,
}

/// Once per frame on the game thread. Costs nothing while no menu is open.
pub fn frame(number: u64) {
    if BROKEN.load(Ordering::Relaxed) {
        return;
    }
    let mut watch = WATCH.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: game thread, objects are checked before they are used.
    unsafe {
        let Some(watch) = watch.as_mut() else {
            if number % 90 == 30 && uobject::init().is_ok() {
                *watch = Watch::new();
            }
            return;
        };
        if number % 30 == 0 {
            watch_target();
        }
        let open = pause::motion_in_pause().is_some() || watch.flags.iter().any(|&at| (at as *const u8).read() != 0);
        if !open || number < watch.next {
            return;
        }
        watch.next = number + 20;
        if uobject::is_live(watch.class.0) && watch.class.raw_name() == watch.name && is_ours(watch.class) {
            return;
        }
        match watch.find().map(|class| attach(class)) {
            Some(Ok(())) => {}
            Some(Err(e)) => {
                log!("no settings page: {e}");
                BROKEN.store(true, Ordering::Relaxed);
            }
            None => {}
        }
    }
}

impl Watch {
    unsafe fn new() -> Option<Watch> {
        unsafe {
            let instance = uobject::find_object(|o| !o.class().is_null() && o.class().name() == "VGameInstance_C" && !o.name().starts_with("Default__"))?;
            if let Some((at, 0x50)) = instance.property("Options") {
                OPTIONS.store(at, Ordering::Relaxed);
            }
            let flags = ["DynamicMenuActive", "MenuOpen"].iter().filter_map(|name| instance.property(name)).map(|(at, _)| at).collect();
            Some(Watch { flags, name: uobject::name_of(MENU).ok()?, class: Object(0), next: 0 })
        }
    }

    unsafe fn find(&mut self) -> Option<Object> {
        unsafe {
            let name = self.name;
            let class = uobject::find_object(|o| o.raw_name() == name && o.class().name() == "WidgetBlueprintGeneratedClass")?;
            self.class = class;
            Some(class)
        }
    }
}

unsafe fn code_of(class: Object) -> Option<*mut usize> {
    unsafe { class.member("Tick").map(|f| (f.0 + FUNCTION_CODE) as *mut usize) }
}

unsafe fn is_ours(class: Object) -> bool {
    unsafe { code_of(class).is_some_and(|slot| slot.read() == on_tick as Native as usize) }
}

/// From now on the mod runs behind the menu's `Tick`.
unsafe fn attach(class: Object) -> Result<(), String> {
    unsafe {
        let tick = class.member("Tick").ok_or("the menu has no Tick")?;
        let other = class.member("Construct").ok_or("the menu has no Construct")?;
        let slot = (tick.0 + FUNCTION_CODE) as *mut usize;
        let code = slot.read();
        if code == on_tick as Native as usize {
            return Ok(());
        }
        let (text, bytes) = ue::section_bytes(b".text").ok_or("no code")?;
        // All functions that are Blueprints run through the same one.
        if code != ((other.0 + FUNCTION_CODE) as *const usize).read() || !(text..text + bytes.len()).contains(&code) {
            return Err("the functions' code is not where it should be".into());
        }
        if ((tick.0 + FUNCTION_EVENT_GRAPH) as *const usize).read() != 0 {
            return Err("the menu's Tick is only a shortcut".into());
        }
        ORIGINAL.store(code, Ordering::Release);
        slot.write(on_tick as Native as usize);
        log!("the settings page is in the options menu");
        Ok(())
    }
}

unsafe extern "system" fn on_tick(widget: usize, stack: usize, result: usize) {
    // SAFETY: the engine's own function with its own arguments.
    unsafe { std::mem::transmute::<usize, Native>(ORIGINAL.load(Ordering::Acquire))(widget, stack, result) };
    if BROKEN.load(Ordering::Relaxed) {
        return;
    }
    // SAFETY: game thread, inside the menu's own function.
    let done = std::panic::catch_unwind(|| unsafe { tick(Object(widget)) });
    let problem = match done {
        Ok(Ok(())) => return,
        Ok(Err(e)) => e,
        Err(_) => "an error inside the mod".into(),
    };
    log!("the settings page is off: {problem}");
    BROKEN.store(true, Ordering::Relaxed);
}

unsafe fn tick(widget: Object) -> Result<(), String> {
    let Ok(mut now) = MENU_NOW.try_lock() else { return Ok(()) };
    unsafe {
        let tree = widget.object("WidgetTree").ok_or("no WidgetTree")?;
        if now.as_ref().is_none_or(|menu| !menu.belongs_to(tree)) {
            // A menu that went away with one of the mod's pages open.
            give_back();
            *now = Some(Menu::new(widget, tree)?);
        }
        now.as_mut().expect("just made").tick()
    }
}

/// What is on the menu's canvas, by name.
struct Parts(Vec<(String, Object)>);

impl Parts {
    unsafe fn of(canvas: Object) -> Result<Parts, String> {
        unsafe {
            let (at, size) = canvas.property("Slots").ok_or("the menu's canvas has no slots")?;
            if size != 16 {
                return Err("the list of slots looks different".into());
            }
            let (list, count) = ((at as *const usize).read(), ((at + 8) as *const i32).read());
            let slots = (0..count.max(0) as usize).map(|i| Object((list as *const usize).add(i).read())).filter(|slot| !slot.is_null());
            Ok(Parts(slots.filter_map(|slot| slot.object("Content")).map(|part| (part.name(), part)).collect()))
        }
    }

    fn get(&self, name: &str) -> Result<Object, String> {
        self.0.iter().find(|(other, _)| other == name).map(|(_, part)| *part).ok_or_else(|| format!("the menu has no {name}"))
    }
}

/// Functions and default objects of the engine; they stay for good.
struct Kit {
    statics: Object,
    texts: Object,
    spawn: Object,
    to_text: Object,
    button: Object,
    text: Object,
    image: Object,
    functions: HashMap<&'static str, Object>,
    /// Every text that was shown once, as the engine keeps it.
    known: HashMap<String, [u64; 3]>,
}

impl Kit {
    unsafe fn new(widget: Object, canvas: Object, parts: &Parts) -> Result<Kit, String> {
        unsafe {
            let (button, text, image) = (parts.get("btn_X")?.class(), parts.get("Fov_Text")?.class(), parts.get("Image_3")?.class());
            let slot = parts.get("btn_X")?.object("Slot").ok_or("a button has no slot")?.class();
            let canvas = canvas.class();
            let mut functions = HashMap::new();
            for (class, names) in [
                (button, &["SetVisibility", "GetVisibility", "HasAnyUserFocus", "IsHovered", "SetUserFocus", "IsPressed", "SetStyle"][..]),
                (text, &["SetText", "SetColorAndOpacity", "SetFont", "SetJustification"]),
                (image, &["SetBrush"]),
                (canvas, &["AddChildToCanvas"]),
                (slot, &["SetPosition", "SetSize", "SetZOrder"]),
                (widget.class(), &["GetOwningPlayer"]),
            ] {
                for name in names {
                    functions.insert(*name, class.member(name).ok_or_else(|| format!("no function {name}"))?);
                }
            }
            let statics = uobject::library("GameplayStatics").ok_or("no GameplayStatics")?;
            let texts = uobject::library("KismetTextLibrary").ok_or("no KismetTextLibrary")?;
            Ok(Kit {
                spawn: statics.class().member("SpawnObject").ok_or("no SpawnObject")?,
                to_text: texts.class().member("Conv_StringToText").ok_or("no Conv_StringToText")?,
                statics,
                texts,
                button,
                text,
                image,
                functions,
                known: HashMap::new(),
            })
        }
    }

    unsafe fn call<T>(&self, object: Object, function: &str, parameters: &mut T) -> Result<(), String> {
        unsafe { object.call_function(self.functions[function], parameters) }
    }

    /// Calls a function whose only parameter is a structure that is somewhere in memory already.
    unsafe fn give(&self, object: Object, function: &str, bytes: &[u8]) -> Result<(), String> {
        let mut parameters = [0u64; 128];
        if bytes.len() > size_of_val(&parameters) {
            return Err(format!("{function} takes too much"));
        }
        // SAFETY: fits, as just checked. The engine makes its own copy.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), parameters.as_mut_ptr().cast(), bytes.len());
            self.call(object, function, &mut parameters)
        }
    }

    unsafe fn answer(&self, object: Object, function: &str) -> Result<u8, String> {
        let mut result = 0u64;
        unsafe { self.call(object, function, &mut result)? };
        Ok(result as u8)
    }

    unsafe fn show(&self, object: Object, visibility: u8) -> Result<(), String> {
        unsafe { self.call(object, "SetVisibility", &mut u64::from(visibility)) }
    }

    unsafe fn set_text(&mut self, object: Object, text: &str) -> Result<(), String> {
        unsafe {
            if !self.known.contains_key(text) {
                let wide = ue::wide(text);
                // { FString, FText result }
                let mut parameters = [wide.as_ptr() as u64, (wide.len() as u64) << 32 | wide.len() as u64, 0, 0, 0];
                self.texts.call_function(self.to_text, &mut parameters)?;
                self.known.insert(text.to_owned(), [parameters[2], parameters[3], parameters[4]]);
            }
            let mut value = self.known[text];
            self.call(object, "SetText", &mut value)
        }
    }

    unsafe fn place(&self, slot: Object, [x, y, w, h]: [f32; 4]) -> Result<(), String> {
        unsafe {
            self.call(slot, "SetPosition", &mut [x, y])?;
            self.call(slot, "SetSize", &mut [w, h])
        }
    }
}

/// A new part of the menu. The canvas keeps it alive.
struct Maker<'a> {
    kit: &'a mut Kit,
    tree: Object,
    canvas: Object,
    font: Vec<u8>,
    line: Vec<u8>,
    colors: [Vec<u8>; 2],
}

impl Maker<'_> {
    unsafe fn add(&self, class: Object, place: [f32; 4], order: i32) -> Result<(Object, Object), String> {
        unsafe {
            let mut parameters = [class.0, self.tree.0, 0];
            self.kit.statics.call_function(self.kit.spawn, &mut parameters)?;
            let object = Object(parameters[2]);
            if object.is_null() {
                return Err("the engine made no widget".into());
            }
            let mut parameters = [object.0, 0];
            self.kit.call(self.canvas, "AddChildToCanvas", &mut parameters)?;
            let slot = Object(parameters[1]);
            if slot.is_null() {
                return Err("the menu took no widget".into());
            }
            self.kit.place(slot, place)?;
            self.kit.call(slot, "SetZOrder", &mut [order, 0])?;
            Ok((object, slot))
        }
    }

    unsafe fn text(&mut self, place: [f32; 4], side: u8) -> Result<Text, String> {
        unsafe {
            let (object, _) = self.add(self.kit.text, place, 0)?;
            self.kit.give(object, "SetFont", &self.font)?;
            self.kit.give(object, "SetColorAndOpacity", &self.colors[0])?;
            self.kit.call(object, "SetJustification", &mut u64::from(side))?;
            self.kit.show(object, COLLAPSED)?;
            Ok(Text { object, shown: String::new() })
        }
    }

    unsafe fn button(&mut self, x: f32, y: f32, size: f32) -> Result<Button, String> {
        unsafe {
            let (object, slot) = self.add(self.kit.button, [x, y, size, size], 0)?;
            self.kit.show(object, COLLAPSED)?;
            Ok(Button { object, slot, looks: usize::MAX, pressed: false, focused: false, visible: false })
        }
    }

    unsafe fn line(&mut self, y: f32) -> Result<Object, String> {
        unsafe {
            let (object, _) = self.add(self.kit.image, [1467.5, y - 3.5, 69.7, 6.3], -1)?;
            self.kit.give(object, "SetBrush", &self.line)?;
            self.kit.show(object, COLLAPSED)?;
            Ok(object)
        }
    }
}

struct Text {
    object: Object,
    shown: String,
}

impl Text {
    unsafe fn set(&mut self, kit: &mut Kit, text: &str) -> Result<(), String> {
        if self.shown == text {
            return Ok(());
        }
        unsafe {
            if !text.is_empty() {
                kit.set_text(self.object, text)?;
            }
            if self.shown.is_empty() != text.is_empty() {
                kit.show(self.object, if text.is_empty() { COLLAPSED } else { NO_HIT })?;
            }
        }
        self.shown = text.to_owned();
        Ok(())
    }
}

/// The menu's buttons that lend their looks, and the numbers of these.
const LOOKS: [&str; 5] = ["btn_help_0", "btn_help_1", "fov_minus", "fov_plus", "btn_X"];
const RING: usize = 0;
const DISC: usize = 1;
const LESS: usize = 2;
const MORE: usize = 3;
const BACK: usize = 4;

struct Button {
    object: Object,
    slot: Object,
    looks: usize,
    pressed: bool,
    focused: bool,
    visible: bool,
}

impl Button {
    /// `looks` is one of the numbers above; nothing hides the button.
    unsafe fn set(&mut self, kit: &Kit, styles: &[[Vec<u8>; 2]], looks: Option<usize>) -> Result<(), String> {
        unsafe {
            if let Some(looks) = looks.filter(|&l| l != self.looks) {
                self.looks = looks;
                kit.give(self.object, "SetStyle", &styles[looks][usize::from(self.focused)])?;
            }
            if self.visible != looks.is_some() {
                self.visible = looks.is_some();
                kit.show(self.object, if self.visible { VISIBLE } else { COLLAPSED })?;
            }
        }
        Ok(())
    }

    /// Whether it was just used: pressed and let go.
    unsafe fn tick(&mut self, kit: &Kit, styles: &[[Vec<u8>; 2]]) -> Result<bool, String> {
        if !self.visible {
            self.pressed = false;
            return Ok(false);
        }
        unsafe {
            let pressed = kit.answer(self.object, "IsPressed")? != 0;
            let focused = kit.answer(self.object, "HasAnyUserFocus")? != 0;
            if focused != self.focused {
                self.focused = focused;
                kit.give(self.object, "SetStyle", &styles[self.looks][usize::from(focused)])?;
            }
            let used = self.pressed && !pressed && (focused || kit.answer(self.object, "IsHovered")? != 0);
            self.pressed = pressed;
            Ok(used)
        }
    }
}

struct Row {
    label: Text,
    value: Text,
    less: Button,
    more: Button,
    line: Object,
    lined: bool,
    bright: bool,
}

struct Menu {
    kit: Kit,
    widget: Object,
    canvas: Object,
    tree: Object,
    colors: [Vec<u8>; 2],
    /// For each look: as it is, and with the controller's focus on it.
    styles: Vec<[Vec<u8>; 2]>,
    entry: Button,
    entry_name: u64,
    entry_label: Text,
    title: Text,
    rate: Text,
    rows: Vec<Row>,
    back: Button,
    page: Option<Page>,
    /// The menu's "sharp" switch, and whether it was on.
    sharp: Option<usize>,
    was_sharp: bool,
    /// Size of a brush.
    brush: usize,
    /// What the menu itself shows, while one of the mod's pages is in its place.
    others: Vec<(Object, u8)>,
    frames: (u32, Instant),
    /// What the game's own buttons for fewer and more frames per second do, and where the menu keeps their value.
    rate_steps: [Option<Object>; 2],
    rate_step: Option<usize>,
}

unsafe fn bytes_of(object: Object, property: &str) -> Result<Vec<u8>, String> {
    unsafe {
        let (at, size) = object.property(property).ok_or_else(|| format!("no property {property}"))?;
        Ok(std::slice::from_raw_parts(at as *const u8, size).to_vec())
    }
}

/// How a button of the menu looks, as it is and with the controller's focus on it. `brush` is the size of a brush.
unsafe fn looks_of(button: Object, brush: usize) -> Result<[Vec<u8>; 2], String> {
    let plain = unsafe { bytes_of(button, "WidgetStyle")? };
    // FButtonStyle: a table of functions, four brushes (normal, hovered, pressed, disabled), two margins, two sounds.
    if plain.len() != 8 + 4 * brush + 2 * 16 + 2 * 24 {
        return Err(format!("a button's style has {} bytes, a brush {brush}", plain.len()));
    }
    let mut focused = plain.clone();
    focused.copy_within(8 + brush..8 + 2 * brush, 8);
    Ok([plain, focused])
}

impl Menu {
    unsafe fn new(widget: Object, tree: Object) -> Result<Menu, String> {
        unsafe {
            let canvas = widget.object("btn_X").and_then(|b| b.object("Slot")).and_then(|s| s.object("Parent")).ok_or("the menu has no canvas")?;
            let parts = Parts::of(canvas)?;
            let part = |name: &str| parts.get(name);
            let mut kit = Kit::new(widget, canvas, &parts)?;
            let line = bytes_of(part("Image_3")?, "Brush")?;
            let mut styles = Vec::new();
            for name in LOOKS {
                styles.push(looks_of(part(name)?, line.len())?);
            }
            let colors = [bytes_of(widget, "NormalColor")?, bytes_of(widget, "HoverColor")?];
            let brush = line.len();
            let mut make = Maker { font: bytes_of(part("Fov_Text")?, "Font")?, line, colors: colors.clone(), kit: &mut kit, tree, canvas };
            let entry = make.button(1024.0, 890.0, 50.0)?;
            let entry_label = make.text([1080.0, 900.0, 300.0, 42.0], LEFT)?;
            let title = make.text([LABEL_X, 420.0, 500.0, 42.0], LEFT)?;
            let rate = make.text([LABEL_X, 900.0, 500.0, 42.0], LEFT)?;
            let back = make.button(1515.0, 880.0, 70.0)?;
            let mut rows = Vec::new();
            for i in 0..ROWS {
                let y = FIRST_ROW + ROW * i as f32;
                rows.push(Row {
                    label: make.text([LABEL_X, y - 15.0, 450.0, 42.0], LEFT)?,
                    value: make.text([VALUE_END - 330.0, y - 15.0, 330.0, 42.0], RIGHT)?,
                    less: make.button(LESS_X, y - 25.0, 50.0)?,
                    more: make.button(MORE_X, y - 25.0, 50.0)?,
                    line: make.line(y)?,
                    lined: false,
                    bright: false,
                });
            }
            kit.give(title.object, "SetColorAndOpacity", &colors[1])?;
            let mut menu = Menu {
                entry_name: entry.object.raw_name(),
                kit,
                widget,
                canvas,
                tree,
                colors,
                styles,
                entry,
                entry_label,
                title,
                rate,
                rows,
                back,
                page: None,
                sharp: widget.property("opt_Sharp").filter(|&(_, size)| size == 1).map(|(at, _)| at),
                was_sharp: true,
                brush,
                others: Vec::new(),
                frames: (0, Instant::now()),
                rate_steps: ["BndEvt__fps_minus_K2Node_", "BndEvt__fps_plus_K2Node_"].map(|start| {
                    widget.class().member_where(|name| name.starts_with(start) && name.ends_with("OnButtonClickedEvent__DelegateSignature"))
                }),
                rate_step: widget.property("opt_max_fps").filter(|&(_, size)| size == 4).map(|(at, _)| at),
            };
            menu.show_entry()?;
            Ok(menu)
        }
    }

    /// Whether the parts are still those of this menu, and not of one that is gone.
    unsafe fn belongs_to(&self, tree: Object) -> bool {
        let entry = self.entry.object;
        // SAFETY: checked to be an object before its fields are read.
        unsafe { self.tree == tree && uobject::is_live(entry.0) && entry.raw_name() == self.entry_name && entry.outer() == tree }
    }

    unsafe fn show_entry(&mut self) -> Result<(), String> {
        unsafe {
            self.entry.set(&self.kit, &self.styles, Some(RING))?;
            self.entry_label.set(&mut self.kit, "graphics +")
        }
    }

    unsafe fn focus(&self, button: Object) -> Result<(), String> {
        unsafe {
            let mut player = 0u64;
            self.kit.call(self.widget, "GetOwningPlayer", &mut player)?;
            self.kit.call(button, "SetUserFocus", &mut player)
        }
    }

    unsafe fn color(&self, text: Object, bright: bool) -> Result<(), String> {
        unsafe { self.kit.give(text, "SetColorAndOpacity", &self.colors[usize::from(bright)]) }
    }

    /// See `repair_sharp_switch`.
    unsafe fn watch_sharp(&mut self) {
        let Some(at) = self.sharp.filter(|_| FIX_SHARP.load(Ordering::Relaxed)) else { return };
        unsafe {
            let sharp = (at as *const u8).read() != 0;
            if sharp && !std::mem::replace(&mut self.was_sharp, sharp)
                && let Some(value) = option_value(SHARP).filter(|value| value.read() == 0)
            {
                value.write(1);
                if let Err(e) = tour::execute(SHARP_ON) {
                    log!("the sharp switch: {e}");
                }
            }
            self.was_sharp = sharp;
        }
    }

    unsafe fn tick(&mut self) -> Result<(), String> {
        unsafe {
            self.watch_sharp();
            let Some(page) = self.page else {
                let focused = self.entry.focused;
                if self.entry.tick(&self.kit, &self.styles)? {
                    self.hide_others()?;
                    return self.open(Page::Start, None);
                }
                if focused != self.entry.focused {
                    self.color(self.entry_label.object, self.entry.focused)?;
                }
                return Ok(());
            };

            self.frames.0 += 1;
            let time = self.frames.1.elapsed().as_secs_f32();
            if time > 0.5 {
                let drawn = self.frames.0 as f32 / time;
                // Frame generation shows two pictures for each that the game draws.
                let rate = match page.note() {
                    Some(note) => note.to_owned(),
                    None if settings::get().frame_generation.enabled => format!("fps {:.0} ({drawn:.0} drawn)", drawn * 2.0),
                    None => format!("fps {drawn:.0}"),
                };
                self.rate.set(&mut self.kit, &rate)?;
                self.frames = (0, Instant::now());
            }
            if self.back.tick(&self.kit, &self.styles)? {
                return self.up();
            }
            let items = page.items();
            let mut used = None;
            for (i, row) in self.rows.iter_mut().enumerate().take(items.len()) {
                if row.less.tick(&self.kit, &self.styles)? {
                    used = Some((i, -1));
                }
                if row.more.tick(&self.kit, &self.styles)? {
                    used = Some((i, 1));
                }
                let bright = row.less.focused || row.more.focused;
                if bright != row.bright {
                    row.bright = bright;
                    for text in [row.label.object, row.value.object] {
                        self.kit.give(text, "SetColorAndOpacity", &self.colors[usize::from(bright)])?;
                    }
                }
            }
            if let Some((i, step)) = used {
                match items[i].action {
                    Action::Open(to) => return self.open(to, None),
                    Action::Change(change) | Action::Switch(_, change) => {
                        let mut new = settings::get();
                        change(&mut new, step);
                        settings::choose(new);
                        self.fill(page)?;
                    }
                    Action::Target => {
                        self.change_target(step)?;
                        self.fill(page)?;
                    }
                }
            }
            Ok(())
        }
    }

    /// One page up: from a page to the mod's first one, from there to the menu's own.
    unsafe fn up(&mut self) -> Result<(), String> {
        match self.page {
            Some(Page::Start) => unsafe { self.close() },
            Some(page) => unsafe { self.open(Page::Start, Some(page)) },
            None => Ok(()),
        }
    }

    /// Presses the game's own button for fewer or more frames per second, so that its page and its save file have the value too.
    unsafe fn change_target(&mut self, step: i32) -> Result<(), String> {
        let (Some(press), Some(at)) = (self.rate_steps[usize::from(step > 0)], self.rate_step) else { return Ok(()) };
        // SAFETY: game thread; a property of the live menu and one of its own functions, which takes nothing.
        unsafe {
            // The game's buttons don't all stop at the ends by themselves.
            if (0..RATES.len() as i32).contains(&((at as *const i32).read() + step.signum())) {
                self.widget.call_function(press, &mut [0u64; 2])?;
                save_options();
                watch_target();
            }
        }
        Ok(())
    }

    /// The menu's own parts make room, except for the background and the game's name.
    unsafe fn hide_others(&mut self) -> Result<(), String> {
        unsafe {
            take_back(self.widget);
            self.entry.set(&self.kit, &self.styles, None)?;
            self.entry_label.set(&mut self.kit, "")?;
            let mine = self.mine();
            self.others.clear();
            // Now that the controller is on the mod's button, the menu's own one looks as it should: with the focus on it the menu
            // changes it.
            let brush = self.brush;
            self.styles[BACK] = looks_of(Parts::of(self.canvas)?.get(LOOKS[BACK])?, brush)?;
            for (name, part) in Parts::of(self.canvas)?.0 {
                if mine.contains(&part) || ["BG", "BGSlide", "logo", "TextBlock_29"].contains(&name.as_str()) {
                    continue;
                }
                let was = self.kit.answer(part, "GetVisibility")?;
                self.others.push((part, was));
                self.kit.show(part, COLLAPSED)?;
            }
            Ok(())
        }
    }

    fn mine(&self) -> Vec<Object> {
        let mut out = vec![self.entry.object, self.entry_label.object, self.title.object, self.rate.object, self.back.object];
        for row in &self.rows {
            out.extend([row.label.object, row.value.object, row.less.object, row.more.object, row.line]);
        }
        out
    }

    /// Shows a page; the controller goes to its first row, or to the one that led to the page it comes from.
    unsafe fn open(&mut self, page: Page, from: Option<Page>) -> Result<(), String> {
        unsafe {
            self.page = Some(page);
            self.back.set(&self.kit, &self.styles, Some(BACK))?;
            self.title.set(&mut self.kit, page.title())?;
            self.fill(page)?;
            let row = page.items().iter().position(|item| matches!(item.action, Action::Open(to) if Some(to) == from)).unwrap_or(0);
            self.focus(self.rows[row].more.object)
        }
    }

    unsafe fn fill(&mut self, page: Page) -> Result<(), String> {
        let (items, now) = (page.items(), settings::get());
        unsafe {
            for (i, row) in self.rows.iter_mut().enumerate() {
                let y = FIRST_ROW + ROW * i as f32 - 25.0;
                let item = items.get(i);
                let pair = item.is_some_and(|item| matches!(item.action, Action::Change(_) | Action::Target));
                let look = item.map(|item| match item.action {
                    Action::Change(_) | Action::Target => MORE,
                    Action::Open(_) => RING,
                    Action::Switch(is_on, _) => if is_on(&now) { DISC } else { RING },
                });
                row.label.set(&mut self.kit, item.map_or("", |item| item.label))?;
                row.value.set(&mut self.kit, &item.map_or(String::new(), |item| (item.value)(&now)))?;
                row.less.set(&self.kit, &self.styles, pair.then_some(LESS))?;
                row.more.set(&self.kit, &self.styles, look)?;
                if look.is_some() {
                    self.kit.place(row.more.slot, [if pair { MORE_X } else { ALONE_X }, y, 50.0, 50.0])?;
                }
                if row.lined != pair {
                    row.lined = pair;
                    self.kit.show(row.line, if pair { NO_HIT } else { COLLAPSED })?;
                }
            }
        }
        Ok(())
    }

    /// Back to the menu's own page.
    unsafe fn close(&mut self) -> Result<(), String> {
        unsafe {
            give_back();
            self.page = None;
            self.back.set(&self.kit, &self.styles, None)?;
            self.title.set(&mut self.kit, "")?;
            self.rate.set(&mut self.kit, "")?;
            for row in &mut self.rows {
                row.label.set(&mut self.kit, "")?;
                row.value.set(&mut self.kit, "")?;
                row.less.set(&self.kit, &self.styles, None)?;
                row.more.set(&self.kit, &self.styles, None)?;
                if std::mem::take(&mut row.lined) {
                    self.kit.show(row.line, COLLAPSED)?;
                }
            }
            for (part, was) in std::mem::take(&mut self.others) {
                self.kit.show(part, was)?;
            }
            self.show_entry()?;
            self.focus(self.entry.object)
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Start,
    Upscaling,
    RayTracing,
    Picture,
}

#[derive(Clone, Copy)]
enum Action {
    Open(Page),
    /// One step down or up.
    Change(fn(&mut Settings, i32)),
    /// On or off.
    Switch(fn(&Settings) -> bool, fn(&mut Settings, i32)),
    /// One step down or up of the frames per second in the game's own options.
    Target,
}

struct Item {
    label: &'static str,
    value: fn(&Settings) -> String,
    action: Action,
}

fn none(_: &Settings) -> String {
    String::new()
}

/// The frames per second to show. With frame generation the game draws half of them, which the line at the bottom says.
fn target(_: &Settings) -> String {
    frame_target().map_or(String::new(), |rate| rate.to_string())
}

const MODES: [(Mode, &str); 7] = [
    (Mode::Off, "off"),
    (Mode::Native, "native"),
    (Mode::UltraQuality, "ultra quality"),
    (Mode::Quality, "quality"),
    (Mode::Balanced, "balanced"),
    (Mode::Performance, "performance"),
    (Mode::UltraPerformance, "ultra performance"),
];

/// The entry `step` places further, without going round at the ends.
fn neighbour<T: Copy>(list: &[T], at: Option<usize>, step: i32) -> T {
    let at = at.map_or(0, |at| (at as i32 + step).clamp(0, list.len() as i32 - 1));
    list[at as usize]
}

impl Page {
    fn title(self) -> &'static str {
        match self {
            Page::Start => "graphics +",
            Page::Upscaling => "fsr",
            Page::RayTracing => "ray tracing",
            Page::Picture => "picture",
        }
    }

    /// What the bottom line says on the page of a part that the graphics card, its driver or this Windows can't run. Its
    /// switches stay off then, and the log has the reason.
    fn note(self) -> Option<&'static str> {
        use settings::{Part, missing};
        match self {
            Page::RayTracing if missing(Part::RayTracing) => Some("does not run here"),
            Page::Upscaling if missing(Part::Upscaling) => Some("does not run here"),
            Page::Upscaling if missing(Part::FrameGeneration) => Some("no frame generation here"),
            _ => None,
        }
    }

    fn items(self) -> &'static [Item] {
        use Action::{Change, Open, Switch};
        match self {
            Page::Start => &[
                Item {
                    label: "preset",
                    value: |s| s.preset().map_or("custom", Preset::name).into(),
                    action: Change(|s, step| {
                        let now = s.preset().and_then(|p| Preset::ALL.iter().position(|&other| other == p));
                        s.use_preset(neighbour(&Preset::ALL, now, step));
                    }),
                },
                Item { label: "fsr", value: none, action: Open(Page::Upscaling) },
                Item { label: "ray tracing", value: none, action: Open(Page::RayTracing) },
                Item { label: "picture", value: none, action: Open(Page::Picture) },
            ],
            Page::Upscaling => &[
                Item {
                    label: "mode",
                    value: |s| MODES.iter().find(|(mode, _)| *mode == s.upscaling.mode).map_or("", |(_, name)| name).into(),
                    action: Change(|s, step| s.upscaling.mode = neighbour(&MODES, MODES.iter().position(|(m, _)| *m == s.upscaling.mode), step).0),
                },
                Item {
                    label: "version",
                    value: |s| fsr::version(&s.upscaling.version),
                    action: Change(|s, step| s.upscaling.version = if step > 0 { "" } else { "3.1" }.into()),
                },
                Item {
                    label: "sharpness",
                    value: |s| format!("{:.0} %", s.upscaling.sharpness * 100.0),
                    action: Change(|s, step| s.upscaling.sharpness = ((s.upscaling.sharpness * 10.0).round() + step as f32).clamp(0.0, 10.0) / 10.0),
                },
                Item {
                    label: "frame generation",
                    value: none,
                    action: Switch(|s| s.frame_generation.enabled, |s, _| s.frame_generation.enabled = !s.frame_generation.enabled),
                },
                Item { label: "target fps", value: target, action: Action::Target },
            ],
            Page::RayTracing => &[
                Item { label: "ray tracing", value: none, action: Switch(|s| s.ray_tracing.enabled, |s, _| s.ray_tracing.enabled = !s.ray_tracing.enabled) },
                Item { label: "shadows", value: none, action: Switch(|s| s.ray_tracing.shadows, |s, _| s.ray_tracing.shadows = !s.ray_tracing.shadows) },
                Item {
                    label: "reflections",
                    value: none,
                    action: Switch(|s| s.ray_tracing.reflections, |s, _| s.ray_tracing.reflections = !s.ray_tracing.reflections),
                },
                Item { label: "ambient light", value: none, action: Switch(|s| s.ray_tracing.ambient, |s, _| s.ray_tracing.ambient = !s.ray_tracing.ambient) },
            ],
            Page::Picture => &[
                Item {
                    label: "colour fringes",
                    value: none,
                    action: Switch(|s| s.picture.color_fringes, |s, _| s.picture.color_fringes = !s.picture.color_fringes),
                },
                Item {
                    label: "textures",
                    // The game reads them only once.
                    value: |s| if s.picture.textures == textures::active() { String::new() } else { "next start".into() },
                    action: Switch(|s| s.picture.textures, |s, _| s.picture.textures = !s.picture.textures),
                },
            ],
        }
    }
}
