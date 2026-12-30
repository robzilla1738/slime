//! Independent adversarial tests for demand-driven `std` pruning, fixpoint
//! convergence, `relower_module` guards, and diagnostic span parity.

#![allow(missing_docs)]

use std::collections::BTreeSet;

use slime_diagnostics::{FileId, SourceMap};
use slime_hir::{
    lower_module_for_target, prune_std_items, register_std_sources, relower_module,
    required_std_helpers, resolve_std_module_with_sources, HirModule, ModuleId, PointerWidth,
    StdItemFilter,
};
use slime_syntax::ast::ItemKind;
use slime_syntax::{parse, parse_with_edition, reparse_module_range, Edition};

fn lower(src: &str, edition: Edition) -> HirModule {
    let parsed = parse_with_edition(FileId(0), src, edition);
    assert!(
        !parsed.diagnostics.has_errors(),
        "parse errors: {:?}",
        parsed.diagnostics
    );
    lower_module_for_target(ModuleId(0), &parsed.module, PointerWidth::W64)
}

#[test]
fn combined_http_map_collections_and_chaining_keep_exact_helpers() {
    let src = r#"
use std.http.{read_request_buffered, write_response_to_stream, HttpError}
use std.http.read_request_buffered as rrb_alias
pub fn handle(err: HttpError) -> (HttpError, usize, Option<i32>, Result<i32, i32>) {
    let mut m: Map<u32, u32> = Map.new()
    m.insert(1u32, 2u32)
    let _ = m.remove(1u32)
    let key_count = m.keys().len()

    let mut v = [3u32, 1u32, 2u32]
    v.sort_by(|a, b| a < b)

    let mut s = String.new()
    s.push_u64_dec(7u64)
    let _ = "  AbC  ".trim().to_lowercase()

    let o: Option<i32> = Some(1)
    let r: Result<i32, i32> = Ok(2)
    let _ = rrb_alias
    (err, key_count, o.map(|x| x + 1).or(Some(0)), r.map(|x| x + 1).and_then(|x| Ok(x)))
}
"#;
    let hir = lower(src, Edition::V05);
    assert!(!hir.diagnostics.has_errors(), "{:?}", hir.diagnostics);

    // std.http keeps requested items, drops unreferenced ones.
    assert!(hir.embedded_fn("http", "read_request_buffered").is_some());
    assert!(hir.embedded_fn("http", "write_response_to_stream").is_some());
    assert!(hir.embedded_fn("http", "parse_url").is_none());
    assert!(!hir.structs.values().any(|s| s.name == "Reply"));
    assert!(!hir.enums.values().any(|e| e.name == "Method"));

    // std.map keeps erase_index.
    assert!(hir.embedded_fn("map", "erase_index").is_some());

    // std.collections keeps sort_unstable & stable_order, drops queues/heaps.
    assert!(hir.embedded_fn("collections", "sort_unstable").is_some());
    assert!(hir.embedded_fn("collections", "stable_order").is_some());
    assert!(!hir.structs.values().any(|s| s.name == "RingQueue16"));
    assert!(!hir.structs.values().any(|s| s.name == "MinHeap16"));

    // std.str keeps chained/used methods, drops unrelated methods.
    assert!(hir.fns.values().any(|f| f.from_std && f.name == "push_u64_dec"));
    assert!(hir.fns.values().any(|f| f.from_std && f.name == "to_lowercase"));
    assert!(!hir.fns.values().any(|f| f.from_std && f.name == "to_uppercase"));

    // required_std_helpers contract check.
    let methods = BTreeSet::from(["swap_remove".to_owned()]);
    assert_eq!(required_std_helpers("map", &methods), &["erase_index"]);
    assert!(required_std_helpers("collections", &methods).is_empty());
    let sort_methods = BTreeSet::from(["sort_by".to_owned()]);
    assert_eq!(
        required_std_helpers("collections", &sort_methods),
        &["sort_unstable", "stable_order"]
    );
    assert!(required_std_helpers("map", &sort_methods).is_empty());
}

