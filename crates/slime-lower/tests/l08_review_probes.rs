//! Focused probes isolating remaining L08 blind adversarial sub-cases.

use std::collections::BTreeSet;
use slime_check::PointerWidth;
use slime_diagnostics::Diagnostic;
use slime_lower::comptime_eval::{eval_source_fn, ComptimeLimits};
use slime_lower::expand::{expand_source, source_may_use_custom_derives};
use slime_lower::{compile_source_for_target_with_edition, compile_to_mir_for_target_with_edition, with_declared_resources};
use slime_syntax::Edition;

fn compile_mir(src: &str, width: PointerWidth) -> Result<slime_mir::Module, Vec<Diagnostic>> {
    compile_to_mir_for_target_with_edition("l08_probe", src, slime_lower::BuildProfile::Dev, width, Edition::V05)
}

fn has_code(diags: &[Diagnostic], code: &str) -> bool {
    diags.iter().any(|d| d.code.as_ref().map(|c| c.as_str()) == Some(code))
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("slime_l08_probe_{tag}_{}_{nanos}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    dir
}

#[test]
fn probe_1_inf_loop_step_budget() {
    let err = compile_mir("pub fn main() -> i32 { comptime { loop {}\n0i32 } }", PointerWidth::W64)
        .expect_err("inf loop must fail");
    assert!(has_code(&err, "E0313"), "got {err:?}");
}

#[test]
fn probe_2_mutual_rec_depth_trace() {
    let src = r#"
fn ping(n: i32) -> i32 { pong(n + 1i32) }
fn pong(n: i32) -> i32 { ping(n + 1i32) }
pub fn main() -> i32 { comptime { ping(0i32) } }
"#;
    let err = compile_mir(src, PointerWidth::W64).expect_err("mutual rec must fail");
    assert!(has_code(&err, "E0313"), "got {err:?}");
    let notes: usize = err.iter().map(|d| d.notes.len()).sum();
    eprintln!("probe_2 notes={notes} diag={err:?}");
    assert!(notes > 0 && notes <= 20);
}

#[test]
fn probe_3_memory_bomb_string_doubling() {
    let src = r#"
pub fn blow() -> usize {
    let mut s = String.from("abcd")
    let mut i = 0i32
    while i < 23i32 {
        let copy = s.clone()
        s.push_str(copy.as_str())
        i += 1i32
    }
    s.len()
}
"#;
    let err = eval_source_fn(src, "blow", PointerWidth::W64, None, None, ComptimeLimits::default())
        .expect_err("32 MiB string must exceed 16 MiB budget");
    eprintln!("probe_3 err={err:?}");
    assert!(has_code(&err, "E0313"), "got {err:?}");
}

#[test]
fn probe_4_runtime_traps_in_comptime() {
    for (label, body) in [
        ("overflow", "let x: i32 = 2147483647i32\nx + 1i32"),
        ("div0", "let x: i32 = 1i32\nlet y: i32 = 0i32\nx / y"),
        ("mod0", "let x: i32 = 1i32\nlet y: i32 = 0i32\nx % y"),
        ("oob", "let xs = [1i32, 2i32]\nxs[5usize]"),
    ] {
        let src = format!("pub fn main() -> i32 {{ comptime {{ {body} }} }}");
        let res = compile_mir(&src, PointerWidth::W64);
        assert!(res.is_err(), "{label} must fail at compile time");
        assert!(has_code(&res.expect_err("expected error"), "E0313"), "{label} must report E0313");
    }
}

#[test]
fn probe_5_cyclic_derive_depth() {
    let src = r#"
derive fn cyc(info: TypeInfo) -> Items {
    let mut out = items_new()
    let mut attrs = Vec.new()
    attrs.push(String.from("derive(cyc)"))
    let mut fields = Vec.new()
    fields.push(field_spec("x", "i32", true))
    out.items.push(item_struct("{info.name}_next", true, attrs, fields, ""))
    out
}

@derive(cyc)
struct Seed { x: i32 }
"#;
    let err = expand_source(
        src,
        PointerWidth::W64,
        Edition::V05,
        None,
        None,
        ComptimeLimits { max_depth: 5, ..Default::default() },
    )
    .expect_err("recursive derive must fail");
    eprintln!("probe_5 err={err:?}");
    assert!(has_code(&err, "E0313"));
}

#[test]
fn probe_6_method_embed_bypass() {
    let root = temp_dir("method_embed");
    std::fs::write(root.join("secret.txt"), "TOP_SECRET_DATA").expect("review test");
    std::fs::write(root.join("allowed.txt"), "PUBLIC").expect("review test");
    let declared: BTreeSet<String> = ["allowed.txt".to_owned()].into_iter().collect();
    let src = r#"
@copy
struct Reader {}
impl Reader {
    fn read_secret(self) -> usize {
        let b = embed("secret.txt")
        b.len()
    }
}
pub fn run() -> usize {
    let n = comptime {
        let r = Reader {}
        r.read_secret()
    }
    n
}
"#;
    let parsed = slime_syntax::parse_with_edition(slime_diagnostics::FileId(0), src, Edition::V05);
    let hir = slime_hir::lower_module_for_target(slime_hir::ModuleId(0), &parsed.module, PointerWidth::W64);
    let check = slime_check::check_module_tracking_calls(&hir, PointerWidth::W64, Edition::V05, Some(root.clone()), false, None);
    assert!(!check.diagnostics.has_errors(), "check errs: {:?}", check.diagnostics);
    let res = with_declared_resources(Some(declared), || {
        slime_lower::lower_to_mir_with_embed_root("m", &hir, &check, slime_lower::BuildProfile::Dev, Some(root.clone()))
    });
    let _ = std::fs::remove_dir_all(&root);
    eprintln!("probe_6 res={:?}", res.as_ref().map(|m| m.comptime_origins.clone()));
    assert!(res.is_err(), "method embed of undeclared secret must fail");
}

#[test]
fn probe_7_comptime_method_embed_space_and_declared_stale_cache() {
    let root = temp_dir("method_cache");
    std::fs::write(root.join("asset.txt"), "AAA").expect("review test");
    let declared: BTreeSet<String> = ["asset.txt".to_owned()].into_iter().collect();
    let src = r#"
@copy
struct Reader {}
impl Reader {
    fn len_asset(self) -> usize {
        let b = embed("asset.txt")
        b.len()
    }
}
pub fn run() -> usize {
    comptime {
        let r = Reader {}
        r.len_asset()
    }
}
"#;
    let eval_once = || {
        let parsed = slime_syntax::parse_with_edition(slime_diagnostics::FileId(0), src, Edition::V05);
        let hir = slime_hir::lower_module_for_target(slime_hir::ModuleId(0), &parsed.module, PointerWidth::W64);
        let check = slime_check::check_module_tracking_calls(&hir, PointerWidth::W64, Edition::V05, Some(root.clone()), false, None);
        assert!(!check.diagnostics.has_errors(), "check errs: {:?}", check.diagnostics);
        with_declared_resources(Some(declared.clone()), || {
            slime_lower::lower_to_mir_with_embed_root("m1", &hir, &check, slime_lower::BuildProfile::Dev, Some(root.clone()))
        })
    };
    let m1 = eval_once().expect("m1");
    let v1 = slime_vm::Vm::new(&m1).call_by_name("run", vec![]).expect("review test");
    std::fs::write(root.join("asset.txt"), "ABCDEFGH").expect("review test");
    let m2 = eval_once().expect("m2");
    let v2 = slime_vm::Vm::new(&m2).call_by_name("run", vec![]).expect("review test");
    let _ = std::fs::remove_dir_all(&root);
    eprintln!("probe_7 v1={v1:?} v2={v2:?} o1={:?} o2={:?}", m1.comptime_origins, m2.comptime_origins);
    assert_eq!(v1, slime_vm::Value::U64(3));
    assert_eq!(v2, slime_vm::Value::U64(8), "modifying declared asset read by method inside comptime returned stale cached value!");
}

#[test]
fn probe_16_blame_substring_id_vs_idx() {
    // Error message contains `.idx` / `` `idx` `` when `id` is an earlier field in the struct.
    let src = r#"derive fn bad_on_idx(info: TypeInfo) -> Items {
    let mut out = items_new()
    let mut body = Vec.new()
    body.push(String.from("v.idx_missing"))
    let mut ps = Vec.new()
    ps.push(param("v", info.name.as_str()))
    out.items.push(item_fn("read_bad", true, ps, "i32", body, ""))
    out
}

@derive(bad_on_idx)
struct Record {
    id: i32,
    ok: bool,
    idx: i32,
}
"#;
    let err = compile_source_for_target_with_edition(src, PointerWidth::W64, Edition::V05)
        .expect_err("must fail");
    let id_line = src.lines().position(|l| l.contains("id: i32")).expect("review test") + 1;
    let off = err[0].labels[0].span.start as usize;
    let got_line = src[..off.min(src.len())].bytes().filter(|&b| b == b'\n').count() + 1;
    eprintln!("probe_16 id_line={id_line} got_line={got_line} err={err:?}");
    assert_ne!(got_line, id_line, "blame remapping falsely blamed `id` (line {id_line}) via substring match on `{}`!", err[0].message);
}

