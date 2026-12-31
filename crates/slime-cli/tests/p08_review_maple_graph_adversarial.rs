//! Blind adversarial review tests for PR #547 P08 build graph execution (`helium-maple`).
//!
//! Written before inspecting `p08_d06_graph_and_solver.rs`.

#![allow(clippy::unwrap_used)]

use slime_pkg::sha256_hex;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn fresh_ws(tag: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "slime_p08_rev_maple_{tag}_{}_{}",
        std::process::id(),
        n
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir ws");
    dir
}

fn tree_sha256(path: &Path) -> String {
    let mut files = Vec::new();
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
        let mut ents: Vec<_> = fs::read_dir(dir)
            .expect("readdir")
            .collect::<Result<Vec<_>, _>>()
            .expect("entry");
        ents.sort_by_key(|e| e.file_name());
        for ent in ents {
            let name = ent.file_name().to_string_lossy().into_owned();
            if matches!(
                name.as_str(),
                ".slime-cache" | ".slime-native" | "target" | "out" | "dist"
            ) {
                continue;
            }
            let p = ent.path();
            if p.is_dir() {
                walk(root, &p, out);
            } else if p.is_file() {
                let rel = p
                    .strip_prefix(root)
                    .expect("strip")
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                out.push((rel, p));
            }
        }
    }
    if path.is_file() {
        files.push((
            path.file_name().unwrap().to_string_lossy().into_owned(),
            path.to_path_buf(),
        ));
    } else {
        walk(path, path, &mut files);
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut buf = Vec::new();
    for (rel, full) in files {
        let data = fs::read(full).expect("read");
        buf.extend_from_slice(&(rel.len() as u64).to_le_bytes());
        buf.extend_from_slice(rel.as_bytes());
        buf.extend_from_slice(&(data.len() as u64).to_le_bytes());
        buf.extend_from_slice(&data);
    }
    sha256_hex(&buf)
}

fn host_triple() -> &'static str {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "arm64-apple-darwin"
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        "x86_64-apple-darwin"
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        "aarch64-unknown-linux-gnu"
    } else {
        "x86_64-unknown-linux-gnu"
    }
}

fn run_graph(graph: &Path, out: &Path, cache: &Path) -> std::process::Output {
    Command::new(slime_bin())
        .env("SLIME_BUILD_CACHE", cache)
        .args(["build", &graph.to_string_lossy(), "--out", &out.to_string_lossy(), "--json"])
        .output()
        .expect("run slime build slime.graph.json")
}

