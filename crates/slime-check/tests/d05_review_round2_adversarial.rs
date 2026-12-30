//! Independent Round 2 adversarial tests targeting new D05 changes:
//! `Secret.declassify_ct_bit`, `Secret.declassify_ciphertext`, `a.as_slice()[0]`,
//! `String.push_str`, and conditional interprocedural declassification.

use slime_check::{check_module_for_target, PointerWidth};
use slime_diagnostics::{Diagnostic, FileId};
use slime_hir::{lower_module_for_target, ModuleId};
use slime_syntax::{parse_with_edition, Edition};

fn check(src: &str) -> Vec<Diagnostic> {
    let parsed = parse_with_edition(FileId(0), src, Edition::V05);
    assert!(
        !parsed.diagnostics.has_errors(),
        "unexpected parse errors:\n{src}\n{:?}",
        parsed.diagnostics.into_vec()
    );
    let hir = lower_module_for_target(ModuleId(0), &parsed.module, PointerWidth::W64);
    assert!(
        !hir.diagnostics.has_errors(),
        "unexpected hir errors:\n{src}\n{:?}",
        hir.diagnostics.into_vec()
    );
    check_module_for_target(&hir, PointerWidth::W64)
        .diagnostics
        .into_vec()
        .into_iter()
        .filter(|d| d.is_error())
        .collect()
}

fn codes(errs: &[Diagnostic]) -> Vec<&str> {
    errs.iter().filter_map(|d| d.code.map(|c| c.as_str())).collect()
}

fn assert_has_code(label: &str, src: &str, want: &str) {
    let errs = check(src);
    let got = codes(&errs);
    assert!(
        got.contains(&want),
        "{label}: expected {want}, got {got:?}\nfull:\n{errs:#?}\nsource:\n{src}"
    );
}

#[test]
fn d05_r2_declassify_ciphertext_field_wipes_sibling_secret() {
    assert_has_code(
        "declassify_ct_field_must_not_wipe_sibling_secret_field",
        r#"
view struct Packet { secret: i32, ct: [u8] }
pub fn leak(s: Secret<i32>, ct: [u8]) -> i32 {
    let mut p = Packet { secret: 0i32, ct: ct }
    p.secret = s.expose_secret()
    Secret.declassify_ciphertext(p.ct)
    if p.secret == 42i32 { 1i32 } else { 0i32 }
}
"#,
        "E0335",
    );
}

#[test]
fn d05_r2_declassify_ciphertext_via_helper_inside_branch() {
    assert_has_code(
        "declassify_ciphertext_via_helper_inside_branch",
        r#"
capability Record { fn emit(x: [u8]) }
fn wipe(b: [u8]) {
    Secret.declassify_ciphertext(b)
}
pub fn leak(pub_cond: bool, s: Secret<[u8; 4]>) uses { Record } {
    let mut buf = s.expose_secret()
    if pub_cond {
        wipe(buf.as_slice())
    }
    Record.emit(buf.as_slice())
}
"#,
        "E0338",
    );
}

#[test]
fn d05_r2_declassify_ct_bit_inside_branch_and_full_byte() {
    assert_has_code(
        "declassify_ct_bit_inside_branch_must_be_rejected",
        r#"
pub fn leak(pub_cond: bool, s: Secret<u8>) -> bool {
    let mut out: u8 = 0u8
    if pub_cond {
        out = Secret.declassify_ct_bit(s.expose_secret())
    }
    out == 0x42u8
}
"#,
        "E0336",
    );
    assert_has_code(
        "declassify_ciphertext_via_helper_inside_branch",
        r#"
capability Record { fn emit(x: [u8]) }
fn wipe(b: [u8]) {
    Secret.declassify_ciphertext(b)
}
pub fn leak(pub_cond: bool, s: Secret<[u8; 4]>) uses { Record } {
    let mut buf = s.expose_secret()
    if pub_cond {
        wipe(buf.as_slice())
    }
    Record.emit(buf.as_slice())
}
"#,
        "E0338",
    );
}

#[test]
fn d05_r2_inline_as_slice_index_drops_direct_elem_taint() {
    assert_has_code(
        "inline_as_slice_bool_branch",
        r#"
pub fn leak(s: Secret<bool>) -> i32 {
    let mut a: [bool; 2] = [false, false]
    a[0usize] = s.expose_secret()
    if a.as_slice()[0usize] { 1i32 } else { 0i32 }
}
"#,
        "E0336",
    );
    assert_has_code(
        "inline_as_slice_div",
        r#"
pub fn leak(s: Secret<u32>) -> u32 {
    let mut a: [u32; 2] = [1u32, 1u32]
    a[0usize] = s.expose_secret()
    100u32 / a.as_slice()[0usize]
}
"#,
        "E0336",
    );
}

#[test]
fn d05_r2_string_push_str_drops_taint() {
    assert_has_code(
        "string_push_str_secret_eq",
        r#"
capability Record { fn emit(x: str) }
pub fn leak(s: Secret<str>) uses { Record } {
    let mut buf = String.from("tok=")
    buf.push_str(s.expose_secret())
    Record.emit(buf.as_str())
}
"#,
        "E0338",
    );
}
