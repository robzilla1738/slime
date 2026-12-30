//! Independent blind adversarial checker tests for D05 (`Secret<T>` & constant-time rules).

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
        "{label}: expected {want}, got {got:?}\nfull diagnostics:\n{errs:#?}\nsource:\n{src}"
    );
}

fn assert_has_any(label: &str, src: &str, wants: &[&str]) {
    let errs = check(src);
    let got = codes(&errs);
    assert!(
        wants.iter().any(|w| got.contains(w)),
        "{label}: expected one of {wants:?}, got {got:?}\nfull diagnostics:\n{errs:#?}\nsource:\n{src}"
    );
}

fn assert_ok(label: &str, src: &str) {
    let errs = check(src);
    assert!(errs.is_empty(), "{label}: expected OK, got {errs:#?}\nsource:\n{src}");
}

#[test]
fn d05_review_controls_ct_straight_line_and_public_ops() {
    assert_ok(
        "ct_bitwise_mask_select",
        r#"
pub fn ct_select(flag: Secret<u8>, a: u8, b: u8) -> u8 {
    let f = flag.expose_secret() & 1u8
    let mask = 0u8.wrapping_sub(f)
    (a & mask) | (b & (mask ^ 0xffu8))
}
"#,
    );
    assert_ok(
        "public_index_into_secret_array_fixed_loop",
        r#"
pub fn xor_keys(k: Secret<[u8; 4]>, pt: [u8; 4]) -> u8 {
    let kb = k.expose_secret()
    let mut acc: u8 = 0u8
    for i in 0usize..4usize {
        acc = acc ^ (kb[i] ^ pt[i])
    }
    acc
}
"#,
    );
}

#[test]
fn d05_review_format_string_exposes_secret_to_record_and_branch() {
    assert_has_code(
        "fmt_string_to_record_emit",
        r#"
capability Record { fn emit(x: str) }
pub fn leak(s: Secret<str>) uses { Record } {
    let raw = s.expose_secret()
    let msg = "tok={raw}"
    Record.emit(msg)
}
"#,
        "E0338",
    );
    assert_has_code(
        "fmt_string_to_eq",
        r#"
pub fn leak(s: Secret<i32>) -> bool {
    let raw = s.expose_secret()
    let msg = "{raw}"
    msg == "42"
}
"#,
        "E0335",
    );
    assert_has_code(
        "console_eprintln_secret",
        r#"
pub fn leak(s: Secret<str>) uses { Console } {
    Console.eprintln(s.expose_secret())
}
"#,
        "E0338",
    );
}

#[test]
fn d05_review_struct_copy_loses_field_taint() {
    assert_has_code(
        "struct_copy_field_branch",
        r#"
@copy
struct Pair { a: bool, b: bool }
pub fn leak(s: Secret<bool>) -> i32 {
    let mut p = Pair { a: false, b: false }
    p.a = s.expose_secret()
    let q = p
    if q.a { 1i32 } else { 0i32 }
}
"#,
        "E0336",
    );
    assert_has_code(
        "struct_copy_field_eq",
        r#"
@copy
struct Pair { a: i32, b: i32 }
pub fn leak(s: Secret<i32>) -> bool {
    let mut p = Pair { a: 0i32, b: 0i32 }
    p.a = s.expose_secret()
    let q = p
    q.a == 7i32
}
"#,
        "E0335",
    );
    assert_has_code(
        "struct_copy_field_index",
        r#"
@copy
struct Pair { a: usize, b: usize }
pub fn leak(s: Secret<usize>, tbl: [u8; 4]) -> u8 {
    let mut p = Pair { a: 0usize, b: 0usize }
    p.a = s.expose_secret()
    let q = p
    tbl[q.a]
}
"#,
        "E0337",
    );
    assert_has_code(
        "struct_copy_field_record",
        r#"
@copy
struct Pair { a: i32, b: i32 }
pub fn leak(s: Secret<i32>) uses { Record } {
    let mut p = Pair { a: 0i32, b: 0i32 }
    p.a = s.expose_secret()
    let q = p
    Record.emit(q.a)
}
"#,
        "E0338",
    );
}

#[test]
fn d05_review_array_copy_and_slice_lose_direct_element_taint() {
    assert_has_code(
        "array_copy_bool_branch",
        r#"
pub fn leak(s: Secret<bool>) -> i32 {
    let mut a: [bool; 2] = [false, false]
    a[0usize] = s.expose_secret()
    let b = a
    if b[0usize] { 1i32 } else { 0i32 }
}
"#,
        "E0336",
    );
    assert_has_code(
        "array_copy_div",
        r#"
pub fn leak(s: Secret<u32>) -> u32 {
    let mut a: [u32; 2] = [1u32, 1u32]
    a[0usize] = s.expose_secret()
    let b = a
    100u32 / b[0usize]
}
"#,
        "E0336",
    );
    assert_has_code(
        "slice_range_bool_branch",
        r#"
pub fn leak(s: Secret<bool>) -> i32 {
    let mut a: [bool; 4] = [false; 4]
    a[0usize] = s.expose_secret()
    let sl = a[0usize..2usize]
    if sl[0usize] { 1i32 } else { 0i32 }
}
"#,
        "E0336",
    );
    assert_has_code(
        "slice_range_div",
        r#"
pub fn leak(s: Secret<u32>) -> u32 {
    let mut a: [u32; 4] = [1u32; 4]
    a[0usize] = s.expose_secret()
    let sl = a[0usize..2usize]
    100u32 / sl[0usize]
}
"#,
        "E0336",
    );
}

