//! Check every byte and its Unicode scalar against Rust, including vertical tab.
use slime_migrate::{translate_source, MigrateOptions};
use std::{fmt::Write, fs, path::PathBuf, process::Command};

fn mask(b: u8) -> usize {
    [
        b.is_ascii(),
        b.is_ascii_alphabetic(),
        b.is_ascii_alphanumeric(),
        b.is_ascii_digit(),
        b.is_ascii_hexdigit(),
        b.is_ascii_whitespace(),
        b.is_ascii_lowercase(),
        b.is_ascii_uppercase(),
        b.is_ascii_control(),
        b.is_ascii_punctuation(),
        b.is_ascii_graphic(),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, yes)| usize::from(yes) << i)
    .sum()
}

#[test]
fn byte_and_scalar_classes_match_rust() {
    let methods = [
        "is_ascii",
        "is_ascii_alphabetic",
        "is_ascii_alphanumeric",
        "is_ascii_digit",
        "is_ascii_hexdigit",
        "is_ascii_whitespace",
        "is_ascii_lowercase",
        "is_ascii_uppercase",
        "is_ascii_control",
        "is_ascii_punctuation",
        "is_ascii_graphic",
    ];
    let mut source = String::new();
    for ty in ["u8", "char"] {
        writeln!(
            source,
            "fn mask_{ty}(b: {ty}) -> usize {{ let mut m = 0usize;"
        )
        .expect("fn");
        for (i, method) in methods.iter().enumerate() {
            writeln!(source, "if b.{method}() {{ m += {}usize; }}", 1 << i).expect("bit");
        }
        source.push_str("m }\n");
    }
    let out = translate_source(&source, "lib.rs", &MigrateOptions::default()).expect("translator");
    assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
    let mut program = out.slime_source;
    program.push_str("\npub fn main() -> usize {\n");
    for b in 0..=255u8 {
        writeln!(program, "assert mask_u8({b}u8) == {}usize", mask(b)).expect("byte");
        writeln!(
            program,
            "assert mask_char({b}u8.to_char()) == {}usize",
            mask(b)
        )
        .expect("scalar");
    }
    program.push_str(
        "assert mask_char('π') == 0usize\nassert mask_char('😀') == 0usize\n514usize\n}\n",
    );
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("ascii_masks.slime");
    fs::write(&path, program).expect("write Slime");
    let cli = std::env::var_os("SLIME_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_BIN_EXE_slime-migrate"))
                .with_file_name(format!("slime{}", std::env::consts::EXE_SUFFIX))
        });
    for engine in ["vm", "jit", "native"] {
        let output = Command::new(&cli)
            .args(["run", "--no-record", "--backend", engine])
            .arg(&path)
            .output()
            .expect("execution");
        assert!(
            output.status.success(),
            "{engine}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, b"514\n", "{engine}");
    }
}

#[test]
fn custom_ascii_api_keeps_receiver() {
    let out = translate_source(
        "fn ok(c: Token) -> bool { c.is_ascii_digit() }",
        "lib.rs",
        &MigrateOptions::default(),
    )
    .expect("translator");
    assert!(out.slime_source.contains("c.is_ascii_digit()"));
}
