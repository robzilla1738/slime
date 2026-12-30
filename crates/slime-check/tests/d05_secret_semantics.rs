//! D05 proof-first semantic checks for `Secret<T>`:
//! - Controls: valid constant-time arithmetic, explicit `.expose_secret()` compatibility
//!   with `t14b_cli_record_e2e.rs`, and public code unaffected.
//! - Misuse programs (must be rejected with `E0332`/`E0335`/`E0336`/`E0337`/`E0338`):
//!   early comparisons, secret-dependent branches/loops/matches/short-circuit ops/asserts,
//!   variable-time div/rem/shifts, interprocedural & closure leaks, secret indexing and
//!   Map/Set lookups, and recording/logging/IO/storage sinks.
#![allow(missing_docs)]

use slime_check::{check_module_with_options, CheckResult, Edition, PointerWidth};
use slime_diagnostics::{Diagnostic, FileId};
use slime_hir::{lower_module, ModuleId};
use slime_syntax::parse_with_edition;

fn checked(source: &str) -> CheckResult {
    let parsed = parse_with_edition(FileId(0), source, Edition::V05);
    assert!(
        !parsed.diagnostics.has_errors(),
        "parse failed: {source}\n{:?}",
        parsed.diagnostics
    );
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(
        !hir.diagnostics.has_errors(),
        "hir failed: {source}\n{:?}",
        hir.diagnostics
    );
    let w32 = check_module_with_options(&hir, PointerWidth::W32, Edition::V05, None, true);
    let w64 = check_module_with_options(&hir, PointerWidth::W64, Edition::V05, None, true);
    let sig = |r: &CheckResult| {
        r.diagnostics
            .as_slice()
            .iter()
            .filter(|d| d.is_error())
            .map(|d| format!("{:?} {}", d.code.map(|c| c.as_str()), d.message))
            .collect::<Vec<_>>()
    };
    assert_eq!(sig(&w32), sig(&w64), "width-dependent behavior for {source}");
    w64
}

fn error_codes(source: &str) -> Vec<String> {
    checked(source)
        .diagnostics
        .into_vec()
        .into_iter()
        .filter(Diagnostic::is_error)
        .map(|d| d.code.map(|c| c.as_str().to_owned()).unwrap_or_default())
        .collect()
}

fn assert_ok(source: &str) {
    let errs: Vec<Diagnostic> = checked(source)
        .diagnostics
        .into_vec()
        .into_iter()
        .filter(Diagnostic::is_error)
        .collect();
    assert!(errs.is_empty(), "expected ok, got {errs:?}\n{source}");
}

fn assert_has_code(label: &str, code: &str, source: &str) {
    let codes = error_codes(source);
    assert!(
        codes.iter().any(|c| c == code),
        "{label}: expected {code}, got {codes:?}\n{source}"
    );
}

#[test]
fn d05_controls_pass() {
    // Pure constant-time arithmetic over an exposed secret (bitwise, wrapping, fixed shift).
    assert_ok(
        r#"
pub fn ct_mix(k: Secret<u64>, msg: u64) -> u64 {
    let kv = k.expose_secret()
    let mut acc = kv ^ msg
    for i in 0usize..4usize {
        let mask = 0u64.wrapping_sub((i & 1usize).to_u64())
        acc = acc.wrapping_add(kv & mask)
        acc = (acc << 7u32) | (acc >> 57u32)
    }
    acc
}
"#,
    );

    // Compatibility with t14b_cli_record_e2e.rs: explicit expose_secret() passed to println().
    assert_ok(
        r#"
pub fn log_explicitly(n: i32) -> i32 uses { Console } {
    let value = Secret.new(n)
    let revealed = value.expose_secret()
    println(revealed)
    revealed
}
"#,
    );

    // Public code uses comparisons, branches, indexing, div/rem, shifts, and Map/Set freely.
    assert_ok(
        r#"
pub fn public_code(a: u64, b: u64, idx: usize) -> u64 {
    let arr: [u64; 4] = [1u64, 2u64, 3u64, 4u64]
    let mut out = if a == b { arr[idx] } else { a / 3u64 + (b % 5u64) }
    out = out << (a & 7u64).to_u32()
    let mut m: Map<u64, u64> = Map.new()
    m.insert(a, out)
    let _ = m.get(b)
    out
}
"#,
    );

    // Branchless pure helper called with secret stays allowed.
    assert_ok(
        r#"
fn ct_select_u64(mask: u64, a: u64, b: u64) -> u64 {
    (a & mask) | (b & (mask ^ 0xffffffffffffffffu64))
}
pub fn select_secret(flag_mask: u64, a: Secret<u64>, b: Secret<u64>) -> u64 {
    ct_select_u64(flag_mask, a.expose_secret(), b.expose_secret())
}
"#,
    );
}

