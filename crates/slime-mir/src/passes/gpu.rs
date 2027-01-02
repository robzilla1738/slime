use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use crate::ir::{Function, Module, Operand, Rvalue, Statement, Terminator};
use crate::layout::compute_struct_layout;
use crate::span::MirDiagnostic;
use crate::types::{FuncId, GpuStage, LayoutRule, LocalId, StructId, StructLayout, Type};

#[derive(Clone, Debug)]
pub struct GpuEntryReport {
    pub func_id: FuncId,
    pub name: String,
    pub stage: GpuStage,
    pub reachable_helpers: Vec<FuncId>,
}

#[derive(Clone, Debug, Default)]
pub struct GpuReport {
    pub entries: Vec<GpuEntryReport>,
    pub std140_layouts: Vec<StructLayout>,
    pub std430_layouts: Vec<StructLayout>,
}

/// Target capability profile controlling check-time GPU validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuTargetProfile {
    pub name: &'static str,
    pub native_i64: bool,
    pub native_f64: bool,
    pub allow_emulated_64: bool,
    pub allow_tagged_enums: bool,
    pub allow_closures_static: bool,
}

impl GpuTargetProfile {
    /// Strict v0.1 `@gpu` subset (no 64-bit, no enums) matching legacy `check_gpu`.
    pub const fn legacy_strict() -> Self {
        Self {
            name: "legacy-v0.1",
            native_i64: false,
            native_f64: false,
            allow_emulated_64: false,
            allow_tagged_enums: false,
            allow_closures_static: false,
        }
    }

    /// Standard WebGPU / Vulkan / Metal portable target using software 64-bit emulation.
    pub const fn portable_emulated_64() -> Self {
        Self {
            name: "portable-emulated-64",
            native_i64: false,
            native_f64: false,
            allow_emulated_64: true,
            allow_tagged_enums: true,
            allow_closures_static: true,
        }
    }

    /// Apple Metal profile (hardware 64-bit ints, software f64 emulation).
    pub const fn metal_apple() -> Self {
        Self {
            name: "apple-metal",
            native_i64: true,
            native_f64: false,
            allow_emulated_64: true,
            allow_tagged_enums: true,
            allow_closures_static: true,
        }
    }
}

