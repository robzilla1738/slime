//! Independent adversarial tests for T07 PR #198 composite DWARF emission.
//! Checks byte-for-byte layout agreement with `facts/layout.rs`, Wasm32 vs Native
//! buffer narrowing parity, recursion/cycle termination, special escaping,
//! `ColumnsView` edge cases, `Unit`-param signatures, cross-file local spans,
//! and absence of `optnone` under optimized builds.

use std::collections::BTreeMap;

use slime_diagnostics::{FileId, SourceMap};
use slime_llvm::emit::llvm_type_size_align;
use slime_llvm::{emit_module_with_sources, CodegenOptions, OptLevel, Target};
use slime_mir::{
    BlockId, BufferLayout, ConstValue, ElemTypeId, EnumDef, EnumId, FieldDef, FuncSig, FuncSigId,
    Function, LocalDecl, LocalId, Module, NarrowShape, Operand, Span, StructDef, StructId,
    TableDef, TableId, TableTypeDef, Terminator, Type, VariantDef,
};

fn sp(file: u32, start: u32, end: u32) -> Span {
    Span::new(file, start, end)
}

fn parse_di_nodes(ir: &str) -> BTreeMap<usize, String> {
    let mut nodes = BTreeMap::new();
    for line in ir.lines() {
        let Some(rest) = line.strip_prefix('!') else {
            continue;
        };
        let Some((id_str, rhs)) = rest.split_once(" = ") else {
            continue;
        };
        if let Ok(id) = id_str.parse::<usize>() {
            nodes.insert(id, rhs.trim().to_owned());
        }
    }
    nodes
}

fn extract_u64_attr(node: &str, key: &str) -> Option<u64> {
    let needle = format!("{key}: ");
    let rest = node.split_once(&needle)?.1;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

fn extract_ref_attr(node: &str, key: &str) -> Option<usize> {
    let needle = format!("{key}: !");
    let rest = node.split_once(&needle)?.1;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

fn extract_str_attr<'a>(node: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("{key}: \"");
    let rest = node.split_once(&needle)?.1;
    let mut i = 0usize;
    let bytes = rest.as_bytes();
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 3;
            continue;
        }
        if bytes[i] == b'"' {
            return Some(&rest[..i]);
        }
        i += 1;
    }
    None
}

fn find_composites<'a>(nodes: &'a BTreeMap<usize, String>, name: &str) -> Vec<(usize, &'a str)> {
    nodes
        .iter()
        .filter(|(_, v)| {
            v.contains("!DICompositeType(") && extract_str_attr(v, "name") == Some(name)
        })
        .map(|(&id, v)| (id, v.as_str()))
        .collect()
}

fn find_composite<'a>(nodes: &'a BTreeMap<usize, String>, name: &str) -> (usize, &'a str) {
    let matches = find_composites(nodes, name);
    assert!(
        !matches.is_empty(),
        "missing DICompositeType named `{name}`"
    );
    matches[0]
}

fn list_ids(nodes: &BTreeMap<usize, String>, list_id: usize) -> Vec<usize> {
    let raw = nodes.get(&list_id).expect("list node");
    raw.trim_start_matches("!{")
        .trim_end_matches('}')
        .split(',')
        .filter_map(|tok| tok.trim().strip_prefix('!')?.parse().ok())
        .collect()
}

fn member_map<'a>(
    nodes: &'a BTreeMap<usize, String>,
    comp: &str,
) -> Vec<(String, &'a str, u64, u64, Option<usize>)> {
    let elems_id = extract_ref_attr(comp, "elements").expect("elements ref");
    let mut out = Vec::new();
    for id in list_ids(nodes, elems_id) {
        let node = nodes.get(&id).expect("member node");
        if node.contains("DW_TAG_member") {
            out.push((
                extract_str_attr(node, "name").expect("member name").to_owned(),
                node.as_str(),
                extract_u64_attr(node, "size").expect("member size"),
                extract_u64_attr(node, "offset").expect("member offset"),
                extract_ref_attr(node, "baseType"),
            ));
        }
    }
    out
}

