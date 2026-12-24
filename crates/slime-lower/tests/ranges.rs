//! Exact range iteration across carrier widths and adapter orders.
use slime_check::PointerWidth;
use slime_cranelift::{CraneliftError, JitOptions, LiveSession};
use slime_llvm::{compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{compile_to_mir_for_target, verify_mir, BuildProfile};
use slime_mir::TrapCode;
use slime_vm::{Value, Vm, VmError};
use std::{fs, process::Command};

const SOURCE: &str = r#"
fn digits(r: Range<u32>) -> u32 {
    let mut n = 0u32
    for i in r { n = n * 10u32 + i }
    n
}
pub fn loops() -> u32 {
    let r: Range<u32> = 0u32..8u32
    assert digits(r.step_by(3u32).rev()) == 630u32
    assert digits(r.rev().step_by(3u32)) == 741u32
    let mut passes = 0u32
    for k in (-128i8..=127i8).step_by(51u32).rev() {
        if k == -128i8 { continue }
        passes += 1u32
    }
    assert passes == 5u32
    let span = (0u64..=18446744073709551615u64).step_by(18446744073709551615u64)
    for x in span.rev() {
        if x == 18446744073709551615u64 { passes += 1u32 }
        if x == 0u64 { passes += 1u32 }
    }
    assert passes == 7u32
    for j in (9u32..1u32).rev().step_by(3) { passes += 1u32 }
    for j in (1u32..1u32).rev() { passes += 1u32 }
    for j in (4294967295u32..=4294967295u32).rev() { passes += 1u32 }
    passes
}
pub fn stepped(k: i32) -> u32 {
    digits((1u32..=9u32).step_by(k).rev())
}
"#;

#[test]
fn ranges_across_widths_and_adapter_orders() {
    for width in [PointerWidth::W32, PointerWidth::W64] {
        let mut m = compile_to_mir_for_target("ranges", SOURCE, BuildProfile::Release, width)
            .expect("lower");
        verify_mir(&mut m).expect("verify");
        let mut vm = Vm::new(&m);
        let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("jit");
        for (name, args, expected) in [
            ("loops", vec![], 8),
            ("stepped", vec![Value::I32(2)], 97531),
            ("stepped", vec![Value::I32(10)], 1),
        ] {
            assert_eq!(
                vm.call_by_name(name, args.clone()),
                Ok(Value::U32(expected))
            );
            assert_eq!(
                jit.call_by_name(name, args).expect("jit run"),
                Value::U32(expected)
            );
        }
        for k in [0, -1] {
            assert!(matches!(
                vm.call_by_name("stepped", vec![Value::I32(k)]),
                Err(VmError::Trap {
                    code: TrapCode::InvalidRefinement,
                    ..
                })
            ));
            assert!(matches!(
                jit.call_by_name("stepped", vec![Value::I32(k)]),
                Err(CraneliftError::Trap {
                    code: TrapCode::InvalidRefinement,
                    ..
                })
            ));
        }
        if width == PointerWidth::W32 {
            let opts = CodegenOptions {
                target: Target::Wasm32,
                opt_level: OptLevel::Oz,
                wasm_exports: vec!["loops".into(), "stepped".into()],
                ..Default::default()
            };
            let emitted = emit_module(&m, &opts).expect("emit");
            let path = std::env::temp_dir().join(format!("ranges-{}.wasm", std::process::id()));
            let wasm = compile_wasm(&emitted.llvm_ir, &path, &opts).expect("compile");
            let result=Command::new("node").arg("-e").arg(r#"
                const assert=require('node:assert/strict');
                const m=new WebAssembly.Module(require('node:fs').readFileSync(process.argv[1]));
                const e=new WebAssembly.Instance(m).exports;
                assert.equal(e.loops(),8);
                assert.equal(e.stepped(2),97531);
                assert.throws(()=>e.stepped(0), WebAssembly.RuntimeError);
                assert.equal(new DataView(e.memory.buffer).getUint32(e.__slime_trap_code.value,true),15);
            "#).arg(wasm.path).output().expect("node");
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            fs::remove_file(path).expect("cleanup");
        }
    }
}

#[test]
fn invalid_range_types_and_adapters_fail_at_check_time() {
    for src in [
        "fn bad(r: Range<bool>) {}",
        "fn bad(r: Range<u32, i32>) {}",
        "fn bad() { let _ = (1..2).step_by(1.5f32) }",
        "fn bad() { let _ = (1..2).rev(2) }",
        "fn bad() { let _ = (1..2).step_by() }",
    ] {
        assert!(slime_lower::compile_source(src).is_err(), "{src}");
    }
}
