//! `VICTORY_SAFE=1`: the `safe` preset of `scripts/play-presets.json` (the
//! one `play.ps1 -Safe` and the launcher's safer retry use), for any way of
//! starting `victory`. Every port that runs inside the title or is unproven
//! is off, unless its own switch is set: a switch you set yourself wins, so
//! groups come back one at a time (`VICTORY_SAFE=1 VICTORY_FINALS=1`, ...).

/// The presets `play.ps1` and the launcher use; `safe` is this one.
const PRESETS: &str = include_str!("../../../scripts/play-presets.json");

/// The `safe` preset's switches, `NAME` and value, in file order.
pub(crate) fn preset() -> Vec<(&'static str, &'static str)> {
    preset_in(PRESETS)
}

/// The `"safe": { "K": "V", ... }` object of `json` (flat strings only).
fn preset_in(json: &str) -> Vec<(&str, &str)> {
    let Some(at) = json.find("\"safe\"") else { return Vec::new() };
    let rest = &json[at..];
    let (Some(open), Some(close)) = (rest.find('{'), rest.find('}')) else { return Vec::new() };
    rest[open + 1..close]
        .split(',')
        .filter_map(|pair| {
            let (k, v) = pair.split_once(':')?;
            Some((k.trim().trim_matches('"'), v.trim().trim_matches('"')))
        })
        .collect()
}

/// Whether `VICTORY_SAFE` asks for the preset.
pub(crate) fn asked(value: Option<&str>) -> bool {
    value.is_some_and(|v| matches!(v.trim(), "1" | "on" | "true"))
}

/// The switches to set: those of [`preset`] that `set` says are not set.
pub(crate) fn to_set(set: impl Fn(&str) -> bool) -> Vec<(&'static str, &'static str)> {
    preset().into_iter().filter(|(name, _)| !set(name)).collect()
}

/// Applies the preset if asked. Call first in `main`, before any thread.
pub(crate) fn apply() -> Option<Vec<(&'static str, &'static str)>> {
    if !asked(std::env::var("VICTORY_SAFE").ok().as_deref()) {
        return None;
    }
    let set = to_set(|name| std::env::var_os(name).is_some());
    for (name, value) in &set {
        // SAFETY: called first in `main`, before any other thread exists.
        unsafe { std::env::set_var(name, value) };
    }
    Some(set)
}

