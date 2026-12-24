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
