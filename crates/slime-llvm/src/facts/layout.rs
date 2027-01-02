use super::super::*;

pub(crate) fn math_symbol(target: Target, name: &str, single: bool) -> String {
    let suffix = if single { "f" } else { "" };
    if name == "round" {
        let prefix = if target == Target::Wasm32 { "__slime_" } else { "" };
        return format!("{prefix}{name}{suffix}");
    }
    format!("__slime_cr_{name}{suffix}")
}

pub(crate) fn field_narrow_shape(
    m: &Module,
    id: slime_mir::StructId,
    i: usize,
    target: Target,
) -> Option<NarrowShape> {
    if target == Target::Native { m.field_narrow_shape(id, i) } else { None }
}

pub(crate) fn shaped_storage_type(
    m: &Module,
    ty: &Type,
    shape: Option<&NarrowShape>,
) -> String {
    match (shape, ty) {
        (Some(NarrowShape::Bits(bits)), Type::Array(elem, n)) if elem.is_int_or_int_array() => {
            format!("[{n} x {}]", shaped_storage_type(m, elem, shape))
        }
        (Some(NarrowShape::Array(inner)), Type::Array(elem, n)) => {
            format!("[{n} x {}]", shaped_storage_type(m, elem, Some(inner)))
        }
        (Some(NarrowShape::Tuple(fields)), Type::Tuple(elems)) => {
            if elems.is_empty() {
                "{}".into()
            } else {
                let parts: Vec<String> = elems
                    .iter()
                    .enumerate()
                    .map(|(i, e)| shaped_storage_type(m, e, fields.get(i).and_then(Option::as_ref)))
                    .collect();
                format!("{{ {} }}", parts.join(", "))
            }
        }
        (Some(NarrowShape::Bits(bits)), ty) if ty.is_int() => format!("i{bits}"),
        _ => llvm_type(m, ty),
    }
}

pub fn storage_layout(m: &Module, ty: &Type, target: Target, width: Option<u32>) -> (u32, u32) {
    shaped_storage_layout(m, ty, target, width.map(NarrowShape::Bits).as_ref())
}

pub(crate) fn shaped_storage_layout(
    m: &Module,
    ty: &Type,
    target: Target,
    shape: Option<&NarrowShape>,
) -> (u32, u32) {
    match (shape, ty) {
        (Some(NarrowShape::Bits(bits)), Type::Array(elem, n)) if elem.is_int_or_int_array() => {
            let (es, ea) = shaped_storage_layout(m, elem, target, shape);
            (align_up(es, ea).saturating_mul(*n), ea)
        }
        (Some(NarrowShape::Array(inner)), Type::Array(elem, n)) => {
            let (es, ea) = shaped_storage_layout(m, elem, target, Some(inner));
            (align_up(es, ea).saturating_mul(*n), ea)
        }
        (Some(NarrowShape::Tuple(fields)), Type::Tuple(elems)) => {
            let mut off = 0u32;
            let mut max_a = 1u32;
            for (i, e) in elems.iter().enumerate() {
                let (s, a) =
                    shaped_storage_layout(m, e, target, fields.get(i).and_then(Option::as_ref));
                off = align_up(off, a).saturating_add(s);
                max_a = max_a.max(a);
            }
            (align_up(off, max_a), max_a)
        }
        (Some(NarrowShape::Bits(bits)), ty) if ty.is_int() => (bits / 8, bits / 8),
        _ => llvm_type_size_align(m, ty, target),
    }
}

// The descriptor is passed by value in C even for a writeable view. Only
// its pointee is mutable. Slime code still borrows the descriptor internally.
pub(crate) fn native_slice_ref(ty: &Type, target: Target) -> bool {
    target == Target::Native && matches!(ty, Type::Ref { inner, .. } if inner.is_slice())
}

