//! Pressure policies for reusable host caches and submission admission.
//! Resources referenced by GPU work remain owned until completion.

const MIB: u64 = 1 << 20;

/// Keep the required mirror when admitting an optional second copy would
/// cross the physical RAM or commit reserve. VODKA v0.7.0's RAM floor,
/// applied here to second copies that themselves use system memory.
pub fn can_add_host_mirror(headroom: Option<u64>, bytes: u64) -> bool {
    const FLOOR: u64 = 1536 * MIB;
    headroom.is_none_or(|free| free.saturating_sub(bytes) >= FLOOR)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Pressure {
    #[default]
    Normal,
    Low,
    Critical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Policy {
    pub windows: u64,
    pub staging: u64,
    pub snapshots: u64,
    /// Minimum idle time before a resource can be selected under budget pressure.
    pub idle_ms: u64,
    pub prefetch: u64,
    pub staging_spares: usize,
    /// Idle GPU texture heaps retained under host memory pressure.
    pub gpu_texture_spares: Option<usize>,
    pub upload_scratch: u64,
    /// Idle buffers that hold a submission's private upload bytes.
    pub submission_uploads: u64,
    /// Active upload bytes at which the next submission waits for a landing.
    pub in_flight_uploads: u64,
    /// Oversized read-back buffers can shrink after a sustained demand drop.
    pub readback_cache: u64,
    /// Shared idle CPU buffers for reading and detiling texture data.
    pub texture_read_scratch: usize,
    /// Target for completed host lists kept for reuse.
    pub idle_lists: usize,
    pub allocator_resets: u32,
}

impl Policy {
    /// Strong local-budget pressure can release idle GPU heaps even when
    /// the host still has RAM and commit available.
    pub fn gpu_heap_spares(self, local_memory: Option<(u64, u64)>) -> Option<usize> {
        if local_memory.is_some_and(|(budget, used)| {
            budget != 0 && u128::from(used) * 100 >= u128::from(budget) * 90
        }) {
            Some(0)
        } else {
            self.gpu_texture_spares
        }
    }

    pub fn wait_for_uploads(self, active: u64) -> bool {
        active >= self.in_flight_uploads
    }

    /// Trim a pool ordered oldest first. Let brief bursts reuse their lists,
    /// and release very old lists even when the pool is below its target.
    pub fn idle_list_trim_count<T>(self, lists: &[T], now_ms: u64, returned_ms: impl Fn(&T) -> u64) -> usize {
        let age = |list: &T| now_ms.saturating_sub(returned_ms(list));
        let old = lists.partition_point(|list| age(list) >= self.idle_ms);
        let expired = lists[..old].partition_point(|list| age(list) >= 30_000);
        old.min(lists.len().saturating_sub(self.idle_lists)).max(expired)
    }

    /// A texture larger than the staging budget may proceed on its own.
    /// The same reservation lifetime still prevents other prefetch from
    /// consuming memory until that upload releases its buffer.
    pub fn speculative_staging_limit(self, requested: u64) -> u64 {
        self.staging.max(requested)
    }
}

/// Low-memory upload buckets limit rounding waste while allowing reuse
/// between submissions with similar sizes.
pub fn submission_upload_capacity(bytes: u64) -> Option<u64> {
    const BUCKET: u64 = 8 * MIB;
    bytes.max(BUCKET).checked_next_multiple_of(BUCKET)
}

/// Choose a new read-back capacity. Zero means release the idle buffer.
/// Require a twofold gap before shrinking so small fluctuations can reuse
/// the current buffer.
pub fn readback_resize(
    capacity: u64,
    requested: u64,
    since_large_ms: u64,
    policy: Option<Policy>,
) -> Option<u64> {
    let size = requested.checked_next_multiple_of(16 * MIB)?;
    if size > capacity {
        return Some(size);
    }
    let policy = policy?;
    (capacity > policy.readback_cache
        && size <= capacity / 2
        && since_large_ms >= policy.idle_ms)
        .then_some(size)
}

/// Maximum resets before replacing an allocator. An explicit zero disables
/// recycling. A positive override can make the pressure policy more aggressive.
pub fn allocator_interval(configured: Option<u32>, policy: Option<Policy>) -> Option<u32> {
    let adaptive = policy.map(|p| p.allocator_resets);
    match (configured, adaptive) {
        (Some(0), _) => None,
        (Some(configured), Some(adaptive)) => Some(configured.min(adaptive)),
        (Some(configured), None) => Some(configured),
        (None, adaptive) => adaptive,
    }
}

impl Pressure {
    /// Use the tighter headroom and recover gradually to avoid cache churn.
    pub fn update(self, free_ram: u64, free_commit: u64) -> Self {
        let room = free_ram.min(free_commit) / MIB;
        match self {
            _ if room <= 1536 => Self::Critical,
            Self::Critical if room < 2560 => Self::Critical,
            _ if room <= 3072 => Self::Low,
            Self::Normal => Self::Normal,
            _ if room < 4608 => Self::Low,
            _ => Self::Normal,
        }
    }

    pub const fn policy(self) -> Policy {
        let (windows, staging, snapshots, idle_ms, prefetch, upload_scratch, submission_uploads, in_flight_uploads, readback_cache, allocator_resets) = match self {
            Self::Normal => (1024, 384, 128, 5000, 64, 128, 256, 512, 192, 128),
            Self::Low => (512, 192, 32, 2500, 32, 64, 128, 256, 96, 48),
            Self::Critical => (256, 64, 0, 2000, 16, 0, 64, 128, 32, 16),
        };
        Policy {
            windows: windows * MIB,
            staging: staging * MIB,
            snapshots: snapshots * MIB,
            idle_ms,
            prefetch: prefetch * MIB,
            staging_spares: if matches!(self, Self::Critical) { 0 } else { 1 },
            gpu_texture_spares: match self {
                Self::Normal => None,
                Self::Low => Some(2),
                Self::Critical => Some(0),
            },
            upload_scratch: upload_scratch * MIB,
            submission_uploads: submission_uploads * MIB,
            in_flight_uploads: in_flight_uploads * MIB,
            readback_cache: readback_cache * MIB,
            texture_read_scratch: match self {
                Self::Normal => 32 << 20,
                Self::Low => 16 << 20,
                Self::Critical => 8 << 20,
            },
            idle_lists: match self {
                Self::Normal => 256,
                Self::Low => 192,
                Self::Critical => 128,
            },
            allocator_resets,
        }
    }
}

/// CPU read buffers move out of this pool while a caller fills or reads them.
#[derive(Default)]
pub struct TextureReadPool {
    idle: Vec<Vec<u8>>,
    bytes: usize,
}

impl TextureReadPool {
    pub const fn new() -> Self {
        Self { idle: Vec::new(), bytes: 0 }
    }

    /// Move out the smallest buffer that fits. When none fits, take the
    /// largest candidate so growing requests do not accumulate tiny buffers.
    pub fn take(&mut self, size: usize) -> Vec<u8> {
        let index = self.idle.iter().enumerate()
            .filter(|(_, buffer)| buffer.capacity() >= size)
            .min_by_key(|(_, buffer)| buffer.capacity())
            .map(|(index, _)| index)
            .or_else(|| self.idle.iter().enumerate()
                .max_by_key(|(_, buffer)| buffer.capacity())
                .map(|(index, _)| index));
        let Some(index) = index else {
            return Vec::new();
        };
        let buffer = self.idle.remove(index);
        self.bytes -= buffer.capacity();
        buffer
    }

    /// Return an allocation that does not fit so callers can free it outside
    /// a pool lock.
    pub fn put(&mut self, buffer: Vec<u8>, limit: usize) -> Option<Vec<u8>> {
        let bytes = buffer.capacity();
        if bytes == 0 || bytes > limit.saturating_sub(self.bytes) {
            return Some(buffer);
        }
        self.bytes += bytes;
        self.idle.push(buffer);
        None
    }

    /// Release older buffers first. None of these is checked out by a caller.
    pub fn trim(&mut self, limit: usize) -> Vec<Vec<u8>> {
        let mut count = 0;
        while self.bytes > limit {
            self.bytes -= self.idle[count].capacity();
            count += 1;
        }
        self.idle.drain(..count).collect()
    }
}

/// An access bit per second, with the newest second in the high bits.
/// Repeated reads in one second set the same bit.
pub fn note_activity(previous: u64, second: u64) -> u64 {
    let last = previous >> 8;
    if second < last {
        let age = last - second;
        return if age < 8 { previous | (1 << age) } else { previous };
    }
    let age = second - last;
    let history = if age < 8 { ((previous & 255) << age) & 255 } else { 0 };
    (second << 8) | history | 1
}

pub fn recent_activity(history: u64, second: u64) -> u32 {
    let age = second.saturating_sub(history >> 8);
    if age < 8 { ((history & 255) << age & 255).count_ones() } else { 0 }
}

/// Start trimming at 90% usage and aim for 85% until usage recovers.
pub fn local_trim(budget: u64, used: u64, trimming: bool) -> u64 {
    if budget == 0 {
        return 0;
    }
    let fraction = |pct| (u128::from(budget) * pct / 100) as u64;
    if trimming || used >= fraction(90u128) {
        used.saturating_sub(fraction(85u128))
    } else {
        0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lifetime {
    Busy,
    Recent,
    Idle,
    Expired,
}

#[derive(Clone, Copy, Debug)]
pub struct Entry {
    pub used: u64,
    pub bytes: u64,
    pub local_bytes: u64,
    pub activity: u32,
    pub lifetime: Lifetime,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Selection {
    pub indices: Vec<usize>,
    pub reclaimed: u64,
    pub remaining: u64,
    pub local_reclaimed: u64,
}

/// Removes expired entries first, then colder entries that can help the
/// relevant budget. Busy and probationary entries remain charged.
pub fn select(entries: &[Entry], target: u64, local_to_trim: u64) -> Selection {
    let total = entries.iter().map(|entry| entry.bytes).fold(0, u64::saturating_add);
    let mut remaining = total;
    let mut local_reclaimed = 0u64;
    let mut indices = Vec::new();
    let mut idle = Vec::new();
    for (i, entry) in entries.iter().enumerate() {
        match entry.lifetime {
            Lifetime::Expired => {
                indices.push(i);
                remaining = remaining.saturating_sub(entry.bytes);
                local_reclaimed = local_reclaimed.saturating_add(entry.local_bytes);
            }
            Lifetime::Idle => idle.push(i),
            _ => {}
        }
    }
    if remaining > target || local_reclaimed < local_to_trim {
        idle.sort_unstable_by_key(|&i| (entries[i].activity, entries[i].used, i));
        for i in idle {
            let entry = &entries[i];
            if (remaining > target && entry.bytes != 0)
                || (local_reclaimed < local_to_trim && entry.local_bytes != 0)
            {
                indices.push(i);
                remaining = remaining.saturating_sub(entry.bytes);
                local_reclaimed = local_reclaimed.saturating_add(entry.local_bytes);
            }
            if remaining <= target && local_reclaimed >= local_to_trim {
                break;
            }
        }
    }
    Selection { indices, reclaimed: total - remaining, remaining, local_reclaimed }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optional_mirrors_keep_a_reserve_after_the_allocation() {
        assert!(can_add_host_mirror(None, 256 * MIB));
        assert!(can_add_host_mirror(Some(1792 * MIB), 256 * MIB));
        assert!(!can_add_host_mirror(Some(1792 * MIB - 1), 256 * MIB));
        assert!(!can_add_host_mirror(Some(1024 * MIB), u64::MAX));
    }

    #[test]
    fn cache_heat_counts_distinct_seconds_and_decays() {
        let first = note_activity(0, 10);
        assert_eq!(note_activity(first, 10), first);
        let hot = note_activity(note_activity(first, 12), 13);
        assert_eq!(recent_activity(hot, 13), 3);
        assert_eq!(recent_activity(note_activity(hot, 11), 13), 4);
        assert_eq!(recent_activity(hot, 18), 2);
        assert_eq!(recent_activity(hot, 21), 0);
    }

    #[test]
    fn local_pressure_has_hysteresis_and_skips_host_only_buffers() {
        assert_eq!(local_trim(1000, 899, false), 0);
        assert_eq!(local_trim(1000, 900, false), 50);
        assert_eq!(local_trim(1000, 880, true), 30);
        assert_eq!(local_trim(1000, 850, true), 0);
        assert_eq!(local_trim(0, 1000, true), 0);
        let entry = |bytes, local_bytes, activity, lifetime| Entry { used: 0, bytes, local_bytes, activity, lifetime };
        let cache = [
            entry(50, 0, 0, Lifetime::Idle),
            entry(50, 50, 5, Lifetime::Idle),
            entry(0, 50, 1, Lifetime::Idle),
            entry(50, 50, 0, Lifetime::Busy),
            entry(0, 50, 0, Lifetime::Recent),
        ];
        assert_eq!(select(&cache, 150, 50).indices, vec![2]);
        assert_eq!(select(&cache, 100, 50).indices, vec![0, 2]);
        assert_eq!(select(&cache, 0, 200).indices, vec![0, 2, 1]);
    }

    #[test]
    fn idle_gpu_heaps_respond_to_either_budget() {
        let budget = 8 * 1024 * MIB;
        let near_budget = Some((budget, budget * 9 / 10 + 1));
        assert_eq!(Pressure::Normal.policy().gpu_heap_spares(Some((budget, budget / 2))), None);
        assert_eq!(Pressure::Normal.policy().gpu_heap_spares(Some((0, 0))), None);
        assert_eq!(Pressure::Normal.policy().gpu_heap_spares(near_budget), Some(0));
        assert_eq!(Pressure::Low.policy().gpu_heap_spares(None), Some(2));
        assert_eq!(Pressure::Low.policy().gpu_heap_spares(near_budget), Some(0));
        assert_eq!(Pressure::Critical.policy().gpu_heap_spares(None), Some(0));
    }

    #[test]
    fn command_list_pool_trims_oldest_without_discarding_a_recent_burst() {
        let returned: Vec<_> = (0..512).map(|i| if i < 300 { 1000 } else { 4000 }).collect();
        let trim = |pressure: Pressure, lists: &[u64], now| {
            pressure.policy().idle_list_trim_count(lists, now, |&at| at)
        };
        assert_eq!(trim(Pressure::Normal, &returned, 4000), 0);
        assert_eq!(trim(Pressure::Normal, &returned, 6000), 256);
        assert_eq!(trim(Pressure::Critical, &returned, 5000), 300);
        assert_eq!(trim(Pressure::Critical, &returned, 6000), 384);
        assert_eq!(trim(Pressure::Normal, &returned[..8], 30_999), 0);
        assert_eq!(trim(Pressure::Normal, &returned[..8], 31_000), 8);
    }

    #[test]
    fn pressure_accounts_for_commit_and_recovers_with_hysteresis() {
        let normal = Pressure::Normal;
        let low = normal.update(8 * 1024 * MIB, 2700 * MIB);
        assert_eq!(low, Pressure::Low);
        let critical = low.update(1024 * MIB, 12 * 1024 * MIB);
        assert_eq!(critical, Pressure::Critical);
        assert_eq!(critical.update(2400 * MIB, 5000 * MIB), critical);
        assert_eq!(critical.update(2700 * MIB, 5000 * MIB), low);
        assert_eq!(low.update(5000 * MIB, 5000 * MIB), normal);
    }

    #[test]
    fn allocator_recycling_tightens_under_pressure_and_respects_opt_out() {
        assert_eq!(allocator_interval(None, None), None);
        assert_eq!(allocator_interval(Some(64), None), Some(64));
        for (pressure, resets, scratch) in [
            (Pressure::Normal, 128, 128),
            (Pressure::Low, 48, 64),
            (Pressure::Critical, 16, 0),
        ] {
            let policy = pressure.policy();
            assert_eq!(policy.upload_scratch, scratch * MIB);
            let policy = Some(policy);
            assert_eq!(allocator_interval(None, policy), Some(resets));
            assert_eq!(allocator_interval(Some(64), policy), Some(64.min(resets)));
            assert_eq!(allocator_interval(Some(8), policy), Some(8));
            assert_eq!(allocator_interval(Some(0), policy), None);
        }
    }

    #[test]
    fn submission_uploads_use_small_buckets_and_decreasing_idle_caps() {
        assert_eq!(submission_upload_capacity(1), Some(8 * MIB));
        assert_eq!(submission_upload_capacity(64 * MIB), Some(64 * MIB));
        assert_eq!(submission_upload_capacity(65 * MIB), Some(72 * MIB));
        assert_eq!(submission_upload_capacity(u64::MAX), None);
        assert_eq!(
            [Pressure::Normal, Pressure::Low, Pressure::Critical]
                .map(|band| band.policy().submission_uploads / MIB),
            [256, 128, 64]
        );
    }

    #[test]
    fn admission_waits_for_uploads_at_the_current_pressure_threshold() {
        for (pressure, threshold) in [
            (Pressure::Normal, 512 * MIB),
            (Pressure::Low, 256 * MIB),
            (Pressure::Critical, 128 * MIB),
        ] {
            let policy = pressure.policy();
            assert!(!policy.wait_for_uploads(0));
            assert!(!policy.wait_for_uploads(threshold - 1));
            assert!(policy.wait_for_uploads(threshold));
            assert!(policy.wait_for_uploads(768 * MIB));
        }
    }

    #[test]
    fn speculative_staging_reservations_survive_until_released() {
        use crate::budget::Budget;

        let policy = Pressure::Critical.policy();
        let staging = Budget::new("test staging", policy.speculative_staging_limit(0));
        let first = staging.try_reserve(40 * MIB).unwrap();
        assert!(staging.try_reserve(25 * MIB).is_none());

        let large_size = 96 * MIB;
        staging.set_limit(policy.speculative_staging_limit(large_size));
        assert!(staging.try_reserve(large_size).is_none());
        drop(first);
        let large = staging.try_reserve(large_size).unwrap();
        staging.set_limit(policy.speculative_staging_limit(8 * MIB));
        assert!(staging.try_reserve(8 * MIB).is_none());
        drop(large);
        assert!(staging.try_reserve(8 * MIB).is_some());
    }

    #[test]
    fn texture_read_scratch_reuses_the_smallest_fit_and_caps_idle_bytes() {
        let mut pool = TextureReadPool::new();
        let small = Vec::with_capacity(8);
        let large = Vec::with_capacity(24);
        let limit = small.capacity() + large.capacity();
        let small_capacity = small.capacity();
        let large_capacity = large.capacity();
        assert!(pool.put(large, limit).is_none());
        assert!(pool.put(small, limit).is_none());
        assert!(pool.put(Vec::with_capacity(1), limit).is_some());
        let checked_out = pool.take(8);
        assert_eq!(checked_out.capacity(), small_capacity);
        assert_eq!(pool.trim(0)[0].capacity(), large_capacity);
        assert!(pool.take(8).is_empty());
        assert!(pool.put(checked_out, 0).is_some());
    }

    #[test]
    fn readback_grows_on_demand_and_shrinks_only_after_a_sustained_drop() {
        let critical = Some(Pressure::Critical.policy());
        let normal = Some(Pressure::Normal.policy());
        assert_eq!(readback_resize(0, 17 * MIB, 0, None), Some(32 * MIB));
        assert_eq!(readback_resize(128 * MIB, 145 * MIB, 0, critical), Some(160 * MIB));
        assert_eq!(readback_resize(128 * MIB, 17 * MIB, 1999, critical), None);
        assert_eq!(readback_resize(128 * MIB, 17 * MIB, 2000, critical), Some(32 * MIB));
        assert_eq!(readback_resize(128 * MIB, 65 * MIB, 5000, critical), None);
        assert_eq!(readback_resize(128 * MIB, 0, 5000, critical), Some(0));
        assert_eq!(readback_resize(128 * MIB, 0, 5000, normal), None);
        assert_eq!(readback_resize(128 * MIB, 0, 5000, None), None);
        assert_eq!(readback_resize(128 * MIB, u64::MAX, 0, critical), None);
    }

    #[test]
    fn busy_and_recent_bytes_count_towards_target_without_being_evicted() {
        let entry = |used, bytes, lifetime| Entry {
            used,
            bytes,
            local_bytes: 0,
            activity: 0,
            lifetime,
        };
        let cache = [
            entry(0, 800, Lifetime::Busy),
            entry(5, 100, Lifetime::Idle),
            entry(3, 75, Lifetime::Idle),
            entry(0, 25, Lifetime::Expired),
            entry(6, 200, Lifetime::Recent),
        ];
        assert_eq!(
            select(&cache, 1100, 0),
            Selection {
                indices: vec![3, 2],
                reclaimed: 100,
                remaining: 1100,
                local_reclaimed: 0,
            }
        );
        assert_eq!(select(&cache, 2000, 0).indices, vec![3]);
        assert_eq!(
            select(&cache, 0, 0),
            Selection {
                indices: vec![3, 2, 1],
                reclaimed: 200,
                remaining: 1000,
                local_reclaimed: 0,
            }
        );
    }
}
