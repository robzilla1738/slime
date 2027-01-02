//! Integration tests verifying every module in `std/*.slime`:
//! 1. Parses with zero diagnostics in `slime-syntax`.
//! 2. Round-trips idempotently through `slime-syntax::format_module`.
//! 3. Resolves and type-checks with zero errors in `slime-hir` + `slime-check`.
//! 4. Preserves strict layer isolation (Layer 1/2/3 pull zero fs/GUI/scheduler/GPU capabilities).
//! 5. Executes Layer 1 (`io`) & Layer 3 (`utf8`) freestanding functions live in `slime-vm`
//!    with zero heap allocations (`vm.alloc_count == 0`) on adversarial edge cases.

use std::fs;
use std::path::PathBuf;

use slime_check::{check_module, PointerWidth};
use slime_diagnostics::{render_diagnostics_human, RenderConfig, SourceMap};
use slime_hir::{lower_std_module, ModuleId};
use slime_lower::{compile_to_mir_for_target, lower_to_mir, BuildProfile};
use slime_stdlib::{get_module, modules_in_layer, StdLayer, ALL_MODULES};
use slime_syntax::{format_module, parse};
use slime_vm::{Value, Vm};

fn repo_std_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("std")
}

#[test]
fn all_std_modules_parse_format_roundtrip_and_type_check() {
    assert_eq!(ALL_MODULES.len(), 58, "expected 58 std modules");
    assert!(get_module("math").is_some());
    assert!(get_module("utf8").is_some());
    assert!(get_module("io").is_some());
    assert!(get_module("json").is_some());
    assert!(get_module("csv").is_some());
    assert!(get_module("collections").is_some());
    assert!(get_module("verify").is_some());
    assert!(get_module("sim").is_some());
    assert!(get_module("http").is_some());
    assert!(get_module("ws").is_some());
    assert!(get_module("rpc").is_some());
    assert!(get_module("store").is_some());
    assert!(get_module("sql").is_some());
    assert!(get_module("render").is_some());
    assert!(get_module("assets").is_some());
    assert!(get_module("wire").is_some());
    assert!(get_module("cli").is_some());
    assert!(get_module("serde").is_some());
    assert!(get_module("graph").is_some());
    let crypto = get_module("crypto").expect("embedded crypto package root");
    assert_eq!(crypto.layer, StdLayer::Freestanding);
    assert_eq!(crypto.path, "std/crypto/src/lib.slime");
    assert_eq!(crypto.source(), include_str!("../../../std/crypto/src/lib.slime"));
    assert!(get_module("nonexistent").is_none());

    assert_eq!(modules_in_layer(StdLayer::Freestanding).count(), 14);
    assert_eq!(modules_in_layer(StdLayer::Collections).count(), 24);
    assert_eq!(modules_in_layer(StdLayer::TextData).count(), 7);
    assert_eq!(modules_in_layer(StdLayer::Domain).count(), 4);
    assert_eq!(modules_in_layer(StdLayer::Simulation).count(), 1);
    assert_eq!(modules_in_layer(StdLayer::Network).count(), 4);
    assert_eq!(modules_in_layer(StdLayer::Storage).count(), 2);
    assert_eq!(modules_in_layer(StdLayer::App).count(), 2);

    // Ensure disk `std/*.slime` matches embedded modules exactly (no orphaned files).
    let mut disk_files: Vec<String> = fs::read_dir(repo_std_dir())
        .expect("std/ dir should exist")
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let p = e.path();
            if p.extension().and_then(|s| s.to_str()) == Some("slime") {
                p.file_name().and_then(|s| s.to_str()).map(str::to_string)
            } else {
                None
            }
        })
        .collect();
    disk_files.sort();
    assert_eq!(
        disk_files,
        vec![
            "a11y.slime",
            "arrow.slime",
            "assets.slime",
            "audio.slime",
            "bitset.slime",
            "cli.slime",
            "collections.slime",
            "color.slime",
            "compress.slime",
            "csv.slime",
            "forks.slime",
            "grad.slime",
            "graph.slime",
            "hash.slime",
            "http.slime",
            "interner.slime",
            "io.slime",
            "io_stream.slime",
            "iter.slime",
            "json.slime",
            "map.slime",
            "math.slime",
            "msgpack.slime",
            "option.slime",
            "ordered_map.slime",
            "parquet.slime",
            "path.slime",
            "physics2d.slime",
            "protobuf.slime",
            "rand.slime",
            "render.slime",
            "result.slime",
            "ring.slime",
            "rpc.slime",
            "serde.slime",
            "set.slime",
            "sim.slime",
            "simd.slime",
            "slotmap.slime",
            "smallvec.slime",
            "sql.slime",
            "store.slime",
            "str.slime",
            "stream.slime",
            "tar.slime",
            "term.slime",
            "time.slime",
            "toml.slime",
            "ui.slime",
            "utf8.slime",
            "vec.slime",
            "verify.slime",
            "wire.slime",
            "ws.slime",
            "xml.slime",
            "yaml.slime",
            "zip.slime",
        ]
    );

    let mut failures = Vec::new();
    for (idx, m) in ALL_MODULES.iter().enumerate() {
        let mut sm = SourceMap::new();
        let fid = sm.add_file(m.path, m.source());

        // 1. Parse with zero diagnostics.
        let parsed = parse(fid, m.source());
        if !parsed.diagnostics.is_empty() {
            let rendered = render_diagnostics_human(
                parsed.diagnostics.as_slice(),
                &sm,
                RenderConfig::default(),
            );
            failures.push(format!("=== {} (parse) ===\n{}", m.path, rendered));
            continue;
        }

        // 2. Idempotent formatter round-trip.
        let fmt1 = format_module(&parsed.module);
        let fid1 = sm.add_file(format!("{}.fmt1", m.path), &fmt1);
        let reparsed = parse(fid1, &fmt1);
        if !reparsed.diagnostics.is_empty() {
            let rendered = render_diagnostics_human(
                reparsed.diagnostics.as_slice(),
                &sm,
                RenderConfig::default(),
            );
            failures.push(format!("=== {} (reparse after fmt) ===\n{}", m.path, rendered));
            continue;
        }
        let fmt2 = format_module(&reparsed.module);
        assert_eq!(fmt1, fmt2, "formatter not idempotent on {}", m.path);

        // 3. HIR lowering + type/ownership/exclusivity/capability/refinement check.
        let hir = lower_std_module(ModuleId(idx as u32), m.name, &parsed.module);
        let checked = check_module(&hir);
        let mut all_diags = hir.diagnostics.into_vec();
        all_diags.extend(checked.diagnostics.into_vec());
        let errors: Vec<_> = all_diags.iter().filter(|d| d.is_error()).cloned().collect();
        if !errors.is_empty() {
            let rendered = render_diagnostics_human(&errors, &sm, RenderConfig::default());
            failures.push(format!("=== {} (check) ===\n{}", m.path, rendered));
            continue;
        }

        // 4. Layer isolation: Layer 1 (Freestanding), Layer 2 (Collections), and Layer 3 (TextData)
        //    must never require host capabilities (fs/GUI/scheduler/GPU) or emit `@gpu` shaders.
        if m.layer != StdLayer::Domain {
            for f in hir.fns.values() {
                if m.name == "http" {
                    assert!(
                        f.needs.iter().all(|c| {
                            matches!(c.as_str(), "Net" | "Http" | "Tls" | "Clock" | "Process")
                        }),
                        "{}::{}: std/http may only require Net/Http/Tls/Clock/Process, got {:?}",
                        m.path,
                        f.name,
                        f.needs
                    );
                } else if m.name == "io_stream" {
                    assert!(
                        f.needs.iter().all(|c| {
                            matches!(c.as_str(), "Fs" | "Net" | "Chan" | "Clock")
                        }),
                        "{}::{}: std/io_stream may only require Fs/Net/Chan/Clock, got {:?}",
                        m.path,
                        f.name,
                        f.needs
                    );
                } else {
                    assert!(
                        f.needs.is_empty(),
                        "{}::{}: non-domain std module must not require host capabilities {:?}",
                        m.path,
                        f.name,
                        f.needs
                    );
                }
                assert!(
                    f.attrs.gpu_stage.is_none(),
                    "{}::{}: non-domain std module must not define @gpu stages",
                    m.path,
                    f.name
                );
                if matches!(m.layer, StdLayer::Freestanding | StdLayer::TextData) {
                    assert!(
                        f.attrs.is_no_alloc,
                        "{}::{}: freestanding/text-data function must be @no_alloc",
                        m.path,
                        f.name
                    );
                }
            }
        }
    }

    if !failures.is_empty() {
        panic!(
            "{} std module(s) failed verification:\n\n{}",
            failures.len(),
            failures.join("\n\n")
        );
    }
}

