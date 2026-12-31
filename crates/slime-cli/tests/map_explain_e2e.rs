//! End-to-end tests for `slime map`, `slime explain`, and single-path `slime upgrade-diff`.

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_tmp_dir(prefix: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("{prefix}_{}_{nanos}_{seq}", std::process::id()));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn run_slime(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_slime"))
        .args(args)
        .output()
        .expect("run slime binary")
}

fn py_assert(json: &str, script: &str) {
    // The full compiler catalog exceeds the Windows command line limit.
    let mut child = Command::new("python3")
        .args(["-c", script])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run python3");
    child.stdin.take().expect("stdin").write_all(json.as_bytes()).expect("write JSON");
    let out = child.wait_with_output().expect("collect python assertions");
    assert!(
        out.status.success(),
        "python assertion failed\nstdout: {}\nstderr: {}\njson: {json}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

#[test]
fn slime_map_lists_packages_items_ranges_sigs_and_globs() {
    let ws = unique_tmp_dir("slime_map_e2e");
    let pkg = ws.join("demo_pkg");
    let src_dir = pkg.join("src");
    fs::create_dir_all(&src_dir).expect("create src dir");
    fs::write(
        pkg.join("slime.toml"),
        "[package]\nname = \"demo_pkg\"\nversion = \"0.4.0\"\nentry = \"src/lib.slime\"\n",
    )
    .expect("write manifest");

    let lib_src = "\
@copy
pub struct Particle {
    pub pos: vec2,
    pub life: f32,
}

pub enum Mode {
    Idle,
    Active,
}

capability Clock {
    fn now() -> f32
}

@export(\"demo_step\")
@no_alloc
pub fn step(x: f32, dt: f32) -> f32 {
    x + dt
}

test \"step works\" {
    assert step(1.0, 2.0) == 3.0
}
";
    let lib_path = src_dir.join("lib.slime");
    fs::write(&lib_path, lib_src).expect("write lib.slime");
    fs::write(src_dir.join("helper.slime"), "pub fn ping() -> i32 { 1 }\n").expect("write helper");
    fs::write(src_dir.join("broken.slime"), "fn oops( {\n").expect("write broken");

    // Full JSON map with signatures.
    let out = run_slime(&["map", "--sig", "--path", ws.to_str().expect("utf8 path"), "--json"]);
    assert!(out.status.success(), "{out:?}");
    let stdout = String::from_utf8(out.stdout).expect("utf8");
    py_assert(
        &stdout,
        r#"
import json, sys
data = json.load(sys.stdin.buffer)
assert data["schema_version"] == 1
assert data["show_sig"] is True
assert [p["name"] for p in data["packages"]] == ["demo_pkg"]
paths = [f["path"] for f in data["files"]]
assert paths == ["demo_pkg/src/broken.slime", "demo_pkg/src/helper.slime", "demo_pkg/src/lib.slime"], paths

broken = data["files"][0]
assert broken["parse_errors"] > 0

lib = data["files"][2]
assert lib["package"] == "demo_pkg"
assert lib["parse_errors"] == 0
by_name = {item["name"]: item for item in lib["items"]}
assert {"Particle", "Mode", "Clock", "step", "step works"}.issubset(by_name.keys()), by_name.keys()
assert by_name["Particle"]["kind"] == "struct"
assert by_name["Particle"]["vis"] == "pub"
assert "@copy" in by_name["Particle"]["attrs"]
assert by_name["Mode"]["kind"] == "enum"
assert by_name["Clock"]["kind"] == "capability"
assert [c["name"] for c in by_name["Clock"]["children"]] == ["now"]
step = by_name["step"]
assert step["kind"] == "fn"
assert "@export(\"demo_step\")" in step["attrs"]
assert "@no_alloc" in step["attrs"]
assert "pub fn step(x: f32, dt: f32) -> f32" in step["signature"], step["signature"]
assert step["byte_range"][0] < step["byte_range"][1]
assert step["line_range"][0] < step["line_range"][1]
assert by_name["step works"]["kind"] == "test"
"#,
    );

    // Byte range matches real file content slice.
    let start = lib_src.find("@export(\"demo_step\")").expect("find export");
    assert!(stdout.contains(&format!("\"byte_range\":[{start},")));

    // Glob filtering selects only lib.slime.
    let filtered = run_slime(&["map", "--path", ws.to_str().expect("utf8 path"), "**/lib.slime", "--json"]);
    assert!(filtered.status.success(), "{filtered:?}");
    let fjson = String::from_utf8(filtered.stdout).expect("utf8");
    py_assert(
        &fjson,
        r#"
import json, sys
data = json.load(sys.stdin.buffer)
assert [f["path"] for f in data["files"]] == ["demo_pkg/src/lib.slime"]
"#,
    );

    // Human output includes line/byte ranges and signatures.
    let human = run_slime(&["map", "--sig", lib_path.to_str().expect("utf8 path")]);
    assert!(human.status.success(), "{human:?}");
    let htext = String::from_utf8(human.stdout).expect("utf8");
    assert!(htext.contains("pub fn step(x: f32, dt: f32) -> f32"), "{htext}");
    assert!(htext.contains("capability Clock"), "{htext}");

    // Missing literal path fails non-zero rather than matching as a glob.
    let missing = run_slime(&["map", "/tmp/definitely_missing_slime_dir_map_e2e"]);
    assert_eq!(missing.status.code(), Some(2), "{missing:?}");
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("does not exist"),
        "{missing:?}"
    );

    // Bad flag returns exit 2.
    assert_eq!(run_slime(&["map", "--bogus"]).status.code(), Some(2));
    let _ = fs::remove_dir_all(&ws);
}

fn collect_compiler_error_codes(dir: &Path, out: &mut BTreeSet<String>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let name = entry.file_name();
            if matches!(name.to_str(), Some("tests" | "target")) {
                continue;
            }
            collect_compiler_error_codes(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            let bytes = text.as_bytes();
            let mut i = 0;
            while i < bytes.len() {
                if bytes[i] == b'"' {
                    let start = i + 1;
                    let mut end = start;
                    while end < bytes.len() && bytes[end] != b'"' && bytes[end] != b'\n' {
                        end += 1;
                    }
                    if end < bytes.len() && bytes[end] == b'"' {
                        let cand = &text[start..end];
                        let is_e0 = cand.len() == 5
                            && cand.starts_with('E')
                            && cand[1..].bytes().all(|b| b.is_ascii_digit());
                        let is_named = cand.starts_with("E_")
                            && cand.len() > 2
                            && cand
                                .bytes()
                                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
                        if is_e0 || is_named {
                            out.insert(cand.to_owned());
                        }
                    }
                    i = end + 1;
                } else {
                    i += 1;
                }
            }
        }
    }
}

