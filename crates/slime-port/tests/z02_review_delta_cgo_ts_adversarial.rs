//! Independent blind adversarial parity tests for Z02 C/Go/TS (`slime-port`).

use slime_port::{port_source, SourceLang};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn slime_bin() -> PathBuf {
    let p = std::env::var("SLIME_BIN").expect("set SLIME_BIN=/path/to/slime");
    let pb = PathBuf::from(p);
    assert!(pb.is_file(), "SLIME_BIN not found: {}", pb.display());
    pb
}

fn run_slime_4engines(slime: &PathBuf, dir: &std::path::Path, src: &str, name: &str) -> Vec<(&'static str, String)> {
    let file = dir.join(format!("{name}.slime"));
    fs::write(&file, src).expect("write slime");
    let mut outputs = Vec::new();
    for backend in ["vm", "jit", "native", "wasm"] {
        let out = if backend == "wasm" {
            let wasm_dir = dir.join(format!("{name}_wasm"));
            let _ = fs::remove_dir_all(&wasm_dir);
            let build = Command::new(slime)
                .args(["build"])
                .arg(&file)
                .args(["--target", "wasm", "-o"])
                .arg(&wasm_dir)
                .output()
                .expect("slime build wasm");
            assert!(
                build.status.success(),
                "[{name}][wasm build] failed:\n{}\nstdout:\n{}\nstderr:\n{}",
                src,
                String::from_utf8_lossy(&build.stdout),
                String::from_utf8_lossy(&build.stderr)
            );
            let wasm_file = wasm_dir.join(format!("{name}.wasm"));
            Command::new("node")
                .arg("-e")
                .arg(
                    "const fs=require('fs');const buf=fs.readFileSync(process.argv[1]);\
                     WebAssembly.instantiate(buf,{}).then(m=>{const r=m.instance.exports.main();if(r!==undefined)console.log(r);});",
                )
                .arg(&wasm_file)
                .output()
                .expect("node wasm")
        } else {
            Command::new(slime)
                .args(["run"])
                .arg(&file)
                .args(["--backend", backend, "--no-record"])
                .output()
                .expect("slime run")
        };
        assert!(
            out.status.success(),
            "[{name}][{backend}] failed (rc={:?}):\n{}\nstdout:\n{}\nstderr:\n{}",
            out.status.code(),
            src,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        outputs.push((backend, String::from_utf8_lossy(&out.stdout).trim().to_owned()));
    }
    outputs
}

fn check_slime_runs(slime: &PathBuf, dir: &std::path::Path, src: &str, name: &str) -> String {
    let file = dir.join(format!("{name}.slime"));
    fs::write(&file, src).expect("write slime");
    let mut first = None;
    for backend in ["vm", "jit", "native"] {
        let out = Command::new(slime)
            .args(["run"])
            .arg(&file)
            .args(["--backend", backend, "--no-record"])
            .output()
            .expect("slime run");
        assert!(
            out.status.success(),
            "[{name}][{backend}] failed (rc={:?}):\n{}\nstdout:\n{}\nstderr:\n{}",
            out.status.code(),
            src,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if let Some(ref f) = first {
            assert_eq!(f, &s, "[{name}] backend {backend} diverged from vm");
        } else {
            first = Some(s);
        }
    }
    first.expect("at least one backend ran")
}

fn tmpdir(tag: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("rev_delta_z02_{tag}"));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir");
    d
}

#[test]
fn c_large_float_to_u64_and_trunc_match_clang() {
    let src = r#"
#include <stdint.h>
#include <math.h>
#include <stdio.h>

uint64_t f_to_u64(double x) {
    return (uint64_t)x;
}

double big_trunc(double x) {
    return trunc(x);
}

int main(void) {
    double v = 5000000000.75;
    printf("%llu %.0f\n", (unsigned long long)f_to_u64(v), big_trunc(v));
    return 0;
}
"#;
    let d = tmpdir("c_big_float");
    let c_file = d.join("ref.c");
    let c_bin = d.join("ref");
    fs::write(&c_file, src).expect("write ref.c");
    assert!(Command::new("clang").args(["-std=c11", "-O2"]).arg(&c_file).args(["-lm", "-o"]).arg(&c_bin).status().expect("clang").success());
    let ref_out = String::from_utf8(Command::new(&c_bin).output().expect("run c_bin").stdout).expect("utf8").trim().to_owned();

    let m = port_source(SourceLang::C, src, "big_float.c", false).expect("port c");
    let slime = slime_bin();
    let driver = format!("{}\n", m.slime_source);
    let got = check_slime_runs(&slime, &d, &driver, "c_big_float");
    assert_eq!(got, ref_out, "C float->u64 / trunc diverged from clang!\nSlime src:\n{}", m.slime_source);
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn c_compound_assign_index_side_effect_single_eval() {
    let src = r#"
#include <stdint.h>
static int32_t g_calls = 0;

int32_t test_single_eval(void) {
    int32_t arr[4] = { 15, 7, 3, 1 };
    int32_t i = 0;
    arr[i++] &= 3;
    return arr[0] * 100 + arr[1] * 10 + i;
}
"#;
    let d = tmpdir("c_compound_se");
    let c_file = d.join("ref.c");
    let c_bin = d.join("ref");
    fs::write(&c_file, format!("{src}\n#include <stdio.h>\nint main(void){{ printf(\"%d\\n\", test_single_eval()); return 0; }}\n")).expect("write ref.c");
    assert!(Command::new("clang").args(["-std=c11", "-O2"]).arg(&c_file).arg("-o").arg(&c_bin).status().expect("clang").success());
    let ref_out = String::from_utf8(Command::new(&c_bin).output().expect("run c_bin").stdout).expect("utf8").trim().to_owned();

    let m = port_source(SourceLang::C, src, "se.c", false).expect("port c");
    let slime = slime_bin();
    let driver = format!("{}\npub fn main() {{ println(test_single_eval()) }}\n", m.slime_source);
    let got = check_slime_runs(&slime, &d, &driver, "c_compound_se");
    assert_eq!(got, ref_out, "C arr[i++] &= 3 double-evaluated LHS!\nSlime src:\n{}", m.slime_source);
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn go_strconv_atoi_overflow_returns_err() {
    let src = r#"
package main

import (
    "fmt"
    "strconv"
)

func parseCheck(s string) int64 {
    v, err := strconv.Atoi(s)
    if err != nil {
        return -1
    }
    return int64(v)
}

func main() {
    fmt.Println(parseCheck("42"), parseCheck("9223372036854775808"), parseCheck("99999999999999999999"), parseCheck("-9223372036854775809"))
}
"#;
    let d = tmpdir("go_atoi_ovf");
    fs::write(d.join("go.mod"), "module example.com/atoi\ngo 1.21\n").expect("write go.mod");
    fs::write(d.join("main.go"), src).expect("write main.go");
    let go_res = Command::new("go").args(["run", "."]).current_dir(&d).output().expect("go run");
    assert!(go_res.status.success(), "go run failed: {}", String::from_utf8_lossy(&go_res.stderr));
    let go_out = String::from_utf8(go_res.stdout).expect("utf8").trim().to_owned();

    let m = port_source(SourceLang::Go, src, "main.go", false).expect("port go");
    let slime = slime_bin();
    // Test emitted `_go_atoi` helper directly for overflow handling AND check full `parseCheck` output.
    let atoi_helper = m.slime_source.split("fn _go_atoi").nth(1).map(|s| format!("fn _go_atoi{s}")).expect("missing _go_atoi helper");
    let direct_driver = format!(
        "{atoi_helper}\npub fn main() {{\n  match _go_atoi(\"9223372036854775808\") {{ Ok(v) => assert false, \"atoi silently wrapped: {{v}}\", Err(_) => {{}} }}\n  match _go_atoi(\"-9223372036854775809\") {{ Ok(v) => assert false, \"atoi neg wrapped: {{v}}\", Err(_) => {{}} }}\n}}\n"
    );
    let _ = check_slime_runs(&slime, &d, &direct_driver, "go_atoi_helper");
    let got = check_slime_runs(&slime, &d, &m.slime_source, "go_atoi_ovf");
    assert_eq!(got, go_out, "Go strconv.Atoi failed or wrapped on overflow!\nSlime src:\n{}", m.slime_source);
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn go_large_float_to_int64_and_math_trunc_match_go() {
    let src = r#"
package main

import (
    "fmt"
    "math"
)

func main() {
    var v float64 = 5000000000.75
    // Compare numeric values directly; Go fmt.Println uses %g ("5e+09") while Slime prints decimal.
    fmt.Println(int64(v), int64(math.Trunc(v)))
}
"#;
    let d = tmpdir("go_big_float");
    fs::write(d.join("go.mod"), "module example.com/bigf\ngo 1.21\n").expect("write go.mod");
    fs::write(d.join("main.go"), src).expect("write main.go");
    let go_res = Command::new("go").args(["run", "."]).current_dir(&d).output().expect("go run");
    assert!(go_res.status.success(), "go run failed: {}", String::from_utf8_lossy(&go_res.stderr));
    let go_out = String::from_utf8(go_res.stdout).expect("utf8").trim().to_owned();

    let m = port_source(SourceLang::Go, src, "main.go", false).expect("port go");
    let slime = slime_bin();
    let got = check_slime_runs(&slime, &d, &m.slime_source, "go_big_float");
    assert_eq!(got, go_out, "Go int64(float64)/math.Trunc diverged!\nSlime src:\n{}", m.slime_source);
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn go_three_index_slice_and_local_const_block_match_go() {
    let src = r#"
package main

import "fmt"

func sliceTest() int64 {
    const (
        a = 2
        b = 5
    )
    xs := []int64{10, 20, 30, 40, 50, 60}
    sub := xs[:a:a]
    sub = append(sub, 999)
    return xs[2] + sub[2] + b
}

func main() {
    fmt.Println(sliceTest())
}
"#;
    let d = tmpdir("go_slice3");
    fs::write(d.join("go.mod"), "module example.com/slice3\ngo 1.21\n").expect("write go.mod");
    fs::write(d.join("main.go"), src).expect("write main.go");
    let go_res = Command::new("go").args(["run", "."]).current_dir(&d).output().expect("go run");
    assert!(go_res.status.success(), "go run failed: {}", String::from_utf8_lossy(&go_res.stderr));
    let go_out = String::from_utf8(go_res.stdout).expect("utf8").trim().to_owned();

    let m = port_source(SourceLang::Go, src, "main.go", false).expect("port go");
    let slime = slime_bin();
    let got = check_slime_runs(&slime, &d, &m.slime_source, "go_slice3");
    assert_eq!(got, go_out, "Go 3-index slice + local const diverged!\nSlime src:\n{}", m.slime_source);
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn ts_unsigned_shift_large_u32_and_math_trunc_match_node() {
    let src = r#"
export function ushrLarge(a: number, b: number): number {
    return a >>> b;
}
export function bigTrunc(a: number): number {
    return Math.trunc(a);
}
console.log(ushrLarge(3000000000, 1), ushrLarge(-1, 0), bigTrunc(5000000000.75));
"#;
    let d = tmpdir("ts_ushr");
    let ts_file = d.join("ref.ts");
    fs::write(&ts_file, src).expect("write ref.ts");
    let node_out = String::from_utf8(Command::new("node").arg(&ts_file).output().expect("node").stdout).expect("utf8").trim().to_owned();

    let m = port_source(SourceLang::TypeScript, src, "ushr.ts", false).expect("port ts");
    let slime = slime_bin();
    let driver = format!("{}\npub fn main() {{ println(ushrLarge(3000000000.0, 1.0)); println(ushrLarge(-1.0, 0.0)); println(bigTrunc(5000000000.75)) }}\n",
        m.slime_source.lines().filter(|l| !l.contains("print(")).collect::<Vec<_>>().join("\n"));
    let got = check_slime_runs(&slime, &d, &driver, "ts_ushr");
    let expected = node_out.replace(' ', "\n");
    assert_eq!(got, expected, "TS >>> / Math.trunc diverged from Node!\nSlime src:\n{}", m.slime_source);
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn ts_super_ctor_expr_arg_matches_node() {
    let src = r#"
class Base {
    val: number;
    constructor(x: number) {
        this.val = x * 2;
    }
}
class Child extends Base {
    extra: number;
    constructor(n: number) {
        super(n + 3);
        this.extra = n;
    }
    total(): number {
        return this.val + this.extra;
    }
}
const c = new Child(5);
console.log(c.total());
"#;
    let d = tmpdir("ts_super");
    let ts_file = d.join("ref.ts");
    fs::write(&ts_file, src).expect("write ref.ts");
    let node_out = String::from_utf8(Command::new("node").arg(&ts_file).output().expect("node").stdout).expect("utf8").trim().to_owned();

    let m = port_source(SourceLang::TypeScript, src, "super.ts", false).expect("port ts");
    let slime = slime_bin();
    let driver = format!("{}\npub fn main() {{ let c = Child.new(5.0); println(c.total()) }}\n",
        m.slime_source.lines().filter(|l| !l.starts_with("const c") && !l.starts_with("let c =") && !l.starts_with("println")).collect::<Vec<_>>().join("\n"));
    let got = check_slime_runs(&slime, &d, &driver, "ts_super");
    assert_eq!(got, node_out, "TS super(n + 3) constructor lowering diverged from Node!\nSlime src:\n{}", m.slime_source);
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn ts_switch_fallthrough_non_empty_matches_node_or_flags_diag() {
    let src = r#"
export function fall(n: number): number {
    let acc: number = 0;
    switch (n) {
        case 1:
            acc += 10;
        case 2:
            acc += 20;
            break;
        default:
            acc = 99;
    }
    return acc;
}
console.log(fall(1), fall(2), fall(3));
"#;
    let d = tmpdir("ts_fall");
    let ts_file = d.join("ref.ts");
    fs::write(&ts_file, src).expect("write ref.ts");
    let node_out = String::from_utf8(Command::new("node").arg(&ts_file).output().expect("node").stdout).expect("utf8").trim().to_owned();

    let m = port_source(SourceLang::TypeScript, src, "fall.ts", false).expect("port ts");
    // Either emit a manual diagnostic OR match Node's exact runtime output (never silently wrong!).
    if m.diagnostics.is_empty() {
        let slime = slime_bin();
        let driver = format!("{}\npub fn main() {{ println(fall(1.0)); println(fall(2.0)); println(fall(3.0)) }}\n",
            m.slime_source.lines().filter(|l| !l.contains("print(")).collect::<Vec<_>>().join("\n"));
        let got = check_slime_runs(&slime, &d, &driver, "ts_fall");
        assert_eq!(got, node_out.replace(' ', "\n"), "TS non-empty switch fallthrough silently miscompiled!\nSlime src:\n{}", m.slime_source);
    }
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn c_go_ts_clean_controls_4engine_parity() {
    // Also verify a clean adversarial control runs across VM/JIT/Native/Wasm32.
    let c_src = r#"
#include <stdint.h>
#include <string.h>
#include <ctype.h>
int32_t check_ctrl(const char *s) {
    return (int32_t)strlen(s) + isdigit((int32_t)s[0]) + (strncmp(s, "9ab", 2) == 0 ? 10 : 0);
}
"#;
    let d = tmpdir("ctrl4");
    let m = port_source(SourceLang::C, c_src, "ctrl.c", false).expect("port c");
    let slime = slime_bin();
    let driver = format!("{}\npub fn main() -> i32 {{ let v = check_ctrl(\"9az\"); assert v == 14i32; v }}\n", m.slime_source);
    let outs = run_slime_4engines(&slime, &d, &driver, "ctrl4");
    let wasm_out = outs.iter().find(|(b, _)| *b == "wasm").expect("wasm output present").1.as_str();
    assert_eq!(wasm_out, "14", "wasm output mismatch: {outs:?}");
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn c_2d_compound_assign_index_single_eval() {
    let src = r#"
#include <stdint.h>
#include <stdio.h>
int main(void) {
    int32_t m[2][2] = {{15, 7}, {11, 5}};
    int32_t i = 0;
    int32_t j = 0;
    m[i++][j++] &= 3;
    printf("%d %d %d %d\n", m[0][0], m[0][1], i, j);
    return 0;
}
"#;
    let d = tmpdir("c_2d_se");
    let c_file = d.join("ref.c");
    let c_bin = d.join("ref");
    fs::write(&c_file, src).expect("write ref.c");
    assert!(Command::new("clang").args(["-std=c11", "-O2"]).arg(&c_file).arg("-o").arg(&c_bin).status().expect("clang").success());
    let ref_out = String::from_utf8(Command::new(&c_bin).output().expect("run c_bin").stdout).expect("utf8").trim().to_owned();

    let m = port_source(SourceLang::C, src, "se2d.c", false).expect("port c");
    if m.diagnostics.is_empty() {
        let slime = slime_bin();
        let got = check_slime_runs(&slime, &d, &m.slime_source, "c_2d_se");
        assert_eq!(got, ref_out, "C m[i++][j++] &= 3 double-evaluated base index!\nSlime src:\n{}", m.slime_source);
    }
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn ts_super_ctor_shadowing_inside_base_matches_node() {
    let src = r#"
class Base {
    val: number;
    constructor(x: number) {
        let z: number = 0;
        {
            const x: number = 100;
            z = x;
        }
        this.val = x + z;
    }
}
class Child extends Base {
    constructor(n: number) {
        super(n + 3);
    }
    get(): number {
        return this.val;
    }
}
const c = new Child(5);
console.log(c.get());
"#;
    let d = tmpdir("ts_super_shadow");
    let ts_file = d.join("ref.ts");
    fs::write(&ts_file, src).expect("write ref.ts");
    let node_out = String::from_utf8(Command::new("node").arg(&ts_file).output().expect("node").stdout).expect("utf8").trim().to_owned();

    let m = port_source(SourceLang::TypeScript, src, "super_shadow.ts", false).expect("port ts");
    let slime = slime_bin();
    let driver = format!(
        "{}\npub fn main() {{ let c = Child.new(5.0); println(c.get()) }}\n",
        m.slime_source.lines().filter(|l| !l.starts_with("const c") && !l.starts_with("let c =") && !l.starts_with("println")).collect::<Vec<_>>().join("\n")
    );
    let got = check_slime_runs(&slime, &d, &driver, "ts_super_shadow");
    assert_eq!(got, node_out, "TS super() param substitution clobbered inner shadowed local!\nSlime src:\n{}", m.slime_source);
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn ts_super_ctor_template_literal_in_base_matches_node_or_flags_diag() {
    let src = r#"
class Base {
    msg: string;
    constructor(name: string) {
        this.msg = `hi ${name}`;
    }
}
class Child extends Base {
    constructor(who: string) {
        super(who + "!");
    }
    get(): string {
        return this.msg;
    }
}
const c = new Child("slime");
console.log(c.get());
"#;
    let d = tmpdir("ts_super_tpl");
    let ts_file = d.join("ref.ts");
    fs::write(&ts_file, src).expect("write ref.ts");
    let node_out = String::from_utf8(Command::new("node").arg(&ts_file).output().expect("node").stdout).expect("utf8").trim().to_owned();

    let m = port_source(SourceLang::TypeScript, src, "super_tpl.ts", false).expect("port ts");
    if m.diagnostics.is_empty() {
        let slime = slime_bin();
        let driver = format!(
            "{}\npub fn main() {{ let c = Child.new(\"slime\"); println(c.get()) }}\n",
            m.slime_source.lines().filter(|l| !l.starts_with("const c") && !l.starts_with("let c =") && !l.starts_with("println")).collect::<Vec<_>>().join("\n")
        );
        let got = check_slime_runs(&slime, &d, &driver, "ts_super_tpl");
        assert_eq!(got, node_out, "TS super() template literal substitution failed!\nSlime src:\n{}", m.slime_source);
    }
    let _ = fs::remove_dir_all(&d);
}
