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
                if contains_mut_borrow(module, &f.ty) {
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
                    if p.is_scoped_borrow() {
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

// Verify every borrow returned directly or inside Option/Result/tuples derives solely
// from static literals or parameters declared in `return_loan_{shared,mut}_mask`.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct LoanOrigin {
    param_mask: u64,
    mut_param_mask: u64,
    has_local_borrow: bool,
}

impl LoanOrigin {
    fn join(&mut self, other: LoanOrigin) -> bool {
        let next_mask = self.param_mask | other.param_mask;
        let next_mut_mask = self.mut_param_mask | other.mut_param_mask;
        let next_local = self.has_local_borrow || other.has_local_borrow;
        let changed = next_mask != self.param_mask
            || next_mut_mask != self.mut_param_mask
            || next_local != self.has_local_borrow;
        self.param_mask = next_mask;
        self.mut_param_mask = next_mut_mask;
        self.has_local_borrow = next_local;
        changed
    }
}

type Origins = HashMap<usize, LoanOrigin>;

fn write_origin(origins: &mut Origins, place: &Place, value: LoanOrigin) {
    let id = place.local.index();
    if !place.is_plain_local() {
        // A field write cannot retire loans held by the rest of the aggregate.
        if value != LoanOrigin::default() {
            origins.entry(id).or_default().join(value);
        }
    } else if value == LoanOrigin::default() {
        origins.remove(&id);
    } else {
        origins.insert(id, value);
    }
}

fn returns_only_declared_loans(module: &Module, func: &Function) -> bool {
    let declared_mask = func.return_loan_shared_mask | func.return_loan_mut_mask;
    if func.param_count < 64 && (declared_mask >> func.param_count) != 0 {
        return false;
    }
    if func.entry_block.index() >= func.blocks.len() {
        return false;
    }
    let mut entry = Origins::new();
    for (i, local) in func.locals.iter().enumerate().take(func.param_count) {
        if i >= 64 {
            if contains_borrow(module, &local.ty) {
                entry.insert(
                    i,
                    LoanOrigin {
                        has_local_borrow: true,
                        ..Default::default()
                    },
                );
            }
        } else if contains_borrow(module, &local.ty) || declared_mask & (1 << i) != 0 {
            let mutable =
                contains_mut_borrow(module, &local.ty) || func.return_loan_mut_mask & (1 << i) != 0;
            entry.insert(
                i,
                LoanOrigin {
                    param_mask: 1 << i,
                    mut_param_mask: if mutable { 1 << i } else { 0 },
                    has_local_borrow: false,
                },
            );
        }
    }
    let op_origin = |origins: &Origins, op: &Operand| match op {
        Operand::Copy(p) | Operand::Move(p) => {
            origins.get(&p.local.index()).copied().unwrap_or_default()
        }
        Operand::Const(_) | Operand::FuncRef(_) => LoanOrigin::default(),
    };
    let borrow_origin = |origins: &Origins, place: &Place, allow_slice_base: bool| {
        if place
            .projections
            .iter()
            .any(|p| matches!(p, Projection::Deref))
        {
            return origins
                .get(&place.local.index())
                .copied()
                .unwrap_or_default();
        }
        if allow_slice_base
            && func
                .locals
                .get(place.local.index())
                .is_some_and(|l| l.ty.is_slice())
        {
            return origins
                .get(&place.local.index())
                .copied()
                .unwrap_or_default();
        }
        LoanOrigin {
            param_mask: 0,
            mut_param_mask: 0,
            has_local_borrow: true,
        }
    };

    // Successors see only values reaching their entry. A back edge can
    // add an origin after the first visit, so recheck affected returns.
    let mut inputs = vec![None; func.blocks.len()];
    let start = func.entry_block.index();
    inputs[start] = Some(entry);
    let mut pending = VecDeque::from([start]);
    let mut queued = vec![false; func.blocks.len()];
    while let Some(index) = pending.pop_front() {
        queued[index] = false;
        let block = &func.blocks[index];
        let mut origins = inputs[index].clone().expect("reachable block");
        for stmt in &block.stmts {
            match stmt {
                Statement::Assign { place, rvalue, .. } => {
                    let rv_origin = match rvalue {
                        Rvalue::StaticBytes(_)
                        | Rvalue::EnumTag(_)
                        | Rvalue::Len(_)
                        | Rvalue::SliceOffset { .. }
                        | Rvalue::BinaryOp { .. }
                        | Rvalue::UnaryOp { .. }
                        | Rvalue::ReadGlobal(_)
                        | Rvalue::TableNew { .. }
                        | Rvalue::TableLen { .. }
                        | Rvalue::TableContains { .. }
                        | Rvalue::TableGet { .. }
                        | Rvalue::TableInsert { .. }
                        | Rvalue::TableTryInsert { .. }
                        | Rvalue::TableGetAt { .. }
                        | Rvalue::TableHandleAt { .. }
                        | Rvalue::ColumnsNew { .. }
                        | Rvalue::ColumnsLen { .. }
                        | Rvalue::ColumnsCap { .. }
                        | Rvalue::ColumnsTryPush { .. }
                        | Rvalue::ColumnsGetAt { .. }
                        | Rvalue::ColumnsViewLen { .. }
                        | Rvalue::TableIntoColumns { .. }
                        | Rvalue::ColumnsIntoTable { .. }
                        | Rvalue::Alloc { .. } => LoanOrigin::default(),
                        Rvalue::Use(op) | Rvalue::Cast { operand: op, .. } => {
                            op_origin(&origins, op)
                        }
                        Rvalue::Aggregate { kind, operands } => {
                            if matches!(kind, AggregateKind::Struct(sid) if module.owned_structs.contains(sid))
                            {
                                LoanOrigin::default()
                            } else {
                                let mut acc = LoanOrigin::default();
                                for op in operands {
                                    acc.join(op_origin(&origins, op));
                                }
                                acc
                            }
                        }
                        Rvalue::Borrow {
                            place: src,
                            mutable,
                        } => {
                            let mut o = borrow_origin(&origins, src, true);
                            if *mutable {
                                o.mut_param_mask |= o.param_mask;
                            } else {
                                o.mut_param_mask = 0;
                            }
                            o
                        }
                        Rvalue::FreezeBuffer { table: src } => {
                            let mut o = borrow_origin(&origins, src, false);
                            o.mut_param_mask = 0;
                            o
                        }
                        Rvalue::BufferView {
                            table: src,
                            mutable,
                        } => {
                            let mut o = borrow_origin(&origins, src, false);
                            if *mutable {
                                o.mut_param_mask |= o.param_mask;
                            } else {
                                o.mut_param_mask = 0;
                            }
                            o
                        }
                        Rvalue::TableGetMut { table: src, .. } => {
                            let mut o = borrow_origin(&origins, src, false);
                            o.mut_param_mask |= o.param_mask;
                            o
                        }
                        Rvalue::ColumnsProject {
                            columns: src,
                            mutable,
                            ..
                        } => {
                            let mut o = borrow_origin(&origins, src, false);
                            if *mutable {
                                o.mut_param_mask |= o.param_mask;
                            } else {
                                o.mut_param_mask = 0;
                            }
                            o
                        }
                        Rvalue::ColumnsViewField { view, .. } => origins
                            .get(&view.local.index())
                            .copied()
                            .unwrap_or_default(),
                        Rvalue::Subslice {
                            place: src,
                            mutable,
                            ..
                        } => {
                            let mut o = borrow_origin(&origins, src, true);
                            if *mutable {
                                o.mut_param_mask |= o.param_mask;
                            } else {
                                o.mut_param_mask = 0;
                            }
                            o
                        }
                    };
                    write_origin(&mut origins, place, rv_origin);
                }
                Statement::CapabilityCall { dst: Some(d), .. }
                | Statement::TableRemove { dst: Some(d), .. }
                | Statement::TableSwapRemove { dst: Some(d), .. }
                    if func
                        .locals
                        .get(d.local.index())
                        .is_some_and(|l| contains_borrow(module, &l.ty)) =>
                {
                    write_origin(
                        &mut origins,
                        d,
                        LoanOrigin {
                            param_mask: 0,
                            mut_param_mask: 0,
                            has_local_borrow: true,
                        },
                    );
                }
                _ => {}
            }
        }
        if let Terminator::Call {
            callee,
            args,
            dst: Some(d),
            ..
        } = &block.terminator
        {
            let Some(d_ty) = func.locals.get(d.local.index()).map(|l| &l.ty) else {
                return false;
            };
            if contains_borrow(module, d_ty) {
                let call_origin = match callee {
                    Operand::FuncRef(fid) => {
                        let mut acc = LoanOrigin::default();
                        if let Some(target) = module.functions.get(fid.index()) {
                            let cmask =
                                target.return_loan_shared_mask | target.return_loan_mut_mask;
                            let ret_has_mut = contains_mut_borrow(module, &target.ret_ty);
                            for (i, arg) in args.iter().enumerate().take(64) {
                                let ao = op_origin(&origins, arg);
                                if ((cmask >> i) & 1) != 0 {
                                    acc.param_mask |= ao.param_mask;
                                    acc.has_local_borrow |= ao.has_local_borrow;
                                }
                                if ret_has_mut && ((target.return_loan_mut_mask >> i) & 1) != 0 {
                                    acc.mut_param_mask |= ao.param_mask;
                                }
                            }
                        } else {
                            acc.has_local_borrow = true;
                        }
                        acc
                    }
                    _ => LoanOrigin {
                        param_mask: 0,
                        mut_param_mask: 0,
                        has_local_borrow: true,
                    },
                };
                write_origin(&mut origins, d, call_origin);
            }
        }
        if let Terminator::Return { value, .. } = &block.terminator {
            let ret_origin = op_origin(&origins, value);
            if ret_origin.has_local_borrow
                || (ret_origin.param_mask & !declared_mask) != 0
                || (ret_origin.mut_param_mask & !func.return_loan_mut_mask) != 0
            {
                return false;
            }
        }
        for successor in block.terminator.successors() {
            let next = successor.index();
            let Some(input) = inputs.get_mut(next) else {
                return false;
            };
            let changed = if let Some(saved) = input {
                let mut changed = false;
                for (&id, &origin) in &origins {
                    changed |= saved.entry(id).or_default().join(origin);
                }
                changed
            } else {
                *input = Some(origins.clone());
                true
            };
            if changed && !queued[next] {
                queued[next] = true;
                pending.push_back(next);
            }
        }
    }
    true
}

fn verify_function(module: &Module, func: &Function, diags: &mut Vec<MirDiagnostic>) {
    let err = |code: &'static str, msg: String, span: crate::span::Span| {
        MirDiagnostic::error(code, msg, span).with_func(&func.name)
    };

    if func.param_count > func.locals.len() {
        diags.push(err(
            "E_BAD_PARAMS",
            format!(
                "param_count ({}) exceeds locals.len() ({})",
                func.param_count,
                func.locals.len()
            ),
            func.span,
        ));
        return;
    }

    for (i, l) in func.locals.iter().enumerate() {
        if l.id.index() != i {
            diags.push(err(
                "E_BAD_LOCAL_ID",
                format!("local `{}` has id {:?}, expected {}", l.name, l.id, i),
                l.span,
            ));
        }
    }

    if let Some(eid) = func.extern_c {
        if module.extern_fns.get(eid.index()).is_none() {
            diags.push(err(
                "E_BAD_EXTERN_FN",
                format!("function `{}` references missing extern \"c\" id {:?}", func.name, eid),
                func.span,
            ));
        }
        return;
    }
    if let Some(intr) = &func.intrinsic {
        match intr {
            crate::ir::MirIntrinsic::SharedNew { shared_struct, .. }
            | crate::ir::MirIntrinsic::SharedClone { shared_struct }
            | crate::ir::MirIntrinsic::SharedGet { shared_struct, .. }
            | crate::ir::MirIntrinsic::SharedRefCount { shared_struct }
            | crate::ir::MirIntrinsic::SharedDrop { shared_struct, .. } => {
                if !module.shared_structs.contains_key(shared_struct) {
                    diags.push(err(
                        "E_BAD_SHARED",
                        format!("intrinsic in `{}` references unregistered shared struct {:?}", func.name, shared_struct),
                        func.span,
                    ));
                }
            }
            crate::ir::MirIntrinsic::FatPtrMake { fat_struct, vtable, .. } => {
                if !module.fat_ptr_structs.contains_key(fat_struct)
                    || module.vtables.get(vtable.index()).is_none()
                {
                    diags.push(err(
                        "E_BAD_FAT_PTR",
                        format!("intrinsic in `{}` references invalid fat struct {:?} or vtable {:?}", func.name, fat_struct, vtable),
                        func.span,
                    ));
                }
            }
            crate::ir::MirIntrinsic::FatPtrCall { fat_struct, .. }
            | crate::ir::MirIntrinsic::FatPtrDrop { fat_struct } => {
                if !module.fat_ptr_structs.contains_key(fat_struct) {
                    diags.push(err(
                        "E_BAD_FAT_PTR",
                        format!("intrinsic in `{}` references unregistered fat struct {:?}", func.name, fat_struct),
                        func.span,
                    ));
                }
            }
            crate::ir::MirIntrinsic::LockWith { callback, .. } => {
                if module.functions.get(callback.index()).is_none() {
                    diags.push(err(
                        "E_BAD_FUNC_ID",
                        format!("LockWith callback {:?} does not exist", callback),
                        func.span,
                    ));
                }
            }
            crate::ir::MirIntrinsic::TaskScopeRun { tasks, on_cancel } => {
                for &fid in tasks.iter().chain(on_cancel.iter()) {
                    if module.functions.get(fid.index()).is_none() {
                        diags.push(err(
                            "E_BAD_FUNC_ID",
                            format!("TaskScopeRun target {:?} does not exist", fid),
                            func.span,
                        ));
                    }
                }
            }
            crate::ir::MirIntrinsic::TaskSpawn { task_fn, on_cancel } => {
                if module.functions.get(task_fn.index()).is_none()
                    || on_cancel.is_some_and(|c| module.functions.get(c.index()).is_none())
                {
                    diags.push(err(
                        "E_BAD_FUNC_ID",
                        format!("TaskSpawn target {:?} does not exist", task_fn),
                        func.span,
                    ));
                }
            }
            crate::ir::MirIntrinsic::ParForReduce { map_leaf, merge, .. } => {
                if module.functions.get(map_leaf.index()).is_none()
                    || module.functions.get(merge.index()).is_none()
                {
                    diags.push(err(
                        "E_BAD_FUNC_ID",
                        format!("ParForReduce leaf/merge {:?}/{:?} missing", map_leaf, merge),
                        func.span,
                    ));
                }
            }
            crate::ir::MirIntrinsic::AtomicU64New
            | crate::ir::MirIntrinsic::AtomicU64Load
            | crate::ir::MirIntrinsic::AtomicU64Store
            | crate::ir::MirIntrinsic::AtomicU64FetchAdd
            | crate::ir::MirIntrinsic::AtomicU64CompareExchange
            | crate::ir::MirIntrinsic::AtomicU64Drop
            | crate::ir::MirIntrinsic::AtomicBoolNew
            | crate::ir::MirIntrinsic::AtomicBoolLoad
            | crate::ir::MirIntrinsic::AtomicBoolStore
            | crate::ir::MirIntrinsic::AtomicBoolSwap
            | crate::ir::MirIntrinsic::AtomicBoolDrop
            | crate::ir::MirIntrinsic::ChanNew { .. }
            | crate::ir::MirIntrinsic::ChanNewRendezvous { .. }
            | crate::ir::MirIntrinsic::ChanSend { .. }
            | crate::ir::MirIntrinsic::ChanTrySendOwned { .. }
            | crate::ir::MirIntrinsic::ChanRecv { .. }
            | crate::ir::MirIntrinsic::ChanTryRecv { .. }
            | crate::ir::MirIntrinsic::ChanRecvState { .. }
            | crate::ir::MirIntrinsic::ChanRecvWait { .. }
            | crate::ir::MirIntrinsic::ChanSendWait { .. }
            | crate::ir::MirIntrinsic::NetWait { .. }
            | crate::ir::MirIntrinsic::ChanClose
            | crate::ir::MirIntrinsic::ChanDrop
            | crate::ir::MirIntrinsic::LockNew { .. }
            | crate::ir::MirIntrinsic::LockAcquire
            | crate::ir::MirIntrinsic::LockRelease
            | crate::ir::MirIntrinsic::LockDrop
            | crate::ir::MirIntrinsic::TaskScopeNew
            | crate::ir::MirIntrinsic::TaskScopeSetLimit
            | crate::ir::MirIntrinsic::TaskScopeJoin
            | crate::ir::MirIntrinsic::FAsinF32
            | crate::ir::MirIntrinsic::FAcosF32
            | crate::ir::MirIntrinsic::FAsinF64
            | crate::ir::MirIntrinsic::FAcosF64 => {}
            crate::ir::MirIntrinsic::ExternCall { extern_id, args } => {
                match module.extern_fns.get(extern_id.index()) {
                    None => diags.push(
                        MirDiagnostic::error(
                            "E_BAD_EXTERN_FN",
                            format!("ExternCall references missing extern fn {extern_id:?}"),
                            func.span,
                        )
                        .with_func(&func.name),
                    ),
                    Some(ext) if ext.params.len() != args.len() => diags.push(
                        MirDiagnostic::error(
                            "E_BAD_EXTERN_FN",
                            format!(
                                "ExternCall for `{}` has {} arg mode(s), expected {}",
                                ext.symbol,
                                args.len(),
                                ext.params.len()
                            ),
                            func.span,
                        )
                        .with_func(&func.name),
                    ),
                    Some(_) => {
                        for mode in args {
                            let bad_bits = match mode {
                                crate::ir::ExternArgMode::Slice { narrow_bits: Some(b), .. }
                                | crate::ir::ExternArgMode::ScalarRef { narrow_bits: Some(b), .. } => {
                                    !matches!(b, 8 | 16)
                                }
                                _ => false,
                            };
                            if bad_bits {
                                diags.push(
                                    MirDiagnostic::error(
                                        "E_BAD_EXTERN_FN",
                                        "ExternCall narrow_bits must be 8 or 16",
                                        func.span,
                                    )
                                    .with_func(&func.name),
                                );
                            }
                        }
                    }
                }
            }
        }
        if func.blocks.is_empty() {
            return;
        }
    }

    if contains_borrow(module, &func.ret_ty)
        && !returns_only_declared_loans(module, func)
    {
        diags.push(err(
            "E_BORROW_ESCAPE",
            format!("function `{}` cannot return non-escaping borrow {:?}", func.name, func.ret_ty),
            func.span,
        ));
    }

    if func.blocks.is_empty() || func.entry_block.index() >= func.blocks.len() {
        diags.push(err(
            "E_BAD_CFG",
            format!("invalid entry block {:?}", func.entry_block),
            func.span,
        ));
        return;
    }

    for (&start, &exit) in &func.trap_cleanup {
        if start.index() >= func.blocks.len()
            || !func.blocks.get(exit.index()).is_some_and(|b| matches!(b.terminator, Terminator::Trap { .. }))
        {
            diags.push(err("E_BAD_CFG", format!("invalid trap cleanup {start:?} -> {exit:?}"), func.span));
        }
    }
    for (&block, cleanup) in &func.call_cleanup {
        let mut seen = HashSet::new();
        let valid = func.blocks.get(block.index())
            .is_some_and(|b| matches!(b.terminator, Terminator::Call { .. }))
            && cleanup.iter().all(|&(local, drop_fn)| {
                let Some(handle) = func.locals.get(local.index()) else { return false };
                let Some(glue) = module.functions.get(drop_fn.index()) else { return false };
                if !seen.insert(local) || glue.param_count != 1 || glue.ret_ty != Type::Unit {
                    return false;
                }
                let Some(param) = glue.locals.first() else { return false };
                use crate::ir::MirIntrinsic::*;
                match glue.intrinsic {
                    Some(AtomicU64Drop | AtomicBoolDrop | LockDrop | ChanDrop) =>
                        handle.ty == Type::U64 && param.ty == Type::U64,
                    None => glue.extern_c.is_none() && module.type_needs_drop(&handle.ty)
                        && matches!(&param.ty, Type::Ref { mutable: false, inner } if **inner == handle.ty),
                    _ => false,
                }
            });
        if !valid {
            diags.push(err(
                "E_BAD_CFG",
                format!("invalid call cleanup in block {block:?}"),
                func.span,
            ));
        }
    }

    for (bidx, block) in func.blocks.iter().enumerate() {
        if block.id.index() != bidx {
            diags.push(err(
                "E_BAD_CFG",
                format!("block has id {:?}, expected {}", block.id, bidx),
                func.span,
            ));
        }

        for stmt in &block.stmts {
            verify_stmt(module, func, stmt, diags);
        }

        for succ in block.terminator.successors() {
            if succ.index() >= func.blocks.len() {
                diags.push(err(
                    "E_BAD_CFG",
                    format!("terminator jumps to invalid block {:?}", succ),
                    block.terminator.span(),
                ));
            }
        }

        verify_terminator(module, func, &block.terminator, diags);
    }
}

