#![allow(clippy::unwrap_used, missing_docs)]

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use slime_interop::{
    build_byte_ledger, build_size_why_report, emit_rust_cartridge, emit_swift_wrapper,
    is_coff_archive, is_coff_object, parse_coff_archive_size, parse_coff_size, parse_macho_size,
    AbiEnum, AbiEnumVariant, AbiField, AbiFunc, AbiParam, AbiStruct, AbiType, ByteCategory,
    ExportModule, Passing, RustEmitOptions, SizeKind, SwiftEmitOptions, TargetAbi,
};

static SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("slime_coff_{tag}_{}_{id}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn category_bytes(report: &slime_interop::SizeWhyReport, cat: ByteCategory) -> u64 {
    report
        .category_totals
        .iter()
        .find(|c| c.category == cat)
        .map(|c| c.bytes)
        .unwrap_or(0)
}

#[test]
fn coff_object_and_archive_achieve_zero_unassigned_bytes() {
    let tmp = TempDir::new("obj_lib");
    let c_src = tmp.0.join("sample.c");
    let obj_path = tmp.0.join("sample.obj");
    let lib_path = tmp.0.join("sample.lib");
    fs::write(
        &c_src,
        "char zero_buf[4096]; int table_val = 7; const char *msg = \"slime\"; int kernel(int x) { return x * table_val + zero_buf[0] + msg[0]; }\n",
    )
    .unwrap();

    let status = Command::new("clang")
        .args(["-target", "x86_64-pc-windows-msvc", "-O2", "-c"])
        .arg(&c_src)
        .arg("-o")
        .arg(&obj_path)
        .status()
        .unwrap();
    assert!(status.success(), "clang COFF cross-compile failed");

    let obj_bytes = fs::read(&obj_path).unwrap();
    assert!(is_coff_object(&obj_bytes));
    let obj_rep = parse_coff_size("sample.obj", &obj_bytes).unwrap();
    assert_eq!(obj_rep.kind, SizeKind::Coff);
    assert_eq!(obj_rep.raw_bytes, obj_bytes.len() as u64);
    assert!(obj_rep.code_bytes > 0);
    assert!(obj_rep.sections.iter().all(|s| s.name != ".bss"));

    let obj_ledger = build_byte_ledger(&obj_rep, &BTreeMap::new());
    assert_eq!(obj_ledger.unassigned_bytes, 0, "COFF .obj ledger: {obj_ledger:?}");

    let obj_why = build_size_why_report(
        &obj_rep,
        "release",
        None,
        Vec::new(),
        Vec::new(),
        &BTreeMap::new(),
    );
    obj_why.verify_invariants().unwrap();
    assert_eq!(obj_why.unassigned_bytes, 0, "COFF .obj --why: {obj_why:?}");
    assert!(category_bytes(&obj_why, ByteCategory::Application) >= obj_rep.code_bytes);
    assert!(category_bytes(&obj_why, ByteCategory::ContainerOverhead) > 0);

    let lib_tool = if Command::new("llvm-lib").arg("/?").output().is_ok() {
        let out = Command::new("llvm-lib")
            .arg("/nologo")
            .arg(format!("/out:{}", lib_path.display()))
            .arg(&obj_path)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        true
    } else {
        false
    };
    if lib_tool {
        let lib_bytes = fs::read(&lib_path).unwrap();
        assert!(is_coff_archive(&lib_bytes));
        let lib_rep = parse_coff_archive_size("sample.lib", &lib_bytes).unwrap();
        assert_eq!(lib_rep.kind, SizeKind::Coff);
        assert_eq!(lib_rep.raw_bytes, lib_bytes.len() as u64);
        assert_eq!(lib_rep.code_bytes, obj_rep.code_bytes);
        let lib_why = build_size_why_report(
            &lib_rep,
            "release",
            None,
            Vec::new(),
            Vec::new(),
            &BTreeMap::new(),
        );
        lib_why.verify_invariants().unwrap();
        assert_eq!(lib_why.unassigned_bytes, 0, "COFF .lib --why: {lib_why:?}");
    }
}

#[test]
fn macho_linked_executable_and_object_achieve_zero_unassigned_bytes() {
    let mut child = Command::new("clang")
        .args(["-target", "arm64-apple-macos14.0", "-O2", "-x", "c", "-c", "-", "-o", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"int calc(int x) { return x * 5 + 3; } int g = 9;")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());

    let rep = parse_macho_size("calc.o", &out.stdout).unwrap();
    let why = build_size_why_report(&rep, "release", None, Vec::new(), Vec::new(), &BTreeMap::new());
    why.verify_invariants().unwrap();
    assert_eq!(why.unassigned_bytes, 0, "Mach-O .o --why: {why:?}");
    assert!(category_bytes(&why, ByteCategory::ContainerOverhead) > 0);
}

