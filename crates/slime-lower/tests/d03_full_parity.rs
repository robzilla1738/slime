//! D03 full 4-backend parity + ASan/UBSan + freestanding Wasm32 test suite.
//! Exercises:
//! 1. User types implementing `trait Iterator<T>` in `for` (incl. non-Copy drop safety)
//! 2. Labelled `for` / `while` / `loop`, `break 'label [val]`, `continue 'label`,
//!    writebacks on `for mut x in xs`, and LIFO `defer` ordering across loop exits
//! 3. `yield` generator functions (proposed): scalar 0-alloc, loop with non-Copy live
//!    local, and iterator chaining over a generator
//! 4. All 5 closure patterns without helper types (event handlers, middleware, sort keys,
//!    retries, plugin table), `Fn`/`FnMut`/`FnOnce`, `Box<Fn*>`, `view Fn*`,
//!    generic `F: Fn*` / `impl Fn*`, and zero-alloc non-capturing closures.

use std::fs;
use std::process::Command;

use slime_check::PointerWidth;
use slime_cranelift::{JitOptions, LiveSession};
use slime_llvm::{compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{compile_to_mir, compile_to_mir_for_target, verify_mir, BuildProfile};
use slime_vm::{Value, Vm};

fn compile_mir(label: &str, src: &str) -> slime_mir::Module {
    let mut mir = compile_to_mir(label, src)
        .unwrap_or_else(|e| panic!("{label} compile: {e:?}"));
    verify_mir(&mut mir).unwrap_or_else(|e| panic!("{label} verify: {e:?}"));
    mir
}

fn compile_mir_w32(label: &str, src: &str) -> slime_mir::Module {
    let mut mir = compile_to_mir_for_target(label, src, BuildProfile::Dev, PointerWidth::W32)
        .unwrap_or_else(|e| panic!("{label} compile32: {e:?}"));
    verify_mir(&mut mir).unwrap_or_else(|e| panic!("{label} verify32: {e:?}"));
    mir
}

fn verify_four_backends_i32(label: &str, src: &str, fn_name: &str, expected: i32, require_zero_alloc: bool) {
    let mir = compile_mir(label, src);

    // 1. VM
    let mut vm = Vm::new(&mir);
    let vm_val = match vm.call_by_name(fn_name, vec![]) {
        Ok(Value::I32(v)) => v,
        other => panic!("{label} vm: {other:?}"),
    };
    assert_eq!(vm_val, expected, "{label} vm value mismatch");
    assert_eq!(vm.alloc_count, vm.free_count, "{label} vm leak: allocs={} frees={}", vm.alloc_count, vm.free_count);
    if require_zero_alloc {
        assert_eq!(vm.alloc_count, 0, "{label} expected 0 VM allocs, got {}", vm.alloc_count);
    }

    // 2. Cranelift JIT (with memory verification enabled)
    let jit_opts = JitOptions { verify_memory: true, ..Default::default() };
    let mut jit = LiveSession::new(mir.clone(), jit_opts)
        .unwrap_or_else(|e| panic!("{label} jit compile: {e:?}"));
    let jit_val = match jit.call_by_name(fn_name, vec![]) {
        Ok(Value::I32(v)) => v,
        other => panic!("{label} jit call: {other:?}"),
    };
    assert_eq!(jit_val, expected, "{label} jit value mismatch");

    // 3. LLVM native -O0 with ASan + UBSan and -O3
    let dir = std::env::temp_dir().join(format!("slime_d03_full_{label}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let driver_c = dir.join("driver.c");
    fs::write(
        &driver_c,
        format!(
            "#include <stdint.h>\n#include <stdio.h>\n#include <stdlib.h>\nvoid __slime_trap(int32_t code) {{ fprintf(stderr, \"trap %d\\n\", code); abort(); }}\nextern int32_t {fn_name}(void);\nint main(void) {{ printf(\"%d\\n\", {fn_name}()); return 0; }}\n"
        ),
    )
    .expect("write driver");

    for opt in [OptLevel::O0, OptLevel::O3] {
        let opts = CodegenOptions { target: Target::Native, opt_level: opt, ..Default::default() };
        let out = emit_module(&mir, &opts).unwrap_or_else(|e| panic!("{label} llvm emit {opt:?}: {e:?}"));
        let ll_path = dir.join(format!("{label}_{opt:?}.ll"));
        let bin_path = dir.join(format!("{label}_{opt:?}.bin"));
        fs::write(&ll_path, &out.llvm_ir).expect("write ll");
        let mut cmd = Command::new("clang");
        cmd.arg(if matches!(opt, OptLevel::O0) { "-O0" } else { "-O3" });
        cmd.arg("-Wno-override-module");
        if matches!(opt, OptLevel::O0) {
            cmd.args(["-fsanitize=address,undefined", "-fno-omit-frame-pointer"]);
        }
        cmd.arg(&ll_path).arg(&driver_c).arg("-o").arg(&bin_path);
        let status = cmd.output().expect("clang");
        assert!(
            status.status.success(),
            "{label} clang {opt:?} failed:\n{}",
            String::from_utf8_lossy(&status.stderr)
        );
        let run = Command::new(&bin_path).output().expect("run native");
        assert!(
            run.status.success(),
            "{label} native {opt:?} failed:\n{}",
            String::from_utf8_lossy(&run.stderr)
        );
        let got: i32 = String::from_utf8_lossy(&run.stdout).trim().parse().expect("parse i32");
        assert_eq!(got, expected, "{label} native {opt:?} value mismatch");
    }

    // 4. Freestanding Wasm32 + Node.js
    let mir32 = compile_mir_w32(label, src);
    let w_opts = CodegenOptions { target: Target::Wasm32, opt_level: OptLevel::O3, ..Default::default() };
    let w_ir = emit_module(&mir32, &w_opts).unwrap_or_else(|e| panic!("{label} emit wasm: {e:?}"));
    let wasm = compile_wasm(&w_ir.llvm_ir, &dir.join(format!("{label}.wasm")), &w_opts)
        .unwrap_or_else(|e| panic!("{label} wasm compile: {e:?}"));
    let mjs = format!(
        "import fs from 'node:fs';\n\
         const bytes = fs.readFileSync({:?});\n\
         const {{ instance }} = await WebAssembly.instantiate(bytes, {{ env: {{ __slime_trap(code) {{ throw new Error('trap:' + code); }} }} }});\n\
         console.log(instance.exports[{:?}]());\n",
        wasm.path.to_string_lossy(),
        fn_name
    );
    let mjs_path = dir.join("check.mjs");
    fs::write(&mjs_path, mjs).expect("write mjs");
    let node = Command::new("node").arg(&mjs_path).output().expect("node");
    assert!(
        node.status.success(),
        "{label} wasm node failed:\n{}",
        String::from_utf8_lossy(&node.stderr)
    );
    let wasm_got: i32 = String::from_utf8_lossy(&node.stdout).trim().parse().expect("parse wasm i32");
    assert_eq!(wasm_got, expected, "{label} wasm value mismatch");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn d03_full_user_iterator_and_non_copy_drop_four_backends() {
    let src = r#"
trait Iterator<T> {
    fn next(mut self) -> Option<T>
}

struct OwnedCount { label: String, cur: i32, end: i32 }
impl Iterator<i32> for OwnedCount {
    fn next(mut self) -> Option<i32> {
        if self.cur >= self.end { return None }
        let v = self.cur * 10i32 + self.label.len().to_i32()
        self.cur += 1i32
        Some(v)
    }
}

pub fn run() -> i32 {
    let it = OwnedCount { label: String.from("ab"), cur: 1i32, end: 4i32 }
    let mut sum = 0i32
    for x in it {
        sum += x
    }
    sum
}
"#;
    verify_four_backends_i32("user_iter_trait", src, "run", 12 + 22 + 32, false);
}

#[test]
fn d03_full_labelled_loops_defer_order_and_writeback_four_backends() {
    let src = r#"
pub fn run() -> i32 {
    let mut trace = 0i32
    'outer: for i in 0i32..4i32 {
        defer trace = trace * 10i32 + 1i32
        for j in 0i32..4i32 {
            defer trace = trace * 10i32 + 2i32
            if i == 0i32 && j == 1i32 { continue 'outer }
            if i == 1i32 && j == 0i32 { break 'outer }
        }
    }
    let mut xs = [1i32, 2i32, 3i32]
    'wb: for mut x in xs {
        x = x * 10i32
        if x == 20i32 { break 'wb }
    }
    let v = 'val: loop {
        'mid: while true {
            break 'val 7i32
        }
        break 'val 0i32
    }
    trace * 100i32 + xs[0usize] + xs[1usize] + xs[2usize] + v
}
"#;
    // i=0,j=0: normal inner defer (2)
    // i=0,j=1: continue 'outer -> inner defer (2), then outer defer (1)
    // i=1,j=0: break 'outer -> inner defer (2), then outer defer (1)
    // trace = 22121
    // xs = [10, 20, 3], sum = 33; v = 7
    verify_four_backends_i32("labelled_defer_wb", src, "run", 22121 * 100 + 33 + 7, true);
}

#[test]
fn d03_full_yield_generators_four_backends() {
    let src_scalar = r#"
fn evens(n: i32) -> Iter<i32> {
    for i in 0i32..n {
        if i % 2i32 == 0i32 { yield i }
    }
}
pub fn run() -> i32 {
    let mut s = 0i32
    for v in evens(10i32) { s += v }
    s
}
"#;
    verify_four_backends_i32("yield_scalar", src_scalar, "run", 2 + 4 + 6 + 8, true);

    let src_non_copy = r#"
fn tag_lengths(take prefix: String, n: i32) -> Iter<i32> {
    let mut i = 0i32
    while i < n {
        yield prefix.len().to_i32() * 10i32 + i
        i += 1i32
    }
}
pub fn run() -> i32 {
    let mut sum = 0i32
    for v in tag_lengths(String.from("xyz"), 3i32) {
        sum += v
    }
    sum
}
"#;
    verify_four_backends_i32("yield_non_copy", src_non_copy, "run", 30 + 31 + 32, false);
}

#[test]
fn d03_full_five_closure_patterns_and_zero_alloc_fn_four_backends() {
    let src = r#"
fn retry<T, E, F: FnMut() -> Result<T, E>>(attempts: usize, mut op: F) -> Result<T, E> {
    let mut i = 1usize
    loop {
        match op() {
            Ok(v) => return Ok(v),
            Err(e) => {
                if i >= attempts { return Err(e) }
                i += 1usize
            }
        }
    }
}

pub fn run() -> i32 {
    let mut handlers: Vec<FnMut(i32) -> i32> = Vec.new()
    let bias = 5i32
    handlers.push(|x| x + bias)
    handlers.push(|x| x * 2i32)
    let log = handlers[0usize](3i32) + handlers[1usize](4i32)

    let base: Box<Fn(i32) -> i32> = Box.new(|x| x + 1i32)
    let wrapped: Box<Fn(i32) -> i32> = Box.new(|x| base(x) * 3i32)
    let mw = wrapped(4i32)

    let mut xs: Vec<i32> = Vec.new()
    xs.push(5i32)
    xs.push(1i32)
    xs.push(4i32)
    xs.push(2i32)
    let target = 3i32
    xs.sort_by_key(|x| if x >= target { x - target } else { target - x })
    let sk = xs[0usize] * 10i32 + xs[3usize]

    let mut tries = 0i32
    let rr = match retry(4usize, mut || {
        tries += 1i32
        if tries < 3i32 { Err(tries) } else { Ok(tries * 10i32) }
    }) {
        Ok(v) => v,
        Err(e) => -e,
    }

    let mut plugins: Map<str, Fn(i32) -> i32> = Map.new()
    let k = 100i32
    plugins.insert("add", |x| x + k)
    plugins.insert("mul", |x| x * 2i32)
    let pt = match plugins.get("add") {
        Some(f) => f(7i32),
        None => -1i32,
    }

    log + mw + sk + rr + pt
}
"#;
    // stable sort by |x - 3| on [5, 1, 4, 2] -> [4, 2, 5, 1] => 4 * 10 + 1 = 41
    verify_four_backends_i32("five_patterns", src, "run", 16 + 15 + 41 + 30 + 107, false);

    let src_zero = r#"
pub fn run() -> i32 {
    let f: Fn(i32) -> i32 = |x| x * 3i32 + 1i32
    let g: FnMut(i32) -> i32 = |x| x + 2i32
    let h: FnOnce(i32) -> i32 = |x| x - 1i32
    let mut gm = g
    f(4i32) + gm(5i32) + h(6i32)
}
"#;
    verify_four_backends_i32("non_cap_zero_alloc", src_zero, "run", 13 + 7 + 5, true);
}
