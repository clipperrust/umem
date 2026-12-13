//! Hooks in the title's own code, placed before it runs (ported from
//! Larp, for the one build `victory_game::hooks` has): each on unless
//! `VICTORY_TITLE_HOOKS=0`.

use std::sync::atomic::{AtomicUsize, Ordering};

/// Whether the hooks are placed (`VICTORY_TITLE_HOOKS`, on unless `0`).
fn on() -> bool {
    std::env::var("VICTORY_TITLE_HOOKS").map_or(true, |v| v.trim() != "0")
}

/// Places every hook the build has, in the image at `base`.
pub fn place(blake3_hex: &str, base: usize) {
    if !on() {
        println!("title hooks: off (VICTORY_TITLE_HOOKS=0)");
        return;
    }
    let Some(hooks) = victory_game::hooks::for_build(blake3_hex) else {
        println!("title hooks: none for this build");
        return;
    };
    victory_hle::allow_direct_readback();
    let aligned = constant_uploads(hooks, base);
    let tables = global_tables(hooks, base);
    let phases = render_phases_create(hooks, base);
    victory_hle::set_world_pipeline_loading(phases);
    let streamed = streamed_final(hooks, base);
    // SAFETY: the image matches the hook table and no title thread has started.
    unsafe { victory_hle::pager::frame_heap::install(base, hooks.frame_heap) };
    if streamed {
        // SAFETY: the image matches the hook table and no title thread has started.
        unsafe { victory_hle::pager::install(base, hooks.stream_pager) };
    } else {
        tracing::warn!("pager: required placement and release tracking unavailable, using title pager");
    }
    let fences = fence_wait(hooks, base);
    println!(
        "title hooks: {aligned} of {} constant uploads on 256 bytes, global tables {}, render phases held for pipelines {}, \
         streamed chunks final {}, fence waits block {}",
        hooks.constant_alignments.len(),
        if tables { "one writer" } else { "as they were" },
        if phases { "yes" } else { "no" },
        if streamed { "yes" } else { "no" },
        if fences { "yes" } else { "no" },
    );
}

// The title's fence wait (LarpCity #4477): it spins on the fence's value,
// a whole core per waiting thread. The detour checks the value, spins 64
// times, then blocks on its address; `victory_gpu::fence::set` wakes every
// thread blocked there. Anything but a plain wait goes to the original.
// `VICTORY_FENCE_WAIT=0` leaves it as it is.
static FENCE_WAIT: AtomicUsize = AtomicUsize::new(0);
static DEFAULT_COMPARE: AtomicUsize = AtomicUsize::new(0);
static FENCE_COUNTS: [std::sync::atomic::AtomicU64; 5] = [const { std::sync::atomic::AtomicU64::new(0) }; 5];
const FENCE_COUNT_NAMES: [&str; 5] = ["at once", "after spinning", "woken", "after a timeout", "original"];

fn fence_wait(hooks: &victory_game::hooks::Hooks, base: usize) -> bool {
    if std::env::var("VICTORY_FENCE_WAIT").is_ok_and(|v| v.trim() == "0") {
        return false;
    }
    let f = &hooks.fence_wait.wait;
    DEFAULT_COMPARE.store(base + hooks.fence_wait.default_compare, Ordering::Relaxed);
    // SAFETY: the table is for this exact image (its hash), mapped at
    // `base`, and no title code runs yet.
    match unsafe { victory_loader::detour(base + f.rva, f.entry, f.rip_relative, fence_waited as *const () as usize, &FENCE_WAIT) } {
        Ok(()) => true,
        Err(e) => {
            tracing::warn!("hook: fence wait at title+{:#x} not placed: {e}", f.rva);
            false
        }
    }
}

/// The title's descriptor of a wait: a context and its comparison.
#[repr(C)]
struct FenceDesc {
    context: usize,
    compare: usize,
}

/// The title's own test: the value is at or past `expected`, modulo wrap.
fn fence_reached(observed: u64, expected: u64) -> bool {
    observed.wrapping_sub(expected) & 0x0080_0000_0000_0000 == 0
}

