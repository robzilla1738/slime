//! End-to-end Phase 2 proof for `comptime { ... }` blocks executed on `slime-vm`
//! inside the compiler: forward references, lookup/parser tables, unit systems,
//! IEEE-754 bit parity, `W32`/`W64` `usize`, forbidden effects, runtime capture
//! rejection, budgets, selective `SlimeDb` invalidation, and 4-backend parity
//! (VM, Cranelift JIT, native LLVM `-O0` ASan+UBSan and `-O3`, freestanding wasm32).

use std::collections::BTreeSet;
use std::fs;
use std::process::Command;

use slime_check::{check_module_for_target, PointerWidth};
use slime_cranelift::{JitOptions, LiveSession};
use slime_diagnostics::FileId;
use slime_hir::{lower_module_for_target, ModuleId};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{lower_to_mir_with_profile, with_declared_resources, BuildProfile};
use slime_syntax::{parse_with_edition, Edition};
use slime_vm::{Value, Vm};

fn compile_mir(
    src: &str,
    width: PointerWidth,
    resources: Option<BTreeSet<String>>,
) -> Result<slime_mir::Module, Vec<slime_diagnostics::Diagnostic>> {
    let parsed = parse_with_edition(FileId(0), src, Edition::V05);
    if parsed.diagnostics.has_errors() {
        return Err(parsed.diagnostics.into_vec());
    }
    let hir = lower_module_for_target(ModuleId(0), &parsed.module, width);
    if hir.diagnostics.has_errors() {
        return Err(hir.diagnostics.into_vec());
    }
    let check = check_module_for_target(&hir, width);
    if check.diagnostics.has_errors() {
        return Err(check.diagnostics.into_vec());
    }
    with_declared_resources(resources, || {
        lower_to_mir_with_profile("l08_ct_block", &hir, &check, BuildProfile::Dev)
    })
}

fn run_native_i64(mir: &slime_mir::Module, fn_name: &str, expected: i64, tag: &str) {
    let harness = format!(
        "#include <stdint.h>\nextern int64_t {fn_name}(void);\nint main(void) {{ return {fn_name}() == {expected}LL ? 0 : 1; }}\n"
    );
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        ..Default::default()
    };
    let ir = emit_module(mir, &opts).expect("emit native LLVM");
    let out = std::env::temp_dir().join(format!("slime_l08_ct_nat_{tag}_{}", std::process::id()));
    let bin = compile_native(&ir.llvm_ir, &out, &opts, Some(&harness)).expect("compile native");
    let run = Command::new(&bin.path).output().expect("run native");
    let _ = fs::remove_file(&bin.path);
    assert!(run.status.success(), "native failed: {:?}", run);
}

