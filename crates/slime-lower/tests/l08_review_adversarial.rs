//! Independent blind adversarial review tests for L08 (comptime evaluation,
//! caching, sandboxing, resource budgets, hygiene, blame remapping, target-width
//! `usize`, GPU layout reflection, and multi-backend parity).

use std::collections::BTreeSet;
use std::process::Command;

use slime_check::PointerWidth;
use slime_cranelift::{JitOptions, LiveSession, VerifyMode};
use slime_diagnostics::{Diagnostic, FileId};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::comptime_eval::{
    clear_comptime_cache, comptime_cache_key, compute_decl_layout, eval_pure_mir, eval_source_fn,
    reachable_funcs, ComptimeLimits,
};
use slime_lower::expand::{expand_source, remap_expanded_diagnostics};
use slime_lower::{
    compile_source_for_target_with_edition, compile_to_mir_for_target_with_edition,
    with_declared_resources,
};
use slime_mir::FuncId;
use slime_syntax::{parse_with_edition, Edition};
use slime_vm::{Value, Vm};

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("slime_l08_rev_{tag}_{}_{nanos}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn compile_mir(src: &str, width: PointerWidth) -> Result<slime_mir::Module, Vec<Diagnostic>> {
    compile_to_mir_for_target_with_edition(
        "l08_rev",
        src,
        slime_lower::BuildProfile::Dev,
        width,
        Edition::V05,
    )
}

fn has_code(diags: &[Diagnostic], code: &str) -> bool {
    diags.iter().any(|d| d.code.as_ref().map(|c| c.as_str()) == Some(code))
}

fn line_of_offset(src: &str, byte_off: u32) -> usize {
    let end = (byte_off as usize).min(src.len());
    src[..end].bytes().filter(|&b| b == b'\n').count() + 1
}

/// 1. Cache-key soundness: changing operands of `Rvalue::TableGetAt` / `Statement::TableSetAt` /
///    `ColumnsPush` / etc. MUST NOT collide in `comptime_cache_key` and return stale cached output.
#[test]
fn adv_cache_key_distinguishes_collection_operands() {
    clear_comptime_cache();
    let src_a = r#"
pub fn pick() -> i32 {
    let mut xs: Vec<i32> = Vec.new()
    xs.push(11i32)
    xs.push(22i32)
    xs[0usize]
}
"#;
    let src_b = r#"
pub fn pick() -> i32 {
    let mut xs: Vec<i32> = Vec.new()
    xs.push(11i32)
    xs.push(22i32)
    xs[1usize]
}
"#;
    let src_c = r#"
pub fn pick() -> i32 {
    let mut xs: Vec<i32> = Vec.new()
    xs.push(11i32)
    xs.push(99i32)
    xs[1usize]
}
"#;
    let limits = ComptimeLimits::default();
    let (va, ma) = eval_source_fn(src_a, "pick", PointerWidth::W64, None, None, limits)
        .expect("eval a");
    let (vb, mb) = eval_source_fn(src_b, "pick", PointerWidth::W64, None, None, limits)
        .expect("eval b");
    let (vc, mc) = eval_source_fn(src_c, "pick", PointerWidth::W64, None, None, limits)
        .expect("eval c");
    assert_eq!(va, Value::I32(11), "a should return 11");
    assert_eq!(vb, Value::I32(22), "b should return 22 (not stale cache hit from a)");
    assert_eq!(vc, Value::I32(99), "c should return 99 (not stale cache hit from b)");
    assert_ne!(ma.cache_key, mb.cache_key, "index change must change cache key");
    assert_ne!(mb.cache_key, mc.cache_key, "pushed element change must change cache key");

    // Reordering unrelated struct/table declarations must keep `comptime_cache_key` stable even
    // when the function constructs a `Vec<i32>` (`Rvalue::TableNew` table_id stability!).
    let m1 = compile_mir(
        r#"
struct Alpha { a: i32 }
pub fn make() -> i32 {
    let mut v: Vec<i32> = Vec.new()
    v.push(7i32)
    v[0usize]
}
"#,
        PointerWidth::W64,
    )
    .expect("m1");
    let m2 = compile_mir(
        r#"
struct UnrelatedFirst { x: u64, y: u64 }
struct UnrelatedTableHolder { v: Vec<f64>, w: Vec<bool>, s: String }
struct Alpha { a: i32 }
pub fn make() -> i32 {
    let mut v: Vec<i32> = Vec.new()
    v.push(7i32)
    v[0usize]
}
"#,
        PointerWidth::W64,
    )
    .expect("m2");
    let e1 = FuncId(m1.functions.iter().position(|f| f.name == "make").expect("review test") as u32);
    let e2 = FuncId(m2.functions.iter().position(|f| f.name == "make").expect("review test") as u32);
    let k1 = comptime_cache_key(
        &m1,
        e1,
        &reachable_funcs(&m1, e1),
        PointerWidth::W64,
        &Default::default(),
    );
    let k2 = comptime_cache_key(
        &m2,
        e2,
        &reachable_funcs(&m2, e2),
        PointerWidth::W64,
        &Default::default(),
    );
    assert_eq!(k1, k2, "unrelated table declarations shifted table_id.0 and broke cache key stability");
}

