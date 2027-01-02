#![allow(clippy::unwrap_used, missing_docs)]

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use slime_port::c::translate as translate_c;
use slime_port::go::translate as translate_go;
use slime_port::ts::translate as translate_ts;
use slime_port::{MigrateDiag, PortModule};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("slime_rev_cgo_{tag}_{}_{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn c_tr(src: &str) -> PortModule {
    translate_c(src, "test.c", false).unwrap()
}

fn go_tr(src: &str) -> PortModule {
    translate_go(src, "test.go", false).unwrap()
}

fn ts_tr(src: &str) -> PortModule {
    translate_ts(src, "test.ts", false).unwrap()
}

fn diag_codes(diags: &[MigrateDiag]) -> Vec<&str> {
    diags.iter().map(|d| d.code.as_str()).collect()
}

fn slime_bin() -> PathBuf {
    if let Ok(p) = std::env::var("SLIME_BIN") {
        return PathBuf::from(p);
    }
    PathBuf::from(env!("CARGO_TARGET_DIR")).join("debug/slime")
}

fn run_ok(cmd: &mut Command, label: &str) -> String {
    let out = cmd.output().unwrap_or_else(|e| panic!("failed running {label}: {e}"));
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        out.status.success(),
        "{label} failed ({:?}):\nstdout:\n{stdout}\nstderr:\n{stderr}",
        out.status
    );
    stdout
}

