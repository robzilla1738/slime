//! Exercise the native ABI and prove the four-lane body actually produced the prefix.
#![cfg(all(unix, any(target_arch = "aarch64", target_arch = "x86_64")))]

use slime_llvm::emit::compute::{supports_native_simd, Batch, Buffer};
use slime_llvm::{CodegenOptions, TargetCpu};
use std::{fs, path::Path, process::Command};

const MAPS: &str = r#"
@cpu_gpu fn plus(x:f32, y:f32) -> f32 { x+y }
@cpu_gpu fn minus(x:f32, y:f32) -> f32 { x-y }
@export("product")
@cpu_gpu pub fn times(x:f32, y:f32) -> f32 { x*y }
@cpu_gpu fn quotient(x:f32, y:f32) -> f32 { x/y }
@cpu_gpu fn chain(x:f32, y:f32) -> f32 { x*y+x }
@cpu_gpu fn reverse(x:f32, y:f32) -> f32 { y-x }
@cpu_gpu fn blend(x:f32, y:f32) -> f32 { let delta = y-x; x + delta*0.25f32 }
"#;
const OPS: [(&str, &str); 7] = [
    ("plus", "add"),
    ("minus", "sub"),
    ("times", "mul"),
    ("quotient", "div"),
    ("chain", "mul"),
    ("reverse", "sub"),
    ("blend", "mul"),
];

