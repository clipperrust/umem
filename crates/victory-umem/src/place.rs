//! Where each region of the title's memory lives on a PC, and what that
//! costs: a model to decide with now and to check against runs later.
//!
//! On the console the CPU and GPU share one memory. A PC is one of:
//!
//! - **unified** (`D3D12_FEATURE_DATA_ARCHITECTURE1::UMA`, an integrated
//!   GPU such as AMD's Strix Halo): one memory, as the console; the GPU
//!   reads the title's bytes where they lie and nothing need be copied,
//!   except textures in the console's tiling, which a PC GPU cannot sample;
//! - **discrete**: system memory and the card's, joined by the bus, which is
//!   some 30 times slower than the card's own memory (PCIe 4.0 x16 about
//!   32 GB/s, an RX 7900 XTX's memory about 960 GB/s). There a region the
//!   GPU reads about once a frame for each byte the CPU wrote costs the same
//!   bus bytes read where it lies as copied, without the copy's memory and
//!   CPU work; one it reads many times belongs in the card's memory, filled
//!   through a resizable BAR (the CPU writing the card's memory itself) where
//!   there is one and the CPU does not read it back, else copied as today.
//!
//! The numbers are a model, not measurements: [`Cost`] is what a placement
//! moves, so that two placements can be compared, and a run's counts can
//! say which one was right.

/// What kind of PC the adapter is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Architecture {
    /// A discrete card with memory of its own.
    Discrete,
    /// One memory, the GPU's caches not coherent with the CPU's.
    Unified,
    /// One memory, coherent caches (`CacheCoherentUMA`).
    CoherentUnified,
}

/// What [`place`] knows of the adapter.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Adapter {
    pub architecture: Architecture,
    /// Bytes of the card's memory the CPU may map (a resizable BAR,
    /// `D3D12_HEAP_TYPE_GPU_UPLOAD`) that may be given to regions; 0: none.
    pub bar_bytes: u64,
    /// GB/s between the PC's memory and the card's (one way).
    pub bus_gbps: f64,
}

impl Adapter {
    /// A discrete card on PCIe 4.0 x16 without a resizable BAR.
    pub fn discrete() -> Self {
        Self {
            architecture: Architecture::Discrete,
            bar_bytes: 0,
            bus_gbps: 32.0,
        }
    }

    /// A unified adapter (its bus is its memory: no copies cross one).
    pub fn unified(coherent: bool) -> Self {
        let architecture = if coherent {
            Architecture::CoherentUnified
        } else {
            Architecture::Unified
        };
        Self {
            architecture,
            bar_bytes: 0,
            bus_gbps: f64::INFINITY,
        }
    }

    pub fn is_unified(&self) -> bool {
        self.architecture != Architecture::Discrete
    }

    /// One line for the log: what the title's memory would be on this
    /// adapter.
    pub fn describe(&self) -> String {
        match self.architecture {
            Architecture::Discrete if self.bar_bytes > 0 => format!(
                "discrete GPU with a resizable BAR ({} MiB for regions): buffers the GPU reads about once read where they lie, \
                 hot ones written into the card's memory through the BAR, the rest copied; tiled textures converted",
                self.bar_bytes >> 20
            ),
            Architecture::Discrete => "discrete GPU without a resizable BAR: buffers the GPU reads about once read where they lie, \
                 the rest copied; tiled textures converted"
                .into(),
            Architecture::Unified | Architecture::CoherentUnified => format!(
                "unified memory ({}): every buffer and linear texture used where it lies, as on the console; only tiled textures converted",
                if self.architecture == Architecture::CoherentUnified { "coherent caches" } else { "caches not coherent" }
            ),
        }
    }
}

/// What a region of the title's memory is to the GPU.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Buffer,
    /// A texture laid out as a PC GPU reads one (rows, no tiling).
    LinearTexture,
    /// A texture in the console's tiling: converted before a PC GPU can
    /// sample it, wherever it lies.
    TiledTexture,
}

/// How a region is used in a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Use {
    pub kind: Kind,
    pub bytes: u64,
    /// Bytes of it the CPU (the title) wrote.
    pub cpu_written: u64,
    /// Bytes of it the GPU read (counting each read).
    pub gpu_read: u64,
    /// Whether shaders write it.
    pub gpu_writes: bool,
    /// Whether the title's CPU reads it (reads through a BAR are very slow).
    pub cpu_reads: bool,
}

