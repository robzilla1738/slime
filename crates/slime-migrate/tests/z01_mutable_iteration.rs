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
    let slime = slime_binary();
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

#[test]
fn direct_mut_parameter_and_inclusive_ranges_share_indexed_places() {
    let source = r#"
pub fn change(xs: &mut [i32]) {
    for x in xs { *x += 11; }
}
pub fn prefix(xs: &mut [i32]) {
    let _slot_index = 4;
    for x in &mut xs[..=1] { *x -= _slot_index; }
}
#[test]
fn verify() {
    let mut xs = [1i32, 2i32, 3i32];
    change(&mut xs);
    prefix(&mut xs);
    assert_eq!(xs[0], 8);
    assert_eq!(xs[1], 9);
    assert_eq!(xs[2], 14);
}
"#;
    let out =
        translate_source(source, "src/lib.rs", &MigrateOptions::default()).expect("translate");
    assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("direct.slime");
    fs::write(&path, &out.slime_source).expect("write direct loop");
    let result = Command::new(slime_binary())
        .arg("test")
        .arg(path)
        .arg("--no-record")
        .output()
        .expect("execute");
    assert!(
        result.status.success() && String::from_utf8_lossy(&result.stdout).contains("1 passed"),
        "{}\n{}\n{}",
        out.slime_source,
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
}

fn slime_binary() -> PathBuf {
    if let Some(value) = std::env::var_os("SLIME_BIN") {
        return value.into();
    }
    let name = format!("slime{}", std::env::consts::EXE_SUFFIX);
    let sibling = PathBuf::from(env!("CARGO_BIN_EXE_slime-migrate")).with_file_name(&name);
    if sibling.is_file() {
        return sibling;
    }
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target");
    let exe = dir.join("debug").join(&name);
    if exe.is_file() {
        exe
    } else {
        dir.join("release").join(name)
    }
}

#[test]
fn imported_extension_methods_require_review_on_arrays_and_slices() {
    let report = translate_source(
        r#"
use ext::Reverse as _;
fn backwards(values: &mut [i32; 3]) { for x in values.iter_mut() { *x += 2; } }
fn subset(values: &mut [i32]) { for x in values.iter_mut() { *x += 2; } }
fn controls(values: &mut [i32]) { for x in &mut *values { *x += 2; } }
"#,
        "src/lib.rs",
        &MigrateOptions::default(),
    )
    .expect("translate borrowed iteration");
    for f in &report.functions[..2] {
        assert!(
            f.diag_codes.iter().any(|code| code == "M_MUT_ITER"),
            "{f:?}"
        );
    }
    assert!(report.functions[2].clean);
}
