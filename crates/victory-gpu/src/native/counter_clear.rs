//! PC-authored meshlet initialization and offset clears.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::core::{Result, s};

use crate::descriptor::View;
use crate::host::HostList;

pub(crate) const BYTES: u64 = 16;
const OFFSET_THREADS: u32 = 64;
const SOURCE: &str = include_str!("meshlet_clear.hlsl");

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pass {
    Counter,
    Offsets,
}

impl Pass {
    pub(crate) fn from_hash(hash: &str) -> Option<Self> {
        match hash {
            "1f32b2302bce7ce4" => Some(Self::Counter),
            "91b10a73e48b2192" => Some(Self::Offsets),
            _ => None,
        }
    }

    pub(crate) fn enabled(self) -> bool {
        match mode() {
            Mode::Off => false,
            Mode::Counter => self == Self::Counter,
            Mode::Both => true,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Counter => "PC meshlet counter clear",
            Self::Offsets => "PC meshlet offset clear",
        }
    }

    fn shader(self) -> &'static [u8] {
        match self {
            Self::Counter => include_bytes!(concat!(env!("OUT_DIR"), "/init_counter.dxil")),
            Self::Offsets => include_bytes!(concat!(env!("OUT_DIR"), "/clear_offsets.dxil")),
        }
    }

    /// The title offset shader clears one float4 per thread up to its root
    /// constant. Extra groups on Y or Z may repeat writes, so use the title
    /// path for those shapes. Only the one known counter dispatch is replaced.
    pub(crate) fn work(self, groups: [u32; 3], limit: Option<u32>) -> Option<Clear> {
        let (count, threads) = match (self, groups) {
            (Self::Counter, [1, 1, 1]) => (1, 1),
            (Self::Offsets, [x @ 1..=65_535, 1, 1]) => (limit?.min(x * OFFSET_THREADS), OFFSET_THREADS),
            _ => return None,
        };
        (count != 0).then_some(Clear { pass: self, count, groups: count.div_ceil(threads) })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Clear {
    pass: Pass,
    count: u32,
    groups: u32,
}

pub(crate) struct Pipeline {
    root: ID3D12RootSignature,
    pipeline: ID3D12PipelineState,
}

impl Pipeline {
    pub(crate) fn new(device: &ID3D12Device, pass: Pass) -> Result<Self> {
        let mut compiled = None;
        let bytes = pass.shader();
        // SAFETY: the source and names live through compilation. The output
        // pointer is local, and the shader bytes live through PSO creation.
        unsafe {
            let bytes = if bytes.is_empty() {
                let entry = match pass {
                    Pass::Counter => s!("init_counter"),
                    Pass::Offsets => s!("clear_offsets"),
                };
                D3DCompile(
                    SOURCE.as_ptr().cast(), SOURCE.len(), s!("PC meshlet clear"),
                    None, None, entry, s!("cs_5_1"), 0, 0, &mut compiled, None,
                )?;
                let code: &ID3DBlob = compiled.as_ref().ok_or_else(windows::core::Error::empty)?;
                std::slice::from_raw_parts(code.GetBufferPointer().cast(), code.GetBufferSize())
            } else {
                bytes
            };
            let root: ID3D12RootSignature = device.CreateRootSignature(0, bytes)?;
            let pipeline: ID3D12PipelineState = device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
                pRootSignature: std::mem::transmute_copy(&root),
                CS: D3D12_SHADER_BYTECODE {
                    pShaderBytecode: bytes.as_ptr().cast(),
                    BytecodeLength: bytes.len(),
                },
                ..Default::default()
            })?;
            crate::host::name(&pipeline, || pass.name().into());
            Ok(Self { root, pipeline })
        }
    }

    /// The aligned address covers count * 16 bytes in a writable buffer held
    /// through GPU execution. The pipeline was created for this clear's pass.
    pub(crate) fn record(&self, commands: &ID3D12GraphicsCommandList, address: u64, clear: &Clear) {
        // SAFETY: the caller supplies the open list and checked UAV range.
        unsafe {
            commands.SetComputeRootSignature(&self.root);
            commands.SetPipelineState(&self.pipeline);
            commands.SetComputeRootUnorderedAccessView(0, address);
            commands.SetComputeRoot32BitConstant(1, clear.count, 0);
            commands.Dispatch(clear.groups, 1, 1);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Off,
    Counter,
    Both,
}

fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        match std::env::var_os("VICTORY_PC_MESHLET_CLEAR") {
            Some(value) if value == "1" => Mode::Both,
            None if std::env::var_os("VICTORY_PC_COUNTER_CLEAR").is_some_and(|value| value == "1") => Mode::Counter,
            _ => Mode::Off,
        }
    })
}

pub(crate) fn enabled() -> bool {
    mode() != Mode::Off
}

static RECORDED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static FALLBACK: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

pub(crate) fn try_record(list: &HostList, pass: Pass, clear: Option<Clear>, view: Option<View>) -> bool {
    if clear.zip(view).and_then(|(clear, view)| record_view(list, &clear, &view)).is_some() {
        RECORDED[pass as usize].fetch_add(1, Relaxed);
        true
    } else {
        FALLBACK[pass as usize].fetch_add(1, Relaxed);
        false
    }
}

fn record_view(list: &HostList, clear: &Clear, view: &View) -> Option<()> {
    let bytes = BYTES * u64::from(clear.count);
    let (shadow, title) = crate::descriptor::host::pc_counter_target(view, bytes)?;
    let address = shadow.gpu(title);
    if address == 0 || !address.is_multiple_of(BYTES) {
        return None;
    }
    let host = crate::host::made_host()?;
    static PIPELINES: [OnceLock<Option<Pipeline>>; 2] = [const { OnceLock::new() }; 2];
    let name = clear.pass.name();
    let pipeline = PIPELINES[clear.pass as usize].get_or_init(|| Pipeline::new(&host.device, clear.pass).inspect_err(|error| {
        tracing::warn!(%error, pass = name, "PC meshlet pipeline unavailable. Using the translated dispatch.");
    }).ok()).as_ref()?;

    shadow.refresh(list, title, bytes);
    shadow.shader_writes(list, title, bytes);
    list.used_pipeline(name);
    #[cfg(feature = "diagnostics")]
    let pass = list.gpu_pass("dispatch", [clear.groups, 1, 1], || Some(name));
    pipeline.record(&list.list, address, clear);
    #[cfg(feature = "diagnostics")]
    drop(pass);
    Some(())
}

pub(crate) fn line() {
    for pass in [Pass::Counter, Pass::Offsets] {
        let recorded = RECORDED[pass as usize].swap(0, Relaxed);
        let fallback = FALLBACK[pass as usize].swap(0, Relaxed);
        if recorded != 0 || fallback != 0 {
            tracing::info!(recorded, fallback, "{}", pass.name());
        }
    }
}

#[cfg(test)]
#[test]
fn offset_clear_covers_only_the_title_dispatch_and_count() {
    let pass = Pass::Offsets;
    assert_eq!(pass.work([4, 1, 1], Some(65)), Some(Clear { pass, count: 65, groups: 2 }));
    assert_eq!(pass.work([1, 1, 1], Some(65)), Some(Clear { pass, count: 64, groups: 1 }));
    for (shape, count) in [([0, 1, 1], Some(1)), ([1, 2, 1], Some(1)), ([1, 1, 1], Some(0)), ([1, 1, 1], None)] {
        assert_eq!(pass.work(shape, count), None);
    }
}
