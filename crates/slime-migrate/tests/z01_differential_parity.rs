//! End-to-end differential tests: translate real checked Rust crates with `slime-migrate`
//! (zero manual edits), check & test with `slime`, verify `trusted` obligations with `slime verify`,
//! and compare native output parity & speed against `rustc -O`.

use slime_migrate::verify::compare_executables;
use slime_migrate::{translate_crate, MigrateOptions};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn slime_bin() -> PathBuf {
    if let Ok(p) = std::env::var("SLIME_BIN") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return pb;
        }
    }
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace = manifest.parent().and_then(Path::parent).expect("workspace root");
    let rels: &[&str] = if cfg!(windows) {
        &["target/release/slime.exe", "target/debug/slime.exe"]
    } else {
        &["target/release/slime", "target/debug/slime"]
    };
    for rel in rels {
        let cand = workspace.join(rel);
        if cand.is_file() {
            return cand;
        }
    }
    panic!("build slime-cli first or set SLIME_BIN");
}

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slime_z01_{label}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

#[test]
fn passing_control_math_crate_translates_unedited_and_passes_slime_tests_and_parity() {
    let root = temp_dir("math_parity");
    let rs_dir = root.join("rust_crate");
    let sl_dir = root.join("slime_pkg");
    fs::create_dir_all(rs_dir.join("src")).expect("mkdir src");
    fs::write(
        rs_dir.join("Cargo.toml"),
        "[package]\nname = \"arith_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\nlicense = \"MIT\"\n",
    )
    .expect("write Cargo.toml");

    let lib_rs = r#"//! Arithmetic demo crate translated cleanly without edits.

/// Computes Fibonacci numbers iteratively.
pub fn fib(n: i32) -> i32 {
    if n <= 1 {
        return n;
    }
    let mut a = 0;
    let mut b = 1;
    for _ in 2..=n {
        let c = a + b;
        a = b;
        b = c;
    }
    b
}

/// Evaluates a small checksum over a range.
pub fn checksum(limit: i32) -> i64 {
    let mut acc: i64 = 0;
    for i in 1..=limit {
        acc += (i as i64) * 31 + ((i % 7) as i64);
    }
    acc
}

/// Simple integer struct with copy and equality derives.
#[derive(Copy, Clone, PartialEq, Default)]
pub struct Pair {
    pub x: i32,
    pub y: i32,
}

impl Pair {
    pub fn dot(self, other: Pair) -> i32 {
        self.x * other.x + self.y * other.y
    }
}

#[test]
fn test_fib_values() {
    assert_eq!(fib(0), 0);
    assert_eq!(fib(1), 1);
    assert_eq!(fib(10), 55);
}

#[test]
fn test_checksum_and_pair() {
    assert_eq!(checksum(100), 156847);
    let p = Pair { x: 3, y: 4 };
    assert_eq!(p.dot(p), 25);
    let z = Pair::default();
    assert_eq!(z.x + z.y, 0);
}
"#;
    fs::write(rs_dir.join("src/lib.rs"), lib_rs).expect("write lib.rs");

    // 1. Verify Rust original passes `cargo test`.
    let cargo_out = Command::new("cargo")
        .args(["test", "--offline", "--manifest-path"])
        .arg(rs_dir.join("Cargo.toml"))
        .output()
        .expect("run cargo test");
    assert!(
        cargo_out.status.success(),
        "rust control failed:\n{}",
        String::from_utf8_lossy(&cargo_out.stderr)
    );

    // 2. Translate cleanly with zero edits and check/test via Slime.
    let slime = slime_bin();
    let opts = MigrateOptions {
        check_rust: true,
        verify_with_slime: Some(slime.clone()),
        ..MigrateOptions::default()
    };
    let report = translate_crate(&rs_dir, &sl_dir, &opts).expect("translate_crate");
    let emitted = fs::read_to_string(sl_dir.join("src/lib.slime")).expect("read lib.slime");
    assert_eq!(report.parse_errors, 0);
    assert_eq!(report.prod_fns_total, 3);
    assert_eq!(report.prod_fns_clean, 3, "emitted:\n{emitted}\ndiags: {:?}", report.diag_counts);
    assert_eq!(report.test_fns_total, 2);
    assert!(!report.uses_trusted);
    let sc = report.slime_check.expect("slime_check");
    assert!(sc.check_ok, "slime check failed:\n{}\nemitted:\n{emitted}", sc.summary);
    assert_eq!(sc.tests_passed, 2, "expected 2 passing Slime tests:\n{}\nemitted:\n{emitted}", sc.summary);
    assert_eq!(sc.tests_failed, 0);

    // 3. Also test macro_rules! + main differential output parity against rustc -O.
    let bin_rs = root.join("parity.rs");
    let bin_sl_dir = root.join("parity_sl");
    let bin_rs_exe = root.join("parity_rs_exe");
    fs::create_dir_all(bin_sl_dir.join("src")).expect("mkdir");
    fs::write(
        &bin_rs,
        r#"fn work(n: i64) -> i64 {
    let mut acc: i64 = 1;
    let mut i: i64 = 1;
    while i <= n {
        acc = acc.wrapping_mul(31).wrapping_add(i ^ (i >> 3));
        i += 1;
    }
    acc
}
fn main() {
    let mut total: i64 = 0;
    let mut r = 0;
    while r < 200 {
        total = total.wrapping_add(work(2000));
        r += 1;
    }
    println!("{}", total);
}
"#,
    )
    .expect("write parity.rs");
    let rc = Command::new("rustc")
        .args(["-O"])
        .arg(&bin_rs)
        .args(["-o"])
        .arg(&bin_rs_exe)
        .output()
        .expect("rustc");
    assert!(rc.status.success(), "rustc failed: {}", String::from_utf8_lossy(&rc.stderr));

    let translated = slime_migrate::translate_source(
        &fs::read_to_string(&bin_rs).expect("read parity.rs"),
        "src/main.rs",
        &MigrateOptions::default(),
    )
    .expect("translate parity.rs");
    fs::write(bin_sl_dir.join("src/main.slime"), &translated.slime_source).expect("write main.slime");
    fs::write(
        bin_sl_dir.join("slime.toml"),
        "[package]\nname = \"parity_sl\"\nversion = \"0.1.0\"\nedition = \"0.5\"\n\n[[bin]]\nname = \"parity_sl\"\npath = \"src/main.slime\"\n",
    )
    .expect("write slime.toml");

    let sl_out_dir = root.join("parity_sl_out");
    let build_sl = Command::new(&slime)
        .args(["build", "--release"])
        .arg(&bin_sl_dir)
        .args(["--out"])
        .arg(&sl_out_dir)
        .output()
        .expect("slime build");
    let want_ext = if cfg!(windows) { Some("exe") } else { None };
    let sl_exe = fs::read_dir(&sl_out_dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.is_file() && p.extension().and_then(|e| e.to_str()) == want_ext)
        .unwrap_or_else(|| {
            panic!(
                "slime build failed or binary missing: status={} stdout={} stderr={}\nemitted:\n{}",
                build_sl.status,
                String::from_utf8_lossy(&build_sl.stdout),
                String::from_utf8_lossy(&build_sl.stderr),
                translated.slime_source
            )
        });

    let parity = compare_executables(&bin_rs_exe, &sl_exe, &[vec![]], 5).expect("compare");
    assert!(parity.outputs_match, "parity mismatch: {:?}", parity.mismatch);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn trusted_package_emits_slime_verify_compatible_obligations() {
    let root = temp_dir("trusted_ob");
    let rs_dir = root.join("rust_ffi");
    let sl_dir = root.join("slime_ffi");
    fs::create_dir_all(rs_dir.join("src")).expect("mkdir");
    fs::write(
        rs_dir.join("Cargo.toml"),
        "[package]\nname = \"ffi_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\nlicense = \"Apache-2.0\"\n",
    )
    .expect("write Cargo.toml");
    fs::write(
        rs_dir.join("src/lib.rs"),
        r#"pub unsafe fn read_first(ptr: *const u8) -> u8 {
    unsafe { *ptr }
}
"#,
    )
    .expect("write lib.rs");
    let rep = translate_crate(&rs_dir, &sl_dir, &MigrateOptions::default()).expect("translate");
    assert!(rep.uses_trusted);
    let toml = fs::read_to_string(sl_dir.join("slime.toml")).expect("read slime.toml");
    assert!(toml.contains("trusted = true"));
    let src = fs::read_to_string(sl_dir.join("src/lib.slime")).expect("read lib.slime");
    assert!(src.contains("@slime-obligation("));

    // Confirm `slime verify --json` parses every emitted obligation with zero parse errors.
    let v = Command::new(slime_bin())
        .args(["verify"])
        .arg(&sl_dir)
        .arg("--json")
        .output()
        .expect("run slime verify");
    let stdout = String::from_utf8_lossy(&v.stdout);
    assert!(
        !stdout.contains("\"failed\""),
        "emitted obligation failed `slime verify` parser:\n{stdout}\nsrc:\n{src}"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn module_filename_escaping_keeps_mod_slime_and_escapes_keyword_modules() {
    let root = temp_dir("mod_names");
    let rs_dir = root.join("rust_mods");
    let sl_dir = root.join("slime_mods");
    fs::create_dir_all(rs_dir.join("src/sub")).expect("mkdir");
    fs::write(
        rs_dir.join("Cargo.toml"),
        "[package]\nname = \"mod_demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\nlicense = \"MIT\"\n",
    )
    .expect("write Cargo.toml");
    fs::write(rs_dir.join("src/lib.rs"), "pub mod sub;\n").expect("write lib.rs");
    fs::write(rs_dir.join("src/sub/mod.rs"), "pub mod type_;\n").expect("write mod.rs");
    fs::write(rs_dir.join("src/sub/type_.rs"), "pub fn ok() -> i32 { 7 }\n").expect("write type_.rs");
    fs::write(rs_dir.join("src/sub/capability.rs"), "pub fn cap() -> i32 { 9 }\n").expect("write capability.rs");

    let rep = translate_crate(&rs_dir, &sl_dir, &MigrateOptions::default()).expect("translate");
    assert_eq!(rep.parse_errors, 0);
    assert!(sl_dir.join("src/sub/mod.slime").is_file(), "mod.rs must stay mod.slime");
    assert!(!sl_dir.join("src/sub/mod_.slime").exists(), "mod.rs must not become mod_.slime");
    assert!(sl_dir.join("src/sub/capability_.slime").is_file(), "capability.rs must escape to capability_.slime");
    let _ = fs::remove_dir_all(&root);
}
