//! Regressions for freestanding codegen and trap recovery in reused instances.
use slime_llvm::{compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::compile_to_mir;
use slime_mir::{verify_all, TrapCode};
use slime_vm::{Value, Vm, VmConfig, VmError};
use std::{fs, process::Command};

#[test]
fn repeated_traps_do_not_consume_call_depth() {
    let mut m = compile_to_mir(
        "recover",
        r#"
        fn divide(x: i32, y: i32) -> i32 { x / y }
        pub fn outer(x: i32, y: i32) -> i32 { divide(x, y) }
    "#,
    )
    .expect("lower");
    verify_all(&mut m).expect("verify");
    let mut vm = Vm::with_config(
        &m,
        VmConfig {
            max_call_depth: 2,
            ..VmConfig::default()
        },
    );
    for _ in 0..10 {
        let err = vm
            .call_by_name("outer", vec![Value::I32(5), Value::I32(0)])
            .expect_err("trap");
        assert!(
            matches!(
                err,
                VmError::Trap {
                    code: TrapCode::DivideByZero,
                    ..
                }
            ),
            "{err}"
        );
        assert_eq!(
            vm.call_by_name("outer", vec![Value::I32(15), Value::I32(3)]),
            Ok(Value::I32(5))
        );
    }
}

#[test]
fn standalone_checked_and_saturating_mul64() {
    let mut m = compile_to_mir(
        "multiply",
        r#"
        pub fn signed(x: i64, y: i64) -> i64 { x * y }
        pub fn unsigned(x: u64, y: u64) -> u64 { x * y }
        pub fn ssat(x: i64, y: i64) -> i64 { x.saturating_mul(y) }
        pub fn usat(x: u64, y: u64) -> u64 { x.saturating_mul(y) }
    "#,
    )
    .expect("lower");
    verify_all(&mut m).expect("verify");
    let dir = std::env::temp_dir().join(format!("slime-products-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("scratch");
    for opt_level in [OptLevel::O0, OptLevel::O2, OptLevel::O3, OptLevel::Oz] {
        let opts = CodegenOptions {
            target: Target::Wasm32,
            opt_level,
            wasm_exports: ["signed", "unsigned", "ssat", "usat"]
                .map(String::from)
                .to_vec(),
            ..Default::default()
        };
        let ir = emit_module(&m, &opts).expect("emit");
        let wasm = compile_wasm(&ir.llvm_ir, &dir.join("multiply.wasm"), &opts).expect("link");
        let result = Command::new("node")
            .arg("-e")
            .arg(
                r#"
            const assert = require('node:assert/strict');
            const m = new WebAssembly.Module(require('node:fs').readFileSync(process.argv[1]));
            assert.deepEqual(WebAssembly.Module.imports(m), []);
            const e = new WebAssembly.Instance(m).exports;
            const u = x => BigInt.asUintN(64, x);
            const top = 1n << 63n;
            const inputs = [-top,-top+1n,-4294967297n,-3037000500n,-2n,-1n,0n,1n,2n,3037000499n,
                3037000500n,4294967295n,4294967296n,4294967297n,top-1n];
            const data = new DataView(e.memory.buffer), code = e.__slime_trap_code.value;
            for (const x of inputs) for (const y of inputs) for (const signed of [true,false]) {
                const [min,max,prod,check,sat] = signed
                    ? [-top,top-1n,x*y,e.signed,e.ssat]
                    : [0n,2n*top-1n,u(x)*u(y),e.unsigned,e.usat];
                const val = f => signed ? f(x,y) : u(f(x,y));
                data.setInt32(code,0,true);
                if (prod < min || prod > max) {
                    assert.throws(()=>val(check),WebAssembly.RuntimeError);
                    assert.equal(data.getInt32(code,true),1);
                } else {
                    assert.equal(val(check),prod);
                }
                assert.equal(val(sat),prod<min ? min : prod>max ? max : prod);
            }
        "#,
            )
            .arg(wasm.path)
            .output()
            .expect("node");
        assert!(
            result.status.success(),
            "{opt_level:?}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    fs::remove_dir_all(dir).expect("cleanup");
}

#[test]
fn inferred_wrapping_shift_counts_use_u32_and_the_source_width() {
    let mut m = compile_to_mir(
        "inferred_wrapping_shift",
        r#"
        pub fn wide(x: i64) -> i64 { x.wrapping_shl(66) }
        pub fn narrow(x: i8) -> i8 { x.wrapping_shr(9) }
    "#,
    )
    .expect("lower");
    verify_all(&mut m).expect("verify");
    let mut vm = Vm::new(&m);
    assert_eq!(
        vm.call_by_name("wide", vec![Value::I64(3)]),
        Ok(Value::I64(12))
    );
    assert_eq!(
        vm.call_by_name("narrow", vec![Value::I32(-128)]),
        Ok(Value::I32(-64))
    );
}
