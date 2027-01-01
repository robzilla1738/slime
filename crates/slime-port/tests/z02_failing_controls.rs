//! Negative/failing controls and semantic contract checks for all four `slime-port` readers.

use slime_port::{port_package, port_source, PortOptions, SourceLang};
use std::fs;
use std::path::PathBuf;

#[test]
fn failing_controls_reject_broken_syntax_in_all_four_languages() {
    let cases = [
        (SourceLang::Blood, "broken.blood", "pub fn oops( { let x = }"),
        (SourceLang::C, "broken.c", "int oops( { return (1 + ); }"),
        (SourceLang::Go, "broken.go", "package p\nfunc oops( {\n"),
        (SourceLang::TypeScript, "broken.ts", "export function oops( { return 1 + ; }"),
    ];
    for (lang, label, src) in cases {
        let err = port_source(lang, src, label, false).expect_err(&format!(
            "{} reader must reject malformed syntax",
            lang.as_str()
        ));
        let msg = err.to_string();
        assert!(
            msg.contains(lang.as_str()),
            "expected language tag in error `{msg}`"
        );
    }
}

#[test]
fn blood_needs_becomes_uses_and_fails_becomes_result() {
    let src = r#"
namespace demo.io

priv struct IoErr {
    code: i32
}

pub fn load(flag: bool) -> i32 needs { std.sys.Fs, std.sys.Clock } fails { IoErr } {
    if flag {
        fail IoErr { code: 7 }
    }
    42
}
"#;
    let m = port_source(SourceLang::Blood, src, "demo.blood", false).expect("parse blood");
    assert!(
        m.slime_source.contains("-> Result<i32, IoErr> uses { Fs, Clock }"),
        "unexpected Blood lowering:\n{}",
        m.slime_source
    );
    assert!(m.slime_source.contains("return Err(IoErr { code: 7i32 })"));
    assert!(m.slime_source.contains("Ok(42i32)"));
    assert_eq!(m.result_conversions, 1);
    assert!(m.capabilities.contains("Fs"));
    assert!(m.capabilities.contains("Clock"));
}

#[test]
fn unsupported_constructs_are_flagged_honestly_never_silently_clean() {
    let blood = r#"
extern fn c_hook(x: i32) -> i32;
pub fn bad() {
    let y = handler { 1 }
}
"#;
    let bm = port_source(SourceLang::Blood, blood, "bad.blood", false).expect("parse blood");
    assert!(bm.uses_trusted);
    assert!(!bm.obligations.is_empty());
    assert!(bm.diagnostics.iter().any(|d| d.code == "M_BLOOD_EXTERN"));
    assert!(bm.diagnostics.iter().any(|d| d.code == "M_BLOOD_HANDLER"));
    assert_eq!(bm.clean_prod_fn_count(), 0);

    let c_src = r#"
#include <stdlib.h>
union Bits { int i; float f; };
int bad(void *p) {
    char *q = (char *)malloc(16);
    if (!q) goto fail;
    return *q;
fail:
    return -1;
}
"#;
    let cm = port_source(SourceLang::C, c_src, "bad.c", false).expect("parse c");
    assert!(cm.uses_trusted);
    assert!(cm.diagnostics.iter().any(|d| d.code == "M_C_UNION"));
    assert!(cm.diagnostics.iter().any(|d| d.code == "M_C_ALLOC"));
    assert!(cm.diagnostics.iter().any(|d| d.code == "M_C_GOTO"));
    assert!(cm.diagnostics.iter().any(|d| d.code == "M_C_RAW_PTR"));
    assert_eq!(cm.clean_prod_fn_count(), 0);

    let go_src = r#"
package p
import "unsafe"
func bad(ch chan int) {
    go func() { <-ch }()
    select {}
    _ = unsafe.Pointer(nil)
}
"#;
    let gm = port_source(SourceLang::Go, go_src, "bad.go", false).expect("parse go");
    assert!(gm.uses_trusted);
    assert!(gm.diagnostics.iter().any(|d| d.code == "M_GO_CHAN"));
    assert!(gm.diagnostics.iter().any(|d| d.code == "M_GO_GOROUTINE"));
    assert!(gm.diagnostics.iter().any(|d| d.code == "M_GO_SELECT"));
    assert!(gm.diagnostics.iter().any(|d| d.code == "M_GO_UNSAFE"));
    assert_eq!(gm.clean_prod_fn_count(), 0);

    let ts_src = r#"
export async function bad(x: any): Promise<unknown> {
    try {
        const r = /abc/g;
        throw new Error("boom");
    } catch (e) {
        return await x;
    }
}
"#;
    let tm = port_source(SourceLang::TypeScript, ts_src, "bad.ts", false).expect("parse ts");
    assert!(tm.diagnostics.iter().any(|d| d.code == "M_TS_ASYNC"));
    assert!(tm.diagnostics.iter().any(|d| d.code == "M_TS_ANY"));
    assert!(tm.diagnostics.iter().any(|d| d.code == "M_TS_TRY_CATCH"));
    assert!(tm.diagnostics.iter().any(|d| d.code == "M_TS_REGEX"));
    assert!(tm.diagnostics.iter().any(|d| d.code == "M_TS_THROW"));
    assert_eq!(tm.clean_prod_fn_count(), 0);
}

