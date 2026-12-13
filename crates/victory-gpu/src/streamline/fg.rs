//! Streamline 2.14.16 DLSS-G and Reflex on Victory's presenting queue.

use std::sync::atomic::{
    AtomicBool, AtomicU64, AtomicUsize,
    Ordering::{Acquire, Relaxed, Release},
};

use windows::Win32::Foundation::{DXGI_STATUS_OCCLUDED, HWND, S_OK};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM,
};
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::UI::WindowsAndMessaging::IsIconic;
use windows::core::{GUID, HRESULT, IUnknown, Interface};

use super::{
    AdapterInfo, Base, CONSTANTS, Constants, DEPTH, Extent, FALSE, FRAME_GENERATION_FEATURES,
    MOTION_VECTORS, OK, RESOURCE_TAG, ResourceTag, Runtime, TRUE, Texture, VIEWPORT, Viewport,
    base, c_void, null, null_mut, resource,
};
use crate::framegen::{Camera, Inputs};

mod capture;

pub(crate) use capture::{
    Copy, Hudless, capture_hud, capture_temporal, consume_hud, hud_stage, seen_target, submit_hud,
};

const HUDLESS_COLOR: u32 = 2;
const UI_COLOR_AND_ALPHA: u32 = 23;
const VALID_UNTIL_PRESENT: u32 = 1;
const DISPLAY_RESOLUTION_MOTION: u32 = 1 << 1;
const JITTERED_MOTION: u32 = 1 << 2;
const RETAIN_WHEN_OFF: u32 = 1 << 3;
const DETECT_FULLSCREEN_MENU: u32 = 1 << 4;
const SIM_START: u32 = 0;
const SIM_END: u32 = 1;
const RENDER_START: u32 = 2;
const RENDER_END: u32 = 3;
const PRESENT_START: u32 = 4;
const PRESENT_END: u32 = 5;
const VIEW: Viewport = Viewport {
    base: VIEWPORT,
    value: 0,
};

const OPTIONS: Base = base(
    0xfac5_f1cb,
    0x2dfd,
    0x4f36,
    [0xa1, 0xe6, 0x3a, 0x9e, 0x86, 0x52, 0x56, 0xc5],
    5,
);
const STATE: Base = base(
    0xcc8a_c8e1,
    0xa179,
    0x44f5,
    [0x97, 0xfa, 0xe7, 0x41, 0x12, 0xf9, 0xbc, 0x61],
    4,
);
const REFLEX_OPTIONS: Base = base(
    0xf03a_f81a,
    0x6d0b,
    0x4902,
    [0xa6, 0x51, 0xc4, 0x96, 0x5e, 0x21, 0x54, 0x34],
    1,
);

#[repr(C)]
struct Options {
    base: Base,
    mode: u32,
    generated: u32,
    flags: u32,
    dynamic_size: [u32; 2],
    back_buffers: u32,
    input_size: [u32; 2],
    color_size: [u32; 2],
    color_format: u32,
    motion_format: u32,
    depth_format: u32,
    hudless_format: u32,
    ui_format: u32,
    error_callback: Option<unsafe extern "C" fn(*const i32)>,
    reserved: u8,
    queue_mode: u32,
    ui_recomposition: u8,
    dynamic_target_fps: f32,
}

#[repr(C)]
struct State {
    base: Base,
    vram: u64,
    status: u32,
    min_dimension: u32,
    presented: u32,
    max_generated: u32,
    reserved: u8,
    vsync_available: u8,
    inputs_fence: *mut c_void,
    inputs_value: u64,
    dynamic_supported: u8,
}

#[repr(C)]
struct ReflexOptions {
    base: Base,
    mode: u32,
    frame_limit_us: u32,
    optimize_markers: bool,
    virtual_key: u16,
    thread: u32,
}

const _: () = assert!(size_of::<Options>() == 120);
const _: () = assert!(std::mem::offset_of!(Options, error_callback) == 96);
const _: () = assert!(size_of::<State>() == 88);
const _: () = assert!(std::mem::offset_of!(State, inputs_fence) == 64);
const _: () = assert!(size_of::<ReflexOptions>() == 48);

