//! Mesh programs' counts: the declared maxima, or with `VICTORY_MESH_EXACT=1`
//! the program's own (ported from VODKA's `meshexact`, LarpCity's
//! `LARP_MESH_EXACT`).
//!
//! The console program sends its counts from thread 0 in one allocation
//! request (`s_sendmsg` 9, `m0 = vertices | primitives << 12`), inside a
//! branch only thread 0 takes; DXIL wants one `setMeshOutputCounts` that
//! dominates every output write, with the same values in every thread.
//! Without the switch the call names the declared maxima and every
//! primitive starts culled, so the host runs the unused vertex and
//! primitive slots of every group. With it, where [`plan`] finds the two
//! count values made in the block that dominates the request (a block every
//! lane runs before any export), the call goes at that block's exit with
//! those counts, clamped to the maxima; a lane at or past a count writes
//! nothing, and a primitive naming a vertex past the vertex count is culled.
//! A program without such a plan keeps the maxima. Off by default (it
//! changes the DXIL, so it is part of the shader cache's key) until a run
//! shows it right on screen.

use std::collections::{HashMap, HashSet};

use super::{Attr, Bin, Lower, Reg, V, Value, Why, pred};
use crate::gfx10::{Fields, Operand};
use crate::ir::{Exit, M0, Program};

/// `VICTORY_MESH_EXACT=1`.
pub(super) fn mesh_exact() -> bool {
    if let Some(exact) = EXACT_OVERRIDE.get() {
        return exact;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VICTORY_MESH_EXACT").is_some_and(|v| v == "1"))
}

thread_local! {
    static EXACT_OVERRIDE: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

pub(in crate::emit) fn with_alternate_counts<T>(emit: impl FnOnce() -> T) -> T {
    struct Restore(Option<bool>);
    impl Drop for Restore {
        fn drop(&mut self) {
            EXACT_OVERRIDE.set(self.0);
        }
    }
    let _restore = Restore(EXACT_OVERRIDE.replace(Some(!mesh_exact())));
    emit()
}

#[cfg(test)]
#[test]
fn alternate_counts_restore_the_calling_threads_mode() {
    let initial = mesh_exact();
    with_alternate_counts(|| {
        assert_eq!(mesh_exact(), !initial);
        with_alternate_counts(|| assert_eq!(mesh_exact(), initial));
        assert_eq!(mesh_exact(), !initial);
    });
    assert_eq!(mesh_exact(), initial);
}

/// Where the counts are and where the call goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Plan {
    /// The IR block that is the request block's immediate dominator; the
    /// call goes at its exit.
    pub block: usize,
    pub vertices: Value,
    pub primitives: Value,
}

const SHAPE: &str = "m0 shape";

/// The count plan of mesh program `p` whose exports lie in
/// `export_blocks`, with allocation requests of message `alloc_req`, or
/// why there is none.
pub(super) fn plan(p: &Program, export_blocks: &HashSet<usize>, alloc_req: u16) -> Result<Plan, &'static str> {
    let requests: Vec<(usize, usize)> = p
        .blocks
        .iter()
        .enumerate()
        .flat_map(|(b, blk)| blk.insts.iter().enumerate().map(move |(i, inst)| (b, i, inst)))
        .filter(|(_, _, inst)| {
            inst.name() == "s_sendmsg" && matches!(inst.fields, Fields::Sopp { imm } if imm & 0xF == alloc_req)
        })
        .map(|(b, i, _)| (b, i))
        .collect();
    let &[(a, ri)] = &requests[..] else {
        return Err("requests");
    };
    let mut def: HashMap<Value, (usize, usize)> = HashMap::new();
    for (b, blk) in p.blocks.iter().enumerate() {
        for (i, inst) in blk.insts.iter().enumerate() {
            for &(_, w) in &inst.writes {
                def.insert(w, (b, i));
            }
        }
    }
    let inst_at = |(b, i): (usize, usize)| &p.blocks[b].insts[i];
    let scalar_src = |inst: &crate::ir::Inst, k: usize| -> Option<Value> {
        let Fields::Sop { src, .. } = &inst.fields else { return None };
        match src.get(k)? {
            &Operand::Scalar { code, dwords: 1 } => inst.read(Reg::S(code)),
            _ => None,
        }
    };
    // A value through its plain copies.
    let moves = |mut v: Value| -> Value {
        for _ in 0..64 {
            match def.get(&v).map(|&s| inst_at(s)) {
                Some(inst) if inst.name() == "s_mov_b32" => match scalar_src(inst, 0) {
                    Some(w) => v = w,
                    None => break,
                },
                _ => break,
            }
        }
        v
    };
    let m0 = inst_at((a, ri)).read(Reg::S(M0)).ok_or(SHAPE)?;
    let or = def.get(&moves(m0)).map(|&s| inst_at(s)).ok_or(SHAPE)?;
    if or.name() != "s_or_b32" {
        return Err(SHAPE);
    }
    let sides = [scalar_src(or, 0).ok_or(SHAPE)?, scalar_src(or, 1).ok_or(SHAPE)?].map(moves);
    let shifted = |v: Value| -> Option<Value> {
        let inst = def.get(&v).map(|&s| inst_at(s))?;
        let Fields::Sop { src, .. } = &inst.fields else { return None };
        // 140: the inline constant 12.
        let by_12 = matches!(src.get(1), Some(Operand::Const(140)) | Some(Operand::Literal(12)));
        (inst.name() == "s_lshl_b32" && by_12).then(|| scalar_src(inst, 0)).flatten().map(moves)
    };
    let (vertices, primitives) = match (shifted(sides[0]), shifted(sides[1])) {
        (None, Some(pr)) => (sides[0], pr),
        (Some(pr), None) => (sides[1], pr),
        _ => return Err(SHAPE),
    };
    // Both made outside the request block (not by its instructions, not by its joins).
    let phis_a: HashSet<Value> = p.blocks[a].phis.iter().map(|phi| phi.value).collect();
    for v in [vertices, primitives] {
        if def.get(&v).is_some_and(|d| d.0 == a) || phis_a.contains(&v) {
            return Err(SHAPE);
        }
    }
    let order = crate::ir::reverse_postorder(&p.blocks);
    let mut index = vec![usize::MAX; p.blocks.len()];
    for (n, &b) in order.iter().enumerate() {
        index[b] = n;
    }
    let idom = crate::ir::idoms(&p.blocks, &order, &index);
    let d = idom[a];
    if d == usize::MAX || d == a {
        return Err("request in the entry");
    }
    // Every block reached from the entry without passing D.
    let without_d = reached(p, 0, d);
    if export_blocks.contains(&d) || export_blocks.iter().any(|&e| without_d[e]) {
        return Err("export not behind");
    }
    let ends = |b: usize| matches!(p.blocks[b].exit, Exit::End | Exit::Indirect);
    if d != 0 && (0..p.blocks.len()).any(|b| without_d[b] && ends(b)) {
        return Err("not every lane");
    }
    // D again from its own successors: a loop.
    let mut again = vec![false; p.blocks.len()];
    let mut stack: Vec<usize> = p.blocks[d].exit.successors();
    while let Some(b) = stack.pop() {
        if b == d {
            return Err("in a loop");
        }
        if !std::mem::replace(&mut again[b], true) {
            stack.extend(p.blocks[b].exit.successors());
        }
    }
    Ok(Plan { block: d, vertices, primitives })
}

