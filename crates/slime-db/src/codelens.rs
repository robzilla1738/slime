//! Lightweight per-function MIR and `@gpu` summaries for LSP code lenses.

use std::collections::HashMap;

use slime_diagnostics::{FileId, Span};
use slime_lower::{lower_to_gpu, summarize_gpu_entries};
use slime_mir::{BinOp, CastKind, Operand, Place, Projection, Rvalue, Statement, Terminator, UnOp};

use crate::db::SlimeDb;

/// Parameter metadata for `slime/inspectKernel`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KernelParamInfo {
    /// Parameter name as declared in source.
    pub name: String,
    /// Formatted GPU type name.
    pub ty: String,
    /// Whether the parameter is declared mutable.
    pub mutable: bool,
    /// Optional GPU location/builtin binding annotation.
    pub binding: Option<String>,
}

/// Resource binding metadata for `slime/inspectKernel`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KernelBindingInfo {
    /// Global binding name.
    pub name: String,
    /// Shader bind group index.
    pub group: u32,
    /// Binding slot index within the bind group.
    pub binding: u32,
    /// Address space (`Uniform`, `Storage`, etc.).
    pub space: String,
    /// Formatted GPU resource type.
    pub ty: String,
    /// Optional originating SoA table name.
    pub source_table: Option<String>,
    /// Optional originating SoA column name.
    pub source_column: Option<String>,
    /// Whether the binding index was explicitly overridden.
    pub overridden: bool,
}

/// Shared struct field metadata for `slime/inspectKernel`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KernelFieldInfo {
    /// Field name.
    pub name: String,
    /// Formatted GPU field type.
    pub ty: String,
    /// Optional location/builtin binding annotation.
    pub binding: Option<String>,
}

/// Shared `@copy` struct layout metadata for `slime/inspectKernel`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KernelStructInfo {
    /// Struct name.
    pub name: String,
    /// Whether the struct carries `@copy`.
    pub is_copy: bool,
    /// Ordered struct fields.
    pub fields: Vec<KernelFieldInfo>,
}

/// SoA vertex column metadata for `slime/inspectKernel`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KernelSoaColumnInfo {
    /// Source table name.
    pub table_name: String,
    /// Source column name.
    pub column_name: String,
    /// Formatted element type.
    pub elem_ty: String,
    /// Assigned vertex attribute location, if any.
    pub vertex_location: Option<u32>,
    /// Whether the shader references this column.
    pub referenced: bool,
}

/// Pointwise dispatch metadata for `slime/inspectKernel`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KernelPointwiseInfo {
    /// SIMD/vector element width for pointwise execution.
    pub width: u32,
    /// Input buffer names.
    pub inputs: Vec<String>,
    /// Output buffer name.
    pub output: String,
    /// Dispatch element count expression.
    pub count: String,
}

/// Complete static GPU kernel inspection entry returned by [`SlimeDb::inspect_kernels`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KernelInfo {
    /// Kernel entry-point name.
    pub name: String,
    /// Shader stage (`"vertex"`, `"fragment"`, or `"compute"`).
    pub stage: String,
    /// Formatted function signature string.
    pub signature: String,
    /// Declaration span in source, if available.
    pub span: Option<Span>,
    /// Explicit `@workgroup_size(x, y, z)` dimensions, if declared.
    pub workgroup_size: Option<[u32; 3]>,
    /// Ordered kernel parameter metadata.
    pub params: Vec<KernelParamInfo>,
    /// Formatted return type.
    pub return_ty: String,
    /// Optional return location/builtin binding annotation.
    pub return_binding: Option<String>,
    /// Module-level shader resource bindings.
    pub bindings: Vec<KernelBindingInfo>,
    /// Struct layouts referenced by the shader module.
    pub structs: Vec<KernelStructInfo>,
    /// SoA vertex column usage metadata.
    pub soa_columns: Vec<KernelSoaColumnInfo>,
    /// Count of referenced SoA vertex columns.
    pub used_columns: usize,
    /// Count of pruned SoA vertex columns.
    pub pruned_columns: usize,
    /// Optional pointwise dispatch metadata.
    pub pointwise: Option<KernelPointwiseInfo>,
}

