//! Inputs passed from the temporal upscaler to the presenter in GPU submission order.

use std::path::Path;
use std::sync::{Arc, Mutex};

pub(crate) mod fsr;

#[derive(Clone, Copy)]
pub struct Camera {
    pub render: [u32; 2],
    pub output: [u32; 2],
    pub jitter: [f32; 2],
    pub motion_scale: [f32; 2],
    pub frame_ms: f32,
    pub near: f32,
    pub far: f32,
    pub fov: f32,
    pub metres_per_unit: f32,
    pub flags: u32,
    pub reset: bool,
    pub dlss: bool,
    pub settings_generation: u32,
}

#[derive(Clone)]
pub(crate) struct Inputs {
    pub depth: Arc<crate::resource::HostTexture>,
    pub motion: Arc<crate::resource::HostTexture>,
    pub camera: Camera,
    pub dlss_generation: Option<[Arc<crate::streamline::fg::Copy>; 2]>,
}

static SUBMITTED: Mutex<Option<Inputs>> = Mutex::new(None);

pub fn initialize(amd_dir: &Path) {
    if std::env::var("VICTORY_FRAMEGEN").as_deref() == Ok("fsr")
        && let Err(error) = fsr::load(amd_dir)
    {
        tracing::warn!(%error, "FSR frame generation unavailable; ordinary presentation is active");
    }
}

pub(crate) fn enabled() -> bool {
    fsr::loaded() || crate::streamline::fg::enabled()
}

pub(crate) fn submitted(inputs: Inputs) {
    *SUBMITTED.lock().unwrap_or_else(|e| e.into_inner()) = Some(inputs);
}

pub(crate) fn take() -> Option<Inputs> {
    SUBMITTED.lock().unwrap_or_else(|e| e.into_inner()).take()
}

impl Camera {
    pub(crate) fn valid(self, size: [u32; 2]) -> bool {
        self.output == size
            && self
                .render
                .into_iter()
                .zip(size)
                .all(|(r, out)| r > 0 && r <= out)
            && self
                .jitter
                .iter()
                .chain(&self.motion_scale)
                .all(|value| value.is_finite())
            && self.frame_ms.is_finite()
            && self.frame_ms > 0.0
            && crate::framegen_depth::valid(self.near, self.far, self.flags)
            && self.fov > 0.0
            && self.fov < std::f32::consts::PI
    }
}
