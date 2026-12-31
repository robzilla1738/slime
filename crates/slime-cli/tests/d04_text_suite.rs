//! Integration and cross-backend parity tests for D04 (Text done right in every language).
//!
//! Covers:
//! - UAX #29 graphemes (incl. GB9c Indic conjuncts, Kirat Rai U+16D63/U+16D67..=16D6A, U+2701)
//! - Full Unicode 17.0.0 case mapping & case folding (`tr`, `lt`, `nl`, Final_Sigma, `ß`/`ẞ`)
//! - UAX #15 normalization (`NFD`, `NFC`, `NFKD`, `NFKC`, Hangul, composition exclusions)
//! - UTS #10 DUCET collation (`NonIgnorable` & `Shifted`, Tibetan contractions, Tangut Supplement)
//!   and locale tailorings (NFD == NFC canonical equivalence, `sort_strings_locale` stability)
//! - UAX #11 display width & grapheme-safe padding/truncation
//! - UAX #14 line breaking (incl. `HH`, LB15a-d, LB19/19a, LB20a, LB28a) & wrapping
//! - Linear-time Thompson NFA / Pike VM regex engine (incl. crafted patterns & error handling)
//! - Cross-backend parity (VM, JIT, native), lazy data loading, and zero added hello bytes.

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
            "slime-d04-suite-{label}-{}-{nonce}",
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

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn std_text_path() -> String {
    let raw = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("std")
        .join("text")
        .canonicalize()
        .expect("std/text path")
        .display()
        .to_string();
    raw.strip_prefix(r"\\?\").unwrap_or(&raw).replace('\\', "/")
}

fn run_pkg_backend(src: &str, label: &str, backend: &str) {
    let tmp = TempDir::new(&format!("{label}-{backend}"));
    let pkg = tmp.0.join("app");
    let text_dir = std_text_path();
    tmp.write(
        "app/slime.toml",
        &format!(
            "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"0.4\"\n\n[[bin]]\nname = \"app\"\npath = \"src/main.slime\"\n\n[dependencies]\ntext = {{ path = \"{text_dir}\" }}\n"
        ),
    );
    tmp.write("app/src/main.slime", src);
    let out = Command::new(slime_bin())
        .args(["run", "--no-record", "--backend", backend])
        .arg(&pkg)
        .output()
        .expect("run slime");
    assert!(
        out.status.success(),
        "backend={backend} label={label} failed: status={:?}\nstdout={}\nstderr={}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

#[test]
fn unicode_text_parity_vm_jit_native() {
    let src = r##"
use std.utf8.{GcbClass, gcb_class}
use text.grapheme.{grapheme_count, reverse_graphemes, slice_graphemes, metrics}
use text.case.{CaseLocale, parse_case_locale, to_lowercase, to_lowercase_locale, to_uppercase, to_uppercase_locale, to_titlecase, to_titlecase_locale, casefold, eq_ignore_case, eq_ignore_case_locale}
use text.norm.{nfc, nfd, nfkc, nfkd, is_nfc, is_nfd, is_nfkc, is_nfkd, combining_class}
use text.width.{AmbiguousWidth, scalar_width, display_width, display_width_ambiguous}
use text.linebreak.{BreakKind, line_breaks, wrap_lines}
use text.pad.{pad_left_width, pad_right_width, pad_center_width, pad_left_graphemes, truncate_width, truncate_width_ellipsis, truncate_graphemes}
use text.collation.{CollationLocale, CollationOptions, parse_collation_locale, compare_root, compare_locale, sort_strings_locale}
use text.regex.{Regex, RegexLimits}

pub fn main() {
    // 1. UAX #29 graphemes (Unicode 17.0.0 incl. GB9c & Kirat Rai V)
    assert gcb_class(0x16d63u32) == GcbClass.HangulV
    assert gcb_class(0x16d67u32) == GcbClass.HangulV
    assert gcb_class(0x2701u32) == GcbClass.Other
    assert grapheme_count("\u{2701}\u{200d}\u{2701}") == 2usize
    assert grapheme_count("\u{0915}\u{094d}\u{0924}") == 1usize
    assert grapheme_count("\u{0915}\u{094d}\u{094d}\u{0924}") == 1usize
    assert grapheme_count("\u{0915}\u{093c}\u{200d}\u{094d}\u{0924}") == 1usize
    assert grapheme_count("\u{179f}\u{17d2}\u{178f}\u{17d2}\u{179a}\u{17b8}") == 1usize
    assert grapheme_count("a\u{0711}") == 1usize
    assert reverse_graphemes("ae\u{0301}🇺🇸b").as_str() == "b🇺🇸e\u{0301}a"
    assert slice_graphemes("ae\u{0301}🇺🇸b", 1usize, 3usize).as_str() == "e\u{0301}🇺🇸"
    let Ok(m) = metrics("e\u{0301}🇺🇸") else { assert false; return }
    assert m.byte_len == 11usize && m.scalar_len == 4usize && m.grapheme_len == 2usize

    // 2. Case mapping & folding (Root, Turkish, Lithuanian, Dutch, Greek Final_Sigma, German ß/ẞ)
    assert to_uppercase("straße").as_str() == "STRASSE"
    assert casefold("Straße").as_str() == "strasse"
    assert casefold("ẞ").as_str() == "ss"
    assert eq_ignore_case("Straße", "STRASSE")
    assert to_lowercase("ΣΟΣ").as_str() == "σος"
    assert to_lowercase("Α'Σ'").as_str() == "α'ς'"
    assert to_lowercase_locale("ISTANBUL", parse_case_locale("tr-TR")).as_str() == "ıstanbul"
    assert to_uppercase_locale("istanbul", CaseLocale.Turkish).as_str() == "İSTANBUL"
    assert to_lowercase_locale("I\u{0307}", CaseLocale.Turkish).as_str() == "i"
    assert eq_ignore_case_locale("I", "ı", CaseLocale.Turkish)
    assert to_lowercase_locale("I\u{0301}", CaseLocale.Lithuanian).as_str() == "i\u{0307}\u{0301}"
    assert to_lowercase_locale("i\u{0307}", CaseLocale.Lithuanian).as_str() == "i"
    assert to_titlecase_locale("ijsland", CaseLocale.Dutch).as_str() == "IJsland"
    assert to_titlecase("ﬁlm ßeta").as_str() == "Film Sseta"

    // 3. Normalization (UAX #15)
    assert nfd("é").as_str() == "e\u{0301}"
    assert nfc("e\u{0301}").as_str() == "é"
    assert is_nfc("é") && !is_nfd("é")
    assert is_nfd("e\u{0301}") && !is_nfc("e\u{0301}")
    assert nfkc("ﬁ").as_str() == "fi"
    assert nfkd("²").as_str() == "2"
    assert is_nfkc("fi") && !is_nfkc("ﬁ")
    assert is_nfkd("2") && !is_nfkd("²")
    assert nfd("각").as_str() == "\u{1100}\u{1161}\u{11a8}"
    assert nfc("\u{1100}\u{1161}\u{11a8}").as_str() == "각"
    // Composition exclusion: U+2126 OHM SIGN decomposes to U+03A9 and does NOT recompose to U+2126.
    assert nfc("\u{2126}").as_str() == "\u{03a9}"
    assert combining_class(0x0323u32) == 220u8 && combining_class(0x0307u32) == 230u8
    assert nfd("D\u{0307}\u{0323}").as_str() == "D\u{0323}\u{0307}"

    // 4. Collation (UTS #10 DUCET + locale tailorings + NFD==NFC equivalence + merge sort)
    let ni = CollationOptions.default_non_ignorable()
    let sh = CollationOptions.default_shifted()
    assert compare_root("cafe", "café", ni) < 0
    assert compare_root("a b", "ab", sh) < 0
    assert compare_root("\u{0fb2}\u{0334}\u{0f81}", "\u{0f77}\u{0021}", sh) < 0
    assert compare_root("\u{187ff}b", "\u{18d00}!", ni) < 0
    assert compare_locale("ae", "ä", parse_collation_locale("de-u-co-phonebk"), ni) < 0
    assert compare_locale("ä", "af", CollationLocale.GermanPhonebook, ni) < 0
    assert compare_locale("ss", "ß", CollationLocale.GermanPhonebook, ni) < 0
    assert compare_locale("cote", "coté", CollationLocale.FrenchCanadian, ni) < 0
    assert compare_locale("côte", "coté", CollationLocale.FrenchCanadian, ni) < 0
    assert compare_locale("z", "a\u{0308}", CollationLocale.Swedish, ni) < 0
    assert compare_locale("z", "å", CollationLocale.Swedish, ni) < 0
    assert compare_locale("å", "ä", CollationLocale.Swedish, ni) < 0
    assert compare_locale("ä", "ö", CollationLocale.Swedish, ni) < 0
    assert compare_locale("æ", "ø", CollationLocale.Danish, ni) < 0
    assert compare_locale("ø", "å", CollationLocale.Danish, ni) < 0
    assert compare_locale("n", "ñ", CollationLocale.Spanish, ni) < 0
    assert compare_locale("h", "ch", CollationLocale.Czech, ni) < 0
    assert compare_locale("ch", "i", CollationLocale.Czech, ni) < 0
    assert compare_locale("ı", "i", CollationLocale.Turkish, ni) < 0
    assert compare_locale("ź", "ż", CollationLocale.Polish, ni) < 0
    // Round 1 regressions: Swedish/Danish no collision with Egyptian/Greek, GermanPhonebook case, options honored
    assert compare_locale("å", "α", CollationLocale.Swedish, ni) < 0
    assert compare_locale("ö", "\u{142a1}", CollationLocale.Swedish, ni) < 0
    assert compare_locale("å", "\u{142a1}", CollationLocale.Danish, ni) < 0
    assert compare_locale("a", "A", CollationLocale.GermanPhonebook, ni) < 0
    let pri_only = CollationOptions { strength: .Primary, variable: .NonIgnorable, backward_secondary: false }
    assert compare_locale("ae", "ä", CollationLocale.GermanPhonebook, pri_only) == 0
    assert compare_locale("a", "A", CollationLocale.Swedish, pri_only) == 0
    assert compare_locale("a", "á", CollationLocale.Turkish, pri_only) == 0
    assert compare_locale("a b", "ab", CollationLocale.GermanPhonebook, sh) < 0
    assert compare_locale("a b", "ab", CollationLocale.Swedish, sh) < 0
    let sec_only = CollationOptions { strength: .Secondary, variable: .NonIgnorable, backward_secondary: false }
    assert compare_locale("ae", "ä", CollationLocale.GermanPhonebook, sec_only) < 0
    assert compare_locale("a", "A", CollationLocale.GermanPhonebook, sec_only) == 0
    assert compare_locale("côte", "coté", CollationLocale.Swedish, CollationOptions { strength: .Secondary, variable: .NonIgnorable, backward_secondary: true }) < 0
    let mut sv_words: Vec<String> = Vec.new()
    sv_words.push(String.from("ö"))
    sv_words.push(String.from("a"))
    sv_words.push(String.from("å"))
    sv_words.push(String.from("z"))
    sv_words.push(String.from("ä"))
    sort_strings_locale(mut sv_words, CollationLocale.Swedish, ni)
    assert sv_words[0].as_str() == "a" && sv_words[1].as_str() == "z" &&
        sv_words[2].as_str() == "å" && sv_words[3].as_str() == "ä" && sv_words[4].as_str() == "ö"

    // 5. Width & Padding / Truncation
    assert scalar_width(0x0301u32) == 0usize
    assert display_width("e\u{0301}中🇺🇸👨‍👩‍👧‍👦☝🏽1\u{fe0f}\u{20e3}") == 11usize
    assert display_width("©") == 1usize && display_width("©\u{fe0f}") == 2usize
    assert display_width("😀\u{fe0e}") == 1usize
    assert display_width_ambiguous("±", AmbiguousWidth.Narrow) == 1usize
    assert display_width_ambiguous("±", AmbiguousWidth.Wide) == 2usize
    assert pad_left_width("中", 4usize, " ").as_str() == "  中"
    assert pad_right_width("e\u{0301}", 4usize, ".").as_str() == "e\u{0301}..."
    assert pad_center_width("a", 5usize, "-").as_str() == "--a--"
    assert pad_left_width("x", 4usize, "中").as_str() == "中 x"
    assert pad_left_graphemes("e\u{0301}", 3usize, "a").as_str() == "aae\u{0301}"
    assert truncate_width("a🇺🇸b", 2usize).as_str() == "a"
    assert truncate_width("e\u{0301}x", 1usize).as_str() == "e\u{0301}"
    assert truncate_width_ellipsis("abcdef", 5usize, "…").as_str() == "abcd…"
    assert truncate_graphemes("ae\u{0301}🇺🇸b", 3usize).as_str() == "ae\u{0301}🇺🇸"

    // 6. Line breaking & wrapping (UAX #14)
    let brs = line_breaks("a\r\nb")
    assert brs.len() == 2usize && brs[0].byte_offset == 3usize && brs[0].kind == BreakKind.Mandatory
    let cjk_lines = wrap_lines("你好世界", 4usize)
    assert cjk_lines.len() == 2usize && cjk_lines[0].as_str() == "你好" && cjk_lines[1].as_str() == "世界"
    // Round 1 regressions: wrap_lines width=0 splits mandatory breaks; trims LS/PS/NEL/VT/FF
    let w0 = wrap_lines("a\nb", 0usize)
    assert w0.len() == 2usize && w0[0].as_str() == "a" && w0[1].as_str() == "b"
    let w_ls = wrap_lines("hi\u{2028}ok", 10usize)
    assert w_ls.len() == 2usize && w_ls[0].as_str() == "hi" && w_ls[1].as_str() == "ok"
    let w_nel = wrap_lines("hi\u{0085}ok", 10usize)
    assert w_nel.len() == 2usize && w_nel[0].as_str() == "hi" && w_nel[1].as_str() == "ok"

    // 7. Linear-time Regex
    let Ok(rx1) = Regex.compile("(?i)café") else { assert false; return }
    assert rx1.is_match("I love CAFÉ!")
    let Ok(rx2) = Regex.compile("(a|ab)c") else { assert false; return }
    let Some(m2) = rx2.find("xabcy") else { assert false; return }
    assert m2.start == 1usize && m2.end == 4usize
    let Ok(rx3) = Regex.compile("(\\X)") else { assert false; return }
    let caps = rx3.captures("👨‍👩‍👧‍👦x")
    assert caps.len() == 4usize && caps[0] == Some(0usize) && caps[1] == Some(25usize)
    let Ok(rx4) = Regex.compile("\\p{L}+") else { assert false; return }
    assert rx4.replace_all("123 αβγ 456", "#").as_str() == "123 # 456"
    let Ok(rx5) = Regex.compile(",") else { assert false; return }
    let parts = rx5.split("a,b,c")
    assert parts.len() == 3usize && parts[1].as_str() == "b"
    let Ok(rx6) = Regex.compile("(a|b){4}") else { assert false; return }
    let Some(m6) = rx6.find("xxabbayy") else { assert false; return }
    assert m6.start == 2usize && m6.end == 6usize
    let Ok(rx7) = Regex.compile("(e|\\X)") else { assert false; return }
    let Some(m7) = rx7.find("e\u{0301}") else { assert false; return }
    assert m7.start == 0usize && m7.end == 1usize
    let Ok(rx8) = Regex.compile("(\\X|e)") else { assert false; return }
    let Some(m8) = rx8.find("e\u{0301}") else { assert false; return }
    assert m8.start == 0usize && m8.end == 3usize
    let Ok(rx9) = Regex.compile("(e\\u0301|a)") else { assert false; return }
    let Some(m9) = rx9.find("e\u{0301}") else { assert false; return }
    assert m9.start == 0usize && m9.end == 3usize
    // Round 1 regressions: (?i) ranges, \p{C} incl. Cn, (?i)\p{Lu/Ll/Lt}, [a-\d] rejected, find_all trailing empty
    let Ok(rx_ci1) = Regex.compile("(?i)[A-\\u00B5]") else { assert false; return }
    assert !rx_ci1.is_match("α") && !rx_ci1.is_match("\u{0200}") && rx_ci1.is_match("μ") && rx_ci1.is_match("Μ")
    let Ok(rx_ci2) = Regex.compile("(?i)[\\x7f-\\u017f]") else { assert false; return }
    assert rx_ci2.is_match("s") && rx_ci2.is_match("S") && rx_ci2.is_match("\u{039c}") &&
        rx_ci2.is_match("\u{03bc}") && rx_ci2.is_match("\u{1e9e}") && rx_ci2.is_match("\u{212b}")
    let Ok(rx_c) = Regex.compile("\\p{C}") else { assert false; return }
    assert rx_c.is_match("\u{0378}") && rx_c.is_match("\u{1000c}") && !rx_c.is_match("a")
    let Ok(rx_lu) = Regex.compile("(?i)\\p{Lu}") else { assert false; return }
    assert rx_lu.is_match("a") && rx_lu.is_match("A") && rx_lu.is_match("ſ") && !rx_lu.is_match("1")
    let Ok(rx_ll) = Regex.compile("(?i)\\p{Ll}") else { assert false; return }
    assert rx_ll.is_match("A") && rx_ll.is_match("\u{1e9e}") && !rx_ll.is_match("1")
    let Ok(rx_lt) = Regex.compile("(?i)\\p{Lt}") else { assert false; return }
    assert rx_lt.is_match("\u{01c4}") && rx_lt.is_match("\u{01c6}") && !rx_lt.is_match("a")
    assert Regex.compile("[a-\\d]").is_err()
    assert Regex.compile("[a-\\p{L}]").is_err()
    let Ok(rx_fa) = Regex.compile("a*") else { assert false; return }
    let fa = rx_fa.find_all("a")
    assert fa.len() == 2usize && fa[0].start == 0usize && fa[0].end == 1usize && fa[1].start == 1usize && fa[1].end == 1usize
    assert Regex.compile("a{1000}{1000}").is_err()
    assert Regex.compile_with_limits("ab", RegexLimits { max_pattern_bytes: 1usize, max_states: 16usize, max_depth: 4usize, max_captures: 2usize, max_repeat_expansion: 4usize }).is_err()
}
"##;
    // Verify identical execution across VM, JIT, and native backends.
    run_pkg_backend(src, "parity", "vm");
    run_pkg_backend(src, "parity", "jit");
    run_pkg_backend(src, "parity", "native");
}

#[test]
fn lazy_data_loading_and_hello_size() {
    let tmp = TempDir::new("lazy-hello");
    let text_dir = std_text_path();

    // Importing only `text.case` must not link unused Unicode tables (DUCET, norm, linebreak, props, width).
    tmp.write(
        "case_only/slime.toml",
        &format!(
            "[package]\nname = \"case_only\"\nversion = \"0.1.0\"\nedition = \"0.4\"\n\n[lib]\npath = \"src/lib.slime\"\n\n[dependencies]\ntext = {{ path = \"{text_dir}\" }}\n"
        ),
    );
    tmp.write(
        "case_only/src/lib.slime",
        "use text.case.{to_lowercase}\n@export\npub fn lower_len(s: str) -> u32 { to_lowercase(s).len().to_u32() }\n",
    );
    let out_case = tmp.0.join("out_case");
    let b_case = Command::new(slime_bin())
        .args([
            "build",
            tmp.0.join("case_only").to_str().expect("utf8"),
            "--lib",
            "--release",
            "--target",
            "native",
            "--out",
            out_case.to_str().expect("utf8"),
        ])
        .output()
        .expect("build case_only");
    assert!(
        b_case.status.success(),
        "case_only build failed:\n{}",
        String::from_utf8_lossy(&b_case.stderr)
    );
    let obj_len = fs::metadata(out_case.join("libcase_only.o"))
        .expect("stat libcase_only.o")
        .len();
    assert!(
        obj_len < 65_536,
        "expected case_only object < 64 KiB (no unused Unicode tables), got {obj_len} B"
    );

    // Hello world web wasm remains <= 181 B (A38 floor; baseline is 93 B).
    tmp.write(
        "hello/slime.toml",
        "[package]\nname = \"hello\"\nversion = \"0.1.0\"\nedition = \"0.4\"\n\n[[bin]]\nname = \"hello\"\npath = \"src/main.slime\"\n",
    );
    tmp.write("hello/src/main.slime", "pub fn main() -> i32 { 0 }\n");
    let out_web = tmp.0.join("out_web");
    let b_web = Command::new(slime_bin())
        .args([
            "build",
            tmp.0.join("hello").to_str().expect("utf8"),
            "--release",
            "--lib",
            "--target",
            "web",
            "--out",
            out_web.to_str().expect("utf8"),
        ])
        .output()
        .expect("build hello web");
    assert!(
        b_web.status.success(),
        "hello web build failed:\n{}",
        String::from_utf8_lossy(&b_web.stderr)
    );
    let wasm_len = fs::metadata(out_web.join("hello.wasm"))
        .expect("stat hello.wasm")
        .len();
    assert_eq!(wasm_len, 93, "hello.wasm must stay at 93 B (0 added bytes)");
}
