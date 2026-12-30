//! Blind adversarial review tests for P04 header binding and runtime contract binding generator.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::process::Command;

use slime_interop::{bind_header, BindOptions, CType, TargetAbi};

#[test]
fn bind_rejects_invalid_json_and_handles_anonymous_and_long_widths() {
    let err = slime_interop::parse_clang_ast_json(
        r#"{"kind":"TranslationUnitDecl","inner":[]} garbage"#,
        "a.h",
        "pkg",
        TargetAbi::NATIVE64,
        false,
    );
    assert!(err.is_err(), "trailing JSON garbage must be rejected");

    let err2 = slime_interop::parse_clang_ast_json(
        r#"{"kind":"TranslationUnitDecl","inner":[{"x":"\uD800"}]}"#,
        "a.h",
        "pkg",
        TargetAbi::NATIVE64,
        false,
    );
    assert!(err2.is_err(), "unpaired surrogate must be rejected");

    let dir = std::env::temp_dir().join(format!("p04_review_bind_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("sub")).unwrap();
    fs::write(dir.join("sub/api.h"), "int leaked_from_sub(int x);\n").unwrap();
    let hdr = dir.join("api.h");
    fs::write(
        &hdr,
        r#"
#include "sub/api.h"
#include <stdint.h>
#define CHAIN_0 1
#define CHAIN_1 (CHAIN_0 + 1)
#define CHAIN_2 (CHAIN_1 * 2)
#define BIN_VAL 0b1010
#define TERN_VAL (1 ? (uint32_t)7 : (9 / 0))
typedef struct { int a; long b; } AnonCfg;
typedef union { int i; float f; } AnonVal;
int take_cfg(const AnonCfg *cfg, AnonVal *out);
int my_varfn(const char *fmt, ...);
"#,
    )
    .unwrap();

    let mut opts_win = BindOptions::new(&hdr, "winpkg", dir.join("out_win"));
    opts_win.target_abi = TargetAbi::NATIVE64;
    opts_win.target_triple = Some("x86_64-pc-windows-msvc".to_owned());
    let bound_win = bind_header(&opts_win).unwrap();
    assert!(
        bound_win.header.functions.iter().all(|f| f.name != "leaked_from_sub"),
        "sub/api.h must not leak into api.h"
    );
    let cfg_win = bound_win.header.structs.iter().find(|s| s.name == "AnonCfg").unwrap();
    let b_win = cfg_win.fields.iter().find(|f| f.name == "b").unwrap();
    assert_eq!(b_win.ty, CType::I32, "LLP64 long must be i32");

    let bin = bound_win.header.constants.iter().find(|c| c.name == "BIN_VAL").unwrap();
    assert_eq!(bin.value, 10);
    let c2 = bound_win.header.constants.iter().find(|c| c.name == "CHAIN_2").unwrap();
    assert_eq!(c2.value, 4);
    assert!(bound_win.header.structs.iter().any(|s| s.name == "AnonVal" && s.is_union));
    assert!(bound_win.header.skipped.iter().any(|s| s.name == "my_varfn" && s.reason.contains("fmt")));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn gen_slime_binding_const_double_pointer_soundness() {
    let script = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../runtime/contracts/gen_slime_binding.py"
    );
    let py = format!(
        "import importlib.util, sys\n\
         spec = importlib.util.spec_from_file_location('gsb', {script:?})\n\
         m = importlib.util.module_from_spec(spec); spec.loader.exec_module(m)\n\
         t = m.Types()\n\
         r1 = m._map_type(t, 'const char **')\n\
         r2 = m._map_type(t, 'const char * const *')\n\
         print(f'r1={{r1}} r2={{r2}}')\n\
         assert r1 == 'MutPtr<Ptr<u8>>', f'const char ** mapped to {{r1}} (expected MutPtr<Ptr<u8>>)'\n\
         assert r2 == 'Ptr<Ptr<u8>>', f'const char * const * mapped to {{r2}} (expected Ptr<Ptr<u8>>)'\n"
    );
    let out = Command::new("python3").args(["-c", &py]).output().unwrap();
    assert!(
        out.status.success(),
        "DEFECT: gen_slime_binding.py mis-assigns constness on multi-level pointers:\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
