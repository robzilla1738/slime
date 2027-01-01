//! Honest optimized variable visibility reporting across MIR, LLVM IR, and DWARF.
//!
//! Never fabricates or substitutes stale/zero values for eliminated variables:
//! every source-level local is classified either with its live value or with the
//! exact reason it is unavailable (`ConstantFolded`, `InRegister`, `Spilled`,
//! `DeadAfterLastUse`, or `OptimizedOut`).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use slime_diagnostics::{FileId, SourceMap};
use slime_mir::{BlockId, Function, LocalId, Module, Operand, Place, Rvalue, Statement, Terminator};

use crate::json::push_json_str;

/// Honest visibility classification for one source-level variable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VarVisibility {
    /// Live value directly readable from memory, frame slot, or stack address.
    Live {
        /// Storage or DWARF location description.
        location: String,
    },
    /// Value recovered from a compile-time constant expression.
    ConstantFolded {
        /// Folded constant representation.
        constant: String,
    },
    /// Value held in a CPU register reported by DWARF/LLVM location metadata.
    InRegister {
        /// Register name or DWARF register ID.
        register: String,
    },
    /// Value spilled to a stack frame slot.
    Spilled {
        /// Stack slot or frame-base offset description.
        slot: String,
    },
    /// Variable is past its last use in the current control-flow block.
    DeadAfterLastUse,
    /// Compiler eliminated or merged the storage without a live location.
    OptimizedOut {
        /// Explanation for why no value location exists.
        reason: String,
    },
}

impl VarVisibility {
    /// Stable short status tag for JSON/DAP presentation.
    pub fn kind_str(&self) -> &'static str {
        match self {
            Self::Live { .. } => "live",
            Self::ConstantFolded { .. } => "constant_folded",
            Self::InRegister { .. } => "in_register",
            Self::Spilled { .. } => "spilled",
            Self::DeadAfterLastUse => "dead_after_last_use",
            Self::OptimizedOut { .. } => "optimized_out",
        }
    }

    /// True if the debugger can display the variable's actual value honestly.
    pub fn is_recoverable(&self) -> bool {
        matches!(
            self,
            Self::Live { .. }
                | Self::ConstantFolded { .. }
                | Self::InRegister { .. }
                | Self::Spilled { .. }
        )
    }

    /// Human-readable explanation suitable for DAP `value` / hover display.
    pub fn describe(&self) -> String {
        match self {
            Self::Live { location } => format!("live @ {location}"),
            Self::ConstantFolded { constant } => format!("constant-folded = {constant}"),
            Self::InRegister { register } => format!("in register {register}"),
            Self::Spilled { slot } => format!("spilled @ {slot}"),
            Self::DeadAfterLastUse => "<optimized out: dead after last use>".to_owned(),
            Self::OptimizedOut { reason } => format!("<optimized out: {reason}>"),
        }
    }
}

/// One variable visibility entry for a specific function and source line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VarVisibilityEntry {
    /// Enclosing function name.
    pub func_name: String,
    /// Declared source variable name.
    pub var_name: String,
    /// 1-based declaration line number.
    pub line: u32,
    /// True when the variable is a formal parameter.
    pub is_param: bool,
    /// Honest visibility classification.
    pub visibility: VarVisibility,
}

/// Summary metrics for an optimized-build or dev-build visibility audit.
#[derive(Clone, Debug, PartialEq)]
pub struct VisibilityReport {
    /// Build profile label (`"dev"`, `"release"`, etc.).
    pub profile: String,
    /// True when the audited artifact was compiled with optimization enabled.
    pub is_optimized: bool,
    /// Per-variable visibility entries.
    pub entries: Vec<VarVisibilityEntry>,
}