fn is_gpu_legal_type_for(
    module: &Module,
    ty: &Type,
    allow_ref: bool,
    profile: GpuTargetProfile,
    visiting: &mut HashSet<StructId>,
    visiting_enum: &mut HashSet<crate::types::EnumId>,
) -> Result<(&'static str, String), (&'static str, String)> {
    match ty {
        Type::Unit | Type::Bool | Type::I32 | Type::U32 | Type::F32 => Ok(("", String::new())),
        Type::Vec2 | Type::Vec3 | Type::Vec4 | Type::Mat4 => Ok(("", String::new())),
        Type::I64 | Type::U64 => {
            if profile.native_i64 || profile.allow_emulated_64 {
                Ok(("", String::new()))
            } else {
                Err((
                    "native_i64",
                    format!("64-bit scalar {:?} requires missing chip feature `native_i64` (or emulated 64-bit lowering)", ty),
                ))
            }
        }
        Type::F64 => {
            if profile.native_f64 || profile.allow_emulated_64 {
                Ok(("", String::new()))
            } else {
                Err((
                    "native_f64",
                    format!("64-bit scalar {:?} requires missing chip feature `native_f64` (or emulated 64-bit lowering)", ty),
                ))
            }
        }
        Type::Table(_) | Type::Columns(_) | Type::ColumnsView { .. } | Type::Handle(_) => {
            Err((
                "host_table_handle",
                format!("host table/columns/handle type {:?} is not legal inside @gpu code (bind SoA column views instead)", ty),
            ))
        }
        Type::Slice { .. } => Err((
            "unsized_slice",
            format!("type {:?} is not legal inside @gpu code (missing feature: unsized_slice)", ty),
        )),
        Type::Func(_) => {
            if profile.allow_closures_static && allow_ref {
                Ok(("", String::new()))
            } else {
                Err((
                    "indirect_calls",
                    format!("function value {:?} is not legal inside @gpu code (missing feature: indirect_calls)", ty),
                ))
            }
        }
        Type::Enum(eid) => {
            if !profile.allow_tagged_enums {
                return Err((
                    "tagged_enums",
                    format!("tagged enum {:?} is not supported in v0.1 @gpu subset", ty),
                ));
            }
            if !visiting_enum.insert(*eid) {
                return Err((
                    "recursive_enum",
                    format!("recursive enum {:?} is illegal in @gpu code (missing feature: heap_allocation)", eid),
                ));
            }
            let res = if let Some(e) = module.enums.get(eid.index()) {
                let mut r = Ok(("", String::new()));
                'outer: for v in &e.variants {
                    for p in &v.payload {
                        if let Err((feat, msg)) = is_gpu_legal_type_for(module, p, false, profile, visiting, visiting_enum) {
                            r = Err((feat, format!("enum `{}` variant `{}`: {msg}", e.name, v.name)));
                            break 'outer;
                        }
                    }
                }
                r
            } else {
                Err(("invalid_type", format!("invalid enum {:?}", eid)))
            };
            visiting_enum.remove(eid);
            res
        }
        Type::Ref { inner, .. } => {
            if allow_ref {
                is_gpu_legal_type_for(module, inner, false, profile, visiting, visiting_enum)
            } else {
                Err((
                    "nested_reference",
                    format!("nested/value reference {:?} is not legal inside @gpu code", ty),
                ))
            }
        }
        Type::Array(elem, _) => is_gpu_legal_type_for(module, elem, false, profile, visiting, visiting_enum),
        Type::Tuple(elems) => {
            for e in elems {
                is_gpu_legal_type_for(module, e, false, profile, visiting, visiting_enum)?;
            }
            Ok(("", String::new()))
        }
        Type::Struct(sid) => {
            if module.shared_structs.contains_key(sid) || module.once_lock_structs.contains_key(sid) {
                return Err((
                    "shared_heap_pointer",
                    format!("Shared<T> struct {:?} is not legal inside @gpu code (missing feature: heap_allocation)", sid),
                ));
            }
            if module.fat_ptr_structs.contains_key(sid) {
                return Err((
                    "dynamic_dispatch",
                    format!("dyn/closure fat-pointer struct {:?} is not legal inside @gpu code (missing feature: indirect_calls)", sid),
                ));
            }
            if !visiting.insert(*sid) {
                return Err((
                    "recursive_struct",
                    format!("recursive struct {:?} is illegal in @gpu code (missing feature: heap_allocation)", sid),
                ));
            }
            let res = if let Some(s) = module.structs.get(sid.index()) {
                let mut r = Ok(("", String::new()));
                for f in &s.fields {
                    if let Err((feat, msg)) = is_gpu_legal_type_for(module, &f.ty, false, profile, visiting, visiting_enum) {
                        r = Err((feat, format!("struct `{}` field `{}`: {}", s.name, f.name, msg)));
                        break;
                    }
                }
                r
            } else {
                Err(("invalid_type", format!("invalid struct {:?}", sid)))
            };
            visiting.remove(sid);
            res
        }
    }
}


fn collect_structs_in_type(module: &Module, ty: &Type, out: &mut BTreeSet<StructId>) {
    match ty {
        Type::Struct(sid) => {
            if out.insert(*sid) {
                if let Some(s) = module.structs.get(sid.index()) {
                    for f in &s.fields {
                        collect_structs_in_type(module, &f.ty, out);
                    }
                }
            }
        }
        Type::Array(elem, _) => collect_structs_in_type(module, elem, out),
        Type::Tuple(elems) => {
            for e in elems {
                collect_structs_in_type(module, e, out);
            }
        }
        Type::Ref { inner, .. } => collect_structs_in_type(module, inner, out),
        _ => {}
    }
}

fn gpu_direct_callees(func: &Function) -> Vec<(FuncId, crate::span::Span)> {
    let mut out = Vec::new();
    for b in &func.blocks {
        if let Terminator::Call {
            callee: Operand::FuncRef(fid),
            span,
            ..
        } = &b.terminator
        {
            out.push((*fid, *span));
        }
    }
    out
}