#[test]
fn d05_refuses_early_secret_comparison() {
    let cases = [
        (
            "eq_direct",
            "pub fn f(a: Secret<u64>, b: Secret<u64>) -> bool { a == b }",
        ),
        (
            "ne_direct",
            "pub fn f(a: Secret<u64>, b: Secret<u64>) -> bool { a != b }",
        ),
        (
            "lt_direct",
            "pub fn f(a: Secret<u64>, b: Secret<u64>) -> bool { a < b }",
        ),
        (
            "eq_exposed",
            "pub fn f(a: Secret<u64>, b: u64) -> bool { a.expose_secret() == b }",
        ),
        (
            "le_exposed",
            "pub fn f(a: Secret<u64>, b: u64) -> bool { a.expose_secret() <= b }",
        ),
        (
            "gt_derived",
            "pub fn f(a: Secret<u64>) -> bool { let x = a.expose_secret() ^ 5u64\nx > 10u64 }",
        ),
        (
            "compound_assign_eq",
            "pub fn f(a: Secret<u64>) -> bool { let mut x = 1u64\nx ^= a.expose_secret()\nx == 0u64 }",
        ),
        (
            "struct_wrapping_secret_eq",
            "struct Key { v: Secret<u64> }\npub fn f(a: Key, b: Key) -> bool { a == b }",
        ),
    ];
    for (label, src) in cases {
        assert_has_code(label, "E0335", src);
    }
}

