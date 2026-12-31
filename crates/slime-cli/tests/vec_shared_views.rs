//! Generic Vec methods preserve the contents of borrowed elements.

use std::fs;
use std::process::Command;

#[test]
fn extend_text_and_insert_slice_preserve_shared_views() {
    let source = r#"
pub fn main() {
    let mut words: Vec<str> = ["lemon", "lime"]
    let a = String.from("alpha")
    let b = String.from("beta")
    let extra: Vec<str> = [a.as_str(), b.as_str()]
    words.extend(extra)
    println(words[2])
    println(words[3])

    let numbers: Vec<i32> = [10, 20, 30]
    let mut parts: Vec<[i32]> = Vec.new()
    parts.insert(0usize, numbers.as_slice())
    println(parts[0][1])
}
"#;
    let path = std::env::temp_dir().join(format!("slime-vec-views-{}.slime", std::process::id()));
    fs::write(&path, source).expect("write shared views program");
    for backend in ["vm", "jit", "native"] {
        let output = Command::new(env!("CARGO_BIN_EXE_slime"))
            .arg("run")
            .arg(&path)
            .args(["--backend", backend, "--no-record"])
            .output()
            .expect("run shared views program");
        assert!(output.status.success(), "{backend}: {output:?}");
        assert_eq!(
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .collect::<Vec<_>>(),
            ["alpha", "beta", "20"],
            "{backend}"
        );
    }
    fs::remove_file(path).expect("clean up shared views program");
}
