//! The city reproductions from #5 must survive both checking and execution.
use std::{fs, process::Command};

const CITY: &str = r#"
pub fn floor_root(t: f32) -> f32 { t.max(0.02).sqrt() }
pub fn cap(t: f64) -> f64 { t.min(16777217.0).max(-3.0) }
pub fn distance(t: i32) -> i32 { t.max(-2).min(9) }
pub fn component(w: i32) -> f32 {
    let a = vec3(2.0, 4.0, 6.0)
    let b = a * match w { 0 => -1.0, _ => 1.0 }
    let mut c = b / match w { 0 => 2.0, _ => 3.0 }
    c += match w { 0 => 1.0, _ => 2.0 }
    c.z
}
pub fn total() -> f32 {
    let mut s = 0.0
    for i in 0..4 { s += i.to_f32() }
    s
}
pub fn count() -> f32 {
    let mut n = 0
    n += 1
    n.to_f32()
}
fn update(mut n: i32) -> i32 {
    n += 1
    n
}
test "receiver and arguments are evaluated once in order" {
    let mut n = 3i32
    assert n.min(update(mut n)) == 3
    assert n == 4
    assert n.max(update(mut n)) == 5
    assert n == 5
}
test "scalar methods share free function semantics" {
    assert floor_root(-1.0) == max(-1.0f32, 0.02).sqrt()
    assert cap(16777218.0) == 16777217.0f64
    assert distance(-20) == -2
    assert distance(20) == 9
    let wide = 18446744073709551615u64
    assert wide.min(7) == 7u64
    assert wide.max(7) == wide
    let k = 255u8
    assert k.clamp(0, 3) == 3u8
}
test "match operands retain element types and dimensions" {
    assert component(0) == -2.0
    assert component(1) == 4.0
    let a = vec2u(5, 6) - match 0i32 { 0 => 3, _ => 4 }
    assert a.y == 3u32
    let b = mat4.identity() * match 1i32 { 0 => vec4(0.0), _ => vec4(2.0) }
    assert b.w == 2.0
    let c = 8.0 / match 0i32 { 0 => vec3(4.0), _ => vec3(2.0) }
    assert c.z == 2.0
}
test "integer methods leave later type constraints intact" {
    assert total() == 6.0
    assert count() == 1.0
    let n = 1
    let zeros = n.leading_zeros()
    let wider: u64 = n
    assert wider == 1u64
    assert zeros == 63u32
    let big = 4294967296
    let exact = big.to_f64()
    let n64: u64 = big
    assert exact == 4294967296.0f64
    assert n64 == 4294967296u64
}
"#;

#[test]
fn numeric_methods_and_broadcast_across_targets() {
    let dir = std::env::temp_dir().join(format!("slime-city-numeric-{}", std::process::id()));
    fs::create_dir(&dir).expect("scratch directory");
    fs::write(dir.join("city.slime"), CITY).expect("city module");
    let run = |program: &str, args: &[&str]| {
        let output = Command::new(program)
            .args(args)
            .current_dir(&dir)
            .output()
            .expect("run command");
        assert!(output.status.success(), "{program} {args:?}: {output:?}");
    };
    let slime = env!("CARGO_BIN_EXE_slime");
    run(slime, &["check", "city.slime"]);
    for backend in ["vm", "jit"] {
        run(
            slime,
            &["test", "city.slime", "--backend", backend, "--no-record"],
        );
    }
    run(
        slime,
        &[
            "build",
            "city.slime",
            "--lib",
            "--target",
            "web",
            "--release",
            "--out",
            "out",
        ],
    );
    run(
        "node",
        &[
            "--input-type=module",
            "-e",
            r#"
        import fs from "node:fs";
        import assert from "node:assert/strict";
        const {instance} = await WebAssembly.instantiate(fs.readFileSync("out/city.wasm"));
        const city = instance.exports;
        assert.equal(city.floor_root(-1), Math.fround(Math.sqrt(Math.fround(0.02))));
        assert.equal(city.cap(16777218), 16777217);
        assert.equal(city.distance(-100), -2);
        assert.equal(city.component(0), -2);
        assert.equal(city.component(1), 4);
        assert.equal(city.total(), 6);
        assert.equal(city.count(), 1);
    "#,
        ],
    );
    fs::remove_dir_all(dir).expect("remove test outputs");
}

#[test]
fn invalid_methods_and_broadcasts_fail_during_checking() {
    for (expr, code) in [
        ("t.min()", "E0309"),
        ("w.max(1, 2)", "E0309"),
        ("t.clamp(1.0)", "E0309"),
        ("w.to_f32(0)", "E0309"),
        ("t.max(1.0f64)", "E0301"),
        ("w.min(1u32)", "E0301"),
        ("t.clamp(1.0, 2)", "E0301"),
        ("a * match w { 0 => 1.0, _ => 2 }", "E0301"),
        ("a / match w { 0 => 1, _ => 2 }", "E0301"),
        ("a * match w { 0 => vec2(1.0), _ => vec2(2.0) }", "E0301"),
        ("a * match w { 0 => vec3(1.0), _ => 2.0 }", "E0301"),
        ("w + match w { 0 => a, _ => a }", "E0301"),
    ] {
        let source = format!("fn bad(t: f32, w: i32, a: vec3) {{ let value = {expr} }}");
        let errors = slime_lower::compile_source(&source).expect_err(expr);
        assert!(
            errors
                .iter()
                .any(|d| d.code.is_some_and(|c| c.as_str() == code)),
            "{expr}: {errors:?}"
        );
    }
}
