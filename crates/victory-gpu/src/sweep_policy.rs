//! When to make the GPU idle for periodic cleanup if it stays busy.

pub(crate) const FORCED_SWEEP_MS: u64 = 1_500;
const CALM_SWEEP_MS: u64 = 15_000;
const PRESSURE_SAMPLE_MS: u64 = 500;

pub(crate) struct SweepPressure {
    next_sample_ms: u64,
    pressured: bool,
}

impl SweepPressure {
    pub(crate) const fn new() -> Self {
        Self {
            next_sample_ms: 0,
            pressured: true,
        }
    }

    /// Measure pressure only when it could make a sweep run sooner. A GPU
    /// that stays busy still gets a sweep periodically even with room left.
    pub(crate) fn force_due(
        &mut self,
        now_ms: u64,
        elapsed_ms: u64,
        sample: impl FnOnce() -> bool,
    ) -> bool {
        if elapsed_ms <= FORCED_SWEEP_MS {
            return false;
        }
        if elapsed_ms >= CALM_SWEEP_MS {
            return true;
        }
        if now_ms >= self.next_sample_ms {
            self.pressured = sample();
            self.next_sample_ms = now_ms.saturating_add(PRESSURE_SAMPLE_MS);
        }
        self.pressured
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_gpu_with_room_can_run_until_the_calm_deadline() {
        let mut pressure = SweepPressure::new();
        let no_sample = || panic!("pressure is irrelevant at this deadline");
        assert!(!pressure.force_due(6_500, 1_500, no_sample));
        assert!(!pressure.force_due(6_501, 1_501, || false));
        assert!(!pressure.force_due(19_999, 14_999, || false));
        assert!(pressure.force_due(20_000, 15_000, no_sample));
    }

    #[test]
    fn growing_pressure_restores_the_short_interval() {
        let mut pressure = SweepPressure::new();
        assert!(!pressure.force_due(2_000, 2_000, || false));
        assert!(!pressure.force_due(2_499, 2_499, || panic!("previous sample is still fresh")));
        assert!(pressure.force_due(2_500, 2_500, || true));
        // A sweep already ran, so continued pressure alone can't drain again.
        assert!(!pressure.force_due(2_501, 1, || panic!("a sweep just ran")));
        assert!(pressure.force_due(4_001, 1_501, || true));
        assert!(!pressure.force_due(4_501, 2_001, || false));
    }
}