/// Validates the `@gpu` subset across every `@gpu(vertex|fragment|compute)`
/// entry point and its transitively reachable helpers:
/// - Pure (no capabilities, no global writes, no table mutations)
/// - `@no_alloc` (no allocation sites)
/// - Non-recursive (cycle-free call graph)
/// - GPU-legal types only
///
/// Also computes exact `std140` and `std430` buffer layouts for referenced structs.
pub fn check_gpu(module: &Module) -> Result<GpuReport, Vec<MirDiagnostic>> {
    let roots: Vec<(FuncId, GpuStage)> = module
        .functions
        .iter()
        .filter_map(|f| f.gpu_stage.map(|s| (f.id, s)))
        .collect();
    check_gpu_impl(module, &roots, GpuTargetProfile::legacy_strict())
}

/// Validates all `@gpu`-annotated entry points and `@cpu_gpu` functions against
/// `profile`, naming the exact source span and missing chip feature on every refusal.
pub fn check_gpu_for_target(
    module: &Module,
    profile: GpuTargetProfile,
) -> Result<GpuReport, Vec<MirDiagnostic>> {
    let mut seen = HashSet::new();
    let mut roots = Vec::new();
    for f in &module.functions {
        if let Some(s) = f.gpu_stage {
            if seen.insert(f.id) {
                roots.push((f.id, s));
            }
        }
    }
    for &fid in &module.cpu_gpu_fns {
        if seen.insert(fid) {
            roots.push((fid, GpuStage::Compute));
        }
    }
    check_gpu_impl(module, &roots, profile)
}

/// Validates arbitrary MIR functions (such as pure heap-free `std` functions
/// or `@cpu_gpu` kernels) as GPU entry points for `profile`.
pub fn check_gpu_roots_for_target(
    module: &Module,
    roots: &[(FuncId, GpuStage)],
    profile: GpuTargetProfile,
) -> Result<GpuReport, Vec<MirDiagnostic>> {
    check_gpu_impl(module, roots, profile)
}