fn fence_counted(which: usize) {
    let n = FENCE_COUNTS[which].fetch_add(1, Ordering::Relaxed) + 1;
    if which >= 2 && (n == 1 || n.is_power_of_two() && n >= 64 || n.is_multiple_of(4096)) {
        let counts: Vec<String> = FENCE_COUNT_NAMES
            .iter()
            .zip(&FENCE_COUNTS)
            .map(|(name, c)| format!("{name} {}", c.load(Ordering::Relaxed)))
            .collect();
        tracing::info!("hook: title fence waits: {}", counts.join(", "));
    }
}

extern "system" fn fence_waited(obj: *const std::ffi::c_void, expected: u64, desc: *const FenceDesc, mode: u8) {
    type Wait = extern "system" fn(*const std::ffi::c_void, u64, *const FenceDesc, u8);
    let original = || {
        fence_counted(4);
        // SAFETY: the function as it was, with its own arguments.
        let original: Wait = unsafe { std::mem::transmute(FENCE_WAIT.load(Ordering::Acquire)) };
        original(obj, expected, desc, mode);
    };
    if obj.is_null() || desc.is_null() {
        return original();
    }
    // SAFETY: the title passes a live descriptor for the call.
    let d = unsafe { &*desc };
    if d.context != 0 || d.compare != DEFAULT_COMPARE.load(Ordering::Relaxed) {
        return original();
    }
    // SAFETY: a live fence: slot 12 (0x60) is its value's address
    // (`victory_gpu::fence`).
    let address = unsafe {
        let table = *obj.cast::<*const usize>();
        let at: extern "system" fn(*const std::ffi::c_void) -> u64 = std::mem::transmute(*table.add(12));
        at(obj)
    };
    if address == 0 || address & 7 != 0 {
        return original();
    }
    // SAFETY: the fence's aligned value, alive while the title waits on it.
    let value = unsafe { &*(address as *const std::sync::atomic::AtomicU64) };
    let mut observed = value.load(Ordering::Acquire);
    for spin in 0..=64 {
        if observed == u64::MAX {
            return original();
        }
        if fence_reached(observed, expected) {
            return fence_counted(usize::from(spin > 0));
        }
        std::hint::spin_loop();
        observed = value.load(Ordering::Acquire);
    }
    loop {
        // SAFETY: the value's address and a local of the same width.
        let woken = unsafe {
            windows_sys::Win32::System::Threading::WaitOnAddress(
                address as *const std::ffi::c_void,
                (&raw const observed).cast(),
                8,
                1,
            ) != 0
        };
        observed = value.load(Ordering::Acquire);
        if observed == u64::MAX {
            return original();
        }
        if fence_reached(observed, expected) {
            return fence_counted(if woken { 2 } else { 3 });
        }
    }
}

#[cfg(test)]
#[test]
fn fence_wait_uses_the_titles_wrapping_comparison() {
    assert!(fence_reached(42, 42));
    assert!(!fence_reached(41, 42));
    assert!(fence_reached(1, u64::MAX - 1));
    assert!(!fence_reached(0x0080_0000_0000_0000, 0));
}

