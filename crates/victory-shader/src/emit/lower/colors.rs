//! Which pixel output a color export writes (LarpCity #3260 and #3261, by
//! iPixzl, by way of VODKA: faces turned dark and glossy in mirrors).
//!
//! The hardware numbers a pixel program's color exports densely over the
//! targets `CB_SHADER_MASK` enables: with targets 0 and 2 enabled, `mrt0`
//! is target 0 and `mrt1` is target 2. The stage data's export patches can
//! be numbered that way, so `mrt1` of such a program is the second enabled
//! target, not target 1. The compact numbering is taken only when the
//! exports are exactly `mrt0..mrtN-1` for the N enabled targets; a program
//! that writes fewer keeps the direct numbering, as every program had
//! before, since its slots fit either one.

use super::Lower;
use crate::io::{Export, Target};
use crate::native::StageIo;
use super::super::container::SigElement;

impl Lower<'_> {
    /// The pixel output element color export `n` writes, if any.
    pub(super) fn color_output(&self, n: u8) -> Option<usize> {
        color_outputs(&self.x.native.io, &self.s.outputs, &self.x.io.exports).get(usize::from(n)).copied().flatten()
    }
}

/// The output element per color export slot (see the module's comment).
fn color_outputs(stage: &StageIo, outputs: &[SigElement], exports: &[Export]) -> [Option<usize>; 8] {
    let mut direct = [None; 8];
    for (id, output) in outputs.iter().enumerate() {
        if output.kind == 16
            && let Some(row @ 0..=7) = output.row
        {
            direct[row as usize].get_or_insert(id);
        }
    }
    let StageIo::Ps { cb_shader_mask, .. } = stage else {
        return direct;
    };
    let mut compact = [None; 8];
    let mut count = 0;
    for (row, id) in direct.iter().enumerate() {
        if (cb_shader_mask >> (4 * row)) & 0xf != 0 {
            let Some(id) = *id else { return direct };
            compact[count] = Some(id);
            count += 1;
        }
    }
    let mut slots = 0u16;
    for export in exports {
        if let Target::Color(n @ 0..=7) = export.target {
            slots |= 1 << n;
        }
    }
    if slots == (1 << count) - 1 { compact } else { direct }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(row: u32) -> SigElement {
        SigElement {
            name: "SV_Target".into(),
            index: row,
            kind: 16,
            comp: 9,
            interp: 0,
            row: Some(row),
            col: 0,
            cols: 4,
            usage: 0xf,
            half: false,
        }
    }

    fn exports(slots: &[u8]) -> Vec<Export> {
        slots
            .iter()
            .map(|&n| Export { site: (0, 0), target: Target::Color(n), values: [None; 4], compressed: false, done: false })
            .collect()
    }

    fn ps(mask: u32) -> StageIo {
        StageIo::Ps { inputs: vec![], input_addr: 0, db_shader_control: 0, cb_shader_mask: mask, patches: vec![] }
    }

    #[test]
    fn dense_exports_go_to_the_enabled_targets() {
        let outputs = [target(0), target(1), target(2)];
        // Targets 0 and 2 enabled, mrt0 and mrt1 written: mrt1 is target 2.
        let map = color_outputs(&ps(0xf0f), &outputs, &exports(&[0, 1]));
        assert_eq!(&map[..2], &[Some(0), Some(2)]);
    }

    #[test]
    fn fewer_exports_or_no_mask_keep_the_direct_numbering() {
        let outputs = [target(0), target(1), target(2)];
        assert_eq!(color_outputs(&ps(0xf0f), &outputs, &exports(&[0]))[..3], [Some(0), Some(1), Some(2)]);
        assert_eq!(color_outputs(&ps(0), &outputs, &exports(&[0, 1]))[..3], [Some(0), Some(1), Some(2)]);
        // Every target enabled: both numberings are the same.
        assert_eq!(color_outputs(&ps(0xfff), &outputs, &exports(&[0, 1, 2]))[..3], [Some(0), Some(1), Some(2)]);
    }
}
