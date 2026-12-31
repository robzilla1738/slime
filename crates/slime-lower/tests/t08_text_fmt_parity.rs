//! Ticket T08 string interpolation (single pre-sized buffer), `@no_alloc` `fmt_into`,
//! universal `println`/`print`, dev-only `dbg`, complete UTF-8 `str`/`String` methods,
//! and 3 `< 30`-line idiomatic text-processing programs across all 4 backends.

use std::process::Command;

use slime_check::{check_module_for_target, PointerWidth};
use slime_cranelift::{JitOptions, LiveSession, VerifyMode};
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{
    compile_to_mir_for_target_with_edition, lower_to_mir_with_profile, verify_mir, BuildProfile,
};
use slime_syntax::{parse_with_edition, Edition};
use slime_vm::{Value, Vm};

const T08_SRC: &str = r#"
@copy
struct Point {
    x: i32,
    y: i32,
}

@copy
enum Status {
    Idle,
    Active(i32),
}

pub fn make_interp(total: i32, pct: f64, mask: u32) -> String {
    "{{score = {total}, pct = {pct:.1}, hex = {mask:x}, HEX = {mask:X}, bin = {mask:b}}}"
}

pub fn check_single_alloc_interp() -> i32 {
    let s = make_interp(42i32, 87.64f64, 26u32)
    let want = "{{score = 42, pct = 87.6, hex = 1a, HEX = 1A, bin = 11010}}"
    if s == want { 1i32 } else { 0i32 }
}

pub fn check_halfway(even: f64, odd: f64, negative: f32) -> i32 {
    let s = "{even:.2}|{odd:.2}|{negative:.1}|{2.5f64:.0}|{3.5f64:.0}|{round(2.5f64):.0}"
    if s == "78.12|0.38|-1.2|2|4|3" { 1i32 } else { 0i32 }
}

@no_alloc
pub fn format_pair_no_alloc(x: i32, y: i32) -> i32 {
    let mut buf = [0u8; 32]
    match fmt_into(mut buf, "x={x}, y={y}") {
        Ok(out) => {
            if out == "x=7, y=-3" { out.len().to_i32() } else { -1i32 }
        }
        Err(_) => -2i32,
    }
}

@no_alloc
pub fn format_overflow_no_alloc(x: i32) -> i32 {
    let mut tiny = [0u8; 4]
    match fmt_into(mut tiny, "value={x}") {
        Ok(_) => -1i32,
        Err(FmtError.BufferTooSmall) => 99i32,
    }
}

pub fn check_universal_println() uses { Console } {
    let pt = Point { x: 1i32, y: 2i32 }
    let st = Status.Active(5i32)
    let arr = [10i32, 20i32]
    let sl = arr[0usize..2usize]
    let mut v: Vec<i32> = Vec.new()
    v.push(3i32)
    v.push(4i32)
    let mut m: Map<i32, i32> = Map.new()
    m.insert(1i32, 9i32)
    let mut set: Set<i32> = Set.new()
    set.insert(7i32)
    let mut tbl = table.<i32>.new()
    tbl.insert(11i32)
    let tup = (true, 8i32)
    let opt: Option<i32> = Some(6i32)
    let res: Result<i32, FmtError> = Ok(12i32)
    let v3 = vec3(1.0f32, 2.0f32, 3.0f32)
    let sp = StrSpan.new(2u32, 5u32)
    println(pt)
    println(st)
    println(arr)
    println(sl)
    println(v)
    println(m)
    println(set)
    println(tbl)
    println(tup)
    println(opt)
    println(res)
    println(v3)
    println(sp)
}

pub fn check_dbg_returns_value(x: i32) -> i32 uses { Console } {
    dbg(x + 1i32) * 2i32
}

pub fn check_unicode_chars_fmt() -> i32 uses { Console } {
    let e = 'é'
    let smile = '😀'
    let s = "{e}-{smile}"
    let mut buf = [0u8; 16]
    let Ok(f) = fmt_into(mut buf, "{e}-{smile}") else { return -1i32 }
    println(e)
    println(smile)
    println("aé😀".chars())
    if s == "é-😀" && f == "é-😀" && f.len() == 7usize { 1i32 } else { 0i32 }
}