fn word(width: PointerWidth, n: usize) -> Value {
    match width {
        PointerWidth::W32 => Value::U32(n.try_into().expect("test input fits wasm32")),
        PointerWidth::W64 => Value::U64(n as u64),
    }
}

fn slice_args(width: PointerWidth, bytes: &[u8]) -> Vec<Value> {
    let data = Value::Array(bytes.iter().map(|&b| Value::U32(u32::from(b))).collect());
    vec![data, word(width, 0), word(width, bytes.len())]
}

#[test]
fn freestanding_io_adversarial_vm_execution_zero_alloc() {
    for width in [PointerWidth::W32, PointerWidth::W64] {
        check_io(width);
    }
}

fn check_io(width: PointerWidth) {
    let io = get_module("io").expect("io module");
    let mir = compile_to_mir_for_target("std_io", io.source(), BuildProfile::Dev, width).expect("io compiles to MIR");
    let mut vm = Vm::new(&mir);

    // 1. Exact i64::MIN parse.
    let min_str = b"-9223372036854775808";
    let res = vm
        .call_by_name(
            "parse_i64_slice",
            slice_args(width, min_str),
        )
        .expect("parse_i64_slice executes");
    match res {
        Value::Enum { variant: 0, payload, .. } => {
            assert_eq!(payload, vec![Value::I64(i64::MIN)]);
        }
        other => panic!("expected Ok(i64::MIN), got {other:?}"),
    }

    // 2. i64::MIN - 1 underflow rejection.
    let under_str = b"-9223372036854775809";
    let res = vm
        .call_by_name(
            "parse_i64_slice",
            slice_args(width, under_str),
        )
        .expect("parse_i64_slice underflow executes");
    assert!(matches!(res, Value::Enum { variant: 1, .. }), "expected Err on underflow, got {res:?}");

    // 3. Empty slice and invalid digit rejection.
    let res = vm
        .call_by_name("parse_i64_slice", slice_args(width, b""))
        .expect("empty parse executes");
    assert!(matches!(res, Value::Enum { variant: 1, .. }));

    let res = vm
        .call_by_name("parse_u64_slice", slice_args(width, b"12x4"))
        .expect("invalid digit parse executes");
    assert!(matches!(res, Value::Enum { variant: 1, .. }));

    // 4. Negative zero `-0.0` sign bit preservation in parse_f64_slice + cmp_f64_total.
    let nz = vm
        .call_by_name("parse_f64_slice", slice_args(width, b"-0.0"))
        .expect("parse -0.0 executes");
    match nz {
        Value::Enum { variant: 0, payload, .. } => match payload.as_slice() {
            [Value::F64(v)] => {
                assert_eq!(*v, 0.0f64);
                assert!(v.is_sign_negative(), "expected -0.0 negative sign bit");
            }
            other => panic!("unexpected payload {other:?}"),
        },
        other => panic!("expected Ok(-0.0), got {other:?}"),
    }

    // 5. Execute io's two freestanding numeric test functions live in VM.
    for test_fn in mir.functions.iter().filter(|f| {
        f.name.starts_with("__test_")
            && (f.name.contains("i64") || f.name.contains("0_0"))
    }) {
        let mut tvm = Vm::new(&mir);
        tvm.call_by_name(&test_fn.name, Vec::new())
            .unwrap_or_else(|e| panic!("VM test {} failed: {e}", test_fn.name));
        assert_eq!(tvm.alloc_count, 0, "freestanding test {} allocated!", test_fn.name);
    }

    assert_eq!(vm.alloc_count, 0, "freestanding std/io must perform zero heap allocations");
}

