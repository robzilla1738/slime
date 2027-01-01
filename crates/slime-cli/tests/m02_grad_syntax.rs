//! End-to-end tests for M02 surface syntax `let (loss, slope) = grad(simulate)(launch_angle)`.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_TMP: AtomicU64 = AtomicU64::new(0);

fn temp_dir(prefix: &str) -> PathBuf {
    let n = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("{prefix}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn slime(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_slime"))
        .args(args)
        .output()
        .expect("run slime")
}

fn output_text(o: &Output) -> String {
    format!(
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

#[test]
fn grad_surface_syntax_runs_vm_jit_and_native_with_finite_diff_parity() {
    let dir = temp_dir("m02_grad_e2e");
    let src = dir.join("grad_demo.slime");
    fs::write(
        &src,
        r#"
fn drag(v: f64) -> f64 {
    0.05 * v * v
}

fn simulate(launch_angle: f64) -> f64 {
    let mut vx = cos(launch_angle) * 10.0
    let mut vy = sin(launch_angle) * 10.0
    let mut x = 0.0
    let mut y = 0.0
    let dt = 0.1
    for _ in 0..10 {
        let speed = sqrt(vx * vx + vy * vy)
        let ax = 0.0 - drag(speed) * (vx / speed)
        let ay = 0.0 - 9.81 - drag(speed) * (vy / speed)
        vx = vx + ax * dt
        vy = vy + ay * dt
        x = x + vx * dt
        y = y + vy * dt
    }
    let dx = x - 6.0
    let dy = y - 1.5
    dx * dx + dy * dy
}

fn simulate_steps(angle: f64, steps: i32) -> f64 {
    let mut acc = angle
    for _ in 0..steps {
        acc = acc + 0.25 * sin(acc)
    }
    acc * acc
}

fn rosenbrock(x: f64, y: f64) -> f64 {
    let a = 1.0 - x
    let b = y - x * x
    a * a + 100.0 * b * b
}

fn poly_f32(x: f32) -> f32 {
    if x > 0.0f32 {
        x * x * x - 2.0f32 * x + 1.0f32
    } else {
        x * x + 1.0f32
    }
}

fn vec3_energy(p: vec3) -> f32 {
    p.x * p.x + 2.0f32 * p.y * p.y + 3.0f32 * p.z * p.z
}

fn scaled_default(x: f64, scale: f64 = 3.0) -> f64 {
    scale * x * x
}

fn loop_cubic(x: f64) -> f64 {
    let mut acc = 0.0
    for _ in 0..4 {
        acc = acc + x * x * x
    }
    acc
}

pub fn main() -> i32 {
    let launch_angle = 0.72
    let (loss, slope) = grad(simulate)(launch_angle)
    let h = 1.0e-6
    let fd = (simulate(launch_angle + h) - simulate(launch_angle - h)) / (2.0 * h)
    if abs(loss - simulate(launch_angle)) > 1.0e-12 {
        return 1
    }
    if abs(slope - fd) > 1.0e-6 {
        return 2
    }

    let (sv, sg) = grad(simulate_steps)(0.5, 4)
    let sfd = (simulate_steps(0.5 + h, 4) - simulate_steps(0.5 - h, 4)) / (2.0 * h)
    if abs(sv - simulate_steps(0.5, 4)) > 1.0e-12 || abs(sg - sfd) > 1.0e-6 {
        return 3
    }

    let (rv, (gx, gy)) = grad(rosenbrock)(1.2, 0.9)
    let rfx = (rosenbrock(1.2 + h, 0.9) - rosenbrock(1.2 - h, 0.9)) / (2.0 * h)
    let rfy = (rosenbrock(1.2, 0.9 + h) - rosenbrock(1.2, 0.9 - h)) / (2.0 * h)
    if abs(rv - rosenbrock(1.2, 0.9)) > 1.0e-10 || abs(gx - rfx) > 1.0e-4 || abs(gy - rfy) > 1.0e-4 {
        return 4
    }

    let (pv, pg) = grad(poly_f32)(2.0f32)
    if abs(pv - 5.0f32) > 1.0e-5f32 || abs(pg - 10.0f32) > 1.0e-4f32 {
        return 5
    }

    let p = vec3(1.0f32, 2.0f32, 3.0f32)
    let (ev, eg) = grad(vec3_energy)(p)
    if abs(ev - 36.0f32) > 1.0e-5f32
        || abs(eg.x - 2.0f32) > 1.0e-5f32
        || abs(eg.y - 8.0f32) > 1.0e-5f32
        || abs(eg.z - 18.0f32) > 1.0e-5f32
    {
        return 6
    }

    let (dv, (dg_x, dg_s)) = grad(scaled_default)(2.0)
    if abs(dv - 12.0) > 1.0e-12 || abs(dg_x - 12.0) > 1.0e-12 || abs(dg_s - 4.0) > 1.0e-12 {
        return 7
    }

    let (nv, (ng_x, ng_s)) = grad(scaled_default)(scale: 5.0, x: 2.0)
    if abs(nv - 20.0) > 1.0e-12 || abs(ng_x - 20.0) > 1.0e-12 || abs(ng_s - 4.0) > 1.0e-12 {
        return 8
    }

    let (lv, lg) = grad(loop_cubic)(2.0)
    if abs(lv - 32.0) > 1.0e-12 || abs(lg - 48.0) > 1.0e-12 {
        return 9
    }

    0
}
"#,
    )
    .expect("write grad_demo.slime");
    let src_str = src.to_str().expect("utf8 path");

    // Verify user-defined `fn grad` still shadows the builtin cleanly in its own module.
    let shadow = dir.join("grad_shadow.slime");
    fs::write(
        &shadow,
        "fn grad(x: i32) -> i32 { x + 1 }\npub fn main() -> i32 { grad(41) - 42 }\n",
    )
    .expect("write grad_shadow.slime");
    let shadow_str = shadow.to_str().expect("utf8 path");
    let sh_vm = slime(&["run", shadow_str, "--backend", "vm", "--no-record", "--io-mode", "memory"]);
    assert!(sh_vm.status.success(), "shadow grad failed:\n{}", output_text(&sh_vm));

    let chk = slime(&["check", src_str]);
    assert!(chk.status.success(), "slime check failed:\n{}", output_text(&chk));

    for backend in ["vm", "jit"] {
        let out = slime(&["run", src_str, "--backend", backend, "--no-record", "--io-mode", "memory"]);
        assert!(
            out.status.success(),
            "slime run --backend {backend} failed (code={:?}):\n{}",
            out.status.code(),
            output_text(&out)
        );
    }

    let out_dir = dir.join("native_out");
    let build = slime(&[
        "build",
        src_str,
        "--target",
        "native",
        "--release",
        "--out",
        out_dir.to_str().expect("utf8 path"),
    ]);
    assert!(build.status.success(), "native build failed:\n{}", output_text(&build));
    let bin = out_dir.join("grad_demo");
    let run = Command::new(&bin).output().expect("run native binary");
    assert!(
        run.status.success(),
        "native grad_demo failed (code={:?}):\n{}",
        run.status.code(),
        output_text(&run)
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn grad_surface_syntax_emits_clear_diagnostics_for_invalid_uses() {
    let dir = temp_dir("m02_grad_diag");
    let cases = [
        (
            "bare_grad",
            "pub fn main() -> i32 { let _ = grad\n 0 }\n",
            "E_AD_UNSUPPORTED_OP",
        ),
        (
            "missing_call_args",
            "fn f(x: f64) -> f64 { x * x }\npub fn main() -> i32 { let _ = grad(f)\n 0 }\n",
            "E_AD_UNSUPPORTED_OP",
        ),
        (
            "wrong_arity",
            "fn f(x: f64) -> f64 { x * x }\npub fn main() -> i32 { let _ = grad(f, f)(1.0)\n 0 }\n",
            "E_AD_UNSUPPORTED_OP",
        ),
        (
            "non_direct_fn",
            "fn f(x: f64) -> f64 { x * x }\npub fn main() -> i32 { let h = f\n let _ = grad(h)(1.0)\n 0 }\n",
            "E_AD_UNSUPPORTED_OP",
        ),
        (
            "non_scalar_ret",
            "fn f(x: f64) -> i32 { 1 }\npub fn main() -> i32 { let _ = grad(f)(1.0)\n 0 }\n",
            "E_AD_UNSUPPORTED_TYPE",
        ),
        (
            "effectful",
            "fn f(x: f64) -> f64 uses { Console } { println(\"hi\")\n x * x }\npub fn main() -> i32 uses { Console } { let _ = grad(f)(1.0)\n 0 }\n",
            "E_AD_EFFECTFUL",
        ),
        (
            "fast_math",
            "@fast_math fn f(x: f64) -> f64 { x * x }\npub fn main() -> i32 { let _ = grad(f)(1.0)\n 0 }\n",
            "E_AD_FAST_MATH",
        ),
        (
            "recursive",
            "fn f(x: f64) -> f64 { if x <= 0.0 { 0.0 } else { f(x - 1.0) + x } }\npub fn main() -> i32 { let _ = grad(f)(2.0)\n 0 }\n",
            "E_AD_RECURSION",
        ),
        (
            "struct_param_enum_field",
            "enum Mode { A, B }\n@copy struct P { x: f64, m: Mode }\nfn f(p: P) -> f64 { p.x * p.x }\npub fn main() -> i32 { let _ = grad(f)(P { x: 2.0, m: Mode.A })\n 0 }\n",
            "E_AD_UNSUPPORTED_TYPE",
        ),
        (
            "mut_param",
            "fn f(mut x: f64) -> f64 { x = x + 1.0\n x }\npub fn main() -> i32 { let mut v = 1.0\n let _ = grad(f)(mut v)\n 0 }\n",
            "E_AD_UNSUPPORTED_TYPE",
        ),
        (
            "generic_fn",
            "fn f<T>(x: f64) -> f64 { x * x }\npub fn main() -> i32 { let _ = grad(f)(1.0)\n 0 }\n",
            "E_AD_UNSUPPORTED_OP",
        ),
        (
            "bad_arg_count",
            "fn f(x: f64) -> f64 { x * x }\npub fn main() -> i32 { let _ = grad(f)(1.0, 2.0)\n 0 }\n",
            "E0309",
        ),
        // An edge back to outer makes these nested gradients cyclic.
        (
            "nested_main_first",
            "pub fn main() -> i32 { let _ = grad(outer)(2.0)\n 0 }\nfn outer(x: f64) -> f64 { let (_, g) = grad(inner)(x)\n g }\nfn inner(x: f64) -> f64 { let (_, g) = grad(outer)(x)\n g }\n",
            "E_AD_UNSUPPORTED_OP",
        ),
        (
            "nested_outer_first",
            "fn inner(x: f64) -> f64 { let (_, g) = grad(outer)(x)\n g }\nfn outer(x: f64) -> f64 { let (_, g) = grad(inner)(x)\n g }\npub fn main() -> i32 { let _ = grad(outer)(2.0)\n 0 }\n",
            "E_AD_UNSUPPORTED_OP",
        ),
        (
            "nested_transitive",
            "pub fn main() -> i32 { let _ = grad(outer)(2.0)\n 0 }\nfn outer(x: f64) -> f64 { helper(x) }\nfn helper(x: f64) -> f64 { let (_, g) = grad(inner)(x)\n g }\nfn inner(x: f64) -> f64 { let (_, g) = grad(outer)(x)\n g }\n",
            "E_AD_UNSUPPORTED_OP",
        ),
    ];

    for (name, body, expected_code) in cases {
        let path = dir.join(format!("{name}.slime"));
        fs::write(&path, body).expect("write negative case");
        let out = slime(&["check", path.to_str().expect("utf8 path")]);
        assert!(
            !out.status.success(),
            "case `{name}` unexpectedly passed check:\n{}",
            output_text(&out)
        );
        let text = output_text(&out);
        assert!(
            text.contains(expected_code),
            "case `{name}` missing expected code `{expected_code}`:\n{text}"
        );
    }

    let _ = fs::remove_dir_all(&dir);
}

// Every ordering must evaluate (d/dx x², d²/dx² x²) at x = 2 as (4, 2).
#[test]
fn nested_grad_dag_is_independent_of_declaration_order_and_forwarding() {
    let dir = temp_dir("m02_grad_dag");
    let main = r#"pub fn main() -> i32 {
    let (v, g) = grad(outer)(2.0)
    assert v == 4.0f64
    assert g == 2.0f64
    0
}"#;
    let inner = "fn inner(x: f64) -> f64 { x * x }";
    let outer = "fn outer(x: f64) -> f64 { let (_, g) = grad(inner)(x)\n g }";
    let forwarding = "fn outer(x: f64) -> f64 { helper(x) }";
    let helper = "fn helper(x: f64) -> f64 { let (_, g) = grad(inner)(x)\n g }";
    for (name, source) in [
        ("nested_main_first", format!("{main}\n{outer}\n{inner}")),
        ("nested_outer_first", format!("{inner}\n{outer}\n{main}")),
        (
            "nested_transitive",
            format!("{main}\n{forwarding}\n{helper}\n{inner}"),
        ),
    ] {
        let path = dir.join(format!("{name}.slime"));
        fs::write(&path, source).expect("write nested gradient");
        let src = path.to_str().expect("utf8 path");
        let check = slime(&["check", src]);
        assert!(check.status.success(), "{name}: {}", output_text(&check));
        for backend in ["vm", "jit", "native"] {
            let run = slime(&["run", src, "--backend", backend, "--no-record"]);
            assert!(
                run.status.success(),
                "{name} {backend}: {}",
                output_text(&run)
            );
            assert_eq!(
                String::from_utf8_lossy(&run.stdout).trim(),
                "0",
                "{name} {backend}"
            );
        }
    }
    let _ = fs::remove_dir_all(dir);
}
