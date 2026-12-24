//! Pointer-sized integers must retain the selected target width through code generation.
use slime_check::PointerWidth;
use slime_cranelift::{CraneliftError, JitOptions, LiveSession};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{compile_to_mir_for_target, BuildProfile};
use slime_mir::{verify_all, Module, TrapCode};
use slime_vm::{Value, Vm, VmError};
use std::{fs, process::Command};

const SOURCE: &str = r#"
    pub fn increment(x: usize) -> usize { x + 1usize }
    pub fn decrement(x: isize) -> isize { x - 1isize }
    pub fn convert(x: i64) -> usize { x.to_usize() }
    pub fn as_signed(x: usize) -> i64 { x.to_i64() }
    pub fn small(x: usize) -> i32 { x.to_i32() }
    pub fn at(i: usize) -> usize {
        let a = [2usize, 4usize]
        a[i] + a.len()
    }
"#;

fn lower(width: PointerWidth) -> Module {
    let mut m =
        compile_to_mir_for_target("words", SOURCE, BuildProfile::Release, width).expect("lower");
    verify_all(&mut m).expect("verify");
    m
}

#[test]
fn literal_inference_obeys_selected_width() {
    for (ty, n) in [
        ("usize", "4294967296"),
        ("isize", "2147483648"),
        ("isize", "-2147483649"),
    ] {
        for suffix in ["", ty] {
            let src = format!("pub fn edge() -> {ty} {{ {n}{suffix} }}");
            let compile = |width| compile_to_mir_for_target("edge", &src, BuildProfile::Dev, width);
            let mut m = compile(PointerWidth::W64).expect("valid on native");
            verify_all(&mut m).expect("verify native");
            let errors = compile(PointerWidth::W32).expect_err("too wide for wasm");
            assert!(errors
                .iter()
                .any(|d| d.code.is_some_and(|code| code.as_str() == "E0319")));
        }
    }
}

#[test]
fn fixed_length_boundaries_never_truncate() {
    for src in [
        "fn too_big(x: [u8; 4294967296]) {}",
        "fn too_big() { let _ = [0u8; 0x1_0000_0000usize] }",
    ] {
        let errors = slime_lower::compile_source(src).expect_err("array exceeds u32 length");
        assert!(errors
            .iter()
            .any(|d| d.code.is_some_and(|c| c.as_str() == "E0320")));
    }
    let mut m = slime_lower::compile_to_mir(
        "cap",
        r#"
        @copy struct Row { x: u32 }
        pub fn count(n: usize) -> usize {
            let rows = table.<Row>.with_capacity(n)
            rows.len()
        }
    "#,
    )
    .expect("lower");
    verify_all(&mut m).expect("verify");
    let mut vm = Vm::new(&m);
    assert_eq!(
        vm.call_by_name("count", vec![Value::U64(2)]),
        Ok(Value::U64(0))
    );
    assert!(matches!(
        vm.call_by_name("count", vec![Value::U64(1 << 32)]),
        Err(VmError::Trap {
            code: TrapCode::IntegerOverflow,
            ..
        })
    ));
}

#[test]
fn checked_words_in_vm_and_jit() {
    use TrapCode::{IntegerOverflow as overflow, OutOfBounds as bounds};
    use Value::{I32, I64, U32, U64};
    for (width, cases) in [
        (
            PointerWidth::W64,
            vec![
                ("increment", U64(4294967295), Ok(U64(4294967296))),
                ("increment", U64(u64::MAX), Err(overflow)),
                ("decrement", I64(-2147483648), Ok(I64(-2147483649))),
                ("decrement", I64(i64::MIN), Err(overflow)),
                ("convert", I64(-1), Err(overflow)),
                ("convert", I64(i64::MAX), Ok(U64(i64::MAX as u64))),
                ("as_signed", U64(1 << 63), Err(overflow)),
                ("small", U64(1 << 31), Err(overflow)),
                ("at", U64(1), Ok(U64(6))),
                ("at", U64(1 << 32), Err(bounds)),
            ],
        ),
        (
            PointerWidth::W32,
            vec![
                ("increment", U32(u32::MAX), Err(overflow)),
                ("decrement", I32(i32::MIN), Err(overflow)),
                ("convert", I64(-1), Err(overflow)),
                ("convert", I64(4294967295), Ok(U32(u32::MAX))),
                ("convert", I64(4294967296), Err(overflow)),
                ("as_signed", U32(u32::MAX), Ok(I64(4294967295))),
                ("small", U32(1 << 31), Err(overflow)),
                ("at", U32(1), Ok(U32(6))),
                ("at", U32(u32::MAX), Err(bounds)),
            ],
        ),
    ] {
        let m = lower(width);
        let mut vm = Vm::new(&m);
        let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("JIT");
        for (name, arg, expected) in cases {
            let v = vm
                .call_by_name(name, vec![arg.clone()])
                .map_err(|e| match e {
                    VmError::Trap { code, .. } => code,
                    _ => panic!("{e}"),
                });
            let j = jit
                .call_by_name(name, vec![arg.clone()])
                .map_err(|e| match e {
                    CraneliftError::Trap { code, .. } => code,
                    _ => panic!("{e}"),
                });
            assert_eq!(v, expected, "VM {width:?} {name}({arg:?})");
            assert_eq!(j, expected, "JIT {width:?} {name}({arg:?})");
        }
    }
}

