//! The console's geometry stage: a vertex program compiled as an export
//! shader ([`HwStage::Es`], the second program of a vertex shader's
//! container, beside the plain [`HwStage::Vs`]) and a geometry program
//! ([`HwStage::Gs`]), which GFX10 runs as one merged hardware stage. As the
//! title's are compiled (the 195 `VoxelizeGeneric` pairs):
//!
//! * Both start by limiting EXEC to the lanes the wave has work for: the ES
//!   to its vertex count (bits 0-7 of the merged wave info in s3), the GS
//!   to its primitive count (bits 8-15): `s_bfe_i32 x, s3, ...;
//!   s_bfm_b64 exec, x, 0; s_cmp_eq_u32 x, 64; s_cselect_b64 exec, -1,
//!   exec`. Their system VGPRs come after the GS's five: the ES's vertex id
//!   is in v5, its primitive id in v7, its instance id in v8.
//! * The ES writes its vertex to LDS (the ES-GS ring) as rows of four
//!   dwords, row r of its output signature at dword 4r of the vertex's
//!   item, waits at `s_barrier` and hands over (`s_setpc_b64`) to the GS.
//! * The GS gets its vertices' LDS addresses divided by 4, as 16-bit halves
//!   of v0 (vertices 0 and 1), v1 (2 and 3) and v4 (4 and 5), and reads the
//!   rows of its input signature from there. It writes each vertex it emits
//!   to LDS too: vertex j at dword j × 4 × rows of its item (rows of its
//!   output signature), row r at 4r within it, then sends `GS_EMIT`; the
//!   hardware's copy shader takes them from there. The item's base comes
//!   from a table of the driver's (user data 0, no root parameter).
//!
//! On the host the ES is a vertex shader and the GS a geometry shader.
//! [`prepare`] takes out what only the merged stage needs: the EXEC
//! prologue, the barrier, the handover and the end message become no-ops
//! or the program's end, and the driver table's load a zero (checked to
//! feed nothing but the GS's output addresses). [`analyze`] finds the LDS
//! accesses that are the stages' inputs and outputs and the emits, which
//! the lowering turns into `storeOutput`, `loadInput` with a vertex index,
//! `emitStream` and `cutStream`.
//!
//! shortcut: only what the title's programs do: every output written at
//! one address (the item's base) plus constant offsets, the GS's writes
//! and messages in one block (no emits in branches), no `GS_EMIT_CUT`,
//! stream 0 only.

use std::collections::{HashMap, HashSet};

use crate::ShaderError;
use crate::gfx10::{self, Fields, Instruction, Operand};
use crate::ir::{self, Inst, Program, Reg, Value};
use crate::native::{HwStage, NativeProgram};
use crate::resource::Site;

const S_NOP: u32 = 0xBF80_0000;
const S_ENDPGM: u32 = 0xBF81_0000;
/// `s_mov_b32 s<n>, 0` with `n << 16` or-ed in.
const S_MOV_ZERO: u32 = 0xBE80_0380;
const MSG_GS: u16 = 2;
const MSG_GS_DONE: u16 = 3;
const GS_OP_CUT: u16 = 1;
const GS_OP_EMIT: u16 = 2;
/// The SGPR holding the merged wave info.
const WAVE_INFO: u8 = 3;
/// User data dwords sit from this SGPR on in a merged stage.
const USER_SGPRS: u8 = 8;
/// The VGPRs with the GS's vertex addresses: two 16-bit halves each.
const VERTEX_VGPRS: [u8; 3] = [0, 1, 4];

fn unsupported(offset: usize, what: &'static str) -> ShaderError {
    ShaderError::Unsupported { offset, what }
}

/// What an `s_sendmsg` of a GS does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Message {
    /// The vertex of this number (from 0) is complete.
    Emit(u32),
    /// The strip ends.
    Cut,
}

