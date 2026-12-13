//! Start-up checkpoints: how far a run got. Each is logged once, with the
//! seconds since the first, and the last one reached goes into every crash
//! and hang report (`victory-loader` `crash`), so a run that dies says where.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::time::Instant;

/// The checkpoints, in the order a run reaches them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum Checkpoint {
    /// The title's image is mapped and patched.
    ImageLoaded = 1,
    /// Hooks in the title's code placed (or skipped by their switches).
    HooksPlaced,
    /// The D3D12 device is made.
    DeviceMade,
    /// The swap chain is made: the window shows.
    SwapChainMade,
    /// The first frame was presented.
    FirstFrame,
    /// A frame with many draws was presented: the world, not a menu.
    FirstWorldFrame,
}

const NAMES: [&str; 7] =
    ["none", "image loaded", "hooks placed", "device made", "swap chain made", "first frame", "first world frame"];

static LAST: AtomicU8 = AtomicU8::new(0);
static TIMES_MS: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];
static BEGAN: OnceLock<Instant> = OnceLock::new();

/// Marks `at` reached; logged the first time only.
pub fn reach(at: Checkpoint) {
    let began = *BEGAN.get_or_init(Instant::now);
    let n = at as u8;
    let before = LAST.fetch_max(n, Ordering::AcqRel);
    if before < n {
        let elapsed = began.elapsed();
        TIMES_MS[n as usize].store((elapsed.as_millis() as u64).max(1), Ordering::Release);
        let seconds = elapsed.as_secs_f64();
        tracing::info!(checkpoint = NAMES[n as usize], seconds, "checkpoint {n}/6: {}", NAMES[n as usize]);
        if at == Checkpoint::FirstWorldFrame {
            let elapsed_ms = TIMES_MS[1..].iter().map(|time| time.load(Ordering::Acquire));
            let mut previous = 0u64;
            let mut stages = Vec::new();
            for (&name, ms) in NAMES[1..].iter().zip(elapsed_ms) {
                if ms != 0 {
                    stages.push((name, ms.saturating_sub(previous)));
                    previous = ms;
                }
            }
            stages.sort_by_key(|&(_, ms)| std::cmp::Reverse(ms));
            tracing::info!(first_world_ms = elapsed.as_millis() as u64, slowest_checkpoint_intervals_ms = ?stages, "startup timing");
        }
    }
}

/// Starts the clock (the first checkpoint's time is from here).
pub fn start() {
    BEGAN.get_or_init(Instant::now);
}

/// The furthest checkpoint reached, as text.
pub fn last() -> &'static str {
    NAMES[LAST.load(Ordering::Acquire) as usize]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_furthest_checkpoint_stays() {
        reach(Checkpoint::DeviceMade);
        reach(Checkpoint::ImageLoaded);
        assert!(LAST.load(Ordering::Relaxed) >= Checkpoint::DeviceMade as u8);
        assert_ne!(last(), "none");
    }
}
