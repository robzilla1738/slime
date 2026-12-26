//! Cross-backend parity and safety tests for first-class `print(...)` and `println(...)`.
//!
//! Verifies identical stdout across:
//! 1. `slime-vm`
//! 2. `slime-cranelift` JIT
//! 3. `slime-cranelift` JIT with shadow memory verification (`verify_memory = true`)
//! 4. `slime-llvm` native executable (O3, POSIX `write(1, ...)`)
//! 5. `slime-llvm` freestanding WebAssembly (O3, `env.__slime_print_str`) via `slime_host.mjs` in Node
//!
//! Also checks static rejection in `@no_alloc` and `@gpu`, universal struct printing (T08),
//! and zero IR/import overhead when `print`/`println` are unused.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use slime_check::PointerWidth;
use slime_cranelift::{JitOptions, LiveSession};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{compile_to_mir_for_target, verify_mir, BuildProfile};
use slime_vm::Vm;

fn unique_tmp(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "slime_print_{label}_{}_{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn host_mjs_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("runtime")
        .join("slime-rt-web")
        .join("slime_host.mjs")
}

fn compile_checked(src: &str, width: PointerWidth) -> slime_mir::Module {
    let mut m =
        compile_to_mir_for_target("print_test", src, BuildProfile::Dev, width).expect("lower");
    verify_mir(&mut m).expect("verify");
    m
}

fn run_native_stdout(mir: &slime_mir::Module) -> String {
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        ..CodegenOptions::default()
    };
    let emitted = emit_module(mir, &opts).expect("emit native IR");
    let renamed = emitted.llvm_ir.replace("define void @main(", "define void @__slime_user_main(");
    let harness = "extern void __slime_user_main(void);\nint main(void) { __slime_user_main(); return 0; }\n";
    let dir = unique_tmp("native");
    let bin = dir.join("print_bin");
    compile_native(&renamed, &bin, &opts, Some(harness)).expect("compile native");
    let out = Command::new(&bin).output().expect("run native bin");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "native binary failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("utf8 stdout")
}

fn run_wasm_stdout(mir: &slime_mir::Module) -> String {
    let opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        wasm_exports: vec!["main".to_owned()],
        ..CodegenOptions::default()
    };
    let emitted = emit_module(mir, &opts).expect("emit wasm IR");
    let dir = unique_tmp("wasm");
    let wasm = dir.join("print.wasm");
    compile_wasm(&emitted.llvm_ir, &wasm, &opts).expect("compile wasm");
    let driver = dir.join("run.mjs");
    let host_url = format!("file://{}", host_mjs_path().canonicalize().expect("host path").display());
    fs::write(
        &driver,
        format!(
            "import fs from 'node:fs';\n\
             import {{ loadSlimeWasm }} from '{host_url}';\n\
             let out = '';\n\
             const bytes = fs.readFileSync(process.argv[2]);\n\
             const mod = await loadSlimeWasm(bytes, {{ onPrint: (s) => {{ out += s; }} }});\n\
             mod.call('main');\n\
             process.stdout.write(out);\n"
        ),
    )
    .expect("write driver");
    let out = Command::new("node")
        .arg(&driver)
        .arg(&wasm)
        .output()
        .expect("run node wasm");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "wasm node failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("utf8 wasm stdout")
}

#[test]
fn print_and_println_match_across_all_five_backends() {
    let long_line = "x".repeat(280);
    let src = format!(
        r#"
fn say_hi(msg: str) {{
    println(msg)
}}

@export
pub fn main() {{
    println("hello, slime!")
    print("answer = ")
    println(42)
    println()
    say_hi("utf8: 世界")
    println("")
    println("{long_line}")

    let owned = String.from("owned-string")
    println(owned)
    println(owned)

    println(true)
    println(false)

    let a: i8 = -128i8
    let b: i16 = 32767i16
    let c: i32 = -2147483648i32
    let d: i64 = -9223372036854775808i64
    let e: isize = -7isize
    let f: u8 = 255u8
    let g: u16 = 65535u16
    let h: u32 = 4294967295u32
    let i: u64 = 18446744073709551615u64
    let j: usize = 99usize
    println(a)
    println(b)
    println(c)
    println(d)
    println(e)
    println(f)
    println(g)
    println(h)
    println(i)
    println(j)

    let f1: f32 = 0.0f32
    let f2: f32 = -2.5f32
    let f3: f32 = 3.14f32
    let d1: f64 = 0.0f64
    let d2: f64 = 2.5f64
    let d3: f64 = 0.125f64
    println(f1)
    println(f2)
    println(f3)
    println(d1)
    println(d2)
    println(d3)
}}

test "println inside test" {{
    println("from-test")
    assert true
}}
"#
    );

    let expected = format!(
        "hello, slime!\n\
         answer = 42\n\
         \n\
         utf8: 世界\n\
         \n\
         {long_line}\n\
         owned-string\n\
         owned-string\n\
         true\n\
         false\n\
         -128\n\
         32767\n\
         -2147483648\n\
         -9223372036854775808\n\
         -7\n\
         255\n\
         65535\n\
         4294967295\n\
         18446744073709551615\n\
         99\n\
         0\n\
         -2.5\n\
         3.14\n\
         0\n\
         2.5\n\
         0.125\n"
    );

    let mir64 = compile_checked(&src, PointerWidth::W64);
    let mut vm = Vm::new(&mir64);
    vm.call_by_name("main", vec![]).expect("vm main");
    assert_eq!(vm.take_stdout(), expected, "vm stdout mismatch");

    let mut jit = LiveSession::new(mir64.clone(), JitOptions::default()).expect("jit");
    jit.call_by_name("main", vec![]).expect("jit main");
    assert_eq!(jit.take_stdout(), expected, "jit stdout mismatch");

    let mut jit_v = LiveSession::new(
        mir64.clone(),
        JitOptions::default().with_verify(true),
    )
    .expect("jit verify");
    jit_v.call_by_name("main", vec![]).expect("jit verify main");
    assert_eq!(jit_v.take_stdout(), expected, "jit-verify stdout mismatch");

    let native_out = run_native_stdout(&mir64);
    assert_eq!(native_out, expected, "llvm native stdout mismatch");

    let mir32 = compile_checked(&src, PointerWidth::W32);
    let wasm_out = run_wasm_stdout(&mir32);
    assert_eq!(wasm_out, expected, "wasm32 stdout mismatch");
}