/// Where a region lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Placement {
    /// The GPU reads (and writes) the title's own memory: no copy.
    InPlace,
    /// In the card's memory, filled by the CPU through the resizable BAR:
    /// no copy in the PC's memory, no upload command.
    Bar,
    /// A copy in the card's memory brought up to date from a mirror in the
    /// PC's memory by uploads (the layer's way today).
    Copy,
    /// Converted from the console's tiling into a host texture.
    Converted,
}

/// A region the GPU reads at most this many times a frame for each byte
/// the CPU wrote is read where it lies on a discrete card.
pub const READ_ONCE: u64 = 2;

/// Default live limit for opened title memory on Windows.
pub const DEFAULT_IN_PLACE_BYTES: u64 = 4096 << 20;

/// Engine-owned command-list arenas stay mapped for the process. Bound the
/// pinned bytes and share only when list uploads are recycled after execution.
pub fn admit_upload_arena(bytes: u64, held: u64, in_place_room: u64, asynchronous: bool) -> Result<(), &'static str> {
    const LIMIT: u64 = 64 << 20;
    if asynchronous {
        Err("submissions may still read recycled blocks")
    } else if bytes == 0 || bytes > LIMIT.saturating_sub(held).min(in_place_room) {
        Err("shared arena budget exhausted")
    } else {
        Ok(())
    }
}

/// The large graphics heap trial is limited to aligned 32-bit buffer views.
pub fn large_buffer_candidate(start: u64, bytes: u64) -> bool {
    const MIB: u64 = 1 << 20;
    start != 0
        && start.is_multiple_of(64 << 10)
        && bytes.is_multiple_of(64 << 10)
        && (128 * MIB..=256 * MIB).contains(&bytes)
        && start.checked_add(bytes).is_some_and(|end| end <= 1 << 32)
}

/// GPU upload buffers reserve whole 64 KiB allocation units.
pub fn bar_charge(bytes: u64) -> u64 {
    bytes.checked_next_multiple_of(1 << 16).unwrap_or(u64::MAX)
}

/// The host can open a read-only window with submissions in flight. Ordinary
/// buffers require synchronous submission until their hazards are tracked.
pub fn can_open_in_place(asynchronous: bool, window: bool) -> bool {
    !asynchronous || window
}

/// Where each of `uses` lives on `adapter`: tiled textures converted; on a
/// unified adapter everything else in place; on a discrete one, read-once
/// regions in place, shader-written ones copied (their reads stay in the
/// card's memory), the rest in the BAR, the most read for each byte first,
/// while it has room and the CPU does not read them, else copied.
pub fn place(adapter: &Adapter, uses: &[Use]) -> Vec<Placement> {
    place_with(adapter, uses, |_| true)
}

/// Plans for a host that can open some regions in place and has to copy or
/// use a GPU upload heap for the others.
pub fn place_with(adapter: &Adapter, uses: &[Use], in_place: impl Fn(usize) -> bool) -> Vec<Placement> {
    let mut out: Vec<Placement> = uses
        .iter()
        .enumerate()
        .map(|(index, u)| match u.kind {
            Kind::TiledTexture => Placement::Converted,
            _ if adapter.is_unified() && in_place(index) => Placement::InPlace,
            _ if u.gpu_writes || u.gpu_read == 0 => Placement::Copy,
            _ if in_place(index) && u.gpu_read <= u.cpu_written.saturating_mul(READ_ONCE) => Placement::InPlace,
            // decided below
            _ => Placement::Copy,
        })
        .collect();
    if adapter.is_unified() || adapter.bar_bytes == 0 {
        return out;
    }
    // The hot ones, most GPU reads for each byte they take first.
    let mut hot: Vec<usize> = (0..uses.len())
        .filter(|&i| {
            out[i] == Placement::Copy
                && !uses[i].gpu_writes
                && !uses[i].cpu_reads
                && uses[i].gpu_read != 0
                && uses[i].bytes > 0
        })
        .collect();
    hot.sort_by(|&a, &b| {
        let density = |i: usize| uses[i].gpu_read as f64 / uses[i].bytes as f64;
        density(b).total_cmp(&density(a)).then(a.cmp(&b))
    });
    let mut room = adapter.bar_bytes;
    for i in hot {
        let charge = bar_charge(uses[i].bytes);
        if charge <= room {
            room -= charge;
            out[i] = Placement::Bar;
        }
    }
    out
}

