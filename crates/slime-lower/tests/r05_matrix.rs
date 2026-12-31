//! Lifetime and byte-stride cases generated from the same source for each backend.
use slime_check::PointerWidth;
use slime_cranelift::{JitOptions, LiveSession, VerifyMode};
use slime_llvm::{compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{compile_to_mir_for_target_with_edition, verify_mir, BuildProfile};
use slime_syntax::Edition;
use slime_vm::{Value, Vm};
use std::{fs, path::PathBuf, process::Command};

const CASES: &[(&str, &str)] = &[
    (r#"String.from("猫é").as_str()"#, "text"),
    (r#"String.from(" 猫é ").trim()"#, "text"),
    (r#"String.from("  猫é").trim_start()"#, "text"),
    (r#"String.from("猫é  ").trim_end()"#, "text"),
    (r#"String.from("a|猫é||").split("|")[1usize]"#, "text"),
    (
        r#"String.from("a| 猫é |b").as_str().split("|")[1usize].trim()"#,
        "text",
    ),
    (r#"String.from("a\r\n猫é\n").lines()[1usize]"#, "text"),
    (r#"String.from("a猫éb").as_str()[1usize..6usize]"#, "text"),
    (r#"String.from("猫é").bytes()"#, "bytes_ok"),
    (r#"String.from("猫é").as_str().as_bytes()"#, "bytes_ok"),
    (
        r#"String.from("a猫éb").slice(StrSpan.new(1u32, 5u32))"#,
        "text",
    ),
    (
        r#"String.from("a猫éb").slice(StrSpan64.new(1u64, 5u64))"#,
        "text",
    ),
    (
        r#"String.from("a猫éb").bytes().slice(ByteSpan.new(1u32, 5u32))"#,
        "bytes_ok",
    ),
    (r#"String.from("|猫é").split_once("|")"#, "pair"),
];

const HELPERS: &str = r#"
fn text(s: str) -> bool { s == "猫é" }
fn bytes_ok(s: [u8]) -> bool {
    s.len() == 5usize && s[0usize] == 231u8 && s[1usize] == 140u8 &&
    s[2usize] == 171u8 && s[3usize] == 195u8 && s[4usize] == 169u8
}
fn pair(p: Option<(str, str)>) -> bool {
    if let Some((left, right)) = p { return left == "" && text(right) }
    false
}

pub fn controls() -> i32 {
    let raw = String.from("one||猫é|")
    let fields = raw.split("|")
    if fields.len() != 4usize || fields[1usize] != "" || fields[3usize] != "" { return 1 }
    if !text(fields[2usize]) { return 2 }
    let saved = String.from("one\n 猫é \n").lines()[1usize].trim().to_string()
    let more = String.from("one|猫é").split("|")
    if !text(more[1usize]) || !text(saved.as_str()) { return 3 }
    let mut count = 0
    for line in String.from(" 猫é \n猫é\n").lines() {
        if !text(line.trim()) { return 4 }
        count += 1
    }
    if count != 2 { return 5 }
    0
}
"#;

fn matrix() -> String {
    let mut source = String::from(HELPERS);
    for (i, (expr, check)) in CASES.iter().enumerate() {
        let case = format!(
            r#"
pub fn case_{i}(take: bool) -> i32 {{
    if !{check}({expr}) {{ return 1 }}
    let saved = {expr}
    let churn = String.from("reuse storage")
    if churn.len() == 0usize || !{check}(saved) {{ return 2 }}
    let selected = if take {{ {expr} }} else {{ {expr} }}
    if !{check}(selected) {{ return 3 }}
    let choice = match take {{ true => {expr}, false => {expr}, }}
    if !{check}(choice) {{ return 4 }}
    let tuple = ({expr}, 4)
    if !{check}(tuple.0) {{ return 5 }}
    let mut index = 0
    while index < 3 {{
        if !{check}({expr}) {{ return 6 }}
        index += 1
    }}
    if take {{ return if {check}({expr}) {{ 0 }} else {{ 7 }} }}
    if {check}({expr}) {{ 0 }} else {{ 8 }}
}}
"#
        );
        source.push_str(&case);
    }
    source.push_str("pub fn run_cases() -> i32 {\n");
    for i in 0..CASES.len() {
        source.push_str(&format!(
            "    for take in [true, false] {{\n        let result = case_{i}(take)\n        if result != 0 {{ return {} + result }}\n    }}\n",
            (i + 1) * 10
        ));
    }
    source.push_str("    controls()\n}\n");
    source
}

fn compile(src: &str, width: PointerWidth) -> slime_mir::Module {
    let mut module =
        compile_to_mir_for_target_with_edition("r05", src, BuildProfile::Dev, width, Edition::V05)
            .expect("valid text operations");
    verify_mir(&mut module).expect("well-formed MIR");
    module
}

#[test]
fn borrowed_text_on_conditional_paths_remains_live() {
    let source = r#"
pub fn choose(take: bool) -> i32 {
    let view = if take { String.from(" xyz ").trim() } else { String.from(" ABC ").trim() }
    if take && view == "xyz" { return 1 }
    if !take && view == "ABC" { return 2 }
    0
}"#;
    let module = compile(source, PointerWidth::W64);
    let mut vm = Vm::new(&module);
    for (take, expected) in [(true, 1), (false, 2)] {
        assert_eq!(
            vm.call_by_name("choose", vec![Value::Bool(take)])
                .expect("VM"),
            Value::I32(expected)
        );
    }
}

#[test]
fn matrix_vm() {
    let source = matrix();
    let module = compile(&source, PointerWidth::W64);
    let mut vm = Vm::new(&module);
    assert_eq!(
        vm.call_by_name("run_cases", vec![]).expect("VM"),
        Value::I32(0)
    );
}

#[test]
fn matrix_jit() {
    let module = compile(&matrix(), PointerWidth::W64);
    let mut jit = LiveSession::new(
        module,
        JitOptions {
            verify_mode: VerifyMode::Full,
            verify_memory: true,
            ..Default::default()
        },
    )
    .expect("re-verify lowered MIR on JIT entry");
    assert_eq!(
        jit.call_by_name("run_cases", vec![]).expect("JIT"),
        Value::I32(0)
    );
}

fn workspace(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("r05_{}_{label}", std::process::id()));
    fs::create_dir_all(&dir).expect("workspace");
    dir
}

#[test]
fn matrix_wasm() {
    let module = compile(&matrix(), PointerWidth::W32);
    let opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        ..Default::default()
    };
    let ir = emit_module(&module, &opts).expect("Wasm IR");
    let dir = workspace("wasm");
    let bin = compile_wasm(&ir.llvm_ir, &dir.join("matrix.wasm"), &opts).expect("build Wasm");
    let run = Command::new("node")
        .arg("--input-type=module")
        .arg("-e")
        .arg(
            r#"
        import fs from "node:fs";
        const { instance } = await WebAssembly.instantiate(fs.readFileSync(process.argv[1]), {
            env: { __slime_trap(code) { throw new Error("trap " + code); } }
        });
        const result = instance.exports.run_cases();
        if (result !== 0) throw new Error("case " + result);
    "#,
        )
        .arg(bin.path)
        .output()
        .expect("run Wasm");
    assert!(run.status.success(), "{run:?}");
}

// Track Slime's allocations alone. The sanitizers additionally instrument the
// LLVM bodies themselves, including native loads from packed byte buffers.
const HARNESS: &str = r#"
#include <stdint.h>
#include <stdlib.h>
#include <stdio.h>
#ifdef _WIN32
#include <io.h>
#include <fcntl.h>
#endif

static uint64_t live;
void *r05_alloc(uint64_t bytes) {
    void *p = malloc(bytes);
    if (p) ++live;
    return p;
}
void r05_free(void *p) {
    if (p) --live;
    free(p);
}
void __slime_trap(int32_t code) {
    if (live) { fprintf(stderr, "outstanding at trap: %llu", (unsigned long long)live); exit(99); }
    exit(100 + code);
}
extern int32_t run_cases(void);
extern void failing_call(void);
extern void missing_line(void);
extern void split_codepoint(void);
extern void missing_bytes(void);
int main(int argc, char **argv) {
#ifdef _WIN32
    (void)_setmode(_fileno(stdout), _O_BINARY);
    (void)_setmode(_fileno(stderr), _O_BINARY);
#endif
    if (argc > 1) {
        if (*argv[1] == 'i') missing_line();
        else if (*argv[1] == 'r') split_codepoint();
        else if (*argv[1] == 'b') missing_bytes();
        else failing_call();
        return 98;
    }
    for (int i = 0; i < 3; ++i) {
        int32_t result = run_cases();
        if (result) return result;
        if (live) { fprintf(stderr, "outstanding: %llu", (unsigned long long)live); return 97; }
    }
    return 0;
}
"#;

#[test]
fn matrix_native_instrumented() {
    let mut source = matrix();
    source.push_str(
        r#"
pub fn missing_line() {
    let copy = String.from("one").lines()[8usize].to_string()
}
pub fn missing_bytes() {
    let n = String.from("a").bytes().slice(ByteSpan.new(0u32, 2u32)).len()
}
pub fn split_codepoint() {
    let copy = String.from("猫é").as_str()[2usize..5usize].to_string()
}
pub fn failing_call() {
    let saved = String.from(" 猫é ").trim()
    if text(saved) {
        let missing: Option<i32> = None
        let value = missing.expect("intentional trap")
    }
}
"#,
    );
    let module = compile(&source, PointerWidth::W64);
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        ..Default::default()
    };
    let ir = emit_module(&module, &opts).expect("native IR");
    let marked = ir
        .llvm_ir
        .replace("@malloc(", "@r05_alloc(")
        .replace("@free(", "@r05_free(");
    #[cfg(not(target_os = "windows"))]
    let marked = {
        let marked = marked.replace("attributes #0 = {", "attributes #0 = { sanitize_address ");
        assert!(marked.contains("sanitize_address"));
        marked
    };
    // Windows MSVC CI's clang has no linkable/runnable ASan+UBSan runtime
    // (LNK1181 / STATUS_ENTRYPOINT_NOT_FOUND); keep the non-ASan allocation
    // tracking and trap assertions on Windows without sanitizer instrumentation.
    assert!(marked.contains("call ptr @r05_alloc("));
    let dir = workspace("native");
    fs::write(dir.join("matrix.ll"), marked).expect("IR");
    fs::write(dir.join("main.c"), HARNESS).expect("harness");
    let mut clang = Command::new("clang");
    clang
        .current_dir(&dir)
        .args(["-O1", "-g", "-Wno-override-module", "matrix.ll", "main.c", "-o", "matrix"]);
    #[cfg(not(target_os = "windows"))]
    clang.args(["-fsanitize=address,undefined", "-fno-omit-frame-pointer"]);
    let build = clang.output().expect("clang");
    assert!(build.status.success(), "{build:?}");
    for (args, expected) in [
        (vec!["trap"], 105),
        (vec!["index"], 103),
        (vec!["range"], 103),
        (vec!["bytes"], 103),
        (vec![], 0),
    ] {
        let run = Command::new(dir.join("matrix"))
            .args(args)
            .env("ASAN_OPTIONS", "halt_on_error=1")
            .env("UBSAN_OPTIONS", "halt_on_error=1")
            .output()
            .expect("native harness");
        assert_eq!(run.status.code(), Some(expected), "{run:?}");
        let diagnostic: &[u8] = match expected {
            105 => b"trap Panic (5): file#0\n",
            103 => b"trap OutOfBounds (3): file#0\n",
            _ => b"",
        };
        assert_eq!(run.stderr, diagnostic, "{run:?}");
    }
}

#[test]
fn release_temporary_before_following_statement() {
    use slime_mir::Statement;
    let module = compile(
        r#"
pub fn probe() uses { Console } {
    println("one\ntwo".lines()[1usize])
    println(7)
}"#,
        PointerWidth::W64,
    );
    let function = module
        .functions
        .iter()
        .find(|f| f.name == "probe")
        .expect("probe");
    let print_block = function
        .blocks
        .iter()
        .find(|block| {
            block
                .stmts
                .iter()
                .filter(|s| matches!(s, Statement::Print { .. }))
                .count()
                == 2
        })
        .expect("print calls");
    let mut prints = print_block
        .stmts
        .iter()
        .enumerate()
        .filter_map(|(index, s)| matches!(s, Statement::Print { .. }).then_some(index));
    let first = prints.next().expect("first print");
    let second = prints.next().expect("second print");
    assert!(
        print_block.stmts[first + 1..second]
            .iter()
            .any(|s| matches!(s, Statement::Drop { .. })),
        "the intermediate lines table must drop after its final read and before the next statement"
    );
}

#[test]
fn copied_conditional_text_on_jit() {
    let source = r#"
fn pair(reverse: bool) -> String {
    let first = String.from(String.from("ignored|  λé  |tail").as_str().split("|")[1usize].trim())
    let other = if reverse {
        String.from("line0\n  β  \n").as_str().lines()[1usize].trim()
    } else {
        String.from("ignored,,again").as_str().split(",")[1usize]
    }
    let mut result = String.from(other)
    result.push_str(":")
    result.push_str(first.as_str())
    result
}

pub fn main() {
    for i in 0u32..12u32 {
        let value = pair(i % 2u32 == 0u32)
        println(value.as_str())
    }
}
"#;
    let module = compile(source, PointerWidth::W64);
    let mut jit = LiveSession::new(
        module,
        JitOptions {
            verify_mode: VerifyMode::Full,
            verify_memory: true,
            ..Default::default()
        },
    )
    .expect("re-verify lowered MIR on JIT entry");
    jit.call_by_name("main", vec![])
        .expect("repeated copied strings");
    assert_eq!(jit.take_stdout(), "β:λé\n:λé\n".repeat(6));
}
