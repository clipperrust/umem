//! NVIDIA DLSS (Super Resolution) for the title's temporal upscaling,
//! through NVIDIA's Streamline SDK (MIT), loaded from a folder the user
//! names (`VICTORY_DLSS_DIR`: `sl.interposer.dll`, `sl.common.dll`,
//! `sl.dlss.dll` and `nvngx_dlss.dll` of a Streamline release; nothing of it
//! is in this repository). Off without it.
//!
//! The title asks FidelityFX to upscale (the FidelityFX hook): its colour,
//! depth, motion vectors and output, the jitter, the motion-vector scale,
//! the sizes, reset and its flags (HDR, inverted depth, auto exposure). With
//! DLSS chosen in the in-game menu (`victory_core::live`) those same inputs
//! go to DLSS instead of FSR, on the same host command list, and the output
//! is the same texture. Switching between the two restarts the history.
//!
//! The structures below are Streamline's (`sl_core_types.h`, `sl_consts.h`,
//! `sl_dlss.h`, SDK 2.14), laid out as the C++ compiler lays them out: each
//! begins with `sl::BaseStructure` (next, a 16-byte type id, a version), and
//! a C++ reference is a pointer in the Windows x64 ABI. Streamline is used
//! with manual hooking. Super Resolution records on native lists. Frame
//! Generation uses a Streamline proxy for the engine's own swap chain.
#![allow(non_snake_case)]

use std::ffi::{CStr, c_char, c_void};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::{ID3D12Device, ID3D12GraphicsCommandList, ID3D12Resource};

pub(crate) mod fg;
use windows::core::Interface;

