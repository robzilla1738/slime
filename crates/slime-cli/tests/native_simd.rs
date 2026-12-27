//! Exercise the native ABI and prove the four-lane body actually produced the prefix.
#![cfg(all(unix, any(target_arch = "aarch64", target_arch = "x86_64")))]

use std::{fs, process::Command};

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
    fs::write(
        &src,
        r#"
@cpu_gpu fn plus(x:f32, y:f32) -> f32 { x+y }
@cpu_gpu fn minus(x:f32, y:f32) -> f32 { x-y }
@export("product")
@cpu_gpu pub fn times(x:f32, y:f32) -> f32 { x*y }
@cpu_gpu fn quotient(x:f32, y:f32) -> f32 { x/y }
"#,
    )?;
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
    fs::write(out.join("test.c"), include_str!("native_simd.c"))?;
    let run = |input: &str, exe: &str, flags: &[&str]| {
        success(
            Command::new("clang")
                .current_dir(&out)
                .args(["-std=c11", "-O2", "test.c", input, "-o", exe])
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
    assert_eq!(changed, 4);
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
    return slime_map_times_simd(5, a, a, out) != 1 || out[0] != 1 || out[4] != 25;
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
    for body in ["x*y+x", "y-x"] {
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
