//! End-to-end TDD parity and negative-control tests for C, Go, and TypeScript
//! migration improvements (helium-z02-cgo), comparing live `clang`, `go run`, and
//! `node` outputs against translated Slime across VM, JIT, native, and Wasm.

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

fn run_slime_all_backends(slime: &Path, name: &str, slime_src: &str, expected_stdout: &str) {
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("helium_z02_{name}"));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");
    let src_path = tmp.join("main.slime");
    fs::write(&src_path, slime_src).expect("write main.slime");

    // 1. VM, JIT, native via `slime run --backend ...`
    for backend in ["vm", "jit", "native"] {
        let out = Command::new(slime)
            .args(["run", "--backend", backend, "--no-record"])
            .arg(&src_path)
            .output()
            .unwrap_or_else(|e| panic!("failed to run slime ({backend}): {e}"));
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

    // 2. Wasm via `slime build --target wasm` + Node WebAssembly runner (when no stdout is required or with stdout capture)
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
    // Run the wasm module under Node with WASI fd_write stdout capture (or empty imports for pure exit-0).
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
fn c_typedef_ptr_sizeof_exprs_borrows_printf_and_puts_match_clang() {
    let c_src = r#"
#include <stdint.h>
#include <stddef.h>
#include <stdio.h>

typedef char *my_cstr;

enum Flags {
    FLAG_NONE = 0,
    FLAG_READ = 1 << 1,
    FLAG_ALL = FLAG_READ | (1 << 3),
};

struct Inner {
    uint32_t x;
    uint8_t tag;
};

struct Outer {
    struct Inner inner;
    uint8_t buf[5];
};

static void bump_inner(struct Inner *in, uint32_t delta) {
    in->x += delta;
}

static size_t param_decay(int arr[10]) {
    return sizeof(arr);
}

static size_t sizes_total(const struct Outer *o) {
    struct Outer local = (struct Outer){ .inner = { 1u, 2 }, .buf = { 0 } };
    int arr[4] = { 10, 20, 30, 40 };
    return sizeof(*o)
        + sizeof(o->buf)
        + sizeof(local.inner.x)
        + sizeof(arr) / sizeof(arr[0])
        + sizeof("hello")
        + sizeof('a')
        + param_decay(arr);
}

int main(void) {
    struct Outer out = { { 10u, 7 }, { 1, 2, 3, 4, 5 } };
    bump_inner(&out.inner, (uint32_t)FLAG_ALL);
    uint32_t v = (&out.inner)->x;
    size_t sz = sizes_total(&out);
    printf("v=%u sz=%zu h=%02x %04X %lld %lu %i\n",
        v, sz, 10u, 0x2aAu, -42LL, 99UL, -7);
    puts("done");
    return 0;
}
"#;
    let m = port_source(SourceLang::C, c_src, "c_adv.c", false).expect("parse c_adv.c");
    assert_eq!(
        m.clean_prod_fn_count(),
        m.prod_fn_count(),
        "expected all C functions clean, got diags: {:?}\n{}",
        m.diagnostics,
        m.slime_source
    );

    // Live clang oracle
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("helium_c_oracle");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");
    let c_file = tmp.join("c_adv.c");
    let c_bin = tmp.join("c_adv");
    fs::write(&c_file, c_src).expect("write c_adv.c");
    assert!(Command::new("clang")
        .args(["-std=c11", "-O2", "-Wno-sizeof-array-argument"])
        .arg(&c_file)
        .arg("-o")
        .arg(&c_bin)
        .status()
        .expect("clang")
        .success());
    let cout = Command::new(&c_bin).output().expect("run c_adv");
    assert!(cout.status.success());
    let oracle = String::from_utf8(cout.stdout).expect("utf8");
    let _ = fs::remove_dir_all(&tmp);

    if let Some(slime) = find_slime_bin() {
        run_slime_all_backends(&slime, "c_adv", &m.slime_source, &oracle);
    }
}

#[test]
fn c_negative_controls_stay_honestly_flagged() {
    let c_src = r#"
#include <stdio.h>
#include <stddef.h>

struct Inner { int x; };
struct Pair { struct Inner a; struct Inner b; };
union U { int i; float f; };

void alias(struct Inner *p, const struct Inner *q) {
    p->x += q->x;
}

size_t bad_sizes(void *vp) {
    return sizeof(*vp) + sizeof(union U);
}

void bad_calls(struct Pair *p, const char *fmt) {
    alias(&p->a, &p->a);
    int n = 0;
    printf(fmt, n);
    printf("%p\n", (void *)p);
    printf("%n", &n);
    int written = printf("hi\n");
    (void)written;
}
"#;
    let m = port_source(SourceLang::C, c_src, "c_neg.c", false).expect("parse c_neg.c");
    let has = |code: &str| m.diagnostics.iter().any(|d| d.code == code);
    assert!(has("M_C_SIZEOF"), "expected M_C_SIZEOF: {:?}", m.diagnostics);
    assert!(has("M_C_UNION"), "expected M_C_UNION: {:?}", m.diagnostics);
    assert!(has("M_C_ALIAS"), "expected M_C_ALIAS: {:?}", m.diagnostics);
    assert!(has("M_C_PRINTF"), "expected M_C_PRINTF: {:?}", m.diagnostics);
    assert_eq!(
        m.diagnostics.iter().filter(|d| d.code == "M_C_PRINTF").count(),
        4,
        "all 4 unsafe/expr printf calls must stay flagged: {:?}",
        m.diagnostics
    );
}

#[test]
fn go_closures_variadics_maps_range_int_and_embeds_match_go() {
    let go_src = r#"
package main

import "fmt"

type Base struct {
    id int64
}

type Node struct {
    *Base
    label string
}

const (
    _ = iota
    KindOne
    KindTwo
)

func sumAll(base int64, vals ...int64) int64 {
    acc := base
    for _, v := range vals {
        acc += v
    }
    return acc
}

func runCalc(n int64) int64 {
    bias := int64(5)
    addBias := func(x int64) int64 {
        return x + bias
    }
    mul := (func(a int64, b int64) int64 {
        return a * b
    })(6, 7)
    xs := []int64{1, 2, 3}
    m := map[string]int64{"k": 9}
    total := int64(0)
    for i := range n {
        total += i
    }
    return addBias(mul) + sumAll(10) + sumAll(10, 1, 2, 3) + sumAll(10, xs...) + m["k"] + total + KindTwo
}

func main() {
    fmt.Println(runCalc(5))
}
"#;
    let m = port_source(SourceLang::Go, go_src, "main.go", false).expect("parse main.go");
    assert!(
        !m.diagnostics.iter().any(|d| d.code == "M_GO_CLOSURE"),
        "pure typed closures should lower cleanly without M_GO_CLOSURE: {:?}\n{}",
        m.diagnostics,
        m.slime_source
    );
    assert!(
        !m.diagnostics.iter().any(|d| d.code == "M_GO_VARIADIC"),
        "concrete typed variadic should lower cleanly without M_GO_VARIADIC: {:?}\n{}",
        m.diagnostics,
        m.slime_source
    );
    assert!(
        !m.slime_source.contains("fn(x:"),
        "Go closure must emit Slime `|...|` syntax, not `fn(...)`:\n{}",
        m.slime_source
    );
    assert!(
        !m.slime_source.contains("pub const _:") && !m.slime_source.contains("pub const _ "),
        "blank iota const must not be emitted:\n{}",
        m.slime_source
    );

    // Live go run oracle
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("helium_go_oracle");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");
    fs::write(tmp.join("go.mod"), "module example.com/heliumgo\ngo 1.22\n").expect("go.mod");
    fs::write(tmp.join("main.go"), go_src).expect("main.go");
    let gout = Command::new("go")
        .args(["run", "."])
        .current_dir(&tmp)
        .output()
        .expect("go run");
    assert!(
        gout.status.success(),
        "go run failed: {}",
        String::from_utf8_lossy(&gout.stderr)
    );
    let oracle = String::from_utf8(gout.stdout).expect("utf8");
    let _ = fs::remove_dir_all(&tmp);

    if let Some(slime) = find_slime_bin() {
        run_slime_all_backends(&slime, "go_adv", &m.slime_source, &oracle);
    }
}

#[test]
fn go_closure_and_variadic_negative_controls_never_drop_diagnostics() {
    let go_src = r#"
package p

import "unsafe"

func anyVar(vals ...interface{}) int64 {
    return int64(len(vals))
}

func nestedUnsafe() int64 {
    f := func(x int64) int64 {
        _ = unsafe.Pointer(nil)
        return x
    }
    return f(1)
}

func mutCapture() int64 {
    n := int64(0)
    inc := func() {
        n++
    }
    inc()
    return n
}

func typeSwitchInterface(x interface{}) int64 {
    switch x.(type) {
    case interface{}:
        return 1
    default:
        return 0
    }
}
"#;
    let m = port_source(SourceLang::Go, go_src, "go_neg.go", false).expect("parse go_neg.go");
    let has = |code: &str| m.diagnostics.iter().any(|d| d.code == code);
    assert!(has("M_GO_VARIADIC"), "expected M_GO_VARIADIC: {:?}", m.diagnostics);
    assert!(has("M_GO_UNSAFE"), "inner unsafe inside closure must NOT be dropped: {:?}", m.diagnostics);
    assert!(has("M_GO_CLOSURE"), "mutating capture closure must stay flagged: {:?}", m.diagnostics);
    assert!(has("M_GO_TYPE_SWITCH"), "expected M_GO_TYPE_SWITCH: {:?}", m.diagnostics);
}

#[test]
fn ts_real_world_syntax_parses_and_preserves_inner_diagnostics() {
    let ts_src = r#"#!/usr/bin/env node
import defaultMod, {
    alpha,
    beta as b,
} from "./dep" with { type: "json" };
export type { Foo, Bar } from "./types";

declare module "ambient" {
    export const x: number;
}

export interface Dict {
    [key: string]: number;
    run(x: number): void;
}

export default class Counter {
    #n: number = 0;
    label?: string;
    ready!: boolean;
    get value(): number {
        return this.#n;
    }
    async tick(): Promise<number> {
        return this.#n;
    }
}

export const id = <T,>(x: T): { v: T } => ({ v: x });
export const badAsync = async (x: number): Promise<number> => x;
export const badRegex = (s: string): boolean => /abc/.test(s);
export const badAny = (x: any): number => x;
export const fnExpr = function (a: number): number {
    return a + 1;
};

export function syntaxShowcase(pair: number[], obj: Dict, cb: ((n: number) => number) | undefined): number {
    const [first, second] = pair;
    const { a: alias, b = 1, ...rest } = obj;
    const map = { [first]: 1, 0: "zero", async run() { return 0; } };
    const nested = `outer ${`inner ${"}"}`}`;
    const esc = "\u0041\x42";
    let x = 1, y = 2;
    if (false) {
        return 0;
    } else /ok/.test(esc);
    const maybe = cb?.(first);
    const elem = pair?.[0];
    for (const [k, v] of pair) {
        x += k + v;
    }
    delete obj.run;
    return first + second + x + y;
}
"#;
    let m = port_source(SourceLang::TypeScript, ts_src, "modern.ts", false)
        .expect("modern TypeScript syntax must parse");
    let has = |code: &str| m.diagnostics.iter().any(|d| d.code == code);
    assert!(has("M_TS_ASYNC"), "async arrow must emit M_TS_ASYNC: {:?}", m.diagnostics);
    assert!(has("M_TS_REGEX"), "regex inside arrow must emit M_TS_REGEX: {:?}", m.diagnostics);
    assert!(has("M_TS_ANY"), "any inside arrow must emit M_TS_ANY: {:?}", m.diagnostics);
    assert!(has("M_TS_DYNAMIC"), "delete/destructuring must emit M_TS_DYNAMIC: {:?}", m.diagnostics);
    assert!(m.slime_source.contains("let mut y"), "multi-declarator must not drop `y`: {}", m.slime_source);
}

#[test]
fn ts_runtime_parity_template_escape_multi_var_and_pop_mut_match_node() {
    let ts_src = r#"
export default function addOne(x: number): number {
    return x + 1;
}

function popOnly(xs: number[]): number {
    const v: number = xs.pop() ?? 0;
    return v;
}

function compute(): string {
    let a: number = 2, b: number = 3;
    const xs: number[] = [];
    xs.push(10);
    const popped: number = popOnly(xs);
    const inc = function (n: number): number {
        return n + 5;
    };
    const tag = "\u0041\x42";
    return `${tag}:${inc(a + b)}:${popped}`;
}
"#;
    let m = port_source(SourceLang::TypeScript, ts_src, "parity.ts", false).expect("parse parity.ts");
    assert_eq!(
        m.clean_prod_fn_count(),
        m.prod_fn_count(),
        "expected TS parity fns clean, diags: {:?}\n{}",
        m.diagnostics,
        m.slime_source
    );

    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("helium_ts_oracle");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");
    let ts_file = tmp.join("parity.ts");
    fs::write(&ts_file, format!("{ts_src}\nconsole.log(compute());\n")).expect("write parity.ts");
    let nout = Command::new("node").arg(&ts_file).output().expect("node parity.ts");
    assert!(
        nout.status.success(),
        "node failed: {}",
        String::from_utf8_lossy(&nout.stderr)
    );
    let oracle = String::from_utf8(nout.stdout).expect("utf8");
    let _ = fs::remove_dir_all(&tmp);

    if let Some(slime) = find_slime_bin() {
        let wrapped = format!("{}\npub fn main() uses {{ Console }} {{\n    println(compute())\n}}\n", m.slime_source);
        run_slime_all_backends(&slime, "ts_adv", &wrapped, &oracle);
    }
}
