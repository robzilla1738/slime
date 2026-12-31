//! Check the actual archive payload. Some host tools can succeed while
//! dropping every foreign object from an otherwise valid archive.
use std::{fs, process::Command};

#[test]
fn cross_target_archive_includes_the_exact_compiled_object() {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "slime archive payload {} {nonce}",
        std::process::id()
    ));
    fs::create_dir(&root).expect("create library workspace");
    let source = root.join("twice.slime");
    fs::write(&source, "pub fn twice(x: i32) -> i32 { x + x }\n").expect("write public function");
    let (triple, signature): (&str, &[u8]) = if cfg!(target_os = "macos") {
        ("x86_64-unknown-linux-gnu", b"\x7fELF")
    } else {
        ("x86_64-pc-windows-msvc", b"\x64\x86")
    };
    let build = |expected: &str| {
        let output = Command::new(env!("CARGO_BIN_EXE_slime"))
            .current_dir(&root)
            .args([
                "build",
                "twice.slime",
                "--lib",
                "--offline",
                "--reuse",
                "--json",
                "--target",
                "native",
                "--target-triple",
                triple,
                "--out",
                "library",
            ])
            .output()
            .expect("build foreign library");
        assert!(output.status.success(), "{output:?}");
        let report = String::from_utf8(output.stdout).expect("JSON");
        assert!(
            report.contains(&format!(r#""native_reuse":"{expected}""#)),
            "{report}"
        );
        let object = fs::read(root.join("library/libtwice.o")).expect("read object");
        assert!(
            object.starts_with(signature),
            "wrong object format for {triple}"
        );
        let archive = fs::read(root.join("library/libtwice.a")).expect("read archive");
        assert!(archive.starts_with(b"!<arch>\n"));
        assert!(
            archive.windows(object.len()).any(|entry| entry == object),
            "archive lacks the {triple} object"
        );
    };
    build("miss");
    build("hit");
    fs::write(root.join("library/libtwice.a"), b"!<arch>\n").expect("simulate empty archive");
    build("miss");
    build("hit");
}
