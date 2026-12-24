//! Width-sensitive numeric methods agree across the VM, JIT and release WASM.
use slime_check::PointerWidth;
use slime_cranelift::{JitOptions, LiveSession};
use slime_llvm::{compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{compile_to_mir_for_target, verify_mir, BuildProfile};
use slime_vm::{Value, Vm};
use std::{fs, process::Command};

const SOURCE: &str = r#"
    @copy enum Direction { Left, Right }
    pub fn bits(x: u32) -> u32 {
        let offset = (x > 0u32).to_u32() + Direction.Right.to_u32() + 'b'.to_u32()
        offset + x.count_ones() + x.leading_zeros() + x.trailing_zeros()
    }
    pub fn fp(x: f32) -> u32 { x.to_bits() }
    pub fn fp64(x: f64) -> u64 { x.to_bits() }
    pub fn roll(x: u64, k: u32) -> u64 { x.rotate_left(k) }
    pub fn byte(x: i8, k: u32) -> i8 { x.rotate_right(k) }
    pub fn narrow(x: i8) -> u32 { x.count_ones() + x.leading_zeros() + x.trailing_zeros() }
    pub fn truncate(x: i32) -> u32 { x.wrap_u8().to_u32() + x.clamp_u8().to_u32() }
    pub fn smaller(x: i64) -> u32 {
        match u8.try_from(x) { Some(n) => n.to_u32(), None => 256u32 }
    }
    pub fn fits(x: u64) -> u32 {
        match i64.try_from(x) { Some(_) => 1u32, None => 0u32 }
    }
"#;

#[test]
fn numeric_carriers_and_checked_conversions() {
    for width in [PointerWidth::W32, PointerWidth::W64] {
        let mut m = compile_to_mir_for_target("numeric", SOURCE, BuildProfile::Release, width)
            .expect("lower");
        verify_mir(&mut m).expect("verify");
        let mut vm = Vm::new(&m);
        let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("JIT");
        let mut check = |name: &str, args: Vec<Value>, expected: Value| {
            assert_eq!(
                vm.call_by_name(name, args.clone()),
                Ok(expected.clone()),
                "VM {name}"
            );
            assert_eq!(
                jit.call_by_name(name, args).expect("run"),
                expected,
                "JIT {name}"
            );
        };
        for x in [i64::MIN, -1, 0, 255, 256, i64::MAX] {
            check(
                "smaller",
                vec![Value::I64(x)],
                Value::U32(u8::try_from(x).map_or(256, u32::from)),
            );
        }
        for x in [0u64, i64::MAX as u64, 1 << 63, u64::MAX] {
            check(
                "fits",
                vec![Value::U64(x)],
                Value::U32(u32::from(i64::try_from(x).is_ok())),
            );
            for k in [0, 1, 63, 64, 65, 129] {
                check(
                    "roll",
                    vec![Value::U64(x), Value::U32(k)],
                    Value::U64(x.rotate_left(k)),
                );
            }
        }
        for x in [i8::MIN, -1, 0, 1, 3, 127] {
            check(
                "narrow",
                vec![Value::I32(x.into())],
                Value::U32(x.count_ones() + x.leading_zeros() + x.trailing_zeros()),
            );
            for k in [0, 1, 7, 8, 9] {
                check(
                    "byte",
                    vec![Value::I32(x.into()), Value::U32(k)],
                    Value::I32(x.rotate_right(k).into()),
                );
            }
        }
        check("bits", vec![Value::U32(3)], Value::U32(132));
        check("fp", vec![Value::F32(-0.0)], Value::U32(1 << 31));
        check("fp64", vec![Value::F64(1.5)], Value::U64(1.5f64.to_bits()));
        check("truncate", vec![Value::I32(-1)], Value::U32(255));
        check("truncate", vec![Value::I32(300)], Value::U32(299));
        if width == PointerWidth::W32 {
            let opts = CodegenOptions {
                target: Target::Wasm32,
                opt_level: OptLevel::Oz,
                wasm_exports: m.functions.iter().map(|f| f.name.clone()).collect(),
                ..Default::default()
            };
            let ir = emit_module(&m, &opts).expect("IR");
            let path = std::env::temp_dir().join(format!("numeric-{}.wasm", std::process::id()));
            let wasm = compile_wasm(&ir.llvm_ir, &path, &opts).expect("link");
            let result = Command::new("node")
                .arg("-e")
                .arg(
                    r#"
                const assert=require('node:assert/strict');
                const m=new WebAssembly.Module(require('node:fs').readFileSync(process.argv[1]));
                const e=new WebAssembly.Instance(m).exports;
                assert.equal(e.bits(3),132);
                assert.equal(e.fp(-0) >>> 0, 2**31);
                assert.equal(e.byte(-128,9),64);
                assert.equal(e.narrow(0),16);
                assert.equal(e.roll(1n<<63n,65),1n);
                assert.equal(e.truncate(300),299);
                assert.equal(e.smaller(-1n),256);
                assert.equal(e.smaller(255n),255);
                assert.equal(e.fits(1n<<63n),0);
            "#,
                )
                .arg(wasm.path)
                .output()
                .expect("node");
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
fn invalid_integer_sources_fail_during_checking() {
    for expr in [
        "u8.try_from()",
        "u8.try_from(true)",
        "u8.try_from(2.5f32)",
        "u8.try_from(1,2)",
        "3u32.rotate_left(false)",
    ] {
        let source = format!("fn invalid() {{ let _ = {expr} }}");
        assert!(slime_lower::compile_source(&source).is_err(), "{expr}");
    }
}
