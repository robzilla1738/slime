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
    let mut wasm = String::new();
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
                let below = if float == "f32" {
                    f64::from(f32::from_bits((bound as f32).to_bits() - 1))
                } else {
                    f64::from_bits(bound.to_bits() - 1)
                };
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
                let wasm_expected = match int {
                    "usize" => (value as u32).to_string(),
                    "isize" => (value as i32).to_string(),
                    _ => expected.clone(),
                };
                writeln!(wasm, "assert {name}({expr}) == {wasm_expected}{int}")
                    .expect("Wasm probe");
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
    // Export only the verification entry point. Wasm's host ABI excludes
    // i128, but all 24 conversion pairs must still run inside the module.
    let private = translate_source(
        &source.replace("pub fn ", "fn "),
        "lib.rs",
        &MigrateOptions::default(),
    )
    .expect("translate internal Wasm functions");
    let dir = file.with_extension("wasm-check");
    fs::create_dir_all(&dir).expect("create output directory");
    fs::write(
        dir.join("main.slime"),
        format!(
            "{}\npub fn main() -> i32 {{\n{wasm}0i32\n}}\n",
            private.slime_source
        ),
    )
    .expect("write Wasm checks");
    let build = Command::new(slime_binary())
        .current_dir(&dir)
        .args(["build", "main.slime", "--target", "wasm", "--out", "out"])
        .output()
        .expect("build Wasm");
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let js = r#"
const instance = new WebAssembly.Instance(new WebAssembly.Module(require("fs").readFileSync("out/main.wasm")));
const api = instance.exports;
const result = api.main();
const trap = new DataView(api.memory.buffer).getUint32(api.__slime_trap_code.value, true);
if (result || trap) throw Error(JSON.stringify({result,trap}));
"#;
    assert!(Command::new("node")
        .current_dir(dir)
        .args(["-e", js])
        .status()
        .expect("execute Wasm")
        .success());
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

#[test]
fn nested_modules_own_their_helpers_and_source_names_win() {
    let out = translate_source(
        "fn __migrate_trunc_unsigned(a: f64) -> u8 { a as u8 }
         mod math { pub fn inner(b: f32) -> i32 { b as i32 } }",
        "lib.rs",
        &MigrateOptions::default(),
    )
    .expect("translate nested module");
    assert_eq!(
        out.slime_source
            .matches("fn __migrate_trunc_unsigned(")
            .count(),
        1
    );
    assert_eq!(out.slime_source.matches("_magnitude(v: f64)").count(), 2);
    let file = std::env::temp_dir().join(format!("float_modules_{}.slime", std::process::id()));
    fs::write(&file,format!("{}\nfn main() {{ assert math.inner(-5.75f32) == -5i32; assert __migrate_trunc_unsigned(300.0f64) == 255u8 }}",out.slime_source)).expect("write nested case");
    let result = Command::new(slime_binary())
        .arg("run")
        .arg(&file)
        .arg("--no-record")
        .output()
        .expect("execute nested casts");
    assert!(
        result.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&result.stderr),
        out.slime_source
    );
}