#[test]
fn utf8_slice_validation_and_json_escape_vm_execution_zero_alloc() {
    for width in [PointerWidth::W32, PointerWidth::W64] {
        check_utf8(width);
    }
}

fn check_utf8(width: PointerWidth) {
    let utf8 = get_module("utf8").expect("utf8 module");
    let mir = compile_to_mir_for_target("std_utf8", utf8.source(), BuildProfile::Dev, width).expect("utf8 compiles to MIR");
    let mut vm = Vm::new(&mir);

    // Valid mixed 1/2/3/4-byte UTF-8: "aé€😀" -> 4 scalars.
    let mixed = "aé€😀".as_bytes();
    let res = vm
        .call_by_name(
            "validate_utf8_slice",
            slice_args(width, mixed),
        )
        .expect("validate_utf8_slice executes");
    match res {
        Value::Enum { variant: 0, payload, .. } => assert_eq!(payload, vec![word(width, 4)]),
        other => panic!("expected Ok(4), got {other:?}"),
    }

    // Invalid UTF-8 (overlong 0xC0 0xAF and surrogate ED A0 80) rejected.
    for bad in [&[0xc0u8, 0xaf][..], &[0xedu8, 0xa0, 0x80][..], &[0xf0u8, 0x9f, 0x98][..]] {
        let res = vm
            .call_by_name(
                "validate_utf8_slice",
                slice_args(width, bad),
            )
            .expect("invalid utf8 executes");
        assert!(matches!(res, Value::Enum { variant: 1, .. }), "expected Err for {bad:02x?}");
    }

    // Execute utf8's encode + json surrogate-pair round-trip test live in VM.
    let mut ran_utf8_tests = 0usize;
    for test_fn in mir
        .functions
        .iter()
        .filter(|f| f.name.starts_with("__test_") && f.name.contains("encode_utf8_scalar"))
    {
        let mut tvm = Vm::new(&mir);
        tvm.call_by_name(&test_fn.name, Vec::new())
            .unwrap_or_else(|e| panic!("VM test {} failed: {e}", test_fn.name));
        assert_eq!(tvm.alloc_count, 0, "utf8 test {} allocated!", test_fn.name);
        ran_utf8_tests += 1;
    }
    assert!(ran_utf8_tests >= 1, "expected at least one utf8 VM test to run");

    assert_eq!(vm.alloc_count, 0, "std/utf8 must perform zero heap allocations");
}

