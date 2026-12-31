//! Package import order must not determine which standard bodies are available.
use slime_diagnostics::SourceMap;
use slime_lower::BuildProfile;
use slime_pkg::{
    check_package_with_target_and_features, AbiExports, CompilePkgOptions, TargetKind,
};
use slime_vm::{Value, Vm};
use std::fs;

#[test]
fn later_import_survives_target_and_feature_selection_and_source_repair() {
    let dir = std::env::temp_dir().join(format!("slime_std_second_root_{}", std::process::id()));
    fs::create_dir(&dir).expect("new private fixture");
    fs::create_dir(dir.join("src")).expect("source directory");
    fs::write(
        dir.join("slime.toml"),
        "[package]\nname = \"second_root\"\nedition = \"0.5\"\n[features]\nalt = []\n",
    )
    .expect("fixture manifest");
    let entry = dir.join("src/lib.slime");
    let check = |target, id, features: &[String]| {
        let options = CompilePkgOptions {
            target,
            profile: BuildProfile::Dev,
            locked: false,
            offline: true,
            abi_exports: AbiExports::ExplicitOnly,
        };
        check_package_with_target_and_features(
            &dir,
            &options,
            Some(id),
            features,
            &mut SourceMap::new(),
        )
    };
    fs::write(&entry, "use std.utf8.{to_lower_ascii}\npub fn run( {\n").expect("malformed source");
    let Err(errors) = check(TargetKind::Native, "linux-x86_64-gnu", &[]) else {
        panic!("accepted malformed source")
    };
    assert!(errors.iter().any(|d| d.is_error()));
    fs::write(
        &entry,
        r#"use std.utf8.{is_ext_pictographic}
use std.utf8.{to_lower_ascii}
pub fn run() -> u8 {
    when feature("alt") {
        to_lower_ascii(65u8)
    } else when target.family == "wasm" {
        to_lower_ascii(66u8)
    } else {
        to_lower_ascii(67u8)
    }
}
"#,
    )
    .expect("repaired source");
    for (target, id, features, expected) in [
        (TargetKind::Native, "linux-x86_64-gnu", vec![], 99),
        (TargetKind::Web, "wasm32-browser", vec![], 98),
        (
            TargetKind::Web,
            "wasm32-browser",
            vec!["alt".to_owned()],
            97,
        ),
    ] {
        let pkg = check(target, id, &features).expect("resolve and verify both imports");
        let mut vm = Vm::new(&pkg.mir);
        assert_eq!(vm.call_by_name("run", vec![]), Ok(Value::U32(expected)));
    }
    fs::remove_dir_all(dir).expect("clean test fixture");
}
