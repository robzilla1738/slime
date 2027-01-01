//! Compare translated casts to the executing Rust compiler, including NaN,
//! infinities, representable neighbors of powers of two and fractional inputs.
use slime_migrate::{translate_source, MigrateOptions};
use std::{fmt::Write, fs, path::PathBuf, process::Command};

#[test]
fn widening_control() {
    let output = translate_source(
        "fn widen(v: i16) -> i32 { v as i32 }",
        "lib.rs",
        &MigrateOptions::default(),
    )
    .expect("translate control");
    assert!(output.functions[0].clean);
}

#[test]
fn rust_casts_saturate_without_trapping() {
    let mut source = String::new();
    let mut probes = String::new();
    for float in ["f32", "f64"] {
        for int in [
            "i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize",
        ] {
            let name = format!("cast_{float}_{int}");
            writeln!(
                source,
                "pub fn {name}(v: {float}) -> {int} {{ v as {int} }}"
            )
            .expect("source");
            let mut inputs = vec![
                0.0,
                -0.0,
                0.5,
                -1.75,
                42.99,
                f64::NAN,
                f64::INFINITY,
                f64::NEG_INFINITY,
            ];
            for power in [7, 8, 15, 16, 31, 32, 63, 64, 127, 128] {
                let bound = 2f64.powi(power);
                let below = f64::from_bits(bound.to_bits() - 1);
                inputs.extend([bound, -bound, below, -below]);
            }
            for x in inputs {
                let (expr, value) = if float == "f32" {
                    let v = x as f32;
                    (format!("f32.from_bits({}u32)", v.to_bits()), f64::from(v))
                } else {
                    (format!("f64.from_bits({}u64)", x.to_bits()), x)
                };
                macro_rules! want {
                    ($($ty:ty),*) => {match int {
                        $(stringify!($ty) => (value as $ty).to_string(),)*
                        _ => unreachable!()
                    }};
                }
                let expected =
                    want!(i8, i16, i32, i64, i128, isize, u8, u16, u32, u64, u128, usize);
                writeln!(probes, "assert {name}({expr}) == {expected}{int}").expect("probe");
            }
        }
    }
    let out = translate_source(&source, "lib.rs", &MigrateOptions::default()).expect("translate");
    assert!(out
        .functions
        .iter()
        .all(|f| f.diag_codes.iter().any(|c| c == "M_LOSSY_CAST")));
    let file = std::env::temp_dir().join(format!("rust_float_{}.slime", std::process::id()));
    fs::write(
        &file,
        format!("{}\nfn main() {{\n{probes}}}\n", out.slime_source),
    )
    .expect("fixture");
    for engine in ["vm", "jit", "native"] {
        let result = Command::new(slime_binary())
            .arg("run")
            .arg(&file)
            .args(["--backend", engine, "--no-record"])
            .output()
            .expect("run translated casts");
        assert!(
            result.status.success(),
            "{engine}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
}
fn slime_binary() -> PathBuf {
    if let Some(value) = std::env::var_os("SLIME_BIN") {
        return value.into();
    }
    let name = format!("slime{}", std::env::consts::EXE_SUFFIX);
    let sibling = PathBuf::from(env!("CARGO_BIN_EXE_slime-migrate")).with_file_name(&name);
    if sibling.is_file() {
        return sibling;
    }
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target");
    let exe = dir.join("debug").join(&name);
    if exe.is_file() {
        exe
    } else {
        dir.join("release").join(name)
    }
}
