//! Independent coverage for recursive layouts, checker depth, and method-local diagnostics.
use slime_db::SlimeDb;
use slime_mir::{FieldDef, FuncSig, FuncSigId, Function, Module, Span, StructDef, StructId, Type};

#[test]
fn mutual_signature_cycle_protects_reachable_struct_but_not_its_twin() {
    let mut m = Module::new("mutual");
    let sp = Span::synthetic();
    for label in ["escaped", "private"] {
        let fields = [Type::U32, Type::U64, Type::U32]
            .into_iter()
            .enumerate()
            .map(|(i, ty)| FieldDef {
                name: format!("f{i}"),
                ty,
                span: sp,
                default_value: None,
            })
            .collect();
        m.add_struct(StructDef {
            id: StructId(0),
            name: label.into(),
            fields,
            is_copy: true,
            is_world: false,
            span: sp,
        });
    }
    m.func_sigs.push(FuncSig {
        params: vec![Type::Func(FuncSigId(1))],
        ret: Type::Unit,
    });
    m.func_sigs.push(FuncSig {
        params: vec![Type::Func(FuncSigId(0))],
        ret: Type::Struct(StructId(0)),
    });
    let mut f = Function::new("expose", Type::Func(FuncSigId(0)), sp);
    f.is_pub = true;
    m.add_function(f);
    let report = slime_mir::passes::proved_opt::private_layout::run(&mut m);
    assert_eq!(report.structs_reordered, 1);
    assert_eq!(m.structs[0].fields[0].ty, Type::U32);
    assert_eq!(m.structs[1].fields[0].ty, Type::U64);
}

#[test]
fn same_method_names_keep_distinct_return_type_fixes_after_reorder() {
    let a = "struct A { n: i32 }\nimpl A { fn convert(self, n: Option<i32>) -> i32 { n? } }";
    let b = "struct B { n: u64 }\nimpl B { fn convert(self, n: Option<u64>) -> u64 { n? } }";
    let mut warm = SlimeDb::new();
    for s in [format!("{a}\n{b}\n"), format!("{b}\n{a}\n")] {
        let id = warm.set_file("test.slime", &s).file;
        let output = warm.diagnostics_json(id);
        let mut cold = SlimeDb::new();
        let file = cold.set_file("test.slime", &s).file;
        assert_eq!(output, cold.diagnostics_json(file));
        assert!(
            output.contains("Option<i32, ...>") && output.contains("Option<u64, ...>"),
            "{output}"
        );
    }
}

#[test]
fn long_mixed_operators_inside_index_report_bad_names() {
    let mut db = SlimeDb::new();
    let chain = (0..48)
        .map(|i| format!("{i}usize"))
        .collect::<Vec<_>>()
        .join(" + ");
    let source = format!(
        "pub fn choose(i: usize, flags: Vec<bool>) -> bool {{ flags[(i + {chain}) % 48usize] }}"
    );
    let id = db.set_file("test.slime", &source).file;
    assert!(db.diagnostics(id).is_empty(), "{}", db.diagnostics_json(id));
    db.set_file("test.slime", source.replace("19usize", "missing"));
    assert!(db.diagnostics_json(id).contains("missing"));
}
