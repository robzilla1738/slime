//! End-to-end 5-backend parity, ASan+UBSan leak accounting, and safety tests for:
//! - Fix #3A: Non-`Copy` `Vec<T>` element field indexing, borrowing, and in-place mutation.
//! - Fix #3B: Text keys (`Map<String, V>`, `Map<str, V>`, `Set<String>`, `Set<str>`) with zero-alloc `str` lookup.
//! - Fix #4: First-class closure variables (non-capturing & capturing, HOFs, NLL E0404, escape E0409).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use slime_check::check_module;
use slime_cranelift::{CraneliftError, JitOptions, LiveSession};
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target, TrapMode};
use slime_lower::{compile_to_mir, verify_mir};
use slime_syntax::parse;
use slime_vm::{Value, Vm, VmError};

fn tmp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("slime_dd2_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir temp");
    d
}

fn host_mjs_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("runtime")
        .join("slime-rt-web")
        .join("slime_host.mjs")
}

fn file_url(path: &Path) -> String {
    let canonical = path.canonicalize().expect("canonical path");
    let text = canonical.to_string_lossy();
    #[cfg(windows)]
    let path = {
        let text = text.strip_prefix(r"\\?\").unwrap_or(&text).replace('\\', "/");
        if text.starts_with('/') { text } else { format!("/{text}") }
    };
    #[cfg(not(windows))]
    let path = text.into_owned();
    let mut url = String::from("file://");
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.' | b'~' | b':') {
            url.push(byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(url, "%{byte:02X}");
        }
    }
    url
}

fn check_error_codes(src: &str) -> Vec<String> {
    let parsed = parse(FileId(0), src);
    let hir = lower_module(ModuleId(0), &parsed.module);
    let checked = check_module(&hir);
    hir.diagnostics
        .as_slice()
        .iter()
        .chain(checked.diagnostics.as_slice().iter())
        .filter_map(|d| d.code.map(|c| c.as_str().to_owned()))
        .collect()
}

