//! A downstream adapter using an aliased core trait and reordered arguments.
use slime_migrate::{translate_source, MigrateOptions};
use std::{fs, path::PathBuf, process::Command};

#[test]
fn core_alias_reordered_fields_and_literal_braces() {
    let rust = r#"
use core::fmt::{self, Display as Render};

struct Reading {
    major: i32,
    minor: i32,
}

impl Render for Reading {
    fn fmt(&self, sink: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(sink, "{{{1}/{0}}}", self.minor, self.major)
    }
}

fn main() {
    let reading = Reading { major: 42, minor: 7 };
    println!("first={reading} second={reading}");
}
"#;
    let translated = translate_source(rust, "src/main.rs", &MigrateOptions::default())
        .expect("parse the independent display case");
    assert!(
        translated.diagnostics.is_empty(),
        "{:#?}\n{}",
        translated.diagnostics,
        translated.slime_source
    );
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/display-review");
    fs::create_dir_all(&dir).expect("prepare the local comparison directory");
    let src = dir.join("main.rs");
    let target = dir.join("main.slime");
    let exe = dir.join(format!("source{}", std::env::consts::EXE_SUFFIX));
    fs::write(&src, rust).expect("save the original Rust program");
    fs::write(&target, &translated.slime_source).expect("save the emitted Slime");
    let compile = Command::new("rustc")
        .arg("--edition=2021")
        .arg(&src)
        .arg("-o")
        .arg(&exe)
        .output()
        .expect("compile the reference program");
    assert!(
        compile.status.success(),
        "{}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let reference = Command::new(exe).output().expect("execute the reference");
    assert!(reference.status.success());
    assert_eq!(reference.stdout, b"first={42/7} second={42/7}\n");
    let compiler = std::env::var_os("SLIME_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| dir.join("../release/slime"));
    let result = Command::new(compiler)
        .arg("run")
        .arg(&target)
        .output()
        .expect("execute the migration with the Slime seed");
    assert!(
        result.status.success(),
        "{}\n{}",
        translated.slime_source,
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
        result.stdout, reference.stdout,
        "{}",
        translated.slime_source
    );
}