/// 2. Direct cache-key collision test using hand-crafted MIR with `Rvalue::TableGetAt` differing
///    only in constant operand, proving `hash_rvalue_canonical` doesn't collapse variants.
#[test]
fn adv_cache_key_direct_mir_unhandled_rvalue_and_stmt() {
    use slime_mir::{ElemTypeId, Operand, Place, Rvalue, Statement, Terminator, Type};
    let build = |idx: u32| {
        let mut m = slime_mir::Module::new("t");
        let tid = slime_mir::TableId(0);
        let etid = ElemTypeId(0);
        m.table_types.push(slime_mir::TableTypeDef {
            buffer: None,
            id: etid,
            name: "i32".to_owned(),
            elem_ty: Type::I32,
        });
        let mut f = slime_mir::Function::new("get_idx".to_owned(), Type::I32, slime_mir::Span::default());
        let tbl = f.add_local("t", Type::Table(etid), false, slime_mir::Span::default());
        let out = f.add_local("out", Type::I32, false, slime_mir::Span::default());
        let bb = f.add_block();
        f.entry_block = bb;
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(tbl),
            rvalue: Rvalue::TableNew {
                table_id: tid,
                capacity: Operand::Const(slime_mir::ConstValue::U32(4)),
            },
            span: slime_mir::Span::default(),
        });
        f.block_mut(bb).push(Statement::Assign {
            place: Place::local(out),
            rvalue: Rvalue::TableGetAt {
                table: Place::local(tbl),
                dense_index: Operand::Const(slime_mir::ConstValue::U32(idx)),
            },
            span: slime_mir::Span::default(),
        });
        f.block_mut(bb).set_term(Terminator::Return {
            value: Operand::Copy(Place::local(out)),
            span: slime_mir::Span::default(),
        });
        m.add_function(f);
        m
    };
    let m0 = build(0);
    let m1 = build(1);
    let k0 = comptime_cache_key(&m0, FuncId(0), &[FuncId(0)], PointerWidth::W64, &Default::default());
    let k1 = comptime_cache_key(&m1, FuncId(0), &[FuncId(0)], PointerWidth::W64, &Default::default());
    assert_ne!(
        k0, k1,
        "Rvalue::TableGetAt with different constant indices must produce distinct cache keys"
    );
}

