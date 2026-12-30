//! Proof-first failing tests and passing controls for P04 (durable foreign boundary).

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use slime_interop::{
    bind_header, emit_c_header, emit_slime_c_header, parse_clang_ast_json, AbiField, AbiFunc,
    AbiParam, AbiStruct, AbiType, BindOptions, CEmitOptions, ExportModule, OpaqueHandle, TargetAbi,
};

fn temp_dir(label: &str) -> PathBuf {
    let dir = env::temp_dir().join(format!(
        "slime_p04_proof_{label}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn control_valid_c11_header_round_trips_struct_and_str() {
    let mut m = ExportModule::new("p04_ctrl");
    let pt = m.add_struct(AbiStruct {
        name: "Point".to_owned(),
        fields: vec![
            AbiField { name: "x".to_owned(), ty: AbiType::F32, doc: None },
            AbiField { name: "y".to_owned(), ty: AbiType::F32, doc: None },
        ],
        doc: None,
    });
    m.add_function(AbiFunc {
        name: "label_point".to_owned(),
        export_symbol: "slime_p04_label_point".to_owned(),
        params: vec![
            AbiParam { name: "p".to_owned(), ty: AbiType::Struct(pt) },
            AbiParam { name: "name".to_owned(), ty: AbiType::Str },
        ],
        ret: AbiType::I32,
        no_alloc: true,
        doc: None,
    });
    let hdr = emit_c_header(&m, &CEmitOptions::default()).expect("valid header");
    assert!(hdr.contains("typedef struct Point"));
    assert!(hdr.contains("SlimeStr"));
}

#[test]
fn control_bind_simple_named_struct_and_macro() {
    let dir = temp_dir("ctrl_bind");
    let hdr = dir.join("simple.h");
    fs::write(
        &hdr,
        "#define SIMPLE_VAL 42\nstruct SimplePair { int a; int b; };\nint simple_add(int a, int b);\n",
    )
    .expect("write header");
    let opts = BindOptions::new(&hdr, "simple_sys", dir.join("out"));
    let res = bind_header(&opts).expect("bind simple.h");
    assert!(res.header.structs.iter().any(|s| s.name == "SimplePair" && !s.is_opaque));
    assert!(res.header.constants.iter().any(|c| c.name == "SIMPLE_VAL" && c.value == 42));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn defect_array_layout_silently_saturates_on_overflow() {
    let m = ExportModule::new("overflow_mod");
    let huge = AbiType::Array(Box::new(AbiType::U64), usize::MAX);
    assert!(
        m.layout_of(&huge, TargetAbi::NATIVE64).is_err(),
        "oversized array layout must return Err rather than silently saturating"
    );
}

#[test]
fn defect_mangled_tuple_collision_silently_drops_type() {
    let mut m = ExportModule::new("mangle_clash");
    let a = m.add_struct(AbiStruct {
        name: "A".to_owned(),
        fields: vec![AbiField { name: "v".to_owned(), ty: AbiType::I32, doc: None }],
        doc: None,
    });
    let b_c = m.add_struct(AbiStruct {
        name: "B_C".to_owned(),
        fields: vec![AbiField { name: "v".to_owned(), ty: AbiType::F32, doc: None }],
        doc: None,
    });
    let a_b = m.add_struct(AbiStruct {
        name: "A_B".to_owned(),
        fields: vec![AbiField { name: "v".to_owned(), ty: AbiType::I64, doc: None }],
        doc: None,
    });
    let c = m.add_struct(AbiStruct {
        name: "C".to_owned(),
        fields: vec![AbiField { name: "v".to_owned(), ty: AbiType::U8, doc: None }],
        doc: None,
    });
    m.add_function(AbiFunc {
        name: "f1".to_owned(),
        export_symbol: "slime_clash_f1".to_owned(),
        params: vec![AbiParam {
            name: "p".to_owned(),
            ty: AbiType::Tuple(vec![AbiType::Struct(a), AbiType::Struct(b_c)]),
        }],
        ret: AbiType::Void,
        no_alloc: true,
        doc: None,
    });
    m.add_function(AbiFunc {
        name: "f2".to_owned(),
        export_symbol: "slime_clash_f2".to_owned(),
        params: vec![AbiParam {
            name: "p".to_owned(),
            ty: AbiType::Tuple(vec![AbiType::Struct(a_b), AbiType::Struct(c)]),
        }],
        ret: AbiType::Void,
        no_alloc: true,
        doc: None,
    });
    assert!(
        emit_c_header(&m, &CEmitOptions::default()).is_err(),
        "colliding mangled helper types must be rejected, not silently merged"
    );
}

#[test]
fn defect_emit_slime_c_header_accepts_non_power_of_two_handle_align() {
    let mut m = ExportModule::new("bad_align");
    let h = m.add_handle(OpaqueHandle {
        name: "Owner".to_owned(),
        destroy_symbol: "slime_owner_destroy".to_owned(),
        doc: None,
    });
    m.add_function(AbiFunc {
        name: "make_owner".to_owned(),
        export_symbol: "slime_make_owner".to_owned(),
        params: vec![],
        ret: AbiType::Handle(h),
        no_alloc: false,
        doc: None,
    });
    assert!(
        emit_slime_c_header(&m, &CEmitOptions::default(), |_, _| slime_interop::Passing::Value, |_| Some((16, 3))).is_err(),
        "non-power-of-two handle alignment must be rejected"
    );
}

#[test]
fn defect_emit_c_header_accepts_reserved_double_underscore_guard() {
    let m = ExportModule::new("a__b");
    assert!(
        emit_c_header(&m, &CEmitOptions::default()).is_err(),
        "module name producing SLIME_A__B_H reserved guard must be rejected"
    );
}

#[test]
fn defect_emit_c_header_missing_version_and_abi_digest() {
    let m = ExportModule::new("versioned");
    let hdr = emit_c_header(&m, &CEmitOptions::default()).expect("emit");
    assert!(
        hdr.contains("SLIME_ABI_VERSION_MAJOR") && hdr.contains("SLIME_VERSIONED_ABI_DIGEST"),
        "generated C header must carry ABI version and digest macros:\n{hdr}"
    );
}

#[test]
fn defect_bind_drops_anonymous_typedef_struct() {
    let dir = temp_dir("anon_td");
    let hdr = dir.join("anon.h");
    fs::write(
        &hdr,
        "#include <stddef.h>\n#include <stdint.h>\ntypedef struct { size_t max_headers; uint64_t deadline_ns; } AnonConfig;\nint use_cfg(const AnonConfig *cfg);\n",
    )
    .expect("write hdr");
    let opts = BindOptions::new(&hdr, "anon_sys", dir.join("out"));
    let res = bind_header(&opts).expect("bind anon.h");
    assert!(
        res.header.structs.iter().any(|s| s.name == "AnonConfig" && !s.is_opaque && s.fields.len() == 2),
        "anonymous typedef struct AnonConfig was dropped: {:?}",
        res.header.structs
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn defect_bind_hardcodes_long_as_64bit_on_32bit_target() {
    let dir = temp_dir("ilp32_long");
    let hdr = dir.join("ilp32.h");
    fs::write(
        &hdr,
        "struct Pair { long x; int y; };\nunsigned long get_flags(void);\n",
    )
    .expect("write hdr");
    let mut opts = BindOptions::new(&hdr, "ilp32_sys", dir.join("out"));
    opts.target_abi = TargetAbi::WASM32;
    opts.target_triple = Some("wasm32-unknown-unknown".to_owned());
    let res = bind_header(&opts).expect("bind ilp32.h");
    let pair = res.header.structs.iter().find(|s| s.name == "Pair").expect("Pair");
    let layout = pair.layout.as_ref().expect("layout");
    assert_eq!(
        (layout.size, layout.align),
        (8, 4),
        "long on 32-bit ILP32 target must be 4 bytes, got {layout:?} (fields={:?})",
        pair.fields
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn defect_bind_header_matches_basename_leaks_subdir_header() {
    let dir = temp_dir("same_base");
    let sub = dir.join("sub");
    fs::create_dir_all(&sub).expect("mkdir sub");
    fs::write(sub.join("api.h"), "int leaked_from_sub(void);\n").expect("write sub/api.h");
    let hdr = dir.join("api.h");
    fs::write(&hdr, "#include \"sub/api.h\"\nint real_api(void);\n").expect("write api.h");
    let opts = BindOptions::new(&hdr, "api_sys", dir.join("out"));
    let res = bind_header(&opts).expect("bind api.h");
    assert!(
        !res.header.functions.iter().any(|f| f.name == "leaked_from_sub"),
        "basename matching falsely leaked sub/api.h into api.h"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn defect_bind_json_parser_accepts_trailing_garbage() {
    assert!(
        parse_clang_ast_json(r#"{"inner": []} trailing"#, "a.h", "a", TargetAbi::NATIVE64, false).is_err(),
        "JSON parser must reject trailing tokens after root value"
    );
}

#[test]
fn defect_bind_macro_chain_depth_and_arith() {
    let dir = temp_dir("macros");
    let hdr = dir.join("macros.h");
    fs::write(
        &hdr,
        concat!(
            "#define M0 1\n",
            "#define M1 (M0 + 1)\n",
            "#define M2 (M1 * 2)\n",
            "#define M3 (M2 + 1)\n",
            "#define M4 (M3 + 1)\n",
            "#define M5 (M4 + 1)\n",
            "#define M_BIN 0b1010\n",
            "#define M_TERN (1 ? 7 : 9)\n",
        ),
    )
    .expect("write macros.h");
    let opts = BindOptions::new(&hdr, "macro_sys", dir.join("out"));
    let res = bind_header(&opts).expect("bind macros.h");
    let get = |n: &str| res.header.constants.iter().find(|c| c.name == n).map(|c| c.value);
    assert_eq!(get("M5"), Some(7), "deep macro chain failed: {:?}", res.header.constants);
    assert_eq!(get("M_BIN"), Some(10), "binary literal failed");
    assert_eq!(get("M_TERN"), Some(7), "ternary macro failed");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn probe_real_installed_headers_status() {
    let candidates = [
        ("/opt/homebrew/include/png.h", vec!["/opt/homebrew/include"]),
        ("/opt/homebrew/include/SDL3/SDL.h", vec!["/opt/homebrew/include"]),
        ("/opt/homebrew/include/openssl/ssl.h", vec!["/opt/homebrew/include"]),
    ];
    for (hdr, incs) in candidates {
        let path = PathBuf::from(hdr);
        if !path.exists() {
            continue;
        }
        let dir = temp_dir("real_hdr");
        let mut opts = BindOptions::new(&path, "probe_sys", dir.join("out"));
        opts.include_dirs = incs.into_iter().map(PathBuf::from).collect();
        let res = bind_header(&opts).expect("bind real header");
        eprintln!(
            "PROBE {hdr}: structs={} enums={} fns={} handles={} skipped={}",
            res.header.structs.len(),
            res.header.enums.len(),
            res.header.functions.len(),
            res.header.linear_handles.len(),
            res.header.skipped.len()
        );
        let _ = fs::remove_dir_all(&dir);
    }
    let out = Command::new("python3")
        .args(["runtime/contracts/gen_slime_binding.py", "--check"])
        .current_dir(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .output()
        .expect("run gen_slime_binding.py");
    assert!(
        out.status.success(),
        "gen_slime_binding.py --check failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