impl VisibilityReport {
    /// Count variables that are recoverable (live, register, spilled, or constant-folded).
    pub fn recoverable_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| e.visibility.is_recoverable())
            .count()
    }

    /// Count variables honestly explained as dead or optimized out.
    pub fn explained_optimized_out_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| {
                matches!(
                    e.visibility,
                    VarVisibility::DeadAfterLastUse | VarVisibility::OptimizedOut { .. }
                )
            })
            .count()
    }

    /// Fraction `[0.0, 1.0]` of entries whose value is directly recoverable.
    pub fn recoverable_ratio(&self) -> f64 {
        if self.entries.is_empty() {
            1.0
        } else {
            self.recoverable_count() as f64 / self.entries.len() as f64
        }
    }

    /// Render a compact JSON representation.
    pub fn to_json(&self) -> String {
        let mut out = String::from("{\"profile\":");
        push_json_str(&mut out, &self.profile);
        let _ = write!(
            out,
            ",\"optimized\":{},\"total\":{},\"recoverable\":{},\"explained_out\":{},\"ratio\":{:.4},\"entries\":[",
            self.is_optimized,
            self.entries.len(),
            self.recoverable_count(),
            self.explained_optimized_out_count(),
            self.recoverable_ratio()
        );
        for (i, e) in self.entries.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("{\"func\":");
            push_json_str(&mut out, &e.func_name);
            out.push_str(",\"var\":");
            push_json_str(&mut out, &e.var_name);
            let _ = write!(out, ",\"line\":{},\"is_param\":{},\"status\":", e.line, e.is_param);
            push_json_str(&mut out, e.visibility.kind_str());
            out.push_str(",\"detail\":");
            push_json_str(&mut out, &e.visibility.describe());
            out.push('}');
        }
        out.push_str("]}");
        out
    }
}

/// DWARF variable location record extracted externally (e.g. via `gimli` in `slime-cli`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DwarfVarRecord {
    /// Enclosing DWARF subprogram name.
    pub func_name: String,
    /// Variable or parameter name.
    pub var_name: String,
    /// 1-based declaration line.
    pub decl_line: u32,
    /// True for `DW_TAG_formal_parameter`.
    pub is_param: bool,
    /// Decoded DWARF location classification.
    pub location_kind: DwarfLocationKind,
}

/// Exact DWARF `DW_AT_location` / `DW_AT_const_value` classification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DwarfLocationKind {
    /// Arbitrary live DWARF expression location.
    LiveExpr(String),
    /// Direct CPU register location.
    Register(String),
    /// Frame-base relative stack slot.
    StackSlot(String),
    /// Compile-time constant value (`DW_AT_const_value`).
    ConstValue(String),
    /// Variable has no location or constant value (optimized out).
    Missing,
}

/// Build an honest [`VisibilityReport`] from extracted DWARF variable records.
pub fn report_from_dwarf(
    profile: &str,
    is_optimized: bool,
    records: &[DwarfVarRecord],
) -> VisibilityReport {
    let entries = records
        .iter()
        .map(|r| {
            let visibility = match &r.location_kind {
                DwarfLocationKind::LiveExpr(expr) => VarVisibility::Live {
                    location: expr.clone(),
                },
                DwarfLocationKind::Register(reg) => VarVisibility::InRegister {
                    register: reg.clone(),
                },
                DwarfLocationKind::StackSlot(slot) => VarVisibility::Spilled {
                    slot: slot.clone(),
                },
                DwarfLocationKind::ConstValue(val) => VarVisibility::ConstantFolded {
                    constant: val.clone(),
                },
                DwarfLocationKind::Missing => VarVisibility::OptimizedOut {
                    reason: if is_optimized {
                        "eliminated or merged by optimizer (no DWARF location)".to_owned()
                    } else {
                        "no DWARF location emitted".to_owned()
                    },
                },
            };
            VarVisibilityEntry {
                func_name: r.func_name.clone(),
                var_name: r.var_name.clone(),
                line: r.decl_line,
                is_param: r.is_param,
                visibility,
            }
        })
        .collect();
    VisibilityReport {
        profile: profile.to_owned(),
        is_optimized,
        entries,
    }
}

