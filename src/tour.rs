//! A flight through levels, to measure them and to take pictures. Only for the test rig: off unless NUTS_TOUR names
//! a file. Each of its lines is a level: "Level05 seconds speed x,y,z x,y,z ...", with the speed in metres per second
//! and points in the engine's centimetres. The level is opened, and the ball flies along the points for that long, looking
//! where it goes; a pitch at the first point ("x,y,z,0,-70") keeps the camera at that angle instead, e.g. looking down.
//! A line "Level05 still seconds x,y,z,yaw,pitch ..." holds the ball at each point for that long.
//!
//! Every frame goes to nuts.frames.csv.
use std::{
    io::Write as _,
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{Sender, channel},
    },
    time::Instant,
};

use crate::{
    log, ue,
    uobject::{self, Object},
};

/// Set while the ball flies; the profiler waits for it.
pub static STARTED: AtomicBool = AtomicBool::new(false);
/// Whether the profiler should look.
pub static SAMPLING: AtomicBool = AtomicBool::new(true);
/// The lap it is on, counted from 1. `[Bench] Compare` then switches with the laps instead of by time.
pub static LAP: AtomicU64 = AtomicU64::new(0);

/// How long the start-up logos run before the first level is opened without them, and a level before the flight.
const TITLE_SECONDS: f64 = 1.0;
const LEVEL_SECONDS: f64 = 5.0;
/// A level that takes longer than this to open is skipped.
const OPEN_SECONDS: f64 = 90.0;

struct Leg {
    level: String,
    still: bool,
    seconds: f64,
    speed: f64,
    points: Vec<[f64; 5]>,
    lengths: Vec<f64>,
}

enum Phase {
    Start,
    Title,
    Opening,
    Settling,
    Flying,
    Done,
}

pub struct Tour {
    /// The plan, and when it was written: a new one replaces it at once.
    file: String,
    written: Option<std::time::SystemTime>,
    legs: Vec<Leg>,
    leg: usize,
    phase: Phase,
    since: Instant,
    first: Instant,
    looked: Instant,
    ball: Option<Ball>,
    /// The controller in the level it comes from, if that has the same name.
    before: Object,
    ms: Vec<f64>,
    point: usize,
    /// The pawn last seen and its ball.
    pawn: (Object, Object),
    lines: Sender<String>,
}

#[derive(Clone, Copy)]
struct Ball {
    /// Where the controller keeps its pawn: the game replaces it when a level begins and when the ball changes.
    pawn_at: usize,
    controller: Object,
    set_location: Object,
    set_velocity: Object,
    set_rotation: Object,
}

fn changed_at(file: &str) -> Option<std::time::SystemTime> {
    std::fs::metadata(file).and_then(|m| m.modified()).ok()
}