/// What a placement moves and holds in a frame.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Cost {
    /// Bytes across the bus.
    pub bus: u64,
    /// Bytes the CPU copies or converts (layer work on top of the title's).
    pub cpu_copied: u64,
    /// Bytes held in the PC's memory beside the title's own.
    pub ram_extra: u64,
    /// Bytes held in the card's memory.
    pub card: u64,
}

impl Cost {
    /// The bus's share of a frame, in milliseconds, on `adapter`.
    pub fn bus_ms(&self, adapter: &Adapter) -> f64 {
        self.bus as f64 / (adapter.bus_gbps * 1e9) * 1e3
    }
}

impl std::ops::Add for Cost {
    type Output = Cost;
    fn add(self, o: Cost) -> Cost {
        Cost {
            bus: self.bus.saturating_add(o.bus),
            cpu_copied: self.cpu_copied.saturating_add(o.cpu_copied),
            ram_extra: self.ram_extra.saturating_add(o.ram_extra),
            card: self.card.saturating_add(o.card),
        }
    }
}

/// What region `u` placed at `p` costs on `adapter`.
pub fn cost_of(adapter: &Adapter, u: &Use, p: Placement) -> Cost {
    let unified = adapter.is_unified();
    let across = |bytes: u64| if unified { 0 } else { bytes };
    match p {
        // The GPU's reads are the bus's (none on one memory).
        Placement::InPlace => Cost {
            bus: across(u.gpu_read),
            ..Cost::default()
        },
        // The CPU's writes cross once, into the card's memory.
        Placement::Bar => Cost {
            bus: u.cpu_written,
            cpu_copied: u.cpu_written,
            card: bar_charge(u.bytes),
            ..Cost::default()
        },
        // Today: a mirror in the PC's memory compared and copied, then
        // uploaded (written bytes twice through the CPU, once over the bus).
        Placement::Copy => Cost {
            bus: across(u.cpu_written),
            cpu_copied: u.cpu_written.saturating_mul(2),
            ram_extra: u.bytes,
            card: if unified { 0 } else { u.bytes },
        },
        // Detiled into staging, uploaded into a host texture.
        Placement::Converted => Cost {
            bus: across(u.cpu_written),
            cpu_copied: u.cpu_written,
            ram_extra: u.bytes,
            card: u.bytes,
        },
    }
}

