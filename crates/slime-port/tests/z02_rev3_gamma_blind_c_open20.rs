//! Independent blind-first adversarial tests for Wave 3 Z02 C (`open20_c`).
//! Written strictly from the `crates/slime-port/src/c/` diff before reading the
//! author's test file or evidence documents.

use slime_port::{port_package, port_source, PortOptions, SourceLang};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

fn slime_bin() -> PathBuf {
    std::env::var_os("SLIME_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let exe = format!("slime{}", std::env::consts::EXE_SUFFIX);
            let sibling = Path::new(env!("CARGO_BIN_EXE_slime-port")).with_file_name(&exe);
            if sibling.is_file() {
                sibling
            } else {
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../target/release")
                    .join(exe)
            }
        })
}

fn fresh_dir(tag: &str) -> PathBuf {
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "rev3_gamma_{tag}_{}_{id}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn run_clang_c11(root: &Path, name: &str, src: &str) -> (i32, String) {
    let c_path = root.join(format!("{name}.c"));
    let bin = root.join(format!("{name}_cc"));
    fs::write(&c_path, src).expect("write C source");
    let cc = Command::new("clang")
        .args(["-std=c11", "-O2", "-Wall", "-Wextra"])
        .arg(&c_path)
        .arg("-o")
        .arg(&bin)
        .output()
        .expect("run clang");
    assert!(
        cc.status.success(),
        "clang failed for {name}:\n{}",
        String::from_utf8_lossy(&cc.stderr)
    );
    let out = Command::new(&bin).output().expect("run C binary");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

type EngineRun = Result<(i32, String), String>;
type ThreeEngineRun = (slime_port::PortPackageReport, EngineRun, EngineRun, EngineRun);

fn run_slime_all_engines(root: &Path, name: &str, src: &str) -> ThreeEngineRun {
    let pkg_src = root.join(format!("{name}_src"));
    let pkg_out = root.join(format!("{name}_out"));
    fs::create_dir_all(&pkg_src).expect("create pkg src");
    fs::write(pkg_src.join(format!("{name}.c")), src).expect("write pkg C");
    let report = port_package(SourceLang::C, &pkg_src, &pkg_out, &PortOptions::default())
        .expect("port_package");
    let bin_pkg = {
        let multi = pkg_out.join("bin").join(name);
        if multi.is_dir() {
            multi
        } else {
            pkg_out.clone()
        }
    };
    if !bin_pkg.join("slime.toml").is_file() {
        let err = format!("no slime package generated; report={report:?}");
        return (report, Err(err.clone()), Err(err.clone()), Err(err));
    }
    let slime = slime_bin();
    let run_engine = |engine: &str| -> Result<(i32, String), String> {
        let run_res = if engine == "native" {
            let target = root.join(format!("{name}_native"));
            let build = Command::new(&slime)
                .arg("build")
                .arg(&bin_pkg)
                .args(["--target", "native", "--offline", "--out"])
                .arg(&target)
                .output()
                .map_err(|e| format!("spawn slime build: {e}"))?;
            if !build.status.success() {
                return Err(format!(
                    "native build failed:\nstderr: {}\nstdout: {}",
                    String::from_utf8_lossy(&build.stderr),
                    String::from_utf8_lossy(&build.stdout)
                ));
            }
            let bin_name = fs::read_dir(&target)
                .map_err(|e| format!("read native out dir: {e}"))?
                .filter_map(|e| e.ok().map(|x| x.path()))
                .find(|p| p.is_file() && p.file_name().and_then(|s| s.to_str()).is_some_and(|n| !n.starts_with('.')))
                .ok_or_else(|| format!("no native binary found in {}", target.display()))?;
            Command::new(bin_name)
                .output()
                .map_err(|e| format!("run native bin: {e}"))?
        } else {
            Command::new(&slime)
                .arg("run")
                .arg(&bin_pkg)
                .args(["--backend", engine])
                .output()
                .map_err(|e| format!("spawn slime run --backend {engine}: {e}"))?
        };
        let code = run_res.status.code().unwrap_or(-1);
        let stdout = String::from_utf8_lossy(&run_res.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&run_res.stderr).into_owned();
        if code != 0 {
            return Err(format!("engine {engine} exit {code}\nstdout: {stdout}\nstderr: {stderr}"));
        }
        Ok((code, stdout))
    };
    let vm = run_engine("vm");
    let jit = run_engine("jit");
    let native = run_engine("native");
    (report, vm, jit, native)
}

fn assert_parity_all(tag: &str, src: &str) -> slime_port::PortPackageReport {
    let root = fresh_dir(tag);
    let expected = run_clang_c11(&root, tag, src);
    let (report, vm, jit, native) = run_slime_all_engines(&root, tag, src);
    assert_eq!(report.parse_errors, 0, "{tag}: parse errors: {report:?}, err={:?}", port_source(SourceLang::C, src, "dbg.c", false).err());
    assert_eq!(vm.as_ref().ok(), Some(&expected), "{tag}: VM mismatch: vm={vm:?}, clang={expected:?}, report={report:?}");
    assert_eq!(jit.as_ref().ok(), Some(&expected), "{tag}: JIT mismatch: jit={jit:?}, clang={expected:?}, report={report:?}");
    assert_eq!(native.as_ref().ok(), Some(&expected), "{tag}: Native mismatch: native={native:?}, clang={expected:?}, report={report:?}");
    report
}

fn has_diag(src: &str, code: &str) -> bool {
    let m = port_source(SourceLang::C, src, "neg.c", false).expect("port_source");
    m.diagnostics.iter().any(|d| d.code == code)
}

fn port_diags(src: &str) -> Vec<(String, String)> {
    let m = port_source(SourceLang::C, src, "neg.c", false).expect("port_source");
    m.diagnostics
        .iter()
        .map(|d| (d.code.clone(), d.message.clone()))
        .collect()
}

// =========================================================================
// 1. Preprocessor: #if/#elif precedence, short-circuit, #undef, ##, #,
//    __VA_ARGS__, recursion guard, predefined macros inside fn-like macro.
// =========================================================================

#[test]
fn pp_core_features_match_clang_all_engines() {
    let src = r#"
#include <stdio.h>

#define BASE 3
#define ADD(a, b) ((a) + (b))
#define CAT(a, b) a ## b
#define ECAT(a, b) CAT(a, b)
#define STR(x) #x
#define LOG_PAIR(fmt, ...) printf(fmt, __VA_ARGS__)
#define SELF_VAR SELF_VAR
#define MUT_A MUT_B
#define MUT_B MUT_A

#define TEMP_VAL 11
static int first_temp(void) { return TEMP_VAL; }
#undef TEMP_VAL
#define TEMP_VAL 22
static int second_temp(void) { return TEMP_VAL; }

int main(void) {
    int r = 0;
#if (1 << 2 + 1) == 8
    r += 1;
#endif
#if -1 < 0U
    r += 1000;
#else
    r += 2;
#endif
#if 0 && (1 / 0)
    r += 2000;
#else
    r += 4;
#endif
#if 1 || (1 / 0)
    r += 8;
#endif
#if 0 ? (1 / 0) : 1
    r += 16;
#endif
#ifdef TEMP_VAL
    r += 32;
#endif
#if defined(NO_SUCH_MACRO)
    r += 4000;
#elif defined(BASE) && BASE == 3
    r += 64;
#else
    r += 8000;
#endif
    int xy = 7;
    int foo3 = 9;
    int v1 = CAT(x, y);
    int v2 = ECAT(foo, BASE);
    const char *s = STR(a + "b");
    int SELF_VAR = 5;
    int MUT_A = 6;
    int z = SELF_VAR + MUT_A;
    LOG_PAIR("%d,%d,%d,%d,%d,%d,%s\n", r, first_temp(), second_temp(), v1, v2, z, s);
    return 0;
}
"#;
    let rep = assert_parity_all("pp_core", src);
    assert!(rep.diag_counts.is_empty(), "unexpected diags: {rep:?}");
}

#[test]
fn pp_fn_macro_with_predefined_lp64_macro_in_if() {
    let src = r#"
#include <stdio.h>
#define IS_PTR8(x) ((x) == 8)
int main(void) {
#if IS_PTR8(__SIZEOF_POINTER__)
    printf("8\n");
#else
    printf("other\n");
#endif
    return 0;
}
"#;
    assert_parity_all("pp_predef_fn", src);
}

#[test]
fn pp_if_ternary_usual_arithmetic_conversion() {
    let src = r#"
#include <stdio.h>
int main(void) {
#if (1 ? -1 : 0U) < 0
    printf("signed\n");
#else
    printf("unsigned\n");
#endif
    return 0;
}
"#;
    assert_parity_all("pp_ternary_uac", src);
}

#[test]
fn pp_undef_predefined_macro_respected() {
    let src = r#"
#include <stdio.h>
#undef __LP64__
int main(void) {
#ifdef __LP64__
    printf("still_defined\n");
#else
    printf("undefined\n");
#endif
    return 0;
}
"#;
    assert_parity_all("pp_undef_predef", src);
}

#[test]
fn pp_invalid_if_condition_not_silently_false() {
    let root = fresh_dir("pp_invalid_if");
    let pkg_src = root.join("src");
    fs::create_dir_all(&pkg_src).expect("mkdir");
    fs::write(
        pkg_src.join("bad.c"),
        "#if 1 trailing_junk\nint f(void) { return 1; }\n#else\nint f(void) { return 2; }\n#endif\n",
    )
    .expect("write");
    let rep = port_package(SourceLang::C, &pkg_src, &root.join("out"), &PortOptions::default())
        .expect("port");
    assert!(
        rep.parse_errors > 0,
        "invalid `#if 1 trailing_junk` must not silently succeed as true: {rep:?}"
    );

    let pkg_src2 = root.join("src2");
    fs::create_dir_all(&pkg_src2).expect("mkdir");
    fs::write(
        pkg_src2.join("bad2.c"),
        "#if 08\nint g(void) { return 1; }\n#else\nint g(void) { return 2; }\n#endif\n",
    )
    .expect("write");
    let rep2 = port_package(SourceLang::C, &pkg_src2, &root.join("out2"), &PortOptions::default())
        .expect("port");
    assert!(
        rep2.parse_errors > 0,
        "invalid octal `#if 08` must not silently fall back to false: {rep2:?}"
    );
}

// =========================================================================
// 2. Slice cursors (`const unsigned char *` / `uint8_t *`)
// =========================================================================

#[test]
fn slice_cursor_advance_rewind_and_forward_parity() {
    let src = r#"
#include <stdio.h>
#include <stdint.h>

static int read_two(const unsigned char *p) {
    return (int)p[0] * 100 + (int)p[1];
}

static int walk_const(const unsigned char *buf, int skip) {
    buf += skip;
    int a = read_two(buf);
    buf -= 1;
    int b = buf[0];
    return a * 1000 + b;
}

static void write_at(uint8_t *out, int off, uint8_t v) {
    out += off;
    out[0] = v;
}

int main(void) {
    unsigned char data[6] = {10, 20, 30, 40, 50, 60};
    int w = walk_const(data, 3);
    write_at(data, 2, 99);
    printf("%d %u\n", w, (unsigned)data[2]);
    return 0;
}
"#;
    let rep = assert_parity_all("slice_cursor_ok", src);
    assert!(rep.diag_counts.is_empty(), "unexpected diags: {rep:?}");
}

#[test]
fn slice_cursor_undeclared_memcmp_preserves_offset_or_flags() {
    let src = r#"
#include <stdio.h>
#include <string.h>
static int check_tail(const unsigned char *buf) {
    buf += 2;
    return memcmp(buf, "cd", 2) == 0 ? 1 : 0;
}
int main(void) {
    const unsigned char s[4] = {'a', 'b', 'c', 'd'};
    printf("%d\n", check_tail(s));
    return 0;
}
"#;
    let root = fresh_dir("slice_cursor_memcmp");
    let expected = run_clang_c11(&root, "sc_memcmp", src);
    let (rep, vm, jit, native) = run_slime_all_engines(&root, "sc_memcmp", src);
    // Either it flags M_C_RAW_PTR / M_C_ALLOC or it matches clang (returns "1\n").
    if rep.diag_counts.is_empty() {
        assert_eq!(vm.as_ref().ok(), Some(&expected), "silent wrong offset in VM: vm={vm:?}, clang={expected:?}");
        assert_eq!(jit.as_ref().ok(), Some(&expected), "silent wrong offset in JIT: jit={jit:?}, clang={expected:?}");
        assert_eq!(native.as_ref().ok(), Some(&expected), "silent wrong offset in Native: native={native:?}, clang={expected:?}");
    }
}

#[test]
fn slice_cursor_negative_rewind_and_oob_trap_in_slime() {
    let src = r#"
#include <stdio.h>
#include <stdint.h>
static uint8_t bad_rewind(const uint8_t *buf) {
    buf -= 1;
    return buf[0];
}
int main(void) {
    const uint8_t b[4] = {1, 2, 3, 4};
    printf("%u\n", (unsigned)bad_rewind(b));
    return 0;
}
"#;
    let root = fresh_dir("slice_cursor_neg");
    let (_rep, vm, jit, native) = run_slime_all_engines(&root, "sc_neg", src);
    // Negative rewind wraps offset to usize::MAX; Slime must fail/trap cleanly, never exit 0.
    assert!(!vm.as_ref().is_ok_and(|(c, _)| *c == 0), "VM must trap on negative cursor: {vm:?}");
    assert!(!jit.as_ref().is_ok_and(|(c, _)| *c == 0), "JIT must trap on negative cursor: {jit:?}");
    assert!(!native.as_ref().is_ok_and(|(c, _)| *c == 0), "Native must trap on negative cursor: {native:?}");
}

#[test]
fn slice_cursor_cast_and_non_slice_forward_stay_flagged() {
    let cast_src = r#"
void take_ints(int *p) { p[0] = 1; }
void f(unsigned char *buf) {
    buf += 4;
    take_ints((int *)buf);
}
"#;
    assert!(
        has_diag(cast_src, "M_C_RAW_PTR"),
        "cursor cast to int * must stay flagged M_C_RAW_PTR: {:?}",
        port_diags(cast_src)
    );

    let non_slice_src = r#"
struct S { int x; };
void take_s(struct S *s) { s->x = 1; }
void f(unsigned char *buf) {
    buf += 4;
    take_s((struct S *)buf);
}
"#;
    assert!(
        has_diag(non_slice_src, "M_C_RAW_PTR"),
        "cursor forwarded to non-slice struct * must stay flagged M_C_RAW_PTR: {:?}",
        port_diags(non_slice_src)
    );

    let scalar_fwd_src = r#"
void take_scalar(int *x) { *x = 1; }
void f(unsigned char *buf) {
    buf += 4;
    take_scalar((int *)buf);
}
"#;
    assert!(
        has_diag(scalar_fwd_src, "M_C_RAW_PTR"),
        "cursor forwarded to scalar out-param must stay flagged M_C_RAW_PTR: {:?}",
        port_diags(scalar_fwd_src)
    );

    let expr_step_src = r#"
#include <stdint.h>
uint8_t f(const uint8_t *buf) {
    return *(buf += 1);
}
"#;
    assert!(
        has_diag(expr_step_src, "M_C_RAW_PTR"),
        "cursor updated inside deref expression must stay flagged M_C_RAW_PTR: {:?}",
        port_diags(expr_step_src)
    );
}

// =========================================================================
// 3. Tagged embedded unions vs standalone unions & overlapping writes
// =========================================================================

#[test]
fn standalone_and_untagged_unions_stay_flagged() {
    let standalone = r#"
union Raw { int i; float f; };
int read_raw(void) {
    union Raw r;
    r.i = 42;
    return r.i;
}
"#;
    assert!(
        has_diag(standalone, "M_C_UNION"),
        "standalone union must stay flagged M_C_UNION: {:?}",
        port_diags(standalone)
    );

    let untagged = r#"
struct Wrap { int x; };
struct NoTag {
    struct Wrap w;
    union { int i; float f; } u;
};
int read_untagged(struct NoTag *p) { return p->u.i; }
"#;
    assert!(
        has_diag(untagged, "M_C_UNION"),
        "union in struct without scalar tag must stay flagged M_C_UNION: {:?}",
        port_diags(untagged)
    );
}

#[test]
fn embedded_union_overlapping_fields_must_flag_or_match_clang() {
    let src = r#"
#include <stdio.h>
struct Tagged {
    int tag;
    union {
        int i;
        int j;
    } u;
};
int main(void) {
    struct Tagged t;
    t.tag = 1;
    t.u.i = 111;
    t.u.j = 222;
    printf("%d %zu\n", t.u.i, sizeof(struct Tagged));
    return 0;
}
"#;
    let root = fresh_dir("union_overlap");
    let expected = run_clang_c11(&root, "union_overlap", src);
    let (rep, vm, jit, native) = run_slime_all_engines(&root, "union_overlap", src);
    let flagged = rep.diag_counts.contains_key("M_C_UNION");
    if !flagged {
        assert_eq!(
            vm.as_ref().ok(),
            Some(&expected),
            "unflagged embedded union silently miscompiled overlap in VM: vm={vm:?}, clang={expected:?}, rep={rep:?}"
        );
        assert_eq!(
            jit.as_ref().ok(),
            Some(&expected),
            "unflagged embedded union silently miscompiled overlap in JIT: jit={jit:?}, clang={expected:?}"
        );
        assert_eq!(
            native.as_ref().ok(),
            Some(&expected),
            "unflagged embedded union silently miscompiled overlap in Native: native={native:?}, clang={expected:?}"
        );
    }
}

#[test]
fn embedded_union_mismatched_tag_type_pun_must_flag_or_match_clang() {
    let src = r#"
#include <stdio.h>
#include <stdint.h>
struct FakeTagged {
    int length;
    union {
        uint32_t word;
        uint8_t bytes[4];
    } payload;
};
int main(void) {
    struct FakeTagged f;
    f.length = 4;
    f.payload.word = 0x01020304u;
    printf("%u %zu\n", (unsigned)f.payload.bytes[0], sizeof(struct FakeTagged));
    return 0;
}
"#;
    let root = fresh_dir("union_pun");
    let expected = run_clang_c11(&root, "union_pun", src);
    let (rep, vm, jit, native) = run_slime_all_engines(&root, "union_pun", src);
    let flagged = rep.diag_counts.contains_key("M_C_UNION");
    if !flagged {
        assert_eq!(
            vm.as_ref().ok(),
            Some(&expected),
            "unflagged FakeTagged union silently miscompiled type-pun in VM: vm={vm:?}, clang={expected:?}, rep={rep:?}"
        );
        assert_eq!(
            jit.as_ref().ok(),
            Some(&expected),
            "unflagged FakeTagged union silently miscompiled type-pun in JIT: jit={jit:?}, clang={expected:?}"
        );
        assert_eq!(
            native.as_ref().ok(),
            Some(&expected),
            "unflagged FakeTagged union silently miscompiled type-pun in Native: native={native:?}, clang={expected:?}"
        );
    }
}

// =========================================================================
// 4. LP64 sizeof, typedef shadowing struct, 2D array typedefs, cast ambiguity
// =========================================================================

#[test]
fn lp64_sizeof_fn_ptr_and_2d_array_typedef_parity() {
    // Anonymous fn-ptr `sizeof(void (*)(int))` must either emit 8 or flag M_C_SIZEOF.
    let anon_fn_ptr = r#"
#include <stdio.h>
int main(void) {
    printf("%zu\n", sizeof(void (*)(int)));
    return 0;
}
"#;
    let anon_diags = port_diags(anon_fn_ptr);
    if !anon_diags.iter().any(|(c, _)| c == "M_C_SIZEOF") {
        assert_parity_all("lp64_anon_fn_ptr", anon_fn_ptr);
    }
    let src = r#"
#include <stdio.h>
#include <stdint.h>

typedef int (*cb_t)(int);
typedef struct Box Box;
struct Box { char c; cb_t fn; };
typedef uint8_t state_t[4][4];

static void xor_state(state_t *s, uint8_t k) {
    for (int r = 0; r < 4; r++) {
        for (int c = 0; c < 4; c++) {
            (*s)[r][c] ^= k;
        }
    }
}

static int sum_state(const state_t *s) {
    int total = 0;
    for (int r = 0; r < 4; r++) {
        for (int c = 0; c < 4; c++) {
            total += (*s)[r][c];
        }
    }
    return total;
}

int main(void) {
    uint8_t buf[16];
    for (int i = 0; i < 16; i++) buf[i] = (uint8_t)i;
    xor_state((state_t *)buf, 0x05);
    int total = sum_state((const state_t *)buf);
    printf("%zu,%zu,%zu,%zu,%d\n",
        sizeof(cb_t),
        sizeof(struct Box),
        sizeof(state_t),
        sizeof(state_t *),
        total);
    return 0;
}
"#;
    let rep = assert_parity_all("lp64_arr2d", src);
    assert!(rep.diag_counts.is_empty(), "unexpected diags: {rep:?}");
}

#[test]
fn sizeof_typedef_shadowing_struct_tag_matches_clang() {
    let src = r#"
#include <stdio.h>
typedef int Bar;
struct Bar { int a; double b; };
int main(void) {
    printf("%zu %zu\n", sizeof(Bar), sizeof(struct Bar));
    return 0;
}
"#;
    assert_parity_all("typedef_shadow_struct", src);
}

#[test]
fn wrong_ptr_cast_to_2d_array_typedef_must_flag() {
    let src = r#"
#include <stdint.h>
typedef uint8_t state_t[4][4];
void touch(state_t *s) { (*s)[0][0] = 1; }
void caller(int *ints) {
    touch((state_t *)ints);
}
"#;
    let root = fresh_dir("arr2d_bad_cast");
    let (rep, vm, jit, native) = run_slime_all_engines(&root, "arr2d_bad_cast", src);
    assert!(
        !rep.diag_counts.is_empty()
            || (vm.is_err() && jit.is_err() && native.is_err()),
        "casting int * to state_t * must flag diagnostic or fail compilation: rep={rep:?}, vm={vm:?}"
    );
}

#[test]
fn mul_double_deref_not_misread_as_cast() {
    let src = r#"
#include <stdio.h>
int main(void) {
    int a = 3;
    int b = 4;
    int *p = &b;
    int r = (a ** p) + 1;
    printf("%d\n", r);
    return 0;
}
"#;
    let root = fresh_dir("mul_deref_cast");
    let expected = run_clang_c11(&root, "mul_deref_cast", src);
    let (rep, vm, jit, native) = run_slime_all_engines(&root, "mul_deref_cast", src);
    assert_eq!(rep.parse_errors, 0, "parse errors on (a ** p): {rep:?}");
    if rep.diag_counts.is_empty() {
        assert_eq!(vm.as_ref().ok(), Some(&expected));
        assert_eq!(jit.as_ref().ok(), Some(&expected));
        assert_eq!(native.as_ref().ok(), Some(&expected));
    }
}

// =========================================================================
// 5. memset / memcpy / memmove
// =========================================================================

#[test]
fn memset_memcpy_memmove_overlap_both_directions_parity() {
    let src = r#"
#include <stdio.h>
#include <stdint.h>
#include <string.h>

struct Acc { int a; int b; };

static void copy_bytes(uint8_t *dst, const uint8_t *src, size_t n) {
    memcpy(dst, src, n);
}

int main(void) {
    struct Acc acc;
    acc.a = 99;
    acc.b = 77;
    memset(&acc, 0, sizeof(acc));

    uint8_t fwd[8] = {1, 2, 3, 4, 5, 6, 7, 8};
    memmove(fwd + 2, fwd, 5);

    uint8_t bwd[8] = {1, 2, 3, 4, 5, 6, 7, 8};
    memmove(bwd, bwd + 2, 5);

    uint8_t dst[4];
    uint8_t srcb[4] = {9, 8, 7, 6};
    copy_bytes(dst, srcb, 4);

    printf("%d,%d|%u,%u,%u,%u,%u,%u,%u,%u|%u,%u,%u,%u,%u,%u,%u,%u|%u,%u,%u,%u\n",
        acc.a, acc.b,
        fwd[0], fwd[1], fwd[2], fwd[3], fwd[4], fwd[5], fwd[6], fwd[7],
        bwd[0], bwd[1], bwd[2], bwd[3], bwd[4], bwd[5], bwd[6], bwd[7],
        dst[0], dst[1], dst[2], dst[3]);
    return 0;
}
"#;
    let rep = assert_parity_all("mem_ops_ok", src);
    assert!(rep.diag_counts.is_empty(), "unexpected diags: {rep:?}");
}

#[test]
fn memset_nonzero_and_oversized_stay_flagged() {
    let nonzero = r#"
#include <string.h>
struct S { int x; int y; };
void f(void) {
    struct S s;
    memset(&s, 0x5A, sizeof(s));
}
"#;
    assert!(
        has_diag(nonzero, "M_C_ALLOC"),
        "non-zero memset must stay flagged M_C_ALLOC: {:?}",
        port_diags(nonzero)
    );

    let oversize = r#"
#include <string.h>
struct S { int x; };
void f(void) {
    struct S s;
    memset(&s, 0, sizeof(s) + 8);
}
"#;
    assert!(
        has_diag(oversize, "M_C_ALLOC"),
        "oversized memset must stay flagged M_C_ALLOC: {:?}",
        port_diags(oversize)
    );

    let partial = r#"
#include <string.h>
struct S { int x; int y; };
void f(void) {
    struct S s;
    memset(&s, 0, sizeof(s) - 1);
}
"#;
    assert!(
        has_diag(partial, "M_C_ALLOC"),
        "partial memset must stay flagged M_C_ALLOC: {:?}",
        port_diags(partial)
    );
}

#[test]
fn memcpy_len_gt_buffer_traps_in_slime() {
    let src = r#"
#include <stdio.h>
#include <stdint.h>
#include <string.h>
int main(void) {
    uint8_t dst[4] = {0, 0, 0, 0};
    uint8_t big[8] = {1, 2, 3, 4, 5, 6, 7, 8};
    memcpy(dst, big, 8);
    printf("%u\n", (unsigned)dst[0]);
    return 0;
}
"#;
    let root = fresh_dir("memcpy_oob");
    let (_rep, vm, jit, native) = run_slime_all_engines(&root, "memcpy_oob", src);
    assert!(!vm.as_ref().is_ok_and(|(c, _)| *c == 0), "VM must trap on memcpy OOB: {vm:?}");
    assert!(!jit.as_ref().is_ok_and(|(c, _)| *c == 0), "JIT must trap on memcpy OOB: {jit:?}");
    assert!(!native.as_ref().is_ok_and(|(c, _)| *c == 0), "Native must trap on memcpy OOB: {native:?}");
}

// =========================================================================
// 6. Trailing cleanup goto vs nested / backward / error-only goto
// =========================================================================

#[test]
fn goto_trailing_cleanup_parity_and_negatives() {
    let ok = r#"
#include <stdio.h>
static int compute(int x) {
    int res = 0;
    if (x < 0) {
        res = -10;
        goto cleanup;
    }
    res = x * 3;
    if (x > 5) {
        res += 1;
        goto cleanup;
    }
    res += 2;
cleanup:
    res += 100;
    return res;
}
int main(void) {
    printf("%d,%d,%d\n", compute(-1), compute(3), compute(9));
    return 0;
}
"#;
    let rep = assert_parity_all("goto_cleanup_ok", ok);
    assert!(rep.diag_counts.is_empty(), "unexpected diags: {rep:?}");

    let backward = r#"
int f(int x) {
    int i = 0;
again:
    i += 1;
    if (i < x) goto again;
    return i;
}
"#;
    assert!(
        has_diag(backward, "M_C_GOTO"),
        "backward goto must stay flagged M_C_GOTO: {:?}",
        port_diags(backward)
    );

    let nested = r#"
int f(int x) {
    int i = 0;
    while (i < x) {
        if (i == 3) goto done;
        i += 1;
    }
done:
    return i;
}
"#;
    assert!(
        has_diag(nested, "M_C_GOTO"),
        "nested loop goto must stay flagged M_C_GOTO: {:?}",
        port_diags(nested)
    );

    let error_only_direct = r#"
int f(int x) {
    if (x < 0) goto err;
    return x + 1;
err:
    return -1;
}
"#;
    assert!(
        has_diag(error_only_direct, "M_C_GOTO"),
        "direct error-only goto must stay flagged M_C_GOTO: {:?}",
        port_diags(error_only_direct)
    );

    let error_only_block = r#"
int f(int x) {
    if (x < 0) goto err;
    { return x + 1; }
err:
    return -1;
}
"#;
    assert!(
        has_diag(error_only_block, "M_C_GOTO"),
        "block-wrapped error-only goto must stay flagged M_C_GOTO: {:?}",
        port_diags(error_only_block)
    );
}

#[test]
fn goto_trailing_cleanup_with_local_array_init_parity() {
    let src = r#"
#include <stdio.h>
static int sum_with_cleanup(int x) {
    int out = 0;
    if (x < 0) goto done;
    int arr[3] = {1, 2, x};
    out = arr[0] + arr[1] + arr[2];
done:
    return out + 10;
}
int main(void) {
    printf("%d,%d\n", sum_with_cleanup(-1), sum_with_cleanup(4));
    return 0;
}
"#;
    assert_parity_all("goto_cleanup_arr", src);
}

// =========================================================================
// 7. Scalar out-params: conditional write, aliasing, NULL, truthiness check
// =========================================================================

#[test]
fn scalar_out_param_conditional_and_null_and_alias() {
    let ok = r#"
#include <stdio.h>
static void maybe_add(int cond, int *out, int delta) {
    if (cond) {
        *out += delta;
    }
}
static void forward(int *out) {
    maybe_add(1, out, 5);
}
int main(void) {
    int x = 10;
    maybe_add(0, &x, 99);
    forward(&x);
    printf("%d\n", x);
    return 0;
}
"#;
    let rep = assert_parity_all("scalar_out_ok", ok);
    assert!(rep.diag_counts.is_empty(), "unexpected diags: {rep:?}");

    let null_arg = r#"
#include <stddef.h>
static void write_it(int *out) { *out = 42; }
void caller(void) { write_it(NULL); }
"#;
    assert!(
        has_diag(null_arg, "M_C_RAW_PTR"),
        "NULL passed to scalar out-param must stay flagged M_C_RAW_PTR: {:?}",
        port_diags(null_arg)
    );

    let explicit_null_check = r#"
#include <stddef.h>
void opt_write(int *out) {
    if (out != NULL) *out = 42;
}
"#;
    assert!(
        has_diag(explicit_null_check, "M_C_RAW_PTR"),
        "nullable scalar out-param with != NULL check must stay flagged M_C_RAW_PTR: {:?}",
        port_diags(explicit_null_check)
    );

    // Aliased pointers: must either emit M_C_RAW_PTR / reject, or match clang (12).
    let alias_src = r#"
#include <stdio.h>
static void add_both(int *a, int *b) {
    *a += 1;
    *b += *a;
}
int main(void) {
    int x = 5;
    add_both(&x, &x);
    printf("%d\n", x);
    return 0;
}
"#;
    let root = fresh_dir("scalar_alias");
    let expected = run_clang_c11(&root, "scalar_alias", alias_src);
    let (rep, vm, jit, native) = run_slime_all_engines(&root, "scalar_alias", alias_src);
    if rep.diag_counts.is_empty() {
        assert_eq!(vm.as_ref().ok(), Some(&expected), "aliased out-params silently wrong in VM: {vm:?}");
        assert_eq!(jit.as_ref().ok(), Some(&expected), "aliased out-params silently wrong in JIT: {jit:?}");
        assert_eq!(native.as_ref().ok(), Some(&expected), "aliased out-params silently wrong in Native: {native:?}");
    }
}

#[test]
fn scalar_out_param_truthiness_null_check_must_not_miscompile() {
    let src = r#"
#include <stdio.h>
static void set_if_nonnull(int *out, int v) {
    if (out) {
        *out = v;
    }
}
int main(void) {
    int x = 0;
    set_if_nonnull(&x, 42);
    printf("%d\n", x);
    return 0;
}
"#;
    let root = fresh_dir("scalar_truthy_null");
    let expected = run_clang_c11(&root, "scalar_truthy_null", src);
    let (rep, vm, jit, native) = run_slime_all_engines(&root, "scalar_truthy_null", src);
    if rep.diag_counts.is_empty() {
        assert_eq!(
            vm.as_ref().ok(),
            Some(&expected),
            "if (out) misclassified as scalar borrow in VM: vm={vm:?}, clang={expected:?}, rep={rep:?}"
        );
        assert_eq!(
            jit.as_ref().ok(),
            Some(&expected),
            "if (out) misclassified as scalar borrow in JIT: jit={jit:?}, clang={expected:?}"
        );
        assert_eq!(
            native.as_ref().ok(),
            Some(&expected),
            "if (out) misclassified as scalar borrow in Native: native={native:?}, clang={expected:?}"
        );
    }
}

#[test]
fn ro_record_alias_mutation_must_not_miscompile() {
    let src = r#"
#include <stdio.h>
struct Pair { int x; int y; };
int main(void) {
    struct Pair s = { 1, 2 };
    const struct Pair *p = &s;
    s.x = 99;
    printf("%d\n", p->x);
    return 0;
}
"#;
    let root = fresh_dir("ro_rec_alias");
    let expected = run_clang_c11(&root, "ro_rec_alias", src);
    let (rep, vm, jit, native) = run_slime_all_engines(&root, "ro_rec_alias", src);
    assert!(
        !rep.diag_counts.is_empty()
            || (vm.as_ref().ok() == Some(&expected)
                && jit.as_ref().ok() == Some(&expected)
                && native.as_ref().ok() == Some(&expected)),
        "const struct * snapshot copy silently stale: rep={rep:?}, vm={vm:?}, jit={jit:?}, native={native:?}, clang={expected:?}"
    );
}
