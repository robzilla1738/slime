//! Z02 Helium-3 C11 frontend & open20 parity tests.
//!
//! Verifies C11 preprocessing, header compatibility, tagged discriminated unions,
//! scalar out-parameters, typedef 2D byte-array pointers, pure byte-slice `void *`,
//! `memset`/`memcpy`/`memmove`, structured cleanup `goto`, `sizeof` with fn-ptr
//! fields, `fprintf(stdout, ...)`, prefix `++`/`--` & `arr[i++]`, `const unsigned char *`,
//! and live `clang -std=c11` parity across VM, JIT, and Native — including real
//! unmodified `open20_c` repos when cached locally.

use slime_port::{port_package, port_source, PortOptions, SourceLang};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn find_slime_bin() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("SLIME_BIN") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    None
}

fn tmpdir(tag: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("helium3_c_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir tmpdir");
    d
}

fn run_clang(dir: &Path, name: &str, c_src: &str) -> String {
    let cf = dir.join(format!("{name}.c"));
    let cb = dir.join(format!("{name}_bin"));
    fs::write(&cf, c_src).expect("write c");
    let cc = Command::new("clang")
        .args(["-std=c11", "-O2"])
        .arg(&cf)
        .args(["-o"])
        .arg(&cb)
        .output()
        .expect("clang");
    assert!(
        cc.status.success(),
        "clang failed for {name}:\n{}",
        String::from_utf8_lossy(&cc.stderr)
    );
    let out = Command::new(&cb).output().expect("run clang bin");
    assert!(out.status.success(), "clang bin failed for {name}");
    String::from_utf8(out.stdout).expect("utf8 stdout")
}

fn run_slime_3engines(slime: &Path, dir: &Path, name: &str, slime_src: &str, expected: &str) {
    let sf = dir.join(format!("{name}.slime"));
    fs::write(&sf, slime_src).expect("write slime");
    for backend in ["vm", "jit", "native"] {
        let out = Command::new(slime)
            .args(["run", "--backend", backend, "--no-record"])
            .arg(&sf)
            .output()
            .expect("slime run");
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success(),
            "[{name}][{backend}] failed:\n{stderr}\n--- slime ---\n{slime_src}"
        );
        assert_eq!(
            stdout.as_ref(),
            expected,
            "[{name}][{backend}] mismatch vs clang\n--- slime ---\n{slime_src}"
        );
    }
}

