//! Independent H12 review test: the parser/formatter/HIR split must preserve
//! semantic behavior across all five language forms (item, type, pattern,
//! statement, expression), including cross-form name resolution and diagnostics.

#![allow(clippy::unwrap_used, missing_docs)]

use slime_diagnostics::FileId;
use slime_hir::{
    lower_module_for_target, DefKind, HirExprKind, HirPatternKind, HirTypeKind, ModuleId,
    PointerWidth, Resolution,
};
use slime_syntax::{
    format_module, parse_with_edition, Edition,
};

const CROSS_FORM_SOURCE: &str = r#"
type Pair<T> = (T, T)
const BASE: i32 = 40
struct Point { x: i32, y: i32 }
enum Shape { Dot, Circle(i32) }
trait Area { fn area(self) -> i32 }
impl Area for Point {
    fn area(self) -> i32 { self.x + self.y }
}
capability Clock {
    fn delta_secs() -> f32
}
fn make(x: i32) -> Point { Point { x: x, y: BASE + 2 } }
fn pick(shape: Shape) -> i32 {
    match shape {
        Shape.Dot => 0
        Shape.Circle(radius) => radius
    }
}
fn sum(n: i32) -> i32 {
    let mut acc = 0
    for i in 0..n {
        acc += i
    }
    while acc > 100 {
        acc -= 1
    }
    acc
}
fn wrap<T>(value: T) -> Pair<T> { (value, value) }
type PointAlias = Point
fn alias(p: PointAlias) -> Point { p }
"#;

