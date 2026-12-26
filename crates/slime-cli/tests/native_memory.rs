//! Check the trusted memory ABI in an actual native executable.
#![cfg(all(target_pointer_width = "64", target_endian = "little", unix))]

use std::fs;
use std::path::Path;
use std::process::Command;

#[test]
fn native_arguments_and_packed_byte_buffers() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("native-memory");
    fs::create_dir_all(&dir).expect("scratch directory");
    let source = dir.join("bytes.slime");
    fs::write(
        &source,
        r#"@!trusted
extern "c" fn slime_slice_address(data: [u8]) -> usize
extern "c" fn slime_mut_address(mut data: [u8]) -> usize
extern "c" fn slime_peek8(address: usize) -> u8
extern "c" fn slime_peek64(address: usize) -> u64
extern "c" fn slime_load64(data: [u8], pos: usize) -> u64
extern "c" fn slime_eq_mask32(data: [u8], pos: usize, byte: u8) -> u32
extern "c" fn slime_lt_mask32(data: [u8], pos: usize, byte: u8) -> u32

fn main(argc: i32, argv: usize) -> i32 {
    let mut buf = [0u8; 131072]
    buf[1] = 200u8
    buf[32] = 200u8
    let addr = slime_mut_address(mut buf)
    if addr != slime_slice_address(buf) || slime_peek8(addr + 1usize) != 200u8 { return 1 }
    if slime_peek64(addr + 1usize) != 200u64 { return 2 }
    if slime_eq_mask32(buf, 1usize, 200u8) != 2147483649u32 { return 3 }
    if slime_lt_mask32(buf, 1usize, 200u8) != 2147483646u32 { return 5 }
    if slime_lt_mask32(buf, 1usize, 0u8) != 0u32 { return 6 }
    if slime_load64(buf, 1usize) != 200u64 || slime_load64(buf, 25usize) != 14411518807585587200u64 { return 7 }
    if argc == 1 { return slime_eq_mask32(buf, 131041usize, 0u8).to_i32() }
    if argc == 2 { return slime_eq_mask32(buf[0usize..31usize], 0usize, 0u8).to_i32() }
    if argc == 4 { return slime_eq_mask32(buf, 18446744073709551615usize, 0u8).to_i32() }
    if argc == 5 { return slime_lt_mask32(buf, 131041usize, 1u8).to_i32() }
    if argc == 6 { return slime_load64(buf, 131065usize).to_i32() }
    if argc == 7 { return slime_load64(buf[0usize..7usize], 0usize).to_i32() }
    if argc == 8 { return slime_load64(buf, 18446744073709551615usize).to_i32() }
    if slime_peek8(slime_peek64(argv + 8usize).to_usize()) != 65u8 { return 4 }
    0
}
"#,
    )
    .expect("write program");
    let build = Command::new(env!("CARGO_BIN_EXE_slime"))
        .arg("build")
        .arg(&source)
        .args(["--target", "native", "--release", "--emit-llvm", "-o"])
        .arg(&dir)
        .output()
        .expect("build byte probe");
    assert!(build.status.success(), "{build:?}");
    let ir = fs::read_to_string(dir.join("bytes.ll")).expect("read LLVM");
    assert!(!ir.contains("insertvalue [131072 x"), "expanded buffer");
    let run = |args: &[&str]| {
        Command::new(dir.join("bytes"))
            .args(args)
            .status()
            .expect("run byte probe")
            .code()
    };
    assert_eq!(run(&["A", "B"]), Some(0));
    assert_eq!(run(&["B", "A"]), Some(4));
    for count in [0, 1, 3, 4, 5, 6, 7] {
        assert_eq!(
            run(&["A"; 7][..count]),
            Some(103),
            "expected an out-of-bounds trap for {count} arguments"
        );
    }
}

#[test]
fn native_memory_requires_trust_and_exact_byte_types() {
    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join("bad_memory_signature.slime");
    for (source, diagnostic) in [
        (
            r#"extern "c" fn slime_peek8(address: usize) -> u8"#,
            "E0221",
        ),
        (
            r#"@!trusted
extern "c" fn slime_mut_address(data: [u8]) -> usize"#,
            "E0301",
        ),
        (
            r#"@!trusted
extern "c" fn slime_eq_mask32(data: [u16], pos: usize, byte: u8) -> u32"#,
            "E0301",
        ),
        (
            r#"@!trusted
extern "c" fn slime_lt_mask32(data: [u8], pos: usize, byte: u16) -> u32"#,
            "E0301",
        ),
        (
            r#"@!trusted
extern "c" fn slime_load64(data: [u8], pos: u64) -> u64"#,
            "E0301",
        ),
        (
            r#"@!trusted
extern "c" fn slime_peek8(address: usize) -> u32"#,
            "E0301",
        ),
    ] {
        fs::write(&file, source).expect("write invalid program");
        let checked = Command::new(env!("CARGO_BIN_EXE_slime"))
            .arg("check")
            .arg(&file)
            .output()
            .expect("check invalid extern");
        assert!(!checked.status.success(), "accepted {source}");
        assert!(
            String::from_utf8_lossy(&checked.stderr).contains(diagnostic),
            "{checked:?}"
        );
    }
}
