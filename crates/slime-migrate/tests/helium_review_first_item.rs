//! Independent adversarial review of efa06346 (UTF-8 boundaries, ASCII,
//! reverse predicates, Option::map_or, first text item, chained map_or).
use slime_migrate::{translate_source, MigrateOptions};
use std::{fmt::Write, fs, path::PathBuf, process::Command};

fn slime_bin() -> std::ffi::OsString {
    std::env::var_os("SLIME_BIN").unwrap_or_else(|| "slime".into())
}

fn translate_clean(source: &str, name: &str) -> String {
    let port = translate_source(source, name, &MigrateOptions::default()).expect("translate");
    assert!(
        port.diagnostics.is_empty(),
        "unexpected diagnostics for {name}: {:?}",
        port.diagnostics
    );
    port.slime_source
}

fn run_slime(name: &str, source: &str) {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.slime"));
    fs::write(&path, source).expect("write slime probe");
    let slime = slime_bin();
    for backend in ["vm", "jit"] {
        let out = Command::new(&slime)
            .arg("test")
            .arg(&path)
            .args(["--no-record", "--backend", backend])
            .output()
            .expect("run slime test");
        assert!(
            out.status.success(),
            "{name} ({backend}) failed:\n--- slime ---\n{source}\n--- stdout ---\n{}\n--- stderr ---\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn chained_text_map_or_utf8_empty_missing_and_captures() {
    let rust = r#"
#[derive(Copy, Clone, PartialEq)]
struct Summary {
    len: usize,
    tag: i32,
}

fn first_char_or(text: &str) -> char {
    text.chars().next().map_or('?', |c| c)
}

fn first_byte_or(text: &str) -> u8 {
    text.bytes().next().map_or(254u8, |b| b)
}

fn split_head_str(text: &str) -> &str {
    text.split(':').next().map_or("FALLBACK", |part| part)
}

fn split_head_empty_sep(text: &str) -> &str {
    text.split("").next().map_or("FALLBACK", |part| part)
}

fn split_head_wide_char(text: &str) -> &str {
    text.split('😀').next().map_or("FALLBACK", |part| part)
}

fn split_head_owned(text: String) -> usize {
    let head = text.split(':').next().map_or("", |part| part);
    head.len()
}

fn capture_and_eager_default(text: &str) -> (usize, i32) {
    let bonus = 5i32;
    let mut hits = 0i32;
    let len = text.split(':').next().map_or(
        {
            hits += 10i32;
            99usize
        },
        |part| {
            hits += bonus;
            part.len()
        },
    );
    (len, hits)
}

fn char_none_eager_default(text: &str) -> (u32, i32) {
    let mut hits = 0i32;
    let code = text.chars().next().map_or(
        {
            hits += 10i32;
            777u32
        },
        |ch| {
            hits += 1i32;
            ch as u32
        },
    );
    (code, hits)
}

fn non_primitive_summary(text: &str, bias: i32) -> Summary {
    text.split(':').next().map_or(
        Summary { len: 99usize, tag: -1i32 },
        |part| Summary { len: part.len(), tag: bias + 1i32 },
    )
}

fn rfind_then_map_or(text: &str) -> usize {
    text.rfind(|c| c == 'é').map_or(999usize, |at| at + 1usize)
}
"#;
    let mut slime = translate_clean(rust, "chained_text_map_or.rs");
    slime.push_str(
        r#"
test "chained text map_or adversarial" {
    assert first_char_or("") == '?'
    assert first_char_or("a") == 'a'
    assert first_char_or("éx") == 'é'
    assert first_char_or("😀x") == '😀'

    assert first_byte_or("") == 254u8
    assert first_byte_or("A") == 65u8
    assert first_byte_or("é") == 195u8
    assert first_byte_or("😀") == 240u8

    assert split_head_str("") == ""
    assert split_head_str(":rest") == ""
    assert split_head_str("no-delim-é😀") == "no-delim-é😀"
    assert split_head_str("αβ😀:rest") == "αβ😀"
    assert split_head_str("é7:abc") == "é7"

    assert split_head_empty_sep("") == ""
    assert split_head_empty_sep("é😀") == ""

    assert split_head_wide_char("αβ😀γ") == "αβ"
    assert split_head_wide_char("😀γ") == ""
    assert split_head_wide_char("αβ") == "αβ"

    assert split_head_owned(String.from("é7:abc")) == 3usize
    assert split_head_owned(String.from("")) == 0usize
    assert split_head_owned(String.from("😀")) == 4usize

    let (l1, h1) = capture_and_eager_default("é7:abc")
    assert l1 == 3usize
    assert h1 == 15i32
    let (l2, h2) = capture_and_eager_default("")
    assert l2 == 0usize
    assert h2 == 15i32

    let (c1, hc1) = char_none_eager_default("")
    assert c1 == 777u32
    assert hc1 == 10i32
    let (c2, hc2) = char_none_eager_default("é")
    assert c2 == 233u32
    assert hc2 == 11i32

    let s1 = non_primitive_summary("é:z", 4i32)
    assert s1.len == 2usize
    assert s1.tag == 5i32
    let s2 = non_primitive_summary("", 4i32)
    assert s2.len == 0usize
    assert s2.tag == 5i32

    assert rfind_then_map_or("aébé") == 5usize
    assert rfind_then_map_or("abc") == 999usize
    assert rfind_then_map_or("") == 999usize
}
"#,
    );
    run_slime("helium_chained_text_map_or", &slime);
}

#[test]
fn find_right_owned_if_expr_argument() {
    let rust = r#"
fn find_right_owned_arg(text: &str, a: &String, b: &String, pick: bool) -> Option<usize> {
    text.rfind(if pick { a } else { b })
}
"#;
    let mut slime = translate_clean(rust, "find_right_owned_arg.rs");
    slime.push_str(
        r#"
test "rfind owned if expr" {
    let sa = String.from("é")
    let sb = String.from("中")
    assert find_right_owned_arg("aé中é", sa, sb, true) == Some(6usize)
    let sa2 = String.from("é")
    let sb2 = String.from("中")
    assert find_right_owned_arg("aé中é", sa2, sb2, false) == Some(3usize)
}
"#,
    );
    run_slime("helium_find_right_owned_arg", &slime);
}

#[test]
fn temp_owned_text_chain_into_map_or() {
    let rust = r#"
fn make_text(flag: bool) -> String {
    if flag { String::from("α😀:z") } else { String::from("") }
}

fn temp_char(flag: bool) -> char {
    make_text(flag).chars().next().map_or('?', |c| c)
}

fn temp_byte(flag: bool) -> u8 {
    make_text(flag).bytes().next().map_or(255u8, |b| b)
}

fn temp_split_len(flag: bool) -> usize {
    make_text(flag).split(':').next().map_or(99usize, |p| p.len())
}
"#;
    let mut slime = translate_clean(rust, "temp_owned_chain.rs");
    slime.push_str(
        r#"
test "temporary owned text chain" {
    assert temp_char(true) == 'α'
    assert temp_char(false) == '?'
    assert temp_byte(true) == 206u8
    assert temp_byte(false) == 255u8
    assert temp_split_len(true) == 6usize
    assert temp_split_len(false) == 0usize
}
"#,
    );
    run_slime("helium_temp_owned_chain", &slime);
}

#[test]
fn utf8_boundaries_rfind_nesting_and_prefix_collision() {
    let rust = r#"
fn boundary(text: &str, idx: usize) -> bool {
    text.is_char_boundary(idx)
}

fn find_right_str(text: &str, needle: &str) -> Option<usize> {
    text.rfind(needle)
}

fn find_right_char_lit(text: &str) -> Option<usize> {
    text.rfind('😀')
}

fn find_right_char_var(text: &str, ch: char) -> Option<usize> {
    text.rfind(ch)
}

fn find_right_nested(outer: &str, inner: &str) -> Option<usize> {
    let __migrate_utf8 = 1i32;
    let __migrate_utf8_ = 2i32;
    let _keep = __migrate_utf8 + __migrate_utf8_;
    outer.rfind(|c| inner.rfind(|d| d == c).is_some())
}

fn find_right_order_and_short_circuit(text: &str) -> (Option<usize>, i32) {
    let mut visited = 0i32;
    let found = text.rfind(|c| {
        visited = visited * 10i32 + (if c == '😀' { 4i32 } else if c == '中' { 3i32 } else if c == 'é' { 2i32 } else { 1i32 });
        c == 'é'
    });
    (found, visited)
}

fn find_right_typed_and_mut_pat(text: &str) -> Option<usize> {
    text.rfind(|c: char| c.is_ascii_digit())
}

mod inner {
    pub fn sub_boundary(text: &str, idx: usize) -> bool {
        text.is_char_boundary(idx)
    }
    pub fn sub_rfind(text: &str, needle: &str) -> Option<usize> {
        text.rfind(needle)
    }
    pub fn sub_first(text: &str) -> Option<&str> {
        text.split(',').next()
    }
}
"#;
    let mut slime = translate_clean(rust, "utf8_adversarial.rs");
    let sample = "aé中😀é";
    let mut checks = String::new();
    for idx in 0..=sample.len() + 2 {
        writeln!(
            checks,
            "    assert boundary({sample:?}, {idx}usize) == {}",
            sample.is_char_boundary(idx)
        )
        .expect("write boundary check");
    }
    writeln!(
        checks,
        "    assert boundary({sample:?}, 18446744073709551615usize) == false"
    )
    .expect("write max boundary check");
    writeln!(checks, "    assert boundary(\"\", 0usize) == true").expect("write empty 0");
    writeln!(checks, "    assert boundary(\"\", 1usize) == false").expect("write empty 1");
    slime.push_str(&format!(
        r#"
test "utf8 boundaries and rfind adversarial" {{
{checks}
    assert find_right_str("ababa", "aba") == Some(2usize)
    assert find_right_str("éé", "é") == Some(2usize)
    assert find_right_str("aé中😀", "") == Some(10usize)
    assert find_right_str("", "") == Some(0usize)
    assert find_right_str("é", "éé") == None
    assert find_right_str("aé中😀é", "😀") == Some(6usize)
    assert find_right_str("aé中😀é", "é") == Some(10usize)

    assert find_right_char_lit("aé😀z😀!") == Some(8usize)
    assert find_right_char_lit("aé中") == None

    assert find_right_char_var("aé😀z😀!", '😀') == Some(8usize)
    assert find_right_char_var("aé中", 'é') == Some(1usize)
    assert find_right_char_var("aé中", 'x') == None

    assert find_right_nested("aé中😀", "x中z") == Some(3usize)
    assert find_right_nested("aé中😀", "xyz") == None
    assert find_right_nested("", "a") == None

    let (f1, v1) = find_right_order_and_short_circuit("aé中😀")
    assert f1 == Some(1usize)
    assert v1 == 432i32

    assert find_right_typed_and_mut_pat("é9中😀") == Some(2usize)
    assert find_right_typed_and_mut_pat("é中😀") == None

    assert inner.sub_boundary("é", 1usize) == false
    assert inner.sub_boundary("é", 2usize) == true
    assert inner.sub_rfind("éé", "é") == Some(2usize)
    assert inner.sub_first("α,β") == Some("α")
}}
"#
    ));
    run_slime("helium_utf8_adversarial", &slime);
}

#[test]
fn char_alias_delimiter_in_first_split_and_rfind() {
    let rust = r#"
type Ch = char;

fn split_head_alias(text: &str, ch: Ch) -> Option<&str> {
    text.split(ch).next()
}

fn rfind_alias(text: &str, ch: Ch) -> Option<usize> {
    text.rfind(ch)
}
"#;
    let mut slime = translate_clean(rust, "char_alias.rs");
    slime.push_str(
        r#"
test "char alias delimiter" {
    assert split_head_alias("αβ😀γ", '😀') == Some("αβ")
    assert rfind_alias("αβ😀γ", '😀') == Some(4usize)
}
"#,
    );
    run_slime("helium_char_alias", &slime);
}

#[test]
fn ascii_predicates_wide_chars_side_effect_and_local_shadow() {
    let rust = r#"
fn byte_mask(b: u8) -> u32 {
    let mut m = 0u32;
    if b.is_ascii() { m |= 1u32; }
    if b.is_ascii_control() { m |= 2u32; }
    if b.is_ascii_digit() { m |= 4u32; }
    if b.is_ascii_lowercase() { m |= 8u32; }
    if b.is_ascii_uppercase() { m |= 16u32; }
    if b.is_ascii_alphabetic() { m |= 32u32; }
    if b.is_ascii_alphanumeric() { m |= 64u32; }
    if b.is_ascii_hexdigit() { m |= 128u32; }
    if b.is_ascii_graphic() { m |= 256u32; }
    if b.is_ascii_punctuation() { m |= 512u32; }
    if b.is_ascii_whitespace() { m |= 1024u32; }
    m
}

fn char_mask(c: char) -> u32 {
    let _ascii = 999u32;
    let mut m = 0u32;
    if c.is_ascii() { m |= 1u32; }
    if c.is_ascii_control() { m |= 2u32; }
    if c.is_ascii_digit() { m |= 4u32; }
    if c.is_ascii_lowercase() { m |= 8u32; }
    if c.is_ascii_uppercase() { m |= 16u32; }
    if c.is_ascii_alphabetic() { m |= 32u32; }
    if c.is_ascii_alphanumeric() { m |= 64u32; }
    if c.is_ascii_hexdigit() { m |= 128u32; }
    if c.is_ascii_graphic() { m |= 256u32; }
    if c.is_ascii_punctuation() { m |= 512u32; }
    if c.is_ascii_whitespace() { m |= 1024u32; }
    let _keep = _ascii;
    m
}

fn tick_byte(counter: &mut i32, b: u8) -> bool {
    *counter += 1i32;
    b.is_ascii_alphanumeric()
}

fn pick_byte(counter: &mut i32, b: u8) -> u8 {
    *counter += 1i32;
    b
}

fn eval_once(counter: &mut i32, b: u8) -> bool {
    pick_byte(counter, b).is_ascii_hexdigit()
}
"#;
    let mut slime = translate_clean(rust, "ascii_adversarial.rs");
    let mut checks = String::new();
    for b in 0u8..=255u8 {
        let mut m = 0u32;
        if b.is_ascii() { m |= 1; }
        if b.is_ascii_control() { m |= 2; }
        if b.is_ascii_digit() { m |= 4; }
        if b.is_ascii_lowercase() { m |= 8; }
        if b.is_ascii_uppercase() { m |= 16; }
        if b.is_ascii_alphabetic() { m |= 32; }
        if b.is_ascii_alphanumeric() { m |= 64; }
        if b.is_ascii_hexdigit() { m |= 128; }
        if b.is_ascii_graphic() { m |= 256; }
        if b.is_ascii_punctuation() { m |= 512; }
        if b.is_ascii_whitespace() { m |= 1024; }
        writeln!(checks, "    assert byte_mask({b}u8) == {m}u32").expect("write byte mask");
    }
    for cp in [0x00u32, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x20, 0x30, 0x41, 0x61, 0x7f, 0x80, 0xa0, 0x0130, 0x0141, 0x0161, 0x2003, 0xff10, 0x10ffff] {
        let c = char::from_u32(cp).expect("valid scalar");
        let mut m = 0u32;
        if c.is_ascii() { m |= 1; }
        if c.is_ascii_control() { m |= 2; }
        if c.is_ascii_digit() { m |= 4; }
        if c.is_ascii_lowercase() { m |= 8; }
        if c.is_ascii_uppercase() { m |= 16; }
        if c.is_ascii_alphabetic() { m |= 32; }
        if c.is_ascii_alphanumeric() { m |= 64; }
        if c.is_ascii_hexdigit() { m |= 128; }
        if c.is_ascii_graphic() { m |= 256; }
        if c.is_ascii_punctuation() { m |= 512; }
        if c.is_ascii_whitespace() { m |= 1024; }
        let lit = if cp < 0x80 {
            format!("{cp}u8.to_char()")
        } else {
            format!("'\\u{{{cp:x}}}'")
        };
        writeln!(checks, "    assert char_mask({lit}) == {m}u32").expect("write char mask");
    }
    slime.push_str(&format!(
        r#"
test "ascii adversarial" {{
{checks}
    let mut n = 0i32
    assert tick_byte(mut n, 65u8) == true
    assert n == 1i32
    assert eval_once(mut n, 70u8) == true
    assert n == 2i32
}}
"#
    ));
    run_slime("helium_ascii_adversarial", &slime);
}

#[test]
fn option_map_or_fallback_shadow_borrow_and_patterns() {
    let rust = r#"
#[derive(Copy, Clone, PartialEq)]
struct Pair {
    a: i32,
    b: i32,
}

fn double(x: i32) -> i32 {
    x * 2i32
}

fn fallback_outer_read(opt: Option<i32>) -> i32 {
    let fallback = 40i32;
    opt.map_or(5i32, |x| x + fallback)
}

fn borrow_released_before_default() -> (char, usize) {
    let mut s = String::from("a");
    let c = s.chars().next().map_or(
        {
            s.push('b');
            'x'
        },
        |ch| ch,
    );
    (c, s.len())
}

fn tuple_and_mut_pat(opt: Option<(i32, i32)>) -> Pair {
    opt.map_or(Pair { a: -1i32, b: -2i32 }, |(mut x, y)| {
        x += 10i32;
        Pair { a: x, b: y }
    })
}

fn named_fn(opt: Option<i32>) -> i32 {
    opt.map_or(99i32, double)
}

fn nested_map_or(a: Option<i32>, b: Option<i32>) -> i32 {
    a.map_or(b.map_or(0i32, |y| y * 10i32), |x| b.map_or(x, |y| x + y))
}

type MaybeI32 = Option<i32>;

fn alias_option() -> i32 {
    let v: MaybeI32 = Some(3i32);
    v.map_or(0i32, |x| x + 1i32)
}
"#;
    let mut slime = translate_clean(rust, "option_map_or_adversarial.rs");
    slime.push_str(
        r#"
test "option map_or adversarial" {
    assert fallback_outer_read(Some(2i32)) == 42i32
    assert fallback_outer_read(None) == 5i32

    let (bc, bl) = borrow_released_before_default()
    assert bc == 'a'
    assert bl == 2usize

    let p1 = tuple_and_mut_pat(Some((3i32, 4i32)))
    assert p1.a == 13i32
    assert p1.b == 4i32
    let p2 = tuple_and_mut_pat(None)
    assert p2.a == -1i32
    assert p2.b == -2i32

    assert named_fn(Some(6i32)) == 12i32
    assert named_fn(None) == 99i32

    assert nested_map_or(Some(2i32), Some(3i32)) == 5i32
    assert nested_map_or(Some(2i32), None) == 2i32
    assert nested_map_or(None, Some(3i32)) == 30i32
    assert nested_map_or(None, None) == 0i32

    assert alias_option() == 4i32
}
"#,
    );
    run_slime("helium_option_map_or", &slime);
}

#[test]
fn option_map_or_constructor_and_block_receiver() {
    let rust = r#"
fn order_test(flag: bool) -> (i32, i32) {
    let mut trace = 0i32;
    let out = {
        trace = trace * 10i32 + 1i32;
        if flag { Some(7i32) } else { None }
    }
    .map_or(
        {
            trace = trace * 10i32 + 2i32;
            9i32
        },
        |x| {
            trace = trace * 10i32 + 3i32;
            x + trace
        },
    );
    (out, trace)
}

fn default_mutates_captured() -> i32 {
    let mut n = 1i32;
    Some(10i32).map_or({ n += 1i32; n }, |x| x + n)
}
"#;
    let mut slime = translate_clean(rust, "option_map_or_expr_recv.rs");
    slime.push_str(
        r#"
test "option map_or expr receivers" {
    let (o1, t1) = order_test(true)
    assert o1 == 130i32
    assert t1 == 123i32
    let (o2, t2) = order_test(false)
    assert o2 == 9i32
    assert t2 == 12i32
    assert default_mutates_captured() == 12i32
}
"#,
    );
    run_slime("helium_option_map_or_expr_recv", &slime);
}

#[test]
fn option_map_or_early_return_inside_callback() {
    let rust = r#"
fn early_return_inside_callback(opt: Option<i32>) -> i32 {
    let v = opt.map_or(0i32, |x| {
        if x > 5i32 {
            return x * 2i32;
        }
        x + 1i32
    });
    v + 100i32
}
"#;
    let mut slime = translate_clean(rust, "option_map_or_return.rs");
    slime.push_str(
        r#"
test "option map_or early return" {
    assert early_return_inside_callback(Some(6i32)) == 112i32
    assert early_return_inside_callback(Some(2i32)) == 103i32
    assert early_return_inside_callback(None) == 100i32
}
"#,
    );
    run_slime("helium_option_map_or_return", &slime);
}

#[test]
fn review_text_combo_control_from_9ce6d5a5() {
    // Verbatim from origin/v0.1.0/review/first-item-map-or (9ce6d5a5):
    // crates/slime-migrate/tests/review_text_combo.rs
    let rust = r#"pub fn checksum() -> i32 {
    let text = "é7:abc";
    let first = text.chars().next().map_or(0i32, |ch| if ch.is_ascii_digit() { 1 } else { 2 });
    let offset = text.rfind(':').map_or(0usize, |at| at);
    let head = text.split(':').next().map_or("", |part| part);
    if first == 2 && offset == 3 && head == "é7" { 0 } else { 1 }
}

pub fn main() { assert_eq!(checksum(), 0); }
"#;
    let mut slime = translate_clean(rust, "review_text_combo.rs");
    slime.push_str("\ntest \"9ce6d5a5 control\" {\n    assert checksum() == 0i32\n}\n");
    run_slime("helium_review_text_combo", &slime);
}