/// The LDS accesses of a merged stage that are its I/O.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Merged {
    /// GS: each input read, with the vertex it reads (0-5) and the byte
    /// offset in that vertex's item its address adds (before the
    /// instruction's own offsets).
    pub reads: HashMap<Site, (u8, u32)>,
    /// ES: the writes of its outputs; GS: the writes of the vertices it
    /// emits. Each at the item's base plus the instruction's offsets.
    pub writes: HashSet<Site>,
    pub messages: HashMap<Site, Message>,
    /// GS: the vertices emitted (`GS_EMIT`s).
    pub emits: u32,
}

/// The byte offsets and dword counts of a plain LDS read or write
/// (`ds_read_b32`...`_b128`, `ds_read2_b32`/`_b64` and the write forms);
/// `None` for other LDS operations.
pub fn ds_elements(name: &str, offset0: u8, offset1: u8) -> Option<Vec<(u32, u32)>> {
    let rest = name
        .strip_prefix("ds_read")
        .or(name.strip_prefix("ds_write"))?;
    let width = |w: &str| match w {
        "_b32" => Some(1),
        "_b64" => Some(2),
        "_b96" => Some(3),
        "_b128" => Some(4),
        _ => None,
    };
    if let Some(w) = rest.strip_prefix('2') {
        let (w, scale) = match w.strip_prefix("st64") {
            Some(w) => (width(w)?, 64),
            None => (width(w)?, 1),
        };
        if w > 2 {
            return None;
        }
        let step = 4 * w * scale;
        Some(vec![
            (u32::from(offset0) * step, w),
            (u32::from(offset1) * step, w),
        ])
    } else {
        let w = width(rest)?;
        Some(vec![(u32::from(offset0) | u32::from(offset1) << 8, w)])
    }
}