impl Tour {
    fn read(path: &str) -> Option<Vec<Leg>> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) => {
                log!("tour: {path}: {e}");
                return None;
            }
        };
        let mut legs = Vec::new();
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            let mut parts = line.split_whitespace();
            let level = parts.next()?.to_owned();
            let mut word = parts.next()?;
            let still = word == "still";
            if still {
                word = parts.next()?;
            }
            let seconds = word.parse().ok()?;
            let speed = if still { 0.0 } else { parts.next()?.parse::<f64>().ok()? * 100.0 };
            let mut points = Vec::new();
            for part in parts {
                let n: Vec<f64> = part.split(',').filter_map(|n| n.parse().ok()).collect();
                points.push([*n.first()?, *n.get(1)?, *n.get(2)?, n.get(3).copied().unwrap_or(0.0), n.get(4).copied().unwrap_or(0.0)]);
            }
            let mut lengths = vec![0.0];
            for pair in points.windows(2) {
                let step = (0..3).map(|k| (pair[1][k] - pair[0][k]).powi(2)).sum::<f64>().sqrt();
                lengths.push(lengths[lengths.len() - 1] + step.max(1.0));
            }
            legs.push(Leg { level, still, seconds, speed, points, lengths });
        }
        (!legs.is_empty()).then_some(legs)
    }

    pub fn from_environment(directory: &Path) -> Option<Self> {
        let file = std::env::var("NUTS_TOUR").ok()?;
        let legs = Self::read(&file)?;
        let (lines, received) = channel::<String>();
        let path = directory.join("nuts.frames.csv");
        std::thread::spawn(move || {
            let Ok(file) = std::fs::File::create(&path) else { return };
            let mut file = std::io::BufWriter::new(file);
            let _ = file.write_all(b"level,seconds,ms,x,y,z,switched\n");
            let mut flushed = Instant::now();
            for line in received {
                let _ = file.write_all(line.as_bytes());
                if flushed.elapsed().as_secs() >= 1 {
                    let _ = file.flush();
                    flushed = Instant::now();
                }
            }
        });
        let now = Instant::now();
        STARTED.store(false, Ordering::Release);
        SAMPLING.store(false, Ordering::Release);
        let written = changed_at(&file);
        Some(Self { file, written, legs, leg: 0, phase: Phase::Start, since: now, first: now, looked: now, ball: None, before: Object(0), ms: Vec::new(), point: usize::MAX, pawn: (Object(0), Object(0)), lines })
    }

    fn next(&mut self, phase: Phase) {
        self.phase = phase;
        self.since = Instant::now();
        self.looked = self.since;
    }

    /// Once per frame, on the game thread. `switched`: what `[Bench] Compare` compares and whether it is on.
    pub fn frame(&mut self, ms: f64, switched: &str) {
        if matches!(self.phase, Phase::Flying | Phase::Done) && self.looked.elapsed().as_secs_f64() > 0.25 {
            self.looked = Instant::now();
            let commands = format!("{}.cmd", self.file);
            if let Ok(text) = std::fs::read_to_string(&commands) {
                let _ = std::fs::remove_file(&commands);
                for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
                    // SAFETY: this is the game thread.
                    let done = unsafe { execute(line) };
                    log!("tour: {line}: {done:?}");
                }
            }
            let written = changed_at(&self.file);
            if written != self.written {
                self.written = written;
                if let Some(legs) = Self::read(&self.file) {
                    let here = self.ball.is_some() && self.legs.get(self.leg).is_some_and(|l| l.level == legs[0].level);
                    (self.legs, self.leg, self.point) = (legs, 0, usize::MAX);
                    self.ms.clear();
                    if here {
                        self.next(Phase::Flying);
                    } else {
                        self.ball = None;
                        return self.open();
                    }
                }
            }
        }
        let waited = self.since.elapsed().as_secs_f64();
        match self.phase {
            Phase::Done => {}
            Phase::Start => {
                if self.looked.elapsed().as_secs_f64() < 0.5 {
                    return;
                }
                self.looked = Instant::now();
                // SAFETY: this is the game thread.
                if uobject::init().is_ok() && unsafe { uobject::find_object(|o| !o.class().is_null() && o.class().name() == "SimpleMenu_WBP_C" && !o.name().starts_with("Default__")) }.is_some() {
                    log!("tour: the title screen is there after {:.1} s", self.first.elapsed().as_secs_f64());
                    self.next(Phase::Title);
                }
            }
            Phase::Title => {
                if waited > TITLE_SECONDS {
                    self.open();
                }
            }
            Phase::Opening => {
                if waited > OPEN_SECONDS {
                    log!("tour: {} didn't open", self.legs[self.leg].level);
                    return self.advance();
                }
                // Looking goes through every object, so not every frame.
                if self.looked.elapsed().as_secs_f64() < 0.5 {
                    return;
                }
                self.looked = Instant::now();
                // SAFETY: this is the game thread.
                match unsafe { find_ball(&self.legs[self.leg].level) } {
                    // The level it is leaving may have the same name.
                    Ok(Some(ball)) if ball.controller == self.before => {}
                    Ok(Some(ball)) => {
                        log!("tour: {} is open after {waited:.1} s", self.legs[self.leg].level);
                        self.ball = Some(ball);
                        self.next(Phase::Settling);
                    }
                    Ok(None) => {}
                    Err(e) => {
                        log!("tour: {e}");
                        self.phase = Phase::Done;
                    }
                }
            }
            Phase::Settling => {
                self.place(0.0);
                if waited > LEVEL_SECONDS {
                    self.ms.clear();
                    self.point = usize::MAX;
                    STARTED.store(true, Ordering::Release);
                    SAMPLING.store(true, Ordering::Release);
                    LAP.store(self.leg as u64 + 1, Ordering::Relaxed);
                    self.next(Phase::Flying);
                }
            }
            Phase::Flying => {
                let at = self.place(waited);
                self.ms.push(ms);
                let level = &self.legs[self.leg].level;
                let _ = self.lines.send(format!("{level},{waited:.4},{ms:.3},{:.0},{:.0},{:.0},{switched}\n", at[0], at[1], at[2]));
                let leg = &self.legs[self.leg];
                let whole = if leg.still { leg.seconds * leg.points.len() as f64 } else { leg.seconds };
                if waited > whole {
                    SAMPLING.store(false, Ordering::Release);
                    self.report();
                    self.advance();
                }
            }
        }
    }

    fn advance(&mut self) {
        self.leg += 1;
        self.ball = None;
        if self.leg < self.legs.len() {
            self.open();
        } else {
            log!("tour: done after {:.0} s", self.first.elapsed().as_secs_f64());
            self.phase = Phase::Done;
        }
    }

    fn open(&mut self) {
        let level = self.legs[self.leg].level.clone();
        // SAFETY: this is the game thread.
        self.before = unsafe { uobject::init().is_ok().then(|| find_ball(&level).ok().flatten()).flatten() }.map_or(Object(0), |b| b.controller);
        // SAFETY: this is the game thread.
        match unsafe { open_level(&level) } {
            Ok(()) => {
                log!("tour: opening {level}");
                self.next(Phase::Opening);
            }
            Err(e) => {
                log!("tour: {level}: {e}");
                self.phase = Phase::Done;
            }
        }
    }

    /// Puts the ball where it is after `seconds` of the flight and turns the camera.
    fn place(&mut self, seconds: f64) -> [f64; 3] {
        let leg = &self.legs[self.leg];
        let Some(ball) = self.ball else { return [0.0; 3] };
        let (at, yaw, pitch) = if leg.still || leg.points.len() < 2 {
            let i = ((seconds / leg.seconds) as usize).min(leg.points.len().saturating_sub(1));
            if i != self.point && seconds > 0.0 {
                self.point = i;
                log!("tour: {} point {i}", leg.level);
            }
            let p = leg.points[i];
            ([p[0], p[1], p[2]], p[3], p[4])
        } else {
            let total = leg.lengths[leg.lengths.len() - 1];
            let on_way = |way: f64| {
                // There and back again.
                let way = way % (2.0 * total);
                let way = if way > total { 2.0 * total - way } else { way };
                let i = leg.lengths.partition_point(|l| *l <= way).clamp(1, leg.lengths.len() - 1);
                let part = (way - leg.lengths[i - 1]) / (leg.lengths[i] - leg.lengths[i - 1]);
                [0, 1, 2].map(|k| leg.points[i - 1][k] + (leg.points[i][k] - leg.points[i - 1][k]) * part)
            };
            let way = seconds * leg.speed;
            let (at, ahead) = (on_way(way), on_way(way + 1500.0));
            let d = [ahead[0] - at[0], ahead[1] - at[1], ahead[2] - at[2]];
            let ahead = (d[2].atan2(d[0].hypot(d[1])).to_degrees() * 0.5 - 8.0).clamp(-40.0, 40.0);
            (at, d[1].atan2(d[0]).to_degrees(), if leg.points[0][4] != 0.0 { leg.points[0][4] } else { ahead })
        };
        // SAFETY: game thread; the ball lives as long as its level, and `advance` forgets it before the next one opens.
        unsafe {
            // { FVector location, bool sweep, FHitResult, bool teleport }
            let mut params = [0u8; 512];
            let size = ((ball.set_location.0 + 0x9E) as *const u16).read() as usize;
            let bytes = [at[0] as f32, at[1] as f32, at[2] as f32].map(f32::to_le_bytes).concat();
            params[..12].copy_from_slice(&bytes);
            if (0x40..512).contains(&size) {
                params[size - 1] = 1;
            }
            // The ball itself is a simulated component of the pawn.
            let pawn = Object((ball.pawn_at as *const usize).read());
            let mesh = if pawn == self.pawn.0 { self.pawn.1 } else { if pawn.is_null() { None } else { pawn.object("Ball") }.unwrap_or(Object(0)) };
            if pawn != self.pawn.0 {
                self.pawn = (pawn, mesh);
                log!("tour: the ball is {}", if pawn.is_null() { "gone".into() } else { pawn.name() });
            }
            if !mesh.is_null() {
                let _ = mesh.call_function(ball.set_location, &mut params);
                // { FVector velocity, bool add, FName bone }
                let _ = mesh.call_function(ball.set_velocity, &mut [0u64; 4]);
            }
            if !ball.controller.is_null() {
                let mut rotation = [pitch as f32, yaw as f32, 0.0f32, 0.0];
                let _ = ball.controller.call_function(ball.set_rotation, &mut rotation);
            }
        }
        at
    }

    fn report(&self) {
        let mut ms = self.ms.clone();
        let sum: f64 = ms.iter().sum();
        let count = ms.len().max(1);
        let long = |limit: f64| ms.iter().filter(|m| **m > limit).count();
        let (l25, l50, l100) = (long(25.0), long(50.0), long(100.0));
        ms.sort_by(f64::total_cmp);
        let at = |part: f64| ms.get((count as f64 * part) as usize).or(ms.last()).copied().unwrap_or(0.0);
        log!(
            "tour: {}: {:.1} fps ({:.2} ms), 1% low {:.1} fps, 0.1% low {:.1} fps, worst {:.1} ms; frames over 25 ms: {l25}, over 50: {l50}, over 100: {l100}; {} frames",
            self.legs[self.leg].level,
            count as f64 * 1000.0 / sum.max(0.001),
            sum / count as f64,
            1000.0 / at(0.99).max(0.001),
            1000.0 / at(0.999).max(0.001),
            ms.last().copied().unwrap_or(0.0),
            self.ms.len()
        );
    }
}

