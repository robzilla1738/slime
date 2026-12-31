//! Native module finalization must survive lowering to the platform's object format.
use slime_llvm::{emit_module, CodegenOptions, OptLevel};
use slime_lower::{compile_to_mir_with_profile, verify_mir, BuildProfile};
use std::io::Write;
use std::process::{Command, Stdio};

fn with_channel(target: &str) -> String {
    let source = r#"
pub fn run() -> i32 {
    let queue: Chan<i32> = Chan.bounded(4usize)
    let _ = queue.send(1)
    queue.close()
    queue.len().to_i32()
}
"#;
    let mut mir = compile_to_mir_with_profile("pool", source, BuildProfile::Dev).expect("lower");
    verify_mir(&mut mir).expect("verify");
    let options = CodegenOptions {
        native_triple: target.to_string(),
        opt_level: OptLevel::O0,
        ..Default::default()
    };
    let ir = emit_module(&mir, &options).expect("emit").llvm_ir;
    let mut clang = Command::new("clang")
        .arg(format!("--target={target}"))
        .args([
            "-O0",
            "-Wno-override-module",
            "-x",
            "ir",
            "-S",
            "-",
            "-o",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start clang");
    clang
        .stdin
        .take()
        .expect("stdin")
        .write_all(ir.as_bytes())
        .expect("write IR");
    let output = clang.wait_with_output().expect("lower assembly");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("text assembly")
}

#[test]
fn win64_registers_an_unwindable_finalizer() {
    let asm = with_channel("x86_64-pc-windows-msvc");
    let (_, table) = asm.split_once(".CRT$XTX").expect("MSVC terminators");
    assert!(table.contains("__slime_destroy_default_pool"));
    let (_, function) = asm
        .split_once(".seh_proc __slime_destroy_default_pool")
        .expect("Win64 unwind record");
    let (body, _) = function
        .split_once(".seh_endproc")
        .expect("end of unwind record");
    assert!(body.contains(".seh_stackalloc"));
    assert!(body.contains("slime_task_pool_destroy"));
}

#[test]
fn elf_registers_the_finalizer_in_fini_array() {
    let asm = with_channel("x86_64-unknown-linux-gnu");
    let (_, table) = asm.split_once(".fini_array").expect("ELF finalizers");
    assert!(table.contains("__slime_destroy_default_pool"));
}
