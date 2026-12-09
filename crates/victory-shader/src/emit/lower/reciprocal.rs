//! Correct the host divide where its error can change a whole-number result.
//! In the screen-space reflection binning pass, `ceil(w * rcp(w / 2))`
//! must be 2. A reciprocal one ULP high sends the rays to the wrong bins.

use super::{Bin, Cast, HashMap, HashSet, Inst, Lower, Program, Reg, V, Value, pred};
use crate::gfx10::{Fields, Operand, Valu};

// Above this, the quotient approaches the denormal range on the host.
const MAX_EXPONENT: u32 = 251;

enum Source<'a> {
    Reciprocal,
    Phi(&'a [Value]),
    Operands(&'a Inst, bool),
}

fn inputs(inst: &Inst, operands: &Valu) -> impl Iterator<Item = Value> {
    let count = if inst.name() == "v_cndmask_b32" {
        2
    } else {
        operands.src.len()
    };
    operands.src.iter().take(count).filter_map(|operand| {
        let reg = match *operand {
            Operand::Vector { reg, .. } => Reg::V(reg),
            Operand::Scalar { code, .. } => Reg::S(code),
            _ => return None,
        };
        inst.read(reg)
    })
}

/// Walk backwards from the whole-number operations through moves, selects,
/// phis and at most one arithmetic operation. Examine only explicit data
/// operands, so a condition, implicit EXEC read or preserved old destination
/// does not make an unrelated reciprocal eligible.
fn quantized(program: &Program) -> HashSet<Value> {
    let mut sources = HashMap::new();
    let mut pending = Vec::new();
    for block in &program.blocks {
        for phi in &block.phis {
            if matches!(phi.reg, Reg::V(_) | Reg::S(_)) {
                sources.insert(phi.value, Source::Phi(&phi.args));
            }
        }
        for inst in &block.insts {
            let Fields::Valu(operands) = &inst.fields else {
                continue;
            };
            let source = match inst.name() {
                "v_ceil_f32" | "v_floor_f32" | "v_trunc_f32" | "v_rndne_f32" | "v_fract_f32"
                | "v_cvt_u32_f32" | "v_cvt_i32_f32" | "v_cvt_flr_i32_f32" | "v_cvt_rpi_i32_f32" => {
                    pending.extend(inputs(inst, operands).map(|value| (value, true)));
                    continue;
                }
                "v_rcp_f32" => Source::Reciprocal,
                "v_mov_b32" | "v_cndmask_b32"
                    if operands.sdwa.is_none() && operands.neg == 0 && operands.abs == 0 =>
                {
                    Source::Operands(inst, false)
                }
                "v_mul_f32" | "v_mul_legacy_f32" | "v_mac_f32" | "v_mac_legacy_f32"
                | "v_fmac_f32" | "v_fmac_legacy_f32" | "v_mad_f32" | "v_madak_f32"
                | "v_madmk_f32" | "v_mad_legacy_f32" | "v_fma_f32" | "v_fmaak_f32"
                | "v_fmamk_f32" | "v_fma_legacy_f32" | "v_add_f32" | "v_sub_f32"
                | "v_subrev_f32" | "v_min_f32" | "v_max_f32" => Source::Operands(inst, true),
                _ => continue,
            };
            if let Some(Operand::Vector { reg, .. }) = operands.dst
                && let Some(value) = inst.write(Reg::V(reg))
            {
                sources.insert(value, source);
            }
        }
    }

    let mut rounded = HashSet::new();
    let mut seen = HashSet::new();
    while let Some((value, may_cross_arithmetic)) = pending.pop() {
        if !seen.insert((value, may_cross_arithmetic)) {
            continue;
        }
        match sources.get(&value) {
            Some(Source::Reciprocal) => {
                rounded.insert(value);
            }
            Some(Source::Phi(args)) => {
                pending.extend(args.iter().map(|&arg| (arg, may_cross_arithmetic)));
            }
            Some(Source::Operands(inst, arithmetic)) if !arithmetic || may_cross_arithmetic => {
                if let Fields::Valu(operands) = &inst.fields {
                    pending.extend(
                        inputs(inst, operands)
                            .map(|arg| (arg, may_cross_arithmetic && !arithmetic)),
                    );
                }
            }
            _ => {}
        }
    }
    rounded
}

impl Lower<'_> {
    pub(super) fn reciprocal_needs_rounding(&self, inst: &Inst) -> bool {
        let rounded = self.rounded_reciprocals.get_or_init(|| quantized(self.x.p));
        inst.writes
            .iter()
            .any(|&(_, value)| rounded.contains(&value))
    }

    /// Adapted from Larp #3251. For normals, the low 32 bits of the product
    /// of the 24-bit significands measure its signed distance from
    /// the enclosing power of two. One ULP of the quotient moves this
    /// product by the input's significand. Estimate the ULP correction,
    /// then check the product again to choose the nearest result.
    pub(super) fn round_reciprocal(&mut self, a: V, r: V) -> V {
        let c = self.cur;
        let ab = self.as_int(a);
        let rb = self.as_int(r);
        let zero = self.s.m.i32(0);
        let one = self.s.m.i32(1);
        let frac = self.s.m.i32(0x007f_ffff);
        let hidden = self.s.m.i32(0x0080_0000);
        let shift = self.s.m.i32(23);
        let exponent_mask = self.s.m.i32(0xff);
        let exponent_limit = self.s.m.i32(MAX_EXPONENT - 1);
        let exponent = self.s.m.bin(c, Bin::LShr, ab, shift);
        let exponent = self.s.m.bin(c, Bin::And, exponent, exponent_mask);
        let exponent = self.s.m.bin(c, Bin::Sub, exponent, one);
        let normal = self.s.m.cmp(c, pred::IULE, exponent, exponent_limit);

        let ma = self.s.m.bin(c, Bin::And, ab, frac);
        let ma = self.s.m.bin(c, Bin::Or, ma, hidden);
        let mr = self.s.m.bin(c, Bin::And, rb, frac);
        let mr = self.s.m.bin(c, Bin::Or, mr, hidden);
        let error = self.s.m.bin(c, Bin::Mul, ma, mr);
        let error = self.s.m.cast(c, Cast::SiToFp, error, self.s.t.f32);

        // |r| scaled by the input's exponent and 2^-23 approximates 1 / ma.
        let abs_mask = self.s.m.i32(0x7fff_ffff);
        let scale_mask = self.s.m.i32(0x7f80_0000);
        let abs = self.s.m.bin(c, Bin::And, rb, abs_mask);
        let abs = self.as_float(abs);
        let scale = self.s.m.bin(c, Bin::And, ab, scale_mask);
        let scale = self.as_float(scale);
        let inverse = self.s.m.bin(c, Bin::Mul, abs, scale);
        let ulp = self.s.m.f32(0x3400_0000);
        let inverse = self.s.m.bin(c, Bin::Mul, inverse, ulp);
        let error = self.s.m.bin(c, Bin::Mul, error, inverse);
        let zero_float = self.s.m.f32(0);
        let error = self.s.m.select(c, normal, error, zero_float);
        let steps = self.unary(26, error); // Round_ne.
        let steps = self.s.m.cast(c, Cast::FpToSi, steps, self.s.t.i32);
        let corrected = self.s.m.bin(c, Bin::Sub, rb, steps);
        let mr = self.s.m.bin(c, Bin::And, corrected, frac);
        let mr = self.s.m.bin(c, Bin::Or, mr, hidden);
        let error = self.s.m.bin(c, Bin::Mul, ma, mr);
        let twice = self.s.m.bin(c, Bin::Shl, error, one);
        let negative_ma = self.s.m.bin(c, Bin::Sub, zero, ma);
        let high = self.s.m.cmp(c, pred::SGT, twice, ma);
        let low = self.s.m.cmp(c, pred::SLT, twice, negative_ma);
        let down = self.s.m.select(c, high, one, zero);
        let up = self.s.m.select(c, low, one, zero);
        let corrected = self.s.m.bin(c, Bin::Sub, corrected, down);
        let corrected = self.s.m.bin(c, Bin::Add, corrected, up);
        let result = self.s.m.select(c, normal, corrected, rb);
        self.as_float(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reaches_reflection_rounding_through_select_but_only_one_multiply() {
        let rcp = 0x7e0c_5501; // v_rcp_f32 v6, v1
        let iflag = 0x7e0c_5701; // v_rcp_iflag_f32 v6, v1
        let mul = 0x100c_0506; // v_mul_f32 v6, v6, v2
        let select = 0x020c_0f06; // v_cndmask_b32 v6, v6, v7, vcc
        let ceil = 0x7e00_4506; // v_ceil_f32 v0, v6
        let end = 0xbf81_0000;
        for (words, expected) in [
            (vec![rcp, select, mul, select, ceil, end], true),
            (vec![rcp, mul, mul, ceil, end], false),
            (vec![rcp, mul, end], false),
            (vec![iflag, mul, ceil, end], false),
        ] {
            let bytes: Vec<_> = words.into_iter().flat_map(u32::to_le_bytes).collect();
            let program = crate::ir::build(&bytes, false, 8).unwrap();
            assert_eq!(!quantized(&program).is_empty(), expected);
        }
    }

    /// CPU equivalent of the emitted integer correction.
    #[test]
    fn divide_error_cannot_turn_the_reflection_scale_from_two_to_three() {
        let correct = |a: f32, r: u32| {
            let a = a.to_bits();
            let ma = a & 0x007f_ffff | 0x0080_0000;
            let product = |r| ma.wrapping_mul(r & 0x007f_ffff | 0x0080_0000);
            let error = product(r) as i32;
            let inverse = f32::from_bits(r & 0x7fff_ffff)
                * f32::from_bits(a & 0x7f80_0000)
                * f32::from_bits(0x3400_0000);
            let rb = r.wrapping_sub((error as f32 * inverse).round_ties_even() as i32 as u32);
            let twice = (product(rb) << 1) as i32;
            rb.wrapping_sub(u32::from(twice > ma as i32))
                .wrapping_add(u32::from(twice < -(ma as i32)))
        };
        let wrong = f32::from_bits(0x3a85_3409);
        assert_eq!((1968.0 * wrong).ceil(), 3.0);
        assert_eq!(
            (1968.0 * f32::from_bits(correct(984.0, wrong.to_bits()))).ceil(),
            2.0
        );
        for a in (1..=4096).flat_map(|n| [n as f32, -n as f32]) {
            let expected = ((1.0 / f64::from(a)) as f32).to_bits();
            let exact = 1.0 / f64::from(a);
            let ulp =
                f64::from_bits(exact.abs().to_bits() & 0x7ff0_0000_0000_0000) / (1 << 23) as f64;
            for offset in -5..=5 {
                let r = expected.wrapping_add_signed(offset);
                if (f64::from(f32::from_bits(r)) - exact).abs() <= 2.5 * ulp {
                    assert_eq!(
                        correct(a, r),
                        expected,
                        "reciprocal of {a}, bit offset {offset}"
                    );
                }
            }
        }
    }
}