#[test]
fn probe_17_comptime_table_read_global_and_reserve_mem() {
    // Check `Vec.with_capacity` / large capacity reservation before returning.
    let src = r#"
pub fn big_reserve() -> usize {
    let mut v: Vec<u64> = Vec.with_capacity(4_000_000usize)
    v.push(1u64)
    v.len()
}
"#;
    let res = eval_source_fn(src, "big_reserve", PointerWidth::W64, None, None, ComptimeLimits::default());
    eprintln!("probe_17 res={res:?}");
    assert!(res.is_err(), "4M x u64 (32 MiB) reservation must exceed 16 MiB memory budget!");
}

#[test]
fn probe_8_derive_fn_fat_ptr_dyn_print() {
    let src = r#"
trait Doer {
    fn act(self) -> i32
}
@copy
struct Loud {}
impl Doer for Loud {
    fn act(self) -> i32 {
        println("ESCAPED_PRINT")
        7i32
    }
}
fn invoke(d: dyn Doer) -> i32 {
    d.act()
}
pub fn main() -> i32 {
    comptime {
        let l = Loud {}
        invoke(l)
    }
}
"#;
    let res = compile_mir(src, PointerWidth::W64);
    eprintln!("probe_8 res={:?}", res.as_ref().map(|m| m.functions.len()));
    assert!(res.is_err(), "dyn Doer hiding println must fail cleanly (not panic!)");
}