pub fn check_text_methods() -> i32 {
    let raw = "  alpha,beta,gamma  "
    let t = raw.trim()
    let ts = raw.trim_start()
    let te = raw.trim_end()
    let mut ok = 0i32
    if t == "alpha,beta,gamma" { ok += 1i32 }
    if ts.starts_with("alpha") { ok += 2i32 }
    if te.ends_with("gamma") { ok += 4i32 }
    if t.contains("beta") { ok += 8i32 }
    if let Some(pos) = t.find("beta") {
        if pos == 6usize { ok += 16i32 }
    }
    if let Some((a, b)) = t.split_once(",") {
        if a == "alpha" && b == "beta,gamma" { ok += 32i32 }
    }
    let parts = t.split(",")
    if parts.len() == 3usize && parts[1usize] == "beta" { ok += 64i32 }
    let rep = t.replace("beta", "Z")
    if rep == "alpha,Z,gamma" { ok += 128i32 }
    let ls = "one\ntwo\nthree".lines()
    if ls.len() == 3usize && ls[2usize] == "three" { ok += 256i32 }
    let utf8 = "aé中😀"
    let cs = utf8.chars()
    if cs.len() == 4usize && utf8.bytes().len() == 10usize { ok += 512i32 }
    let owned: String = "hello"
    let view_s: str = "hello"
    if view_s == owned && owned.to_string() == "hello" { ok += 1024i32 }
    let p_i = "-42".parse.<i32>()
    let p_u = "123".parse.<u32>()
    let p_b = "true".parse.<bool>()
    let p_bad = "xyz".parse.<i32>()
    if let Ok(iv) = p_i {
        if let Ok(uv) = p_u {
            if let Ok(bv) = p_b {
                if let Err(_) = p_bad {
                    if iv == -42i32 && uv == 123u32 && bv { ok += 2048i32 }
                }
            }
        }
    }
    ok
}
"#;

const LOG_FILTER_EXAMPLE: &str = r#"pub fn count_errors(log: str) -> i32 {
    let mut n = 0i32
    for line in log.lines() {
        let t = line.trim()
        if t.starts_with("ERROR") && t.contains("timeout") {
            n += 1i32
        }
    }
    n
}"#;

const INI_PARSER_EXAMPLE: &str = r##"pub fn get_ini_value(src: str, key: str) -> String {
    for line in src.lines() {
        let t = line.trim()
        if t.len() == 0usize || t.starts_with("#") || t.starts_with("[") {
            continue
        }
        if let Some((k, v)) = t.split_once("=") {
            if k.trim() == key {
                return v.trim().to_string()
            }
        }
    }
    String.from("")
}"##;

const WORD_FREQ_EXAMPLE: &str = r#"pub fn count_word(text: str, target: str) -> i32 {
    let mut freq: Map<String, i32> = Map.new()
    for line in text.lines() {
        for word in line.trim().split(" ") {
            let w = word.trim()
            if w.len() == 0usize { continue }
            let key = w.to_string()
            let cur = match freq.get(key.as_str()) {
                Some(v) => v,
                None => 0i32,
            }
            freq.insert(key, cur + 1i32)
        }
    }
    match freq.get(target) {
        Some(v) => v,
        None => 0i32,
    }
}"#;

fn compile_v05(src: &str, width: PointerWidth, profile: BuildProfile) -> slime_mir::Module {
    let parsed = parse_with_edition(FileId(0), src, Edition::V05);
    assert!(!parsed.diagnostics.has_errors(), "parse: {:?}", parsed.diagnostics);
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(!hir.diagnostics.has_errors(), "hir: {:?}", hir.diagnostics);
    let check = check_module_for_target(&hir, width);
    assert!(!check.diagnostics.has_errors(), "check: {:?}", check.diagnostics);
    let mut mir = lower_to_mir_with_profile("t08_parity", &hir, &check, profile)
        .unwrap_or_else(|d| panic!("lower: {d:?}"));
    verify_mir(&mut mir).unwrap_or_else(|d| panic!("mir: {d:?}"));
    mir
}