type Upgrade = unsafe extern "C" fn(*mut *mut c_void) -> i32;
type SetTag = unsafe extern "C" fn(
    *const c_void,
    *const Viewport,
    *const ResourceTag,
    u32,
    *mut c_void,
) -> i32;
type SetOptions = unsafe extern "C" fn(*const Viewport, *const Options) -> i32;
type GetState = unsafe extern "C" fn(*const Viewport, *mut State, *const Options) -> i32;
type SetReflex = unsafe extern "C" fn(*const ReflexOptions) -> i32;
type Sleep = unsafe extern "C" fn(*const c_void) -> i32;
type Marker = unsafe extern "C" fn(u32, *const c_void) -> i32;

struct Api {
    upgrade: Upgrade,
    tag: SetTag,
    set_options: SetOptions,
    get_state: GetState,
    set_reflex: SetReflex,
    sleep: Sleep,
    marker: Marker,
}

static API: super::OnceLock<Api> = super::OnceLock::new();
struct PresentInterfaces {
    _device: ID3D12Device,
    queue: ID3D12CommandQueue,
}

static PROXY: super::OnceLock<PresentInterfaces> = super::OnceLock::new();
static ENABLED: AtomicBool = AtomicBool::new(false);
static PROXY_PRESENT: AtomicBool = AtomicBool::new(false);
static BEGAN: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];
static ACTIVE: AtomicBool = AtomicBool::new(false);
static VRAM_PAUSED: AtomicBool = AtomicBool::new(false);
static VRAM_WARNING: AtomicBool = AtomicBool::new(false);
static SDK_PRESENTS: AtomicU64 = AtomicU64::new(0);
static RENDERED_WITH_FG: AtomicU64 = AtomicU64::new(0);
static TAGGED: AtomicU64 = AtomicU64::new(0);
static BYPASSED: AtomicU64 = AtomicU64::new(0);
static MISSING_TEMPORAL: AtomicU64 = AtomicU64::new(0);
static MISSING_HUDLESS: AtomicU64 = AtomicU64::new(0);
static MISSING_REFLEX: AtomicU64 = AtomicU64::new(0);
static API_ERROR: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
static WINDOW_CHANGES: AtomicUsize = AtomicUsize::new(0);
static PAUSE_REQUESTED: AtomicBool = AtomicBool::new(false);

pub(super) fn register(runtime: &Runtime, adapter: &AdapterInfo) -> Result<(), String> {
    for (id, name) in FRAME_GENERATION_FEATURES {
        // SAFETY: the selected device's LUID lives for the call.
        let code = unsafe { (runtime.supported)(id, adapter) };
        if code != OK {
            let hint = match code {
                2 => "update the NVIDIA driver",
                3 => "update Windows",
                4 => "enable hardware-accelerated GPU scheduling in Windows and restart",
                _ => "see the Streamline log",
            };
            return Err(format!("{name} is unsupported (result {code}, {hint})"));
        }
    }
    macro_rules! function {
        ($id:expr, $name:expr, $type:ty) => {{
            // SAFETY: the requested SDK C++ function has this x64 ABI.
            unsafe { std::mem::transmute::<*mut c_void, $type>(runtime.function($id, $name)?) }
        }};
    }
    macro_rules! export {
        ($name:expr, $type:ty) => {{
            // SAFETY: the requested SDK export has this x64 ABI.
            unsafe { std::mem::transmute::<*const c_void, $type>(runtime.export($name)?) }
        }};
    }
    let _ = API.set(Api {
        upgrade: export!(c"slUpgradeInterface", Upgrade),
        tag: export!(c"slSetTagForFrame", SetTag),
        set_options: function!(1000, c"slDLSSGSetOptions", SetOptions),
        get_state: function!(1000, c"slDLSSGGetState", GetState),
        set_reflex: function!(3, c"slReflexSetOptions", SetReflex),
        sleep: function!(3, c"slReflexSleep", Sleep),
        marker: function!(4, c"slPCLSetMarker", Marker),
    });
    Ok(())
}

