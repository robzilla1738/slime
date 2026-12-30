//! Blind adversarial review tests for `std/simd.slime` (V03).

use slime_check::PointerWidth;
use slime_lower::{compile_to_mir_for_target, BuildProfile};
use slime_mir::verify_all;
use slime_stdlib::get_module;
use slime_vm::Vm;

fn run_simd_program(extra: &str) {
    let simd = get_module("simd").expect("std.simd module");
    let full = format!("{}\n{extra}\n", simd.source_no_tests());
    for width in [PointerWidth::W32, PointerWidth::W64] {
        let mut mir = compile_to_mir_for_target("simd_rev", &full, BuildProfile::Dev, width)
            .unwrap_or_else(|e| panic!("compile failed ({width:?}): {e:?}"));
        verify_all(&mut mir).expect("MIR valid");
        let mut vm = Vm::new(&mir);
        vm.call_by_name("rev_main", Vec::new())
            .unwrap_or_else(|e| panic!("rev_main failed ({width:?}): {e}"));
    }
}

#[test]
fn review_std_simd_nan_signed_zero_fma_bitmask_and_rotate() {
    run_simd_program(
        r#"
pub fn rev_main() {
    // 1. Signed zero & NaN min/max parity (must match scalar min/max)
    let nz = f32.from_bits(0x80000000u32)
    let pz = f32.from_bits(0x00000000u32)
    let qn1 = f32.from_bits(0x7fc01234u32)
    let qn2 = f32.from_bits(0x7fc05678u32)
    let sn = f32.from_bits(0x7f800001u32)
    let subn = f32.from_bits(0x00000001u32)
    let nsubn = f32.from_bits(0x80000001u32)

    let va = SimdF32.from_array([nz, pz, qn1, subn, sn])
    let vb = SimdF32.from_array([pz, nz, qn2, nsubn, 1.5f32])
    let vmin = va.min(vb)
    let vmax = va.max(vb)
    assert vmin.get(0usize).to_bits() == 0x80000000u32
    assert vmin.get(1usize).to_bits() == 0x80000000u32
    assert vmax.get(0usize).to_bits() == 0x00000000u32
    assert vmax.get(1usize).to_bits() == 0x00000000u32
    assert vmin.get(2usize).to_bits() == min(qn1, qn2).to_bits()
    assert vmax.get(2usize).to_bits() == max(qn1, qn2).to_bits()
    assert vmin.get(3usize).to_bits() == 0x80000001u32
    assert vmax.get(3usize).to_bits() == 0x00000001u32
    // Verify scalar min(sNaN, 1.5) == 1.5 (number-preferred IEEE-754-2019!)
    assert vmin.get(4usize).to_bits() == 1.5f32.to_bits()
    assert vmax.get(4usize).to_bits() == 1.5f32.to_bits()

    // 2. Ordered sum preserves -0.0 and cancellation order
    let nzs = SimdF32.from_array([nz, nz, nz])
    assert nzs.reduce_sum().to_bits() == 0x80000000u32
    let cc = SimdF32.from_array([1.0e16f32, 1.0f32, -1.0e16f32])
    assert cc.reduce_sum().to_bits() == ((1.0e16f32 + 1.0f32) + -1.0e16f32).to_bits()

    // 3. Dot product non-contraction (must match scalar non-FMA)
    let p = f32.from_bits(0x3f800800u32)
    let da = SimdF32.from_array([p, 1.0f32, 0.0f32])
    let db = SimdF32.from_array([p, -1.0f32, 0.0f32])
    assert da.dot(db).to_bits() == 0x3a000000u32

    // 4. Mask<64> bit 63 and Mask<65> truncation
    let mut b64 = [false; 64]
    b64[0usize] = true
    b64[63usize] = true
    let m64 = Mask.from_array(b64)
    assert m64.bitmask() == (1u64 | (1u64 << 63u32))
    assert m64.count() == 2usize

    // 5. rotate_left / rotate_right beyond N and interleave_lo odd N=5
    let g = Simd.from_array([1, 2, 3, 4, 5])
    let h = Simd.from_array([10, 20, 30, 40, 50])
    let rl = g.rotate_left(7usize)
    let rr = g.rotate_right(7usize)
    assert rl.get(0usize) == 3
    assert rl.get(4usize) == 2
    assert rr.get(0usize) == 4
    assert rr.get(4usize) == 3
    let il = g.interleave_lo(h)
    assert il.get(0usize) == 1
    assert il.get(1usize) == 10
    assert il.get(2usize) == 2
    assert il.get(3usize) == 20
    assert il.get(4usize) == 3

    // 6. SimdI32 wrapping_add wraps cleanly
    let wi = SimdI32.from_array([2147483647, -2147483648])
    let wj = SimdI32.from_array([1, -1])
    let wr = wi.wrapping_add(wj)
    assert wr.get(0usize) == -2147483648
    assert wr.get(1usize) == 2147483647
}
"#,
    );
}

#[test]
fn review_std_simd_zero_lane_and_oob_traps() {
    let simd = get_module("simd").expect("std.simd module");
    let full = format!(
        "{}\n{}\n",
        simd.source_no_tests(),
        r#"
pub fn rev_zero_mask() {
    let m0 = Mask.from_array([false; 0])
    assert !m0.any()
    assert m0.all()
    assert m0.none()
    assert m0.count() == 0usize
    assert m0.bitmask() == 0u64
}

pub fn rev_oob_permute() {
    let v = Simd.from_array([1, 2, 3])
    let _bad = v.permute([0usize, 3usize, 1usize])
}

pub fn rev_overflow_add() {
    let a = SimdI32.from_array([2147483647])
    let b = SimdI32.from_array([1])
    let _bad = a.add(b)
}
"#
    );
    let mut mir = compile_to_mir_for_target("simd_traps", &full, BuildProfile::Dev, PointerWidth::W64)
        .expect("compile");
    verify_all(&mut mir).expect("MIR valid");
    Vm::new(&mir)
        .call_by_name("rev_zero_mask", Vec::new())
        .expect("zero mask");
    assert!(
        Vm::new(&mir)
            .call_by_name("rev_oob_permute", Vec::new())
            .is_err(),
        "oob permute must trap"
    );
    assert!(
        Vm::new(&mir)
            .call_by_name("rev_overflow_add", Vec::new())
            .is_err(),
        "SimdI32.add overflow must trap"
    );
}
