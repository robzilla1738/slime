//! Independent blind adversarial review tests for Wave 3 Z02 TypeScript (`z02-ts-open20`).
//!
//! Compares live `node` (type-stripped TS execution) against unedited Slime output from
//! `slime-port` on VM, Cranelift JIT, and LLVM Native, plus strict diagnostic negative controls.

use slime_port::{port_source, SourceLang};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn slime_bin() -> PathBuf {
    PathBuf::from(std::env::var("SLIME_BIN").expect("SLIME_BIN must be set"))
}

fn port_ts(name: &str, src: &str) -> slime_port::PortModule {
    port_source(SourceLang::TypeScript, src, name, false)
        .unwrap_or_else(|e| panic!("port_source failed for {name}: {e:?}"))
}

fn has_diag(m: &slime_port::PortModule, code: &str) -> bool {
    m.diagnostics.iter().any(|d| d.code == code)
}

fn run_node(tmp: &Path, name: &str, ts_src: &str, driver_js: &str) -> String {
    let p = tmp.join(format!("{name}.ts"));
    fs::write(&p, format!("{ts_src}\n{driver_js}\n")).expect("write ts");
    let out = Command::new("node")
        .arg(&p)
        .output()
        .expect("run node");
    assert!(
        out.status.success(),
        "node failed for {name}:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn run_slime_engines(tmp: &Path, name: &str, slime_src: &str, main_slime: &str) -> (String, String, String) {
    let dir = tmp.join(format!("sl_{name}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let f = dir.join("main.slime");
    fs::write(&f, format!("{slime_src}\n{main_slime}\n")).expect("write slime");
    let bin = slime_bin();

    let vm = Command::new(&bin)
        .args(["run", f.to_str().expect("utf8 path"), "--backend", "vm"])
        .output()
        .expect("slime vm");
    assert!(
        vm.status.success(),
        "slime VM failed for {name}:\nsource:\n{slime_src}\n{main_slime}\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&vm.stdout),
        String::from_utf8_lossy(&vm.stderr),
    );
    let jit = Command::new(&bin)
        .args(["run", f.to_str().expect("utf8 path"), "--backend", "jit"])
        .output()
        .expect("slime jit");
    assert!(
        jit.status.success(),
        "slime JIT failed for {name}:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&jit.stdout),
        String::from_utf8_lossy(&jit.stderr),
    );
    let out_dir = dir.join("nat");
    fs::create_dir_all(&out_dir).expect("mkdir nat");
    let bld = Command::new(&bin)
        .args(["build", f.to_str().expect("utf8 path"), "--target", "native", "--out", out_dir.to_str().expect("utf8 path")])
        .output()
        .expect("slime build native");
    assert!(
        bld.status.success(),
        "slime native build failed for {name}:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&bld.stdout),
        String::from_utf8_lossy(&bld.stderr),
    );
    let exe = fs::read_dir(&out_dir)
        .expect("read nat")
        .filter_map(Result::ok)
        .map(|e| e.path())
        .find(|p| p.is_file() && p.extension().is_none())
        .expect("native binary");
    let nat = Command::new(&exe).output().expect("run native");
    assert!(
        nat.status.success(),
        "slime native run failed for {name}:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&nat.stdout),
        String::from_utf8_lossy(&nat.stderr),
    );
    (
        String::from_utf8_lossy(&vm.stdout).trim().to_owned(),
        String::from_utf8_lossy(&jit.stdout).trim().to_owned(),
        String::from_utf8_lossy(&nat.stdout).trim().to_owned(),
    )
}

fn check_parity(name: &str, ts_src: &str, node_driver: &str, slime_main: &str) {
    let m = port_ts(&format!("{name}.ts"), ts_src);
    assert!(
        m.diagnostics.is_empty(),
        "expected 0 diagnostics for {name}, got {:?}\nemitted:\n{}",
        m.diagnostics,
        m.slime_source,
    );
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("rev3_beta_ts_{name}"));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");
    let want = run_node(&tmp, name, ts_src, node_driver);
    let (vm, jit, nat) = run_slime_engines(&tmp, name, &m.slime_source, slime_main);
    assert_eq!(vm, want, "VM mismatch for {name}\nemitted:\n{}", m.slime_source);
    assert_eq!(jit, want, "JIT mismatch for {name}\nemitted:\n{}", m.slime_source);
    assert_eq!(nat, want, "Native mismatch for {name}\nemitted:\n{}", m.slime_source);
}

#[test]
fn try_finally_must_run_before_following_statements() {
    let ts = r#"
function order(fail: boolean): string {
    let log: string = "";
    try {
        log = log + "T";
        if (fail) {
            throw new Error("boom");
        }
        log = log + "K";
    } catch (e) {
        log = log + "C";
    } finally {
        log = log + "F";
    }
    log = log + "A";
    return log;
}
"#;
    check_parity(
        "try_finally_order",
        ts,
        r#"console.log(`${order(true)} ${order(false)}`);"#,
        r#"pub fn main() uses { Console } { println("{order(true)} {order(false)}") }"#,
    );
}

#[test]
fn break_inside_try_in_loop_must_break_enclosing_loop() {
    let ts = r#"
function loopBreak(): number {
    let i: number = 0;
    while (i < 5) {
        i = i + 1;
        try {
            if (i === 2) {
                break;
            }
            if (i === 4) {
                throw new Error("stop");
            }
        } catch (e) {
            return -1;
        }
    }
    return i;
}
"#;
    let m = port_ts("try_loop_break.ts", ts);
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("rev3_beta_ts_try_loop_break");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");
    let want = run_node(&tmp, "try_loop_break", ts, "console.log(String(loopBreak()));");
    if has_diag(&m, "M_TS_TRY_CATCH") {
        // Honestly flagging M_TS_TRY_CATCH is acceptable.
        return;
    }
    let (vm, jit, nat) = run_slime_engines(
        &tmp,
        "try_loop_break",
        &m.slime_source,
        r#"pub fn main() uses { Console } { println("{loopBreak()}") }"#,
    );
    assert_eq!(vm, want, "VM mismatch: break in try broke synthetic loop!\nemitted:\n{}", m.slime_source);
    assert_eq!(jit, want);
    assert_eq!(nat, want);
}

#[test]
fn try_calling_throwing_helper_must_catch_or_flag() {
    let ts = r#"
function boom(flag: boolean): number {
    if (flag) {
        throw new Error("helper");
    }
    return 7;
}
function caller(flag: boolean): number {
    let out: number = 0;
    try {
        out = boom(flag);
        if (flag) {
            throw new Error("after");
        }
    } catch (e) {
        return 99;
    }
    return out;
}
"#;
    let m = port_ts("try_callee_throw.ts", ts);
    if has_diag(&m, "M_TS_TRY_CATCH") || has_diag(&m, "M_TS_THROW") {
        return;
    }
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("rev3_beta_ts_try_callee");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");
    let want = run_node(&tmp, "try_callee_throw", ts, "console.log(`${caller(true)} ${caller(false)}`);");
    let (vm, jit, nat) = run_slime_engines(
        &tmp,
        "try_callee_throw",
        &m.slime_source,
        r#"pub fn main() uses { Console } { println("{caller(true)} {caller(false)}") }"#,
    );
    assert_eq!(vm, want, "VM mismatch: throwing callee inside try bypassed catch!\nemitted:\n{}", m.slime_source);
    assert_eq!(jit, want);
    assert_eq!(nat, want);
}

#[test]
fn throw_non_error_value_stays_flagged() {
    let ts = r#"
export function badThrow(x: number): number {
    if (x < 0) {
        throw "nope";
    }
    return x;
}
"#;
    let m = port_ts("bad_throw.ts", ts);
    assert!(has_diag(&m, "M_TS_THROW"), "non-Error throw must stay flagged: {:?}", m.diagnostics);
}

#[test]
fn explicit_any_and_as_any_and_as_unknown_and_async_stay_flagged() {
    let ts = r#"
export function useAny(x: any): number { return 1; }
export function useAsAny(x: number): number { return (x as any) as number; }
export function useAsUnknown(x: number): number { return (x as unknown) as number; }
export function useUnknownCast(x: unknown): number { return (x as number) + 1; }
export async function useAsync(x: number): Promise<number> { return x + 1; }
"#;
    let m = port_ts("dyn_negs.ts", ts);
    let any_count = m.diagnostics.iter().filter(|d| d.code == "M_TS_ANY").count();
    assert!(
        any_count >= 4,
        "expected >= 4 M_TS_ANY diagnostics (useAny, useAsAny, useAsUnknown, useUnknownCast), got {any_count}: {:?}",
        m.diagnostics
    );
    assert!(has_diag(&m, "M_TS_ASYNC"), "async must stay flagged: {:?}", m.diagnostics);
}

#[test]
fn compound_assign_logical_and_pow_must_compile_or_flag() {
    let ts = r#"
export function compOps(a: number, b: boolean): number {
    let x: number = a;
    x **= 2;
    let y: boolean = b;
    y ||= true;
    y &&= false;
    return x;
}
"#;
    let m = port_ts("comp_assign.ts", ts);
    if !m.diagnostics.is_empty() {
        return;
    }
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("rev3_beta_ts_comp_assign");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");
    let want = run_node(&tmp, "comp_assign", ts, "console.log(String(compOps(3, false)));");
    let (vm, jit, nat) = run_slime_engines(
        &tmp,
        "comp_assign",
        &m.slime_source,
        r#"pub fn main() uses { Console } { println("{compOps(3.0, false)}") }"#,
    );
    assert_eq!(vm, want, "emitted:\n{}", m.slime_source);
    assert_eq!(jit, want);
    assert_eq!(nat, want);
}

#[test]
fn returns_bool_expr_must_not_misinfer_logical_or_or_mixed_return() {
    let ts = r#"
export function pickStr(a: string, b: string) {
    return a || b;
}
export function pickNum(a: number, b: number) {
    return a || b;
}
"#;
    let m = port_ts("pick_or.ts", ts);
    if !m.diagnostics.is_empty() {
        return;
    }
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("rev3_beta_ts_pick_or");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");
    let want = run_node(
        &tmp,
        "pick_or",
        ts,
        r#"console.log(`${pickStr("hi", "fallback")} ${pickStr("", "fallback")} ${pickNum(0, 7)}`);"#,
    );
    let (vm, jit, nat) = run_slime_engines(
        &tmp,
        "pick_or",
        &m.slime_source,
        r#"pub fn main() uses { Console } { println("{pickStr(\"hi\", \"fallback\")} {pickStr(\"\", \"fallback\")} {pickNum(0.0, 7.0)}") }"#,
    );
    assert_eq!(vm, want, "VM mismatch: a || b misinferred as bool!\nemitted:\n{}", m.slime_source);
    assert_eq!(jit, want);
    assert_eq!(nat, want);
}

#[test]
fn optional_index_must_not_evaluate_index_side_effect_twice() {
    let ts = r#"
function optIdxSideEffect(arr: number[] | undefined): number {
    let calls: number = 0;
    let getIdx = (): number => {
        calls = calls + 1;
        return 1;
    };
    const v = arr?.[getIdx()] ?? -1;
    return v * 10 + calls;
}
"#;
    let m = port_ts("opt_idx_se.ts", ts);
    if has_diag(&m, "M_TS_OPTIONAL_CHAIN") {
        return;
    }
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("rev3_beta_ts_opt_idx_se");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");
    let want = run_node(&tmp, "opt_idx_se", ts, "console.log(`${optIdxSideEffect([4, 9])} ${optIdxSideEffect(undefined)}`);");
    let (vm, jit, nat) = run_slime_engines(
        &tmp,
        "opt_idx_se",
        &m.slime_source,
        r#"pub fn main() uses { Console } { println("{optIdxSideEffect(Some([4.0, 9.0]))} {optIdxSideEffect(None)}") }"#,
    );
    assert_eq!(vm, want, "VM mismatch: index expr evaluated twice!\nemitted:\n{}", m.slime_source);
    assert_eq!(jit, want);
    assert_eq!(nat, want);
}

#[test]
fn optional_call_short_circuits_and_nullish_preserves_falsy() {
    let ts = r#"
function optCallShort(cb: ((n: number) => number) | undefined): number {
    let side: number = 0;
    const bump = (): number => {
        side = side + 1;
        return 5;
    };
    const res = cb?.(bump()) ?? 42;
    return res + side * 100;
}
function nullishFalsy(n: number | undefined, s: string | undefined, b: boolean | undefined): string {
    const nr = n ?? 99;
    const sr = s ?? "def";
    const br = b ?? true;
    return `${nr}|${sr}|${br}`;
}
function strTruthiness(a: string, b: string): string {
    const x: string = a || b;
    const y: boolean = !a;
    return `${x}|${y}`;
}
function cbDouble(n: number): number { return n * 2; }
"#;
    check_parity(
        "opt_call_nullish",
        ts,
        r#"console.log(`${optCallShort(undefined)} ${optCallShort(cbDouble)} ${nullishFalsy(0, "", false)} ${strTruthiness("", "fb")} ${strTruthiness("0", "fb")} ${strTruthiness("false", "fb")}`);"#,
        r#"pub fn main() uses { Console } { println("{optCallShort(None)} {optCallShort(Some(cbDouble))} {nullishFalsy(Some(0.0), Some(\"\"), Some(false))} {strTruthiness(\"\", \"fb\")} {strTruthiness(\"0\", \"fb\")} {strTruthiness(\"false\", \"fb\")}") }"#,
    );
}

#[test]
fn string_slice_charcode_replace_repeat_edges() {
    let ts = r#"
function strEdges(s: string): string {
    const a = s.slice(-2);
    const b = s.slice(-100, 2);
    const c = s.slice(3, 1);
    const d = s.slice(1, 999);
    const e = s.slice(NaN, 3);
    const f = s.replaceAll("l", "L");
    const g = s.repeat(0);
    const h = Number.isNaN(s.charCodeAt(99));
    return `${a}|${b}|${c}|${d}|${e}|${f}|${g}|${h}`;
}
"#;
    check_parity(
        "str_edges",
        ts,
        r#"console.log(strEdges("hello"));"#,
        r#"pub fn main() uses { Console } { println("{strEdges(\"hello\")}") }"#,
    );
}

#[test]
fn string_charcode_negative_and_nan_edges() {
    let ts = r#"
function ccEdges(s: string): string {
    const neg = Number.isNaN(s.charCodeAt(-1));
    const nan = s.charCodeAt(NaN);
    return `${neg}|${nan}`;
}
"#;
    let m = port_ts("cc_edges.ts", ts);
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("rev3_beta_ts_cc_edges");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");
    let want = run_node(&tmp, "cc_edges", ts, r#"console.log(ccEdges("abc"));"#);
    let (vm, jit, nat) = run_slime_engines(
        &tmp,
        "cc_edges",
        &m.slime_source,
        r#"pub fn main() uses { Console } { println("{ccEdges(\"abc\")}") }"#,
    );
    assert_eq!(vm, want, "VM mismatch on charCodeAt(-1 / NaN)\nemitted:\n{}", m.slime_source);
    assert_eq!(jit, want);
    assert_eq!(nat, want);
}

#[test]
fn object_is_and_number_predicates_parity() {
    let ts = r#"
function numObj(): string {
    const a = Object.is(-0, 0);
    const b = Object.is(0 / 0, 0 / 0);
    const c = Object.is(-0, -0);
    const d = Number.isNaN(0 / 0);
    const e = Number.isFinite(1 / 0);
    const f = Number.isInteger(4.0);
    const g = Number.isInteger(4.5);
    const h = Number.isInteger(1 / 0);
    const i = Array.isArray([1, 2]);
    return `${a}|${b}|${c}|${d}|${e}|${f}|${g}|${h}|${i}`;
}
"#;
    check_parity(
        "num_obj",
        ts,
        "console.log(numObj());",
        r#"pub fn main() uses { Console } { println("{numObj()}") }"#,
    );
}

#[test]
fn multi_spread_override_order_and_option_spread_and_for_in() {
    let ts = r#"
interface Cfg {
    a: number;
    b: string;
}
function mergeCfg(base: Cfg | undefined, over: Cfg): string {
    const m: Cfg = { ...base, ...over, b: "final" };
    let keys: string = "";
    for (const k in m) {
        keys = keys + k + ",";
    }
    return `${m.a}|${m.b}|${keys}`;
}
"#;
    let m = port_ts("multi_spread.ts", ts);
    if !m.diagnostics.is_empty() {
        panic!("unexpected diagnostics for multi_spread: {:?}\n{}", m.diagnostics, m.slime_source);
    }
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("rev3_beta_ts_multi_spread");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");
    let want = run_node(
        &tmp,
        "multi_spread",
        ts,
        r#"console.log(`${mergeCfg({a:1,b:"x"}, {a:2,b:"y"})} ${mergeCfg(undefined, {a:9,b:"z"})}`);"#,
    );
    let (vm, jit, nat) = run_slime_engines(
        &tmp,
        "multi_spread",
        &m.slime_source,
        r#"pub fn main() uses { Console } { println("{mergeCfg(Some(Cfg { a: 1.0, b: \"x\" }), Cfg { a: 2.0, b: \"y\" })} {mergeCfg(None, Cfg { a: 9.0, b: \"z\" })}") }"#,
    );
    assert_eq!(vm, want, "emitted:\n{}", m.slime_source);
    assert_eq!(jit, want);
    assert_eq!(nat, want);
}

#[test]
fn template_quotes_braces_and_backslashes_and_regex_in_template() {
    let ts = r#"
function fmtWeird(name: string): string {
    const s = `a="{name}" {b} c=${name.replaceAll("x", "y")} d=${name + "\\ok"}`;
    return s;
}
function reInTpl(x: string): string {
    const re = `${/a\/b/.source}`;
    return `${re}:${x}`;
}
"#;
    let m = port_ts("tpl_weird.ts", ts);
    // Regex inside template should at minimum parse cleanly (no lex/parse error)!
    assert!(
        !m.diagnostics.iter().any(|d| d.code == "M_TS_PARSE"),
        "template regex failed to parse: {:?}",
        m.diagnostics
    );
    assert!(has_diag(&m, "M_TS_REGEX") || m.diagnostics.is_empty(), "diags: {:?}", m.diagnostics);
    // Check fmtWeird individually for exact Node parity
    let ts_fmt = r#"
function fmtWeird(name: string): string {
    return `a="${name}" {lit} c=${name.replaceAll("x", "y")} d=${name + "\\ok"}`;
}
"#;
    check_parity(
        "tpl_fmt_weird",
        ts_fmt,
        r#"console.log(fmtWeird("x1"));"#,
        r#"pub fn main() uses { Console } { println("{fmtWeird(\"x1\")}") }"#,
    );
}

#[test]
fn regex_after_return_in_template_parses_cleanly() {
    let ts = r#"
export function tplReturnRe(s: string): string {
    return `${(() => { return /foo\/bar/.test(s); })()}`;
}
"#;
    // Must parse cleanly without M_TS_PARSE error
    let m = port_ts("tpl_ret_re.ts", ts);
    assert!(
        !m.diagnostics.iter().any(|d| d.code == "M_TS_PARSE"),
        "regex after `return` inside template failed to parse: {:?}",
        m.diagnostics
    );
}

#[test]
fn generic_closing_angles_vs_shifts_and_arrow_fn_type() {
    let ts = r#"
interface Box<T> {
    val: T;
}
function shiftAndBox(n: number): number {
    const a: number = n >> 1;
    const b: number = n >>> 1;
    return a + b;
}
function applyFn(x: Box<Box<number>>, f: ((v: number) => number) | undefined): number {
    return f?.(x.val.val) ?? x.val.val;
}
function inc(v: number): number { return v + 1; }
"#;
    check_parity(
        "angles_shifts",
        ts,
        r#"console.log(`${shiftAndBox(8)} ${applyFn({val:{val:10}}, inc)} ${applyFn({val:{val:10}}, undefined)}`);"#,
        r#"pub fn main() uses { Console } { println("{shiftAndBox(8.0)} {applyFn(Box { val: Box { val: 10.0 } }, Some(inc))} {applyFn(Box { val: Box { val: 10.0 } }, None)}") }"#,
    );
}

#[test]
fn typeof_null_union_must_not_report_undefined() {
    let ts = r#"
export function checkType(x: number | null): string {
    return typeof x;
}
"#;
    let m = port_ts("typeof_null.ts", ts);
    if !m.diagnostics.is_empty() {
        return;
    }
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("rev3_beta_ts_typeof_null");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");
    let want = run_node(&tmp, "typeof_null", ts, r#"console.log(`${checkType(null)} ${checkType(5)}`);"#);
    let (vm, jit, nat) = run_slime_engines(
        &tmp,
        "typeof_null",
        &m.slime_source,
        r#"pub fn main() uses { Console } { println("{checkType(None)} {checkType(Some(5.0))}") }"#,
    );
    assert_eq!(vm, want, "VM mismatch: typeof null returned undefined instead of object!\nemitted:\n{}", m.slime_source);
    assert_eq!(jit, want);
    assert_eq!(nat, want);
}

#[test]
fn wrapped_unknown_return_must_not_create_mismatched_type_params() {
    let ts = r#"
export function wrapUnk(x: unknown): unknown[] {
    return [x];
}
"#;
    let m = port_ts("wrap_unk.ts", ts);
    if has_diag(&m, "M_TS_ANY") {
        return;
    }
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("rev3_beta_ts_wrap_unk");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");
    let f = tmp.join("wrap_unk.slime");
    fs::write(&f, format!("{}\npub fn main() uses {{ Console }} {{ let v = wrapUnk(1.0); println(\"{{v.len()}}\") }}\n", m.slime_source)).expect("write");
    let out = Command::new(slime_bin())
        .args(["check", f.to_str().expect("utf8 path")])
        .output()
        .expect("slime check");
    assert!(
        out.status.success(),
        "wrapped unknown emitted ill-typed Slime with 0 M_TS_ANY diagnostics!\nemitted:\n{}\nstderr:\n{}",
        m.slime_source,
        String::from_utf8_lossy(&out.stderr),
    );
}
