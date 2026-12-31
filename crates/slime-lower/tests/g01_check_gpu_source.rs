//! Regression tests proving `@gpu` and `@cpu_gpu` source functions are checked
//! for capabilities, transitive host I/O (`print`/`println`/`dbg`/`fmt_into`),
//! `extern "c"` FFI, callback `Path` references, and recursion on `compile_to_mir`
//! / `compile_source` / `compile_to_gpu`.

use slime_lower::{compile_source, compile_to_gpu, compile_to_mir, verify_mir};

fn assert_rejected(label: &str, src: &str, expected_code: &str, expected_feature: &str) {
    let diags = compile_to_mir(label, src)
        .expect_err(&format!("[{label}] expected compile_to_mir error {expected_code}"));
    let matched = diags.iter().any(|d| {
        d.code.as_ref().map(|c| c.as_str()) == Some(expected_code)
            && d.notes.iter().any(|n| n == expected_feature)
    });
    assert!(
        matched,
        "[{label}] expected {expected_code} + {expected_feature}, got: {diags:?}"
    );
}

#[test]
fn rejects_gpu_capabilities_host_io_ffi_callbacks_and_recursion_via_compile_to_mir() {
    assert_rejected(
        "explain_gpu_uses_fs",
        "@gpu(compute) @workgroup_size(1) fn k() uses { Fs } {}",
        "E_GPU_EFFECT",
        "missing_feature=host_capabilities",
    );
    assert_rejected(
        "gpu_helper_uses_net",
        r#"
fn helper() uses { Net } {}
@gpu(compute) @workgroup_size(1) fn k() { helper() }
"#,
        "E_GPU_EFFECT",
        "missing_feature=host_capabilities",
    );
    assert_rejected(
        "gpu_transitive_dbg",
        r#"
fn helper(x: i32) -> i32 { dbg(x) }
@gpu(compute) @workgroup_size(1) fn k() { let _ = helper(1i32) }
"#,
        "E_GPU_EFFECT",
        "missing_feature=host_io",
    );
    assert_rejected(
        "gpu_transitive_fmt_into",
        r#"
fn helper(mut s: String) { fmt_into(s, "x") }
@gpu(compute) @workgroup_size(1) fn k() { let mut s = ""; helper(s) }
"#,
        "E_GPU_EFFECT",
        "missing_feature=host_io",
    );
    assert_rejected(
        "gpu_direct_extern_c",
        r#"
@!trusted
extern "c" fn slime_c_probe() -> i32
@gpu(compute) @workgroup_size(1) fn k() { let _ = slime_c_probe() }
"#,
        "E_GPU_ILLEGAL_OP",
        "missing_feature=host_ffi",
    );
    assert_rejected(
        "gpu_transitive_extern_c",
        r#"
@!trusted
extern "c" fn slime_c_probe() -> i32
fn helper() -> i32 { slime_c_probe() }
@gpu(compute) @workgroup_size(1) fn k() { let _ = helper() }
"#,
        "E_GPU_ILLEGAL_OP",
        "missing_feature=host_ffi",
    );
    assert_rejected(
        "gpu_callback_path_print",
        r#"
fn noisy() { println(1i32) }
fn apply(f: Fn()) { f() }
@gpu(compute) @workgroup_size(1) fn k() { apply(noisy) }
"#,
        "E_GPU_EFFECT",
        "missing_feature=host_io",
    );
    assert_rejected(
        "explain_gpu_self_recursion",
        "@gpu(compute) @workgroup_size(1) fn k() { k() }",
        "E_GPU_RECURSION",
        "missing_feature=recursion",
    );
    assert_rejected(
        "gpu_mutual_recursion",
        r#"
fn a(x: i32) -> i32 { if x > 0i32 { b(x - 1i32) } else { 0i32 } }
fn b(x: i32) -> i32 { a(x) }
@gpu(compute) @workgroup_size(1) fn k() { let _ = a(3i32) }
"#,
        "E_GPU_RECURSION",
        "missing_feature=recursion",
    );
    assert_rejected(
        "cpu_gpu_direct_println",
        r#"
@cpu_gpu
fn k(x: f32) -> f32 {
    println(x)
    x
}
"#,
        "E_GPU_EFFECT",
        "missing_feature=host_io",
    );
    assert_rejected(
        "cpu_gpu_uses_fs",
        r#"
@cpu_gpu
fn k(x: f32) -> f32 uses { Fs } { x }
"#,
        "E_GPU_EFFECT",
        "missing_feature=host_capabilities",
    );
    assert_rejected(
        "cpu_gpu_self_recursion",
        r#"
@cpu_gpu
fn k(x: f32) -> f32 { k(x) }
"#,
        "E_GPU_RECURSION",
        "missing_feature=recursion",
    );
}

#[test]
fn pure_gpu_and_non_recursive_trait_impls_still_compile() {
    let src = r#"
trait Step { fn run(self, x: f32) -> f32 }
@copy struct A { v: f32 }
@copy struct B { v: f32 }
impl Step for B { fn run(self, x: f32) -> f32 { x + self.v } }
impl Step for A { fn run(self, x: f32) -> f32 { let b = B { v: self.v }; b.run(x) } }

@gpu(compute) @workgroup_size(64, 1, 1)
pub fn cs(
    @builtin(global_invocation_id) gid: vec3u,
    @storage(read_write) out: [f32],
) {
    let a = A { v: 1.0 }
    let mut acc = 0.0
    for _ in 0..4 {
        acc = a.run(acc)
    }
    out[gid.x] = acc
}
"#;
    let _ = compile_source(src).expect("compile_source");
    let mut mir = compile_to_mir("pure_gpu_ok", src).expect("compile_to_mir");
    verify_mir(&mut mir).expect("verify_mir");
    let _ = compile_to_gpu("pure_gpu_ok", src).expect("compile_to_gpu");
}
