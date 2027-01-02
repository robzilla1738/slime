//! Independent blind adversarial test for incremental MIR external-const span shifts (#5).
//! Written before reading the fix diff on `v0.1.0/fix/helium2-fix-consolidate`.

use slime_db::SlimeDb;

fn assert_matches_clean(warm: &SlimeDb, path: &str, src: &str, step: &str) {
    let id = warm.file_id(path).expect("warm file id");
    let mut clean = SlimeDb::new();
    let cid = clean.set_file(path, src).file;
    assert_eq!(
        warm.diagnostics_json(id),
        clean.diagnostics_json(cid),
        "diagnostics mismatch at {step}"
    );
    assert_eq!(
        warm.verified_mir(id).map(|m| &m.functions),
        clean.verified_mir(cid).map(|m| &m.functions),
        "MIR mismatch at {step}"
    );
}

#[test]
fn multiple_external_const_arrays_shift_and_value_change_match_clean_mir() {
    let path = "rev_delta_blind_consts.slime";
    let head = "const C_A: [u32; 4] = [10u32, 20u32, 30u32, 40u32]\n";
    let mid = "const C_B: [u32; 4] = [1u32, 2u32, 3u32, 4u32]\n";
    let tail = r#"
pub fn compute(i: usize) -> u32 {
    let a = C_A
    let b = C_B
    a[i] + b[i]
}

pub fn untouched(x: i32) -> i32 {
    x * 2i32 + 1i32
}
"#;
    let base = format!("{head}{mid}{tail}");
    let mut warm = SlimeDb::new();
    warm.set_file(path, &base);
    assert_matches_clean(&warm, path, &base, "base");

    // 1. Multi-byte UTF-8 shift before C_A (positive shift).
    let s1 = format!("// 🍃 shifted-before-both-consts-0123456789\n{head}{mid}{tail}");
    warm.set_file(path, &s1);
    assert_matches_clean(&warm, path, &s1, "shift_before_both");

    // 2. Shift between C_A and C_B only (C_A stays, C_B and compute shift).
    let s2 = format!(
        "// 🍃 shifted-before-both-consts-0123456789\n{head}// mid-shift-abcdef\n{mid}{tail}"
    );
    warm.set_file(path, &s2);
    assert_matches_clean(&warm, path, &s2, "shift_between_consts");

    // 3. Negative shift back to original offsets.
    warm.set_file(path, &base);
    assert_matches_clean(&warm, path, &base, "negative_shift_back");

    // 4. Same-length constant mutation in C_A must invalidate/relower `compute`!
    let s4_head = "const C_A: [u32; 4] = [99u32, 20u32, 30u32, 40u32]\n";
    let s4 = format!("{s4_head}{mid}{tail}");
    assert_eq!(s4.len(), base.len());
    warm.set_file(path, &s4);
    assert_matches_clean(&warm, path, &s4, "same_len_const_value_change");

    // 5. Same-length shift where `compute` stays at the exact same byte range
    //    (pad before C_A removed by same byte count inserted right after C_B).
    let pad = "// 01234567890123456789\n";
    let s5a = format!("{pad}{s4_head}{mid}{tail}");
    warm.set_file(path, &s5a);
    assert_matches_clean(&warm, path, &s5a, "s5a_pad_before");
    let s5b = format!("{s4_head}{mid}{pad}{tail}");
    assert_eq!(s5a.len(), s5b.len());
    warm.set_file(path, &s5b);
    assert_matches_clean(&warm, path, &s5b, "s5b_const_moved_fn_same_span");
}
