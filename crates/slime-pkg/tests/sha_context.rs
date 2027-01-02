//! A white-box check against the independent locked Rust implementation.
use sha2::{Digest, Sha256};
use slime_lower::compile_to_mir;
use slime_mir::TrapCode;
use slime_vm::{Value, Vm};
use std::fmt::Write;

#[test]
fn sha256_matches_rust_and_clears_owned_state() {
    let mut src = include_str!("../../../std/crypto/src/lib.slime").to_string();
    src.push_str(
        r#"
pub fn check_context() {
    let mut ctx = Sha256.new()
    let mut msg = [0u8; 129]
    for i in 0usize..129usize { msg[i] = i.to_u8() }
"#,
    );
    let msg: Vec<u8> = (0u8..129).collect();
    for n in [0, 1, 55, 56, 63, 64, 65, 128, 129] {
        let expected = Sha256::digest(&msg[..n])
            .iter()
            .map(|b| format!("{b}u8"))
            .collect::<Vec<_>>()
            .join(",");
        let mid = n / 2;
        writeln!(
            src,
            r#"
    ctx.reset()
    assert !ctx.is_wiped()
    ctx.update(msg[0usize..{mid}usize])
    ctx.update(msg[{mid}usize..{n}usize])
    assert ct_eq_32(ctx.finish_wipe().bytes, [{expected}])
    assert ctx.is_wiped()
    assert ctx.total_len == 0u64 && ctx.buf_len == 0usize
    for word in ctx.h {{ assert word == 0u32 }}
    for byte in ctx.buf {{ assert byte == 0u8 }}
"#
        )
        .expect("generate digest oracle");
    }
    src.push_str(
        r#"
}
pub fn reject_update() {
    let mut ctx = Sha256.new()
    ctx.wipe()
    ctx.update([1u8])
}
pub fn reject_finish() {
    let mut ctx = Sha256.new()
    ctx.wipe()
    let digest = ctx.finish()
}
"#,
    );
    let mir = compile_to_mir("crypto", &src).expect("check white-box digest probe");
    let mut vm = Vm::new(&mir);
    vm.call_by_name("check_context", Vec::<Value>::new())
        .expect("check independent vectors");
    assert_eq!(vm.alloc_count, 0);
    for name in ["reject_update", "reject_finish"] {
        let trap = Vm::new(&mir)
            .call_by_name(name, vec![])
            .expect_err("cleared context requires reset");
        assert!(
            matches!(
                trap,
                slime_vm::VmError::Trap {
                    code: TrapCode::AssertFailed,
                    ..
                }
            ),
            "{name}"
        );
    }
}