pub fn place_type(module: &Module, func: &Function, place: &Place) -> Result<(Type, bool), String> {
    let decl = func
        .locals
        .get(place.local.index())
        .ok_or_else(|| format!("invalid local {:?}", place.local))?;
    let mut ty = decl.ty.clone();
    let mut mutable = decl.mutable;
    let mut downcast_variant: Option<u32> = None;

    for proj in &place.projections {
        match proj {
            Projection::Deref => match ty {
                Type::Ref {
                    mutable: ref_mut,
                    inner,
                } => {
                    mutable = ref_mut;
                    ty = *inner;
                    downcast_variant = None;
                }
                other => return Err(format!("cannot deref non-reference type {:?}", other)),
            },
            Projection::Field(idx) => {
                let i = *idx as usize;
                match ty {
                    Type::Struct(sid) => {
                        let s = module
                            .structs
                            .get(sid.index())
                            .ok_or_else(|| format!("invalid struct {:?}", sid))?;
                        let field = s
                            .fields
                            .get(i)
                            .ok_or_else(|| format!("struct `{}` has no field {}", s.name, i))?;
                        ty = field.ty.clone();
                    }
                    Type::Tuple(ref elems) => {
                        ty = elems
                            .get(i)
                            .cloned()
                            .ok_or_else(|| format!("tuple has no element {}", i))?;
                    }
                    Type::Enum(eid) => {
                        let variant = downcast_variant.ok_or_else(|| {
                            format!("enum field projection {} requires prior Downcast", i)
                        })?;
                        let e = module
                            .enums
                            .get(eid.index())
                            .ok_or_else(|| format!("invalid enum {:?}", eid))?;
                        let v = e
                            .variants
                            .get(variant as usize)
                            .ok_or_else(|| format!("enum `{}` has no variant {}", e.name, variant))?;
                        ty = v
                            .payload
                            .get(i)
                            .cloned()
                            .ok_or_else(|| format!("variant `{}` has no payload {}", v.name, i))?;
                        downcast_variant = None;
                    }
                    Type::Vec2 | Type::Vec3 | Type::Vec4 => {
                        let len = match ty {
                            Type::Vec2 => 2,
                            Type::Vec3 => 3,
                            Type::Vec4 => 4,
                            _ => unreachable!(),
                        };
                        if i >= len {
                            return Err(format!("vector {:?} has no component {}", ty, i));
                        }
                        ty = Type::F32;
                    }
                    other => return Err(format!("cannot project field {} on {:?}", i, other)),
                }
            }
            Projection::Index(idx_local) => {
                let idx_decl = func
                    .locals
                    .get(idx_local.index())
                    .ok_or_else(|| format!("invalid index local {:?}", idx_local))?;
                if !idx_decl.ty.is_int() {
                    return Err(format!(
                        "index local `{}` must be integer, got {:?}",
                        idx_decl.name, idx_decl.ty
                    ));
                }
                match ty {
                    Type::Array(elem, _) => ty = *elem,
                    Type::Slice {
                        mutable: sm,
                        elem,
                    } => {
                        mutable = sm;
                        ty = *elem;
                    }
                    Type::Vec2 | Type::Vec3 | Type::Vec4 | Type::Mat4 => ty = Type::F32,
                    other => return Err(format!("cannot index type {:?}", other)),
                }
            }
            Projection::Downcast(variant) => match ty {
                Type::Enum(eid) => {
                    let e = module
                        .enums
                        .get(eid.index())
                        .ok_or_else(|| format!("invalid enum {:?}", eid))?;
                    if e.variants.get(*variant as usize).is_none() {
                        return Err(format!("enum `{}` has no variant {}", e.name, variant));
                    }
                    downcast_variant = Some(*variant);
                }
                other => return Err(format!("cannot downcast non-enum type {:?}", other)),
            },
        }
    }

    Ok((ty, mutable))
}

