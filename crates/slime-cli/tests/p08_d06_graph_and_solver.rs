//! End-to-end tests for P08 multi-node `slime.graph.json` execution + shared
//! warm cache and D06 non-null `linked_bytes` attribution on `mod` / `when_expr`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use slime_pkg::sha256_hex;

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "slime_p08_d06_{label}_{}_{id}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn tree_sha256(path: &Path) -> String {
    let mut files = Vec::new();
    if path.is_file() {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .expect("utf8 file")
            .to_owned();
        files.push((name, path.to_path_buf()));
    } else {
        fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
            let mut ents: Vec<_> = fs::read_dir(dir)
                .expect("read_dir")
                .map(|e| e.expect("ent"))
                .collect();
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
        walk(path, path, &mut files);
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut buf = Vec::new();
    for (rel, full) in files {
        let data = fs::read(&full).expect("read file");
        buf.extend_from_slice(&(rel.len() as u64).to_le_bytes());
        buf.extend_from_slice(rel.as_bytes());
        buf.extend_from_slice(&(data.len() as u64).to_le_bytes());
        buf.extend_from_slice(&data);
    }
    sha256_hex(&buf)
}

fn write_workspace(ws: &Path, codec_c: &str, sibling_c: &str, cycle: bool) -> PathBuf {
    fs::create_dir_all(ws.join("vendor/codec")).expect("mkdir codec");
    fs::create_dir_all(ws.join("vendor/sibling")).expect("mkdir sibling");
    fs::create_dir_all(ws.join("apps/demo/src")).expect("mkdir demo");
    fs::create_dir_all(ws.join("apps/demo/tests")).expect("mkdir tests");
    fs::create_dir_all(ws.join("dist_in")).expect("mkdir dist_in");

    fs::write(ws.join("vendor/codec/codec.c"), codec_c).expect("write codec.c");
    fs::write(ws.join("vendor/sibling/sib.c"), sibling_c).expect("write sib.c");
    fs::write(
        ws.join("apps/demo/slime.toml"),
        "[package]\nname = \"demo_ws_app\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n[features]\ncore = []\nextra = [\"core\"]\n",
    )
    .expect("write slime.toml");
    fs::write(
        ws.join("apps/demo/src/main.slime"),
        "pub fn add_pair(a: i32, b: i32) -> i32 { a + b }\npub fn main() -> i32 { add_pair(20, 22) }\n",
    )
    .expect("write main.slime");
    fs::write(
        ws.join("apps/demo/tests/smoke.slime"),
        "test \"graph smoke\" {\n    assert 20 + 22 == 42\n}\n",
    )
    .expect("write smoke.slime");
    fs::write(ws.join("dist_in/README"), "bundle-root\n").expect("write bundle input");

    let host = slime_llvm::targets::resolve_target(slime_llvm::emit::host_triple())
        .expect("host target descriptor");
    let host_triple = host.triple;
    let codec_sha = tree_sha256(&ws.join("vendor/codec"));
    let sib_sha = tree_sha256(&ws.join("vendor/sibling"));
    let test_sha = tree_sha256(&ws.join("apps/demo/tests/smoke.slime"));
    let bundle_sha = tree_sha256(&ws.join("dist_in"));

    let codec_deps = if cycle { "[\"demo-app\"]" } else { "[]" };
    let link_mode = host.default_link_mode.as_str();
    let app_full_sha = tree_sha256(&ws.join("apps/demo"));

    let graph_json = format!(
        r#"{{
  "schema_version": 1,
  "workspace_name": "p08-exec-ws",
  "features": {{
    "core": {{"enables": []}},
    "extra": {{"enables": ["core"]}}
  }},
  "nodes": [
    {{"id": "codec", "kind": "foreign_lib", "rel_path": "vendor/codec", "input_sha256": "{codec_sha}", "deps": {codec_deps}, "enabled_features": [], "targets": ["{host_triple}"], "link_mode": "{link_mode}", "profile": "release"}},
    {{"id": "sibling", "kind": "foreign_lib", "rel_path": "vendor/sibling", "input_sha256": "{sib_sha}", "deps": [], "enabled_features": [], "targets": ["{host_triple}"], "link_mode": "{link_mode}", "profile": "release"}},
    {{"id": "demo-app", "kind": "package", "rel_path": "apps/demo", "input_sha256": "{app_full_sha}", "deps": ["codec"], "enabled_features": ["extra"], "targets": ["wasm32-unknown-unknown"], "link_mode": "static", "profile": "release"}},
    {{"id": "demo-test", "kind": "test", "rel_path": "apps/demo/tests/smoke.slime", "input_sha256": "{test_sha}", "deps": ["demo-app"], "enabled_features": [], "targets": ["{host_triple}"], "link_mode": "{link_mode}", "profile": "dev"}},
    {{"id": "demo-bundle", "kind": "bundle", "rel_path": "dist_in", "input_sha256": "{bundle_sha}", "deps": ["codec", "sibling", "demo-app", "demo-test"], "enabled_features": [], "targets": ["{host_triple}"], "link_mode": "{link_mode}", "profile": "release"}}
  ]
}}"#
    );
    let path = ws.join("slime.graph.json");
    fs::write(&path, graph_json).expect("write graph");
    path
}