#[test]
fn d05_refuses_secret_control_flow_and_variable_time_ops() {
    let cases = [
        (
            "if_direct_secret",
            "pub fn f(flag: Secret<bool>) -> i32 { if flag { 1i32 } else { 0i32 } }",
        ),
        (
            "if_exposed",
            "pub fn f(flag: Secret<bool>) -> i32 { if flag.expose_secret() { 1i32 } else { 0i32 } }",
        ),
        (
            "match_exposed",
            "pub fn f(b: Secret<u8>) -> i32 { match b.expose_secret() { 0u8 => 1i32, _ => 2i32 } }",
        ),
        (
            "while_exposed",
            "pub fn f(n: Secret<u32>) -> u32 { let mut i = 0u32\nwhile i < n.expose_secret() { i += 1u32 }\ni }",
        ),
        (
            "for_bound_exposed",
            "pub fn f(n: Secret<usize>) -> usize { let mut acc = 0usize\nfor i in 0usize..n.expose_secret() { acc += i }\nacc }",
        ),
        (
            "short_circuit_and",
            "pub fn f(a: Secret<bool>, b: bool) -> bool { a.expose_secret() && b }",
        ),
        (
            "short_circuit_or",
            "pub fn f(a: Secret<bool>, b: bool) -> bool { a.expose_secret() || b }",
        ),
        (
            "div_by_secret",
            "pub fn f(x: u64, d: Secret<u64>) -> u64 { x / d.expose_secret() }",
        ),
        (
            "secret_div_by_pub",
            "pub fn f(s: Secret<u64>, d: u64) -> u64 { s.expose_secret() / d }",
        ),
        (
            "secret_rem",
            "pub fn f(s: Secret<u64>, d: u64) -> u64 { s.expose_secret() % d }",
        ),
        (
            "shift_left_by_secret",
            "pub fn f(x: u64, sh: Secret<u32>) -> u64 { x << sh.expose_secret() }",
        ),
        (
            "shift_right_by_secret",
            "pub fn f(x: u64, sh: Secret<u32>) -> u64 { x >> sh.expose_secret() }",
        ),
        (
            "interproc_branch",
            "fn leaky(b: u8) -> u8 { if b == 0u8 { 1u8 } else { 2u8 } }\npub fn f(s: Secret<u8>) -> u8 { leaky(s.expose_secret()) }",
        ),
        (
            "interproc_multihop",
            "fn pass(b: u8) -> u8 { b }\nfn sink(b: u8) -> u8 { match b { 0u8 => 1u8, _ => 0u8 } }\npub fn f(s: Secret<u8>) -> u8 { sink(pass(s.expose_secret())) }",
        ),
        (
            "interproc_return_taint",
            "fn unwrap(s: Secret<bool>) -> bool { s.expose_secret() }\npub fn f(s: Secret<bool>) -> i32 { if unwrap(s) { 1i32 } else { 0i32 } }",
        ),
        (
            "mutation_taint",
            "pub fn f(s: Secret<bool>) -> i32 { let mut c = false\nc = s.expose_secret()\nif c { 1i32 } else { 0i32 } }",
        ),
        (
            "closure_capture_branch",
            "pub fn f(s: Secret<bool>) -> i32 { let c = || { if s.expose_secret() { 1i32 } else { 0i32 } }\nc() }",
        ),
        (
            "assert_secret_cond",
            "pub fn f(s: Secret<bool>) { assert s.expose_secret() }",
        ),
    ];
    for (label, src) in cases {
        assert_has_code(label, "E0336", src);
    }
}

#[test]
fn d05_refuses_secret_indexing_and_lookup() {
    let cases = [
        (
            "array_index_exposed",
            "pub fn f(s: Secret<usize>) -> u8 { let t: [u8; 4] = [1u8, 2u8, 3u8, 4u8]\nt[s.expose_secret()] }",
        ),
        (
            "array_index_direct",
            "pub fn f(s: Secret<usize>) -> u8 { let t: [u8; 4] = [1u8, 2u8, 3u8, 4u8]\nt[s] }",
        ),
        (
            "slice_range_exposed",
            "pub fn f(data: [u8], s: Secret<usize>) -> [u8] { data[s.expose_secret()..4usize] }",
        ),
        (
            "tuple_smuggle_index",
            "pub fn f(s: Secret<usize>) -> u8 { let t: [u8; 4] = [1u8, 2u8, 3u8, 4u8]\nlet p = (s.expose_secret(), 0usize)\nt[p.0] }",
        ),
        (
            "map_get_secret",
            "pub fn f(m: Map<u64, u64>, s: Secret<u64>) -> Option<u64> { m.get(s.expose_secret()) }",
        ),
        (
            "map_insert_secret_key",
            "pub fn f(s: Secret<u64>) { let mut m: Map<u64, u64> = Map.new()\nm.insert(s.expose_secret(), 1u64) }",
        ),
        (
            "set_contains_secret",
            "pub fn f(set: Set<u64>, s: Secret<u64>) -> bool { set.contains(s.expose_secret()) }",
        ),
    ];
    for (label, src) in cases {
        assert_has_code(label, "E0337", src);
    }
}

