//! The bounded meetings of a console wave's two host waves (`lower::with_pair_syncs`), on any
//! host: a wave OR inside a per-lane branch taken wave-wide lowers with them, and their wait is
//! a loop of its own (the run on a card is in `wave64_tests`).

use std::collections::HashSet;

use super::lower;
use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};
use crate::{ShaderError, io, ir, resource, structure};

const S_ENDPGM: u32 = 0xBF81_0000;

/// A compute fixture with root constants in s0..s3 and a raw UAV descriptor in s[8:11].
pub(super) fn native_of(body: &[u32], wave64: bool, threads: u32) -> NativeProgram {
    let mut words = vec![
        0xBE85_0380, // s_mov_b32 s5, 0
        0x3D << 26 | 0x02 << 18 | 8 << 6 | 2,
        125 << 25, // s_load_dwordx4 s[8:11], s[4:5], 0
    ];
    words.extend_from_slice(body);
    words.push(S_ENDPGM);
    NativeProgram {
        stage: HwStage::Cs,
        wave64,
        vgprs: 16,
        layout: vec![
            RootParam {
                root: RootType::Constants,
                table_offset_dwords: 0,
                sgprs: 4,
                base_register: 0,
                user_data: 0,
                slot: 0,
            },
            RootParam {
                root: RootType::Table,
                table_offset_dwords: 0,
                sgprs: 1,
                base_register: 0,
                user_data: 4,
                slot: 1,
            },
        ],
        used: vec![UsedResource {
            kind: ResourceType::Uav,
            root: RootType::Table,
            table_offset_dwords: 0,
            lower_bound: 0,
            stride: 0,
            dwords: 4,
            user_data: 4,
            slot: 1,
        }],
        io: StageIo::Cs(ComputeIo {
            rsrc2: 5 << 1, // 5 user SGPRs: s0..s4
            threads: [threads, 1, 1],
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    }
}

/// 64 threads, one console wave; thread t ORs `1 << (t >> 1)` over the wave inside
/// `if (t < s0)` and stores the result (as `wave64_tests::program`).
fn program() -> NativeProgram {
    let mut words = vec![
        0x7E0A_0281,      // v_mov_b32 v5, 1
        0x2C0C_0081,      // v_lshrrev_b32 v6, 1, v0
        0x340E_0B06,      // v_lshlrev_b32 v7, v6, v5
        0x7D88_0000,      // v_cmp_gt_u32 vcc, s0, v0
        0xBE8C_246A,      // s_and_saveexec_b64 s[12:13], vcc
        0xBF88_0000 | 23, // s_cbranch_execz to the restore of EXEC
    ];
    words.extend_from_slice(&super::wave::WAVE_OR_V7_TO_S7);
    words.extend_from_slice(&[
        0x7E00_0207, // v_mov_b32 v0, s7
        0x38 << 26 | 0x1C << 18,
        0x80 << 24 | 2 << 16, // buffer_store_dword v0, off, s[8:11], 0
        0xBEFE_040C,          // s_mov_b64 exec, s[12:13]
    ]);
    native_of(&words, true, 64)
}

fn lowered(
    native: &NativeProgram,
    p: &ir::Program,
    wide: &HashSet<usize>,
) -> Result<Vec<u8>, ShaderError> {
    Ok(lowered_shader(native, p, wide)?.dxil)
}

fn lowered_shader(
    native: &NativeProgram,
    p: &ir::Program,
    wide: &HashSet<usize>,
) -> Result<lower::Lowered, ShaderError> {
    let st = structure::structure_wide(p, wide)?;
    let res = resource::track(p, &native.layout, native.stage, Some(&st))?;
    let io = io::raise(p, native)?;
    let was = lower::THREAD_MAX_WAVE.replace(Some(32));
    let l = lower::lower(&lower::Parts {
        native,
        p,
        st: &st,
        io: &io,
        res: &res,
        inputs: Vec::new(),
        outputs: Vec::new(),
        prims: Vec::new(),
        mesh_stride: 0,
        merged: Default::default(),
    });
    lower::THREAD_MAX_WAVE.set(was);
    l
}

#[test]
fn a_full_lds_group_binds_wave_meetings_in_the_scratch_uav() {
    let mut native = program();
    let StageIo::Cs(cs) = &mut native.io else { unreachable!() };
    cs.rsrc2 |= 64 << 15;
    cs.threads = [1024, 1, 1];
    let p = ir::build(&native.code, native.wave64, native.vgprs).unwrap();
    let wide = HashSet::from([0]);
    let old = lower::with_pair_syncs(|| lowered_shader(&native, &p, &wide));
    assert!(matches!(old, Err(ShaderError::Unsupported { what: "group-shared memory past the host's 32 KiB", .. })));
    let scratch = lower::with_pair_scratch(|| lowered_shader(&native, &p, &wide)).unwrap();
    assert_eq!(scratch.wave_size, Some(32));
    assert_eq!(scratch.root_uavs, [super::SLOT_WAVE_SCRATCH]);
    for kind in [super::USER_WAVE_GROUPS_X, super::USER_WAVE_GROUPS_Y] {
        assert!(scratch.user_data.iter().any(|u| u.root == RootType::Other(kind)));
    }
    #[cfg(windows)]
    if let Ok(mut validator) = super::validator::Validator::load(super::validator::Validator::default_path().as_deref()) {
        validator.validate(&mut scratch.dxil.clone()).expect("validate wave meeting scratch");
    }
}

#[test]
fn a_title_barrier_in_a_wave_branch_requires_group_uniform_control() {
    let native = native_of(&[
        0x7e00_0200, // v_mov_b32 v0, s0 (the same root constant across the group)
        0x7d88_0080, // v_cmp_gt_u32 vcc, 0, v0
        0xbf87_0001, // s_cbranch_vccnz past the barrier
        0xbf8a_0000, // s_barrier
    ], true, 512);
    let p = ir::build(&native.code, native.wave64, native.vgprs).unwrap();
    let st = structure::structure_wide(&p, &HashSet::from([0])).unwrap();
    assert!(lower::barrier_in_wide_region(&p, &st));
    let fixture = lower::DecalControl { branches: [20, usize::MAX], broadcasts: [usize::MAX; 2] };
    lower::with_decal_control(fixture, || assert!(!lower::barrier_in_wide_region(&p, &st)));
    assert!(lower::barrier_in_wide_region(&p, &st));
}

#[test]
fn the_halves_meet_through_a_bounded_wait_of_their_own() {
    let native = program();
    let p = ir::build(&native.code, native.wave64, native.vgprs).unwrap();
    let branch = (0..p.blocks.len())
        .find(|&b| {
            p.blocks[b]
                .insts
                .last()
                .is_some_and(|i| i.name() == "s_cbranch_execz")
        })
        .unwrap();
    let wide = HashSet::from([branch]);
    let barriers = lowered(&native, &p, &wide).unwrap();
    let bounded = lower::with_pair_syncs(|| lowered(&native, &p, &wide)).unwrap();
    assert_ne!(barriers, bounded);
    // The wait's loop and the counters make a longer module; the switch is off again after.
    assert!(bounded.len() > barriers.len());
    assert_eq!(lowered(&native, &p, &wide).unwrap(), barriers);
    #[cfg(windows)]
    if let Ok(mut v) =
        super::validator::Validator::load(super::validator::Validator::default_path().as_deref())
    {
        v.validate(&mut bounded.clone())
            .expect("DXIL validation failed");
    }
}

#[derive(Clone, Copy)]
pub(super) enum Subtotal {
    WaveCounter,
    LaneId,
    SharedMemory,
}

/// Each console wave accumulates the totals of preceding waves in a loop.
/// The register-only case reconstructs each subtotal (10 + its wave index)
/// from the loop counter, so both halves have the same first-lane value.
/// The alternatives make that equivalence depend on a lane ID or an LDS
/// read in the conditional loop, where the halves lack a guaranteed meeting.
pub(super) fn wave_prefix_program(subtotal: Subtotal) -> NativeProgram {
    let [load1, load2, load3, load4] = match subtotal {
        // v_mov_b32 v8, s18 or v0; s_nop 0 twice; v_add_nc_u32 v8, 9, v8.
        Subtotal::WaveCounter => [0x7E10_0212, 0xBF80_0000, 0xBF80_0000, 0x4A10_1089],
        Subtotal::LaneId => [0x7E10_0300, 0xBF80_0000, 0xBF80_0000, 0x4A10_1089],
        // v_mov_b32 v8, s16; ds_read_b32 v8, v8; s_waitcnt lgkmcnt(0).
        Subtotal::SharedMemory => [0x7E10_0210, 0xD8D8_0000, 0x0800_0008, 0xBF8C_C07F],
    };
    let words = [
        0x2C0E_0086, // v_lshrrev_b32 v7, 6, v0             (the console wave's index)
        0x3410_0E82, // v_lshlrev_b32 v8, 2, v7
        0x4A12_0E8A, // v_add_nc_u32 v9, 10, v7
        0xD760_0013,
        0x0201_7F09, // v_readlane_b32 s19, v9, 63   (the wave's last lane: the other host wave)
        0x7E12_0213, // v_mov_b32 v9, s19
        0xD834_0000,
        0x0000_0908, // ds_write_b32 v8, v9
        0xBF8C_C07F, // s_waitcnt lgkmcnt(0)
        0xBF8A_0000, // s_barrier
        0x7E10_0280, // v_mov_b32 v8, 0
        0xBE80_047E, // s_mov_b64 s[0:1], exec
        0x7DAA_0E80, // v_cmpx_ne_u32 0, v7
        0xBF88_0011, // s_cbranch_execz END
        0xBE86_047E, // s_mov_b64 s[6:7], exec
        0xBE92_0380, // s_mov_b32 s18, 0
        0xBE91_0380, // s_mov_b32 s17, 0
        0xBF82_0002, // s_branch BODY
        0x87FE_0614, // LOOPTOP: s_and_b64 exec, s[20:21], s[6:7]
        0x7E22_0508, // v_readfirstlane_b32 s17, v8
        0x8F10_8212, // BODY: s_lshl_b32 s16, s18, 2
        0x8112_8112, // s_add_i32 s18, s18, 1
        load1, load2, load3, load4,
        0x4A10_1011, // v_add_nc_u32 v8, s17, v8
        0xBE94_047E, // s_mov_b64 s[20:21], exec
        0x7DA4_0E12, // v_cmpx_eq_u32 s18, v7
        0x8A86_7E06, // s_andn2_b64 s[6:7], s[6:7], exec
        0xBF85_FFF3, // s_cbranch_scc1 LOOPTOP
        0xBEFE_0400, // END: s_mov_b64 exec, s[0:1]
        0x3402_0082, // v_lshlrev_b32 v1, 2, v0
        0xE070_1000,
        0x8002_0801, // buffer_store_dword v8, v1, s[8:11], 0 offen
    ];
    let mut native = native_of(&words, true, 256);
    if let StageIo::Cs(cs) = &mut native.io {
        cs.rsrc2 |= 2 << 15;
    }
    native
}

#[test]
fn a_prefix_with_wave_uniform_subtotals_lowers() {
    let native = wave_prefix_program(Subtotal::WaveCounter);
    let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
    lowered(&native, &p, &HashSet::new()).expect("lower");
}

#[test]
fn a_prefix_with_unproven_subtotals_cannot_take_its_own_first_lane() {
    for subtotal in [Subtotal::LaneId, Subtotal::SharedMemory] {
        let native = wave_prefix_program(subtotal);
        let p = ir::build(&native.code, native.wave64, native.vgprs).expect("ir::build");
        let Err(error) = lowered(&native, &p, &HashSet::new()) else {
            panic!("the two host waves may read different subtotals");
        };
        assert!(error.to_string().contains("a first-lane read where not every lane runs"), "{error}");
    }
}