fn run_wasm_i32(wasm_path: &Path, fn_name: &str) -> (Result<i32, u32>, String) {
    let dir = wasm_path.parent().expect("parent");
    let driver = dir.join("run.mjs");
    let host_url = file_url(&host_mjs_path());
    fs::write(
        &driver,
        format!(
            "import fs from 'node:fs';\n\
             import {{ loadSlimeWasm }} from '{host_url}';\n\
             let printed = '';\n\
             const bytes = fs.readFileSync({wasm_path:?});\n\
             const mod = await loadSlimeWasm(bytes, {{ onPrint: (s) => {{ printed += s; }} }});\n\
             try {{\n\
               const r = mod.call({fn_name:?});\n\
               process.stderr.write('OK:' + (r | 0) + '\\n');\n\
               process.stdout.write(printed);\n\
             }} catch (e) {{\n\
               const ex = mod.exports;\n\
               const code = ex.__slime_trap_code ? new DataView(ex.memory.buffer).getUint32(ex.__slime_trap_code.value, true) : 0;\n\
               process.stderr.write('TRAP:' + code + '\\n');\n\
               process.stdout.write(printed);\n\
             }}\n"
        ),
    )
    .expect("write driver");
    let out = Command::new("node").arg(&driver).output().expect("node");
    assert!(
        out.status.success(),
        "node failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let status = String::from_utf8_lossy(&out.stderr).trim().to_string();
    let printed = String::from_utf8_lossy(&out.stdout).to_string();
    if let Some(ok) = status.strip_prefix("OK:") {
        (Ok(ok.parse::<i32>().expect("i32")), printed)
    } else if let Some(c) = status.strip_prefix("TRAP:") {
        (Err(c.parse::<u32>().expect("u32")), printed)
    } else {
        panic!("unexpected node status: {status:?}");
    }
}

fn assert_five_backends_i32(src: &str, fn_name: &str, tag: &str) -> (i32, String) {
    let mut m = compile_to_mir(tag, src).unwrap_or_else(|ds| panic!("lower {tag} failed:\n{ds:?}"));
    verify_mir(&mut m).unwrap_or_else(|ds| panic!("verify_mir {tag} failed:\n{ds:?}"));

    let mut vm = Vm::new(&m);
    let vm_val = match vm.call_by_name(fn_name, vec![]) {
        Ok(Value::I32(x)) => x,
        other => panic!("{tag}: VM failed: {other:?}"),
    };
    let vm_out = vm.take_stdout();

    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("jit compile");
    let jit_val = match jit.call_by_name(fn_name, vec![]) {
        Ok(Value::I32(x)) => x,
        other => panic!("{tag}: Cranelift failed: {other:?}"),
    };
    let jit_out = jit.take_stdout();

    let mut jit_v =
        LiveSession::new(m.clone(), JitOptions::default().with_verify(true)).expect("jit verify");
    let jit_v_val = match jit_v.call_by_name(fn_name, vec![]) {
        Ok(Value::I32(x)) => x,
        other => panic!("{tag}: Cranelift verify failed: {other:?}"),
    };
    let jit_v_out = jit_v.take_stdout();

    let dir = tmp_dir(tag);
    let harness = format!(
        "#include <stdio.h>\n#include <stdint.h>\n\
         extern int32_t {fn_name}(void);\n\
         int main(void) {{ int32_t r = {fn_name}(); fprintf(stderr, \"%d\\n\", r); return 0; }}\n"
    );
    let opts_o0 = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        trap_mode: TrapMode::TrapCode,
        ..Default::default()
    };
    let opts_o3 = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        ..Default::default()
    };
    let opts_wasm = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        wasm_exports: vec![fn_name.into()],
        ..Default::default()
    };
    let ir_nat = emit_module(&m, &opts_o3).expect("emit native IR");
    let run_nat = |opts: &CodegenOptions, name: &str| {
        let exe = dir.join(name);
        compile_native(&ir_nat.llvm_ir, &exe, opts, Some(&harness)).expect("compile_native");
        let out = Command::new(&exe).output().expect("run native");
        assert!(
            out.status.success(),
            "{tag} {name} exited {:?}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
        let val = String::from_utf8_lossy(&out.stderr)
            .trim()
            .parse::<i32>()
            .expect("native i32");
        let printed = String::from_utf8_lossy(&out.stdout).to_string();
        (val, printed)
    };
    let (n0, n0_out) = run_nat(&opts_o0, "o0");
    let (n3, n3_out) = run_nat(&opts_o3, "o3");

    let ir_wasm = emit_module(&m, &opts_wasm).expect("emit wasm IR");
    let wasm_path = dir.join("mod.wasm");
    compile_wasm(&ir_wasm.llvm_ir, &wasm_path, &opts_wasm).expect("compile_wasm");
    let (w_res, w_out) = run_wasm_i32(&wasm_path, fn_name);
    let w = w_res.unwrap_or_else(|c| panic!("{tag}: wasm trapped with code {c}"));
    let _ = fs::remove_dir_all(&dir);

    assert!(
        vm_val == jit_val && vm_val == jit_v_val && vm_val == n0 && vm_val == n3 && vm_val == w,
        "{tag}: value mismatch VM={vm_val} JIT={jit_val} JITv={jit_v_val} O0={n0} O3={n3} WASM={w}"
    );
    assert!(
        vm_out == jit_out
            && vm_out == jit_v_out
            && vm_out == n0_out
            && vm_out == n3_out
            && vm_out == w_out,
        "{tag}: stdout mismatch:\nVM={vm_out:?}\nJIT={jit_out:?}\nJITv={jit_v_out:?}\nO0={n0_out:?}\nO3={n3_out:?}\nWASM={w_out:?}"
    );
    (vm_val, vm_out)
}

