//! Verify LLVM debug info emits faithful composite DWARF metadata matching
//! `facts/layout.rs` across both native (64-bit) and wasm32 (32-bit) targets,
//! including narrow storage shapes, adapted views, and recursive types.

use std::collections::BTreeMap;

use slime_diagnostics::SourceMap;
use slime_llvm::emit::{llvm_type_size_align, storage_layout};
use slime_llvm::{emit_module_with_sources, CodegenOptions, OptLevel, Target};
use slime_mir::{
    BlockId, BufferLayout, ConstValue, ElemTypeId, EnumDef, EnumId, FieldDef, FuncSig, FuncSigId,
    Function, LocalDecl, LocalId, Module, NarrowShape, Operand, Span, StructDef, StructId,
    TableDef, TableId, TableTypeDef, Terminator, Type, VariantDef,
};

fn sp() -> Span {
    Span::new(0, 0, 1)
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

fn extract_str_attr<'a>(node: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("{key}: \"");
    let rest = node.split_once(&needle)?.1;
    let end = rest.find('"')?;
    Some(&rest[..end])
}

fn find_composite<'a>(nodes: &'a BTreeMap<usize, String>, name: &str) -> (usize, &'a str) {
    nodes
        .iter()
        .find(|(_, v)| {
            v.contains("!DICompositeType(") && extract_str_attr(v, "name") == Some(name)
        })
        .map(|(&id, v)| (id, v.as_str()))
        .unwrap_or_else(|| panic!("missing DICompositeType named `{name}`"))
}

fn member_offsets(nodes: &BTreeMap<usize, String>, comp: &str) -> BTreeMap<String, (u64, u64)> {
    let elems_id: usize = comp
        .split_once("elements: !")
        .expect("elements")
        .1
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .expect("elements id");
    let list = nodes.get(&elems_id).expect("elements node");
    let mut out = BTreeMap::new();
    for tok in list.trim_start_matches("!{").trim_end_matches('}').split(',') {
        let tok = tok.trim();
        let Some(id_str) = tok.strip_prefix('!') else {
            continue;
        };
        let id: usize = id_str.parse().expect("member id");
        let node = nodes.get(&id).expect("member node");
        if node.contains("DW_TAG_member") {
            let name = extract_str_attr(node, "name").expect("member name").to_owned();
            let sz = extract_u64_attr(node, "size").expect("member size");
            let off = extract_u64_attr(node, "offset").expect("member offset");
            out.insert(name, (sz, off));
        }
    }
    out
}

