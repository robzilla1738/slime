use std::collections::{HashMap, HashSet, VecDeque};

use crate::ir::{
    AggregateKind, BinOp, CastKind, Function, Module, Operand, Place, Projection, Rvalue,
    Statement, Terminator, UnOp,
};
use crate::span::MirDiagnostic;
use crate::types::{FuncId, FuncSig, StructId, Type};

/// Verifies structural integrity, CFG validity, capability propagation,
/// `@copy`/`@world` invariants, non-escaping borrows, and exact typing of every
/// instruction and terminator in `module`.
pub fn verify_module(module: &Module) -> Result<(), Vec<MirDiagnostic>> {
    verify_module_reusing(module, &[])
}

/// Verify module contracts and bodies not already verified in the previous
/// revision. Callers must establish stable types, signatures, function IDs,
/// and byte-identical relocated bodies before marking a function reusable.
pub fn verify_module_reusing(
    module: &Module,
    reused: &[FuncId],
) -> Result<(), Vec<MirDiagnostic>> {
    let mut already_verified = vec![false; module.functions.len()];
    for id in reused {
        if let Some(slot) = already_verified.get_mut(id.index()) {
            *slot = true;
        }
    }
    let mut diags = Vec::new();

    // 1. Validate struct @copy, @linear, and @world invariants.
    for s in &module.structs {
        if s.is_copy && module.linear_structs.contains(&s.id) {
            diags.push(MirDiagnostic::error(
                "E_LINEAR_COPY",
                format!("struct `{}` cannot be both `@copy` and `@linear`", s.name),
                s.span,
            ));
        }
        if s.is_copy {
            for f in &s.fields {
                if !module.is_type_copy(&f.ty) {
                    diags.push(MirDiagnostic::error(
                        "E_COPY_INVALID",
                        format!(
                            "struct `{}` is marked `@copy`, but field `{}` has non-copy type {:?}",
                            s.name, f.name, f.ty
                        ),
                        f.span,
                    ));
                }
            }
        }
        if s.is_world {
            verify_world_type(module, &Type::Struct(s.id), &s.name, s.span, &mut diags, &mut HashSet::new());
        }
        let is_view_struct = module.view_structs.contains(&s.id);
        let is_owned_struct = module.owned_structs.contains(&s.id);
        for f in &s.fields {
            if is_owned_struct {
                if contains_mut_borrow(module, &f.ty) {
                    diags.push(MirDiagnostic::error(
                        "E_BORROW_ESCAPE",
                        format!(
                            "Owned struct `{}` field `{}` cannot contain mutable borrow {:?}",
                            s.name, f.name, f.ty
                        ),
                        f.span,
                    ));
                }
            } else if is_view_struct {
                let allowed_par_slice = matches!(&f.ty, Type::Slice { mutable: true, elem } if !contains_borrow(module, elem))
                    && is_par_disjoint_env(module, s.id);
                let allowed_closure_ref = matches!(&f.ty, Type::Ref { inner, .. } if !contains_borrow(module, inner))
                    && is_borrowed_closure_env(module, s.id);
                if contains_mut_borrow(module, &f.ty) && !allowed_par_slice && !allowed_closure_ref {
                    diags.push(MirDiagnostic::error(
                        "E_BORROW_ESCAPE",
                        format!(
                            "view struct `{}` field `{}` cannot contain mutable borrow {:?}",
                            s.name, f.name, f.ty
                        ),
                        f.span,
                    ));
                }
            } else if contains_borrow(module, &f.ty) {
                diags.push(MirDiagnostic::error(
                    "E_BORROW_ESCAPE",
                    format!(
                        "struct `{}` field `{}` cannot store non-escaping borrow type {:?}",
                        s.name, f.name, f.ty
                    ),
                    f.span,
                ));
            }
        }
    }

    // 2. Validate enum @copy/@linear invariants and disallow escaping borrows in payloads.
    for e in &module.enums {
        if e.is_copy && module.linear_enums.contains(&e.id) {
            diags.push(MirDiagnostic::error(
                "E_LINEAR_COPY",
                format!("enum `{}` cannot be both `@copy` and `@linear`", e.name),
                e.span,
            ));
        }
        if e.is_copy {
            for v in &e.variants {
                for p in &v.payload {
                    if !module.is_type_copy(p) {
                        diags.push(MirDiagnostic::error(
                            "E_COPY_INVALID",
                            format!(
                                "enum `{}` is marked `@copy`, but variant `{}` has non-copy payload {:?}",
                                e.name, v.name, p
                            ),
                            v.span,
                        ));
                    }
                }
            }
        }
        if !is_synth_option_or_result_enum(e) {
            for v in &e.variants {
                for p in &v.payload {
                    let checked_slice = e.is_copy && module.view_enums.contains(&e.id)
                        && matches!(p, Type::Slice { mutable: false, .. });
                    if p.is_scoped_borrow() && !checked_slice {
                        diags.push(MirDiagnostic::error(
                            "E_BORROW_ESCAPE",
                            format!(
                                "enum `{}` variant `{}` cannot store non-escaping borrow type {:?}",
                                e.name, v.name, p
                            ),
                            v.span,
                        ));
                    }
                }
            }
        }
    }

    // 3. Validate tables point to valid elem types.
    for t in &module.tables {
        if module.table_types.get(t.elem_type.index()).is_none() {
            diags.push(MirDiagnostic::error(
                "E_BAD_TABLE_TYPE",
                format!(
                    "table `{}` references unknown element type {:?}",
                    t.name, t.elem_type
                ),
                crate::span::Span::synthetic(),
            ));
        }
    }

    for tt in &module.table_types {
        if crate::layout::type_size_align(module, &tt.elem_ty, crate::types::LayoutRule::Abi)
            .is_none()
        {
            diags.push(MirDiagnostic::error(
                "E_BUFFER_LAYOUT",
                format!("infinite or invalid storage layout for {:?}", tt.elem_ty),
                crate::span::Span::synthetic(),
            ));
        }
        if let Some(layout) = &tt.buffer {
            let valid_width = match layout.narrow_bits {
                None => true,
                Some(8 | 16) => matches!(tt.elem_ty, Type::I32 | Type::U32),
                _ => false,
            };
            if !valid_width || tt.elem_ty == Type::Unit {
                diags.push(MirDiagnostic::error("E_BUFFER_LAYOUT",
                    format!("invalid contiguous storage for {:?}", tt.elem_ty),
                    crate::span::Span::synthetic()));
            }
        }
        if contains_borrow(module, &tt.elem_ty)
            && !(tt.buffer.is_some() && !contains_mut_borrow(module, &tt.elem_ty))
        {
            diags.push(MirDiagnostic::error(
                "E_BORROW_ESCAPE",
                format!(
                    "table element type `{}` cannot contain non-escaping borrow {:?}",
                    tt.name, tt.elem_ty
                ),
                crate::span::Span::synthetic(),
            ));
        }
    }

    // 4. Validate globals.
    for g in &module.globals {
        if contains_borrow(module, &g.ty) {
            diags.push(MirDiagnostic::error(
                "E_BORROW_ESCAPE",
                format!("global `{}` cannot have scoped borrow type {:?}", g.name, g.ty),
                g.span,
            ));
        }
        if g.init.ty() != g.ty {
            diags.push(MirDiagnostic::error(
                "E_TYPE_MISMATCH",
                format!(
                    "global `{}` declared as {:?}, but initializer has type {:?}",
                    g.name,
                    g.ty,
                    g.init.ty()
                ),
                g.span,
            ));
        }
    }

    // 5. Validate entry points.
    for &ep in &module.entry_points {
        if module.functions.get(ep.index()).is_none() {
            diags.push(MirDiagnostic::error(
                "E_BAD_ENTRY",
                format!("entry point {:?} does not exist", ep),
                crate::span::Span::synthetic(),
            ));
        }
    }

    if let Some(wid) = module.world_type {
        if module.structs.get(wid.index()).is_none() {
            diags.push(MirDiagnostic::error(
                "E_BAD_WORLD",
                format!("module world_type {:?} does not exist", wid),
                crate::span::Span::synthetic(),
            ));
        }
    }

    // 5b. Validate T10 Shared<T>, fat-pointer structs, vtables, and T13b extern "c" declarations.
    for (&sid, inner_ty) in &module.shared_structs {
        match module.structs.get(sid.index()) {
            Some(s) if s.fields.len() == 1 && s.fields[0].ty == Type::U64 && !s.is_copy => {}
            _ => diags.push(MirDiagnostic::error(
                "E_BAD_SHARED",
                format!("Shared<T> struct {:?} (inner {:?}) must be non-copy with single `u64` carrier field", sid, inner_ty),
                crate::span::Span::synthetic(),
            )),
        }
    }
    for (&sid, inner_ty) in &module.once_lock_structs {
        match module.structs.get(sid.index()) {
            Some(s) if s.fields.len() == 1 && s.fields[0].ty == Type::U64 && !s.is_copy => {}
            _ => diags.push(MirDiagnostic::error(
                "E_BAD_INTRINSIC",
                format!("OnceLock<T> struct {:?} (inner {:?}) must be non-copy with single `u64` carrier field", sid, inner_ty),
                crate::span::Span::synthetic(),
            )),
        }
    }
    for &sid in module.fat_ptr_structs.keys() {
        match module.structs.get(sid.index()) {
            Some(s)
                if s.fields.len() == 2
                    && s.fields[0].ty == Type::U64
                    && s.fields[1].ty == Type::U64 => {}
            _ => diags.push(MirDiagnostic::error(
                "E_BAD_FAT_PTR",
                format!("fat-pointer struct {:?} must have exactly two `u64` fields `(data, vtable)`", sid),
                crate::span::Span::synthetic(),
            )),
        }
    }
    for (vidx, vt) in module.vtables.iter().enumerate() {
        if vt.id.index() != vidx {
            diags.push(MirDiagnostic::error(
                "E_BAD_VTABLE",
                format!("vtable {:?} at index {vidx} has mismatched id", vt.id),
                crate::span::Span::synthetic(),
            ));
        }
        if let Some(df) = vt.drop_fn {
            if module.functions.get(df.index()).is_none() {
                diags.push(MirDiagnostic::error(
                    "E_BAD_VTABLE",
                    format!("vtable {:?} drop_fn {:?} does not exist", vt.id, df),
                    crate::span::Span::synthetic(),
                ));
            }
        }
        for &mf in &vt.methods {
            if module.functions.get(mf.index()).is_none() {
                diags.push(MirDiagnostic::error(
                    "E_BAD_VTABLE",
                    format!("vtable {:?} method {:?} does not exist", vt.id, mf),
                    crate::span::Span::synthetic(),
                ));
            }
        }
    }
    for (eidx, ext) in module.extern_fns.iter().enumerate() {
        if ext.id.index() != eidx || ext.symbol.is_empty() || ext.param_is_mut_ptr.len() != ext.params.len() {
            diags.push(MirDiagnostic::error(
                "E_BAD_EXTERN_FN",
                format!("invalid extern \"c\" declaration `{}` (id {:?}, index {eidx})", ext.symbol, ext.id),
                crate::span::Span::synthetic(),
            ));
        }
    }
    trust::verify_trust_boundaries(module, &mut diags);

    // The same handle tag can be consumed by another function, even one
    // already verified individually. Keep type consistency module-wide.
    let mut handle_types = HashMap::new();
    // 6. Verify every function.
    for (idx, func) in module.functions.iter().enumerate() {
        if func.id.index() != idx {
            diags.push(
                MirDiagnostic::error(
                    "E_BAD_FUNC_ID",
                    format!("function `{}` has id {:?}, expected {}", func.name, func.id, idx),
                    func.span,
                )
                .with_func(&func.name),
            );
        }
        if let Some(crate::MirIntrinsic::HandleSlot { tag, .. }) = func.intrinsic {
            if let Some(slot) = func.locals.get(1) {
                if handle_types.insert(tag, &slot.ty).is_some_and(|ty| *ty != slot.ty) {
                    diags.push(MirDiagnostic::error(
                        "E_BAD_INTRINSIC",
                        format!("handle tag {tag} has conflicting slot types"),
                        func.span,
                    ));
                }
            }
        }
        if !already_verified[idx] {
            verify_function(module, func, &mut diags);
        }
    }

    if diags.is_empty() {
        Ok(())
    } else {
        Err(diags)
    }
}