fn assert_slime_check_ok(tag: &str, slime_src: &str) {
    let dir = TempDir::new(tag);
    let f = dir.0.join("main.slime");
    fs::write(&f, slime_src).unwrap();
    let bin = slime_bin();
    let out = Command::new(&bin).args(["check"]).arg(&f).output().unwrap();
    assert!(
        out.status.success(),
        "slime check failed for {tag}:\nsource:\n{slime_src}\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn assert_slime_4engines_eq(tag: &str, slime_src: &str, expected: &str) {
    let dir = TempDir::new(tag);
    let f = dir.0.join("main.slime");
    fs::write(&f, slime_src).unwrap();
    let bin = slime_bin();
    for backend in ["vm", "jit", "native"] {
        let got = run_ok(
            Command::new(&bin).args(["run", "--no-record", "--backend", backend]).arg(&f),
            &format!("{tag} {backend}"),
        );
        assert_eq!(got, expected, "{tag} {backend} mismatch:\nsource:\n{slime_src}");
    }
    let wasm_dir = dir.0.join("wasm");
    run_ok(
        Command::new(&bin).args(["build"]).arg(&f).args(["--target", "wasm", "--out"]).arg(&wasm_dir),
        &format!("{tag} wasm build"),
    );
    assert!(wasm_dir.join("main.wasm").exists(), "missing wasm output for {tag}");
}

#[test]
fn c_printf_invalid_specs_refuse() {
    for bad in [
        r#"printf("%0d", 5);"#,
        r#"printf("%+s", "hi");"#,
        r#"printf("%5.2d", 5);"#,
        r#"printf("%0.2f", 1.5);"#,
        r#"printf("%00d", 5);"#,
        r#"printf("%n", &x);"#,
        r#"printf("%p", &x);"#,
        r#"printf("%*d", 5, 1);"#,
    ] {
        let src = format!(
            "#include <stdio.h>\nint f(void) {{ int x = 0; {bad} return x; }}\n"
        );
        let res = c_tr(&src);
        assert!(
            diag_codes(&res.diagnostics).contains(&"M_C_PRINTF"),
            "expected M_C_PRINTF for `{bad}`, got {:?}\nslime:\n{}",
            diag_codes(&res.diagnostics),
            res.slime_source
        );
    }
}

#[test]
fn c_printf_valid_plus_width_flags_match_clang() {
    let c_src = r#"
#include <stdio.h>
int main(void) {
    printf("%05d|%05d|%+5d|%+05d|%05.2f\n", 7, -7, 7, 7, 1.5);
    return 0;
}
"#;
    let dir = TempDir::new("c_printf_adv");
    let c_file = dir.0.join("p.c");
    let c_bin = dir.0.join("p");
    fs::write(&c_file, c_src).unwrap();
    run_ok(Command::new("clang").args(["-std=c11", "-O2"]).arg(&c_file).arg("-o").arg(&c_bin), "clang printf");
    let want = run_ok(&mut Command::new(&c_bin), "run clang printf");
    let tr = c_tr(c_src);
    assert!(tr.diagnostics.is_empty(), "unexpected diags: {:?}", tr.diagnostics);
    assert_slime_4engines_eq("c_printf_adv", &tr.slime_source, &want);
}

#[test]
fn c_nested_anon_union_and_alias_and_sizeof_and_compound() {
    let union_src = r#"
struct Outer {
    union {
        int a;
        float b;
    };
};
int read_a(struct Outer o) { return o.a; }
"#;
    let ut = c_tr(union_src);
    assert!(
        diag_codes(&ut.diagnostics).contains(&"M_C_UNION"),
        "anonymous union field access must emit M_C_UNION, got {:?}\nslime:\n{}",
        diag_codes(&ut.diagnostics),
        ut.slime_source
    );

    let alias_src = r#"
struct Inner { int v; };
struct Outer { struct Inner inner; };
void take_two(struct Inner *a, const struct Inner *b) { a->v += b->v; }
void run(struct Outer s) {
    take_two(&(&s)->inner, &s.inner);
}
"#;
    let at = c_tr(alias_src);
    assert!(
        !at.diagnostics.is_empty(),
        "overlapping borrow across (&s)->inner and &s.inner must stay diagnosed, got []\nslime:\n{}",
        at.slime_source
    );

    let dir = TempDir::new("c_sizeof_comp");
    let sz_src = r#"
#include <stdio.h>
int param_sz(int arr[10]) { return (int)sizeof(arr); }
int main(void) {
    int local[10];
    printf("%d,%d,%d,%d\n", param_sz(local), (int)sizeof(local), (int)sizeof("hé"), (int)sizeof('a'));
    return 0;
}
"#;
    let sz_file = dir.0.join("sz.c");
    let sz_bin = dir.0.join("sz");
    fs::write(&sz_file, sz_src).unwrap();
    run_ok(Command::new("clang").args(["-std=c11", "-O2"]).arg(&sz_file).arg("-o").arg(&sz_bin), "clang sizeof");
    let sz_want = run_ok(&mut Command::new(&sz_bin), "run clang sizeof");
    let sz_tr = c_tr(sz_src);
    assert!(sz_tr.diagnostics.is_empty(), "unexpected sizeof diags: {:?}", sz_tr.diagnostics);
    assert_slime_4engines_eq("c_sizeof_adv", &sz_tr.slime_source, &sz_want);

    let comp_src = r#"
#include <stdio.h>
struct Pt { int x; int y; };
int main(void) {
    struct Pt p = (struct Pt){ .y = 42 };
    printf("%d,%d\n", p.x, p.y);
    return 0;
}
"#;
    let comp_file = dir.0.join("comp.c");
    let comp_bin = dir.0.join("comp");
    fs::write(&comp_file, comp_src).unwrap();
    run_ok(Command::new("clang").args(["-std=c11", "-O2"]).arg(&comp_file).arg("-o").arg(&comp_bin), "clang comp");
    let comp_want = run_ok(&mut Command::new(&comp_bin), "run clang comp");
    let comp_tr = c_tr(comp_src);
    assert!(comp_tr.diagnostics.is_empty(), "unexpected comp diags: {:?}", comp_tr.diagnostics);
    assert_slime_4engines_eq("c_comp_adv", &comp_tr.slime_source, &comp_want);
}

#[test]
fn go_closure_mutating_outer_local_with_inner_shadow_emits_diag() {
    let shadow_src = r#"package p
func f() int {
    x := 1
    g := func() int {
        x = 2
        if true {
            x := 3
            return x
        }
        return x
    }
    return g() + x
}
"#;
    let sr = go_tr(shadow_src);
    assert!(
        diag_codes(&sr.diagnostics).contains(&"M_GO_CLOSURE"),
        "closure mutating outer `x` with inner shadowing `x := 3` must emit M_GO_CLOSURE, got {:?}\nslime:\n{}",
        diag_codes(&sr.diagnostics),
        sr.slime_source
    );
}

#[test]
fn go_empty_variadic_neg_range_and_mixed_spread() {
    let var_src = r#"package main
import "fmt"
func sum(nums ...int) int {
    total := 0
    for _, v := range nums {
        total += v
    }
    return total
}
func main() {
    fmt.Println(sum())
    fmt.Println(sum(10, 20, 12))
}
"#;
    let dir = TempDir::new("go_var_empty");
    let go_file = dir.0.join("main.go");
    fs::write(&go_file, var_src).unwrap();
    let want = run_ok(Command::new("go").args(["run"]).arg(&go_file), "go run variadic");
    let vr = go_tr(var_src);
    assert!(vr.diagnostics.is_empty(), "unexpected go variadic diags: {:?}", vr.diagnostics);
    assert_slime_4engines_eq("go_var_empty", &vr.slime_source, &want);

    let neg_range = r#"package main
import "fmt"
func main() {
    n := -3
    c := 0
    for i := range n {
        c += i + 1
    }
    fmt.Println(c)
}
"#;
    let neg_file = dir.0.join("neg.go");
    fs::write(&neg_file, neg_range).unwrap();
    let neg_want = run_ok(Command::new("go").args(["run"]).arg(&neg_file), "go run neg range");
    let nr = go_tr(neg_range);
    assert!(nr.diagnostics.is_empty(), "unexpected neg range diags: {:?}", nr.diagnostics);
    assert_slime_4engines_eq("go_neg_range", &nr.slime_source, &neg_want);

    let mixed_src = r#"package p
func sum(nums ...int) int { return len(nums) }
func f(s []int) int { return sum(1, s...) }
"#;
    let mr = go_tr(mixed_src);
    assert!(
        diag_codes(&mr.diagnostics).contains(&"M_GO_VARIADIC"),
        "mixed spread must emit M_GO_VARIADIC, got {:?}",
        diag_codes(&mr.diagnostics)
    );
}

#[test]
fn ts_nested_template_quotes_match_node() {
    let tpl_src = r#"
function fmt(flag: boolean, name: string): string {
    return `a=${flag ? "yes" : "no"},b=${`hi_${name}`}`;
}
function main(): void {
    console.log(fmt(true, "z"));
}
"#;
    let dir = TempDir::new("ts_tpl_nested");
    let js_file = dir.0.join("t.mjs");
    fs::write(
        &js_file,
        "function fmt(flag, name) { return `a=${flag ? \"yes\" : \"no\"},b=${`hi_${name}`}`; }\nconsole.log(fmt(true, \"z\"));\n",
    )
    .unwrap();
    let want = run_ok(Command::new("node").arg(&js_file), "node nested tpl");
    let tr = ts_tr(tpl_src);
    assert!(tr.diagnostics.is_empty(), "unexpected ts tpl diags: {:?}", tr.diagnostics);
    assert_slime_4engines_eq("ts_tpl_nested", &tr.slime_source, &want);
}

#[test]
fn ts_transitive_mut_param_passes_slime_check() {
    let mut_src = r#"
function pushOne(xs: number[]): void {
    xs.push(1);
}
function caller(): number {
    const arr: number[] = [];
    pushOne(arr);
    return arr.length;
}
"#;
    let mr = ts_tr(mut_src);
    assert!(mr.diagnostics.is_empty(), "unexpected ts mut diags: {:?}", mr.diagnostics);
    assert_slime_check_ok("ts_transitive_mut", &mr.slime_source);
}

#[test]
fn ts_arrow_return_any_async_and_try_catch_keep_diags() {
    let diag_src = r#"
export const a = async (x: number): Promise<number> => x + 1;
export const b = (x: number): any => x;
export const c = (x: number): number => {
    try { return x; } catch (e) { return 0; }
};
"#;
    let dr = ts_tr(diag_src);
    let codes = diag_codes(&dr.diagnostics);
    assert!(codes.contains(&"M_TS_ASYNC"), "missing M_TS_ASYNC: {codes:?}");
    assert!(codes.contains(&"M_TS_TRY_CATCH"), "missing M_TS_TRY_CATCH: {codes:?}");
    assert!(codes.contains(&"M_TS_ANY"), "missing M_TS_ANY on arrow return type: {codes:?}");
}