#[test]
fn d05_refuses_secret_recording_and_io_sinks() {
    let e0332_cases = [
        (
            "println_direct",
            "pub fn f(s: Secret<str>) { println(s) }",
        ),
        (
            "interpolate_struct",
            "struct Cred { k: Secret<u64> }\npub fn f(c: Cred) { let _m = \"{c}\" }",
        ),
        (
            "assert_message_secret",
            "pub fn f(s: Secret<str>) { assert true, \"{s}\" }",
        ),
    ];
    for (label, src) in e0332_cases {
        assert_has_code(label, "E0332", src);
    }

    let e0338_cases = [
        (
            "record_cap_direct",
            "capability Record { fn emit(x: Secret<u64>) }\npub fn f(s: Secret<u64>) uses { Record } { Record.emit(s) }",
        ),
        (
            "record_cap_exposed",
            "capability Record { fn emit(x: u64) }\npub fn f(s: Secret<u64>) uses { Record } { Record.emit(s.expose_secret()) }",
        ),
        (
            "trace_cap_exposed",
            "capability Trace { fn event(x: str) }\npub fn f(s: Secret<str>) uses { Trace } { Trace.event(s.expose_secret()) }",
        ),
        (
            "log_cap_exposed",
            "capability Log { fn info(x: str) }\npub fn f(s: Secret<str>) uses { Log } { Log.info(s.expose_secret()) }",
        ),
        (
            "file_write_exposed",
            "pub fn f(mut file: File, s: Secret<[u8]>) uses { Fs } { let _ = file.write(s.expose_secret()) }",
        ),
        (
            "file_write_direct",
            "pub fn f(mut file: File, s: Secret<[u8]>) uses { Fs } { let _ = file.write(s) }",
        ),
        (
            "db_canon_json_exposed",
            "pub fn f(s: Secret<str>) uses { Db } { let _ = Db.canon_json(s.expose_secret()) }",
        ),
    ];
    for (label, src) in e0338_cases {
        assert_has_code(label, "E0338", src);
    }
}