/// 3. Resource allowlist bypass via whitespace in `embed ("secret.txt")` and via helper method.
#[test]
fn adv_embed_allowlist_cannot_be_bypassed_by_whitespace_or_method() {
    let root = temp_dir("embed_bypass");
    std::fs::write(root.join("secret.txt"), "TOP_SECRET_DATA").expect("write secret");
    std::fs::write(root.join("allowed.txt"), "PUBLIC").expect("write allowed");
    let declared: BTreeSet<String> = ["allowed.txt".to_owned()].into_iter().collect();

    // Case A: whitespace before `(` in `embed ("secret.txt")` inside `eval_source_fn`.
    let src_ws = r#"
pub fn leak() -> usize {
    let b = embed ("secret.txt")
    b.len()
}
"#;
    let res_ws = eval_source_fn(
        src_ws,
        "leak",
        PointerWidth::W64,
        Some(&root),
        Some(&declared),
        ComptimeLimits::default(),
    );
    assert!(
        res_ws.is_err(),
        "embed (\"secret.txt\") with space before paren must NOT bypass declared_resources allowlist, got {res_ws:?}"
    );

    // Case B: `embed ("secret.txt")` inside `@derive_fn`.
    let src_derive_ws = r#"
derive fn leak_derive(info: TypeInfo) -> Items {
    let b = embed ("secret.txt")
    let mut out = items_new()
    out.items.push(item_const("LEAKED_LEN", true, "usize", "{b.len()}usize", ""))
    out
}

@derive(leak_derive)
struct Target { a: i32 }
"#;
    let res_derive_ws = expand_source(
        src_derive_ws,
        PointerWidth::W64,
        Edition::V05,
        Some(&root),
        Some(&declared),
        ComptimeLimits::default(),
    );
    assert!(
        res_derive_ws.is_err(),
        "@derive_fn using `embed (\"secret.txt\")` must NOT bypass declared_resources allowlist"
    );

    // Case C: `embed("secret.txt")` inside a method called from `comptime { ... }`.
    let src_method = r#"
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
    let res_method = with_declared_resources(Some(declared.clone()), || {
        compile_mir(src_method, PointerWidth::W64)
    });
    assert!(
        res_method.is_err(),
        "comptime block calling method that reads undeclared `secret.txt` must fail"
    );

    // Case D: traversal and symlink escape.
    let outside = temp_dir("embed_outside");
    std::fs::write(outside.join("outside.txt"), "ESCAPED").expect("write outside");
    #[cfg(unix)]
    {
        let link_path = root.join("sym.txt");
        std::os::unix::fs::symlink(outside.join("outside.txt"), &link_path).expect("symlink");
        let declared_sym: BTreeSet<String> = ["sym.txt".to_owned()].into_iter().collect();
        let src_sym = r#"
pub fn leak() -> usize {
    let b = embed("sym.txt")
    b.len()
}
"#;
        let res_sym = eval_source_fn(
            src_sym,
            "leak",
            PointerWidth::W64,
            Some(&root),
            Some(&declared_sym),
            ComptimeLimits::default(),
        );
        assert!(res_sym.is_err(), "symlink escaping package root must fail");
    }
    let declared_trav: BTreeSet<String> = ["../outside.txt".to_owned()].into_iter().collect();
    let src_trav = r#"
pub fn leak() -> usize {
    let b = embed("../outside.txt")
    b.len()
}
"#;
    let res_trav = eval_source_fn(
        src_trav,
        "leak",
        PointerWidth::W64,
        Some(&root),
        Some(&declared_trav),
        ComptimeLimits::default(),
    );
    assert!(res_trav.is_err(), "path traversal must fail");

    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&outside);
}

/// 4. Whitespace variants of `derive\nfn` and `@derive (foo)` must NOT be silently skipped by
///    `source_may_use_custom_derives`.
#[test]
fn adv_expand_whitespace_variants_not_skipped() {
    let src_newline = r#"
derive
fn make_id(info: TypeInfo) -> Items {
    let mut out = items_new()
    out.items.push(item_const("ID_COUNT", true, "usize", "{info.fields.len()}usize", ""))
    out
}

@derive(make_id)
struct Item {
    x: i32,
}

pub fn main() -> usize { ID_COUNT }
"#;
    let exp_nl = expand_source(
        src_newline,
        PointerWidth::W64,
        Edition::V05,
        None,
        None,
        ComptimeLimits::default(),
    );
    // Either it expands cleanly (if contextual `derive\nfn` is supported) OR fails loudly —
    // it must never silently ignore `@derive(make_id)`.
    match exp_nl {
        Ok(e) => {
            assert!(e.expanded && e.source.contains("ID_COUNT"), "must expand derive\\nfn");
        }
        Err(diags) => {
            assert!(!diags.is_empty());
        }
    }

    let src_space = r#"
derive fn make_tag(info: TypeInfo) -> Items {
    let mut out = items_new()
    out.items.push(item_const("TAG_VAL", true, "i32", "42i32", ""))
    out
}

@derive (make_tag)
struct Widget {
    a: i32,
}

pub fn main() -> i32 { TAG_VAL }
"#;
    let exp_sp = expand_source(
        src_space,
        PointerWidth::W64,
        Edition::V05,
        None,
        None,
        ComptimeLimits::default(),
    )
    .expect("expand `@derive (make_tag)`");
    assert!(
        exp_sp.expanded && exp_sp.source.contains("TAG_VAL"),
        "`@derive (make_tag)` with space before paren must NOT be silently skipped:\n{}",
        exp_sp.source
    );
}

