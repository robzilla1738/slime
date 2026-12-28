//! Interpolating or printing a value must borrow it rather than moving it out.
use std::{fs, path::PathBuf, process::Command};

const PROBE: &str = r#"struct Item {
    name: String,
    note: Option<String>,
}

enum Label {
    Named(String),
    Blank,
}

fn make_name() -> String {
    String.from("temp")
}

fn echo_after_print(take s: String) -> String {
    println("{s}")
    s
}

fn borrow_and_print(s: String) -> i32 {
    println("{s}:{s}")
    s.len().to_i32()
}

fn check_nested(items: Vec<Item>) -> i32 {
    println("{items[0].name}")
    println("{items[0].name}")
    println("{items[0].note}")
    println("{items[0].note}")
    println(items[0])
    println(items[0])
    items.len().to_i32()
}

pub fn main() -> i32 {
    let mut names: Vec<String> = Vec.new()
    names.push(String.from("alpha"))
    names.push(String.from("beta"))
    println("{names[0]}")
    println("{names[0]}")
    let mut buf = [0u8; 64]
    match fmt_into(mut buf, "{names[1]}") {
        Ok(s) => println(s),
        Err(e) => println(e),
    }
    println("{names[1]}")
    names.push(String.from("gamma"))
    println("{names[0]}|{names[2]}")

    let mut items: Vec<Item> = Vec.new()
    items.push(Item { name: String.from("first"), note: Some(String.from("ok")) })
    println("{items[0].name}")
    println("{items[0].name}")
    println("{items[0].note}")
    println("{items[0].note}")
    items[0].name = String.from("updated")
    println("{items[0].name}")
    let n = check_nested(items)
    println("{n}")

    let mut opts: Vec<Option<String>> = Vec.new()
    opts.push(Some(String.from("present")))
    opts.push(None)
    println("{opts[0]}")
    println("{opts[0]}")
    println(opts[0])
    println(opts[0])
    println("{opts[1]}")
    println("{opts[1]}")

    let label = Label.Named(String.from("tag"))
    println("{label}")
    println("{label}")

    let res: Result<String, String> = Ok(String.from("done"))
    println("{res}")
    println("{res}")

    let pair = (String.from("left"), String.from("right"))
    println("{pair}")
    println("{pair}")

    let mut kept = echo_after_print(String.from("keep"))
    kept.push_str("!")
    println("{kept}")
    let kept_len = borrow_and_print(kept)
    println("{kept_len}")
    println("{kept}")

    let arr = [String.from("x"), String.from("y")]
    println("{arr[0]}")
    println("{arr[0]}")
    println("{arr}")
    println("{arr}")
    println("{make_name()}")
    0
}
"#;

fn package(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slime-format-borrows-{label}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("src")).expect("source directory");
    fs::write(
        dir.join("slime.toml"),
        "[package]\nname = \"format_borrows\"\nedition = \"0.5\"\n",
    )
    .expect("manifest");
    fs::write(dir.join("src/main.slime"), PROBE).expect("test program");
    dir
}

#[test]
fn formatting_values_borrows_without_erasing_on_vm_jit_and_native() {
    let dir = package("all");
    let expected = [
        "alpha",
        "alpha",
        "beta",
        "beta",
        "alpha|gamma",
        "first",
        "first",
        "Some(ok)",
        "Some(ok)",
        "updated",
        "updated",
        "updated",
        "Some(ok)",
        "Some(ok)",
        "Item { name: updated, note: Some(ok) }",
        "Item { name: updated, note: Some(ok) }",
        "1",
        "Some(present)",
        "Some(present)",
        "Some(present)",
        "Some(present)",
        "None",
        "None",
        "Label.Named(tag)",
        "Label.Named(tag)",
        "Ok(done)",
        "Ok(done)",
        "(left, right)",
        "(left, right)",
        "keep",
        "keep!",
        "keep!:keep!",
        "5",
        "keep!",
        "x",
        "x",
        "[x, y]",
        "[x, y]",
        "temp",
        "0",
    ]
    .join("\n");

    let mut failures = Vec::new();
    for backend in ["vm", "jit", "native"] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_slime"));
        cmd.current_dir(&dir)
            .args(["run", ".", "--backend", backend, "--no-record"]);
        if backend == "jit" {
            cmd.arg("--jit-verify");
        }
        let out = cmd.output().expect("run slime");
        let stdout = String::from_utf8_lossy(&out.stdout).trim_end().to_owned();
        let stderr = String::from_utf8_lossy(&out.stderr).trim_end().to_owned();
        if !out.status.success() || stdout != expected {
            failures.push(format!(
                "backend={backend} status={:?}\nstdout:\n{stdout}\nstderr:\n{stderr}",
                out.status
            ));
        }
    }
    let _ = fs::remove_dir_all(&dir);
    assert!(
        failures.is_empty(),
        "expected:\n{expected}\n\nfailures:\n{}",
        failures.join("\n---\n")
    );
}