fn build_composite_module() -> (Module, SourceMap) {
    let mut sources = SourceMap::new();
    sources.add_file("composites.slime", "fn inspect() {}\n");
    let mut m = Module::new("composites");

    let s_pair = StructId(0);
    let s_empty = StructId(1);
    let s_node = StructId(2);
    let s_narrow = StructId(3);
    let e_color = EnumId(0);
    let e_msg = EnumId(1);
    let et_soa = ElemTypeId(0);
    let et_buf = ElemTypeId(1);
    let t_soa = TableId(0);
    let sig_cb = FuncSigId(0);

    m.add_struct(StructDef {
        id: s_pair,
        name: "Pair".into(),
        fields: vec![
            FieldDef { name: "flag".into(), ty: Type::Bool, span: sp(), default_value: None },
            FieldDef { name: "val".into(), ty: Type::I64, span: sp(), default_value: None },
            FieldDef { name: "z".into(), ty: Type::Unit, span: sp(), default_value: None },
            FieldDef { name: "tag".into(), ty: Type::U32, span: sp(), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    m.add_struct(StructDef {
        id: s_empty,
        name: "Empty".into(),
        fields: Vec::new(),
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    m.add_struct(StructDef {
        id: s_node,
        name: "Node".into(),
        fields: vec![
            FieldDef { name: "id".into(), ty: Type::I32, span: sp(), default_value: None },
            FieldDef {
                name: "next".into(),
                ty: Type::Ref { mutable: false, inner: Box::new(Type::Struct(s_node)) },
                span: sp(),
                default_value: None,
            },
        ],
        is_copy: false,
        is_world: false,
        span: sp(),
    });
    m.add_struct(StructDef {
        id: s_narrow,
        name: "NarrowRow".into(),
        fields: vec![
            FieldDef { name: "b".into(), ty: Type::U32, span: sp(), default_value: None },
            FieldDef { name: "h".into(), ty: Type::I32, span: sp(), default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: sp(),
    });
    m.narrow_field_shapes.insert((s_narrow, 0), NarrowShape::Bits(8));
    m.narrow_field_shapes.insert((s_narrow, 1), NarrowShape::Bits(16));

    m.add_enum(EnumDef {
        id: e_color,
        name: "Color".into(),
        variants: vec![
            VariantDef { name: "Red".into(), payload: Vec::new(), span: sp() },
            VariantDef { name: "Green".into(), payload: Vec::new(), span: sp() },
            VariantDef { name: "Blue".into(), payload: Vec::new(), span: sp() },
        ],
        is_copy: true,
        span: sp(),
    });
    m.add_enum(EnumDef {
        id: e_msg,
        name: "Msg".into(),
        variants: vec![
            VariantDef { name: "Idle".into(), payload: Vec::new(), span: sp() },
            VariantDef { name: "Code".into(), payload: vec![Type::I32], span: sp() },
            VariantDef { name: "Data".into(), payload: vec![Type::Bool, Type::F64], span: sp() },
        ],
        is_copy: true,
        span: sp(),
    });

    m.table_types.push(TableTypeDef {
        buffer: None,
        id: et_soa,
        name: "Row".into(),
        elem_ty: Type::Struct(s_narrow),
    });
    m.table_types.push(TableTypeDef {
        buffer: Some(BufferLayout { narrow_bits: Some(8) }),
        id: et_buf,
        name: "Bytes".into(),
        elem_ty: Type::U32,
    });
    m.tables.push(TableDef { id: t_soa, name: "rows".into(), elem_type: et_soa });
    m.adapted_slice_elements.push(Type::F32);
    m.func_sigs.push(FuncSig { params: vec![Type::I32], ret: Type::F64 });

    let locals_ty = vec![
        ("p_pair", Type::Struct(s_pair)),
        ("p_empty", Type::Struct(s_empty)),
        ("p_node", Type::Struct(s_node)),
        ("p_narrow", Type::Struct(s_narrow)),
        ("p_color", Type::Enum(e_color)),
        ("p_msg", Type::Enum(e_msg)),
        ("p_tuple", Type::Tuple(vec![Type::Bool, Type::U64])),
        ("p_arr", Type::Array(Box::new(Type::U32), 4)),
        ("p_vec2", Type::Vec2),
        ("p_vec3", Type::Vec3),
        ("p_vec4", Type::Vec4),
        ("p_mat4", Type::Mat4),
        ("p_slice", Type::Slice { mutable: false, elem: Box::new(Type::I32) }),
        ("p_view", Type::Slice { mutable: false, elem: Box::new(Type::F32) }),
        ("p_tbl", Type::Table(et_soa)),
        ("p_buf", Type::Table(et_buf)),
        ("p_cols", Type::Columns(et_soa)),
        ("p_cview", Type::ColumnsView { mutable: false, elem_type: et_soa, fields: vec![0, 1] }),
        ("p_handle", Type::Handle(t_soa)),
        ("p_cb", Type::Func(sig_cb)),
        ("p_unit", Type::Unit),
    ];

    let mut f = Function::new("inspect", Type::Unit, sp());
    f.is_pub = true;
    f.param_count = locals_ty.len();
    for (i, (name, ty)) in locals_ty.iter().enumerate() {
        f.locals.push(LocalDecl {
            id: LocalId(i as u32),
            name: (*name).into(),
            ty: ty.clone(),
            mutable: false,
            is_temporary: false,
            span: sp(),
        });
    }
    f.narrow_local_shapes.insert(LocalId(7), NarrowShape::Bits(8));
    f.blocks.push(slime_mir::BasicBlock {
        id: BlockId(0),
        stmts: Vec::new(),
        terminator: Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span: sp(),
        },
    });
    m.functions.push(f);
    (m, sources)
}

#[test]
fn dwarf_composite_layouts_match_llvm_layout_on_native_and_wasm32() {
    let (m, sources) = build_composite_module();

    for target in [Target::Native, Target::Wasm32] {
        let opts = CodegenOptions {
            target,
            opt_level: OptLevel::O0,
            tree_shake: false,
            ..CodegenOptions::default()
        };
        let emitted = emit_module_with_sources(&m, &opts, Some(&sources)).expect("emit debug IR");
        let ir = &emitted.llvm_ir;
        let nodes = parse_di_nodes(ir);
        assert!(!nodes.is_empty(), "expected DI metadata nodes");
        for (id, rhs) in &nodes {
            assert!(!rhs.is_empty(), "empty DI metadata node !{id}");
        }

        // Pair: { bool@0, i64@8, Unit(omitted), u32@16 } -> 24 B, align 8.
        let (_, pair) = find_composite(&nodes, "Pair");
        let (psz, pal) = llvm_type_size_align(&m, &Type::Struct(StructId(0)), target);
        assert_eq!(extract_u64_attr(pair, "size"), Some(u64::from(psz) * 8));
        assert_eq!(extract_u64_attr(pair, "align"), Some(u64::from(pal) * 8));
        let pmem = member_offsets(&nodes, pair);
        assert_eq!(pmem.get("flag"), Some(&(8, 0)));
        assert_eq!(pmem.get("val"), Some(&(64, 64)));
        assert_eq!(pmem.get("tag"), Some(&(32, 128)));
        assert!(!pmem.contains_key("z"), "Unit field must be omitted");

        // Empty struct -> 0 B, align 1 (8 bits).
        let (_, empty) = find_composite(&nodes, "Empty");
        assert_eq!(extract_u64_attr(empty, "size"), Some(0));

        // Recursive Node -> Ref(Node) terminates cleanly and matches pointer layout.
        let (node_id, node_di) = find_composite(&nodes, "Node");
        let (nsz, nal) = llvm_type_size_align(&m, &Type::Struct(StructId(2)), target);
        assert_eq!(extract_u64_attr(node_di, "size"), Some(u64::from(nsz) * 8));
        assert_eq!(extract_u64_attr(node_di, "align"), Some(u64::from(nal) * 8));
        assert!(ir.contains(&format!("baseType: !{node_id}")), "recursive pointer must target Node");

        // NarrowRow: { u8@0, i16@2 } on native, { u32@0, i32@4 } on wasm32.
        let (_, nrow) = find_composite(&nodes, "NarrowRow");
        let (rsz, ral) = llvm_type_size_align(&m, &Type::Struct(StructId(3)), target);
        assert_eq!(extract_u64_attr(nrow, "size"), Some(u64::from(rsz) * 8));
        assert_eq!(extract_u64_attr(nrow, "align"), Some(u64::from(ral) * 8));
        let rmem = member_offsets(&nodes, nrow);
        if target == Target::Native {
            assert_eq!(rmem.get("b"), Some(&(8, 0)));
            assert_eq!(rmem.get("h"), Some(&(16, 16)));
        } else {
            assert_eq!(rmem.get("b"), Some(&(32, 0)));
            assert_eq!(rmem.get("h"), Some(&(32, 32)));
        }

        // Unit-only enum Color -> DW_TAG_enumeration_type, 32 bits.
        let (_, color) = find_composite(&nodes, "Color");
        assert!(color.contains("DW_TAG_enumeration_type"));
        assert_eq!(extract_u64_attr(color, "size"), Some(32));

        // Payload enum Msg -> { tag@0, payload@8 }, exact alignment/size.
        let (_, msg) = find_composite(&nodes, "Msg");
        let (msz, mal) = llvm_type_size_align(&m, &Type::Enum(EnumId(1)), target);
        assert_eq!(extract_u64_attr(msg, "size"), Some(u64::from(msz) * 8));
        assert_eq!(extract_u64_attr(msg, "align"), Some(u64::from(mal) * 8));
        let mmem = member_offsets(&nodes, msg);
        assert_eq!(mmem.get("tag").map(|x| x.1), Some(0));
        assert_eq!(mmem.get("payload").map(|x| x.1), Some(64));

        // Vector & matrix types.
        let (_, v3) = find_composite(&nodes, "Vec3");
        assert_eq!(extract_u64_attr(v3, "size"), Some(96));
        assert_eq!(member_offsets(&nodes, v3).get("z"), Some(&(32, 64)));
        let (_, mat4) = find_composite(&nodes, "Mat4");
        assert_eq!(extract_u64_attr(mat4, "size"), Some(512));

        // Handle: { table_id@0, slot@4, gen@8 } -> 12 B.
        let (_, handle) = find_composite(&nodes, "Handle");
        assert_eq!(extract_u64_attr(handle, "size"), Some(96));
        let hmem = member_offsets(&nodes, handle);
        assert_eq!(hmem.get("table_id"), Some(&(32, 0)));
        assert_eq!(hmem.get("slot"), Some(&(32, 32)));
        assert_eq!(hmem.get("gen"), Some(&(32, 64)));

        // Slice / View / Table / Columns / ColumnsView match exact layout.
        let (_, sl) = find_composite(&nodes, "Slice");
        let (ssz, _) = llvm_type_size_align(
            &m,
            &Type::Slice { mutable: false, elem: Box::new(Type::I32) },
            target,
        );
        assert_eq!(extract_u64_attr(sl, "size"), Some(u64::from(ssz) * 8));
        if target == Target::Native {
            let (_, vw) = find_composite(&nodes, "View");
            let (vsz, _) = llvm_type_size_align(
                &m,
                &Type::Slice { mutable: false, elem: Box::new(Type::F32) },
                target,
            );
            assert_eq!(extract_u64_attr(vw, "size"), Some(u64::from(vsz) * 8));
            assert_eq!(member_offsets(&nodes, vw).get("ctx"), Some(&(64, 384)));
        }

        let (_, tbl) = find_composite(&nodes, "Table<Row>");
        let (tsz, tal) = llvm_type_size_align(&m, &Type::Table(ElemTypeId(0)), target);
        assert_eq!(extract_u64_attr(tbl, "size"), Some(u64::from(tsz) * 8));
        assert_eq!(extract_u64_attr(tbl, "align"), Some(u64::from(tal) * 8));

        // Buffer table `Table<Bytes>` narrows `cols` pointee only on Native (8 bits vs 32 bits on Wasm32).
        let (_, btbl) = find_composite(&nodes, "Table<Bytes>");
        let elems_id: usize = btbl
            .split_once("elements: !")
            .expect("elements")
            .1
            .chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>()
            .parse()
            .expect("elements id");
        let cols_member = nodes
            .get(&elems_id)
            .expect("elements list")
            .trim_start_matches("!{")
            .trim_end_matches('}')
            .split(',')
            .filter_map(|t| t.trim().strip_prefix('!').and_then(|s| s.parse::<usize>().ok()))
            .filter_map(|id| nodes.get(&id))
            .find(|n| extract_str_attr(n, "name") == Some("cols"))
            .expect("cols member");
        let cols_ptr_id: usize = cols_member
            .split_once("baseType: !")
            .expect("cols baseType")
            .1
            .chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>()
            .parse()
            .expect("cols ptr id");
        let cols_pointee_id: usize = nodes
            .get(&cols_ptr_id)
            .expect("cols ptr node")
            .split_once("baseType: !")
            .expect("cols pointee")
            .1
            .chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>()
            .parse()
            .expect("cols pointee id");
        let cols_pointee = nodes.get(&cols_pointee_id).expect("cols pointee node");
        let expected_bits = if target == Target::Native { 8 } else { 32 };
        assert_eq!(
            extract_u64_attr(cols_pointee, "size"),
            Some(expected_bits),
            "Table<Bytes>.cols pointee mismatch on {target:?}: {cols_pointee}"
        );
        let (_, cols) = find_composite(&nodes, "Columns<Row>");
        let (csz, _) = llvm_type_size_align(&m, &Type::Columns(ElemTypeId(0)), target);
        assert_eq!(extract_u64_attr(cols, "size"), Some(u64::from(csz) * 8));
        let (_, cview) = find_composite(&nodes, "ColumnsView");
        let (cvsz, _) = llvm_type_size_align(
            &m,
            &Type::ColumnsView { mutable: false, elem_type: ElemTypeId(0), fields: vec![0, 1] },
            target,
        );
        assert_eq!(extract_u64_attr(cview, "size"), Some(u64::from(cvsz) * 8));
        let cvmem = member_offsets(&nodes, cview);
        assert!(cvmem.contains_key("b") && cvmem.contains_key("h") && cvmem.contains_key("len"));

        // Narrowed local array `[u32; 4]` with Bits(8) -> 4 bytes (32 bits) on native!
        if target == Target::Native {
            let (asz, _) = storage_layout(&m, &Type::Array(Box::new(Type::U32), 4), target, Some(8));
            assert_eq!(asz, 4);
            assert!(
                ir.contains("!DICompositeType(tag: DW_TAG_array_type")
                    && ir.contains("size: 32, align: 8"),
                "expected narrowed u8[4] array DI type (32 bits, align 8)"
            );
            assert!(ir.contains("DILocalVariable(name: \"p_pair\""), "expected composite local DIE");
            assert!(ir.contains("DILocalVariable(name: \"p_msg\""), "expected enum local DIE");
            assert!(ir.contains("DILocalVariable(name: \"p_tbl\""), "expected table local DIE");
            assert!(!ir.contains("DILocalVariable(name: \"p_unit\""), "Unit local must be omitted");
            // Check optnone is NOT emitted when optimized.
            let rel_opts = CodegenOptions {
                target,
                opt_level: OptLevel::O2,
                tree_shake: false,
                ..CodegenOptions::default()
            };
            let rel_ir = emit_module_with_sources(&m, &rel_opts, Some(&sources))
                .expect("emit release debug IR")
                .llvm_ir;
            assert!(!rel_ir.contains("optnone"), "release debug IR must never inject optnone");
        }
    }
}