#[test]
fn d05_adversarial_bypasses_and_field_precision() {
    // Field sensitivity: writing a secret into one struct field keeps sibling public field usable,
    // while reading/comparing the secret field or recording the whole struct is refused.
    assert_ok(
        r#"
struct Packet { secret_byte: u8, pub_len: usize }
pub fn f(s: Secret<u8>) -> usize {
    let mut p = Packet { secret_byte: 0u8, pub_len: 4usize }
    p.secret_byte = s.expose_secret()
    if p.pub_len == 4usize { p.pub_len } else { 0usize }
}
"#,
    );
    assert_has_code(
        "field_secret_eq",
        "E0335",
        r#"
struct Packet { secret_byte: u8, pub_len: usize }
pub fn f(s: Secret<u8>) -> bool {
    let mut p = Packet { secret_byte: 0u8, pub_len: 4usize }
    p.secret_byte = s.expose_secret()
    p.secret_byte == 0u8
}
"#,
    );
    assert_has_code(
        "field_secret_record",
        "E0338",
        r#"
capability Record { fn emit(x: Packet) }
struct Packet { secret_byte: u8, pub_len: usize }
pub fn f(s: Secret<u8>) uses { Record } {
    let mut p = Packet { secret_byte: 0u8, pub_len: 4usize }
    p.secret_byte = s.expose_secret()
    Record.emit(p)
}
"#,
    );

    // Element-only slice taint MUST still catch a callee that inspects buf[0].
    assert_has_code(
        "elem_only_slice_branch",
        "E0335",
        r#"
fn leaky(buf: [u8]) -> u8 { if buf[0usize] == 0u8 { 1u8 } else { 2u8 } }
pub fn f(s: Secret<u8>) -> u8 {
    let mut buf: [u8; 4] = [0u8; 4]
    buf[0usize] = s.expose_secret()
    leaky(buf.as_slice())
}
"#,
    );

    // Function creating and returning an exposed secret propagates DIRECT taint.
    assert_has_code(
        "created_secret_return_eq",
        "E0335",
        "fn leak() -> u8 { Secret.new(7u8).expose_secret() }\npub fn f() -> bool { leak() == 7u8 }",
    );

    // Mut slice writeback taint propagates to caller reads.
    assert_has_code(
        "mut_slice_writeback",
        "E0335",
        r#"
fn write_sec(mut out: [u8], s: Secret<u8>) { out[0usize] = s.expose_secret() }
pub fn f(s: Secret<u8>) -> bool {
    let mut buf: [u8; 4] = [0u8; 4]
    write_sec(mut buf[0usize..4usize], s)
    buf[0usize] == 1u8
}
"#,
    );

    // Secret string length and early-exit search methods are refused.
    assert_has_code(
        "secret_str_len",
        "E0335",
        "pub fn f(s: Secret<str>) -> bool { s.expose_secret().len() == 8usize }",
    );
    assert_has_code(
        "secret_str_starts_with",
        "E0335",
        "pub fn f(s: Secret<str>) -> bool { s.expose_secret().starts_with(\"sk_\") }",
    );

    // Unused closure capturing secret with branch is refused immediately.
    assert_has_code(
        "unused_closure_leak",
        "E0336",
        "pub fn f(s: Secret<bool>) { let _c = || { if s.expose_secret() { 1i32 } else { 0i32 } } }",
    );

    // Unchecked indirect function pointer call with secret argument is refused.
    assert_has_code(
        "indirect_fn_ptr_secret",
        "E0336",
        "pub fn f(cb: fn(u8) -> u8, s: Secret<u8>) -> u8 { cb(s.expose_secret()) }",
    );

    // Variable-time scalar methods wrapping_div and rotate_left with secret shift.
    assert_has_code(
        "wrapping_div_secret",
        "E0336",
        "pub fn f(a: u64, d: Secret<u64>) -> u64 { a.wrapping_div(d.expose_secret()) }",
    );
    assert_has_code(
        "rotate_left_secret_amt",
        "E0336",
        "pub fn f(a: u64, sh: Secret<u32>) -> u64 { a.rotate_left(sh.expose_secret()) }",
    );

    // Loop-carried backward taint.
    assert_has_code(
        "loop_carried_taint",
        "E0335",
        r#"
pub fn f(s: Secret<u8>) -> u8 {
    let mut x = 0u8
    for _ in 0usize..2usize {
        if x == 1u8 { return 1u8 }
        x = s.expose_secret()
    }
    x
}
"#,
    );

    // Option<Secret<u64>> allows matching outer variant tag, forbids comparing inner secret.
    assert_ok(
        "pub fn f(o: Option<Secret<u64>>) -> bool { match o { Some(_) => true, None => false } }",
    );
    assert_has_code(
        "option_secret_inner_eq",
        "E0335",
        "pub fn f(o: Option<Secret<u64>>, k: u64) -> bool { match o { Some(s) => s.expose_secret() == k, None => false } }",
    );

    // Key32-shaped wrapper rejects println, ==, and Record.emit.
    assert_has_code(
        "key_wrapper_print",
        "E0332",
        "struct Key32 { raw: Secret<[u8; 32]> }\npub fn f(k: Key32) { println(k) }",
    );
    assert_has_code(
        "key_wrapper_eq",
        "E0335",
        "struct Key32 { raw: Secret<[u8; 32]> }\npub fn f(a: Key32, b: Key32) -> bool { a == b }",
    );
    assert_has_code(
        "key_wrapper_record",
        "E0338",
        "capability Record { fn emit(k: Key32) }\nstruct Key32 { raw: Secret<[u8; 32]> }\npub fn f(k: Key32) uses { Record } { Record.emit(k) }",
    );
}