fn format_gpu_type_with_structs(ty_dbg: &str, struct_names: &[String]) -> String {
    let mut out = ty_dbg.to_owned();
    for (idx, name) in struct_names.iter().enumerate() {
        let needle = format!("Struct(GpuStructId({idx}))");
        if out.contains(&needle) {
            out = out.replace(&needle, name);
        }
    }
    out
}

/// Code-lens metadata attached to a top-level function or `@gpu` entry point.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeLensInfo {
    /// Function name as declared in source.
    pub fn_name: String,
    /// Declaration span where the lens attaches.
    pub span: Span,
    /// Compact human-readable lens label.
    pub title: String,
    /// Total MIR trap/bounds/overflow sites inside the function body.
    pub traps: usize,
    /// Total MIR allocation sites inside the function body.
    pub allocs: usize,
    /// Whether the function is marked `@no_alloc`.
    pub is_no_alloc: bool,
    /// Optional `@gpu` stage (`"vertex"`, `"fragment"`, `"compute"`).
    pub gpu_stage: Option<&'static str>,
    /// Number of referenced SoA columns (vertex shaders).
    pub used_columns: usize,
    /// Number of pruned SoA columns (vertex shaders).
    pub pruned_columns: usize,
}

fn place_has_index(place: &Place) -> bool {
    place
        .projections
        .iter()
        .any(|p| matches!(p, Projection::Index(_)))
}

fn operand_has_index(op: &Operand) -> bool {
    match op {
        Operand::Copy(p) | Operand::Move(p) => place_has_index(p),
        Operand::Const(_) | Operand::FuncRef(_) => false,
    }
}

fn binop_can_trap(op: BinOp) -> bool {
    matches!(
        op,
        BinOp::CheckedAdd
            | BinOp::CheckedSub
            | BinOp::CheckedMul
            | BinOp::CheckedDiv
            | BinOp::CheckedRem
            | BinOp::Shl
            | BinOp::Shr
    )
}

fn cast_can_trap(kind: CastKind) -> bool {
    matches!(
        kind,
        CastKind::I64ToI32Checked
            | CastKind::U64ToU32Checked
            | CastKind::I64ToU64Checked
            | CastKind::U64ToI64Checked
            | CastKind::I32ToU32Checked
            | CastKind::U32ToI32Checked
            | CastKind::F32ToI32Checked
            | CastKind::F32ToU32Checked
            | CastKind::F64ToU32Checked
            | CastKind::F64ToI64Checked
    )
}