#[repr(C)]
#[derive(Clone, Copy)]
struct StructType {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Base {
    next: *mut Base,
    kind: StructType,
    version: usize,
}

const fn base(data1: u32, data2: u16, data3: u16, data4: [u8; 8], version: usize) -> Base {
    Base { next: null_mut(), kind: StructType { data1, data2, data3, data4 }, version }
}

const PREFERENCES: Base = base(0x1ca1_0965, 0xbf8e, 0x432b, [0x8d, 0xa1, 0x67, 0x16, 0xd8, 0x79, 0xfb, 0x14], 1);
const RESOURCE: Base = base(0x3a9d_70cf, 0x2418, 0x4b72, [0x83, 0x91, 0x13, 0xf8, 0x72, 0x1c, 0x72, 0x61], 1);
const RESOURCE_TAG: Base = base(0x4c6a_5aad, 0xb445, 0x496c, [0x87, 0xff, 0x1a, 0xf3, 0x84, 0x5b, 0xe6, 0x53], 1);
const CONSTANTS: Base = base(0xdcd3_5ad7, 0x4e4a, 0x4bad, [0xa9, 0x0c, 0xe0, 0xc4, 0x9e, 0xb2, 0x3a, 0xfe], 2);
const VIEWPORT: Base = base(0x171b_6435, 0x9b3c, 0x4fc8, [0x99, 0x94, 0xfb, 0xe5, 0x25, 0x69, 0xaa, 0xa4], 1);
const DLSS_OPTIONS: Base = base(0x6ac8_26e4, 0x4c61, 0x4101, [0xa9, 0x2d, 0x63, 0x8d, 0x42, 0x10, 0x57, 0xb8], 3);
const DLSS_OPTIMAL: Base = base(0xef1d_0957, 0xfd58, 0x4df7, [0xb5, 0x04, 0x8b, 0x69, 0xd8, 0xaa, 0x6b, 0x76], 1);
const ADAPTER_INFO: Base = base(0x0677_315f, 0xa746, 0x4492, [0x9f, 0x42, 0xcb, 0x61, 0x42, 0xc9, 0xc3, 0xd4], 1);

/// `sl::kSDKVersion` of the headers these structures are from (2.14.16).
const SDK_VERSION: u64 = (2 << 48) | (14 << 32) | (16 << 16) | 0xfedc;
const FEATURE_DLSS: u32 = 0;
const FRAME_GENERATION_FEATURES: [(u32, &str); 3] =
    [(1000, "DLSS Frame Generation"), (3, "Reflex"), (4, "PC Latency")];
const FRAME_GENERATION_DLLS: [&str; 4] =
    ["sl.dlss_g.dll", "nvngx_dlssg.dll", "sl.reflex.dll", "sl.pcl.dll"];
const OK: i32 = 0;

// PreferenceFlags.
const DISABLE_CL_STATE_TRACKING: u64 = 1 << 0;
const DISABLE_DEBUG_TEXT: u64 = 1 << 1;
const USE_MANUAL_HOOKING: u64 = 1 << 2;
const USE_FRAME_BASED_RESOURCE_TAGGING: u64 = 1 << 7;

// Buffer types.
const DEPTH: u32 = 0;
const MOTION_VECTORS: u32 = 1;
const SCALING_INPUT_COLOR: u32 = 3;
const SCALING_OUTPUT_COLOR: u32 = 4;
const EXPOSURE: u32 = 13;
/// `ResourceLifecycle::eValidUntilEvaluate`.
const VALID_UNTIL_EVALUATE: u32 = 2;

// Boolean.
const FALSE: u8 = 0;
const TRUE: u8 = 1;

#[repr(C)]
struct Preferences {
    base: Base,
    show_console: bool,
    log_level: u32,
    paths_to_plugins: *const *const u16,
    num_paths_to_plugins: u32,
    path_to_logs_and_data: *const u16,
    allocate_callback: *const c_void,
    release_callback: *const c_void,
    log_message_callback: Option<extern "C" fn(u32, *const c_char)>,
    flags: u64,
    features_to_load: *const u32,
    num_features_to_load: u32,
    application_id: u32,
    engine: u32,
    engine_version: *const c_char,
    project_id: *const c_char,
    render_api: u32,
}

#[repr(C)]
struct Resource {
    base: Base,
    kind: u8,
    native: *mut c_void,
    memory: *mut c_void,
    view: *mut c_void,
    state: u32,
    width: u32,
    height: u32,
    native_format: u32,
    mip_levels: u32,
    array_layers: u32,
    gpu_virtual_address: u64,
    flags: u32,
    usage: u32,
    internal_flags: u16,
    reserved: u16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Extent {
    top: u32,
    left: u32,
    width: u32,
    height: u32,
}

#[repr(C)]
struct ResourceTag {
    base: Base,
    resource: *mut Resource,
    kind: u32,
    lifecycle: u32,
    extent: Extent,
}

#[repr(C)]
struct Viewport {
    base: Base,
    value: u32,
}

#[repr(C)]
struct Constants {
    base: Base,
    camera_view_to_clip: [[f32; 4]; 4],
    clip_to_camera_view: [[f32; 4]; 4],
    clip_to_lens_clip: [[f32; 4]; 4],
    clip_to_prev_clip: [[f32; 4]; 4],
    prev_clip_to_clip: [[f32; 4]; 4],
    jitter_offset: [f32; 2],
    mvec_scale: [f32; 2],
    camera_pinhole_offset: [f32; 2],
    camera_pos: [f32; 3],
    camera_up: [f32; 3],
    camera_right: [f32; 3],
    camera_fwd: [f32; 3],
    camera_near: f32,
    camera_far: f32,
    camera_fov: f32,
    camera_aspect_ratio: f32,
    motion_vectors_invalid_value: f32,
    depth_inverted: u8,
    camera_motion_included: u8,
    motion_vectors_3d: u8,
    reset: u8,
    orthographic_projection: u8,
    motion_vectors_dilated: u8,
    motion_vectors_jittered: u8,
    min_relative_linear_depth_object_separation: f32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DlssOptions {
    base: Base,
    mode: u32,
    output_width: u32,
    output_height: u32,
    sharpness: f32,
    pre_exposure: f32,
    exposure_scale: f32,
    color_buffers_hdr: u8,
    indicator_invert_axis_x: u8,
    indicator_invert_axis_y: u8,
    dlaa_preset: u32,
    quality_preset: u32,
    balanced_preset: u32,
    performance_preset: u32,
    ultra_performance_preset: u32,
    ultra_quality_preset: u32,
    use_auto_exposure: u8,
    alpha_upscaling_enabled: u8,
}

#[repr(C)]
#[derive(Default)]
struct DlssOptimal {
    optimal_render_width: u32,
    optimal_render_height: u32,
    optimal_sharpness: f32,
    render_width_min: u32,
    render_height_min: u32,
    render_width_max: u32,
    render_height_max: u32,
}

#[repr(C)]
struct DlssOptimalSettings {
    base: Base,
    s: DlssOptimal,
}

#[repr(C)]
struct AdapterInfo {
    base: Base,
    device_luid: *const u8,
    device_luid_size: u32,
    vk_physical_device: *mut c_void,
}

// The layouts, as the headers' C++ structures have them.
const _: () = assert!(size_of::<Base>() == 32);
const _: () = assert!(size_of::<Preferences>() == 144);
const _: () = assert!(std::mem::offset_of!(Preferences, flags) == 88);
const _: () = assert!(std::mem::offset_of!(Preferences, render_api) == 136);
const _: () = assert!(size_of::<Resource>() == 112);
const _: () = assert!(std::mem::offset_of!(Resource, native) == 40);
const _: () = assert!(std::mem::offset_of!(Resource, gpu_virtual_address) == 88);
const _: () = assert!(size_of::<ResourceTag>() == 64);
const _: () = assert!(size_of::<Viewport>() == 40);
const _: () = assert!(std::mem::offset_of!(Constants, jitter_offset) == 352);
const _: () = assert!(std::mem::offset_of!(Constants, depth_inverted) == 444);
const _: () = assert!(size_of::<Constants>() == 456);
const _: () = assert!(std::mem::offset_of!(DlssOptions, dlaa_preset) == 60);
const _: () = assert!(size_of::<DlssOptions>() == 88);
const _: () = assert!(size_of::<AdapterInfo>() == 56);

type Init = unsafe extern "C" fn(*const Preferences, u64) -> i32;
type IsFeatureSupported = unsafe extern "C" fn(u32, *const AdapterInfo) -> i32;
type SetD3DDevice = unsafe extern "C" fn(*mut c_void) -> i32;
type GetFeatureFunction = unsafe extern "C" fn(u32, *const c_char, *mut *mut c_void) -> i32;
type GetNewFrameToken = unsafe extern "C" fn(*mut *mut c_void, *const u32) -> i32;
type SetConstants = unsafe extern "C" fn(*const Constants, *const c_void, *const Viewport) -> i32;
type EvaluateFeature = unsafe extern "C" fn(u32, *const c_void, *const *const Base, u32, *mut c_void) -> i32;
type DlssSetOptions = unsafe extern "C" fn(*const Viewport, *const DlssOptions) -> i32;
type DlssGetOptimalSettings = unsafe extern "C" fn(*const DlssOptions, *mut DlssOptimalSettings) -> i32;


struct Runtime {
    module: usize,
    supported: IsFeatureSupported,
    set_device: SetD3DDevice,
    feature_function: GetFeatureFunction,
    new_frame: GetNewFrameToken,
    set_constants: SetConstants,
    evaluate: EvaluateFeature,
    frame_generation: bool,
}

impl Runtime {
    fn export(&self, name: &CStr) -> Result<*const c_void, String> {
        find(self.module as _, name)
    }

