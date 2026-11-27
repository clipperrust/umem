//! What the translator is told about the host GPU, decided in one place.
//!
//! Four facts shape a translation and are part of every cache key
//! ([`super::host_settings`]): the widest wave the GPU runs, whether it is
//! AMD RDNA ([`super::rdna_float`]), the null slot at the end of its view
//! heaps ([`super::view_heap_limit`]) and where raw twins of buffer views
//! start in them ([`super::raw_views`]). A run learns them from its device;
//! `victory shaders --gpu <profile>` takes them from a [`Profile`] instead,
//! so that the translations for a card can be made on a PC without it. Both
//! go through [`decide`], so a profile cannot give what a run on that card
//! would not: a cache filled for a profile is the one such a run reads.
//! (A profile that is wrong for a card only costs misses, never a wrong
//! shader: the facts are in the key.)

/// The host's limit for shader-visible view heaps on resource binding
/// tiers 1 and 2; tier 3 hardware may take more. NVIDIA caps there.
pub const PORTABLE_VIEWS: u32 = 1_000_000;

/// The size of every host view heap on a host that takes more than
/// [`PORTABLE_VIEWS`] (AMD): the title's heap (a little over 1,000,000
/// views in the retail game) plus the dynamic slots fits with room to
/// spare, and the last slot is the null slot every view index at or past it
/// reads.
pub const UNCAPPED_VIEWS: u32 = 1 << 21;

/// Where the raw twins of the title's slots start in a heap that has them:
/// past every slot a title's heap and the dynamic ones take. A heap with
/// twins holds twice this many views.
pub const RAW_TWINS: u32 = 1 << 21;

/// What a device says of itself, as far as translation is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    /// `D3D12_FEATURE_DATA_D3D12_OPTIONS1::WaveLaneCountMin` and `Max`.
    pub wave_min: u32,
    pub wave_max: u32,
    /// The adapter's PCI vendor is AMD (0x1002).
    pub amd: bool,
}

/// What the translator is told ([`apply`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Translation {
    /// [`super::set_host_max_wave`].
    pub max_wave: u32,
    /// [`super::set_host_rdna`].
    pub rdna: bool,
    /// [`super::set_view_heap_limit`]: the last slot of every view heap.
    pub view_limit: u32,
    /// [`super::set_raw_views`] (0: no twins).
    pub raw_views: u32,
    /// Views in every host view heap (`view_limit + 1`, twins included).
    pub heap_views: u32,
}

/// Whether the host runs AMD RDNA: waves of 32 and 64 (the vendor's older
/// cards have waves of 64 alone).
pub fn rdna(caps: Caps) -> bool {
    caps.amd && caps.wave_min == 32 && caps.wave_max == 64
}

/// The translation for a host with `caps` whose shader-visible view heaps
/// can be made of `fits` views; `twins`: whether raw twins are wanted
/// (`VICTORY_RAW_VIEWS`, on unless `0`).
pub fn decide(caps: Caps, fits: impl Fn(u32) -> bool, twins: bool) -> Translation {
    let twins = twins && fits(2 * RAW_TWINS);
    // (The twins lie past the null slot.)
    let views = if twins {
        RAW_TWINS
    } else if fits(UNCAPPED_VIEWS) {
        UNCAPPED_VIEWS
    } else {
        PORTABLE_VIEWS
    };
    Translation {
        max_wave: caps.wave_max,
        rdna: rdna(caps),
        view_limit: views - 1,
        raw_views: if twins { RAW_TWINS } else { 0 },
        heap_views: if twins { 2 * RAW_TWINS } else { views },
    }
}

/// A kind of PC GPU translations can be made for ahead of time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    /// NVIDIA Turing and later: waves of 32 only; view heaps capped at
    /// [`PORTABLE_VIEWS`].
    Nvidia,
    /// AMD RDNA 1 to 4: waves of 32 and 64; view heaps of 2^22 views.
    AmdRdna,
}

impl Profile {
    pub const ALL: [Profile; 2] = [Profile::Nvidia, Profile::AmdRdna];

    pub fn name(self) -> &'static str {
        match self {
            Profile::Nvidia => "nvidia",
            Profile::AmdRdna => "amd",
        }
    }

    /// What such a card's device reports, and the largest view heap it
    /// takes.
    pub fn caps(self) -> (Caps, u32) {
        match self {
            Profile::Nvidia => (
                Caps {
                    wave_min: 32,
                    wave_max: 32,
                    amd: false,
                },
                PORTABLE_VIEWS,
            ),
            Profile::AmdRdna => (
                Caps {
                    wave_min: 32,
                    wave_max: 64,
                    amd: true,
                },
                2 * RAW_TWINS,
            ),
        }
    }

    /// The translation a run on such a card makes ([`decide`]).
    pub fn translation(self, twins: bool) -> Translation {
        let (caps, most) = self.caps();
        decide(caps, |n| n <= most, twins)
    }

    /// The profile whose translation `t` is, if any: a run says so, and
    /// thereby whether a cache filled for that profile serves it.
    pub fn of(t: Translation) -> Option<Profile> {
        Self::ALL.into_iter().find(|p| {
            [true, false]
                .into_iter()
                .any(|twins| p.translation(twins) == t)
        })
    }
}