#[test]
fn t08_four_backend_parity_alloc_counts_and_stdout() {
    let mir64 = compile_v05(T08_SRC, PointerWidth::W64, BuildProfile::Dev);
    let mir32 = compile_v05(T08_SRC, PointerWidth::W32, BuildProfile::Dev);

    // 1. VM checks incl. exact allocation counts and stdout formatting.
    let mut vm = Vm::new(&mir64);
    let before_interp = vm.alloc_count;
    let _ = vm
        .call_by_name("make_interp", vec![Value::I32(42), Value::F64(87.64), Value::U32(26)])
        .expect("vm make_interp");
    assert_eq!(
        vm.alloc_count - before_interp,
        1,
        "Edition 0.5 interpolation must allocate exactly 1 pre-sized buffer"
    );

    assert_eq!(
        vm.call_by_name("check_single_alloc_interp", vec![]).expect("vm interp"),
        Value::I32(1)
    );

    let halves = vec![Value::F64(78.125), Value::F64(0.375), Value::F32(-1.25)];
    assert_eq!(vm.call_by_name("check_halfway", halves.clone()).expect("vm ties"), Value::I32(1));
    let before_fmt_into = vm.alloc_count;
    assert_eq!(
        vm.call_by_name("format_pair_no_alloc", vec![Value::I32(7), Value::I32(-3)])
            .expect("vm fmt_into"),
        Value::I32(9)
    );
    assert_eq!(
        vm.call_by_name("format_overflow_no_alloc", vec![Value::I32(12345)])
            .expect("vm fmt_into overflow"),
        Value::I32(99)
    );
    assert_eq!(
        vm.alloc_count - before_fmt_into,
        0,
        "@no_alloc fmt_into must perform 0 heap allocations"
    );

    let _ = vm.take_stdout();
    let _ = vm.call_by_name("check_universal_println", vec![]).expect("vm println");
    let printed = vm.take_stdout();
    for expected in [
        "Point { x: 1, y: 2 }",
        "Status.Active(5)",
        "[10, 20]",
        "[3, 4]",
        "Map(len=1)",
        "Set(len=1)",
        "table(len=1)",
        "(true, 8)",
        "Some(6)",
        "Ok(12)",
        "vec(1, 2, 3)",
        "Span(2..+5)",
    ] {
        assert!(
            printed.contains(expected),
            "universal println missing `{expected}` in:\n{printed}"
        );
    }

    assert_eq!(
        vm.call_by_name("check_dbg_returns_value", vec![Value::I32(20)]).expect("vm dbg"),
        Value::I32(42)
    );
    let dbg_out = vm.take_stdout();
    assert!(dbg_out.contains("dbg@") && dbg_out.contains("21"), "dbg stdout: {dbg_out}");

    assert_eq!(
        vm.call_by_name("check_text_methods", vec![]).expect("vm text"),
        Value::I32(4095),
        "all 12 UTF-8 str/String method checks must pass"
    );
    let _ = vm.take_stdout();
    assert_eq!(
        vm.call_by_name("check_unicode_chars_fmt", vec![]).expect("vm unicode char fmt"),
        Value::I32(1),
        "non-ASCII Ty::Char must UTF-8 encode cleanly in interpolation, fmt_into, and println"
    );
    let uni_out = vm.take_stdout();
    assert!(
        uni_out.contains('é') && uni_out.contains('😀'),
        "println(char) must emit valid UTF-8, got: {uni_out:?}"
    );

    // 2. Cranelift JIT (`--jit-verify`).
    let mut session = LiveSession::new(
        mir64.clone(),
        JitOptions {
            verify_mode: VerifyMode::Structural,
            verify_memory: true,
            ..Default::default()
        },
    )
    .expect("cranelift compile");
    assert_eq!(session.call_by_name("check_single_alloc_interp", vec![]).expect("jit interp"), Value::I32(1));
    assert_eq!(session.call_by_name("check_halfway", halves).expect("jit ties"), Value::I32(1));
    assert_eq!(
        session.call_by_name("format_pair_no_alloc", vec![Value::I32(7), Value::I32(-3)]).expect("jit fmt"),
        Value::I32(9)
    );
    assert_eq!(
        session.call_by_name("format_overflow_no_alloc", vec![Value::I32(12345)]).expect("jit overflow"),
        Value::I32(99)
    );
    assert_eq!(session.call_by_name("check_text_methods", vec![]).expect("jit text"), Value::I32(4095));

    // 3. Native LLVM (-O0 + ASan/UBSan and -O3).
    let harness = r#"
        #include <stdint.h>
        extern int32_t check_single_alloc_interp(void);
        extern int32_t check_halfway(double, double, float);
        extern int32_t format_pair_no_alloc(int32_t x, int32_t y);
        extern int32_t format_overflow_no_alloc(int32_t x);
        extern int32_t check_text_methods(void);
        int main(void) {
            if (check_single_alloc_interp() != 1) return 1;
            if (check_halfway(78.125, 0.375, -1.25f) != 1) return 5;
            if (format_pair_no_alloc(7, -3) != 9) return 2;
            if (format_overflow_no_alloc(12345) != 99) return 3;
            if (check_text_methods() != 4095) return 4;
            return 0;
        }
    "#;
    for opt in [OptLevel::O0, OptLevel::O3] {
        let opts = CodegenOptions {
            target: Target::Native,
            opt_level: opt,
            ..Default::default()
        };
        let ir = emit_module(&mir64, &opts).expect("emit native LLVM");
        if opt == OptLevel::O0 {
            let san_dir = std::env::temp_dir().join(format!("slime_t08_asan_{}", std::process::id()));
            std::fs::create_dir_all(&san_dir).expect("mkdir asan");
            let ll = san_dir.join("mod.ll");
            let main_c = san_dir.join("main.c");
            let san_bin = san_dir.join("bin");
            std::fs::write(&ll, &ir.llvm_ir).expect("write ll");
            let san_harness = format!(
                "{}\n{harness}", include_str!("sanitizer_trap.h")
            );
            std::fs::write(&main_c, san_harness).expect("write main.c");
            let mut build = Command::new("clang");
            // Windows MSVC CI's clang has no linkable/runnable ASan+UBSan runtime
            // (LNK1181 / STATUS_ENTRYPOINT_NOT_FOUND); run the same harness
            // uninstrumented on Windows so the parity assertions still execute.
            build.args(["-O1", "-g", "-Wno-override-module"]);
            #[cfg(not(target_os = "windows"))]
            build.args(["-fsanitize=address,undefined", "-fno-omit-frame-pointer"]);
            let build = build
                .arg(&ll)
                .arg(&main_c)
                .args(["-o"])
                .arg(&san_bin)
                .output()
                .expect("clang asan");
            assert!(
                build.status.success(),
                "clang ASan failed:\n{}",
                String::from_utf8_lossy(&build.stderr)
            );
            let run = Command::new(&san_bin)
                .env("ASAN_OPTIONS", "halt_on_error=1")
                .env("UBSAN_OPTIONS", "halt_on_error=1:print_stacktrace=1")
                .output()
                .expect("run asan");
            let _ = std::fs::remove_dir_all(&san_dir);
            assert!(
                run.status.success(),
                "ASan/UBSan failed: status={:?} stderr={}",
                run.status,
                String::from_utf8_lossy(&run.stderr)
            );
        }
        let out_path = std::env::temp_dir().join(format!("slime_t08_native_{}_{opt:?}", std::process::id()));
        let bin = compile_native(&ir.llvm_ir, &out_path, &opts, Some(harness)).expect("compile native");
        let run = Command::new(&bin.path).output().expect("run native");
        let _ = std::fs::remove_file(&bin.path);
        assert!(run.status.success(), "native {opt:?} failed: status={:?}", run.status);
    }

    // 4. Freestanding wasm32 executed via Node.js.
    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        ..Default::default()
    };
    let w_ir = emit_module(&mir32, &w_opts).expect("emit wasm LLVM");
    let w_dir = std::env::temp_dir().join(format!("slime_t08_wasm_{}", std::process::id()));
    std::fs::create_dir_all(&w_dir).expect("mkdir wasm");
    let w_path = w_dir.join("t08.wasm");
    let wasm = compile_wasm(&w_ir.llvm_ir, &w_path, &w_opts).expect("compile wasm");
    let mjs = format!(
        r#"
        import fs from 'node:fs';
        const bytes = fs.readFileSync({:?});
        const {{ instance }} = await WebAssembly.instantiate(bytes, {{
            env: {{
                __slime_trap(code) {{ throw new Error('trap:' + code); }},
                __slime_print_str() {{}},
            }}
        }});
        if (instance.exports.check_single_alloc_interp() !== 1) process.exit(1);
        if (instance.exports.check_halfway(78.125, 0.375, -1.25) !== 1) process.exit(5);
        if (instance.exports.format_pair_no_alloc(7, -3) !== 9) process.exit(2);
        if (instance.exports.format_overflow_no_alloc(12345) !== 99) process.exit(3);
        if (instance.exports.check_text_methods() !== 4095) process.exit(4);
        "#,
        wasm.path.to_string_lossy()
    );
    let mjs_path = w_dir.join("check.mjs");
    std::fs::write(&mjs_path, mjs).expect("write mjs");
    let node = Command::new("node").arg(&mjs_path).output().expect("node");
    let _ = std::fs::remove_dir_all(&w_dir);
    assert!(
        node.status.success(),
        "wasm32 run failed: status={:?} stderr={}",
        node.status,
        String::from_utf8_lossy(&node.stderr)
    );
}