fn local_var_type<'a>(nodes: &'a BTreeMap<usize, String>, var_name: &str) -> (usize, &'a str) {
    let var = nodes
        .values()
        .find(|v| {
            v.starts_with("!DILocalVariable(") && extract_str_attr(v, "name") == Some(var_name)
        })
        .unwrap_or_else(|| panic!("missing DILocalVariable `{var_name}`"));
    let ty_id = extract_ref_attr(var, "type").expect("local type ref");
    (ty_id, nodes.get(&ty_id).expect("type node").as_str())
}

fn build_buffer_narrow_module() -> (Module, SourceMap) {
    let mut sources = SourceMap::new();
    sources.add_file("buf.slime", "fn buf_fn() {}\n");
    let mut m = Module::new("buf_narrow");

    let et_u8 = ElemTypeId(0);
    let et_tup = ElemTypeId(1);
    let et_unit = ElemTypeId(2);
    m.table_types.push(TableTypeDef {
        buffer: Some(BufferLayout { narrow_bits: Some(8) }),
        id: et_u8,
        name: "Bytes".into(),
        elem_ty: Type::U32,
    });
    m.table_types.push(TableTypeDef {
        buffer: Some(BufferLayout { narrow_bits: None }),
        id: et_tup,
        name: "NarrowPairs".into(),
        elem_ty: Type::Tuple(vec![Type::U32, Type::U32]),
    });
    m.narrow_buffer_shapes.insert(
        et_tup,
        NarrowShape::Tuple(vec![
            Some(NarrowShape::Bits(8)),
            Some(NarrowShape::Bits(16)),
        ]),
    );
    m.table_types.push(TableTypeDef {
        buffer: Some(BufferLayout { narrow_bits: None }),
        id: et_unit,
        name: "UnitBuf".into(),
        elem_ty: Type::Unit,
    });

    let mut f = Function::new("buf_fn", Type::Unit, sp(0, 0, 14));
    f.is_pub = true;
    let params = [
        ("b_bytes", Type::Table(et_u8)),
        ("b_pairs", Type::Table(et_tup)),
        ("b_unit", Type::Table(et_unit)),
    ];
    f.param_count = params.len();
    for (i, (name, ty)) in params.iter().enumerate() {
        f.locals.push(LocalDecl {
            id: LocalId(i as u32),
            name: (*name).into(),
            ty: ty.clone(),
            mutable: false,
            is_temporary: false,
            span: sp(0, 0, 1),
        });
    }
    f.blocks.push(slime_mir::BasicBlock {
        id: BlockId(0),
        stmts: Vec::new(),
        terminator: Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span: sp(0, 0, 1),
        },
    });
    m.functions.push(f);
    (m, sources)
}

#[test]
fn buffer_narrow_shape_matches_runtime_buffer_on_native_and_wasm32() {
    let (m, sources) = build_buffer_narrow_module();

    for target in [Target::Native, Target::Wasm32] {
        let opts = CodegenOptions {
            target,
            opt_level: OptLevel::O0,
            tree_shake: false,
            ..CodegenOptions::default()
        };
        let emitted = emit_module_with_sources(&m, &opts, Some(&sources)).expect("emit");
        let nodes = parse_di_nodes(&emitted.llvm_ir);

        // `runtime/buffer.rs:72` filters narrow shape to `target == Target::Native`.
        let (_, bytes_tbl) = find_composite(&nodes, "Table<Bytes>");
        let bytes_cols = member_map(&nodes, bytes_tbl)
            .into_iter()
            .find(|(n, ..)| n == "cols")
            .expect("cols member");
        let ptr_node = nodes.get(&bytes_cols.4.expect("cols ptr ref")).expect("ptr");
        let elem_id = extract_ref_attr(ptr_node, "baseType").expect("cols pointee");
        let elem_node = nodes.get(&elem_id).expect("pointee node");
        let expected_bits = if target == Target::Native { 8 } else { 32 };
        let expected_name = if target == Target::Native { "u8" } else { "u32" };
        assert_eq!(
            extract_u64_attr(elem_node, "size"),
            Some(expected_bits),
            "Table<Bytes>.cols pointee bit width mismatch on {target:?}: {elem_node}"
        );
        assert_eq!(
            extract_str_attr(elem_node, "name"),
            Some(expected_name),
            "Table<Bytes>.cols pointee name mismatch on {target:?}: {elem_node}"
        );

        let (_, pairs_tbl) = find_composite(&nodes, "Table<NarrowPairs>");
        let pairs_cols = member_map(&nodes, pairs_tbl)
            .into_iter()
            .find(|(n, ..)| n == "cols")
            .expect("cols member");
        let pairs_ptr = nodes.get(&pairs_cols.4.expect("cols ptr ref")).expect("ptr");
        let pairs_elem_id = extract_ref_attr(pairs_ptr, "baseType").expect("cols pointee");
        let pairs_elem = nodes.get(&pairs_elem_id).expect("tuple pointee");
        let expected_tup_bits = if target == Target::Native { 32 } else { 64 };
        assert_eq!(
            extract_u64_attr(pairs_elem, "size"),
            Some(expected_tup_bits),
            "Table<NarrowPairs>.cols tuple width mismatch on {target:?}: {pairs_elem}"
        );
    }
}