fn upgrade<T: Interface>(api: &Api, base: &T) -> Option<T> {
    let mut ptr = base.as_raw();
    // SAFETY: slUpgradeInterface takes a native interface and returns an owned
    // proxy. The engine keeps its own native reference for non-hooked APIs.
    let code = unsafe { (api.upgrade)(&mut ptr) };
    if code != OK || ptr.is_null() || ptr == base.as_raw() {
        tracing::warn!(code, "Streamline interface upgrade refused");
        return None;
    }
    // SAFETY: the SDK returned a proxy for the same interface with one reference.
    Some(unsafe { T::from_raw(ptr) })
}

/// Create the direct queue through Streamline, exposing its native interface to
/// the engine. Use that same queue for all recorded inputs and the swap chain.
pub(crate) fn direct_queue(
    device: &ID3D12Device,
    desc: &D3D12_COMMAND_QUEUE_DESC,
) -> Option<ID3D12CommandQueue> {
    let api = API.get()?;
    let proxy_device = upgrade(api, device)?;
    // SAFETY: the SDK device proxy and a valid queue descriptor.
    let proxy: ID3D12CommandQueue = unsafe { proxy_device.CreateCommandQueue(desc) }
        .inspect_err(|error| tracing::warn!(%error, "Streamline queue unavailable"))
        .ok()?;
    let native = native_interface(&proxy).or_else(|| {
        tracing::warn!("Streamline could not expose its native direct queue");
        None
    })?;
    let _ = PROXY.set(PresentInterfaces {
        _device: proxy_device,
        queue: proxy,
    });
    ENABLED.store(true, Release);
    Some(native)
}

pub(crate) fn enabled() -> bool {
    ENABLED.load(Acquire)
}

pub(crate) fn capturing() -> bool {
    enabled() && !VRAM_PAUSED.load(Relaxed) && victory_core::live::dlss_frame_generation()
}

pub(crate) fn swap_chain(
    factory: &IDXGIFactory2,
    hwnd: HWND,
    desc: &DXGI_SWAP_CHAIN_DESC1,
) -> Option<(IDXGISwapChain3, Session)> {
    if !enabled() {
        return None;
    }
    let Some(result) = make_chain(factory, hwnd, desc) else {
        ENABLED.store(false, Release);
        tracing::warn!("DLSS Frame Generation could not start; ordinary presentation is active");
        return None;
    };
    victory_core::live::dlss_frame_generation_available(true);
    PROXY_PRESENT.store(true, Release);
    tracing::info!(
        multiplier = result.1.generated + 1,
        "DLSS Frame Generation Streamline swap chain created"
    );
    Some(result)
}

fn make_chain(
    factory: &IDXGIFactory2,
    hwnd: HWND,
    desc: &DXGI_SWAP_CHAIN_DESC1,
) -> Option<(IDXGISwapChain3, Session)> {
    let api = API.get()?;
    let queue = &PROXY.get()?.queue;
    if !supported_format(desc.Format) {
        tracing::warn!(
            format = desc.Format.0,
            "DLSS Frame Generation requires SDR output"
        );
        return None;
    }
    let factory = upgrade(api, factory)?;
    let reflex = ReflexOptions {
        base: REFLEX_OPTIONS,
        mode: 1,
        frame_limit_us: 0,
        optimize_markers: true,
        virtual_key: 0,
        thread: 0,
    };
    // SAFETY: Reflex is available on the selected adapter. This is its only options writer.
    let code = unsafe { (api.set_reflex)(&reflex) };
    if code != OK {
        tracing::warn!(code, "DLSS Frame Generation could not enable Reflex");
        return None;
    }
    // SAFETY: the SDK factory, direct queue and engine window; presentation only uses this proxy.
    let chain = unsafe { factory.CreateSwapChainForHwnd(queue, hwnd, desc, None, None) }
        .and_then(|chain| chain.cast::<IDXGISwapChain3>())
        .inspect_err(|error| tracing::warn!(%error, "Streamline swap chain creation failed"))
        .ok()?;
    if native_interface(&chain).is_none() {
        tracing::warn!("Streamline returned a swap chain without a verifiable proxy");
        return None;
    }
    let state = query(api)?;
    let requested = std::env::var("VICTORY_DLSS_FG_MULTIPLIER")
        .ok()
        .and_then(|value| value.trim().parse::<u32>().ok())
        .unwrap_or(2);
    let generated = crate::fg_projection::generated_frames(requested, state.max_generated);
    tracing::info!(
        requested,
        selected = generated + 1,
        max_generated = state.max_generated,
        min_dimension = state.min_dimension,
        "DLSS Frame Generation adapter capabilities"
    );
    Some((
        chain,
        Session {
            api,
            generated,
            min_dimension: state.min_dimension,
            back_buffers: desc.BufferCount,
            on: false,
            retained_by_sdk: false,
            vram_check: None,
            vram_warning: None,
            failed: false,
            occluded: false,
            history: None,
            retained: None,
            first_generated: false,
        },
    ))
}