#[test]
fn t08_release_rejects_dbg_and_examples_under_30_lines() {
    let err = compile_to_mir_for_target_with_edition(
        "rel_dbg",
        "fn main() -> i32 { dbg(7i32) }",
        BuildProfile::Release,
        PointerWidth::W64,
        Edition::V05,
    )
    .expect_err("release build must reject dbg()");
    assert!(
        err.iter().any(|d| d.code.as_ref().map(|c| c.as_str()) == Some("E_RELEASE_DEV_CAP")),
        "expected E_RELEASE_DEV_CAP, got {err:?}"
    );

    for (name, src) in [
        ("log_filter", LOG_FILTER_EXAMPLE),
        ("ini_parser", INI_PARSER_EXAMPLE),
        ("word_freq", WORD_FREQ_EXAMPLE),
    ] {
        assert!(
            src.lines().count() < 30,
            "{name} must be < 30 lines, got {}",
            src.lines().count()
        );
    }

    let combined = format!(
        "{LOG_FILTER_EXAMPLE}\n{INI_PARSER_EXAMPLE}\n{WORD_FREQ_EXAMPLE}\npub fn run_examples() -> i32 {{\n    let errs = count_errors(\"INFO ok\\nERROR db timeout\\nERROR auth\\nERROR rpc timeout\")\n    let host = get_ini_value(\"[net]\\n# c\\nhost = db.local\\nport=5432\", \"host\")\n    let freq = count_word(\"go rust go\\nslime go rust\", \"go\")\n    if host == \"db.local\" {{ errs * 10i32 + freq }} else {{ -1i32 }}\n}}\n"
    );
    let mir = compile_v05(&combined, PointerWidth::W64, BuildProfile::Release);
    let mut vm = Vm::new(&mir);
    assert_eq!(vm.call_by_name("run_examples", vec![]).expect("vm examples"), Value::I32(23));

    // Verifier #184 #1: FormatString always has type `String` (never `str`).
    let bad_fmt_src = "fn bad(x: i32) { let s: str = \"x={x}\"; let _ = s.len() }";
    let p1 = parse_with_edition(FileId(0), bad_fmt_src, Edition::V05);
    let h1 = lower_module(ModuleId(0), &p1.module);
    let c1 = check_module_for_target(&h1, PointerWidth::W64);
    assert!(
        c1.diagnostics
            .as_slice()
            .iter()
            .any(|d| d.code.as_ref().map(|c| c.as_str()) == Some("E0301")),
        "expected E0301 for `let s: str = \"x={{x}}\"`, got {:?}",
        c1.diagnostics
    );

    // Verifier #184 #5: fmt_into ties returned `Ok(str)` loan to `args[0]`.
    let bad_loan_src = r#"
fn bad() {
    let mut buf = [0u8; 8]
    let Ok(s) = fmt_into(mut buf, "hi") else { return }
    buf[0usize] = 65u8
    let _ = s.len()
}
"#;
    let p2 = parse_with_edition(FileId(0), bad_loan_src, Edition::V05);
    let h2 = lower_module(ModuleId(0), &p2.module);
    let c2 = check_module_for_target(&h2, PointerWidth::W64);
    assert!(
        c2.diagnostics
            .as_slice()
            .iter()
            .any(|d| d.code.as_ref().map(|c| c.as_str()) == Some("E0404")),
        "expected E0404 aliasing error on buf mutated while fmt_into view is live, got {:?}",
        c2.diagnostics
    );
}