fn verify_world_type(
    module: &Module,
    ty: &Type,
    path: &str,
    span: crate::span::Span,
    diags: &mut Vec<MirDiagnostic>,
    visiting: &mut HashSet<StructId>,
) {
    match ty {
        Type::Ref { .. } | Type::Slice { .. } | Type::ColumnsView { .. } | Type::Func(_) => {
            diags.push(MirDiagnostic::error(
                "E_WORLD_INVALID",
                format!(
                    "@world state cannot contain borrowed view or function reference at `{}` ({:?})",
                    path, ty
                ),
                span,
            ));
        }
        Type::Array(inner, _) => verify_world_type(module, inner, path, span, diags, visiting),
        Type::Tuple(elems) => {
            for (i, e) in elems.iter().enumerate() {
                verify_world_type(module, e, &format!("{}.{}", path, i), span, diags, visiting);
            }
        }
        Type::Table(etid) | Type::Columns(etid) => {
            if let Some(tt) = module.table_types.get(etid.index()) {
                verify_world_type(
                    module,
                    &tt.elem_ty,
                    &format!("{}<{}>", path, tt.name),
                    span,
                    diags,
                    visiting,
                );
            }
        }
        Type::Struct(sid) => {
            if !visiting.insert(*sid) {
                return;
            }
            if let Some(s) = module.structs.get(sid.index()) {
                for f in &s.fields {
                    verify_world_type(
                        module,
                        &f.ty,
                        &format!("{}.{}", path, f.name),
                        f.span,
                        diags,
                        visiting,
                    );
                }
            }
            visiting.remove(sid);
        }
        Type::Enum(eid) => {
            if let Some(e) = module.enums.get(eid.index()) {
                for v in &e.variants {
                    for (i, p) in v.payload.iter().enumerate() {
                        verify_world_type(
                            module,
                            p,
                            &format!("{}::{}.{}", path, v.name, i),
                            v.span,
                            diags,
                            visiting,
                        );
                    }
                }
            }
        }
        _ => {}
    }
}