fn native_interface<T: Interface>(proxy: &T) -> Option<T> {
    // StreamlineRetrieveBaseInterface only succeeds on an actual proxy and
    // always adds a reference. The SDK's dev forceProxies override can make
    // slGetNativeInterface return the input pointer with no reference.
    const BASE_INTERFACE: GUID = GUID::from_u128(0xadec44e2_61f0_45c3_ad9f_1b37379284ff);
    let mut raw = null_mut();
    // SAFETY: a live COM interface, the SDK's query ID, and room for the answer.
    unsafe { proxy.query(&BASE_INTERFACE, &mut raw) }
        .ok()
        .ok()?;
    if raw.is_null() {
        return None;
    }
    // SAFETY: the successful query returned one owned COM reference.
    unsafe { IUnknown::from_raw(raw) }.cast().ok()
}

pub(crate) fn pause_for_window_change() {
    if PROXY_PRESENT.load(Acquire) {
        PAUSE_REQUESTED.store(true, Release);
        // DXGI can call the window procedure during Present. Try the lock
        // here and let the present thread handle a request made reentrantly.
        crate::host::pause_dlss_for_window_change();
    }
}

pub(crate) fn begin_window_change() {
    WINDOW_CHANGES.fetch_add(1, Release);
    pause_for_window_change();
}

pub(crate) fn end_window_change() {
    WINDOW_CHANGES
        .fetch_update(Acquire, Relaxed, |count| count.checked_sub(1))
        .ok();
}

fn supported_format(format: DXGI_FORMAT) -> bool {
    matches!(
        format,
        DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM
    )
}

// sl::Result::eWarnOutOfVRAM leaves a usable state or applied options.
const WARN_OUT_OF_VRAM: i32 = 39;

fn fg_result_ok(code: i32) -> bool {
    matches!(code, OK | WARN_OUT_OF_VRAM)
}

#[cfg(test)]
#[test]
fn frame_generation_distinguishes_low_vram_from_errors() {
    assert!(fg_result_ok(OK));
    assert!(fg_result_ok(WARN_OUT_OF_VRAM));
    assert!(!fg_result_ok(24)); // sl::Result::eErrorExceptionHandler
    assert!(!fg_result_ok(38)); // sl::Result::eErrorInvalidState
}

fn note_low_vram(code: i32) {
    static WARNED: AtomicBool = AtomicBool::new(false);
    if code == WARN_OUT_OF_VRAM {
        VRAM_WARNING.store(true, Relaxed);
        if !WARNED.swap(true, Relaxed) {
            tracing::warn!("Streamline reports low VRAM for DLSS Frame Generation");
        }
    }
}

fn query(api: &Api) -> Option<State> {
    // SAFETY: zero is valid for all fields; set the structure header before passing it to the SDK.
    let mut state: State = unsafe { std::mem::zeroed() };
    state.base = STATE;
    // SAFETY: query on the present thread with a writable state structure.
    let code = unsafe { (api.get_state)(&VIEW, &mut state, null()) };
    if fg_result_ok(code) {
        note_low_vram(code);
        Some(state)
    } else {
        tracing::warn!(code, "DLSS Frame Generation state query failed");
        None
    }
}

