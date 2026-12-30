use super::*;

fn add_narrow_field(m: &mut Module, sid: StructId, field_idx: usize, bits: u32) {
    m.narrow_fields.insert((sid, field_idx), bits);
}

fn build_struct_array_mir_module() -> Module {
    let s = sp(0, 1);
    let mut m = Module::new("struct_array_parity");

    // Exact #816 layout: { id: u8, h_samp: u8, v_samp: u8, tq: u8, td: u8, ta: u8, dc_pred: i32 }
    let jpeg = m.add_struct(StructDef {
        id: StructId(0),
        name: "JpegComp".into(),
        fields: vec![
            FieldDef { name: "id".into(), ty: Type::U32, span: s, default_value: None },
            FieldDef { name: "h_samp".into(), ty: Type::U32, span: s, default_value: None },
            FieldDef { name: "v_samp".into(), ty: Type::U32, span: s, default_value: None },
            FieldDef { name: "tq".into(), ty: Type::U32, span: s, default_value: None },
            FieldDef { name: "td".into(), ty: Type::U32, span: s, default_value: None },
            FieldDef { name: "ta".into(), ty: Type::U32, span: s, default_value: None },
            FieldDef { name: "dc_pred".into(), ty: Type::I32, span: s, default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: s,
    });
    for fi in 0..6 {
        add_narrow_field(&mut m, jpeg, fi, 8);
    }

    // Heavy padding: { a: u8, b: i64, c: u8 }
    let pad = m.add_struct(StructDef {
        id: StructId(0),
        name: "PadU8I64".into(),
        fields: vec![
            FieldDef { name: "a".into(), ty: Type::U32, span: s, default_value: None },
            FieldDef { name: "b".into(), ty: Type::I64, span: s, default_value: None },
            FieldDef { name: "c".into(), ty: Type::U32, span: s, default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: s,
    });
    add_narrow_field(&mut m, pad, 0, 8);
    add_narrow_field(&mut m, pad, 2, 8);

    // Nested struct + narrow fixed array field: { tag: u8, inner: JpegComp, bytes: [u8; 4], tail: i64 }
    let outer = m.add_struct(StructDef {
        id: StructId(0),
        name: "Outer".into(),
        fields: vec![
            FieldDef { name: "tag".into(), ty: Type::U32, span: s, default_value: None },
            FieldDef { name: "inner".into(), ty: Type::Struct(jpeg), span: s, default_value: None },
            FieldDef {
                name: "bytes".into(),
                ty: Type::Array(Box::new(Type::U32), 4),
                span: s,
                default_value: None,
            },
            FieldDef { name: "tail".into(), ty: Type::I64, span: s, default_value: None },
        ],
        is_copy: true,
        is_world: false,
        span: s,
    });
    add_narrow_field(&mut m, outer, 0, 8);
    add_narrow_field(&mut m, outer, 2, 8);

    // Function 1: exact #816 loop write + dynamic and constant reads, returns packed id0|(id1<<8)|(id2<<16)|(id3<<24).
    let mut f_jpeg = Function::new("jpeg_ids", Type::U32, s);
    f_jpeg.is_pub = true;
    let n = f_jpeg.add_param("n", Type::U32, false, s);
    let comps = f_jpeg.add_local("comps", Type::Array(Box::new(Type::Struct(jpeg)), 4), true, s);
    let c = f_jpeg.add_local("c", Type::U32, true, s);
    let cond = f_jpeg.add_local("cond", Type::Bool, true, s);
    let id_v = f_jpeg.add_local("id_v", Type::U32, true, s);
    let dc_v = f_jpeg.add_local("dc_v", Type::I32, true, s);
    let elem = f_jpeg.add_local("elem", Type::Struct(jpeg), true, s);
    let c0 = f_jpeg.add_local("c0", Type::U32, true, s);
    let c1 = f_jpeg.add_local("c1", Type::U32, true, s);
    let c2 = f_jpeg.add_local("c2", Type::U32, true, s);
    let c3 = f_jpeg.add_local("c3", Type::U32, true, s);
    let r0 = f_jpeg.add_local("r0", Type::U32, true, s);
    let r1 = f_jpeg.add_local("r1", Type::U32, true, s);
    let r2 = f_jpeg.add_local("r2", Type::U32, true, s);
    let r3 = f_jpeg.add_local("r3", Type::U32, true, s);
    let acc = f_jpeg.add_local("acc", Type::U32, true, s);
    let sh1 = f_jpeg.add_local("sh1", Type::U32, true, s);
    let sh2 = f_jpeg.add_local("sh2", Type::U32, true, s);
    let sh3 = f_jpeg.add_local("sh3", Type::U32, true, s);
    let dc0 = f_jpeg.add_local("dc0", Type::I32, true, s);
    let dc2 = f_jpeg.add_local("dc2", Type::I32, true, s);
    let dc_sum = f_jpeg.add_local("dc_sum", Type::I32, true, s);
    let dc_u = f_jpeg.add_local("dc_u", Type::U32, true, s);
    let zero_s = f_jpeg.add_local("zero_s", Type::Struct(jpeg), true, s);
    let b_entry = f_jpeg.add_block();
    let b_hdr = f_jpeg.add_block();
    let b_body = f_jpeg.add_block();
    let b_done = f_jpeg.add_block();

    f_jpeg.block_mut(b_entry).push(Statement::Assign {
        place: Place::local(zero_s),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(jpeg),
            operands: vec![
                Operand::Const(ConstValue::U32(0)),
                Operand::Const(ConstValue::U32(0)),
                Operand::Const(ConstValue::U32(0)),
                Operand::Const(ConstValue::U32(0)),
                Operand::Const(ConstValue::U32(0)),
                Operand::Const(ConstValue::U32(0)),
                Operand::Const(ConstValue::I32(0)),
            ],
        },
        span: s,
    });
    f_jpeg.block_mut(b_entry).push(Statement::Assign {
        place: Place::local(comps),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Array(Type::Struct(jpeg)),
            operands: vec![
                Operand::copy_local(zero_s),
                Operand::copy_local(zero_s),
                Operand::copy_local(zero_s),
                Operand::copy_local(zero_s),
            ],
        },
        span: s,
    });
    f_jpeg.block_mut(b_entry).push(Statement::Assign {
        place: Place::local(c),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
        span: s,
    });
    f_jpeg.block_mut(b_entry).set_term(Terminator::Goto(b_hdr));

    f_jpeg.block_mut(b_hdr).push(Statement::Assign {
        place: Place::local(cond),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Lt,
            lhs: Operand::copy_local(c),
            rhs: Operand::copy_local(n),
        },
        span: s,
    });
    f_jpeg.block_mut(b_hdr).set_term(Terminator::Branch {
        cond: Operand::copy_local(cond),
        then_block: b_body,
        else_block: b_done,
        span: s,
    });

    f_jpeg.block_mut(b_body).push(Statement::Assign {
        place: Place::local(id_v),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::copy_local(c),
            rhs: Operand::Const(ConstValue::U32(1)),
        },
        span: s,
    });
    let c_i32 = f_jpeg.add_local("c_i32", Type::I32, true, s);
    f_jpeg.block_mut(b_body).push(Statement::Assign {
        place: Place::local(c_i32),
        rvalue: Rvalue::Cast {
            kind: CastKind::U32ToI32Wrap,
            operand: Operand::copy_local(c),
        },
        span: s,
    });
    f_jpeg.block_mut(b_body).push(Statement::Assign {
        place: Place::local(dc_v),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::copy_local(c_i32),
            rhs: Operand::Const(ConstValue::I32(-100)),
        },
        span: s,
    });
    f_jpeg.block_mut(b_body).push(Statement::Assign {
        place: Place::local(elem),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(jpeg),
            operands: vec![
                Operand::copy_local(id_v),
                Operand::Const(ConstValue::U32(1)),
                Operand::Const(ConstValue::U32(1)),
                Operand::copy_local(c),
                Operand::Const(ConstValue::U32(0)),
                Operand::Const(ConstValue::U32(1)),
                Operand::copy_local(dc_v),
            ],
        },
        span: s,
    });
    f_jpeg.block_mut(b_body).push(Statement::Assign {
        place: Place { local: comps, projections: vec![Projection::Index(c)] },
        rvalue: Rvalue::Use(Operand::copy_local(elem)),
        span: s,
    });
    f_jpeg.block_mut(b_body).push(Statement::Assign {
        place: Place::local(c),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::copy_local(c),
            rhs: Operand::Const(ConstValue::U32(1)),
        },
        span: s,
    });
    f_jpeg.block_mut(b_body).set_term(Terminator::Goto(b_hdr));

    for (loc, idx) in [(c0, 0), (c1, 1), (c2, 2), (c3, 3)] {
        f_jpeg.block_mut(b_done).push(Statement::Assign {
            place: Place::local(loc),
            rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(idx))),
            span: s,
        });
    }
    for (dst, idx_l, fld) in [(r0, c0, 0), (r1, c1, 0), (r2, c2, 0), (r3, c3, 0)] {
        f_jpeg.block_mut(b_done).push(Statement::Assign {
            place: Place::local(dst),
            rvalue: Rvalue::Use(Operand::Copy(Place {
                local: comps,
                projections: vec![Projection::Index(idx_l), Projection::Field(fld)],
            })),
            span: s,
        });
    }
    f_jpeg.block_mut(b_done).push(Statement::Assign {
        place: Place::local(dc0),
        rvalue: Rvalue::Use(Operand::Copy(Place {
            local: comps,
            projections: vec![Projection::Index(c0), Projection::Field(6)],
        })),
        span: s,
    });
    f_jpeg.block_mut(b_done).push(Statement::Assign {
        place: Place::local(dc2),
        rvalue: Rvalue::Use(Operand::Copy(Place {
            local: comps,
            projections: vec![Projection::Index(c2), Projection::Field(6)],
        })),
        span: s,
    });
    f_jpeg.block_mut(b_done).push(Statement::Assign {
        place: Place::local(dc_sum),
        rvalue: Rvalue::BinaryOp {
            op: BinOp::WrapAdd,
            lhs: Operand::copy_local(dc0),
            rhs: Operand::copy_local(dc2),
        },
        span: s,
    });
    f_jpeg.block_mut(b_done).push(Statement::Assign {
        place: Place::local(dc_u),
        rvalue: Rvalue::Cast {
            kind: CastKind::I32ToU32Wrap,
            operand: Operand::copy_local(dc_sum),
        },
        span: s,
    });
    f_jpeg.block_mut(b_done).push(Statement::Assign {
        place: Place::local(sh1),
        rvalue: Rvalue::BinaryOp { op: BinOp::Shl, lhs: Operand::copy_local(r1), rhs: Operand::Const(ConstValue::U32(8)) },
        span: s,
    });
    f_jpeg.block_mut(b_done).push(Statement::Assign {
        place: Place::local(sh2),
        rvalue: Rvalue::BinaryOp { op: BinOp::Shl, lhs: Operand::copy_local(r2), rhs: Operand::Const(ConstValue::U32(16)) },
        span: s,
    });
    f_jpeg.block_mut(b_done).push(Statement::Assign {
        place: Place::local(sh3),
        rvalue: Rvalue::BinaryOp { op: BinOp::Shl, lhs: Operand::copy_local(r3), rhs: Operand::Const(ConstValue::U32(24)) },
        span: s,
    });
    f_jpeg.block_mut(b_done).push(Statement::Assign {
        place: Place::local(acc),
        rvalue: Rvalue::BinaryOp { op: BinOp::BitOr, lhs: Operand::copy_local(r0), rhs: Operand::copy_local(sh1) },
        span: s,
    });
    f_jpeg.block_mut(b_done).push(Statement::Assign {
        place: Place::local(acc),
        rvalue: Rvalue::BinaryOp { op: BinOp::BitOr, lhs: Operand::copy_local(acc), rhs: Operand::copy_local(sh2) },
        span: s,
    });
    f_jpeg.block_mut(b_done).push(Statement::Assign {
        place: Place::local(acc),
        rvalue: Rvalue::BinaryOp { op: BinOp::BitOr, lhs: Operand::copy_local(acc), rhs: Operand::copy_local(sh3) },
        span: s,
    });
    f_jpeg.block_mut(b_done).push(Statement::Assign {
        place: Place::local(acc),
        rvalue: Rvalue::BinaryOp { op: BinOp::BitXor, lhs: Operand::copy_local(acc), rhs: Operand::copy_local(dc_u) },
        span: s,
    });
    f_jpeg.block_mut(b_done).set_term(Terminator::Return { value: Operand::copy_local(acc), span: s });
    m.add_function(f_jpeg);

    // Function 2: nested struct + narrow byte array inside struct array (`outers[i].bytes[k]`, `outers[i].inner.id`, `outers[i].tail`).
    let mut f_nest = Function::new("nested_checksum", Type::U64, s);
    f_nest.is_pub = true;
    let idx = f_nest.add_param("idx", Type::U32, false, s);
    let k = f_nest.add_param("k", Type::U32, false, s);
    let outers = f_nest.add_local("outers", Type::Array(Box::new(Type::Struct(outer)), 3), true, s);
    let z_jpeg = f_nest.add_local("z_jpeg", Type::Struct(jpeg), true, s);
    let z_bytes = f_nest.add_local("z_bytes", Type::Array(Box::new(Type::U32), 4), true, s);
    let z_outer = f_nest.add_local("z_outer", Type::Struct(outer), true, s);
    let i_loc = f_nest.add_local("i", Type::U32, true, s);
    let b_e = f_nest.add_block();
    f_nest.block_mut(b_e).push(Statement::Assign {
        place: Place::local(z_jpeg),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(jpeg),
            operands: vec![
                Operand::Const(ConstValue::U32(10)),
                Operand::Const(ConstValue::U32(20)),
                Operand::Const(ConstValue::U32(30)),
                Operand::Const(ConstValue::U32(40)),
                Operand::Const(ConstValue::U32(50)),
                Operand::Const(ConstValue::U32(60)),
                Operand::Const(ConstValue::I32(-777)),
            ],
        },
        span: s,
    });
    f_nest.block_mut(b_e).push(Statement::Assign {
        place: Place::local(z_bytes),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Array(Type::U32),
            operands: vec![
                Operand::Const(ConstValue::U32(11)),
                Operand::Const(ConstValue::U32(22)),
                Operand::Const(ConstValue::U32(33)),
                Operand::Const(ConstValue::U32(44)),
            ],
        },
        span: s,
    });
    f_nest.block_mut(b_e).push(Statement::Assign {
        place: Place::local(z_outer),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(outer),
            operands: vec![
                Operand::Const(ConstValue::U32(99)),
                Operand::copy_local(z_jpeg),
                Operand::copy_local(z_bytes),
                Operand::Const(ConstValue::I64(0x1122_3344_5566_7788)),
            ],
        },
        span: s,
    });
    f_nest.block_mut(b_e).push(Statement::Assign {
        place: Place::local(outers),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Array(Type::Struct(outer)),
            operands: vec![
                Operand::copy_local(z_outer),
                Operand::copy_local(z_outer),
                Operand::copy_local(z_outer),
            ],
        },
        span: s,
    });
    // Overwrite outers[1] and outers[2] as whole structs, then mutate distinct fields through nested projections.
    let o1 = f_nest.add_local("o1", Type::Struct(outer), true, s);
    let o2 = f_nest.add_local("o2", Type::Struct(outer), true, s);
    f_nest.block_mut(b_e).push(Statement::Assign {
        place: Place::local(o1),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(outer),
            operands: vec![
                Operand::Const(ConstValue::U32(150)),
                Operand::copy_local(z_jpeg),
                Operand::copy_local(z_bytes),
                Operand::Const(ConstValue::I64(0x2233_4455_6677_8899)),
            ],
        },
        span: s,
    });
    f_nest.block_mut(b_e).push(Statement::Assign {
        place: Place::local(i_loc),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(1))),
        span: s,
    });
    f_nest.block_mut(b_e).push(Statement::Assign {
        place: Place { local: outers, projections: vec![Projection::Index(i_loc)] },
        rvalue: Rvalue::Use(Operand::copy_local(o1)),
        span: s,
    });
    f_nest.block_mut(b_e).push(Statement::Assign {
        place: Place { local: outers, projections: vec![Projection::Index(i_loc), Projection::Field(0)] },
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(151))),
        span: s,
    });
    f_nest.block_mut(b_e).push(Statement::Assign {
        place: Place { local: outers, projections: vec![Projection::Index(i_loc), Projection::Field(1), Projection::Field(0)] },
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(71))),
        span: s,
    });
    f_nest.block_mut(b_e).push(Statement::Assign {
        place: Place { local: outers, projections: vec![Projection::Index(i_loc), Projection::Field(2), Projection::Index(k)] },
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(205))),
        span: s,
    });
    f_nest.block_mut(b_e).push(Statement::Assign {
        place: Place::local(o2),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Struct(outer),
            operands: vec![
                Operand::Const(ConstValue::U32(211)),
                Operand::copy_local(z_jpeg),
                Operand::copy_local(z_bytes),
                Operand::Const(ConstValue::I64(-0x1122_3344_5566_7789)),
            ],
        },
        span: s,
    });
    f_nest.block_mut(b_e).push(Statement::Assign {
        place: Place::local(i_loc),
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(2))),
        span: s,
    });
    f_nest.block_mut(b_e).push(Statement::Assign {
        place: Place { local: outers, projections: vec![Projection::Index(i_loc)] },
        rvalue: Rvalue::Use(Operand::copy_local(o2)),
        span: s,
    });
    f_nest.block_mut(b_e).push(Statement::Assign {
        place: Place { local: outers, projections: vec![Projection::Index(i_loc), Projection::Field(0)] },
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(212))),
        span: s,
    });
    f_nest.block_mut(b_e).push(Statement::Assign {
        place: Place { local: outers, projections: vec![Projection::Index(i_loc), Projection::Field(1), Projection::Field(0)] },
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(82))),
        span: s,
    });
    f_nest.block_mut(b_e).push(Statement::Assign {
        place: Place { local: outers, projections: vec![Projection::Index(i_loc), Projection::Field(2), Projection::Index(k)] },
        rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(247))),
        span: s,
    });
    let tag_r = f_nest.add_local("tag_r", Type::U32, true, s);
    let id_r = f_nest.add_local("id_r", Type::U32, true, s);
    let byte_r = f_nest.add_local("byte_r", Type::U32, true, s);
    let tail_r = f_nest.add_local("tail_r", Type::I64, true, s);
    f_nest.block_mut(b_e).push(Statement::Assign {
        place: Place::local(tag_r),
        rvalue: Rvalue::Use(Operand::Copy(Place {
            local: outers,
            projections: vec![Projection::Index(idx), Projection::Field(0)],
        })),
        span: s,
    });
    f_nest.block_mut(b_e).push(Statement::Assign {
        place: Place::local(id_r),
        rvalue: Rvalue::Use(Operand::Copy(Place {
            local: outers,
            projections: vec![Projection::Index(idx), Projection::Field(1), Projection::Field(0)],
        })),
        span: s,
    });
    f_nest.block_mut(b_e).push(Statement::Assign {
        place: Place::local(byte_r),
        rvalue: Rvalue::Use(Operand::Copy(Place {
            local: outers,
            projections: vec![Projection::Index(idx), Projection::Field(2), Projection::Index(k)],
        })),
        span: s,
    });
    f_nest.block_mut(b_e).push(Statement::Assign {
        place: Place::local(tail_r),
        rvalue: Rvalue::Use(Operand::Copy(Place {
            local: outers,
            projections: vec![Projection::Index(idx), Projection::Field(3)],
        })),
        span: s,
    });
    let t64 = f_nest.add_local("t64", Type::U64, true, s);
    let i64v = f_nest.add_local("i64v", Type::U64, true, s);
    let b64 = f_nest.add_local("b64", Type::U64, true, s);
    let tail64 = f_nest.add_local("tail64", Type::U64, true, s);
    let s1 = f_nest.add_local("s1", Type::U64, true, s);
    let s2 = f_nest.add_local("s2", Type::U64, true, s);
    let out = f_nest.add_local("out", Type::U64, true, s);
    for (dst, src, kind) in [
        (t64, tag_r, CastKind::U32ToU64),
        (i64v, id_r, CastKind::U32ToU64),
        (b64, byte_r, CastKind::U32ToU64),
        (tail64, tail_r, CastKind::I64ToU64Wrap),
    ] {
        f_nest.block_mut(b_e).push(Statement::Assign {
            place: Place::local(dst),
            rvalue: Rvalue::Cast { kind, operand: Operand::copy_local(src) },
            span: s,
        });
    }
    f_nest.block_mut(b_e).push(Statement::Assign {
        place: Place::local(s1),
        rvalue: Rvalue::BinaryOp { op: BinOp::Shl, lhs: Operand::copy_local(i64v), rhs: Operand::Const(ConstValue::U32(8)) },
        span: s,
    });
    f_nest.block_mut(b_e).push(Statement::Assign {
        place: Place::local(s2),
        rvalue: Rvalue::BinaryOp { op: BinOp::Shl, lhs: Operand::copy_local(b64), rhs: Operand::Const(ConstValue::U32(16)) },
        span: s,
    });
    f_nest.block_mut(b_e).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::BinaryOp { op: BinOp::BitOr, lhs: Operand::copy_local(t64), rhs: Operand::copy_local(s1) },
        span: s,
    });
    f_nest.block_mut(b_e).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::BinaryOp { op: BinOp::BitOr, lhs: Operand::copy_local(out), rhs: Operand::copy_local(s2) },
        span: s,
    });
    f_nest.block_mut(b_e).push(Statement::Assign {
        place: Place::local(out),
        rvalue: Rvalue::BinaryOp { op: BinOp::BitXor, lhs: Operand::copy_local(out), rhs: Operand::copy_local(tail64) },
        span: s,
    });
    f_nest.block_mut(b_e).set_term(Terminator::Return { value: Operand::copy_local(out), span: s });
    m.add_function(f_nest);

    // Function 3: heavy-padding struct array `{ a: u8, b: i64, c: u8 }` read/write.
    let mut f_pad = Function::new("pad_checksum", Type::U64, s);
    f_pad.is_pub = true;
    let idx_p = f_pad.add_param("idx", Type::U32, false, s);
    let arr_p = f_pad.add_local("arr", Type::Array(Box::new(Type::Struct(pad)), 4), true, s);
    let p0 = f_pad.add_local("p0", Type::Struct(pad), true, s);
    let p1 = f_pad.add_local("p1", Type::Struct(pad), true, s);
    let p2 = f_pad.add_local("p2", Type::Struct(pad), true, s);
    let p3 = f_pad.add_local("p3", Type::Struct(pad), true, s);
    let bp = f_pad.add_block();
    for (loc, a, b, c) in [
        (p0, 1u32, 0x0102_0304_0506_0708i64, 11u32),
        (p1, 2, -0x0102_0304_0506_0709, 22),
        (p2, 3, 0x1112_1314_1516_1718, 33),
        (p3, 4, 0x2122_2324_2526_2728, 44),
    ] {
        f_pad.block_mut(bp).push(Statement::Assign {
            place: Place::local(loc),
            rvalue: Rvalue::Aggregate {
                kind: AggregateKind::Struct(pad),
                operands: vec![
                    Operand::Const(ConstValue::U32(a)),
                    Operand::Const(ConstValue::I64(b)),
                    Operand::Const(ConstValue::U32(c)),
                ],
            },
            span: s,
        });
    }
    f_pad.block_mut(bp).push(Statement::Assign {
        place: Place::local(arr_p),
        rvalue: Rvalue::Aggregate {
            kind: AggregateKind::Array(Type::Struct(pad)),
            operands: vec![
                Operand::copy_local(p0),
                Operand::copy_local(p1),
                Operand::copy_local(p2),
                Operand::copy_local(p3),
            ],
        },
        span: s,
    });
    let pa = f_pad.add_local("pa", Type::U32, true, s);
    let pb = f_pad.add_local("pb", Type::I64, true, s);
    let pc = f_pad.add_local("pc", Type::U32, true, s);
    f_pad.block_mut(bp).push(Statement::Assign {
        place: Place::local(pa),
        rvalue: Rvalue::Use(Operand::Copy(Place { local: arr_p, projections: vec![Projection::Index(idx_p), Projection::Field(0)] })),
        span: s,
    });
    f_pad.block_mut(bp).push(Statement::Assign {
        place: Place::local(pb),
        rvalue: Rvalue::Use(Operand::Copy(Place { local: arr_p, projections: vec![Projection::Index(idx_p), Projection::Field(1)] })),
        span: s,
    });
    f_pad.block_mut(bp).push(Statement::Assign {
        place: Place::local(pc),
        rvalue: Rvalue::Use(Operand::Copy(Place { local: arr_p, projections: vec![Projection::Index(idx_p), Projection::Field(2)] })),
        span: s,
    });
    let pa64 = f_pad.add_local("pa64", Type::U64, true, s);
    let pb64 = f_pad.add_local("pb64", Type::U64, true, s);
    let pc64 = f_pad.add_local("pc64", Type::U64, true, s);
    let pcsh = f_pad.add_local("pcsh", Type::U64, true, s);
    let pout = f_pad.add_local("pout", Type::U64, true, s);
    f_pad.block_mut(bp).push(Statement::Assign {
        place: Place::local(pa64),
        rvalue: Rvalue::Cast { kind: CastKind::U32ToU64, operand: Operand::copy_local(pa) },
        span: s,
    });
    f_pad.block_mut(bp).push(Statement::Assign {
        place: Place::local(pb64),
        rvalue: Rvalue::Cast { kind: CastKind::I64ToU64Wrap, operand: Operand::copy_local(pb) },
        span: s,
    });
    f_pad.block_mut(bp).push(Statement::Assign {
        place: Place::local(pc64),
        rvalue: Rvalue::Cast { kind: CastKind::U32ToU64, operand: Operand::copy_local(pc) },
        span: s,
    });
    f_pad.block_mut(bp).push(Statement::Assign {
        place: Place::local(pcsh),
        rvalue: Rvalue::BinaryOp { op: BinOp::Shl, lhs: Operand::copy_local(pc64), rhs: Operand::Const(ConstValue::U32(8)) },
        span: s,
    });
    f_pad.block_mut(bp).push(Statement::Assign {
        place: Place::local(pout),
        rvalue: Rvalue::BinaryOp { op: BinOp::BitOr, lhs: Operand::copy_local(pa64), rhs: Operand::copy_local(pcsh) },
        span: s,
    });
    f_pad.block_mut(bp).push(Statement::Assign {
        place: Place::local(pout),
        rvalue: Rvalue::BinaryOp { op: BinOp::BitXor, lhs: Operand::copy_local(pout), rhs: Operand::copy_local(pb64) },
        span: s,
    });
    f_pad.block_mut(bp).set_term(Terminator::Return { value: Operand::copy_local(pout), span: s });
    m.add_function(f_pad);

    m
}