#[test]
fn slime_explain_covers_all_compiler_codes_and_topics() {
    let list_out = run_slime(&["explain", "--list", "--json"]);
    assert!(list_out.status.success(), "{list_out:?}");
    let list_json = String::from_utf8(list_out.stdout).expect("utf8");

    let mut repo_codes = BTreeSet::new();
    collect_compiler_error_codes(&repo_root().join("crates"), &mut repo_codes);
    assert!(repo_codes.len() >= 90, "expected >= 90 error codes, got {}", repo_codes.len());

    let expected_codes = repo_codes
        .iter()
        .map(|c| format!("\"{c}\""))
        .collect::<Vec<_>>()
        .join(",");
    py_assert(
        &list_json,
        &format!(
            r#"
import json, sys
data = json.load(sys.stdin.buffer)
assert data["schema_version"] == 1
listed = {{e["code"] for e in data["errors"]}}
expected = {{{expected_codes}}}
missing = sorted(expected - listed)
assert not missing, f"missing codes in slime explain: {{missing}}"
topics = {{t["topic"] for t in data["topics"]}}
for required in ["columns", "table", "ownership", "exclusivity", "no_alloc", "gpu", "cartridges", "std.math", "std.io", "std.collections", "std.verify"]:
    assert required in topics, f"missing topic {{required}}"
"#
        ),
    );

    // Case-insensitive code lookup.
    let e404 = run_slime(&["explain", "e0404", "--json"]);
    assert!(e404.status.success(), "{e404:?}");
    py_assert(
        &String::from_utf8(e404.stdout).expect("utf8"),
        r#"
import json, sys
d = json.load(sys.stdin.buffer)
assert d["kind"] == "error" and d["code"] == "E0404"
assert "Exclusivity" in d["summary"]
"#,
    );

    // Topic lookup and aliases.
    for (query, expected) in [
        ("columns", "columns"),
        ("columns<T>", "columns"),
        ("std/math", "std.math"),
        ("no-alloc", "no_alloc"),
    ] {
        let out = run_slime(&["explain", query, "--json"]);
        assert!(out.status.success(), "query={query}: {out:?}");
        py_assert(
            &String::from_utf8(out.stdout).expect("utf8"),
            &format!(
                r#"
import json, sys
d = json.load(sys.stdin.buffer)
assert d["kind"] == "topic" and d["topic"] == "{expected}"
assert d["body"].strip()
"#
            ),
        );
    }

    // `std.verify` exposes exact callback signatures matching `std/verify.slime`.
    let verify_out = run_slime(&["explain", "std.verify", "--json"]);
    assert!(verify_out.status.success(), "{verify_out:?}");
    py_assert(
        &String::from_utf8(verify_out.stdout).expect("utf8"),
        r#"
import json, sys
d = json.load(sys.stdin.buffer)
assert d["kind"] == "topic" and d["topic"] == "std.verify"
body = d["body"]
for needle in [
    "explore(",
    "explore_dfs(",
    "invariant(",
    "invariant_transition(",
    "linearizable(",
    "step: fn(u64, u32) -> Option<u64>",
]:
    assert needle in body, f"missing {needle!r} in std.verify topic: {body}"
"#,
    );

    // `slime --help` documents all current v0.4 subcommands and flags.
    let help = run_slime(&["--help"]);
    assert!(help.status.success(), "{help:?}");
    let help_text = String::from_utf8(help.stdout).expect("utf8");
    for needle in [
        "--gpu-oracle",
        "--fuzz-cases",
        "--seed",
        "keep --replay",
        "map ",
        "explain codegen",
        "upgrade-diff",
        "--target-cpu",
        "--simd128",
        "--jit-verify",
    ] {
        assert!(help_text.contains(needle), "missing `{needle}` in --help:\n{help_text}");
    }

    // Error handling.
    assert_eq!(run_slime(&["explain", "E9999"]).status.code(), Some(1));
    assert_eq!(run_slime(&["explain", "--list", "E0404"]).status.code(), Some(2));
}

