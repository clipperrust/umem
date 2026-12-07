//! Start-up checkpoints: how far a run got. Each is logged once, with the
//! seconds since the first, and the last one reached goes into every crash
//! and hang report (`victory-loader` `crash`), so a run that dies says where.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};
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
static BEGAN: OnceLock<Instant> = OnceLock::new();

/// Marks `at` reached; logged the first time only.
pub fn reach(at: Checkpoint) {
    let began = *BEGAN.get_or_init(Instant::now);
    let n = at as u8;
    let before = LAST.fetch_max(n, Ordering::AcqRel);
    if before < n {
        let seconds = began.elapsed().as_secs_f64();
        tracing::info!(checkpoint = NAMES[n as usize], seconds, "checkpoint {n}/6: {}", NAMES[n as usize]);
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
