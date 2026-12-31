//! Independent blind adversarial review tests for D04 (Unicode 17.0.0 text & linear regex).
//! Designed before inspecting D04's builder tests and expanded to lock in all Round 1 defects.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("unix time")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "slime-d04-rev-{label}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn write(&self, rel: &str, contents: &str) -> PathBuf {
        let path = self.0.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(&path, contents).expect("write file");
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
        .parent()
        .expect("crates dir")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

fn slime_cmd() -> Command {
    Command::new(env!("CARGO_BIN_EXE_slime"))
}

fn write_consumer_pkg(label: &str, main_slime: &str) -> TempDir {
    let dir = TempDir::new(label);
    let text_raw = repo_root()
        .join("std/text")
        .canonicalize()
        .expect("std/text path")
        .display()
        .to_string();
    let text_pkg = text_raw.strip_prefix(r"\\?\").unwrap_or(&text_raw).replace('\\', "/");
    let toml = format!(
        "[package]\nname = \"d04_rev_consumer\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[[bin]]\nname = \"d04_rev_consumer\"\npath = \"src/main.slime\"\n\n[dependencies]\ntext = {{ path = \"{text_pkg}\" }}\n"
    );
    dir.write("slime.toml", &toml);
    dir.write("src/main.slime", main_slime);
    dir
}

fn run_consumer_backend(dir: &TempDir, backend: &str) -> (bool, String, String) {
    let out = slime_cmd()
        .args(["run", "--no-record", "--backend", backend])
        .arg(&dir.0)
        .output()
        .expect("run slime consumer");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn d04_rev_utf8_maximal_subpart_and_uax29_adversarial() {
    let code = r#"
use std.utf8.{
    Utf8Policy, GraphemeSegmenter,
    gcb_class, GcbClass, is_ext_pictographic,
    text_metrics_slice, decode_utf8_slice,
}

fn count_replace_scalars(data: [u8]) -> (usize, usize) {
    let mut out = [0u32; 64]
    let Ok(n) = decode_utf8_slice(data, 0usize, data.len(), Utf8Policy.Replace, mut out) else {
        assert false
        return (0usize, 0usize)
    }
    let mut fffd = 0usize
    for i in 0usize..n {
        if out[i] == 0xfffdu32 { fffd += 1usize }
    }
    (n, fffd)
}

pub fn main() {
    // Unicode Standard Table 3-8: E1 80 E2 F0 91 92 F1 BF 41 -> 4 U+FFFD + 'A'
    let t38 = [0xe1u8, 0x80u8, 0xe2u8, 0xf0u8, 0x91u8, 0x92u8, 0xf1u8, 0xbfu8, 0x41u8]
    let (n38, f38) = count_replace_scalars(t38)
    assert n38 == 5usize && f38 == 4usize

    // Overlongs: C0 AF (2 FFFD), E0 80 BF (3 FFFD), F0 81 82 41 (3 FFFD + 'A')
    let ov = [0xc0u8, 0xafu8, 0xe0u8, 0x80u8, 0xbfu8, 0xf0u8, 0x81u8, 0x82u8, 0x41u8]
    let (nov, fov) = count_replace_scalars(ov)
    assert nov == 9usize && fov == 8usize

    // Surrogates: ED A0 80 ED B0 80 -> 6 U+FFFD
    let sur = [0xedu8, 0xa0u8, 0x80u8, 0xedu8, 0xb0u8, 0x80u8]
    let (nsur, fsur) = count_replace_scalars(sur)
    assert nsur == 6usize && fsur == 6usize

    // Above U+10FFFF: F4 90 80 80 -> 4 U+FFFD
    let hi = [0xf4u8, 0x90u8, 0x80u8, 0x80u8]
    let (nhi, fhi) = count_replace_scalars(hi)
    assert nhi == 4usize && fhi == 4usize

    // Non-ExtPict codepoints inside old coarse ranges must be false (Unicode 17.0.0 emoji-data.txt).
    assert !is_ext_pictographic(0x1f780u32)
    assert !is_ext_pictographic(0x2607u32)
    assert !is_ext_pictographic(0x2610u32)
    assert !is_ext_pictographic(0x2621u32)
    assert !is_ext_pictographic(0x2701u32)

    // GB9c Indic Conjunct Break: Devanagari ka + virama + ssa -> 1 grapheme cluster.
    let ksha = [0xe0u8, 0xa4u8, 0x95u8, 0xe0u8, 0xa5u8, 0x8du8, 0xe0u8, 0xa4u8, 0xb7u8]
    let Ok(m_ksha) = text_metrics_slice(ksha, 0usize, ksha.len()) else { assert false; return }
    assert m_ksha.scalar_len == 3usize && m_ksha.grapheme_len == 1usize

    // Non-linker Extend (nukta U+093C) between two consonants must break -> 2 clusters.
    let no_link = [0xe0u8, 0xa4u8, 0x95u8, 0xe0u8, 0xa4u8, 0xbcu8, 0xe0u8, 0xa4u8, 0xb7u8]
    let Ok(m_nl) = text_metrics_slice(no_link, 0usize, no_link.len()) else { assert false; return }
    assert m_nl.scalar_len == 3usize && m_nl.grapheme_len == 2usize

    // GB12/GB13: 5 RIs -> 2+2+1 = 3 clusters; RI + Extend + RI -> 2 clusters.
    let five_ri = [
        0xf0u8, 0x9fu8, 0x87u8, 0xbau8, 0xf0u8, 0x9fu8, 0x87u8, 0xb8u8,
        0xf0u8, 0x9fu8, 0x87u8, 0xafu8, 0xf0u8, 0x9fu8, 0x87u8, 0xb5u8,
        0xf0u8, 0x9fu8, 0x87u8, 0xa8u8,
    ]
    let Ok(m_ri) = text_metrics_slice(five_ri, 0usize, five_ri.len()) else { assert false; return }
    assert m_ri.grapheme_len == 3usize

    let ri_ext_ri = [
        0xf0u8, 0x9fu8, 0x87u8, 0xbau8,
        0xccu8, 0x81u8,
        0xf0u8, 0x9fu8, 0x87u8, 0xb8u8,
    ]
    let Ok(m_rer) = text_metrics_slice(ri_ext_ri, 0usize, ri_ext_ri.len()) else { assert false; return }
    assert m_rer.grapheme_len == 2usize

    // Kirat Rai vowel signs (Unicode 17.0.0) classify as GCB=V.
    assert gcb_class(0x16d63u32) == GcbClass.HangulV
    assert gcb_class(0x16d67u32) == GcbClass.HangulV
    assert gcb_class(0x16d6au32) == GcbClass.HangulV

    // Streaming split invariance across every byte boundary on Table 3-8 under Replace policy.
    for split in 0usize..(t38.len() + 1usize) {
        let mut seg = GraphemeSegmenter.new(Utf8Policy.Replace)
        let mut clusters = 0usize
        for i in 0usize..split {
            let mut ev = seg.feed_byte(t38[i])
            loop {
                match ev { .Cluster(_) => { clusters += 1usize }, _ => {} }
                if !seg.has_pending() { break }
                ev = seg.drain_pending()
            }
        }
        for i in split..t38.len() {
            let mut ev = seg.feed_byte(t38[i])
            loop {
                match ev { .Cluster(_) => { clusters += 1usize }, _ => {} }
                if !seg.has_pending() { break }
                ev = seg.drain_pending()
            }
        }
        loop {
            match seg.finish() { .Cluster(_) => { clusters += 1usize }, _ => break }
        }
        assert clusters == 5usize && seg.total_scalars == 5usize
    }
    print("OK")
}
"#;
    let dir = TempDir::new("utf8");
    dir.write(
        "slime.toml",
        "[package]\nname = \"utf8_adv\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[[bin]]\nname = \"utf8_adv\"\npath = \"src/main.slime\"\n",
    );
    dir.write("src/main.slime", code);
    for backend in ["vm", "jit", "native"] {
        let (ok, stdout, stderr) = run_consumer_backend(&dir, backend);
        assert!(ok, "backend {backend} failed:\nstdout={stdout}\nstderr={stderr}");
        assert_eq!(stdout.trim(), "OK");
    }
}

#[test]
fn d04_rev_case_norm_width_linebreak_pad_and_parity() {
    let code = r#"
use text.case.{
    CaseLocale, to_lowercase, to_lowercase_locale, to_uppercase, to_uppercase_locale,
    to_titlecase_locale, casefold, eq_ignore_case, eq_ignore_case_locale,
}
use text.norm.{nfd, nfc, nfkd, nfkc, is_nfc, is_nfd, is_nfkc, is_nfkd, compose_pair}
use text.width.{AmbiguousWidth, display_width, display_width_ambiguous, grapheme_width}
use text.linebreak.{line_breaks, wrap_lines, BreakKind}
use text.pad.{pad_left_width, pad_right_width, pad_center_width, truncate_width, truncate_width_ellipsis}

pub fn main() {
    // Case: German, Greek final sigma, Turkish, Lithuanian, Dutch, SMP scripts.
    assert to_uppercase("ß").as_str() == "SS"
    assert to_lowercase("ẞ").as_str() == "ß"
    assert eq_ignore_case("Straße", "STRASSE")
    assert eq_ignore_case("ẞ", "ss")
    assert to_lowercase("ΟΔΟΣ").as_str() == "οδος"
    assert to_lowercase("Σ").as_str() == "σ"
    assert to_lowercase("Σ.").as_str() == "σ."
    assert to_lowercase("Α\u{0301}Σ").as_str() == "α\u{0301}ς"
    assert to_lowercase("ΑΣ\u{00ad}").as_str() == "ας\u{00ad}"
    assert to_lowercase("ΑΣΑ").as_str() == "ασα"
    assert to_lowercase_locale("I", CaseLocale.Turkish).as_str() == "ı"
    assert to_uppercase_locale("i", CaseLocale.Turkish).as_str() == "İ"
    assert to_lowercase_locale("İ", CaseLocale.Turkish).as_str() == "i"
    assert to_lowercase("İ").as_str() == "i\u{0307}"
    assert to_lowercase_locale("I\u{0307}", CaseLocale.Turkish).as_str() == "i"
    assert eq_ignore_case_locale("I", "ı", CaseLocale.Turkish)
    assert !eq_ignore_case_locale("I", "i", CaseLocale.Turkish)
    assert to_lowercase_locale("Ì", CaseLocale.Lithuanian).as_str() == "i\u{0307}\u{0300}"
    assert to_lowercase_locale("I\u{0301}", CaseLocale.Lithuanian).as_str() == "i\u{0307}\u{0301}"
    assert to_titlecase_locale("ijsland", CaseLocale.Dutch).as_str() == "IJsland"
    assert to_uppercase("ﬁ").as_str() == "FI"
    assert to_lowercase("\u{10400}").as_str() == "\u{10428}" // Deseret
    assert to_uppercase("\u{1e922}").as_str() == "\u{1e900}" // Adlam
    assert casefold(casefold("Straße").as_str()).as_str() == casefold("Straße").as_str()

    // Normalization: canonical ordering (CCC: 0327=202, 031B=216, 0316=220, 0300/0302=230),
    // blocking, composition exclusions, Hangul, compat, SMP, and 256-mark run.
    assert nfd("a\u{0300}\u{0316}\u{0327}\u{031b}\u{0302}").as_str() == "a\u{0327}\u{031b}\u{0316}\u{0300}\u{0302}"
    assert nfc("a\u{0327}\u{0300}").as_str() == "à\u{0327}"
    assert nfc("a\u{0301}\u{0300}").as_str() == "á\u{0300}"
    assert nfc("a\u{0308}\u{0301}").as_str() == "ä\u{0301}"
    assert nfc("\u{2126}").as_str() == "\u{03a9}"
    assert nfc("\u{212b}").as_str() == "\u{00c5}"
    assert nfc("\u{0958}").as_str() == "\u{0915}\u{093c}"
    assert nfc("\u{1100}\u{1161}\u{11a8}").as_str() == "각"
    assert nfc("\u{1100}\u{1161}\u{0301}\u{11a8}").as_str() == "가\u{0301}\u{11a8}"
    assert compose_pair(0x1100u32, 0x11a8u32) == 0u32
    assert nfkc("ｶﾞ").as_str() == "ガ"
    assert nfkd("ｶﾞ").as_str() == "カ\u{3099}"
    assert nfc("\u{1d15e}").as_str() == "\u{1d157}\u{1d165}"
    assert nfc("\u{2f800}").as_str() == "\u{4e3d}"
    assert is_nfc("é") && !is_nfc("e\u{0301}")
    assert is_nfd("e\u{0301}") && !is_nfd("é")
    assert is_nfkc("fi") && !is_nfkc("ﬁ")
    assert is_nfkd("a") && !is_nfkd("²")

    let mut long_m = String.from("a")
    for _ in 0usize..128usize {
        long_m.push_str("\u{0301}\u{0316}")
    }
    let long_nfd = nfd(long_m.as_str())
    assert long_nfd.len() == 1usize + 256usize * 2usize

    // Width: combining, control, CJK, halfwidth, ambiguous, emoji/VS15/VS16/flags/ZWJ/keycap.
    assert display_width("é") == 1usize
    assert display_width("e\u{0301}") == 1usize
    assert display_width("中文") == 4usize
    assert display_width("ｶ") == 1usize
    assert display_width_ambiguous("±", AmbiguousWidth.Narrow) == 1usize
    assert display_width_ambiguous("±", AmbiguousWidth.Wide) == 2usize
    assert display_width("😀") == 2usize
    assert display_width("❤\u{fe0f}") == 2usize
    assert display_width("❤\u{fe0e}") == 1usize
    assert display_width("🇺🇸") == 2usize
    assert display_width("👨‍👩‍👧‍👦") == 2usize
    assert display_width("👍🏽") == 2usize
    assert display_width("1\u{fe0f}\u{20e3}") == 2usize
    assert display_width("\u{0000}\u{001b}\u{200b}\u{200d}\u{feff}\u{00ad}") == 0usize
    assert grapheme_width("👨‍👩‍👧‍👦") == 2usize

    // Linebreak & wrap edge cases (Round 1 Defect #8 fixes).
    let crlf_br = line_breaks("a\r\nb")
    assert crlf_br.len() == 2usize && crlf_br[0].byte_offset == 3usize && crlf_br[0].kind == BreakKind.Mandatory
    let cjk_w1 = wrap_lines("中文", 1usize)
    assert cjk_w1.len() == 2usize && cjk_w1[0].as_str() == "中" && cjk_w1[1].as_str() == "文"
    let zero_w = wrap_lines("a\nb", 0usize)
    assert zero_w.len() == 2usize && zero_w[0].as_str() == "a" && zero_w[1].as_str() == "b"
    let w_ls = wrap_lines("a\u{2028}b", 10usize)
    assert w_ls.len() == 2usize && w_ls[0].as_str() == "a" && w_ls[1].as_str() == "b"
    let w_nel = wrap_lines("a\u{0085}b\u{2029}c\u{000b}d\u{000c}e", 10usize)
    assert w_nel.len() == 5usize && w_nel[0].as_str() == "a" && w_nel[1].as_str() == "b" &&
        w_nel[2].as_str() == "c" && w_nel[3].as_str() == "d" && w_nel[4].as_str() == "e"

    // Pad & truncate edge cases.
    assert pad_left_width("e\u{0301}", 4usize, " ").as_str() == "   e\u{0301}"
    assert pad_right_width("中", 4usize, " ").as_str() == "中  "
    assert pad_center_width("a", 4usize, " ").as_str() == " a  "
    assert display_width(pad_left_width("a", 4usize, "　").as_str()) == 4usize
    assert display_width(pad_left_width("a", 4usize, "\u{0301}").as_str()) == 4usize
    assert pad_left_width("a", 4usize, "").as_str() == "   a"
    assert pad_right_width("abcd", 2usize, "x").as_str() == "abcd"
    assert pad_left_width("abcd", 0usize, "x").as_str() == "abcd"
    assert truncate_width("a👨‍👩‍👧‍👦b", 2usize).as_str() == "a"
    assert truncate_width("a👨‍👩‍👧‍👦b", 3usize).as_str() == "a👨‍👩‍👧‍👦"
    assert truncate_width_ellipsis("abcdef", 1usize, "中").as_str() == ""
    print("OK")
}
"#;
    let dir = write_consumer_pkg("core", code);
    let mut outputs = Vec::new();
    for backend in ["vm", "jit", "native"] {
        let (ok, stdout, stderr) = run_consumer_backend(&dir, backend);
        assert!(ok, "backend {backend} failed:\nstdout={stdout}\nstderr={stderr}");
        assert_eq!(stdout.trim(), "OK");
        outputs.push(stdout);
    }
    assert_eq!(outputs[0], outputs[1]);
    assert_eq!(outputs[0], outputs[2]);
}

#[test]
fn d04_rev_collation_tailoring_collisions_and_options() {
    let code = r#"
use text.collation.{
    CollationLocale, CollationOptions, Strength, VariableWeight,
    compare_locale, compare_root, sort_key_locale, compare_sort_keys, parse_collation_locale,
}

pub fn main() {
    let opts = CollationOptions.default_non_ignorable()

    // Canonical equivalence & sort-key consistency.
    assert compare_root("e\u{0301}", "é", opts) == 0
    assert compare_sort_keys(
        sort_key_locale("a\u{0327}\u{0300}", CollationLocale.Root, opts).as_slice(),
        sort_key_locale("à\u{0327}", CollationLocale.Root, opts).as_slice(),
    ) == 0
    assert compare_root("cote", "coté", opts) < 0
    assert compare_locale("coté", "côte", CollationLocale.FrenchCanadian, opts) > 0
    assert compare_locale("z", "zz", CollationLocale.Swedish, opts) < 0
    assert compare_locale("zz", "å", CollationLocale.Swedish, opts) < 0
    assert compare_locale("å", "ä", CollationLocale.Swedish, opts) < 0
    assert compare_locale("ä", "ö", CollationLocale.Swedish, opts) < 0
    assert compare_locale("z", "æ", CollationLocale.Danish, opts) < 0
    assert compare_locale("æ", "ø", CollationLocale.Danish, opts) < 0
    assert compare_locale("ø", "å", CollationLocale.Danish, opts) < 0
    assert compare_locale("ı", "i", CollationLocale.Turkish, opts) < 0
    assert compare_locale("h", "ch", CollationLocale.Czech, opts) < 0
    assert compare_locale("ch", "i", CollationLocale.Czech, opts) < 0
    assert parse_collation_locale("zz-ZZ") == CollationLocale.Root
    assert parse_collation_locale("") == CollationLocale.Root

    // Round 1 Defect #6: Swedish/Danish place tailored letters directly after DUCET 'z',
    // with zero collision/interleaving against Greek, Cyrillic, or Egyptian Hieroglyphs U+142A1..=U+142A3.
    assert compare_locale("å", "α", CollationLocale.Swedish, opts) < 0
    assert compare_locale("ä", "α", CollationLocale.Swedish, opts) < 0
    assert compare_locale("ö", "α", CollationLocale.Swedish, opts) < 0
    assert compare_locale("å", "\u{142a1}", CollationLocale.Swedish, opts) < 0
    assert compare_locale("ö", "\u{142a1}", CollationLocale.Swedish, opts) < 0
    assert compare_locale("æ", "\u{142a1}", CollationLocale.Danish, opts) < 0
    assert compare_locale("å", "\u{142a3}", CollationLocale.Danish, opts) < 0

    // Round 1 Defect #7: GermanPhonebook preserves tertiary/case level, and all tailored locales
    // honor Strength / VariableWeight / backward_secondary.
    assert compare_locale("a", "A", CollationLocale.GermanPhonebook, opts) < 0
    assert compare_locale("ae", "ä", CollationLocale.GermanPhonebook, opts) < 0
    assert compare_locale("ss", "ß", CollationLocale.GermanPhonebook, opts) < 0
    let pri_only = CollationOptions {
        strength: Strength.Primary,
        variable: VariableWeight.NonIgnorable,
        backward_secondary: false,
    }
    assert compare_locale("ae", "ä", CollationLocale.GermanPhonebook, pri_only) == 0
    assert compare_locale("ss", "ß", CollationLocale.GermanPhonebook, pri_only) == 0
    assert compare_locale("a", "A", CollationLocale.Swedish, pri_only) == 0
    assert compare_locale("a", "á", CollationLocale.Turkish, pri_only) == 0
    assert compare_locale("a", "A", CollationLocale.Danish, pri_only) == 0
    assert compare_locale("a", "á", CollationLocale.Polish, pri_only) == 0
    assert compare_locale("n", "N", CollationLocale.Spanish, pri_only) == 0
    assert compare_locale("ch", "CH", CollationLocale.Czech, pri_only) == 0
    let shifted_q = CollationOptions.default_shifted()
    assert compare_locale("a b", "ab", CollationLocale.Swedish, shifted_q) < 0
    assert compare_locale("a b", "ab", CollationLocale.GermanPhonebook, shifted_q) < 0
    let bw = CollationOptions {
        strength: Strength.Tertiary,
        variable: VariableWeight.NonIgnorable,
        backward_secondary: true,
    }
    assert compare_locale("coté", "côte", CollationLocale.Swedish, bw) > 0
    print("OK")
}
"#;
    let dir = write_consumer_pkg("collation", code);
    let (ok, stdout, stderr) = run_consumer_backend(&dir, "native");
    assert!(ok, "collation adversarial failed:\nstdout={stdout}\nstderr={stderr}");
    assert_eq!(stdout.trim(), "OK");
}

#[test]
fn d04_rev_regex_correctness_priority_casefold_and_dos() {
    let code = r#"
use text.regex.{Regex}

pub fn main() {
    // Leftmost-first priority with \X deferred threads.
    let Ok(r_xg) = Regex.compile("(\\X|e)") else { assert false; return }
    let Some(m_xg) = r_xg.find("e\u{0301}") else { assert false; return }
    assert m_xg.start == 0usize && m_xg.end == 3usize

    let Ok(r_ex) = Regex.compile("(e|\\X)") else { assert false; return }
    let Some(m_ex) = r_ex.find("e\u{0301}") else { assert false; return }
    assert m_ex.start == 0usize && m_ex.end == 1usize

    // Round 1 Defect #1: exact CaseFolding C+S equivalence for (?i) ranges.
    let Ok(r_fp) = Regex.compile("(?i)[A-\\u00B5]") else { assert false; return }
    assert !r_fp.is_match("\u{0200}")
    assert !r_fp.is_match("\u{03b1}")
    assert r_fp.is_match("\u{03bc}") // Greek mu folds with micro sign U+00B5
    assert r_fp.is_match("a")

    let Ok(r_fn) = Regex.compile("(?i)[\\x7f-\\u017f]") else { assert false; return }
    assert r_fn.is_match("S")
    assert r_fn.is_match("s")
    assert r_fn.is_match("\u{039c}")
    assert r_fn.is_match("\u{03bc}")
    assert r_fn.is_match("\u{1e9e}")
    assert r_fn.is_match("\u{212b}")

    // Round 1 Defect #2: \p{C} includes Cn (unassigned / noncharacters).
    let Ok(r_pc) = Regex.compile("\\p{C}") else { assert false; return }
    assert r_pc.is_match("\u{0378}")
    assert r_pc.is_match("\u{1000c}")
    assert r_pc.is_match("\u{0000}")
    assert !r_pc.is_match("A")

    // Round 1 Defect #3: (?i) applies to \p{Lu} / \p{Ll} / \p{Lt}.
    let Ok(r_lu) = Regex.compile("(?i)\\p{Lu}") else { assert false; return }
    assert r_lu.is_match("a") && r_lu.is_match("A") && !r_lu.is_match("5")
    let Ok(r_ll) = Regex.compile("(?i)\\p{Ll}") else { assert false; return }
    assert r_ll.is_match("A") && r_ll.is_match("a") && !r_ll.is_match("5")

    // Round 1 Defect #4: class shorthands rejected as range endpoints.
    assert Regex.compile("[a-\\d]").is_err()
    assert Regex.compile("[a-\\D]").is_err()
    assert Regex.compile("[a-\\w]").is_err()
    assert Regex.compile("[a-\\W]").is_err()
    assert Regex.compile("[a-\\s]").is_err()
    assert Regex.compile("[a-\\S]").is_err()
    assert Regex.compile("[a-\\p{L}]").is_err()
    assert Regex.compile("[a-\\P{L}]").is_err()

    // Invalid regexes rejected cleanly.
    assert Regex.compile("(").is_err()
    assert Regex.compile("[z-a]").is_err()
    assert Regex.compile("\\uD800").is_err()
    assert Regex.compile("\\").is_err()
    // Quantified anchor `^*` must never hang (gen_stamp breaks epsilon cycles cleanly).
    match Regex.compile("^*") {
        Ok(r_cs) => { assert r_cs.find_all("ab").len() == 3usize },
        Err(_) => {},
    }
    assert Regex.compile("(?").is_err()
    assert Regex.compile("a{50000}").is_err()
    assert Regex.compile("a{1000}{1000}").is_err()
    let mut deep = String.new()
    for _ in 0usize..600usize { deep.push_str("(") }
    deep.push_str("a")
    for _ in 0usize..600usize { deep.push_str(")") }
    assert Regex.compile(deep.as_str()).is_err()

    // Empty-match advancement stays on valid UTF-8 scalar boundaries.
    let Ok(r_empty) = Regex.compile("a*") else { assert false; return }
    let ms = r_empty.find_all("é😀")
    assert ms.len() == 3usize
    assert ms[0].start == 0usize && ms[0].end == 0usize
    assert ms[1].start == 2usize && ms[1].end == 2usize
    assert ms[2].start == 6usize && ms[2].end == 6usize

    // Trailing zero-width match after non-empty match.
    let ms_a = r_empty.find_all("a")
    assert ms_a.len() == 2usize && ms_a[0].start == 0usize && ms_a[0].end == 1usize &&
        ms_a[1].start == 1usize && ms_a[1].end == 1usize

    // Russ Cox classic a?^30 a^30 on a^30.
    let mut pat = String.new()
    let mut hay = String.new()
    for _ in 0usize..30usize {
        pat.push_str("a?")
        hay.push_str("a")
    }
    for _ in 0usize..30usize {
        pat.push_str("a")
    }
    let Ok(r_cox) = Regex.compile(pat.as_str()) else { assert false; return }
    assert r_cox.is_match(hay.as_str())

    // Crafted non-matching ReDoS and unanchored patterns.
    let mut a16 = String.with_capacity(16385usize)
    for _ in 0usize..16384usize { a16.push_str("a") }
    a16.push_str("c")
    let Ok(r_dos) = Regex.compile("(a+)+b") else { assert false; return }
    assert !r_dos.is_match(a16.as_str())
    let Ok(r_ua) = Regex.compile("a.*b") else { assert false; return }
    assert !r_ua.is_match(a16.as_str())

    // Pattern > 1 MiB rejected cleanly.
    let mut big_pat = String.with_capacity(1048577usize)
    for _ in 0usize..1048577usize { big_pat.push_str("a") }
    assert Regex.compile(big_pat.as_str()).is_err()
    print("OK")
}
"#;
    let dir = write_consumer_pkg("regex", code);
    let (ok, stdout, stderr) = run_consumer_backend(&dir, "native");
    assert!(ok, "regex adversarial failed:\nstdout={stdout}\nstderr={stderr}");
    assert_eq!(stdout.trim(), "OK");
}

#[test]
fn d04_rev_find_all_and_lb30a_linear_scaling() {
    // Round 1 Defects #5 and #8: ensure find_all("[a]"), find_all("\\X"), and line_breaks on RIs
    // complete comfortably in linear time (old O(n^2) took 526 ms, 2,160 ms, and 79 ms respectively).
    let code = r#"
use text.regex.{Regex}
use text.linebreak.{line_breaks}

pub fn main() {
    let mut s16 = String.with_capacity(16000usize)
    for _ in 0usize..16000usize { s16.push_str("a") }
    let Ok(r_cls) = Regex.compile("[a]") else { assert false; return }
    assert r_cls.find_all(s16.as_str()).len() == 16000usize

    let mut s8 = String.with_capacity(8000usize)
    for _ in 0usize..8000usize { s8.push_str("a") }
    let Ok(r_x) = Regex.compile("\\X") else { assert false; return }
    assert r_x.find_all(s8.as_str()).len() == 8000usize

    let mut ris = String.with_capacity(64000usize)
    for _ in 0usize..16000usize { ris.push_str("🇺") }
    assert line_breaks(ris.as_str()).len() == 8000usize
    print("OK")
}
"#;
    let dir = write_consumer_pkg("linear", code);
    let out = dir.0.join("out");
    let build = slime_cmd()
        .args([
            "build",
            dir.0.to_str().expect("utf8"),
            "--release",
            "--target",
            "native",
            "--out",
            out.to_str().expect("utf8"),
        ])
        .output()
        .expect("build linear");
    assert!(
        build.status.success(),
        "build linear failed:\n{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let exe = out.join("d04_rev_consumer");
    let t0 = Instant::now();
    let run = Command::new(&exe).output().expect("run linear");
    let dt = t0.elapsed();
    assert!(
        run.status.success(),
        "linear run failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "OK");
    assert!(
        dt.as_millis() < 2_000,
        "expected linear find_all + LB30a under 2s, took {} ms",
        dt.as_millis()
    );
}
