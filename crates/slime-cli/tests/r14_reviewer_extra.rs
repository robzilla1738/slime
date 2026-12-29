//! Reviewer adversarial regression for R14: mixed escaped interpolation,
//! vector length aliases across all widths, non-vector length diagnostics,
//! and missing-capability hints.
use std::{fs, path::PathBuf, process::Command};

struct Temp(PathBuf);

impl Temp {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "slime-r14-review-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn file(&self, name: &str, source: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, source).expect("write fixture");
        path
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn slime(dir: &std::path::Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_slime"))
        .current_dir(dir)
        .args(args)
        .output()
        .expect("run slime")
}

#[test]
fn mixed_escaped_interpolation_exact_on_all_backends() {
    let dir = Temp::new("interp");
    let file = dir.file(
        "interp.slime",
        "pub fn main() {\n    let world = 7\n    println(\"a {{b}} {world} {{c}}\")\n    println(\"{{}} {{ {world} }}\")\n}\n",
    );
    let expected = "a {b} 7 {c}\n{} { 7 }\n";
    for backend in ["vm", "jit", "native"] {
        let out = slime(
            &dir.0,
            &[
                "run",
                file.to_str().expect("utf8 path"),
                "--no-record",
                "--backend",
                backend,
            ],
        );
        assert!(
            out.status.success(),
            "{backend}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
    }
    let before = fs::read(&file).expect("read fixture");
    let fix = slime(&dir.0, &["fix", file.to_str().expect("utf8 path")]);
    assert!(
        fix.status.success(),
        "fix: {}",
        String::from_utf8_lossy(&fix.stderr)
    );
    assert_eq!(fs::read(&file).expect("read fixed fixture"), before);
}

#[test]
fn vector_lengths_and_non_vector_length_diagnostics() {
    let dir = Temp::new("vec");
    let file = dir.file(
        "vecs.slime",
        "pub fn main() {\n    let a = vec2(0.0, 5.0)\n    let b = vec3(6.0, 0.0, 8.0)\n    let c = vec4(1.0, 2.0, 2.0, 4.0)\n    println(a.length().round_i32())\n    println(a.len().round_i32())\n    println(length(a).round_i32())\n    println(b.len().round_i32())\n    println(b.length().round_i32())\n    println(length(b).round_i32())\n    println(c.length().round_i32())\n    println(c.len().round_i32())\n    println(length(c).round_i32())\n}\n",
    );
    let expected = "5\n5\n5\n10\n10\n10\n5\n5\n5\n";
    for backend in ["vm", "jit", "native"] {
        let out = slime(
            &dir.0,
            &[
                "run",
                file.to_str().expect("utf8 path"),
                "--no-record",
                "--backend",
                backend,
            ],
        );
        assert!(
            out.status.success(),
            "{backend}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
    }

    let bad = dir.file(
        "bad_length.slime",
        "pub fn main() {\n    let text = \"abc\"\n    let _ = text.length()\n    let _ = length(\"abc\")\n}\n",
    );
    let out = slime(&dir.0, &["check", bad.to_str().expect("utf8 path")]);
    assert!(
        !out.status.success(),
        "non-vector length unexpectedly accepted"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("E0310") && stderr.contains("use `len` instead of `length`"),
        "{stderr}"
    );
    assert!(
        stderr.contains("E0309") && stderr.contains("use `.len()`"),
        "{stderr}"
    );
}

#[test]
fn missing_capability_suggestion_and_step_removal_hint() {
    let dir = Temp::new("caps");
    let missing = dir.file(
        "missing.slime",
        "fn tick() uses { Clock } {\n    let _ = Clock.deadline_after_ns(0u64)\n}\n\npub fn main() {\n    tick()\n}\n",
    );
    let out = slime(&dir.0, &["check", missing.to_str().expect("utf8 path")]);
    assert!(
        !out.status.success(),
        "missing capability unexpectedly accepted"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("E0315"), "{stderr}");
    assert!(stderr.contains("add `uses { Clock }`"), "{stderr}");

    let unavailable = dir.file("unavailable.slime", "pub fn main() uses { Chan } {}\n");
    let out = slime(&dir.0, &["check", unavailable.to_str().expect("utf8 path")]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("E0315") && stderr.contains("no runtime provider"),
        "{stderr}"
    );
    assert!(!stderr.contains("add `Chan` to `uses"), "{stderr}");

    let step = dir.file(
        "step.slime",
        "@world struct W { t: i32 }\n@step fn step(mut w: W) uses { Gpu } { w.t += 1 }\n",
    );
    let out = slime(&dir.0, &["check", step.to_str().expect("utf8 path")]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("E0315") && stderr.contains("remove `Gpu` from `@step`"),
        "{stderr}"
    );
}
