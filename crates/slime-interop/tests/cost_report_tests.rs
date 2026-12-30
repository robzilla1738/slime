#![allow(clippy::unwrap_used, missing_docs)]

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use slime_interop::{
    build_enum_layout_report, build_html_bundle_why_report, build_size_why_report,
    build_struct_layout_report, emit_c_header, format_allocation_report_human,
    format_allocation_report_json, format_size_why_human, format_size_why_json,
    format_type_layout_human, format_type_layout_json, suggested_alternative_for, AbiEnum,
    AbiEnumVariant, AbiField, AbiFunc, AbiParam, AbiStruct, AbiType, AllocationChain,
    AllocationReport, ByteCategory, CEmitOptions, CallHop, ControlledRelinkDelta, ExportModule,
    InclusionReason, InspectTarget, SectionEntry, SizeKind, SizeReport, SymbolSize, TargetAbi,
    COST_REPORT_SCHEMA_VERSION,
};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "slime_cost_test_{tag}_{}_{}",
            std::process::id(),
            id
        ));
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

fn assert_valid_json(payload: &str) {
    let mut child = Command::new("python3")
        .args(["-c", "import json, sys; json.loads(sys.stdin.read())"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.as_mut().unwrap().write_all(payload.as_bytes()).unwrap();
    assert!(child.wait().unwrap().success(), "invalid JSON:\n{payload}");
}

#[test]
fn type_layout_report_matches_c11_and_wasm32_offsets_and_rejects_wrong_offset() {
    let mut m = ExportModule::new("layout_probe");
    let rec = m.add_struct(AbiStruct {
        name: "Record".to_string(),
        fields: vec![
            AbiField { name: "tag".to_string(), ty: AbiType::U8, doc: None },
            AbiField { name: "pos".to_string(), ty: AbiType::Vec3, doc: None },
            AbiField {
                name: "weights".to_string(),
                ty: AbiType::Slice { elem: Box::new(AbiType::F32), mutable: false },
                doc: None,
            },
            AbiField { name: "score".to_string(), ty: AbiType::U32, doc: None },
        ],
        doc: None,
    });
    let particle = m.add_struct(AbiStruct {
        name: "GpuParticle".to_string(),
        fields: vec![
            AbiField { name: "pos".to_string(), ty: AbiType::Vec3, doc: None },
            AbiField { name: "vel".to_string(), ty: AbiType::Vec2, doc: None },
            AbiField { name: "life".to_string(), ty: AbiType::F32, doc: None },
        ],
        doc: None,
    });
    let status_enum = m.add_enum(AbiEnum {
        name: "Status".to_string(),
        variants: vec![
            AbiEnumVariant { name: "Ok".to_string(), payload: None, tag: 0 },
            AbiEnumVariant { name: "ErrCode".to_string(), payload: Some(AbiType::U64), tag: 1 },
        ],
        doc: None,
    });
    m.add_function(AbiFunc {
        name: "inspect_me".to_string(),
        export_symbol: "inspect_me".to_string(),
        params: vec![
            AbiParam { name: "r".to_string(), ty: AbiType::Struct(rec) },
            AbiParam { name: "p".to_string(), ty: AbiType::Struct(particle) },
        ],
        ret: AbiType::Enum(status_enum),
        no_alloc: true,
        doc: None,
    });
    m.validate().unwrap();

    // Native64: tag@0(1B) + pad(3) + pos@4(12B) + weights@16(16B, align 8) + score@32(4B) + tail(4) = 40 B, align 8, pad=7 B.
    let rep64 = build_struct_layout_report(
        &m,
        rec,
        InspectTarget::Native,
        "layout_probe",
        "src/main.slime",
        (10, 120),
        None,
    )
    .unwrap();
    assert_eq!(rep64.schema_version, COST_REPORT_SCHEMA_VERSION);
    assert_eq!((rep64.cpu_size_bytes, rep64.cpu_align_bytes, rep64.total_padding_bytes), (40, 8, 7));
    assert_eq!(rep64.fields[0].cpu_offset, 0);
    assert_eq!(rep64.fields[1].cpu_offset, 4);
    assert_eq!(rep64.fields[1].padding_before, 3);
    assert_eq!(rep64.fields[2].cpu_offset, 16);
    assert_eq!(rep64.fields[2].cpu_size, 16);
    assert_eq!(rep64.fields[3].cpu_offset, 32);
    let native_mode = if cfg!(target_arch = "aarch64") { "aapcs64_indirect" } else { "sysv_byval_ptr" };
    assert_eq!(rep64.exported_abi.as_ref().unwrap().passing_mode, native_mode);
    assert!(rep64.gpu_std140.is_none()); // contains slice => non-GPU
    assert!(rep64.fields.iter().all(|f| f.observed_upload_bytes_per_row.is_none()));

    // WASM32: tag@0(1B) + pad(3) + pos@4(12B) + weights@16(8B, align 4) + score@24(4B) = 28 B, align 4, pad=3 B.
    let rep32 = build_struct_layout_report(
        &m,
        rec,
        InspectTarget::Web,
        "layout_probe",
        "src/main.slime",
        (10, 120),
        None,
    )
    .unwrap();
    assert_eq!((rep32.cpu_size_bytes, rep32.cpu_align_bytes, rep32.total_padding_bytes), (28, 4, 3));
    assert_eq!(rep32.fields[2].cpu_size, 8);
    assert_eq!(rep32.fields[3].cpu_offset, 24);
    assert_eq!(rep32.exported_abi.as_ref().unwrap().passing_mode, "by_value");

    // Verify generated C11 & WASM32 headers agree byte-for-byte with TypeLayoutReport!
    let tmp = TempDir::new("c11_check");
    let h64 = emit_c_header(&m, &CEmitOptions {
        target: TargetAbi::NATIVE64,
        include_runtime_header: false,
        emit_static_asserts: true,
    })
    .unwrap();
    let h32 = emit_c_header(&m, &CEmitOptions {
        target: TargetAbi::WASM32,
        include_runtime_header: false,
        emit_static_asserts: true,
    })
    .unwrap();
    fs::write(tmp.0.join("r64.h"), &h64).unwrap();
    fs::write(tmp.0.join("r32.h"), &h32).unwrap();

    let mut checks64 = String::from("#include \"r64.h\"\n");
    checks64.push_str(&format!(
        "_Static_assert(sizeof(Record) == {}, \"size\");\n_Static_assert(_Alignof(Record) == {}, \"align\");\n",
        rep64.cpu_size_bytes, rep64.cpu_align_bytes
    ));
    for f in &rep64.fields {
        checks64.push_str(&format!(
            "_Static_assert(offsetof(Record, {}) == {}, \"off\");\n",
            f.name, f.cpu_offset
        ));
    }
    checks64.push_str("int main(void) { return 0; }\n");
    let c64 = tmp.0.join("check64.c");
    fs::write(&c64, &checks64).unwrap();
    assert!(Command::new("clang")
        .args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-pedantic", "-fsyntax-only"])
        .arg(format!("-I{}", tmp.0.display()))
        .arg(&c64)
        .status()
        .unwrap()
        .success());

    // Negative fixture: deliberately wrong offset MUST fail C11 compilation!
    let bad_c = tmp.0.join("bad64.c");
    fs::write(
        &bad_c,
        format!(
            "#include \"r64.h\"\n_Static_assert(offsetof(Record, score) == {}, \"deliberately wrong\");\n",
            rep64.fields[3].cpu_offset + 4
        ),
    )
    .unwrap();
    let rejected = Command::new("clang")
        .args(["-std=c11", "-fsyntax-only"])
        .arg(format!("-I{}", tmp.0.display()))
        .arg(&bad_c)
        .output()
        .unwrap();
    let diagnostic = String::from_utf8_lossy(&rejected.stderr);
    assert!(
        !rejected.status.success()
            && diagnostic.lines().any(|line| {
                line.contains("error:") && line.contains("static assertion") && line.contains("deliberately wrong")
            }),
        "expected the incorrect field offset to fail the C11 static assertion, got {diagnostic}"
    );

    // Verify WASM32 offsets via clang --target=wasm32-unknown-unknown!
    let mut checks32 = String::from("#include \"r32.h\"\n");
    checks32.push_str(&format!(
        "_Static_assert(sizeof(Record) == {}, \"size32\");\n_Static_assert(offsetof(Record, score) == {}, \"off32\");\n",
        rep32.cpu_size_bytes, rep32.fields[3].cpu_offset
    ));
    let c32 = tmp.0.join("check32.c");
    fs::write(&c32, &checks32).unwrap();
    assert!(Command::new("clang")
        .args(["--target=wasm32-unknown-unknown", "-std=c11", "-Wall", "-Wextra", "-Werror", "-pedantic", "-fsyntax-only"])
        .arg(format!("-I{}", tmp.0.display()))
        .arg(&c32)
        .status()
        .unwrap()
        .success());

    // GPU struct with SoA column pruning & std140/std430 conversion notice (`vec3` align 16 vs CPU align 4).
    let mut active = BTreeMap::new();
    active.insert("pos".to_string(), "@location(0) float32x3 (direct)".to_string());
    active.insert("life".to_string(), "@location(1) float32 (direct)".to_string());
    let prep = build_struct_layout_report(
        &m,
        particle,
        InspectTarget::Native,
        "layout_probe",
        "src/main.slime",
        (130, 220),
        Some(&active),
    )
    .unwrap();
    assert_eq!(prep.soa_row_stride_bytes, Some(24));
    assert!(prep.fields[1].shader_status.starts_with("PRUNED"));
    assert!(prep.gpu_std140.as_ref().unwrap().requires_conversion);
    assert_eq!(prep.gpu_std140.as_ref().unwrap().size_bytes, 32);

    // Enum layout report.
    let erep = build_enum_layout_report(
        &m,
        status_enum,
        InspectTarget::Native,
        "layout_probe",
        "src/main.slime",
        (230, 290),
    )
    .unwrap();
    assert_eq!((erep.cpu_size_bytes, erep.cpu_align_bytes), (16, 8));
    assert_eq!(erep.total_padding_bytes, 4);

    // Human & JSON output validity.
    assert!(format_type_layout_human(&rep64).contains("CPU size: 40 B"));
    assert_valid_json(&format_type_layout_json(&rep64));
    assert_valid_json(&format_type_layout_json(&prep));
    assert_valid_json(&format_type_layout_json(&erep));
}

#[test]
fn size_why_report_enforces_exact_partition_and_rejects_double_counting() {
    let report = SizeReport {
        artifact: "main.wasm".to_string(),
        kind: SizeKind::Wasm,
        raw_bytes: 10_702,
        gzip_bytes: Some(5_215),
        code_bytes: 10_008,
        sections: vec![
            SectionEntry { name: "type".to_string(), bytes: 199 },
            SectionEntry { name: "export".to_string(), bytes: 382 },
            SectionEntry { name: "code".to_string(), bytes: 10_008 },
        ],
        functions: vec![
            SymbolSize { section: "code".into(), name: "slime_app_step".to_string(), bytes: 3_575 },
            SymbolSize { section: "code".into(), name: "order_policy__decide".to_string(), bytes: 1_200 },
            SymbolSize { section: "code".into(), name: "__slime_alloc".to_string(), bytes: 420 },
            SymbolSize { section: "code".into(), name: "step_game".to_string(), bytes: 3_200 },
            SymbolSize { section: "code".into(), name: "func[9]".to_string(), bytes: 1_613 },
        ],
    };

    let why = build_size_why_report(
        &report,
        "release",
        Some(42_000), // debug sidecar excluded from shipping total!
        vec![InclusionReason {
            subject: "order_policy__decide".to_string(),
            category: ByteCategory::PrivateDependency,
            linked_bytes: 1_200,
            root_export: "@export(\"slime_app_step\")".to_string(),
            first_path: vec!["slime_app_step".into(), "step_game".into(), "order_policy__decide".into()],
        }],
        vec![ControlledRelinkDelta {
            hypothesis: "remove order_policy import".to_string(),
            baseline_bytes: 10_702,
            without_subject_bytes: 9_450,
            verified_delta_bytes: -1_252,
        }],
        &BTreeMap::new(),
    );

    why.verify_invariants().unwrap();
    assert_eq!(why.total_raw_bytes, 10_702);
    assert_eq!(why.debug_sidecar_bytes, Some(42_000));
    let sum: u64 = why.category_totals.iter().map(|c| c.bytes).sum();
    assert_eq!(sum, 10_702);

    let human = format_size_why_human(&why);
    assert!(human.contains("Debug sidecar:      42000 B"));
    let json = format_size_why_json(&why);
    assert_valid_json(&json);

    // HTML bundle zero-double-counting check: valid bundle passes, double-counted bundle fails loudly!
    let html_ok = build_html_bundle_why_report(
        "main.html",
        "release",
        52_819,
        Some(18_402),
        10_702,
        3_568,
        11_170,
        2_822,
        24_500,
        None,
        Vec::new(),
    )
    .unwrap();
    html_ok.verify_invariants().unwrap();
    assert_eq!(html_ok.unassigned_bytes, 57);
    assert_valid_json(&format_size_why_json(&html_ok));

    let double_counted = build_html_bundle_why_report(
        "main.html",
        "release",
        52_819,
        Some(18_402),
        52_819, // bug: counting full HTML AND WASM again!
        10_702,
        11_170,
        0,
        0,
        None,
        Vec::new(),
    );
    assert!(double_counted.is_err());
}

#[test]
fn allocation_report_formats_valid_json_and_bounded_alternatives() {
    let rep = AllocationReport {
        schema_version: COST_REPORT_SCHEMA_VERSION,
        source_file: "src/hot.slime".to_string(),
        target_fn: Some("audio_cb".to_string()),
        allocation_free: false,
        chains: vec![AllocationChain {
            root_fn: "audio_cb".to_string(),
            violates_no_alloc: true,
            alloc_kind: "TableInsert".to_string(),
            call_chain: vec![
                CallHop {
                    func_name: "audio_cb".to_string(),
                    package: "synth".to_string(),
                    file: "src/hot.slime".to_string(),
                    line: 12,
                    col: 1,
                    span: (100, 140),
                },
                CallHop {
                    func_name: "spawn_voice".to_string(),
                    package: "synth".to_string(),
                    file: "src/hot.slime".to_string(),
                    line: 30,
                    col: 5,
                    span: (310, 355),
                },
            ],
            generic_specialization: Some("spawn_voice<Voice>".to_string()),
            suggested_alternative: suggested_alternative_for("TableInsert").to_string(),
        }],
        ownership_costs: Vec::new(),
    };
    let human = format_allocation_report_human(&rep);
    assert!(human.contains("[VIOLATION]"));
    assert!(human.contains("try_insert"));
    let json = format_allocation_report_json(&rep);
    assert_valid_json(&json);
}

#[test]
fn layout_distinguishes_wasm_boundary_and_native_homogeneous_records() {
    let mut m = ExportModule::new("passing");
    let mut add = |name: &str, ty| {
        m.add_struct(AbiStruct {
            name: name.to_owned(),
            fields: vec![AbiField { name: "values".into(), ty, doc: None }],
            doc: None,
        })
    };
    let triple = add("Triple", AbiType::Array(Box::new(AbiType::F64), 3));
    let quartet = add("Quartet", AbiType::Tuple(vec![AbiType::Struct(triple), AbiType::F64]));
    let direct = add("Direct", AbiType::Array(Box::new(AbiType::U32), 16));
    let indirect = add("Indirect", AbiType::Array(Box::new(AbiType::U32), 17));
    let mode = |id, target| {
        build_struct_layout_report(&m, id, target, "passing", "abi.slime", (0, 0), None)
            .unwrap()
            .exported_abi
            .unwrap()
            .passing_mode
    };
    assert_eq!(mode(direct, InspectTarget::Web), "by_value");
    assert_eq!(mode(indirect, InspectTarget::Web), "indirect_wasm_ptr");
    let expected = if cfg!(target_arch = "aarch64") { "by_value" } else { "sysv_byval_ptr" };
    assert_eq!(mode(triple, InspectTarget::Native), expected);
    assert_eq!(mode(quartet, InspectTarget::Native), expected);
}

#[test]
fn shader_conversion_tracks_nested_fields_and_array_strides_without_predicting_uploads() {
    let mut m = ExportModule::new("buffers");
    let mut add = |name: &str, types: Vec<AbiType>| {
        m.add_struct(AbiStruct {
            name: name.to_owned(),
            fields: types.into_iter().enumerate().map(|(i, ty)| AbiField {
                name: format!("field{i}"), ty, doc: None,
            }).collect(),
            doc: None,
        })
    };
    let inner = add("Inner", vec![AbiType::Bool, AbiType::U32]);
    let outer = add("Outer", vec![AbiType::Struct(inner)]);
    let samples = add("Samples", vec![AbiType::Array(Box::new(AbiType::F32), 3)]);
    let layout = |id| {
        build_struct_layout_report(&m, id, InspectTarget::Web, "buffers", "a.slime", (0,0), None).unwrap()
    };
    let nested = layout(outer);
    let storage = nested.gpu_std430.unwrap();
    assert_eq!(storage.size_bytes, nested.cpu_size_bytes);
    assert!(storage.requires_conversion, "nested bool needs widening despite identical outer sizes");
    let samples = layout(samples);
    let uniform = samples.gpu_std140.unwrap();
    let storage = samples.gpu_std430.unwrap();
    assert_eq!((uniform.size_bytes, uniform.align_bytes), (48, 16));
    assert_eq!((storage.size_bytes, storage.align_bytes), (12, 4));
    assert!(uniform.requires_conversion && !storage.requires_conversion);
    assert!(samples.fields[0].shader_status.contains("std430 12 B"));
    assert_eq!(samples.fields[0].observed_upload_bytes_per_row, None);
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
fn wasm_container_overhead_excludes_unnamed_bodies_and_custom_sections() {
    use slime_interop::parse_wasm_size;

    // Valid WASM v1: magic+version (8) + type (7) + function (4) + memory (5) + export (11)
    // + code (8 = 1 id + 1 size + 1 count + 5 body) + custom "slime.musl.license" (22) = 65 B.
    let mut wasm = vec![
        0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, // magic + version (8)
        0x01, 0x05, 0x01, 0x60, 0x00, 0x01, 0x7f, // type: () -> i32 (7)
        0x03, 0x02, 0x01, 0x00, // function: 1 func of type 0 (4)
        0x05, 0x03, 0x01, 0x00, 0x01, // memory: min 1 (5)
        0x07, 0x09, 0x01, 0x05, b'e', b'n', b't', b'r', b'y', 0x00, 0x00, // export "entry" (11)
        0x0a, 0x06, 0x01, 0x04, 0x00, 0x41, 0x2a, 0x0b, // code: 1 func returning 42 (8)
    ];
    let cname = b"slime.musl.license";
    let cpayload = [1u8 + cname.len() as u8]
        .into_iter()
        .chain(cname.iter().copied())
        .chain(*b"MIT")
        .collect::<Vec<_>>();
    wasm.push(0x00);
    wasm.push(cpayload.len() as u8);
    wasm.extend_from_slice(&cpayload);

    let parsed = parse_wasm_size(&wasm).expect("valid wasm");
    let mut sr = SizeReport::from_wasm("fixture.wasm", &parsed);
    // Unnamed body remains unassigned while structural sections + magic/version + code header move to ContainerOverhead.
    sr.functions[0].name = "func[0]".to_string();
    let why = build_size_why_report(&sr, "release", None, Vec::new(), Vec::new(), &BTreeMap::new());
    why.verify_invariants().unwrap();
    // 8 (header) + 7 (type) + 4 (function) + 5 (memory) + 11 (export) + 3 (code id/size/count) = 38 B.
    assert_eq!(category_bytes(&why, ByteCategory::ContainerOverhead), 38);
    // 5 (unnamed func[0]) + custom section (24 B) = 29 B.
    assert_eq!(why.unassigned_bytes, 5 + (2 + cpayload.len() as u64));

    // When named, only the custom section remains unassigned.
    sr.functions[0].name = "entry".to_string();
    let named = build_size_why_report(&sr, "release", None, Vec::new(), Vec::new(), &BTreeMap::new());
    named.verify_invariants().unwrap();
    assert_eq!(category_bytes(&named, ByteCategory::Application), 5);
    assert_eq!(category_bytes(&named, ByteCategory::ContainerOverhead), 38);
    assert_eq!(named.unassigned_bytes, 2 + cpayload.len() as u64);

    // Non-matching raw_bytes (trailing unknown bytes) must NOT classify the 8-byte header blindly.
    sr.raw_bytes += 3;
    let padded = build_size_why_report(&sr, "release", None, Vec::new(), Vec::new(), &BTreeMap::new());
    padded.verify_invariants().unwrap();
    assert_eq!(category_bytes(&padded, ByteCategory::ContainerOverhead), 30);
    assert_eq!(padded.unassigned_bytes, 2 + cpayload.len() as u64 + 8 + 3);
}

#[test]
fn elf_and_macho_container_sections_avoid_double_counting() {
    use slime_interop::{parse_elf_size, parse_macho_size};
    use std::io::Write;
    use std::process::{Command, Stdio};

    let compile = |target: &str| -> Vec<u8> {
        let mut child = Command::new("clang")
            .args(["-target", target, "-O2", "-ffunction-sections", "-x", "c", "-c", "-", "-o", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("clang");
        child
            .stdin
            .take()
            .expect("stdin")
            .write_all(b"int app_fn(int x){return x*3+7;} int app_data = 42;")
            .expect("write C");
        let out = child.wait_with_output().expect("output");
        assert!(out.status.success());
        out.stdout
    };

    let elf_bytes = compile("x86_64-linux-gnu");
    let elf = parse_elf_size(&elf_bytes).expect("valid ELF");
    let elf_sr = SizeReport::from_elf("fixture.o", &elf);
    let elf_why = build_size_why_report(&elf_sr, "release", None, Vec::new(), Vec::new(), &BTreeMap::new());
    elf_why.verify_invariants().unwrap();
    let app_fn_bytes = elf_sr.functions.iter().find(|f| f.name == "app_fn").unwrap().bytes;
    assert_eq!(
        category_bytes(&elf_why, ByteCategory::Application),
        app_fn_bytes + 4,
        "ELF .text.app_fn must not be double-counted against function symbol"
    );
    assert!(category_bytes(&elf_why, ByteCategory::ContainerOverhead) > 0);
    assert!(elf_why.unassigned_bytes > 0);

    let macho_bytes = compile("arm64-apple-macos12");
    let macho_sr = parse_macho_size("fixture.o", &macho_bytes).expect("valid Mach-O");
    let macho_why = build_size_why_report(&macho_sr, "release", None, Vec::new(), Vec::new(), &BTreeMap::new());
    macho_why.verify_invariants().unwrap();
    assert!(category_bytes(&macho_why, ByteCategory::Application) >= macho_sr.code_bytes);
    if macho_sr.sections.iter().any(|s| s.name == "__LD,__compact_unwind") {
        assert!(category_bytes(&macho_why, ByteCategory::ContainerOverhead) >= 32);
    }
    assert_eq!(macho_why.unassigned_bytes, 0, "Mach-O --why must have 0 B unassigned");
}
