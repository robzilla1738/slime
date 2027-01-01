//! An iterator item borrows a slot. Writes must reach the caller before
//! continue, break or an early return, never just mutate a temporary.
use slime_migrate::{translate_source, MigrateOptions};
use std::{fs, path::PathBuf, process::Command};
const SOURCE: &str = r#"
pub fn scale(xs: &mut [i32], n: i32) {
    for x in xs.iter_mut() {
        if *x == 0 { continue; }
        *x *= n;
        if *x > 10 { break; }
    }
}
pub fn shift(xs: &mut [i32], start: usize, end: usize) {
    for x in &mut xs[start..end] {
        *x += 2;
        if *x == 5 { return; }
    }
}
pub fn clear(xs: &mut Vec<i32>) {
    for item in &mut *xs {
        *item = 0;
    }
}
"#;

#[test]
fn writes_are_visible_even_on_early_exit() {
    let out =
        translate_source(SOURCE, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let rust = root.join("iteration.rs");
    let source = root.join("iteration.slime");
    let bin = root.join(format!("iter_reference{}", std::env::consts::EXE_SUFFIX));
    fs::write(
        &rust,
        format!(
            "{SOURCE}\n{}",
            r#"
fn main() {
    let mut a = [0, 1, 5, 3, 7];
    scale(&mut a, 3);
    shift(&mut a, 1, 5);
    shift(&mut a, 5, 5);
    for x in a { println!("{}", x); }
    let mut b = vec![2, 4];
    clear(&mut b);
    println!("{}", b[1]);
}
"#
        ),
    )
    .expect("write Rust");
    fs::write(
        &source,
        format!(
            "{}\n{}",
            out.slime_source,
            r#"
fn main() {
    let mut a = [0i32, 1i32, 5i32, 3i32, 7i32]
    scale(mut a, 3i32)
    shift(mut a, 1usize, 5usize)
    shift(mut a, 5usize, 5usize)
    for i in 0usize..a.len() { println(a[i]) }
    let mut b: Vec<i32> = Vec.new()
    b.push(2i32)
    b.push(4i32)
    clear(mut b)
    println(b[1usize])
}
"#
        ),
    )
    .expect("write Slime");
    assert!(Command::new("rustc")
        .arg("--edition=2021")
        .arg(rust)
        .arg("-o")
        .arg(&bin)
        .status()
        .expect("compile Rust")
        .success());
    let reference = Command::new(bin).output().expect("run Rust");
    assert!(reference.status.success());
    let slime = std::env::var_os("SLIME_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target");
            let name = format!("slime{}", std::env::consts::EXE_SUFFIX);
            let exe = dir.join("debug").join(&name);
            if exe.is_file() {
                exe
            } else {
                dir.join("release").join(name)
            }
        });
    for backend in ["vm", "jit", "native"] {
        let result = Command::new(&slime)
            .arg("run")
            .arg(&source)
            .args(["--no-record", "--backend", backend])
            .output()
            .expect("run Slime");
        assert!(
            result.status.success(),
            "{backend}: {}\n{}",
            String::from_utf8_lossy(&result.stderr),
            out.slime_source
        );
        assert_eq!(result.stdout, reference.stdout, "{backend}");
    }
}

#[test]
fn shadowing_and_escaping_references_need_review() {
    let out = translate_source(
        r#"
fn consume(_: &mut i32) {}
fn escape(xs: &mut [i32]) { for item in xs.iter_mut() { consume(item); } }
fn shadow(xs: &mut [i32]) { for item in xs.iter_mut() { let item = 2; consume(&mut {item}); } }
fn plain(xs: &[i32]) -> i32 { xs[0] }
"#,
        "src/lib.rs",
        &MigrateOptions::default(),
    )
    .expect("translate");
    assert!(!out.functions[1].clean);
    assert!(!out.functions[2].clean);
    assert!(out.functions[3].clean);
}
