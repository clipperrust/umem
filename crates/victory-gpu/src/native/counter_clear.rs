//! Direct PC compute pipeline for the checked meshlet counter initializer.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::{Result, s};

use crate::descriptor::View;
use crate::host::HostList;

pub(crate) const SHADER: &str = "1f32b2302bce7ce4";
pub(crate) const BYTES: u64 = 16;

// The title's one-thread initializer writes four zeros at element zero of
// a float4 UAV. This PC shader binds those 16 bytes as a root UAV, without
// the translated shader's descriptor heap or user-data layout.
const SOURCE: &str = r#"
RWByteAddressBuffer counter : register(u0);

[RootSignature("UAV(u0)")]
[numthreads(1, 1, 1)]
void main() {
    counter.Store4(0, uint4(0, 0, 0, 0));
}
"#;

pub(crate) struct Pipeline {
    root: ID3D12RootSignature,
    pipeline: ID3D12PipelineState,
}

impl Pipeline {
    pub(crate) fn new(device: &ID3D12Device) -> Result<Self> {
        let mut code: Option<ID3DBlob> = None;
        // SAFETY: the source and names live through compilation. The output
        // pointer is local, and the returned shader blob lives through PSO creation.
        unsafe {
            D3DCompile(
                SOURCE.as_ptr().cast(), SOURCE.len(), s!("PC meshlet counter"),
                None, None, s!("main"), s!("cs_5_1"), 0, 0, &mut code, None,
            )?;
            let code = code.ok_or_else(windows::core::Error::empty)?;
            let bytes = std::slice::from_raw_parts(code.GetBufferPointer().cast(), code.GetBufferSize());
            let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes)?;
            let pipeline: ID3D12PipelineState = device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: bytes.as_ptr().cast(),
                    BytecodeLength: bytes.len(),
                },
                ..Default::default()
            })?;
            crate::host::name(&pipeline, || "PC meshlet counter clear".into());
            Ok(Self { root, pipeline })
        }
    }

    /// Records one clear on an open list. The aligned address covers 16 bytes
    /// in a live buffer writable as a UAV, held through GPU execution.
    pub(crate) fn record(&self, commands: &ID3D12GraphicsCommandList, address: u64) {
        // SAFETY: the caller supplies the open list and checked UAV range.
        unsafe {
            commands.SetComputeRootSignature(&self.root);
            commands.SetPipelineState(&self.pipeline);
            commands.SetComputeRootUnorderedAccessView(0, address);
            commands.Dispatch(1, 1, 1);
        }
    }
}

pub(crate) fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("VICTORY_PC_COUNTER_CLEAR").is_some_and(|value| value == "1"))
}

static RECORDED: AtomicU64 = AtomicU64::new(0);
static FALLBACK: AtomicU64 = AtomicU64::new(0);

pub(crate) fn try_record(list: &HostList, view: Option<View>) -> bool {
    if view.and_then(|view| record_view(list, &view)).is_some() {
        RECORDED.fetch_add(1, Relaxed);
        true
    } else {
        FALLBACK.fetch_add(1, Relaxed);
        false
    }
}

fn record_view(list: &HostList, view: &View) -> Option<()> {
    let (shadow, title) = crate::descriptor::host::pc_counter_target(view)?;
    let address = shadow.gpu(title);
    if address == 0 || !address.is_multiple_of(BYTES) {
        return None;
    }
    let host = crate::host::host()?;
    static PIPELINE: OnceLock<Option<Pipeline>> = OnceLock::new();
    let pipeline = PIPELINE.get_or_init(|| Pipeline::new(&host.device).inspect_err(|error| {
        tracing::warn!(%error, "PC meshlet counter pipeline unavailable. Using the translated dispatch.");
    }).ok()).as_ref()?;

    // The bound PC resource shares the usual ordering and write-back rules.
    // Only the first element is read for the write-back sentinel and changed.
    shadow.refresh(list, title, BYTES);
    shadow.shader_writes(list, title, BYTES);
    list.used_pipeline("PC meshlet counter clear");
    #[cfg(feature = "diagnostics")]
    let pass = list.gpu_pass("dispatch", [1; 3], || Some("PC meshlet counter clear"));
    pipeline.record(&list.list, address);
    #[cfg(feature = "diagnostics")]
    drop(pass);
    Some(())
}

pub(crate) fn line() {
    let recorded = RECORDED.swap(0, Relaxed);
    let fallback = FALLBACK.swap(0, Relaxed);
    if recorded != 0 || fallback != 0 {
        tracing::info!(recorded, fallback, "PC meshlet counter clear");
    }
}
