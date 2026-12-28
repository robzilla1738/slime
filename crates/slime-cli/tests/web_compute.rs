//! Generate the actual sidecars, execute both Wasm interfaces and optionally
//! exercise WebGPU in a real browser with SLIME_TEST_CHROME=/path/to/chrome.
use std::{fs, process::Command};

fn success(command: &mut Command) {
    let output = command.output().expect("spawn command");
    print!("{}", String::from_utf8_lossy(&output.stdout));
    assert!(
        output.status.success(),
        "{command:?}\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn chrome_result_handles_launch_failures() {
    let tests = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tools/chrome-result.test.mjs");
    success(Command::new("node").arg("--test").arg(tests));
}

#[test]
fn compute_loader_is_opt_in_and_preserves_library_exports() {
    let dir = std::env::temp_dir().join(format!("slime-compute-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("compute test directory");
    fs::write(
        dir.join("maps.slime"),
        concat!(
            r#"
@copy
struct Unused { x: i32, }

@copy
struct Padded {
    energy: f32,
    v: vec3,
    mass: f32,
}

@cpu_gpu
fn adjust(p: Padded, @uniform factor: f32) -> Padded {
    Padded { energy: p.energy + p.mass, v: p.v * factor, mass: p.mass }
}

@copy
struct Input { x: f32, }
@copy
struct Output { x: f32, }
@cpu_gpu
fn convert(p: Input) -> Output { Output { x: p.x } }

@cpu_gpu
fn drive(x: f32, @uniform gain: f32, y: f32, @uniform force: vec4) -> f32 {
    x * gain + y * force.x + force.w
}

@cpu_gpu
fn nearest(x: f32) -> f32 { round(x) }
@cpu_gpu
fn nearest2(x: vec2) -> vec2 { round(x) }
@cpu_gpu
fn nearest3(x: vec3) -> vec3 { round(x) }
@cpu_gpu
fn nearest4(x: vec4) -> vec4 { round(x) }

@cpu_gpu
fn unit2(x: vec2) -> vec2 { normalize(x) }
@cpu_gpu
fn unit3(x: vec3) -> vec3 { normalize(x) }
@cpu_gpu
fn unit4(x: vec4) -> vec4 { normalize(x) }

@export("mul")
@cpu_gpu
pub fn scale(x: f32, y: f32) -> f32 { x * y }
"#,
            include_str!("../../../bench/v06/conformance/lanes.slime"),
            include_str!("../../../bench/v06/conformance/division.slime"),
            include_str!("../../../bench/v06/conformance/integer-lanes.slime")
        ),
    )
    .expect("write test kernels");
    let build = |out: &str, compute: bool, release: bool| {
        let mut build = Command::new(env!("CARGO_BIN_EXE_slime"));
        build
            .current_dir(&dir)
            .args(["build", "maps.slime", "--lib", "--target", "web"]);
        success(
            build
                .args(release.then_some("--release"))
                .args(compute.then_some("--emit-compute"))
                .args(["--out", out]),
        );
    };
    build("plain", false, true);
    assert!(!dir.join("plain/maps.compute.mjs").exists());
    build("readable", true, false);
    build(".", true, true);
    let readable =
        fs::read_to_string(dir.join("readable/maps.compute.mjs")).expect("readable loader");
    let release = fs::read_to_string(dir.join("maps.compute.mjs")).expect("release loader");
    let source = include_str!("../../../runtime/slime-rt-web/slime_compute.mjs");
    let compact = include_str!("../../../runtime/slime-rt-web/slime_compute.min.mjs");
    assert!(
        compact.len() * 5 < source.len() * 3,
        "release runtime must save at least 40%"
    );
    assert_eq!(
        readable.strip_suffix(source).expect("readable runtime"),
        release.strip_suffix(compact).expect("compact runtime"),
        "both builds must expose identical kernels and bindings"
    );
    let declarations = fs::read_to_string(dir.join("maps.compute.d.mts")).expect("declarations");
    assert!(declarations.contains("\"adjust\"") && declarations.contains("\"scale\""));
    assert!(declarations.contains("runStepsGPU"));
    if std::env::var_os("SLIME_TEST_CHROME").is_some() {
        success(Command::new(env!("CARGO_BIN_EXE_slime"))
            .current_dir(&dir)
            .args(["build", "maps.slime", "--lib", "--target", "web", "--release",
                "--emit-compute", "--simd128", "--out", "vector"]));
    }
    fs::write(dir.join("workers.mjs"), include_str!("web_workers.mjs")).expect("worker tests");
    success(Command::new("node").current_dir(&dir).arg("workers.mjs"));
    fs::write(dir.join("chrome-result.mjs"), include_str!("../../../tools/chrome-result.mjs"))
        .expect("write browser launcher");
    fs::write(dir.join("check.mjs"), include_str!("web_compute.mjs")).expect("write JS test");
    success(Command::new("node").current_dir(&dir).arg("check.mjs"));
}

#[test]
fn reject_non_web_compute() {
    let result = Command::new(env!("CARGO_BIN_EXE_slime"))
        .args(["build", "maps.slime", "--emit-compute"])
        .output()
        .expect("invoke build");
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("--lib --target web"));
}

#[test]
fn explicit_simd_runs_vector_body_and_scalar_tail() {
    let dir = std::env::temp_dir().join(format!("slime-vector-{}", std::process::id()));
    fs::create_dir_all(&dir).expect("SIMD test directory");
    fs::write(
        dir.join("pair.slime"),
        r#"
@cpu_gpu fn plus(x:f32, y:f32) -> f32 { x+y }
@cpu_gpu fn minus(x:f32, y:f32) -> f32 { x-y }
@cpu_gpu fn times(x:f32, y:f32) -> f32 { x*y }
@cpu_gpu fn quotient(x:f32, y:f32) -> f32 { x/y }
@cpu_gpu fn gain(x:f32, @uniform y:f32) -> f32 { x*y }
@cpu_gpu fn chain(x:f32, y:f32) -> f32 { x*y+x }
"#,
    )
    .expect("write SIMD source");
    for (flag, folder) in [("--simd128", "vector"), ("--no-simd128", "ordinary")] {
        success(Command::new(env!("CARGO_BIN_EXE_slime"))
            .current_dir(&dir)
            .args(["build", "pair.slime", "--lib", "--target", "web", "--release",
                "--emit-compute", flag, "--out", folder]));
    }
    fs::write(dir.join("simd.mjs"), include_str!("web_simd.mjs")).expect("write SIMD runner");
    success(Command::new("node").current_dir(&dir).arg("simd.mjs"));
}
