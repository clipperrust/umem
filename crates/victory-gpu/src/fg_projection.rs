//! D3D row-vector perspective matrices for Streamline's temporal constants.

use crate::framegen_depth::{self, INFINITE, INVERTED};

pub(crate) const IDENTITY: [[f32; 4]; 4] = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
    [0.0, 0.0, 0.0, 1.0],
];

pub(crate) fn generated_frames(multiplier: u32, device_max: u32) -> u32 {
    (multiplier.clamp(2, 6) - 1).min(device_max.clamp(1, 5))
}

/// Leave headroom for base rendering and avoid thrashing around the limit.
pub(crate) fn pause_for_video_memory(paused: bool, budget: u64, used: u64) -> bool {
    if budget == 0 {
        return paused;
    }
    let free = budget.saturating_sub(used);
    if paused {
        free < (512_u64 << 20).max(budget / 6)
    } else {
        free <= (256_u64 << 20).max(budget / 10)
    }
}

#[cfg(test)]
#[test]
fn frame_generation_resumes_only_after_budget_recovers() {
    let gib = 1_u64 << 30;
    let budget = 8 * gib;
    assert!(!pause_for_video_memory(false, budget, 7 * gib));
    assert!(pause_for_video_memory(false, budget, budget * 9 / 10 + 1));
    assert!(pause_for_video_memory(true, budget, 7 * gib));
    assert!(!pause_for_video_memory(true, budget, 6 * gib));
    assert!(pause_for_video_memory(false, budget, 9 * gib));
    assert!(pause_for_video_memory(true, 0, 0));
}

pub(crate) struct Projection {
    pub forward: [[f32; 4]; 4],
    pub inverse: [[f32; 4]; 4],
    pub near: f32,
    pub far: f32,
    pub aspect: f32,
}

pub(crate) fn perspective(
    near: f32,
    far: f32,
    fov: f32,
    size: [u32; 2],
    flags: u32,
) -> Option<Projection> {
    if !framegen_depth::valid(near, far, flags)
        || !(fov > 0.0 && fov < std::f32::consts::PI)
        || size.contains(&0)
    {
        return None;
    }
    let (near, far) = (f64::from(near.min(far)), f64::from(near.max(far)));
    let aspect = f64::from(size[0]) / f64::from(size[1]);
    let y = 1.0 / (f64::from(fov) * 0.5).tan();
    let x = y / aspect;
    let (a, b) = match (flags & INFINITE != 0, flags & INVERTED != 0) {
        (false, false) => (far / (far - near), -(near * far) / (far - near)),
        (false, true) => (-near / (far - near), (near * far) / (far - near)),
        (true, false) => (1.0, -near),
        (true, true) => (0.0, near),
    };
    let f32_matrix = |m: [[f64; 4]; 4]| m.map(|r| r.map(|x| x as f32));
    let forward = f32_matrix([
        [x, 0.0, 0.0, 0.0],
        [0.0, y, 0.0, 0.0],
        [0.0, 0.0, a, 1.0],
        [0.0, 0.0, b, 0.0],
    ]);
    let inverse = f32_matrix([
        [1.0 / x, 0.0, 0.0, 0.0],
        [0.0, 1.0 / y, 0.0, 0.0],
        [0.0, 0.0, 0.0, 1.0 / b],
        [0.0, 0.0, 1.0, -a / b],
    ]);
    forward
        .iter()
        .chain(&inverse)
        .flatten()
        .all(|v| v.is_finite())
        .then_some(Projection {
            forward,
            inverse,
            near: near as f32,
            far: far.min(f64::from(f32::MAX)) as f32,
            aspect: aspect as f32,
        })
}

#[cfg(test)]
#[test]
fn finite_and_infinite_depth_match_the_title_flags() {
    for flags in [0, INVERTED, INFINITE, INFINITE | INVERTED] {
        let far = if flags & INFINITE == 0 {
            900.0
        } else {
            f32::INFINITY
        };
        let p = perspective(0.25, far, 1.0, [1600, 900], flags).unwrap();
        assert!(p.far.is_finite());
        assert_eq!(p.near, 0.25);
        assert!((p.aspect - 1600.0 / 900.0).abs() < 1e-6);
        let depth = |z| p.forward[2][2] + p.forward[3][2] / z;
        let near_depth = f32::from(flags & INVERTED != 0);
        assert!((depth(p.near) - near_depth).abs() < 1e-6);
        assert!((depth(far) - (1.0 - near_depth)).abs() < 1e-6);
        for (i, row) in p.forward.iter().enumerate() {
            for j in 0..4 {
                let v: f32 = row.iter().zip(&p.inverse).map(|(a, b)| a * b[j]).sum();
                assert!((v - IDENTITY[i][j]).abs() < 1e-6);
            }
        }
    }
    assert!(perspective(0.0, 900.0, 1.0, [1600, 900], 0).is_none());
    assert!(perspective(0.25, 900.0, f32::NAN, [1600, 900], 0).is_none());
}

#[cfg(test)]
#[test]
fn multiplier_respects_the_requested_and_driver_limits() {
    assert_eq!(generated_frames(2, 1), 1);
    assert_eq!(generated_frames(6, 1), 1);
    assert_eq!(generated_frames(4, 5), 3);
    assert_eq!(generated_frames(6, 3), 3);
    assert_eq!(generated_frames(0, 0), 1);
    assert_eq!(generated_frames(u32::MAX, u32::MAX), 5);
}