fn operand_type(module: &Module, func: &Function, op: &Operand) -> Result<Type, String> {
    match op {
        Operand::Copy(p) | Operand::Move(p) => place_type(module, func, p).map(|(t, _)| t),
        Operand::Const(c) => Ok(c.ty()),
        Operand::FuncRef(fid) => {
            let f = module
                .functions
                .get(fid.index())
                .ok_or_else(|| format!("invalid FuncRef {:?}", fid))?;
            let params = f.locals.iter().take(f.param_count).map(|l| l.ty.clone()).collect();
            let sig = FuncSig {
                params,
                ret: f.ret_ty.clone(),
            };
            let sid = module
                .func_sigs
                .iter()
                .position(|s| *s == sig)
                .map(|i| crate::types::FuncSigId(i as u32))
                .ok_or_else(|| format!("function signature for `{}` is not interned in module.func_sigs", f.name))?;
            Ok(Type::Func(sid))
        }
    }
}

fn verify_stmt(
    module: &Module,
    func: &Function,
    stmt: &Statement,
    diags: &mut Vec<MirDiagnostic>,
) {
    let err = |code: &'static str, msg: String, span: crate::span::Span| {
        MirDiagnostic::error(code, msg, span).with_func(&func.name)
    };

    match stmt {
        Statement::Assign {
            place,
            rvalue,
            span,
        } => {
            let (lhs_ty, lhs_mut) = match place_type(module, func, place) {
                Ok(v) => v,
                Err(m) => {
                    diags.push(err("E_BAD_PLACE", m, *span));
                    return;
                }
            };
            // Writing to a plain local is allowed for SSA/temp init (ownership pass checks re-assignment mutability).
            // Writing through a projection into an immutable place is rejected.
            if !place.is_plain_local() && !lhs_mut {
                diags.push(err(
                    "E_MUTABILITY",
                    format!("cannot assign through immutable place {:?}", place),
                    *span,
                ));
            }
            match rvalue_type(module, func, rvalue, *span) {
                Ok(rhs_ty) => {
                    if rhs_ty != lhs_ty {
                        diags.push(err(
                            "E_TYPE_MISMATCH",
                            format!(
                                "cannot assign {} to place of type {}",
                                type_name(module, &rhs_ty), type_name(module, &lhs_ty)
                            ),
                            *span,
                        ));
                    }
                }
                Err(m) => diags.push(err("E_TYPE_MISMATCH", m, *span)),
            }
        }
        Statement::WriteGlobal {
            global,
            value,
            span,
        } => {
            let Some(g) = module.globals.get(global.index()) else {
                diags.push(err("E_BAD_GLOBAL", format!("invalid global {:?}", global), *span));
                return;
            };
            if !g.is_mut {
                diags.push(err(
                    "E_MUTABILITY",
                    format!("cannot write to immutable global `{}`", g.name),
                    *span,
                ));
            }
            match operand_type(module, func, value) {
                Ok(t) if t == g.ty => {}
                Ok(t) => diags.push(err(
                    "E_TYPE_MISMATCH",
                    format!("global `{}` expects {:?}, got {:?}", g.name, g.ty, t),
                    *span,
                )),
                Err(m) => diags.push(err("E_TYPE_MISMATCH", m, *span)),
            }
        }
        Statement::TableReserve {
            table,
            additional,
            span,
        } => {
            if let Err(m) = check_table_place(module, func, table, true) {
                diags.push(err("E_TABLE_OP", m, *span));
            }
            match operand_type(module, func, additional) {
                Ok(Type::U32) => {}
                Ok(t) => diags.push(err(
                    "E_TYPE_MISMATCH",
                    format!("TableReserve `additional` expects U32, got {:?}", t),
                    *span,
                )),
                Err(m) => diags.push(err("E_TYPE_MISMATCH", m, *span)),
            }
        }
        Statement::TableSet {
            table,
            handle,
            value,
            span,
        } => {
            let elem_ty = match check_table_place(module, func, table, true) {
                Ok((_, et)) => et,
                Err(m) => {
                    diags.push(err("E_TABLE_OP", m, *span));
                    return;
                }
            };
            check_table_handle(module, func, table, handle, *span, diags);
            match operand_type(module, func, value) {
                Ok(t) if t == elem_ty => {}
                Ok(t) => diags.push(err(
                    "E_TYPE_MISMATCH",
                    format!("TableSet expects value {:?}, got {:?}", elem_ty, t),
                    *span,
                )),
                Err(m) => diags.push(err("E_TYPE_MISMATCH", m, *span)),
            }
        }
        Statement::TableSetAt {
            table,
            dense_index,
            value,
            span,
        } => {
            let elem_ty = match check_table_place(module, func, table, true) {
                Ok((_, et)) => et,
                Err(m) => {
                    diags.push(err("E_TABLE_OP", m, *span));
                    return;
                }
            };
            match operand_type(module, func, dense_index) {
                Ok(Type::U32) => {}
                Ok(t) => diags.push(err(
                    "E_TYPE_MISMATCH",
                    format!("TableSetAt index expects U32, got {:?}", t),
                    *span,
                )),
                Err(m) => diags.push(err("E_TYPE_MISMATCH", m, *span)),
            }
            match operand_type(module, func, value) {
                Ok(t) if t == elem_ty => {}
                Ok(t) => diags.push(err(
                    "E_TYPE_MISMATCH",
                    format!("TableSetAt expects value {:?}, got {:?}", elem_ty, t),
                    *span,
                )),
                Err(m) => diags.push(err("E_TYPE_MISMATCH", m, *span)),
            }
        }
        Statement::TableRemove {
            table,
            handle,
            dst,
            span,
        }
        | Statement::TableSwapRemove {
            table,
            handle,
            dst,
            span,
        } => {
            if let Err(m) = check_table_place(module, func, table, true) {
                diags.push(err("E_TABLE_OP", m, *span));
                return;
            }
            check_table_handle(module, func, table, handle, *span, diags);
            if let Some(d) = dst {
                match place_type(module, func, d) {
                    Ok((Type::Bool, _)) => {}
                    Ok((t, _)) => diags.push(err(
                        "E_TYPE_MISMATCH",
                        format!("TableRemove dst expects Bool, got {:?}", t),
                        *span,
                    )),
                    Err(m) => diags.push(err("E_BAD_PLACE", m, *span)),
                }
            }
        }
        Statement::TableRetainMut {
            table,
            callback,
            extra_args,
            span,
        } => {
            let elem_ty = match check_table_place(module, func, table, true) {
                Ok((_, et)) => et,
                Err(m) => {
                    diags.push(err("E_TABLE_OP", m, *span));
                    return;
                }
            };
            verify_table_callback(
                module,
                func,
                *callback,
                &[Type::Ref {
                    mutable: true,
                    inner: Box::new(elem_ty),
                }],
                extra_args,
                &Type::Bool,
                "TableRetainMut",
                *span,
                diags,
            );
        }
        Statement::ColumnsReserve { columns, additional, span } => {
            if let Err(m) = check_columns_place(module, func, columns, true) {
                diags.push(err("E_TABLE_OP", m, *span));
                return;
            }
            match operand_type(module, func, additional) {
                Ok(Type::U32) => {}
                Ok(t) => diags.push(err("E_TYPE_MISMATCH", format!("ColumnsReserve expects U32, got {:?}", t), *span)),
                Err(m) => diags.push(err("E_TYPE_MISMATCH", m, *span)),
            }
        }
        Statement::ColumnsClear { columns, span } => {
            if let Err(m) = check_columns_place(module, func, columns, true) {
                diags.push(err("E_TABLE_OP", m, *span));
            }
        }
        Statement::ColumnsPush { columns, value, span } => {
            let elem_ty = match check_columns_place(module, func, columns, true) {
                Ok((_, et)) => et,
                Err(m) => {
                    diags.push(err("E_TABLE_OP", m, *span));
                    return;
                }
            };
            match operand_type(module, func, value) {
                Ok(t) if t == elem_ty => {}
                Ok(t) => diags.push(err("E_TYPE_MISMATCH", format!("ColumnsPush expects {:?}, got {:?}", elem_ty, t), *span)),
                Err(m) => diags.push(err("E_TYPE_MISMATCH", m, *span)),
            }
        }
        Statement::ColumnsSetAt { columns, index, value, span } => {
            let elem_ty = match check_columns_place(module, func, columns, true) {
                Ok((_, et)) => et,
                Err(m) => {
                    diags.push(err("E_TABLE_OP", m, *span));
                    return;
                }
            };
            match operand_type(module, func, index) {
                Ok(Type::U32) => {}
                Ok(t) => diags.push(err("E_TYPE_MISMATCH", format!("ColumnsSetAt index expects U32, got {:?}", t), *span)),
                Err(m) => diags.push(err("E_TYPE_MISMATCH", m, *span)),
            }
            match operand_type(module, func, value) {
                Ok(t) if t == elem_ty => {}
                Ok(t) => diags.push(err("E_TYPE_MISMATCH", format!("ColumnsSetAt expects {:?}, got {:?}", elem_ty, t), *span)),
                Err(m) => diags.push(err("E_TYPE_MISMATCH", m, *span)),
            }
        }
        Statement::ColumnsPop { columns, dst, span } => {
            let elem_ty = match check_columns_place(module, func, columns, true) {
                Ok((_, et)) => et,
                Err(m) => {
                    diags.push(err("E_TABLE_OP", m, *span));
                    return;
                }
            };
            if let Some(d) = dst {
                match place_type(module, func, d) {
                    Ok((t, _)) if t == elem_ty => {}
                    Ok((t, _)) => diags.push(err("E_TYPE_MISMATCH", format!("ColumnsPop dst expects {:?}, got {:?}", elem_ty, t), *span)),
                    Err(m) => diags.push(err("E_BAD_PLACE", m, *span)),
                }
            }
        }
        Statement::ColumnsRemove { columns, index, dst, span }
        | Statement::ColumnsSwapRemove { columns, index, dst, span } => {
            let elem_ty = match check_columns_place(module, func, columns, true) {
                Ok((_, et)) => et,
                Err(m) => {
                    diags.push(err("E_TABLE_OP", m, *span));
                    return;
                }
            };
            match operand_type(module, func, index) {
                Ok(Type::U32) => {}
                Ok(t) => diags.push(err("E_TYPE_MISMATCH", format!("Columns remove index expects U32, got {:?}", t), *span)),
                Err(m) => diags.push(err("E_TYPE_MISMATCH", m, *span)),
            }
            if let Some(d) = dst {
                match place_type(module, func, d) {
                    Ok((t, _)) if t == elem_ty => {}
                    Ok((t, _)) => diags.push(err("E_TYPE_MISMATCH", format!("Columns remove dst expects {:?}, got {:?}", elem_ty, t), *span)),
                    Err(m) => diags.push(err("E_BAD_PLACE", m, *span)),
                }
            }
        }
        Statement::ColumnsRetainMut { columns, callback, extra_args, span } => {
            let elem_ty = match check_columns_place(module, func, columns, true) {
                Ok((_, et)) => et,
                Err(m) => {
                    diags.push(err("E_TABLE_OP", m, *span));
                    return;
                }
            };
            verify_table_callback(
                module,
                func,
                *callback,
                &[Type::Ref { mutable: true, inner: Box::new(elem_ty) }],
                extra_args,
                &Type::Bool,
                "ColumnsRetainMut",
                *span,
                diags,
            );
        }
        Statement::ColumnsWithAt {
            columns,
            index,
            mutable,
            callback,
            extra_args,
            dst,
            span,
        } => {
            let elem_ty = match check_columns_place(module, func, columns, *mutable) {
                Ok((_, et)) => et,
                Err(m) => {
                    diags.push(err("E_TABLE_OP", m, *span));
                    return;
                }
            };
            match operand_type(module, func, index) {
                Ok(Type::U32) => {}
                Ok(t) => diags.push(err(
                    "E_TYPE_MISMATCH",
                    format!("ColumnsWithAt index expects U32, got {:?}", t),
                    *span,
                )),
                Err(m) => diags.push(err("E_TYPE_MISMATCH", m, *span)),
            }
            let expected_ret = if let Some(d) = dst {
                match place_type(module, func, d) {
                    Ok((t, _)) => t,
                    Err(m) => {
                        diags.push(err("E_BAD_PLACE", m, *span));
                        return;
                    }
                }
            } else {
                Type::Unit
            };
            verify_table_callback(
                module,
                func,
                *callback,
                &[Type::Ref { mutable: *mutable, inner: Box::new(elem_ty) }],
                extra_args,
                &expected_ret,
                "ColumnsWithAt",
                *span,
                diags,
            );
        }
        Statement::Swap { a, b, span } => {
            let ta = match place_type(module, func, a) {
                Ok((t, is_mut)) => {
                    if !is_mut {
                        diags.push(err("E_MUTABILITY", "Swap left place is not mutable".into(), *span));
                    }
                    t
                }
                Err(m) => {
                    diags.push(err("E_BAD_PLACE", m, *span));
                    return;
                }
            };
            let tb = match place_type(module, func, b) {
                Ok((t, is_mut)) => {
                    if !is_mut {
                        diags.push(err("E_MUTABILITY", "Swap right place is not mutable".into(), *span));
                    }
                    t
                }
                Err(m) => {
                    diags.push(err("E_BAD_PLACE", m, *span));
                    return;
                }
            };
            if ta != tb {
                diags.push(err(
                    "E_TYPE_MISMATCH",
                    format!("Swap expects matching types, got {} and {}", type_name(module, &ta), type_name(module, &tb)),
                    *span,
                ));
            }
        }
        Statement::TablePairMut {
            table,
            handle_a,
            handle_b,
            callback,
            extra_args,
            span,
        } => {
            let elem_ty = match check_table_place(module, func, table, true) {
                Ok((_, et)) => et,
                Err(m) => {
                    diags.push(err("E_TABLE_OP", m, *span));
                    return;
                }
            };
            check_table_handle(module, func, table, handle_a, *span, diags);
            check_table_handle(module, func, table, handle_b, *span, diags);
            let mut_ref = Type::Ref {
                mutable: true,
                inner: Box::new(elem_ty),
            };
            verify_table_callback(
                module,
                func,
                *callback,
                &[mut_ref.clone(), mut_ref],
                extra_args,
                &Type::Unit,
                "TablePairMut",
                *span,
                diags,
            );
        }
        Statement::TableForEachPairMut {
            table,
            callback,
            extra_args,
            span,
        } => {
            let elem_ty = match check_table_place(module, func, table, true) {
                Ok((_, et)) => et,
                Err(m) => {
                    diags.push(err("E_TABLE_OP", m, *span));
                    return;
                }
            };
            let mut_ref = Type::Ref {
                mutable: true,
                inner: Box::new(elem_ty),
            };
            verify_table_callback(
                module,
                func,
                *callback,
                &[mut_ref.clone(), mut_ref],
                extra_args,
                &Type::Unit,
                "TableForEachPairMut",
                *span,
                diags,
            );
        }
        Statement::CapabilityCall {
            cap,
            method,
            args,
            dst,
            span,
        } => {
            if !func.needs.contains(cap) {
                diags.push(err(
                    "E_MISSING_CAPABILITY",
                    format!(
                        "capability call `{}.{}` requires `uses {{ {} }}` on function `{}`",
                        cap, method, cap, func.name
                    ),
                    *span,
                ));
            }
            for a in args {
                if let Err(m) = operand_type(module, func, a) {
                    diags.push(err("E_TYPE_MISMATCH", m, *span));
                }
            }
            if let Some(d) = dst {
                if let Err(m) = place_type(module, func, d) {
                    diags.push(err("E_BAD_PLACE", m, *span));
                }
            }
        }
        Statement::Print {
            format,
            value,
            span,
            ..
        } => match (format, value) {
            (crate::ir::PrintFormat::Empty, None) => {}
            (crate::ir::PrintFormat::Empty, Some(_)) => {
                diags.push(err("E_TYPE_MISMATCH", "empty print must not carry an operand".to_owned(), *span));
            }
            (_, None) => {
                diags.push(err("E_TYPE_MISMATCH", "print format requires an operand".to_owned(), *span));
            }
            (fmt, Some(op)) => match operand_type(module, func, op) {
                Ok(ty) => {
                    let ok = match fmt {
                        crate::ir::PrintFormat::Empty => false,
                        crate::ir::PrintFormat::Str => {
                            matches!(&ty, Type::Slice { elem, .. } if **elem == Type::U32)
                                || matches!(&ty, Type::Ref { inner, .. } if matches!(inner.as_ref(), Type::Slice { elem, .. } if **elem == Type::U32))
                        }
                        crate::ir::PrintFormat::String => {
                            matches!(&ty, Type::Ref { mutable: false, inner } if matches!(inner.as_ref(), Type::Table(_)))
                                || matches!(&ty, Type::Table(_))
                        }
                        crate::ir::PrintFormat::Bool => ty == Type::Bool,
                        crate::ir::PrintFormat::Signed => matches!(ty, Type::I32 | Type::I64),
                        crate::ir::PrintFormat::Unsigned => matches!(ty, Type::U32 | Type::U64),
                        crate::ir::PrintFormat::F32 => ty == Type::F32,
                        crate::ir::PrintFormat::F64 => ty == Type::F64,
                    };
                    if !ok {
                        diags.push(err(
                            "E_TYPE_MISMATCH",
                            format!("print format `{fmt:?}` incompatible with operand type `{ty:?}`"),
                            *span,
                        ));
                    }
                }
                Err(m) => diags.push(err("E_TYPE_MISMATCH", m, *span)),
            },
        },
        Statement::Drop { place, span } => {
            if let Err(m) = place_type(module, func, place) {
                diags.push(err("E_BAD_PLACE", m, *span));
            }
        }
        Statement::StorageLive { local, span } | Statement::StorageDead { local, span } => {
            if local.index() >= func.locals.len() {
                diags.push(err("E_BAD_PLACE", format!("invalid local {:?}", local), *span));
            }
        }
        Statement::Assert { cond, span, .. } => match operand_type(module, func, cond) {
            Ok(Type::Bool) => {}
            Ok(t) => diags.push(err(
                "E_TYPE_MISMATCH",
                format!("Assert condition expects Bool, got {:?}", t),
                *span,
            )),
            Err(m) => diags.push(err("E_TYPE_MISMATCH", m, *span)),
        },
        Statement::Nop { .. } => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn verify_table_callback(
    module: &Module,
    func: &Function,
    callback: FuncId,
    fixed_params: &[Type],
    extra_args: &[Operand],
    expected_ret: &Type,
    op_name: &str,
    span: crate::span::Span,
    diags: &mut Vec<MirDiagnostic>,
) {
    let err = |code: &'static str, msg: String| {
        MirDiagnostic::error(code, msg, span).with_func(&func.name)
    };
    let Some(cb) = module.functions.get(callback.index()) else {
        diags.push(err("E_BAD_FUNC_ID", format!("{} callback {:?} does not exist", op_name, callback)));
        return;
    };
    if !cb.needs.is_subset_of(&func.needs) {
        diags.push(err(
            "E_MISSING_CAPABILITY",
            format!(
                "{} callback `{}` needs {:?}, which caller `{}` does not declare",
                op_name, cb.name, cb.needs.caps, func.name
            ),
        ));
    }
    let expected_len = fixed_params.len() + extra_args.len();
    if cb.param_count != expected_len {
        diags.push(err(
            "E_TYPE_MISMATCH",
            format!(
                "{} callback `{}` takes {} params, expected {}",
                op_name, cb.name, cb.param_count, expected_len
            ),
        ));
        return;
    }
    for (i, fp) in fixed_params.iter().enumerate() {
        if cb.locals[i].ty != *fp {
            diags.push(err(
                "E_TYPE_MISMATCH",
                format!(
                    "{} callback `{}` param {} expected {:?}, got {:?}",
                    op_name, cb.name, i, fp, cb.locals[i].ty
                ),
            ));
        }
    }
    for (i, ea) in extra_args.iter().enumerate() {
        let p_idx = fixed_params.len() + i;
        match operand_type(module, func, ea) {
            Ok(t) if t == cb.locals[p_idx].ty => {}
            Ok(t) => diags.push(err(
                "E_TYPE_MISMATCH",
                format!(
                    "{} extra arg {} has type {:?}, callback expects {:?}",
                    op_name, i, t, cb.locals[p_idx].ty
                ),
            )),
            Err(m) => diags.push(err("E_TYPE_MISMATCH", m)),
        }
    }
    if cb.ret_ty != *expected_ret {
        diags.push(err(
            "E_TYPE_MISMATCH",
            format!(
                "{} callback `{}` must return {:?}, got {:?}",
                op_name, cb.name, expected_ret, cb.ret_ty
            ),
        ));
    }
}

