//! Every integer conversion, checked against independent wide arithmetic.
use slime_check::PointerWidth;
use slime_cranelift::{JitOptions, LiveSession};
use slime_lower::{compile_source, compile_to_mir_for_target, verify_mir, BuildProfile};
use slime_mir::TrapCode;
use slime_vm::{Value, Vm, VmError};

const TYPES: [&str; 10] = [
    "i8", "i16", "i32", "i64", "isize", "u8", "u16", "u32", "u64", "usize",
];
const MODES: [&str; 3] = ["to", "wrapping_to", "saturating_to"];

fn limits(name: &str, width: PointerWidth) -> (i128, i128) {
    let bits = name[1..]
        .parse::<u32>()
        .unwrap_or(if width == PointerWidth::W32 { 32 } else { 64 });
    let modulus = 1i128 << bits;
    if name.starts_with('i') {
        (-modulus / 2, modulus / 2 - 1)
    } else {
        (0, modulus - 1)
    }
}

fn value(name: &str, width: PointerWidth, x: i128) -> Value {
    let (lo, hi) = limits(name, width);
    assert!((lo..=hi).contains(&x));
    match (lo < 0, hi - lo > u32::MAX as i128) {
        (true, true) => Value::I64(x.try_into().expect("i64 carrier")),
        (true, false) => Value::I32(x.try_into().expect("i32 carrier")),
        (false, true) => Value::U64(x.try_into().expect("u64 carrier")),
        (false, false) => Value::U32(x.try_into().expect("u32 carrier")),
    }
}

#[test]
fn integer_conversion_matrix_on_both_pointer_widths() {
    let mut source = String::new();
    for from in TYPES {
        for to in TYPES {
            for mode in MODES {
                source.push_str(&format!(
                    "pub fn cast_{from}_{mode}_{to}(x: {from}) -> {to} {{ x.{mode}_{to}() }}\n"
                ));
            }
        }
    }
    for width in [PointerWidth::W32, PointerWidth::W64] {
        let mut module = compile_to_mir_for_target("casts", &source, BuildProfile::Release, width)
            .expect("integer conversions");
        verify_mir(&mut module).expect("verify conversion MIR");
        let mut vm = Vm::new(&module);
        let mut jit = LiveSession::new(module.clone(), JitOptions::default()).expect("JIT session");
        for from in TYPES {
            let (min, max) = limits(from, width);
            for to in TYPES {
                let (lo, hi) = limits(to, width);
                for mode in MODES {
                    let name = format!("cast_{from}_{mode}_{to}");
                    for x in [min, max, -1, 0, 1, lo - 1, lo, hi, hi + 1, 32769, 65537] {
                        if !(min..=max).contains(&x) {
                            continue;
                        }
                        let args = vec![value(from, width, x)];
                        let actual = vm.call_by_name(&name, args.clone());
                        let expected = match mode {
                            "to" if !(lo..=hi).contains(&x) => {
                                assert!(
                                    matches!(
                                        actual,
                                        Err(VmError::Trap {
                                            code: TrapCode::IntegerOverflow,
                                            ..
                                        })
                                    ),
                                    "{name}({x}) on {width:?}: {actual:?}"
                                );
                                assert!(
                                    jit.call_by_name(&name, args).is_err(),
                                    "{name}({x}) must trap"
                                );
                                continue;
                            }
                            "to" => x,
                            "wrapping_to" => (x - lo).rem_euclid(hi - lo + 1) + lo,
                            _ => x.clamp(lo, hi),
                        };
                        let expected = value(to, width, expected);
                        assert_eq!(actual, Ok(expected.clone()), "VM {name}({x}) on {width:?}");
                        assert_eq!(
                            jit.call_by_name(&name, args)
                                .expect("JIT integer conversion"),
                            expected,
                            "JIT {name}({x}) on {width:?}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn integer_conversions_reject_extra_arguments_and_non_integer_receivers() {
    compile_source("fn f() -> u16 { 7.to_u16() }").expect("inferred integer source");
    compile_source("fn wide_u() -> u128 { 1i8.to_u128() }").expect("i8 to u128 conversion");
    compile_source("fn wide_i() -> i128 { 1i8.to_i128() }").expect("i8 to i128 conversion");
    for expr in [
        "1u32.to_i16(3)",
        "1u8.to_i64(false)",
        "1u32.saturating_to_u64(1)",
        "1u32.wrapping_to_u8(2u8)",
        "1.0f32.wrapping_to_i32()",
        "1i8.to_u128(1)",
    ] {
        assert!(
            compile_source(&format!("fn bad() {{ let _ = {expr} }}")).is_err(),
            "{expr}"
        );
    }
}
