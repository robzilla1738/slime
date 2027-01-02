#![allow(clippy::unwrap_used, missing_docs)]

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use slime_diagnostics::FileId;
use slime_interop::bind::{bind_header_to_package, BindOptions};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_dir(prefix: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("{prefix}_{}_{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn bind_opts(header: PathBuf, pkg: &str, out_dir: PathBuf) -> BindOptions {
    let mut opts = BindOptions::new(header, pkg, out_dir);
    opts.emit_safe_wrappers = true;
    opts
}

fn parse_reexports(safe_src: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for line in safe_src.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("pub use raw.{") {
            if let Some(inner) = rest.strip_suffix('}') {
                for item in inner.split(',') {
                    let s = item.trim();
                    if !s.is_empty() {
                        out.insert(s.to_owned());
                    }
                }
            }
        }
    }
    out
}

fn parse_raw_pub_decls(raw_src: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for line in raw_src.lines() {
        let t = line.trim();
        for prefix in ["pub struct ", "pub enum ", "pub type ", "pub const ", "pub fn "] {
            if let Some(rest) = t.strip_prefix(prefix) {
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect();
                if !name.is_empty() {
                    out.insert(name);
                }
            }
        }
    }
    out
}

#[test]
fn safe_wrapper_types_keywords_exclusions_and_reexport_integrity() {
    let dir = temp_dir("p07_rev_complete_bind");
    let hdr = dir.join("adv.h");
    fs::write(
        &hdr,
        r#"
#include <stdint.h>

typedef int MyInt;
typedef int (*cb_t)(int);
typedef struct SafeVec *SafeVecPtr;

struct SafeVec { int x; int y; };
struct Nested { struct SafeVec v; int arr[4]; };
struct HasPtr { int *p; };
struct HasArrPtr { int *arr[2]; };
struct HasBits { unsigned a : 3; };
struct HasCb { cb_t cb; };
union PtrOrInt { int *p; uint64_t u; };

typedef struct _Pair { int a; int b; } Pair;
typedef enum _Kind { K_A = 1, K_B = 2 } Kind;
enum Op { OP_NEG = -1, OP_ZERO = 0, OP_TWO = 2 };

struct SafeVec add_vec(struct SafeVec a, struct SafeVec b);
struct Nested bump_nested(struct Nested n);
Pair swap_pair(Pair p);
Kind next_kind(Kind k);
enum Op flip_op(enum Op op);
uint64_t pass_union(union PtrOrInt u);
int take_has_ptr(struct HasPtr h);
int take_has_arr_ptr(struct HasArrPtr h);
int take_has_bits(struct HasBits h);
int take_has_cb(struct HasCb h);
int kw_params(
    int needs, int defer, int errdefer, int export, int linear,
    int as, int async, int await, int move, int ref
);
struct move { int x; };
struct move pass_move(struct move m);
"#,
    )
    .unwrap();

    let out = dir.join("out");
    let bound = bind_header_to_package(&bind_opts(hdr, "adv_bind", out.clone())).unwrap();
    let raw_src = bound.slime_source;
    let safe = fs::read_to_string(out.join("src/lib.slime")).unwrap();

    // Parse both generated Slime modules strictly.
    let raw_parsed = slime_syntax::parse(FileId(0), &raw_src);
    assert!(
        !raw_parsed.diagnostics.has_errors(),
        "raw.slime parse diagnostics: {:?}\n---\n{}",
        raw_parsed.diagnostics,
        raw_src
    );
    let safe_parsed = slime_syntax::parse(FileId(1), &safe);
    assert!(
        !safe_parsed.diagnostics.has_errors(),
        "safe.slime parse diagnostics: {:?}\n---\n{}",
        safe_parsed.diagnostics,
        safe
    );

    // Zero raw pointers leak into safe.slime.
    assert!(!safe.contains("Ptr<"), "Ptr leaked into safe.slime:\n{safe}");
    assert!(!safe.contains("MutPtr<"), "MutPtr leaked into safe.slime:\n{safe}");

    let reexports = parse_reexports(&safe);
    let raw_decls = parse_raw_pub_decls(&raw_src);
    for name in &reexports {
        assert!(
            raw_decls.contains(name),
            "dangling re-export `pub use raw.{{{name}}}` missing from raw.slime:\nSAFE:\n{safe}\nRAW:\n{}",
            raw_src
        );
    }

    // Safe value types included; unsafe structs/ptr-typedef excluded.
    assert!(reexports.contains("SafeVec"), "reexports={reexports:?}");
    assert!(reexports.contains("Nested"), "reexports={reexports:?}");
    assert!(reexports.contains("Pair"), "reexports={reexports:?}");
    assert!(reexports.contains("Op"), "reexports={reexports:?}");
    assert!(reexports.contains("Kind"), "reexports={reexports:?}");
    assert!(reexports.contains("MyInt"), "reexports={reexports:?}");
    assert!(reexports.contains("c_move"), "keyword struct sanitized: {reexports:?}");
    assert!(!reexports.contains("HasPtr"), "HasPtr must be excluded: {reexports:?}");
    assert!(!reexports.contains("HasArrPtr"), "HasArrPtr must be excluded: {reexports:?}");
    assert!(!reexports.contains("HasBits"), "HasBits must be excluded: {reexports:?}");
    assert!(!reexports.contains("HasCb"), "HasCb must be excluded: {reexports:?}");
    assert!(!reexports.contains("SafeVecPtr"), "SafeVecPtr must be excluded: {reexports:?}");
    assert!(!safe.contains("pub fn take_has_ptr("), "take_has_ptr must be excluded:\n{safe}");
    assert!(!safe.contains("pub fn take_has_arr_ptr("), "take_has_arr_ptr must be excluded:\n{safe}");
    assert!(!safe.contains("pub fn take_has_bits("), "take_has_bits must be excluded:\n{safe}");
    assert!(!safe.contains("pub fn take_has_cb("), "take_has_cb must be excluded:\n{safe}");

    // All 10 new Slime keywords sanitized in raw & safe signatures.
    for kw in [
        "c_needs", "c_defer", "c_errdefer", "c_export", "c_linear",
        "c_as", "c_async", "c_await", "c_move", "c_ref",
    ] {
        assert!(
            raw_src.contains(&format!("{kw}: i32")),
            "missing {kw} in raw.slime:\n{}",
            raw_src
        );
        assert!(
            safe.contains(&format!("{kw}: i32")),
            "missing {kw} in safe.slime:\n{safe}"
        );
    }

    // Union wrapper passes byte-bag cleanly (no pointer dereference exposed).
    assert!(safe.contains("pub fn pass_union(u: PtrOrInt) -> u64"), "safe:\n{safe}");
    assert!(safe.contains("pub fn flip_op(op: Op) -> Op"), "safe:\n{safe}");
    assert!(safe.contains("pub fn swap_pair(p: _Pair) -> _Pair") || safe.contains("pub fn swap_pair(p: Pair) -> Pair"), "safe:\n{safe}");
    assert!(safe.contains("pub fn pass_move(m: c_move) -> c_move"), "safe:\n{safe}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn safe_wrapper_rejects_dangling_self_alias_typedef_reexport() {
    // Regression check: `typedef int i32;` is skipped in raw.slime (target == name),
    // so safe.slime MUST NOT emit a dangling `pub use raw.{i32}`.
    let dir = temp_dir("p07_rev_self_alias");
    let hdr = dir.join("alias.h");
    fs::write(&hdr, "typedef int i32;\ni32 id_i32(i32 x);\n").unwrap();
    let out = dir.join("out");
    let bound = bind_header_to_package(&bind_opts(hdr, "alias_bind", out.clone())).unwrap();
    let safe_src = fs::read_to_string(out.join("src/lib.slime")).unwrap();
    let reexports = parse_reexports(&safe_src);
    let raw_decls = parse_raw_pub_decls(&bound.slime_source);
    for name in &reexports {
        assert!(
            raw_decls.contains(name),
            "dangling re-export `pub use raw.{{{name}}}` not declared in raw.slime!\nSAFE:\n{}\nRAW:\n{}",
            safe_src,
            bound.slime_source
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn portable_inttypes_h_freestanding_and_matches_host() {
    let root = repo_root();
    let portable_dir = root.join("tools/toolchain/portable");
    let res_dir_out = Command::new("clang")
        .arg("-print-resource-dir")
        .output()
        .unwrap();
    assert!(res_dir_out.status.success());
    let res_inc = PathBuf::from(String::from_utf8(res_dir_out.stdout).unwrap().trim()).join("include");

    let macros: Vec<String> = {
        let mut v = Vec::new();
        let widths = [
            "8", "16", "32", "64",
            "LEAST8", "LEAST16", "LEAST32", "LEAST64",
            "FAST8", "FAST16", "FAST32", "FAST64",
            "MAX", "PTR",
        ];
        for p in ["PRId", "PRIi", "PRIo", "PRIu", "PRIx", "PRIX", "SCNd", "SCNi", "SCNo", "SCNu", "SCNx"] {
            for w in widths {
                v.push(format!("{p}{w}"));
            }
        }
        v
    };

    let dir = temp_dir("p07_rev_inttypes");
    let mut src = String::from("#include <inttypes.h>\n");
    src.push_str("typedef imaxdiv_t check_imaxdiv_t;\n");
    src.push_str("const char *const k_formats[] = {\n");
    for m in &macros {
        src.push_str(&format!("    {m},\n"));
    }
    src.push_str("};\n");
    src.push_str("const char *get_fmt(int i) { return k_formats[i]; }\n");
    // Ensure hosted libc functions are NOT declared in SDK-free portable header.
    src.push_str("#ifdef SLIME_EXPECT_NO_HOSTED\n");
    src.push_str("int imaxabs(int x) { return x; }\n");
    src.push_str("#endif\n");
    let c_path = dir.join("check_inttypes.c");
    fs::write(&c_path, &src).unwrap();

    // 1. Freestanding compile with zero system SDK.
    let status = Command::new("clang")
        .args(["-std=c11", "-ffreestanding", "-nostdinc", "-Wall", "-Wextra", "-Werror", "-fsyntax-only"])
        .arg("-DSLIME_EXPECT_NO_HOSTED")
        .arg("-isystem")
        .arg(&res_inc)
        .arg("-isystem")
        .arg(&portable_dir)
        .arg(&c_path)
        .status()
        .unwrap();
    assert!(status.success(), "freestanding portable inttypes.h compile failed");

    // 2. Compare every expanded macro string against host <inttypes.h>.
    let port_map: std::collections::BTreeMap<String, String> = {
        let out = Command::new("clang")
            .args(["-std=c11", "-ffreestanding", "-nostdinc", "-E", "-isystem"])
            .arg(&res_inc)
            .arg("-isystem")
            .arg(&portable_dir)
            .arg(&c_path)
            .output()
            .unwrap();
        assert!(out.status.success());
        let txt = String::from_utf8(out.stdout).unwrap();
        parse_k_formats(&txt, &macros)
    };
    let host_map: std::collections::BTreeMap<String, String> = {
        let out = Command::new("clang")
            .args(["-std=c11", "-E"])
            .arg(&c_path)
            .output()
            .unwrap();
        assert!(out.status.success());
        let txt = String::from_utf8(out.stdout).unwrap();
        parse_k_formats(&txt, &macros)
    };
    assert_eq!(port_map.len(), macros.len());
    let mut pri_diffs = Vec::new();
    let mut fast_diffs = Vec::new();
    for m in &macros {
        let pv = &port_map[m];
        let hv = &host_map[m];
        if m.ends_with("MAX") {
            let suffix = &m[m.len() - 4..m.len() - 3];
            assert!(
                pv == hv || (pv == &format!("l{suffix}") && hv == &format!("j{suffix}")),
                "macro {m}: portable={pv:?} host={hv:?}"
            );
        } else if matches!(&m[4..], "FAST16" | "FAST32") && pv != hv {
            // Linux x86-64 glibc defines int_fast{16,32}_t as `long` (64-bit), whereas
            // Clang freestanding <stdint.h> defines them via __INT_FAST{16,32}_TYPE__.
            // Verify each header matches its own <stdint.h> under -Werror -Wformat and
            // that the two <stdint.h> typedefs genuinely have different widths.
            fast_diffs.push((m.clone(), pv.clone(), hv.clone()));
        } else if m.starts_with("PRI")
            && matches!(
                &m[4..],
                "8" | "16" | "LEAST8" | "LEAST16" | "FAST8" | "FAST16"
            )
            && pv != hv
        {
            // C11 §7.8.1 permits either exact length modifiers (Darwin/Clang builtins: "hhd"/"hd")
            // or default-promoted modifiers (glibc: "d"/"i"/"o"/"u"/"x"/"X") for PRI*8/PRI*16.
            // Verify runtime snprintf equivalence across edge values below instead of relaxing.
            pri_diffs.push((m.clone(), pv.clone(), hv.clone()));
        } else {
            assert_eq!(pv, hv, "macro {m}: portable={pv:?} host={hv:?}");
        }
    }
    if !pri_diffs.is_empty() {
        verify_pri_runtime_equivalence(&dir, &pri_diffs);
    }
    if !fast_diffs.is_empty() {
        verify_fast_width_format_match(&dir, &res_inc, &portable_dir, &fast_diffs);
    }

    let _ = fs::remove_dir_all(&dir);
}

fn verify_fast_width_format_match(
    dir: &std::path::Path,
    res_inc: &std::path::Path,
    portable_dir: &std::path::Path,
    diffs: &[(String, String, String)],
) {
    let mut c = String::from(
        "#include <stdint.h>\n#include <inttypes.h>\n\
         __attribute__((format(printf, 3, 4))) extern int my_sn(char *, unsigned long, const char *, ...);\n\
         __attribute__((format(scanf, 2, 3))) extern int my_sc(const char *, const char *, ...);\n\
         int check_fmt(char *b) {\n  int n = 0;\n",
    );
    for (m, _, _) in diffs {
        let is_signed =
            m.starts_with("PRId") || m.starts_with("PRIi") || m.starts_with("SCNd") || m.starts_with("SCNi");
        let bits = if m.ends_with("FAST16") { "16" } else { "32" };
        let cty = if is_signed {
            format!("int_fast{bits}_t")
        } else {
            format!("uint_fast{bits}_t")
        };
        if m.starts_with("PRI") {
            c.push_str(&format!("  {{ {cty} v = ({cty})7; n += my_sn(b, 64, \"%\" {m}, v); }}\n"));
        } else {
            c.push_str(&format!("  {{ {cty} v = 0; n += my_sc(b, \"%\" {m}, &v); }}\n"));
        }
    }
    c.push_str("  return n;\n}\n");
    let src = dir.join("check_fast.c");
    fs::write(&src, &c).unwrap();
    // Both freestanding (Clang stdint + portable inttypes) and hosted (glibc stdint + host inttypes)
    // must type-check every macro with -Wformat -Werror against their own typedefs.
    let port_cc = Command::new("clang")
        .args([
            "-std=c11", "-ffreestanding", "-nostdinc", "-Wall", "-Wextra",
            "-Werror", "-Wformat", "-fsyntax-only", "-isystem",
        ])
        .arg(res_inc)
        .arg("-isystem")
        .arg(portable_dir)
        .arg(&src)
        .output()
        .unwrap();
    assert!(
        port_cc.status.success(),
        "freestanding FAST macro check failed: {}",
        String::from_utf8_lossy(&port_cc.stderr)
    );
    let host_cc = Command::new("clang")
        .args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-Wformat", "-fsyntax-only"])
        .arg(&src)
        .output()
        .unwrap();
    assert!(
        host_cc.status.success(),
        "hosted FAST macro check failed: {}",
        String::from_utf8_lossy(&host_cc.stderr)
    );
    // Confirm freestanding and hosted typedefs really differ in width (otherwise pv != hv is a bug).
    let mut free_sizes = Vec::new();
    for ty in ["int_fast16_t", "int_fast32_t", "uint_fast16_t", "uint_fast32_t"] {
        let sz = [2usize, 4, 8]
            .into_iter()
            .find(|s| {
                let t = dir.join("sa.c");
                fs::write(&t, format!("#include <stdint.h>\n_Static_assert(sizeof({ty}) == {s}, \"w\");\n")).unwrap();
                Command::new("clang")
                    .args(["-std=c11", "-ffreestanding", "-nostdinc", "-fsyntax-only", "-isystem"])
                    .arg(res_inc)
                    .arg(&t)
                    .status()
                    .unwrap()
                    .success()
            })
            .expect("freestanding fast type size");
        free_sizes.push(sz);
    }
    let host_sz_src = dir.join("host_sz.c");
    let host_sz_bin = dir.join("host_sz");
    fs::write(
        &host_sz_src,
        "#include <stdint.h>\n#include <stdio.h>\n\
         int main(void){printf(\"%zu %zu %zu %zu\",sizeof(int_fast16_t),sizeof(int_fast32_t),\
         sizeof(uint_fast16_t),sizeof(uint_fast32_t));return 0;}\n",
    )
    .unwrap();
    assert!(Command::new("clang").args(["-std=c11", "-o"]).arg(&host_sz_bin).arg(&host_sz_src).status().unwrap().success());
    let host_out = String::from_utf8(Command::new(&host_sz_bin).output().unwrap().stdout).unwrap();
    let host_sizes: Vec<usize> = host_out.split_whitespace().map(|s| s.parse().unwrap()).collect();
    for (m, pv, hv) in diffs {
        let is_signed =
            m.starts_with("PRId") || m.starts_with("PRIi") || m.starts_with("SCNd") || m.starts_with("SCNi");
        let idx = match (is_signed, m.ends_with("FAST16")) {
            (true, true) => 0,
            (true, false) => 1,
            (false, true) => 2,
            (false, false) => 3,
        };
        assert_ne!(
            free_sizes[idx], host_sizes[idx],
            "macro {m} differs (portable={pv:?}, host={hv:?}) even though sizeof matches ({} B)",
            free_sizes[idx]
        );
    }
}

fn verify_pri_runtime_equivalence(dir: &std::path::Path, diffs: &[(String, String, String)]) {
    let mut c = String::from(
        "#include <inttypes.h>\n#include <stdint.h>\n#include <stdio.h>\n#include <string.h>\n\
         int main(void) {\n  int fail = 0;\n  char a[64], b[64];\n  int na, nb;\n",
    );
    for (m, pv, hv) in diffs {
        let is_signed = m.starts_with("PRId") || m.starts_with("PRIi");
        let w = &m[4..];
        let cty = match (is_signed, w) {
            (true, "8") => "int8_t",
            (true, "16") => "int16_t",
            (true, "LEAST8") => "int_least8_t",
            (true, "LEAST16") => "int_least16_t",
            (true, "FAST8") => "int_fast8_t",
            (true, "FAST16") => "int_fast16_t",
            (false, "8") => "uint8_t",
            (false, "16") => "uint16_t",
            (false, "LEAST8") => "uint_least8_t",
            (false, "LEAST16") => "uint_least16_t",
            (false, "FAST8") => "uint_fast8_t",
            (false, "FAST16") => "uint_fast16_t",
            _ => unreachable!("unexpected PRI macro {m}"),
        };
        let vals: &[&str] = match (is_signed, w.ends_with('8')) {
            (true, true) => &["INT8_MIN", "-1", "0", "42", "INT8_MAX"],
            (true, false) => &["INT16_MIN", "-1", "0", "42", "INT16_MAX"],
            (false, true) => &["0u", "1u", "127u", "UINT8_MAX"],
            (false, false) => &["0u", "1u", "32767u", "UINT16_MAX"],
        };
        for v in vals {
            c.push_str(&format!(
                "  {{ {cty} v = ({cty})({v}); \
                 na = snprintf(a, sizeof(a), \"%{pv}\", v); \
                 nb = snprintf(b, sizeof(b), \"%{hv}\", v); \
                 if (na < 0 || na != nb || strcmp(a, b) != 0) {{ \
                   fprintf(stderr, \"MISMATCH {m} {v}: portable='%s' host='%s'\\n\", a, b); fail = 1; \
                 }} }}\n"
            ));
        }
    }
    c.push_str("  return fail;\n}\n");
    let src = dir.join("check_pri_equiv.c");
    let bin = dir.join("check_pri_equiv");
    fs::write(&src, &c).unwrap();
    let cc = Command::new("clang")
        .args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-o"])
        .arg(&bin)
        .arg(&src)
        .output()
        .unwrap();
    assert!(
        cc.status.success(),
        "PRI equivalence compile failed: {}",
        String::from_utf8_lossy(&cc.stderr)
    );
    let run = Command::new(&bin).output().unwrap();
    assert!(
        run.status.success(),
        "PRI equivalence runtime failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
}

fn join_c_string_literals(expr: &str) -> String {
    let mut out = String::new();
    let mut in_quote = false;
    let mut escape = false;
    for ch in expr.chars() {
        if in_quote {
            if escape {
                out.push(ch);
                escape = false;
            } else if ch == '\\' {
                out.push(ch);
                escape = true;
            } else if ch == '"' {
                in_quote = false;
            } else {
                out.push(ch);
            }
        } else if ch == '"' {
            in_quote = true;
        }
    }
    out
}

fn parse_k_formats(preprocessed: &str, macros: &[String]) -> std::collections::BTreeMap<String, String> {
    let start = preprocessed.find("k_formats[] = {").expect("k_formats array missing");
    let body = &preprocessed[start..];
    let end = body.find("};").expect("k_formats terminator missing");
    let inner = &body[body.find('{').unwrap() + 1..end];
    let vals: Vec<String> = inner
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(join_c_string_literals)
        .collect();
    assert_eq!(vals.len(), macros.len(), "vals len mismatch");
    macros.iter().cloned().zip(vals).collect()
}
