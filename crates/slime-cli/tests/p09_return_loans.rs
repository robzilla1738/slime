//! A native export preserves its Slime source set across the private adapter.
use std::{fs, process::Command};

fn run(cmd: &mut Command) {
    let output = cmd.output().expect("run command");
    assert!(
        output.status.success(),
        "{cmd:?} failed: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn native_caller_gets_the_original_text_and_projected_tail() {
    let root = std::env::temp_dir().join(format!("return-loans-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("create temp dir");
    fs::write(
        root.join("loan.slime"),
        r#"
@copy
pub struct Pair { pub first: i32, pub second: i32 }

@export
pub fn pick(a: str, b: str, c: str, d: str, e: str) -> str from b, e {
    if a.len() + b.len() == c.len() + d.len() { e } else { b }
}
@export
pub fn pick_after_record(p: Pair, a: str, b: str) -> str from a, b {
    if p.first > p.second { a } else { b }
}
@export
pub fn rest(data: [u8]) -> [u8] from data { data[1usize..data.len()] }
@export
pub fn rows(data: [(u16,u32)]) -> [(u16,u32)] from data { data[1usize..data.len()] }
@export
pub fn pick_mut(a: [u8], mut b: [u8], c: [u8], mut d: [u8]) -> [u8] from b, d {
    if a.len() >= c.len() {
        b[1usize] = 99u8
        b[1usize..b.len()]
    } else {
        d[2usize] = 77u8
        d[1usize..d.len()]
    }
}
@export
pub fn row_text(data: [(u16, str)], fallback: str) -> str from data, fallback {
    if data.len() > 0usize && data[0].0 == 9u16 { data[0].1 } else { fallback }
}
@export
pub fn pair_text(a: str, b: str) -> (str, str) from a, b { (a, b) }
"#,
    )
    .expect("write file");
    run(Command::new(env!("CARGO_BIN_EXE_slime"))
        .current_dir(&root)
        .args([
            "build",
            "loan.slime",
            "--lib",
            "--target",
            "native",
            "--release",
            "--out",
            ".",
        ]));
    fs::write(
        root.join("call.c"),
        r#"
#include "loan.h"
#include <assert.h>
int main(void) {
    SlimeStr a = {"a",1}, b = {"b\0c",3}, e = {"e",1};
    SlimeStr x = pick(a,b,b,a,e), y = pick(a,b,b,b,e);
    assert(x.ptr == e.ptr && x.len == 1);
    assert(y.ptr == b.ptr && y.len == 3);
    SlimeStr p1 = pick_after_record((Pair){2,1}, a, e);
    SlimeStr p2 = pick_after_record((Pair){1,2}, a, e);
    assert(p1.ptr == a.ptr && p1.len == 1);
    assert(p2.ptr == e.ptr && p2.len == 1);
    uint8_t bytes[] = {1,2,3};
    SlimeSlice_U8 view = rest((SlimeSlice_U8){bytes,3});
    assert(view.ptr == bytes+1 && view.len == 2 && view.ptr[1] == 3);
    SlimeTuple_U16_U32 pairs[] = {{1,3},{9,11},{17,21}};
    SlimeSlice_Tuple_U16_U32 part = rows((SlimeSlice_Tuple_U16_U32){pairs,3});
    assert(part.ptr == pairs+1 && part.len == 2);
    uint8_t left[] = {10,20,30}, right[] = {40,50,60};
    SlimeSlice_U8 mb = pick_mut((SlimeSlice_U8){bytes,3}, (SlimeMutSlice_U8){left,3}, (SlimeSlice_U8){bytes,2}, (SlimeMutSlice_U8){right,3});
    assert(mb.ptr == left+1 && mb.len == 2 && left[1] == 99 && right[2] == 60);
    SlimeSlice_U8 md = pick_mut((SlimeSlice_U8){bytes,1}, (SlimeMutSlice_U8){left,3}, (SlimeSlice_U8){bytes,2}, (SlimeMutSlice_U8){right,3});
    assert(md.ptr == right+1 && md.len == 2 && right[2] == 77);
    SlimeTuple_U16_Str text_rows[] = {{9, b}, {4, e}};
    SlimeStr rt = row_text((SlimeSlice_Tuple_U16_Str){text_rows,2}, a);
    assert(rt.ptr == b.ptr && rt.len == 3);
    SlimeTuple_U16_Str other_rows[] = {{4, b}};
    SlimeStr rf = row_text((SlimeSlice_Tuple_U16_Str){other_rows,1}, e);
    assert(rf.ptr == e.ptr && rf.len == 1);
    SlimeTuple_Str_Str both = pair_text(b, e);
    assert(both._0.ptr == b.ptr && both._0.len == 3);
    assert(both._1.ptr == e.ptr && both._1.len == 1);
    return 0;
}
"#,
    )
    .expect("write file");
    let mut cc = Command::new(if cfg!(windows) { "clang" } else { "cc" });
    if cfg!(windows) {
        cc.args(["-target", slime_llvm::emit::host_triple()]);
    }
    let exe = if cfg!(windows) { "call.exe" } else { "call" };
    run(cc
        .current_dir(&root)
        .args(["-std=c11", "-Werror", "call.c", "libloan.a", "-o", exe]));
    run(&mut Command::new(root.join(exe)));
    fs::remove_dir_all(root).expect("remove temp dir");
}

#[test]
fn vm_jit_and_native_agree_on_borrowed_returns() {
    let root = std::env::temp_dir().join(format!("return-loans-engines-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("create temp dir");
    let src = root.join("engines.slime");
    fs::write(
        &src,
        r#"
@copy
pub struct Pair { pub first: i32, pub second: i32 }

@export
pub fn pick(a: str, b: str, c: str, d: str, e: str) -> str from b, e {
    if a.len() + b.len() == c.len() + d.len() { e } else { b }
}
@export
pub fn pick_after_record(p: Pair, a: str, b: str) -> str from a, b {
    if p.first > p.second { a } else { b }
}
@export
pub fn rest(data: [u8]) -> [u8] from data { data[1usize..data.len()] }
@export
pub fn rows(data: [(u16,u32)]) -> [(u16,u32)] from data { data[1usize..data.len()] }
@export
pub fn pick_mut(a: [u8], mut b: [u8], c: [u8], mut d: [u8]) -> [u8] from b, d {
    if a.len() >= c.len() {
        b[1usize] = 99u8
        b[1usize..b.len()]
    } else {
        d[2usize] = 77u8
        d[1usize..d.len()]
    }
}
@export
pub fn row_text(data: [(u16, str)], fallback: str) -> str from data, fallback {
    if data.len() > 0usize && data[0].0 == 9u16 { data[0].1 } else { fallback }
}
@export
pub fn pair_text(a: str, b: str) -> (str, str) from a, b { (a, b) }

pub fn main() -> i32 {
    let a = "a"
    let b = "bcd"
    let e = "e"
    let x = pick(a, b, b, a, e)
    let y = pick(a, b, b, b, e)
    if x != "e" || y != "bcd" { return 1 }
    if pick_after_record(Pair { first: 2, second: 1 }, a, e) != "a" { return 2 }
    if pick_after_record(Pair { first: 1, second: 2 }, a, e) != "e" { return 3 }
    let bytes: [u8; 3] = [1u8, 2u8, 3u8]
    let v = rest(bytes)
    if v.len() != 2usize || v[0] != 2u8 || v[1] != 3u8 { return 4 }
    let pairs: [(u16, u32); 3] = [(1u16, 3u32), (9u16, 11u32), (17u16, 21u32)]
    let part = rows(pairs)
    if part.len() != 2usize || part[0].0 != 9u16 || part[1].1 != 21u32 { return 5 }
    let mut left: [u8; 3] = [10u8, 20u8, 30u8]
    let mut right: [u8; 3] = [40u8, 50u8, 60u8]
    let mb = pick_mut(bytes[0usize..3usize], mut left[0usize..3usize], bytes[0usize..2usize], mut right[0usize..3usize])
    if mb.len() != 2usize || mb[0] != 99u8 || left[1] != 99u8 || right[2] != 60u8 { return 6 }
    let md = pick_mut(bytes[0usize..1usize], mut left[0usize..3usize], bytes[0usize..2usize], mut right[0usize..3usize])
    if md.len() != 2usize || md[1] != 77u8 || right[2] != 77u8 { return 8 }
    let text_rows: [(u16, str); 2] = [(9u16, b), (4u16, e)]
    if row_text(text_rows, a) != "bcd" { return 10 }
    let other_rows: [(u16, str); 1] = [(4u16, b)]
    if row_text(other_rows, e) != "e" { return 11 }
    let both = pair_text(b, e)
    if both.0 != "bcd" || both.1 != "e" { return 12 }
    0
}
"#,
    )
    .expect("write file");
    for backend in ["vm", "jit"] {
        run(Command::new(env!("CARGO_BIN_EXE_slime"))
            .current_dir(&root)
            .args([
                "run",
                src.to_str().expect("utf8 path"),
                "--backend",
                backend,
                "--no-record",
                "--io-mode",
                "memory",
            ]));
    }
    let out_dir = root.join("native_out");
    run(Command::new(env!("CARGO_BIN_EXE_slime"))
        .current_dir(&root)
        .args([
            "build",
            src.to_str().expect("utf8 path"),
            "--target",
            "native",
            "--release",
            "--out",
            out_dir.to_str().expect("utf8 path"),
        ]));
    let exe = if cfg!(windows) {
        out_dir.join("engines.exe")
    } else {
        out_dir.join("engines")
    };
    run(&mut Command::new(exe));
    fs::remove_dir_all(root).expect("remove temp dir");
}

#[test]
fn adapter_never_invents_a_borrow_source() {
    let root = std::env::temp_dir().join(format!("return-loans-reject-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("create temp dir");
    for (source, code) in [
        ("@export pub fn pick(a:str, b:str) -> str { b }", "E0409"),
        ("@export pub fn pick(a:str, b:str) -> str from a { b }", "E0409"),
        ("@export pub fn pick(a:str, b:str) -> (str, str) from a { (a, b) }", "E0409"),
        ("@export pub fn pick(mut a:[u8], mut b:[u8]) -> [u8] from a { b }", "E0409"),
        ("@export pub fn pick(a:mut [u8], b:mut [u8]) -> mut [u8] from a { b }", "E0409"),
        ("@export pub fn pick(a:[u8], b:[u8]) -> mut [u8] from a { a }", "E0409"),
        ("@export pub fn pick(a:[u8]) -> [u8] from a { let buf: [u8; 2] = [65u8, 66u8]\n let _ = a\n buf[0usize..2usize] }", "E0409"),
    ] {
        fs::write(root.join("bad.slime"), source).expect("write negative case");
        let out = Command::new(env!("CARGO_BIN_EXE_slime"))
            .current_dir(&root)
            .args([
                "build",
                "bad.slime",
                "--target",
                "native",
                "--lib",
                "--out",
                ".",
            ])
            .output()
            .expect("run slime build");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success() && err.contains(code), "{source}\n{err}");
        assert!(!root.join("libbad.a").exists());
    }
    fs::remove_dir_all(root).expect("remove temp dir");
}