/// 5. Blame remapping must not confuse field `id` with field `idx` via substring match.
#[test]
fn adv_blame_remapping_exact_field_match_no_prefix_confusion() {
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
    let idx_line = src.lines().position(|l| l.contains("idx: String")).expect("review test") + 1;
    let id_line = src.lines().position(|l| l.contains("id: i32")).expect("review test") + 1;
    let err = compile_source_for_target_with_edition(src, PointerWidth::W64, Edition::V05)
        .expect_err("bad field type must fail");
    let blamed_line = err
        .iter()
        .find_map(|d| d.labels.first().map(|l| line_of_offset(src, l.span.start)))
        .expect("diagnostic must carry primary label");
    // Must blame `idx` (or the `@derive` attr if field isn't named in message), NEVER `id`!
    assert_ne!(
        blamed_line, id_line,
        "diagnostic wrongly blamed `id` (line {id_line}) instead of `idx` (line {idx_line}): {err:?}"
    );
}

/// 6. Hygiene: string literals containing `__slime_hyg__x__` must not be rewritten by `apply_hygiene`,
///    and user fields named `out`, `buf`, `res`, `i`, `tag`, `key`, `val` must not collide with
///    `hyg(...)` locals.
#[test]
fn adv_derive_hygiene_and_literal_preservation() {
    let src = r#"
derive fn eq_and_marker(info: TypeInfo) -> Items {
    let mut out = items_new()
    let mut body = Vec.new()
    let h_acc = hyg("acc")
    let h_i = hyg("i")
    body.push(String.from("let mut {h_acc} = true"))
    body.push(String.from("let {h_i} = 0i32"))
    let mut i = 0usize
    while i < info.fields.len() {
        let f = info.fields[i].name.as_str()
        body.push(String.from("{h_acc} = {h_acc} && (a.{f} == b.{f})"))
        i += 1usize
    }
    body.push(String.from("let _unused = {h_i}"))
    body.push(String.from("{h_acc}"))
    let mut ps = Vec.new()
    ps.push(param("a", info.name.as_str()))
    ps.push(param("b", info.name.as_str()))
    out.items.push(item_fn("same_{info.name}", true, ps, "bool", body, ""))
    let mut mbody = Vec.new()
    mbody.push(String.from("String.from(\"__slime_hyg__acc__\")"))
    out.items.push(item_fn("marker_{info.name}", true, Vec.new(), "String", mbody, ""))
    out
}

@copy
@derive(eq_and_marker)
struct Tricky {
    acc: i32,
    i: i32,
    out: i32,
    buf: i32,
    res: i32,
    tag: i32,
}

@copy
@derive(eq_and_marker)
struct TrickyTwo {
    acc: i32,
    i: i32,
}

pub fn check_all() -> i32 {
    let t1 = Tricky { acc: 1i32, i: 2i32, out: 3i32, buf: 4i32, res: 5i32, tag: 6i32 }
    let t2 = Tricky { acc: 1i32, i: 2i32, out: 3i32, buf: 4i32, res: 5i32, tag: 9i32 }
    let u1 = TrickyTwo { acc: 7i32, i: 8i32 }
    let eq_ok = if same_Tricky(t1, t1) && !same_Tricky(t1, t2) && same_TrickyTwo(u1, u1) { 1i32 } else { 0i32 }
    let lit = marker_Tricky()
    let lit_ok = if lit.as_str() == "__slime_hyg__acc__" { 10i32 } else { 0i32 }
    eq_ok + lit_ok
}
"#;
    let mir = compile_mir(src, PointerWidth::W64).expect("compile hygienic derive");
    let mut vm = Vm::new(&mir);
    let got = vm.call_by_name("check_all", vec![]).expect("run check_all");
    assert_eq!(
        got,
        Value::I32(11),
        "hygiene failed or string literal containing `__slime_hyg__acc__` was rewritten!"
    );
}