fn check_table_place(
    module: &Module,
    func: &Function,
    table: &Place,
    need_mut: bool,
) -> Result<(crate::types::ElemTypeId, Type), String> {
    let (ty, is_mut) = place_type(module, func, table)?;
    let Type::Table(etid) = ty else {
        return Err(format!("expected Table type, got {:?}", ty));
    };
    if need_mut && !is_mut {
        return Err(format!("table place {:?} is not mutable", table));
    }
    let tt = module
        .table_types
        .get(etid.index())
        .ok_or_else(|| format!("unknown table element type {:?}", etid))?;
    Ok((etid, tt.elem_ty.clone()))
}

fn check_columns_place(
    module: &Module,
    func: &Function,
    columns: &Place,
    need_mut: bool,
) -> Result<(crate::types::ElemTypeId, Type), String> {
    let (ty, is_mut) = place_type(module, func, columns)?;
    let Type::Columns(etid) = ty else {
        return Err(format!("expected Columns type, got {:?}", ty));
    };
    if need_mut && !is_mut {
        return Err(format!("columns place {:?} is not mutable", columns));
    }
    let tt = module
        .table_types
        .get(etid.index())
        .ok_or_else(|| format!("unknown columns element type {:?}", etid))?;
    if tt.buffer.is_some() {
        return Err(format!("columns element type {:?} cannot be a contiguous buffer", etid));
    }
    Ok((etid, tt.elem_ty.clone()))
}