fn count_mir_traps_allocs(func: &slime_mir::Function) -> (usize, usize) {
    let mut traps = 0usize;
    let mut allocs = 0usize;
    for bb in &func.blocks {
        for stmt in &bb.stmts {
            match stmt {
                Statement::Assert { .. }
                | Statement::TableSet { .. }
                | Statement::TableSetAt { .. }
                | Statement::TableRemove { .. }
                | Statement::TableSwapRemove { .. }
                | Statement::TableTake { .. }
                | Statement::ColumnsSetAt { .. }
                | Statement::ColumnsRemove { .. }
                | Statement::ColumnsSwapRemove { .. } => traps += 1,
                Statement::Assign { place, rvalue, .. } => {
                    if place_has_index(place) {
                        traps += 1;
                    }
                    match rvalue {
                        Rvalue::Use(op) => {
                            if operand_has_index(op) {
                                traps += 1;
                            }
                        }
                        Rvalue::UnaryOp { op, operand } => {
                            if operand_has_index(operand) {
                                traps += 1;
                            }
                            if matches!(op, UnOp::CheckedNeg) {
                                traps += 1;
                            }
                        }
                        Rvalue::Cast { kind, operand } => {
                            if operand_has_index(operand) {
                                traps += 1;
                            }
                            if cast_can_trap(*kind) {
                                traps += 1;
                            }
                        }
                        Rvalue::BinaryOp { op, lhs, rhs } => {
                            if operand_has_index(lhs) || operand_has_index(rhs) {
                                traps += 1;
                            }
                            if binop_can_trap(*op) {
                                traps += 1;
                            }
                        }
                        Rvalue::Aggregate { operands, .. } => {
                            if operands.iter().any(operand_has_index) {
                                traps += 1;
                            }
                        }
                        Rvalue::Borrow { place: bp, .. } => {
                            if place_has_index(bp) {
                                traps += 1;
                            }
                        }
                        Rvalue::Subslice {
                            place: sp,
                            start,
                            end,
                            ..
                        } => {
                            if place_has_index(sp)
                                || operand_has_index(start)
                                || operand_has_index(end)
                            {
                                traps += 1;
                            }
                            traps += 1;
                        }
                        Rvalue::TableGet { .. }
                        | Rvalue::TableGetMut { .. }
                        | Rvalue::TableGetAt { .. }
                        | Rvalue::TableHandleAt { .. }
                        | Rvalue::ColumnsGetAt { .. } => traps += 1,
                        Rvalue::TableNew { .. }
                        | Rvalue::TableInsert { .. }
                        | Rvalue::ColumnsNew { .. }
                        | Rvalue::ColumnsIntoTable { .. }
                        | Rvalue::Alloc { .. } => allocs += 1,
                        _ => {}
                    }
                }
                Statement::TableReserve { .. }
                | Statement::ColumnsReserve { .. }
                | Statement::ColumnsPush { .. } => allocs += 1,
                _ => {}
            }
        }
        match &bb.terminator {
            Terminator::Branch { cond, .. }
            | Terminator::SwitchInt { discr: cond, .. }
            | Terminator::Return { value: cond, .. } => {
                if operand_has_index(cond) {
                    traps += 1;
                }
            }
            Terminator::Call {
                callee, args, dst, ..
            } => {
                if operand_has_index(callee)
                    || args.iter().any(operand_has_index)
                    || dst.as_ref().is_some_and(place_has_index)
                {
                    traps += 1;
                }
            }
            Terminator::Trap { .. } => traps += 1,
            Terminator::Goto(_) | Terminator::Unreachable { .. } => {}
        }
    }
    (traps, allocs)
}

impl SlimeDb {
    /// Computes lightweight code-lens summaries for top-level functions and `@gpu`
    /// entry points in `file` using the cached HIR, type check, and verified MIR.
    pub fn code_lenses(&self, file: FileId) -> Vec<CodeLensInfo> {
        self.code_lenses_filtered(file, None)
    }

    /// Computes code-lens summaries restricted to functions overlapping `range`
    /// so viewport queries on large files stay O(visible items).
    pub fn code_lenses_in_range(&self, file: FileId, range: Span) -> Vec<CodeLensInfo> {
        self.code_lenses_filtered(file, Some(range))
    }