/// `native` as a program of its own: what only the merged hardware stage
/// needs taken out. Other stages come back unchanged.
pub fn prepare(native: &NativeProgram) -> Result<NativeProgram, ShaderError> {
    let gs = match native.stage {
        HwStage::Es => false,
        HwStage::Gs => true,
        _ => return Ok(native.clone()),
    };
    let mut words: Vec<u32> = native
        .code
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| u32::from_le_bytes(*b))
        .collect();
    let list = gfx10::decode(&native.code)?;
    let fields = |i: &Instruction| i.fields(native.wave64);
    let nop = |words: &mut [u32], i: &Instruction| {
        for k in 0..i.words.len() {
            words[i.offset / 4 + k] = S_NOP;
        }
    };

    // The EXEC prologue.
    let count_field = if gs { 0x0008_0008 } else { 0x0008_0000 };
    let lanes: u8 = if native.wave64 { 64 } else { 32 };
    let sized = |i: &Instruction, stem: &str| {
        let n = i.name().unwrap_or("");
        n == format!("{stem}{}", if native.wave64 { "_b64" } else { "_b32" })
    };
    let exec = |o: &Operand| matches!(o, Operand::Scalar { code: ir::EXEC, .. });
    let mut prologue = None;
    for (k, w) in list.windows(4).enumerate() {
        let [bfe, bfm, cmp, sel] = w else {
            unreachable!()
        };
        let Fields::Sop {
            dst: Some(Operand::Scalar { code: x, .. }),
            src,
            ..
        } = fields(bfe)
        else {
            continue;
        };
        let field_ok = matches!(bfe.name(), Some("s_bfe_i32" | "s_bfe_u32"))
            && matches!(src[..], [Operand::Scalar { code: WAVE_INFO, .. }, Operand::Literal(f)] if f == count_field);
        if !field_ok {
            continue;
        }
        let is_x = |o: &Operand| matches!(o, Operand::Scalar { code, .. } if *code == x);
        let bfm_ok = sized(bfm, "s_bfm")
            && matches!(fields(bfm), Fields::Sop { dst: Some(d), src, .. }
                if exec(&d) && src.len() == 2 && is_x(&src[0]) && src[1] == Operand::Const(128));
        let cmp_ok = cmp.name() == Some("s_cmp_eq_u32")
            && matches!(fields(cmp), Fields::Sop { src, .. }
                if src.len() == 2 && is_x(&src[0]) && src[1] == Operand::Const(128 + lanes));
        let sel_ok = sized(sel, "s_cselect")
            && matches!(fields(sel), Fields::Sop { dst: Some(d), src, .. }
                if exec(&d) && src.len() == 2 && src[0] == Operand::Const(193) && exec(&src[1]));
        if bfm_ok && cmp_ok && sel_ok {
            prologue = Some(k);
            break;
        }
    }
    let k = prologue.ok_or(unsupported(
        0,
        "a merged stage without its lane-count prologue",
    ))?;
    for i in &list[k..k + 4] {
        nop(&mut words, i);
    }
    // Any other write of EXEC from the wave info would be one the prologue
    // left out; the program's own EXEC handling (branches) stays.
    let mut handovers = 0;
    for i in &list {
        let name = i.name().unwrap_or("");
        match name {
            "s_barrier" => nop(&mut words, i),
            "s_setpc_b64" if !gs => {
                handovers += 1;
                words[i.offset / 4] = S_ENDPGM;
            }
            "s_setpc_b64" | "s_swappc_b64" if gs => {
                return Err(unsupported(i.offset, "a jump in a geometry program"));
            }
            "s_sendmsg" | "s_sendmsghalt" => {
                let Fields::Sopp { imm } = fields(i) else {
                    unreachable!()
                };
                match imm & 0xF {
                    MSG_GS_DONE if gs => nop(&mut words, i),
                    MSG_GS if gs => {}
                    _ => return Err(unsupported(i.offset, "a message of a merged stage")),
                }
            }
            _ => {}
        }
    }
    if !gs && handovers != 1 {
        return Err(unsupported(
            0,
            "an export program without one handover to its geometry program",
        ));
    }

    // Loads from the driver's table: user data no root parameter holds.
    let held = |sgpr: u8| {
        sgpr.checked_sub(USER_SGPRS).is_some_and(|u| {
            native.layout.iter().any(|e| {
                e.sgprs > 0
                    && (u32::from(e.user_data)..u32::from(e.user_data) + e.sgprs)
                        .contains(&u32::from(u))
            })
        })
    };
    let code = |words: &[u32]| {
        words
            .iter()
            .flat_map(|w| w.to_le_bytes())
            .collect::<Vec<u8>>()
    };
    let p = ir::build(&code(&words), native.wave64, native.vgprs)?;
    let defs = writers(&p);
    let mut zeroed = Vec::new();
    for inst in p.blocks.iter().flat_map(|b| &b.insts) {
        let Fields::Smem {
            data: Some(Operand::Scalar { code: dst, dwords }),
            base: Operand::Scalar { code: base, .. },
            ..
        } = inst.fields
        else {
            continue;
        };
        if !inst.name().starts_with("s_load_") {
            continue;
        }
        let Some(from) = inst
            .read(Reg::S(base))
            .and_then(|v| input_sgpr(&p, &defs, v, 0))
        else {
            continue;
        };
        if from < USER_SGPRS || held(from) {
            continue;
        }
        if dwords > 2 || inst.machine.words.len() != 2 {
            return Err(unsupported(
                inst.machine.offset,
                "a load of more than two dwords from the driver's table",
            ));
        }
        let at = inst.machine.offset / 4;
        for k in 0..2u8 {
            words[at + usize::from(k)] = if k < dwords {
                S_MOV_ZERO | u32::from(dst + k) << 16
            } else {
                S_NOP
            };
        }
        zeroed.push(inst.machine.offset);
    }
    if !zeroed.is_empty() {
        if !gs {
            return Err(unsupported(
                zeroed[0],
                "a load from the driver's table in an export program",
            ));
        }
        let p = ir::build(&code(&words), native.wave64, native.vgprs)?;
        only_addresses(&p, &zeroed)?;
    }
    Ok(NativeProgram {
        code: code(&words),
        ..native.clone()
    })
}

/// Each value's writer.
fn writers(p: &Program) -> HashMap<Value, &Inst> {
    p.blocks
        .iter()
        .flat_map(|b| &b.insts)
        .flat_map(|i| i.writes.iter().map(move |w| (w.1, i)))
        .collect()
}

