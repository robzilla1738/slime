//! Independent check of distinct text parameters, branch selection and ownership.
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
    fn last<T>(first: T, other: T) -> String
    where T: std::convert::Into<String> {
        let _a: String = first.into();
        other.into()
    }
    fn bytes() -> String {
        last("ignored", "zero\0byte")
    }
    fn mixed(flag: bool) -> String {
        let right = String::from("owned 🐝");
        select_label("borrowed 水", right, flag)
    }
    fn reverse(flag: bool) -> String {
        let left = String::from("left");
        select_label(left, "", flag)
    }
}

#[test]
fn borrowed_and_moved_in_either_order() {
    let port = translate_source(INPUT, "text.rs", &MigrateOptions::default()).expect("translated");
    assert!(port.diagnostics.is_empty(), "{:?}", port.diagnostics);
    let mut src = port.slime_source;
    src.push_str("\ntest \"independent parameters\" {\n");
    src.push_str(&format!("    assert bytes().as_str() == {:?}\n", bytes()));
    for flag in [false, true] {
        src.push_str(&format!(
            "    assert mixed({flag}).as_str() == {:?}\n",
            mixed(flag)
        ));
        src.push_str(&format!(
            "    assert reverse({flag}).as_str() == {:?}\n",
            reverse(flag)
        ));
    }
    src.push_str("}\n");
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("review-text-bound.slime");
    fs::write(&path, &src).expect("probe");
    let slime = std::env::var_os("SLIME_BIN").unwrap_or_else(|| "slime".into());
    for backend in ["vm", "jit"] {
        let output = Command::new(&slime)
            .arg("test")
            .arg(&path)
            .args(["--no-record", "--backend", backend])
            .output()
            .expect("run");
        assert!(
            output.status.success(),
            "{src}\n{backend}: {} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
