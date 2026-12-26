//! Exercise the generated machine code including CVTT's ambiguous minimum.
use slime_llvm::{driver::compile_native, emit_module, CodegenOptions, OptLevel, TrapMode};
use slime_mir::{
    CastKind, Function, Module, Operand, Place, Rvalue, Span, Statement, Terminator, Type,
};
use std::process::Command;

fn conversions() -> Module {
    let mut module = Module::new("checked_truncation");
    let span = Span::new(0, 0, 1);
    for (name, from, to, kind) in [
        ("cast32", Type::F32, Type::I32, CastKind::F32ToI32Checked),
        ("cast64", Type::F64, Type::I64, CastKind::F64ToI64Checked),
    ] {
        let mut f = Function::new(name, to.clone(), span);
        f.is_pub = true;
        let x = f.add_param("x", from, false, span);
        let result = f.add_local("result", to, false, span);
        let entry = f.add_block();
        f.block_mut(entry).push(Statement::Assign {
            place: Place::local(result),
            rvalue: Rvalue::Cast {
                kind,
                operand: Operand::copy_local(x),
            },
            span,
        });
        f.block_mut(entry).set_term(Terminator::Return {
            value: Operand::copy_local(result),
            span,
        });
        module.add_function(f);
    }
    module
}

// Restrict C casts to representable values. Each invalid input is run in
// its own process so only the exact Slime overflow trap can pass.
const HARNESS: &str = r#"
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
extern int32_t cast32(float);
extern int64_t cast64(double);

int main(int argc, char **argv) {
    if (argc == 3) {
        uint64_t bits = strtoull(argv[2], NULL, 16);
        if (argv[1][0] == '3') {
            uint32_t word = (uint32_t)bits;
            float x;
            memcpy(&x, &word, sizeof(x));
            cast32(x);
        } else {
            double x;
            memcpy(&x, &bits, sizeof(x));
            cast64(x);
        }
        return 3;
    }
    float small[] = {-0x1p31f, -0x1.fffffep30f, 0x1.fffffep30f, -1.9f, 1.9f, -0.f, 0.f};
    double large[] = {-0x1p63, -0x1.fffffffffffffp62, 0x1.fffffffffffffp62, -1.9, 1.9, -0., 0.};
    for (unsigned i = 0; i < sizeof(small)/sizeof(*small); ++i)
        if (cast32(small[i]) != (int32_t)small[i]) return 4;
    for (unsigned i = 0; i < sizeof(large)/sizeof(*large); ++i)
        if (cast64(large[i]) != (int64_t)large[i]) return 5;
    uint64_t bits = 1;
    for (int i = 0; i < 100000; ++i) {
        bits = bits * UINT64_C(6364136223846793005) + 1;
        uint32_t word = (uint32_t)bits;
        float x;
        double y;
        memcpy(&x, &word, sizeof(x));
        memcpy(&y, &bits, sizeof(y));
        if (x >= -0x1p31f && x < 0x1p31f && cast32(x) != (int32_t)x) return 6;
        if (y >= -0x1p63 && y < 0x1p63 && cast64(y) != (int64_t)y) return 7;
    }
    return 0;
}
"#;

#[test]
fn checked_conversions_preserve_values_and_traps() -> Result<(), Box<dyn std::error::Error>> {
    let module = conversions();
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("slime-trunc-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    for (opt_level, trap_mode) in [
        (OptLevel::O0, TrapMode::TrapCode),
        (OptLevel::O3, TrapMode::TrapCode),
        (OptLevel::O0, TrapMode::TrapSite),
        (OptLevel::O3, TrapMode::TrapSite),
    ] {
        let options = CodegenOptions {
            opt_level,
            trap_mode,
            ..Default::default()
        };
        let emitted = emit_module(&module, &options)?;
        let sites = dir.join("traps.json");
        std::fs::write(&sites, emitted.trap_table.to_json())?;
        let exe = dir.join(format!(
            "check-{opt_level:?}-{trap_mode:?}{}",
            std::env::consts::EXE_SUFFIX
        ));
        compile_native(&emitted.llvm_ir, &exe, &options, Some(HARNESS))?;
        assert!(Command::new(&exe).status()?.success());
        for (width, invalid) in [
            (
                "32",
                [
                    "4f000000", "cf000001", "7f7fffff", "ff7fffff", "7f800000", "ff800000",
                    "7fc00001", "ff800001",
                ],
            ),
            (
                "64",
                [
                    "43e0000000000000",
                    "c3e0000000000001",
                    "7fefffffffffffff",
                    "ffefffffffffffff",
                    "7ff0000000000000",
                    "fff0000000000000",
                    "7ff8000000000001",
                    "fff0000000000001",
                ],
            ),
        ] {
            for bits in invalid {
                let run = Command::new(&exe)
                    .args([width, bits])
                    .env("SLIME_TRAPS_PATH", &sites)
                    .output()?;
                let expected = if trap_mode == TrapMode::TrapCode {
                    101
                } else {
                    1
                };
                assert_eq!(
                    run.status.code(),
                    Some(expected),
                    "{opt_level:?} f{width} {bits}"
                );
                if trap_mode == TrapMode::TrapSite {
                    let value = if width == "32" {
                        f64::from(f32::from_bits(u32::from_str_radix(bits, 16)?))
                    } else {
                        f64::from_bits(u64::from_str_radix(bits, 16)?)
                    };
                    let operand = slime_mir::trap::format_trap_float(value);
                    let error = String::from_utf8(run.stderr)?;
                    assert!(
                        error.contains(&format!("cast operand {operand} out of range")),
                        "{bits}: {error}"
                    );
                    assert!(error.contains(&format!("cast{width}")), "{bits}: {error}");
                }
            }
        }
    }
    Ok(())
}