#[test]
fn differential_mixed_field_struct_arrays() {
    let m = build_struct_array_mir_module();
    let mut vm = Vm::new(&m);

    let vm_jpeg = match vm.call_by_name("jpeg_ids", vec![Value::U32(4)]).unwrap() {
        Value::U32(v) => v,
        other => panic!("unexpected vm jpeg_ids: {other:?}"),
    };
    let mut vm_nested = Vec::new();
    for idx in 0..3u32 {
        for k in 0..4u32 {
            let v = match vm.call_by_name("nested_checksum", vec![Value::U32(idx), Value::U32(k)]).unwrap() {
                Value::U64(v) => v,
                other => panic!("unexpected vm nested_checksum: {other:?}"),
            };
            vm_nested.push((idx, k, v));
        }
    }
    let mut vm_pad = Vec::new();
    for idx in 0..4u32 {
        let v = match vm.call_by_name("pad_checksum", vec![Value::U32(idx)]).unwrap() {
            Value::U64(v) => v,
            other => panic!("unexpected vm pad_checksum: {other:?}"),
        };
        vm_pad.push((idx, v));
    }

    let mut expected_lines = vec![format!("jpeg={vm_jpeg}")];
    for (idx, k, v) in &vm_nested {
        expected_lines.push(format!("nest_{idx}_{k}={v}"));
    }
    for (idx, v) in &vm_pad {
        expected_lines.push(format!("pad_{idx}={v}"));
    }
    let expected = expected_lines.join("\n");

    let harness = r#"
#include <stdio.h>
#include <stdint.h>
extern uint32_t jpeg_ids(uint32_t n);
extern uint64_t nested_checksum(uint32_t idx, uint32_t k);
extern uint64_t pad_checksum(uint32_t idx);
int main(void) {
  printf("jpeg=%u\n", jpeg_ids(4u));
  for (uint32_t idx = 0; idx < 3; idx++) {
    for (uint32_t k = 0; k < 4; k++) {
      printf("nest_%u_%u=%llu\n", idx, k, (unsigned long long)nested_checksum(idx, k));
    }
  }
  for (uint32_t idx = 0; idx < 4; idx++) {
    printf("pad_%u=%llu\n", idx, (unsigned long long)pad_checksum(idx));
  }
  return 0;
}
"#;

    for (tag, opt) in [("o0", OptLevel::O0), ("o3", OptLevel::O3)] {
        let opts = CodegenOptions {
            target: Target::Native,
            opt_level: opt,
            trap_mode: TrapMode::TrapCode,
            tree_shake: true,
            ..Default::default()
        };
        let emitted = emit_module(&m, &opts).expect("emit native IR");
        let exe = temp_out(&format!("struct_array_{tag}"));
        compile_native(&emitted.llvm_ir, &exe, &opts, Some(harness)).expect("compile native");
        let out = Command::new(&exe).output().expect("run native");
        let _ = fs::remove_file(&exe);
        assert!(out.status.success(), "native {tag} failed: {:?}", out);
        let actual = String::from_utf8_lossy(&out.stdout).trim().to_string();
        assert_eq!(actual, expected, "LLVM native {tag} mismatch vs VM");
    }

    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::Oz,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        wasm_exports: vec!["jpeg_ids".into(), "nested_checksum".into(), "pad_checksum".into()],
        ..Default::default()
    };
    let w_em = emit_module(&m, &w_opts).expect("emit wasm IR");
    let w_path = temp_out("struct_array.wasm");
    compile_wasm(&w_em.llvm_ir, &w_path, &w_opts).expect("compile wasm");
    assert_eq!(
        run_wasm_export(&w_path, "jpeg_ids", &["4"], true).unwrap(),
        (vm_jpeg as i32).to_string(),
        "wasm jpeg_ids mismatch"
    );
    for (idx, k, v) in vm_nested {
        let got: u64 = run_wasm_export(&w_path, "nested_checksum", &[&idx.to_string(), &k.to_string()], true)
            .unwrap()
            .parse::<i64>()
            .unwrap() as u64;
        assert_eq!(got, v, "wasm nested_checksum({idx}, {k}) mismatch");
    }
    for (idx, v) in vm_pad {
        let got: u64 = run_wasm_export(&w_path, "pad_checksum", &[&idx.to_string()], true)
            .unwrap()
            .parse::<i64>()
            .unwrap() as u64;
        assert_eq!(got, v, "wasm pad_checksum({idx}) mismatch");
    }
    let _ = fs::remove_file(&w_path);
}