// A split can be held locally in Option<(Slice, Slice)>. Check its full
// payload whenever it crosses a storage or return boundary.
/// Returns `true` if `ty` directly or transitively contains a borrowed view or reference.
pub fn contains_borrow(module: &Module, ty: &Type) -> bool {
    let mut seen_enums = HashSet::new();
    let mut seen_structs = HashSet::new();
    let mut seen_tables = HashSet::new();
    let mut pending = vec![ty];
    while let Some(next) = pending.pop() {
        match next {
            Type::Enum(id) if seen_enums.insert(*id) => {
                if let Some(def) = module.enums.get(id.index()) {
                    pending.extend(def.variants.iter().flat_map(|v| &v.payload));
                }
            }
            Type::Struct(id) if !module.owned_structs.contains(id) && seen_structs.insert(*id) => {
                if let Some(def) = module.structs.get(id.index()) {
                    pending.extend(def.fields.iter().map(|f| &f.ty));
                }
            }
            Type::Table(id) if seen_tables.insert(*id) => {
                if let Some(def) = module.table_types.get(id.index()) {
                    pending.push(&def.elem_ty);
                }
            }
            Type::Tuple(fields) => pending.extend(fields),
            Type::Array(elem, _) => pending.push(elem),
            _ if next.is_scoped_borrow() => return true,
            _ => {}
        }
    }
    false
}

