//! Tests for Z02 Wave 1J: real LP64 C `sizeof` evaluation (with opaque/union
//! negative controls) and newer Blood v0.0.27 parser constructs.

use slime_port::{port_source, SourceLang};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

#[test]
fn c_sizeof_computes_lp64_layouts_and_flags_opaque_or_union() {
    let src = r#"
#include <stdint.h>
#define BUF_LEN 16

struct Padded {
    uint8_t tag;
    uint32_t value;
    uint8_t tail;
};

struct Opaque;
union Bits { int32_t i; float f; };
typedef struct Padded PaddedAlias;

size_t known_sizes(void) {
    uint8_t buf[BUF_LEN];
    struct Padded p;
    return sizeof(uint8_t)
         + sizeof(uint16_t)
         + sizeof(uint32_t)
         + sizeof(uint64_t)
         + sizeof(double)
         + sizeof(int *)
         + sizeof(struct Padded)
         + sizeof(PaddedAlias)
         + sizeof(buf)
         + sizeof(p);
}

size_t unknown_sizes(void) {
    return sizeof(struct Opaque) + sizeof(union Bits) + sizeof(long double);
}
"#;
    let m = port_source(SourceLang::C, src, "sizes.c", false).expect("port c");
    let known_fn = m.functions.iter().find(|f| f.name == "known_sizes").expect("known_sizes");
    assert!(
        known_fn.clean && !known_fn.diag_codes.iter().any(|c| c == "M_C_SIZEOF"),
        "expected known_sizes clean without M_C_SIZEOF, got {:?}\n{}",
        known_fn.diag_codes,
        m.slime_source
    );
    for expected in [
        "1usize /* sizeof(uint8_t) */",
        "2usize /* sizeof(uint16_t) */",
        "4usize /* sizeof(uint32_t) */",
        "8usize /* sizeof(uint64_t) */",
        "8usize /* sizeof(double) */",
        "8usize /* sizeof(int *) */",
        "12usize /* sizeof(struct Padded) */",
        "12usize /* sizeof(PaddedAlias) */",
        "16usize /* sizeof(buf) */",
        "12usize /* sizeof(p) */",
    ] {
        assert!(
            m.slime_source.contains(expected),
            "missing `{expected}` in:\n{}",
            m.slime_source
        );
    }

    let unk_fn = m.functions.iter().find(|f| f.name == "unknown_sizes").expect("unknown_sizes");
    assert!(!unk_fn.clean, "opaque/union/long double sizeof must stay flagged");
    assert!(
        unk_fn.diag_codes.iter().any(|c| c == "M_C_SIZEOF"),
        "expected M_C_SIZEOF on unknown_sizes, got {:?}",
        unk_fn.diag_codes
    );
    assert_eq!(
        m.diagnostics.iter().filter(|d| d.code == "M_C_SIZEOF").count(),
        3,
        "expected 3 M_C_SIZEOF diags, got {:?}",
        m.diagnostics
    );

    // Cross-check the exact LP64 sum against clang on this host.
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("z02_sizeof_oracle");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).expect("mkdir");
    let c_path = tmp.join("oracle.c");
    let bin_path = tmp.join("oracle");
    let oracle_src = r#"
#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#define BUF_LEN 16
struct Padded { uint8_t tag; uint32_t value; uint8_t tail; };
typedef struct Padded PaddedAlias;
int main(void) {
    uint8_t buf[BUF_LEN];
    struct Padded p;
    size_t sum = sizeof(uint8_t) + sizeof(uint16_t) + sizeof(uint32_t) + sizeof(uint64_t)
               + sizeof(double) + sizeof(int *) + sizeof(struct Padded) + sizeof(PaddedAlias)
               + sizeof(buf) + sizeof(p);
    printf("%zu", sum);
    return 0;
}
"#;
    fs::write(&c_path, oracle_src).expect("write oracle.c");
    assert!(Command::new("clang")
        .args(["-std=c11", "-O2"])
        .arg(&c_path)
        .arg("-o")
        .arg(&bin_path)
        .status()
        .expect("clang")
        .success());
    let out = Command::new(&bin_path).output().expect("run oracle");
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout), "83");
    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn blood_v027_syntax_parses_while_keeping_unsafe_and_malformed_controls() {
    let src = r#"
#[cfg(unix)]
pub(crate) struct Matrix<T> where T: Copy {
    pub rows: Vec<Vec<T>>,
    pub marker: i32,
}

pub enum Maybe<T> {
    Just(T),
    Empty,
}

trait Measurable {
    fn size(self) -> usize;
}

effect Logger {
    op log(msg: str) -> ();
}

impl<T> Matrix<T> where T: Copy {
    pub fn count(&self) -> usize / { Logger } {
        let mut n = 0usize;
        let f = |x: usize| x + 1usize;
        n = f(n);
        n
    }
}

pub fn pick(x: i32) -> i32 {
    match x {
        v if v > 0 => v as i32,
        _ => 0,
    }
}

pub fn pick_opt(v: Option<Vec<i32>>, w: Option<i32>) -> i32 {
    let a = if let Some(xs) = v {
        xs.len() as i32
    } else if let Some(y) = w {
        y
    } else {
        0
    };
    let b = if false {
        1
    } else if let Some(z) = w {
        z
    } else {
        0
    };
    let _c = make<Vec<i32>>();
    a + b
}
"#;
    let m = port_source(SourceLang::Blood, src, "v027.blood", false).expect("parse blood v027");
    assert!(m.slime_source.contains("struct Matrix<T>"));
    assert!(m.slime_source.contains("fn count"));
    assert!(m.slime_source.contains("fn pick"));
    assert!(m.slime_source.contains("fn pick_opt"));
    assert!(
        m.diagnostics.iter().any(|d| d.code == "M_BLOOD_UNSUPPORTED"),
        "trait/effect must remain flagged honestly: {:?}",
        m.diagnostics
    );

    // Negative controls: malformed syntax and malformed `if let` must still fail closed.
    let err = port_source(SourceLang::Blood, "pub(crate) fn bad( { }", "bad.blood", false)
        .expect_err("malformed Blood must still be rejected");
    assert!(err.to_string().contains("blood"));
    let err2 = port_source(
        SourceLang::Blood,
        "pub fn bad_if_let() -> i32 { let a = if let Some(x) = v { x } else 0; a }",
        "bad_if_let.blood",
        false,
    )
    .expect_err("malformed else after if let must fail closed");
    assert!(err2.to_string().contains("blood"));
}