fn check_table_handle(
    module: &Module,
    func: &Function,
    table: &Place,
    handle: &Operand,
    span: crate::span::Span,
    diags: &mut Vec<MirDiagnostic>,
) {
    let Ok((etid, _)) = check_table_place(module, func, table, false) else {
        return;
    };
    match operand_type(module, func, handle) {
        Ok(Type::Handle(tid)) => {
            if let Some(tdef) = module.tables.get(tid.index()) {
                if tdef.elem_type != etid {
                    diags.push(
                        MirDiagnostic::error(
                            "E_WRONG_TABLE_HANDLE",
                            format!(
                                "handle {:?} is for elem type {:?}, but table has elem type {:?}",
                                tid, tdef.elem_type, etid
                            ),
                            span,
                        )
                        .with_func(&func.name),
                    );
                }
            } else {
                diags.push(
                    MirDiagnostic::error(
                        "E_WRONG_TABLE_HANDLE",
                        format!("handle references invalid table id {:?}", tid),
                        span,
                    )
                    .with_func(&func.name),
                );
            }
        }
        Ok(t) => diags.push(
            MirDiagnostic::error(
                "E_TYPE_MISMATCH",
                format!("expected Handle type, got {:?}", t),
                span,
            )
            .with_func(&func.name),
        ),
        Err(m) => diags.push(
            MirDiagnostic::error("E_TYPE_MISMATCH", m, span).with_func(&func.name),
        ),
    }
}