fn build_adversarial_composites_module() -> (Module, SourceMap) {
    let mut sources = SourceMap::new();
    sources.add_file("adv.slime", "fn main_adv() {}\n// line2\n// line3\n");
    sources.add_file("other.slime", "line1\nline2\nlet from_other = 1\n");
    let mut m = Module::new("adv_composites");

    let s_empty = StructId(0);
    let s_unit_wrap = StructId(1);
    let s_narrow = StructId(2);
    let s_outer = StructId(3);
    let s_escaped = StructId(4);
    let s_cyc_a = StructId(5);
    let e_cyc_e = EnumId(0);
    let e_unit_payload = EnumId(1);
    let e_mixed = EnumId(2);
    let et_soa = ElemTypeId(0);
    let et_scalar = ElemTypeId(1);
    let t_soa = TableId(0);
    let sig_cyc = FuncSigId(0);
    let sig_unit_arg = FuncSigId(1);

    m.add_struct(StructDef {
        id: s_empty,
        name: "Empty".into(),
        fields: Vec::new(),
        is_copy: true,
        is_world: false,
        span: sp(0, 0, 1),
    });
    m.add_struct(StructDef {
        id: s_unit_wrap,
        name: "UnitWrap".into(),
        fields: vec![
            FieldDef { name: "u0".into(), ty: Type::Unit, span: sp(0, 0, 1), default_value: None },
            FieldDef { name: "u1".into(), ty: Type::Array(Box::new(Type::Unit), 4), span: sp(0, 0, 1), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp(0, 0, 1),
    });
    m.add_struct(StructDef {
        id: s_narrow,
        name: "NarrowNested".into(),
        fields: vec![
            FieldDef { name: "b".into(), ty: Type::U32, span: sp(0, 0, 1), default_value: None },
            FieldDef { name: "tup".into(), ty: Type::Tuple(vec![Type::U32, Type::U32]), span: sp(0, 0, 1), default_value: None },
            FieldDef { name: "mat".into(), ty: Type::Array(Box::new(Type::Array(Box::new(Type::I32), 2)), 3), span: sp(0, 0, 1), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp(0, 0, 1),
    });
    m.narrow_field_shapes.insert((s_narrow, 0), NarrowShape::Bits(8));
    m.narrow_field_shapes.insert(
        (s_narrow, 1),
        NarrowShape::Tuple(vec![Some(NarrowShape::Bits(8)), Some(NarrowShape::Bits(16))]),
    );
    m.narrow_field_shapes.insert(
        (s_narrow, 2),
        NarrowShape::Array(Box::new(NarrowShape::Bits(16))),
    );
    m.add_struct(StructDef {
        id: s_outer,
        name: "Outer".into(),
        fields: vec![
            FieldDef { name: "flag".into(), ty: Type::Bool, span: sp(0, 0, 1), default_value: None },
            FieldDef { name: "inner".into(), ty: Type::Struct(s_narrow), span: sp(0, 0, 1), default_value: None },
            FieldDef { name: "z".into(), ty: Type::Struct(s_empty), span: sp(0, 0, 1), default_value: None },
            FieldDef { name: "v3s".into(), ty: Type::Array(Box::new(Type::Vec3), 2), span: sp(0, 0, 1), default_value: None },
            FieldDef { name: "tail".into(), ty: Type::I64, span: sp(0, 0, 1), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp(0, 0, 1),
    });
    m.add_struct(StructDef {
        id: s_escaped,
        name: "Quo\"te\\Name".into(),
        fields: vec![
            FieldDef { name: "a\"b\\c".into(), ty: Type::I32, span: sp(0, 0, 1), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp(0, 0, 1),
    });
    m.add_struct(StructDef {
        id: s_cyc_a,
        name: "CycA".into(),
        fields: vec![
            FieldDef { name: "e".into(), ty: Type::Ref { mutable: false, inner: Box::new(Type::Enum(e_cyc_e)) }, span: sp(0, 0, 1), default_value: None },
            FieldDef { name: "cb".into(), ty: Type::Func(sig_cyc), span: sp(0, 0, 1), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp(0, 0, 1),
    });

    m.add_enum(EnumDef {
        id: e_cyc_e,
        name: "CycE".into(),
        variants: vec![
            VariantDef { name: "Done".into(), payload: Vec::new(), span: sp(0, 0, 1) },
            VariantDef {
                name: "Back".into(),
                payload: vec![Type::Ref { mutable: false, inner: Box::new(Type::Struct(s_cyc_a)) }],
                span: sp(0, 0, 1),
            },
        ],
        is_copy: true,
        span: sp(0, 0, 1),
    });
    m.add_enum(EnumDef {
        id: e_unit_payload,
        name: "OnlyUnitPay".into(),
        variants: vec![
            VariantDef { name: "A".into(), payload: vec![Type::Unit], span: sp(0, 0, 1) },
            VariantDef { name: "B".into(), payload: vec![Type::Struct(s_empty)], span: sp(0, 0, 1) },
        ],
        is_copy: true,
        span: sp(0, 0, 1),
    });
    m.add_enum(EnumDef {
        id: e_mixed,
        name: "MixedEnum".into(),
        variants: vec![
            VariantDef { name: "None".into(), payload: Vec::new(), span: sp(0, 0, 1) },
            VariantDef { name: "Flag".into(), payload: vec![Type::Bool], span: sp(0, 0, 1) },
            VariantDef { name: "PairBI".into(), payload: vec![Type::Bool, Type::I64], span: sp(0, 0, 1) },
            VariantDef { name: "PadIB".into(), payload: vec![Type::I64, Type::Bool], span: sp(0, 0, 1) },
            VariantDef { name: "VecB".into(), payload: vec![Type::Vec3, Type::Bool], span: sp(0, 0, 1) },
            VariantDef { name: "UnitV".into(), payload: vec![Type::Unit], span: sp(0, 0, 1) },
            VariantDef { name: "I64Z".into(), payload: vec![Type::I64, Type::Struct(s_empty)], span: sp(0, 0, 1) },
        ],
        is_copy: true,
        span: sp(0, 0, 1),
    });

    m.table_types.push(TableTypeDef {
        buffer: None,
        id: et_soa,
        name: "SoaRow".into(),
        elem_ty: Type::Struct(s_narrow),
    });
    m.table_types.push(TableTypeDef {
        buffer: None,
        id: et_scalar,
        name: "ScalarRow".into(),
        elem_ty: Type::I32,
    });
    m.tables.push(TableDef { id: t_soa, name: "rows".into(), elem_type: et_soa });
    m.adapted_slice_elements.push(Type::I32);
    m.func_sigs.push(FuncSig {
        params: vec![Type::Ref { mutable: false, inner: Box::new(Type::Struct(s_cyc_a)) }],
        ret: Type::Unit,
    });
    m.func_sigs.push(FuncSig {
        params: vec![Type::Unit, Type::I32],
        ret: Type::I32,
    });

    // line 3 of other.slime starts at byte 12 ("line1\nline2\n")
    let other_span = sp(1, 12, 26);
    let locals_spec: Vec<(&str, Type, Span, Option<NarrowShape>)> = vec![
        ("u_first", Type::Unit, sp(0, 0, 1), None),
        ("i_after_u", Type::I32, sp(0, 0, 1), None),
        ("v_unit_wrap", Type::Struct(s_unit_wrap), sp(0, 0, 1), None),
        ("v_outer", Type::Struct(s_outer), sp(0, 0, 1), None),
        ("v_esc", Type::Struct(s_escaped), sp(0, 0, 1), None),
        ("v_cyc", Type::Struct(s_cyc_a), sp(0, 0, 1), None),
        ("v_only_u", Type::Enum(e_unit_payload), sp(0, 0, 1), None),
        ("v_mixed", Type::Enum(e_mixed), sp(0, 0, 1), None),
        ("v_tup_short", Type::Tuple(vec![Type::U32, Type::I64]), sp(0, 0, 1), Some(NarrowShape::Tuple(vec![Some(NarrowShape::Bits(8))]))),
        ("v_tup_uu", Type::Tuple(vec![Type::Unit, Type::Unit]), sp(0, 0, 1), None),
        ("v_tup_empty", Type::Tuple(vec![]), sp(0, 0, 1), None),
        ("v_arr_bool", Type::Array(Box::new(Type::Bool), 3), sp(0, 0, 1), None),
        ("v_arr_2d", Type::Array(Box::new(Type::Array(Box::new(Type::U32), 2)), 3), sp(0, 0, 1), Some(NarrowShape::Bits(8))),
        ("v_arr_tup", Type::Array(Box::new(Type::Tuple(vec![Type::U32, Type::U32])), 2), sp(0, 0, 1), Some(NarrowShape::Array(Box::new(NarrowShape::Tuple(vec![Some(NarrowShape::Bits(8)), Some(NarrowShape::Bits(16))]))))),
        ("v_arr_unit", Type::Array(Box::new(Type::Unit), 4), sp(0, 0, 1), None),
        ("v_ref_slice_n", Type::Ref { mutable: false, inner: Box::new(Type::Slice { mutable: false, elem: Box::new(Type::I32) }) }, sp(0, 0, 1), Some(NarrowShape::Bits(8))),
        ("v_tbl", Type::Table(et_soa), sp(0, 0, 1), None),
        ("v_cols", Type::Columns(et_soa), sp(0, 0, 1), None),
        ("v_cview_rev", Type::ColumnsView { mutable: false, elem_type: et_soa, fields: vec![2, 0] }, sp(0, 0, 1), None),
        ("v_cview_dup", Type::ColumnsView { mutable: false, elem_type: et_soa, fields: vec![0, 0] }, sp(0, 0, 1), None),
        ("v_cview_empty", Type::ColumnsView { mutable: false, elem_type: et_soa, fields: vec![] }, sp(0, 0, 1), None),
        ("v_cview_oob", Type::ColumnsView { mutable: false, elem_type: et_soa, fields: vec![99] }, sp(0, 0, 1), None),
        ("v_cview_scalar", Type::ColumnsView { mutable: false, elem_type: et_scalar, fields: vec![0] }, sp(0, 0, 1), None),
        ("v_cb_unit", Type::Func(sig_unit_arg), sp(0, 0, 1), None),
        ("v_mat4", Type::Mat4, sp(0, 0, 1), None),
        ("v_other_file", Type::I32, other_span, None),
        ("v_synth", Type::I32, Span::synthetic(), None),
        ("v_bad_file", Type::I32, sp(999, 0, 1), None),
    ];

    let mut f = Function::new("main_adv", Type::Unit, sp(0, 0, 16));
    f.is_pub = true;
    f.param_count = 2; // u_first (Unit), i_after_u (I32)
    for (i, (name, ty, span, shape)) in locals_spec.into_iter().enumerate() {
        let id = LocalId(i as u32);
        f.locals.push(LocalDecl {
            id,
            name: name.into(),
            ty,
            mutable: false,
            is_temporary: false,
            span,
        });
        if let Some(s) = shape {
            f.narrow_local_shapes.insert(id, s);
        }
    }
    f.blocks.push(slime_mir::BasicBlock {
        id: BlockId(0),
        stmts: Vec::new(),
        terminator: Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span: sp(0, 0, 1),
        },
    });
    m.functions.push(f);
    (m, sources)
}

#[test]
fn exhaustive_composites_match_layout_cycles_and_cross_file_spans() {
    let (m, sources) = build_adversarial_composites_module();
    let dump_dir = std::env::var_os("T07_DUMP_LL_DIR").map(std::path::PathBuf::from);

    for (target, opt_level) in [
        (Target::Native, OptLevel::O0),
        (Target::Native, OptLevel::O2),
        (Target::Native, OptLevel::O3),
        (Target::Wasm32, OptLevel::O0),
        (Target::Wasm32, OptLevel::Oz),
    ] {
        let opts = CodegenOptions {
            target,
            opt_level,
            tree_shake: false,
            ..CodegenOptions::default()
        };
        let emitted = emit_module_with_sources(&m, &opts, Some(&sources)).expect("emit");
        let ir = &emitted.llvm_ir;
        if let Some(dir) = &dump_dir {
            std::fs::create_dir_all(dir).expect("mkdir dump");
            std::fs::write(
                dir.join(format!("adv_{target:?}_{opt_level:?}.ll")),
                ir,
            )
            .expect("write ll");
        }
        if opt_level != OptLevel::O0 {
            assert!(
                !ir.contains("optnone"),
                "{target:?} {opt_level:?} must never emit optnone"
            );
        }
        if target != Target::Native {
            continue;
        }
        let nodes = parse_di_nodes(ir);
        assert!(nodes.values().all(|v| !v.is_empty()), "unfilled reserved DI node");

        // Outer struct layout.
        let (_, outer) = find_composite(&nodes, "Outer");
        let (osz, oal) = llvm_type_size_align(&m, &Type::Struct(StructId(3)), target);
        assert_eq!(extract_u64_attr(outer, "size"), Some(u64::from(osz) * 8));
        assert_eq!(extract_u64_attr(outer, "align"), Some(u64::from(oal) * 8));
        let omem = member_map(&nodes, outer);
        let (n_sz, n_al) = llvm_type_size_align(&m, &Type::Struct(StructId(2)), target);
        let (_, v3_al) = llvm_type_size_align(&m, &Type::Array(Box::new(Type::Vec3), 2), target);
        let exp_inner_off = slime_mir::align_up(1, n_al);
        let exp_z_off = exp_inner_off + n_sz;
        let exp_v3_off = slime_mir::align_up(exp_z_off, v3_al);
        let exp_tail_off = slime_mir::align_up(exp_v3_off + 24, 8);
        assert_eq!(omem[1].0, "inner");
        assert_eq!((omem[1].2, omem[1].3), (u64::from(n_sz) * 8, u64::from(exp_inner_off) * 8));
        assert_eq!(omem[3].0, "v3s");
        assert_eq!((omem[3].2, omem[3].3), (192, u64::from(exp_v3_off) * 8));
        assert_eq!(omem[4].0, "tail");
        assert_eq!((omem[4].2, omem[4].3), (64, u64::from(exp_tail_off) * 8));

        // UnitWrap struct has size 0, align 8 bits, empty elements.
        let (_, uw) = find_composite(&nodes, "UnitWrap");
        assert_eq!(extract_u64_attr(uw, "size"), Some(0));
        assert_eq!(extract_u64_attr(uw, "align"), Some(8));
        assert!(member_map(&nodes, uw).is_empty());

        // Escaped struct and field names survive intact.
        let (_, esc) = find_composite(&nodes, "Quo\\22te\\5CName");
        assert_eq!(member_map(&nodes, esc)[0].0, "a\\22b\\5Cc");

        // OnlyUnitPay enum must be DW_TAG_enumeration_type (32 bits).
        let (_, only_u) = find_composite(&nodes, "OnlyUnitPay");
        assert!(only_u.contains("DW_TAG_enumeration_type"));
        assert_eq!(extract_u64_attr(only_u, "size"), Some(32));

        // MixedEnum exact size/align and variant payload offsets.
        let (_, mixed) = find_composite(&nodes, "MixedEnum");
        let (msz, mal) = llvm_type_size_align(&m, &Type::Enum(EnumId(2)), target);
        assert_eq!(extract_u64_attr(mixed, "size"), Some(u64::from(msz) * 8));
        assert_eq!(extract_u64_attr(mixed, "align"), Some(u64::from(mal) * 8));
        let (_, pair_bi) = find_composite(&nodes, "MixedEnum::PairBI");
        let pbi_mem = member_map(&nodes, pair_bi);
        assert_eq!((pbi_mem[0].2, pbi_mem[0].3), (8, 0));
        assert_eq!((pbi_mem[1].2, pbi_mem[1].3), (64, 64));
        let (_, vec_b) = find_composite(&nodes, "MixedEnum::VecB");
        let vb_mem = member_map(&nodes, vec_b);
        assert_eq!((vb_mem[0].2, vb_mem[0].3), (96, 0));
        assert_eq!((vb_mem[1].2, vb_mem[1].3), (8, 96));
        assert_eq!(extract_u64_attr(vec_b, "size"), Some(128));
        let (_, mp) = find_composite(&nodes, "MixedEnumPayload");
        assert!(member_map(&nodes, mp).iter().all(|(n, ..)| n != "UnitV"));

        // Narrowed 2D array `[[i32; 2]; 3]` with Bits(8) -> 6 * 1 B = 48 bits, align 8 bits.
        let (_, arr_2d) = local_var_type(&nodes, "v_arr_2d");
        assert_eq!(extract_u64_attr(arr_2d, "size"), Some(48));
        assert_eq!(extract_u64_attr(arr_2d, "align"), Some(8));

        let (_, arr_tup) = local_var_type(&nodes, "v_arr_tup");
        assert_eq!(extract_u64_attr(arr_tup, "size"), Some(64)); // 2 * {u8,u16}(4B)
        assert_eq!(extract_u64_attr(arr_tup, "align"), Some(16));

        let (_, tup_short) = local_var_type(&nodes, "v_tup_short");
        assert_eq!(extract_u64_attr(tup_short, "size"), Some(128)); // {u8, pad7, i64}
        let ts_mem = member_map(&nodes, tup_short);
        assert_eq!((ts_mem[0].2, ts_mem[0].3), (8, 0));
        assert_eq!((ts_mem[1].2, ts_mem[1].3), (64, 64));

        // Ref<Slice<i32>> with Bits(8) adapted view.
        let (_, rsv) = local_var_type(&nodes, "v_ref_slice_n");
        assert!(rsv.contains("DW_TAG_pointer_type"));
        let view_node = nodes
            .get(&extract_ref_attr(rsv, "baseType").expect("view baseType"))
            .expect("view node");
        assert_eq!(extract_str_attr(view_node, "name"), Some("View"));
        assert_eq!(extract_u64_attr(view_node, "size"), Some(448));

        // Table<SoaRow> all 12 fields & __slime_Slot layout.
        let (_, tbl) = find_composite(&nodes, "Table<SoaRow>");
        let tmem = member_map(&nodes, tbl);
        let expected_tbl = [
            ("cols", 64u64, 0u64),
            ("len", 32, 64),
            ("cap", 32, 96),
            ("table_id", 32, 128),
            ("slots_len", 32, 160),
            ("slots_cap", 32, 192),
            ("slots", 64, 256),
            ("dense_to_slot", 64, 320),
            ("free_list", 64, 384),
            ("free_head", 32, 448),
            ("free_tail", 32, 480),
            ("free_len", 32, 512),
        ];
        assert_eq!(tmem.len(), expected_tbl.len());
        for ((name, _, sz, off, _), (en, esz, eoff)) in tmem.iter().zip(expected_tbl) {
            assert_eq!((name.as_str(), *sz, *off), (en, esz, eoff));
        }
        let (_, slot) = find_composite(&nodes, "__slime_Slot");
        let smem = member_map(&nodes, slot);
        assert_eq!(smem[0].0, "gen");
        assert_eq!(smem[1].0, "dense");
        assert_eq!(smem[2].0, "flags");
        assert_eq!((smem[0].3, smem[1].3, smem[2].3), (0, 32, 64));

        // Columns<SoaRow> all 3 fields.
        let (_, cols) = find_composite(&nodes, "Columns<SoaRow>");
        let cmem = member_map(&nodes, cols);
        assert_eq!(cmem[0].0, "cols");
        assert_eq!(cmem[1].0, "len");
        assert_eq!(cmem[2].0, "cap");
        assert_eq!((cmem[0].3, cmem[1].3, cmem[2].3), (0, 64, 96));

        // ColumnsView edge cases.
        let (_, cv_rev) = local_var_type(&nodes, "v_cview_rev");
        let cvr = member_map(&nodes, cv_rev);
        assert_eq!(cvr.iter().map(|x| x.0.as_str()).collect::<Vec<_>>(), vec!["mat", "b", "len"]);
        assert_eq!(extract_u64_attr(cv_rev, "size"), Some(192));
        let (_, cv_dup) = local_var_type(&nodes, "v_cview_dup");
        assert_eq!(member_map(&nodes, cv_dup).len(), 3);
        let (_, cv_empty) = local_var_type(&nodes, "v_cview_empty");
        assert_eq!(extract_u64_attr(cv_empty, "size"), Some(64));
        let (_, cv_oob) = local_var_type(&nodes, "v_cview_oob");
        assert_eq!(member_map(&nodes, cv_oob)[0].0, "col99");
        let (_, cv_scalar) = local_var_type(&nodes, "v_cview_scalar");
        assert_eq!(member_map(&nodes, cv_scalar)[0].0, "col0");

        // Mat4 align + member.
        let (_, mat4) = find_composite(&nodes, "Mat4");
        assert_eq!(extract_u64_attr(mat4, "size"), Some(512));
        assert_eq!(extract_u64_attr(mat4, "align"), Some(32));
        assert_eq!(member_map(&nodes, mat4)[0].0, "m");

        // Func pointer with Unit param.
        let (_, cb_unit) = local_var_type(&nodes, "v_cb_unit");
        assert!(cb_unit.contains("DW_TAG_pointer_type"));
        let sub = nodes
            .get(&extract_ref_attr(cb_unit, "baseType").expect("cb baseType"))
            .expect("subroutine node");
        assert!(sub.starts_with("!DISubroutineType("));

        // Cross-file local variable gets other.slime file & line 3; synthetic/unknown fall back to adv.slime.
        let other_file_id = nodes
            .iter()
            .find(|(_, v)| v.starts_with("!DIFile(") && v.contains("other.slime"))
            .map(|(&id, _)| id)
            .expect("other.slime DIFile");
        let adv_file_id = nodes
            .iter()
            .find(|(_, v)| v.starts_with("!DIFile(") && v.contains("adv.slime"))
            .map(|(&id, _)| id)
            .expect("adv.slime DIFile");
        let v_other = nodes
            .values()
            .find(|v| extract_str_attr(v, "name") == Some("v_other_file"))
            .expect("v_other_file");
        assert_eq!(extract_ref_attr(v_other, "file"), Some(other_file_id));
        assert_eq!(extract_u64_attr(v_other, "line"), Some(3));
        for fallback in ["v_synth", "v_bad_file"] {
            let v = nodes
                .values()
                .find(|v| extract_str_attr(v, "name") == Some(fallback))
                .expect("fallback var");
            assert_eq!(extract_ref_attr(v, "file"), Some(adv_file_id));
            assert_eq!(extract_u64_attr(v, "line"), Some(1));
        }

        // Check `v_unit_wrap` and `v_arr_unit` and `v_tup_empty` don't break IR; `u_first` omitted.
        assert!(!nodes.values().any(|v| extract_str_attr(v, "name") == Some("u_first")));
        assert!(!nodes.values().any(|v| extract_str_attr(v, "name") == Some("v_tup_empty")));
        assert!(!nodes.values().any(|v| extract_str_attr(v, "name") == Some("v_arr_unit")));
        assert!(nodes.values().any(|v| extract_str_attr(v, "name") == Some("v_unit_wrap")));
        let _ = FileId(0);
    }
}
