//! Independent adversarial tests for `helium-z02-blood` (`ebb8a5fd`)
//! verified against ground-truth Blood v0.0.27.

use std::path::PathBuf;
use std::process::Command;

use slime_port::blood;

fn slime_bin() -> PathBuf {
    if let Ok(path) = std::env::var("SLIME_BIN") {
        let p = PathBuf::from(path);
        if p.is_file() {
            return p;
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/slime")
}

fn port_and_test_vm(label: &str, source: &str) {
    let dir = std::env::temp_dir().join(format!(
        "slime_rev_blood20_{label}_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    let out_path = dir.join("main.slime");

    let ported = blood::translate(source, "main.blood", false)
        .unwrap_or_else(|e| panic!("{label}: blood::translate failed: {e}"));
    let diags: Vec<_> = ported
        .diagnostics
        .iter()
        .map(|d| format!("{}: {}", d.code, d.message))
        .collect();
    assert!(
        diags.is_empty(),
        "{label}: unexpected port diagnostics: {diags:?}\n---\n{}",
        ported.slime_source
    );
    std::fs::write(&out_path, &ported.slime_source).expect("write slime");

    let bin = slime_bin();
    assert!(bin.is_file(), "SLIME_BIN missing at {}", bin.display());
    let run = Command::new(&bin)
        .args([
            "test",
            "--backend",
            "vm",
            out_path.to_str().expect("utf8 path"),
        ])
        .output()
        .expect("run slime test");
    let stdout = String::from_utf8_lossy(&run.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&run.stderr).into_owned();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        run.status.success(),
        "{label}: slime test failed (status {:?})\nstderr:\n{stderr}\nstdout:\n{stdout}\nslime:\n{}",
        run.status.code(),
        ported.slime_source
    );
}

#[test]
fn derive_json_option_rejects_invalid_n_tokens() {
    // Blood v0.0.27: opt_null=NONE, opt_nope=ERR, opt_nul=ERR.
    // Note: `json.rs:540` discards `_blood_json_lex` with `let _ = ...`; today invalid `'n'`
    // tokens are still caught because `JsonSliceCursor` leaves `at` unadvanced before `,`/`}`.
    // Keep this guard in case cursor behavior changes.
    let src = r#"
namespace rev_opt;

@derive(std.Json, std.Eq)
struct OptBox {
    x: Option<i64>,
    tags: Vec<str>,
}

fn check_opt(raw: str) -> i64 {
    try {
        let v = std.json.decode<OptBox>(raw)?
        match v.x { .Some(n) => n, .None => -1i64 }
    } catch {
        std.json.Bad { .. } => -2i64,
    }
}

test "option decode rejects invalid n tokens" {
    assert check_opt("{\"x\":null,\"tags\":[]}") == -1i64
    assert check_opt("{\"x\":42,\"tags\":[]}") == 42i64
    assert check_opt("{\"x\":nope,\"tags\":[]}") == -2i64
    assert check_opt("{\"x\":nul,\"tags\":[]}") == -2i64
}
"#;
    port_and_test_vm("opt_invalid_n", src);
}

#[test]
fn bug_f64_hypot_inf_and_nan_matches_blood_v027() {
    // Blood v0.0.27 (and IEEE 754 / C99 / Rust): hypot(Inf, NaN) == Inf and hypot(NaN, Inf) == Inf.
    // `intrinsics.rs` checks `(m - m) != 0.0` and returns `ax + ay`, turning `Inf + NaN` into `NaN`.
    let src = r#"
namespace rev_hypot;

test "hypot handles inf and nan" {
    let inf = std.f64.from_bits(0x7ff0000000000000u64)
    let nan = std.f64.from_bits(0x7ff8000000000000u64)
    let h1 = std.f64.hypot(inf, nan)
    let h2 = std.f64.hypot(nan, inf)
    let h3 = std.f64.hypot(3.0e307f64, 4.0e307f64)
    assert h1 == inf
    assert h2 == inf
    assert h3 > 4.99e307f64 && h3 < 5.01e307f64
}
"#;
    port_and_test_vm("hypot_inf_nan", src);
}

#[test]
fn bug_compact_text_vec_eq_ignores_static_id_representation() {
    // Blood v0.0.27: eq_static_vs_heap_vec=TRUE.
    // With compact `_BloodText` (activated by `@budget` + a `str` field), a >23-byte literal
    // carries `static_id != 0` while an identical runtime string spills with `static_id == 0`.
    // `json.rs:554` derives `self.tags == rhs.tags` (structural equality), returning `false`.
    let src = r#"
namespace rev_eq_vec;

@derive(std.Json, std.Eq)
struct OptBox {
    label: str,
    x: Option<i64>,
    tags: Vec<str>,
}

@budget(max_heap_allocs: 64)
fn run_eq() -> bool {
    let a = OptBox { label: "ok", x: .None, tags: ["abcdefghijklmnopqrstuvwxyz123456"] }
    let b = std.bytes.Bytes.new()
    b.push_str("abcdefghijklmnopqrstuvwxyz123456")
    let c = OptBox { label: "ok", x: .None, tags: [b.into_str_lossy()] }
    a == c
}

test "compact text vec eq ignores static_id" {
    assert run_eq()
}
"#;
    port_and_test_vm("eq_static_vec", src);
}

#[test]
fn math_lerp_fract_and_json_pull_strictness_match_blood_v027() {
    let src = r#"
namespace rev_pull;

@derive(std.Json, std.Eq)
struct Payload {
    name: str,
    count: i64,
    flag: bool,
    score: f64,
}

fn pull_ok(raw: str, reject: bool) -> bool {
    let p = std.json.Pull.with_surrogates(
        raw.as_bytes(),
        if reject { .Reject } else { .Replace },
    )
    try {
        p.skip_value()?
        p.at_end()
    } catch {
        std.json.Bad { .. } => false,
    }
}

test "lerp fract pull and escaped derive_json key" {
    let inf = std.f64.from_bits(0x7ff0000000000000u64)
    assert std.f64.fract(-1.25f64) == -0.25f64
    let lr1 = std.f64.lerp(1.0f64, 1.0f64, inf)
    assert lr1 != lr1
    assert std.f64.lerp(1.0f64, 2.0f64, 1.0f64) == 2.0f64
    assert std.f64.lerp(1.0e308f64, -1.0e308f64, 1.0f64) == -1.0e308f64
    assert std.f64.lerp(1.0e308f64, 1.0e308f64, 0.5f64) == 1.0e308f64

    assert !pull_ok("[1,]", true)
    assert !pull_ok("01", true)
    assert pull_ok("-0", true)
    assert !pull_ok("\"\\uD800\"", true)
    assert pull_ok("\"\\uD800\"", false)
    assert pull_ok("\"\\uD83D\\uDE00\"", true)

    let decoded = try {
        let v = std.json.decode<Payload>("{\"na\\u006de\":\"ok\",\"count\":-9223372036854775808,\"flag\":true,\"score\":1.5}")?
        v.name == "ok" && v.count == -9223372036854775807i64 - 1i64 && v.flag && v.score == 1.5f64
    } catch {
        std.json.Bad { .. } => false,
    }
    assert decoded
}
"#;
    port_and_test_vm("math_pull_controls", src);
}