fn token(frame: u64) -> Option<*mut c_void> {
    if frame == 0 {
        return None;
    }
    let runtime = super::RUNTIME.get()?;
    // Super Resolution uses even indices. FG uses one odd index for all of a
    // frame's Reflex markers, constants and tags.
    let index = (frame as u32).wrapping_mul(2) | 1;
    let mut token = null_mut();
    // SAFETY: explicit frame ID and room for the SDK's borrowed token.
    let code = unsafe { (runtime.new_frame)(&mut token, &index) };
    (code == OK && !token.is_null()).then_some(token)
}

/// Called from the title's origin wait, before the next simulation and input sample.
pub(crate) fn begin_frame(frame: u64) {
    if !PROXY_PRESENT.load(Acquire) {
        return;
    }
    if let (Some(api), Some(token)) = (API.get(), token(frame)) {
        // SAFETY: Reflex was enabled before publishing the swap chain.
        let result = unsafe { (api.sleep)(token) };
        if result != OK {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| tracing::warn!(result, "DLSS Frame Generation Reflex sleep failed"));
        } else if mark(api, token, SIM_START) {
            BEGAN[frame as usize % BEGAN.len()].store(frame, Release);
        }
    }
}

/// Use the title's plane token to match the exact origin wait, including
/// when thin recording or the submission lane runs ahead of Present.
pub(crate) fn simulation_ended(frame: u64) -> u64 {
    if frame != 0
        && PROXY_PRESENT.load(Acquire)
        && BEGAN[frame as usize % BEGAN.len()]
            .compare_exchange(frame, 0, Acquire, Relaxed)
            .is_ok()
        && let (Some(api), Some(token)) = (API.get(), token(frame))
        && mark(api, token, SIM_END)
    {
        return frame;
    }
    0
}

fn mark(api: &Api, token: *const c_void, marker: u32) -> bool {
    // SAFETY: an SDK token and a PCL marker of that frame.
    let result = unsafe { (api.marker)(marker, token) };
    if result != OK {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            tracing::warn!(
                result,
                marker,
                "DLSS Frame Generation latency marker refused"
            )
        });
    }
    result == OK
}

type History = ([u32; 2], [u32; 2], bool, u32, u32);

pub(crate) struct Session {
    api: &'static Api,
    generated: u32,
    min_dimension: u32,
    back_buffers: u32,
    on: bool,
    retained_by_sdk: bool,
    vram_check: Option<std::time::Instant>,
    vram_warning: Option<std::time::Instant>,
    failed: bool,
    occluded: bool,
    history: Option<History>,
    // The following frame's synchronous copy submission fences the same
    // queue, which Streamline blocks until its processing has finished.
    retained: Option<(Inputs, Hudless)>,
    first_generated: bool,
}

impl Session {
    fn configure(&mut self, enabled: bool, size: [u32; 2], format: DXGI_FORMAT) -> bool {
        let release = VRAM_PAUSED.load(Relaxed);
        if self.on == enabled && (!release || !self.retained_by_sdk) {
            return true;
        }
        // SAFETY: zero initializes the SDK's optional numeric fields and null callback.
        let mut options: Options = unsafe { std::mem::zeroed() };
        options.base = OPTIONS;
        options.mode = u32::from(enabled);
        options.generated = self.generated;
        options.flags = DETECT_FULLSCREEN_MENU;
        if !release {
            options.flags |= RETAIN_WHEN_OFF;
        }
        options.back_buffers = self.back_buffers;
        options.color_size = size;
        options.color_format = format.0 as u32;
        options.reserved = 2; // sl::Boolean::eInvalid
        options.error_callback = Some(present_error);
        // SAFETY: a valid options structure, serialized by the presenter lock.
        let result = unsafe { (self.api.set_options)(&VIEW, &options) };
        if !fg_result_ok(result) {
            tracing::warn!(result, enabled, "DLSS Frame Generation mode change refused");
            return false;
        }
        note_low_vram(result);
        self.on = enabled;
        self.retained_by_sdk = !release;
        ACTIVE.store(enabled, Relaxed);
        true
    }

