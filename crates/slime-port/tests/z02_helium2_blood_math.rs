//! TDD tests for Phase 1 (`math` sub-package: enum/Option layout sizing, const struct tables,
//! byte writers, `&&` + `is` binding in `if` expressions, `Ord` unit enums, `std.text` /
//! `std.bytes` / `std.BTreeMap`, `Option<str>.cloned()`, `?? fail` on `Option`, `color` helpers).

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
        "slime_h2_blood_math_{label}_{}",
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
        .args(["test", "--backend", "vm", out_path.to_str().expect("utf8 path")])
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
fn enum_and_option_size_of_match_blood_v027() {
    let src = r#"
namespace h2_layout;

pub enum Unit4 { A, B, C, D }
pub struct Pair { a: Unit4, b: bool }
pub struct ErrLike { kind: Unit4, offset: u64 }
pub enum Tagged {
    X { a: u32, b: u32, c: u32, d: u32, e: u16 },
    Y { a: u32, b: u32, c: u32, d: u32, e: u32 },
}
pub struct WithOpt { a: Option<u32>, b: u8 }
pub enum WithOptEnum {
    Empty,
    S { a: u32, b: Option<u32>, c: Option<u32>, d: Unit4 },
    M { k: Unit4, r: u32, c: u32, x: u32, y: u32, t: Option<u32> },
}

test "layout sizes match blood v0.0.27" {
    assert std.mem.size_of<Unit4>() == 1
    assert std.mem.size_of<Pair>() == 2
    assert std.mem.size_of<ErrLike>() == 16
    assert std.mem.size_of<Tagged>() == 24
    assert std.mem.size_of<Option<bool>>() == 1
    assert std.mem.size_of<Option<u8>>() == 2
    assert std.mem.size_of<Option<u32>>() == 8
    assert std.mem.size_of<Option<u64>>() == 16
    assert std.mem.size_of<WithOpt>() == 12
    assert std.mem.size_of<WithOptEnum>() == 32
}
"#;
    port_and_test_vm("enum_layout", src);
}

#[test]
fn const_struct_tables_put_be_and_if_and_is_binding() {
    let src = r#"
namespace h2_math_helpers;

@derive(Copy, Eq, Ord)
pub enum Tier { Low, Mid, High }

pub struct Named<T> { name: str, val: T }

const TABLE: [Named<Tier>; 2] = [
    Named { name: "a", val: .Low },
    Named { name: "b", val: .High },
]

fn lookup_tier(b: u8) -> Option<u32> {
    if b == 1 { .Some(42u32) } else { .None }
}

test "const table, put_u16_be/put_u32_be, ord enum, and if-and-is" {
    assert TABLE[0].val == .Low
    assert TABLE[1].val == .High
    assert Tier.High >= Tier.Mid
    assert Tier.Low < Tier.High
    assert !(Tier.Low >= Tier.Mid)

    let v = if true && (lookup_tier(1) is .Some(n)) { n } else { 0u32 }
    assert v == 42u32
    let w = if false && (lookup_tier(1) is .Some(n)) { n } else { 7u32 }
    assert w == 7u32

    let buf: Vec<u8> = [0u8, 0u8, 0u8, 0u8, 0u8, 0u8]
    buf.put_u32_be(0, 0xDEADBEEF)
    buf.put_u16_be(4, 0x1234)
    assert buf[0] == 0xDE && buf[1] == 0xAD && buf[2] == 0xBE && buf[3] == 0xEF
    assert buf[4] == 0x12 && buf[5] == 0x34

    let extra: Vec<u8> = [9u8, 8u8]
    buf.append_move(extra)
    assert buf.len() == 8 && buf[6] == 9u8 && buf[7] == 8u8
}
"#;
    port_and_test_vm("tables_put_be_ord_is", src);
}

#[test]
fn text_bytes_option_fallback_btree_and_color() {
    let src = r##"
namespace h2_text_color;

struct Bad { kind: u8 }

fn slice_view(s: str, lo: u64, hi: u64) -> str fails { Bad } {
    std.text.get_view(s, lo, hi) ?? fail Bad { kind: 1 }
}

test "text helpers, option fallback, btreemap, and color parsing" {
    let out = std.text.with_capacity(8)
    std.text.push(mut out, "hi")
    std.text.push_byte(mut out, '!')
    std.text.push_scalar(mut out, 0x03B1)
    assert out == "hi!α"
    assert std.text.scalar_len(0xE2) == 3

    let got = try { slice_view("abcdef", 1, 4)? } catch { Bad { .. } => "" }
    assert got == "bcd"
    let bad = try { slice_view("ab", 1, 9)? } catch { Bad { .. } => "ERR" }
    assert bad == "ERR"

    let m: std.BTreeMap<str, u32> = std.BTreeMap.new()
    m.insert("b", 2)
    m.insert("a", 1)
    assert m.len() == 2
    assert m.get("a") is .Some(v) && v == 1

    assert std.bytes.trim_ascii("  red \t\n") == "red"
    assert color.parse_hex("#f0a") == .Some(0xFF00AAFFu32)
    assert color.parse_hex("#11223344") == .Some(0x11223344u32)
    assert color.lookup_named("CornflowerBlue") == .Some(0x6495EDFFu32)
    assert color.parse_rgb("rgb(255, 0, 128)") == .Some(0xFF0080FFu32)
    assert color.lookup_named("notacolor") == .None
}
"##;
    port_and_test_vm("text_color", src);
}
