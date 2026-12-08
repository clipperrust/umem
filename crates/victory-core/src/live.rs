//! Settings changed while the title runs, from the in-game menu (F4; the
//! drawing and the keys are `victory-gpu`'s panel): which upscaler serves
//! the title's FidelityFX upscaling (the PC's FSR or NVIDIA's DLSS), DLSS's
//! model preset and jitter sign, and whether the performance panel shows.
//! What may be chosen depends on what started: an upscaler that did not
//! load is shown, with why, and cannot be picked.
//!
//! Plain atomics: read by the paths that use them every frame, written by
//! the menu. Pure logic, tested on any host.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicUsize, Ordering::Relaxed};

/// Which upscaler serves the title's upscaling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Upscaler {
    /// AMD's PC FidelityFX (FSR 4 where the card has it, else FSR 3.1).
    Fsr,
    /// NVIDIA's DLSS (Super Resolution), through Streamline.
    Dlss,
}

/// DLSS presets that may be picked: Streamline's numbers (`sl::DLSSPreset`).
pub const PRESETS: [(u32, &str); 5] = [(0, "default"), (10, "J"), (11, "K (transformer)"), (12, "L"), (13, "M")];

static UPSCALER: AtomicU8 = AtomicU8::new(0);
static FSR_READY: AtomicBool = AtomicBool::new(false);
static DLSS_READY: AtomicBool = AtomicBool::new(false);
static DLSS_WHY: Mutex<String> = Mutex::new(String::new());
static PRESET: AtomicUsize = AtomicUsize::new(0);
static JITTER_FLIPPED: AtomicBool = AtomicBool::new(false);
static DLSS_FG: AtomicU8 = AtomicU8::new(0);
static PANEL: AtomicBool = AtomicBool::new(false);
static OPEN: AtomicBool = AtomicBool::new(false);
static SELECTED: AtomicUsize = AtomicUsize::new(0);
/// Counts changes of what an upscaler's history depends on: a dispatch
/// that sees it changed tells the upscaler to start afresh.
static GENERATION: AtomicU32 = AtomicU32::new(0);

/// The PC's FSR serves the title.
pub fn fsr_ready() {
    FSR_READY.store(true, Relaxed);
}

/// DLSS is there (`Ok`) or not and why; with it, DLSS is chosen unless
/// `VICTORY_UPSCALER=fsr` (or FSR is all there is).
pub fn dlss_state(state: Result<(), String>) {
    match state {
        Ok(()) => {
            DLSS_READY.store(true, Relaxed);
            let fsr = std::env::var("VICTORY_UPSCALER").is_ok_and(|v| v.trim() == "fsr");
            set_upscaler(if fsr { Upscaler::Fsr } else { Upscaler::Dlss });
        }
        Err(why) => *DLSS_WHY.lock().unwrap_or_else(|e| e.into_inner()) = why,
    }
}

pub fn dlss_available() -> bool {
    DLSS_READY.load(Relaxed)
}

pub fn upscaler() -> Upscaler {
    if UPSCALER.load(Relaxed) == 1 && dlss_available() { Upscaler::Dlss } else { Upscaler::Fsr }
}

fn set_upscaler(u: Upscaler) {
    let code = u8::from(u == Upscaler::Dlss);
    if UPSCALER.swap(code, Relaxed) != code {
        GENERATION.fetch_add(1, Relaxed);
    }
}

/// Publishes whether the Streamline presentation path is available.
pub fn dlss_frame_generation_available(available: bool) {
    DLSS_FG.store(if available { 2 } else { 0 }, Relaxed);
}

pub fn dlss_frame_generation() -> bool {
    DLSS_FG.load(Relaxed) == 2
}

/// The chosen DLSS preset's Streamline number.
pub fn dlss_preset() -> u32 {
    PRESETS[PRESET.load(Relaxed) % PRESETS.len()].0
}

/// Whether the jitter DLSS is given is the title's negated (for a picture
/// that shimmers or smears with the title's own sign).
pub fn jitter_flipped() -> bool {
    JITTER_FLIPPED.load(Relaxed)
}

/// What upscaler histories depend on, as a number that changes with it.
pub fn generation() -> u32 {
    GENERATION.load(Relaxed)
}

/// Whether the performance panel shows (`VICTORY_PANEL=1` at start, F3 or
/// the menu later).
pub fn panel() -> bool {
    PANEL.load(Relaxed)
}

pub fn set_panel(on: bool) {
    PANEL.store(on, Relaxed);
}

/// Whether the menu is open (the title then gets no keyboard or mouse).
pub fn menu_open() -> bool {
    OPEN.load(Relaxed)
}

pub fn toggle_menu() {
    OPEN.fetch_xor(true, Relaxed);
}

/// A key the open menu takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Left,
    Right,
}

/// One line of the menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub label: &'static str,
    pub value: String,
    /// It can be changed now.
    pub enabled: bool,
    pub selected: bool,
}

const ROWS: usize = 5;

