//! Independent blind adversarial runtime + lowering tests for L05 across
//! VM, Cranelift JIT, LLVM native, and Wasm32 (where supported).
//!
//! Focus:
//! - Exactly-once cleanup under normal exit, early `return`, `?`, `break`, `continue`,
//!   `if let`, `while let`, guarded `match`, partial initialization, conditional `defer`,
//!   unreachable `defer`, and failing cleanup.
//! - One-hop `From` conversions preserving single cause chains and owned `String` payloads.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use slime_check::PointerWidth;
use slime_cranelift::{JitOptions, LiveSession};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{compile_to_mir_for_target_with_edition, verify_mir, BuildProfile};
use slime_syntax::Edition;
use slime_vm::{Value, Vm};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_tmp(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "slime_l05_rev_{label}_{}_{nanos}_{seq}",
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

fn compile_checked(name: &str, src: &str, width: PointerWidth) -> slime_mir::Module {
    let mut m =
        compile_to_mir_for_target_with_edition(name, src, BuildProfile::Dev, width, Edition::V05)
            .unwrap_or_else(|d| panic!("{name} lower failed: {d:#?}"));
    verify_mir(&mut m).unwrap_or_else(|d| panic!("{name} verify failed: {d:#?}"));
    m
}

fn run_vm_stdout(mir: &slime_mir::Module) -> String {
    let mut vm = Vm::new(mir);
    let ret = vm.call_by_name("main", vec![]).expect("vm run");
    assert_eq!(ret, Value::Unit, "expected unit main");
    vm.stdout().to_owned()
}

fn run_jit_stdout(mir: &slime_mir::Module) -> String {
    let mut session = LiveSession::new(mir.clone(), JitOptions::default()).expect("jit session");
    let _ = session.call_by_name("main", vec![]).expect("jit run");
    session.take_stdout()
}

fn run_native_stdout(mir: &slime_mir::Module) -> String {
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        ..CodegenOptions::default()
    };
    let emitted = emit_module(mir, &opts).expect("emit native IR");
    let renamed = emitted
        .llvm_ir
        .replace("define void @main(", "define void @__slime_user_main(");
    let harness =
        "extern void __slime_user_main(void);\nint main(void) { __slime_user_main(); return 0; }\n";
    let dir = unique_tmp("native");
    let bin = dir.join("bin");
    let ir_path = dir.join("mod.ll");
    let c_path = dir.join("main.c");
    fs::write(&ir_path, &renamed).expect("write ir");
    fs::write(&c_path, harness).expect("write c");
    compile_native(&renamed, &bin, &opts, Some(harness)).expect("compile native");
    let out = Command::new(&bin).output().expect("run native");
    assert!(
        out.status.success(),
        "native run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = fs::remove_dir_all(&dir);
    String::from_utf8(out.stdout).expect("utf8 stdout")
}

fn run_wasm_stdout(src: &str, name: &str) -> String {
    let mir = compile_checked(name, src, PointerWidth::W32);
    let opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        wasm_exports: vec!["main".to_owned()],
        ..CodegenOptions::default()
    };
    let emitted = emit_module(&mir, &opts).expect("emit wasm IR");
    let dir = unique_tmp("wasm");
    let wasm_path = dir.join("out.wasm");
    compile_wasm(&emitted.llvm_ir, &wasm_path, &opts).expect("compile wasm");
    let script = format!(
        "import {{ readFileSync }} from 'node:fs';\n\
         import {{ loadSlimeWasm }} from '{host}';\n\
         const bytes = readFileSync('{wasm}');\n\
         let out = '';\n\
         const app = await loadSlimeWasm(bytes, {{ onPrint: (s) => {{ out += s; }} }});\n\
         app.call('main');\n\
         process.stdout.write(out);\n",
        host = file_url(&host_mjs_path()),
        wasm = wasm_path.to_string_lossy().replace('\\', "/"),
    );
    let out = Command::new("node")
        .args(["--input-type=module", "-e", &script])
        .output()
        .expect("run node wasm");
    assert!(
        out.status.success(),
        "wasm run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = fs::remove_dir_all(&dir);
    String::from_utf8(out.stdout).expect("utf8 stdout")
}

fn assert_all_engines_stdout(name: &str, src: &str, expected: &str) {
    let mir = compile_checked(name, src, PointerWidth::W64);
    assert_eq!(run_vm_stdout(&mir), expected, "{name}: vm mismatch");
    assert_eq!(run_jit_stdout(&mir), expected, "{name}: jit mismatch");
    assert_eq!(run_native_stdout(&mir), expected, "{name}: native mismatch");
    assert_eq!(run_wasm_stdout(src, name), expected, "{name}: wasm mismatch");
}

#[test]
fn blind_partial_init_and_failing_cleanup_lifo_counts() {
    let src = r#"
@copy
struct StepErr {
    code: i32,
}

fn acquire(step: i32, fail_at: i32, mut log: Vec<i32>) -> Result<i32, StepErr> {
    if step == fail_at {
        log.push(-step)
        Err(StepErr { code: step })
    } else {
        log.push(step)
        Ok(step * 10)
    }
}

fn failing_close(id: i32, mut log: Vec<i32>) -> Result<(), StepErr> {
    log.push(100 + id)
    Err(StepErr { code: 900 + id })
}

fn run_pipeline(fail_at: i32, fail_cleanup: bool, mut log: Vec<i32>) -> Result<i32, StepErr> {
    let r1 = acquire(1, fail_at, mut log)?
    defer {
        if fail_cleanup {
            let _ = failing_close(1, mut log)
        } else {
            log.push(100 + 1)
        }
    }
    errdefer { log.push(200 + 1) }

    let r2 = acquire(2, fail_at, mut log)?
    defer {
        if fail_cleanup {
            let _ = failing_close(2, mut log)
        } else {
            log.push(100 + 2)
        }
    }
    errdefer { log.push(200 + 2) }

    let r3 = acquire(3, fail_at, mut log)?
    defer { log.push(100 + 3) }
    errdefer { log.push(200 + 3) }

    Ok(r1 + r2 + r3)
}

fn fmt_log(log: Vec<i32>) -> String {
    let mut s = String.new()
    for i in 0..log.len() {
        if i > 0 { s.push_str(",") }
        s.push_str("{log[i]}")
    }
    s
}

pub fn main() {
    let mut l1: Vec<i32> = []
    let r1 = run_pipeline(1, false, mut l1)
    let c1 = match r1 { Ok(v) => v, Err(e) => -e.code }
    println("{c1}:{fmt_log(l1)}")

    let mut l2: Vec<i32> = []
    let r2 = run_pipeline(2, true, mut l2)
    let c2 = match r2 { Ok(v) => v, Err(e) => -e.code }
    println("{c2}:{fmt_log(l2)}")

    let mut l3: Vec<i32> = []
    let r3 = run_pipeline(3, true, mut l3)
    let c3 = match r3 { Ok(v) => v, Err(e) => -e.code }
    println("{c3}:{fmt_log(l3)}")

    let mut l4: Vec<i32> = []
    let r4 = run_pipeline(9, true, mut l4)
    let c4 = match r4 { Ok(v) => v, Err(e) => -e.code }
    println("{c4}:{fmt_log(l4)}")
}
"#;
    let expected = concat!(
        "-1:-1\n",
        "-2:1,-2,201,101\n",
        "-3:1,2,-3,202,102,201,101\n",
        "60:1,2,3,103,102,101\n",
    );
    assert_all_engines_stdout("l05_partial_init_cleanup", src, expected);
}

#[test]
fn blind_conditional_unreachable_and_nested_defer_counts() {
    let src = r#"
fn cond_case(reg: bool, early: bool, mut log: Vec<i32>) -> Result<i32, i32> {
    defer { log.push(1) }
    if reg {
        defer { log.push(2) }
        if early {
            return Err(10)
        }
        log.push(3)
    }
    errdefer { log.push(4) }
    if early {
        return Err(20)
        defer { log.push(999) }
    }
    Ok(5)
}

fn loop_case(mut log: Vec<i32>) -> i32 {
    let mut sum = 0
    for i in 0..4 {
        defer { log.push(10 + i) }
        if i == 1 { continue }
        if i == 3 { break }
        sum = sum + i
    }
    defer { log.push(99) }
    sum
}

fn fmt_log(log: Vec<i32>) -> String {
    let mut s = String.new()
    for i in 0..log.len() {
        if i > 0 { s.push_str(",") }
        s.push_str("{log[i]}")
    }
    s
}

pub fn main() {
    let mut a: Vec<i32> = []
    let _ = cond_case(true, true, mut a)
    println("a:{fmt_log(a)}")

    let mut b: Vec<i32> = []
    let _ = cond_case(false, true, mut b)
    println("b:{fmt_log(b)}")

    let mut c: Vec<i32> = []
    let _ = cond_case(true, false, mut c)
    println("c:{fmt_log(c)}")

    let mut d: Vec<i32> = []
    let s = loop_case(mut d)
    println("d:{s}:{fmt_log(d)}")
}
"#;
    let expected = concat!(
        "a:2,1\n",
        "b:4,1\n",
        "c:3,2,1\n",
        "d:2:10,11,12,13,99\n",
    );
    assert_all_engines_stdout("l05_cond_loop_defer", src, expected);
}

#[test]
fn blind_if_let_and_guarded_match_linear_runtime_cleanup_once() {
    let src = r#"
@linear
struct Handle {
    id: i32,
}

impl Handle {
    fn close(take self, mut log: Vec<i32>) -> i32 {
        let Handle { id } = self
        log.push(id)
        id
    }
}

fn get_res(ok: bool, id: i32) -> Result<Handle, i32> {
    if ok { Ok(Handle { id: id }) } else { Err(-id) }
}

fn check_if_let(ok: bool, id: i32, mut log: Vec<i32>) -> i32 {
    if let Ok(h) = get_res(ok, id) {
        h.close(mut log)
    } else {
        log.push(-1)
        0
    }
}

fn check_guarded(ok: bool, flag: bool, id: i32, mut log: Vec<i32>) -> i32 {
    match get_res(ok, id) {
        Ok(h) if flag => {
            log.push(100)
            h.close(mut log)
        }
        Ok(h) => {
            log.push(200)
            h.close(mut log)
        }
        _ => {
            log.push(300)
            0
        }
    }
}

fn fmt_log(log: Vec<i32>) -> String {
    let mut s = String.new()
    for i in 0..log.len() {
        if i > 0 { s.push_str(",") }
        s.push_str("{log[i]}")
    }
    s
}

pub fn main() {
    let mut log: Vec<i32> = []
    let r1 = check_if_let(true, 1, mut log)
    let r2 = check_if_let(false, 2, mut log)
    let r3 = check_guarded(true, true, 3, mut log)
    let r4 = check_guarded(true, false, 4, mut log)
    let r5 = check_guarded(false, true, 5, mut log)
    println("{r1},{r2},{r3},{r4},{r5}:{fmt_log(log)}")
}
"#;
    assert_all_engines_stdout(
        "l05_if_let_guarded_linear_rt",
        src,
        "1,0,3,4,0:1,-1,100,3,200,4,300\n",
    );
}

#[test]
fn blind_from_conversion_preserves_string_cause_chain_and_runs_defers() {
    let src = r#"
struct LowErr {
    code: i32,
    msg: String,
}

struct AppErr {
    layer: String,
    source_code: i32,
    source_msg: String,
}

trait From {
    fn from(e: LowErr) -> AppErr
}

impl From for AppErr {
    fn from(e: LowErr) -> AppErr {
        AppErr {
            layer: "app".to_string(),
            source_code: e.code,
            source_msg: e.msg.clone(),
        }
    }
}

type LowAlias = LowErr
type AppAlias = AppErr

fn leaf(fail: bool) -> Result<i32, LowAlias> {
    if fail {
        Err(LowErr { code: 42, msg: "disk full".to_string() })
    } else {
        Ok(7)
    }
}

fn middle(fail: bool, mut log: Vec<i32>) -> Result<i32, AppAlias> {
    defer { log.push(1) }
    errdefer { log.push(2) }
    let v = leaf(fail)?
    Ok(v + 1)
}

fn fmt_log(log: Vec<i32>) -> String {
    let mut s = String.new()
    for i in 0..log.len() {
        if i > 0 { s.push_str(",") }
        s.push_str("{log[i]}")
    }
    s
}

pub fn main() {
    let mut ok_log: Vec<i32> = []
    match middle(false, mut ok_log) {
        Ok(v) => println("ok:{v}:{fmt_log(ok_log)}"),
        Err(e) => println("bad:{e.source_code}"),
    }
    let mut err_log: Vec<i32> = []
    match middle(true, mut err_log) {
        Ok(v) => println("bad:{v}"),
        Err(e) => println("err:{e.layer}:{e.source_code}:{e.source_msg.as_str()}:{fmt_log(err_log)}"),
    }
}
"#;
    let expected = concat!(
        "ok:8:1\n",
        "err:app:42:disk full:2,1\n",
    );
    assert_all_engines_stdout("l05_from_string_chain", src, expected);
}

#[test]
fn diff_audit_generic_from_string_and_error_trace_overflow() {
    let src = r#"
use std.result.{ErrorTrace}

struct Wrap<E> {
    inner: E,
}

trait From<T> {
    fn from(e: T) -> Self
}

impl<T> From<T> for Wrap<T> {
    fn from(e: T) -> Wrap<T> {
        Wrap { inner: e }
    }
}

fn fail_str(bad: bool) -> Result<i32, String> {
    if bad { Err("boom".to_string()) } else { Ok(3) }
}

fn wrap_str(bad: bool) -> Result<i32, Wrap<String>> {
    let v = fail_str(bad)?
    Ok(v + 1)
}

fn fail_pair(bad: bool) -> Result<i32, (String, i32)> {
    if bad { Err(("pair-err".to_string(), 9)) } else { Ok(4) }
}

fn wrap_pair(bad: bool) -> Result<i32, Wrap<(String, i32)>> {
    let v = fail_pair(bad)?
    Ok(v + 1)
}

pub fn main() {
    match wrap_str(true) {
        Ok(v) => println("bad:{v}"),
        Err(w) => println("str:{w.inner.as_str()}"),
    }
    match wrap_pair(true) {
        Ok(v) => println("bad:{v}"),
        Err(w) => {
            let (s, n) = w.inner
            println("pair:{s.as_str()}:{n}")
        }
    }
    let t = ErrorTrace.new(7, 100)
        .push_step(101)
        .push_step(102)
        .push_step(103)
        .push_step(104)
        .push_step(105)
        .push_step(106)
        .push_step(107)
        .push_step(108)
        .push_step(109)
    let first = match t.steps[0] { Some(v) => v, None => -1 }
    let last = match t.steps[7] { Some(v) => v, None => -1 }
    let trunc = if t.truncated { 1 } else { 0 }
    println("trace:{t.cause}:{t.depth}:{trunc}:{first}:{last}")
}
"#;
    assert_all_engines_stdout(
        "l05_generic_from_str_and_trace",
        src,
        "str:boom\npair:pair-err:9\ntrace:7:8:1:100:107\n",
    );
}
