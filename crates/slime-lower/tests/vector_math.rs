//! CPU vector constructors and component math preserve the checked element type.
use slime_cranelift::{JitOptions, LiveSession};
use slime_lower::{compile_source, compile_to_mir};
use slime_mir::verify_all;
use slime_vm::{Value, Vm};

const SOURCE: &str = r#"
    pub fn exercise() -> u32 {
        let a = vec3(vec2(1.0, -2.0), 3.0)
        let b = floor(abs(a))
        let c = clamp(b, vec3(0.0), vec3(2.0))
        let d = min(sqrt(vec3(9.0)), mix(c, vec3(4.0), 0.5))
        let e = normalize(vec3(0.0, 0.0, 9.0))
        let f = sin(vec3(0.0))
        let n = vec3u(1u32, 2u32, 3u32)
        (d[1usize] + e.z + f.x + vec4(2.0).w).round_i32().to_u32() + n.y
    }
    pub fn bounce() -> f32 {
        let r = reflect(vec3(1.0, -2.0, 0.0), vec3(0.0, 1.0, 0.0))
        r.x + r.y + fract(vec2(-0.25, 2.0)).x
    }
    pub fn precise() -> u32 {
        let a = vec2u(4294967295u32, 16777217u32)
        let b = vec4u(a, a.yx)
        b[2usize]
    }
    pub fn weighted() -> f64 { lerp(1.0f64, 3.0f64, 0.25f64) }
"#;

#[test]
fn cpu_math_evaluates_all_lanes() {
    let mut mir = compile_to_mir("vector_math", SOURCE).expect("lower");
    verify_all(&mut mir).expect("verify");
    let mut vm = Vm::new(&mir);
    let mut jit = LiveSession::new(mir.clone(), JitOptions::default()).expect("jit");
    for (name, value) in [
        ("exercise", Value::U32(8)),
        ("precise", Value::U32(16777217)),
        ("weighted", Value::F64(1.5)),
        ("bounce", Value::F32(3.75)),
    ] {
        assert_eq!(vm.call_by_name(name, vec![]), Ok(value.clone()), "{name}");
        assert_eq!(jit.call_by_name(name, vec![]).expect(name), value);
    }
}

#[test]
fn reject_invalid_constructors_and_mixed_math() {
    for expr in [
        "vec2()",
        "vec4(1.0, 2.0)",
        "vec2(vec3(1.0))",
        "vec3(vec2u(1u32), 2.0)",
        "vec3(true)",
        "vec2u(1.0)",
        "max(vec2(1.0), vec3(1.0))",
        "lerp(1.0, 2.0)",
        "normalize(1.0)",
        "reflect(vec2(1.0), vec3(1.0))",
        "fract(vec3u(1u32))",
        "div_rn(vec2(1.0), vec3(1.0))",
        "div_rn(vec4(1.0), 1.0)",
        "div_rn(1u32, 2u32)",
        "div_rn(1.0)",
    ] {
        let src = format!("fn bad() {{ let a = {expr} }}");
        let errors = compile_source(&src).expect_err(expr);
        assert!(
            errors.iter().any(|d| d
                .code
                .is_some_and(|c| matches!(c.as_str(), "E0301" | "E0309"))),
            "{expr}: {errors:?}"
        );
    }
}

#[test]
fn shader_only_helpers_stay_out_of_cpu_mir() {
    let source = r#"
        fn shared(v: f32) -> f32 { v * 2.0 }
        fn inner(v: f32) -> f32 { dpdx(shared(v)) }
        fn middle(v: f32) -> f32 { inner(v) }
        @gpu(fragment) pub fn shade(@binding(0, 0) t: texture2d<f32>) -> @location(0) vec4 {
            t.load(vec2i(0), 0) * middle(0.25)
        }
        pub fn cpu() -> f32 { shared(4.0) }
    "#;
    let mut mir = compile_to_mir("both", source).expect("lower");
    verify_all(&mut mir).expect("verify");
    let mut vm = Vm::new(&mir);
    assert_eq!(vm.call_by_name("cpu", vec![]), Ok(Value::F32(8.0)));
    assert!(vm.call_by_name("inner", vec![Value::F32(0.0)]).is_err());
    assert!(vm.call_by_name("middle", vec![Value::F32(0.0)]).is_err());
}

