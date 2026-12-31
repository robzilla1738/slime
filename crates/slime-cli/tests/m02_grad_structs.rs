//! `grad(f)(args...)` over struct, nested struct, generic struct, array-of-struct and mixed
//! tuple parameters. Every gradient is checked against central finite differences on the
//! VM, the JIT and a native release build. Types without a gradient stay refused.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

fn temp_dir(prefix: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("{prefix}_{}", std::process::id()));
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

fn text(o: &Output) -> String {
    format!(
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

const PROGRAM: &str = r#"
@copy
struct Body {
    mass: f64,
    steps: i32,
    pos: vec3,
    active: bool,
}

@copy
struct Pair<T> {
    a: T,
    b: T,
}

@copy
struct Rig {
    body: Body,
    tag: u32,
    weights: [f64; 3],
    span: (f64, f64),
}

fn energy(b: Body, k: f64) -> f64 {
    let n = b.steps.to_f64()
    let px = b.pos.x.to_f64()
    let py = b.pos.y.to_f64()
    let pz = b.pos.z.to_f64()
    b.mass * k * k + n * px * py + 3.0 * pz * b.mass
}

fn rig_loss(r: Rig) -> f64 {
    let mut acc = 0.0
    for i in 0..3 {
        acc = acc + r.weights[i] * r.weights[i] * (i + 1).to_f64()
    }
    acc + r.body.mass * r.span.0 - r.span.1 * r.span.1 + r.tag.to_f64() * r.body.mass
}

fn pair_loss(p: Pair<f64>) -> f64 {
    p.a * p.a * p.b + sin(p.b)
}

fn mixed(t: (f64, i32, f64)) -> f64 {
    t.0 * t.2 * t.1.to_f64() + t.2 * t.2
}

fn mixed_one(t: (f64, u32)) -> f64 {
    t.0 * t.0 * t.1.to_f64()
}

fn swarm(bodies: [Body; 3]) -> f64 {
    let mut acc = 0.0
    for i in 0..3 {
        acc = acc + bodies[i].mass * bodies[i].mass * (i + 2).to_f64()
    }
    acc
}

fn near(a: f64, b: f64) -> bool {
    abs(a - b) <= 1.0e-5 * (1.0 + abs(b))
}

pub fn main() -> i32 {
    let h = 1.0e-6
    let b = Body { mass: 1.5, steps: 4, pos: vec3(0.5, -1.25, 2.0), active: true }

    let (e, (gb, gk)) = grad(energy)(b, 0.75)
    if !near(e, energy(b, 0.75)) { return 1 }
    let fd_mass = (energy(Body { mass: 1.5 + h, steps: 4, pos: b.pos, active: true }, 0.75)
        - energy(Body { mass: 1.5 - h, steps: 4, pos: b.pos, active: true }, 0.75)) / (2.0 * h)
    let fd_k = (energy(b, 0.75 + h) - energy(b, 0.75 - h)) / (2.0 * h)
    if !near(gb.mass, fd_mass) || !near(gk, fd_k) { return 2 }
    if gb.steps != 0 || gb.active { return 3 }
    let gpos = vec3(-5.0, 2.0, 4.5)
    if length(gb.pos - gpos) > 1.0e-4 { return 4 }

    let r = Rig { body: b, tag: 7, weights: [0.5, -2.0, 1.25], span: (3.0, -0.5) }
    let (rl, gr) = grad(rig_loss)(r)
    if !near(rl, rig_loss(r)) { return 5 }
    if gr.tag != 0 || gr.body.steps != 0 || gr.body.active { return 6 }
    let mut rp = r
    rp.weights[1] = -2.0 + h
    let mut rm = r
    rm.weights[1] = -2.0 - h
    if !near(gr.weights[1], (rig_loss(rp) - rig_loss(rm)) / (2.0 * h)) { return 7 }
    rp = r
    rp.body.mass = 1.5 + h
    rm = r
    rm.body.mass = 1.5 - h
    if !near(gr.body.mass, (rig_loss(rp) - rig_loss(rm)) / (2.0 * h)) { return 8 }
    rp = r
    rp.span.1 = -0.5 + h
    rm = r
    rm.span.1 = -0.5 - h
    if !near(gr.span.1, (rig_loss(rp) - rig_loss(rm)) / (2.0 * h)) { return 9 }

    let p = Pair { a: 1.25, b: 0.4 }
    let (pl, gp) = grad(pair_loss)(p)
    if !near(pl, pair_loss(p)) { return 10 }
    if !near(gp.a, (pair_loss(Pair { a: 1.25 + h, b: 0.4 }) - pair_loss(Pair { a: 1.25 - h, b: 0.4 })) / (2.0 * h)) { return 11 }
    if !near(gp.b, (pair_loss(Pair { a: 1.25, b: 0.4 + h }) - pair_loss(Pair { a: 1.25, b: 0.4 - h })) / (2.0 * h)) { return 12 }

    let (ml, (g0, g2)) = grad(mixed)((0.5, 3, -1.5))
    if !near(ml, mixed((0.5, 3, -1.5))) { return 13 }
    if !near(g0, (mixed((0.5 + h, 3, -1.5)) - mixed((0.5 - h, 3, -1.5))) / (2.0 * h)) { return 14 }
    if !near(g2, (mixed((0.5, 3, -1.5 + h)) - mixed((0.5, 3, -1.5 - h))) / (2.0 * h)) { return 15 }

    let (m1, g1) = grad(mixed_one)((2.0, 5))
    if !near(m1, 20.0) || !near(g1, 20.0) { return 16 }

    let bodies = [b, Body { mass: -0.75, steps: 1, pos: b.pos, active: false }, Body { mass: 2.5, steps: 9, pos: b.pos, active: true }]
    let (sl, gs) = grad(swarm)(bodies)
    if !near(sl, swarm(bodies)) { return 17 }
    for i in 0..3 {
        let want = 2.0 * bodies[i].mass * (i + 2).to_f64()
        if !near(gs[i].mass, want) || gs[i].steps != 0 || gs[i].active { return 18 }
    }
    0
}
"#;

#[test]
fn struct_and_mixed_tuple_gradients_match_finite_differences_on_every_engine() {
    let dir = temp_dir("m02_grad_structs");
    let src = dir.join("grad_structs.slime");
    fs::write(&src, PROGRAM).expect("write program");
    let src = src.to_str().expect("utf8 path");
    for backend in ["vm", "jit"] {
        let out = slime(&["run", src, "--backend", backend, "--no-record", "--io-mode", "memory"]);
        assert!(out.status.success(), "{backend} failed (code={:?}):\n{}", out.status.code(), text(&out));
    }
    let out_dir = dir.join("native_out");
    let build = slime(&[
        "build",
        src,
        "--target",
        "native",
        "--release",
        "--out",
        out_dir.to_str().expect("utf8 path"),
    ]);
    assert!(build.status.success(), "native build failed:\n{}", text(&build));
    let exe = out_dir.join(if cfg!(windows) { "grad_structs.exe" } else { "grad_structs" });
    let run = Command::new(&exe).output().expect("run native binary");
    assert!(run.status.success(), "native failed (code={:?}):\n{}", run.status.code(), text(&run));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn inputs_without_a_zero_or_a_consistent_gradient_stay_refused() {
    let dir = temp_dir("m02_grad_structs_refused");
    let cases = [
        (
            "enum_param",
            "enum Mode { A, B }\nfn f(m: Mode, x: f64) -> f64 { x * x }\npub fn main() -> i32 { let _ = grad(f)(Mode.A, 1.0)\n 0 }\n",
        ),
        (
            "enum_field",
            "enum Mode { A, B }\n@copy struct S { x: f64, m: Mode }\nfn f(s: S) -> f64 { s.x * s.x }\npub fn main() -> i32 { let _ = grad(f)(S { x: 1.0, m: Mode.A })\n 0 }\n",
        ),
        (
            "string_field",
            "struct S { x: f64, name: String }\nfn f(s: S) -> f64 { s.x * s.x }\npub fn main() -> i32 { let _ = grad(f)(S { x: 1.0, name: String.from(\"n\") })\n 0 }\n",
        ),
        (
            "nested_mixed_tuple",
            "fn f(t: (f64, (f64, i32))) -> f64 { t.0 * t.1.0 }\npub fn main() -> i32 { let _ = grad(f)((1.0, (2.0, 3)))\n 0 }\n",
        ),
        (
            "mixed_tuple_field",
            "@copy struct S { t: (f64, i32) }\nfn f(s: S) -> f64 { s.t.0 * s.t.0 }\npub fn main() -> i32 { let _ = grad(f)(S { t: (1.0, 2) })\n 0 }\n",
        ),
        (
            "mut_struct_param",
            "@copy struct S { x: f64 }\nfn f(mut s: S) -> f64 { s.x = s.x * 2.0\n s.x }\npub fn main() -> i32 { let mut s = S { x: 1.0 }\n let _ = grad(f)(mut s)\n 0 }\n",
        ),
    ];
    for (name, body) in cases {
        let path = dir.join(format!("{name}.slime"));
        fs::write(&path, body).expect("write case");
        let out = slime(&["check", path.to_str().expect("utf8 path")]);
        let report = text(&out);
        assert!(!out.status.success(), "`{name}` unexpectedly passed:\n{report}");
        assert!(report.contains("E_AD_UNSUPPORTED_TYPE"), "`{name}` lacks E_AD_UNSUPPORTED_TYPE:\n{report}");
    }
    let _ = fs::remove_dir_all(&dir);
}
