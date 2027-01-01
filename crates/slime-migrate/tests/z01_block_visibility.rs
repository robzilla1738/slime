//! Splitting out a shared parent module must not promote block-local items.
use slime_migrate::{translate_crate, translate_source, MigrateOptions};
use std::{fs, path::PathBuf};

const LOCAL: &str = r#"
fn value() -> i32 {
    const BASE: i32 = 40;
    fn add(x: i32) -> i32 {
        const STEP: i32 = 2;
        x + STEP
    }
    add(BASE)
}
"#;

#[test]
fn ordinary_module_preserves_visibility() {
    let output = translate_source(LOCAL, "lib.rs", &MigrateOptions::default()).expect("translate");
    assert!(output.slime_source.contains("const BASE: i32"));
    assert!(!output.slime_source.contains("pub "));
}

#[test]
fn extracted_root_only_promotes_module_items() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("visibility");
    let input = dir.join("input");
    let out = dir.join("output");
    fs::create_dir_all(input.join("src")).expect("fixture directory");
    fs::write(
        input.join("Cargo.toml"),
        "[package]\nname = \"local_items\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("manifest");
    fs::write(
        input.join("src/lib.rs"),
        format!("pub mod child;\n{LOCAL}\npub fn answer() -> i32 {{ child::get() }}"),
    )
    .expect("lib");
    fs::write(
        input.join("src/child.rs"),
        "use super::value;\npub fn get() -> i32 { value() }",
    )
    .expect("child");
    let cli = std::env::var_os("SLIME_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_BIN_EXE_slime-migrate"))
                .with_file_name(format!("slime{}", std::env::consts::EXE_SUFFIX))
        });
    let opts = MigrateOptions {
        verify_with_slime: Some(cli),
        run_slime_tests: false,
        ..MigrateOptions::default()
    };
    let migration = translate_crate(&input, &out, &opts).expect("translate");
    let module = fs::read_to_string(out.join("src/_crate_root.slime")).expect("extracted module");
    assert!(module.contains("pub fn value()"), "{module}");
    let check = migration.slime_check.expect("Slime check");
    assert!(check.check_ok, "{}\n{module}", check.summary);
    assert!(
        !module.contains("pub const") && !module.contains("pub fn add"),
        "{module}"
    );
}