#[test]
fn integer_negation_traps_even_in_an_unused_lane() {
    use slime_cranelift::CraneliftError;
    use slime_mir::TrapCode;
    use slime_vm::VmError;
    let mut source = String::new();
    let mut cases = Vec::new();
    for width in 2..=4 {
        for bad in 0..width {
            for (kind, ty, zero, input) in [
                ("i", "i32", Value::I32(0), Value::I32(i32::MIN)),
                ("u", "u32", Value::U32(0), Value::U32(1)),
            ] {
                let args = (0..width)
                    .map(|i| {
                        if i == bad {
                            "x"
                        } else if kind == "i" {
                            "0"
                        } else {
                            "0u32"
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                let name = format!("neg{width}{kind}_{bad}");
                source.push_str(&format!("pub fn {name}(x: {ty}) -> {ty} {{ let r = -vec{width}{kind}({args})\n r.x }}\n"));
                cases.push((name, zero, input));
            }
        }
    }
    let mut mir = compile_to_mir("lane_overflow", &source).expect("lower");
    verify_all(&mut mir).expect("verify");
    let mut vm = Vm::new(&mir);
    let mut jit = LiveSession::new(mir.clone(), JitOptions::default()).expect("jit");
    check_compiled_negation(&mir, &cases);
    for (name, zero, input) in cases {
        let result = vm.call_by_name(&name, vec![input.clone()]);
        assert!(
            matches!(
                result,
                Err(VmError::Trap {
                    code: TrapCode::IntegerOverflow,
                    ..
                })
            ),
            "{name} VM: {result:?}"
        );
        let result = jit.call_by_name(&name, vec![input]);
        assert!(
            matches!(
                result,
                Err(CraneliftError::Trap {
                    code: TrapCode::IntegerOverflow,
                    ..
                })
            ),
            "{name} JIT: {result:?}"
        );
        assert_eq!(vm.call_by_name(&name, vec![zero.clone()]), Ok(zero.clone()));
        assert_eq!(
            jit.call_by_name(&name, vec![zero.clone()])
                .expect("recovered"),
            zero
        );
    }
}

fn check_compiled_negation(mir: &slime_mir::Module, cases: &[(String, Value, Value)]) {
    use slime_llvm::{
        compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target, TrapMode,
    };
    use slime_mir::TrapCode;
    use std::{fmt::Write, process::Command};

    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("lane-traps-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("prepare builds");
    let mut harness = String::from("#include <stdint.h>\n#include <stdlib.h>\n");
    let mut calls = String::new();
    let mut wasm_cases = String::new();
    for (i, (name, _, input)) in cases.iter().enumerate() {
        let (ty, bad) = match input {
            Value::I32(n) => ("int32_t", n.to_string()),
            Value::U32(n) => ("uint32_t", n.to_string()),
            _ => unreachable!(),
        };
        writeln!(harness, "extern {ty} {name}({ty});").expect("write test driver");
        writeln!(
            calls,
            "case {i}: return {name}(argc == 3 ? {bad} : 0) != 0;"
        )
        .expect("write test driver");
        writeln!(wasm_cases, "['{name}',{bad}],").expect("write test driver");
    }
    writeln!(harness,"int main(int argc, char **argv) {{ switch(atoi(argv[1])) {{ {calls} default: return 3; }} }}").expect("write test driver");
    for opt_level in [OptLevel::O0, OptLevel::O3] {
        let opts = CodegenOptions {
            opt_level,
            trap_mode: TrapMode::TrapCode,
            ..Default::default()
        };
        let ir = emit_module(mir, &opts).expect("emit native");
        let exe = compile_native(
            &ir.llvm_ir,
            &dir.join(format!("neg-{opt_level:?}")),
            &opts,
            Some(&harness),
        )
        .expect("compile native");
        for (i, (name, _, _)) in cases.iter().enumerate() {
            let run = |bad| {
                let mut cmd = Command::new(&exe.path);
                cmd.arg(i.to_string());
                if bad {
                    cmd.arg("bad");
                }
                cmd.output().expect("native").status.code()
            };
            assert_eq!(
                run(true),
                Some(100 + TrapCode::IntegerOverflow as i32),
                "{opt_level:?} {name}"
            );
            assert_eq!(run(false), Some(0), "{opt_level:?} {name}");
        }
    }
    let opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        wasm_exports: cases.iter().map(|c| c.0.clone()).collect(),
        ..Default::default()
    };
    let ir = emit_module(mir, &opts).expect("emit Wasm");
    let wasm = compile_wasm(&ir.llvm_ir, &dir.join("neg.wasm"), &opts).expect("compile Wasm");
    let script = format!(
        r#"
        const assert = require('node:assert/strict');
        const e = new WebAssembly.Instance(new WebAssembly.Module(require('fs').readFileSync(process.argv[1]))).exports;
        const view = new DataView(e.memory.buffer), code = e.__slime_trap_code.value;
        for (const [name,bad] of [{wasm_cases}]) {{
          view.setInt32(code,0,true);
          assert.throws(()=>e[name](bad),WebAssembly.RuntimeError);
          assert.equal(view.getInt32(code,true),{overflow},name);
          assert.equal(e[name](0),0,name);
        }}
    "#,
        overflow = TrapCode::IntegerOverflow as u32
    );
    assert!(Command::new("node")
        .arg("-e")
        .arg(script)
        .arg(wasm.path)
        .status()
        .expect("run Wasm")
        .success());
}