/// The menu's lines as they are now.
pub fn rows() -> Vec<Row> {
    let selected = SELECTED.load(Relaxed) % ROWS;
    let dlss = dlss_available();
    let why = DLSS_WHY.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let fsr = FSR_READY.load(Relaxed);
    let upscaler = match (upscaler(), fsr, dlss) {
        (_, false, false) => "the game's own (start with FSR at 4K)".to_owned(),
        (Upscaler::Dlss, _, true) => "DLSS".to_owned(),
        _ if !dlss && !why.is_empty() => format!("FSR (DLSS: {why})"),
        _ => "FSR".to_owned(),
    };
    let preset = PRESETS[PRESET.load(Relaxed) % PRESETS.len()].1.to_owned();
    let rows = [
        ("Upscaler", upscaler, fsr && dlss),
        ("DLSS preset", preset, dlss),
        ("DLSS jitter", if jitter_flipped() { "flipped".to_owned() } else { "as the game gives it".to_owned() }, dlss),
        ("Performance panel (F3)", if panel() { "on".to_owned() } else { "off".to_owned() }, true),
        ("DLSS Frame Generation", match DLSS_FG.load(Relaxed) {
            2 => "on".to_owned(),
            1 => "off".to_owned(),
            _ => "select NVIDIA DLSS frame generation in the launcher".to_owned(),
        }, DLSS_FG.load(Relaxed) != 0),
    ];
    rows.into_iter()
        .enumerate()
        .map(|(i, (label, value, enabled))| Row { label, value, enabled, selected: i == selected })
        .collect()
}

/// The open menu takes `key`; true if something changed.
pub fn key(key: Key) -> bool {
    let at = SELECTED.load(Relaxed) % ROWS;
    match key {
        Key::Up => SELECTED.store((at + ROWS - 1) % ROWS, Relaxed),
        Key::Down => SELECTED.store((at + 1) % ROWS, Relaxed),
        Key::Left | Key::Right => {
            let forward = key == Key::Right;
            match at {
                0 if FSR_READY.load(Relaxed) && dlss_available() => {
                    set_upscaler(if upscaler() == Upscaler::Fsr { Upscaler::Dlss } else { Upscaler::Fsr });
                }
                1 if dlss_available() => {
                    let n = PRESETS.len();
                    let p = PRESET.load(Relaxed) % n;
                    PRESET.store(if forward { (p + 1) % n } else { (p + n - 1) % n }, Relaxed);
                    GENERATION.fetch_add(1, Relaxed);
                }
                2 if dlss_available() => {
                    JITTER_FLIPPED.fetch_xor(true, Relaxed);
                    GENERATION.fetch_add(1, Relaxed);
                }
                3 => {
                    PANEL.fetch_xor(true, Relaxed);
                }
                4 => {
                    if DLSS_FG.fetch_update(Relaxed, Relaxed, |state| match state {
                        1 => Some(2),
                        2 => Some(1),
                        _ => None,
                    }).is_err() {
                        return false;
                    }
                }
                _ => return false,
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    // The settings are the process's: one test walks through them all.
    #[test]
    fn the_menu_changes_only_what_is_there() {
        // Nothing started: the game's own upscaler, nothing to pick.
        assert_eq!(upscaler(), Upscaler::Fsr);
        let r = rows();
        assert_eq!(r.len(), ROWS);
        assert!(r[0].selected && !r[0].enabled && r[0].value.starts_with("the game's own"));
        assert!(!key(Key::Right));
        // FSR only, DLSS refused: said, and not pickable.
        fsr_ready();
        dlss_state(Err("no sl.interposer.dll".into()));
        assert_eq!(rows()[0].value, "FSR (DLSS: no sl.interposer.dll)");
        assert!(!key(Key::Left));
        key(Key::Down);
        assert!(!key(Key::Right)); // no preset without DLSS
        // DLSS there: chosen, and the upscaler switches back and forth.
        let g = generation();
        dlss_state(Ok(()));
        assert_eq!(upscaler(), Upscaler::Dlss);
        assert!(generation() > g);
        key(Key::Up);
        assert!(key(Key::Right));
        assert_eq!(upscaler(), Upscaler::Fsr);
        assert!(key(Key::Left));
        assert_eq!(upscaler(), Upscaler::Dlss);
        // Presets wrap both ways.
        key(Key::Down);
        assert_eq!(dlss_preset(), 0);
        key(Key::Left);
        assert_eq!(dlss_preset(), 13);
        key(Key::Right);
        key(Key::Right);
        assert_eq!(dlss_preset(), 10);
        // Jitter, panel; selection wraps.
        key(Key::Down);
        key(Key::Right);
        assert!(jitter_flipped());
        key(Key::Down);
        key(Key::Right);
        assert!(panel());
        key(Key::Down);
        assert!(rows()[4].selected);
        assert!(!key(Key::Right));
        key(Key::Down);
        assert!(rows()[0].selected);
        toggle_menu();
        assert!(menu_open());
        toggle_menu();
        assert!(!menu_open());
        key(Key::Up);
        dlss_frame_generation_available(true);
        assert!(dlss_frame_generation());
        assert!(key(Key::Left));
        assert!(!dlss_frame_generation());
        dlss_frame_generation_available(false);
        assert!(!key(Key::Right));
    }
}