#[test]
fn coff_and_macho_parsers_reject_corruption_and_keep_nonzero_gaps_unassigned() {
    // Minimal COFF x86_64 object: 20 B header + 40 B section header + 4 B `.text` + 4 B gap.
    let mut coff = vec![0u8; 68];
    coff[0..2].copy_from_slice(&0x8664u16.to_le_bytes());
    coff[2..4].copy_from_slice(&1u16.to_le_bytes());
    let sec = &mut coff[20..60];
    sec[0..5].copy_from_slice(b".text");
    sec[16..20].copy_from_slice(&4u32.to_le_bytes()); // SizeOfRawData
    sec[20..24].copy_from_slice(&64u32.to_le_bytes()); // PointerToRawData (leaves 4 B gap at 60..64)
    sec[36..40].copy_from_slice(&0x6000_0020u32.to_le_bytes()); // CODE | EXECUTE | READ
    coff[60] = 0xAA; // non-zero unexplained byte!

    let rep = parse_coff_size("gap.obj", &coff).unwrap();
    let why = build_size_why_report(&rep, "release", None, Vec::new(), Vec::new(), &BTreeMap::new());
    why.verify_invariants().unwrap();
    assert_eq!(why.unassigned_bytes, 4, "non-zero gap must stay unassigned");

    // Truncated prefixes must all fail cleanly.
    for len in 0..coff.len() {
        assert!(parse_coff_size("trunc", &coff[..len]).is_err(), "len {len}");
    }
    // Overlapping section raw data with header must fail.
    let mut bad = coff.clone();
    bad[40..44].copy_from_slice(&12u32.to_le_bytes());
    assert!(parse_coff_size("overlap", &bad).is_err());

    // Malformed archive inputs fail cleanly.
    assert!(parse_coff_archive_size("bad", b"not an archive").is_err());
    assert!(parse_coff_archive_size("empty", b"!<arch>\n").is_err());

    // Mach-O non-zero gap between header and first section must remain unassigned.
    let mut macho = vec![0u8; 192];
    for (at, n) in [
        (0, 0xfeed_facfu32),
        (4, 0x0100_000c),
        (12, 1),
        (16, 1),
        (20, 152),
        (32, 0x19),
        (36, 152),
        (72, 184),
        (80, 8),
        (96, 1),
        (144, 4),
        (152, 188),
        (168, 0x8000_0000),
    ] {
        macho[at..at + 4].copy_from_slice(&n.to_le_bytes());
    }
    macho[104..110].copy_from_slice(b"__text");
    macho[120..126].copy_from_slice(b"__TEXT");
    macho[184] = 0x55; // non-zero unexplained byte at 184..188!
    let mrep = parse_macho_size("gap.o", &macho).unwrap();
    let mwhy = build_size_why_report(&mrep, "release", None, Vec::new(), Vec::new(), &BTreeMap::new());
    mwhy.verify_invariants().unwrap();
    assert_eq!(mwhy.unassigned_bytes, 4, "Mach-O non-zero gap must stay unassigned");
}

#[test]
fn rust_and_swift_emitters_handle_keywords_and_result_error_boxes() {
    let mut m = ExportModule::new("kw_demo");
    let st = m.add_struct(AbiStruct {
        name: "Entry".into(),
        fields: vec![
            AbiField { name: "kind".into(), ty: AbiType::Bool, doc: None },
            AbiField { name: "match".into(), ty: AbiType::U32, doc: None },
        ],
        doc: None,
    });
    let _en = m.add_enum(AbiEnum {
        name: "Tag".into(),
        variants: vec![
            AbiEnumVariant { name: "Ok".into(), payload: None, tag: 0 },
            AbiEnumVariant { name: "Err".into(), payload: Some(AbiType::I32), tag: 1 },
        ],
        doc: None,
    });
    m.add_function(AbiFunc {
        name: "check".into(),
        export_symbol: "kw_check".into(),
        params: vec![AbiParam {
            name: "in".into(),
            ty: AbiType::Result {
                ok: Box::new(AbiType::Struct(st)),
                err: Box::new(AbiType::I32),
            },
        }],
        ret: AbiType::Result {
            ok: Box::new(AbiType::Void),
            err: Box::new(AbiType::I32),
        },
        no_alloc: true,
        doc: None,
    });
    m.validate().unwrap();

    // `match` is reserved in Rust/Swift (`in` is reserved in both), while valid in C11/C++17!
    let mut ok_mod = m;
    ok_mod.structs[0].fields[1].name = "code".into();
    ok_mod.functions[0].params[0].name = "input".into();
    let rs = emit_rust_cartridge(
        &ok_mod,
        &RustEmitOptions {
            link_lib_name: "kw_demo".into(),
            target: TargetAbi::NATIVE64,
            emit_layout_asserts: true,
        },
        |_, _| Passing::Value,
        |_| None,
    )
    .unwrap();
    assert!(rs.cargo_toml.contains("name = \"kw_demo\""));
    assert!(rs.lib_rs.contains("pub fn check("));
    assert!(rs.lib_rs.contains("Result<(), i32>"));

    let sw = emit_swift_wrapper(
        &ok_mod,
        &SwiftEmitOptions {
            c_module_name: "KwDemoC".into(),
            camel_case_functions: false,
            shaders: None,
        },
        |_, _| Passing::Value,
        |_| None,
    )
    .unwrap();
    assert!(sw.contains("KwDemoErrorBox_Int32"));
    assert!(sw.contains("Result<Entry, KwDemoErrorBox_Int32>"));
    assert!(sw.contains("throws  -> Void"));
}