fn contains_mut_borrow(module: &Module, ty: &Type) -> bool {
    let mut seen_enums = HashSet::new();
    let mut seen_structs = HashSet::new();
    let mut seen_tables = HashSet::new();
    let mut pending = vec![ty];
    while let Some(next) = pending.pop() {
        match next {
            Type::Enum(id) if seen_enums.insert(*id) => {
                if let Some(def) = module.enums.get(id.index()) {
                    pending.extend(def.variants.iter().flat_map(|v| &v.payload));
                }
            }
            Type::Struct(id) if !module.owned_structs.contains(id) && seen_structs.insert(*id) => {
                if let Some(def) = module.structs.get(id.index()) {
                    pending.extend(def.fields.iter().map(|f| &f.ty));
                }
            }
            Type::Table(id) if seen_tables.insert(*id) => {
                if let Some(def) = module.table_types.get(id.index()) {
                    pending.push(&def.elem_ty);
                }
            }
            Type::Tuple(fields) => pending.extend(fields),
            Type::Array(elem, _) => pending.push(elem),
            Type::Ref { mutable: true, .. } | Type::Slice { mutable: true, .. } => return true,
            _ => {}
        }
    }
    false
}

fn is_par_disjoint_env(module: &Module, sid: StructId) -> bool {
    use crate::ir::MirIntrinsic;
    let ty_mentions = |ty: &Type| {
        let mut seen = HashSet::new();
        fn walk(module: &Module, ty: &Type, target: StructId, seen: &mut HashSet<StructId>) -> bool {
            match ty {
                Type::Struct(id) if *id == target => true,
                Type::Struct(id) => {
                    if !seen.insert(*id) {
                        return false;
                    }
                    module.structs.get(id.index()).is_some_and(|s| {
                        s.fields.iter().any(|f| walk(module, &f.ty, target, seen))
                    })
                }
                Type::Enum(id) => module.enums.get(id.index()).is_some_and(|e| {
                    e.variants.iter().any(|v| v.payload.iter().any(|t| walk(module, t, target, seen)))
                }),
                Type::Tuple(ts) => ts.iter().any(|t| walk(module, t, target, seen)),
                Type::Array(inner, _) | Type::Slice { elem: inner, .. } | Type::Ref { inner, .. } => {
                    walk(module, inner, target, seen)
                }
                _ => false,
            }
        }
        walk(module, ty, sid, &mut seen)
    };

    // Never stored inside any user struct, enum, or table.
    if module.structs.iter().any(|s| s.id != sid && s.fields.iter().any(|f| ty_mentions(&f.ty))) {
        return false;
    }
    if module.enums.iter().any(|e| e.variants.iter().any(|v| v.payload.iter().any(ty_mentions))) {
        return false;
    }
    if module.table_types.iter().any(|t| ty_mentions(&t.elem_ty)) {
        return false;
    }

    let map_leaves: HashSet<FuncId> = module
        .functions
        .iter()
        .filter_map(|f| match f.intrinsic {
            Some(MirIntrinsic::ParForReduce { map_leaf, .. }) => Some(map_leaf),
            _ => None,
        })
        .collect();
    if map_leaves.is_empty() {
        return false;
    }

    let mut get_fids = HashSet::new();
    let mut new_count = 0usize;
    for f in &module.functions {
        match &f.intrinsic {
            Some(MirIntrinsic::SharedNew { inner_ty: Type::Struct(id), .. }) if *id == sid => {
                new_count += 1;
            }
            Some(MirIntrinsic::SharedGet { inner_ty: Type::Struct(id), .. }) if *id == sid => {
                get_fids.insert(f.id);
            }
            Some(MirIntrinsic::SharedDrop { inner_ty: Type::Struct(id), drop_fn: None, .. })
                if *id == sid => {}
            _ => {
                if ty_mentions(&f.ret_ty)
                    || f.locals.iter().take(f.param_count).any(|l| ty_mentions(&l.ty))
                {
                    return false;
                }
            }
        }
    }
    if new_count == 0 || get_fids.is_empty() {
        return false;
    }

    // Neither `SharedGet` nor `map_leaf` may be exported as an entry point or referenced
    // anywhere outside `ParForReduce` leaf workers (preventing indirect-call smuggling).
    if module
        .entry_points
        .iter()
        .any(|ep| get_fids.contains(ep) || map_leaves.contains(ep))
    {
        return false;
    }
    let op_escapes = |op: &Operand| match op {
        Operand::FuncRef(fid) => get_fids.contains(fid) || map_leaves.contains(fid),
        _ => false,
    };
    let rv_escapes = |rv: &Rvalue| match rv {
        Rvalue::Use(op) | Rvalue::UnaryOp { operand: op, .. } | Rvalue::Cast { operand: op, .. } => op_escapes(op),
        Rvalue::BinaryOp { lhs, rhs, .. } => op_escapes(lhs) || op_escapes(rhs),
        Rvalue::Aggregate { operands, .. } => operands.iter().any(op_escapes),
        Rvalue::TableInsert { value, .. }
        | Rvalue::TableTryInsert { value, .. }
        | Rvalue::ColumnsTryPush { value, .. } => op_escapes(value),
        _ => false,
    };
    for f in &module.functions {
        if map_leaves.contains(&f.id) {
            continue;
        }
        for bb in &f.blocks {
            for stmt in &bb.stmts {
                let bad = match stmt {
                    Statement::Assign { rvalue, .. } => rv_escapes(rvalue),
                    Statement::WriteGlobal { value, .. }
                    | Statement::TableSet { value, .. }
                    | Statement::TableSetAt { value, .. }
                    | Statement::ColumnsPush { value, .. }
                    | Statement::ColumnsSetAt { value, .. } => op_escapes(value),
                    Statement::TableRetainMut { extra_args, .. }
                    | Statement::TablePairMut { extra_args, .. }
                    | Statement::TableForEachPairMut { extra_args, .. }
                    | Statement::ColumnsRetainMut { extra_args, .. }
                    | Statement::ColumnsWithAt { extra_args, .. } => extra_args.iter().any(op_escapes),
                    Statement::CapabilityCall { args, .. } => args.iter().any(op_escapes),
                    _ => false,
                };
                if bad {
                    return false;
                }
            }
            let bad_term = match &bb.terminator {
                Terminator::Call { callee, args, .. } => op_escapes(callee) || args.iter().any(op_escapes),
                Terminator::Return { value, .. } => op_escapes(value),
                _ => false,
            };
            if bad_term {
                return false;
            }
        }
    }
    true
}

