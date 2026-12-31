//! Scheduling must preserve every source's identity even when compiler completion order differs.
#![cfg(unix)]
use slime_llvm::CodegenError;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

#[path = "../src/runtime/driver/runtime_objects.rs"]
mod bridge;

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let path = env::temp_dir().join(format!("slime bridge {name} {}", std::process::id()));
        fs::create_dir_all(&path).expect("create bridge test directory");
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn sources(dir: &Path) -> Vec<PathBuf> {
    [7, 1, 4, 9, 2]
        .map(|value| {
            let path = dir.join(format!("unit {value}.c"));
            fs::write(
                &path,
                format!(
                    "int unit_{value}(void) {{ return {value}; }}\n{}",
                    " ".repeat((10 - value) * 128)
                ),
            )
            .expect("write bridge input");
            path
        })
        .into()
}

#[test]
fn real_object_bytes_match_the_source_order_across_worker_counts() {
    let root = Scratch::new("order");
    let files = sources(&root.0);
    let mut clang = Command::new("clang");
    clang.args(["-O2", "-g0"]);
    assert_eq!(bridge::compile_order(&files), [1, 4, 2, 0, 3]);
    let mut expected = Vec::new();
    for input in &files {
        // A single input always uses the caller thread.
        let object = bridge::compile(
            &clang,
            &root.0,
            std::slice::from_ref(input),
            &[],
            &[],
            false,
            false,
        )
        .expect("compile a single source");
        expected.push(fs::read(&object[0]).expect("read reference object"));
    }
    let batch = root.0.join("parallel output");
    fs::create_dir(&batch).expect("create parallel output directory");
    let outputs = bridge::compile(&clang, &batch, &files, &[], &[], false, false)
        .expect("compile scheduled inputs");
    let got: Vec<_> = outputs
        .iter()
        .map(|p| fs::read(p).expect("read scheduled output"))
        .collect();
    assert_eq!(got, expected);
}

#[test]
fn compiler_failure_uses_source_order_and_waits_for_every_started_child() {
    let root = Scratch::new("failure");
    let files = sources(&root.0);
    let mut alternate = Command::new("sh");
    alternate.args([
        "-c",
        r#"
        set -eu
        for item do
            case "$item" in
                *".c") input=$item ;;
            esac
        done
        case "$input" in
            *"7.c") echo "error seven" >&2; exit 7 ;;
            *"1.c") echo "error one" >&2; exit 1 ;;
            *"9.c") sleep 0.05; echo "finished" > "$MARK" ;;
        esac
    "#,
        "alternate",
    ]);
    let mark = root.0.join("finished");
    alternate.env("MARK", &mark);
    let err = bridge::compile(&alternate, &root.0, &files, &[], &[], true, true)
        .expect_err("compiler failures must propagate");
    assert!(err.message.contains("error seven"), "{}", err.message);
    assert_eq!(
        fs::read_to_string(mark).expect("last worker must have finished"),
        "finished\n"
    );
}
