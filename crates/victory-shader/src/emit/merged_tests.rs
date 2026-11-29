//! The console's geometry stage (`crate::merged`) as host stages: a
//! synthetic export program becomes a vertex shader whose LDS rows are its
//! outputs, and a geometry program a geometry shader that reads its
//! vertices' rows as inputs and emits what it writes. Validated by
//! `dxil.dll` where it is present.

use super::container::{self, SigElement};
use super::{HostShader, emit};
use crate::dxbc::{self, Container, FourCC};
use crate::native::{HwStage, NativeProgram, StageIo, Usage, VsInput};
use crate::{ShaderError, io, resource, spill, structure};

const S_ENDPGM: u32 = 0xBF81_0000;
const S_BARRIER: u32 = 0xBF8A_0000;
const LITERAL: u8 = 255;
const EXEC: u8 = 126;

const fn sop2(op: u8, sdst: u8, src0: u8, src1: u8) -> u32 {
    0x8000_0000 | (op as u32) << 23 | (sdst as u32) << 16 | (src1 as u32) << 8 | src0 as u32
}

const fn sop1(op: u8, sdst: u8, src0: u8) -> u32 {
    0xBE80_0000 | (sdst as u32) << 16 | (op as u32) << 8 | src0 as u32
}

const fn sopc(op: u8, src0: u8, src1: u8) -> u32 {
    0xBF00_0000 | (op as u32) << 16 | (src1 as u32) << 8 | src0 as u32
}

const fn sendmsg(imm: u16) -> u32 {
    0xBF80_0000 | 0x10 << 16 | imm as u32
}

/// VOP1 `op vdst, src0` (`src0` 256 up: VGPRs).
const fn vop1(op: u16, vdst: u8, src0: u16) -> u32 {
    0x7E00_0000 | (vdst as u32) << 17 | (op as u32) << 9 | (src0 as u32 & 0x1FF)
}

const fn vop2(op: u8, vdst: u8, src0: u16, vsrc1: u8) -> u32 {
    (op as u32 & 0x3F) << 25 | (vdst as u32) << 17 | (vsrc1 as u32) << 9 | (src0 as u32 & 0x1FF)
}

const fn ds(
    op: u8,
    offset0: u8,
    offset1: u8,
    vdst: u8,
    addr: u8,
    data0: u8,
    data1: u8,
) -> [u32; 2] {
    [
        0x36 << 26 | (op as u32) << 18 | (offset1 as u32) << 8 | offset0 as u32,
        (vdst as u32) << 24 | (data1 as u32) << 16 | (data0 as u32) << 8 | addr as u32,
    ]
}

const DS_WRITE2_B32: u8 = 0x0E;
const DS_WRITE_B64: u8 = 0x4D;
const DS_WRITE2_B64: u8 = 0x4E;
const DS_READ_B32: u8 = 0x36;
const DS_READ2_B32: u8 = 0x37;
const V_MOV_B32: u16 = 0x01;
const V_LSHRREV_B32: u8 = 0x16;
const V_LSHLREV_B32: u8 = 0x1A;
const V_AND_B32: u8 = 0x1B;
/// Inline constants.
const ZERO: u8 = 128;
const ONE_F: u8 = 242;
const fn int(n: u8) -> u8 {
    128 + n
}

/// The merged stage's prologue: EXEC to the lane count at `field` of s3.
fn prologue(field: u32) -> Vec<u32> {
    vec![
        sop2(0x28, 23, 3, LITERAL), // s_bfe_i32 s23, s3, field
        field,
        sop2(0x25, EXEC, 23, ZERO),  // s_bfm_b64 exec, s23, 0
        sopc(0x06, 23, int(64)),     // s_cmp_eq_u32 s23, 64
        sop2(0x0B, EXEC, 193, EXEC), // s_cselect_b64 exec, -1, exec
    ]
}

fn element(name: &str, kind: u8, row: u32, cols: u8) -> SigElement {
    SigElement {
        name: name.into(),
        index: 0,
        kind,
        comp: 9,
        interp: 0,
        row: Some(row),
        col: 0,
        cols,
        usage: (1 << cols) - 1,
        half: false,
    }
}