/// Analyze live variables at `(func, block, stmt_idx)` using backward MIR liveness.
pub fn analyze_mir_frame_visibility(
    func: &Function,
    block: BlockId,
    stmt_idx: usize,
    initialized: &[bool],
    sources: Option<&SourceMap>,
    is_optimized: bool,
) -> Vec<VarVisibilityEntry> {
    let live_now = compute_live_at(func, block, stmt_idx);
    let mut entries = Vec::new();
    for (idx, decl) in func.locals.iter().enumerate() {
        if decl.is_temporary {
            continue;
        }
        let lid = LocalId(idx as u32);
        let is_init = initialized.get(idx).copied().unwrap_or(false);
        let is_live = live_now.contains(&lid);
        let visibility = if is_init {
            VarVisibility::Live {
                location: format!("frame_slot[{idx}]"),
            }
        } else if !is_live && idx >= func.param_count {
            VarVisibility::DeadAfterLastUse
        } else {
            VarVisibility::OptimizedOut {
                reason: if is_optimized {
                    "uninitialized or eliminated before this point".to_owned()
                } else {
                    "not yet initialized on current execution path".to_owned()
                },
            }
        };
        let line = sources
            .and_then(|sm| sm.get(FileId(decl.span.file)))
            .map_or(0, |sf| sf.line_col(decl.span.start).line as u32);
        entries.push(VarVisibilityEntry {
            func_name: func.name.clone(),
            var_name: decl.name.clone(),
            line,
            is_param: idx < func.param_count,
            visibility,
        });
    }
    entries
}

/// Audit a whole MIR module for live vs optimized-out variable metadata coverage.
pub fn audit_module_visibility(
    module: &Module,
    sources: &SourceMap,
    profile: &str,
    is_optimized: bool,
) -> VisibilityReport {
    let mut entries = Vec::new();
    for func in &module.functions {
        if func.blocks.is_empty() || func.extern_c.is_some() || func.intrinsic.is_some() {
            continue;
        }
        let assigned = collect_assigned_locals(func);
        for (idx, decl) in func.locals.iter().enumerate() {
            if decl.is_temporary {
                continue;
            }
            let lid = LocalId(idx as u32);
            let is_param = idx < func.param_count;
            let visibility = if is_optimized {
                VarVisibility::OptimizedOut {
                    reason: "unverified in optimized build (pass --dwarf to inspect native debug info)"
                        .to_owned(),
                }
            } else if is_param {
                VarVisibility::Live {
                    location: format!("arg[{idx}]"),
                }
            } else if assigned.contains(&lid) {
                VarVisibility::Live {
                    location: format!("local[{idx}]"),
                }
            } else {
                VarVisibility::OptimizedOut {
                    reason: "never assigned or dead after lowering".to_owned(),
                }
            };
            let line = sources
                .get(FileId(decl.span.file))
                .map_or(0, |sf| sf.line_col(decl.span.start).line as u32);
            entries.push(VarVisibilityEntry {
                func_name: func.name.clone(),
                var_name: decl.name.clone(),
                line,
                is_param,
                visibility,
            });
        }
    }
    VisibilityReport {
        profile: profile.to_owned(),
        is_optimized,
        entries,
    }
}

