//! Check issue #5 through public command paths, including package source maps.
use slime_lsp::json::parse_json;
use std::{fs, path::PathBuf, process::Command};

struct Project(PathBuf);
impl Project {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("slime-city-{name}-{}", std::process::id()));
        fs::create_dir(&dir).expect("create fixture directory");
        Self(dir)
    }

    fn run(&self, args: &[&str], ok: bool) -> String {
        let out = Command::new(env!("CARGO_BIN_EXE_slime"))
            .current_dir(&self.0)
            .args(args)
            .output()
            .expect("run slime");
        let stdout = String::from_utf8(out.stdout).expect("UTF-8 output");
        let stderr = String::from_utf8(out.stderr).expect("UTF-8 errors");
        assert_eq!(out.status.success(), ok, "{args:?}\n{stdout}\n{stderr}");
        if args.contains(&"--json") {
            let report = if args[0] == "build" && !ok {
                assert!(
                    stdout.is_empty(),
                    "failed builds must not publish an artifact report"
                );
                &stderr
            } else {
                &stdout
            };
            parse_json(report).unwrap_or_else(|_| panic!("{args:?}\n{stdout}\n{stderr}"));
        }
        format!("{stdout}{stderr}")
    }
}
impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn check_and_build_agree_on_shader_structs() {
    let project = Project::new("structs");
    let src = r#"struct Screen { @builtin(position) clip: vec4, @location(0) uv: vec2 }
@gpu(vertex)
pub fn cover(@location(0) p: vec3) -> Screen {
    Screen { clip: vec4(p.x, p.y, 0.25, 1.0), uv: p.xy }
}"#;
    for input in ["screen.slime", "."] {
        if input == "." {
            fs::write(
                project.0.join("slime.toml"),
                r#"[package]
name = "city"
version = "0.1.0"
edition = "2026"

[lib]
path = "screen.slime"
"#,
            )
            .expect("write package manifest");
        }
        let path = project.0.join("screen.slime");
        fs::write(&path, src).expect("write invalid vertex output");
        for mut args in [
            vec!["check", input],
            vec!["build", input, "--target", "web", "--lib", "--release"],
        ] {
            let human = project.run(&args, false);
            for token in ["E_GPU_VALIDATION", "screen.slime:1:1", "@copy"] {
                assert!(human.contains(token), "{human}");
            }
            args.push("--json");
            let json = project.run(&args, false);
            for token in ["E_GPU_VALIDATION", "screen.slime", "@copy"] {
                assert!(json.contains(token), "{json}");
            }
        }
        fs::write(path, format!("@copy\n{src}")).expect("write valid vertex output");
        project.run(&["check", input], true);
        project.run(
            &["build", input, "--target", "web", "--lib", "--release"],
            true,
        );
    }
}

#[test]
fn contextual_hints_are_consistent() {
    let p = Project::new("hints");
    let path = p.0.join("case.slime");
    for (src, hint) in [
        (
            "static U: [i32; 3] = [1, 2, 3]\npub fn main() -> i32 { 0 }\n",
            "compile-time constant with `const`",
        ),
        (
            "fn f(x: f32) -> i32 { i32(x) }\npub fn main() -> i32 { f(1.0) }\n",
            "x.trunc_i32()",
        ),
    ] {
        fs::write(&path, src).expect("write hint fixture");
        for cmd in ["check", "test", "build"] {
            let text = p.run(&[cmd, "case.slime"], false);
            assert!(text.contains(hint), "{cmd}: {text}");
        }
    }
    // contracts/v007_ops.toml defines vec2/3/4.length as an alias of len.
    fs::write(
        &path,
        "fn speed(v: vec3) -> f32 { v.length() }\npub fn main() { assert speed(vec3(3.0, 4.0, 0.0)) == 5.0 }\n",
    )
    .expect("write valid vec3.length fixture");
    let text = p.run(&["check", "case.slime"], true);
    assert!(!text.contains("use `len` instead of `length`"), "{text}");
    fs::write(&path, "fn f(x: bool) -> i32 { i32(x) }").expect("write invalid boolean conversion");
    assert!(!p.run(&["check", "case.slime"], false).contains("trunc_i32"));
    fs::write(
        &path,
        "const U: [i32; 3] = [1, 2, 3]\nfn f(i: i32) -> i32 { U[i] }",
    )
    .expect("write indexed constant");
    p.run(&["check", "case.slime"], true);
    fs::write(&path, "@gpu(fragment)\npub fn bad(@binding(0, 0) a: texture2d<f32>, @binding(0, 0) b: sampler) -> @location(0) vec4 { a.sample(b, vec2(0.0,0.0)) }").expect("write duplicate bindings");
    let text = p.run(&["check", "case.slime"], false);
    assert!(
        text.contains("E0331")
            && text.contains("first binding here")
            && text.contains("choose a different binding")
            && !text.contains("@workgroup_var"),
        "{text}"
    );
}

#[test]
fn discover_shader_and_web_host_help() {
    let p = Project::new("help");
    let text = p.run(&["build", "--help"], true);
    for word in [
        "docs/v0.3-wasm-memory.md",
        "__slime_trap_code",
        "(ptr, len)",
        "--emit-glsl-es",
    ] {
        assert!(text.contains(word), "missing {word}");
    }
    assert!(p.run(&["explain", "E0323"], true).contains("method"));
    assert!(p
        .run(&["explain", "E_GPU_VALIDATION"], true)
        .contains("@copy"));
}