fn check_gpu_impl(
    module: &Module,
    roots: &[(FuncId, GpuStage)],
    profile: GpuTargetProfile,
) -> Result<GpuReport, Vec<MirDiagnostic>> {
    let mut diags = Vec::new();
    let mut entries = Vec::new();
    let mut referenced_structs = BTreeSet::new();

    for &(root_id, stage) in roots {
        let Some(root) = module.functions.get(root_id.index()) else {
            diags.push(MirDiagnostic::error(
                "E_GPU_VALIDATION",
                format!("unknown GPU root function id {}", root_id.0),
                crate::span::Span::synthetic(),
            ));
            continue;
        };
        if !root.needs.is_empty() {
            let mut d = MirDiagnostic::error(
                "E_GPU_EFFECT",
                format!(
                    "@gpu function `{}` cannot declare capabilities {:?} (missing feature: host_capabilities)",
                    root.name, root.needs.caps
                ),
                root.span,
            )
            .with_func(&root.name);
            d.notes.push("missing_feature=host_capabilities".to_owned());
            diags.push(d);
        }

        // BFS to gather all reachable helpers.
        let mut visited = HashSet::new();
        let mut adj: HashMap<FuncId, Vec<FuncId>> = HashMap::new();
        let mut queue = VecDeque::new();
        visited.insert(root.id);
        queue.push_back(root.id);
        let mut helpers = Vec::new();

        while let Some(fid) = queue.pop_front() {
            let Some(f) = module.functions.get(fid.index()) else {
                continue;
            };
            if fid != root.id {
                helpers.push(fid);
                if !f.needs.is_empty() {
                    let mut d = MirDiagnostic::error(
                        "E_GPU_EFFECT",
                        format!(
                            "@gpu helper `{}` reachable from `{}` cannot declare capabilities {:?} (missing feature: host_capabilities)",
                            f.name, root.name, f.needs.caps
                        ),
                        f.span,
                    )
                    .with_func(&f.name);
                    d.notes.push("missing_feature=host_capabilities".to_owned());
                    diags.push(d);
                }
            }

            // Check types in signature and locals.
            let is_entry = fid == root.id;
            let borrow_locals: HashSet<LocalId> = if profile.allow_tagged_enums {
                f.blocks
                    .iter()
                    .flat_map(|b| &b.stmts)
                    .filter_map(|s| match s {
                        Statement::Assign {
                            place,
                            rvalue: Rvalue::Borrow { .. },
                            ..
                        } if place.projections.is_empty() => Some(place.local),
                        _ => None,
                    })
                    .collect()
            } else {
                HashSet::new()
            };
            for (i, l) in f.locals.iter().enumerate() {
                let allow_ref = (!is_entry && i < f.param_count)
                    || (profile.allow_tagged_enums && i < f.param_count)
                    || borrow_locals.contains(&l.id);
                if let Err((feat, msg)) = is_gpu_legal_type_for(
                    module,
                    &l.ty,
                    allow_ref,
                    profile,
                    &mut HashSet::new(),
                    &mut HashSet::new(),
                ) {
                    let mut d = MirDiagnostic::error(
                        "E_GPU_ILLEGAL_TYPE",
                        format!("@gpu local `{}`: {}", l.name, msg),
                        l.span,
                    )
                    .with_func(&f.name);
                    if !feat.is_empty() {
                        d.notes.push(format!("missing_feature={feat}"));
                    }
                    diags.push(d);
                }
                collect_structs_in_type(module, &l.ty, &mut referenced_structs);
            }
            if let Err((feat, msg)) = is_gpu_legal_type_for(
                module,
                &f.ret_ty,
                false,
                profile,
                &mut HashSet::new(),
                &mut HashSet::new(),
            ) {
                let mut d = MirDiagnostic::error(
                    "E_GPU_ILLEGAL_TYPE",
                    format!("@gpu return type: {}", msg),
                    f.span,
                )
                .with_func(&f.name);
                if !feat.is_empty() {
                    d.notes.push(format!("missing_feature={feat}"));
                }
                diags.push(d);
            }
            collect_structs_in_type(module, &f.ret_ty, &mut referenced_structs);

            // Check ops for purity & @no_alloc.
            let mut local_funcrefs: HashMap<LocalId, Vec<FuncId>> = HashMap::new();
            for block in &f.blocks {
                for stmt in &block.stmts {
                    match stmt {
                        Statement::CapabilityCall {
                            cap, method, span, ..
                        } => {
                            let mut d = MirDiagnostic::error(
                                "E_GPU_EFFECT",
                                format!("@gpu code cannot perform capability call `{}.{}` (missing feature: capability:{cap})", cap, method),
                                *span,
                            )
                            .with_func(&f.name);
                            d.notes.push(format!("missing_feature=capability:{cap}"));
                            diags.push(d);
                        }
                        Statement::Print { span, .. } => {
                            let mut d = MirDiagnostic::error(
                                "E_GPU_EFFECT",
                                "@gpu code cannot perform host I/O (`print`/`println`) (missing feature: host_io)",
                                *span,
                            )
                            .with_func(&f.name);
                            d.notes.push("missing_feature=host_io".to_owned());
                            diags.push(d);
                        }
                        Statement::WriteGlobal { span, .. } => {
                            let mut d = MirDiagnostic::error(
                                "E_GPU_EFFECT",
                                "@gpu code cannot mutate globals (missing feature: mutable_globals)",
                                *span,
                            )
                            .with_func(&f.name);
                            d.notes.push("missing_feature=mutable_globals".to_owned());
                            diags.push(d);
                        }
                        Statement::Assign {
                            rvalue:
                                Rvalue::Alloc { .. }
                                | Rvalue::TableNew { .. }
                                | Rvalue::TableInsert { .. }
                                | Rvalue::TableTryInsert { .. }
                                | Rvalue::BufferView { .. }
                                | Rvalue::FreezeBuffer { .. }
                                | Rvalue::SliceOffset { .. }
                                | Rvalue::TableLen { .. }
                                | Rvalue::BufferCapacity { .. }
                                | Rvalue::TableMetric { .. }
                                | Rvalue::TableContains { .. }
                                | Rvalue::TableGet { .. }
                                | Rvalue::TableGetMut { .. }
                                | Rvalue::TableGetAt { .. }
                                | Rvalue::TableHandleAt { .. }
                                | Rvalue::ColumnsNew { .. }
                                | Rvalue::ColumnsLen { .. }
                                | Rvalue::ColumnsCap { .. }
                                | Rvalue::ColumnsTryPush { .. }
                                | Rvalue::ColumnsGetAt { .. }
                                | Rvalue::ColumnsProject { .. }
                                | Rvalue::ColumnsViewLen { .. }
                                | Rvalue::ColumnsViewField { .. }
                                | Rvalue::TableIntoColumns { .. }
                                | Rvalue::ColumnsIntoTable { .. },
                            span,
                            ..
                        } => {
                            let mut d = MirDiagnostic::error(
                                "E_GPU_ILLEGAL_OP",
                                "@gpu code cannot allocate or directly operate on host table<T>/columns<T> (missing feature: heap_allocation)",
                                *span,
                            )
                            .with_func(&f.name);
                            d.notes.push("missing_feature=heap_allocation".to_owned());
                            diags.push(d);
                        }
                        Statement::Assign {
                            place,
                            rvalue: Rvalue::Use(Operand::FuncRef(cb)),
                            ..
                        } if profile.allow_closures_static => {
                            if place.projections.is_empty() {
                                local_funcrefs.entry(place.local).or_default().push(*cb);
                            }
                            if visited.insert(*cb) {
                                queue.push_back(*cb);
                            }
                        }
                        Statement::Assign {
                            rvalue: Rvalue::Aggregate { operands, .. },
                            ..
                        } if profile.allow_closures_static => {
                            for op in operands {
                                if let Operand::FuncRef(cb) = op {
                                    if visited.insert(*cb) {
                                        queue.push_back(*cb);
                                    }
                                }
                            }
                        }
                        Statement::TableReserve { span, .. }
                        | Statement::TableSet { span, .. }
                        | Statement::TableSetAt { span, .. }
                        | Statement::TableRemove { span, .. }
                        | Statement::TableSwapRemove { span, .. }
                        | Statement::TableTake { span, .. }
                        | Statement::TableRetainMut { span, .. }
                        | Statement::TablePairMut { span, .. }
                        | Statement::TableForEachPairMut { span, .. }
                        | Statement::ColumnsReserve { span, .. }
                        | Statement::ColumnsClear { span, .. }
                        | Statement::ColumnsPush { span, .. }
                        | Statement::ColumnsSetAt { span, .. }
                        | Statement::ColumnsPop { span, .. }
                        | Statement::ColumnsRemove { span, .. }
                        | Statement::ColumnsSwapRemove { span, .. }
                        | Statement::ColumnsRetainMut { span, .. }
                        | Statement::ColumnsWithAt { span, .. } => {
                            let mut d = MirDiagnostic::error(
                                "E_GPU_ILLEGAL_OP",
                                "@gpu code cannot mutate host table<T>/columns<T> (missing feature: heap_allocation)",
                                *span,
                            )
                            .with_func(&f.name);
                            d.notes.push("missing_feature=heap_allocation".to_owned());
                            diags.push(d);
                        }
                        _ => {}
                    }
                }
                if let Terminator::Call { callee, args, span, .. } = &block.terminator {
                    if let Operand::FuncRef(fid) = callee {
                        if module
                            .functions
                            .get(fid.index())
                            .is_some_and(|tf| tf.intrinsic.is_some() || tf.extern_c.is_some())
                        {
                            let mut d = MirDiagnostic::error(
                                "E_GPU_ILLEGAL_OP",
                                "@gpu code cannot call host runtime intrinsics or extern \"c\" functions (missing feature: host_ffi)",
                                *span,
                            )
                            .with_func(&f.name);
                            d.notes.push("missing_feature=host_ffi".to_owned());
                            diags.push(d);
                        }
                    } else if !profile.allow_closures_static {
                        let mut d = MirDiagnostic::error(
                            "E_GPU_ILLEGAL_OP",
                            "@gpu code cannot make indirect function calls (missing feature: indirect_calls)",
                            *span,
                        )
                        .with_func(&f.name);
                        d.notes.push("missing_feature=indirect_calls".to_owned());
                        diags.push(d);
                    } else {
                        let is_static_callee = match callee {
                            Operand::Copy(place) | Operand::Move(place)
                                if place.projections.is_empty() =>
                            {
                                let is_param = place.local.index() < f.param_count;
                                let local_assigned_funcref = f.blocks.iter().any(|bb| {
                                    bb.stmts.iter().any(|st| {
                                        matches!(
                                            st,
                                            Statement::Assign {
                                                place: dst,
                                                rvalue: Rvalue::Use(Operand::FuncRef(_)),
                                                ..
                                            } if dst.local == place.local && dst.projections.is_empty()
                                        )
                                    })
                                });
                                is_param || local_assigned_funcref
                            }
                            _ => false,
                        };
                        if !is_static_callee {
                            let mut d = MirDiagnostic::error(
                                "E_GPU_ILLEGAL_OP",
                                "@gpu code cannot make non-static indirect function calls (missing feature: indirect_calls)",
                                *span,
                            )
                            .with_func(&f.name);
                            d.notes.push("missing_feature=indirect_calls".to_owned());
                            diags.push(d);
                        }
                    }
                    // Transitive check for compile-time-known closure/callback arguments.
                    if profile.allow_closures_static {
                        for arg in args {
                            if let Operand::FuncRef(cb) = arg {
                                if visited.insert(*cb) {
                                    queue.push_back(*cb);
                                }
                            }
                        }
                    }
                }
            }

            let callees = gpu_direct_callees(f);
            let mut nexts = Vec::new();
            for (c, _) in callees {
                nexts.push(c);
                if visited.insert(c) {
                    queue.push_back(c);
                }
            }
            if profile.allow_closures_static {
                for block in &f.blocks {
                    if let Terminator::Call {
                        callee: Operand::Copy(place) | Operand::Move(place),
                        ..
                    } = &block.terminator
                    {
                        if place.projections.is_empty() {
                            if let Some(targets) = local_funcrefs.get(&place.local) {
                                for &c in targets {
                                    nexts.push(c);
                                    if visited.insert(c) {
                                        queue.push_back(c);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            adj.insert(fid, nexts);
        }

        // Cycle detection (DFS 3-color) to reject recursion.
        let mut color: HashMap<FuncId, u8> = HashMap::new();
        for &node in &visited {
            if color.get(&node).copied().unwrap_or(0) == 0 {
                if let Some(cyc) = find_cycle(node, &adj, &mut color) {
                    let cyc_name = &module.functions[cyc.index()].name;
                    let mut d = MirDiagnostic::error(
                        "E_GPU_RECURSION",
                        format!(
                            "@gpu entry `{}` reaches recursive call involving `{}` (missing feature: recursion)",
                            root.name, cyc_name
                        ),
                        module.functions[cyc.index()].span,
                    )
                    .with_func(&root.name);
                    d.notes.push("missing_feature=recursion".to_owned());
                    diags.push(d);
                    break;
                }
            }
        }

        entries.push(GpuEntryReport {
            func_id: root.id,
            name: root.name.clone(),
            stage,
            reachable_helpers: helpers,
        });
    }

    if !diags.is_empty() {
        return Err(diags);
    }

    let mut std140_layouts = Vec::new();
    let mut std430_layouts = Vec::new();
    for sid in referenced_structs {
        if let Some(l) = compute_struct_layout(module, sid, LayoutRule::Std140) {
            std140_layouts.push(l);
        }
        if let Some(l) = compute_struct_layout(module, sid, LayoutRule::Std430) {
            std430_layouts.push(l);
        }
    }

    Ok(GpuReport {
        entries,
        std140_layouts,
        std430_layouts,
    })
}

fn find_cycle(
    node: FuncId,
    adj: &HashMap<FuncId, Vec<FuncId>>,
    color: &mut HashMap<FuncId, u8>,
) -> Option<FuncId> {
    color.insert(node, 1);
    if let Some(neighbors) = adj.get(&node) {
        for &n in neighbors {
            match color.get(&n).copied().unwrap_or(0) {
                1 => return Some(n),
                0 => {
                    if let Some(cyc) = find_cycle(n, adj, color) {
                        return Some(cyc);
                    }
                }
                _ => {}
            }
        }
    }
    color.insert(node, 2);
    None
}