/// Opens a level by its name, as the game's own menu does.
///
/// # Safety
/// Game thread only.
pub unsafe fn open_level(level: &str) -> Result<(), String> {
    uobject::init()?;
    // SAFETY: game thread, live objects.
    unsafe {
        let statics = uobject::library("GameplayStatics").ok_or("no GameplayStatics")?;
        let world = current_world().ok_or("no world")?;
        // Without these a level opens with the start-up logos and the title screen.
        if let Some(instance) = world.object("OwningGameInstance") {
            for flag in ["DynamicMenuActive", "MenuOpen"] {
                if let Some((at, 1)) = instance.property(flag) {
                    (at as *mut u8).write(0);
                }
            }
        }
        let name = uobject::name_of(level)?;
        // { const UObject* anything in the world, FName level, bool absolute, FString options }
        let mut params = [world.0 as u64, name, 1, 0, 0, 0, 0, 0];
        statics.call("OpenLevel", &mut params)
    }
}

/// Runs a console command as the player, which also takes what isn't a console variable.
///
/// # Safety
/// Game thread only.
pub unsafe fn execute(command: &str) -> Result<(), String> {
    uobject::init()?;
    let text = ue::wide(command);
    // SAFETY: game thread, live objects.
    unsafe {
        let system = uobject::library("KismetSystemLibrary").ok_or("no KismetSystemLibrary")?;
        let world = current_world().ok_or("no world")?;
        // { UObject* anything in the world, FString { text, length, capacity }, APlayerController* }
        let mut params = [world.0 as u64, text.as_ptr() as u64, (text.len() as u64) << 32 | text.len() as u64, 0];
        system.call("ExecuteConsoleCommand", &mut params)
    }
}

