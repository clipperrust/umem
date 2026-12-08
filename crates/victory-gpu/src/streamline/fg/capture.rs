//! Immutable snapshots from the temporal dispatch and the final HUD composite.

use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

use crate::framegen::Camera;
use crate::host::{HostList, transition};
use crate::object::This;
use crate::resource::HostTexture;

const READ: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
const DEST: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_COPY_DEST;
const MAX_COPIES: usize = 4;

#[derive(Clone, Copy)]
enum Input {
    Depth,
    Motion,
    Hudless,
    Ui,
}

pub(crate) struct Copy {
    pub(super) texture: ID3D12Resource,
    layout: D3D12_RESOURCE_DESC,
}

#[derive(Clone)]
pub(crate) struct Hudless {
    source: Arc<HostTexture>,
    pub(super) image: Arc<Copy>,
    pub(super) ui: Option<Arc<Copy>>,
}

impl Hudless {
    pub(super) fn matches(&self, [width, height]: [u32; 2], format: DXGI_FORMAT) -> bool {
        let desc = self.image.layout;
        desc.Width == u64::from(width) && desc.Height == height && desc.Format == format
    }
}

static POOL: [Mutex<Vec<Arc<Copy>>>; 4] = [const { Mutex::new(Vec::new()) }; 4];
static SHOWN: [AtomicUsize; 4] = [const { AtomicUsize::new(0) }; 4];
static SHOWN_NEXT: AtomicUsize = AtomicUsize::new(0);
static HUD_SUBMITTED: Mutex<Vec<Hudless>> = Mutex::new(Vec::new());

pub(crate) fn seen_target(texture: &ID3D12Resource) {
    if !super::enabled() {
        return;
    }
    let address = texture.as_raw() as usize;
    if !SHOWN.iter().any(|slot| slot.load(Relaxed) == address) {
        SHOWN[SHOWN_NEXT.fetch_add(1, Relaxed) % SHOWN.len()].store(address, Relaxed);
    }
}

pub(crate) fn hud_stage(
    pipeline: &crate::pipeline::host::HostPipeline,
) -> Option<&crate::pipeline::host::Stage> {
    // The fullscreen interface composite observed on title build 1.0.2.1.
    const VERTEX: &str = "0602c2384acbb3b2";
    const PIXEL: &str = "a78d088fa55aa495";
    pipeline
        .stages
        .iter()
        .any(|stage| stage.shader.hash == VERTEX)
        .then(|| {
            pipeline
                .stages
                .iter()
                .find(|stage| stage.shader.hash == PIXEL)
        })
        .flatten()
}

pub(crate) fn capture_hud(list: &HostList, resource: This, ui: Option<Arc<HostTexture>>) {
    if list.has_hudless() {
        return;
    }
    let Some(source) = crate::resource::host_copy(resource) else {
        return;
    };
    let address = source.texture.as_raw() as usize;
    if !SHOWN.iter().any(|slot| slot.load(Relaxed) == address) {
        return;
    }
    if let Some(image) = snapshot(list, &source, Input::Hudless, [1, 1]) {
        let dims = [image.layout.Width as u32, image.layout.Height];
        let ui = ui.filter(|ui| !Arc::ptr_eq(ui, &source)).and_then(|ui| {
            // SAFETY: the UI candidate is a live SRV used by the composite.
            let desc = unsafe { ui.texture.GetDesc() };
            (desc.Width == u64::from(dims[0]) && desc.Height == dims[1])
                .then(|| snapshot(list, &ui, Input::Ui, dims))
                .flatten()
        });
        list.note_hudless(Hudless { source, image, ui });
    }
}

pub(crate) fn submit_hud(hud: Hudless) {
    let mut submitted = HUD_SUBMITTED.lock().unwrap_or_else(|e| e.into_inner());
    if submitted.len() == MAX_COPIES {
        submitted.remove(0);
    }
    submitted.push(hud);
}

pub(crate) fn consume_hud(texture: &ID3D12Resource) -> Option<Hudless> {
    let mut submitted = HUD_SUBMITTED.lock().unwrap_or_else(|e| e.into_inner());
    // Consume the whole batch so a color snapshot cannot reach a later present.
    let result = submitted
        .iter()
        .find(|hud| hud.source.texture.as_raw() == texture.as_raw())
        .cloned();
    submitted.clear();
    result
}

pub(crate) fn capture_temporal(
    list: &HostList,
    depth: &Arc<HostTexture>,
    motion: &Arc<HostTexture>,
    camera: Camera,
) -> Option<[Arc<Copy>; 2]> {
    // The upscaler's input can be scene-linear HDR even when the
    // post-tonemap swap chain is SDR. Eligibility is checked at Present.
    if !super::capturing() || !camera.valid(camera.output) {
        return None;
    }
    Some([
        snapshot(list, depth, Input::Depth, camera.render)?,
        snapshot(list, motion, Input::Motion, super::motion_extent(camera))?,
    ])
}