fn rvalue_type(module: &Module, func: &Function, rv: &Rvalue, span: crate::span::Span) -> Result<Type, String> {
    match rv {
        Rvalue::Use(op) => operand_type(module, func, op),
        Rvalue::Borrow { mutable, place } => {
            let (ty, place_mut) = place_type(module, func, place)?;
            if *mutable && !place_mut {
                return Err(format!(
                    "cannot take mutable borrow of immutable place {:?}",
                    place
                ));
            }
            Ok(Type::Ref {
                mutable: *mutable,
                inner: Box::new(ty),
            })
        }
        Rvalue::BinaryOp { op, lhs, rhs } => {
            let lt = operand_type(module, func, lhs)?;
            let rt = operand_type(module, func, rhs)?;
            check_binop(module, *op, &lt, &rt)
        }
        Rvalue::UnaryOp { op, operand } => {
            let t = operand_type(module, func, operand)?;
            check_unop(module, *op, &t)
        }
        Rvalue::Cast { kind, operand } => {
            let t = operand_type(module, func, operand)?;
            check_cast(module, *kind, &t)
        }
        Rvalue::Aggregate { kind, operands } => match kind {
            AggregateKind::Struct(sid) => {
                let s = module
                    .structs
                    .get(sid.index())
                    .ok_or_else(|| format!("invalid struct {:?}", sid))?;
                if operands.len() != s.fields.len() {
                    return Err(format!(
                        "struct `{}` expects {} fields, got {}",
                        s.name,
                        s.fields.len(),
                        operands.len()
                    ));
                }
                for (i, (op, f)) in operands.iter().zip(&s.fields).enumerate() {
                    let ot = operand_type(module, func, op)?;
                    if ot != f.ty {
                        return Err(format!(
                            "struct `{}` field {} (`{}`) expects {}, got {}",
                            s.name, i, f.name, type_name(module, &f.ty), type_name(module, &ot)
                        ));
                    }
                }
                Ok(Type::Struct(*sid))
            }
            AggregateKind::Enum { enum_id, variant } => {
                let e = module
                    .enums
                    .get(enum_id.index())
                    .ok_or_else(|| format!("invalid enum {:?}", enum_id))?;
                let v = e
                    .variants
                    .get(*variant as usize)
                    .ok_or_else(|| format!("enum `{}` has no variant {}", e.name, variant))?;
                if operands.len() != v.payload.len() {
                    return Err(format!(
                        "enum `{}::{}` expects {} args, got {}",
                        e.name,
                        v.name,
                        v.payload.len(),
                        operands.len()
                    ));
                }
                for (op, expected) in operands.iter().zip(&v.payload) {
                    let ot = operand_type(module, func, op)?;
                    if ot != *expected {
                        return Err(format!(
                            "enum `{}::{}` expects {}, got {}",
                            e.name, v.name, type_name(module, expected), type_name(module, &ot)
                        ));
                    }
                }
                Ok(Type::Enum(*enum_id))
            }
            AggregateKind::Tuple => {
                let mut tys = Vec::with_capacity(operands.len());
                for op in operands {
                    tys.push(operand_type(module, func, op)?);
                }
                Ok(Type::Tuple(tys))
            }
            AggregateKind::Array(elem_ty) => {
                for op in operands {
                    let ot = operand_type(module, func, op)?;
                    if ot != *elem_ty {
                        return Err(format!(
                            "array element expects {}, got {}",
                            type_name(module, elem_ty), type_name(module, &ot)
                        ));
                    }
                }
                Ok(Type::Array(Box::new(elem_ty.clone()), operands.len() as u32))
            }
            AggregateKind::Vec2 | AggregateKind::Vec3 | AggregateKind::Vec4 | AggregateKind::Mat4 => {
                let (expected_len, out_ty) = match kind {
                    AggregateKind::Vec2 => (2, Type::Vec2),
                    AggregateKind::Vec3 => (3, Type::Vec3),
                    AggregateKind::Vec4 => (4, Type::Vec4),
                    AggregateKind::Mat4 => (16, Type::Mat4),
                    _ => unreachable!(),
                };
                if operands.len() != expected_len {
                    return Err(format!(
                        "{:?} expects {} f32 components, got {}",
                        out_ty,
                        expected_len,
                        operands.len()
                    ));
                }
                for op in operands {
                    let ot = operand_type(module, func, op)?;
                    if ot != Type::F32 {
                        return Err(format!(
                            "{:?} component expects F32, got {:?}",
                            out_ty, ot
                        ));
                    }
                }
                Ok(out_ty)
            }
        },
        Rvalue::EnumTag(place) => {
            let (ty, _) = place_type(module, func, place)?;
            if matches!(ty, Type::Enum(_)) {
                Ok(Type::U32)
            } else {
                Err(format!("EnumTag expects Enum, got {:?}", ty))
            }
        }
        Rvalue::StaticBytes(bytes) => {
            if bytes.len() > u32::MAX as usize {
                return Err("static bytes exceed the slice length limit".into());
            }
            // Both str and [u8] use a slice of U32 carriers. Only embed
            // assignments have binary provenance in the module's asset map.
            if !module.embedded_assets.contains_key(&span) && std::str::from_utf8(bytes).is_err() {
                return Err("expected valid UTF-8 for static text".into());
            }
            Ok(Type::Slice { mutable: false, elem: Box::new(Type::U32) })
        }
        Rvalue::Subslice { place, start, end, mutable } => {
            let (ty, writable) = place_type(module, func, place)?;
            if *mutable && (!writable || matches!(ty, Type::Slice { mutable: false, .. })) {
                return Err("cannot split immutable storage mutably".into());
            }
            for bound in [start, end] {
                if operand_type(module, func, bound)? != Type::U64 {
                    return Err("subslice bounds must be u64".into());
                }
            }
            match ty {
                Type::Array(elem, _) | Type::Slice { elem, .. } => Ok(Type::Slice { elem, mutable: *mutable }),
                _ => Err("subslice expects array or slice".into()),
            }
        }
        Rvalue::Len(place) => {
            let (ty, _) = place_type(module, func, place)?;
            if matches!(ty, Type::Array(..) | Type::Slice { .. } | Type::Table(_) | Type::Columns(_) | Type::ColumnsView { .. }) {
                Ok(Type::U32)
            } else {
                Err(format!("Len expects Array/Slice/Table/Columns, got {:?}", ty))
            }
        }
        Rvalue::ReadGlobal(gid) => {
            let g = module
                .globals
                .get(gid.index())
                .ok_or_else(|| format!("invalid global {:?}", gid))?;
            Ok(g.ty.clone())
        }
        Rvalue::TableNew { table_id, capacity } => {
            let tdef = module
                .tables
                .get(table_id.index())
                .ok_or_else(|| format!("invalid table id {:?}", table_id))?;
            let ct = operand_type(module, func, capacity)?;
            if ct != Type::U32 {
                return Err(format!("TableNew capacity expects U32, got {:?}", ct));
            }
            Ok(Type::Table(tdef.elem_type))
        }
        Rvalue::SliceOffset { base, sub } => {
            let bty = place_type(module, func, base)?;
            let sty = place_type(module, func, sub)?;
            fn elem_of(t: &Type) -> Result<&Type, String> {
                match t {
                    Type::Slice { elem, .. } | Type::Array(elem, _) => Ok(elem.as_ref()),
                    other => Err(format!("SliceOffset expects slice or array, got {:?}", other)),
                }
            }
            let be = elem_of(&bty.0)?;
            let se = elem_of(&sty.0)?;
            if be != se {
                return Err(format!("SliceOffset element mismatch: {:?} vs {:?}", be, se));
            }
            Ok(Type::U64)
        }
        Rvalue::FreezeBuffer { table } => {
            let (id, elem) = check_table_place(module, func, table, false)?;
            if module.table_types[id.index()].buffer.is_none() {
                return Err("FreezeBuffer requires contiguous buffer elements".into());
            }
            Ok(Type::Slice { mutable: false, elem: Box::new(elem) })
        }
        Rvalue::BufferView { table, mutable } => {
            let (id, elem) = check_table_place(module, func, table, *mutable)?;
            if module.table_types[id.index()].buffer.is_none() {
                return Err("a slice requires contiguous buffer elements".into());
            }
            Ok(Type::Slice { mutable: *mutable, elem: Box::new(elem) })
        }
        Rvalue::TableLen { table } => {
            check_table_place(module, func, table, false)?;
            Ok(Type::U32)
        }
        Rvalue::TableContains { table, handle } => {
            let (etid, _) = check_table_place(module, func, table, false)?;
            check_handle_matches(module, handle, func, etid)?;
            Ok(Type::Bool)
        }
        Rvalue::TableInsert { table, value } => {
            let (etid, elem_ty) = check_table_place(module, func, table, true)?;
            let vt = operand_type(module, func, value)?;
            if vt != elem_ty {
                return Err(format!("TableInsert expects {:?}, got {:?}", elem_ty, vt));
            }
            let tid = module
                .tables
                .iter()
                .find(|t| t.elem_type == etid)
                .map(|t| t.id)
                .ok_or_else(|| format!("no TableDef registered for elem type {:?}", etid))?;
            Ok(Type::Handle(tid))
        }
        Rvalue::TableTryInsert {
            table,
            value,
            result_enum,
        } => {
            let (etid, elem_ty) = check_table_place(module, func, table, true)?;
            let vt = operand_type(module, func, value)?;
            if vt != elem_ty {
                return Err(format!("TableTryInsert expects {:?}, got {:?}", elem_ty, vt));
            }
            let tid = module
                .tables
                .iter()
                .find(|t| t.elem_type == etid)
                .map(|t| t.id)
                .ok_or_else(|| format!("no TableDef registered for elem type {:?}", etid))?;
            let edef = module
                .enums
                .get(result_enum.index())
                .ok_or_else(|| format!("invalid result_enum {:?}", result_enum))?;
            if edef.variants.len() < 2
                || edef.variants[0].payload.as_slice() != [Type::Handle(tid)]
            {
                return Err(format!(
                    "TableTryInsert result_enum `{}` must have variant 0 payload [Handle({:?})] and variant 1 for capacity error",
                    edef.name, tid
                ));
            }
            Ok(Type::Enum(*result_enum))
        }
        Rvalue::TableGet { table, handle } => {
            let (etid, elem_ty) = check_table_place(module, func, table, false)?;
            check_handle_matches(module, handle, func, etid)?;
            Ok(elem_ty)
        }
        Rvalue::TableGetMut { table, handle } => {
            let (etid, elem_ty) = check_table_place(module, func, table, true)?;
            check_handle_matches(module, handle, func, etid)?;
            Ok(Type::Ref {
                mutable: true,
                inner: Box::new(elem_ty),
            })
        }
        Rvalue::TableGetAt { table, dense_index } => {
            let (_, elem_ty) = check_table_place(module, func, table, false)?;
            let it = operand_type(module, func, dense_index)?;
            if it != Type::U32 {
                return Err(format!("TableGetAt index expects U32, got {:?}", it));
            }
            Ok(elem_ty)
        }
        Rvalue::TableHandleAt { table, dense_index } => {
            let (etid, _) = check_table_place(module, func, table, false)?;
            let it = operand_type(module, func, dense_index)?;
            if it != Type::U32 {
                return Err(format!("TableHandleAt index expects U32, got {:?}", it));
            }
            let tid = module
                .tables
                .iter()
                .find(|t| t.elem_type == etid)
                .map(|t| t.id)
                .ok_or_else(|| format!("no TableDef registered for elem type {:?}", etid))?;
            Ok(Type::Handle(tid))
        }
        Rvalue::ColumnsNew { elem_type, capacity } => {
            let Some(tt) = module.table_types.get(elem_type.index()) else {
                return Err(format!("invalid columns elem type {:?}", elem_type));
            };
            if tt.buffer.is_some() {
                return Err(format!("columns elem type {:?} cannot be a contiguous buffer", elem_type));
            }
            let ct = operand_type(module, func, capacity)?;
            if ct != Type::U32 {
                return Err(format!("ColumnsNew capacity expects U32, got {:?}", ct));
            }
            Ok(Type::Columns(*elem_type))
        }
        Rvalue::ColumnsLen { columns } | Rvalue::ColumnsCap { columns } => {
            check_columns_place(module, func, columns, false)?;
            Ok(Type::U32)
        }
        Rvalue::ColumnsTryPush { columns, value, result_enum } => {
            let (_, elem_ty) = check_columns_place(module, func, columns, true)?;
            let vt = operand_type(module, func, value)?;
            if vt != elem_ty {
                return Err(format!("ColumnsTryPush expects {:?}, got {:?}", elem_ty, vt));
            }
            let edef = module
                .enums
                .get(result_enum.index())
                .ok_or_else(|| format!("invalid result_enum {:?}", result_enum))?;
            if edef.variants.len() < 2 || edef.variants[0].payload.as_slice() != [Type::Unit] {
                return Err(format!(
                    "ColumnsTryPush result_enum `{}` must have variant 0 payload [Unit] and variant 1 for capacity error",
                    edef.name
                ));
            }
            Ok(Type::Enum(*result_enum))
        }
        Rvalue::ColumnsGetAt { columns, index } => {
            let (_, elem_ty) = check_columns_place(module, func, columns, false)?;
            let it = operand_type(module, func, index)?;
            if it != Type::U32 {
                return Err(format!("ColumnsGetAt index expects U32, got {:?}", it));
            }
            Ok(elem_ty)
        }
        Rvalue::ColumnsProject { columns, fields, mutable } => {
            let (etid, elem_ty) = check_columns_place(module, func, columns, *mutable)?;
            let cols = module.soa_columns_for(&elem_ty);
            let mut seen = HashSet::new();
            for &fi in fields {
                if (fi as usize) >= cols.len() {
                    return Err(format!("ColumnsProject field index {} out of range ({})", fi, cols.len()));
                }
                if !seen.insert(fi) {
                    return Err(format!("ColumnsProject duplicate field index {}", fi));
                }
            }
            Ok(Type::ColumnsView {
                mutable: *mutable,
                elem_type: etid,
                fields: fields.clone(),
            })
        }
        Rvalue::ColumnsViewLen { view } => {
            let (ty, _) = place_type(module, func, view)?;
            if matches!(ty, Type::ColumnsView { .. }) {
                Ok(Type::U32)
            } else {
                Err(format!("ColumnsViewLen expects ColumnsView, got {:?}", ty))
            }
        }
        Rvalue::ColumnsViewField { view, field_pos } => {
            let (ty, _) = place_type(module, func, view)?;
            let Type::ColumnsView { mutable, elem_type, fields } = ty else {
                return Err(format!("ColumnsViewField expects ColumnsView, got {:?}", ty));
            };
            let Some(&fi) = fields.get(*field_pos as usize) else {
                return Err(format!("ColumnsViewField pos {} out of range ({})", field_pos, fields.len()));
            };
            let elem_ty = &module.table_types[elem_type.index()].elem_ty;
            let cols = module.soa_columns_for(elem_ty);
            let Some((_, col_ty)) = cols.get(fi as usize) else {
                return Err(format!("ColumnsViewField column {} out of range", fi));
            };
            Ok(Type::Slice {
                mutable,
                elem: Box::new(col_ty.clone()),
            })
        }
        Rvalue::TableIntoColumns { table } => {
            let (etid, _) = check_table_place(module, func, table, false)?;
            if module.table_types[etid.index()].buffer.is_some() {
                return Err("TableIntoColumns cannot convert a contiguous buffer".into());
            }
            Ok(Type::Columns(etid))
        }
        Rvalue::ColumnsIntoTable { columns, table_id } => {
            let (etid, _) = check_columns_place(module, func, columns, false)?;
            let tdef = module
                .tables
                .get(table_id.index())
                .ok_or_else(|| format!("invalid table id {:?}", table_id))?;
            if tdef.elem_type != etid {
                return Err(format!(
                    "ColumnsIntoTable table {:?} (elem {:?}) does not match columns elem {:?}",
                    table_id, tdef.elem_type, etid
                ));
            }
            Ok(Type::Table(etid))
        }
        Rvalue::Alloc { ty, count } => {
            let ct = operand_type(module, func, count)?;
            if ct != Type::U32 {
                return Err(format!("Alloc count expects U32, got {:?}", ct));
            }
            if ty.is_scoped_borrow() {
                return Err(format!("cannot Alloc non-escaping borrow type {:?}", ty));
            }
            Ok(Type::Ref {
                mutable: true,
                inner: Box::new(ty.clone()),
            })
        }
    }
}