#[test]
fn native_and_wasm_export_word_abi() {
    let dir = std::env::temp_dir().join(format!("slime-words-abi-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("scratch");
    let native = lower(PointerWidth::W64);
    let wasm = lower(PointerWidth::W32);
    for opt_level in [OptLevel::O0, OptLevel::O3] {
        let opts = CodegenOptions {
            target: Target::Native,
            opt_level,
            ..Default::default()
        };
        let ir = emit_module(&native, &opts).expect("native IR");
        let driver = r#"
            #include <stddef.h>
            #include <stdint.h>
            extern size_t increment(size_t), convert(int64_t), at(size_t);
            extern ptrdiff_t decrement(ptrdiff_t);
            extern int64_t as_signed(size_t);
            int main(int argc, char **argv) {
                if (argc == 2) {
                    switch (argv[1][0]) {
                        case 'a': return at(UINT64_C(1)<<32);
                        case 'i': return increment(SIZE_MAX);
                        case 'd': return decrement(PTRDIFF_MIN);
                        case 'c': return convert(-1);
                        case 's': return as_signed(SIZE_MAX);
                    }
                }
                return increment(UINT32_MAX) != UINT64_C(4294967296)
                    || decrement(INT32_MIN) != -INT64_C(2147483649)
                    || convert(INT64_MAX) != INT64_MAX || at(1) != 6;
            }
        "#;
        let bin =
            compile_native(&ir.llvm_ir, &dir.join("words"), &opts, Some(driver)).expect("native");
        for (arg, code) in [
            ("", 0),
            ("a", 103),
            ("i", 101),
            ("d", 101),
            ("c", 101),
            ("s", 101),
        ] {
            let status = Command::new(&bin.path)
                .args(arg.split_whitespace())
                .status()
                .expect("run");
            assert_eq!(status.code(), Some(code), "{opt_level:?} {arg}");
        }
        let opts = CodegenOptions {
            target: Target::Wasm32,
            opt_level,
            wasm_exports: [
                "increment",
                "decrement",
                "convert",
                "as_signed",
                "small",
                "at",
            ]
            .map(String::from)
            .to_vec(),
            ..Default::default()
        };
        let ir = emit_module(&wasm, &opts).expect("WASM IR");
        let bin = compile_wasm(&ir.llvm_ir, &dir.join("words.wasm"), &opts).expect("wasm");
        let status = Command::new("node")
            .arg("-e")
            .arg(r#"
          const assert = require('node:assert/strict');
          const e = new WebAssembly.Instance(new WebAssembly.Module(require('fs').readFileSync(process.argv[1]))).exports;
          const data = new DataView(e.memory.buffer), code = e.__slime_trap_code.value;
          assert.equal(e.at(1), 6);
          assert.equal(e.convert(4294967295n) >>> 0, 4294967295);
          assert.equal(e.as_signed(-1),4294967295n);
          for (const [f, expected] of [
            [()=>e.increment(-1),1], [()=>e.decrement(-2147483648),1],
            [()=>e.convert(-1n),1], [()=>e.convert(4294967296n),1],
            [()=>e.small(-1),1], [()=>e.at(-1),3]
          ]) {
            data.setInt32(code,0,true);
            assert.throws(f,WebAssembly.RuntimeError);
            assert.equal(data.getInt32(code,true),expected);
          }
        "#).arg(bin.path).status().expect("node");
        assert!(status.success());
    }
    fs::remove_dir_all(dir).expect("cleanup");
}