/// What `placements` of `uses` cost together.
pub fn cost(adapter: &Adapter, uses: &[Use], placements: &[Placement]) -> Cost {
    uses.iter()
        .zip(placements)
        .map(|(u, &p)| cost_of(adapter, u, p))
        .fold(Cost::default(), |a, b| a + b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_large_buffer_trial_covers_only_aligned_ranges_in_the_graphics_heap() {
        const MIB: u64 = 1 << 20;
        assert!(large_buffer_candidate(0x34e1_0000, 174 * MIB));
        assert!(large_buffer_candidate((1 << 32) - 256 * MIB, 256 * MIB));
        assert!(!large_buffer_candidate((1 << 32) - 128 * MIB + (64 << 10), 128 * MIB));
        assert!(!large_buffer_candidate(0x34e1_0001, 174 * MIB));
        assert!(!large_buffer_candidate(0x34e1_0000, 174 * MIB - 1));
        assert!(!large_buffer_candidate(0x34e1_0000, 64 * MIB));
        assert!(!large_buffer_candidate(0x34e1_0000, 257 * MIB));
        assert!(!large_buffer_candidate(u64::MAX - 65535, 174 * MIB));
    }

    #[test]
    fn shared_upload_admission_respects_both_limits_and_submission_lifetime() {
        const MIB: u64 = 1 << 20;
        assert!(admit_upload_arena(4 * MIB, 60 * MIB, 4 * MIB, false).is_ok());
        for (bytes, held, room, asynchronous) in [
            (4 * MIB, 60 * MIB + 1, u64::MAX, false),
            (4 * MIB, 0, 4 * MIB - 1, false),
            (1, u64::MAX, u64::MAX, false),
            (0, 0, u64::MAX, false),
            (1, 0, u64::MAX, true),
        ] {
            assert!(admit_upload_arena(bytes, held, room, asynchronous).is_err());
        }
    }

    #[test]
    fn asynchronous_title_buffers_can_use_the_bar_but_do_not_open_in_place() {
        let input = [buffer(4096, 4096, 4096), buffer(4096, 4096, 4096), buffer(4096, 0, 0)];
        let adapter = Adapter { bar_bytes: 1 << 16, ..Adapter::discrete() };
        let plan = place_with(&adapter, &input, |i| can_open_in_place(true, i == 0));
        assert_eq!(plan, [Placement::InPlace, Placement::Bar, Placement::Copy]);
        assert_eq!(cost(&adapter, &input, &plan).card, (1 << 16) + 4096);
    }

    const MB: u64 = 1 << 20;

    fn buffer(bytes: u64, cpu_written: u64, gpu_read: u64) -> Use {
        Use {
            kind: Kind::Buffer,
            bytes,
            cpu_written,
            gpu_read,
            gpu_writes: false,
            cpu_reads: false,
        }
    }

    #[test]
    fn on_unified_memory_only_tiled_textures_are_converted() {
        let uses = [
            buffer(64 * MB, MB, 40 * MB),
            Use {
                kind: Kind::TiledTexture,
                ..buffer(16 * MB, 16 * MB, 16 * MB)
            },
            Use {
                gpu_writes: true,
                ..buffer(8 * MB, 0, 8 * MB)
            },
        ];
        let a = Adapter::unified(true);
        let p = place(&a, &uses);
        assert_eq!(
            p,
            [Placement::InPlace, Placement::Converted, Placement::InPlace]
        );
        let c = cost(&a, &uses, &p);
        assert_eq!(
            (c.bus, c.ram_extra),
            (0, 16 * MB),
            "only the texture is held twice"
        );
    }

    #[test]
    fn on_a_discrete_card_read_once_buffers_stay_and_hot_ones_are_copied() {
        let uses = [
            buffer(174 * MB, 20 * MB, 30 * MB), // constants: written and read about once
            buffer(32 * MB, MB, 200 * MB),      // read many times
            Use {
                gpu_writes: true,
                ..buffer(8 * MB, 0, 8 * MB)
            },
        ];
        let p = place(&Adapter::discrete(), &uses);
        assert_eq!(p, [Placement::InPlace, Placement::Copy, Placement::Copy]);
    }

    #[test]
    fn the_bar_takes_the_most_read_bytes_first_while_it_has_room() {
        let mut a = Adapter::discrete();
        a.bar_bytes = 48 * MB;
        let uses = [
            buffer(32 * MB, MB, 100 * MB), // 3 reads a byte: no room left for it
            buffer(16 * MB, MB, 160 * MB), // 10: first
            buffer(32 * MB, MB, 320 * MB), // 10 too: next, and the BAR is full
            Use {
                cpu_reads: true,
                ..buffer(MB, MB, 50 * MB)
            }, // the CPU reads it back: not in the BAR
        ];
        let p = place(&a, &uses);
        assert_eq!(
            p,
            [
                Placement::Copy,
                Placement::Bar,
                Placement::Bar,
                Placement::Copy
            ]
        );
        let used: u64 = uses
            .iter()
            .zip(&p)
            .filter(|(_, p)| **p == Placement::Bar)
            .map(|(u, _)| u.bytes)
            .sum();
        assert!(used <= a.bar_bytes);
    }

    #[test]
    fn the_planned_placement_holds_less_than_copying_everything() {
        let a = Adapter {
            bar_bytes: 256 * MB,
            ..Adapter::discrete()
        };
        let uses = [
            buffer(174 * MB, 20 * MB, 30 * MB),
            buffer(32 * MB, MB, 200 * MB),
            Use {
                kind: Kind::TiledTexture,
                ..buffer(64 * MB, 4 * MB, 64 * MB)
            },
        ];
        let planned = cost(&a, &uses, &place(&a, &uses));
        let today: Vec<Placement> = uses
            .iter()
            .map(|u| {
                if u.kind == Kind::TiledTexture {
                    Placement::Converted
                } else {
                    Placement::Copy
                }
            })
            .collect();
        let today = cost(&a, &uses, &today);
        assert!(planned.ram_extra < today.ram_extra);
        assert!(planned.cpu_copied < today.cpu_copied);
        assert!(planned.bus_ms(&a) > 0.0);
    }

    #[test]
    fn adapters_describe_themselves() {
        assert!(Adapter::unified(true).describe().contains("unified"));
        assert!(
            Adapter {
                bar_bytes: 256 * MB,
                ..Adapter::discrete()
            }
            .describe()
            .contains("256 MiB")
        );
        assert!(Adapter::discrete().describe().contains("without"));
    }
}