fn check_handle_matches(
    module: &Module,
    handle: &Operand,
    func: &Function,
    etid: crate::types::ElemTypeId,
) -> Result<(), String> {
    let ht = operand_type(module, func, handle)?;
    match ht {
        Type::Handle(tid) => {
            let tdef = module
                .tables
                .get(tid.index())
                .ok_or_else(|| format!("invalid handle table id {:?}", tid))?;
            if tdef.elem_type != etid {
                return Err(format!(
                    "handle for table {:?} (elem {:?}) cannot access table of elem {:?}",
                    tid, tdef.elem_type, etid
                ));
            }
            Ok(())
        }
        other => Err(format!("expected Handle, got {:?}", other)),
    }
}

// Keep internal slot numbers out of source-facing operand diagnostics.
// Limit expansion because a malformed table definition may reference itself.
fn type_name(module: &Module, ty: &Type) -> String {
    fn label(module: &Module, ty: &Type, depth: usize) -> String {
        if depth == 0 {
            return "…".to_owned();
        }
        let nested = |ty: &Type| label(module, ty, depth - 1);
        match ty {
            Type::Unit => "()".to_owned(),
            Type::Struct(id) => module
                .structs
                .get(id.index())
                .map_or_else(|| "struct".to_owned(), |s| s.name.clone()),
            Type::Enum(id) => module
                .enums
                .get(id.index())
                .map_or_else(|| "enum".to_owned(), |e| e.name.clone()),
            Type::Table(id) | Type::Columns(id) | Type::ColumnsView { elem_type: id, .. } => {
                let Some(def) = module.table_types.get(id.index()) else {
                    return "collection".to_owned();
                };
                let kind = match ty {
                    Type::Table(_) if def.buffer.is_some() => "Vec",
                    Type::Table(_) => "table",
                    Type::Columns(_) => "columns",
                    _ => "columns view",
                };
                format!("{kind}<{}>", nested(&def.elem_ty))
            }
            Type::Array(elem, n) => format!("[{}; {n}]", nested(elem)),
            Type::Tuple(items) => format!(
                "({})",
                items.iter().map(nested).collect::<Vec<_>>().join(", ")
            ),
            Type::Slice { mutable, elem } => {
                format!("{}[{}]", if *mutable { "mut " } else { "" }, nested(elem))
            }
            Type::Ref { mutable, inner } => format!(
                "{} {}",
                if *mutable { "mut" } else { "view" },
                nested(inner)
            ),
            Type::Handle(_) => "handle".to_owned(),
            Type::Func(_) => "fn".to_owned(),
            _ => format!("{ty:?}").to_lowercase(),
        }
    }
    label(module, ty, 8)
}

fn check_binop(module: &Module, op: BinOp, lt: &Type, rt: &Type) -> Result<Type, String> {
    let mismatch = |expected: &str| Err(format!(
        "{op:?} expects {expected}, got {} and {}",
        type_name(module, lt), type_name(module, rt),
    ));
    match op {
        BinOp::CheckedAdd
        | BinOp::CheckedSub
        | BinOp::CheckedMul
        | BinOp::CheckedDiv
        | BinOp::CheckedRem
        | BinOp::WrapAdd
        | BinOp::WrapSub
        | BinOp::WrapMul
        | BinOp::SatAdd
        | BinOp::SatSub
        | BinOp::SatMul
        | BinOp::BitAnd
        | BinOp::BitOr
        | BinOp::BitXor => {
            if lt == rt && lt.is_int() {
                Ok(lt.clone())
            } else {
                mismatch("matching integer operands")
            }
        }
        BinOp::Shl | BinOp::Shr => {
            if lt.is_int() && *rt == Type::U32 {
                Ok(lt.clone())
            } else {
                mismatch("(int, U32)")
            }
        }
        BinOp::FAdd | BinOp::FSub | BinOp::FMul | BinOp::FDiv | BinOp::FRem | BinOp::FMin | BinOp::FMax | BinOp::FPow | BinOp::FAtan2 => {
            if lt == rt && lt.is_float() {
                Ok(lt.clone())
            } else {
                mismatch("matching float operands")
            }
        }
        BinOp::VecAdd | BinOp::VecSub | BinOp::VecMul | BinOp::VecDiv => {
            if lt == rt && lt.is_vec() {
                Ok(lt.clone())
            } else {
                mismatch("matching vec operands")
            }
        }
        BinOp::VecScale => {
            if lt.is_vec() && *rt == Type::F32 {
                Ok(lt.clone())
            } else {
                mismatch("(VecN, F32)")
            }
        }
        BinOp::VecDot => {
            if lt == rt && lt.is_vec() {
                Ok(Type::F32)
            } else {
                mismatch("matching vec operands")
            }
        }
        BinOp::VecCross => {
            if *lt == Type::Vec3 && *rt == Type::Vec3 {
                Ok(Type::Vec3)
            } else {
                mismatch("(Vec3, Vec3)")
            }
        }
        BinOp::MatVecMul => {
            if *lt == Type::Mat4 && *rt == Type::Vec4 {
                Ok(Type::Vec4)
            } else {
                mismatch("(Mat4, Vec4)")
            }
        }
        BinOp::MatMul => {
            if *lt == Type::Mat4 && *rt == Type::Mat4 {
                Ok(Type::Mat4)
            } else {
                mismatch("(Mat4, Mat4)")
            }
        }
        BinOp::Eq | BinOp::Ne => {
            if lt == rt && lt.is_scalar_comparable() {
                Ok(Type::Bool)
            } else {
                mismatch("two matching comparable values")
            }
        }
        BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
            if lt == rt && lt.is_ordered_scalar() {
                Ok(Type::Bool)
            } else {
                mismatch("two matching numbers")
            }
        }
        BinOp::And | BinOp::Or => {
            if *lt == Type::Bool && *rt == Type::Bool {
                Ok(Type::Bool)
            } else {
                mismatch("two `bool` values")
            }
        }
    }
}

