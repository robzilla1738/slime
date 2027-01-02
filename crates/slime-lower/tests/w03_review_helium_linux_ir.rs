//! Independent cross-target LLVM IR verification for `fork_gpu.rs` (`helium-linux-polish`).
//!
//! Asserts valid `st_mode` load/mask IR and `SIGPIPE` flags for `aarch64-apple-darwin`,
//! `x86_64-unknown-linux-gnu`, and `aarch64-unknown-linux-gnu`, runs `opt -passes=verify`
//! on every emitted POSIX module, and confirms zero helper IR on Windows native targets.

#[allow(dead_code)]
#[path = "support/t11_t12_parity.rs"]
mod support;

use std::io::Write;
use std::process::{Command, Stdio};

use slime_check::{Edition, PointerWidth};
use slime_llvm::{emit_module, CodegenOptions, OptLevel, Target};

const FORK_SRC: &str = r#"
@copy
struct Seed {
    bias: u32,
}

pub fn run_ir_check() -> u32 {
    let out = forks(Seed { bias: 7u32 }, 16u64) |mut s, i| {
        s.bias = s.bias.wrapping_add(i.to_u32())
    }
    out[0usize].bias.wrapping_add(out[15usize].bias)
}
"#;

fn verify_ir_with_opt(label: &str, ir: &str) {
    let mut child = Command::new("opt")
        .args(["-passes=verify", "-disable-output", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn opt -passes=verify");
    child
        .stdin
        .take()
        .expect("opt stdin")
        .write_all(ir.as_bytes())
        .expect("write ir to opt");
    let out = child.wait_with_output().expect("wait opt");
    assert!(
        out.status.success(),
        "{label}: opt -passes=verify failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn fork_gpu_st_mode_and_nosigpipe_ir_valid_across_targets() {
    let mir = support::compile_mir_opts(
        "fork_gpu_ir_cross_target",
        FORK_SRC,
        PointerWidth::W64,
        Edition::V05,
        None,
        false,
    );
    assert!(
        !mir.fork_gpu_kernels.is_empty(),
        "expected trap-free forks() kernel to be GPU-eligible"
    );

    let cases = [
        ("aarch64-apple-darwin", Some((4, "i16", true))),
        ("x86_64-unknown-linux-gnu", Some((24, "i32", false))),
        ("aarch64-unknown-linux-gnu", Some((16, "i32", false))),
        ("x86_64-pc-windows-msvc", None),
    ];

    for (triple, expected) in cases {
        let opts = CodegenOptions {
            target: Target::Native,
            native_triple: triple.to_owned(),
            opt_level: OptLevel::O0,
            ..Default::default()
        };
        let emitted = emit_module(&mir, &opts)
            .unwrap_or_else(|e| panic!("{triple}: emit_module failed: {e}"));
        let ir = &emitted.llvm_ir;

        match expected {
            None => {
                assert!(
                    !ir.contains("@__slime_fgpu_run"),
                    "{triple}: Windows target must not emit POSIX fork_gpu helpers"
                );
            }
            Some((st_off, st_ty, is_apple)) => {
                assert!(
                    ir.contains("@__slime_fgpu_run"),
                    "{triple}: expected @__slime_fgpu_run helper"
                );
                assert!(
                    !ir.lines().any(|l| l.contains("zext i32 ") && l.contains(" to i32")),
                    "{triple}: must never emit invalid no-op `zext i32 ... to i32`"
                );
                let off_line = format!("%sm_p = getelementptr i8, ptr %st_buf, i64 {st_off}");
                let load_line = format!("%sm_raw = load {st_ty}, ptr %sm_p, align 1");
                assert!(ir.contains(&off_line), "{triple}: missing `{off_line}`");
                assert!(ir.contains(&load_line), "{triple}: missing `{load_line}`");
                if is_apple {
                    assert!(
                        ir.contains("%sm_u32 = zext i16 %sm_raw to i32"),
                        "{triple}: expected i16->i32 zext"
                    );
                    assert!(
                        ir.contains("%sm_fmt = and i32 %sm_u32, 61440"),
                        "{triple}: expected masked %sm_u32"
                    );
                    assert!(
                        ir.contains("@setsockopt(i32 %s0, i32 65535, i32 4130"),
                        "{triple}: expected Darwin SO_NOSIGPIPE"
                    );
                    assert!(
                        ir.contains("@send(i32 %wfd, ptr %p, i64 %rem, i32 0)"),
                        "{triple}: expected Apple send(2) flags=0 with SO_NOSIGPIPE"
                    );
                } else {
                    assert!(
                        ir.contains("%sm_fmt = and i32 %sm_raw, 61440"),
                        "{triple}: expected direct i32 mask on %sm_raw"
                    );
                    assert!(
                        ir.contains("@send(i32 %wfd, ptr %p, i64 %rem, i32 16384)"),
                        "{triple}: expected Linux MSG_NOSIGNAL (16384) on send(2)"
                    );
                    assert!(
                        !ir.contains("call i32 @setsockopt("),
                        "{triple}: Linux must not call Darwin SO_NOSIGPIPE setsockopt"
                    );
                }
                verify_ir_with_opt(triple, ir);
            }
        }
    }
}
