//! B05 integration tests covering byte-level ownership reconciliation, Wasm
//! Component Model parsing and adversarial rejection, HTML/sidecar/manifest
//! accounting, provider/generic/unused-asset isolation trials, PR cause diffs,
//! and `tools/size_attribution.py`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use slime_lsp::json::{parse_json, JsonValue};

const CORE_WASM_HEADER: [u8; 8] = [0x00, b'a', b's', b'm', 0x01, 0x00, 0x00, 0x00];
const COMP_WASM_HEADER: [u8; 8] = [0x00, b'a', b's', b'm', 0x0d, 0x00, 0x01, 0x00];

const BYTE_CLASSES: [&str; 11] = [
    "application",
    "private_dependency",
    "release_runtime",
    "host_glue",
    "dynamic_library",
    "shader",
    "font",
    "asset",
    "debug_payload",
    "container_overhead",
    "unassigned",
];

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slime_b05_{label}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn encode_leb_u32(mut v: u32, out: &mut Vec<u8>) {
    loop {
        let mut byte = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if v == 0 {
            break;
        }
    }
}

fn push_section(out: &mut Vec<u8>, id: u8, payload: &[u8]) {
    out.push(id);
    encode_leb_u32(payload.len() as u32, out);
    out.extend_from_slice(payload);
}

fn core_wasm_with_export(name: &str, extra_custom: Option<(&str, &[u8])>) -> Vec<u8> {
    let mut m = CORE_WASM_HEADER.to_vec();
    push_section(&mut m, 1, &[1, 0x60, 0, 0]);
    push_section(&mut m, 3, &[1, 0]);
    let mut exp = Vec::new();
    encode_leb_u32(1, &mut exp);
    encode_leb_u32(name.len() as u32, &mut exp);
    exp.extend_from_slice(name.as_bytes());
    exp.extend_from_slice(&[0, 0]);
    push_section(&mut m, 7, &exp);
    push_section(&mut m, 10, &[1, 2, 0, 0x0b]);
    if let Some((cname, data)) = extra_custom {
        let mut custom = Vec::new();
        encode_leb_u32(cname.len() as u32, &mut custom);
        custom.extend_from_slice(cname.as_bytes());
        custom.extend_from_slice(data);
        push_section(&mut m, 0, &custom);
    }
    m
}

fn build_nested_component(depth: usize) -> Vec<u8> {
    let mut inner = COMP_WASM_HEADER.to_vec();
    push_section(&mut inner, 1, &core_wasm_with_export("leaf", None));
    for _ in 0..depth {
        let mut outer = COMP_WASM_HEADER.to_vec();
        push_section(&mut outer, 4, &inner);
        inner = outer;
    }
    inner
}

fn get_obj<'a>(val: &'a JsonValue, key: &str) -> &'a JsonValue {
    match val {
        JsonValue::Object(m) => m.get(key).unwrap_or_else(|| panic!("missing key `{key}`")),
        _ => panic!("expected JSON object for key `{key}`"),
    }
}

fn get_u64(val: &JsonValue, key: &str) -> u64 {
    match get_obj(val, key) {
        JsonValue::Number(n) => *n as u64,
        other => panic!("expected number for `{key}`, got {other:?}"),
    }
}

fn get_i64(val: &JsonValue, key: &str) -> i64 {
    match get_obj(val, key) {
        JsonValue::Number(n) => *n as i64,
        other => panic!("expected number for `{key}`, got {other:?}"),
    }
}

fn assert_reconciled(report: &JsonValue) {
    let primary = get_u64(report, "primary_raw_bytes");
    let sidecar = get_u64(report, "shipped_sidecar_bytes");
    let shipped = get_u64(report, "shipped_total_bytes");
    assert_eq!(shipped, primary + sidecar, "shipped_total != primary + sidecar");
    let totals = get_obj(report, "class_totals");
    let sum: u64 = BYTE_CLASSES.iter().map(|c| get_u64(totals, c)).sum();
    assert_eq!(sum, shipped, "class_totals sum {sum} != shipped_total {shipped}");
}