/// The SGPR whose value on entry `v` is, through moves and masks of the
/// address's high bits.
fn input_sgpr(p: &Program, defs: &HashMap<Value, &Inst>, v: Value, depth: u32) -> Option<u8> {
    if let Some(&(Reg::S(n), _)) = p.inputs.iter().find(|i| i.1 == v) {
        return Some(n);
    }
    let inst = defs.get(&v)?;
    if depth > 8 {
        return None;
    }
    let Fields::Sop { src, .. } = &inst.fields else {
        return None;
    };
    let from = match (inst.name(), &src[..]) {
        ("s_mov_b32", [Operand::Scalar { code, .. }]) => *code,
        (
            "s_and_b32",
            [
                Operand::Scalar { code, .. },
                Operand::Literal(_) | Operand::Const(_),
            ],
        ) => *code,
        _ => return None,
    };
    input_sgpr(p, defs, inst.read(Reg::S(from))?, depth + 1)
}

/// What the zeroed loads at `offsets` gave feeds nothing but LDS write
/// addresses, through arithmetic.
fn only_addresses(p: &Program, offsets: &[usize]) -> Result<(), ShaderError> {
    let mut tainted: HashSet<Value> = HashSet::new();
    for inst in p.blocks.iter().flat_map(|b| &b.insts) {
        if offsets.contains(&inst.machine.offset) {
            tainted.extend(inst.writes.iter().map(|w| w.1));
        }
    }
    // Forward over the code until nothing changes (phis too).
    loop {
        let before = tainted.len();
        for block in &p.blocks {
            for phi in &block.phis {
                if phi.args.iter().any(|a| tainted.contains(a)) {
                    tainted.insert(phi.value);
                }
            }
            for inst in &block.insts {
                let reads: Vec<Value> = inst.reads.iter().map(|r| r.1).collect();
                if !reads.iter().any(|v| tainted.contains(v)) {
                    continue;
                }
                let bad = || {
                    unsupported(
                        inst.machine.offset,
                        "the driver's table read for more than output addresses",
                    )
                };
                match &inst.fields {
                    Fields::Sop { .. } | Fields::Valu(_) => {
                        tainted.extend(inst.writes.iter().map(|w| w.1));
                    }
                    Fields::Ds {
                        addr: Some(Operand::Vector { reg, .. }),
                        ..
                    } if inst.name().starts_with("ds_write") => {
                        let addr = inst.read(Reg::V(*reg));
                        let other = inst.reads.iter().any(|r| {
                            Some(r.1) != addr
                                && r.0 != Reg::S(ir::M0)
                                && r.0 != Reg::S(ir::EXEC)
                                && r.0 != Reg::S(ir::EXEC + 1)
                                && tainted.contains(&r.1)
                        });
                        if other {
                            return Err(bad());
                        }
                    }
                    _ => return Err(bad()),
                }
            }
        }
        if tainted.len() == before {
            return Ok(());
        }
    }
}

