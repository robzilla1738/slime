//! Independent review of operand evaluation and truncation adjacent to 2^127.
use slime_migrate::{translate_source, MigrateOptions};
use std::{fmt::Write, fs, path::PathBuf, process::Command};

macro_rules! compare_functions {
    ($($item:item)*) => {
        $($item)*
        const INPUT: &str = stringify!($($item)*);
    }
}
compare_functions! {
    fn truncate_abs(x: f64) -> u128 { x as u128 }
    fn truncate_signed(x: f64) -> i128 { x as i128 }
    fn fetch(n: &mut i32, x: f64) -> f64 { *n += 1; x }
    fn observed(n: &mut i32, x: f64) -> u8 { fetch(n, x) as u8 }
}

#[test]
fn cast_keeps_subnormal_sign_nan_and_once_only_operand_evaluation() {
    let port = translate_source(INPUT, "wide.rs", &MigrateOptions::default()).expect("translated");
    assert_eq!(
        port.diagnostics
            .iter()
            .filter(|d| d.code == "M_LOSSY_CAST")
            .count(),
        3
    );
    let mut src = port.slime_source;
    src.push_str("\ntest \"wide edges\" {\n    let mut calls = 0i32\n");
    let mut count = 0;
    for raw in [
        0x8000000000000001,
        0xfff0000000000001,
        0x7fffffffffffffff,
        0x47dffffffffffffe,
        0x47dfffffffffffff,
        0x47e0000000000000,
        0x47efffffffffffff,
        0x47f0000000000000,
        0xc7dfffffffffffff,
        0x406fdfffffffffff,
        0x406fe00000000000,
        0x406fffffffffffff,
    ] {
        let x = f64::from_bits(raw);
        let value = format!("f64.from_bits({raw}u64)");
        writeln!(
            src,
            "    assert truncate_abs({value}) == {}u128",
            truncate_abs(x)
        )
        .expect("unsigned");
        writeln!(
            src,
            "    assert truncate_signed({value}) == {}i128",
            truncate_signed(x)
        )
        .expect("signed");
        writeln!(
            src,
            "    assert observed(mut calls, {value}) == {}u8",
            observed(&mut count, x)
        )
        .expect("narrow");
        writeln!(src, "    assert calls == {count}i32").expect("effect");
    }
    src.push_str("}\n");
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("wide-review.slime");
    fs::write(&path, src).expect("probe");
    let slime = std::env::var_os("SLIME_BIN").unwrap_or_else(|| "slime".into());
    for backend in ["vm", "jit"] {
        let output = Command::new(&slime)
            .arg("test")
            .arg(&path)
            .args(["--no-record", "--backend", backend])
            .output()
            .expect("run");
        assert!(
            output.status.success(),
            "{backend}: {} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn fractional_product_is_truncated_after_evaluating_both_factors() {
    let module = translate_source(
        r#"
        fn __migrate_trunc_magnitude(x: f32) -> f32 { x + 0.5f32 }
        pub fn product(x: f32, y: f32) -> i128 { (__migrate_trunc_magnitude(x) * y) as i128 }
        pub fn edge(x: f64) -> u128 { (x * 2.0f64) as u128 }
        "#,
        "product.rs",
        &MigrateOptions::default(),
    )
    .expect("translated");
    assert_eq!(
        module
            .diagnostics
            .iter()
            .filter(|d| d.code == "M_LOSSY_CAST")
            .count(),
        2
    );
    let mut src = module.slime_source;
    src.push_str("\ntest \"products\" {\n");
    for (a, b) in [
        (1.5f32, 0.75f32),
        (-4.0, 2.0),
        (f32::MAX, 2.0),
        (f32::NEG_INFINITY, 0.0),
    ] {
        let want = ((a + 0.5f32) * b) as i128;
        writeln!(
            src,
            "    assert product(f32.from_bits({}u32), f32.from_bits({}u32)) == {want}i128",
            a.to_bits(),
            b.to_bits()
        )
        .expect("signed");
    }
    for raw in [
        0x47dffffffffffffe,
        0x47dfffffffffffff,
        0x47e0000000000000,
        0x47efffffffffffff,
        0x47f0000000000000,
    ] {
        let want = (f64::from_bits(raw) * 2.0f64) as u128;
        writeln!(
            src,
            "    assert edge(f64.from_bits({raw}u64)) == {want}u128"
        )
        .expect("edge");
    }
    src.push_str("}\n");
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("product-review.slime");
    fs::write(&path, src).expect("probe");
    let slime = std::env::var_os("SLIME_BIN").unwrap_or_else(|| "slime".into());
    for backend in ["vm", "jit"] {
        let out = Command::new(&slime)
            .arg("test")
            .arg(&path)
            .args(["--no-record", "--backend", backend])
            .output()
            .expect("run");
        assert!(
            out.status.success(),
            "{backend}: {} {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