/// Parse LLVM IR debug metadata (`!DILocalVariable`, `llvm.dbg.declare`, `llvm.dbg.value`)
/// to report honestly which declared variables retain live/value locations.
pub fn report_from_llvm_ir(llvm_ir: &str, profile: &str) -> VisibilityReport {
    let is_optimized = llvm_ir.contains("DISPFlagOptimized") || llvm_ir.contains("isOptimized: true");
    let mut vars: BTreeMap<String, (String, String, u32, bool)> = BTreeMap::new();
    let mut scopes: BTreeMap<String, String> = BTreeMap::new();
    let mut subprograms: BTreeMap<String, String> = BTreeMap::new();
    let mut has_location: BTreeSet<String> = BTreeSet::new();
    let mut const_folded: BTreeMap<String, String> = BTreeMap::new();

    for line in llvm_ir.lines() {
        let trimmed = line.trim();
        if let Some(eq_pos) = trimmed.find(" = ") {
            let md_id = trimmed[..eq_pos].trim_start_matches('!');
            if trimmed.contains("!DISubprogram(") {
                if let Some(name) = extract_attr_str(trimmed, "name: \"") {
                    subprograms.insert(md_id.to_owned(), name);
                }
            } else if trimmed.contains("!DILexicalBlock(")
                || trimmed.contains("!DILexicalBlockFile(")
            {
                if let Some(parent) = extract_md_ref(trimmed, "scope: !") {
                    scopes.insert(md_id.to_owned(), parent);
                }
            }
        }
        if trimmed.contains("@llvm.dbg.declare(") || trimmed.contains("@llvm.dbg.value(") {
            if let Some(meta_idx) = trimmed.find("metadata !") {
                let rest = &trimmed[meta_idx + "metadata !".len()..];
                let end = rest
                    .find(|c: char| !c.is_ascii_digit())
                    .unwrap_or(rest.len());
                let md_id = &rest[..end];
                if let Some(val_pos) = trimmed.find("llvm.dbg.value(metadata ") {
                    let arg_rest = &trimmed[val_pos + "llvm.dbg.value(metadata ".len()..];
                    if let Some(first_arg) = arg_rest.split(',').next() {
                        let first = first_arg.trim();
                        if first.contains("poison") || first.contains("undef") {
                            continue;
                        }
                        if first.starts_with("i32 ")
                            || first.starts_with("i64 ")
                            || first.starts_with("i8 ")
                            || first.starts_with("float ")
                            || first.starts_with("double ")
                        {
                            let val_tok = first.split_whitespace().nth(1).unwrap_or("");
                            if !val_tok.starts_with('%') {
                                const_folded.insert(md_id.to_owned(), val_tok.to_owned());
                            }
                        }
                    }
                }
                has_location.insert(md_id.to_owned());
            }
        }
        if let Some(eq_pos) = trimmed.find(" = !DILocalVariable(") {
            let md_id = trimmed[..eq_pos].trim_start_matches('!');
            let name = extract_attr_str(trimmed, "name: \"").unwrap_or_default();
            let scope_id = extract_md_ref(trimmed, "scope: !").unwrap_or_default();
            let line_no = extract_attr_u32(trimmed, "line: ").unwrap_or(0);
            let is_param = trimmed.contains(", arg: ");
            vars.insert(md_id.to_owned(), (scope_id, name, line_no, is_param));
        }
    }
    let mut entries = Vec::new();
    for (md_id, (scope_id, var_name, line, is_param)) in vars {
        let mut func_name = String::new();
        let mut sid: &str = scope_id.as_str();
        for _ in 0..32 {
            if let Some(name) = subprograms.get(sid) {
                func_name = name.clone();
                break;
            }
            match scopes.get(sid) {
                Some(parent) => sid = parent.as_str(),
                None => break,
            }
        }
        let visibility = if let Some(val) = const_folded.get(&md_id) {
            VarVisibility::ConstantFolded {
                constant: val.clone(),
            }
        } else if has_location.contains(&md_id) {
            VarVisibility::Live {
                location: format!("llvm-md!{md_id}"),
            }
        } else {
            VarVisibility::OptimizedOut {
                reason: "LLVM dropped dbg intrinsic for variable".to_owned(),
            }
        };
        entries.push(VarVisibilityEntry {
            func_name,
            var_name,
            line,
            is_param,
            visibility,
        });
    }
    VisibilityReport {
        profile: profile.to_owned(),
        is_optimized,
        entries,
    }
}

fn extract_md_ref(line: &str, key: &str) -> Option<String> {
    let start = line.find(key)? + key.len();
    let end = line[start..]
        .find(|c: char| !c.is_ascii_digit())
        .map_or(line.len(), |off| start + off);
    (end > start).then(|| line[start..end].to_owned())
}