#[test]
fn trait_impl_retention_for_live_target_generic_bounds_and_associated_items() {
    let src = r#"
pub trait Base {
    fn base_val(self) -> i32 { base_helper() }
}
pub trait Extra: Base {
    type Out
    fn extra_val(self) -> Self.Out
}
pub struct Target {
    v: i32,
}
impl Base for Target {
    fn base_val(self) -> i32 { impl_helper(self.v) }
}
impl Extra for Target {
    type Out = i32
    fn extra_val(self) -> i32 { self.v + 1 }
}
pub struct Other {}
impl Base for Other {
    fn base_val(self) -> i32 { other_helper() }
}
pub struct Dead {}
impl Dead {
    pub fn dead_method(self) -> i32 { dead_helper() }
}
fn base_helper() -> i32 { 1 }
fn impl_helper(x: i32) -> i32 { x + 2 }
fn other_helper() -> i32 { 3 }
fn dead_helper() -> i32 { 4 }
pub fn entry<T>(x: T) -> i32 where T: Extra {
    x.extra_val()
}
"#;
    let parsed = parse(FileId(0), src);
    assert!(!parsed.diagnostics.has_errors(), "{:?}", parsed.diagnostics);

    // Seed only `entry`, with no initial referenced methods: generic `where T: Extra`
    // must pull `Extra`, supertrait `Base`, `base_helper`, both impls of `Base`
    // (`Target` and `Other`), `impl_helper`, `other_helper`, and `Extra` for `Target`,
    // while pruning `Dead` and `dead_helper`.
    let seeds = BTreeSet::from(["entry".to_owned()]);
    let methods = BTreeSet::new();
    let helpers = BTreeSet::new();
    let (pruned, discovered) = prune_std_items(
        parsed.module.items,
        StdItemFilter::Reachable {
            seeds: &seeds,
            referenced_methods: &methods,
            required_helpers: &helpers,
        },
    );

    assert!(discovered.contains("extra_val"));
    let names: BTreeSet<String> = pruned
        .iter()
        .filter_map(|item| match &item.kind {
            ItemKind::Fn(f) => Some(f.name.name.clone()),
            ItemKind::Struct(s) => Some(s.name.name.clone()),
            ItemKind::Trait(t) => Some(t.name.name.clone()),
            _ => None,
        })
        .collect();
    for kept in [
        "entry",
        "Extra",
        "Base",
        "Target",
        "Other",
        "base_helper",
        "impl_helper",
        "other_helper",
    ] {
        assert!(names.contains(kept), "missing {kept} in {names:?}");
    }
    assert!(!names.contains("Dead"));
    assert!(!names.contains("dead_helper"));

    // Seeding only `Target` (not `Base` or `Extra`) must still retain both trait impls on `Target`
    // and pull `Base`, `Extra`, `impl_helper`, and `base_helper`, while pruning `Other`.
    let parsed2 = parse(FileId(0), src);
    let target_seed = BTreeSet::from(["Target".to_owned()]);
    let (pruned2, _) = prune_std_items(
        parsed2.module.items,
        StdItemFilter::Reachable {
            seeds: &target_seed,
            referenced_methods: &methods,
            required_helpers: &helpers,
        },
    );
    let names2: BTreeSet<String> = pruned2
        .iter()
        .filter_map(|item| match &item.kind {
            ItemKind::Fn(f) => Some(f.name.name.clone()),
            ItemKind::Struct(s) => Some(s.name.name.clone()),
            ItemKind::Trait(t) => Some(t.name.name.clone()),
            _ => None,
        })
        .collect();
    for kept in ["Target", "Base", "Extra", "impl_helper", "base_helper"] {
        assert!(names2.contains(kept), "missing {kept} in {names2:?}");
    }
    assert!(!names2.contains("Dead"));
    assert!(!names2.contains("dead_helper"));
}

#[test]
fn dot_import_missing_conflict_and_std_span_parity() {
    // Dot-path missing item must still emit E0211.
    let missing_dot = lower("use std.http.nonexistent\npub fn main() {}\n", Edition::V05);
    assert!(missing_dot.diagnostics.as_slice().iter().any(|d| {
        d.code.as_ref().map(|c| c.as_str()) == Some("E0211")
            && d.message == "module `std.http` does not export public item `nonexistent`"
    }));
    assert!(!missing_dot.fns.values().any(|f| f.from_std));

    // Conflict between imported std item alias and local fn must emit E0211 with secondary label.
    let conflict = lower(
        "use std.utf8.{to_lower_ascii as clash}\nfn clash() -> u8 { 0u8 }\n",
        Edition::V04,
    );
    assert!(conflict.diagnostics.as_slice().iter().any(|d| {
        d.code.as_ref().map(|c| c.as_str()) == Some("E0211")
            && d.message.contains("conflicts with existing definition `clash`")
            && d.labels.len() >= 2
    }));

    // Aliased named imports and duplicate imports work without conflict.
    let aliased = lower(
        "use std.utf8.{to_lower_ascii, to_lower_ascii as lower_copy}\npub fn f(b: u8) -> u8 { lower_copy(to_lower_ascii(b)) }\n",
        Edition::V04,
    );
    assert!(!aliased.diagnostics.has_errors(), "{:?}", aliased.diagnostics);
    assert!(aliased.embedded_fn("utf8", "to_lower_ascii").is_some());
    assert!(aliased.embedded_fn("utf8", "encode_utf8_scalar").is_none());

    // Span parity when resolving `std.http` via `resolve_std_module_with_sources`
    // matches `register_std_sources` (original source with tests intact).
    let mut sources_a = SourceMap::new();
    let parsed_a = resolve_std_module_with_sources("http", &mut sources_a).expect("http");
    let mut sources_b = SourceMap::new();
    register_std_sources(&mut sources_b);
    for item in &parsed_a.module.items {
        let (_, a0, a1) = sources_a.locate(item.span).expect("locate a");
        let (_, b0, b1) = sources_b.locate(item.span).expect("locate b");
        assert_eq!((a0.line, a0.column, a1.line, a1.column), (b0.line, b0.column, b1.line, b1.column));
    }
}