    fn code_lenses_filtered(&self, file: FileId, range: Option<Span>) -> Vec<CodeLensInfo> {
        let Some(hir) = self.hir(file) else {
            return Vec::new();
        };
        let mir = self.verified_mir(file);
        let gpu_map: HashMap<String, _> = self
            .check_result(file)
            .filter(|c| !c.diagnostics.has_errors())
            .map(|check| {
                let name = self.file_path(file).unwrap_or("module");
                summarize_gpu_entries(name, hir, check)
                    .into_iter()
                    .map(|g| (g.name.clone(), g))
                    .collect()
            })
            .unwrap_or_default();

        let mut fns: Vec<_> = hir
            .fns
            .values()
            .filter(|f| {
                f.owner.is_none()
                    && !hir.is_std_def(f.def_id)
                    && range.map_or(true, |r| f.span.start <= r.end && f.span.end >= r.start)
            })
            .collect();
        fns.sort_by_key(|f| (f.span.start, f.def_id.0));

        let mut out = Vec::with_capacity(fns.len());
        for f in fns {
            let (traps, allocs) = mir
                .and_then(|m| m.func_by_name(&f.name))
                .map(count_mir_traps_allocs)
                .unwrap_or((0, 0));
            let gpu = gpu_map.get(&f.name);
            let mut parts = Vec::new();
            if let Some(g) = gpu {
                parts.push(format!("@gpu({})", g.stage));
                if g.used_columns > 0 || g.pruned_columns > 0 {
                    let total = g.used_columns + g.pruned_columns;
                    parts.push(format!("{}/{total} cols ({} pruned)", g.used_columns, g.pruned_columns));
                }
            }
            if f.attrs.is_no_alloc {
                parts.push("@no_alloc".to_owned());
            }
            parts.push(format!("{traps} trap{}", if traps == 1 { "" } else { "s" }));
            parts.push(format!("{allocs} alloc{}", if allocs == 1 { "" } else { "s" }));
            let title = parts.join(" · ");
            out.push(CodeLensInfo {
                fn_name: f.name.clone(),
                span: f.span,
                title,
                traps,
                allocs,
                is_no_alloc: f.attrs.is_no_alloc,
                gpu_stage: gpu.map(|g| g.stage),
                used_columns: gpu.map_or(0, |g| g.used_columns),
                pruned_columns: gpu.map_or(0, |g| g.pruned_columns),
            });
        }
        out
    }