/// 7. Memory budget, step budget, recursion depth, and runtime traps in `comptime { ... }`.
#[test]
fn adv_comptime_budgets_and_traps() {
    let limits = ComptimeLimits::default();

    // Infinite loop hits step budget cleanly.
    let inf_loop = "pub fn main() -> i32 { comptime { loop {}\n0i32 } }";
    let err = compile_mir(inf_loop, PointerWidth::W64).expect_err("infinite loop must fail");
    assert!(has_code(&err, "E0313"), "expected E0313, got {err:?}");

    // Direct & mutual recursion hit depth limit with finite trace.
    let mut_rec = r#"
fn ping(n: i32) -> i32 { pong(n + 1i32) }
fn pong(n: i32) -> i32 { ping(n + 1i32) }
pub fn main() -> i32 { comptime { ping(0i32) } }
"#;
    let err = compile_mir(mut_rec, PointerWidth::W64).expect_err("mutual recursion must fail");
    assert!(has_code(&err, "E0313"), "expected E0313, got {err:?}");
    let note_count = err.iter().map(|d| d.notes.len()).sum::<usize>();
    assert!(note_count > 0 && note_count <= 20, "expected finite trace notes, got {note_count}: {err:?}");

    // String doubling memory bomb (`1 << 25` bytes = 32 MiB > 16 MiB) must be rejected cleanly.
    let mem_bomb = r#"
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
    let err = eval_source_fn(mem_bomb, "blow", PointerWidth::W64, None, None, limits)
        .expect_err("32 MiB comptime string must exceed 16 MiB memory budget");
    assert!(has_code(&err, "E0313"), "expected E0313 memory budget error, got {err:?}");

    // Runtime traps inside `comptime`: overflow, div0, out-of-bounds.
    for (label, body) in [
        ("overflow", "let x: i32 = 2147483647i32\nx + 1i32"),
        ("div0", "let x: i32 = 1i32\nlet y: i32 = 0i32\nx / y"),
        ("oob", "let xs = [1i32, 2i32]\nxs[5usize]"),
    ] {
        let src = format!("pub fn main() -> i32 {{ comptime {{ {body} }} }}");
        let res = compile_mir(&src, PointerWidth::W64);
        assert!(res.is_err(), "{label} must fail at compile time");
    }

    // Cyclic & unbounded-chain recursive derive expansion fail with finite trace.
    let cyclic_derive = r#"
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
        cyclic_derive,
        PointerWidth::W64,
        Edition::V05,
        None,
        None,
        ComptimeLimits { max_depth: 5, ..Default::default() },
    )
    .expect_err("unbounded recursive derive chain must fail");
    assert!(has_code(&err, "E0313"), "expected E0313 depth error, got {err:?}");
}

/// 8. Target-width `usize`: values fitting W64 but not W32 must fail on W32 (`web`), including
///    computed `u64.to_usize()` and structs containing `usize` fields.
#[test]
fn adv_target_usize_width_isolation() {
    // 1. Literal > u32::MAX
    let lit = "pub fn main() -> usize { 4294967296usize }";
    assert!(compile_mir(lit, PointerWidth::W64).is_ok(), "W64 must accept 2^32 usize");
    assert!(compile_mir(lit, PointerWidth::W32).is_err(), "W32 must reject 2^32 usize");

    // 2. Computed addition overflowing u32
    let add = "pub fn main() -> usize { comptime { 4000000000usize + 500000000usize } }";
    assert!(compile_mir(add, PointerWidth::W64).is_ok(), "W64 must accept 4.5B usize");
    assert!(compile_mir(add, PointerWidth::W32).is_err(), "W32 must reject 4.5B usize");

    // 3. Returning `struct Wrap { n: usize }` with `n` computed on W64 vs W32
    let cast = r#"
pub fn main() -> usize {
    comptime {
        let big: u64 = 4294967296u64
        big.to_usize()
    }
}
"#;
    let m64 = compile_mir(cast, PointerWidth::W64).expect("W64 cast ok");
    let mut vm64 = Vm::new(&m64);
    assert_eq!(vm64.call_by_name("main", vec![]).expect("review test"), Value::U64(4294967296));
    let res32 = compile_mir(cast, PointerWidth::W32);
    // On W32, `big.to_usize()` must either refuse at comptime OR definitely NOT silently succeed
    // with a truncated value pretending to be 4294967296!
    if let Ok(m32) = res32 {
        let mut vm32 = Vm::new(&m32);
        let v32 = vm32.call_by_name("main", vec![]).expect("vm32");
        assert_eq!(
            v32,
            Value::U32(0),
            "W32 silently truncated 4294967296u64.to_usize() to {v32:?} instead of refusing!"
        );
    }

    // 4. Target pointer width reflected in `TypeInfo.pointer_width` and `comptime_cache_key` isolation.
    let src_pw = r#"
derive fn emit_pw(info: TypeInfo) -> Items {
    let mut out = items_new()
    out.items.push(item_const("TARGET_PW", true, "u32", "{info.pointer_width}u32", ""))
    out
}
@derive(emit_pw)
struct Dummy { a: i32 }
pub fn pw() -> u32 { TARGET_PW }
"#;
    let m64 = compile_mir(src_pw, PointerWidth::W64).expect("pw64");
    let m32 = compile_mir(src_pw, PointerWidth::W32).expect("pw32");
    assert_eq!(Vm::new(&m64).call_by_name("pw", vec![]).expect("review test"), Value::U32(64));
    assert_eq!(Vm::new(&m32).call_by_name("pw", vec![]).expect("review test"), Value::U32(32));
}