fn find_json_u64(json: &str, key: &str) -> u64 {
    let needle = format!("\"{key}\":");
    let start = json.find(&needle).expect("missing key") + needle.len();
    let rest = &json[start..];
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    rest[..end].parse::<u64>().expect("valid u64")
}

#[test]
fn build_graph_executes_warm_cache_invalidation_tamper_and_cycle_rejection() {
    let slime = env!("CARGO_BIN_EXE_slime");
    let root = temp_dir("graph");
    let ws1 = root.join("ws_one");
    let ws2 = root.join("ws_two_different_checkout_dir");
    let cache = root.join("shared_cache");
    let out1 = root.join("out1");
    let out2 = root.join("out2");
    let out3 = root.join("out3");

    let codec_v1 = "int slime_graph_codec(int x) { return x + 1; }\n";
    let codec_v2 = "int slime_graph_codec(int x) { return x + 9; }\n";
    let sibling_v1 = "int slime_graph_sibling(int x) { return x * 3; }\n";

    let g1 = write_workspace(&ws1, codec_v1, sibling_v1, false);
    let cold = Command::new(slime)
        .env("SLIME_BUILD_CACHE", &cache)
        .args([
            "build",
            g1.to_str().expect("utf8 g1"),
            "--out",
            out1.to_str().expect("utf8 out1"),
            "--json",
        ])
        .output()
        .expect("cold graph build");
    assert!(
        cold.status.success(),
        "cold build failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&cold.stdout),
        String::from_utf8_lossy(&cold.stderr)
    );
    let cold_json = String::from_utf8_lossy(&cold.stdout);
    assert_eq!(find_json_u64(&cold_json, "cache_hits"), 0, "{cold_json}");
    assert_eq!(find_json_u64(&cold_json, "cache_misses"), 5, "{cold_json}");
    let host_triple = slime_llvm::targets::resolve_target(slime_llvm::emit::host_triple())
        .expect("host target descriptor")
        .triple;
    assert!(out1.join("codec").join(host_triple).join("libcodec.a").is_file());
    assert!(out1
        .join("demo-app/wasm32-unknown-unknown/demo-app.wasm")
        .is_file());
    let bundle1 = fs::read(
        out1.join("demo-bundle")
            .join(host_triple)
            .join("demo-bundle.bundle.json"),
    )
    .expect("read bundle1");
    let wasm1 = fs::read(out1.join("demo-app/wasm32-unknown-unknown/demo-app.wasm"))
        .expect("read wasm1");

    // Clean checkout in a different folder with the shared warm cache: 5/5 hits, byte-identical outputs.
    let g2 = write_workspace(&ws2, codec_v1, sibling_v1, false);
    let warm = Command::new(slime)
        .env("SLIME_BUILD_CACHE", &cache)
        .args([
            "build",
            g2.to_str().expect("utf8 g2"),
            "--out",
            out2.to_str().expect("utf8 out2"),
            "--json",
        ])
        .output()
        .expect("warm graph build");
    assert!(
        warm.status.success(),
        "warm build failed: {}",
        String::from_utf8_lossy(&warm.stderr)
    );
    let warm_json = String::from_utf8_lossy(&warm.stdout);
    assert_eq!(find_json_u64(&warm_json, "cache_hits"), 5, "{warm_json}");
    assert_eq!(find_json_u64(&warm_json, "cache_misses"), 0, "{warm_json}");
    let bundle2 = fs::read(
        out2.join("demo-bundle")
            .join(host_triple)
            .join("demo-bundle.bundle.json"),
    )
    .expect("read bundle2");
    let wasm2 = fs::read(out2.join("demo-app/wasm32-unknown-unknown/demo-app.wasm"))
        .expect("read wasm2");
    assert_eq!(bundle1, bundle2, "bundle must match byte-for-byte across checkouts");
    assert_eq!(wasm1, wasm2, "wasm must match byte-for-byte across checkouts");

    // Modifying `codec.c` without updating `slime.graph.json` must fail closed on input_sha256 mismatch.
    fs::write(ws2.join("vendor/codec/codec.c"), codec_v2).expect("mutate codec");
    let stale = Command::new(slime)
        .env("SLIME_BUILD_CACHE", &cache)
        .args([
            "build",
            g2.to_str().expect("utf8 g2"),
            "--out",
            out3.to_str().expect("utf8 out3"),
        ])
        .output()
        .expect("stale digest build");
    assert!(!stale.status.success());
    assert!(
        String::from_utf8_lossy(&stale.stderr).contains("input_sha256 mismatch"),
        "{}",
        String::from_utf8_lossy(&stale.stderr)
    );

    // Updating `slime.graph.json` invalidates `codec` + transitive dependents (`demo-app`, `demo-test`, `demo-bundle`)
    // while unrelated `sibling` stays a cache hit!
    let g3 = write_workspace(&ws2, codec_v2, sibling_v1, false);
    let inv = Command::new(slime)
        .env("SLIME_BUILD_CACHE", &cache)
        .args([
            "build",
            g3.to_str().expect("utf8 g3"),
            "--out",
            out3.to_str().expect("utf8 out3"),
            "--json",
        ])
        .output()
        .expect("invalidated build");
    assert!(inv.status.success(), "{}", String::from_utf8_lossy(&inv.stderr));
    let inv_json = String::from_utf8_lossy(&inv.stdout);
    assert_eq!(find_json_u64(&inv_json, "cache_hits"), 1, "{inv_json}");
    assert_eq!(find_json_u64(&inv_json, "cache_misses"), 4, "{inv_json}");
    let node_hit = |json: &str, id: &str| -> bool {
        let key = format!("\"id\":\"{id}\"");
        let start = json.find(&key).expect("missing node entry in report");
        let rest = &json[start..];
        let end = rest.find('}').expect("unclosed node object");
        let obj = &rest[..end];
        if obj.contains("\"hit\":true") {
            true
        } else if obj.contains("\"hit\":false") {
            false
        } else {
            panic!("missing hit boolean in {obj}");
        }
    };
    assert!(node_hit(&inv_json, "sibling"), "{inv_json}");
    assert!(!node_hit(&inv_json, "codec"), "{inv_json}");
    assert!(!node_hit(&inv_json, "demo-app"), "{inv_json}");
    assert!(!node_hit(&inv_json, "demo-test"), "{inv_json}");
    assert!(!node_hit(&inv_json, "demo-bundle"), "{inv_json}");

    // Cycle rejection.
    let g_cyc = write_workspace(&root.join("ws_cyc"), codec_v1, sibling_v1, true);
    let cyc = Command::new(slime)
        .env("SLIME_BUILD_CACHE", &cache)
        .args([
            "build",
            g_cyc.to_str().expect("utf8 g_cyc"),
            "--out",
            root.join("out_cyc").to_str().expect("utf8 out_cyc"),
        ])
        .output()
        .expect("cycle build");
    assert!(!cyc.status.success());
    assert!(
        String::from_utf8_lossy(&cyc.stderr).contains("cycle"),
        "{}",
        String::from_utf8_lossy(&cyc.stderr)
    );

    // Tampered active cache payload for `codec` must fail closed (never depend on read_dir order).
    let codec_key = {
        let start = inv_json.find("\"id\":\"codec\"").expect("missing codec entry");
        let obj = &inv_json[start..start + inv_json[start..].find('}').expect("unclosed codec")];
        let kstart = obj.find("\"cache_key\":\"").expect("missing cache_key") + "\"cache_key\":\"".len();
        let kend = obj[kstart..].find('"').expect("unclosed cache_key");
        obj[kstart..kstart + kend].to_owned()
    };
    let payload_to_tamper = cache.join(&codec_key[..2]).join(&codec_key).join("payload");
    assert!(
        payload_to_tamper.is_file(),
        "missing expected cache payload at {}",
        payload_to_tamper.display()
    );
    fs::write(&payload_to_tamper, b"corrupted").expect("tamper payload");
    let tamp = Command::new(slime)
        .env("SLIME_BUILD_CACHE", &cache)
        .args([
            "build",
            g3.to_str().expect("utf8 g3"),
            "--out",
            root.join("out_tamp").to_str().expect("utf8 out_tamp"),
        ])
        .output()
        .expect("tampered build");
    assert!(!tamp.status.success());
    assert!(
        String::from_utf8_lossy(&tamp.stderr).contains("corrupted build graph cache entry"),
        "{}",
        String::from_utf8_lossy(&tamp.stderr)
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn size_ledger_attributes_non_null_bytes_for_active_mod_and_when_expr() {
    let slime = env!("CARGO_BIN_EXE_slime");
    let ws = temp_dir("mod_when_bytes");
    let pkg = ws.join("pkg");
    let out = ws.join("out");
    fs::create_dir_all(pkg.join("src")).expect("create src");
    fs::write(
        pkg.join("slime.toml"),
        "[package]\nname = \"mod_bytes\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n[features]\nextra = []\n",
    )
    .expect("write slime.toml");
    fs::write(
        pkg.join("src/main.slime"),
        r#"
@when(target.os == "browser")
mod web_mod {
    pub fn web_helper(x: i32) -> i32 { x + 11 }
}

@when(target.os == "none")
mod dead_mod {
    pub fn dead_helper(x: i32) -> i32 { x + 99 }
}

@when(target.os == "browser")
trait WebTrait { fn ping(self) -> i32; }

@when(target.os == "browser")
type WebInt = i32;

pub fn main() -> i32 {
    when target.os == "browser" {
        web_mod.web_helper(31)
    } else {
        0
    }
}
"#,
    )
    .expect("write main.slime");

    let build = Command::new(slime)
        .args([
            "build",
            pkg.to_str().expect("utf8 pkg"),
            "--target",
            "web",
            "--release",
            "--out",
            out.to_str().expect("utf8 out"),
        ])
        .output()
        .expect("build wasm");
    assert!(build.status.success(), "{}", String::from_utf8_lossy(&build.stderr));

    let wasm = out.join("mod_bytes.wasm");
    let ledger = Command::new(slime)
        .args([
            "size",
            wasm.to_str().expect("utf8 wasm"),
            "--ledger",
            "--source",
            pkg.to_str().expect("utf8 pkg"),
            "--target-triple",
            "wasm32-unknown-unknown",
            "--json",
        ])
        .output()
        .expect("size ledger");
    assert!(ledger.status.success(), "{}", String::from_utf8_lossy(&ledger.stderr));
    let json = String::from_utf8_lossy(&ledger.stdout);
    assert!(!json.contains("\"linked_bytes\":null"), "expected zero null linked_bytes: {json}");
    let cond_bytes = |json: &str, item: &str, kind: &str| -> u64 {
        let key = format!("\"item\":\"{item}\",\"kind\":\"{kind}\"");
        let start = json.find(&key).expect("missing condition entry");
        let rest = &json[start..];
        let end = rest.find('}').expect("unclosed condition object");
        let obj = &rest[..end];
        find_json_u64(obj, "linked_bytes")
    };
    let web_helper_bytes = cond_bytes(&json, "web_helper", "fn");
    assert!(web_helper_bytes > 0, "expected web_helper > 0 B: {json}");
    assert_eq!(cond_bytes(&json, "web_mod", "mod"), web_helper_bytes, "{json}");
    assert_eq!(cond_bytes(&json, "main", "when_expr"), web_helper_bytes, "{json}");
    assert_eq!(cond_bytes(&json, "dead_mod", "mod"), 0, "{json}");
    assert_eq!(cond_bytes(&json, "WebTrait", "trait"), 0, "{json}");
    assert_eq!(cond_bytes(&json, "WebInt", "type"), 0, "{json}");

    let _ = fs::remove_dir_all(&ws);
}