pub fn llvm_type_size_align(m: &Module, ty: &Type, target: Target) -> (u32, u32) {
    match ty {
        Type::Unit => (0, 1),
        Type::Bool => (1, 1),
        Type::I32 | Type::U32 | Type::F32 => (4, 4),
        Type::I64 | Type::U64 | Type::F64 => (8, 8),
        Type::Vec2 => (8, 4),
        Type::Vec3 => (12, 4),
        Type::Vec4 => (16, 4),
        Type::Mat4 => (64, 4),
        Type::Handle(_) => (12, 4),
        Type::Ref { .. } | Type::Func(_) => match target {
            Target::Native => (8, 8),
            Target::Wasm32 => (4, 4),
        },
        Type::Slice { .. } => match target {
            Target::Native if m.adapted_slice(ty) => (56, 8),
            Target::Native => (16, 8), // %slime.Slice = { ptr, i64 }
            Target::Wasm32 => (8, 4),  // %slime.Slice = { ptr, i32 }
        },
        Type::Table(_) => {
            let rule = match target {
                Target::Native => slime_mir::LayoutRule::Abi,
                Target::Wasm32 => slime_mir::LayoutRule::Wasm32Abi,
            };
            slime_mir::type_size_align(m, ty, rule).expect("verified collection layout")
        }
        Type::Columns(_) => match target {
            Target::Native => (16, 8),
            Target::Wasm32 => (12, 4),
        },
        Type::ColumnsView { fields, .. } => match target {
            Target::Native => (align_up((fields.len() as u32) * 8 + 4, 8), 8),
            Target::Wasm32 => ((fields.len() as u32) * 4 + 4, 4),
        },
        Type::Array(elem, len) => {
            let (es, ea) = llvm_type_size_align(m, elem, target);
            let stride = align_up(es, ea);
            (stride.saturating_mul(*len), ea)
        }
        Type::Tuple(elems) => {
            let mut off = 0u32;
            let mut max_a = 1u32;
            for e in elems {
                let (s, a) = llvm_type_size_align(m, e, target);
                off = align_up(off, a);
                off = off.saturating_add(s);
                max_a = max_a.max(a);
            }
            (align_up(off, max_a), max_a)
        }
        Type::Struct(sid) => {
            let Some(def) = m.structs.get(sid.index()) else {
                return (8, 8);
            };
            let mut off = 0u32;
            let mut max_a = 1u32;
            for (i, f) in def.fields.iter().enumerate() {
                let (s, a) = shaped_storage_layout(m, &f.ty, target, field_narrow_shape(m, *sid, i, target).as_ref());
                off = align_up(off, a);
                off = off.saturating_add(s);
                max_a = max_a.max(a);
            }
            (align_up(off, max_a), max_a)
        }
        Type::Enum(eid) => {
            let max_bytes = enum_max_payload_bytes(m, eid.0, target);
            if max_bytes == 0 {
                (4, 4)
            } else {
                let words = max_bytes.div_ceil(8);
                (8u32.saturating_add(words.saturating_mul(8)), 8)
            }
        }
    }
}

pub(crate) fn sroa_enum_words(m: &Module, enum_id: u32, target: Target) -> Option<u32> {
    let max_bytes = enum_max_payload_bytes(m, enum_id, target);
    if max_bytes == 0 {
        Some(0)
    } else if max_bytes <= 8 {
        Some(1)
    } else if max_bytes <= 16 {
        Some(2)
    } else {
        None
    }
}

pub(crate) fn sroa_enum_ret_ty(words: u32) -> &'static str {
    match words {
        0 => "i32",
        1 => "{ i32, i64 }",
        2 => "{ i32, i64, i64 }",
        _ => unreachable!("sroa_enum_words only produces 0..=2"),
    }
}


pub(crate) fn enum_max_payload_bytes(m: &Module, enum_id: u32, target: Target) -> u32 {
    let e = &m.enums[enum_id as usize];
    let mut max_bytes = 0u32;
    for v in &e.variants {
        let mut off = 0u32;
        for p in &v.payload {
            let (sz, al) = llvm_type_size_align(m, p, target);
            off = align_up(off, al);
            off = off.saturating_add(sz);
        }
        max_bytes = max_bytes.max(off);
    }
    max_bytes
}

pub(crate) fn llvm_type(_m: &Module, ty: &Type) -> String {
    match ty {
        Type::Unit => "{}".into(),
        Type::Bool => "i1".into(),
        Type::I32 | Type::U32 => "i32".into(),
        Type::I64 | Type::U64 => "i64".into(),
        Type::F32 => "float".into(),
        Type::F64 => "double".into(),
        Type::Vec2 => "[2 x float]".into(),
        Type::Vec3 => "[3 x float]".into(),
        Type::Vec4 => "[4 x float]".into(),
        Type::Mat4 => "[16 x float]".into(),
        Type::Struct(sid) => format!("%struct.S{}", sid.0),
        Type::Enum(eid) => format!("%enum.E{}", eid.0),
        Type::Tuple(elems) => {
            if elems.is_empty() {
                "{}".into()
            } else {
                let parts: Vec<String> = elems.iter().map(|e| llvm_type(_m, e)).collect();
                format!("{{ {} }}", parts.join(", "))
            }
        }
        Type::Array(elem, len) => format!("[{} x {}]", len, llvm_type(_m, elem)),
        Type::Table(id) if _m.table_types[id.index()].buffer.is_some() => "%slime.Buffer".into(),
        Type::Table(_) => "%slime.Table".into(),
        Type::Columns(_) => "%slime.Columns".into(),
        Type::ColumnsView { fields, .. } => {
            let mut parts: Vec<&str> = vec!["ptr"; fields.len()];
            parts.push("i32");
            format!("{{ {} }}", parts.join(", "))
        }
        Type::Handle(_) => "%slime.Handle".into(),
        Type::Ref { .. } | Type::Func(_) => "ptr".into(),
        Type::Slice { .. } => view::header(_m,ty).into(),
    }
}

