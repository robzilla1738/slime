use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use crate::ir::{Function, Module, Operand, Rvalue, Statement, Terminator};
use crate::layout::compute_struct_layout;
use crate::span::MirDiagnostic;
use crate::types::{FuncId, GpuStage, LayoutRule, StructId, StructLayout, Type};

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

fn is_gpu_legal_type(
    module: &Module,
    ty: &Type,
    allow_ref: bool,
    visiting: &mut HashSet<StructId>,
) -> Result<(), String> {
    match ty {
        Type::Unit | Type::Bool | Type::I32 | Type::U32 | Type::F32 => Ok(()),
        Type::Vec2 | Type::Vec3 | Type::Vec4 | Type::Mat4 => Ok(()),
        Type::I64 | Type::U64 | Type::F64 => {
            Err(format!("64-bit scalar {:?} is not supported in v0.1 @gpu subset", ty))
        }
        Type::Table(_) | Type::Columns(_) | Type::ColumnsView { .. } | Type::Handle(_) => {
            Err(format!("host table/columns/handle type {:?} is not legal inside @gpu code (bind SoA column views instead)", ty))
        }
        Type::Slice { .. } | Type::Func(_) => {
            Err(format!("type {:?} is not legal inside @gpu code", ty))
        }
        Type::Enum(_) => {
            Err(format!("tagged enum {:?} is not supported in v0.1 @gpu subset", ty))
        }
        Type::Ref { inner, .. } => {
            if allow_ref {
                is_gpu_legal_type(module, inner, false, visiting)
            } else {
                Err(format!("nested/value reference {:?} is not legal inside @gpu code", ty))
            }
        }
        Type::Array(elem, _) => is_gpu_legal_type(module, elem, false, visiting),
        Type::Tuple(elems) => {
            for e in elems {
                is_gpu_legal_type(module, e, false, visiting)?;
            }
            Ok(())
        }
        Type::Struct(sid) => {
            if module.shared_structs.contains_key(sid) {
                return Err(format!("Shared<T> struct {:?} is not legal inside @gpu code", sid));
            }
            if module.fat_ptr_structs.contains_key(sid) {
                return Err(format!("dyn/closure fat-pointer struct {:?} is not legal inside @gpu code", sid));
            }
            if !visiting.insert(*sid) {
                return Err(format!("recursive struct {:?} is illegal in @gpu code", sid));
            }
            let res = if let Some(s) = module.structs.get(sid.index()) {
                let mut r = Ok(());
                for f in &s.fields {
                    if let Err(m) = is_gpu_legal_type(module, &f.ty, false, visiting) {
                        r = Err(format!("struct `{}` field `{}`: {}", s.name, f.name, m));
                        break;
                    }
                }
                r
            } else {
                Err(format!("invalid struct {:?}", sid))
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
    let mut diags = Vec::new();
    let mut entries = Vec::new();
    let mut referenced_structs = BTreeSet::new();

    for root in &module.functions {
        let Some(stage) = root.gpu_stage else {
            continue;
        };
        if !root.needs.is_empty() {
            diags.push(
                MirDiagnostic::error(
                    "E_GPU_EFFECT",
                    format!(
                        "@gpu function `{}` cannot declare capabilities {:?}",
                        root.name, root.needs.caps
                    ),
                    root.span,
                )
                .with_func(&root.name),
            );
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
                    diags.push(
                        MirDiagnostic::error(
                            "E_GPU_EFFECT",
                            format!(
                                "@gpu helper `{}` reachable from `{}` cannot declare capabilities {:?}",
                                f.name, root.name, f.needs.caps
                            ),
                            f.span,
                        )
                        .with_func(&f.name),
                    );
                }
            }

            // Check types in signature and locals.
            let is_entry = fid == root.id;
            for (i, l) in f.locals.iter().enumerate() {
                let allow_ref = !is_entry && i < f.param_count;
                if let Err(msg) = is_gpu_legal_type(module, &l.ty, allow_ref, &mut HashSet::new()) {
                    diags.push(
                        MirDiagnostic::error(
                            "E_GPU_ILLEGAL_TYPE",
                            format!("@gpu local `{}`: {}", l.name, msg),
                            l.span,
                        )
                        .with_func(&f.name),
                    );
                }
                collect_structs_in_type(module, &l.ty, &mut referenced_structs);
            }
            if let Err(msg) = is_gpu_legal_type(module, &f.ret_ty, false, &mut HashSet::new()) {
                diags.push(
                    MirDiagnostic::error(
                        "E_GPU_ILLEGAL_TYPE",
                        format!("@gpu return type: {}", msg),
                        f.span,
                    )
                    .with_func(&f.name),
                );
            }
            collect_structs_in_type(module, &f.ret_ty, &mut referenced_structs);

            // Check ops for purity & @no_alloc.
            for block in &f.blocks {
                for stmt in &block.stmts {
                    match stmt {
                        Statement::CapabilityCall {
                            cap, method, span, ..
                        } => diags.push(
                            MirDiagnostic::error(
                                "E_GPU_EFFECT",
                                format!("@gpu code cannot perform capability call `{}.{}`", cap, method),
                                *span,
                            )
                            .with_func(&f.name),
                        ),
                        Statement::Print { span, .. } => diags.push(
                            MirDiagnostic::error(
                                "E_GPU_EFFECT",
                                "@gpu code cannot perform host I/O (`print`/`println`)",
                                *span,
                            )
                            .with_func(&f.name),
                        ),
                        Statement::WriteGlobal { span, .. } => diags.push(
                            MirDiagnostic::error(
                                "E_GPU_EFFECT",
                                "@gpu code cannot mutate globals",
                                *span,
                            )
                            .with_func(&f.name),
                        ),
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
                        } => diags.push(
                            MirDiagnostic::error(
                                "E_GPU_ILLEGAL_OP",
                                "@gpu code cannot allocate or directly operate on host table<T>/columns<T>",
                                *span,
                            )
                            .with_func(&f.name),
                        ),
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
                        | Statement::ColumnsWithAt { span, .. } => diags.push(
                            MirDiagnostic::error(
                                "E_GPU_ILLEGAL_OP",
                                "@gpu code cannot mutate host table<T>/columns<T>",
                                *span,
                            )
                            .with_func(&f.name),
                        ),
                        _ => {}
                    }
                }
                if let Terminator::Call { callee, span, .. } = &block.terminator {
                    if let Operand::FuncRef(fid) = callee {
                        if module
                            .functions
                            .get(fid.index())
                            .is_some_and(|tf| tf.intrinsic.is_some() || tf.extern_c.is_some())
                        {
                            diags.push(
                                MirDiagnostic::error(
                                    "E_GPU_ILLEGAL_OP",
                                    "@gpu code cannot call host runtime intrinsics or extern \"c\" functions",
                                    *span,
                                )
                                .with_func(&f.name),
                            );
                        }
                    } else {
                        diags.push(
                            MirDiagnostic::error(
                                "E_GPU_ILLEGAL_OP",
                                "@gpu code cannot make indirect function calls",
                                *span,
                            )
                            .with_func(&f.name),
                        );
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
            adj.insert(fid, nexts);
        }

        // Cycle detection (DFS 3-color) to reject recursion.
        let mut color: HashMap<FuncId, u8> = HashMap::new();
        for &node in &visited {
            if color.get(&node).copied().unwrap_or(0) == 0 {
                if let Some(cyc) = find_cycle(node, &adj, &mut color) {
                    let cyc_name = &module.functions[cyc.index()].name;
                    diags.push(
                        MirDiagnostic::error(
                            "E_GPU_RECURSION",
                            format!(
                                "@gpu entry `{}` reaches recursive call involving `{}`",
                                root.name, cyc_name
                            ),
                            module.functions[cyc.index()].span,
                        )
                        .with_func(&root.name),
                    );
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
