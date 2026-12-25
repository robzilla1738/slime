//! Stripped Wasm has no private names. Recover only exact linker extents.
use slime_db::costs::{load_size_report, write_wasm_symbols};
use slime_llvm::{
    compile_wasm, driver::compile_wasm_with_symbols, CodegenOptions, OptLevel, Target, TrapMode,
};
use std::{
    fs,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

const IR: &str = r#"
target triple = "wasm32-unknown-unknown"

define internal i32 @helper(i32 %x) noinline {
    %a = add i32 %x, 7
    ret i32 %a
}
define internal i32 @CODE(i32 %x) noinline {
    %a = add i32 %x, 8
    ret i32 %a
}
define i32 @entry(i32 %x) {
    %a = call i32 @helper(i32 %x)
    %b = call i32 @CODE(i32 %a)
    ret i32 %b
}
"#;

fn fixture() -> std::path::PathBuf {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("slime-size-{}-{nonce}-{seq}", std::process::id()));
    fs::create_dir(&dir).expect("fixture directory");
    dir
}

#[test]
fn stripped_helpers_use_exact_body_offsets_and_matching_digests() {
    let dir = fixture();
    let bare = dir.join("bare.wasm");
    let wasm = dir.join("probe.wasm");
    let options = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::Unreachable,
        wasm_exports: vec!["entry".to_owned()],
        strip_wasm: true,
        ..Default::default()
    };
    let mut symbols = Vec::new();
    compile_wasm(IR, &bare, &options).expect("ordinary stripped link");
    compile_wasm_with_symbols(IR, &wasm, &options, false, Some(&mut symbols)).expect("map link");
    let bytes = fs::read(&wasm).expect("module bytes");
    assert_eq!(bytes, fs::read(&bare).expect("ordinary module"));
    let missing = load_size_report(&wasm).expect("unnamed functions");
    assert_eq!(
        missing
            .functions
            .iter()
            .filter(|f| f.name.starts_with("func["))
            .count(),
        2
    );
    let map = write_wasm_symbols(
        &wasm,
        symbols.iter().map(|s| (s.offset, s.bytes, s.name.as_str())),
    )
    .expect("write map");
    let named = load_size_report(&wasm).expect("valid sidecar");
    assert_eq!(named.code_bytes, missing.code_bytes);
    assert_eq!(named.gzip_bytes, missing.gzip_bytes);
    assert_eq!(named.raw_bytes, missing.raw_bytes);
    let parsed = slime_interop::parse_wasm_size(&bytes).expect("parse module");
    let section = parsed.sections.iter().find(|s| s.id == 10).expect("CODE");
    for (name, constant) in [("helper", 7), ("CODE", 8)] {
        let i = named
            .functions
            .iter()
            .position(|f| f.name == name)
            .expect("named helper");
        let body = &parsed.functions[i];
        let start = section.payload_offset + body.code_offset;
        assert!(bytes[start..start + body.total_bytes]
            .windows(2)
            .any(|pair| pair == [0x41, constant]));
    }
    let original = fs::read_to_string(&map).expect("symbol map");
    fs::write(&map, original.replace("helper", "forged")).expect("tamper with map");
    let bad = Command::new(env!("CARGO_BIN_EXE_slime"))
        .arg("size")
        .arg(&wasm)
        .output()
        .expect("size");
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("checksum mismatch"));

    write_wasm_symbols(&wasm, [(0, 1, "forged")].into_iter()).expect("well-hashed invalid extent");
    assert!(load_size_report(&wasm)
        .expect_err("count prefix cannot be a body")
        .contains("offset"));
    fs::write(map, original).expect("restore map");
    let mut changed = bytes;
    changed.extend_from_slice(&[0, 2, 1, b'x']);
    fs::write(&wasm, changed).expect("valid different module");
    assert!(load_size_report(&wasm)
        .expect_err("stale module")
        .contains("digest mismatch"));
}

#[test]
fn cli_explains_a_stripped_helper_only_with_its_build_sidecar() {
    let dir = fixture();
    let source = dir.join("demo.slime");
    let module = dir.join("demo.wasm");
    fs::write(
        &source,
        r#"
fn helper(n: u32) -> u32 {
    if n < 2u32 { n } else { helper(n - 1u32).wrapping_add(helper(n - 2u32)) }
}
@export
pub fn score(n: u32) -> u32 { helper(n) }
"#,
    )
    .expect("fixture");
    let build = Command::new(env!("CARGO_BIN_EXE_slime"))
        .arg("build")
        .arg(&source)
        .args(["--target", "web", "--lib", "--release", "--json", "--out"])
        .arg(&dir)
        .output()
        .expect("build");
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    assert!(String::from_utf8_lossy(&build.stdout).contains("demo.wasm.sym"));
    let bare = dir.join("standalone.wasm");
    fs::copy(&module, &bare).expect("copy module without map");
    let explain = |path: &std::path::Path| {
        let output = Command::new(env!("CARGO_BIN_EXE_slime"))
            .arg("size")
            .arg(path)
            .args(["--why", "--json", "--source"])
            .arg(&source)
            .output()
            .expect("explain");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        slime_lsp::json::parse_json(&String::from_utf8(output.stdout).expect("UTF8")).expect("JSON")
    };
    let with = explain(&module);
    let without = explain(&bare);
    let size = |r: &slime_lsp::json::JsonValue| {
        r.get("unassigned_bytes")
            .and_then(|v| v.as_usize())
            .expect("unassigned")
    };
    let helper = load_size_report(&module)
        .expect("size")
        .functions
        .into_iter()
        .find(|f| f.name == "helper")
        .expect("helper");
    assert_eq!(size(&without) - size(&with), helper.bytes as usize);
    assert!(with
        .to_json_string()
        .contains(r#""first_path":["score","helper"]"#));
    assert!(!without.to_json_string().contains(r#""subject":"helper""#));
}