fn check_unop(module: &Module, op: UnOp, t: &Type) -> Result<Type, String> {
    match op {
        UnOp::CheckedNeg | UnOp::WrapNeg => {
            if t.is_signed_int() || (op == UnOp::WrapNeg && t.is_int()) {
                Ok(t.clone())
            } else {
                Err(format!("{:?} expects integer type, got {}", op, type_name(module, t)))
            }
        }
        UnOp::FNeg | UnOp::FExp | UnOp::FLog | UnOp::FLog2 | UnOp::FTan
        | UnOp::FAbs | UnOp::FSqrt | UnOp::FFloor | UnOp::FCeil | UnOp::FRound | UnOp::FSin | UnOp::FCos => {
            if t.is_float() {
                Ok(t.clone())
            } else {
                Err(format!("{op:?} expects float, got {}", type_name(module, t)))
            }
        }
        UnOp::Not => {
            if *t == Type::Bool {
                Ok(Type::Bool)
            } else {
                Err(format!("`!` expects `bool`, got {}", type_name(module, t)))
            }
        }
        UnOp::CountOnes | UnOp::LeadingZeros | UnOp::TrailingZeros => {
            if t.is_unsigned_int() {
                Ok(t.clone())
            } else {
                Err(format!("{op:?} expects unsigned bits, got {}", type_name(module, t)))
            }
        }
        UnOp::BitNot => {
            if t.is_int() {
                Ok(t.clone())
            } else {
                Err(format!("BitNot expects integer, got {}", type_name(module, t)))
            }
        }
        UnOp::VecNeg | UnOp::VecNormalize => {
            if t.is_vec() {
                Ok(t.clone())
            } else {
                Err(format!("{:?} expects VecN, got {}", op, type_name(module, t)))
            }
        }
        UnOp::VecLen => {
            if t.is_vec() {
                Ok(Type::F32)
            } else {
                Err(format!("VecLen expects VecN, got {}", type_name(module, t)))
            }
        }
    }
}

fn check_cast(module: &Module, kind: CastKind, t: &Type) -> Result<Type, String> {
    let (src, dst) = match kind {
        CastKind::I32ToI64 => (Type::I32, Type::I64),
        CastKind::I64ToI32Checked | CastKind::I64ToI32Trunc => (Type::I64, Type::I32),
        CastKind::U32ToI64 => (Type::U32, Type::I64),
        CastKind::U32ToU64 => (Type::U32, Type::U64),
        CastKind::I64ToU64Checked => (Type::I64, Type::U64),
        CastKind::U64ToI64Checked => (Type::U64, Type::I64),
        CastKind::U64ToU32Checked => (Type::U64, Type::U32),
        CastKind::I32ToU32Checked | CastKind::I32ToU32Wrap => (Type::I32, Type::U32),
        CastKind::U32ToI32Checked | CastKind::U32ToI32Wrap => (Type::U32, Type::I32),
        CastKind::I32ToF32 => (Type::I32, Type::F32),
        CastKind::I32ToF64 => (Type::I32, Type::F64),
        CastKind::I64ToF32 => (Type::I64, Type::F32),
        CastKind::U64ToF32 => (Type::U64, Type::F32),
        CastKind::U64ToF64 => (Type::U64, Type::F64),
        CastKind::I64ToF64 => (Type::I64, Type::F64),
        CastKind::U32ToF32 => (Type::U32, Type::F32),
        CastKind::U32ToF64 => (Type::U32, Type::F64),
        CastKind::F32ToF64 => (Type::F32, Type::F64),
        CastKind::F64ToF32 => (Type::F64, Type::F32),
        CastKind::F32ToU32Checked => (Type::F32, Type::U32),
        CastKind::F64ToU32Checked => (Type::F64, Type::U32),
        CastKind::F32ToI32Checked => (Type::F32, Type::I32),
        CastKind::F64ToI64Checked => (Type::F64, Type::I64),
        CastKind::I64ToU64Wrap => (Type::I64, Type::U64),
        CastKind::U64ToI64Wrap => (Type::U64, Type::I64),
        CastKind::F32ToBits => (Type::F32, Type::U32),
        CastKind::F64ToBits => (Type::F64, Type::U64),
        CastKind::BitsToF32 => (Type::U32, Type::F32),
        CastKind::BitsToF64 => (Type::U64, Type::F64),
        CastKind::BoolToU32 => (Type::Bool, Type::U32),
        CastKind::U32ToBool => (Type::U32, Type::Bool),
    };
    if *t == src {
        Ok(dst)
    } else {
        Err(format!("cast {:?} expects {}, got {}", kind, type_name(module, &src), type_name(module, t)))
    }
}

fn verify_terminator(
    module: &Module,
    func: &Function,
    term: &Terminator,
    diags: &mut Vec<MirDiagnostic>,
) {
    let err = |code: &'static str, msg: String, span: crate::span::Span| {
        MirDiagnostic::error(code, msg, span).with_func(&func.name)
    };
    match term {
        Terminator::Goto(_) | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
        Terminator::Branch { cond, span, .. } => match operand_type(module, func, cond) {
            Ok(Type::Bool) => {}
            Ok(t) => diags.push(err(
                "E_TYPE_MISMATCH",
                format!("Branch condition expects Bool, got {:?}", t),
                *span,
            )),
            Err(m) => diags.push(err("E_TYPE_MISMATCH", m, *span)),
        },
        Terminator::SwitchInt {
            discr,
            targets,
            span,
            ..
        } => {
            match operand_type(module, func, discr) {
                Ok(t) if t.is_int() || t == Type::Bool => {}
                Ok(t) => diags.push(err(
                    "E_TYPE_MISMATCH",
                    format!("SwitchInt discr expects int or Bool, got {:?}", t),
                    *span,
                )),
                Err(m) => diags.push(err("E_TYPE_MISMATCH", m, *span)),
            }
            let mut seen = HashSet::new();
            for (val, _) in targets {
                if !seen.insert(*val) {
                    diags.push(err(
                        "E_BAD_SWITCH",
                        format!("duplicate SwitchInt case value {}", val),
                        *span,
                    ));
                }
            }
        }
        Terminator::Call {
            callee,
            args,
            dst,
            span,
            ..
        } => {
            let sig = match callee {
                Operand::FuncRef(fid) => {
                    let Some(target) = module.functions.get(fid.index()) else {
                        diags.push(err("E_BAD_FUNC_ID", format!("invalid callee {:?}", fid), *span));
                        return;
                    };
                    if !target.needs.is_subset_of(&func.needs) {
                        diags.push(err(
                            "E_MISSING_CAPABILITY",
                            format!(
                                "call to `{}` requires capabilities {:?}, caller `{}` has {:?}",
                                target.name, target.needs.caps, func.name, func.needs.caps
                            ),
                            *span,
                        ));
                    }
                    FuncSig {
                        params: target.param_locals().iter().map(|l| l.ty.clone()).collect(),
                        ret: target.ret_ty.clone(),
                    }
                }
                other => match operand_type(module, func, other) {
                    Ok(Type::Func(sid)) => match module.func_sigs.get(sid.index()) {
                        Some(s) => s.clone(),
                        None => {
                            diags.push(err("E_TYPE_MISMATCH", format!("invalid FuncSigId {:?}", sid), *span));
                            return;
                        }
                    },
                    Ok(t) => {
                        diags.push(err("E_TYPE_MISMATCH", format!("cannot call non-function {}", type_name(module, &t)), *span));
                        return;
                    }
                    Err(m) => {
                        diags.push(err("E_TYPE_MISMATCH", m, *span));
                        return;
                    }
                },
            };
            if args.len() != sig.params.len() {
                diags.push(err(
                    "E_TYPE_MISMATCH",
                    format!("call expects {} args, got {}", sig.params.len(), args.len()),
                    *span,
                ));
            } else {
                for (i, (a, pt)) in args.iter().zip(&sig.params).enumerate() {
                    match operand_type(module, func, a) {
                        Ok(at) if at == *pt => {}
                        Ok(at) => diags.push(err(
                            "E_TYPE_MISMATCH",
                            format!("call arg {} expects {}, got {}", i, type_name(module, pt), type_name(module, &at)),
                            *span,
                        )),
                        Err(m) => diags.push(err("E_TYPE_MISMATCH", m, *span)),
                    }
                }
            }
            if let Some(d) = dst {
                match place_type(module, func, d) {
                    Ok((dt, _)) if dt == sig.ret => {}
                    Ok((dt, _)) => diags.push(err(
                        "E_TYPE_MISMATCH",
                        format!("call dst expects {}, callee returns {}", type_name(module, &dt), type_name(module, &sig.ret)),
                        *span,
                    )),
                    Err(m) => diags.push(err("E_BAD_PLACE", m, *span)),
                }
            }
        }
        Terminator::Return { value, span } => match operand_type(module, func, value) {
            Ok(t) if t == func.ret_ty => {}
            Ok(t) => diags.push(err(
                "E_TYPE_MISMATCH",
                format!("return expects {}, got {}", type_name(module, &func.ret_ty), type_name(module, &t)),
                *span,
            )),
            Err(m) => diags.push(err("E_TYPE_MISMATCH", m, *span)),
        },
    }
}

#[cfg(test)]
mod operand_diagnostics {
    use super::*;
    use crate::{Span, StructDef};

    #[test]
    fn operand_errors_name_records_and_collections() {
        let mut module = Module::new("types");
        let id = module.add_struct(StructDef {
            id: StructId(0),
            name: "Record".to_owned(),
            fields: vec![],
            is_copy: false,
            is_world: false,
            span: Span::synthetic(),
        });
        let element = module.add_table_type("internal", Type::Struct(id));
        let error = check_binop(&module, BinOp::CheckedMul, &Type::Struct(id), &Type::Table(element))
            .expect_err("unsupported operands");
        assert!(error.contains("Record and table<Record>"), "{error}");
        assert!(!error.contains("Id("));
    }
}