fn extract_attr_str(line: &str, key: &str) -> Option<String> {
    let mut search = 0usize;
    while let Some(rel) = line[search..].find(key) {
        let idx = search + rel;
        let boundary_ok = idx == 0
            || !line.as_bytes()[idx - 1].is_ascii_alphanumeric()
                && line.as_bytes()[idx - 1] != b'_';
        if boundary_ok {
            let start = idx + key.len();
            let end = line[start..].find('"')? + start;
            return Some(line[start..end].to_owned());
        }
        search = idx + 1;
    }
    None
}

fn extract_attr_u32(line: &str, key: &str) -> Option<u32> {
    let mut search = 0usize;
    while let Some(rel) = line[search..].find(key) {
        let idx = search + rel;
        let boundary_ok = idx == 0
            || !line.as_bytes()[idx - 1].is_ascii_alphanumeric()
                && line.as_bytes()[idx - 1] != b'_';
        if boundary_ok {
            let start = idx + key.len();
            let end = line[start..]
                .find(|c: char| !c.is_ascii_digit())
                .map_or(line.len(), |off| start + off);
            return line[start..end].parse().ok();
        }
        search = idx + 1;
    }
    None
}

fn collect_assigned_locals(func: &Function) -> BTreeSet<LocalId> {
    let mut out = BTreeSet::new();
    for bb in &func.blocks {
        for stmt in &bb.stmts {
            match stmt {
                Statement::Assign { place, .. }
                | Statement::TableTake { dst: place, .. } => {
                    out.insert(place.local);
                }
                Statement::TableRemove { dst: Some(p), .. }
                | Statement::TableSwapRemove { dst: Some(p), .. }
                | Statement::ColumnsPop { dst: Some(p), .. }
                | Statement::ColumnsRemove { dst: Some(p), .. }
                | Statement::ColumnsSwapRemove { dst: Some(p), .. }
                | Statement::ColumnsWithAt { dst: Some(p), .. }
                | Statement::CapabilityCall { dst: Some(p), .. } => {
                    out.insert(p.local);
                }
                Statement::Swap { a, b, .. } => {
                    out.insert(a.local);
                    out.insert(b.local);
                }
                _ => {}
            }
        }
        if let Terminator::Call { dst: Some(p), .. } = &bb.terminator {
            out.insert(p.local);
        }
    }
    out
}

fn place_uses(place: &Place, out: &mut BTreeSet<LocalId>) {
    if !place.projections.is_empty() {
        out.insert(place.local);
    }
}

fn operand_uses(op: &Operand, out: &mut BTreeSet<LocalId>) {
    match op {
        Operand::Copy(p) | Operand::Move(p) => {
            out.insert(p.local);
        }
        Operand::Const(_) | Operand::FuncRef(_) => {}
    }
}

fn rvalue_uses(rv: &Rvalue, out: &mut BTreeSet<LocalId>) {
    match rv {
        Rvalue::Use(op)
        | Rvalue::UnaryOp { operand: op, .. }
        | Rvalue::Cast { operand: op, .. }
        | Rvalue::HandleParts(op)
        | Rvalue::TableNew { capacity: op, .. }
        | Rvalue::ColumnsNew { capacity: op, .. }
        | Rvalue::Alloc { count: op, .. } => operand_uses(op, out),
        Rvalue::BinaryOp { lhs, rhs, .. } => {
            operand_uses(lhs, out);
            operand_uses(rhs, out);
        }
        Rvalue::Aggregate { operands, .. } => {
            for op in operands {
                operand_uses(op, out);
            }
        }
        Rvalue::Borrow { place, .. }
        | Rvalue::EnumTag(place)
        | Rvalue::Len(place)
        | Rvalue::TableLen { table: place }
        | Rvalue::BufferCapacity { table: place }
        | Rvalue::TableMetric { table: place, .. }
        | Rvalue::BufferView { table: place, .. }
        | Rvalue::FreezeBuffer { table: place }
        | Rvalue::TableIntoColumns { table: place }
        | Rvalue::ColumnsLen { columns: place }
        | Rvalue::ColumnsCap { columns: place }
        | Rvalue::ColumnsProject { columns: place, .. }
        | Rvalue::ColumnsViewLen { view: place }
        | Rvalue::ColumnsViewField { view: place, .. }
        | Rvalue::ColumnsIntoTable { columns: place, .. } => {
            out.insert(place.local);
        }
        Rvalue::Subslice { place, start, end, .. } => {
            out.insert(place.local);
            operand_uses(start, out);
            operand_uses(end, out);
        }
        Rvalue::SliceOffset { base, sub } => {
            out.insert(base.local);
            out.insert(sub.local);
        }
        Rvalue::TableContains { table, handle: op }
        | Rvalue::TableInsert { table, value: op }
        | Rvalue::TableTryInsert { table, value: op, .. }
        | Rvalue::TableGet { table, handle: op }
        | Rvalue::TableGetMut { table, handle: op }
        | Rvalue::TableGetAt { table, dense_index: op }
        | Rvalue::TableHandleAt { table, dense_index: op } => {
            out.insert(table.local);
            operand_uses(op, out);
        }
        Rvalue::ColumnsTryPush { columns, value: op, .. }
        | Rvalue::ColumnsGetAt { columns, index: op } => {
            out.insert(columns.local);
            operand_uses(op, out);
        }
        Rvalue::StaticBytes(_) | Rvalue::ReadGlobal(_) => {}
    }
}