    fn function(&self, feature: u32, name: &CStr) -> Result<*mut c_void, String> {
        let mut ptr = null_mut();
        // SAFETY: initialized Streamline, a NUL-terminated function name and room for the result.
        let code = unsafe { (self.feature_function)(feature, name.as_ptr(), &mut ptr) };
        if code == OK && !ptr.is_null() {
            Ok(ptr)
        } else {
            Err(format!("no {} (result {code})", name.to_string_lossy()))
        }
    }
}

static RUNTIME: OnceLock<Runtime> = OnceLock::new();

struct Streamline {
    new_frame: GetNewFrameToken,
    set_constants: SetConstants,
    evaluate: EvaluateFeature,
    set_options: DlssSetOptions,
    optimal: DlssGetOptimalSettings,
}

static SL: OnceLock<Streamline> = OnceLock::new();

const DLL: &str = "sl.interposer.dll";
/// Streamline's project id for a title that has none from NVIDIA (any
/// GUID; NGX keeps its data apart by it).
const PROJECT_ID: &CStr = c"8b1f4e2a-6c3d-4f7a-9e0b-5d2c1a7f3e64";

extern "C" fn log_message(kind: u32, message: *const c_char) {
    if message.is_null() {
        return;
    }
    // SAFETY: Streamline passes a NUL-terminated message.
    let text = unsafe { CStr::from_ptr(message) }.to_string_lossy();
    let text = text.trim_end();
    match kind {
        2 => tracing::warn!("streamline: {text}"),
        1 => tracing::info!("streamline: {text}"),
        _ => tracing::debug!("streamline: {text}"),
    }
}

/// Loads Streamline from `dir` and readies DLSS on the host GPU. Called at
/// start, before the host device is made; what happens is said to the
/// in-game menu (`victory_core::live::dlss_state`).
pub fn use_streamline_dir(dir: &Path) {
    match load(dir) {
        Ok(runtime) => {
            if RUNTIME.set(runtime).is_ok() && crate::external::host_device().is_none() {
                report_dlss(Err("there is no host GPU".into()));
            }
        }
        Err(error) => report_dlss(Err(error)),
    }
}

fn report_dlss(state: Result<(), String>) {
    match &state {
        Ok(()) => tracing::info!("DLSS Super Resolution ready (Streamline)"),
        Err(why) => tracing::warn!(why, "DLSS Super Resolution unavailable; using FSR"),
    }
    victory_core::live::dlss_state(state);
}

fn find(module: windows_sys::Win32::Foundation::HMODULE, name: &CStr) -> Result<*const c_void, String> {
    // SAFETY: the library is resident and the name is NUL-terminated.
    unsafe { windows_sys::Win32::System::LibraryLoader::GetProcAddress(module, name.as_ptr().cast()) }
        .map(|f| f as *const c_void)
        .ok_or_else(|| format!("{DLL} has no {}", name.to_string_lossy()))
}

fn load(dir: &Path) -> Result<Runtime, String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::LibraryLoader::{
        LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
    };
    let dir = std::path::absolute(dir).map_err(|e| e.to_string())?;
    let path = dir.join(DLL);
    if !path.is_file() {
        return Err(format!("no {DLL} in {}", dir.display()));
    }
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: a NUL-terminated path; its own folder and System32 only.
    let module = unsafe {
        LoadLibraryExW(wide.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32)
    };
    if module.is_null() {
        return Err(format!("{DLL} did not load ({})", std::io::Error::last_os_error()));
    }
    let find = |name: &CStr| find(module, name);
    // SAFETY: Streamline's exports, with the headers' signatures.
    let (init, supported, set_device, feature_function, new_frame, set_constants, evaluate) = unsafe {
        (
            std::mem::transmute::<*const c_void, Init>(find(c"slInit")?),
            std::mem::transmute::<*const c_void, IsFeatureSupported>(find(c"slIsFeatureSupported")?),
            std::mem::transmute::<*const c_void, SetD3DDevice>(find(c"slSetD3DDevice")?),
            std::mem::transmute::<*const c_void, GetFeatureFunction>(find(c"slGetFeatureFunction")?),
            std::mem::transmute::<*const c_void, GetNewFrameToken>(find(c"slGetNewFrameToken")?),
            std::mem::transmute::<*const c_void, SetConstants>(find(c"slSetConstants")?),
            std::mem::transmute::<*const c_void, EvaluateFeature>(find(c"slEvaluateFeature")?),
        )
    };
    let plugins: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let paths = [plugins.as_ptr()];
    let fg_requested = std::env::var("VICTORY_FRAMEGEN").as_deref() == Ok("dlss");
    let missing: Vec<_> = FRAME_GENERATION_DLLS
        .into_iter()
        .filter(|file| fg_requested && !dir.join(file).is_file())
        .collect();
    let frame_generation = fg_requested && missing.is_empty();
    if !missing.is_empty() {
        tracing::warn!(?missing, "DLSS Frame Generation requires the full NVIDIA runtime");
    }
    let mut features = vec![FEATURE_DLSS];
    if frame_generation {
        features.extend(FRAME_GENERATION_FEATURES.map(|(id, _)| id));
    }
    let preferences = Preferences {
        base: PREFERENCES,
        show_console: false,
        log_level: 1,
        paths_to_plugins: paths.as_ptr(),
        num_paths_to_plugins: 1,
        path_to_logs_and_data: null(),
        allocate_callback: null(),
        release_callback: null(),
        log_message_callback: Some(log_message),
        // No downloads of newer plugins (eAllowOTA off), nothing hooked.
        flags: DISABLE_CL_STATE_TRACKING | DISABLE_DEBUG_TEXT | USE_MANUAL_HOOKING
            | if frame_generation { USE_FRAME_BASED_RESOURCE_TAGGING } else { 0 },
        features_to_load: features.as_ptr(),
        num_features_to_load: features.len() as u32,
        application_id: 0,
        engine: 0,
        engine_version: c"1.0".as_ptr(),
        project_id: PROJECT_ID.as_ptr(),
        render_api: 1,
    };
    // SAFETY: preferences that live for the call (Streamline copies them).
    let code = unsafe { init(&preferences, SDK_VERSION) };
    if code != OK {
        return Err(format!("slInit refused (result {code}): a Streamline 2.x release is wanted"));
    }
    Ok(Runtime {
        module: module as usize, supported, set_device, feature_function, new_frame, set_constants, evaluate, frame_generation,
    })
}

/// Called once, before the host creates its direct queue.
pub(crate) fn register_device(device: &ID3D12Device) {
    let Some(runtime) = RUNTIME.get() else { return };
    // SAFETY: the native device outlives the SDK's work.
    let code = unsafe { (runtime.set_device)(device.as_raw()) };
    if code != OK {
        report_dlss(Err(format!("slSetD3DDevice refused (result {code})")));
        return;
    }
    // SAFETY: a plain device query. A Windows LUID is two consecutive 32-bit words.
    let luid = unsafe { device.GetAdapterLuid() };
    let luid_bytes: [u8; 8] = unsafe { std::mem::transmute(luid) };
    let adapter = AdapterInfo {
        base: ADAPTER_INFO, device_luid: luid_bytes.as_ptr(), device_luid_size: 8, vk_physical_device: null_mut(),
    };
    if runtime.frame_generation && let Err(why) = fg::register(runtime, &adapter) {
        tracing::warn!(%why, "DLSS Frame Generation unavailable; ordinary presentation is active");
    }
    report_dlss(register_sr(runtime, &adapter));
}

fn register_sr(runtime: &Runtime, adapter: &AdapterInfo) -> Result<(), String> {
    // SAFETY: the adapter LUID lives for the call.
    let code = unsafe { (runtime.supported)(FEATURE_DLSS, adapter) };
    if code != OK {
        return Err(format!("GPU or driver does not support DLSS (result {code})"));
    }
    // SAFETY: the SDK functions have these signatures.
    let (set_options, optimal) = unsafe {
        (
            std::mem::transmute::<*mut c_void, DlssSetOptions>(runtime.function(FEATURE_DLSS, c"slDLSSSetOptions")?),
            std::mem::transmute::<*mut c_void, DlssGetOptimalSettings>(runtime.function(FEATURE_DLSS, c"slDLSSGetOptimalSettings")?),
        )
    };
    let _ = SL.set(Streamline {
        new_frame: runtime.new_frame, set_constants: runtime.set_constants, evaluate: runtime.evaluate,
        set_options, optimal,
    });
    Ok(())
}

/// A texture DLSS reads or writes, and the state it is in on the list.
pub struct Texture<'a> {
    pub resource: &'a ID3D12Resource,
    pub state: u32,
}

/// One upscaling, as the title asked FidelityFX for it.
pub struct Upscale<'a> {
    pub color: Texture<'a>,
    pub depth: Texture<'a>,
    pub motion: Texture<'a>,
    pub exposure: Option<Texture<'a>>,
    pub output: Texture<'a>,
    pub render: [u32; 2],
    pub output_size: [u32; 2],
    /// Sub-pixel jitter in render pixels.
    pub jitter: [f32; 2],
    /// Scale to normalized ([-1, 1] of the motion vectors' texture).
    pub motion_scale: [f32; 2],
    /// The motion vectors' size (render, or output with display-resolution vectors).
    pub motion_size: [u32; 2],
    pub reset: bool,
    pub hdr: bool,
    pub depth_inverted: bool,
    pub auto_exposure: bool,
    pub motion_jittered: bool,
    pub pre_exposure: f32,
    pub near: f32,
    pub far: f32,
    pub fov: f32,
}