/// The hooks of the settings menu and of mouse and keyboard (ported from
/// Larp), placed whatever `VICTORY_TITLE_HOOKS` says: the settings file and
/// the F10 menu reach the title at its own points, and its first-person
/// view; the world map's mouse, the direct mouse camera, keyboard driving
/// and the vehicle camera. Each checks the build's bytes first.
pub fn input(blake3_hex: &str, base: usize) {
    // `VICTORY_INPUT_HOOKS=0` (the safe preset): none of these.
    if std::env::var("VICTORY_INPUT_HOOKS").is_ok_and(|v| v.trim() == "0") {
        println!("input hooks: off (VICTORY_INPUT_HOOKS=0): no F10 menu, mouse hooks, post-processing patches");
        return;
    }
    // Vignette and depth of field (`VICTORY_VIGNETTE`, `VICTORY_DOF`, on
    // unless `0`; the F10 menu switches them live; from ReVIctory).
    {
        let on = |name: &str| std::env::var(name).map_or(true, |v| v.trim() != "0");
        // SAFETY: the mapped title image; no title thread runs yet.
        let size = unsafe {
            let nt = base + ((base + 0x3c) as *const u32).read_unaligned() as usize;
            ((nt + 0x50) as *const u32).read_unaligned() as usize
        };
        // SAFETY: as above; each site is compared before it is written.
        unsafe { victory_loader::postfx::apply_asked(base, size, on("VICTORY_VIGNETTE"), on("VICTORY_DOF")) };
        // DualSense haptics through its USB audio (`VICTORY_HAPTICS=1`).
        // SAFETY: as above.
        if let Some(build) = victory_game::hooks::for_build(blake3_hex) {
            unsafe {
                victory_loader::haptics::apply_asked(base, size);
                victory_hle::modules::gameinput::install_dualsense_triggers(base, size, build);
            }
        }
    }
    settings(blake3_hex, base);
    first_person(blake3_hex, base);
    // SAFETY: the mapped title image; no title thread runs yet.
    unsafe {
        victory_hle::mapmouse::install(base);
        victory_hle::mousehook::install(base);
        victory_hle::vehicle::install(blake3_hex, base);
    }
}

/// The title's constant buffer uploads allocate on 256 bytes of the
/// transient pool: a table's constant view is then bound where the host
/// has its bytes, with no copy (`victory_gpu` `draw`, tables).
fn constant_uploads(hooks: &victory_game::hooks::Hooks, base: usize) -> usize {
    hooks
        .constant_alignments
        .iter()
        // SAFETY: the table is for this exact image (its hash), mapped at
        // `base`, and no title code runs yet; `mov r8d, 10h` becomes
        // `mov r8d, 100h`.
        .filter(|&&rva| match unsafe {
            victory_loader::patch(base + rva, &[0x41, 0xB8, 0x10, 0, 0, 0], &[0x41, 0xB8, 0, 1, 0, 0])
        } {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!("hook: constant alignment at title+{rva:#x} not patched: {e}");
                false
            }
        })
        .count()
}

