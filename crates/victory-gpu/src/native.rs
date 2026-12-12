//! The native renderer's frame (stage 3): passes of the title's own
//! renderer, recorded by the layer straight into D3D12 instead of the
//! title's list calls being translated one by one.
//!
//! Where a pass begins is a function of the title's renderer
//! (`victory_game::native` lists them for the one build). The launcher hooks
//! each (`apps/victory`'s `native_hooks`) and every call of one comes here,
//! [`enter`] before the title's code and [`leave`] after it:
//!
//! - `VICTORY_NATIVE=observe`: nothing is replaced. Per pass the frame-rate
//!   line says how often it ran, the processor time inside it and what its
//!   list calls were (draws, dispatches, pipelines, copies, barriers, state),
//!   counted where the calls are written down (`list::thin`). This tells
//!   which passes are worth recording natively, and what each records.
//! - `VICTORY_NATIVE=<name>,<name>` or `all`: the same, and a pass with a
//!   native recording ([`NativePass`], in [`PASSES`]) is asked for it at
//!   [`enter`]. Given, the work goes into the title list the thread records
//!   ([`crate::list::thin::put_native`]), where the title's calls would have
//!   gone, and runs in order with them on the layer's list; the title's
//!   function is not run. Declined ([`NativePass::record`] gives `None`), or
//!   with no list to put it in, the title's function runs as before. So a
//!   native pass can be switched on one at a time, and falls back to the
//!   translated one for anything it does not handle.
//! - Unset or `off`: no hook is placed.
//!
//! Hook-based replacement needs the written-down list calls (`VICTORY_THIN=1`).
//! The hook table awaits the caller census and binding observations on a PC.
//! The meshlet counter and offset initializers run at the dispatch boundary
//! under `VICTORY_PC_MESHLET_CLEAR=1`.

use std::cell::{Cell, RefCell};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use crate::object::This;

pub(crate) mod counter_clear;

/// Pass sites at most.
pub const MOST: usize = 16;

/// What a list call is, as counted per pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Class {
    Draw = 0,
    Dispatch,
    Pipeline,
    Copy,
    Barrier,
    State,
}
const CLASSES: usize = 6;
const CLASS_NAMES: [&str; CLASSES] = ["draws", "dispatches", "pipelines", "copies", "barriers", "state"];

/// The mode (`VICTORY_NATIVE`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    Off,
    Observe,
    /// Observe, and replace these passes (all of them: `None`).
    Native(Option<Vec<String>>),
}

fn parse(value: Option<&str>) -> Mode {
    match value.map(str::trim) {
        None | Some("") | Some("0") | Some("off") => Mode::Off,
        Some("observe") => Mode::Observe,
        Some("all") | Some("1") => Mode::Native(None),
        Some(names) => Mode::Native(Some(names.split(',').map(|n| n.trim().to_owned()).filter(|n| !n.is_empty()).collect())),
    }
}

/// `VICTORY_NATIVE`, read once.
pub fn mode() -> &'static Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    MODE.get_or_init(|| parse(std::env::var("VICTORY_NATIVE").ok().as_deref()))
}

/// Work a native pass records: run later, in order with the title's list
/// calls, on the layer's list ([`NativeList`]).
pub type Work = Box<dyn FnOnce(&NativeList) + Send>;

/// The layer's list a pass's native work is recorded on.
#[allow(dead_code, reason = "read by the native passes, none of which is written yet")]
pub struct NativeList {
    list: This,
}

impl NativeList {
    /// The host list (the D3D12 list and what it holds), if there is one.
    #[allow(dead_code, reason = "for the native passes, none of which is written yet")]
    pub(crate) fn host(&self) -> Option<&crate::host::HostList> {
        crate::list::host_list(self.list)
    }
}

/// A pass with a native recording.
pub(crate) trait NativePass: Sync {
    /// The site's name (`victory_game::native::PassSite::name`).
    fn name(&self) -> &'static str;
    /// The native recording of one call of the pass, whose first four
    /// integer arguments are `args` (the title's render context first): the
    /// work and the live title list verified from that context, or `None`
    /// to let the title's function run as before.
    fn record(&self, args: [u64; 4]) -> Option<(This, Work)>;
}

