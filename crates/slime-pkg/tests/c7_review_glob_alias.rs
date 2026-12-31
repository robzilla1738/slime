//! A re-export from an earlier package and a broader root in the app use
//! one std definition. Both aliases and original source spans must survive.
use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

use slime_pkg::{compile_package, mangle_sym, CompilePkgOptions};
use slime_vm::{Value, Vm};

#[test]
fn late_glob_preserves_alias_chain_and_original_function_spans() {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let base = std::env::temp_dir().join(format!("slime-alias-{}-{nonce}", std::process::id()));
    fs::create_dir(&base).expect("new workspace");
    for (name, deps, text) in [
        ("dep", "", "pub use std.utf8.{to_lower_ascii as lower}\n"),
        (
            "app",
            "[dependencies]\ndep = { path = \"../dep\" }",
            r#"use dep.{lower as folded}
use std.utf8.*
pub fn run() -> u8 {
    if is_ext_pictographic(128512u32) {
        folded(65u8) + to_lower_ascii(66u8)
    } else { 0u8 }
}
"#,
        ),
    ] {
        let dir = base.join(name);
        fs::create_dir_all(dir.join("src")).expect("source directory");
        fs::write(
            dir.join("slime.toml"),
            format!("[package]\nname = \"{name}\"\nedition = \"0.5\"\n{deps}\n"),
        )
        .expect("manifest");
        fs::write(dir.join("src/lib.slime"), text).expect("source");
    }
    let pkg = compile_package(&base.join("app"), &CompilePkgOptions::default()).expect("aliases");
    fs::remove_dir_all(base).expect("clean own fixture");
    for name in ["to_lower_ascii", "is_ext_pictographic"] {
        let symbol = mangle_sym("std.utf8", name);
        let mut matches = pkg.hir.fns.values().filter(|f| f.name == symbol);
        let span = matches.next().expect("linked std function").span;
        assert!(matches.next().is_none(), "duplicate {name}");
        let src = pkg.sources.get(span.file).expect("original library source");
        assert!(src.slice(span).contains(name), "incorrect span for {name}");
    }
    assert_eq!(
        Vm::new(&pkg.mir).call_by_name("run", vec![]),
        Ok(Value::U32(195))
    );
}
