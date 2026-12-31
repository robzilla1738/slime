//! Windows probes a native frame before entering its first LLVM block.
//! The PE stack must fit that probe even near the cumulative Slime limit.
use slime_llvm::{compile_native, emit_module, CodegenOptions, OptLevel, Target, TrapMode};
use slime_mir::{ConstValue, Function, Module, Operand, Span, Terminator, Type};
use std::process::Command;

const FRAME: u32 = 1024 * 1024;

fn module() -> Module {
    let mut module = Module::new("windows_probe");
    let span = Span::synthetic();
    let mut f = Function::new("large_frame", Type::I32, span);
    f.is_pub = true;
    f.add_local(
        "bytes",
        Type::Array(Box::new(Type::U32), FRAME / 4),
        true,
        span,
    );
    let entry = f.add_block();
    f.block_mut(entry).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::I32(42)),
        span,
    });
    let id = module.add_function(f);
    module.entry_points.push(id);
    module
}

#[test]
fn single_large_frame_runs_and_has_room_for_the_guard() {
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        trap_mode: TrapMode::TrapCode,
        ..Default::default()
    };
    let ir = emit_module(&module(), &opts).expect("emit probe").llvm_ir;
    assert!(ir.contains("%__slime_saved_stack"), "missing stack guard");
    let bin = std::env::temp_dir().join(format!(
        "slime-c03-probe-{}{}",
        std::process::id(),
        std::env::consts::EXE_SUFFIX
    ));
    let harness =
        "extern int large_frame(void); int main(void) { return large_frame() == 42 ? 0 : 1; }";
    compile_native(&ir, &bin, &opts, Some(harness)).expect("link probe");
    if cfg!(target_os = "windows") {
        let image = std::fs::read(&bin).expect("read PE");
        let pe = u32::from_le_bytes(image[60..64].try_into().expect("PE offset")) as usize;
        assert_eq!(&image[pe..pe + 4], b"PE\0\0");
        let optional = pe + 24;
        let field = optional + 72;
        let reserve =
            match u16::from_le_bytes(image[optional..optional + 2].try_into().expect("PE magic")) {
                0x20b => {
                    u64::from_le_bytes(image[field..field + 8].try_into().expect("PE32+ reserve"))
                }
                0x10b => {
                    u32::from_le_bytes(image[field..field + 4].try_into().expect("PE32 reserve"))
                        as u64
                }
                magic => panic!("unexpected PE type {magic:#x}"),
            };
        assert!(
            reserve > slime_mir::DEFAULT_MAX_STACK_BYTES + u64::from(FRAME),
            "reserve {reserve}"
        );
    }
    let status = Command::new(&bin).status().expect("run probe");
    std::fs::remove_file(bin).expect("clean up probe");
    assert!(status.success(), "{status:?}");
}