/// Verifies that a compiler-synthesized `__Env_*` struct holding borrowed closure
/// captures only flows through a `FatPtrMake` with `drop_fn: None` into a temporary
/// local that is never returned or stored in any aggregate or global.
fn is_borrowed_closure_env(module: &Module, sid: StructId) -> bool {
    use crate::ir::MirIntrinsic;
    if !module.structs.get(sid.index()).is_some_and(|s| s.name.starts_with("__Env_")) {
        return false;
    }
    let mentions_sid = |ty: &Type| match ty {
        Type::Struct(id) => *id == sid,
        Type::Ref { inner, .. } => matches!(inner.as_ref(), Type::Struct(id) if *id == sid),
        _ => false,
    };
    if module.structs.iter().any(|s| s.id != sid && s.fields.iter().any(|f| mentions_sid(&f.ty)))
        || module.enums.iter().any(|e| e.variants.iter().any(|v| v.payload.iter().any(mentions_sid)))
        || module.table_types.iter().any(|t| mentions_sid(&t.elem_ty))
        || module.globals.iter().any(|g| mentions_sid(&g.ty))
    {
        return false;
    }
    let mut make_fids = HashSet::new();
    let mut vtable_methods = HashSet::new();
    for f in &module.functions {
        if let Some(MirIntrinsic::FatPtrMake { vtable, data_ty: Type::Struct(id), owned: true, .. }) =
            f.intrinsic
        {
            if id == sid {
                let Some(vt) = module.vtables.get(vtable.index()) else { return false };
                if vt.drop_fn.is_some() {
                    return false;
                }
                vtable_methods.extend(vt.methods.iter().copied());
                make_fids.insert(f.id);
            }
        }
    }
    if make_fids.is_empty() {
        return false;
    }
    for f in &module.functions {
        if mentions_sid(&f.ret_ty) {
            return false;
        }
        let is_vt_method = vtable_methods.contains(&f.id);
        let is_make = make_fids.contains(&f.id);
        if is_vt_method && (f.is_pub || module.entry_points.contains(&f.id)) {
            return false;
        }
        if !is_vt_method && !is_make && f.locals.iter().take(f.param_count).any(|l| mentions_sid(&l.ty)) {
            return false;
        }
        if is_vt_method {
            for (i, l) in f.locals.iter().take(f.param_count).enumerate() {
                if i > 0 && mentions_sid(&l.ty) {
                    return false;
                }
            }
        }
    }
    // Every `FatPtrMake` result must stay in a temporary local and only be borrowed or dropped.
    for f in &module.functions {
        let mut fat_temps = HashSet::new();
        for b in &f.blocks {
            if let Terminator::Call { callee: Operand::FuncRef(cid), dst: Some(dst), .. } = &b.terminator {
                if make_fids.contains(cid) {
                    if !dst.is_plain_local() || !f.locals[dst.local.index()].is_temporary {
                        return false;
                    }
                    fat_temps.insert(dst.local);
                }
            }
        }
        loop {
            let mut changed = false;
            for b in &f.blocks {
                for s in &b.stmts {
                    match s {
                        Statement::Assign { rvalue: Rvalue::Use(Operand::Copy(p) | Operand::Move(p)), place, .. } => {
                            if p.is_plain_local() && fat_temps.contains(&p.local) {
                                if !place.is_plain_local() || !f.locals[place.local.index()].is_temporary {
                                    return false;
                                }
                                changed |= fat_temps.insert(place.local);
                            }
                        }
                        Statement::Assign { rvalue: Rvalue::Aggregate { kind, operands }, place, .. } => {
                            let touches_fat = operands.iter().any(|op| {
                                matches!(op, Operand::Copy(p) | Operand::Move(p) if fat_temps.contains(&p.local))
                            });
                            if touches_fat {
                                let is_fat_repack = matches!(kind, AggregateKind::Struct(s_id) if module.fat_ptr_structs.contains_key(s_id))
                                    && operands.len() == 2
                                    && operands.iter().enumerate().all(|(i, op)| {
                                        matches!(
                                            op,
                                            Operand::Copy(p) | Operand::Move(p)
                                                if fat_temps.contains(&p.local)
                                                    && p.projections.as_slice() == [Projection::Field(i as u32)]
                                        )
                                    });
                                if !is_fat_repack
                                    || !place.is_plain_local()
                                    || !f.locals[place.local.index()].is_temporary
                                {
                                    return false;
                                }
                                changed |= fat_temps.insert(place.local);
                            }
                        }
                        _ => {}
                    }
                }
            }
            if !changed {
                break;
            }
        }
        for b in &f.blocks {
            if let Terminator::Return { value: Operand::Copy(p) | Operand::Move(p), .. } = &b.terminator {
                if fat_temps.contains(&p.local) {
                    return false;
                }
            }
            if let Terminator::Call { callee, args, .. } = &b.terminator {
                let is_drop = matches!(
                    callee,
                    Operand::FuncRef(cid)
                        if matches!(
                            module.functions.get(cid.index()).and_then(|cf| cf.intrinsic.as_ref()),
                            Some(MirIntrinsic::FatPtrDrop { .. })
                        )
                );
                if !is_drop {
                    for a in args {
                        if let Operand::Copy(p) | Operand::Move(p) = a {
                            if fat_temps.contains(&p.local) {
                                return false;
                            }
                        }
                    }
                }
            }
        }
    }
    true
}