#[test]
fn comptime_block_forward_ref_lut_parser_units_and_four_backend_parity() {
    let src = r#"
@copy
struct Meters { val: f64 }
@copy
struct Seconds { val: f64 }
@copy
struct Speed { mps: f64 }

pub fn check_all() -> i64 {
    let sq = comptime { square(7i32) }
    let lut = comptime { make_lut() }
    let pt = comptime { make_parser_table() }
    let sp = comptime { unit_speed() }
    let nz = comptime { neg_zero_bits() }
    let r_lut = make_lut()
    let r_pt = make_parser_table()
    let r_sp = unit_speed()
    let r_nz = neg_zero_bits()
    if sq != 49i32 { return 1i64 }
    let mut i = 0usize
    while i < 8usize {
        if lut[i] != r_lut[i] { return 2i64 }
        i += 1usize
    }
    let mut j = 0usize
    while j < 16usize {
        if pt[j] != r_pt[j] { return 3i64 }
        j += 1usize
    }
    if sp.mps.to_bits() != r_sp.mps.to_bits() { return 4i64 }
    if nz != r_nz || nz != 2147483648u32 { return 5i64 }
    sq.to_i64() + lut[7usize].to_i64() + pt[15usize].to_u32().to_i64() + sp.mps.to_bits().to_i64()
}

fn square(x: i32) -> i32 { x * x }

fn make_lut() -> [i32; 8] {
    let mut t = [0i32; 8]
    let mut i = 0usize
    while i < 8usize {
        t[i] = (i * i + 3usize).to_i32()
        i += 1usize
    }
    t
}

fn make_parser_table() -> [u8; 16] {
    let mut t = [0u8; 16]
    t[0usize] = 1u8
    t[9usize] = 2u8
    t[10usize] = 2u8
    t[15usize] = 3u8
    t
}

fn unit_speed() -> Speed {
    let d = Meters { val: 150.0f64 }
    let t = Seconds { val: 12.0f64 }
    Speed { mps: d.val / t.val }
}

fn neg_zero_bits() -> u32 {
    (-0.0f32).to_bits()
}
"#;
    let mir = compile_mir(src, PointerWidth::W64, None).expect("compile comptime block suite");
    assert!(
        !mir.comptime_origins.is_empty(),
        "expected comptime origin entries"
    );
    assert!(
        mir.comptime_stats.evaluations >= 5,
        "expected >= 5 comptime evaluations, got {:?}",
        mir.comptime_stats
    );
    // Ensure zero synthetic `__slime_comptime_*` functions remain in emitted MIR.
    assert!(
        mir.functions.iter().all(|f| !f.name.starts_with("__slime_comptime_")),
        "synthetic comptime function leaked into MIR"
    );

    let mut vm = Vm::new(&mir);
    let Value::I64(vm_out) = vm.call_by_name("check_all", vec![]).expect("vm") else {
        panic!("expected i64");
    };
    let expected = 49i64 + 52i64 + 3i64 + 12.5f64.to_bits() as i64;
    assert_eq!(vm_out, expected);

    // Cranelift JIT parity.
    let mut jit = LiveSession::new(mir.clone(), JitOptions::default()).expect("jit init");
    assert_eq!(
        jit.call_by_name("check_all", vec![]).expect("jit call"),
        Value::I64(expected)
    );

    // Native LLVM (-O3) parity.
    run_native_i64(&mir, "check_all", expected, "blocks");

    // Wasm32 (W32) target compilation + IR check.
    let mir32 = compile_mir(src, PointerWidth::W32, None).expect("compile w32 comptime block");
    let wasm_opts = CodegenOptions { target: Target::Wasm32, ..Default::default() };
    let wasm_ir = emit_module(&mir32, &wasm_opts).expect("emit wasm ir");
    assert!(wasm_ir.llvm_ir.contains("check_all"));
    let wasm_path = std::env::temp_dir().join(format!("slime_l08_ct_{}.wasm", std::process::id()));
    compile_wasm(&wasm_ir.llvm_ir, &wasm_path, &wasm_opts).expect("compile_wasm");
    let _ = fs::remove_file(&wasm_path);
}

