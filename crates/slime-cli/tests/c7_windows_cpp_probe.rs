//! A Windows C++ caller needs the stack probe from the same CRT as its archive.
use std::io::Write;
use std::process::{Command, Stdio};

const CALLER: &[u8] = br#"
struct Record { unsigned long sequence; unsigned char bytes[12288]; };
static_assert(sizeof(unsigned long) == 4, "Windows LLP64");
extern "C" Record load_record(unsigned long);
extern "C" unsigned long send_record(Record);
extern "C" unsigned long forward_record(unsigned long sequence) {
    auto record = load_record(sequence);
    record.bytes[sequence & 0x1fff] = 1;
    return send_record(record);
}
"#;

#[test]
fn cxx_aggregate_caller_selects_the_target_runtime() {
    for (target, expected) in [
        ("x86_64-pc-windows-msvc", "__chkstk"),
        ("x86_64-w64-windows-gnu", "___chkstk_ms"),
    ] {
        let mut clang = Command::new("clang++")
            .arg(format!("--target={target}"))
            .args(["-std=c++17", "-O2", "-x", "c++", "-S", "-", "-o", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("launch Clang++");
        clang
            .stdin
            .take()
            .expect("stdin")
            .write_all(CALLER)
            .expect("write caller");
        let out = clang.wait_with_output().expect("compile Windows caller");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let asm = String::from_utf8(out.stdout).expect("assembly");
        let probes: Vec<_> = asm
            .lines()
            .filter_map(|line| {
                let mut words = line.split_whitespace();
                if words.next()? != "callq" {
                    return None;
                }
                words.next().filter(|callee| callee.contains("chkstk"))
            })
            .collect();
        assert_eq!(probes, [expected], "{target}: {asm}");
    }
}