    pub(crate) fn needs_native(&self) -> bool {
        self.failed
    }

    pub(crate) fn fail(&mut self) {
        self.failed = true;
        victory_core::live::dlss_frame_generation_available(false);
        ENABLED.store(false, Release);
        PROXY_PRESENT.store(false, Release);
        ACTIVE.store(false, Relaxed);
    }

    pub(crate) fn pause(&mut self, size: [u32; 2], format: DXGI_FORMAT) -> bool {
        self.history = None;
        self.configure(false, size, format)
    }

    pub(crate) fn render_start(&self, frame: u64) {
        if let Some(token) = token(frame) {
            mark(self.api, token, RENDER_START);
        }
    }

    fn vram_paused(&mut self) -> bool {
        let paused = VRAM_PAUSED.load(Relaxed);
        if VRAM_WARNING.swap(false, Relaxed) {
            self.vram_warning = Some(std::time::Instant::now());
            VRAM_PAUSED.store(true, Relaxed);
            if !paused {
                tracing::warn!("DLSS Frame Generation paused after a Streamline VRAM warning");
            }
            return true;
        }
        if self.vram_warning.is_some_and(|last| last.elapsed().as_secs() < 2) {
            return true;
        }
        // Without DXGI readings, an SDK warning still pauses FG briefly.
        let was_warned = self.vram_warning.take().is_some();
        if was_warned {
            self.vram_check = None;
        }
        if self.vram_check.is_some_and(|last| last.elapsed().as_millis() < 250) {
            return paused;
        }
        self.vram_check = Some(std::time::Instant::now());
        let budget = crate::host::made_host().and_then(|host| host.local_video_memory());
        let next = if let Some((budget, used)) = budget {
            crate::fg_projection::pause_for_video_memory(paused, budget, used)
        } else {
            paused && !was_warned
        };
        if next != paused {
            VRAM_PAUSED.store(next, Relaxed);
            tracing::info!(
                budget_mib = ?budget.map(|(budget, _)| budget >> 20),
                used_mib = ?budget.map(|(_, used)| used >> 20),
                paused = next,
                "DLSS Frame Generation video-memory protection"
            );
        }
        next
    }

    /// The copy list was submitted and its fence passed. Only enable FG for
    /// the current frame's complete, immutable snapshots.
    pub(crate) fn before_present(
        &mut self,
        frame: u64,
        hwnd: HWND,
        size: [u32; 2],
        format: DXGI_FORMAT,
        inputs: Option<Inputs>,
        hudless: Option<Hudless>,
    ) -> bool {
        self.retained = None;
        let vram_paused = self.vram_paused();
        let token = token(frame);
        if token.is_none() {
            MISSING_REFLEX.fetch_add(1, Relaxed);
        }
        if let Some(token) = token {
            mark(self.api, token, RENDER_END);
        }
        if inputs.as_ref().is_none_or(|i| i.dlss_generation.is_none()) {
            MISSING_TEMPORAL.fetch_add(1, Relaxed);
        }
        if hudless.is_none() {
            MISSING_HUDLESS.fetch_add(1, Relaxed);
        }
        let window_changing =
            PAUSE_REQUESTED.swap(false, Acquire) || WINDOW_CHANGES.load(Acquire) != 0;
        let snapshots = inputs.zip(hudless).filter(|(inputs, hud)| {
            !self.failed && !self.occluded && !window_changing && !vram_paused
                && victory_core::live::dlss_frame_generation()
                && !victory_core::live::menu_open()
                // SAFETY: the live engine window.
                && !unsafe { IsIconic(hwnd) }.as_bool()
                && size.into_iter().all(|n| n >= self.min_dimension.max(1))
                && supported_format(format)
                && inputs.camera.valid(size)
                && inputs.dlss_generation.is_some()
                && hud.matches(size, format)
        });
        let mut tagged = false;
        if let Some(token) = token {
            if let Some((inputs, hud)) = snapshots {
                let camera = inputs.camera;
                let key = (
                    camera.render,
                    camera.output,
                    camera.dlss,
                    camera.settings_generation,
                    camera.flags,
                );
                let constants = constants(camera, self.history != Some(key));
                if let Some(constants) = constants
                    && self.tag(token, size, &inputs, &hud, &constants)
                {
                    self.history = Some(key);
                    self.retained = Some((inputs, hud));
                    tagged = true;
                }
            }
            if !tagged {
                self.history = None;
                let tags = [DEPTH, MOTION_VECTORS, HUDLESS_COLOR, UI_COLOR_AND_ALPHA]
                    .map(|kind| make_tag(null_mut(), kind, size));
                // SAFETY: the SDK's null tags invalidate stale inputs, no GPU work is recorded.
                unsafe {
                    (self.api.tag)(token, &VIEW, tags.as_ptr(), tags.len() as u32, null_mut())
                };
            }
        } else {
            self.history = None;
        }
        if tagged {
            TAGGED.fetch_add(1, Relaxed);
        } else {
            BYPASSED.fetch_add(1, Relaxed);
        }
        if !self.configure(tagged, size, format) {
            self.fail();
            // A warning or error may have been returned after the SDK changed
            // state. Issue an explicit off request before presenting again.
            self.on = true;
            if !self.pause(size, format) {
                return false;
            }
        }
        if let Some(token) = token {
            mark(self.api, token, PRESENT_START);
        }
        true
    }