#[test]
fn c11_preprocessor_headers_macros_and_designators_match_clang() {
    let d = tmpdir("pp");
    let src_dir = d.join("src");
    let inc_dir = d.join("include");
    fs::create_dir_all(&src_dir).expect("mkdir src");
    fs::create_dir_all(&inc_dir).expect("mkdir inc");
    fs::write(
        inc_dir.join("defs.h"),
        r#"#pragma once
#define BASE_VAL 10
#define TEMP_X 999
#undef TEMP_X
#ifdef TEMP_X
#error "undef failed"
#endif
#if defined(BASE_VAL) && (BASE_VAL == 10) && (UINTPTR_MAX >= 0xFFFFFFFFULL)
#define ACTIVE_FLAG 7
#else
#define ACTIVE_FLAG 0
#endif
#define MAKE_VAL(a, b) ((a) + (b))
#define PASTE(x, y) x##y
#define STR(x) #x
typedef struct Node Node;
struct Node {
    int (*eval)(int a, int b);
    int base;
};
"#,
    )
    .expect("write defs.h");
    let c_main = r#"#include <stdio.h>
#include <stdint.h>
#include <inttypes.h>
#include "defs.h"
static int eval_node(int a, int b) { return a + b; }
int main(void) {
    int PASTE(va, l) = MAKE_VAL(BASE_VAL, ACTIVE_FLAG);
    int arr[4] = { [2] = 42, [0] = 5 };
    char word[] = "hi";
    enum { K_A = 3, K_B = 9 } k = K_B;
    Node node = { eval_node, 100 };
    uint64_t big = 1234567890123ULL;
    fprintf(stdout, "%d,%d,%d,%d,%c,%s,%" PRIu64 ",%-5s,%zu\n",
        val, arr[0], arr[2], k, word[1], STR(ok), big, "ab", sizeof(struct Node));
    return 0;
}
"#;
    fs::write(src_dir.join("main.c"), c_main).expect("write main.c");

    // Compile C oracle with -Iinclude.
    let c_bin = d.join("pp_oracle");
    let cc = Command::new("clang")
        .args(["-std=c11", "-O2", "-I"])
        .arg(&inc_dir)
        .arg(src_dir.join("main.c"))
        .args(["-o"])
        .arg(&c_bin)
        .output()
        .expect("clang");
    assert!(cc.status.success(), "{}", String::from_utf8_lossy(&cc.stderr));
    let expected = String::from_utf8(Command::new(&c_bin).output().expect("run").stdout).expect("utf8");

    let out_dir = d.join("out");
    let rep = port_package(SourceLang::C, &d, &out_dir, &PortOptions::default()).expect("port");
    assert_eq!(rep.parse_errors, 0, "{rep:?}");
    let main_slime = fs::read_to_string(out_dir.join("src/main.slime")).expect("read main.slime");
    assert!(
        main_slime.contains("16usize /* sizeof(struct Node) */"),
        "expected LP64 sizeof(struct Node)=16 (fn_ptr + int + pad):\n{main_slime}"
    );
    assert!(rep.diag_counts.is_empty(), "unexpected diags: {rep:?}\n{main_slime}");
    if let Some(slime) = find_slime_bin() {
        let pkg_out = Command::new(&slime)
            .args(["run", "--no-record"])
            .arg(&out_dir)
            .output()
            .expect("slime run pkg");
        assert!(
            pkg_out.status.success(),
            "slime run pkg failed:\n{}\n--- main.slime ---\n{main_slime}",
            String::from_utf8_lossy(&pkg_out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&pkg_out.stdout), expected);
    }
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn c_scalar_out_mem_cleanup_and_array_ptr_match_clang() {
    let d = tmpdir("features");
    let c_src = r#"
#include <stdint.h>
#include <stdbool.h>
#include <stdio.h>
#include <string.h>

typedef uint8_t mat2_t[2][2];

struct Box1 { int32_t x; };

static void bump_scalar(int32_t *out, int32_t delta) {
    *out += delta;
}

static void fill_mat(mat2_t *m, uint8_t base) {
    (*m)[0][0] = base;
    (*m)[0][1] = (uint8_t)(base + 1u);
    (*m)[1][0] = (uint8_t)(base + 2u);
    (*m)[1][1] = (uint8_t)(base + 3u);
}

static uint8_t sum_bytes_void(const void *p, size_t n) {
    const unsigned char *b = (const unsigned char *)p;
    uint8_t s = 0u;
    for (size_t i = 0; i < n; ++i) {
        s = (uint8_t)(s + b[i]);
    }
    return s;
}

static void set_box1(struct Box1 *b, int32_t v) {
    b->x = v;
}

static int32_t cleanup_sum(int32_t x) {
    int32_t acc = 0;
    if (x < 0) {
        acc = 100;
        goto cleanup;
    }
    acc = x * 2;
cleanup:
    acc += 5;
    return acc;
}

int main(void) {
    struct Box1 z;
    memset(&z, 0, sizeof(z));
    z.x = 10;
    bump_scalar(&z.x, 7);

    uint8_t buf[4] = { 0, 0, 0, 0 };
    fill_mat((mat2_t *)buf, 3u);
    uint8_t dst[4] = { 0, 0, 0, 0 };
    memcpy(dst, buf, 4);
    memmove(dst + 0, dst, 4);

    struct Box1 b1[1];
    set_box1(b1, 33);

    int32_t arr[3] = { 1, 2, 3 };
    int32_t pre = 5;
    int32_t pv = ++pre;
    int32_t av = arr[1]++;

    int32_t zero_f = (int32_t)(0. == 0.0);
    int32_t c1 = cleanup_sum(-1);
    int32_t c2 = cleanup_sum(4);
    printf("%d,%u,%d,%d,%d,%d,%d,%d,%d,%d\n",
        z.x, sum_bytes_void(dst, 4), b1->x, pv, av, arr[1], zero_f, c1, c2, (int)!(0));
    return 0;
}
"#;
    let expected = run_clang(&d, "features", c_src);
    let m = port_source(SourceLang::C, c_src, "features.c", false).expect("port c");
    assert!(
        m.diagnostics.is_empty(),
        "unexpected diags: {:?}\n{}",
        m.diagnostics,
        m.slime_source
    );
    if let Some(slime) = find_slime_bin() {
        run_slime_3engines(&slime, &d, "features", &m.slime_source, &expected);
    }
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn negative_controls_remain_honestly_flagged() {
    let c_src = r#"
union RawPun { int i; float f; };
struct Untagged { union RawPun r; };
struct TaggedUnion { int tag; union { int i; int j; } u; };
int use_raw_union(struct Untagged u) { return u.r.i; }
int use_tagged_union(struct TaggedUnion t) { return t.u.i; }
int use_raw_void(void *p) { return p != 0 ? 1 : 0; }
int error_only_goto(int x) {
    if (x < 0) goto fail;
    return x;
fail:
    return -1;
}
int nested_loop_goto(int n) {
    int i = 0;
    for (i = 0; i < n; i++) {
        if (i == 2) goto done;
    }
done:
    return i;
}
int alias_plus_step(unsigned char *buf, int n) {
    unsigned char *p = buf;
    buf += n;
    return p[0] + buf[0];
}
"#;
    let m = port_source(SourceLang::C, c_src, "neg.c", false).expect("port neg");
    for (fn_name, code) in [
        ("use_raw_union", "M_C_UNION"),
        ("use_tagged_union", "M_C_UNION"),
        ("use_raw_void", "M_C_RAW_PTR"),
        ("error_only_goto", "M_C_GOTO"),
        ("nested_loop_goto", "M_C_GOTO"),
        ("alias_plus_step", "M_C_RAW_PTR"),
    ] {
        let rec = m.functions.iter().find(|f| f.name == fn_name).expect("fn rec");
        assert!(!rec.clean, "{fn_name} must stay dirty");
        assert!(
            rec.diag_codes.iter().any(|c| c == code),
            "{fn_name} missing {code}: {:?}",
            rec.diag_codes
        );
    }
}

#[test]
fn open20_real_tiny_aes_ecb_ctr_and_pcg_match_clang_when_cached() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let cache_root = [
        manifest_dir.join("../../.slime-local/cache/open20/c"),
        manifest_dir.join("../../../../cache/open20/c"),
    ]
    .into_iter()
    .find(|p| p.is_dir())
    .unwrap_or_else(|| manifest_dir.join("../../.slime-local/cache/open20/c"));
    if !cache_root.is_dir() {
        eprintln!("skipping live open20 cache check: {} not present", cache_root.display());
        return;
    }
    let Some(slime) = find_slime_bin() else {
        eprintln!("skipping live open20 check: SLIME_BIN not set");
        return;
    };
    let d = tmpdir("open20_live");

    // 1. Live unmodified tiny-AES-c AES-128 ECB + CBC-decrypt + CTR
    //    (excluding AES_CBC_encrypt_buffer which aliases `Iv = buf`).
    let aes_dir = cache_root.join("tiny-AES-c");
    let aes_out = d.join("aes_pkg");
    let rep = port_package(SourceLang::C, &aes_dir, &aes_out, &PortOptions::default()).expect("port aes");
    assert_eq!(rep.parse_errors, 0);
    assert!(
        rep.clean_prod_pct() >= 85.0,
        "expected tiny-AES-c >= 85%, got {:.2}%",
        rep.clean_prod_pct()
    );
    let aes_slime_full = fs::read_to_string(aes_out.join("src/aes.slime")).expect("read aes.slime");
    let aes_hdr = fs::read_to_string(aes_out.join("src/c_headers/aes_h.slime")).expect("read aes_h.slime");
    // Strip the single honestly-flagged AES_CBC_encrypt_buffer function and inline AES_ctx for single-file execution.
    let mut aes_clean = String::new();
    let mut skip_cbc = false;
    let mut brace_depth = 0isize;
    for line in aes_slime_full.lines() {
        if line.starts_with("use crate.c_headers.") {
            continue;
        }
        if line.starts_with("pub fn AES_CBC_encrypt_buffer(") {
            skip_cbc = true;
            brace_depth = 0;
        }
        if skip_cbc {
            brace_depth += line.chars().filter(|&c| c == '{').count() as isize;
            brace_depth -= line.chars().filter(|&c| c == '}').count() as isize;
            if brace_depth <= 0 && line.contains('}') {
                skip_cbc = false;
            }
            continue;
        }
        aes_clean.push_str(line);
        aes_clean.push('\n');
    }
    let driver = format!(
        "{aes_hdr}\n{aes_clean}\npub fn main() uses {{ Console }} {{\n\
         let key: [u8; 16] = [0x2bu8,0x7eu8,0x15u8,0x16u8,0x28u8,0xaeu8,0xd2u8,0xa6u8,0xabu8,0xf7u8,0x15u8,0x88u8,0x09u8,0xcfu8,0x4fu8,0x3cu8]\n\
         let mut ctx: AES_ctx = AES_ctx {{ RoundKey: [0u8; 176], Iv: [0u8; 16] }}\n\
         AES_init_ctx(mut ctx, key[0usize..16usize])\n\
         let mut blk: [u8; 16] = [0x6bu8,0xc1u8,0xbeu8,0xe2u8,0x2eu8,0x40u8,0x9fu8,0x96u8,0xe9u8,0x3du8,0x7eu8,0x11u8,0x73u8,0x93u8,0x17u8,0x2au8]\n\
         AES_ECB_encrypt(ctx, mut blk[0usize..16usize])\n\
         for i in 0usize..16usize {{ print(\"{{blk[i]:02x}}\") }}\n\
         println(\"\")\n\
         AES_ECB_decrypt(ctx, mut blk[0usize..16usize])\n\
         for i in 0usize..16usize {{ print(\"{{blk[i]:02x}}\") }}\n\
         println(\"\")\n\
         let iv: [u8; 16] = [0x00u8,0x01u8,0x02u8,0x03u8,0x04u8,0x05u8,0x06u8,0x07u8,0x08u8,0x09u8,0x0au8,0x0bu8,0x0cu8,0x0du8,0x0eu8,0x0fu8]\n\
         AES_ctx_set_iv(mut ctx, iv[0usize..16usize])\n\
         let mut cbc: [u8; 32] = [\
           0x76u8,0x49u8,0xabu8,0xacu8,0x81u8,0x19u8,0xb2u8,0x46u8,0xceu8,0xe9u8,0x8eu8,0x9bu8,0x12u8,0xe9u8,0x19u8,0x7du8,\
           0x50u8,0x86u8,0xcbu8,0x9bu8,0x50u8,0x72u8,0x19u8,0xeeu8,0x95u8,0xdbu8,0x11u8,0x3au8,0x91u8,0x76u8,0x78u8,0xb2u8\
         ]\n\
         AES_CBC_decrypt_buffer(mut ctx, mut cbc[0usize..32usize], 32usize)\n\
         for i in 0usize..32usize {{ print(\"{{cbc[i]:02x}}\") }}\n\
         println(\"\")\n\
         let nonce: [u8; 16] = [0xf0u8,0xf1u8,0xf2u8,0xf3u8,0xf4u8,0xf5u8,0xf6u8,0xf7u8,0xf8u8,0xf9u8,0xfau8,0xfbu8,0xfcu8,0xfdu8,0xfeu8,0xffu8]\n\
         AES_ctx_set_iv(mut ctx, nonce[0usize..16usize])\n\
         AES_CTR_xcrypt_buffer(mut ctx, mut cbc[0usize..32usize], 32usize)\n\
         for i in 0usize..32usize {{ print(\"{{cbc[i]:02x}}\") }}\n\
         println(\"\")\n}}\n"
    );
    let c_oracle_src = r#"
#include <stdio.h>
#include <stdint.h>
#include "aes.h"
int main(void) {
    uint8_t key[16] = {0x2b,0x7e,0x15,0x16,0x28,0xae,0xd2,0xa6,0xab,0xf7,0x15,0x88,0x09,0xcf,0x4f,0x3c};
    struct AES_ctx ctx;
    AES_init_ctx(&ctx, key);
    uint8_t blk[16] = {0x6b,0xc1,0xbe,0xe2,0x2e,0x40,0x9f,0x96,0xe9,0x3d,0x7e,0x11,0x73,0x93,0x17,0x2a};
    AES_ECB_encrypt(&ctx, blk);
    for (int i = 0; i < 16; i++) printf("%02x", blk[i]);
    printf("\n");
    AES_ECB_decrypt(&ctx, blk);
    for (int i = 0; i < 16; i++) printf("%02x", blk[i]);
    printf("\n");
    uint8_t iv[16] = {0x00,0x01,0x02,0x03,0x04,0x05,0x06,0x07,0x08,0x09,0x0a,0x0b,0x0c,0x0d,0x0e,0x0f};
    AES_ctx_set_iv(&ctx, iv);
    uint8_t cbc[32] = {
        0x76,0x49,0xab,0xac,0x81,0x19,0xb2,0x46,0xce,0xe9,0x8e,0x9b,0x12,0xe9,0x19,0x7d,
        0x50,0x86,0xcb,0x9b,0x50,0x72,0x19,0xee,0x95,0xdb,0x11,0x3a,0x91,0x76,0x78,0xb2
    };
    AES_CBC_decrypt_buffer(&ctx, cbc, 32);
    for (int i = 0; i < 32; i++) printf("%02x", cbc[i]);
    printf("\n");
    uint8_t nonce[16] = {0xf0,0xf1,0xf2,0xf3,0xf4,0xf5,0xf6,0xf7,0xf8,0xf9,0xfa,0xfb,0xfc,0xfd,0xfe,0xff};
    AES_ctx_set_iv(&ctx, nonce);
    AES_CTR_xcrypt_buffer(&ctx, cbc, 32);
    for (int i = 0; i < 32; i++) printf("%02x", cbc[i]);
    printf("\n");
    return 0;
}
"#;
    let oracle_c = d.join("aes_oracle.c");
    let oracle_bin = d.join("aes_oracle");
    fs::write(&oracle_c, c_oracle_src).expect("write aes oracle");
    let cc = Command::new("clang")
        .args(["-std=c11", "-O2", "-I"])
        .arg(&aes_dir)
        .arg(&oracle_c)
        .arg(aes_dir.join("aes.c"))
        .args(["-o"])
        .arg(&oracle_bin)
        .output()
        .expect("clang aes");
    assert!(cc.status.success(), "{}", String::from_utf8_lossy(&cc.stderr));
    let expected = String::from_utf8(Command::new(&oracle_bin).output().expect("run aes").stdout).expect("utf8");
    // NIST SP 800-38A F.1.1 AES-128 ECB test vector sanity check.
    assert!(
        expected.starts_with("3ad77bb40d7a3660a89ecaf32466ef97\n"),
        "unexpected NIST vector: {expected}"
    );
    run_slime_3engines(&slime, &d, "tiny_aes_ecb", &driver, &expected);

    // 2. Live unmodified pcg-c-basic pcg_basic.c.
    let pcg_dir = cache_root.join("pcg-c-basic");
    let pcg_out = d.join("pcg_pkg");
    let pcg_rep = port_package(SourceLang::C, &pcg_dir, &pcg_out, &PortOptions::default()).expect("port pcg");
    assert_eq!(pcg_rep.parse_errors, 0);
    let pcg_hdr = fs::read_to_string(pcg_out.join("src/c_headers/pcg_basic_h.slime")).expect("read pcg hdr");
    let pcg_src = fs::read_to_string(pcg_out.join("src/pcg_basic.slime"))
        .expect("read pcg_basic.slime")
        .lines()
        .filter(|l| !l.starts_with("use crate.c_headers."))
        .collect::<Vec<_>>()
        .join("\n");
    let pcg_driver = format!(
        "{pcg_hdr}\n{pcg_src}\npub fn main() uses {{ Console }} {{\n\
         let mut rng: pcg32_random_t = pcg32_random_t {{ state: 0u64, inc: 0u64 }}\n\
         pcg32_srandom_r(mut rng, 42u64, 54u64)\n\
         for i in 0usize..6usize {{ println(\"{{pcg32_random_r(mut rng):08x}}\") }}\n}}\n"
    );
    let pcg_c_oracle = r#"
#include <stdio.h>
#include "pcg_basic.h"
int main(void) {
    pcg32_random_t rng;
    pcg32_srandom_r(&rng, 42u, 54u);
    for (int i = 0; i < 6; i++) printf("%08x\n", pcg32_random_r(&rng));
    return 0;
}
"#;
    let pcg_oc = d.join("pcg_oracle.c");
    let pcg_ob = d.join("pcg_oracle");
    fs::write(&pcg_oc, pcg_c_oracle).expect("write pcg oracle");
    let cc2 = Command::new("clang")
        .args(["-std=c11", "-O2", "-I"])
        .arg(&pcg_dir)
        .arg(&pcg_oc)
        .arg(pcg_dir.join("pcg_basic.c"))
        .args(["-o"])
        .arg(&pcg_ob)
        .output()
        .expect("clang pcg");
    assert!(cc2.status.success(), "{}", String::from_utf8_lossy(&cc2.stderr));
    let pcg_expected = String::from_utf8(Command::new(&pcg_ob).output().expect("run pcg").stdout).expect("utf8");
    run_slime_3engines(&slime, &d, "pcg_basic", &pcg_driver, &pcg_expected);

    let _ = fs::remove_dir_all(&d);
}