/// The DLSS mode Streamline expects for a render size this much of the
/// output (`sl::DLSSMode`).
pub fn mode_for(render: u32, output: u32) -> u32 {
    let r = f64::from(render) / f64::from(output.max(1));
    match r {
        r if r >= 0.95 => 6, // DLAA
        r if r >= 0.62 => 3, // quality
        r if r >= 0.55 => 2, // balanced
        r if r >= 0.45 => 1, // performance
        _ => 4,              // ultra performance
    }
}

/// Options last given, and the history's generation they were for.
#[derive(Clone, Copy, PartialEq)]
struct OptionsKey {
    mode: u32,
    output: [u32; 2],
    preset: u32,
    hdr: bool,
    auto_exposure: bool,
    pre_exposure: f32,
}

static OPTIONS: Mutex<Option<OptionsKey>> = Mutex::new(None);
static FRAME: AtomicU32 = AtomicU32::new(0);
static SEEN_GENERATION: AtomicU32 = AtomicU32::new(u32::MAX);

macro_rules! once {
    ($level:ident, $($arg:tt)*) => {{
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::$level!($($arg)*));
    }};
}

fn resource(texture: &Texture<'_>) -> Resource {
    // SAFETY: a live texture.
    let desc = unsafe { texture.resource.GetDesc() };
    Resource {
        base: RESOURCE,
        kind: 0,
        native: texture.resource.as_raw(),
        memory: null_mut(),
        view: null_mut(),
        state: texture.state,
        width: desc.Width as u32,
        height: desc.Height,
        native_format: desc.Format.0 as u32,
        mip_levels: u32::from(desc.MipLevels),
        array_layers: u32::from(desc.DepthOrArraySize),
        gpu_virtual_address: 0,
        flags: desc.Flags.0 as u32,
        usage: 0,
        internal_flags: 0,
        reserved: 0,
    }
}