fn assert_five_backends_trap(src: &str, fn_name: &str, tag: &str) {
    let mut m = compile_to_mir(tag, src).unwrap_or_else(|ds| panic!("lower {tag} failed:\n{ds:?}"));
    verify_mir(&mut m).unwrap_or_else(|ds| panic!("verify_mir {tag} failed:\n{ds:?}"));

    let mut vm = Vm::new(&m);
    let vc = match vm.call_by_name(fn_name, vec![]) {
        Err(VmError::Trap { code, .. }) => code as u32,
        other => panic!("{tag}: expected VM trap, got {other:?}"),
    };

    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("jit");
    let jc = match jit.call_by_name(fn_name, vec![]) {
        Err(CraneliftError::Trap { code, .. }) => code as u32,
        other => panic!("{tag}: expected JIT trap, got {other:?}"),
    };
    assert_eq!(vc, jc, "{tag}: VM vs JIT trap mismatch");

    let dir = tmp_dir(tag);
    let harness = format!(
        "#include <stdio.h>\n#include <stdint.h>\n\
         extern int32_t {fn_name}(void);\n\
         int main(void) {{ printf(\"%d\\n\", {fn_name}()); return 0; }}\n"
    );
    let opts_o3 = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        ..Default::default()
    };
    let opts_wasm = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        wasm_exports: vec![fn_name.into()],
        ..Default::default()
    };
    let ir_nat = emit_module(&m, &opts_o3).expect("emit native IR");
    let exe = dir.join("o3");
    compile_native(&ir_nat.llvm_ir, &exe, &opts_o3, Some(&harness)).expect("compile_native");
    let out = Command::new(&exe).output().expect("run native");
    assert_eq!(out.status.code(), Some(100 + vc as i32), "{tag}: LLVM-O3 trap mismatch");

    let ir_wasm = emit_module(&m, &opts_wasm).expect("emit wasm IR");
    let wasm_path = dir.join("mod.wasm");
    compile_wasm(&ir_wasm.llvm_ir, &wasm_path, &opts_wasm).expect("compile_wasm");
    let (w_res, _) = run_wasm_i32(&wasm_path, fn_name);
    let _ = fs::remove_dir_all(&dir);
    assert_eq!(w_res, Err(vc), "{tag}: WASM trap mismatch");
}

fn assert_asan_zero_leaks(src: &str, fn_name: &str, expected: i32, tag: &str) {
    let mut m = compile_to_mir(tag, src).unwrap_or_else(|ds| panic!("lower {tag} failed:\n{ds:?}"));
    verify_mir(&mut m).unwrap_or_else(|ds| panic!("verify_mir {tag} failed:\n{ds:?}"));
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        ..Default::default()
    };
    let emitted = emit_module(&m, &opts).expect("emit IR");
    let instrumented = emitted
        .llvm_ir
        .replace("@malloc(", "@slime_test_malloc(")
        .replace("@free(", "@slime_test_free(")
        .replace("@calloc(", "@slime_test_calloc(")
        .replace("@realloc(", "@slime_test_realloc(");
    let dir = tmp_dir(&format!("asan_{tag}"));
    let ll = dir.join("mod.ll");
    let main_c = dir.join("main.c");
    let bin = dir.join("bin");
    fs::write(&ll, instrumented).expect("write ll");
    let harness = format!(
        r#"#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
static int64_t g_allocs = 0;
static int64_t g_frees = 0;
void *slime_test_malloc(size_t n) {{
    void *p = malloc(n);
    if (p) g_allocs++;
    return p;
}}
void *slime_test_calloc(size_t c, size_t n) {{
    void *p = calloc(c, n);
    if (p) g_allocs++;
    return p;
}}
void *slime_test_realloc(void *old, size_t n) {{
    void *p = realloc(old, n);
    if (!old && p) g_allocs++;
    return p;
}}
void slime_test_free(void *p) {{
    if (p) {{ g_frees++; free(p); }}
}}
void __slime_trap(uint32_t code) {{ exit(100 + (int)code); }}
extern int32_t {fn_name}(void);
int main(void) {{
    int32_t r = {fn_name}();
    int64_t live = g_allocs - g_frees;
    fprintf(stderr, "RES=%d ALLOCS=%lld FREES=%lld LIVE=%lld\n", r, (long long)g_allocs, (long long)g_frees, (long long)live);
    if (r != {expected}) return 2;
    if (g_allocs <= 0) return 3;
    if (live != 0) return 4;
    return 0;
}}
"#
    );
    fs::write(&main_c, harness).expect("write main.c");
    let mut build = Command::new("clang");
    // Windows MSVC CI's clang has no linkable/runnable ASan+UBSan runtime
    // (LNK1181 / STATUS_ENTRYPOINT_NOT_FOUND). Run the same leak-accounting
    // binary without sanitizer instrumentation on Windows so the non-ASan
    // assertions still execute.
    build.args(["-O1", "-g"]);
    #[cfg(not(target_os = "windows"))]
    build.args(["-fsanitize=address,undefined", "-fno-omit-frame-pointer"]);
    let build = build
        .args(["-Wno-override-module"])
        .arg(&ll)
        .arg(&main_c)
        .args(["-o"])
        .arg(&bin)
        .output()
        .expect("clang asan");
    assert!(
        build.status.success(),
        "{tag}: clang ASan build failed:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let asan_opts = if cfg!(target_os = "linux") {
        "detect_leaks=1:halt_on_error=1"
    } else {
        "halt_on_error=1"
    };
    let out = Command::new(&bin)
        .env("ASAN_OPTIONS", asan_opts)
        .env("UBSAN_OPTIONS", "halt_on_error=1:print_stacktrace=1")
        .output()
        .expect("run asan");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "{tag}: ASan+UBSan failed ({:?}):\nstdout: {}\nstderr: {}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn fix3a_non_copy_vec_field_index_borrow_mutate_and_asan() {
    let src = r#"