/// The two bind functions as they were, the title's byte per block and the
/// blocks, the lock one thread holds while a block's table is rewritten.
static GLOBAL_TABLE_BINDS: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];
static GLOBAL_TABLE_WRITTEN: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];
static GLOBAL_TABLE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
thread_local! {
    /// This thread is inside a bind that holds the lock (a block's setter
    /// may bind another block).
    static GLOBAL_TABLE_INSIDE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// In place of `desc_global_table_bind_{gfx,compute}_q(context, block)`: the
/// function, with one thread at a time in it while the block's byte says its
/// table is not written this frame. The first rewrites the table and sets
/// the byte; the others wait, find it set and bind the address alone, so no
/// thread rewrites a table another already records draws from (which the
/// layer, reading entries as draws are recorded, saw as a null view).
fn global_table_bound<const N: usize>(context: u64, block: u64) -> u64 {
    // SAFETY: the function as it was, two integer arguments.
    let original: extern "system" fn(u64, u64) -> u64 =
        unsafe { std::mem::transmute(GLOBAL_TABLE_BINDS[N].load(Ordering::Acquire)) };
    let index = block as u32 as usize;
    let written = index < GLOBAL_TABLE_WRITTEN[1].load(Ordering::Relaxed)
        // SAFETY: the title's array of a byte per block, in its image.
        && unsafe { ((GLOBAL_TABLE_WRITTEN[0].load(Ordering::Relaxed) + index) as *const u8).read_volatile() } & 1 != 0;
    if written || GLOBAL_TABLE_INSIDE.get() {
        return original(context, block);
    }
    let held = GLOBAL_TABLE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    GLOBAL_TABLE_INSIDE.set(true);
    let result = original(context, block);
    GLOBAL_TABLE_INSIDE.set(false);
    drop(held);
    result
}

extern "system" fn global_table_bound_gfx(context: u64, block: u64) -> u64 {
    global_table_bound::<0>(context, block)
}

extern "system" fn global_table_bound_compute(context: u64, block: u64) -> u64 {
    global_table_bound::<1>(context, block)
}

fn global_tables(hooks: &victory_game::hooks::Hooks, base: usize) -> bool {
    let tables = &hooks.global_tables;
    GLOBAL_TABLE_WRITTEN[0].store(base + tables.written, Ordering::Relaxed);
    GLOBAL_TABLE_WRITTEN[1].store(tables.blocks, Ordering::Relaxed);
    let binds = [
        ("desc_global_table_bind_gfx_q", global_table_bound_gfx as *const () as usize),
        ("desc_global_table_bind_compute_q", global_table_bound_compute as *const () as usize),
    ];
    let mut placed = true;
    for (((name, hook), f), original) in binds.into_iter().zip(&tables.binds).zip(&GLOBAL_TABLE_BINDS) {
        // SAFETY: the table is for this exact image (its hash), mapped at
        // `base`, and no title code runs yet.
        if let Err(e) = unsafe { victory_loader::detour(base + f.rva, f.entry, f.rip_relative, hook, original) } {
            tracing::warn!("hook: {name} at title+{:#x} not placed: {e}", f.rva);
            placed = false;
        }
    }
    placed
}

/// `frame_render_phases_create` as it was.
static PHASES_CREATE: AtomicUsize = AtomicUsize::new(0);

/// In place of `frame_render_phases_create()`: the function, which ends
/// with the title's wait for its pipeline jobs, then ours for the host
/// pipelines it queued, so its world does not start while they are made.
extern "system" fn phases_created() -> u64 {
    // SAFETY: the function as it was; it takes no argument.
    let original: extern "system" fn() -> u64 = unsafe { std::mem::transmute(PHASES_CREATE.load(Ordering::Acquire)) };
    let result = original();
    victory_hle::set_world_pipeline_loading(false);
    victory_hle::wait_until_pipelines_made();
    result
}

fn render_phases_create(hooks: &victory_game::hooks::Hooks, base: usize) -> bool {
    let f = &hooks.render_phases_create;
    // SAFETY: the table is for this exact image (its hash), mapped at
    // `base`, and no title code runs yet.
    match unsafe { victory_loader::detour(base + f.rva, f.entry, f.rip_relative, phases_created as *const () as usize, &PHASES_CREATE) } {
        Ok(()) => true,
        Err(e) => {
            tracing::warn!("hook: frame_render_phases_create at title+{:#x} not placed: {e}", f.rva);
            false
        }
    }
}

/// The functions as they were, and the pager's window globals (window A's
/// base, the size, window B's base).
static RELEASE: AtomicUsize = AtomicUsize::new(0);
static RELEASE_MAP: AtomicUsize = AtomicUsize::new(0);
static WINDOW_GLOBALS: [AtomicUsize; 3] = [const { AtomicUsize::new(0) }; 3];

/// The pager's windows as the title's globals hold them now.
fn pager_windows() -> victory_hle::streamed::Windows {
    // SAFETY: the title's globals, eight bytes each, in its mapped image
    // (their addresses were stored before any detour could run).
    let read = |i: usize| unsafe { (WINDOW_GLOBALS[i].load(Ordering::Relaxed) as *const usize).read_volatile() };
    victory_hle::streamed::Windows { cpu: read(0), size: read(1), gpu: read(2) }
}

/// The physical chunks of a resource map: (destination, size) of each.
///
/// # Safety
/// `map` is a resource map the title passed to one of its functions, alive
/// for the call.
unsafe fn physical_chunks(map: *const u8) -> Vec<(usize, usize)> {
    // SAFETY: by the contract, the header and the chunks it counts.
    unsafe {
        let (virtuals, physicals) = (usize::from(map.read()), usize::from(map.add(1).read()));
        (virtuals..virtuals + physicals)
            .map(|i| {
                let chunk = map.add(16 + 24 * i).cast::<u64>();
                (chunk.add(1).read_unaligned() as usize, chunk.add(2).read_unaligned() as usize)
            })
            .collect()
    }
}

/// In place of `xmem_pager_writeback_ranges_if_unaliased_q(map)`: the map's
/// physical chunks are final. (The title's function writes cache lines back
/// on a console whose windows are one, nothing else; it has no result.)
extern "system" fn chunks_placed(map: *const u8) {
    // SAFETY: the map the title passed, alive for this call.
    let chunks = unsafe { physical_chunks(map) };
    victory_hle::streamed::placed(pager_windows(), &chunks);
}

/// In place of `xmem_stream_free_single_chunk_q(address, size,
/// is_physical)`: a physical chunk stops being final, then the function
/// gives it back.
extern "system" fn chunk_released(address: u64, size: u64, is_physical: u64) -> u64 {
    // SAFETY: the function as it was, three arguments.
    let original: extern "system" fn(u64, u64, u64) -> u64 = unsafe { std::mem::transmute(RELEASE.load(Ordering::Acquire)) };
    // A byte, in the low byte of its register.
    if is_physical & 0xff != 0 {
        victory_hle::streamed::released(pager_windows(), address as usize, size as usize);
    }
    original(address, size, is_physical)
}

/// In place of `xmem_resource_map_release_q(manager, map)`: the map's
/// physical chunks that go back other than through the single-chunk free
/// (under 0x801 bytes; all of a map with a page count at +2) stop being
/// final, then the function releases the map.
extern "system" fn map_released(manager: usize, map: *const u8) -> u64 {
    // SAFETY: the function as it was, two arguments.
    let original: extern "system" fn(usize, *const u8) -> u64 = unsafe { std::mem::transmute(RELEASE_MAP.load(Ordering::Acquire)) };
    // SAFETY: the map the title passed, alive for this call.
    let (whole, chunks) = unsafe { (map.add(2).cast::<u16>().read_unaligned() != 0, physical_chunks(map)) };
    let windows = pager_windows();
    for (address, size) in chunks {
        if address != 0 && (whole || size < 0x801) {
            victory_hle::streamed::released(windows, address, size);
        }
    }
    original(manager, map)
}

/// The pager's placement and releases: streamed chunks are final from their
/// placement to their release, so host copies take them once
/// (`victory_gpu` `finals`). The releases go in first: a placement without
/// them would leave ranges final after their release.
fn streamed_final(hooks: &victory_game::hooks::Hooks, base: usize) -> bool {
    let chunks = &hooks.streamed;
    for (slot, rva) in WINDOW_GLOBALS.iter().zip([chunks.window_a, chunks.window_size, chunks.window_b]) {
        slot.store(base + rva, Ordering::Relaxed);
    }
    victory_hle::streamed::window_globals(base + chunks.window_a, base + chunks.window_size, base + chunks.window_b);
    let detours = [
        ("xmem_stream_free_single_chunk_q", &chunks.release, chunk_released as *const () as usize, &RELEASE),
        ("xmem_resource_map_release_q", &chunks.release_map, map_released as *const () as usize, &RELEASE_MAP),
    ];
    for (name, f, hook, original) in detours {
        // SAFETY: the table is for this exact image (its hash), mapped at
        // `base`, and no title code runs yet.
        if let Err(e) = unsafe { victory_loader::detour(base + f.rva, f.entry, f.rip_relative, hook, original) } {
            tracing::warn!("hook: {name} at title+{:#x} not placed: {e}; no streamed chunk is final", f.rva);
            return false;
        }
    }
    let f = &chunks.place;
    // SAFETY: as above; the function is replaced for good (its entry is
    // compared first).
    match unsafe { victory_loader::replace(base + f.rva, f.entry, chunks_placed as *const () as usize) } {
        Ok(()) => true,
        Err(e) => {
            tracing::warn!(
                "hook: xmem_pager_writeback_ranges_if_unaliased_q at title+{:#x} not replaced: {e}; no streamed chunk is final",
                f.rva
            );
            false
        }
    }
}

/// `frame_settings_mgr_apply` and `frame_settings_mgr_update` as they were.
static SETTINGS_APPLY: AtomicUsize = AtomicUsize::new(0);
#[cfg(feature = "diagnostics")]
static SETTINGS_UPDATE: AtomicUsize = AtomicUsize::new(0);
/// `frame_settings_mgr_needs_update` as it was.
static SETTINGS_ASK: AtomicUsize = AtomicUsize::new(0);

/// In place of `frame_settings_mgr_apply(manager, settings, flag)`: the
/// layer's settings go into the block (`victory_hle::settings`), then the
/// function applies it. Every reader of the settings reads them from the
/// block this makes current.
extern "system" fn settings_applied(manager: usize, settings: usize, flag: u32) -> u64 {
    // SAFETY: the title's settings block, 0x6F8 bytes, which it is about to
    // read whole on this thread.
    unsafe { victory_hle::settings::applying(settings as *mut u8) };
    // SAFETY: the function as it was, with its own arguments.
    let original: extern "system" fn(usize, usize, u32) -> u64 =
        unsafe { std::mem::transmute(SETTINGS_APPLY.load(Ordering::Acquire)) };
    original(manager, settings, flag)
}

/// In place of `frame_settings_mgr_update(manager)`, in a diagnostics
/// build: counted (`victory_hle::settings`). The function takes its one
/// argument in rcx and returns in al.
#[cfg(feature = "diagnostics")]
extern "system" fn settings_updated(manager: usize) -> u64 {
    // SAFETY: the title's settings manager.
    unsafe { victory_hle::settings::updating(manager) };
    // SAFETY: the function as it was, with its argument.
    let original: extern "system" fn(usize) -> u64 = unsafe { std::mem::transmute(SETTINGS_UPDATE.load(Ordering::Acquire)) };
    original(manager)
}

/// In place of `frame_settings_mgr_needs_update(manager)`, the condition
/// of the update's node: a change of the layer's settings that takes
/// effect in this run goes to the manager's set first
/// (`victory_hle::settings::asking`), then the condition answers with what
/// the set left pending. One argument in rcx; `al` returned.
extern "system" fn settings_asked(manager: usize) -> u64 {
    // SAFETY: the title's settings manager, at the entry of its update's
    // condition.
    unsafe { victory_hle::settings::asking(manager) };
    // SAFETY: the function as it was, with its argument.
    let original: extern "system" fn(usize) -> u64 = unsafe { std::mem::transmute(SETTINGS_ASK.load(Ordering::Acquire)) };
    original(manager)
}

/// Detours the title's settings apply and its settings manager's update
/// in the image at `base`, if it is a build we have them for: the layer's
/// settings (the settings file and the menu, `victory_hle::settings`,
/// among them the frame-rate cap of `VICTORY_FRAME_RATE`) reach the title
/// at its own points. Call before the title runs, after the settings are
/// loaded.
pub fn settings(blake3_hex: &str, base: usize) {
    let Some(m) = victory_game::hooks::for_build(blake3_hex).map(|h| &h.settings) else {
        tracing::warn!("hook: none for this build (frame_settings_mgr_apply): the title's settings are not changed");
        return;
    };
    let f = &m.apply;
    // SAFETY: the table is for this exact image (its hash), mapped at `base`, and no title
    // code runs yet.
    match unsafe {
        victory_loader::detour(base + f.rva, f.entry, f.rip_relative, settings_applied as *const () as usize, &SETTINGS_APPLY)
    } {
        Ok(()) => tracing::debug!("hook: frame_settings_mgr_apply at title+{:#x} (settings)", f.rva),
        Err(e) => {
            tracing::warn!("settings: frame_settings_mgr_apply at title+{:#x} not placed: {e}; the title's settings are not changed", f.rva);
            return;
        }
    }
    let f = &m.needs_update;
    // SAFETY: as above.
    let live = match unsafe {
        victory_loader::detour(base + f.rva, f.entry, f.rip_relative, settings_asked as *const () as usize, &SETTINGS_ASK)
    } {
        Ok(()) => {
            tracing::debug!("hook: frame_settings_mgr_needs_update at title+{:#x} (settings changed while the title runs)", f.rva);
            true
        }
        Err(e) => {
            tracing::warn!("settings: frame_settings_mgr_needs_update at title+{:#x} not placed: {e}; every change waits for the next start", f.rva);
            false
        }
    };
    #[cfg(feature = "diagnostics")]
    {
        let f = &m.update;
        // SAFETY: as above.
        match unsafe {
            victory_loader::detour(base + f.rva, f.entry, f.rip_relative, settings_updated as *const () as usize, &SETTINGS_UPDATE)
        } {
            Ok(()) => tracing::debug!("hook: frame_settings_mgr_update at title+{:#x} (counted)", f.rva),
            Err(e) => tracing::debug!("settings: frame_settings_mgr_update at title+{:#x} not placed: {e}; its calls are not counted", f.rva),
        }
    }
    victory_hle::settings::hooked(m, live);
}

/// The title's camera selector as it was, the accessor of the object that
/// holds the view mode, and the mode's offset in it
/// (`victory_game::hooks::FirstPerson`).
static FIRST_PERSON_SELECT: AtomicUsize = AtomicUsize::new(0);
static FIRST_PERSON_STATE: AtomicUsize = AtomicUsize::new(0);
static FIRST_PERSON_MODE_AT: AtomicUsize = AtomicUsize::new(0);

/// At the entry of the title's camera selector, on its camera thread: the
/// view mode is held at first person or given back
/// (`victory_hle::firstperson`).
extern "C" fn first_person_selecting() {
    // SAFETY: the title's own accessor, which takes no arguments, called on the camera thread
    // as the title calls it.
    let state = unsafe { std::mem::transmute::<usize, extern "C" fn() -> usize>(FIRST_PERSON_STATE.load(Ordering::Acquire)) }();
    if state != 0 {
        // SAFETY: the live object whose view mode the title's own test reads.
        unsafe { victory_hle::firstperson::selecting((state + FIRST_PERSON_MODE_AT.load(Ordering::Acquire)) as *mut u32) };
    }
}

/// In place of the camera selector, whose arguments are not known: the
/// flags and every register a caller may pass something in are kept over
/// [`first_person_selecting`] (called with its shadow space, the stack on
/// 16 bytes), then the selector as it was runs with them.
#[unsafe(naked)]
extern "C" fn first_person_select() {
    core::arch::naked_asm!(
        "pushfq",
        "push rax",
        "push rcx",
        "push rdx",
        "push r8",
        "push r9",
        "push r10",
        "push r11",
        "sub rsp, 0x88",
        "movups [rsp + 0x20], xmm0",
        "movups [rsp + 0x30], xmm1",
        "movups [rsp + 0x40], xmm2",
        "movups [rsp + 0x50], xmm3",
        "movups [rsp + 0x60], xmm4",
        "movups [rsp + 0x70], xmm5",
        "call {selecting}",
        "movups xmm0, [rsp + 0x20]",
        "movups xmm1, [rsp + 0x30]",
        "movups xmm2, [rsp + 0x40]",
        "movups xmm3, [rsp + 0x50]",
        "movups xmm4, [rsp + 0x60]",
        "movups xmm5, [rsp + 0x70]",
        "add rsp, 0x88",
        "pop r11",
        "pop r10",
        "pop r9",
        "pop r8",
        "pop rdx",
        "pop rcx",
        "pop rax",
        "popfq",
        "jmp qword ptr [rip + {original}]",
        selecting = sym first_person_selecting,
        original = sym FIRST_PERSON_SELECT,
    )
}

/// Detours the title's camera selector in the image at `base`, if it is a
/// build we have it for: the `first_person` option (the settings file, the
/// menu's row, F7) then switches the title's first-person view. Call
/// before the title runs.
pub fn first_person(blake3_hex: &str, base: usize) {
    let Some(p) = victory_game::hooks::for_build(blake3_hex).map(|h| &h.first_person) else {
        tracing::warn!("hook: none for this build (camera selector): the first-person option does nothing");
        return;
    };
    FIRST_PERSON_STATE.store(base + p.view_state, Ordering::Release);
    FIRST_PERSON_MODE_AT.store(p.view_mode_at, Ordering::Release);
    let f = &p.select;
    // SAFETY: the table is for this exact image (its hash), mapped at `base`, and no title
    // code runs yet; the hook keeps the selector's registers and stack.
    match unsafe {
        victory_loader::detour(base + f.rva, f.entry, f.rip_relative, first_person_select as *const () as usize, &FIRST_PERSON_SELECT)
    } {
        Ok(()) => tracing::debug!("hook: the camera selector at title+{:#x} (first-person view, F7 or the menu)", f.rva),
        Err(e) => tracing::warn!("hook: the camera selector at title+{:#x} not placed: {e}; the first-person option does nothing", f.rva),
    }
}

/// `xmem_alloc_wc_256_or_break` and `xmem_free_bvh` as they were.
static BVH_ALLOC: AtomicUsize = AtomicUsize::new(0);
static BVH_FREE: AtomicUsize = AtomicUsize::new(0);

/// In place of `xmem_alloc_wc_256_or_break(size)`: a host buffer's card
/// address (`victory_gpu::bvh::structure_block`), or what the function as it
/// was makes, a block of the write-combined heap.
extern "system" fn bvh_alloc(size: u64) -> u64 {
    victory_hle::bvh::structure_block(size, |size| {
        // SAFETY: the function as it was, which takes the size and returns the address.
        let original: extern "system" fn(u64) -> u64 = unsafe { std::mem::transmute(BVH_ALLOC.load(Ordering::Acquire)) };
        original(size)
    })
}

/// In place of `xmem_free_bvh(memory)`: the layer ends what it holds at the
/// address (`victory_gpu::bvh::structure_freed`), then the function as it
/// was gives the memory back unless it was a buffer of the layer's (0 stands
/// for its result then: its callers read none).
extern "system" fn bvh_freed(memory: u64) -> u64 {
    if !victory_hle::bvh::structure_freed(memory) {
        return 0;
    }
    // SAFETY: the function as it was, which takes the address.
    let original: extern "system" fn(u64) -> u64 = unsafe { std::mem::transmute(BVH_FREE.load(Ordering::Acquire)) };
    original(memory)
}

/// Detours `xmem_alloc_wc_256_or_break` and `xmem_free_bvh`, both or
/// neither (both entries compared first), and gives `victory_gpu::bvh` the
/// structure arena's global. True when both are in place: only then may the
/// builder's imports be hooked (`run.rs` `bvh_builder`). Until they are, the
/// detours run the functions as they were.
pub fn bvh_memory(blake3_hex: &str, base: usize) -> bool {
    let Some(hooks) = victory_game::hooks::for_build(blake3_hex) else {
        tracing::warn!("hook: none for this build (xmem_alloc_wc_256_or_break, xmem_free_bvh)");
        return false;
    };
    let m = &hooks.bvh;
    // SAFETY: the image is mapped at `base`; each entry's bytes are read.
    let differs = [("xmem_alloc_wc_256_or_break", &m.alloc), ("xmem_free_bvh", &m.free)]
        .into_iter()
        .find(|(_, f)| unsafe { std::slice::from_raw_parts((base + f.rva) as *const u8, f.entry.len()) } != f.entry);
    if let Some((name, f)) = differs {
        tracing::warn!("hook: {name} at title+{:#x} is not the code the table names", f.rva);
        return false;
    }
    victory_hle::bvh::arena_at(base + m.arena, Some(base + m.alloc_fail));
    let placed = [
        ("xmem_alloc_wc_256_or_break", &m.alloc, bvh_alloc as *const () as usize, &BVH_ALLOC),
        ("xmem_free_bvh", &m.free, bvh_freed as *const () as usize, &BVH_FREE),
    ];
    for (name, f, hook, original) in placed {
        // SAFETY: the table is for this exact image (its hash), mapped at
        // `base`, and no title code runs yet.
        if let Err(e) = unsafe { victory_loader::detour(base + f.rva, f.entry, f.rip_relative, hook, original) } {
            tracing::warn!("hook: {name} at title+{:#x} not placed: {e}", f.rva);
            return false;
        }
    }
    true
}