/// Records DLSS on `list`; `Err` with Streamline's result (the caller then
/// lets FSR do it).
pub fn evaluate(list: &ID3D12GraphicsCommandList, u: &Upscale<'_>) -> Result<(), i32> {
    let sl = SL.get().ok_or(-1)?;
    let viewport = Viewport { base: VIEWPORT, value: 0 };
    let generation = victory_core::live::generation();
    // Serialize viewport options and evaluation. Retry with reset if the last
    // evaluation failed and the AMD provider rendered the intervening frame.
    let mut given = OPTIONS.lock().unwrap_or_else(|e| e.into_inner());
    let fresh = SEEN_GENERATION.swap(u32::MAX, Ordering::Relaxed) != generation;
    let mode = mode_for(u.render[0], u.output_size[0]);
    let preset = victory_core::live::dlss_preset();
    let wanted = OptionsKey {
        mode, output: u.output_size, preset, hdr: u.hdr,
        auto_exposure: u.auto_exposure && u.exposure.is_none(),
        pre_exposure: u.pre_exposure,
    };
    {
        if *given != Some(wanted) {
            let options = DlssOptions {
                base: DLSS_OPTIONS,
                mode,
                output_width: u.output_size[0],
                output_height: u.output_size[1],
                sharpness: 0.0,
                pre_exposure: u.pre_exposure,
                exposure_scale: 1.0,
                color_buffers_hdr: if u.hdr { TRUE } else { FALSE },
                indicator_invert_axis_x: FALSE,
                indicator_invert_axis_y: FALSE,
                dlaa_preset: preset,
                quality_preset: preset,
                balanced_preset: preset,
                performance_preset: preset,
                ultra_performance_preset: preset,
                ultra_quality_preset: preset,
                use_auto_exposure: if wanted.auto_exposure { TRUE } else { FALSE },
                alpha_upscaling_enabled: FALSE,
            };
            // SAFETY: a viewport and options that live for the call.
            let code = unsafe { (sl.set_options)(&viewport, &options) };
            if code != OK {
                once!(warn, code, "DLSS: Streamline refused the options");
                return Err(code);
            }
            let mut optimal = DlssOptimalSettings { base: DLSS_OPTIMAL, s: DlssOptimal::default() };
            // SAFETY: as above, with room for the answer.
            if given.is_none_or(|old| (old.mode, old.output, old.preset) != (mode, u.output_size, preset))
                && unsafe { (sl.optimal)(&options, &mut optimal) } == OK
            {
                let o = &optimal.s;
                tracing::info!(
                    mode,
                    preset,
                    render = ?u.render,
                    output = ?u.output_size,
                    optimal = ?[o.optimal_render_width, o.optimal_render_height],
                    min = ?[o.render_width_min, o.render_height_min],
                    max = ?[o.render_width_max, o.render_height_max],
                    "DLSS: options given"
                );
            }
            *given = Some(wanted);
        }
    }
    let mut token = null_mut();
    let index = FRAME.fetch_add(1, Ordering::Relaxed).wrapping_mul(2);
    // SAFETY: room for the token; our frame number.
    let code = unsafe { (sl.new_frame)(&mut token, &index) };
    if code != OK || token.is_null() {
        once!(warn, code, "DLSS: no frame token");
        return Err(code);
    }
    let identity = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];
    let sign = if victory_core::live::jitter_flipped() { -1.0 } else { 1.0 };
    let constants = Constants {
        base: CONSTANTS,
        // DLSS (Super Resolution) needs no matrices; the frame generator does.
        camera_view_to_clip: identity,
        clip_to_camera_view: identity,
        clip_to_lens_clip: identity,
        clip_to_prev_clip: identity,
        prev_clip_to_clip: identity,
        jitter_offset: [u.jitter[0] * sign, u.jitter[1] * sign],
        mvec_scale: u.motion_scale,
        camera_pinhole_offset: [0.0, 0.0],
        camera_pos: [0.0; 3],
        camera_up: [0.0, 1.0, 0.0],
        camera_right: [1.0, 0.0, 0.0],
        camera_fwd: [0.0, 0.0, 1.0],
        camera_near: u.near,
        camera_far: u.far,
        camera_fov: u.fov,
        camera_aspect_ratio: u.render[0] as f32 / u.render[1].max(1) as f32,
        motion_vectors_invalid_value: 0.0,
        depth_inverted: if u.depth_inverted { TRUE } else { FALSE },
        camera_motion_included: TRUE,
        motion_vectors_3d: FALSE,
        reset: if u.reset || fresh { TRUE } else { FALSE },
        orthographic_projection: FALSE,
        motion_vectors_dilated: FALSE,
        motion_vectors_jittered: if u.motion_jittered { TRUE } else { FALSE },
        min_relative_linear_depth_object_separation: 40.0,
    };
    // SAFETY: constants, a token from Streamline and a viewport, for the call.
    let code = unsafe { (sl.set_constants)(&constants, token, &viewport) };
    if code != OK {
        once!(warn, code, "DLSS: Streamline refused the constants");
        return Err(code);
    }
    let render = Extent { top: 0, left: 0, width: u.render[0], height: u.render[1] };
    let motion_extent = Extent { top: 0, left: 0, width: u.motion_size[0], height: u.motion_size[1] };
    let output = Extent { top: 0, left: 0, width: u.output_size[0], height: u.output_size[1] };
    let mut resources = vec![resource(&u.color), resource(&u.depth), resource(&u.motion), resource(&u.output)];
    let mut kinds = vec![(SCALING_INPUT_COLOR, render), (DEPTH, render), (MOTION_VECTORS, motion_extent), (SCALING_OUTPUT_COLOR, output)];
    if let Some(e) = &u.exposure {
        resources.push(resource(e));
        kinds.push((EXPOSURE, Extent { top: 0, left: 0, width: 1, height: 1 }));
    }
    let mut tags: Vec<ResourceTag> = resources
        .iter_mut()
        .zip(&kinds)
        .map(|(r, &(kind, extent))| ResourceTag { base: RESOURCE_TAG, resource: r, kind, lifecycle: VALID_UNTIL_EVALUATE, extent })
        .collect();
    let mut inputs: Vec<*const Base> = vec![(&raw const viewport).cast()];
    inputs.extend(tags.iter_mut().map(|t| (&raw const *t).cast::<Base>()));
    // SAFETY: the token, inputs that live for the call, and the open host list.
    let code = unsafe { (sl.evaluate)(FEATURE_DLSS, token, inputs.as_ptr(), inputs.len() as u32, list.as_raw()) };
    if code != OK {
        once!(warn, code, "DLSS: Streamline refused the evaluation; FSR does the upscaling");
        return Err(code);
    }
    SEEN_GENERATION.store(generation, Ordering::Relaxed);
    once!(info, render = ?u.render, output = ?u.output_size, mode, "DLSS: first upscaling recorded");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::mode_for;

    #[test]
    fn modes_follow_the_render_scale() {
        assert_eq!(mode_for(3840, 3840), 6);
        assert_eq!(mode_for(2560, 3840), 3);
        assert_eq!(mode_for(2259, 3840), 2);
        assert_eq!(mode_for(1920, 3840), 1);
        assert_eq!(mode_for(1280, 3840), 4);
    }
}