impl std::str::FromStr for Profile {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "nvidia" | "geforce" | "rtx" => Ok(Profile::Nvidia),
            "amd" | "rdna" | "radeon" => Ok(Profile::AmdRdna),
            other => Err(format!("unknown GPU profile {other:?} (nvidia, amd)")),
        }
    }
}

/// Tells the translator `t`, for every shader translated from now on.
pub fn apply(t: Translation) {
    super::set_host_max_wave(t.max_wave);
    super::set_host_rdna(t.rdna);
    super::set_raw_views(t.raw_views);
    super::set_view_heap_limit(t.view_limit);
}

/// The four facts [`apply`] set, as [`super::host_settings`] reads them.
pub fn settings(t: Translation) -> [u32; 3] {
    [t.max_wave, t.view_limit, t.raw_views]
}

impl std::fmt::Display for Translation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "waves of {} lanes, {}, view heaps of {} views (null slot {}), raw twins {}",
            self.max_wave,
            if self.rdna {
                "AMD RDNA floats"
            } else {
                "no RDNA floats"
            },
            self.heap_views,
            self.view_limit,
            if self.raw_views == 0 {
                "none".to_owned()
            } else {
                format!("from {}", self.raw_views)
            }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvidia_has_waves_of_32_and_capped_heaps_without_twins() {
        let t = Profile::Nvidia.translation(true);
        assert_eq!(
            t,
            Translation {
                max_wave: 32,
                rdna: false,
                view_limit: PORTABLE_VIEWS - 1,
                raw_views: 0,
                heap_views: PORTABLE_VIEWS
            }
        );
        // Twins never fit a capped heap, wanted or not.
        assert_eq!(Profile::Nvidia.translation(false), t);
    }

    #[test]
    fn amd_rdna_has_waves_of_64_rdna_floats_and_twins() {
        let t = Profile::AmdRdna.translation(true);
        assert_eq!(
            t,
            Translation {
                max_wave: 64,
                rdna: true,
                view_limit: RAW_TWINS - 1,
                raw_views: RAW_TWINS,
                heap_views: 2 * RAW_TWINS
            }
        );
        // `VICTORY_RAW_VIEWS=0`: the uncapped heap without twins.
        let plain = Profile::AmdRdna.translation(false);
        assert_eq!(
            (plain.raw_views, plain.view_limit, plain.heap_views),
            (0, UNCAPPED_VIEWS - 1, UNCAPPED_VIEWS)
        );
        assert!(plain.rdna);
    }

    #[test]
    fn a_device_like_a_profile_gets_the_profiles_translation() {
        // As `victory-gpu` probes a device: heaps made until one is refused.
        for p in Profile::ALL {
            let (caps, most) = p.caps();
            for twins in [true, false] {
                let probed = decide(caps, |n| n <= most, twins);
                assert_eq!(probed, p.translation(twins));
                assert_eq!(Profile::of(probed), Some(p));
            }
        }
    }

    #[test]
    fn other_cards_are_no_profile() {
        // GCN (waves of 64 alone): not RDNA.
        let gcn = decide(
            Caps {
                wave_min: 64,
                wave_max: 64,
                amd: true,
            },
            |_| true,
            true,
        );
        assert!(!gcn.rdna);
        assert_eq!(Profile::of(gcn), None);
        // Waves of 16 to 32 with large heaps (twins fit): neither profile.
        let other = decide(
            Caps {
                wave_min: 16,
                wave_max: 32,
                amd: false,
            },
            |_| true,
            true,
        );
        assert_eq!(Profile::of(other), None);
        // A wave64-only card of another vendor is not RDNA either.
        assert!(!rdna(Caps {
            wave_min: 32,
            wave_max: 64,
            amd: false
        }));
    }

    #[test]
    fn profiles_parse_by_vendor_name() {
        assert_eq!("NVIDIA".parse::<Profile>(), Ok(Profile::Nvidia));
        assert_eq!("rdna".parse::<Profile>(), Ok(Profile::AmdRdna));
        assert!("intel".parse::<Profile>().is_err());
    }

    #[test]
    fn settings_are_what_the_cache_key_reads() {
        // `host_settings` is [max wave, view limit, raw views, rdna bits]; the
        // first three are the translation's, in this order.
        let t = Profile::AmdRdna.translation(true);
        assert_eq!(settings(t), [64, RAW_TWINS - 1, RAW_TWINS]);
    }
}
