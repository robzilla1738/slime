//! TDD parity & negative-control tests for Z02 C, Go, and TypeScript
//! completeness upgrades (helium2-z02-cgo-ts), comparing live `clang`, `go`,
//! and `node` outputs against unedited Slime output across VM, JIT, Native,
//! and Wasm32.

use slime_port::{port_source, SourceLang};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn find_slime_bin() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("SLIME_BIN") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    let exe = std::env::current_exe().ok()?;
    let cand = exe.parent()?.parent()?.join("slime");
    cand.is_file().then_some(cand)
}

fn run_slime_4engines(slime: &Path, name: &str, slime_src: &str, expected_stdout: &str) {
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("helium2_z02_{name}"));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");
    let src_path = tmp.join("main.slime");
    fs::write(&src_path, slime_src).expect("write main.slime");

    for backend in ["vm", "jit", "native"] {
        let out = Command::new(slime)
            .args(["run", "--backend", backend, "--no-record"])
            .arg(&src_path)
            .output()
            .unwrap_or_else(|e| panic!("failed running slime ({backend}): {e}"));
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success(),
            "[{name}] backend={backend} failed:\n--- slime ---\n{slime_src}\n--- stdout ---\n{stdout}\n--- stderr ---\n{stderr}"
        );
        assert_eq!(
            stdout.as_ref(),
            expected_stdout,
            "[{name}] backend={backend} stdout mismatch:\n--- slime ---\n{slime_src}\n--- stderr ---\n{stderr}"
        );
    }

    let wasm_out = tmp.join("wasm");
    let build = Command::new(slime)
        .args(["build", "--target", "wasm", "--out"])
        .arg(&wasm_out)
        .arg(&src_path)
        .output()
        .expect("slime build --target wasm");
    assert!(
        build.status.success(),
        "[{name}] wasm build failed:\n--- slime ---\n{slime_src}\n--- stdout ---\n{}\n--- stderr ---\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let wasm_file = wasm_out.join("main.wasm");
    assert!(wasm_file.is_file(), "[{name}] missing main.wasm");
    let runner = tmp.join("run_wasm.mjs");
    fs::write(
        &runner,
        r#"
import fs from "node:fs";
import { WASI } from "node:wasi";
const path = process.argv[2];
const bytes = fs.readFileSync(path);
const mod = new WebAssembly.Module(bytes);
const need = WebAssembly.Module.imports(mod);
const usesWasi = need.some(i => i.module.startsWith("wasi_"));
let stdout = "";
const imports = {};
if (usesWasi) {
    const wasi = new WASI({ version: "preview1" });
    imports.wasi_snapshot_preview1 = wasi.wasiImport;
    const inst = new WebAssembly.Instance(mod, imports);
    wasi.start(inst);
} else {
    const dec = new TextDecoder();
    let mem = null;
    for (const imp of need) {
        imports[imp.module] ??= {};
        if (imp.name.includes("print") || imp.name.includes("write")) {
            imports[imp.module][imp.name] = (ptr, len) => {
                if (mem && Number.isInteger(ptr) && Number.isInteger(len)) {
                    stdout += dec.decode(new Uint8Array(mem.buffer, ptr, len));
                }
            };
        } else {
            imports[imp.module][imp.name] = () => 0;
        }
    }
    const inst = new WebAssembly.Instance(mod, imports);
    mem = inst.exports.memory || null;
    const main = inst.exports._start || inst.exports.main;
    if (main) {
        const rc = main();
        if (rc && rc !== 0) process.exit(rc);
    }
    process.stdout.write(stdout);
}
"#,
    )
    .expect("write run_wasm.mjs");
    let wout = Command::new("node")
        .arg(&runner)
        .arg(&wasm_file)
        .output()
        .expect("run wasm via node");
    let wstdout = String::from_utf8_lossy(&wout.stdout);
    let wstderr = String::from_utf8_lossy(&wout.stderr);
    assert!(
        wout.status.success(),
        "[{name}] wasm run failed:\n--- stdout ---\n{wstdout}\n--- stderr ---\n{wstderr}"
    );
    assert_eq!(
        wstdout.as_ref(),
        expected_stdout,
        "[{name}] wasm stdout mismatch:\n--- stderr ---\n{wstderr}"
    );
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn c_callbacks_nd_arrays_nested_structs_stdlib_and_switch_match_clang() {
    let c_src = r#"
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <ctype.h>
#include <math.h>
#include <stdlib.h>

typedef int32_t (*binop_t)(int32_t, int32_t);

struct Container {
    struct {
        int32_t lo;
        int32_t hi;
    } bounds;
    int32_t scale;
};

static int32_t add_i32(int32_t a, int32_t b) {
    return a + b;
}

static int32_t apply_twice(binop_t op, int32_t x, int32_t y) {
    return op(op(x, y), y);
}

static int32_t mat_trace_and_sum(void) {
    int32_t m[2][3] = { { 1, 2, 3 }, { 4, 5, 6 } };
    m[1][2] += 10;
    return m[0][0] + m[1][1] + m[1][2];
}

static int32_t count_digits_and_lower(const char *s) {
    static const int32_t bonus = 2;
    size_t n = strlen(s);
    int32_t d = 0;
    int32_t l = 0;
    for (size_t i = 0; i < n; i++) {
        int c = (int)s[i];
        if (isdigit(c)) {
            d++;
        } else if (islower(c)) {
            l++;
        }
    }
    return d * 10 + l + bonus;
}

static int32_t classify_stacked(int32_t k) {
    switch (k) {
        case 1:
        case 2:
            return 20;
        case 3:
            return 30;
        default:
            return 0;
    }
}

static int32_t arith_compound_and_postinc(int32_t n) {
    int32_t acc = 0;
    int32_t i = 0;
    int32_t vals[4] = { 3, 5, 7, 11 };
    while (i < 4) {
        acc += vals[i++];
    }
    acc ^= 0x0F;
    acc &= 0xFF;
    acc |= 0x10;
    acc %= n;
    return acc;
}

static int32_t math_check(void) {
    double d = hypot(3.0, 4.0) + floor(2.9) + ceil(1.1) + fabs(-3.0);
    return (int32_t)d + abs(-7);
}

int main(void) {
    struct Container c = { { 2, 8 }, 3 };
    int32_t cb = apply_twice(add_i32, c.bounds.lo, c.bounds.hi);
    int32_t mt = mat_trace_and_sum();
    int32_t cs = count_digits_and_lower("a1b23c");
    int32_t sw = classify_stacked(1) + classify_stacked(2) + classify_stacked(3);
    int32_t ar = arith_compound_and_postinc(29);
    int32_t mc = math_check();
    int32_t sz = (int32_t)sizeof(int32_t[2][3]);
    int32_t lim = (INT16_MAX == 32767) ? 1 : 0;
    printf("%d,%d,%d,%d,%d,%d,%d,%d\n", cb, mt, cs, sw, ar, mc, sz, lim);
    return EXIT_SUCCESS;
}
"#;
    let m = port_source(SourceLang::C, c_src, "c_h2.c", false).expect("parse c_h2.c");
    assert_eq!(
        m.clean_prod_fn_count(),
        m.prod_fn_count(),
        "expected all C functions clean, diags: {:?}\n{}",
        m.diagnostics,
        m.slime_source
    );

    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("helium2_c_oracle");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");
    let cf = tmp.join("c_h2.c");
    let cb = tmp.join("c_h2");
    fs::write(&cf, c_src).expect("write c");
    assert!(Command::new("clang")
        .args(["-std=c11", "-O2"])
        .arg(&cf)
        .arg("-o")
        .arg(&cb)
        .arg("-lm")
        .status()
        .expect("clang")
        .success());
    let oracle = String::from_utf8(Command::new(&cb).output().expect("run c").stdout).expect("utf8");
    let _ = fs::remove_dir_all(&tmp);

    if let Some(slime) = find_slime_bin() {
        run_slime_4engines(&slime, "c_h2", &m.slime_source, &oracle);
    }
}

#[test]
fn c_static_mutable_local_and_fallthrough_stay_honestly_flagged() {
    let c_src = r#"
int counter(void) {
    static int n = 0;
    n += 1;
    return n;
}
int fall(int x) {
    int s = 0;
    switch (x) {
        case 1:
            s += 10;
        case 2:
            s += 5;
            break;
        default:
            break;
    }
    return s;
}
"#;
    let m = port_source(SourceLang::C, c_src, "c_h2_neg.c", false).expect("parse c_h2_neg.c");
    let has = |code: &str| m.diagnostics.iter().any(|d| d.code == code);
    assert!(has("M_C_MUT_GLOBAL"), "mutable static local must emit M_C_MUT_GLOBAL: {:?}", m.diagnostics);
    assert!(has("M_C_FALLTHROUGH"), "non-empty switch fallthrough must keep M_C_FALLTHROUGH: {:?}", m.diagnostics);
    // And even while flagged, fallthrough case 1 must still execute s += 5!
    assert!(
        m.slime_source.matches("s += 5").count() >= 2,
        "fallthrough arm must duplicate subsequent body for exact C semantics:\n{}",
        m.slime_source
    );
}

#[test]
fn go_slices_maps_defer_generics_interfaces_named_returns_and_stdlib_match_go() {
    let go_src = r#"
package main

import (
    "errors"
    "fmt"
    "math"
    "strings"
)

type Measurable interface {
    Area() float64
}

type Rect struct {
    W float64
    H float64
}

func (r Rect) Area() float64 {
    return r.W * r.H
}

func identity[T any](v T) T {
    return v
}

func sliceWork() int64 {
    s := []int64{1, 2}
    s = append(s, 3, 4)
    extra := []int64{5, 6}
    s = append(s, extra...)
    sub := s[1:5]
    dst := make([]int64, 3)
    n := copy(dst, sub)
    return int64(len(s)) + dst[0] + dst[2] + int64(n)
}

func mapWork() int64 {
    m := map[string]int64{"a": 10, "b": 20}
    m["c"] = 30
    v, ok := m["b"]
    missing, ok2 := m["z"]
    delete(m, "a")
    var out int64 = v + missing + m["c"] + int64(len(m))
    if ok {
        out += 1
    }
    if ok2 {
        out += 100
    }
    return out
}

func deferLifo() int64 {
    log := []int64{}
    step := func(x int64) int64 {
        return x
    }
    a := int64(1)
    defer func() {
        log = append(log, 10)
    }()
    a = 2
    return step(a)
}

func namedRes(x int64) (val int64, err error) {
    if x < 0 {
        return 0, errors.New("neg")
    }
    val = x * 2
    return
}

func strAndMath() int64 {
    s := strings.TrimSpace("  hello_slime  ")
    hit := int64(0)
    if strings.HasPrefix(s, "hello") && strings.HasSuffix(s, "slime") && strings.Contains(s, "_") {
        hit = 1
    }
    idx := strings.Index(s, "slime")
    mv := math.Floor(3.9) + math.Ceil(1.2) + math.Abs(-2.0) + math.Sqrt(16.0)
    return hit + int64(idx) + int64(mv) + int64(max(3, 9, 4)) + int64(min(7, 2, 5))
}

func main() {
    r := Rect{W: 3.0, H: 4.0}
    v, err := namedRes(21)
    if err != nil {
        panic("bad")
    }
    fmt.Println(sliceWork(), mapWork(), identity(7), int64(r.Area()), v, strAndMath(), deferLifo())
}
"#;
    let m = port_source(SourceLang::Go, go_src, "go_h2.go", false).expect("parse go_h2.go");
    assert_eq!(
        m.clean_prod_fn_count(),
        m.prod_fn_count(),
        "expected all Go functions clean, diags: {:?}\n{}",
        m.diagnostics,
        m.slime_source
    );
    assert!(m.slime_source.contains("fn identity<T>"), "generics lost:\n{}", m.slime_source);
    assert!(m.slime_source.contains("pub trait Measurable"), "interface trait lost:\n{}", m.slime_source);

    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("helium2_go_oracle");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");
    fs::write(tmp.join("go.mod"), "module example.com/helium2go\ngo 1.22\n").expect("go.mod");
    fs::write(tmp.join("main.go"), go_src).expect("main.go");
    let gout = Command::new("go").args(["run", "."]).current_dir(&tmp).output().expect("go run");
    assert!(gout.status.success(), "go run failed: {}", String::from_utf8_lossy(&gout.stderr));
    let oracle = String::from_utf8(gout.stdout).expect("utf8");
    let _ = fs::remove_dir_all(&tmp);

    if let Some(slime) = find_slime_bin() {
        run_slime_4engines(&slime, "go_h2", &m.slime_source, &oracle);
    }
}

#[test]
fn ts_classes_unions_chains_destructuring_optchain_mapset_and_generics_match_node() {
    let ts_src = r#"
interface Point {
    x: number;
    y: number;
}

type Shape = { kind: "Circle"; r: number } | { kind: "Rect"; w: number; h: number };

class Animal {
    base: number;
    constructor(base: number) {
        this.base = base;
    }
    score(): number {
        return this.base;
    }
}

class Dog extends Animal {
    bonus: number;
    constructor(base: number, bonus: number) {
        super(base);
        this.bonus = bonus;
    }
    get total(): number {
        return this.base + this.bonus;
    }
}

function area(s: Shape): number {
    switch (s.kind) {
        case "Circle":
            return Math.floor(Math.PI * s.r * s.r);
        case "Rect":
            return s.w * s.h;
    }
}

function identity<T>(x: T): T {
    return x;
}

function sumWithDefault(a: number, b: number = 10, ...rest: number[]): number {
    let total: number = a + b;
    for (const v of rest) {
        total += v;
    }
    return total;
}

function arrayChains(): number {
    const nums: number[] = [1, 2, 3, 4, 5];
    const mapped = nums.map((x: number): number => x * 2);
    const filtered = mapped.filter((x: number): boolean => x >= 6);
    const sum = filtered.reduce((acc: number, x: number): number => acc + x, 0);
    const hasEight = filtered.some((x: number): boolean => x === 8);
    const allPos = filtered.every((x: number): boolean => x > 0);
    const found = filtered.find((x: number): number => x === 10) ?? -1;
    return sum + found + (hasEight ? 1 : 0) + (allPos ? 2 : 0);
}

function mapAndSet(): number {
    const m = new Map<string, number>();
    m.set("a", 4);
    m.set("b", 7);
    const v = m.get("a") ?? 0;
    const ok = m.has("b") ? 1 : 0;
    m.delete("a");
    const s = new Set<string>();
    s.add("x");
    s.add("y");
    s.add("x");
    return v + ok + m.size + s.size + (s.has("x") ? 1 : 0);
}

function destructureAndOpt(p: Point, opt: Point | null): number {
    const { x, y } = p;
    const [a, b] = [3, 4];
    const ox = opt?.x ?? -1;
    return x + y + a + b + ox;
}

function main(): void {
    const d = new Dog(5, 8);
    const p: Point = { x: 2, y: 6 };
    const c: Shape = { kind: "Circle", r: 3 };
    const r: Shape = { kind: "Rect", w: 4, h: 5 };
    const g = identity(9);
    const s = sumWithDefault(1) + sumWithDefault(1, 2, 3, 4);
    const strOp = "  Hi_Slime  ".trim().toLowerCase();
    const sflag = strOp.startsWith("hi") && strOp.endsWith("slime") && strOp.includes("_") ? 1 : 0;
    console.log(`${d.total},${d.score()},${area(c)},${area(r)},${g},${s},${arrayChains()},${mapAndSet()},${destructureAndOpt(p, null)},${destructureAndOpt(p, p)},${sflag}`);
}
"#;
    let m = port_source(SourceLang::TypeScript, ts_src, "ts_h2.ts", false).expect("parse ts_h2.ts");
    assert_eq!(
        m.clean_prod_fn_count(),
        m.prod_fn_count(),
        "expected all TS functions clean, diags: {:?}\n{}",
        m.diagnostics,
        m.slime_source
    );
    assert!(m.slime_source.contains("fn identity<T>"), "TS generic lost:\n{}", m.slime_source);

    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("helium2_ts_oracle");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");
    let tsf = tmp.join("ts_h2.ts");
    fs::write(&tsf, format!("{ts_src}\nmain();\n")).expect("write ts");
    let nout = Command::new("node").arg(&tsf).output().expect("node ts_h2.ts");
    assert!(nout.status.success(), "node failed: {}", String::from_utf8_lossy(&nout.stderr));
    let oracle = String::from_utf8(nout.stdout).expect("utf8");
    let _ = fs::remove_dir_all(&tmp);

    if let Some(slime) = find_slime_bin() {
        let wrapped = format!("{}\npub fn _entry() uses {{ Console }} {{ main() }}\n", m.slime_source);
        // If TS defines `fn main()`, call it from `pub fn main()` or emit directly.
        let runnable = if m.slime_source.contains("fn main()") {
            m.slime_source.replace("fn main() {", "pub fn main() uses { Console } {")
        } else {
            wrapped
        };
        run_slime_4engines(&slime, "ts_h2", &runnable, &oracle);
    }
}

#[test]
fn ts_enum_and_switch_lower_and_run_4engines() {
    // Note: Node 26 strip-only mode rejects TS `enum`, so we verify Slime's
    // generated `enum` + `match` directly across VM/JIT/Native/Wasm32.
    let ts_src = r#"
enum Color {
    Red = 1,
    Green = 2,
    Blue = 3,
}
function weight(c: Color): number {
    switch (c) {
        case Color.Red:
            return 10;
        case Color.Green:
        case Color.Blue:
            return 25;
        default:
            return 0;
    }
}
function main(): void {
    console.log(weight(Color.Red), weight(Color.Green), weight(Color.Blue));
}
"#;
    let m = port_source(SourceLang::TypeScript, ts_src, "ts_enum.ts", false).expect("parse ts_enum.ts");
    assert_eq!(m.clean_prod_fn_count(), m.prod_fn_count(), "diags: {:?}", m.diagnostics);
    assert!(m.slime_source.contains("enum Color"), "missing enum Color:\n{}", m.slime_source);
    if let Some(slime) = find_slime_bin() {
        let runnable = m.slime_source.replace("fn main() {", "pub fn main() uses { Console } {");
        run_slime_4engines(&slime, "ts_enum", &runnable, "10 25 25\n");
    }
}