#[test]
fn parse_error_package_reports_zero_clean_pct() {
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("z02_bad_pkg");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(tmp.join("src")).expect("mkdir src");
    fs::create_dir_all(tmp.join("out")).expect("mkdir out");
    fs::write(tmp.join("src/broken.blood"), "pub fn bad( { }").expect("write broken");
    let rep = port_package(
        SourceLang::Blood,
        &tmp.join("src"),
        &tmp.join("out"),
        &PortOptions::default(),
    )
    .expect("port_package");
    assert_eq!(rep.parse_errors, 1);
    assert_eq!(rep.prod_fns_total, 0);
    assert_eq!(rep.clean_prod_pct(), 0.0);
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn c_union_consumers_and_local_anon_unions_are_flagged() {
    let src = r#"
union Bits { int i; float f; };
typedef union Bits BitsAlias;
typedef union { int i; float f; } AnonU;
struct Wrap { union Bits b; };
union Bits g_bits;

int sneaky_local(int x) {
    union Bits u;
    u.i = x;
    return u.i;
}

int sneaky_typedef_param(BitsAlias b) {
    return b.i;
}

AnonU sneaky_ret(int x) {
    AnonU u;
    u.i = x;
    return u;
}

int sneaky_wrap(struct Wrap w) {
    return w.b.i;
}

int sneaky_global(void) {
    return g_bits.i;
}

int local_anon(int x) {
    union { int i; float f; } u;
    u.i = x;
    return u.i;
}

struct Plain { int a; int b; };
int clean_plain(struct Plain p) {
    return p.a + p.b;
}
"#;
    let m = port_source(SourceLang::C, src, "unions.c", false).expect("parse unions.c");
    assert_eq!(m.clean_prod_fn_count(), 1, "only clean_plain may be clean: {:?}", m.functions);
    for fn_name in [
        "sneaky_local",
        "sneaky_typedef_param",
        "sneaky_ret",
        "sneaky_wrap",
        "sneaky_global",
        "local_anon",
    ] {
        let rec = m
            .functions
            .iter()
            .find(|r| r.name == fn_name)
            .unwrap_or_else(|| panic!("missing function record for `{fn_name}`"));
        assert!(!rec.clean, "`{fn_name}` must not be marked clean");
        assert!(
            rec.diag_codes.iter().any(|c| c == "M_C_UNION"),
            "`{fn_name}` missing M_C_UNION: {:?}",
            rec.diag_codes
        );
    }
    let clean = m.functions.iter().find(|r| r.name == "clean_plain").expect("clean_plain");
    assert!(clean.clean, "clean_plain should remain clean: {:?}", clean.diag_codes);
}

#[test]
fn c_indexed_structs_stay_slices_and_overlapping_borrows_need_review() {
    let module = port_source(
        SourceLang::C,
        r#"
struct Point { int x; };
int second(const struct Point *points) { return points[1].x; }
size_t storage(const struct Point *points) { int x = points[0].x; return sizeof(points); }
void bump(struct Point *a, const struct Point *b) { a->x += b->x; }
void overlapping(void) { struct Point p = {1}; bump(&p, &p); }
"#,
        "points.c",
        false,
    ).expect("valid C");
    assert!(module.slime_source.contains("points: [Point]"), "{}", module.slime_source);
    assert!(module.diagnostics.iter().any(|diag| diag.code == "M_C_ALIAS"));
    assert!(!module.diagnostics.iter().any(|diag| diag.code == "M_C_SIZEOF"));
}
