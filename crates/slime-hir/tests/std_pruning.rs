//! Regression tests for demand-driven `std` pruning and two-phase import resolution.

#![allow(missing_docs)]

use std::collections::BTreeSet;

use slime_diagnostics::FileId;
use slime_hir::{
    lower_module_for_target, prune_std_items, relower_module, HirModule, ModuleId, PointerWidth,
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
fn negative_controls_validate_against_unpruned_std_exports() {
    // Missing item in std.http must still report E0211 and must not lower std.http.
    let missing = lower("use std.http.{nonexistent}\npub fn main() {}\n", Edition::V05);
    assert!(missing.diagnostics.as_slice().iter().any(|d| {
        d.code.as_ref().map(|c| c.as_str()) == Some("E0211")
            && d.message == "module `std.http` does not export public item `nonexistent`"
    }));
    assert!(
        !missing.fns.values().any(|f| f.from_std),
        "failed import must not lower std.http items"
    );

    // Private helper in std.http (`push_u64_dec` is non-pub in std/http.slime).
    let private = lower("use std.http.{push_u64_dec}\npub fn main() {}\n", Edition::V05);
    assert!(private.diagnostics.as_slice().iter().any(|d| {
        d.code.as_ref().map(|c| c.as_str()) == Some("E0211")
            && d.message == "module `std.http` does not export public item `push_u64_dec`"
    }));
    assert!(!private.fns.values().any(|f| f.from_std));

    // Unknown std module.
    let unknown = lower("use std.no_such_module.{x}\npub fn main() {}\n", Edition::V05);
    assert!(unknown.diagnostics.as_slice().iter().any(|d| {
        d.code.as_ref().map(|c| c.as_str()) == Some("E0211")
            && d.message == "cannot find standard library module `std.no_such_module`"
    }));
}

#[test]
fn glob_import_retains_all_non_test_std_items() {
    let hir = lower("use std.utf8.*\npub fn main() {}\n", Edition::V04);
    assert!(!hir.diagnostics.has_errors(), "{:?}", hir.diagnostics);
    assert!(hir.symbols.contains_key("to_lower_ascii"));
    assert!(hir.symbols.contains_key("Utf8Decoder"));
    assert!(hir.symbols.contains_key("encode_utf8_scalar"));
    assert!(hir.tests.is_empty(), "std tests must never be lowered");
}

#[test]
fn named_imports_and_implicit_methods_prune_unreachable_std_items() {
    let utf8 = lower(
        r#"
use std.utf8.{to_lower_ascii}
pub fn main(b: u8) -> u8 {
    let mut s = String.new()
    s.push_u64_dec(12u64)
    to_lower_ascii(b)
}
"#,
        Edition::V04,
    );
    assert!(!utf8.diagnostics.has_errors(), "{:?}", utf8.diagnostics);
    assert!(utf8.embedded_fn("utf8", "to_lower_ascii").is_some());
    assert!(utf8.embedded_fn("utf8", "encode_utf8_scalar").is_none());
    assert!(!utf8.structs.values().any(|s| s.name == "Utf8Decoder"));
    assert!(
        utf8.fns.values().any(|f| f.from_std && f.name == "push_u64_dec"),
        "implicit push_u64_dec must be retained"
    );
    assert!(
        !utf8.fns.values().any(|f| f.from_std && f.name == "to_uppercase"),
        "unrelated std.str method must be pruned"
    );

    let http = lower(
        r#"
use std.http.{read_request_buffered, write_response_to_stream, HttpError}
pub fn touch(e: HttpError) -> HttpError {
    let mut s = String.new()
    s.push_u64_dec(7u64)
    e
}
"#,
        Edition::V05,
    );
    assert!(!http.diagnostics.has_errors(), "{:?}", http.diagnostics);
    assert!(http.embedded_fn("http", "read_request_buffered").is_some());
    assert!(http.embedded_fn("http", "write_response_to_stream").is_some());
    assert!(http.embedded_fn("http", "parse_url").is_none());
    assert!(!http.structs.values().any(|s| s.name == "Reply"));
    assert!(!http.enums.values().any(|e| e.name == "Method"));
    assert!(http.fns.values().any(|f| f.from_std && f.name == "push_u64_dec"));
    assert!(!http.fns.values().any(|f| f.from_std && f.name == "to_uppercase"));
}

#[test]
fn prune_std_items_retains_trait_impls_for_live_trait_or_target() {
    let src = r#"
pub trait Scorer {
    fn score(self) -> i32
}
pub struct Widget {
    val: i32,
}
impl Scorer for Widget {
    fn score(self) -> i32 {
        helper(self.val)
    }
}
impl Widget {
    pub fn used(self) -> i32 { self.val }
    pub fn unused(self) -> i32 { dead_fn() }
}
fn helper(x: i32) -> i32 { x + 1 }
fn dead_fn() -> i32 { 99 }
pub fn use_trait<T: Scorer>(x: T) -> i32 { x.score() }
pub fn unrelated() -> i32 { dead_fn() }
"#;
    let parsed = parse(FileId(0), src);
    assert!(!parsed.diagnostics.has_errors());

    let seeds = BTreeSet::from(["use_trait".to_owned()]);
    let methods = BTreeSet::from(["used".to_owned()]);
    let helpers = BTreeSet::new();
    let (pruned, discovered) = prune_std_items(
        parsed.module.items,
        StdItemFilter::Reachable {
            seeds: &seeds,
            referenced_methods: &methods,
            required_helpers: &helpers,
        },
    );

    assert!(discovered.contains("score"));
    let names: BTreeSet<String> = pruned
        .iter()
        .filter_map(|item| match &item.kind {
            ItemKind::Fn(f) => Some(f.name.name.clone()),
            ItemKind::Struct(s) => Some(s.name.name.clone()),
            ItemKind::Trait(t) => Some(t.name.name.clone()),
            _ => None,
        })
        .collect();
    for required in ["use_trait", "Scorer", "Widget", "helper"] {
        assert!(names.contains(required), "missing {required} in {names:?}");
    }
    assert!(!names.contains("unrelated"));
    assert!(!names.contains("dead_fn"));

    let trait_impl_kept = pruned
        .iter()
        .any(|item| matches!(&item.kind, ItemKind::Impl(imp) if imp.trait_ref.is_some()));
    assert!(trait_impl_kept, "trait impl for live trait must be retained");

    let inherent_methods: Vec<String> = pruned
        .iter()
        .filter_map(|item| match &item.kind {
            ItemKind::Impl(imp) if imp.trait_ref.is_none() => Some(&imp.items),
            _ => None,
        })
        .flatten()
        .filter_map(|sub| match &sub.kind {
            ItemKind::Fn(f) => Some(f.name.name.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(inherent_methods, vec!["used".to_owned()]);
}

#[test]
fn intrinsic_helpers_and_overloaded_methods_are_retained_without_extras() {
    let map_hir = lower(
        r#"
pub fn main() {
    let mut m: Map<u32, u32> = Map.new()
    let _ = m.remove(1u32)
}
"#,
        Edition::V04,
    );
    assert!(!map_hir.diagnostics.has_errors(), "{:?}", map_hir.diagnostics);
    assert!(map_hir.embedded_fn("map", "erase_index").is_some());

    let sort_hir = lower(
        r#"
pub fn main() {
    let mut v = [3u32, 1u32, 2u32]
    v.sort_by(|a, b| a < b)
}
"#,
        Edition::V04,
    );
    assert!(!sort_hir.diagnostics.has_errors(), "{:?}", sort_hir.diagnostics);
    assert!(sort_hir.embedded_fn("collections", "sort_unstable").is_some());
    assert!(sort_hir.embedded_fn("collections", "stable_order").is_some());
    assert!(!sort_hir.structs.values().any(|s| s.name == "RingQueue16"));
    assert!(!sort_hir.structs.values().any(|s| s.name == "MinHeap16"));

    // Overloaded `map` method exists on both Option and Result.
    let overloaded = lower(
        r#"
pub fn main(o: Option<i32>, r: Result<i32, i32>) -> (Option<i32>, Result<i32, i32>) {
    (o.map(|x| x + 1), r.map(|x| x + 1))
}
"#,
        Edition::V04,
    );
    assert!(!overloaded.diagnostics.has_errors(), "{:?}", overloaded.diagnostics);
    let builtin_names: BTreeSet<String> = overloaded
        .fns
        .values()
        .filter(|f| f.from_std && f.builtin_owner.is_some())
        .map(|f| f.name.clone())
        .collect();
    assert!(builtin_names.contains("map"), "{builtin_names:?}");
    assert!(!builtin_names.contains("unwrap_or_else"), "{builtin_names:?}");
}

#[test]
fn cross_module_fixpoint_and_relower_fallback_handle_std_struct_methods() {
    // `TextBoxState.insert_text` calls private `record_undo`, which calls
    // `self.undo_stack.remove(0usize)`, pulling `std.map::erase_index` transitively
    // with zero `.remove()` call in user code.
    let transitive = lower(
        r#"
use std.ui.{TextBoxState}
pub fn touch(mut tb: TextBoxState) {
    tb.insert_text("hi")
}
"#,
        Edition::V04,
    );
    assert!(!transitive.diagnostics.has_errors(), "{:?}", transitive.diagnostics);
    assert!(transitive.embedded_fn("map", "erase_index").is_some());
    assert!(transitive
        .structs
        .values()
        .any(|s| s.name == "GraphemeSegmenter" || s.name.ends_with("__GraphemeSegmenter")));

    // Importing only `std.ui.{Rect}` must not pull transitive `std.utf8` items.
    let rect_only = lower(
        r#"
use std.ui.{Rect}
pub fn unit() -> Rect {
    Rect { x: 0.0, y: 0.0, w: 1.0, h: 1.0 }
}
"#,
        Edition::V04,
    );
    assert!(!rect_only.diagnostics.has_errors(), "{:?}", rect_only.diagnostics);
    assert!(!rect_only
        .structs
        .values()
        .any(|s| s.name == "GraphemeSegmenter" || s.name.ends_with("__GraphemeSegmenter")));

    // Incremental edit introducing a previously-pruned method on a std struct must
    // fall back to full lowering rather than silently losing the method.
    let prev = "use std.utf8.{Utf8Decoder}\nfn sep() -> i32 { 0 }\nfn f(mut d: Utf8Decoder) { d.reset() }\n";
    let next = "use std.utf8.{Utf8Decoder}\nfn sep() -> i32 { 0 }\nfn f(mut d: Utf8Decoder) { let _ = d.finish() }\n";
    let parsed_prev = parse(FileId(0), prev);
    let hir_prev = lower_module_for_target(ModuleId(0), &parsed_prev.module, PointerWidth::W64);
    let mut module = parsed_prev.module;
    let edit = reparse_module_range(&mut module, prev, next).expect("reparse");
    assert!(
        relower_module(hir_prev, &module, edit, PointerWidth::W64).is_err(),
        "relower must fall back so newly called std struct method is retained"
    );
}

#[test]
fn non_body_expressions_drive_std_pruning_and_relower_fallback() {
    // 1. Parameter default calling a std.str method while main triggers push_u64_dec.
    let param_default_str = lower(
        r#"
pub fn greet(s: String = "A".to_lowercase()) -> usize { s.len() }
pub fn main() -> usize {
    let mut buf = String.new()
    buf.push_u64_dec(1u64)
    greet()
}
"#,
        Edition::V04,
    );
    assert!(
        !param_default_str.diagnostics.has_errors(),
        "{:?}",
        param_default_str.diagnostics
    );
    assert!(param_default_str
        .fns
        .values()
        .any(|f| f.from_std && f.name == "to_lowercase"));

    // 2. Parameter refinement calling a std.str method.
    let param_refinement_str = lower(
        r#"
pub fn check(s: str where s.to_lowercase().len() > 0usize) -> usize {
    let mut buf = String.new()
    buf.push_u64_dec(1u64)
    s.len()
}
pub fn main() -> usize { check("A") }
"#,
        Edition::V04,
    );
    assert!(
        !param_refinement_str.diagnostics.has_errors(),
        "{:?}",
        param_refinement_str.diagnostics
    );
    assert!(param_refinement_str
        .fns
        .values()
        .any(|f| f.from_std && f.name == "to_lowercase"));

    // 3. Parameter default calling Map.remove must retain map::erase_index.
    let param_default_map = lower(
        r#"
pub fn make(n: usize = { let mut m: Map<u32, u32> = Map.new(); m.insert(1u32, 2u32); let _ = m.remove(1u32); m.len() }) -> usize { n }
pub fn main() -> usize {
    let m: Map<u32, u32> = Map.new()
    let _ = m.keys()
    make()
}
"#,
        Edition::V04,
    );
    assert!(
        !param_default_map.diagnostics.has_errors(),
        "{:?}",
        param_default_map.diagnostics
    );
    assert!(param_default_map.embedded_fn("map", "erase_index").is_some());

    // 4. Parameter default calling Vec.sort_by with std.collections imported.
    let param_default_sort = lower(
        r#"
use std.collections.{RingQueue16}
pub fn make(n: u32 = { let mut v = [3u32, 1u32, 2u32]; v.sort_by(|a, b| a < b); v[0usize] }) -> u32 { n }
pub fn main() -> u32 {
    let _ = RingQueue16.new()
    make()
}
"#,
        Edition::V04,
    );
    assert!(
        !param_default_sort.diagnostics.has_errors(),
        "{:?}",
        param_default_sort.diagnostics
    );
    assert!(param_default_sort
        .embedded_fn("collections", "sort_unstable")
        .is_some());
    assert!(param_default_sort
        .embedded_fn("collections", "stable_order")
        .is_some());

    // 5. Incremental edit adding a std method in a param default must fall back.
    let prev = "fn a(s: str = \"x\") -> str { s }\nfn b() -> i32 { 1 }\n";
    let next = "fn a(s: str = \"A\".to_lowercase()) -> str { s }\nfn b() -> i32 { 1 }\n";
    let parsed_prev = parse(FileId(0), prev);
    let hir_prev = lower_module_for_target(ModuleId(0), &parsed_prev.module, PointerWidth::W64);
    let mut module = parsed_prev.module;
    let edit = reparse_module_range(&mut module, prev, next).expect("reparse");
    assert!(
        relower_module(hir_prev, &module, edit, PointerWidth::W64).is_err(),
        "relower must fall back when a param default adds a std method"
    );

    // 6. Struct field default and struct field refinement.
    let other_sites = lower(
        r#"
struct S {
    n: usize = "A".to_lowercase().len(),
    label: str where self.to_uppercase().len() > 0usize,
}
pub fn main() -> usize {
    let mut buf = String.new()
    buf.push_u64_dec(1u64)
    0usize
}
"#,
        Edition::V04,
    );
    assert!(
        !other_sites.diagnostics.has_errors(),
        "{:?}",
        other_sites.diagnostics
    );
    assert!(other_sites
        .fns
        .values()
        .any(|f| f.from_std && f.name == "to_lowercase"));
    assert!(other_sites
        .fns
        .values()
        .any(|f| f.from_std && f.name == "to_uppercase"));
}

#[test]
fn inline_mod_preserves_root_and_nested_std_imports() {
    let hir = lower(
        r#"
mod LexMod { pub const LEX_K: i32 = 3i32 }
use std.sim.{SimClock, SimSeed}
mod Inner {
    use std.sim.{SimClock}
    pub fn make_inner() -> SimClock { SimClock.new(2u64) }
}
pub fn main() -> i32 {
    let _c = SimClock.new(1u64)
    let _s = SimSeed.from_u64(1u64)
    let _i = Inner.make_inner()
    LexMod.LEX_K
}
"#,
        Edition::V04,
    );
    assert!(!hir.diagnostics.has_errors(), "{:?}", hir.diagnostics);
}

#[test]
fn sibling_inline_mods_share_same_std_import_without_root_use() {
    let hir = lower(
        r#"
mod ModA {
    use std.sim.{SimClock}
    pub fn a() -> SimClock { SimClock.new(1u64) }
}
mod ModB {
    use std.sim.{SimClock}
    pub fn b() -> SimClock { SimClock.new(2u64) }
}
pub fn main() -> u64 {
    let _a = ModA.a()
    let _b = ModB.b()
    0u64
}
"#,
        Edition::V04,
    );
    assert!(!hir.diagnostics.has_errors(), "{:?}", hir.diagnostics);
}