fn run_attr_json(path: &Path, extra: &[&str]) -> JsonValue {
    let out = Command::new(slime_bin())
        .args(["size"])
        .arg(path)
        .args(["--attribution", "--json"])
        .args(extra)
        .output()
        .expect("run slime size --attribution");
    assert!(
        out.status.success(),
        "attribution failed for {}: stderr={}",
        path.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).expect("utf8 stdout");
    let json = parse_json(&text).expect("valid attribution json");
    assert_reconciled(&json);
    json
}

#[test]
fn valid_wasm_component_reconciles_and_rejects_malformed_components() {
    let dir = temp_dir("component");
    let mut comp = COMP_WASM_HEADER.to_vec();
    push_section(
        &mut comp,
        1,
        &core_wasm_with_export("entry", Some((".debug_info", b"dbg123"))),
    );
    let mut child = COMP_WASM_HEADER.to_vec();
    push_section(&mut child, 8, &[1, 0, 0]);
    push_section(&mut comp, 4, &child);
    let mut custom_asset = Vec::new();
    encode_leb_u32(5, &mut custom_asset);
    custom_asset.extend_from_slice(b"asset");
    custom_asset.extend_from_slice(b"hello!");
    push_section(&mut comp, 0, &custom_asset);

    let comp_path = dir.join("sample.component.wasm");
    fs::write(&comp_path, &comp).expect("write valid component");
    let report = run_attr_json(&comp_path, &["--target", "component", "--opt", "size"]);
    assert_eq!(get_obj(&report, "format"), &JsonValue::String("wasm_component".into()));
    assert_eq!(get_u64(&report, "primary_raw_bytes"), comp.len() as u64);
    assert_eq!(get_u64(&report, "component_core_modules"), 1);
    assert_eq!(get_u64(&report, "component_nested"), 1);
    let totals = get_obj(&report, "class_totals");
    assert!(get_u64(totals, "debug_payload") >= 6);
    assert!(get_u64(totals, "host_glue") >= 3);
    assert!(get_u64(totals, "asset") >= 6);

    // Malformed / forged component inputs must all fail loudly.
    let mut bad_cases: Vec<(&str, Vec<u8>)> = vec![
        ("bad_version", b"\0asm\x09\x00\x01\x00".to_vec()),
        ("truncated_hdr", b"\0asm\x0d".to_vec()),
        ("unknown_section_13", {
            let mut b = COMP_WASM_HEADER.to_vec();
            push_section(&mut b, 13, &[0]);
            b
        }),
        ("overflow_section", {
            let mut b = COMP_WASM_HEADER.to_vec();
            b.extend_from_slice(&[8, 50, 1, 2]);
            b
        }),
        ("bad_leb128", {
            let mut b = COMP_WASM_HEADER.to_vec();
            b.extend_from_slice(&[8, 0xff, 0xff, 0xff, 0xff, 0xff]);
            b
        }),
        ("bad_utf8_custom", {
            let mut b = COMP_WASM_HEADER.to_vec();
            push_section(&mut b, 0, &[2, 0xff, 0xfe]);
            b
        }),
        ("corrupt_core_module", {
            let mut b = COMP_WASM_HEADER.to_vec();
            push_section(&mut b, 1, b"\0asm\x01\x00\x00\x00\x0a\x20\x01");
            b
        }),
        ("nesting_depth_bomb", build_nested_component(20)),
    ];
    for (name, payload) in bad_cases.drain(..) {
        let p = dir.join(format!("{name}.wasm"));
        fs::write(&p, payload).expect("write malformed");
        let out = Command::new(slime_bin())
            .args(["size"])
            .arg(&p)
            .args(["--attribution", "--json"])
            .output()
            .expect("run malformed attribution");
        assert!(!out.status.success(), "malformed component `{name}` unexpectedly succeeded");
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn html_bundle_sidecars_and_first_run_manifest_reconcile() {
    let dir = temp_dir("bundle");
    let bundle_dir = dir.join("dist");
    fs::create_dir_all(&bundle_dir).expect("mkdir dist");

    let core = core_wasm_with_export("step", None);
    let b64 = encode_base64(&core);
    let html = format!(
        "<!doctype html><html><head><style>@font-face{{src:url(data:font/woff2;base64,AAAA)}}</style></head>\n\
         <script>\n\
         const SLIME_WGSL = \"@compute fn main() {{}}\";\n\
         const SLIME_MANIFEST = {{\"v\":1}};\n\
         const wasm = \"data:application/wasm;base64,{b64}\";\n\
         </script></html>\n"
    );
    let html_path = bundle_dir.join("app.html");
    fs::write(&html_path, html.as_bytes()).expect("write html");
    fs::write(bundle_dir.join("extra.wgsl"), b"fn shade() {}").expect("write wgsl");
    fs::write(bundle_dir.join("ui.woff2"), b"WOFF2DATA").expect("write font");
    fs::write(bundle_dir.join("libhelper.so"), b"ELFSODATA").expect("write so");
    fs::write(bundle_dir.join("app.wasm.map"), b"{}").expect("write debug map");
    fs::write(bundle_dir.join("app.ll"), b"; llvm ir").expect("write build-only ll");

    let manifest = dir.join("manifest.json");
    fs::write(
        &manifest,
        r#"{"first_run_downloads":[{"name":"model.bin","bytes":4096,"source":"cdn"}]}"#,
    )
    .expect("write manifest");

    let report = run_attr_json(
        &html_path,
        &[
            "--bundle-dir",
            bundle_dir.to_str().expect("utf8"),
            "--manifest",
            manifest.to_str().expect("utf8"),
            "--opt",
            "speed",
        ],
    );
    assert_eq!(get_obj(&report, "format"), &JsonValue::String("html_bundle".into()));
    assert_eq!(get_u64(&report, "first_run_download_bytes"), 4096);
    assert_eq!(get_u64(&report, "debug_sidecar_bytes"), 2);
    assert_eq!(get_u64(&report, "build_only_bytes"), 9);
    let totals = get_obj(&report, "class_totals");
    assert!(get_u64(totals, "shader") >= 22 + 13);
    assert!(get_u64(totals, "font") >= 9);
    assert!(get_u64(totals, "dynamic_library") >= 9);
    assert!(get_u64(totals, "host_glue") > 0);

    // Invalid manifest entries fail loudly.
    let bad_manifest = dir.join("bad_manifest.json");
    fs::write(
        &bad_manifest,
        r#"{"first_run_downloads":[{"name":"bad","bytes":-5,"source":"cdn"}]}"#,
    )
    .expect("write bad manifest");
    let bad_out = Command::new(slime_bin())
        .args(["size"])
        .arg(&html_path)
        .args(["--attribution", "--manifest"])
        .arg(&bad_manifest)
        .output()
        .expect("run bad manifest");
    assert!(!bad_out.status.success(), "negative download bytes must fail");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn isolation_trials_cause_diff_and_python_tool_agree() {
    let root = repo_root();
    let dir = temp_dir("trials");
    let lens = root.join("packages/lens_core");
    let blob = "Z".repeat(65_536);

    let make = |name: &str, code: &str, dep: bool| -> (PathBuf, PathBuf) {
        let pkg = dir.join(name);
        let out = dir.join(format!("out_{name}"));
        fs::create_dir_all(pkg.join("src")).expect("mkdir src");
        let dep_toml = if dep {
            format!("[dependencies]\nlens_core = {{ path = \"{}\" }}\n", lens.display())
        } else {
            String::new()
        };
        fs::write(
            pkg.join("slime.toml"),
            format!("[package]\nname = \"iso\"\nversion = \"0.1.0\"\nedition = \"2026\"\n[lib]\npath = \"src/lib.slime\"\n{dep_toml}"),
        )
        .expect("write slime.toml");
        fs::write(pkg.join("src/lib.slime"), code).expect("write lib.slime");
        let build = Command::new(slime_bin())
            .args(["build"])
            .arg(&pkg)
            .args(["--release", "--opt", "size", "--lib", "--target", "web", "--out"])
            .arg(&out)
            .args(["--json"])
            .output()
            .expect("build trial");
        assert!(
            build.status.success(),
            "trial `{name}` failed:\n{}",
            String::from_utf8_lossy(&build.stderr)
        );
        (pkg, out.join("iso.wasm"))
    };

    let (min_pkg, min_wasm) = make(
        "min",
        "@export\npub fn run(x: u32) -> u32 { x }\npub fn main() -> i32 { run(7u32).to_i32() }\n",
        false,
    );
    let (_, unused_wasm) = make(
        "unused",
        &format!(
            "fn unused_asset() -> str {{ \"{blob}\" }}\n\
             fn unused_clock() -> u64 uses {{ Clock }} {{ Clock.now_ns() }}\n\
             @export\npub fn run(x: u32) -> u32 {{ x }}\npub fn main() -> i32 {{ run(7u32).to_i32() }}\n"
        ),
        true,
    );
    let (prov_pkg, prov_wasm) = make(
        "prov",
        "use lens_core.{component_id_u32}\n\
         @export\npub fn run(x: u32) -> u32 { component_id_u32([x]) }\n\
         pub fn main() -> i32 { (run(7u32) & 127u32).to_i32() }\n",
        true,
    );
    let (gen_pkg, gen_wasm) = make(
        "gen",
        "fn mix<T>(x: u32, y: u32) -> u32 { (x ^ y).wrapping_mul(16777619u32) }\n\
         @export\npub fn run(x: u32) -> u32 { mix.<i32>(x, 11u32) + mix.<u64>(x, 11u32) + mix.<bool>(x, 11u32) }\n\
         pub fn main() -> i32 { (run(7u32) & 127u32).to_i32() }\n",
        false,
    );

    assert_eq!(
        fs::read(&min_wasm).expect("read min"),
        fs::read(&unused_wasm).expect("read unused"),
        "unused 64 KiB asset and unused provider must add zero bytes"
    );

    let min_attr = run_attr_json(&min_wasm, &["--source", min_pkg.to_str().expect("utf8")]);
    let prov_attr = run_attr_json(&prov_wasm, &["--source", prov_pkg.to_str().expect("utf8")]);
    let gen_attr = run_attr_json(&gen_wasm, &["--source", gen_pkg.to_str().expect("utf8")]);
    assert!(get_u64(&prov_attr, "primary_raw_bytes") > get_u64(&min_attr, "primary_raw_bytes"));
    assert!(get_u64(&gen_attr, "primary_raw_bytes") > get_u64(&min_attr, "primary_raw_bytes"));

    // Verify PR cause diff JSON, Markdown, and strict max-growth-bytes gate.
    let diff_ok = Command::new(slime_bin())
        .args(["size"])
        .arg(&unused_wasm)
        .args(["--diff-causes"])
        .arg(&min_wasm)
        .args(["--max-growth-bytes", "0", "--json"])
        .output()
        .expect("diff-causes ok");
    assert!(diff_ok.status.success(), "zero-delta diff should pass cap 0");
    let diff_json = parse_json(&String::from_utf8(diff_ok.stdout).expect("utf8")).expect("json");
    assert_eq!(get_i64(&diff_json, "shipped_delta_bytes"), 0);

    let diff_fail = Command::new(slime_bin())
        .args(["size"])
        .arg(&prov_wasm)
        .args(["--diff-causes"])
        .arg(&min_wasm)
        .args(["--max-growth-bytes", "0", "--markdown"])
        .output()
        .expect("diff-causes fail");
    assert_eq!(diff_fail.status.code(), Some(1), "provider growth must breach 0-byte cap");
    let md = String::from_utf8(diff_fail.stdout).expect("utf8");
    assert!(md.contains("## Binary Size Diff by Cause"));
    assert!(md.contains("### Budget Breaches"));

    // Unbalanced forged JSON passed to --diff-causes must be rejected.
    let forged = dir.join("forged.json");
    fs::write(
        &forged,
        r#"{"schema_version":1,"primary_raw_bytes":100,"shipped_total_bytes":100,"class_totals":{"application":50}}"#,
    )
    .expect("write forged");
    let forged_res = Command::new(slime_bin())
        .args(["size"])
        .arg(&min_wasm)
        .args(["--diff-causes"])
        .arg(&forged)
        .output()
        .expect("forged diff");
    assert!(!forged_res.status.success(), "unbalanced attribution JSON must fail");

    // Python tool agrees with CLI JSON.
    let py_out = Command::new("python3")
        .current_dir(&root)
        .args(["tools/size_attribution.py", "attribute", "--slime", slime_bin()])
        .arg(&gen_wasm)
        .args(["--source"])
        .arg(&gen_pkg)
        .output()
        .expect("run python size_attribution.py");
    assert!(
        py_out.status.success(),
        "python tool failed:\n{}",
        String::from_utf8_lossy(&py_out.stderr)
    );
    let py_json = parse_json(&String::from_utf8(py_out.stdout).expect("utf8")).expect("py json");
    assert_reconciled(&py_json);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn hello_meets_a38_web_and_native_caps_and_reconciles() {
    let dir = temp_dir("hello_a38");
    let src = dir.join("hello.slime");
    fs::write(&src, "pub fn main() -> i32 { 0 }\n").expect("write hello");

    let web_out = dir.join("web");
    let wbuild = Command::new(slime_bin())
        .args(["build"])
        .arg(&src)
        .args(["--release", "--opt", "size", "--lib", "--target", "web", "--out"])
        .arg(&web_out)
        .output()
        .expect("build hello web");
    assert!(wbuild.status.success(), "hello web failed: {}", String::from_utf8_lossy(&wbuild.stderr));
    let wreport = run_attr_json(&web_out.join("hello.wasm"), &["--source", src.to_str().expect("utf8")]);
    assert!(
        get_u64(&wreport, "primary_raw_bytes") <= 181,
        "A38 hello web exceeded 181 B: {}",
        get_u64(&wreport, "primary_raw_bytes")
    );

    if cfg!(target_os = "linux") {
        let nat_out = dir.join("native");
        let nbuild = Command::new(slime_bin())
            .args(["build"])
            .arg(&src)
            .args(["--release", "--opt", "size", "--target", "native", "--out"])
            .arg(&nat_out)
            .output()
            .expect("build hello native");
        assert!(nbuild.status.success(), "hello native failed: {}", String::from_utf8_lossy(&nbuild.stderr));
        let nreport = run_attr_json(&nat_out.join("hello"), &["--source", src.to_str().expect("utf8")]);
        assert!(
            get_u64(&nreport, "primary_raw_bytes") <= 14_504,
            "A38 hello linux native exceeded 14,504 B: {}",
            get_u64(&nreport, "primary_raw_bytes")
        );
        assert!(
            matches!(get_obj(&nreport, "loader"), JsonValue::String(_)),
            "expected Linux ELF PT_INTERP dynamic loader path"
        );
        match get_obj(&nreport, "dynamic_libs") {
            JsonValue::Array(libs) => assert!(!libs.is_empty(), "expected DT_NEEDED entries"),
            other => panic!("expected dynamic_libs array, got {other:?}"),
        }
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn package_entry_file_source_resolves_for_attribution() {
    let root = repo_root();
    let dir = temp_dir("pkg_entry");
    let entry = root.join("apps/dispatch/server/dispatch.slime");
    let out_dir = dir.join("out");
    let build = Command::new(slime_bin())
        .args(["build"])
        .arg(&entry)
        .args(["--release", "--opt", "size", "--target", "native", "--out"])
        .arg(&out_dir)
        .output()
        .expect("build dispatch");
    if cfg!(target_os = "linux") {
        assert!(build.status.success(), "dispatch build failed: {}", String::from_utf8_lossy(&build.stderr));
        let report = run_attr_json(&out_dir.join("dispatch"), &["--source", entry.to_str().expect("utf8")]);
        assert!(get_u64(&report, "primary_raw_bytes") < 394_776, "dispatch regressed vs 0.0.10 baseline");
    }
    let _ = fs::remove_dir_all(&dir);
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut i = 0;
    while i < input.len() {
        let b0 = input[i];
        let b1 = if i + 1 < input.len() { input[i + 1] } else { 0 };
        let b2 = if i + 2 < input.len() { input[i + 2] } else { 0 };
        out.push(TABLE[(b0 >> 2) as usize] as char);
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        out.push(if i + 1 < input.len() {
            TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char
        } else {
            '='
        });
        out.push(if i + 2 < input.len() {
            TABLE[(b2 & 0x3f) as usize] as char
        } else {
            '='
        });
        i += 3;
    }
    out
}