@copy
struct Meta {
    score: i32,
}

struct Person {
    name: String,
    age: i32,
    meta: Meta,
    children: Vec<Person>,
}

fn greet(p: Person) -> i32 {
    println(p.name)
    p.age + p.name.len().to_i32()
}

fn show(s: String) -> i32 {
    println(s)
    s.len().to_i32()
}

pub fn run() -> i32 uses { Console } {
    let mut v: Vec<Person> = Vec.new()
    v.push(Person { name: String.from("alice"), age: 30, meta: Meta { score: 7 }, children: Vec.new() })
    v.push(Person { name: String.from("carol"), age: 25, meta: Meta { score: 11 }, children: Vec.new() })

    let a = v[0usize].age
    let sc = v[1usize].meta.score
    let nlen = v[0usize].name.len().to_i32()
    let eq1 = if v[0usize].name == "alice" { 1 } else { 0 }
    let eq2 = if v[0usize].name.as_str() == "alice" { 1 } else { 0 }
    let eq3 = if v[0usize].name == v[1usize].name { 0 } else { 1 }
    println(v[0usize].name)
    println(v[0usize].name.as_str())
    let g = greet(v[0usize])
    let sh = show(v[1usize].name)

    v[0usize].age = 31
    v[0usize].age += 1
    v[0usize].name = String.from("bob-the-builder-replacement")
    v[0usize].children.push(Person { name: String.from("kid"), age: 5, meta: Meta { score: 3 }, children: Vec.new() })

    let child_age = v[0usize].children[0usize].age
    let kid_len = v[0usize].children[0usize].name.len().to_i32()
    let new_eq = if v[0usize].name == "bob-the-builder-replacement" { 1 } else { 0 }
    let new_age = v[0usize].age
    a + sc + nlen + eq1 + eq2 + eq3 + g + sh + child_age + kid_len + new_eq + new_age
}
"#;
    let (val, out) = assert_five_backends_i32(src, "run", "fix3a_vec_fields");
    // a=30, sc=11, nlen=5, eq1=1, eq2=1, eq3=1, g=35, sh=5, child_age=5, kid_len=3, new_eq=1, new_age=32
    assert_eq!(val, 30 + 11 + 5 + 1 + 1 + 1 + 35 + 5 + 5 + 3 + 1 + 32);
    assert_eq!(out, "alice\nalice\nalice\ncarol\n");
    assert_asan_zero_leaks(src, "run", val, "fix3a_vec_fields");

    assert_five_backends_trap(
        r#"
struct Item { name: String, age: i32 }
pub fn run() -> i32 {
    let mut v: Vec<Item> = Vec.new()
    v.push(Item { name: String.from("a"), age: 1 })
    v[5usize].age
}
"#,
        "run",
        "fix3a_oob_read",
    );
    assert_five_backends_trap(
        r#"
struct Item { name: String, age: i32 }
pub fn run() -> i32 {
    let mut v: Vec<Item> = Vec.new()
    v.push(Item { name: String.from("a"), age: 1 })
    v[5usize].age = 9
    0
}
"#,
        "run",
        "fix3a_oob_write",
    );

    // Negative safety checks.
    for (label, bad, expected) in [
        (
            "let move whole",
            "struct P { name: String, age: i32 }\nfn f(v: Vec<P>) { let _p = v[0usize] }",
            "E0401",
        ),
        (
            "take param whole",
            "struct P { name: String, age: i32 }\nfn t(take p: P) {}\nfn f(v: Vec<P>) { t(take v[0usize]) }",
            "E0401",
        ),
        (
            "let move string field",
            "struct P { name: String, age: i32 }\nfn f(v: Vec<P>) { let _s = v[0usize].name }",
            "E0401",
        ),
        (
            "vec get non-copy escapes mutation",
            "struct P { name: String, age: i32 }\nfn f(mut v: Vec<P>) { let r = v.get(0usize); v.push(P { name: String.from(\"x\"), age: 1 }); let _ = r }",
            "E0404",
        ),
        (
            "escaping as_str view",
            "struct P { name: String, age: i32 }\nfn f(v: Vec<P>) { let _s = v[0usize].name.as_str() }",
            "E0409",
        ),
    ] {
        let codes = check_error_codes(bad);
        assert!(codes.iter().any(|c| c == expected), "{label}: expected {expected}, got {codes:?}");
    }
}

