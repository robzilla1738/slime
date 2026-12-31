//! Blind adversarial review tests for Z02 (`crates/slime-port`).
//! Attacks lexer/parser robustness (no panics), comment/brace escaping, keyword escaping,
//! honest diagnostic attribution, Blood/C/Go/TS semantics, and `slime check` output validity.

use slime_port::{blood, c, go, ts, PortError};
use std::fs;
use std::process::Command;

#[test]
fn malformed_and_adversarial_inputs_never_panic_across_all_four_languages() {
    let deep_parens = format!("{}1{}", "(".repeat(80), ")".repeat(80));
    let deep_braces = format!("{}{}", "{".repeat(60), "}".repeat(60));
    let cases: &[(&str, &str)] = &[
        ("empty", ""),
        ("nul", "fn a() {\0}"),
        ("unterm_str", "fn a() { let x = \"hello"),
        ("unterm_str_esc", "fn a() { let x = \"hello\\"),
        ("unterm_block_comment", "/* outer /* inner */ still open"),
        ("unterm_raw_go", "package p\nvar s = `unterminated"),
        ("unterm_template_ts", "const s = `hi ${x"),
        ("unterm_regex_ts", "function f() { return /abc"),
        ("lone_backslash", "\\\n\\"),
        ("unterm_char", "const c = 'a"),
        ("deep_parens", &deep_parens),
        ("deep_braces", &deep_braces),
        ("bad_c_define", "#define\n#define X(\nint f() { return 1; }"),
        ("bad_blood_effects", "fn f() needs { fails { }"),
        ("bad_go_switch", "package p\nfunc f() { switch { case: } }"),
        ("bad_ts_union", "type T = | | ; function f(x: T) { return x; }"),
        ("utf8_bom_emoji", "\u{feff}// 🦀 comment\nconst x = \"café {ok}\";"),
        ("bad_shift_ops", "fn f(a: i32) { return a <<<>>> 1; }"),
    ];
    for (label, src) in cases {
        let r_b = std::panic::catch_unwind(|| blood::translate(src, label, false));
        let r_c = std::panic::catch_unwind(|| c::translate(src, label, false));
        let r_g = std::panic::catch_unwind(|| go::translate(src, label, false));
        let r_t = std::panic::catch_unwind(|| ts::translate(src, label, false));
        assert!(r_b.is_ok(), "blood panicked on {label}");
        assert!(r_c.is_ok(), "c panicked on {label}");
        assert!(r_g.is_ok(), "go panicked on {label}");
        assert!(r_t.is_ok(), "ts panicked on {label}");
        for (lang, res) in [
            ("blood", r_b.expect("ok")),
            ("c", r_c.expect("ok")),
            ("go", r_g.expect("ok")),
            ("ts", r_t.expect("ok")),
        ] {
            if let Err(PortError::Parse { file, .. }) = res {
                assert_eq!(file, *label, "{lang} lost file label on {label}");
            }
        }
    }
}

