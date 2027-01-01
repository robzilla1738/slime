//! Only a requested Cargo preflight can supply generated inputs. Two packages
//! deliberately generate different constants and byte strings under the same filenames.
use slime_migrate::{translate_crate, MigrateOptions};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn package(root: &Path, name: &str, number: u8, dependency: bool) {
    fs::create_dir_all(root.join("src")).expect("src");
    let mut manifest = format!(
        "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n"
    );
    if dependency {
        manifest.push_str("[dependencies]\nother = { path = \"../other\" }\n");
    }
    fs::write(root.join("Cargo.toml"), manifest).expect("manifest");
    let source = r##"
use std::{env, fs, path::PathBuf};
fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("build output"));
    fs::write(out.join("block.bin"), [NUMBER,0,255]).expect("binary");
    fs::write(out.join("name.txt"), "NAME").expect("text");
    fs::write(out.join("meta.rs"), r#"
// Generated metadata
pub const VALUE: i32 = NUMBER;
pub const DATA: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/block.bin"));
pub const LABEL: &str = include_str!(concat!(env!("OUT_DIR"), "/name.txt"));
"#).expect("constants");
}
"##;
    fs::write(
        root.join("build.rs"),
        source
            .replace("NUMBER", &number.to_string())
            .replace("NAME", name),
    )
    .expect("build.rs");
    let mut lib = String::from("include!(concat!(env!(\"OUT_DIR\"), \"/meta.rs\"));\n");
    if dependency {
        lib.push_str("use other::VALUE as EXTRA;\npub fn sum() -> i32 { VALUE + EXTRA }\n#[test]\nfn result() { assert_eq!(sum(), 42); }\n");
    }
    fs::write(root.join("src/lib.rs"), lib).expect("library");
}

#[test]
fn unchecked_source_does_not_run_build_scripts_or_consume_stale_output() {
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("no_build");
    let root = base.join("input");
    package(&root, "plain", 13, false);
    let dest = base.join("out");
    let report = translate_crate(&root, &dest, &MigrateOptions::default()).expect("unchecked");
    assert!(report.rust_check_ok.is_none());
    assert!(!root.join("target").exists());
    let output = fs::read_to_string(dest.join("src/lib.slime")).expect("output");
    assert!(output.contains("include!"));
    assert!(!output.contains("pub const VALUE"));
}

#[test]
fn cargo_outputs_are_matched_by_manifest_including_dependencies() {
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("generated_inputs");
    let root = base.join("input");
    package(&root, "root", 20, true);
    package(&base.join("other"), "other", 22, false);
    let cli = std::env::var_os("SLIME_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_BIN_EXE_slime-migrate"))
                .with_file_name(format!("slime{}", std::env::consts::EXE_SUFFIX))
        });
    let options = MigrateOptions {
        check_rust: true,
        verify_with_slime: Some(cli),
        ..Default::default()
    };
    let dest = base.join("out");
    let report = translate_crate(&root, &dest, &options).expect("checked");
    assert_eq!(report.rust_check_ok, Some(true));
    for (relative, name, number) in [
        ("src/lib.slime", "root", 20),
        ("deps/other/src/lib.slime", "other", 22),
    ] {
        let text = fs::read_to_string(dest.join(relative)).expect("translated source");
        assert!(
            text.contains(&format!("pub const VALUE: i32 = {number}")),
            "{text}"
        );
        assert!(
            text.contains(&format!("[{number}u8, 0u8, 255u8]")),
            "{text}"
        );
        assert!(text.contains(&format!("LABEL: str = \"{name}\"")), "{text}");
        assert!(!text.contains("OUT_DIR"), "{text}");
    }
    let check = report.slime_check.expect("check");
    assert!(check.check_ok && check.tests_passed == 1, "{check:?}");
}