#[test]
fn slime_upgrade_diff_single_path_audits_candidates_legacy_and_wasm_delta() {
    let ws = unique_tmp_dir("slime_upgrade_audit_e2e");

    // 1. table<P> with no Id<P> + Map.insert should still suggest columns<T>.
    let cand = ws.join("cand.slime");
    fs::write(
        &cand,
        r#"
@copy
struct P {
    x: f32,
}

pub fn step_table(mut t: table<P>) -> usize {
    t.retain_mut(|mut p| p.x > 0.0)
    let mut m = Map.<i32, i32>.new()
    m.insert(1, 2)
    t.len()
}

@export("step_scalar")
@no_alloc
pub fn step_scalar(x: f32, dt: f32) -> f32 {
    x + dt
}
"#,
    )
    .expect("write cand.slime");

    // Build a baseline wasm from a minimal pure file to exercise `--baseline`.
    let base_src = ws.join("base.slime");
    fs::write(&base_src, "@export(\"add\")\npub fn add(a: i32, b: i32) -> i32 { a + b }\n")
        .expect("write base.slime");
    let build_out = run_slime(&[
        "build",
        base_src.to_str().expect("utf8 path"),
        "--lib",
        "--target",
        "web",
        "--release",
        "--out",
        ws.join("base_out").to_str().expect("utf8 path"),
    ]);
    assert!(build_out.status.success(), "{build_out:?}");
    let base_wasm = ws.join("base_out/base.wasm");

    let audit = run_slime(&[
        "upgrade-diff",
        cand.to_str().expect("utf8 path"),
        "--baseline",
        base_wasm.to_str().expect("utf8 path"),
        "--json",
    ]);
    assert!(audit.status.success(), "{audit:?}");
    py_assert(
        &String::from_utf8(audit.stdout).expect("utf8"),
        r#"
import json, sys
d = json.load(sys.stdin.buffer)
assert d["mode"] == "audit"
assert d["compatible"] is True
kinds = {f["kind"] for f in d["findings"]}
assert "columns-candidate" in kinds, kinds
assert "cartridge-targets" in kinds, kinds
assert "audio-cartridge-targets" in kinds, kinds
sd = d["size_delta"]
assert sd is not None and sd["before_raw_bytes"] > 0 and sd["after_raw_bytes"] > 0
assert sd["delta_raw_bytes"] == sd["after_raw_bytes"] - sd["before_raw_bytes"]
"#,
    );

    // 2. table<P> with Id<P> / try_insert must NOT trigger columns-candidate.
    let with_ids = ws.join("with_ids.slime");
    fs::write(
        &with_ids,
        r#"
@copy
struct P {
    x: f32,
}

pub fn run(mut t: table<P>) -> Option<Id<P>> {
    match t.try_insert(P { x: 1.0 }) {
        Ok(id) => Some(id),
        Err(_) => None,
    }
}
"#,
    )
    .expect("write with_ids.slime");
    let id_audit = run_slime(&["upgrade-diff", with_ids.to_str().expect("utf8 path"), "--json"]);
    assert!(id_audit.status.success(), "{id_audit:?}");
    py_assert(
        &String::from_utf8(id_audit.stdout).expect("utf8"),
        r#"
import json, sys
d = json.load(sys.stdin.buffer)
kinds = {f["kind"] for f in d["findings"]}
assert "columns-candidate" not in kinds, kinds
"#,
    );

    // 3. Legacy `::` syntax fails compatibility with exit 3 and reports E0008.
    let legacy = ws.join("legacy.slime");
    fs::write(&legacy, "pub fn bad() -> Option<i32> { Option::None }\n").expect("write legacy");
    let leg_audit = run_slime(&["upgrade-diff", legacy.to_str().expect("utf8 path"), "--json"]);
    assert_eq!(leg_audit.status.code(), Some(3), "{leg_audit:?}");
    py_assert(
        &String::from_utf8(leg_audit.stdout).expect("utf8"),
        r#"
import json, sys
d = json.load(sys.stdin.buffer)
assert d["compatible"] is False
assert any(diag["code"] == "E0008" for diag in d["diagnostics"])
assert any(f["kind"] == "legacy-syntax" for f in d["findings"])
"#,
    );

    // 4. Real workspace example packages are compatible.
    let dsp_audit = run_slime(&[
        "upgrade-diff",
        repo_root().join("examples/dsp_cartridge").to_str().expect("utf8 path"),
        "--json",
    ]);
    assert!(dsp_audit.status.success(), "{dsp_audit:?}");

    let _ = fs::remove_dir_all(&ws);
}