#[test]
fn fix3b_text_keyed_maps_and_sets_five_backends_and_asan() {
    let src = r#"
struct Person {
    name: String,
    age: i32,
}

fn make_key(base: str, idx: i32) -> String {
    let mut k = String.from(base)
    if (idx & 1) == 0 { k.push_str("-even") } else { k.push_str("-odd") }
    if (idx & 2) != 0 { k.push_str("-b") }
    if (idx & 4) != 0 { k.push_str("-c") }
    if (idx & 8) != 0 { k.push_str("-d") }
    if (idx & 16) != 0 { k.push_str("-e") }
    if (idx & 32) != 0 { k.push_str("-f") }
    if (idx & 64) != 0 { k.push_str("-g") }
    if (idx & 128) != 0 { k.push_str("-h") }
    k
}

pub fn run() -> i32 {
    let mut acc = 0

    // 1. Map<String, i32> with zero-alloc str lookup, distinct String instances, overwrite, remove, growth.
    let mut ages: Map<String, i32> = Map.new()
    ages.insert(String.from("alice"), 30)
    ages.insert(String.from("bob"), 25)
    let k_alice = String.from("alice")
    if ages.contains_key("alice") { acc += 1 }
    if ages.contains_key(k_alice) { acc += 2 }
    if !ages.contains_key("missing") { acc += 4 }
    acc += ages.get("alice").unwrap()
    acc += ages.get(k_alice).unwrap()
    ages.insert(String.from("alice"), 31)
    acc += ages.get("alice").unwrap()
    acc += ages.remove("bob").unwrap()
    match ages.get("bob") {
        .None => { acc += 8 },
        .Some(_) => {},
    }
    for i in 0..220 {
        ages.insert(make_key("k", i), i)
    }
    acc += ages.len().to_i32()
    let probe = make_key("k", 137)
    acc += ages.get(probe).unwrap()
    let _ = ages.remove(make_key("k", 50))
    ages.clear()
    if ages.is_empty() { acc += 16 }

    // 2. Map<String, String> with overwrite, remove, clear, scope-exit drop.
    let mut notes: Map<String, String> = Map.new()
    notes.insert(String.from("k1"), String.from("hello"))
    notes.insert(String.from("k2"), String.from("world"))
    notes.insert(String.from("k1"), String.from("replaced-value"))
    if notes.contains_key("k1") { acc += 1 }
    if let .Some(rem) = notes.remove("k1") {
        acc += rem.len().to_i32()
    }

    // 3. Map<String, Person> with owned struct values.
    let mut people: Map<String, Person> = Map.new()
    people.insert(String.from("p1"), Person { name: String.from("Ada"), age: 36 })
    people.insert(String.from("p2"), Person { name: String.from("Grace"), age: 85 })
    people.insert(String.from("p1"), Person { name: String.from("Ada Lovelace"), age: 37 })
    if let .Some(p) = people.remove("p2") {
        acc += p.age + p.name.len().to_i32()
    }

    // 4. Map<str, i32> and Map<str, Person>.
    let mut lit_map: Map<str, i32> = Map.new()
    lit_map.insert("red", 1)
    lit_map.insert("green", 2)
    lit_map.insert("red", 10)
    acc += lit_map.get("red").unwrap()
    acc += lit_map.remove("green").unwrap()

    let mut lit_people: Map<str, Person> = Map.new()
    lit_people.insert("a", Person { name: String.from("Al"), age: 40 })
    if lit_people.contains_key("a") { acc += 1 }

    // 5. Set<String> and Set<str>.
    let mut s1: Set<String> = Set.new()
    if s1.insert(String.from("x")) { acc += 1 }
    if !s1.insert(String.from("x")) { acc += 2 }
    if s1.contains("x") { acc += 4 }
    if s1.remove("x") { acc += 8 }
    if s1.is_empty() { acc += 16 }

    let mut s2: Set<str> = Set.new()
    if s2.insert("y") { acc += 1 }
    if !s2.insert("y") { acc += 2 }
    if s2.contains("y") { acc += 4 }
    if s2.remove("y") { acc += 8 }

    acc
}
"#;
    let (val, _) = assert_five_backends_i32(src, "run", "fix3b_text_maps");
    assert_asan_zero_leaks(src, "run", val, "fix3b_text_maps");

    let codes = check_error_codes(
        r#"
struct P { name: String, age: i32 }
fn bad(mut m: Map<String, P>) {
    let r = m.get("a")
    m.insert("b", P { name: String.from("b"), age: 2 })
    let _ = r
}
"#,
    );
    assert!(codes.iter().any(|c| c == "E0404"), "expected E0404 for mutating Map while Option<view P> is live, got {codes:?}");
}