/// The I/O accesses of a [`prepare`]d ES or GS.
pub fn analyze(p: &Program, stage: HwStage) -> Result<Merged, ShaderError> {
    let gs = match stage {
        HwStage::Es => false,
        HwStage::Gs => true,
        _ => return Ok(Merged::default()),
    };
    let defs = writers(p);
    let mut m = Merged::default();
    let mut base: Option<Value> = None;
    let mut io_block = None;
    let mut lowest = u32::MAX;
    for (b, block) in p.blocks.iter().enumerate() {
        for (i, inst) in block.insts.iter().enumerate() {
            let at = inst.machine.offset;
            let mut one_block = || -> Result<(), ShaderError> {
                if gs && io_block.replace(b).is_some_and(|o| o != b) {
                    return Err(unsupported(
                        at,
                        "a geometry program's outputs or emits in branches",
                    ));
                }
                Ok(())
            };
            match &inst.fields {
                Fields::Exp { .. } => return Err(unsupported(at, "an export in a merged stage")),
                Fields::Sopp { imm } if inst.name() == "s_sendmsg" => {
                    // (`prepare` refused the others.)
                    one_block()?;
                    let (op, stream) = (imm >> 4 & 7, imm >> 8 & 3);
                    if stream != 0 {
                        return Err(unsupported(at, "a geometry stream other than 0"));
                    }
                    let msg = match op {
                        GS_OP_EMIT => {
                            m.emits += 1;
                            Message::Emit(m.emits - 1)
                        }
                        GS_OP_CUT => Message::Cut,
                        _ => {
                            return Err(unsupported(
                                at,
                                "a geometry message other than emit or cut",
                            ));
                        }
                    };
                    m.messages.insert((b, i), msg);
                }
                Fields::Ds {
                    addr,
                    gds,
                    offset0,
                    offset1,
                    ..
                } => {
                    let name = inst.name();
                    let elements = ds_elements(name, *offset0, *offset1).filter(|_| !gds);
                    let addr = match addr {
                        Some(Operand::Vector { reg, .. }) => inst.read(Reg::V(*reg)),
                        _ => None,
                    };
                    let (Some(elements), Some(addr)) = (elements, addr) else {
                        return Err(unsupported(
                            at,
                            "an LDS access of a merged stage that is no input or output",
                        ));
                    };
                    if name.starts_with("ds_write") {
                        one_block()?;
                        if base.replace(addr).is_some_and(|a| a != addr) {
                            return Err(unsupported(
                                at,
                                "a merged stage's outputs at more than one address",
                            ));
                        }
                        lowest = lowest.min(elements.iter().map(|e| e.0).min().unwrap_or(0));
                        m.writes.insert((b, i));
                    } else if gs {
                        let vertex = vertex_of(p, &defs, addr).ok_or(unsupported(
                            at,
                            "a geometry input read at an address of no vertex",
                        ))?;
                        m.reads.insert((b, i), vertex);
                    } else {
                        return Err(unsupported(at, "an LDS read in an export program"));
                    }
                }
                _ => {}
            }
        }
    }
    if m.writes.is_empty() {
        return Err(unsupported(0, "a merged stage without outputs"));
    }
    if lowest != 0 {
        return Err(unsupported(
            0,
            "a merged stage's outputs not at its item's base",
        ));
    }
    if gs && m.emits == 0 {
        return Err(unsupported(0, "a geometry program that emits nothing"));
    }
    Ok(m)
}

/// The vertex whose item `addr` is in, and the byte offset into it: found
/// by computing the address for two sets of vertex addresses.
fn vertex_of(p: &Program, defs: &HashMap<Value, &Inst>, addr: Value) -> Option<(u8, u32)> {
    let sets: [[u32; 6]; 2] = [
        std::array::from_fn(|k| 0x0400 + 0x0100 * k as u32),
        std::array::from_fn(|k| 0x1230 + 0x0310 * k as u32),
    ];
    let mut found = Vec::new();
    let mut at = [0u32; 2];
    for (n, set) in sets.iter().enumerate() {
        let mut env = HashMap::new();
        for (pair, &reg) in VERTEX_VGPRS.iter().enumerate() {
            if let Some(&(_, v)) = p.inputs.iter().find(|i| i.0 == Reg::V(reg)) {
                env.insert(v, set[2 * pair] | set[2 * pair + 1] << 16);
            }
        }
        at[n] = eval(defs, &env, addr, 0)?;
    }
    for k in 0..6 {
        let c0 = at[0].wrapping_sub(4 * sets[0][k]);
        let c1 = at[1].wrapping_sub(4 * sets[1][k]);
        if c0 == c1 && c0 < 0x1000 {
            found.push((k as u8, c0));
        }
    }
    match found[..] {
        [one] => Some(one),
        _ => None,
    }
}

