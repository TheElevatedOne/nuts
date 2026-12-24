//! The larger textures and the bump maps are in a file of their own next to the game's. The game takes every file there that ends
//! in .pak, once, right at its start, so to leave them out the file gets another name before that.
use std::{
    fs,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

const FILE: &str = "Game-WindowsNoEditor_0_P.pak";
const ASIDE: &str = "Game-WindowsNoEditor_0_P.pak.off";

static ACTIVE: AtomicBool = AtomicBool::new(false);

/// Whether the game runs with them.
pub fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// `folder` is that of the game's exe, `Game/Binaries/Win64`. Has to be done before the engine starts.
pub fn prepare(folder: &Path, wanted: bool) -> Result<(), String> {
    let Some(files) = folder.parent().and_then(Path::parent).map(|game| game.join("Content").join("Paks")) else { return Ok(()) };
    let (here, aside) = (files.join(FILE), files.join(ASIDE));
    let (from, to) = if wanted { (&aside, &here) } else { (&here, &aside) };
    let result = if from.exists() && !to.exists() { fs::rename(from, to).map_err(|e| format!("{FILE} can't be renamed: {e}")) } else { Ok(()) };
    ACTIVE.store(here.exists(), Ordering::Relaxed);
    result
}