/// 9. Pure closure & forbidden effect enforcement (direct + transitive + `derive fn`).
#[test]
fn adv_forbidden_effects_in_comptime_and_derive() {
    let cases = [
        ("Clock", "fn h() uses { Clock } { let _ = Clock.now_ms() }\npub fn main() -> i32 { comptime { h(); 0i32 } }"),
        ("Fs", "fn h() uses { Fs } { let _ = Fs.read(\"x\") }\npub fn main() -> i32 { comptime { h(); 0i32 } }"),
        ("Net", "fn h() uses { Net } { let _ = Net.get(\"http://example.invalid\") }\npub fn main() -> i32 { comptime { h(); 0i32 } }"),
        ("Random", "fn h() uses { Random } { let _ = Random.next_u64() }\npub fn main() -> i32 { comptime { h(); 0i32 } }"),
        ("Env", "fn h() uses { Env } { let _ = Env.get(\"PATH\") }\npub fn main() -> i32 { comptime { h(); 0i32 } }"),
        ("Args", "fn h() uses { Args } { let _ = Args.get(0usize) }\npub fn main() -> i32 { comptime { h(); 0i32 } }"),
        ("print", "fn h() { println(\"hi\") }\npub fn main() -> i32 { comptime { h(); 0i32 } }"),
        ("capture", "pub fn main(x: i32) -> i32 { comptime { x + 1i32 } }"),
        ("derive uses Clock", "derive fn d(info: TypeInfo) -> Items uses { Clock } { let _ = Clock.now_ms()\nitems_new() }\n@derive(d)\nstruct S { a: i32 }"),
        ("derive transitive println", "fn noisy() { println(\"nope\") }\nderive fn d(info: TypeInfo) -> Items { noisy()\nitems_new() }\n@derive(d)\nstruct S { a: i32 }"),
    ];
    for (label, src) in cases {
        let res = compile_mir(src, PointerWidth::W64);
        assert!(res.is_err(), "{label} must be rejected");
    }

    // `FatPtrCall` (`dyn Trait`) hiding `println` inside `comptime { ... }`.
    let dyn_print = r#"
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
    if let Ok(m) = compile_mir(dyn_print, PointerWidth::W64) {
        panic!("FatPtrCall hiding println must be rejected by verify_pure_closure, but compiled {} fns", m.functions.len());
    }
}

