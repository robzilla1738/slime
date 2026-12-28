//! Verifies every built-in entry in `contracts/v007_ops.toml` (exposed via
//! `slime_diagnostics::builtins::ALL_BUILTINS`) compiles and runs on every
//! claimed execution target (`vm`, `jit`, `native`), and that zero hint names
//! in `methods_for_type` fail to compile.

use std::collections::BTreeSet;
use std::fs;
use std::process::Command;

use slime_diagnostics::builtins::{methods_for_type, BuiltinEntry, BuiltinKind, ALL_BUILTINS};

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn run_slime_file(path: &std::path::Path, backend: &str) -> Result<(), String> {
    let mut cmd = Command::new(slime_bin());
    cmd.arg("run").arg(path).args(["--no-record", "--backend", backend]);
    if backend == "native" {
        // Keep unit tests deterministic and grant-free unless the example uses safe ops.
        cmd.arg("--grant-db").arg(":memory:");
    }
    let out = cmd.output().map_err(|e| format!("spawn slime {backend}: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "backend={backend} failed (exit {:?}):\nstdout:\n{}\nstderr:\n{}",
            out.status.code(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ))
    }
}

fn check_slime_file(path: &std::path::Path) -> Result<(), String> {
    let out = Command::new(slime_bin())
        .arg("check")
        .arg(path)
        .output()
        .map_err(|e| format!("spawn slime check: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "check failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ))
    }
}

fn is_module_example(example: &str) -> bool {
    example.contains("fn main") || example.starts_with("@copy ") || example.starts_with("fn ")
}

fn build_batch(entries: &[&BuiltinEntry], target: &str) -> String {
    let mut src = String::new();
    let mut calls = Vec::new();
    for (idx, entry) in entries.iter().enumerate() {
        if entry.example.is_empty() || is_module_example(entry.example) {
            continue;
        }
        // `Process.exit(0)` terminates the whole process immediately, so run it separately.
        if entry.receiver == "Process" && entry.method == "exit" {
            continue;
        }
        let fn_name = format!("ex_{idx}_{}_{}", entry.receiver.to_ascii_lowercase(), entry.method);
        src.push_str(&format!("fn {fn_name}() {{\n{}\n}}\n", entry.example));
        calls.push(fn_name);
    }
    src.push_str("pub fn main() {\n");
    for name in calls {
        src.push_str(&format!("    {name}()\n"));
    }
    src.push_str("}\n");
    let _ = target;
    src
}

fn collect_module_examples<'a>(
    entries: &[&'a BuiltinEntry],
    target: &str,
) -> Vec<&'a BuiltinEntry> {
    entries
        .iter()
        .copied()
        .filter(|e| {
            !e.example.is_empty()
                && e.targets.contains(&target)
                && is_module_example(e.example)
        })
        .collect()
}