#[test]
fn print_is_rejected_in_no_alloc_and_gpu_and_for_structs() {
    let cases = [
        (
            "@no_alloc fn direct() { println(\"no\") }",
            "E_ALLOC_IN_NO_ALLOC",
        ),
        (
            "fn helper() { println(1) }\n@no_alloc fn indirect() { helper() }",
            "E_ALLOC_IN_NO_ALLOC",
        ),
        (
            "@gpu(compute) fn k() { println(1) }",
            "E_GPU_EFFECT",
        ),
        (
            "fn helper() { print(\"x\") }\n@gpu(compute) fn k() { helper() }",
            "E_GPU_EFFECT",
        ),
        (
            "struct Logger { x: i32 }\nimpl Logger { fn log(self) { println(self.x) } }\n@gpu(compute) pub fn k() { let l = Logger { x: 1 }; l.log() }",
            "E_GPU_EFFECT",
        ),
        (
            "struct Logger { x: i32 }\nimpl Logger { fn static_log() { println(1) } }\n@gpu(compute) pub fn k() { Logger.static_log() }",
            "E_GPU_EFFECT",
        ),
        (
            "trait Log { fn emit(self) }\nstruct Logger { x: i32 }\nimpl Log for Logger { fn emit(self) { println(self.x) } }\n@gpu(compute) pub fn k() { let l = Logger { x: 1 }; l.emit() }",
            "E_GPU_EFFECT",
        ),
    ];
    for (src, code) in cases {
        let codes: Vec<&'static str> = match compile_to_mir_for_target("neg", src, BuildProfile::Dev, PointerWidth::W64) {
            Err(diags) => diags.into_iter().filter_map(|d| d.code.map(|c| c.0)).collect(),
            Ok(mut m) => verify_mir(&mut m)
                .expect_err(&format!("expected {code} for: {src}"))
                .into_iter()
                .filter_map(|d| d.code.map(|c| c.0))
                .collect(),
        };
        assert!(codes.contains(&code), "expected {code}, got {codes:?} for: {src}");
    }

    let struct_src = "struct Point { x: i32 }\npub fn main() { println(Point { x: 1 }) }\n";
    let mut struct_mir = compile_to_mir_for_target("struct_print", struct_src, BuildProfile::Dev, PointerWidth::W64)
        .expect("T08 universal struct println should compile");
    verify_mir(&mut struct_mir).expect("verify struct_print");
    let mut vm = Vm::new(&struct_mir);
    vm.call_by_name("main", vec![]).expect("vm struct_print");
    assert_eq!(vm.stdout(), "Point { x: 1 }\n");
}

#[test]
fn unused_print_emits_zero_helpers_or_imports() {
    let src = "@export pub fn add(a: i32, b: i32) -> i32 { a + b }\n";
    let mir = compile_checked(src, PointerWidth::W32);
    for target in [Target::Native, Target::Wasm32] {
        let opts = CodegenOptions {
            target,
            opt_level: OptLevel::O3,
            wasm_exports: vec!["add".to_owned()],
            ..CodegenOptions::default()
        };
        let emitted = emit_module(&mir, &opts).expect("emit");
        assert!(!emitted.llvm_ir.contains("__slime_print"), "unexpected print helper in {target:?}");
        assert!(!emitted.llvm_ir.contains("@write("), "unexpected @write decl in {target:?}");
    }
}
