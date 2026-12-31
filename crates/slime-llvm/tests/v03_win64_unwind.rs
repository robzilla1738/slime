//! The Win64 trap handler uses longjmp through generated non-leaf SIMD frames.
use slime_llvm::simd::multiversion::default_tiers_for_triple;
use slime_llvm::simd::vec_elem::{SimdIsa, SimdTy, VecElemTy};
use slime_llvm::simd::vector_ops::{emit_fixed_vec_binop, VecBinOp};
use std::io::Write;
use std::process::{Command, Stdio};

fn filter(tool: &str, args: &[&str], input: &[u8]) -> Vec<u8> {
    let mut child = Command::new(tool)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("{tool}: {e}"));
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(input)
        .expect("write input");
    let out = child.wait_with_output().expect("wait for LLVM");
    assert!(
        out.status.success(),
        "{tool}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

#[test]
fn checked_division_has_a_real_win64_unwind_record() {
    let triple = "x86_64-pc-windows-msvc";
    let op = emit_fixed_vec_binop(
        "checked_div",
        SimdTy::new(VecElemTy::I8, 13).expect("13 lanes"),
        VecBinOp::CheckedDiv,
        SimdIsa::Avx2,
        triple,
        1,
    )
    .expect("checked division");
    let ir = format!(
        "target triple = \"{triple}\"\ndeclare void @__slime_trap(i32) noreturn nounwind\n{}\n{}\n{}\n",
        op.decls.into_iter().collect::<Vec<_>>().join("\n"), op.ir, op.attr_group,
    );
    let obj = filter(
        "clang",
        &[
            "--target=x86_64-pc-windows-msvc",
            "-O2",
            "-x",
            "ir",
            "-c",
            "-",
            "-o",
            "-",
        ],
        ir.as_bytes(),
    );
    let records =
        String::from_utf8(filter("llvm-readobj", &["--unwind", "-"], &obj)).expect("readobj text");
    assert!(records.contains("StartAddress: checked_div "), "{records}");
    assert!(records.contains("UnwindInfoAddress: .xdata"), "{records}");
}

#[test]
fn windows_multiversion_tiers_request_synchronous_unwind() {
    for triple in [
        "x86_64-pc-windows-msvc",
        "x86_64-pc-windows-gnu",
        "aarch64-pc-windows-msvc",
    ] {
        for tier in default_tiers_for_triple(triple, false) {
            let attrs = tier.llvm_target_attr_group(triple, 1);
            assert!(
                attrs.contains("uwtable(sync)"),
                "{triple} {tier:?}: {attrs}"
            );
        }
    }
}

#[test]
fn sysv_tiers_keep_their_existing_attributes() {
    let triple = "x86_64-unknown-linux-gnu";
    for tier in default_tiers_for_triple(triple, false) {
        assert!(!tier.llvm_target_attr_group(triple, 1).contains("uwtable"));
    }
}