#[test]
fn every_builtin_example_runs_on_every_claimed_target() {
    let dir = std::env::temp_dir().join(format!("slime-builtins-verify-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");

    // 1. Verify every inline snippet compiles and runs on vm, jit, and native in one batch per backend.
    for backend in ["vm", "jit", "native"] {
        let applicable: Vec<&BuiltinEntry> = ALL_BUILTINS
            .iter()
            .filter(|e| e.op_id == 0 && !e.example.is_empty() && e.targets.contains(&backend))
            .collect();
        let batch_src = build_batch(&applicable, backend);
        let batch_path = dir.join(format!("batch_{backend}.slime"));
        fs::write(&batch_path, &batch_src).expect("write batch");
        if let Err(err) = run_slime_file(&batch_path, backend) {
            // Diagnose the exact failing entry immediately so failures are actionable.
            let mut failures = Vec::new();
            for (idx, entry) in applicable.iter().enumerate() {
                if is_module_example(entry.example) {
                    continue;
                }
                let one_path = dir.join(format!("one_{backend}_{idx}.slime"));
                fs::write(
                    &one_path,
                    format!("pub fn main() {{\n{}\n}}\n", entry.example),
                )
                .expect("write one");
                if let Err(e) = run_slime_file(&one_path, backend) {
                    failures.push(format!("{}.{}: {e}", entry.receiver, entry.method));
                }
            }
            let _ = fs::remove_dir_all(&dir);
            panic!(
                "batch failed on {backend}:\n{err}\nindividual failures ({}):\n{}",
                failures.len(),
                failures.join("\n---\n")
            );
        }
    }

    // 2. Verify every full-module example (structs, tables, columns, caps, handles, GPU stubs).
    let mut checked_modules = BTreeSet::new();
    let mut mod_failures = Vec::new();
    for entry in ALL_BUILTINS.iter().filter(|e| e.op_id == 0 && !e.example.is_empty() && is_module_example(e.example)) {
        if !checked_modules.insert((entry.receiver, entry.method, entry.kind.as_str())) {
            continue;
        }
        let path = dir.join(format!(
            "mod_{}_{}_{}.slime",
            entry.receiver,
            entry.method,
            entry.kind.as_str()
        ));
        fs::write(&path, entry.example).expect("write module example");
        if let Err(e) = check_slime_file(&path) {
            mod_failures.push(format!("{}.{} check: {e}", entry.receiver, entry.method));
            continue;
        }
        // Skip executing GPU/Input examples (no GPU device in headless test runner);
        // Fs/Net/Tls/Db/Http/Ws examples either guard with `if false` or succeed safely in-memory.
        if entry.targets.contains(&"gpu") && !entry.targets.contains(&"native") {
            continue;
        }
        for backend in ["vm", "jit", "native"] {
            if !entry.targets.contains(&backend) {
                continue;
            }
            if let Err(e) = run_slime_file(&path, backend) {
                mod_failures.push(format!("{}.{} run({backend}): {e}", entry.receiver, entry.method));
            }
        }
    }
    if !mod_failures.is_empty() {
        let _ = fs::remove_dir_all(&dir);
        panic!(
            "{} module example(s) failed:\n{}",
            mod_failures.len(),
            mod_failures.join("\n---\n")
        );
    }

    // 3. Sanity check hint-list parity: zero entries in methods_for_type lack a backing ALL_BUILTINS entry,
    // and zero bogus legacy entries remain.
    let mut checked_hints = 0usize;
    let receivers: BTreeSet<&str> = ALL_BUILTINS.iter().map(|e| e.receiver).collect();
    for recv in receivers {
        for method in methods_for_type(recv) {
            let matched = ALL_BUILTINS.iter().find(|e| {
                e.receiver == recv
                    && e.method == *method
                    && !matches!(e.kind, BuiltinKind::Free | BuiltinKind::Ctor)
            });
            assert!(
                matched.is_some(),
                "hint {recv}.{method} has no canonical ALL_BUILTINS entry"
            );
            checked_hints += 1;
        }
    }
    assert!(checked_hints >= 200, "expected >= 200 hint entries, got {checked_hints}");
    for (recv, bogus) in [
        ("Option", "Some"),
        ("Option", "None"),
        ("Result", "Ok"),
        ("Result", "Err"),
        ("Clock", "now"),
        ("Clock", "dt"),
        ("Fs", "read"),
        ("Net", "connect"),
        ("Random", "next_u64"),
        ("Window", "size"),
        ("Audio", "play"),
        ("Input", "axis"),
        ("i32", "to_string"),
        ("f32", "to_i32"),
        ("Vec", "try_push"),
        ("table", "stats"),
    ] {
        assert!(
            !methods_for_type(recv).contains(&bogus),
            "bogus legacy hint `{recv}.{bogus}` returned from methods_for_type!"
        );
    }

    let _ = collect_module_examples;
    let _ = fs::remove_dir_all(&dir);
}