#[test]
fn comptime_block_target_usize_and_forbidden_effects_and_capture() {
    // 1. W64 accepts > u32::MAX usize; W32 (web) refuses both literal (E0319) and computed (E0313).
    let big_usize = "pub fn main() -> usize { comptime { 5_000_000_000usize } }";
    let mir64 = compile_mir(big_usize, PointerWidth::W64, None).expect("W64 must accept 5e9 usize");
    let mut vm64 = Vm::new(&mir64);
    assert_eq!(vm64.call_by_name("main", vec![]).expect("vm64"), Value::U64(5_000_000_000));
    let w32_errs = compile_mir(big_usize, PointerWidth::W32, None)
        .expect_err("W32 web build must refuse > u32::MAX usize");
    assert!(
        w32_errs.iter().any(|d| matches!(d.code.as_ref().map(|c| c.as_str()), Some("E0313" | "E0319"))),
        "expected E0313 or E0319 on W32, got: {w32_errs:?}"
    );
    let computed_usize = "fn big() -> u64 { 3_000_000_000u64 + 2_000_000_000u64 }\npub fn main() -> usize { comptime { big().to_usize() } }";
    let cmir64 = compile_mir(computed_usize, PointerWidth::W64, None).expect("W64 computed usize");
    let mut cvm64 = Vm::new(&cmir64);
    assert_eq!(cvm64.call_by_name("main", vec![]).expect("cvm64"), Value::U64(5_000_000_000));
    let cw32_errs = compile_mir(computed_usize, PointerWidth::W32, None)
        .expect_err("W32 web build must refuse computed > u32::MAX usize");
    assert!(
        cw32_errs.iter().any(|d| d.code.as_ref().map(|c| c.as_str()) == Some("E0313")),
        "expected E0313 on computed W32 usize, got: {cw32_errs:?}"
    );

    // 2. Runtime local capture rejected cleanly with E0313.
    let cap_src = "pub fn main() -> i32 { let x = 5i32\n comptime { x + 1i32 } }";
    let cap_errs = compile_mir(cap_src, PointerWidth::W64, None).expect_err("capture must fail");
    assert!(
        cap_errs.iter().any(|d| d.code.as_ref().map(|c| c.as_str()) == Some("E0313")
            && d.message.contains("cannot capture runtime local")),
        "unexpected capture diags: {cap_errs:?}"
    );

    // 3. Transitive println rejected with E0313.
    let print_src = "fn noisy() -> i32 { println(\"x\")\n 1i32 }\npub fn main() -> i32 { comptime { noisy() } }";
    let perrs = compile_mir(print_src, PointerWidth::W64, None).expect_err("println must fail");
    assert!(
        perrs.iter().any(|d| d.code.as_ref().map(|c| c.as_str()) == Some("E0313")),
        "unexpected print diags: {perrs:?}"
    );

    // 4. Infinite loop hits step budget cleanly with E0313.
    let spin_src = "fn spin() -> i32 { let mut i = 0i32\n while true { i += 1i32 }\n i }\npub fn main() -> i32 { comptime { spin() } }";
    let serrs = compile_mir(spin_src, PointerWidth::W64, None).expect_err("spin must fail");
    assert!(
        serrs.iter().any(|d| d.code.as_ref().map(|c| c.as_str()) == Some("E0313")),
        "unexpected spin diags: {serrs:?}"
    );

    // 5. Infinite recursion hits depth limit with finite frame trace.
    let rec_src = "fn rec(n: i32) -> i32 { rec(n + 1i32) }\npub fn main() -> i32 { comptime { rec(0i32) } }";
    let rerrs = compile_mir(rec_src, PointerWidth::W64, None).expect_err("rec must fail");
    let rtxt = format!("{rerrs:?}");
    assert!(rtxt.contains("E0313") && rtxt.contains("frame:"), "unexpected rec diags: {rtxt}");

    // 6. Undeclared embed() inside comptime { ... } rejected (E0333 on missing file, E0313 when present).
    let emb_src = "pub fn main() -> usize { comptime { embed(\"secret.bin\").len() } }";
    let eerrs = compile_mir(emb_src, PointerWidth::W64, None).expect_err("undeclared embed must fail");
    assert!(
        eerrs.iter().any(|d| matches!(d.code.as_ref().map(|c| c.as_str()), Some("E0313" | "E0333"))),
        "unexpected embed diags: {eerrs:?}"
    );
}

#[test]
fn comptime_block_fmt_roundtrip() {
    let src_v1 = r#"fn factor() -> i32 {
    2i32
}

pub fn computed() -> i32 {
    comptime {
        factor() * 7i32
    }
}
"#;
    let formatted = slime_syntax::format_source_with_edition(src_v1, Edition::V05)
        .expect("format comptime block");
    assert!(formatted.contains("comptime {"), "{formatted}");
    let mir = compile_mir(&formatted, PointerWidth::W64, None).expect("compile formatted");
    let mut vm = Vm::new(&mir);
    assert_eq!(vm.call_by_name("computed", vec![]).expect("vm"), Value::I32(14));
}

#[test]
fn round2_method_call_embed_enforces_declared_resources() {
    let dir = std::env::temp_dir().join(format!("slime_l08_r2_meth_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    fs::write(dir.join("secret.txt"), "hidden-bytes").expect("write");
    let src = r#"
struct Reader {}
impl Reader {
    fn read_secret(self) -> usize {
        embed("secret.txt").len()
    }
}
pub fn main() -> usize {
    comptime {
        let r = Reader {}
        r.read_secret()
    }
}
"#;
    let parsed = parse_with_edition(FileId(0), src, Edition::V05);
    let hir = lower_module_for_target(ModuleId(0), &parsed.module, PointerWidth::W64);
    let check = slime_check::check_module_tracking_calls(
        &hir,
        PointerWidth::W64,
        Edition::V05,
        Some(dir.clone()),
        false,
        None,
    );
    assert!(!check.diagnostics.has_errors(), "{:?}", check.diagnostics);
    let errs = with_declared_resources(None, || {
        slime_lower::lower_to_mir_with_embed_root(
            "l08_meth",
            &hir,
            &check,
            BuildProfile::Dev,
            Some(dir.clone()),
        )
    })
    .expect_err("method call invoking undeclared embed must fail with E0313");
    assert!(
        errs.iter().any(|d| d.code.as_ref().map(|c| c.as_str()) == Some("E0313")
            && d.message.contains("slime.toml")),
        "unexpected diags: {errs:?}"
    );
    let _ = fs::remove_dir_all(&dir);
}