#[test]
fn d05_review_vec_push_drops_element_taint() {
    assert_has_code(
        "vec_push_branch",
        r#"
pub fn leak(s: Secret<bool>) -> i32 {
    let mut v: Vec<bool> = Vec.new()
    v.push(s.expose_secret())
    if v[0usize] { 1i32 } else { 0i32 }
}
"#,
        "E0336",
    );
    assert_has_code(
        "vec_push_eq",
        r#"
pub fn leak(s: Secret<u8>) -> bool {
    let mut v: Vec<u8> = Vec.new()
    v.push(s.expose_secret())
    v[0usize] == 0x42u8
}
"#,
        "E0335",
    );
    assert_has_code(
        "vec_push_record",
        r#"
pub fn leak(s: Secret<u8>) uses { Record } {
    let mut v: Vec<u8> = Vec.new()
    v.push(s.expose_secret())
    Record.emit(v)
}
"#,
        "E0338",
    );
}

#[test]
fn d05_review_closure_mutating_captured_local_loses_taint() {
    assert_has_code(
        "closure_writes_captured_local",
        r#"
pub fn leak(s: Secret<i32>) -> bool {
    let mut out: i32 = 0i32
    let f = || {
        out = s.expose_secret()
    }
    f()
    out == 7i32
}
"#,
        "E0335",
    );
    assert_has_code(
        "closure_writes_captured_local_branch",
        r#"
pub fn leak(s: Secret<bool>) -> i32 {
    let mut flag = false
    let f = || {
        flag = s.expose_secret()
    }
    f()
    if flag { 1i32 } else { 0i32 }
}
"#,
        "E0336",
    );
}

#[test]
fn d05_review_option_branching_methods_on_secret() {
    assert_has_code(
        "option_unwrap_or_on_secret",
        r#"
pub fn leak(s: Secret<Option<i32>>) -> i32 {
    s.expose_secret().unwrap_or(0i32)
}
"#,
        "E0336",
    );
    assert_has_code(
        "option_is_some_on_secret",
        r#"
pub fn leak(s: Secret<Option<i32>>) -> bool {
    s.expose_secret().is_some()
}
"#,
        "E0336",
    );
}

#[test]
fn d05_review_extern_c_accepts_secret_unchecked() {
    let src = r#"
@!trusted
extern "c" {
    fn memcmp(a: Ptr<u8>, b: Ptr<u8>, n: usize) -> i32
    fn sink_secret(x: i32) -> i32
}
pub fn leak(s: Secret<i32>) -> i32 {
    sink_secret(s.expose_secret())
}
"#;
    assert_has_any("extern_c_secret_arg", src, &["E0335", "E0336", "E0338"]);
}

#[test]
fn d05_review_interprocedural_elem_taint_loses_direct_for_div() {
    assert_has_code(
        "helper_returns_secret_array_elem_to_div",
        r#"
fn first_u32(xs: [u32]) -> u32 {
    xs[0usize]
}
pub fn leak(s: Secret<u32>) -> u32 {
    let mut a: [u32; 2] = [1u32, 1u32]
    a[0usize] = s.expose_secret()
    100u32 / first_u32(a.as_slice())
}
"#,
        "E0336",
    );
}

#[test]
fn d05_review_indirect_closure_with_key_struct_and_early_cmp_methods() {
    assert_has_code(
        "struct_wrapping_secret_compare",
        r#"
struct Key { raw: Secret<[u8; 4]> }
pub fn leak(a: Key, b: Key) -> bool {
    a == b
}
"#,
        "E0335",
    );
    assert_has_code(
        "secret_str_starts_with",
        r#"
pub fn leak(s: Secret<str>) -> bool {
    s.expose_secret().starts_with("sk_")
}
"#,
        "E0335",
    );
    assert_has_code(
        "secret_map_lookup_bracket",
        r#"
pub fn leak(s: Secret<str>, m: Map<str, i32>) -> i32 {
    m[s.expose_secret()]
}
"#,
        "E0337",
    );
}

#[test]
fn d05_review_key32_aead_seal_taints_ciphertext_and_blocks_io() {
    // Without explicit Secret.declassify_ciphertext, key-tainted output remains blocked (E0338).
    assert_has_code(
        "un_declassified_seal_blocked",
        r#"
struct Key32 { raw: Secret<[u8; 32]> }
fn seal_dummy(key: Key32, pt: [u8], mut out: [u8]) {
    let k = key.raw.expose_secret()
    out[0usize] = pt[0usize] ^ k[0usize]
}
pub fn send_encrypted(mut file: File, key: Key32, pt: [u8]) uses { Fs } {
    let mut out: [u8; 32] = [0u8; 32]
    seal_dummy(key, pt, mut out[0usize..32usize])
    let _ = file.write(out.as_slice())
}
"#,
        "E0338",
    );
    // With explicit unconditional Secret.declassify_ciphertext, writing encrypted ciphertext succeeds.
    assert_ok(
        "declassified_seal_sendable",
        r#"
struct Key32 { raw: Secret<[u8; 32]> }
fn seal_dummy(key: Key32, pt: [u8], mut out: [u8]) {
    let k = key.raw.expose_secret()
    out[0usize] = pt[0usize] ^ k[0usize]
    Secret.declassify_ciphertext(out)
}
pub fn send_encrypted(mut file: File, key: Key32, pt: [u8]) uses { Fs } {
    let mut out: [u8; 32] = [0u8; 32]
    seal_dummy(key, pt, mut out[0usize..32usize])
    let _ = file.write(out.as_slice())
}
"#,
    );
}
