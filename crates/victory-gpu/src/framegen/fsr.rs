//! FidelityFX analytical frame generation, adapted from VIctory-NVIDIA (GPL-3.0).
use std::ffi::{CStr, c_void};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;

use super::Inputs;
use crate::host::HostList;

const LOADER: &str = "amd_fidelityfx_loader_dx12.dll";
const FRAMEGEN: &str = "amd_fidelityfx_framegeneration_dx12.dll";
const CREATE_BACKEND_DX12: u64 = 0x0000_0002;
const CREATE_FRAMEGENERATION: u64 = 0x0002_0001;
const CONFIGURE_FRAMEGENERATION: u64 = 0x0002_0002;
const DISPATCH_PREPARE_V2: u64 = 0x0002_000c;
const CREATE_FRAMEGENERATION_VERSION: u64 = 0x0002_000e;
const CREATE_SWAPCHAIN_FOR_HWND_DX12: u64 = 0x0003_0006;
const CREATE_SWAPCHAIN_VERSION_DX12: u64 = 0x0003_000b;
const DISPATCH_WAIT_FOR_PRESENTS_DX12: u64 = 0x0003_0007;
/// The versions our structures are those of.
const FRAMEGENERATION_VERSION: u32 = (4 << 22) | 2;
const SWAPCHAIN_VERSION: u32 = 4 << 22;

// Frame generation context creation flags.
const FG_DISPLAY_RESOLUTION_MV: u32 = 1 << 1;
const FG_MV_JITTER_CANCELLATION: u32 = 1 << 2;
const FG_DEPTH_INVERTED: u32 = 1 << 3;
const FG_DEPTH_INFINITE: u32 = 1 << 4;

// Resource states and types.
const STATE_COMMON: u32 = 1 << 0;
const STATE_UNORDERED_ACCESS: u32 = 1 << 1;
const STATE_COMPUTE_READ: u32 = 1 << 2;
const STATE_PIXEL_READ: u32 = 1 << 3;
const STATE_COPY_SRC: u32 = 1 << 4;
const STATE_COPY_DEST: u32 = 1 << 5;
const STATE_RENDER_TARGET: u32 = 1 << 8;
const STATE_DEPTH_ATTACHMENT: u32 = 1 << 9;
const TYPE_TEXTURE2D: u32 = 2;
const USAGE_UAV: u32 = 1 << 1;
const USAGE_DEPTHTARGET: u32 = 1 << 2;
const USAGE_STENCILTARGET: u32 = 1 << 5;

const OK: u32 = 0;

#[repr(C)]
struct Header {
    kind: u64,
    next: *mut Header,
}

