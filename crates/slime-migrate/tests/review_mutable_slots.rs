//! Mutable iteration must preserve indexing, dispatch, and early loop exits.
use slime_migrate::{translate_source, MigrateOptions};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn rust_proof(label: &str, source: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(label);
    fs::create_dir_all(&dir).expect("make fixture");
    let input = dir.join("lib.rs");
    let output = dir.join(format!("native{}", std::env::consts::EXE_SUFFIX));
    fs::write(&input, source).expect("write Rust");
    assert!(Command::new("rustc")
        .args(["--edition=2021", "--test"])
        .arg(&input)
        .arg("-o")
        .arg(&output)
        .status()
        .expect("compile")
        .success());
    assert!(Command::new(output).status().expect("run Rust").success());
    dir
}

#[test]
fn borrowed_subrange_keeps_writes_across_continue_and_empty_suffix() {
    let source = r#"
pub fn visit(data: &mut [i32], from: usize) {
    for slot in &mut data[from..] {
        *slot += 1;
        if *slot == 4 { continue; }
        *slot += 10;
    }
}
#[test]
fn edge() {
    let mut data = [8,3,1,6];
    visit(&mut data, 1);
    visit(&mut data, 4);
    assert_eq!(data[0], 8);
    assert_eq!(data[1], 4);
    assert_eq!(data[2], 12);
    assert_eq!(data[3], 17);
}
"#;
    let dir = rust_proof("suffix", source);
    let module = translate_source(source, "lib.rs", &MigrateOptions::default()).expect("read");
    assert_eq!(module.clean_prod_fn_count(), 1, "{module:?}");
    let path = dir.join("out.slime");
    fs::write(&path, module.slime_source).expect("emit");
    let exe = std::env::var_os("SLIME_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/release/slime")
        });
    let result = Command::new(exe)
        .arg("test")
        .arg(path)
        .args(["--no-record", "--backend", "jit"])
        .output()
        .expect("slime");
    assert!(result.status.success(), "{result:?}");
    assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
}

#[test]
fn array_extension_trait_selects_reverse_traversal() {
    let source = r#"
trait Backwards {
    fn iter_mut(&mut self) -> std::iter::Rev<std::slice::IterMut<'_, i32>>;
}
impl Backwards for [i32; 3] {
    fn iter_mut(&mut self) -> std::iter::Rev<std::slice::IterMut<'_, i32>> {
        self.as_mut_slice().iter_mut().rev()
    }
}
pub fn stamp(data: &mut [i32; 3]) {
    let mut n = 0;
    for slot in data.iter_mut() {
        n += 1;
        *slot = n;
    }
}
#[test]
fn direction() {
    let mut data = [0, 0, 0];
    stamp(&mut data);
    assert_eq!(data, [3, 2, 1]);
}
"#;
    rust_proof("reverse", source);
    let module = translate_source(source, "lib.rs", &MigrateOptions::default()).expect("read");
    let stamp = module
        .functions
        .iter()
        .find(|f| f.name == "stamp")
        .expect("stamp");
    assert!(!stamp.clean, "{module:?}");
}