#[test]
fn execute_all_bundled_tests() {
    let mut failures = Vec::new();
    for module in ALL_MODULES {
        let parsed = parse(slime_diagnostics::FileId(0), module.source());
        assert!(!parsed.diagnostics.has_errors(), "parse {}", module.name);
        let hir = lower_std_module(ModuleId(0), module.name, &parsed.module);
        assert!(!hir.diagnostics.has_errors(), "lower {}", module.name);
        let checked = check_module(&hir);
        assert!(!checked.diagnostics.has_errors(), "check {}", module.name);
        let mir = lower_to_mir(module.name, &hir, &checked).expect("lower bundled module");
        let tests: Vec<_> = mir.functions.iter().filter(|f| f.name.starts_with("__test_")).collect();
        let expected = module.source().lines().filter(|s| s.trim_start().starts_with("test \"")).count();
        assert!(expected > 0, "no tests in {}", module.name);
        assert_eq!(tests.len(), expected, "missing tests in {}", module.name);
        for f in tests {
            let mut vm = Vm::new(&mir);
            if let Err(error) = vm.call_by_name(&f.name, vec![]) {
                failures.push(format!("{} {}: {error:?}", module.name, f.name));
            }
            if matches!(module.layer, StdLayer::TextData | StdLayer::Freestanding) {
                assert_eq!(vm.alloc_count, 0, "{} {}", module.name, f.name);
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn smallvec_inline_path_performs_zero_heap_allocations() {
    let src = r#"
pub fn inline_only() -> i32 {
    let mut v = smallvec_new(0)
    let mut i = 0
    while i < 8 {
        smallvec_push(mut v, i * 10)
        i += 1
    }
    if smallvec_is_spilled(v) { return -1 }
    let removed = match smallvec_swap_remove(mut v, 1usize) { Some(x) => x, None => -1 }
    let moved = match smallvec_get(v, 1usize) { Some(x) => x, None => -1 }
    removed + moved
}
"#;
    let combined = format!("{}\n{src}", get_module("smallvec").expect("smallvec").source());
    let mir = compile_to_mir_for_target("std_smallvec_inline", &combined, BuildProfile::Dev, PointerWidth::W64)
        .expect("smallvec compiles");
    let mut vm = Vm::new(&mir);
    let out = vm.call_by_name("inline_only", vec![]).expect("inline_only executes");
    assert_eq!(out, Value::I32(80));
    assert_eq!(vm.alloc_count, 0, "SmallVec8 <= 8 elements must perform zero heap allocations");
}