impl Header {
    fn new(kind: u64) -> Self {
        Header {
            kind,
            next: std::ptr::null_mut(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Dims {
    width: u32,
    height: u32,
}

impl From<[u32; 2]> for Dims {
    fn from([width, height]: [u32; 2]) -> Self {
        Dims { width, height }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Floats {
    x: f32,
    y: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Rect {
    left: i32,
    top: i32,
    width: i32,
    height: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ResourceDescription {
    kind: u32,
    format: u32,
    width: u32,
    height: u32,
    depth: u32,
    mip_count: u32,
    flags: u32,
    usage: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Resource {
    resource: *mut c_void,
    description: ResourceDescription,
    state: u32,
}

impl Resource {
    const NONE: Resource = Resource {
        resource: std::ptr::null_mut(),
        description: ResourceDescription {
            kind: 0,
            format: 0,
            width: 0,
            height: 0,
            depth: 0,
            mip_count: 0,
            flags: 0,
            usage: 0,
        },
        state: STATE_COMMON,
    };

    /// `ffxApiGetResourceDX12` of a 2D texture in D3D12 state `state`.
    fn texture(texture: &ID3D12Resource, state: u32) -> Resource {
        // SAFETY: a live resource.
        let desc = unsafe { texture.GetDesc() };
        let usage = match desc.Format {
            DXGI_FORMAT_D16_UNORM | DXGI_FORMAT_D32_FLOAT => USAGE_DEPTHTARGET,
            DXGI_FORMAT_D24_UNORM_S8_UINT | DXGI_FORMAT_D32_FLOAT_S8X24_UINT => {
                USAGE_DEPTHTARGET | USAGE_STENCILTARGET
            }
            _ => 0,
        } | if desc
            .Flags
            .contains(D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS)
        {
            USAGE_UAV
        } else {
            0
        };
        Resource {
            resource: texture.as_raw(),
            description: ResourceDescription {
                kind: TYPE_TEXTURE2D,
                format: surface_format(desc.Format),
                width: desc.Width as u32,
                height: desc.Height,
                depth: u32::from(desc.DepthOrArraySize),
                mip_count: u32::from(desc.MipLevels),
                flags: 0,
                usage,
            },
            state: ffx_state(state),
        }
    }
}

#[repr(C)]
struct CreateSwapChainForHwnd {
    header: Header,
    swap_chain: *mut *mut c_void,
    hwnd: HWND,
    desc: *const DXGI_SWAP_CHAIN_DESC1,
    fullscreen: *const c_void,
    factory: *mut c_void,
    queue: *mut c_void,
}

#[repr(C)]
struct Version {
    header: Header,
    version: u32,
}

#[repr(C)]
struct CreateFrameGeneration {
    header: Header,
    flags: u32,
    display_size: Dims,
    max_render_size: Dims,
    back_buffer_format: u32,
}

#[repr(C)]
struct CreateBackend {
    header: Header,
    device: *mut c_void,
}

type FrameGenerationCallback = unsafe extern "C" fn(params: *mut Header, user: *mut c_void) -> u32;

#[repr(C)]
struct ConfigureFrameGeneration {
    header: Header,
    swap_chain: *mut c_void,
    present_callback: *const c_void,
    present_callback_user: *mut c_void,
    frame_generation_callback: Option<FrameGenerationCallback>,
    frame_generation_callback_user: *mut c_void,
    frame_generation_enabled: bool,
    allow_async_workloads: bool,
    hudless_color: Resource,
    flags: u32,
    only_present_generated: bool,
    generation_rect: Rect,
    frame_id: u64,
}

#[repr(C)]
struct PrepareV2 {
    header: Header,
    frame_id: u64,
    flags: u32,
    command_list: *mut c_void,
    render_size: Dims,
    jitter_offset: Floats,
    motion_vector_scale: Floats,
    frame_time_delta: f32,
    reset: bool,
    camera_near: f32,
    camera_far: f32,
    camera_fov_angle_vertical: f32,
    view_space_to_meters_factor: f32,
    depth: Resource,
    motion_vectors: Resource,
    camera_position: [f32; 3],
    camera_up: [f32; 3],
    camera_right: [f32; 3],
    camera_forward: [f32; 3],
}

type Context = *mut c_void;
type Create =
    unsafe extern "C" fn(context: *mut Context, desc: *mut Header, memory: *const c_void) -> u32;
type Destroy = unsafe extern "C" fn(context: *mut Context, memory: *const c_void) -> u32;
type Configure = unsafe extern "C" fn(context: *mut Context, desc: *const Header) -> u32;
type Dispatch = unsafe extern "C" fn(context: *mut Context, desc: *const Header) -> u32;

/// A D3D12 state as FidelityFX names it.
fn ffx_state(state: u32) -> u32 {
    let s = D3D12_RESOURCE_STATES(state as i32);
    if s == D3D12_RESOURCE_STATE_COMMON {
        return STATE_COMMON;
    }
    let mut out = 0;
    if s.contains(D3D12_RESOURCE_STATE_UNORDERED_ACCESS) {
        out |= STATE_UNORDERED_ACCESS;
    }
    if s.contains(D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE) {
        out |= STATE_COMPUTE_READ;
    }
    if s.contains(D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE) {
        out |= STATE_PIXEL_READ;
    }
    if s.contains(D3D12_RESOURCE_STATE_COPY_SOURCE) {
        out |= STATE_COPY_SRC;
    }
    if s.contains(D3D12_RESOURCE_STATE_COPY_DEST) {
        out |= STATE_COPY_DEST;
    }
    if s.contains(D3D12_RESOURCE_STATE_RENDER_TARGET) {
        out |= STATE_RENDER_TARGET;
    }
    if s.contains(D3D12_RESOURCE_STATE_DEPTH_WRITE) || s.contains(D3D12_RESOURCE_STATE_DEPTH_READ) {
        out |= STATE_DEPTH_ATTACHMENT;
    }
    if out == 0 { STATE_COMMON } else { out }
}

/// `ffxApiGetSurfaceFormatDX12`.
fn surface_format(format: DXGI_FORMAT) -> u32 {
    match format {
        DXGI_FORMAT_R32G32B32A32_TYPELESS => 1,
        DXGI_FORMAT_R32G32B32A32_UINT => 2,
        DXGI_FORMAT_R32G32B32A32_FLOAT => 3,
        DXGI_FORMAT_R16G16B16A16_FLOAT => 4,
        DXGI_FORMAT_R32G32_FLOAT => 6,
        DXGI_FORMAT_R8_UINT
        | DXGI_FORMAT_X32_TYPELESS_G8X24_UINT
        | DXGI_FORMAT_X24_TYPELESS_G8_UINT => 7,
        DXGI_FORMAT_R32_UINT
        | DXGI_FORMAT_R24G8_TYPELESS
        | DXGI_FORMAT_D24_UNORM_S8_UINT
        | DXGI_FORMAT_R24_UNORM_X8_TYPELESS => 8,
        DXGI_FORMAT_R8G8B8A8_TYPELESS => 9,
        DXGI_FORMAT_R8G8B8A8_UNORM => 10,
        DXGI_FORMAT_R8G8B8A8_SNORM => 11,
        DXGI_FORMAT_R8G8B8A8_UNORM_SRGB => 12,
        DXGI_FORMAT_B8G8R8A8_TYPELESS => 13,
        DXGI_FORMAT_B8G8R8A8_UNORM => 14,
        DXGI_FORMAT_B8G8R8A8_UNORM_SRGB => 15,
        DXGI_FORMAT_R11G11B10_FLOAT => 16,
        DXGI_FORMAT_R10G10B10A2_UNORM => 17,
        DXGI_FORMAT_R16G16_FLOAT => 18,
        DXGI_FORMAT_R16G16_UINT => 19,
        DXGI_FORMAT_R16_FLOAT => 21,
        DXGI_FORMAT_R16_UINT => 22,
        DXGI_FORMAT_R16_UNORM | DXGI_FORMAT_D16_UNORM => 23,
        DXGI_FORMAT_R16_SNORM => 24,
        DXGI_FORMAT_R8_UNORM | DXGI_FORMAT_A8_UNORM => 25,
        DXGI_FORMAT_R8G8_UNORM => 26,
        DXGI_FORMAT_R8G8_UINT => 27,
        DXGI_FORMAT_R32_FLOAT
        | DXGI_FORMAT_D32_FLOAT
        | DXGI_FORMAT_R32G8X24_TYPELESS
        | DXGI_FORMAT_D32_FLOAT_S8X24_UINT
        | DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS => 28,
        DXGI_FORMAT_R9G9B9E5_SHAREDEXP => 29,
        DXGI_FORMAT_R16G16B16A16_TYPELESS => 30,
        DXGI_FORMAT_R32G32_TYPELESS => 31,
        DXGI_FORMAT_R10G10B10A2_TYPELESS => 32,
        DXGI_FORMAT_R16G16_TYPELESS => 33,
        DXGI_FORMAT_R16_TYPELESS => 34,
        DXGI_FORMAT_R8_TYPELESS => 35,
        DXGI_FORMAT_R8G8_TYPELESS => 36,
        DXGI_FORMAT_R32_TYPELESS => 37,
        DXGI_FORMAT_R8_SNORM => 39,
        _ => 0,
    }
}

type Query = unsafe extern "C" fn(*mut Context, *mut Header) -> u32;

const _: () = {
    assert!(size_of::<Resource>() == 48);
    assert!(size_of::<CreateSwapChainForHwnd>() == 64);
    assert!(size_of::<ConfigureFrameGeneration>() == 144);
    assert!(size_of::<PrepareV2>() == 232);
};

#[repr(C)]
struct Versions {
    header: Header,
    effect: u64,
    device: *mut c_void,
    count: *mut u64,
    ids: *mut u64,
    names: *mut *const std::ffi::c_char,
}

#[repr(C)]
struct ProviderOverride {
    header: Header,
    id: u64,
}

#[repr(C)]
struct ProviderVersion {
    header: Header,
    id: u64,
    name: *const std::ffi::c_char,
}

fn active_provider(api: &Api, context: &mut Context, id: u64) -> bool {
    let mut version = ProviderVersion {
        header: Header::new(6),
        id: 0,
        name: null(),
    };
    // SAFETY: a live context slot and writable SDK query description.
    unsafe { (api.query)(context, &mut version.header) == OK && version.id == id }
}

struct Library(windows_sys::Win32::Foundation::HMODULE);

// SAFETY: a process-wide module handle. It is freed only when its owner is dropped.
unsafe impl Send for Library {}
unsafe impl Sync for Library {}

impl Drop for Library {
    fn drop(&mut self) {
        // SAFETY: the successful load gave this object an owned reference.
        unsafe { windows_sys::Win32::Foundation::FreeLibrary(self.0) };
    }
}

struct Api {
    _loader: Library,
    _generator: Library,
    create: Create,
    destroy: Destroy,
    configure: Configure,
    dispatch: Dispatch,
    query: Query,
}

static API: OnceLock<Api> = OnceLock::new();
static GENERATED: AtomicU64 = AtomicU64::new(0);

pub(super) fn loaded() -> bool {
    API.get().is_some()
}

pub(super) fn load(dir: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32,
        LoadLibraryExW,
    };
    if loaded() {
        return Ok(());
    }
    let open = |name: &str| {
        let path = std::path::absolute(dir.join(name)).map_err(|error| error.to_string())?;
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: the absolute UTF-16 path is nul-terminated.
        let module = unsafe {
            LoadLibraryExW(
                wide.as_ptr(),
                null_mut(),
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        if module.is_null() {
            return Err(format!(
                "{}: {}",
                path.display(),
                std::io::Error::last_os_error()
            ));
        }
        Ok(Library(module))
    };
    let generator = open(FRAMEGEN)?;
    let loader = open(LOADER)?;
    let symbol = |name: &CStr| {
        // SAFETY: the module is owned above and name is nul-terminated.
        unsafe { GetProcAddress(loader.0, name.as_ptr().cast()) }
            .map(|f| f as *const c_void)
            .ok_or_else(|| format!("missing {}", name.to_string_lossy()))
    };
    macro_rules! get {
        ($symbol:literal, $signature:ty) => {
            // SAFETY: the exported FidelityFX function has this SDK signature.
            unsafe { std::mem::transmute::<*const c_void, $signature>(symbol($symbol)?) }
        };
    }
    let _ = API.set(Api {
        create: get!(c"ffxCreateContext", Create),
        destroy: get!(c"ffxDestroyContext", Destroy),
        configure: get!(c"ffxConfigure", Configure),
        dispatch: get!(c"ffxDispatch", Dispatch),
        query: get!(c"ffxQuery", Query),
        _loader: loader,
        _generator: generator,
    });
    Ok(())
}

fn analytical_provider(api: &Api, device: &ID3D12Device, effect: u64) -> Option<u64> {
    let mut count = 0;
    let mut versions = Versions {
        header: Header::new(4),
        effect,
        device: device.as_raw(),
        count: &mut count,
        ids: null_mut(),
        names: null_mut(),
    };
    // SAFETY: the null context selects device-wide enumeration and count is writable.
    if unsafe { (api.query)(null_mut(), &mut versions.header) } != OK || !(1..=64).contains(&count)
    {
        return None;
    }
    let mut ids = vec![0; count as usize];
    let mut names = vec![null(); count as usize];
    versions.ids = ids.as_mut_ptr();
    versions.names = names.as_mut_ptr();
    // SAFETY: the destination arrays both have the advertised capacity.
    if unsafe { (api.query)(null_mut(), &mut versions.header) } != OK || count as usize > ids.len()
    {
        return None;
    }
    ids.into_iter()
        .zip(names)
        .take(count as usize)
        .find_map(|(id, name)| {
            if name.is_null() || id == 0 {
                return None;
            }
            // SAFETY: the SDK returns a nul-terminated static version name.
            let name = unsafe { CStr::from_ptr(name) };
            name.to_bytes().starts_with(b"3.1.").then_some(id)
        })
}

struct ContextPair {
    swap: Box<Context>,
    generator: Option<Box<Context>>,
}

// SAFETY: contexts are accessed by the presenter under its mutex. The SDK's
// own present worker accesses the generator only via the configured callback.
unsafe impl Send for ContextPair {}

pub(crate) struct Session {
    contexts: ContextPair,
    generator_id: u64,
    size: [u32; 2],
    format: DXGI_FORMAT,
    flags: u32,
    render: [u32; 2],
    frame: u64,
    reset: bool,
    configured: bool,
    refused: Option<([u32; 2], u32)>,
    history: Option<(bool, u32)>,
    chain: IDXGISwapChain3,
}

pub(crate) fn swap_chain(
    factory: &IDXGIFactory2,
    device: &ID3D12Device,
    queue: &ID3D12CommandQueue,
    hwnd: HWND,
    desc: &DXGI_SWAP_CHAIN_DESC1,
) -> Option<(IDXGISwapChain3, Session)> {
    let api = API.get()?;
    if !crate::queue::line_on() || desc.Format != DXGI_FORMAT_R8G8B8A8_UNORM {
        tracing::warn!(
            "FSR frame generation requires an SDR swap chain and ordered async submission"
        );
        return None;
    }
    let generator_id = analytical_provider(api, device, CREATE_FRAMEGENERATION);
    let swap_id = analytical_provider(api, device, CREATE_SWAPCHAIN_FOR_HWND_DX12);
    let (Some(generator_id), Some(swap_id)) = (generator_id, swap_id) else {
        tracing::warn!(
            "FidelityFX did not expose analytical frame generation and swap-chain providers"
        );
        return None;
    };
    let mut made = null_mut();
    let mut version = Version {
        header: Header::new(CREATE_SWAPCHAIN_VERSION_DX12),
        version: SWAPCHAIN_VERSION,
    };
    let mut selected = ProviderOverride {
        header: Header {
            kind: 5,
            next: &mut version.header,
        },
        id: swap_id,
    };
    let mut desc_in = CreateSwapChainForHwnd {
        header: Header {
            kind: CREATE_SWAPCHAIN_FOR_HWND_DX12,
            next: &mut selected.header,
        },
        swap_chain: &mut made,
        hwnd,
        desc,
        fullscreen: null(),
        factory: factory.as_raw(),
        queue: queue.as_raw(),
    };
    let mut context = Box::new(null_mut());
    // SAFETY: the SDK descriptions, COM objects and destination slot are live.
    let result = unsafe { (api.create)(&mut *context, &mut desc_in.header, null()) };
    if result != OK || made.is_null() || context.is_null() {
        if !context.is_null() {
            // SAFETY: initialization returned a context without any queued present.
            unsafe { (api.destroy)(&mut *context, null()) };
        }
        tracing::warn!(result, "FSR interpolation swap-chain creation failed");
        return None;
    }
    // SAFETY: the SDK returns an owned IDXGISwapChain4 reference.
    let chain = unsafe { IDXGISwapChain4::from_raw(made) };
    let chain: IDXGISwapChain3 = match chain.cast() {
        Ok(chain) => chain,
        Err(_) => {
            // SAFETY: the new context has no queued presents.
            unsafe { (api.destroy)(&mut *context, null()) };
            return None;
        }
    };
    if !active_provider(api, &mut context, swap_id) {
        // SAFETY: no frame has used this swap chain or context yet.
        unsafe { (api.destroy)(&mut *context, null()) };
        tracing::warn!("FidelityFX did not confirm the analytical swap-chain provider");
        return None;
    }
    // SAFETY: valid factory and HWND; the proxy needs windowed presentation.
    unsafe {
        let _ = factory.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER);
    }
    tracing::info!("FSR analytical interpolation swap chain created");
    Some((
        chain.clone(),
        Session {
            contexts: ContextPair {
                swap: context,
                generator: None,
            },
            generator_id,
            size: [desc.Width, desc.Height],
            format: desc.Format,
            flags: 0,
            render: [0, 0],
            frame: 0,
            reset: true,
            configured: false,
            refused: None,
            history: None,
            chain,
        },
    ))
}

unsafe extern "C" fn generate(desc: *mut Header, user: *mut c_void) -> u32 {
    let Some(api) = API.get() else { return 1 };
    // SAFETY: the swap-chain worker supplies its descriptor and the stable
    // generator slot held until after disable and wait-for-presents.
    let result = unsafe { (api.dispatch)(user.cast(), desc) };
    if result == OK {
        GENERATED.fetch_add(1, Relaxed);
    }
    result
}

impl Session {
    fn configure(&mut self, enable: bool, frame: u64) -> bool {
        let Some(generator) = self.contexts.generator.as_mut() else {
            return !enable;
        };
        let used = &raw mut **generator;
        let desc = ConfigureFrameGeneration {
            header: Header::new(CONFIGURE_FRAMEGENERATION),
            swap_chain: self.chain.as_raw(),
            present_callback: null(),
            present_callback_user: null_mut(),
            frame_generation_callback: enable.then_some(generate),
            frame_generation_callback_user: if enable { used.cast() } else { null_mut() },
            frame_generation_enabled: enable,
            allow_async_workloads: false,
            hudless_color: Resource::NONE,
            flags: 0,
            only_present_generated: false,
            generation_rect: Rect {
                left: 0,
                top: 0,
                width: self.size[0] as i32,
                height: self.size[1] as i32,
            },
            frame_id: frame,
        };
        // SAFETY: both the generator and swap chain are live.
        let result = unsafe { (API.get().unwrap().configure)(used, &desc.header) };
        if result == OK {
            self.configured = enable;
        } else {
            tracing::warn!(result, enable, "FSR frame generation configuration failed");
        }
        result == OK
    }

    pub(crate) fn retire(&mut self) -> bool {
        self.reset = true;
        self.refused = None;
        self.history = None;
        if !self.configure(false, self.frame.wrapping_add(1)) {
            return false;
        }
        let api = API.get().unwrap();
        let wait = Header::new(DISPATCH_WAIT_FOR_PRESENTS_DX12);
        // SAFETY: the SDK drains callbacks before releasing the generator.
        if unsafe { (api.dispatch)(&mut *self.contexts.swap, &wait) } != OK {
            return false;
        }
        if let Some(mut generator) = self.contexts.generator.take() {
            // SAFETY: generation is disabled and queued presents have drained.
            unsafe { (api.destroy)(&mut *generator, null()) };
        }
        true
    }

    pub(crate) fn resized(&mut self, size: [u32; 2], format: DXGI_FORMAT) {
        self.size = size;
        self.format = format;
    }

    pub(crate) fn prepare(
        &mut self,
        device: &ID3D12Device,
        copy: &HostList,
        inputs: Option<Inputs>,
    ) -> bool {
        self.frame = self.frame.wrapping_add(1);
        let Some(inputs) = inputs.filter(|inputs| {
            inputs.camera.valid(self.size) && self.format == DXGI_FORMAT_R8G8B8A8_UNORM
        }) else {
            static FIRST_GAP: std::sync::Once = std::sync::Once::new();
            FIRST_GAP.call_once(|| {
                tracing::info!("FSR frame generation is waiting for a matching temporal upscale")
            });
            self.reset = true;
            return !self.configured || self.configure(false, self.frame);
        };
        let camera = inputs.camera;
        let flags = camera.flags
            & (FG_DISPLAY_RESOLUTION_MV
                | FG_MV_JITTER_CANCELLATION
                | FG_DEPTH_INVERTED
                | FG_DEPTH_INFINITE);
        if self.contexts.generator.is_some()
            && (self.render != camera.render || self.flags != flags)
            && !self.retire()
        {
            return false;
        }
        if self.contexts.generator.is_none() && self.refused != Some((camera.render, flags)) {
            self.create(device, camera.render, flags);
        }
        if self.contexts.generator.is_none() {
            return true;
        }
        let state = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE.0 as u32;
        let depth = Resource::texture(&inputs.depth.texture, state);
        let motion_vectors = Resource::texture(&inputs.motion.texture, state);
        let motion_size = if flags & FG_DISPLAY_RESOLUTION_MV != 0 {
            self.size
        } else {
            camera.render
        };
        let covers = |resource: &Resource, size: [u32; 2]| {
            resource.description.format != 0
                && resource.description.width >= size[0]
                && resource.description.height >= size[1]
        };
        if !covers(&depth, camera.render) || !covers(&motion_vectors, motion_size) {
            self.reset = true;
            return !self.configured || self.configure(false, self.frame);
        }
        if !self.configure(true, self.frame) {
            self.reset = true;
            return !self.configured || self.configure(false, self.frame);
        }
        copy.settle(&inputs.depth, state);
        copy.settle(&inputs.motion, state);
        let command_list = copy.list.as_raw();
        let history = (camera.dlss, camera.settings_generation);
        let prepare = PrepareV2 {
            header: Header::new(DISPATCH_PREPARE_V2),
            frame_id: self.frame,
            flags: 0,
            command_list,
            render_size: camera.render.into(),
            jitter_offset: Floats {
                x: camera.jitter[0],
                y: camera.jitter[1],
            },
            motion_vector_scale: Floats {
                x: camera.motion_scale[0],
                y: camera.motion_scale[1],
            },
            frame_time_delta: camera.frame_ms,
            reset: self.reset || camera.reset || self.history != Some(history),
            // FidelityFX accepts the title's original plane order with its
            // inverted-depth flag. Validation checks the physical interval.
            camera_near: camera.near,
            camera_far: camera.far,
            camera_fov_angle_vertical: camera.fov,
            view_space_to_meters_factor: if camera.metres_per_unit.is_finite()
                && camera.metres_per_unit > 0.0
            {
                camera.metres_per_unit
            } else {
                1.0
            },
            depth,
            motion_vectors,
            // The explicitly selected 3.1 analytical provider uses depth,
            // motion, and projection scalars. The ML provider needs real pose.
            camera_position: [0.0; 3],
            camera_up: [0.0, 1.0, 0.0],
            camera_right: [1.0, 0.0, 0.0],
            camera_forward: [0.0, 0.0, 1.0],
        };
        let generator = self.contexts.generator.as_mut().unwrap();
        // SAFETY: the copy list keeps the inputs alive and transitions them before use.
        let result = unsafe { (API.get().unwrap().dispatch)(&mut **generator, &prepare.header) };
        self.reset = result != OK;
        if result != OK {
            tracing::warn!(result, "FSR frame generation prepare failed");
            return self.configure(false, self.frame);
        }
        self.history = Some(history);
        static FIRST: std::sync::Once = std::sync::Once::new();
        FIRST.call_once(|| tracing::info!("FSR frame generation prepared its first frame"));
        true
    }

    fn create(&mut self, device: &ID3D12Device, render: [u32; 2], flags: u32) {
        let mut backend = CreateBackend {
            header: Header::new(CREATE_BACKEND_DX12),
            device: device.as_raw(),
        };
        let mut version = Version {
            header: Header {
                kind: CREATE_FRAMEGENERATION_VERSION,
                next: &mut backend.header,
            },
            version: FRAMEGENERATION_VERSION,
        };
        let mut selected = ProviderOverride {
            header: Header {
                kind: 5,
                next: &mut version.header,
            },
            id: self.generator_id,
        };
        let mut desc = CreateFrameGeneration {
            header: Header {
                kind: CREATE_FRAMEGENERATION,
                next: &mut selected.header,
            },
            flags,
            display_size: self.size.into(),
            max_render_size: render.into(),
            back_buffer_format: surface_format(self.format),
        };
        let mut context = Box::new(null_mut());
        // SAFETY: a valid descriptor chain and writable context slot.
        let result =
            unsafe { (API.get().unwrap().create)(&mut *context, &mut desc.header, null()) };
        if result != OK || context.is_null() {
            if !context.is_null() {
                // SAFETY: creation has not made the context visible to a callback.
                unsafe { (API.get().unwrap().destroy)(&mut *context, null()) };
            }
            self.refused = Some((render, flags));
            tracing::warn!(result, "FSR frame generation context could not be created");
            return;
        }
        if !active_provider(API.get().unwrap(), &mut context, self.generator_id) {
            // SAFETY: the new context has no queued or recorded work.
            unsafe { (API.get().unwrap().destroy)(&mut *context, null()) };
            self.refused = Some((render, flags));
            tracing::warn!("FidelityFX did not confirm the analytical frame-generation provider");
            return;
        }
        self.contexts.generator = Some(context);
        self.refused = None;
        self.render = render;
        self.flags = flags;
        self.reset = true;
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if !self.retire() {
            // Keep the callback's user pointer and COM lifetime valid if an
            // unusable driver cannot guarantee its present worker has drained.
            if let Some(generator) = self.contexts.generator.take() {
                let _ = Box::leak(generator);
            }
            let _ = Box::leak(std::mem::replace(
                &mut self.contexts.swap,
                Box::new(null_mut()),
            ));
            std::mem::forget(self.chain.clone());
            return;
        }
        // SAFETY: generation is disabled and the presenter no longer uses the proxy.
        unsafe { (API.get().unwrap().destroy)(&mut *self.contexts.swap, null()) };
    }
}

pub(crate) fn report() {
    let generated = GENERATED.swap(0, Relaxed);
    if generated != 0 {
        tracing::info!(generated, "FSR interpolation dispatches completed");
    }
}