/// Says what the preset did (after logging starts).
pub(crate) fn report(set: Option<&[(&'static str, &'static str)]>) {
    let Some(set) = set else { return };
    let kept: Vec<&str> = preset().into_iter().map(|p| p.0).filter(|n| !set.iter().any(|s| s.0 == *n)).collect();
    let text = set.iter().map(|(n, v)| format!("{n}={v}")).collect::<Vec<_>>().join(" ");
    tracing::info!(set = %text, kept_yours = ?kept, "safe preset (VICTORY_SAFE=1)");
    println!("safe preset: {text}");
    if !kept.is_empty() {
        println!("safe preset: kept your {}", kept.join(", "));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asked_reads_on_values() {
        assert!(asked(Some("1")));
        assert!(asked(Some(" on ")));
        assert!(!asked(Some("0")));
        assert!(!asked(None));
    }

    #[test]
    fn your_own_switch_wins() {
        let set = to_set(|n| n == "VICTORY_FINALS");
        assert!(!set.iter().any(|s| s.0 == "VICTORY_FINALS"));
        assert_eq!(set.len(), preset().len() - 1);
    }

    #[test]
    fn the_preset_file_has_the_new_ports_off() {
        let p = preset();
        for name in ["VICTORY_SUBRENDER_WORKERS", "VICTORY_TITLE_HOOKS", "VICTORY_FINALS", "VICTORY_INPUT_HOOKS"] {
            assert!(p.iter().any(|s| s.0 == name), "{name} missing from the safe preset");
        }
        assert!(p.iter().all(|(k, v)| k.starts_with("VICTORY_") && !v.is_empty()), "{p:?}");
    }
}

/// Installed RAM under which low-memory mode turns itself on.
const LOW_MEMORY_BELOW_MIB: u64 = 24 << 10;

/// `VICTORY_LOW_MEMORY` unset on a PC with under 24 GB installed: set to 1,
/// as VODKA sizes itself to the PC without a setting. Its budgets and the
/// unified-memory defaults that follow it (`victory_gpu` residency, shadow,
/// umem) are what a 16 GB PC needs; `VICTORY_LOW_MEMORY=0` keeps them off.
/// Returns the installed MiB when it set the switch. Call only for gameplay
/// and before startup creates any threads.
pub(crate) fn auto_low_memory() -> Option<u64> {
    if std::env::var_os("VICTORY_LOW_MEMORY").is_some() {
        return None;
    }
    let mib = installed_mib()?;
    if !low_memory_for(mib) {
        return None;
    }
    // SAFETY: called first in `main`, before any other thread exists.
    unsafe { std::env::set_var("VICTORY_LOW_MEMORY", "1") };
    Some(mib)
}

fn low_memory_for(installed_mib: u64) -> bool {
    installed_mib > 0 && installed_mib < LOW_MEMORY_BELOW_MIB
}

/// Protect launches from older launchers that passed Series X on low-RAM
/// systems. Called before startup creates any threads or reads the switches.
pub(crate) fn fit_series_x(console: &mut Option<crate::Console>) -> Option<u64> {
    let upscaling = std::env::var_os("VICTORY_FSR_4K").is_some_and(|v| v != "0" && !v.is_empty());
    if !series_x_for(*console, upscaling)
        || asked(std::env::var("VICTORY_ALLOW_SERIES_X").ok().as_deref())
    {
        return None;
    }
    let mib = installed_mib().filter(|&mib| low_memory_for(mib))?;
    *console = Some(crate::Console::SeriesS);
    // SAFETY: main calls this before starting any threads.
    unsafe {
        std::env::set_var("VICTORY_LOW_MEMORY", "1");
        for key in ["VICTORY_FSR_4K", "VICTORY_OUTPUT", "VICTORY_FRAMEGEN", "VICTORY_FSR_FRAMEGEN"] {
            std::env::remove_var(key);
        }
    }
    Some(mib)
}

fn series_x_for(console: Option<crate::Console>, pc_upscaling: bool) -> bool {
    matches!(console, Some(crate::Console::SeriesX)) || (console.is_none() && pc_upscaling)
}

#[cfg(windows)]
fn installed_mib() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{
        GetPhysicallyInstalledSystemMemory, GlobalMemoryStatusEx, MEMORYSTATUSEX,
    };
    let mut kib = 0;
    let mut status = MEMORYSTATUSEX {
        dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // SAFETY: both API outputs are valid and match their Win32 types.
    unsafe {
        if GetPhysicallyInstalledSystemMemory(&mut kib) != 0 && kib != 0 {
            Some(kib >> 10)
        } else {
            (GlobalMemoryStatusEx(&mut status) != 0).then_some(status.ullTotalPhys >> 20)
        }
    }
}

#[cfg(not(windows))]
fn installed_mib() -> Option<u64> {
    None
}

#[cfg(test)]
mod low_memory_tests {
    #[test]
    fn low_memory_turns_on_below_24_gb() {
        assert!(super::low_memory_for(16 << 10));
        assert!(super::low_memory_for(16_000));
        assert!(!super::low_memory_for(24 << 10));
        assert!(!super::low_memory_for(32 << 10));
        assert!(!super::low_memory_for(0));
    }

    #[test]
    fn active_upscaling_implies_series_x_unless_series_s_was_explicit() {
        use crate::Console::*;
        assert!(super::series_x_for(Some(SeriesX), false));
        assert!(super::series_x_for(None, true));
        assert!(!super::series_x_for(None, false));
        assert!(!super::series_x_for(Some(SeriesS), true));
    }
}