/// `v` computed from the inputs `env` gives (address arithmetic only).
fn eval(
    defs: &HashMap<Value, &Inst>,
    env: &HashMap<Value, u32>,
    v: Value,
    depth: u32,
) -> Option<u32> {
    if let Some(&x) = env.get(&v) {
        return Some(x);
    }
    if depth > 32 {
        return None;
    }
    let inst = defs.get(&v)?;
    if inst.writes.len() != 1 && !matches!(inst.fields, Fields::Sop { .. }) {
        return None;
    }
    let operand = |o: &Operand, sel: Option<u8>| -> Option<u32> {
        let x = match *o {
            Operand::Vector { reg, dwords: 1 } => {
                eval(defs, env, inst.read(Reg::V(reg))?, depth + 1)?
            }
            Operand::Scalar { code, dwords: 1 } => {
                eval(defs, env, inst.read(Reg::S(code))?, depth + 1)?
            }
            Operand::Const(c) => crate::resource::inline(c)?,
            Operand::Literal(x) => x,
            _ => return None,
        };
        Some(match sel {
            None | Some(6) => x,
            Some(s @ 0..=3) => x >> (8 * u32::from(s)) & 0xFF,
            Some(4) => x & 0xFFFF,
            Some(5) => x >> 16,
            _ => return None,
        })
    };
    let (name, args): (&str, Vec<u32>) = match &inst.fields {
        Fields::Valu(f) => {
            if f.dpp.is_some() || f.neg != 0 || f.abs != 0 || f.opsel != 0 || f.clamp || f.omod != 0
            {
                return None;
            }
            let sels = match f.sdwa {
                Some(s) if s.dst_sel != 6 || s.sext != 0 => return None,
                Some(s) => [Some(s.src_sel[0]), Some(s.src_sel[1])],
                None => [None, None],
            };
            let args = f
                .src
                .iter()
                .enumerate()
                .map(|(k, o)| operand(o, sels.get(k).copied().flatten()))
                .collect::<Option<_>>()?;
            (inst.name(), args)
        }
        Fields::Sop {
            src,
            dst: Some(Operand::Scalar { dwords: 1, .. }),
            ..
        } => (
            inst.name(),
            src.iter()
                .map(|o| operand(o, None))
                .collect::<Option<_>>()?,
        ),
        _ => return None,
    };
    let a = |k: usize| args.get(k).copied();
    let mask = |w: u32| if w >= 32 { u32::MAX } else { (1u32 << w) - 1 };
    Some(match name {
        "v_mov_b32" | "s_mov_b32" => a(0)?,
        "v_lshlrev_b32" => a(1)? << (a(0)? & 31),
        "v_lshrrev_b32" => a(1)? >> (a(0)? & 31),
        "s_lshl_b32" => a(0)? << (a(1)? & 31),
        "s_lshr_b32" => a(0)? >> (a(1)? & 31),
        "v_and_b32" | "s_and_b32" => a(0)? & a(1)?,
        "v_or_b32" | "s_or_b32" => a(0)? | a(1)?,
        "v_add_nc_u32" | "s_add_u32" | "s_add_i32" => a(0)?.wrapping_add(a(1)?),
        "v_sub_nc_u32" => a(0)?.wrapping_sub(a(1)?),
        "v_bfe_u32" => a(0)? >> (a(1)? & 31) & mask(a(2)? & 31),
        "s_bfe_u32" => a(0)? >> (a(1)? & 31) & mask(a(1)? >> 16 & 0x7F),
        "v_lshl_add_u32" => (a(0)? << (a(1)? & 31)).wrapping_add(a(2)?),
        "v_add_lshl_u32" => a(0)?.wrapping_add(a(1)?) << (a(2)? & 31),
        "v_lshl_or_b32" => a(0)? << (a(1)? & 31) | a(2)?,
        "v_and_or_b32" => a(0)? & a(1)? | a(2)?,
        "v_mad_u32_u24" => (a(0)? & 0xFF_FFFF)
            .wrapping_mul(a(1)? & 0xFF_FFFF)
            .wrapping_add(a(2)?),
        "v_mul_u32_u24" => (a(0)? & 0xFF_FFFF).wrapping_mul(a(1)? & 0xFF_FFFF),
        _ => return None,
    })
}