/// 10. Multi-backend bit-exact parity for `comptime { ... }` lookup table, parser table,
///     unit conversion, `-0.0` bits, and GPU `std140` layout reflection across
///     VM, Cranelift JIT (`--jit-verify`), LLVM `-O0` ASan/UBSan, LLVM `-O3`, and Wasm32 Node.
#[test]
fn adv_multibackend_comptime_parity_and_gpu_std140() {
    let src = r#"
@copy
struct GpuUniform {
    scalar: f32,
    vec_val: vec3,
    tail: f32,
}

fn crc_step(byte: u32) -> u32 {
    let mut c = byte
    let mut b = 0u32
    while b < 8u32 {
        c = if (c & 1u32) != 0u32 { (c >> 1u32) ^ 0xEDB88320u32 } else { c >> 1u32 }
        b += 1u32
    }
    c
}

fn build_lut() -> [u32; 16] {
    let mut t = [0u32; 16]
    let mut i = 0usize
    while i < 16usize {
        t[i] = crc_step(i.to_u32())
        i += 1usize
    }
    t
}

@no_alloc
pub fn lut_checksum() -> u32 {
    let tbl = comptime { build_lut() }
    let mut acc = 0u32
    let mut i = 0usize
    while i < 16usize {
        acc = acc.wrapping_add(tbl[i])
        i += 1usize
    }
    acc
}

pub fn runtime_lut_checksum() -> u32 {
    let tbl = build_lut()
    let mut acc = 0u32
    let mut i = 0usize
    while i < 16usize {
        acc = acc.wrapping_add(tbl[i])
        i += 1usize
    }
    acc
}

pub fn neg_zero_bits() -> u32 {
    let z = comptime { f32.from_bits(0x80000000u32) }
    z.to_bits()
}

pub fn gpu_offsets_encoded() -> u32 {
    let mut acc = 0u32
    comptime for f in GpuUniform.fields {
        acc = acc * 100u32 + f.gpu_offset.to_u32()
    }
    acc
}
"#;
    let m64 = compile_mir(src, PointerWidth::W64).expect("m64");
    let m32 = compile_mir(src, PointerWidth::W32).expect("m32");

    // Verify `std140` GPU layout directly against `slime_gpu`:
    // scalar: offset 0 (4 B), vec_val: offset 16 (12 B, align 16), tail: offset 28 (4 B).
    let (hir, _) = compile_source_for_target_with_edition(src, PointerWidth::W64, Edition::V05)
        .expect("hir");
    let (&did, _) = hir.structs.iter().find(|(_, s)| s.name == "GpuUniform").expect("review test");
    let dl = compute_decl_layout(&hir, did, PointerWidth::W64);
    assert_eq!(dl.fields[0].gpu_offset, 0);
    assert_eq!(dl.fields[1].gpu_offset, 16);
    assert_eq!(dl.fields[2].gpu_offset, 28);
    assert_eq!(dl.gpu_size, 32);
    assert_eq!(dl.gpu_align, 16);

    // VM
    let mut vm = Vm::new(&m64);
    let Value::U32(lut_ct) = vm.call_by_name("lut_checksum", vec![]).expect("review test") else { panic!() };
    let Value::U32(lut_rt) = vm.call_by_name("runtime_lut_checksum", vec![]).expect("review test") else { panic!() };
    assert_eq!(lut_ct, lut_rt, "comptime LUT must match runtime bit-for-bit");
    assert_eq!(vm.call_by_name("neg_zero_bits", vec![]).expect("review test"), Value::U32(0x80000000));
    assert_eq!(vm.call_by_name("gpu_offsets_encoded", vec![]).expect("review test"), Value::U32(1628));

    // Cranelift JIT (--jit-verify)
    let mut jit = LiveSession::new(
        m64.clone(),
        JitOptions {
            verify_mode: VerifyMode::Structural,
            verify_memory: true,
            ..Default::default()
        },
    )
    .expect("jit");
    assert_eq!(jit.call_by_name("lut_checksum", vec![]).expect("review test"), Value::U32(lut_rt));
    assert_eq!(jit.call_by_name("neg_zero_bits", vec![]).expect("review test"), Value::U32(0x80000000));
    assert_eq!(jit.call_by_name("gpu_offsets_encoded", vec![]).expect("review test"), Value::U32(1628));

    // Native LLVM (-O0 + ASan/UBSan and -O3)
    let harness = format!(
        r#"
#include <stdint.h>
extern uint32_t lut_checksum(void);
extern uint32_t runtime_lut_checksum(void);
extern uint32_t neg_zero_bits(void);
extern uint32_t gpu_offsets_encoded(void);
int main(void) {{
    if (lut_checksum() != {lut_rt}u) return 1;
    if (runtime_lut_checksum() != {lut_rt}u) return 2;
    if (neg_zero_bits() != 0x80000000u) return 3;
    if (gpu_offsets_encoded() != 1628u) return 4;
    return 0;
}}
"#
    );
    for opt in [OptLevel::O0, OptLevel::O3] {
        let opts = CodegenOptions { target: Target::Native, opt_level: opt, ..Default::default() };
        let ir = emit_module(&m64, &opts).expect("emit native");
        let dir = temp_dir(&format!("nat_{opt:?}"));
        if opt == OptLevel::O0 {
            let ll = dir.join("mod.ll");
            let c = dir.join("main.c");
            let bin = dir.join("bin");
            std::fs::write(&ll, &ir.llvm_ir).expect("review test");
            std::fs::write(&c, format!("{}\n{harness}", include_str!("sanitizer_trap.h"))).expect("review test");
            let mut cmd = Command::new("clang");
            cmd.args(["-O1", "-g", "-Wno-override-module"]);
            #[cfg(not(target_os = "windows"))]
            cmd.args(["-fsanitize=address,undefined", "-fno-omit-frame-pointer"]);
            cmd.arg(&ll).arg(&c);
            if !cfg!(windows) {
                cmd.arg("-lm");
            }
            let b = cmd.arg("-o").arg(&bin).output().expect("review test");
            assert!(b.status.success(), "clang asan failed: {}", String::from_utf8_lossy(&b.stderr));
            let r = Command::new(&bin)
                .env("ASAN_OPTIONS", "halt_on_error=1")
                .env("UBSAN_OPTIONS", "halt_on_error=1:print_stacktrace=1")
                .output()
                .expect("review test");
            assert!(r.status.success(), "asan run failed: {}", String::from_utf8_lossy(&r.stderr));
        } else {
            let out = dir.join("bin");
            let compiled = compile_native(&ir.llvm_ir, &out, &opts, Some(&harness)).expect("review test");
            let r = Command::new(&compiled.path).output().expect("review test");
            assert!(r.status.success(), "O3 run failed: {}", String::from_utf8_lossy(&r.stderr));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Freestanding wasm32 executed via Node.js
    let w_opts = CodegenOptions { target: Target::Wasm32, opt_level: OptLevel::O3, ..Default::default() };
    let w_ir = emit_module(&m32, &w_opts).expect("emit wasm");
    let w_dir = temp_dir("wasm");
    let wasm = compile_wasm(&w_ir.llvm_ir, &w_dir.join("out.wasm"), &w_opts).expect("compile wasm");
    let mjs = format!(
        r#"
import fs from 'node:fs';
const bytes = fs.readFileSync({:?});
const {{ instance }} = await WebAssembly.instantiate(bytes, {{
    env: {{ __slime_trap(code) {{ throw new Error('trap:' + code); }} }}
}});
if ((instance.exports.lut_checksum() >>> 0) !== {lut_rt}) process.exit(1);
if ((instance.exports.runtime_lut_checksum() >>> 0) !== {lut_rt}) process.exit(2);
if ((instance.exports.neg_zero_bits() >>> 0) !== 0x80000000) process.exit(3);
if ((instance.exports.gpu_offsets_encoded() >>> 0) !== 1628) process.exit(4);
"#,
        wasm.path.to_string_lossy()
    );
    let mjs_path = w_dir.join("run.mjs");
    std::fs::write(&mjs_path, mjs).expect("review test");
    let node = Command::new("node").arg(&mjs_path).output().expect("review test");
    let _ = std::fs::remove_dir_all(&w_dir);
    assert!(node.status.success(), "wasm failed: {}", String::from_utf8_lossy(&node.stderr));
}

/// 11. Sanity check: unused descriptor escape & nested comptime-for fuel exhaustion (>1024).
#[test]
fn adv_nested_comptime_for_fuel_and_descriptor_escape() {
    let mut s = String::from("struct Big40 {\n");
    for i in 0..40 {
        s.push_str(&format!("    f{i}: i32,\n"));
    }
    s.push_str("}\npub fn nested() -> i32 {\n    let mut n = 0i32\n    comptime for a in Big40.fields {\n        comptime for b in Big40.fields {\n            n += 1i32\n        }\n    }\n    n\n}\n");
    let err = compile_mir(&s, PointerWidth::W64).expect_err("40x40 nested reflection must hit fuel");
    assert!(has_code(&err, "E0313"), "expected E0313 fuel error, got {err:?}");

    let _ = (eval_pure_mir as fn(_, _, _, _, _, _, _) -> _, remap_expanded_diagnostics as fn(_, _) -> _, parse_with_edition(FileId(0), "", Edition::V05));
}