#[test]
fn relower_falls_back_when_edit_adds_std_method_and_keeps_plain_incremental_path() {
    // 1. Plain file without std imports: adding a non-std edit stays incremental.
    let plain_prev = "fn a() -> i32 { 1 }\nfn b() -> i32 { 2 }\n";
    let plain_next = "fn a() -> i32 { 10 }\nfn b() -> i32 { 2 }\n";
    let p_prev = parse(FileId(0), plain_prev);
    let hir_p = lower_module_for_target(ModuleId(0), &p_prev.module, PointerWidth::W64);
    let mut mod_p = p_prev.module;
    let edit_p = reparse_module_range(&mut mod_p, plain_prev, plain_next).expect("reparse");
    assert!(
        relower_module(hir_p, &mod_p, edit_p, PointerWidth::W64).is_ok(),
        "plain incremental edit without std method calls must stay on fast path"
    );

    // 2. Plain file with zero std imports: adding `m.remove(1u32)` falls back so erase_index loads.
    let map_prev = "fn a() -> i32 { 1 }\nfn b() -> i32 { 2 }\n";
    let map_next = "fn a() -> i32 {\n    let mut m: Map<u32, u32> = Map.new()\n    let _ = m.remove(1u32)\n    1\n}\nfn b() -> i32 { 2 }\n";
    let m_prev = parse(FileId(0), map_prev);
    let hir_m = lower_module_for_target(ModuleId(0), &m_prev.module, PointerWidth::W64);
    let mut mod_m = m_prev.module;
    let edit_m = reparse_module_range(&mut mod_m, map_prev, map_next).expect("reparse");
    assert!(relower_module(hir_m, &mod_m, edit_m, PointerWidth::W64).is_err());
    let full_m = lower_module_for_target(ModuleId(0), &mod_m, PointerWidth::W64);
    assert!(full_m.embedded_fn("map", "erase_index").is_some());

    // 3. File importing `std.utf8.{to_lower_ascii}`: adding `push_u64_dec` falls back and full lower keeps it.
    let utf_prev = "use std.utf8.{to_lower_ascii}\nfn a(b: u8) -> u8 { to_lower_ascii(b) }\nfn b() -> i32 { 2 }\n";
    let utf_next = "use std.utf8.{to_lower_ascii}\nfn a(b: u8) -> u8 {\n    let mut s = String.new()\n    s.push_u64_dec(9u64)\n    to_lower_ascii(b)\n}\nfn b() -> i32 { 2 }\n";
    let u_prev = parse(FileId(0), utf_prev);
    let hir_u = lower_module_for_target(ModuleId(0), &u_prev.module, PointerWidth::W64);
    let mut mod_u = u_prev.module;
    let edit_u = reparse_module_range(&mut mod_u, utf_prev, utf_next).expect("reparse");
    assert!(relower_module(hir_u, &mod_u, edit_u, PointerWidth::W64).is_err());
    let full_u = lower_module_for_target(ModuleId(0), &mod_u, PointerWidth::W64);
    assert!(full_u.fns.values().any(|f| f.from_std && f.name == "push_u64_dec"));
    assert!(full_u.embedded_fn("utf8", "to_lower_ascii").is_some());
}

#[test]
fn non_body_expressions_and_relower_default_param_fallback_hold() {
    let default_hir = lower(
        r#"
pub fn greet(s: String = "A".to_lowercase()) -> usize { s.len() }
pub fn main() -> usize { greet() }
"#,
        Edition::V04,
    );
    assert!(!default_hir.diagnostics.has_errors());
    assert!(default_hir
        .fns
        .values()
        .any(|f| f.from_std && f.name == "to_lowercase"));

    let default_remove_hir = lower(
        r#"
pub fn f(n: usize = { let mut m: Map<u32, u32> = Map.new(); let _ = m.remove(1u32); 0usize }) -> usize { n }
pub fn main() -> usize { f() }
"#,
        Edition::V04,
    );
    assert!(!default_remove_hir.diagnostics.has_errors());
    assert!(default_remove_hir.embedded_fn("map", "erase_index").is_some());

    let rel_prev = "fn a(s: str = \"x\") -> str { s }\nfn b() -> i32 { 1 }\n";
    let rel_next = "fn a(s: str = \"A\".to_lowercase()) -> str { s }\nfn b() -> i32 { 1 }\n";
    let rp = parse(FileId(0), rel_prev);
    let r_hir = lower_module_for_target(ModuleId(0), &rp.module, PointerWidth::W64);
    let mut r_mod = rp.module;
    let r_edit = reparse_module_range(&mut r_mod, rel_prev, rel_next).expect("reparse");
    assert!(
        relower_module(r_hir, &r_mod, r_edit, PointerWidth::W64).is_err(),
        "relower must fall back when param default introduces a std method"
    );
    let full = lower_module_for_target(ModuleId(0), &r_mod, PointerWidth::W64);
    assert!(full.fns.values().any(|f| f.from_std && f.name == "to_lowercase"));
}