fn translate(
    native: &NativeProgram,
    inputs: &[SigElement],
    outputs: &[SigElement],
) -> Result<HostShader, ShaderError> {
    let isg1 = container::signature(inputs, true);
    let osg1 = container::signature(outputs, false);
    let bytes = dxbc::build(&[(FourCC::ISG1, &isg1), (FourCC::OSG1, &osg1)]);
    let c = Container::parse(&bytes)?;
    let p = spill::build(native)?;
    let st = structure::structure(&p)?;
    let res = resource::track(&p, &native.layout, native.stage, Some(&st))?;
    let io = io::raise(&p, native)?;
    emit(&c, native, &p, &st, &io, &res)
}

fn validate(shader: &HostShader) {
    #[cfg(windows)]
    if let Ok(mut v) =
        super::validator::Validator::load(super::validator::Validator::default_path().as_deref())
    {
        v.validate(&mut shader.dxil.clone()).unwrap();
    }
    let _ = shader;
}

/// The host stage the translation's `PSV0` names (1 vertex, 2 geometry).
fn psv_stage(shader: &HostShader) -> u8 {
    let c = Container::parse(&shader.dxil).unwrap();
    let psv = c.part(FourCC::PSV0).unwrap().data;
    psv[4 + 24]
}

/// An export program that passes a position (v9-v11) and a texture
/// coordinate (v13, v14) through: rows 0 and 1 of its item.
fn export_program(second_address: bool) -> NativeProgram {
    let mut words = prologue(0x0008_0000);
    words.push(vop1(V_MOV_B32, 15, u16::from(ZERO))); // v_mov_b32 v15, 0 (the item)
    words.push(vop1(V_MOV_B32, 16, u16::from(ZERO))); // v_mov_b32 v16, 0
    words.push(vop1(V_MOV_B32, 12, u16::from(ONE_F))); // v_mov_b32 v12, 1.0
    words.extend(ds(DS_WRITE2_B64, 0, 1, 0, 15, 9, 11)); // ds_write2_b64 v15, v[9:10], v[11:12] offset1:1
    let addr = if second_address { 16 } else { 15 };
    words.extend(ds(DS_WRITE_B64, 16, 0, 0, addr, 13, 0)); // ds_write_b64 v15, v[13:14] offset:16
    words.push(S_BARRIER);
    words.push(sop1(0x20, 0, 24)); // s_setpc_b64 s[24:25]
    NativeProgram {
        stage: HwStage::Es,
        wave64: true,
        vgprs: 18,
        layout: vec![],
        used: vec![],
        io: StageIo::Vs {
            inputs: vec![
                VsInput {
                    usage: Usage::Generic,
                    row: 0,
                    mask: 0b111,
                    vgpr: 9,
                },
                VsInput {
                    usage: Usage::Generic,
                    row: 1,
                    mask: 0b11,
                    vgpr: 13,
                },
            ],
            outputs: vec![],
        },
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    }
}

#[test]
fn an_export_program_is_a_vertex_shader_of_its_rows() {
    let inputs = [element("POSITION", 0, 0, 3), element("TEXCOORD", 0, 1, 2)];
    let outputs = [
        element("SV_Position", 3, 0, 4),
        element("TEXCOORD", 0, 1, 2),
    ];
    let shader = translate(&export_program(false), &inputs, &outputs).unwrap();
    assert_eq!(shader.stage, HwStage::Es);
    assert_eq!(psv_stage(&shader), 1);
    validate(&shader);
    // Outputs at two addresses are not rows of one item.
    let e = translate(&export_program(true), &inputs, &outputs).unwrap_err();
    assert!(
        matches!(e, ShaderError::Unsupported { what, .. } if what.contains("more than one address")),
        "{e:?}"
    );
}