/// The blocks reached from `from` without entering `avoid` (`from` itself
/// counts unless it is `avoid`).
fn reached(p: &Program, from: usize, avoid: usize) -> Vec<bool> {
    let mut seen = vec![false; p.blocks.len()];
    if from == avoid {
        return seen;
    }
    let mut stack = vec![from];
    seen[from] = true;
    while let Some(b) = stack.pop() {
        for s in p.blocks[b].exit.successors() {
            if s != avoid && !seen[s] {
                seen[s] = true;
                stack.push(s);
            }
        }
    }
    seen
}

impl Lower<'_> {
    /// Mesh: the counts and the primitives no lane exports, in the entry
    /// block; with [`mesh_exact`] and a plan, at the plan's block instead
    /// ([`Self::mesh_counts_at`]).
    pub(super) fn mesh_prologue(&mut self, mut mesh: super::super::shader::Mesh) -> Result<(), Why> {
        let threads = self.s.threads.expect("mesh")[0];
        if mesh.topology != 2 {
            return Err("a mesh shader not drawing triangles");
        }
        if threads > 128 || mesh.max_vertices > 256 || mesh.max_primitives > 256 {
            return Err("a mesh shader beyond the host's limits");
        }
        // D3D12 caps the outputs of the declared maxima at 32 KiB. Lane n
        // writes only vertex n and primitive n, so maxima past the lanes are
        // never reached: they come down to the lane count when the outputs
        // do not fit.
        use super::super::container::{MESH_OUTPUT_LIMIT, mesh_output_bytes};
        let (outputs, prims) = (&self.s.outputs, &self.s.prims);
        let fits = |m: super::super::shader::Mesh| {
            mesh_output_bytes(outputs, prims, m.max_vertices, m.max_primitives) <= MESH_OUTPUT_LIMIT
        };
        if !fits(mesh) {
            mesh.max_vertices = mesh.max_vertices.min(threads);
            mesh.max_primitives = mesh.max_primitives.min(threads);
            // shortcut: outputs past the cap even at the lane count are
            // still emitted with the lower maxima (drivers take them);
            // refuse them here if one hangs.
            // Experiment (`VICTORY_MESH_OUTPUT_STRICT=1`): they are refused.
            if !fits(mesh) && std::env::var_os("VICTORY_MESH_OUTPUT_STRICT").is_some() {
                return Err("a mesh shader whose outputs pass the host's 32 KiB");
            }
            self.s.mesh = Some(mesh);
        }
        if mesh_exact() {
            let exports: HashSet<usize> = self.x.io.exports.iter().map(|e| e.site.0).collect();
            self.mesh_plan = plan(self.x.p, &exports, super::GS_ALLOC_REQ)
                .ok()
                // A block the host does not lower, or not every lane runs, keeps the maxima.
                .filter(|plan| self.block.get(plan.block).is_some_and(Option::is_some) && self.all_lanes(plan.block));
            if self.mesh_plan.is_some() {
                return Ok(());
            }
        }
        let e = self.s.entry;
        let void = self.s.t.void;
        let (v, p) = (self.s.m.i32(mesh.max_vertices), self.s.m.i32(mesh.max_primitives));
        self.s.op(e, "setMeshOutputCounts", Attr::NoUnwind, void, 168, &[v, p]);
        self.mesh_pre_cull(mesh, p, false);
        Ok(())
    }

    /// Mesh: the culls of every primitive of the declared count before any
    /// lane exports its own, in the current block; under `index < p` where
    /// lanes reach past `p` (or, with `always`, everywhere: `p` the
    /// program's own count).
    fn mesh_pre_cull(&mut self, mesh: super::super::shader::Mesh, p: V, always: bool) {
        let threads = self.s.threads.expect("mesh")[0];
        let void = self.s.t.void;
        let flat = self.mesh_thread();
        let z = self.s.m.i32(0);
        // Every primitive of the declared count starts culled, also those
        // past the lanes (a count of 256 with 128 lanes): lane n culls
        // primitives n, n + lanes, ... The host draws all it was promised,
        // and one never written has whatever indices its memory held: long
        // triangles over the whole target, each pixel of them shaded.
        let passes = mesh.max_primitives.div_ceil(threads.max(1));
        for pass in 0..passes {
            let index = if pass == 0 {
                flat
            } else {
                let past = self.s.m.i32(pass * threads);
                self.s.m.bin(self.cur, Bin::Add, flat, past)
            };
            let guard = (always || (pass + 1) * threads > mesh.max_primitives)
                .then(|| self.s.m.cmp(self.cur, pred::IULT, index, p));
            let at = self.begin_guarded(guard);
            self.s.op(self.cur, "emitIndices", Attr::NoUnwind, void, 169, &[index, z, z, z]);
            self.end_guarded(at, &[]);
        }
    }

    /// At the exit of the plan's block `b` (the current block): the
    /// program's own counts, clamped to the declared maxima, the call and
    /// the culls; the maxima where a count has no value here.
    pub(super) fn mesh_counts_at(&mut self, b: usize) -> Result<(), Why> {
        let Some(plan) = self.mesh_plan.filter(|plan| plan.block == b) else { return Ok(()) };
        let mesh = self.s.mesh.ok_or("mesh counts outside a mesh program")?;
        let (mv, mp) = (self.s.m.i32(mesh.max_vertices), self.s.m.i32(mesh.max_primitives));
        let void = self.s.t.void;
        let (v, p) = match (self.i32_of(plan.vertices), self.i32_of(plan.primitives)) {
            (Ok(vr), Ok(pr)) => {
                let c = self.cur;
                let v_in = self.s.m.cmp(c, pred::IULT, vr, mv);
                let v = self.s.m.select(c, v_in, vr, mv);
                let p_in = self.s.m.cmp(c, pred::IULT, pr, mp);
                let p = self.s.m.select(c, p_in, pr, mp);
                self.mesh_counts = Some((v, p));
                (v, p)
            }
            _ => (mv, mp),
        };
        self.s.op(self.cur, "setMeshOutputCounts", Attr::NoUnwind, void, 168, &[v, p]);
        self.mesh_pre_cull(mesh, p, self.mesh_counts.is_some());
        Ok(())
    }

    /// `guard` and, with the program's own counts, the lane below the
    /// primitive count (`primitive`) or the vertex count: a write past a
    /// count is undefined on the host.
    pub(super) fn mesh_count_guard(&mut self, guard: Option<V>, flat: V, primitive: bool) -> Option<V> {
        let Some((v, p)) = self.mesh_counts else { return guard };
        let inside = self.s.m.cmp(self.cur, pred::IULT, flat, if primitive { p } else { v });
        Some(match guard {
            Some(g) => self.s.m.bin(self.cur, Bin::And, g, inside),
            None => inside,
        })
    }

    /// `culled`, or with the program's own counts also a primitive naming a
    /// vertex at or past the vertex count.
    pub(super) fn mesh_cull_past(&mut self, culled: V, indices: [V; 3]) -> V {
        let Some((v, _)) = self.mesh_counts else { return culled };
        let c = self.cur;
        indices.iter().fold(culled, |culled, &i| {
            let past = self.s.m.cmp(c, pred::IUGE, i, v);
            self.s.m.bin(c, Bin::Or, culled, past)
        })
    }
}
