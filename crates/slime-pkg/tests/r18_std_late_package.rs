//! A later package can add new roots, but cannot acquire a private helper.
use slime_pkg::{compile_package, CompilePkgOptions};
use slime_vm::{Value, Vm};
use std::fs;

#[test]
fn late_package_refreshes_std_bindings_and_exports() {
    let base = std::env::temp_dir().join(format!("slime-r18-late-{}", std::process::id()));
    fs::create_dir(&base).expect("fresh workspace");
    for (name, dependencies) in [
        ("dep", ""),
        ("app", "[dependencies]\ndep = { path = \"../dep\" }"),
    ] {
        let path = base.join(name);
        fs::create_dir_all(path.join("src")).expect("create source dir");
        fs::write(
            path.join("slime.toml"),
            format!("[package]\nname = \"{name}\"\nedition = \"0.5\"\n{dependencies}\n"),
        )
        .expect("manifest");
    }
    fs::write(
        base.join("dep/src/lib.slime"),
        "use std.utf8.{to_lower_ascii}\npub fn first() -> u8 { to_lower_ascii(65u8) }\n",
    )
    .expect("dependency");
    let app = base.join("app");
    let entry = app.join("src/lib.slime");
    let compile = || compile_package(&app, &CompilePkgOptions::default());
    fs::write(&entry, "use std.missing_lib.{a, b}\n").expect("missing module");
    let errors = compile().expect_err("neither missing import resolves");
    assert_eq!(
        errors
            .iter()
            .filter(|d| d.code.as_ref().is_some_and(|c| c.as_str() == "E0211"))
            .count(),
        2
    );
    fs::write(&entry, "use std.utf8.{nibble_to_u8}\n").expect("private import");
    let errors = compile().expect_err("private standard helper");
    assert!(errors
        .iter()
        .any(|d| d.code.as_ref().is_some_and(|c| c.as_str() == "E0203")));
    fs::write(
        &entry,
        r#"use dep.{first}
use std.utf8.{is_ext_pictographic}
pub fn run() -> u8 {
    if is_ext_pictographic(65u32) { 0u8 } else { first() }
}
"#,
    )
    .expect("second root");
    let pkg = compile().expect("both package roots");
    let mut vm = Vm::new(&pkg.mir);
    assert_eq!(vm.call_by_name("run", vec![]), Ok(Value::U32(97)));
    fs::remove_dir_all(base).expect("clean test fixture");
}