#[test]
fn form_split_preserves_parse_format_and_hir_resolution() {
    for edition in [Edition::V04, Edition::V05] {
        let parsed = parse_with_edition(FileId(0), CROSS_FORM_SOURCE, edition);
        assert!(
            parsed.diagnostics.is_empty(),
            "unexpected parse diagnostics for {edition}: {:?}",
            parsed.diagnostics
        );
        assert_eq!(parsed.module.items.len(), 13, "all top-level forms parsed");
        assert!(!parsed.tokens.is_empty(), "token stream must be retained");

        // Every clean file must round-trip through the formatter with
        // idempotent output for the same edition.
        let formatted = format_module(&parsed.module);
        let reparsed = parse_with_edition(FileId(0), &formatted, edition);
        assert!(
            reparsed.diagnostics.is_empty(),
            "formatted source failed to reparse for {edition}: {:?}",
            reparsed.diagnostics
        );
        assert_eq!(
            format_module(&reparsed.module),
            formatted,
            "formatter is not idempotent for {edition}"
        );
    }

    let parsed = parse_with_edition(FileId(0), CROSS_FORM_SOURCE, Edition::V04);
    for width in [PointerWidth::W32, PointerWidth::W64] {
        let hir = lower_module_for_target(ModuleId(0), &parsed.module, width);
        assert!(
            hir.diagnostics.is_empty(),
            "unexpected HIR diagnostics for {width:?}: {:?}",
            hir.diagnostics
        );

        let def_id = |name: &str| -> slime_hir::DefId {
            *hir.symbols
                .get(name)
                .unwrap_or_else(|| panic!("missing symbol `{name}`"))
        };
        let expect_kind = |name: &str, kind: DefKind| -> slime_hir::DefId {
            let id = def_id(name);
            let info = hir.def(id).unwrap_or_else(|| panic!("missing def for `{name}`"));
            assert_eq!(info.kind, kind, "unexpected kind for `{name}`");
            id
        };

        let pair = expect_kind("Pair", DefKind::TypeAlias);
        let base = expect_kind("BASE", DefKind::Const);
        let point = expect_kind("Point", DefKind::Struct);
        let shape = expect_kind("Shape", DefKind::Enum);
        let area = expect_kind("Area", DefKind::Trait);
        let clock = expect_kind("Clock", DefKind::Capability);
        let make = expect_kind("make", DefKind::Fn);
        let pick = expect_kind("pick", DefKind::Fn);
        let sum = expect_kind("sum", DefKind::Fn);
        let wrap = expect_kind("wrap", DefKind::Fn);
        let alias = expect_kind("PointAlias", DefKind::TypeAlias);
        let point_alias_fn = expect_kind("alias", DefKind::Fn);

        // Type form: generic alias parameters and alias targets resolve.
        let pair_alias = hir.type_aliases.get(&pair).expect("Pair alias");
        assert_eq!(pair_alias.generics.len(), 1);
        let Some(target) = pair_alias.target.as_ref() else {
            panic!("Pair alias has no target type");
        };
        let HirTypeKind::Tuple(elems) = &target.kind else {
            panic!("Pair target must be a tuple type");
        };
        assert_eq!(elems.len(), 2);
        assert!(elems.iter().all(|elem| matches!(
            &elem.kind,
            HirTypeKind::Named { res: Resolution::TypeParam(0, name), .. } if name == "T"
        )));

        let point_alias = hir.type_aliases.get(&alias).expect("PointAlias");
        assert!(matches!(
            point_alias.target.as_ref().map(|ty| &ty.kind),
            Some(HirTypeKind::Named { res: Resolution::Def(id), .. }) if *id == point
        ));

        // Item/pattern forms: enum variants and variant patterns resolve.
        let shape_def = hir.enums.get(&shape).expect("Shape enum");
        assert_eq!(shape_def.variants.len(), 2);
        assert_eq!(shape_def.variants[0].name, "Dot");
        assert_eq!(shape_def.variants[1].name, "Circle");
        assert!(matches!(
            shape_def.variants[1].kind,
            slime_hir::HirVariantKind::Tuple(ref fields) if fields.len() == 1
        ));
        assert_eq!(
            hir.defs.iter().filter(|def| def.kind == DefKind::Variant).count(),
            2,
            "both enum variants must be registered"
        );

        let pick_body = hir
            .fns
            .get(&pick)
            .and_then(|f| f.body.as_ref())
            .expect("pick body");
        let pick_tail = pick_body.tail.as_deref().expect("pick match tail");
        let HirExprKind::Match { arms, .. } = &pick_tail.kind else {
            panic!("pick tail must be a match expression");
        };
        assert_eq!(arms.len(), 2);
        let HirPatternKind::Path(Resolution::Variant(owner, index), segments) =
            &arms[0].pattern.kind
        else {
            panic!("expected resolved unit variant pattern, got {:?}", arms[0].pattern.kind);
        };
        assert_eq!(*owner, shape);
        assert_eq!(*index, 0);
        assert_eq!(segments, &vec!["Shape".to_string(), "Dot".to_string()]);
        let HirPatternKind::TupleStruct {
            res: Resolution::Variant(owner, index),
            segments,
            fields,
        } = &arms[1].pattern.kind
        else {
            panic!("expected resolved tuple variant pattern, got {:?}", arms[1].pattern.kind);
        };
        assert_eq!(*owner, shape);
        assert_eq!(*index, 1);
        assert_eq!(segments, &vec!["Shape".to_string(), "Circle".to_string()]);
        assert_eq!(fields.len(), 1);
        assert!(matches!(
            fields[0].kind,
            HirPatternKind::Binding { name: ref binding, is_mut: false, .. } if binding == "radius"
        ));

        // Statement/expression forms: loop and pattern locals bind with correct modes.
        let local_named = |name: &str| {
            hir.locals
                .iter()
                .find(|local| local.name == name)
                .unwrap_or_else(|| panic!("missing local `{name}`"))
        };
        assert!(!local_named("radius").is_mut);
        assert!(local_named("acc").is_mut);
        assert!(!local_named("i").is_mut);
        assert_eq!(local_named("n").name, "n");

        // Trait impl method registration and alias/constructor resolution.
        let area_impl = hir.impls.first().expect("impl block");
        assert_eq!(area_impl.trait_id, Some(area));
        assert_eq!(area_impl.target_def, Some(point));
        assert_eq!(area_impl.methods.len(), 1);
        assert_eq!(
            hir.trait_impl_methods.get(&(point, "area".to_string())),
            Some(&(area, area_impl.methods[0])),
            "trait impl method must be registered on the nominal target"
        );

        let clock_cap = hir.capabilities.get("Clock").expect("Clock capability");
        assert_eq!(clock_cap.def_id, clock);
        assert!(clock_cap.ops.contains_key("delta_secs"));

        // Bodies for every item form must be lowered.
        for id in [make, pick, sum, wrap, point_alias_fn] {
            assert!(hir.fns.get(&id).and_then(|f| f.body.as_ref()).is_some());
        }
        assert_eq!(
            hir.consts.get(&base).and_then(|c| c.integer),
            Some(40),
            "const initializer folds across item lowering"
        );
    }
}

#[test]
fn form_split_reports_duplicate_top_level_across_forms() {
    let src = "struct Clash { x: i32 }\nconst Clash: i32 = 1\nfn ok() -> i32 { 2 }\n";
    let parsed = parse_with_edition(FileId(0), src, Edition::V04);
    assert!(
        parsed.diagnostics.is_empty(),
        "duplicate detection is a HIR diagnostic: {:?}",
        parsed.diagnostics
    );
    let hir = lower_module_for_target(ModuleId(0), &parsed.module, PointerWidth::W64);
    let duplicate = hir
        .diagnostics
        .as_slice()
        .iter()
        .find(|diag| diag.message == "duplicate top-level definition `Clash`")
        .expect("missing duplicate top-level diagnostic");
    assert_eq!(duplicate.code.map(|code| code.as_str()), Some("E0210"));
    assert!(
        hir.symbols.contains_key("ok"),
        "valid items after a duplicate must still lower"
    );
    let first = hir.symbols.get("Clash").expect("Clash symbol");
    assert_eq!(hir.def(*first).map(|d| d.kind), Some(DefKind::Struct));
}