#[test]
fn fix4_first_class_closure_variables_five_backends_and_diagnostics() {
    let src = r#"
@copy
struct Pair { a: i32, b: i32 }

fn apply(f: fn(i32) -> i32, x: i32) -> i32 {
    f(x)
}

fn make_doubler() -> fn(i32) -> i32 {
    let double = |x: i32| -> i32 { x * 2 }
    double
}

pub fn run() -> i32 uses { Console } {
    // 1. Non-capturing closure variable (direct, alias, HOF, returned).
    let double = |x: i32| -> i32 { x * 2 }
    let double2 = double
    let r1 = double(21)
    let r2 = double2(5)
    let r3 = apply(double, 4)
    let d_fn = make_doubler()
    let r4 = d_fn(6)
    println(double(21))

    // 2. Immutable Copy capture (snapshot semantics).
    let mut offset: i32 = 10
    let add = |x: i32| x + offset
    offset = 999
    let r5 = add(5)
    let r6 = apply(add, 7)
    println(add(5))

    // 3. Immutable non-Copy capture (borrowed String).
    let tag = String.from("hi")
    let tag_add = |x: i32| x + tag.len().to_i32()
    let r7 = tag_add(3)

    // 4. Mutable capture called multiple times, inside loop & branch, then outer local read.
    let mut hits: i32 = 0
    let bump = |d: i32| { hits += d; hits }
    let a = bump(3)
    let b = bump(4)
    let mut i = 0
    while i < 3 {
        if i != 1 {
            let _ = bump(2)
        }
        i += 1
    }
    assert hits == 11
    let r8 = a + b + hits

    // 5. Capturing closure variables passed to inline HOFs (`retain_mut`, `sort_by`).
    let mut cols = columns.<Pair>.with_capacity(4u32)
    cols.push(Pair { a: 1, b: 10 })
    cols.push(Pair { a: 4, b: 40 })
    cols.push(Pair { a: 2, b: 20 })
    let mut kept_count = 0
    let pred = |mut p: Pair| {
        if p.a >= 2 {
            kept_count += 1
            true
        } else {
            false
        }
    }
    cols.retain_mut(pred)

    let mut v: Vec<i32> = Vec.new()
    v.push(5)
    v.push(1)
    v.push(3)
    let mut comps = 0
    let cmp = |x: i32, y: i32| {
        comps += 1
        x < y
    }
    v.sort_by(cmp)
    let cflag = if comps > 0 { 1 } else { 0 }

    // 6. Nested closure capturing outer closure local.
    let base: i32 = 100
    let outer = |x: i32| {
        let inner = |y: i32| y + x + base
        inner(3)
    }
    let r9 = outer(7)

    r1 + r2 + r3 + r4 + r5 + r6 + r7 + r8 + kept_count + cols.len().to_i32() + v[0usize] + cflag + r9
}
"#;
    let (val, out) = assert_five_backends_i32(src, "run", "fix4_closures");
    // r1=42, r2=10, r3=8, r4=12, r5=15, r6=17, r7=5, r8=3+7+11=21, kept_count=2, cols.len=2, v[0]=1, cflag=1, r9=110
    assert_eq!(val, 42 + 10 + 8 + 12 + 15 + 17 + 5 + 21 + 2 + 2 + 1 + 1 + 110);
    assert_eq!(out, "42\n15\n");
    assert_asan_zero_leaks(src, "run", val, "fix4_closures");

    // Negative exclusivity checks (E0404).
    for (label, bad) in [
        (
            "read while mut closure live",
            "fn f() -> i32 { let mut h = 0; let b = |d: i32| { h += d; h }; let a = b(1); let _s = h; a + b(2) }",
        ),
        (
            "write while mut closure live",
            "fn f() -> i32 { let mut h = 0; let b = |d: i32| { h += d; h }; let a = b(1); h = 99; a + b(2) }",
        ),
        (
            "pass captured mut local to closure",
            "fn f() -> i32 { let mut h = 0; let b = |d: i32| { h += d; h }; b(h) }",
        ),
        (
            "read inside loop calling mut closure",
            "fn f() -> i32 { let mut h = 0; let b = |d: i32| { h += d; h }; let mut i = 0; while i < 3 { let _s = h; let _ = b(1); i += 1 }; h }",
        ),
        (
            "mut closure var + outer local in call",
            "fn pair(x: i32, f: fn(i32) -> i32) -> i32 { x + f(1) }\nfn f() -> i32 { let mut h = 0; let b = |d: i32| { h += d; h }; pair(h, b) }",
        ),
        (
            "mutate borrowed string while closure live",
            "fn f() -> usize { let mut s = String.from(\"hi\"); let g = || s.len(); s.push_str(\"!\"); g() }",
        ),
    ] {
        let codes = check_error_codes(bad);
        assert!(codes.iter().any(|c| c == "E0404"), "{label}: expected E0404, got {codes:?}");
    }

    // Negative escape checks (E0409).
    for (label, bad) in [
        (
            "return mut-capturing closure var",
            "fn f() -> fn(i32) -> i32 { let mut h = 0; let b = |d: i32| { h += d; h }; b }",
        ),
        (
            "return copy-capturing local closure var",
            "fn f() -> fn(i32) -> i32 { let off = 10; let add = |x: i32| x + off; add }",
        ),
        (
            "return param-capturing closure var",
            "fn f(off: i32) -> fn(i32) -> i32 { let add = |x: i32| x + off; add }",
        ),
    ] {
        let codes = check_error_codes(bad);
        assert!(codes.iter().any(|c| c == "E0409"), "{label}: expected E0409, got {codes:?}");
    }
}