fn snapshot(
    list: &HostList,
    source: &Arc<HostTexture>,
    input: Input,
    [width, height]: [u32; 2],
) -> Option<Arc<Copy>> {
    // SAFETY: a live resource held by the caller.
    let mut desc = unsafe { source.texture.GetDesc() };
    if desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
        || desc.DepthOrArraySize != 1
        || desc.MipLevels != 1
        || desc.SampleDesc.Count != 1
        || desc.Width < u64::from(width)
        || desc.Height < height
    {
        return None;
    }
    desc.Format = copy_format(input, desc.Format)?;
    desc.Flags = D3D12_RESOURCE_FLAG_NONE;
    let before = list.recorded_state(source)?;
    let copy = acquire(input, &desc)?;
    list.settle(source, D3D12_RESOURCE_STATE_COPY_SOURCE.0 as u32);
    // SAFETY: both textures have identical dimensions and compatible formats.
    // All work uses one queue. Each use of the destination ends back at READ.
    unsafe {
        list.list
            .ResourceBarrier(&[transition(&copy.texture, READ, DEST)]);
        list.list.CopyResource(&copy.texture, &source.texture);
        list.list
            .ResourceBarrier(&[transition(&copy.texture, DEST, READ)]);
    }
    list.settle(source, before);
    // Even if another upscale replaces this list's metadata, the recorded
    // copy owns its destination until the D3D12 list is recycled.
    list.hold(Box::new(copy.clone()));
    Some(copy)
}

fn copy_format(input: Input, source: DXGI_FORMAT) -> Option<DXGI_FORMAT> {
    Some(match (input, source) {
        (
            Input::Depth,
            DXGI_FORMAT_R32_TYPELESS | DXGI_FORMAT_D32_FLOAT | DXGI_FORMAT_R32_FLOAT,
        ) => DXGI_FORMAT_R32_FLOAT,
        (
            Input::Depth,
            DXGI_FORMAT_R16_TYPELESS | DXGI_FORMAT_D16_UNORM | DXGI_FORMAT_R16_UNORM,
        ) => DXGI_FORMAT_R16_UNORM,
        (Input::Depth, DXGI_FORMAT_R24G8_TYPELESS | DXGI_FORMAT_D24_UNORM_S8_UINT) => {
            DXGI_FORMAT_R24G8_TYPELESS
        }
        (Input::Depth, DXGI_FORMAT_R32G8X24_TYPELESS | DXGI_FORMAT_D32_FLOAT_S8X24_UINT) => {
            DXGI_FORMAT_R32G8X24_TYPELESS
        }
        (Input::Motion, DXGI_FORMAT_R16G16_TYPELESS | DXGI_FORMAT_R16G16_FLOAT) => {
            DXGI_FORMAT_R16G16_FLOAT
        }
        (Input::Motion, DXGI_FORMAT_R32G32_TYPELESS | DXGI_FORMAT_R32G32_FLOAT) => {
            DXGI_FORMAT_R32G32_FLOAT
        }
        (Input::Motion, DXGI_FORMAT_R16G16_SNORM | DXGI_FORMAT_R16G16B16A16_FLOAT) => source,
        (
            Input::Hudless | Input::Ui,
            DXGI_FORMAT_R8G8B8A8_TYPELESS
            | DXGI_FORMAT_R8G8B8A8_UNORM
            | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
        ) => DXGI_FORMAT_R8G8B8A8_UNORM,
        (
            Input::Hudless | Input::Ui,
            DXGI_FORMAT_B8G8R8A8_TYPELESS
            | DXGI_FORMAT_B8G8R8A8_UNORM
            | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB,
        ) => DXGI_FORMAT_B8G8R8A8_UNORM,
        _ => return None,
    })
}

fn acquire(input: Input, desc: &D3D12_RESOURCE_DESC) -> Option<Arc<Copy>> {
    let mut pool = POOL[input as usize]
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(copy) = pool
        .iter()
        .find(|copy| Arc::strong_count(copy) == 1 && copy.layout == *desc)
    {
        return Some(copy.clone());
    }
    pool.retain(|copy| Arc::strong_count(copy) != 1);
    if pool.len() >= MAX_COPIES {
        return None;
    }
    let device = &crate::host::host()?.device;
    let mut texture: Option<ID3D12Resource> = None;
    let heap = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_DEFAULT,
        CreationNodeMask: 1,
        VisibleNodeMask: 1,
        ..Default::default()
    };
    // SAFETY: a valid default-heap texture descriptor and an output slot.
    unsafe {
        device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, desc, READ, None, &mut texture)
    }
    .inspect_err(|error| {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(
            || tracing::warn!(%error, "DLSS Frame Generation input snapshot allocation failed"),
        );
    })
    .ok()?;
    let copy = Arc::new(Copy {
        texture: texture?,
        layout: *desc,
    });
    pool.push(copy.clone());
    Some(copy)
}