fn is_synth_option_or_result_enum(e: &crate::types::EnumDef) -> bool {
    e.span.is_synthetic()
        && e.variants.len() == 2
        && ((e.name.starts_with("Option_")
            && e.variants[0].name == "None"
            && e.variants[0].payload.is_empty()
            && e.variants[1].name == "Some"
            && e.variants[1].payload.len() == 1)
            || (e.name.starts_with("Result_")
                && e.variants[0].name == "Ok"
                && e.variants[0].payload.len() == 1
                && e.variants[1].name == "Err"
                && e.variants[1].payload.len() == 1))
}


pub(crate) fn caller_satisfies_cap(module: &Module, caller: &Function, cap: &str) -> bool {
    caller.needs.contains(cap)
        || (cap == "Console" && (caller.name == "main" || module.test_roots.contains(&caller.id)))
}

pub(crate) fn caller_satisfies_caps(
    module: &Module,
    callee_needs: &crate::types::CapabilitySet,
    caller: &Function,
) -> bool {
    callee_needs
        .caps
        .iter()
        .all(|cap| caller_satisfies_cap(module, caller, cap))
}

mod function;
mod statement;
mod rvalues;
mod terminator;
mod trust;
pub use function::*;
pub(crate) use statement::*;
pub(crate) use rvalues::*;
pub(crate) use terminator::*;
