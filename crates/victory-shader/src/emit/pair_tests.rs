//! The bounded meetings of a console wave's two host waves (`lower::with_pair_syncs`), on any
//! host: a wave OR inside a per-lane branch taken wave-wide lowers with them, and their wait is
//! a loop of its own (the run on a card is in `wave64_tests`).

use std::collections::HashSet;

use super::lower;
use crate::native::{
    ComputeIo, HwStage, NativeProgram, ResourceType, RootParam, RootType, StageIo, UsedResource,
};
use crate::{ShaderError, io, ir, resource, structure};

/// 64 threads, one console wave; thread t ORs `1 << (t >> 1)` over the wave inside
/// `if (t < s0)` and stores the result (as `wave64_tests::program`).
fn program() -> NativeProgram {
    let mut words = vec![
        0xBE85_0380, // s_mov_b32 s5, 0
        0x3D << 26 | 0x02 << 18 | 8 << 6 | 2,
        125 << 25,        // s_load_dwordx4 s[8:11], s[4:5], 0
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
        0xBF81_0000,          // s_endpgm
    ]);
    let param = |root, sgprs, user_data, slot| RootParam {
        root,
        table_offset_dwords: 0,
        sgprs,
        base_register: 0,
        user_data,
        slot,
    };
    NativeProgram {
        stage: HwStage::Cs,
        wave64: true,
        vgprs: 16,
        layout: vec![
            param(RootType::Constants, 4, 0, 0),
            param(RootType::Table, 1, 4, 1),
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
            rsrc2: 5 << 1,
            threads: [64, 1, 1],
        }),
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    }
}

fn lowered(
    native: &NativeProgram,
    p: &ir::Program,
    wide: &HashSet<usize>,
) -> Result<Vec<u8>, ShaderError> {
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
    Ok(l?.dxil)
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