/// The passes with a native recording. None yet.
static PASSES: &[&dyn NativePass] = &[];

/// The sites the hooks were placed on, by index (`register`).
static NAMES: OnceLock<Vec<&'static str>> = OnceLock::new();

/// Per site: calls, nanoseconds inside the title's function, replaced,
/// declined, then list calls by [`Class`].
const CALLS: usize = 0;
const NANOS: usize = 1;
const REPLACED: usize = 2;
const DECLINED: usize = 3;
const BY_CLASS: usize = 4;
static COUNTS: [[AtomicU64; BY_CLASS + CLASSES]; MOST] = [const { [const { AtomicU64::new(0) }; BY_CLASS + CLASSES] }; MOST];

thread_local! {
    /// The site whose title function runs on this thread now, plus one (0:
    /// none), and what was running before each pass began.
    static CURRENT: Cell<usize> = const { Cell::new(0) };
    static STACK: RefCell<Vec<(usize, std::time::Instant, usize)>> = const { RefCell::new(Vec::new()) };
    // The pass that owned the current command on the title's recording thread.
    #[cfg(feature = "diagnostics")]
    static RECORDED: Cell<u8> = const { Cell::new(0) };
}

/// The hooks are placed on these sites, in this order (at most [`MOST`]).
pub fn register(names: Vec<&'static str>) {
    let _ = NAMES.set(names.into_iter().take(MOST).collect());
}

fn replaces(name: &str) -> bool {
    match mode() {
        Mode::Native(None) => true,
        Mode::Native(Some(names)) => names.iter().any(|n| n == name),
        _ => false,
    }
}

/// Before the title's function of site `site` runs, with its first four
/// integer arguments; `back` is where it returns to. True if the pass was
/// recorded natively: then the title's function is not run (and [`leave`]
/// is not called).
pub fn enter(site: usize, back: usize, args: [u64; 4]) -> bool {
    let Some(&name) = NAMES.get().and_then(|n| n.get(site)) else { return false };
    let counts = &COUNTS[site];
    counts[CALLS].fetch_add(1, Relaxed);
    if replaces(name)
        && let Some(pass) = PASSES.iter().find(|p| p.name() == name)
    {
        let put = crate::list::thin::on()
            && pass.record(args).is_some_and(|(list, work)| crate::list::thin::put_native(list, work));
        if put {
            counts[REPLACED].fetch_add(1, Relaxed);
            return true;
        }
        counts[DECLINED].fetch_add(1, Relaxed);
    }
    let before = CURRENT.replace(site + 1);
    STACK.with_borrow_mut(|s| s.push((back, std::time::Instant::now(), before)));
    false
}

/// After the title's function of site `site` returned: where it returns to.
pub fn leave(site: usize) -> usize {
    let (back, began, before) = STACK.with_borrow_mut(|s| s.pop()).expect("a pass left that was entered");
    COUNTS[site.min(MOST - 1)][NANOS].fetch_add(began.elapsed().as_nanos() as u64, Relaxed);
    CURRENT.set(before);
    back
}

/// A list call of class `class` is written down on this thread.
#[inline]
pub(crate) fn note(class: Class) {
    let at = CURRENT.get();
    if at != 0 {
        COUNTS[at - 1][BY_CLASS + class as usize].fetch_add(1, Relaxed);
    }
}

/// Carries attribution across the title and translation threads. Zero is
/// reserved for commands outside any hooked pass.
#[cfg(feature = "diagnostics")]
#[inline]
pub(crate) fn recording_site(class: Class) -> u8 {
    if matches!(class, Class::Draw | Class::Dispatch) {
        CURRENT.get() as u8
    } else {
        0
    }
}

