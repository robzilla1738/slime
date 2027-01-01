//! Compare constant expressions with Rust's own fixed-width arithmetic.
use slime_migrate::{translate_source, MigrateOptions};
use std::{fs, path::PathBuf, process::Command};

fn translate(source: &str) -> String {
    translate_source(source, "lib.rs", &MigrateOptions::default())
        .expect("valid syntax")
        .slime_source
}

#[test]
fn dynamic_and_user_defined_powers_are_preserved() {
    let output = translate(
        r#"
struct Custom(i32);
impl Custom {
    const fn wrapping_pow(self, n: u32) -> i32 { self.0 + n as i32 }
}
const CUSTOM: i32 = Custom(7).wrapping_pow(2);
const WIDTH: usize = 57usize.wrapping_pow(19);
fn runtime(x: u64, n: u32) -> u64 { x.wrapping_pow(n) }
"#,
    );
    assert_eq!(output.matches(".wrapping_pow(").count(), 3, "{output}");
}

#[test]
fn associated_constant_in_a_function() {
    let output = translate(
        r#"
struct Factors(u64);
impl Factors { const BASE: u64 = 0x0100_0000_01b3; }
pub fn scale() -> u64 {
    const STEPS: u64 = Factors::BASE.wrapping_pow(8);
    STEPS
}
"#,
    );
    let expected = 0x0100_0000_01b3u64.wrapping_pow(8);
    let program = format!(
        "{output}\npub fn main() -> i32 {{\n    assert scale() == {expected}u64\n    0i32\n}}\n"
    );
    let file = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("constant_power.slime");
    fs::write(&file, &program).expect("write program");
    let cli = std::env::var_os("SLIME_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_BIN_EXE_slime-migrate"))
                .with_file_name(format!("slime{}", std::env::consts::EXE_SUFFIX))
        });
    for engine in ["vm", "jit", "native"] {
        let result = Command::new(&cli)
            .arg("run")
            .arg(&file)
            .args(["--backend", engine, "--no-record"])
            .output()
            .expect("run translated Slime");
        assert!(
            result.status.success(),
            "{engine}: {}\n{program}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(result.stdout, b"0\n");
    }
}

#[test]
fn negative_and_overflowing_powers_at_each_width() {
    macro_rules! compare {
        ($($ty:ty),*) => {$({
            let base = <$ty>::MAX - 4;
            let expected = base.wrapping_pow(13);
            let ty = stringify!($ty);
            let output = translate(&format!("const A: {ty} = {base}{ty}.wrapping_pow(13u32);"));
            assert!(output.contains(&format!("= {expected}{ty}")), "{output}");
        })*};
    }
    compare!(i8, i16, i32, i64, i128, u8, u16, u32, u64, u128);
    let output =
        translate("const N: i8 = (-5i8).wrapping_pow(3); const Z: u8 = 0u8.wrapping_pow(0);");
    assert!(output.contains("= -125i8"), "{output}");
    assert!(output.contains("= 1u8"), "{output}");
}

#[test]
fn aliases_and_local_constants_preserve_rust_width() {
    let output = translate(
        r#"
mod remapped {
    type u64 = u8;
    fn power() -> u64 {
        const BASE: u64 = 19;
        const VALUE: u64 = BASE.wrapping_pow(3);
        VALUE
    }
}
const BASE: i8 = 2;
fn scoped() -> i8 {
    const VALUE: i8 = BASE.wrapping_pow(N);
    const N: u32 = 3;
    const BASE: i8 = 5;
    VALUE
}
"#,
    );
    assert!(output.contains("BASE.wrapping_pow(3)"), "{output}");
    assert!(output.contains("VALUE: i8 = 125i8"), "{output}");
}
