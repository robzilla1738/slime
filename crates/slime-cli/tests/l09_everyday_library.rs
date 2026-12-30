//! Proof & regression suite for L09 (everyday standard library).
//! Proves baseline gaps first (graph remove_node leaks, std/cli direct check,
//! missing collections/path/time/term/compress/hash modules, API ref drift)
//! and keeps passing controls alongside them.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn run_slime_all_backends(label: &str, src: &str) -> String {
    let dir = std::env::temp_dir().join(format!("slime_l09_{label}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    let path = dir.join("main.slime");
    fs::write(&path, src).expect("write test program");

    let mut first_stdout = None;
    for backend in ["vm", "jit", "native"] {
        let out = Command::new(slime_bin())
            .args(["run"])
            .arg(&path)
            .args(["--no-record", "--backend", backend])
            .output()
            .expect("run slime");
        assert!(
            out.status.success(),
            "{label} failed on {backend} (exit {:?}):\nstdout:\n{}\nstderr:\n{}",
            out.status.code(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        if let Some(ref expected) = first_stdout {
            assert_eq!(expected, &stdout, "{label}: backend parity mismatch on {backend}");
        } else {
            first_stdout = Some(stdout);
        }
    }
    let _ = fs::remove_dir_all(&dir);
    first_stdout.unwrap_or_default()
}

#[test]
fn graph_basic_ops_control() {
    let src = r#"
use std.graph.{Graph}

pub fn main() {
    let mut g = Graph.new()
    let a = g.add_node(1)
    let b = g.add_node(2)
    let c = g.add_node(3)
    let _ = g.add_edge(a, b, 1)
    let _ = g.add_edge(b, c, 2)
    assert g.node_count() == 3usize
    assert g.edge_count() == 2usize
    assert g.reachable_count(a) == 3usize
    assert !g.has_cycle()
    let _ = g.remove_node(c)
    assert !g.has_node(c)
    assert g.node_label(a) == Some(1)
    println("ok")
}
"#;
    assert_eq!(run_slime_all_backends("graph_ctrl", src), "ok\n");
}

#[test]
fn graph_remove_node_cleans_node_ids_and_dangling_edges() {
    let src = r#"
use std.graph.{Graph}

pub fn main() {
    let mut g = Graph.new()
    let a = g.add_node(1)
    let b = g.add_node(2)
    let c = g.add_node(3)
    let d = g.add_node(4)
    let _ = g.add_edge(a, b, 1)
    let _ = g.add_edge(a, c, 2)
    let _ = g.add_edge(b, c, 3)
    let _ = g.add_edge(c, a, 4)
    let _ = g.add_edge(c, c, 5)
    assert g.node_count() == 4usize
    assert g.edge_count() == 5usize
    assert g.out_degree(a) == 2usize
    assert g.out_degree(b) == 1usize

    let removed = g.remove_node(c)
    assert match removed { Some(n) => n.label == 3, None => false }
    assert g.node_count() == 3usize
    assert g.node_ids.len() == 3usize
    assert g.edge_count() == 1usize
    assert g.out_degree(a) == 1usize
    assert g.out_degree(b) == 0usize
    assert !g.has_cycle()
    assert g.reachable_count(a) == 2usize
    assert g.node_label(d) == Some(4)
    assert g.remove_node(c) == None

    // Repeated add/remove must not grow node_ids or edges unboundedly.
    let mut i = 0
    while i < 200 {
        let tmp = g.add_node(i)
        let _ = g.add_edge(a, tmp, i)
        let _ = g.add_edge(tmp, b, i)
        let _ = g.remove_node(tmp)
        i += 1
    }
    assert g.node_count() == 3usize
    assert g.node_ids.len() == 3usize
    assert g.edge_count() == 1usize
    println("clean")
}
"#;
    assert_eq!(run_slime_all_backends("graph_rm", src), "clean\n");
}

#[test]
fn cli_parse_flags_import_control() {
    let src = r#"
use std.cli.{parse_flags}

struct Cfg {
    host: String,
    port: u32,
    verbose: bool,
}

pub fn main() {
    let mut d = Cfg { host: String.from("localhost"), port: 8080u32, verbose: false }
    let args = ["host=127.0.0.1", "port=9090", "verbose=true"]
    let Ok(cfg) = parse_flags(args, mut d) else { assert false; return }
    assert cfg.host == "127.0.0.1"
    assert cfg.port == 9090u32
    assert cfg.verbose
    println("ok")
}
"#;
    assert_eq!(run_slime_all_backends("cli_ctrl", src), "ok\n");
}

#[test]
fn cli_module_checks_via_import_and_documents_direct_e0310() {
    let root = repo_root();
    let src = r#"
use std.cli.{CliSpec, OptKind, Shell, parse_flags}

struct Cfg {
    host: String,
    port: u32,
}

pub fn main() {
    let mut d = Cfg { host: String.from("a"), port: 80u32 }
    let Ok(cfg) = parse_flags(["host=b", "port=443"], mut d) else { assert false; return }
    assert cfg.host == "b" && cfg.port == 443u32

    let mut spec = CliSpec.new("demo", "tool")
    spec.add_flag("verbose", "v", "it's verbose")
    spec.add_option("port", "p", "PORT", "listen port", "8080", OptKind.UInt, false)
    let Ok(parsed) = spec.parse(["-v", "--port=9001", "--", "--raw"]) else { assert false; return }
    assert parsed.flag("verbose")
    assert parsed.get_u64("port") == Ok(Some(9001u64))
    assert parsed.positionals.len() == 1usize
    assert spec.render_help().contains("--port <PORT>")
    assert spec.render_completion(Shell.Bash).contains("complete -F _demo_complete demo")
    assert spec.render_completion(Shell.Zsh).contains("'\\''")
    assert spec.render_completion(Shell.Fish).contains("'\\''")
    println("ok")
}
"#;
    assert_eq!(run_slime_all_backends("cli_import", src), "ok\n");

    // Direct user-mode check hits slime-check's `from_std`-gated TypeParam.clone() rule (E0310).
    let check = Command::new(slime_bin())
        .current_dir(&root)
        .args(["check", "std/cli.slime"])
        .output()
        .expect("check std/cli.slime");
    let stderr = String::from_utf8_lossy(&check.stderr);
    assert!(
        !check.status.success() && stderr.contains("E0310"),
        "expected known E0310 on direct std/cli.slime check (from_std-only clone), got status={:?} stderr={stderr}",
        check.status.code()
    );
}

#[test]
fn l09_portable_modules_check_and_test_directly() {
    let root = repo_root();
    for name in [
        "bitset",
        "compress",
        "graph",
        "hash",
        "interner",
        "ordered_map",
        "path",
        "ring",
        "slotmap",
        "smallvec",
        "term",
        "time",
    ] {
        let rel = format!("std/{name}.slime");
        let check = Command::new(slime_bin())
            .current_dir(&root)
            .args(["check", &rel])
            .output()
            .expect("check std module");
        assert!(
            check.status.success(),
            "direct check failed for {rel}:\n{}",
            String::from_utf8_lossy(&check.stderr)
        );
        let test = Command::new(slime_bin())
            .current_dir(&root)
            .args(["test", &rel])
            .output()
            .expect("test std module");
        assert!(
            test.status.success(),
            "direct test failed for {rel}:\n{}",
            String::from_utf8_lossy(&test.stderr)
        );
    }
}

#[test]
fn new_stdlib_modules_exist_and_are_registered() {
    let required = [
        "hash",
        "ordered_map",
        "smallvec",
        "bitset",
        "slotmap",
        "ring",
        "interner",
        "path",
        "time",
        "term",
        "compress",
    ];
    let dir = std::env::temp_dir().join(format!("slime_l09_mods_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    let mut missing = Vec::new();
    for name in required {
        let p = dir.join(format!("{name}.slime"));
        fs::write(&p, format!("use std.{name}.*\npub fn main() {{}}\n")).expect("write");
        let out = Command::new(slime_bin())
            .args(["check"])
            .arg(&p)
            .output()
            .expect("check import");
        if !out.status.success() {
            missing.push(name);
        }
    }
    let _ = fs::remove_dir_all(&dir);
    assert!(
        missing.is_empty(),
        "missing or broken L09 std modules: {}",
        missing.join(", ")
    );
}

#[test]
fn api_reference_doc_matches_contract() {
    let out = Command::new("python3")
        .current_dir(repo_root())
        .args(["-B", "tools/gen_v007_api_docs.py", "--check"])
        .output()
        .expect("run gen_v007_api_docs.py");
    assert!(
        out.status.success(),
        "docs/v0.0.7-api-reference.md drifted:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