    fn tag(
        &self,
        token: *const c_void,
        size: [u32; 2],
        inputs: &Inputs,
        hud: &Hudless,
        constants: &Constants,
    ) -> bool {
        let Some(runtime) = super::RUNTIME.get() else {
            return false;
        };
        let Some(temporal) = inputs.dlss_generation.as_ref() else {
            return false;
        };
        let motion = motion_extent(inputs.camera);
        let describe = |texture| {
            resource(&Texture {
                resource: texture,
                state: D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE.0 as u32,
            })
        };
        let mut resources = [
            &temporal[0].texture,
            &temporal[1].texture,
            &hud.image.texture,
        ]
        .map(describe);
        let mut ui = hud.ui.as_ref().map(|copy| describe(&copy.texture));
        // SAFETY: constants come from the same temporal dispatch as the live textures.
        let code = unsafe { (runtime.set_constants)(constants, token, &VIEW) };
        if code != OK {
            tracing::warn!(code, "DLSS Frame Generation constants refused");
            return false;
        }
        let [depth, vectors, scene] = &mut resources;
        let tags = [
            make_tag(depth, DEPTH, inputs.camera.render),
            make_tag(vectors, MOTION_VECTORS, motion),
            make_tag(scene, HUDLESS_COLOR, size),
            make_tag(
                ui.as_mut().map_or(null_mut(), std::ptr::from_mut),
                UI_COLOR_AND_ALPHA,
                size,
            ),
        ];
        // SAFETY: the immutable textures and their known states stay valid through SDK processing;
        // VALID_UNTIL_PRESENT requires no command list for these tags.
        let code =
            unsafe { (self.api.tag)(token, &VIEW, tags.as_ptr(), tags.len() as u32, null_mut()) };
        if code != OK {
            tracing::warn!(code, "DLSS Frame Generation input tags refused");
        }
        code == OK
    }

    pub(crate) fn after_present(
        &mut self,
        frame: u64,
        status: HRESULT,
        size: [u32; 2],
        format: DXGI_FORMAT,
    ) -> u32 {
        if let Some(token) = token(frame) {
            mark(self.api, token, PRESENT_END);
        }
        self.occluded = status == DXGI_STATUS_OCCLUDED;
        if !self.on {
            return u32::from(status == S_OK);
        }
        if self.occluded {
            self.pause(size, format);
            return 0;
        }
        let api_error = API_ERROR.swap(0, Relaxed);
        match (status == S_OK && api_error == 0)
            .then(|| query(self.api))
            .flatten()
        {
            Some(state) if state.status == 0 => {
                SDK_PRESENTS.fetch_add(u64::from(state.presented), Relaxed);
                RENDERED_WITH_FG.fetch_add(1, Relaxed);
                if state.presented > 1 && !self.first_generated {
                    self.first_generated = true;
                    tracing::info!(
                        presented = state.presented,
                        "DLSS Frame Generation reported its first generated frames"
                    );
                }
                return state.presented;
            }
            Some(state) => tracing::warn!(
                status = state.status,
                "DLSS Frame Generation runtime status failed"
            ),
            None => tracing::warn!(
                ?status,
                api_error,
                "DLSS Frame Generation present or status query failed"
            ),
        }
        self.fail();
        self.pause(size, format);
        u32::from(status == S_OK)
    }
}