#[test]
fn probe_9_source_may_use_custom_derives_space_only() {
    assert!(
        source_may_use_custom_derives("@derive (MyCustom)\nstruct S { a: i32 }\n"),
        "source_may_use_custom_derives must detect `@derive (` with space!"
    );
    assert!(
        source_may_use_custom_derives("derive\nfn foo(info: TypeInfo) -> Items { items_new() }\n"),
        "source_may_use_custom_derives must detect `derive\\nfn` with newline!"
    );
}

#[test]
fn probe_10_blame_line_prefix_detail() {
    let src = r#"derive fn bad_on_idx(info: TypeInfo) -> Items {
    let mut out = items_new()
    let mut body = Vec.new()
    body.push(String.from("let x: i32 = v.idx"))
    let mut ps = Vec.new()
    ps.push(param("v", info.name.as_str()))
    out.items.push(item_fn("read_bad", true, ps, "i32", body, ""))
    out
}

@derive(bad_on_idx)
struct Record {
    id: i32,
    ok: bool,
    idx: String,
}
"#;
    let err = compile_source_for_target_with_edition(src, PointerWidth::W64, Edition::V05)
        .expect_err("must fail");
    eprintln!("probe_10 err={err:?}");
    let attr_line = src.lines().position(|l| l.contains("@derive")).expect("review test") + 1;
    let id_line = src.lines().position(|l| l.contains("id: i32")).expect("review test") + 1;
    let idx_line = src.lines().position(|l| l.contains("idx: String")).expect("review test") + 1;
    let off = err[0].labels[0].span.start as usize;
    let got_line = src[..off.min(src.len())].bytes().filter(|&b| b == b'\n').count() + 1;
    eprintln!("probe_10 attr={attr_line} id={id_line} idx={idx_line} got={got_line}");
}

