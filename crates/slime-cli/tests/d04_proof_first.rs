//! Proof-first baseline controls and failing gap tests for D04
//! (Text done right in every language).
//!
//! Run before fixes:
//! - `control_existing_utf8_basic_graphemes_pass` passes on base `d6a732fe`.
//! - `proof_utf8_uax29_unicode17_gaps` fails on base `d6a732fe` (missing GB9c
//!   Indic conjunct breaks, `U+2701` misclassified as Extended_Pictographic,
//!   and missing UCD `Extend` ranges such as `U+0711`).
//! - `proof_std_text_package_exists` fails on base `d6a732fe` (no `std/text/`).

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::SystemTime;

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let nonce = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .expect("unix time")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "slime-d04-proof-{label}-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn write(&self, rel: &str, content: &str) -> PathBuf {
        let path = self.0.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(&path, content).expect("write file");
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
}

fn run_slime_vm(src: &str, label: &str) -> std::process::Output {
    let tmp = TempDir::new(label);
    let pkg = tmp.0.join("proj");
    tmp.write(
        "proj/slime.toml",
        "[package]\nname = \"proj\"\nversion = \"0.1.0\"\nedition = \"0.4\"\n\n[[bin]]\nname = \"proj\"\npath = \"src/main.slime\"\n",
    );
    tmp.write("proj/src/main.slime", src);
    Command::new(env!("CARGO_BIN_EXE_slime"))
        .args(["run", "--no-record", "--backend", "vm"])
        .arg(&pkg)
        .output()
        .expect("run slime vm")
}

#[test]
fn control_existing_utf8_basic_graphemes_pass() {
    let src = r#"
use std.utf8.{text_metrics_slice}

pub fn main() -> i32 {
    let s = "e\u{0301}🇺🇸👨‍👩‍👧‍👦\r\n".as_bytes()
    let Ok(m) = text_metrics_slice(s, 0usize, s.len()) else { return 1 }
    if m.byte_len != 38usize { return 2 }
    if m.scalar_len != 13usize { return 3 }
    if m.grapheme_len != 4usize { return 4 }
    0
}
"#;
    let out = run_slime_vm(src, "control");
    assert!(
        out.status.success(),
        "control failed: status={:?}\nstdout={}\nstderr={}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

#[test]
fn proof_utf8_uax29_unicode17_gaps() {
    // Official Unicode 17.0.0 GraphemeBreakTest.txt & GraphemeBreakProperty.txt cases
    // that fail on base d6a732fe.
    let src = r#"
use std.utf8.{count_graphemes_slice}

pub fn main() -> i32 {
    // Line 771: ÷ 2701 × 200D ÷ 2701 ÷  (U+2701 is NOT Extended_Pictographic)
    let scissors = "\u{2701}\u{200d}\u{2701}".as_bytes()
    let Ok(c1) = count_graphemes_slice(scissors, 0usize, scissors.len()) else { return 1 }
    if c1 != 2usize { return 10 + c1.to_i32() }

    // Line 774: ÷ 0915 × 094D × 0924 ÷  (GB9c Devanagari KA + VIRAMA + TA)
    let dev = "\u{0915}\u{094d}\u{0924}".as_bytes()
    let Ok(c2) = count_graphemes_slice(dev, 0usize, dev.len()) else { return 2 }
    if c2 != 1usize { return 20 + c2.to_i32() }

    // Line 785: ÷ 1019 × 1039 × 1018 ÷ 102C × 1037 ÷  (GB9c Myanmar)
    let mya = "\u{1019}\u{1039}\u{1018}\u{102c}\u{1037}".as_bytes()
    let Ok(c3) = count_graphemes_slice(mya, 0usize, mya.len()) else { return 3 }
    if c3 != 2usize { return 30 + c3.to_i32() }

    // Line 788: ÷ 179F × 17D2 × 178F × 17D2 × 179A × 17B8 ÷  (GB9c Khmer)
    let khm = "\u{179f}\u{17d2}\u{178f}\u{17d2}\u{179a}\u{17b8}".as_bytes()
    let Ok(c4) = count_graphemes_slice(khm, 0usize, khm.len()) else { return 4 }
    if c4 != 1usize { return 40 + c4.to_i32() }

    // U+0711 SYRIAC LETTER SUPERSCRIPT ALAPH is GCB=Extend (missing on base)
    let syr = "a\u{0711}".as_bytes()
    let Ok(c5) = count_graphemes_slice(syr, 0usize, syr.len()) else { return 5 }
    if c5 != 1usize { return 50 + c5.to_i32() }

    0
}
"#;
    let out = run_slime_vm(src, "uax29-gaps");
    assert!(
        out.status.success(),
        "UAX #29 Unicode 17.0.0 gaps failed: status={:?}\nstdout={}\nstderr={}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

#[test]
fn proof_std_text_package_exists() {
    let manifest = repo_root().join("std").join("text").join("slime.toml");
    assert!(
        manifest.is_file(),
        "expected std/text package manifest at {}",
        manifest.display()
    );
    let lib = repo_root()
        .join("std")
        .join("text")
        .join("src")
        .join("lib.slime");
    assert!(
        lib.is_file(),
        "expected std/text library entry at {}",
        lib.display()
    );
}
