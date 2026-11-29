//! Budget for reusable host caches. Live title allocations and resources
//! referenced by recorded or in-flight GPU work are outside its control.

const MIB: u64 = 1 << 20;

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
    pub trim_scratch: bool,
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
        let (windows, staging, snapshots, idle_ms, prefetch) = match self {
            Self::Normal => (1024, 384, 128, 5000, 64),
            Self::Low => (512, 192, 32, 2500, 32),
            Self::Critical => (256, 64, 0, 2000, 16),
        };
        Policy {
            windows: windows * MIB,
            staging: staging * MIB,
            snapshots: snapshots * MIB,
            idle_ms,
            prefetch: prefetch * MIB,
            staging_spares: if matches!(self, Self::Critical) { 0 } else { 1 },
            trim_scratch: matches!(self, Self::Critical),
        }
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
    pub lifetime: Lifetime,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Selection {
    pub indices: Vec<usize>,
    pub reclaimed: u64,
    pub remaining: u64,
}

/// Removes expired entries, then the oldest eligible entries until the whole
/// cache fits the target. Busy and recently used bytes count against it.
pub fn select(entries: &[Entry], target: u64) -> Selection {
    let total = entries
        .iter()
        .map(|entry| entry.bytes)
        .fold(0, u64::saturating_add);
    let mut remaining = total;
    let mut indices = Vec::new();
    let mut idle = Vec::new();
    for (i, entry) in entries.iter().enumerate() {
        match entry.lifetime {
            Lifetime::Expired => {
                indices.push(i);
                remaining = remaining.saturating_sub(entry.bytes);
            }
            Lifetime::Idle if entry.bytes != 0 => idle.push(i),
            _ => {}
        }
    }
    if remaining > target {
        idle.sort_unstable_by_key(|&i| (entries[i].used, i));
        for i in idle {
            indices.push(i);
            remaining = remaining.saturating_sub(entries[i].bytes);
            if remaining <= target {
                break;
            }
        }
    }
    Selection {
        indices,
        reclaimed: total - remaining,
        remaining,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn busy_and_recent_bytes_count_towards_target_without_being_evicted() {
        let entry = |used, bytes, lifetime| Entry {
            used,
            bytes,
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
            select(&cache, 1100),
            Selection {
                indices: vec![3, 2],
                reclaimed: 100,
                remaining: 1100
            }
        );
        assert_eq!(select(&cache, 2000).indices, vec![3]);
        assert_eq!(
            select(&cache, 0),
            Selection {
                indices: vec![3, 2, 1],
                reclaimed: 200,
                remaining: 1000
            }
        );
    }
}