unsafe extern "C" fn present_error(error: *const i32) {
    // SAFETY: the SDK's callback passes a pointer to an HRESULT for the call.
    if let Some(error) = unsafe { error.as_ref() } {
        API_ERROR.store(*error, Relaxed);
    }
}

pub(crate) fn report() {
    if PROXY_PRESENT.load(Acquire) {
        tracing::info!(
            active = ACTIVE.load(Relaxed),
            tagged = TAGGED.swap(0, Relaxed),
            bypassed = BYPASSED.swap(0, Relaxed),
            missing_temporal = MISSING_TEMPORAL.swap(0, Relaxed),
            missing_hudless = MISSING_HUDLESS.swap(0, Relaxed),
            missing_reflex = MISSING_REFLEX.swap(0, Relaxed),
            rendered_with_fg = RENDERED_WITH_FG.swap(0, Relaxed),
            streamline_presents = SDK_PRESENTS.swap(0, Relaxed),
            "DLSS Frame Generation interval"
        );
    }
}

fn make_tag(res: *mut super::Resource, kind: u32, size: [u32; 2]) -> ResourceTag {
    ResourceTag {
        base: RESOURCE_TAG,
        resource: res,
        kind,
        lifecycle: VALID_UNTIL_PRESENT,
        extent: Extent {
            top: 0,
            left: 0,
            width: size[0],
            height: size[1],
        },
    }
}

fn motion_extent(camera: Camera) -> [u32; 2] {
    if camera.flags & DISPLAY_RESOLUTION_MOTION != 0 {
        camera.output
    } else {
        camera.render
    }
}

fn constants(camera: Camera, reset: bool) -> Option<Constants> {
    let projection = crate::fg_projection::perspective(
        camera.near,
        camera.far,
        camera.fov,
        camera.render,
        camera.flags,
    )?;
    let motion = motion_extent(camera);
    let sign = if camera.dlss && victory_core::live::jitter_flipped() {
        -1.0
    } else {
        1.0
    };
    let identity = crate::fg_projection::IDENTITY;
    Some(Constants {
        base: CONSTANTS,
        camera_view_to_clip: projection.forward,
        clip_to_camera_view: projection.inverse,
        clip_to_lens_clip: identity,
        // Dense title motion vectors already include camera displacement.
        clip_to_prev_clip: identity,
        prev_clip_to_clip: identity,
        jitter_offset: camera.jitter.map(|v| v * sign),
        mvec_scale: [0, 1].map(|i| camera.motion_scale[i] / motion[i] as f32),
        camera_pinhole_offset: [0.0; 2],
        camera_pos: [0.0; 3],
        camera_up: [0.0, 1.0, 0.0],
        camera_right: [1.0, 0.0, 0.0],
        camera_fwd: [0.0, 0.0, 1.0],
        camera_near: projection.near,
        camera_far: projection.far,
        camera_fov: camera.fov,
        camera_aspect_ratio: projection.aspect,
        motion_vectors_invalid_value: f32::MAX,
        depth_inverted: u8::from(camera.flags & crate::framegen_depth::INVERTED != 0),
        camera_motion_included: TRUE,
        motion_vectors_3d: FALSE,
        reset: u8::from(camera.reset || reset),
        orthographic_projection: FALSE,
        motion_vectors_dilated: FALSE,
        motion_vectors_jittered: u8::from(camera.flags & JITTERED_MOTION != 0),
        min_relative_linear_depth_object_separation: 40.0,
    })
}