#[test]
fn d05_round2_soundness_and_declassify_regressions() {
    // Defect #6: FormatString preserves taint and Console.eprintln rejects exposed secrets.
    assert_has_code(
        "format_string_record",
        "E0338",
        r#"
capability Record { fn emit(s: str) }
pub fn f(s: Secret<i32>) uses { Record } {
    let raw = s.expose_secret()
    let msg = "tok={raw}"
    Record.emit(msg)
}
"#,
    );
    assert_has_code(
        "format_string_eq",
        "E0335",
        r#"
pub fn f(s: Secret<i32>) -> bool {
    let raw = s.expose_secret()
    let msg = "tok={raw}"
    msg == "tok=42"
}
"#,
    );
    assert_has_code(
        "console_eprintln_exposed",
        "E0338",
        "pub fn f(s: Secret<str>) uses { Console } { Console.eprintln(s.expose_secret()) }",
    );

    // Defect #7: Struct copy preserves field_taint.
    assert_has_code(
        "struct_copy_field_eq",
        "E0335",
        r#"
struct Packet { a: u8, b: usize }
pub fn f(s: Secret<u8>) -> bool {
    let mut p = Packet { a: 0u8, b: 4usize }
    p.a = s.expose_secret()
    let q = p
    q.a == 0u8
}
"#,
    );
    assert_ok(
        r#"
struct Packet { a: u8, b: usize }
pub fn f(s: Secret<u8>) -> usize {
    let mut p = Packet { a: 0u8, b: 4usize }
    p.a = s.expose_secret()
    let q = p
    if q.b == 4usize { q.b } else { 0usize }
}
"#,
    );

    // Defect #8: Array copy and slice range preserve DIRECT element taint.
    assert_has_code(
        "array_copy_div",
        "E0336",
        r#"
pub fn f(s: Secret<u32>) -> u32 {
    let mut a: [u32; 4] = [1u32; 4]
    a[0usize] = s.expose_secret()
    let b = a
    100u32 / b[0usize]
}
"#,
    );
    assert_has_code(
        "slice_range_div",
        "E0336",
        r#"
pub fn f(s: Secret<u32>) -> u32 {
    let mut a: [u32; 4] = [1u32; 4]
    a[0usize] = s.expose_secret()
    let sl = a[0usize..2usize]
    100u32 / sl[0usize]
}
"#,
    );

    // Defect #9: Interprocedural slice element return preserves DIRECT taint.
    assert_has_code(
        "interproc_slice_elem_ret_div",
        "E0336",
        r#"
fn first_u32(xs: [u32]) -> u32 { xs[0usize] }
pub fn f(s: Secret<u32>) -> u32 {
    let mut a: [u32; 4] = [1u32; 4]
    a[0usize] = s.expose_secret()
    100u32 / first_u32(a.as_slice())
}
"#,
    );

    // Defect #10: Vec.push propagates element taint into index reads and Record.emit.
    assert_has_code(
        "vec_push_eq",
        "E0335",
        r#"
pub fn f(s: Secret<u8>) -> bool {
    let mut v: Vec<u8> = Vec.new()
    v.push(s.expose_secret())
    v[0usize] == 0x42u8
}
"#,
    );
    assert_has_code(
        "vec_push_branch",
        "E0336",
        r#"
pub fn f(s: Secret<bool>) -> i32 {
    let mut v: Vec<bool> = Vec.new()
    v.push(s.expose_secret())
    if v[0usize] { 1i32 } else { 0i32 }
}
"#,
    );
    assert_has_code(
        "vec_push_record",
        "E0338",
        r#"
capability Record { fn emit(v: Vec<u8>) }
pub fn f(s: Secret<u8>) uses { Record } {
    let mut v: Vec<u8> = Vec.new()
    v.push(s.expose_secret())
    Record.emit(v)
}
"#,
    );

    // Defect #11: Closure mutating captured local propagates taint back to caller.
    assert_has_code(
        "closure_mut_capture_eq",
        "E0335",
        r#"
pub fn f(s: Secret<u8>) -> bool {
    let mut out = 0u8
    let mut cl = || { out = s.expose_secret() }
    cl()
    out == 7u8
}
"#,
    );

    // Defect #12: Option/Result branching methods on directly tainted values are refused.
    assert_has_code(
        "option_unwrap_or_secret",
        "E0336",
        "pub fn f(s: Secret<Option<i32>>) -> i32 { s.expose_secret().unwrap_or(0i32) }",
    );
    assert_has_code(
        "option_is_some_secret",
        "E0336",
        "pub fn f(s: Secret<Option<i32>>) -> bool { s.expose_secret().is_some() }",
    );

    // Defect #13: Bodyless extern "c" functions refuse secret arguments.
    assert_has_code(
        "extern_c_secret_arg",
        "E0336",
        r#"
extern "c" fn sink_secret(x: u64)
pub fn f(s: Secret<u64>) {
    sink_secret(s.expose_secret())
}
"#,
    );

    // Defect #14: Explicit Secret.declassify_ct_bit / Secret.declassify_ciphertext seam.
    assert_ok(
        r#"
struct Key32 { raw: Secret<[u8; 32]> }
fn seal_ct(key: Key32, mut out: [u8]) -> usize {
    out[0usize] = key.raw.expose_secret()[0usize] ^ 0x5au8
    Secret.declassify_ciphertext(out)
    1usize
}
fn verify_ct(key: Key32, b: u8) -> u8 {
    let eq = 1u8 ^ ((key.raw.expose_secret()[0usize] ^ b) & 1u8)
    Secret.declassify_ct_bit(eq)
}
pub fn f(mut file: File, key: Key32) -> i32 uses { Fs } {
    let mut ct: [u8; 4] = [0u8; 4]
    let _ = seal_ct(key, mut ct[0usize..4usize])
    let _ = file.write(ct.as_slice())
    let ok = verify_ct(key, 0u8)
    if ok == 1u8 { 1i32 } else { 0i32 }
}
"#,
    );
    assert_has_code(
        "conditional_declassify_refused",
        "E0336",
        r#"
pub fn f(flag: bool, s: Secret<u8>) {
    let mut out: [u8; 4] = [0u8; 4]
    out[0usize] = s.expose_secret()
    if flag {
        Secret.declassify_ciphertext(out.as_slice())
    }
}
"#,
    );
}