fn compute_live_at(func: &Function, target_block: BlockId, target_stmt: usize) -> BTreeSet<LocalId> {
    let n = func.blocks.len();
    let mut live_in: Vec<BTreeSet<LocalId>> = vec![BTreeSet::new(); n];
    let mut live_out: Vec<BTreeSet<LocalId>> = vec![BTreeSet::new(); n];

    let apply_term = |term: &Terminator, live: &mut BTreeSet<LocalId>| {
        if let Terminator::Call { dst: Some(p), .. } = term {
            if p.projections.is_empty() {
                live.remove(&p.local);
            } else {
                live.insert(p.local);
            }
        }
        match term {
            Terminator::Branch { cond, .. } => operand_uses(cond, live),
            Terminator::SwitchInt { discr, .. } => operand_uses(discr, live),
            Terminator::Call { callee, args, .. } => {
                operand_uses(callee, live);
                for a in args {
                    operand_uses(a, live);
                }
            }
            Terminator::Return { value, .. } => operand_uses(value, live),
            Terminator::Goto(_) | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
        }
    };

    let apply_stmt = |stmt: &Statement, live: &mut BTreeSet<LocalId>| match stmt {
        Statement::Assign { place, rvalue, .. } => {
            if place.projections.is_empty() {
                live.remove(&place.local);
            } else {
                place_uses(place, live);
            }
            rvalue_uses(rvalue, live);
        }
        Statement::WriteGlobal { value, .. } => operand_uses(value, live),
        Statement::Assert { cond, .. } => operand_uses(cond, live),
        Statement::Print { value: Some(v), .. } => operand_uses(v, live),
        Statement::StorageLive { local, .. } => {
            live.remove(local);
        }
        Statement::StorageDead { local, .. } => {
            live.remove(local);
        }
        Statement::Drop { place, .. } => {
            live.insert(place.local);
        }
        Statement::TableReserve { table, additional, .. } => {
            live.insert(table.local);
            operand_uses(additional, live);
        }
        Statement::TableSet { table, handle, value, .. } => {
            live.insert(table.local);
            operand_uses(handle, live);
            operand_uses(value, live);
        }
        Statement::TableSetAt { table, dense_index, value, .. } => {
            live.insert(table.local);
            operand_uses(dense_index, live);
            operand_uses(value, live);
        }
        Statement::TableRemove { table, handle, dst, .. }
        | Statement::TableSwapRemove { table, handle, dst, .. } => {
            if let Some(p) = dst {
                if p.projections.is_empty() {
                    live.remove(&p.local);
                } else {
                    place_uses(p, live);
                }
            }
            live.insert(table.local);
            operand_uses(handle, live);
        }
        Statement::TableTake { table, handle, dst, .. } => {
            if dst.projections.is_empty() {
                live.remove(&dst.local);
            } else {
                place_uses(dst, live);
            }
            live.insert(table.local);
            operand_uses(handle, live);
        }
        Statement::TableRetainMut { table, extra_args, .. }
        | Statement::TableForEachPairMut { table, extra_args, .. } => {
            live.insert(table.local);
            for a in extra_args {
                operand_uses(a, live);
            }
        }
        Statement::TablePairMut { table, handle_a, handle_b, extra_args, .. } => {
            live.insert(table.local);
            operand_uses(handle_a, live);
            operand_uses(handle_b, live);
            for a in extra_args {
                operand_uses(a, live);
            }
        }
        Statement::ColumnsReserve { columns, additional, .. } => {
            live.insert(columns.local);
            operand_uses(additional, live);
        }
        Statement::ColumnsClear { columns, .. } => {
            live.insert(columns.local);
        }
        Statement::ColumnsPush { columns, value, .. } => {
            live.insert(columns.local);
            operand_uses(value, live);
        }
        Statement::ColumnsSetAt { columns, index, value, .. } => {
            live.insert(columns.local);
            operand_uses(index, live);
            operand_uses(value, live);
        }
        Statement::ColumnsPop { columns, dst, .. } => {
            if let Some(p) = dst {
                if p.projections.is_empty() {
                    live.remove(&p.local);
                } else {
                    place_uses(p, live);
                }
            }
            live.insert(columns.local);
        }
        Statement::ColumnsRemove { columns, index, dst, .. }
        | Statement::ColumnsSwapRemove { columns, index, dst, .. } => {
            if let Some(p) = dst {
                if p.projections.is_empty() {
                    live.remove(&p.local);
                } else {
                    place_uses(p, live);
                }
            }
            live.insert(columns.local);
            operand_uses(index, live);
        }
        Statement::ColumnsRetainMut { columns, extra_args, .. } => {
            live.insert(columns.local);
            for a in extra_args {
                operand_uses(a, live);
            }
        }
        Statement::ColumnsWithAt { columns, index, extra_args, dst, .. } => {
            if let Some(p) = dst {
                if p.projections.is_empty() {
                    live.remove(&p.local);
                } else {
                    place_uses(p, live);
                }
            }
            live.insert(columns.local);
            operand_uses(index, live);
            for a in extra_args {
                operand_uses(a, live);
            }
        }
        Statement::CapabilityCall { args, dst, .. } => {
            if let Some(p) = dst {
                if p.projections.is_empty() {
                    live.remove(&p.local);
                } else {
                    live.insert(p.local);
                }
            }
            for a in args {
                operand_uses(a, live);
            }
        }
        Statement::Swap { a, b, .. } => {
            live.insert(a.local);
            live.insert(b.local);
        }
        _ => {}
    };

    let mut changed = true;
    let mut iters = 0usize;
    while changed && iters < 64 {
        changed = false;
        iters += 1;
        for bi in (0..n).rev() {
            let bb = &func.blocks[bi];
            let mut out = BTreeSet::new();
            for succ in bb.terminator.successors() {
                if let Some(s_in) = live_in.get(succ.index()) {
                    out.extend(s_in.iter().copied());
                }
            }
            let mut cur = out.clone();
            apply_term(&bb.terminator, &mut cur);
            for stmt in bb.stmts.iter().rev() {
                apply_stmt(stmt, &mut cur);
            }
            if out != live_out[bi] || cur != live_in[bi] {
                live_out[bi] = out;
                live_in[bi] = cur;
                changed = true;
            }
        }
    }

    let Some(bb) = func.blocks.get(target_block.index()) else {
        return BTreeSet::new();
    };
    let mut live = live_out[target_block.index()].clone();
    apply_term(&bb.terminator, &mut live);
    for stmt in bb.stmts.iter().skip(target_stmt).rev() {
        apply_stmt(stmt, &mut live);
    }
    live
}