#[test]
fn honest_diagnostics_flag_unsupported_constructs_and_never_mark_them_clean() {
    let blood_src = r#"
// BIRCH_BLOOD_MARKER_91
extern fn nope();
fn with_handler() -> i32 {
    let x = handler { 7 }
    x
}
"#;
    let bm = blood::translate(blood_src, "h.blood", false).expect("blood parse");
    assert!(bm.slime_source.contains("BIRCH_BLOOD_MARKER_91"), "comment lost:\n{}", bm.slime_source);
    let bh = bm.functions.iter().find(|f| f.name == "with_handler");
    if let Some(rec) = bh {
        assert!(!rec.clean, "blood handler falsely marked clean: {rec:?}");
    } else {
        assert!(!bm.diagnostics.is_empty(), "expected blood diagnostics:\n{}", bm.slime_source);
    }

    let c_src = r#"
// BIRCH_C_MARKER_92
#include <stdlib.h>
int sneaky_alloc(int n) {
    int *p = (int *)malloc((size_t)n * sizeof(int));
    if (!p) return -1;
    free(p);
    return 0;
}
int sneaky_goto(int x) {
    if (x > 0) goto done;
    x = 1;
done:
    return x;
}
union Bits { int i; float f; };
typedef union Bits BitsAlias;
int sneaky_union(int x) {
    union Bits u;
    u.i = x;
    return u.i;
}
int sneaky_typedef_union(int x) {
    BitsAlias u;
    u.i = x;
    return u.i;
}
int sneaky_anon_union(int x) {
    union { int i; float f; } u;
    u.i = x;
    return u.i;
}
"#;
    let cm = c::translate(c_src, "h.c", false).expect("c parse");
    assert!(cm.slime_source.contains("BIRCH_C_MARKER_92"), "C comment lost:\n{}", cm.slime_source);
    for name in ["sneaky_alloc", "sneaky_goto", "sneaky_union", "sneaky_typedef_union", "sneaky_anon_union"] {
        let rec = cm.functions.iter().find(|f| f.name == name).expect(name);
        assert!(!rec.clean, "C {name} falsely marked clean: {rec:?}\n{}", cm.slime_source);
        assert!(!rec.diag_codes.is_empty(), "C {name} missing diag codes");
    }

    let go_src = r#"
package p
// BIRCH_GO_MARKER_93
func sneakyChan() int {
    ch := make(chan int, 1)
    go func() { ch <- 1 }()
    select {
    case v := <-ch:
        return v
    default:
        return 0
    }
}
"#;
    let gm = go::translate(go_src, "h.go", false).expect("go parse");
    assert!(gm.slime_source.contains("BIRCH_GO_MARKER_93"), "Go comment lost:\n{}", gm.slime_source);
    let gr = gm.functions.iter().find(|f| f.name == "sneakyChan").expect("sneakyChan");
    assert!(!gr.clean, "Go sneakyChan falsely marked clean: {gr:?}\n{}", gm.slime_source);

    let ts_src = r#"
// BIRCH_TS_MARKER_94
async function sneakyAsync(x: any): Promise<number> {
    try {
        return await Promise.resolve(Number(x));
    } catch (e) {
        throw e;
    }
}
"#;
    let tm = ts::translate(ts_src, "h.ts", false).expect("ts parse");
    assert!(tm.slime_source.contains("BIRCH_TS_MARKER_94"), "TS comment lost:\n{}", tm.slime_source);
    let tr = tm.functions.iter().find(|f| f.name == "sneakyAsync").expect("sneakyAsync");
    assert!(!tr.clean, "TS sneakyAsync falsely marked clean: {tr:?}\n{}", tm.slime_source);
}

#[test]
fn blood_needs_fails_precedence_and_nested_comments_translate_cleanly() {
    let src = r#"
/* outer /* nested */ still outer */
pub struct ErrKind { code: i32 }
pub fn work(a: i32, b: i32, c: i32) -> i32 needs { std.sys.Fs } fails { ErrKind } {
    let view = a + b * c
    if view < 0 {
        fail ErrKind { code: 1 }
    }
    view
}
"#;
    let m = blood::translate(src, "nested.blood", false).expect("blood translate");
    assert!(m.slime_source.contains("uses {"), "missing uses clause:\n{}", m.slime_source);
    assert!(m.slime_source.contains("Result<i32, ErrKind>"), "missing Result:\n{}", m.slime_source);
    assert!(m.slime_source.contains("return Err("), "missing Err return:\n{}", m.slime_source);
    assert!(m.slime_source.contains("a + b * c"), "precedence altered:\n{}", m.slime_source);
}

