//! Convert separately owned and borrowed arguments through Rust named bounds.
use slime_migrate::{translate_source, MigrateOptions};
use std::{fs, path::PathBuf, process::Command};

macro_rules! compare {
    ($($item:item)*) => {
        $($item)*
        const INPUT: &str = stringify!($($item)*);
    }
}

compare! {
    fn select_label<A: Into<String>, B: Into<String>>(left: A, right: B, flag: bool) -> String {
        if flag { left.into() } else { right.into() }
    }

    fn from_where<T>(value: T) -> String where T: std::convert::Into<String> {
        value.into()
    }

    #[test]
    fn choose() {
        let a = String::from("owned");
        assert_eq!(select_label(a, "borrowed", true), "owned");
        assert_eq!(select_label("left", '🔥', false), "🔥");
        assert_eq!(from_where("lookup"), "lookup");
        assert_eq!(from_where(String::from("other")), "other");
    }
}

#[test]
fn run_generated() {
    let module = translate_source(INPUT, "src/lib.rs", &MigrateOptions::default()).expect("parse");
    assert!(module.diagnostics.is_empty(), "{:?}", module.diagnostics);
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("named_text.slime");
    fs::write(&path, &module.slime_source).expect("write");
    let cli = std::env::var_os("SLIME_BIN").unwrap_or_else(|| "slime".into());
    let out = Command::new(cli)
        .arg("test")
        .arg(path)
        .arg("--no-record")
        .output()
        .expect("run");
    assert!(
        out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed; 0 failed"),
        "{}\n{}\n{}",
        module.slime_source,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn preserve_nonstandard_bounds() {
    for src in [
        "trait Into<T> {} fn keep<A: Into<String>>(x: A) {}",
        "struct String; fn keep<T>(x: T) where T: Into<String> {}",
        "fn keep<Into, A: Into<String>>(x: A) {}",
        "fn keep<A: local::Into<String>>(x: A) {}",
        "fn keep<A: Into<i32>>(x: A) {}",
    ] {
        let module =
            translate_source(src, "src/lib.rs", &MigrateOptions::default()).expect("parse");
        assert!(!module.slime_source.contains("RustIntoText"), "{src}");
    }
}