/// Keep small wasm records register-friendly, but pass larger by-value
/// arguments indirectly. Flattening a parser state into one parameter per
/// field can exceed the WebAssembly engine's function signature limit.
pub fn uses_byval(m: &Module, ty: &Type, target: Target) -> bool {
    let limit = match target {
        Target::Native => 16,
        Target::Wasm32 => slime_mir::WASM_DIRECT_AGGREGATE_BYTES,
    };
    let aggregate = matches!(ty, Type::Struct(_) | Type::Tuple(_) | Type::Array(_, _))
        || (target == Target::Wasm32 && matches!(ty, Type::Enum(_)));
    aggregate && llvm_type_size_align(m, ty, target).0 > limit
}

/// Returns `true` when `ty` occupies zero bytes (e.g. `Unit`, empty struct/tuple, `[Unit; N]`).
pub(crate) fn is_zst(m: &Module, ty: &Type, target: Target) -> bool {
    llvm_type_size_align(m, ty, target).0 == 0
}

/// Large aggregates copy through memory intrinsics instead of by-value SSA
/// `load`/`store` so LLVM avoids expanding hundreds or thousands of fields.
pub(crate) fn is_large_copy_type(m: &Module, ty: &Type, target: Target) -> bool {
    matches!(ty, Type::Struct(_) | Type::Tuple(_) | Type::Array(_, _) | Type::Enum(_))
        && llvm_type_size_align(m, ty, target).0 > 64
}

pub(crate) fn fmt_f32(v: f32) -> String {
    let f = v as f64;
    format!("0x{:016X}", f.to_bits())
}

pub(crate) fn fmt_f64(v: f64) -> String {
    format!("0x{:016X}", v.to_bits())
}

pub(crate) fn llvm_const(c: &ConstValue) -> String {
    match c {
        ConstValue::Unit => "zeroinitializer".into(),
        ConstValue::Bool(b) => if *b { "true" } else { "false" }.into(),
        ConstValue::I32(x) => x.to_string(),
        ConstValue::I64(x) => x.to_string(),
        ConstValue::U32(x) => (*x as i32).to_string(),
        ConstValue::U64(x) => (*x as i64).to_string(),
        ConstValue::F32(x) => fmt_f32(*x),
        ConstValue::F64(x) => fmt_f64(*x),
        ConstValue::Vec2(v) => format!("[float {}, float {}]", fmt_f32(v[0]), fmt_f32(v[1])),
        ConstValue::Vec3(v) => format!(
            "[float {}, float {}, float {}]",
            fmt_f32(v[0]),
            fmt_f32(v[1]),
            fmt_f32(v[2])
        ),
        ConstValue::Vec4(v) => format!(
            "[float {}, float {}, float {}, float {}]",
            fmt_f32(v[0]),
            fmt_f32(v[1]),
            fmt_f32(v[2]),
            fmt_f32(v[3])
        ),
        ConstValue::Mat4(mat) => {
            let parts: Vec<String> = mat.iter().map(|x| format!("float {}", fmt_f32(*x))).collect();
            format!("[{}]", parts.join(", "))
        }
    }
}

// Subviews and reborrows preserve the stride and tuple shape of their originating storage.
pub(crate) fn view_shapes(f: &Function, target: Target) -> Vec<Option<NarrowShape>> {
    let mut shapes: Vec<Option<NarrowShape>> = if target == Target::Native {
        f.locals.iter().map(|l| f.local_narrow_shape(l.id)).collect()
    } else {
        vec![None; f.locals.len()]
    };
    if target != Target::Native {
        return shapes;
    }
    loop {
        let mut changed = false;
        for stmt in f.blocks.iter().flat_map(|b| &b.stmts) {
            let Statement::Assign { place, rvalue, .. } = stmt else { continue };
            let dst = place.local.index();
            if dst < f.param_count
                || !place.is_plain_local()
                || shapes[dst].is_some()
                || !(f.locals[dst].ty.is_scoped_borrow()
                    || matches!(f.locals[dst].ty, Type::Array(..) | Type::Tuple(_)))
            {
                continue;
            }
            let src = match rvalue {
                Rvalue::StaticBytes(_) => {
                    shapes[dst] = Some(NarrowShape::Bits(8));
                    changed = true;
                    continue;
                }
                Rvalue::Use(Operand::Copy(p) | Operand::Move(p))
                | Rvalue::Borrow { place: p, .. }
                | Rvalue::BufferView { table: p, .. }
                | Rvalue::FreezeBuffer { table: p }
                | Rvalue::Subslice { place: p, .. }
                    if p.is_plain_local() =>
                {
                    p.local.index()
                }
                _ => continue,
            };
            shapes[dst] = shapes[src].clone();
            changed |= shapes[dst].is_some();
        }
        if !changed {
            return shapes;
        }
    }
}