#[test]
fn p08_adv_rejects_cycles_self_deps_and_path_traversal() {
    let ws = fresh_ws("invalid");
    let cache = ws.join("cache");
    let out = ws.join("out");
    let zero_sha = "0".repeat(64);
    let t = host_triple();

    let bad_graphs = [
        ("self_cycle", format!(r#"{{"schema_version":1,"workspace_name":"w","features":{{}},"nodes":[{{"id":"a","kind":"bundle","rel_path":"a","input_sha256":"{zero_sha}","deps":["a"],"enabled_features":[],"targets":["{t}"],"link_mode":"static","profile":"dev"}}]}}"#)),
        ("two_cycle", format!(r#"{{"schema_version":1,"workspace_name":"w","features":{{}},"nodes":[{{"id":"a","kind":"bundle","rel_path":"a","input_sha256":"{zero_sha}","deps":["b"],"enabled_features":[],"targets":["{t}"],"link_mode":"static","profile":"dev"}},{{"id":"b","kind":"bundle","rel_path":"b","input_sha256":"{zero_sha}","deps":["a"],"enabled_features":[],"targets":["{t}"],"link_mode":"static","profile":"dev"}}]}}"#)),
        ("rel_escape", format!(r#"{{"schema_version":1,"workspace_name":"w","features":{{}},"nodes":[{{"id":"a","kind":"bundle","rel_path":"../escape","input_sha256":"{zero_sha}","deps":[],"enabled_features":[],"targets":["{t}"],"link_mode":"static","profile":"dev"}}]}}"#)),
        ("id_escape", format!(r#"{{"schema_version":1,"workspace_name":"w","features":{{}},"nodes":[{{"id":"../evil","kind":"bundle","rel_path":"a","input_sha256":"{zero_sha}","deps":[],"enabled_features":[],"targets":["{t}"],"link_mode":"static","profile":"dev"}}]}}"#)),
    ];

    for (label, json) in bad_graphs {
        let g = ws.join("slime.graph.json");
        fs::write(&g, json).expect("write graph");
        let res = run_graph(&g, &out, &cache);
        assert!(
            !res.status.success(),
            "invalid graph `{label}` must fail closed; stdout={}",
            String::from_utf8_lossy(&res.stdout)
        );
    }
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn p08_adv_warm_cache_corruption_invalidation_and_readonly_pkg() {
    let ws = fresh_ws("exec");
    let cache = ws.join("cache");
    let clib_dir = ws.join("clib");
    let pkg_dir = ws.join("app_pkg");
    let bdl_dir = ws.join("bundle");
    fs::create_dir_all(&clib_dir).unwrap();
    fs::create_dir_all(pkg_dir.join("src")).unwrap();
    fs::create_dir_all(&bdl_dir).unwrap();

    fs::write(clib_dir.join("helper.c"), "int adv_add(int a, int b) { return a + b; }\n").unwrap();
    fs::write(
        pkg_dir.join("slime.toml"),
        "[package]\nname = \"adv_app\"\nversion = \"0.1.0\"\nedition = \"2026\"\n",
    )
    .unwrap();
    fs::write(pkg_dir.join("src/main.slime"), "pub fn main() -> i32 { return 0i32 }\n").unwrap();
    fs::write(bdl_dir.join("manifest.txt"), "bundle-v1\n").unwrap();

    let clib_sha = tree_sha256(&clib_dir);
    let pkg_sha = tree_sha256(&pkg_dir);
    let bdl_sha = tree_sha256(&bdl_dir);
    let t = host_triple();

    let write_graph = |cs: &str, ps: &str, bs: &str| {
        let g = ws.join("slime.graph.json");
        fs::write(
            &g,
            format!(
                r#"{{
  "schema_version": 1,
  "workspace_name": "adv_ws",
  "features": {{}},
  "nodes": [
    {{"id":"clib","kind":"foreign_lib","rel_path":"clib","input_sha256":"{cs}","deps":[],"enabled_features":[],"targets":["{t}"],"link_mode":"dynamic","profile":"dev"}},
    {{"id":"app","kind":"package","rel_path":"app_pkg","input_sha256":"{ps}","deps":["clib"],"enabled_features":[],"targets":["{t}"],"link_mode":"dynamic","profile":"dev"}},
    {{"id":"bdl","kind":"bundle","rel_path":"bundle","input_sha256":"{bs}","deps":["clib","app"],"enabled_features":[],"targets":["{t}"],"link_mode":"dynamic","profile":"dev"}}
  ]
}}"#
            ),
        )
        .unwrap();
        g
    };

    let g = write_graph(&clib_sha, &pkg_sha, &bdl_sha);
    let out1 = ws.join("out1");
    let r1 = run_graph(&g, &out1, &cache);
    let s1 = String::from_utf8_lossy(&r1.stdout);
    assert!(r1.status.success(), "cold build failed: {s1} {}", String::from_utf8_lossy(&r1.stderr));
    assert!(s1.contains("\"cache_hits\":0,\"cache_misses\":3"), "cold counts: {s1}");
    // Source package tree must not accumulate an unrequested slime.lock.
    assert!(
        !pkg_dir.join("slime.lock").exists(),
        "package node build mutated source tree by leaving slime.lock behind"
    );

    // Warm run into fresh output dir: 3 hits, 0 misses, byte-identical artifacts.
    let out2 = ws.join("out2");
    let r2 = run_graph(&g, &out2, &cache);
    let s2 = String::from_utf8_lossy(&r2.stdout);
    assert!(r2.status.success(), "warm build failed: {s2} {}", String::from_utf8_lossy(&r2.stderr));
    assert!(s2.contains("\"cache_hits\":3,\"cache_misses\":0"), "warm counts: {s2}");
    assert_eq!(
        fs::read(out1.join("clib").join(t).join("libclib.a")).unwrap(),
        fs::read(out2.join("clib").join(t).join("libclib.a")).unwrap()
    );
    assert_eq!(
        fs::read(out1.join("bdl").join(t).join("bdl.bundle.json")).unwrap(),
        fs::read(out2.join("bdl").join(t).join("bdl.bundle.json")).unwrap()
    );

    // Mutate input file without updating input_sha256 -> MUST fail closed.
    fs::write(clib_dir.join("helper.c"), "int adv_add(int a, int b) { return a + b + 1; }\n").unwrap();
    let out_stale = ws.join("out_stale");
    let r_stale = run_graph(&g, &out_stale, &cache);
    assert!(
        !r_stale.status.success(),
        "stale input_sha256 after .c edit must fail closed"
    );

    // Update clib input_sha256 -> MUST invalidate clib AND dependent app & bdl!
    let clib_sha2 = tree_sha256(&clib_dir);
    let g2 = write_graph(&clib_sha2, &pkg_sha, &bdl_sha);
    let out3 = ws.join("out3");
    let r3 = run_graph(&g2, &out3, &cache);
    let s3 = String::from_utf8_lossy(&r3.stdout);
    assert!(r3.status.success(), "post-change rebuild failed: {s3} {}", String::from_utf8_lossy(&r3.stderr));
    assert!(
        s3.contains("\"cache_hits\":0,\"cache_misses\":3"),
        "changing upstream clib must invalidate clib + dependent app + bdl: {s3}"
    );

    // Corrupt the active g2 cached payload entries -> MUST fail closed (never serve corrupt bytes).
    let mut payloads = Vec::new();
    fn find_payloads(dir: &Path, out: &mut Vec<PathBuf>) {
        for ent in fs::read_dir(dir).unwrap() {
            let p = ent.unwrap().path();
            if p.is_dir() {
                find_payloads(&p, out);
            } else if p.file_name().and_then(|n| n.to_str()) == Some("payload") {
                out.push(p);
            }
        }
    }
    find_payloads(&cache, &mut payloads);
    assert!(!payloads.is_empty());
    for victim in &payloads {
        let mut raw = fs::read(victim).unwrap();
        raw[0] ^= 0xff;
        fs::write(victim, raw).unwrap();
    }
    let out_corrupt = ws.join("out_corrupt");
    let r_corrupt = run_graph(&g2, &out_corrupt, &cache);
    assert!(
        !r_corrupt.status.success(),
        "corrupted cache payload must fail closed, got: {}",
        String::from_utf8_lossy(&r_corrupt.stdout)
    );

    let _ = fs::remove_dir_all(&ws);
}