/// The world the game is in: the one that owns the player's controller.
///
/// # Safety
/// Game thread only.
pub unsafe fn current_world() -> Option<Object> {
    // SAFETY: game thread, live objects.
    unsafe {
        let mut found = None;
        uobject::for_each_object(|object| {
            let class = object.class();
            if class.is_null() || class.name() != "World" {
                return;
            }
            // The game's world has a game instance; worlds that are only loaded don't.
            if object.object("OwningGameInstance").is_some() {
                found = Some(object);
            }
        });
        found
    }
}

/// The player's ball in the level with this name (or in any, for an empty name), once it is there.
///
/// # Safety
/// Game thread only.
unsafe fn find_ball(level: &str) -> Result<Option<Ball>, String> {
    // SAFETY: game thread, live objects.
    unsafe {
        let mut found = None;
        uobject::for_each_object(|object| {
            let class = object.class();
            if class.is_null() || object.name().starts_with("Default__") || !class.name().contains("PlayerController") || !object.is_a("PlayerController") {
                return;
            }
            let world = object.outer().outer();
            if !world.is_null() && (level.is_empty() || world.name() == level) {
                if let Some(pawn) = object.object("Pawn").or_else(|| object.object("AcknowledgedPawn")) {
                    found = Some((object, pawn));
                }
            }
        });
        let Some((controller, pawn)) = found else { return Ok(None) };
        let Some(mesh) = pawn.object("Ball") else { return Err(format!("{} has no ball", pawn.class().name())) };
        let function = |object: Object, name: &str| object.class().member(name).filter(|f| f.is_native_function()).ok_or_else(|| format!("no function {name}"));
        Ok(Some(Ball {
            pawn_at: controller.property("Pawn").ok_or("no Pawn")?.0,
            controller,
            set_location: function(mesh, "K2_SetWorldLocation")?,
            set_velocity: function(mesh, "SetPhysicsLinearVelocity")?,
            set_rotation: function(controller, "SetControlRotation")?,
        }))
    }
}