    /// Lowers `@gpu` entry points in `file` and returns static signature, workgroup,
    /// resource binding, struct layout, and SoA column metadata for `slime/inspectKernel`.
    pub fn inspect_kernels(
        &self,
        file: FileId,
        filter_name: Option<&str>,
        offset: Option<u32>,
    ) -> Result<Vec<KernelInfo>, Vec<String>> {
        let Some(hir) = self.hir(file) else {
            return Ok(Vec::new());
        };
        if !hir
            .fns
            .values()
            .any(|f| f.attrs.gpu_stage.is_some() || f.attrs.is_cpu_gpu)
        {
            return Ok(Vec::new());
        }
        let Some(check) = self.check_result(file) else {
            return Ok(Vec::new());
        };
        if check.diagnostics.has_errors() {
            return Err(check
                .diagnostics
                .as_slice()
                .iter()
                .filter(|d| d.is_error())
                .map(|d| d.message.clone())
                .collect());
        }
        let name = self.file_path(file).unwrap_or("module");
        let gpu = lower_to_gpu(name, hir, check)
            .map_err(|diags| diags.into_iter().map(|d| d.message).collect::<Vec<_>>())?;
        let struct_names: Vec<String> = gpu.structs.iter().map(|s| s.name.clone()).collect();
        let structs: Vec<KernelStructInfo> = gpu
            .structs
            .iter()
            .map(|s| KernelStructInfo {
                name: s.name.clone(),
                is_copy: s.is_copy,
                fields: s
                    .fields
                    .iter()
                    .map(|field| KernelFieldInfo {
                        name: field.name.clone(),
                        ty: format_gpu_type_with_structs(&format!("{:?}", field.ty), &struct_names),
                        binding: field.binding.as_ref().map(|b| format!("{b:?}")),
                    })
                    .collect(),
            })
            .collect();
        let bindings: Vec<KernelBindingInfo> = gpu
            .globals
            .iter()
            .enumerate()
            .map(|(idx, g)| KernelBindingInfo {
                name: g.name.clone(),
                group: g.group,
                binding: g.binding,
                space: format!("{:?}", g.space),
                ty: format_gpu_type_with_structs(&format!("{:?}", g.ty), &struct_names),
                source_table: g.source_table.clone(),
                source_column: g.source_column.clone(),
                overridden: gpu.binding_overrides.contains_key(&(idx as u32)),
            })
            .collect();
        let soa_columns: Vec<KernelSoaColumnInfo> = gpu
            .soa_vertex_columns
            .iter()
            .map(|c| KernelSoaColumnInfo {
                table_name: c.table_name.clone(),
                column_name: c.column_name.clone(),
                elem_ty: format_gpu_type_with_structs(&format!("{:?}", c.elem_ty), &struct_names),
                vertex_location: c.vertex_location,
                referenced: c.referenced,
            })
            .collect();
        let used_columns = gpu.soa_vertex_columns.iter().filter(|c| c.referenced).count();
        let pruned_columns = gpu.soa_vertex_columns.iter().filter(|c| !c.referenced).count();

        let mut out = Vec::new();
        for (idx, f) in gpu.functions.iter().enumerate() {
            let Some(stage) = f.stage else {
                continue;
            };
            if let Some(want) = filter_name {
                if f.name != want {
                    continue;
                }
            }
            let span = hir
                .fns
                .values()
                .find(|hf| hf.name == f.name && hf.owner.is_none())
                .map(|hf| hf.span)
                .or_else(|| {
                    gpu.func_spans
                        .get(&(idx as u32))
                        .map(|s| Span::new(FileId(s.file), s.start, s.end))
                });
            if filter_name.is_none() {
                if let Some(off) = offset {
                    if let Some(sp) = span {
                        if off < sp.start || off > sp.end {
                            continue;
                        }
                    }
                }
            }
            let params: Vec<KernelParamInfo> = f
                .params
                .iter()
                .map(|p| KernelParamInfo {
                    name: p.name.clone(),
                    ty: format_gpu_type_with_structs(&format!("{:?}", p.ty), &struct_names),
                    mutable: p.mutable,
                    binding: p.binding.as_ref().map(|b| format!("{b:?}")),
                })
                .collect();
            let ret_ty = format_gpu_type_with_structs(&format!("{:?}", f.ret.ty), &struct_names);
            let params_sig = params
                .iter()
                .map(|p| format!("{}: {}", p.name, p.ty))
                .collect::<Vec<_>>()
                .join(", ");
            let signature = format!("fn {}({params_sig}) -> {ret_ty}", f.name);
            let pointwise = gpu.pointwise.get(&(idx as u32)).map(|pw| KernelPointwiseInfo {
                width: pw.width,
                inputs: pw.inputs.clone(),
                output: pw.output.clone(),
                count: pw.count.clone(),
            });
            out.push(KernelInfo {
                name: f.name.clone(),
                stage: format!("{stage:?}").to_ascii_lowercase(),
                signature,
                span,
                workgroup_size: f.workgroup_size,
                params,
                return_ty: ret_ty,
                return_binding: f.ret.binding.as_ref().map(|b| format!("{b:?}")),
                bindings: bindings.clone(),
                structs: structs.clone(),
                soa_columns: soa_columns.clone(),
                used_columns,
                pruned_columns,
                pointwise,
            });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_checked_ops_casts_and_index_projections() {
        let mut db = SlimeDb::new();
        let report = db.set_file(
            "lens_traps.slime",
            r#"
fn trap_heavy(xs: [i64], i: usize) -> i32 {
    let v = -xs[i]
    let doubled = v + 1i64
    doubled.to_i32()
}

fn wrapping_clean(a: i32, b: i32) -> i32 {
    a.wrapping_add(b)
}
"#,
        );
        let lenses = db.code_lenses(report.file);
        let heavy = lenses.iter().find(|l| l.fn_name == "trap_heavy").expect("trap_heavy lens");
        // Expect >= 4 traps: Projection::Index on xs[i], CheckedNeg, CheckedAdd, I64ToI32Checked.
        assert!(heavy.traps >= 4, "expected >= 4 traps for trap_heavy, got {:?}", heavy);
        let clean = lenses
            .iter()
            .find(|l| l.fn_name == "wrapping_clean")
            .expect("wrapping_clean lens");
        assert_eq!(clean.traps, 0, "expected 0 traps for wrapping_clean, got {:?}", clean);
        assert_eq!(clean.allocs, 0);
    }
}
