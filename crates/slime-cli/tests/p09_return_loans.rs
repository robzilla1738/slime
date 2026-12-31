//! A native export preserves its Slime source set across the private adapter.
use std::{fs, process::Command};

fn run(cmd: &mut Command) {
    let output = cmd.output().unwrap();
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
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("loan.slime"),
        r#"
@export
pub fn pick(a: str, b: str, c: str, d: str, e: str) -> str from b, e {
    if a.len() + b.len() == c.len() + d.len() { e } else { b }
}
@export
pub fn rest(data: [u8]) -> [u8] from data { data[1usize..data.len()] }
@export
pub fn rows(data: [(u16,u32)]) -> [(u16,u32)] from data { data[1usize..data.len()] }
"#,
    )
    .unwrap();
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
    uint8_t bytes[] = {1,2,3};
    SlimeSlice_U8 view = rest((SlimeSlice_U8){bytes,3});
    assert(view.ptr == bytes+1 && view.len == 2 && view.ptr[1] == 3);
    SlimeTuple_U16_U32 pairs[] = {{1,3},{9,11},{17,21}};
    SlimeSlice_Tuple_U16_U32 part = rows((SlimeSlice_Tuple_U16_U32){pairs,3});
    assert(part.ptr == pairs+1 && part.len == 2);
    return 0;
}
"#,
    )
    .unwrap();
    let mut cc = Command::new(if cfg!(windows) { "clang" } else { "cc" });
    if cfg!(windows) {
        cc.args(["-target", slime_llvm::emit::host_triple()]);
    }
    let exe = if cfg!(windows) { "call.exe" } else { "call" };
    run(cc
        .current_dir(&root)
        .args(["-std=c11", "-Werror", "call.c", "libloan.a", "-o", exe]));
    run(&mut Command::new(root.join(exe)));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn adapter_never_invents_a_borrow_source() {
    let root = std::env::temp_dir().join(format!("return-loans-reject-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    for (source, code) in [
        ("-> str { b }", "E0409"),
        ("-> str from a { b }", "E0409"),
    ] {
        fs::write(
            root.join("bad.slime"),
            format!("@export pub fn pick(a:str, b:str) {source}"),
        )
        .unwrap();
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
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success() && err.contains(code), "{err}");
        assert!(!root.join("libbad.a").exists());
    }
    fs::remove_dir_all(root).unwrap();
}