#[test]
fn c_precedence_short_circuit_braces_and_wrapping_match_clang() {
    let c_src = r#"
#include <stdint.h>
#define MASK 0xffu

uint32_t arith_mix(uint32_t a, uint32_t b, uint32_t c) {
    uint32_t x = a + b * c;
    x = (x ^ (x << 3u)) & MASK;
    return x;
}

uint32_t wrap_sub_zero(uint32_t a) {
    return a - 1u;
}

int safe_div_guard(int a, int b) {
    if (b != 0 && (100 / b) > a) {
        return 1;
    }
    return 0;
}

const char *braced_text(void) {
    return "alpha{beta}gamma";
}

int test_birch_c(void) {
    if (arith_mix(3u, 5u, 7u) != (((3u + 5u * 7u) ^ ((3u + 5u * 7u) << 3u)) & 0xffu)) return 1;
    if (wrap_sub_zero(0u) != 0xffffffffu) return 2;
    if (safe_div_guard(5, 0) != 0) return 3;
    if (safe_div_guard(5, 10) != 1) return 4;
    if (braced_text()[0] != 'a') return 5;
    return 0;
}
"#;
    let m = c::translate(c_src, "birch_c.c", false).expect("c translate");
    let dir = std::env::temp_dir().join(format!("slime-z02-birch-c-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create dir");
    fs::write(dir.join("birch.c"), format!("{c_src}\nint main(void) {{ return test_birch_c(); }}\n")).expect("write c");
    let cc = Command::new("cc")
        .args(["-std=c11", "-O2", "-o"])
        .arg(dir.join("c_exe"))
        .arg(dir.join("birch.c"))
        .status()
        .expect("run cc");
    assert!(cc.success(), "reference C compile failed");
    assert!(Command::new(dir.join("c_exe")).status().expect("run c_exe").success());

    // Ensure literal `{` and `}` inside C string were escaped for Slime string syntax.
    assert!(
        m.slime_source.contains("alpha{{beta}}gamma") || !m.slime_source.contains("\"alpha{beta}gamma\""),
        "unescaped braces in C string:\n{}",
        m.slime_source
    );

    if let Ok(slime_bin) = std::env::var("SLIME_BIN") {
        let slime_path = dir.join("birch.slime");
        fs::write(&slime_path, &m.slime_source).expect("write slime");
        let out = Command::new(&slime_bin)
            .args(["check"])
            .arg(&slime_path)
            .output()
            .expect("run slime check");
        let _ = fs::remove_dir_all(&dir);
        assert!(
            out.status.success(),
            "translated C failed slime check:\n{}\nstdout:\n{}\nstderr:\n{}",
            m.slime_source,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    } else {
        let _ = fs::remove_dir_all(&dir);
    }
}

#[test]
fn go_asi_short_circuit_and_raw_string_braces_translate_cleanly() {
    let src = r#"
package calc

const (
    ModeA = iota
    ModeB
    ModeC
)

func safeDiv(a int64, b int64) (int64, error) {
    if b == 0 {
        return 0, errors.New("div{zero}")
    }
    if b != 0 && 100/b > a {
        return 100 / b, nil
    }
    return a, nil
}

func wrapSub(x uint32) uint32 {
    x = x - 1
    return x
}

func rawNote() string {
    return `line1{ok}`
}
"#;
    let m = go::translate(src, "calc.go", false).expect("go translate");
    assert!(m.slime_source.contains("Result<i64, str>"), "missing Result:\n{}", m.slime_source);
    assert!(m.slime_source.contains("wrapping_sub"), "missing wrapping_sub:\n{}", m.slime_source);
    assert!(
        m.slime_source.contains("div{{zero}}") || !m.slime_source.contains("\"div{zero}\""),
        "unescaped braces in Go error string:\n{}",
        m.slime_source
    );
    assert!(
        m.slime_source.contains("line1{{ok}}") || !m.slime_source.contains("\"line1{ok}\""),
        "unescaped braces in Go raw string:\n{}",
        m.slime_source
    );
}

#[test]
fn ts_division_vs_regex_and_operators_translate_honestly() {
    let src = r#"
function divChain(a: number, b: number, c: number): number {
    return a / b / c;
}

function usesRegex(s: string): boolean {
    const re = /foo\/bar/g;
    return re.test(s);
}

function braced(name: string): string {
    return `hello {${name}}!`;
}
"#;
    let m = ts::translate(src, "ops.ts", false).expect("ts translate");
    let div_rec = m.functions.iter().find(|f| f.name == "divChain").expect("divChain");
    assert!(div_rec.clean, "TS division chain wrongly flagged: {div_rec:?}\n{}", m.slime_source);
    let re_rec = m.functions.iter().find(|f| f.name == "usesRegex").expect("usesRegex");
    assert!(!re_rec.clean, "TS regex falsely marked clean: {re_rec:?}\n{}", m.slime_source);
    assert!(
        m.slime_source.contains("hello {{") || !m.slime_source.contains("\"hello {"),
        "unescaped braces in TS template:\n{}",
        m.slime_source
    );
}