fn success(command: &mut Command) -> String {
    let output = command.output().expect("run command");
    assert!(
        output.status.success(),
        "{command:?}\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("command output is UTF-8")
}

#[test]
fn forced_native_simd_runs_vectors_preserves_tails_and_rejects_unsupported_maps(
) -> std::io::Result<()> {
    let dir = std::env::temp_dir().join(format!("slime-native-simd-{}", std::process::id()));
    fs::create_dir_all(&dir)?;
    let build = |target: &str| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_slime"));
        cmd.current_dir(&dir).args([
            "build",
            "maps.slime",
            "--lib",
            "--target",
            target,
            "--release",
            "--emit-compute",
            "--simd128",
            "--emit-llvm",
            "--out",
            "out",
        ]);
        cmd
    };
    let src = dir.join("maps.slime");
    fs::write(&src, MAPS)?;
    success(&mut build("native"));
    let out = dir.join("out");
    let assembly = success(
        Command::new("llvm-objdump")
            .current_dir(&out)
            .args(["-d", "libmaps.o"]),
    );
    for op in ["add", "sub", "mul", "div"] {
        let instruction = assembly
            .lines()
            .find(|line| {
                if cfg!(target_arch = "aarch64") {
                    line.contains(&format!("f{op}")) && line.contains(".4s")
                } else {
                    line.contains(&format!("{op}ps"))
                }
            })
            .expect("missing native packed instruction");
        println!("{instruction}");
    }
    for (name, _) in OPS {
        let symbol = format!("slime_map_{name}_scalar>:");
        let (_, rest) = assembly.split_once(&symbol).expect("missing scalar export");
        let body = rest
            .split("\n\n")
            .next()
            .filter(|body| !body.trim().is_empty())
            .expect("empty scalar disassembly");
        assert!(
            !body.contains(".4s")
                && !["addps", "subps", "mulps", "divps"]
                    .iter()
                    .any(|op| body.contains(op)),
            "packed arithmetic in {symbol}{body}"
        );
    }
    fs::write(out.join("test.c"), include_str!("native_simd.c"))?;
    let run = |input: &str, exe: &str, flags: &[&str]| {
        success(
            Command::new("clang")
                .current_dir(&out)
                .args([
                    "-std=c11",
                    "-O2",
                    "-ffp-contract=off",
                    "test.c",
                    input,
                    "-o",
                    exe,
                ])
                .args(flags),
        );
        print!("{}", success(&mut Command::new(out.join(exe))));
    };
    run("libmaps.a", "original", &[]);
    let ir = fs::read_to_string(out.join("maps.ll"))?;
    assert!(ir.contains("define internal float @plus("));
    let mut changed = 0;
    let mutant = ir
        .lines()
        .map(|line| {
            for (op, replacement) in [
                ("fadd", "fsub"),
                ("fsub", "fadd"),
                ("fmul", "fdiv"),
                ("fdiv", "fmul"),
            ] {
                if line.contains(&format!("= {op} <4 x float>")) {
                    changed += 1;
                    return line.replace(op, replacement);
                }
            }
            line.to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(changed, 10);
    fs::write(out.join("mutant.ll"), mutant)?;
    run("mutant.ll", "mutated", &["-DMUTATED"]);

    fs::write(&src, "@cpu_gpu fn times(x:f32, y:f32) -> f32 { x*y }")?;
    success(&mut build("c"));
    fs::write(
        out.join("consumer.cpp"),
        r#"
#include "maps.h"
int main() {
    const float a[] = {1, 2, 3, 4, 5};
    float out[5];
    if (slime_map_times_simd(5, a, a, out) != 1 || out[0] != 1 || out[4] != 25) return 1;
    return slime_map_times_auto(3, a, a, out) != 3 || out[2] != 9;
}
"#,
    )?;
    success(Command::new("clang++").current_dir(&out).args([
        "-std=c++17",
        "consumer.cpp",
        "libmaps.a",
        "-o",
        "consumer",
    ]));
    success(&mut Command::new(out.join("consumer")));

    let previous = fs::read(out.join("libmaps.a"))?;
    for body in ["x*x", "round(y-x)", "if x > y { x } else { y }"] {
        fs::write(
            &src,
            format!("@cpu_gpu fn unsupported(x:f32, y:f32) -> f32 {{ {body} }}"),
        )?;
        let failure = build("c").output()?;
        assert!(!failure.status.success());
        assert!(String::from_utf8_lossy(&failure.stderr).contains("native SIMD requires"));
        assert_eq!(fs::read(out.join("libmaps.a"))?, previous);
    }
    Ok(())
}

// Require a packed XMM instruction in the specific exported function. A
// vectorized neighbor or a scalar instruction elsewhere cannot satisfy this.
fn check_x86_object(file: &Path, format: &str, cpu: TargetCpu) {
    let asm = success(
        Command::new("llvm-objdump")
            .args(["-d", "--no-show-raw-insn"])
            .arg(file),
    );
    assert!(asm.contains(format), "wrong object format: {asm}");
    let prefix = if cpu == TargetCpu::Generic { "" } else { "v" };
    for (name, op) in OPS {
        let symbol = format!("<slime_map_{name}_simd>:");
        let (_, rest) = asm.split_once(&symbol).expect("missing SIMD export");
        let body = rest.split("\n\n").next().expect("missing function body");
        let packed = format!("{prefix}{op}ps");
        let line = body
            .lines()
            .find(|line| line.split_whitespace().nth(1) == Some(&packed) && line.contains("%xmm"))
            .unwrap_or_else(|| panic!("missing {packed} in {symbol}{body}"));
        println!("{} {format} {} {name} {line}", file.display(), cpu.as_str());
    }
}

#[test]
fn x86_maps_preserve_cpu_and_bindings_in_elf_and_coff() -> std::io::Result<()> {
    let dir = std::env::temp_dir().join(format!("slime-x86-maps-{}", std::process::id()));
    fs::create_dir_all(&dir)?;
    fs::write(dir.join("maps.slime"), MAPS)?;
    let mir =
        slime_lower::compile_to_mir_with_profile("maps", MAPS, slime_lower::BuildProfile::Release)
            .expect("lower native maps");
    let mut batches = OPS.map(|(name, _)| Batch {
        function: name.to_owned(),
        symbol: format!("slime_map_{name}"),
        simd: true,
        buffers: (0..3)
            .map(|_| Buffer {
                stride: 4,
                fields: std::iter::once(0..4).collect(),
            })
            .collect(),
    });
    let mut chain = mir
        .func_by_name("chain")
        .expect("missing chain fixture")
        .clone();
    assert!(supports_native_simd(&chain, &batches[0].buffers));
    chain.is_fast_math = true;
    assert!(!supports_native_simd(&chain, &batches[0].buffers));
    chain.is_fast_math = false;
    batches[0].buffers[1].stride = 0;
    assert!(!supports_native_simd(&chain, &batches[0].buffers));
    batches[0].buffers[1].stride = 4;
    let windows_build = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_slime"));
        command.current_dir(&dir).args([
            "build",
            "maps.slime",
            "--lib",
            "--target",
            "windows-x86_64-msvc",
            "--release",
            "--emit-llvm",
        ]);
        command
    };
    success(windows_build().args(["--out", "plain"]));
    let header = fs::read_to_string(dir.join("plain/maps.h"))?;
    assert!(header.contains("product") && !header.contains("slime_map_"));
    for unsupported in ["apple-m1", "native"] {
        let failure = windows_build()
            .args([
                "--emit-compute",
                "--simd128",
                "--target-cpu",
                unsupported,
                "--out",
                "bad",
            ])
            .output()?;
        assert!(!failure.status.success());
        assert!(String::from_utf8_lossy(&failure.stderr).contains("Windows SIMD requires"));
        assert!(!dir.join("bad/maps.obj").exists());
    }
    for cpu in [TargetCpu::Generic, TargetCpu::X86_64V3] {
        let out = dir.join(cpu.as_str());
        success(
            windows_build()
                .args([
                    "--emit-compute",
                    "--simd128",
                    "--target-cpu",
                    cpu.as_str(),
                    "--out",
                ])
                .arg(&out),
        );
        check_x86_object(&out.join("maps.obj"), "coff-x86-64", cpu);

        let opts = CodegenOptions {
            native_triple: "x86_64-unknown-linux-gnu".into(),
            target_cpu: cpu,
            simd128: true,
            profile: slime_mir::BuildProfile::Release,
            export_aliases: vec![("times".into(), "product".into())],
            ..CodegenOptions::default()
        };
        let module = slime_llvm::emit::emit_module_with_compute(&mir, &opts, None, &batches)
            .expect("emit Linux SIMD");
        fs::write(out.join("linux.ll"), module.llvm_ir)?;
        // llc gets no architecture or CPU flags: the emitted IR must carry them.
        for (ir, object, format) in [
            ("linux.ll", "linux.o", "elf64-x86-64"),
            ("maps.ll", "win.obj", "coff-x86-64"),
        ] {
            success(Command::new("llc").current_dir(&out).args([
                "-filetype=obj",
                ir,
                "-o",
                object,
            ]));
            check_x86_object(&out.join(object), format, cpu);
        }
        let symbols = success(Command::new("llvm-nm").current_dir(&out).args([
            "-g",
            "--defined-only",
            "maps.lib",
        ]));
        for (name, _) in OPS {
            assert!(
                symbols.contains(&format!(" T slime_map_{name}_simd")),
                "{symbols}"
            );
        }
        for (name, _) in OPS {
            assert!(
                symbols.contains(&format!(" T slime_map_{name}_scalar")),
                "{symbols}"
            );
        }
        for (name, _) in OPS {
            assert!(
                symbols.contains(&format!(" T slime_map_{name}_auto")),
                "{symbols}"
            );
        }
        assert!(symbols.contains(" T product"));
        fs::write(
            out.join("consumer.c"),
            r#"#include "maps.h"
uint32_t probe(const float *a, const float *b, float *out) {
    return slime_map_times_simd(7, a, b, out);
}
"#,
        )?;
        success(Command::new("clang").current_dir(&out).args([
            "-target",
            "x86_64-pc-windows-msvc",
            "-ffreestanding",
            "-std=c11",
            "-Werror",
            "-c",
            "consumer.c",
        ]));
    }
    Ok(())
}
