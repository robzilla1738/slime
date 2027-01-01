//! Standard Rust FromStr preserves the associated error type and both outcomes.
use slime_migrate::{translate_source, MigrateOptions};
use std::{fs, path::PathBuf, process::Command};

#[test]
fn same_spelling_does_not_identify_the_standard_trait() {
    let source = r#"
use local::FromStr;
impl FromStr for Count {
    type Err = i32;
    fn from_str(s: &str) -> Result<Self, Self::Err> { Err(7) }
}
"#;
    let module = translate_source(source, "lib.rs", &MigrateOptions::default()).expect("syntax");
    assert!(module.slime_source.contains("impl FromStr for Count"));
}

#[test]
fn static_parser_and_typed_text_parse_share_the_error_type() {
    let source = r#"
use core::str::FromStr as ParseText;

enum Choice { Enabled, Disabled }
impl ParseText for Choice {
    type Err = i32;
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "on" => Ok(Self::Enabled),
            "off" => Ok(Self::Disabled),
            _ => Err(19),
        }
    }
}

fn score(choice: Result<Choice, i32>) -> i32 {
    match choice {
        Ok(Choice::Enabled) => 21,
        Ok(Choice::Disabled) => 2,
        Err(code) => code,
    }
}

fn answer() -> i32 {
    score(Choice::from_str("on")) + score("off".parse::<Choice>()) + score("bad".parse::<Choice>())
}
"#;
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let rust = root.join("from_str.rs");
    let exe = root.join(format!("from_str{}", std::env::consts::EXE_SUFFIX));
    fs::write(
        &rust,
        format!("{source}\nfn main() {{ println!(\"{{}}\",answer()) }}"),
    )
    .expect("rust");
    assert!(Command::new("rustc")
        .arg("--edition=2021")
        .arg(rust)
        .arg("-o")
        .arg(&exe)
        .status()
        .expect("rustc")
        .success());
    let expected = Command::new(exe).output().expect("reference");
    assert!(expected.status.success());
    assert_eq!(expected.stdout, b"42\n");
    let module = translate_source(source, "lib.rs", &MigrateOptions::default()).expect("syntax");
    assert!(module.diagnostics.is_empty(), "{:#?}", module.diagnostics);
    let slime = root.join("from_str.slime");
    fs::write(
        &slime,
        format!(
            "{}\npub fn main() -> i32 {{ answer() }}",
            module.slime_source
        ),
    )
    .expect("slime");
    let cli = std::env::var_os("SLIME_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_BIN_EXE_slime-migrate"))
                .with_file_name(format!("slime{}", std::env::consts::EXE_SUFFIX))
        });
    for engine in ["vm", "jit", "native"] {
        let out = Command::new(&cli)
            .arg("run")
            .args(["--no-record", "--backend", engine])
            .arg(&slime)
            .output()
            .expect("Slime");
        assert!(
            out.status.success(),
            "{}\n{}",
            module.slime_source,
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(out.stdout, expected.stdout, "{engine}");
    }
}