#[test]
fn probe_11_vec_method_embed_in_derive() {
    let root = temp_dir("derive_ws_nested");
    std::fs::write(root.join("secret.txt"), "SECRET_BYTES").expect("review test");
    let declared: BTreeSet<String> = BTreeSet::new();
    let src = r#"
derive fn peek(info: TypeInfo) -> Items {
    let b = embed ("secret.txt")
    let mut out = items_new()
    out.items.push(item_const("LEN", true, "usize", "{b.len()}usize", ""))
    out
}
@derive(peek)
struct S { a: i32 }
"#;
    let res = expand_source(src, PointerWidth::W64, Edition::V05, Some(&root), Some(&declared), ComptimeLimits::default());
    let _ = std::fs::remove_dir_all(&root);
    eprintln!("probe_11 res={:?}", res.as_ref().map(|e| &e.source));
    assert!(res.is_err(), "derive `embed (\"secret.txt\")` bypassed declared_resources!");
}

#[test]
fn probe_12_target_usize_cast_behavior() {
    let cast = r#"
pub fn main() -> usize {
    comptime {
        let big: u64 = 4294967296u64
        big.to_usize()
    }
}
"#;
    let res32 = compile_mir(cast, PointerWidth::W32);
    eprintln!("probe_12 res32={:?}", res32.as_ref().map(|m| m.functions.len()));
    if let Ok(m32) = res32 {
        let mut vm32 = slime_vm::Vm::new(&m32);
        let v32 = vm32.call_by_name("main", vec![]).expect("review test");
        eprintln!("probe_12 vm32 value={v32:?}");
        assert_ne!(v32, slime_vm::Value::U32(0), "W32 silently truncated 4294967296u64.to_usize() to 0!");
    }
}

#[test]
fn probe_13_vec_literal_neg_zero_in_comptime() {
    let src = r#"
pub fn neg_zero_vec_bits() -> u32 {
    let v = comptime { vec2(f32.from_bits(0x80000000u32), 1.0f32) }
    v.x.to_bits()
}
"#;
    let m = compile_mir(src, PointerWidth::W64).expect("vec2 -0.0");
    let got = slime_vm::Vm::new(&m).call_by_name("neg_zero_vec_bits", vec![]).expect("review test");
    assert_eq!(got, slime_vm::Value::U32(0x80000000));
}

#[test]
fn probe_14_embed_in_comptime_for_inside_derive_and_missing_file() {
    let root = temp_dir("derive_tab");
    std::fs::write(root.join("secret.txt"), "S").expect("review test");
    let declared: BTreeSet<String> = BTreeSet::new();
    let src = "pub fn f() -> usize { let b = embed\t(\"secret.txt\")\nb.len() }\n";
    let res = eval_source_fn(src, "f", PointerWidth::W64, Some(&root), Some(&declared), ComptimeLimits::default());
    let _ = std::fs::remove_dir_all(&root);
    assert!(res.is_err(), "tab before paren in `embed\\t(\"secret.txt\")` bypassed declared_resources!");
}

#[test]
fn probe_15_fat_ptr_non_print_indirect_call_in_comptime() {
    // Also check if `dyn Trait` calling `Clock.now_ms` or `WriteGlobal` or pure method works/panics.
    let src = r#"
trait Calc { fn val(self) -> i32 }
@copy
struct Five {}
impl Calc for Five { fn val(self) -> i32 { 5i32 } }
fn run_it(c: dyn Calc) -> i32 { c.val() }
pub fn main() -> i32 { comptime { run_it(Five {}) } }
"#;
    let res = compile_mir(src, PointerWidth::W64);
    eprintln!("probe_15 pure dyn res={:?}", res.as_ref().map(|m| m.functions.len()));
}
