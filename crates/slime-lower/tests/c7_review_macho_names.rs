//! An extra symbol at a Mach-O section boundary must not hide instructions.
use std::io::Write;
use std::process::{Command, Stdio};

fn pipe(tool: &str, args: &[&str], input: &[u8]) -> Vec<u8> {
    let mut process = Command::new(tool)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("launch LLVM tool");
    process
        .stdin
        .take()
        .expect("stdin")
        .write_all(input)
        .expect("pipe input");
    let output = process.wait_with_output().expect("LLVM tool output");
    assert!(output.status.success(), "{tool} failed");
    output.stdout
}

#[test]
fn macho_all_names_preserve_the_native_instruction_stream() {
    let obj = pipe(
        "clang",
        &[
            "-target",
            "arm64-apple-macos15",
            "-O3",
            "-x",
            "c",
            "-c",
            "-",
            "-o",
            "-",
        ],
        b"int first(int x){return x+3;} int next(int x){return x*5;}",
    );
    let disassemble =
        |args: &[&str]| String::from_utf8(pipe("llvm-objdump", args, &obj)).expect("disassembly");
    let plain = disassemble(&["-d", "-"]);
    let named = disassemble(&["-d", "--show-all-symbols", "-"]);
    assert!(named.contains("<_first>:") && named.contains("<_next>:"));
    let instructions = |text: &str| {
        text.lines()
            .filter(|line| {
                line.trim_start()
                    .split_once(':')
                    .is_some_and(|(address, _)| {
                        !address.is_empty() && address.chars().all(|c| c.is_ascii_hexdigit())
                    })
            })
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let expected = instructions(&plain);
    assert!(!expected.is_empty());
    assert_eq!(instructions(&named), expected);
}