#[test]
fn d05_round3_field_declassify_inline_slice_and_string_push() {
    // Defect #1: declassify_ciphertext(p.ct) must NOT clear sibling secret fields.
    assert_has_code(
        "declassify_ciphertext_keeps_sibling_secret",
        "E0335",
        r#"
view struct Packet { secret: i32, ct: [u8] }
pub fn f(mut p: Packet, s: Secret<i32>) -> bool {
    p.secret = s.expose_secret()
    Secret.declassify_ciphertext(p.ct)
    p.secret == 42i32
}
"#,
    );

    // Defect #2: declassify_ct_bit inside a branch or loop is refused with E0336.
    assert_has_code(
        "conditional_declassify_ct_bit_refused",
        "E0336",
        r#"
pub fn f(flag: bool, s: Secret<u8>) -> bool {
    let mut out: u8 = 0u8
    if flag {
        out = Secret.declassify_ct_bit(s.expose_secret())
    }
    out == 1u8
}
"#,
    );

    // Defect #3: Inline a.as_slice()[0] and a[0..2][0] preserve DIRECT element taint.
    assert_has_code(
        "inline_as_slice_index_branch",
        "E0336",
        r#"
pub fn f(s: Secret<bool>) -> i32 {
    let mut a: [bool; 4] = [false; 4]
    a[0usize] = s.expose_secret()
    if a.as_slice()[0usize] { 1i32 } else { 0i32 }
}
"#,
    );
    assert_has_code(
        "inline_as_slice_index_div",
        "E0336",
        r#"
pub fn f(s: Secret<u32>) -> u32 {
    let mut a: [u32; 4] = [1u32; 4]
    a[0usize] = s.expose_secret()
    100u32 / a.as_slice()[0usize]
}
"#,
    );
    assert_has_code(
        "inline_range_index_div",
        "E0336",
        r#"
pub fn f(s: Secret<u32>) -> u32 {
    let mut a: [u32; 4] = [1u32; 4]
    a[0usize] = s.expose_secret()
    100u32 / a[0usize..2usize][0usize]
}
"#,
    );

    // Defect #4: String.push_str propagates secret taint into subsequent Record.emit.
    assert_has_code(
        "string_push_str_record",
        "E0338",
        r#"
capability Record { fn emit(s: str) }
pub fn f(s: Secret<str>) uses { Record } {
    let mut buf = String.from("tok=")
    buf.push_str(s.expose_secret())
    Record.emit(buf.as_str())
}
"#,
    );
}