#[cfg(feature = "diagnostics")]
pub(crate) fn with_recorded_site<T>(site: u8, run: impl FnOnce() -> T) -> T {
    struct Restore(u8);
    impl Drop for Restore {
        fn drop(&mut self) {
            RECORDED.set(self.0);
        }
    }
    let _restore = Restore(RECORDED.replace(site));
    run()
}

#[cfg(feature = "diagnostics")]
pub(crate) fn recorded_name() -> Option<&'static str> {
    let index = usize::from(RECORDED.get()).checked_sub(1)?;
    NAMES.get()?.get(index).copied()
}

/// Runs native work on the layer's list `list` (`list::thin`).
pub(crate) fn run(work: Work, list: This) {
    work(&NativeList { list });
}

/// The frame-rate line's part: per site that ran.
pub(crate) fn line(frames: f64) {
    if *mode() == Mode::Off {
        return;
    }
    let Some(names) = NAMES.get() else { return };
    for (site, name) in names.iter().enumerate() {
        let c: [u64; BY_CLASS + CLASSES] = std::array::from_fn(|i| COUNTS[site][i].swap(0, Relaxed));
        if c[CALLS] == 0 {
            continue;
        }
        let per = |n: u64| n as f64 / frames;
        let calls: Vec<String> =
            (0..CLASSES).filter(|&k| c[BY_CLASS + k] > 0).map(|k| format!("{:.1} {}", per(c[BY_CLASS + k]), CLASS_NAMES[k])).collect();
        tracing::info!(
            "native renderer, pass {name}: {:.1} calls a frame, {:.3} ms inside the title's code, replaced {:.1}, declined {:.1}; \
             its list calls a frame: {}",
            per(c[CALLS]),
            c[NANOS] as f64 / frames / 1e6,
            per(c[REPLACED]),
            per(c[DECLINED]),
            if calls.is_empty() { "none".to_owned() } else { calls.join(", ") },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_reads_off_observe_names_and_all() {
        assert_eq!(parse(None), Mode::Off);
        assert_eq!(parse(Some("off")), Mode::Off);
        assert_eq!(parse(Some(" observe ")), Mode::Observe);
        assert_eq!(parse(Some("all")), Mode::Native(None));
        assert_eq!(parse(Some("sky, water")), Mode::Native(Some(vec!["sky".into(), "water".into()])));
    }

    #[test]
    fn calls_inside_a_pass_are_counted_to_it_and_nesting_restores_the_outer() {
        register(vec!["outer", "inner"]);
        // (Other tests may have registered first: the indices are what count.)
        let (outer, inner) = (0, 1);
        let base = |site: usize, class: Class| COUNTS[site][BY_CLASS + class as usize].load(Relaxed);
        let (d0, d1) = (base(outer, Class::Draw), base(inner, Class::Dispatch));
        assert!(!enter(outer, 0x1000, [0; 4]));
        note(Class::Draw);
        assert!(!enter(inner, 0x2000, [0; 4]));
        note(Class::Dispatch);
        #[cfg(feature = "diagnostics")]
        {
            let inner_site = recording_site(Class::Dispatch);
            assert_eq!(usize::from(inner_site), inner + 1);
            assert_eq!(recording_site(Class::State), 0);
            assert!(recorded_name().is_none());
            std::thread::spawn(move || {
                assert_eq!(recording_site(Class::Dispatch), 0);
                with_recorded_site(inner_site, || {
                    assert_eq!(recorded_name(), Some("inner"));
                    with_recorded_site((outer + 1) as u8, || assert_eq!(recorded_name(), Some("outer")));
                    assert_eq!(recorded_name(), Some("inner"));
                });
                assert!(recorded_name().is_none());
            }).join().unwrap();
            assert!(recorded_name().is_none());
        }
        assert_eq!(leave(inner), 0x2000);
        note(Class::Draw);
        assert_eq!(leave(outer), 0x1000);
        note(Class::Draw);
        assert_eq!(base(outer, Class::Draw), d0 + 2);
        assert_eq!(base(inner, Class::Dispatch), d1 + 1);
        assert_eq!(CURRENT.get(), 0);
    }
}