/// A geometry program that emits its triangle's three positions as they
/// came: the item's base from the driver's table (user data 0), each
/// vertex's address from v0 and v1.
fn geometry_program(late_write: bool) -> NativeProgram {
    let mut words = prologue(0x0008_0008);
    words.push(sop1(0x03, 0, 8)); // s_mov_b32 s0, s8
    words.extend([sop2(0x0E, 1, 9, LITERAL), 0xFF]); // s_and_b32 s1, s9, 0xff
    words.extend([0xF400_0000, 125 << 25 | 0xB8]); // s_load_dword s0, s[0:1], 0xb8
    words.push(sop2(0x1E, 0, 0, int(8))); // s_lshl_b32 s0, s0, 8
    words.push(vop1(V_MOV_B32, 12, 0)); // v_mov_b32 v12, s0 (the item)
    words.push(vop2(V_LSHLREV_B32, 3, u16::from(int(2)), 0)); // v_lshlrev_b32 v3, 2, v0
    words.extend([vop2(V_AND_B32, 10, u16::from(LITERAL), 3), 0x3FFFC]); // vertex 0
    words.push(vop2(V_LSHRREV_B32, 8, u16::from(int(16)), 0)); // v_lshrrev_b32 v8, 16, v0
    words.push(vop2(V_LSHLREV_B32, 8, u16::from(int(2)), 8)); // vertex 1
    words.push(vop2(V_LSHLREV_B32, 6, u16::from(int(2)), 1)); // v_lshlrev_b32 v6, 2, v1
    words.extend([vop2(V_AND_B32, 6, u16::from(LITERAL), 6), 0x3FFFC]); // vertex 2
    for (k, addr) in [10u8, 8, 6].into_iter().enumerate() {
        let r = 20 + 3 * k as u8;
        words.extend(ds(DS_READ2_B32, 0, 1, r, addr, 0, 0)); // xy
        words.extend(ds(DS_READ_B32, 8, 0, r + 2, addr, 0, 0)); // z
    }
    words.push(vop1(V_MOV_B32, 29, u16::from(ONE_F))); // v_mov_b32 v29, 1.0
    for k in 0..3u8 {
        let r = 20 + 3 * k;
        let d = 4 * k;
        if !(late_write && k == 1) {
            words.extend(ds(DS_WRITE2_B32, d, d + 1, 0, 12, r, r + 1));
        }
        words.extend(ds(DS_WRITE2_B32, d + 2, d + 3, 0, 12, r + 2, 29));
        words.push(sendmsg(0x22)); // GS_EMIT
        if late_write && k == 1 {
            // Vertex 1's x and y after it was emitted.
            words.extend(ds(DS_WRITE2_B32, d, d + 1, 0, 12, r, r + 1));
        }
    }
    words.push(sendmsg(0x12)); // GS_CUT
    words.push(sendmsg(0x03)); // GS_DONE
    words.push(S_ENDPGM);
    NativeProgram {
        stage: HwStage::Gs,
        wave64: true,
        vgprs: 32,
        layout: vec![],
        used: vec![],
        io: StageIo::None,
        code: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    }
}

#[test]
fn a_geometry_program_reads_its_vertices_and_emits_its_rows() {
    let position = [element("SV_Position", 3, 0, 4)];
    let native = geometry_program(false);
    let p = spill::build(&native).unwrap();
    let m = crate::merged::analyze(&p, HwStage::Gs).unwrap();
    let mut vertices: Vec<(u8, u32)> = m.reads.values().copied().collect();
    vertices.sort_unstable();
    assert_eq!(vertices, [(0, 0), (0, 0), (1, 0), (1, 0), (2, 0), (2, 0)]);
    assert_eq!((m.emits, m.writes.len(), m.messages.len()), (3, 6, 4));
    for lanes in [32, 64] {
        super::set_thread_max_wave(Some(lanes));
        let shader = translate(&native, &position, &position);
        super::set_thread_max_wave(None);
        let shader = shader.unwrap();
        assert_eq!(shader.stage, HwStage::Gs);
        assert_eq!(psv_stage(&shader), 2);
        validate(&shader);
    }
    // An output written after its vertex was emitted is refused.
    let e = translate(&geometry_program(true), &position, &position).unwrap_err();
    assert!(
        matches!(e, ShaderError::Unsupported { what, .. } if what.contains("after its vertex")),
        "{e:?}"
    );
}

#[test]
fn the_driver_table_feeds_only_output_addresses() {
    // The value loaded from user data 0 also stored as data: refused.
    let mut native = geometry_program(false);
    let mut words: Vec<u32> = native
        .code
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| u32::from_le_bytes(*b))
        .collect();
    // v_mov_b32 v29, 1.0 becomes v_mov_b32 v29, s0.
    let at = words
        .iter()
        .position(|&w| w == vop1(V_MOV_B32, 29, u16::from(ONE_F)))
        .unwrap();
    words[at] = vop1(V_MOV_B32, 29, 0);
    native.code = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let e = spill::build(&native).unwrap_err();
    assert!(
        matches!(e, ShaderError::Unsupported { what, .. } if what.contains("driver's table")),
        "{e:?}"
    );
}

#[test]
fn a_merged_stage_needs_its_prologue() {
    let mut native = export_program(false);
    native.code.drain(..4 * 5);
    let e = spill::build(&native).unwrap_err();
    assert!(
        matches!(e, ShaderError::Unsupported { what, .. } if what.contains("prologue")),
        "{e:?}"
    );
}
