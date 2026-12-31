//! Heap-frame coroutine lowering for freestanding `wasm32`.
//!
//! Functions that can transitively execute `ChanRecvWait`, `ChanSendWait`,
//! `LockAcquire`, `LockWith` (when contended), `TaskScopeJoin`, or
//! `TaskScopeRun` are compiled to pollable state machines:
//!   `define internal i32 @__slime_coro_<fid>(ptr %frame, ptr %task, ptr %ret_out)`
//! returning `0` when complete (or when `task->trap_code != 0`) and `1` when
//! parked in `@__slime_ws_*`.
//!
//! Any local that is a parameter, address-taken, or live across a suspending
//! `Terminator::Call` lives directly at a fixed offset in `%frame`, so
//! `%l{id} = getelementptr i8, ptr %frame, i32 <off>` lets existing `FnEmitter`
//! statement/rvalue/place emission run untouched.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;

use slime_mir::{
    align_up, place_type, FuncId, FuncSig, FuncSigId, Function, LocalId, MirIntrinsic, Module,
    Operand, Place, Rvalue, Statement, Terminator, TrapCode, Type,
};

use crate::emit::{
    abi, llvm_type, llvm_type_size_align, shaped_storage_layout, sroa_enum_ret_ty, view_shapes,
    CodegenError, CodegenOptions, FnEmitter, SoaLayouts, Target, TrapMsgs,
};
use crate::runtime::wasm_sched::{
    module_uses_wasm_parked_waits, FRAME_HDR_BYTES, LOCK_HDR_BYTES, TASK_OFF_TRAP_CODE,
    TASK_OFF_WAIT_RC,
};

#[derive(Clone, Debug)]
pub(crate) struct FrameLayout {
    pub(crate) total_bytes: u32,
    pub(crate) local_offsets: BTreeMap<LocalId, u32>,
    pub(crate) child_ret_off: Option<u32>,
    pub(crate) send_buf_off: Option<u32>,
    pub(crate) lock_blk_off: Option<u32>,
    pub(crate) lock_extra_off: Option<u32>,
}

#[derive(Default)]
pub(crate) struct CoroPlan {
    pub(crate) coro_fns: BTreeSet<FuncId>,
    pub(crate) coro_indirect: BTreeSet<FuncSigId>,
    indirect_candidates: BTreeMap<FuncSigId, Vec<FuncId>>,
    pub(crate) layouts: BTreeMap<FuncId, FrameLayout>,
    task_wraps: BTreeSet<FuncId>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Node {
    Fn(FuncId),
    Ind(FuncSigId),
}

enum SuspendKind {
    ChanRecvWait { elem_ty: Type },
    ChanSendWait { elem_ty: Type },
    LockAcquire,
    LockWith { elem_ty: Type, callback: FuncId },
    TaskScopeJoin,
    TaskScopeRun { tasks: Vec<FuncId>, on_cancel: Vec<FuncId> },
    CoroCall(FuncId),
    IndirectCall(FuncSigId),
}

fn direct_or_indirect_callee(m: &Module, f: &Function, term: &Terminator) -> Option<Node> {
    match term {
        Terminator::Call { callee: Operand::FuncRef(id), .. } => Some(Node::Fn(*id)),
        Terminator::Call { callee: Operand::Copy(p) | Operand::Move(p), .. } => {
            let (Type::Func(sid), _) = place_type(m, f, p).ok()? else {
                return None;
            };
            Some(Node::Ind(sid))
        }
        _ => None,
    }
}

fn is_direct_suspend_intrinsic(intr: &MirIntrinsic) -> bool {
    matches!(
        intr,
        MirIntrinsic::ChanRecvWait { .. }
            | MirIntrinsic::ChanSendWait { .. }
            | MirIntrinsic::LockAcquire
            | MirIntrinsic::LockWith { .. }
            | MirIntrinsic::TaskScopeJoin
            | MirIntrinsic::TaskScopeRun { .. }
    )
}

impl CoroPlan {
    pub(crate) fn analyze(
        m: &Module,
        address_taken: &HashSet<FuncId>,
    ) -> Self {
        let mut plan = Self::default();
        if !module_uses_wasm_parked_waits(m) {
            return plan;
        }
        let mut callers: BTreeMap<Node, Vec<Node>> = BTreeMap::new();
        let mut seeds: Vec<Node> = Vec::new();
        let mut sig_index: Option<HashMap<FuncSig, Vec<FuncId>>> = None;

        // First collect edges across all functions (and mark TaskSpawn / TaskScopeRun targets).
        for f in &m.functions {
            if let Some(intr) = &f.intrinsic {
                if is_direct_suspend_intrinsic(intr) {
                    seeds.push(Node::Fn(f.id));
                }
                if let MirIntrinsic::LockWith { callback, .. } = intr {
                    callers.entry(Node::Fn(*callback)).or_default().push(Node::Fn(f.id));
                    seeds.push(Node::Fn(*callback));
                }
                continue;
            }
            for b in &f.blocks {
                if let Some(callee) = direct_or_indirect_callee(m, f, &b.terminator) {
                    callers.entry(callee).or_default().push(Node::Fn(f.id));
                    if let Node::Ind(sid) = callee {
                        let idx = sig_index.get_or_insert_with(|| {
                            let mut map: HashMap<FuncSig, Vec<FuncId>> = HashMap::new();
                            for cand in &m.functions {
                                if address_taken.contains(&cand.id) || cand.is_pub {
                                    if let Some(sig) = m.func_sig(cand.id) {
                                        map.entry(sig).or_default().push(cand.id);
                                    }
                                }
                            }
                            map
                        });
                        if let Some(cands) = idx.get(&m.func_sigs[sid.index()]) {
                            for &cid in cands {
                                callers.entry(Node::Fn(cid)).or_default().push(Node::Ind(sid));
                            }
                            plan.indirect_candidates.entry(sid).or_insert_with(|| cands.clone());
                        }
                    }
                }
            }
        }

        // Reverse-BFS from suspend intrinsic seeds to compute transitive suspending closure.
        let mut visited: BTreeSet<Node> = BTreeSet::new();
        while let Some(node) = seeds.pop() {
            if !visited.insert(node) {
                continue;
            }
            match node {
                Node::Fn(fid) => {
                    let f = &m.functions[fid.index()];
                    if f.intrinsic.is_none() && f.extern_c.is_none() {
                        plan.coro_fns.insert(fid);
                    }
                }
                Node::Ind(sid) => {
                    plan.coro_indirect.insert(sid);
                }
            }
            if let Some(parents) = callers.get(&node) {
                for &p in parents {
                    if !visited.contains(&p) {
                        seeds.push(p);
                    }
                }
            }
        }
        plan.indirect_candidates.retain(|sid, _| plan.coro_indirect.contains(sid));

        // Classify task_fn targets of TaskSpawn / TaskScopeRun.
        for f in &m.functions {
            match &f.intrinsic {
                Some(MirIntrinsic::TaskSpawn { task_fn, .. }) => {
                    if !plan.coro_fns.contains(task_fn) {
                        plan.task_wraps.insert(*task_fn);
                    }
                }
                Some(MirIntrinsic::TaskScopeRun { tasks, .. }) => {
                    for &tf in tasks {
                        if !plan.coro_fns.contains(&tf) {
                            plan.task_wraps.insert(tf);
                        }
                    }
                }
                _ => {}
            }
        }

        // Compute compact heap-frame layouts for all coro functions.
        let fids: Vec<FuncId> = plan.coro_fns.iter().copied().collect();
        for fid in fids {
            let layout = compute_frame_layout(m, &m.functions[fid.index()], &plan);
            plan.layouts.insert(fid, layout);
        }
        plan
    }

    pub(crate) fn is_coro(&self, fid: FuncId) -> bool {
        self.coro_fns.contains(&fid)
    }

    pub(crate) fn layout(&self, fid: FuncId) -> Option<&FrameLayout> {
        self.layouts.get(&fid)
    }

    fn classify_call(&self, m: &Module, f: &Function, callee: &Operand) -> Option<SuspendKind> {
        match callee {
            Operand::FuncRef(fid) => {
                let target = &m.functions[fid.index()];
                match &target.intrinsic {
                    Some(MirIntrinsic::ChanRecvWait { elem_ty }) => {
                        Some(SuspendKind::ChanRecvWait { elem_ty: elem_ty.clone() })
                    }
                    Some(MirIntrinsic::ChanSendWait { elem_ty }) => {
                        Some(SuspendKind::ChanSendWait { elem_ty: elem_ty.clone() })
                    }
                    Some(MirIntrinsic::LockAcquire) => Some(SuspendKind::LockAcquire),
                    Some(MirIntrinsic::LockWith { elem_ty, callback }) => Some(SuspendKind::LockWith {
                        elem_ty: elem_ty.clone(),
                        callback: *callback,
                    }),
                    Some(MirIntrinsic::TaskScopeJoin) => Some(SuspendKind::TaskScopeJoin),
                    Some(MirIntrinsic::TaskScopeRun { tasks, on_cancel }) => {
                        Some(SuspendKind::TaskScopeRun {
                            tasks: tasks.clone(),
                            on_cancel: on_cancel.clone(),
                        })
                    }
                    _ if self.coro_fns.contains(fid) => Some(SuspendKind::CoroCall(*fid)),
                    _ => None,
                }
            }
            Operand::Copy(p) | Operand::Move(p) => {
                let (Type::Func(sid), _) = place_type(m, f, p).ok()? else {
                    return None;
                };
                self.coro_indirect.contains(&sid).then_some(SuspendKind::IndirectCall(sid))
            }
            _ => None,
        }
    }

    pub(crate) fn emit_helpers(&self, out: &mut String, m: &Module, options: &CodegenOptions) {
        if self.coro_fns.is_empty() && self.task_wraps.is_empty() && self.coro_indirect.is_empty() {
            return;
        }
        // Thin coroutine shims for non-suspending TaskSpawn / TaskScopeRun targets.
        for &fid in &self.task_wraps {
            let tf = &m.functions[fid.index()];
            let _ = writeln!(
                out,
                "define internal i32 @__slime_coro_task_wrap_{}(ptr %frame, ptr %task, ptr %ret_out) nounwind #0 {{",
                fid.0
            );
            let _ = writeln!(out, "  %arg = load i64, ptr %frame, align 8");
            let _ = writeln!(out, "  %rc = call i32 @{}(i64 %arg)", tf.name);
            let _ = writeln!(out, "  store i32 %rc, ptr %ret_out, align 4");
            let _ = writeln!(out, "  ret i32 0");
            let _ = writeln!(out, "}}\n");
        }

        // Dispatch helpers for indirect function-pointer calls that may target a coroutine.
        for (&sid, cands) in &self.indirect_candidates {
            let sig = &m.func_sigs[sid.index()];
            let ret_lty = llvm_type(m, &sig.ret);
            let ret_is_void = ret_lty == "{}";
            let mut sig_params = vec!["ptr %target".to_owned()];
            for (i, pty) in sig.params.iter().enumerate() {
                if matches!(pty, Type::Unit) {
                    continue;
                }
                sig_params.push(format!("{} %a{i}", llvm_type(m, pty)));
            }
            sig_params.push("ptr %parent_frame".to_owned());
            sig_params.push("ptr %task".to_owned());
            sig_params.push("ptr %ret_out".to_owned());
            let _ = writeln!(
                out,
                "define internal i32 @__slime_coro_ind_{}({}) nounwind #0 {{",
                sid.0,
                sig_params.join(", ")
            );
            let _ = writeln!(out, "entry:");
            for &cid in cands.iter().filter(|id| self.coro_fns.contains(id)) {
                let cf = &m.functions[cid.index()];
                let layout = &self.layouts[&cid];
                let _ = writeln!(out, "  %m_{} = icmp eq ptr %target, @{}", cid.0, cf.name);
                let _ = writeln!(out, "  br i1 %m_{}, label %go_{}, label %nx_{}", cid.0, cid.0, cid.0);
                let _ = writeln!(out, "go_{}:", cid.0);
                let _ = writeln!(out, "  %cf_{} = call ptr @__slime_alloc(i64 {})", cid.0, layout.total_bytes);
                let _ = writeln!(out, "  call void @llvm.memset.p0.p0.i64(ptr %cf_{}, i8 0, i64 {FRAME_HDR_BYTES}, i1 false)", cid.0);
                for (i, p) in cf.param_locals().iter().enumerate() {
                    if matches!(p.ty, Type::Unit) {
                        continue;
                    }
                    let off = layout.local_offsets[&p.id];
                    let plty = llvm_type(m, &p.ty);
                    let (_, al) = llvm_type_size_align(m, &p.ty, Target::Wasm32);
                    let _ = writeln!(out, "  %pp_{}_{i} = getelementptr i8, ptr %cf_{}, i32 {off}", cid.0, cid.0);
                    let _ = writeln!(out, "  store {plty} %a{i}, ptr %pp_{}_{i}, align {}", cid.0, al.max(1));
                }
                let _ = writeln!(out, "  store ptr %cf_{}, ptr %parent_frame, align 4", cid.0);
                let _ = writeln!(out, "  %cpp_{} = getelementptr i8, ptr %parent_frame, i32 4", cid.0);
                let _ = writeln!(out, "  store ptr @__slime_coro_{}, ptr %cpp_{}, align 4", cid.0, cid.0);
                let _ = writeln!(
                    out,
                    "  %st_{} = call i32 @__slime_coro_{}(ptr %cf_{}, ptr %task, ptr %ret_out)",
                    cid.0, cid.0, cid.0
                );
                let _ = writeln!(out, "  ret i32 %st_{}", cid.0);
                let _ = writeln!(out, "nx_{}:", cid.0);
            }
            // Non-coroutine fallback target.
            let _ = writeln!(out, "  store ptr null, ptr %parent_frame, align 4");
            let _ = writeln!(out, "  %cpp_fb = getelementptr i8, ptr %parent_frame, i32 4");
            let _ = writeln!(out, "  store ptr null, ptr %cpp_fb, align 4");
            let mut call_args = Vec::new();
            let mut abi_params = abi::Parameters::new(m, options, &sig.ret);
            for (i, pty) in sig.params.iter().enumerate() {
                let mode = abi_params.next(m, pty, options);
                if matches!(pty, Type::Unit) {
                    continue;
                }
                let plty = llvm_type(m, pty);
                match mode {
                    abi::ParamAbi::StackSlice => {
                        let _ = writeln!(out, "  %sl_{i} = alloca %slime.Slice, align 4");
                        let _ = writeln!(out, "  store %slime.Slice %a{i}, ptr %sl_{i}, align 4");
                        call_args.push(format!("ptr byval(%slime.Slice) align 8 %sl_{i}"));
                    }
                    abi::ParamAbi::Indirect(prefix) => {
                        let (_, al) = llvm_type_size_align(m, pty, Target::Wasm32);
                        let _ = writeln!(out, "  %in_{i} = alloca {plty}, align {}", al.max(1));
                        let _ = writeln!(out, "  store {plty} %a{i}, ptr %in_{i}, align {}", al.max(1));
                        call_args.push(format!("{prefix} %in_{i}"));
                    }
                    abi::ParamAbi::Coerced(cty) => {
                        let (_, al) = llvm_type_size_align(m, pty, Target::Wasm32);
                        let cal = abi::coerced_align(cty, al);
                        let _ = writeln!(out, "  %co_{i} = alloca {plty}, align {}", al.max(1));
                        let _ = writeln!(out, "  store {plty} %a{i}, ptr %co_{i}, align {}", al.max(1));
                        let _ = writeln!(out, "  %cv_{i} = load {cty}, ptr %co_{i}, align {cal}");
                        call_args.push(format!("{cty} %cv_{i}"));
                    }
                    abi::ParamAbi::Direct => {
                        call_args.push(format!("{plty} %a{i}"));
                    }
                }
            }
            if ret_is_void {
                let _ = writeln!(out, "  call void %target({})", call_args.join(", "));
            } else {
                let (_, al) = llvm_type_size_align(m, &sig.ret, Target::Wasm32);
                let _ = writeln!(out, "  %rv = call {ret_lty} %target({})", call_args.join(", "));
                let _ = writeln!(out, "  store {ret_lty} %rv, ptr %ret_out, align {}", al.max(1));
            }
            let _ = writeln!(out, "  ret i32 0");
            let _ = writeln!(out, "}}\n");
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn emit_spawn_task(
        &self,
        out: &mut String,
        m: &Module,
        scope_ptr: &str,
        task_fn: FuncId,
        on_cancel: Option<FuncId>,
        ctx_val: &str,
        prefix: &str,
    ) {
        let tf = &m.functions[task_fn.index()];
        let oc_ptr = match on_cancel {
            Some(cf) => format!("@{}", m.functions[cf.index()].name),
            None => "null".to_owned(),
        };
        if let Some(layout) = self.layouts.get(&task_fn) {
            let _ = writeln!(out, "  %{prefix}_fr = call ptr @__slime_alloc(i64 {})", layout.total_bytes);
            let _ = writeln!(
                out,
                "  call void @llvm.memset.p0.p0.i64(ptr %{prefix}_fr, i8 0, i64 {FRAME_HDR_BYTES}, i1 false)"
            );
            if let Some(p0) = tf.param_locals().first() {
                if let Some(&off) = layout.local_offsets.get(&p0.id) {
                    let _ = writeln!(out, "  %{prefix}_p0 = getelementptr i8, ptr %{prefix}_fr, i32 {off}");
                    let _ = writeln!(out, "  store i64 {ctx_val}, ptr %{prefix}_p0, align 8");
                }
            }
            let _ = writeln!(
                out,
                "  %{prefix}_t = call ptr @__slime_ws_task_new(ptr %{prefix}_fr, ptr @__slime_coro_{}, ptr {scope_ptr}, ptr {oc_ptr}, i64 {ctx_val})",
                task_fn.0
            );
        } else {
            let _ = writeln!(out, "  %{prefix}_fr = call ptr @__slime_alloc(i64 8)");
            let _ = writeln!(out, "  store i64 {ctx_val}, ptr %{prefix}_fr, align 8");
            let _ = writeln!(
                out,
                "  %{prefix}_t = call ptr @__slime_ws_task_new(ptr %{prefix}_fr, ptr @__slime_coro_task_wrap_{}, ptr {scope_ptr}, ptr {oc_ptr}, i64 {ctx_val})",
                task_fn.0
            );
        }
        let _ = writeln!(out, "  call void @__slime_ws_ready_push(ptr %{prefix}_t)");
    }
}

fn collect_operand_uses(op: &Operand, out: &mut BTreeSet<LocalId>) {
    match op {
        Operand::Copy(p) | Operand::Move(p) => collect_place_uses(p, out),
        Operand::Const(_) | Operand::FuncRef(_) => {}
    }
}

fn collect_place_uses(p: &Place, out: &mut BTreeSet<LocalId>) {
    out.insert(p.local);
    for proj in &p.projections {
        if let slime_mir::Projection::Index(idx) = proj {
            out.insert(*idx);
        }
    }
}

fn collect_rvalue_uses(rv: &Rvalue, uses: &mut BTreeSet<LocalId>, addr_taken: &mut BTreeSet<LocalId>) {
    match rv {
        Rvalue::Use(op)
        | Rvalue::UnaryOp { operand: op, .. }
        | Rvalue::Cast { operand: op, .. }
        | Rvalue::HandleParts(op) => {
            collect_operand_uses(op, uses);
        }
        Rvalue::BinaryOp { lhs, rhs, .. } => {
            collect_operand_uses(lhs, uses);
            collect_operand_uses(rhs, uses);
        }
        Rvalue::Aggregate { operands, .. } => {
            for op in operands {
                collect_operand_uses(op, uses);
            }
        }
        Rvalue::Borrow { place, .. } => {
            collect_place_uses(place, uses);
            addr_taken.insert(place.local);
        }
        Rvalue::Len(p)
        | Rvalue::EnumTag(p)
        | Rvalue::TableLen { table: p }
        | Rvalue::BufferView { table: p, .. }
        | Rvalue::FreezeBuffer { table: p }
        | Rvalue::TableIntoColumns { table: p }
        | Rvalue::ColumnsLen { columns: p }
        | Rvalue::ColumnsCap { columns: p }
        | Rvalue::ColumnsProject { columns: p, .. }
        | Rvalue::ColumnsIntoTable { columns: p, .. }
        | Rvalue::ColumnsViewLen { view: p }
        | Rvalue::ColumnsViewField { view: p, .. } => {
            collect_place_uses(p, uses);
        }
        Rvalue::SliceOffset { base, sub } => {
            collect_place_uses(base, uses);
            collect_place_uses(sub, uses);
        }
        Rvalue::Subslice { place, start, end, .. } => {
            collect_place_uses(place, uses);
            collect_operand_uses(start, uses);
            collect_operand_uses(end, uses);
        }
        Rvalue::TableInsert { table, value }
        | Rvalue::TableTryInsert { table, value, .. } => {
            collect_place_uses(table, uses);
            collect_operand_uses(value, uses);
        }
        Rvalue::TableGet { table, handle: op }
        | Rvalue::TableContains { table, handle: op }
        | Rvalue::TableGetMut { table, handle: op }
        | Rvalue::TableGetAt { table, dense_index: op }
        | Rvalue::TableHandleAt { table, dense_index: op }
        | Rvalue::ColumnsGetAt { columns: table, index: op }
        | Rvalue::ColumnsTryPush { columns: table, value: op, .. } => {
            collect_place_uses(table, uses);
            collect_operand_uses(op, uses);
        }
        Rvalue::Alloc { count, .. }
        | Rvalue::TableNew { capacity: count, .. }
        | Rvalue::ColumnsNew { capacity: count, .. } => {
            collect_operand_uses(count, uses);
        }
        Rvalue::StaticBytes(_) | Rvalue::ReadGlobal(_) => {}
    }
}

fn collect_stmt_uses_defs(
    stmt: &Statement,
    uses: &mut BTreeSet<LocalId>,
    defs: &mut BTreeSet<LocalId>,
    addr_taken: &mut BTreeSet<LocalId>,
) {
    match stmt {
        Statement::Assign { place, rvalue, .. } => {
            collect_rvalue_uses(rvalue, uses, addr_taken);
            if place.is_plain_local() {
                defs.insert(place.local);
            } else {
                collect_place_uses(place, uses);
            }
        }
        Statement::WriteGlobal { value, .. } => collect_operand_uses(value, uses),
        Statement::Assert { cond, .. } => collect_operand_uses(cond, uses),
        Statement::Drop { place, .. } => collect_place_uses(place, uses),
        Statement::TableSet { table, handle: a, value: b, .. }
        | Statement::TableSetAt { table, dense_index: a, value: b, .. }
        | Statement::ColumnsSetAt { columns: table, index: a, value: b, .. } => {
            collect_place_uses(table, uses);
            collect_operand_uses(a, uses);
            collect_operand_uses(b, uses);
        }
        Statement::TableReserve { table, additional: op, .. }
        | Statement::ColumnsReserve { columns: table, additional: op, .. }
        | Statement::ColumnsPush { columns: table, value: op, .. } => {
            collect_place_uses(table, uses);
            collect_operand_uses(op, uses);
        }
        Statement::TableRemove { table, handle: op, dst, .. }
        | Statement::TableSwapRemove { table, handle: op, dst, .. }
        | Statement::ColumnsRemove { columns: table, index: op, dst, .. }
        | Statement::ColumnsSwapRemove { columns: table, index: op, dst, .. } => {
            collect_place_uses(table, uses);
            collect_operand_uses(op, uses);
            if let Some(d) = dst {
                if d.is_plain_local() { defs.insert(d.local); } else { collect_place_uses(d, uses); }
            }
        }
        Statement::TableTake { table, handle, dst, .. } => {
            collect_place_uses(table, uses);
            collect_operand_uses(handle, uses);
            if dst.is_plain_local() { defs.insert(dst.local); } else { collect_place_uses(dst, uses); }
        }
        Statement::TableRetainMut { table, extra_args, .. }
        | Statement::TableForEachPairMut { table, extra_args, .. }
        | Statement::ColumnsRetainMut { columns: table, extra_args, .. } => {
            collect_place_uses(table, uses);
            for a in extra_args {
                collect_operand_uses(a, uses);
            }
        }
        Statement::TablePairMut { table, handle_a, handle_b, extra_args, .. } => {
            collect_place_uses(table, uses);
            collect_operand_uses(handle_a, uses);
            collect_operand_uses(handle_b, uses);
            for a in extra_args {
                collect_operand_uses(a, uses);
            }
        }
        Statement::ColumnsClear { columns, .. } => collect_place_uses(columns, uses),
        Statement::ColumnsPop { columns, dst, .. } => {
            collect_place_uses(columns, uses);
            if let Some(d) = dst {
                if d.is_plain_local() { defs.insert(d.local); } else { collect_place_uses(d, uses); }
            }
        }
        Statement::ColumnsWithAt { columns, index, extra_args, dst, .. } => {
            collect_place_uses(columns, uses);
            collect_operand_uses(index, uses);
            for a in extra_args {
                collect_operand_uses(a, uses);
            }
            if let Some(d) = dst {
                if d.is_plain_local() { defs.insert(d.local); } else { collect_place_uses(d, uses); }
            }
        }
        Statement::Swap { a, b, .. } => {
            collect_place_uses(a, uses);
            collect_place_uses(b, uses);
        }
        Statement::CapabilityCall { args, dst, .. } => {
            for a in args {
                collect_operand_uses(a, uses);
            }
            if let Some(d) = dst {
                if d.is_plain_local() { defs.insert(d.local); } else { collect_place_uses(d, uses); }
            }
        }
        Statement::Print { value, .. } => {
            if let Some(v) = value {
                collect_operand_uses(v, uses);
            }
        }
        Statement::StorageLive { .. } | Statement::StorageDead { .. } | Statement::Nop { .. } => {}
    }
}

fn term_succs(term: &Terminator) -> Vec<u32> {
    match term {
        Terminator::Goto(b) => vec![b.0],
        Terminator::Branch { then_block, else_block, .. } => vec![then_block.0, else_block.0],
        Terminator::SwitchInt { targets, otherwise, .. } => {
            let mut v: Vec<u32> = targets.iter().map(|(_, b)| b.0).collect();
            v.push(otherwise.0);
            v
        }
        Terminator::Call { next, .. } => vec![next.0],
        Terminator::Return { .. } | Terminator::Trap { .. } | Terminator::Unreachable { .. } => Vec::new(),
    }
}

fn compute_frame_layout(m: &Module, f: &Function, plan: &CoroPlan) -> FrameLayout {
    let mut spilled: BTreeSet<LocalId> = BTreeSet::new();
    let mut addr_taken: BTreeSet<LocalId> = BTreeSet::new();
    for p in f.param_locals() {
        spilled.insert(p.id);
    }

    let n = f.blocks.len();
    let bb_idx: HashMap<u32, usize> = f.blocks.iter().enumerate().map(|(i, b)| (b.id.0, i)).collect();
    let mut gen_sets: Vec<BTreeSet<LocalId>> = vec![BTreeSet::new(); n];
    let mut kill_sets: Vec<BTreeSet<LocalId>> = vec![BTreeSet::new(); n];
    let mut suspend_blocks: Vec<bool> = vec![false; n];
    let mut max_child_ret: Option<(u32, u32)> = None;
    let mut max_send_buf: Option<(u32, u32)> = None;
    let mut need_lock_blk = false;
    let mut need_lock_extra = false;

    for (bi, b) in f.blocks.iter().enumerate() {
        let mut uses = BTreeSet::new();
        let mut defs = BTreeSet::new();
        // Walk backwards inside the block so intra-block def-before-use works cleanly.
        match &b.terminator {
            Terminator::Call { callee, args, dst, .. } => {
                if let Some(d) = dst {
                    if d.is_plain_local() {
                        defs.insert(d.local);
                    } else {
                        collect_place_uses(d, &mut uses);
                    }
                }
                if let Some(kind) = plan.classify_call(m, f, callee) {
                    suspend_blocks[bi] = true;
                    // Non-plain `dst` projections run in the resume block, so their locals must survive suspension even when dead afterward.
                    if let Some(d) = dst {
                        if !d.is_plain_local() {
                            collect_place_uses(d, &mut spilled);
                        }
                    }
                    match kind {
                        SuspendKind::ChanRecvWait { .. } => {
                            let (sz, al) = llvm_type_size_align(m, &Type::I32, Target::Wasm32);
                            bump_max(&mut max_child_ret, sz, al);
                        }
                        SuspendKind::ChanSendWait { elem_ty } => {
                            let (sz, al) = llvm_type_size_align(m, &elem_ty, Target::Wasm32);
                            bump_max(&mut max_send_buf, sz.max(1), al.max(1));
                        }
                        SuspendKind::LockWith { callback, .. } => {
                            need_lock_blk = true;
                            need_lock_extra = true;
                            let cb_ret = &m.functions[callback.index()].ret_ty;
                            if !matches!(cb_ret, Type::Unit) {
                                let (sz, al) = llvm_type_size_align(m, cb_ret, Target::Wasm32);
                                bump_max(&mut max_child_ret, sz, al);
                            }
                        }
                        SuspendKind::CoroCall(fid) => {
                            let rty = &m.functions[fid.index()].ret_ty;
                            if !matches!(rty, Type::Unit) {
                                let (sz, al) = llvm_type_size_align(m, rty, Target::Wasm32);
                                bump_max(&mut max_child_ret, sz, al);
                            }
                        }
                        SuspendKind::IndirectCall(sid) => {
                            let rty = &m.func_sigs[sid.index()].ret;
                            if !matches!(rty, Type::Unit) {
                                let (sz, al) = llvm_type_size_align(m, rty, Target::Wasm32);
                                bump_max(&mut max_child_ret, sz, al);
                            }
                        }
                        SuspendKind::LockAcquire => {
                            need_lock_blk = true;
                        }
                        SuspendKind::TaskScopeJoin | SuspendKind::TaskScopeRun { .. } => {}
                    }
                }
                for a in args {
                    collect_operand_uses(a, &mut uses);
                }
                collect_operand_uses(callee, &mut uses);
            }
            Terminator::Branch { cond, .. } => collect_operand_uses(cond, &mut uses),
            Terminator::SwitchInt { discr, .. } => collect_operand_uses(discr, &mut uses),
            Terminator::Return { value, .. } => collect_operand_uses(value, &mut uses),
            Terminator::Goto(_) | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
        }
        for stmt in b.stmts.iter().rev() {
            let mut su = BTreeSet::new();
            let mut sd = BTreeSet::new();
            collect_stmt_uses_defs(stmt, &mut su, &mut sd, &mut addr_taken);
            for d in &sd {
                uses.remove(d);
                defs.insert(*d);
            }
            uses.extend(su);
        }
        gen_sets[bi] = uses;
        kill_sets[bi] = defs;
    }

    // Standard backward liveness fixpoint.
    let mut live_in: Vec<BTreeSet<LocalId>> = vec![BTreeSet::new(); n];
    let mut live_out: Vec<BTreeSet<LocalId>> = vec![BTreeSet::new(); n];
    let mut changed = true;
    while changed {
        changed = false;
        for bi in (0..n).rev() {
            let mut out = BTreeSet::new();
            for sbb in term_succs(&f.blocks[bi].terminator) {
                if let Some(&si) = bb_idx.get(&sbb) {
                    out.extend(live_in[si].iter().copied());
                }
            }
            let mut inp = gen_sets[bi].clone();
            for &l in &out {
                if !kill_sets[bi].contains(&l) {
                    inp.insert(l);
                }
            }
            if out != live_out[bi] || inp != live_in[bi] {
                live_out[bi] = out;
                live_in[bi] = inp;
                changed = true;
            }
        }
    }

    spilled.extend(addr_taken);
    for (bi, &is_susp) in suspend_blocks.iter().enumerate() {
        if is_susp {
            spilled.extend(live_out[bi].iter().copied());
        }
    }

    let shapes = view_shapes(f, Target::Wasm32);
    let mut off = FRAME_HDR_BYTES;
    let mut local_offsets = BTreeMap::new();
    for l in &f.locals {
        if !spilled.contains(&l.id) {
            continue;
        }
        let shape = shapes[l.id.index()].as_ref();
        let (sz, al) = shaped_storage_layout(m, &l.ty, Target::Wasm32, shape);
        if sz == 0 {
            continue;
        }
        off = align_up(off, al.max(1));
        local_offsets.insert(l.id, off);
        off += sz;
    }

    let child_ret_off = max_child_ret.map(|(sz, al)| {
        off = align_up(off, al.max(1));
        let slot = off;
        off += sz;
        slot
    });
    let send_buf_off = max_send_buf.map(|(sz, al)| {
        off = align_up(off, al.max(1));
        let slot = off;
        off += sz;
        slot
    });
    let lock_blk_off = need_lock_blk.then(|| {
        off = align_up(off, 4);
        let slot = off;
        off += 4;
        slot
    });
    let lock_extra_off = need_lock_extra.then(|| {
        off = align_up(off, 8);
        let slot = off;
        off += 8;
        slot
    });

    FrameLayout {
        total_bytes: align_up(off, 8).max(FRAME_HDR_BYTES),
        local_offsets,
        child_ret_off,
        send_buf_off,
        lock_blk_off,
        lock_extra_off,
    }
}

fn bump_max(slot: &mut Option<(u32, u32)>, sz: u32, al: u32) {
    let al = al.max(1);
    *slot = Some(match *slot {
        Some((cs, ca)) => (cs.max(sz), ca.max(al)),
        None => (sz, al),
    });
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_coro_and_wrapper(
    out: &mut String,
    m: &Module,
    f: &Function,
    options: &CodegenOptions,
    plan: &CoroPlan,
    tbaa: &mut crate::tbaa::Tbaa,
    fn_facts: Option<&crate::facts::proved::FnFacts>,
    attr_group: usize,
    slice_checks: &mut BTreeSet<(u32, u32)>,
    pending_retain_fns: &mut Vec<String>,
    sroa_enum_rets: &HashMap<FuncId, (slime_mir::EnumId, u32)>,
    layouts: &SoaLayouts,
    trap_table: &mut slime_mir::TrapTable,
    sources: Option<&slime_diagnostics::SourceMap>,
    trap_sources: Option<&slime_diagnostics::SourceMap>,
    trap_msgs: Option<&mut TrapMsgs>,
    fault_inject: bool,
    record_files: Option<&slime_diagnostics::SourceMap>,
) -> Result<(), CodegenError> {
    let layout = plan
        .layout(f.id)
        .ok_or_else(|| CodegenError::new(format!("missing coro layout for {}", f.name)))?;
    let mut coro_body = String::new();
    let mut dispatch_arms: Vec<(u32, String)> = Vec::new();
    let mut next_state: u32 = 1;

    if let Some(ff) = fn_facts {
        ff.install_alias_scopes(tbaa, None);
    } else {
        tbaa.clear_active_alias_scopes();
    }
    let mut em = FnEmitter::new(
        m,
        f,
        options,
        tbaa,
        slice_checks,
        pending_retain_fns,
        sroa_enum_rets,
        layouts,
        trap_table,
        sources,
        trap_sources,
        trap_msgs,
    );
    em.in_coro = true;
    em.fault_inject = fault_inject;
    em.record_files = record_files;

    // Bind frame-resident locals to GEPs into `%__slime_frame`; keep non-spilled locals on stack.
    for l in &f.locals {
        let shape = em.view_shapes[l.id.index()].as_ref();
        let (sz, al) = shaped_storage_layout(m, &l.ty, Target::Wasm32, shape);
        if sz == 0 {
            continue;
        }
        if let Some(&off) = layout.local_offsets.get(&l.id) {
            let _ = writeln!(em.out, "  %l{} = getelementptr i8, ptr %__slime_frame, i32 {off}", l.id.0);
        } else {
            let lty = crate::emit::shaped_storage_type(m, &l.ty, shape);
            let _ = writeln!(em.out, "  %l{} = alloca {lty}, align {}", l.id.0, al.max(1));
        }
    }

    let mut body_ir = String::new();
    std::mem::swap(&mut em.out, &mut body_ir);

    for block in &f.blocks {
        em.cur_block = Some(block.id.0);
        let _ = writeln!(em.out, "bb{}:", block.id.0);
        for (si, stmt) in block.stmts.iter().enumerate() {
            em.cur_stmt = si;
            em.cur_span = stmt.span();
            em.emit_stmt(stmt)?;
        }
        em.cur_span = block.terminator.span();
        if let Terminator::Call { callee, args, dst, next, .. } = &block.terminator {
            if let Some(kind) = plan.classify_call(m, f, callee) {
                emit_coro_suspend_call(
                    &mut em,
                    plan,
                    layout,
                    kind,
                    callee,
                    args,
                    dst.as_ref(),
                    next.0,
                    &mut next_state,
                    &mut dispatch_arms,
                )?;
                if !em.borrow_writes.is_empty() || !em.direct_writes.is_empty() {
                    return Err(CodegenError::new("foreign element borrow must end at a call"));
                }
                continue;
            }
        }
        em.emit_term(&block.terminator)?;
        if !em.borrow_writes.is_empty() || !em.direct_writes.is_empty() {
            return Err(CodegenError::new("foreign element borrow must end at a call"));
        }
    }

    let literals = std::mem::take(&mut em.literals);
    let scratch = std::mem::take(&mut em.scratch);
    let allocs = body_ir;
    let blocks_ir = std::mem::take(&mut em.out);
    drop(em);
    tbaa.clear_active_alias_scopes();

    let _ = writeln!(
        coro_body,
        "define internal i32 @__slime_coro_{}(ptr %__slime_frame, ptr %__slime_task, ptr %__slime_ret_out) nounwind #{attr_group} {{",
        f.id.0
    );
    let _ = writeln!(coro_body, "entry_allocas:");
    coro_body.push_str(&scratch);
    coro_body.push_str(&allocs);
    let _ = writeln!(coro_body, "  %__slime_st_p = getelementptr i8, ptr %__slime_frame, i32 8");
    let _ = writeln!(coro_body, "  %__slime_st = load i32, ptr %__slime_st_p, align 4");
    let _ = writeln!(coro_body, "  switch i32 %__slime_st, label %bb{} [", f.entry_block.0);
    for (sid, lbl) in &dispatch_arms {
        let _ = writeln!(coro_body, "    i32 {sid}, label %{lbl}");
    }
    let _ = writeln!(coro_body, "  ]");
    coro_body.push_str(&blocks_ir);
    let _ = writeln!(coro_body, "}}\n");
    out.push_str(&coro_body);

    for (bytes, id) in literals {
        let n = bytes.len().max(1);
        let _ = write!(out, "@.slime.str.{}.{id} = private unnamed_addr constant [{n} x i32] [", f.id.0);
        if bytes.is_empty() {
            let _ = write!(out, "i32 0");
        }
        for (i, byte) in bytes.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            let _ = write!(out, "i32 {byte}");
        }
        let _ = writeln!(out, "], align 4");
    }

    emit_sync_wrapper(out, m, f, options, layout, sroa_enum_rets, fn_facts, attr_group);
    Ok(())
}

/// Rejects a cancelled, trapped, or poisoned lock acquisition, releasing if unexpectedly owned.
fn emit_lock_resume_guard(
    em: &mut FnEmitter<'_>,
    blk_off: u32,
    trap_lbl: &str,
    rel_lbl: &str,
    set_trap_lbl: &str,
    ok_lbl: &str,
) {
    let tcp = em.next_tmp();
    let tc = em.next_tmp();
    let rcp = em.next_tmp();
    let rc = em.next_tmp();
    let blk_slot = em.next_tmp();
    let blk_now = em.next_tmp();
    let pp = em.next_tmp();
    let pcode = em.next_tmp();
    let is_tc = em.next_tmp();
    let is_cn = em.next_tmp();
    let is_p = em.next_tmp();
    let bad0 = em.next_tmp();
    let bad = em.next_tmp();
    let _ = writeln!(em.out, "  {tcp} = getelementptr i8, ptr %__slime_task, i32 {TASK_OFF_TRAP_CODE}");
    let _ = writeln!(em.out, "  {tc} = load i32, ptr {tcp}, align 4");
    let _ = writeln!(em.out, "  {rcp} = getelementptr i8, ptr %__slime_task, i32 {TASK_OFF_WAIT_RC}");
    let _ = writeln!(em.out, "  {rc} = load i32, ptr {rcp}, align 4");
    let _ = writeln!(em.out, "  {blk_slot} = getelementptr i8, ptr %__slime_frame, i32 {blk_off}");
    let _ = writeln!(em.out, "  {blk_now} = load ptr, ptr {blk_slot}, align 4");
    let _ = writeln!(em.out, "  {pp} = getelementptr i8, ptr {blk_now}, i32 16");
    let _ = writeln!(em.out, "  {pcode} = load i64, ptr {pp}, align 8");
    let _ = writeln!(em.out, "  {is_tc} = icmp ne i32 {tc}, 0");
    let _ = writeln!(em.out, "  {is_cn} = icmp eq i32 {rc}, -3");
    let _ = writeln!(em.out, "  {is_p} = icmp ne i64 {pcode}, 0");
    let _ = writeln!(em.out, "  {bad0} = or i1 {is_tc}, {is_cn}");
    let _ = writeln!(em.out, "  {bad} = or i1 {bad0}, {is_p}");
    let _ = writeln!(em.out, "  br i1 {bad}, label %{trap_lbl}, label %{ok_lbl}");
    let _ = writeln!(em.out, "{trap_lbl}:");
    let op = em.next_tmp();
    let owner = em.next_tmp();
    let self32 = em.next_tmp();
    let self64 = em.next_tmp();
    let owns = em.next_tmp();
    let _ = writeln!(em.out, "  {op} = getelementptr i8, ptr {blk_now}, i32 8");
    let _ = writeln!(em.out, "  {owner} = load i64, ptr {op}, align 8");
    let _ = writeln!(em.out, "  {self32} = ptrtoint ptr %__slime_task to i32");
    let _ = writeln!(em.out, "  {self64} = zext i32 {self32} to i64");
    let _ = writeln!(em.out, "  {owns} = icmp eq i64 {owner}, {self64}");
    let _ = writeln!(em.out, "  br i1 {owns}, label %{rel_lbl}, label %{set_trap_lbl}");
    let _ = writeln!(em.out, "{rel_lbl}:");
    let _ = writeln!(em.out, "  call void @__slime_ws_lock_release(ptr {blk_now})");
    let _ = writeln!(em.out, "  br label %{set_trap_lbl}");
    let _ = writeln!(em.out, "{set_trap_lbl}:");
    let _ = writeln!(em.out, "  store i32 {}, ptr {tcp}, align 4", TrapCode::Panic as u32);
    let _ = writeln!(em.out, "  ret i32 0");
}

#[allow(clippy::too_many_arguments)]
fn emit_coro_suspend_call(
    em: &mut FnEmitter<'_>,
    plan: &CoroPlan,
    layout: &FrameLayout,
    kind: SuspendKind,
    callee: &Operand,
    args: &[Operand],
    dst: Option<&Place>,
    next_bb: u32,
    next_state: &mut u32,
    dispatch_arms: &mut Vec<(u32, String)>,
) -> Result<(), CodegenError> {
    let mut alloc_state = |lbl: String, arms: &mut Vec<(u32, String)>| -> u32 {
        let id = *next_state;
        *next_state += 1;
        arms.push((id, lbl));
        id
    };

    match kind {
        SuspendKind::ChanRecvWait { elem_ty } => {
            if args.len() < 3 {
                return Err(CodegenError::new("ChanRecvWait requires 3 arguments"));
            }
            let (ch_i64, _) = em.eval_operand(&args[0])?;
            let (dl_i64, _) = em.eval_operand(&args[1])?;
            let (out_ptr, _) = em.eval_operand(&args[2])?;
            if em.m.type_needs_drop(&elem_ty) {
                em.emit_table_drops(&out_ptr, &elem_ty);
            }
            let ch_p = em.next_tmp();
            let _ = writeln!(em.out, "  {ch_p} = inttoptr i64 {ch_i64} to ptr");
            let st = em.next_tmp();
            let _ = writeln!(
                em.out,
                "  {st} = call i32 @__slime_ws_chan_recv_wait(ptr {ch_p}, i64 {dl_i64}, ptr {out_ptr}, ptr %__slime_task)"
            );
            let res_lbl = em.next_lbl("rw_res");
            let park_lbl = em.next_lbl("rw_park");
            let sid = alloc_state(res_lbl.clone(), dispatch_arms);
            let is_p = em.next_tmp();
            let _ = writeln!(em.out, "  {is_p} = icmp ne i32 {st}, 0");
            let _ = writeln!(em.out, "  br i1 {is_p}, label %{park_lbl}, label %{res_lbl}");
            let _ = writeln!(em.out, "{park_lbl}:");
            let stp = em.next_tmp();
            let _ = writeln!(em.out, "  {stp} = getelementptr i8, ptr %__slime_frame, i32 8");
            let _ = writeln!(em.out, "  store i32 {sid}, ptr {stp}, align 4");
            let _ = writeln!(em.out, "  ret i32 1");
            let _ = writeln!(em.out, "{res_lbl}:");
            if let Some(d) = dst {
                let rcp = em.next_tmp();
                let rc = em.next_tmp();
                let _ = writeln!(em.out, "  {rcp} = getelementptr i8, ptr %__slime_task, i32 {TASK_OFF_WAIT_RC}");
                let _ = writeln!(em.out, "  {rc} = load i32, ptr {rcp}, align 4");
                let (dp, dt) = em.place_address(d, crate::emit::view::Access::Write)?;
                em.store_place(d, &dp, &dt, &rc);
                em.finish_writes(false);
            }
            let _ = writeln!(em.out, "  br label %bb{next_bb}");
        }
        SuspendKind::ChanSendWait { elem_ty } => {
            if args.len() < 4 {
                return Err(CodegenError::new("ChanSendWait requires 4 arguments"));
            }
            let (ch_i64, _) = em.eval_operand(&args[0])?;
            let (item_v, _) = em.eval_operand(&args[1])?;
            let (dl_i64, _) = em.eval_operand(&args[2])?;
            let (out_ptr, _) = em.eval_operand(&args[3])?;
            if em.m.type_needs_drop(&elem_ty) {
                em.emit_table_drops(&out_ptr, &elem_ty);
            }
            let send_off = layout.send_buf_off.ok_or_else(|| CodegenError::new("missing send_buf slot"))?;
            let send_p = em.next_tmp();
            let _ = writeln!(em.out, "  {send_p} = getelementptr i8, ptr %__slime_frame, i32 {send_off}");
            let (sz, al) = llvm_type_size_align(em.m, &elem_ty, Target::Wasm32);
            if sz > 0 {
                let lty = llvm_type(em.m, &elem_ty);
                let _ = writeln!(em.out, "  store {lty} {item_v}, ptr {send_p}, align {}", al.max(1));
            }
            let ch_p = em.next_tmp();
            let _ = writeln!(em.out, "  {ch_p} = inttoptr i64 {ch_i64} to ptr");
            let st = em.next_tmp();
            let _ = writeln!(
                em.out,
                "  {st} = call i32 @__slime_ws_chan_send_wait(ptr {ch_p}, ptr {send_p}, i64 {dl_i64}, ptr {out_ptr}, ptr %__slime_task)"
            );
            let res_lbl = em.next_lbl("sw_res");
            let park_lbl = em.next_lbl("sw_park");
            let sid = alloc_state(res_lbl.clone(), dispatch_arms);
            let is_p = em.next_tmp();
            let _ = writeln!(em.out, "  {is_p} = icmp ne i32 {st}, 0");
            let _ = writeln!(em.out, "  br i1 {is_p}, label %{park_lbl}, label %{res_lbl}");
            let _ = writeln!(em.out, "{park_lbl}:");
            let stp = em.next_tmp();
            let _ = writeln!(em.out, "  {stp} = getelementptr i8, ptr %__slime_frame, i32 8");
            let _ = writeln!(em.out, "  store i32 {sid}, ptr {stp}, align 4");
            let _ = writeln!(em.out, "  ret i32 1");
            let _ = writeln!(em.out, "{res_lbl}:");
            if let Some(d) = dst {
                let rcp = em.next_tmp();
                let rc = em.next_tmp();
                let _ = writeln!(em.out, "  {rcp} = getelementptr i8, ptr %__slime_task, i32 {TASK_OFF_WAIT_RC}");
                let _ = writeln!(em.out, "  {rc} = load i32, ptr {rcp}, align 4");
                let (dp, dt) = em.place_address(d, crate::emit::view::Access::Write)?;
                em.store_place(d, &dp, &dt, &rc);
                em.finish_writes(false);
            }
            let _ = writeln!(em.out, "  br label %bb{next_bb}");
        }
        SuspendKind::LockAcquire => {
            let (lk_i64, _) = em.eval_operand(&args[0])?;
            let blk = em.next_tmp();
            let _ = writeln!(em.out, "  {blk} = inttoptr i64 {lk_i64} to ptr");
            let blk_off = layout.lock_blk_off.ok_or_else(|| CodegenError::new("missing lock_blk slot"))?;
            let blk_slot0 = em.next_tmp();
            let _ = writeln!(em.out, "  {blk_slot0} = getelementptr i8, ptr %__slime_frame, i32 {blk_off}");
            let _ = writeln!(em.out, "  store ptr {blk}, ptr {blk_slot0}, align 4");
            let st = em.next_tmp();
            let _ = writeln!(em.out, "  {st} = call i32 @__slime_ws_lock_acquire(ptr {blk}, ptr %__slime_task)");
            let res_lbl = em.next_lbl("la_res");
            let park_lbl = em.next_lbl("la_park");
            let trap_lbl = em.next_lbl("la_trap");
            let rel_lbl = em.next_lbl("la_rel");
            let set_trap_lbl = em.next_lbl("la_settrap");
            let ok_lbl = em.next_lbl("la_ok");
            let sid = alloc_state(res_lbl.clone(), dispatch_arms);
            let is_p = em.next_tmp();
            let _ = writeln!(em.out, "  {is_p} = icmp ne i32 {st}, 0");
            let _ = writeln!(em.out, "  br i1 {is_p}, label %{park_lbl}, label %{res_lbl}");
            let _ = writeln!(em.out, "{park_lbl}:");
            let stp = em.next_tmp();
            let _ = writeln!(em.out, "  {stp} = getelementptr i8, ptr %__slime_frame, i32 8");
            let _ = writeln!(em.out, "  store i32 {sid}, ptr {stp}, align 4");
            let _ = writeln!(em.out, "  ret i32 1");
            let _ = writeln!(em.out, "{res_lbl}:");
            emit_lock_resume_guard(em, blk_off, &trap_lbl, &rel_lbl, &set_trap_lbl, &ok_lbl);
            let _ = writeln!(em.out, "{ok_lbl}:");
            let _ = writeln!(em.out, "  br label %bb{next_bb}");
        }
        SuspendKind::LockWith { elem_ty, callback } => {
            if args.len() < 2 {
                return Err(CodegenError::new("LockWith requires 2 arguments"));
            }
            let (lk_i64, _) = em.eval_operand(&args[0])?;
            let (extra_i64, _) = em.eval_operand(&args[1])?;
            let blk = em.next_tmp();
            let _ = writeln!(em.out, "  {blk} = inttoptr i64 {lk_i64} to ptr");
            let blk_off = layout.lock_blk_off.ok_or_else(|| CodegenError::new("missing lock_blk slot"))?;
            let ex_off = layout.lock_extra_off.ok_or_else(|| CodegenError::new("missing lock_extra slot"))?;
            let blk_slot0 = em.next_tmp();
            let ex_slot0 = em.next_tmp();
            let _ = writeln!(em.out, "  {blk_slot0} = getelementptr i8, ptr %__slime_frame, i32 {blk_off}");
            let _ = writeln!(em.out, "  store ptr {blk}, ptr {blk_slot0}, align 4");
            let _ = writeln!(em.out, "  {ex_slot0} = getelementptr i8, ptr %__slime_frame, i32 {ex_off}");
            let _ = writeln!(em.out, "  store i64 {extra_i64}, ptr {ex_slot0}, align 8");

            let (_, elem_al) = llvm_type_size_align(em.m, &elem_ty, Target::Wasm32);
            let pay_off = align_up(LOCK_HDR_BYTES, elem_al.max(1));
            let cb_fn = &em.m.functions[callback.index()];
            let cb_ret_lty = llvm_type(em.m, &cb_fn.ret_ty);
            let cb_is_void = cb_ret_lty == "{}";

            let acq_lbl = em.next_lbl("lw_acq");
            let acq_park = em.next_lbl("lw_apark");
            let acq_trap = em.next_lbl("lw_atrap");
            let acq_rel = em.next_lbl("lw_arel");
            let acq_set_trap = em.next_lbl("lw_asettrap");
            let run_cb = em.next_lbl("lw_run");
            let acq_sid = alloc_state(acq_lbl.clone(), dispatch_arms);

            let st = em.next_tmp();
            let _ = writeln!(em.out, "  {st} = call i32 @__slime_ws_lock_acquire(ptr {blk}, ptr %__slime_task)");
            let is_p = em.next_tmp();
            let _ = writeln!(em.out, "  {is_p} = icmp ne i32 {st}, 0");
            let _ = writeln!(em.out, "  br i1 {is_p}, label %{acq_park}, label %{acq_lbl}");
            let _ = writeln!(em.out, "{acq_park}:");
            let stp = em.next_tmp();
            let _ = writeln!(em.out, "  {stp} = getelementptr i8, ptr %__slime_frame, i32 8");
            let _ = writeln!(em.out, "  store i32 {acq_sid}, ptr {stp}, align 4");
            let _ = writeln!(em.out, "  ret i32 1");
            let _ = writeln!(em.out, "{acq_lbl}:");
            emit_lock_resume_guard(em, blk_off, &acq_trap, &acq_rel, &acq_set_trap, &run_cb);
            let _ = writeln!(em.out, "{run_cb}:");
            let blk_slot_run = em.next_tmp();
            let blk_now = em.next_tmp();
            let pay_now = em.next_tmp();
            let ex_slot_run = em.next_tmp();
            let ex_v = em.next_tmp();
            let _ = writeln!(em.out, "  {blk_slot_run} = getelementptr i8, ptr %__slime_frame, i32 {blk_off}");
            let _ = writeln!(em.out, "  {blk_now} = load ptr, ptr {blk_slot_run}, align 4");
            let _ = writeln!(em.out, "  {pay_now} = getelementptr i8, ptr {blk_now}, i32 {pay_off}");
            let _ = writeln!(em.out, "  {ex_slot_run} = getelementptr i8, ptr %__slime_frame, i32 {ex_off}");
            let _ = writeln!(em.out, "  {ex_v} = load i64, ptr {ex_slot_run}, align 8");
            if let Some(cb_layout) = plan.layout(callback) {
                let drive_cb = em.next_lbl("lw_drive");
                let cb_park = em.next_lbl("lw_cbpark");
                let cb_fin = em.next_lbl("lw_cbfin");
                let cb_poison = em.next_lbl("lw_poison");
                let cb_rel = em.next_lbl("lw_rel");
                let drive_sid = alloc_state(drive_cb.clone(), dispatch_arms);

                let cfr_new = em.next_tmp();
                let _ = writeln!(em.out, "  {cfr_new} = call ptr @__slime_alloc(i64 {})", cb_layout.total_bytes);
                let _ = writeln!(em.out, "  call void @llvm.memset.p0.p0.i64(ptr {cfr_new}, i8 0, i64 {FRAME_HDR_BYTES}, i1 false)");
                if let Some(p0) = cb_fn.param_locals().first() {
                    if let Some(&off) = cb_layout.local_offsets.get(&p0.id) {
                        let p0p = em.next_tmp();
                        let _ = writeln!(em.out, "  {p0p} = getelementptr i8, ptr {cfr_new}, i32 {off}");
                        let _ = writeln!(em.out, "  store ptr {pay_now}, ptr {p0p}, align 4");
                    }
                }
                if let Some(p1) = cb_fn.param_locals().get(1) {
                    if let Some(&off) = cb_layout.local_offsets.get(&p1.id) {
                        let p1p = em.next_tmp();
                        let _ = writeln!(em.out, "  {p1p} = getelementptr i8, ptr {cfr_new}, i32 {off}");
                        let _ = writeln!(em.out, "  store i64 {ex_v}, ptr {p1p}, align 8");
                    }
                }
                let _ = writeln!(em.out, "  store ptr {cfr_new}, ptr %__slime_frame, align 4");
                let cpp = em.next_tmp();
                let _ = writeln!(em.out, "  {cpp} = getelementptr i8, ptr %__slime_frame, i32 4");
                let _ = writeln!(em.out, "  store ptr @__slime_coro_{}, ptr {cpp}, align 4", callback.0);
                let _ = writeln!(em.out, "  br label %{drive_cb}");

                let _ = writeln!(em.out, "{drive_cb}:");
                let cf = em.next_tmp();
                let ret_p = if cb_is_void {
                    "null".to_owned()
                } else {
                    let roff = layout.child_ret_off.ok_or_else(|| CodegenError::new("missing child_ret slot"))?;
                    let rp = em.next_tmp();
                    let _ = writeln!(em.out, "  {rp} = getelementptr i8, ptr %__slime_frame, i32 {roff}");
                    rp
                };
                let _ = writeln!(em.out, "  {cf} = load ptr, ptr %__slime_frame, align 4");
                let cbst = em.next_tmp();
                let _ = writeln!(
                    em.out,
                    "  {cbst} = call i32 @__slime_coro_{}(ptr {cf}, ptr %__slime_task, ptr {ret_p})",
                    callback.0
                );
                let cb_p = em.next_tmp();
                let _ = writeln!(em.out, "  {cb_p} = icmp ne i32 {cbst}, 0");
                let _ = writeln!(em.out, "  br i1 {cb_p}, label %{cb_park}, label %{cb_fin}");
                let _ = writeln!(em.out, "{cb_park}:");
                let stp2 = em.next_tmp();
                let _ = writeln!(em.out, "  {stp2} = getelementptr i8, ptr %__slime_frame, i32 8");
                let _ = writeln!(em.out, "  store i32 {drive_sid}, ptr {stp2}, align 4");
                let _ = writeln!(em.out, "  ret i32 1");
                let _ = writeln!(em.out, "{cb_fin}:");
                let _ = writeln!(em.out, "  call void @__slime_free(ptr {cf})");
                let _ = writeln!(em.out, "  store ptr null, ptr %__slime_frame, align 4");
                let cpp2 = em.next_tmp();
                let _ = writeln!(em.out, "  {cpp2} = getelementptr i8, ptr %__slime_frame, i32 4");
                let _ = writeln!(em.out, "  store ptr null, ptr {cpp2}, align 4");
                let blk_slot_fin = em.next_tmp();
                let blk_fin = em.next_tmp();
                let tcp2 = em.next_tmp();
                let tc2 = em.next_tmp();
                let bad2 = em.next_tmp();
                let _ = writeln!(em.out, "  {blk_slot_fin} = getelementptr i8, ptr %__slime_frame, i32 {blk_off}");
                let _ = writeln!(em.out, "  {blk_fin} = load ptr, ptr {blk_slot_fin}, align 4");
                let _ = writeln!(em.out, "  {tcp2} = getelementptr i8, ptr %__slime_task, i32 {TASK_OFF_TRAP_CODE}");
                let _ = writeln!(em.out, "  {tc2} = load i32, ptr {tcp2}, align 4");
                let _ = writeln!(em.out, "  {bad2} = icmp ne i32 {tc2}, 0");
                let _ = writeln!(em.out, "  br i1 {bad2}, label %{cb_poison}, label %{cb_rel}");
                let _ = writeln!(em.out, "{cb_poison}:");
                let tc64 = em.next_tmp();
                let pp = em.next_tmp();
                let _ = writeln!(em.out, "  {tc64} = zext i32 {tc2} to i64");
                let _ = writeln!(em.out, "  {pp} = getelementptr i8, ptr {blk_fin}, i32 16");
                let _ = writeln!(em.out, "  store i64 {tc64}, ptr {pp}, align 8");
                let _ = writeln!(em.out, "  call void @__slime_ws_lock_release(ptr {blk_fin})");
                let _ = writeln!(em.out, "  ret i32 0");
                let _ = writeln!(em.out, "{cb_rel}:");
                let _ = writeln!(em.out, "  call void @__slime_ws_lock_release(ptr {blk_fin})");
                if let (Some(d), false) = (dst, cb_is_void) {
                    let (_, al) = llvm_type_size_align(em.m, &cb_fn.ret_ty, Target::Wasm32);
                    let rv = em.next_tmp();
                    let _ = writeln!(em.out, "  {rv} = load {cb_ret_lty}, ptr {ret_p}, align {}", al.max(1));
                    let (dp, dt) = em.place_address(d, crate::emit::view::Access::Write)?;
                    em.store_place(d, &dp, &dt, &rv);
                    em.finish_writes(false);
                }
                let _ = writeln!(em.out, "  br label %bb{next_bb}");
            } else {
                let sroa_cb = em.sroa_enum_rets.get(&callback).copied();
                let call_ret_ty = match sroa_cb {
                    Some((_, words)) => sroa_enum_ret_ty(words),
                    None if cb_is_void => "void",
                    None => &cb_ret_lty,
                };
                if cb_is_void {
                    let _ = writeln!(em.out, "  call void @{}(ptr {pay_now}, i64 {ex_v})", cb_fn.name);
                    let _ = writeln!(em.out, "  call void @__slime_ws_lock_release(ptr {blk_now})");
                } else {
                    let rv = em.next_tmp();
                    let _ = writeln!(em.out, "  {rv} = call {call_ret_ty} @{}(ptr {pay_now}, i64 {ex_v})", cb_fn.name);
                    let _ = writeln!(em.out, "  call void @__slime_ws_lock_release(ptr {blk_now})");
                    if let Some(d) = dst {
                        let store_val = match sroa_cb {
                            Some((eid, words)) => em.unpack_sroa_enum(eid.0, words, &rv),
                            None => rv,
                        };
                        let (dp, dt) = em.place_address(d, crate::emit::view::Access::Write)?;
                        em.store_place(d, &dp, &dt, &store_val);
                        em.finish_writes(false);
                    }
                }
                let _ = writeln!(em.out, "  br label %bb{next_bb}");
            }
        }
        SuspendKind::TaskScopeJoin => {
            let (sc_i64, _) = em.eval_operand(&args[0])?;
            let sc_p = em.next_tmp();
            let _ = writeln!(em.out, "  {sc_p} = inttoptr i64 {sc_i64} to ptr");
            let st = em.next_tmp();
            let _ = writeln!(em.out, "  {st} = call i32 @__slime_ws_scope_join(ptr {sc_p}, ptr %__slime_task)");
            let res_lbl = em.next_lbl("sj_res");
            let park_lbl = em.next_lbl("sj_park");
            let sid = alloc_state(res_lbl.clone(), dispatch_arms);
            let is_p = em.next_tmp();
            let _ = writeln!(em.out, "  {is_p} = icmp ne i32 {st}, 0");
            let _ = writeln!(em.out, "  br i1 {is_p}, label %{park_lbl}, label %{res_lbl}");
            let _ = writeln!(em.out, "{park_lbl}:");
            let stp = em.next_tmp();
            let _ = writeln!(em.out, "  {stp} = getelementptr i8, ptr %__slime_frame, i32 8");
            let _ = writeln!(em.out, "  store i32 {sid}, ptr {stp}, align 4");
            let _ = writeln!(em.out, "  ret i32 1");
            let _ = writeln!(em.out, "{res_lbl}:");
            if let Some(d) = dst {
                let rcp = em.next_tmp();
                let rc = em.next_tmp();
                let _ = writeln!(em.out, "  {rcp} = getelementptr i8, ptr %__slime_task, i32 {TASK_OFF_WAIT_RC}");
                let _ = writeln!(em.out, "  {rc} = load i32, ptr {rcp}, align 4");
                let (dp, dt) = em.place_address(d, crate::emit::view::Access::Write)?;
                em.store_place(d, &dp, &dt, &rc);
                em.finish_writes(false);
            }
            let _ = writeln!(em.out, "  br label %bb{next_bb}");
        }
        SuspendKind::TaskScopeRun { tasks, on_cancel } => {
            let (ctx_i64, _) = em.eval_operand(&args[0])?;
            let sc_p = em.next_tmp();
            let _ = writeln!(em.out, "  {sc_p} = call ptr @__slime_ws_scope_new()");
            for (i, &tf) in tasks.iter().enumerate() {
                let oc = on_cancel.get(i).copied();
                let pref = em.next_lbl(&format!("sr{i}"));
                plan.emit_spawn_task(&mut em.out, em.m, &sc_p, tf, oc, &ctx_i64, &pref);
            }
            let st = em.next_tmp();
            let _ = writeln!(em.out, "  {st} = call i32 @__slime_ws_scope_join(ptr {sc_p}, ptr %__slime_task)");
            let res_lbl = em.next_lbl("sr_res");
            let park_lbl = em.next_lbl("sr_park");
            let sid = alloc_state(res_lbl.clone(), dispatch_arms);
            let is_p = em.next_tmp();
            let _ = writeln!(em.out, "  {is_p} = icmp ne i32 {st}, 0");
            let _ = writeln!(em.out, "  br i1 {is_p}, label %{park_lbl}, label %{res_lbl}");
            let _ = writeln!(em.out, "{park_lbl}:");
            let stp = em.next_tmp();
            let _ = writeln!(em.out, "  {stp} = getelementptr i8, ptr %__slime_frame, i32 8");
            let _ = writeln!(em.out, "  store i32 {sid}, ptr {stp}, align 4");
            let _ = writeln!(em.out, "  ret i32 1");
            let _ = writeln!(em.out, "{res_lbl}:");
            if let Some(d) = dst {
                let rcp = em.next_tmp();
                let rc = em.next_tmp();
                let _ = writeln!(em.out, "  {rcp} = getelementptr i8, ptr %__slime_task, i32 {TASK_OFF_WAIT_RC}");
                let _ = writeln!(em.out, "  {rc} = load i32, ptr {rcp}, align 4");
                let (dp, dt) = em.place_address(d, crate::emit::view::Access::Write)?;
                em.store_place(d, &dp, &dt, &rc);
                em.finish_writes(false);
            }
            let _ = writeln!(em.out, "  br label %bb{next_bb}");
        }
        SuspendKind::CoroCall(fid) => {
            let cf = &em.m.functions[fid.index()];
            let clayout = plan.layout(fid).ok_or_else(|| CodegenError::new("missing callee coro layout"))?;
            let cfr = em.next_tmp();
            let _ = writeln!(em.out, "  {cfr} = call ptr @__slime_alloc(i64 {})", clayout.total_bytes);
            let _ = writeln!(em.out, "  call void @llvm.memset.p0.p0.i64(ptr {cfr}, i8 0, i64 {FRAME_HDR_BYTES}, i1 false)");
            for (i, (a, p)) in args.iter().zip(cf.param_locals().iter()).enumerate() {
                if matches!(p.ty, Type::Unit) {
                    continue;
                }
                let (v, ty) = em.eval_operand(a)?;
                if let Some(&off) = clayout.local_offsets.get(&p.id) {
                    let plty = llvm_type(em.m, &ty);
                    let (_, al) = llvm_type_size_align(em.m, &ty, Target::Wasm32);
                    let pp = em.next_tmp();
                    let _ = writeln!(em.out, "  {pp} = getelementptr i8, ptr {cfr}, i32 {off}");
                    let _ = writeln!(em.out, "  store {plty} {v}, ptr {pp}, align {}", al.max(1));
                }
                let _ = i;
            }
            let _ = writeln!(em.out, "  store ptr {cfr}, ptr %__slime_frame, align 4");
            let cpp = em.next_tmp();
            let _ = writeln!(em.out, "  {cpp} = getelementptr i8, ptr %__slime_frame, i32 4");
            let _ = writeln!(em.out, "  store ptr @__slime_coro_{}, ptr {cpp}, align 4", fid.0);

            emit_child_drive(em, layout, &cf.ret_ty, dst, next_bb, next_state, dispatch_arms)?;
        }
        SuspendKind::IndirectCall(sid) => {
            let (fn_ptr, _) = em.eval_operand(callee)?;
            let sig = &em.m.func_sigs[sid.index()];
            let mut call_args = vec![format!("ptr {fn_ptr}")];
            for (a, pty) in args.iter().zip(sig.params.iter()) {
                let (v, ty) = em.eval_operand(a)?;
                if matches!(pty, Type::Unit) {
                    continue;
                }
                call_args.push(format!("{} {v}", llvm_type(em.m, &ty)));
            }
            let ret_lty = llvm_type(em.m, &sig.ret);
            let ret_p = if ret_lty == "{}" {
                "null".to_owned()
            } else {
                let roff = layout.child_ret_off.ok_or_else(|| CodegenError::new("missing child_ret slot"))?;
                let rp = em.next_tmp();
                let _ = writeln!(em.out, "  {rp} = getelementptr i8, ptr %__slime_frame, i32 {roff}");
                rp
            };
            call_args.push("ptr %__slime_frame".to_owned());
            call_args.push("ptr %__slime_task".to_owned());
            call_args.push(format!("ptr {ret_p}"));
            let st0 = em.next_tmp();
            let _ = writeln!(
                em.out,
                "  {st0} = call i32 @__slime_coro_ind_{}({})",
                sid.0,
                call_args.join(", ")
            );
            let drive_lbl = em.next_lbl("ic_drive");
            let park_lbl = em.next_lbl("ic_park");
            let fin_lbl = em.next_lbl("ic_fin");
            let free_lbl = em.next_lbl("ic_free");
            let chk_trap = em.next_lbl("ic_trap");
            let trap_ret = em.next_lbl("ic_tret");
            let ok_lbl = em.next_lbl("ic_ok");
            let drive_sid = alloc_state(drive_lbl.clone(), dispatch_arms);

            let p0 = em.next_tmp();
            let _ = writeln!(em.out, "  {p0} = icmp ne i32 {st0}, 0");
            let _ = writeln!(em.out, "  br i1 {p0}, label %{park_lbl}, label %{fin_lbl}");
            let _ = writeln!(em.out, "{drive_lbl}:");
            let dcf = em.next_tmp();
            let dcpp = em.next_tmp();
            let dcp = em.next_tmp();
            let dst_st = em.next_tmp();
            let drp = if ret_lty == "{}" {
                "null".to_owned()
            } else {
                let roff = layout.child_ret_off.ok_or_else(|| CodegenError::new("missing child_ret slot"))?;
                let rp = em.next_tmp();
                let _ = writeln!(em.out, "  {rp} = getelementptr i8, ptr %__slime_frame, i32 {roff}");
                rp
            };
            let _ = writeln!(em.out, "  {dcf} = load ptr, ptr %__slime_frame, align 4");
            let _ = writeln!(em.out, "  {dcpp} = getelementptr i8, ptr %__slime_frame, i32 4");
            let _ = writeln!(em.out, "  {dcp} = load ptr, ptr {dcpp}, align 4");
            let _ = writeln!(em.out, "  {dst_st} = call i32 {dcp}(ptr {dcf}, ptr %__slime_task, ptr {drp})");
            let p1 = em.next_tmp();
            let _ = writeln!(em.out, "  {p1} = icmp ne i32 {dst_st}, 0");
            let _ = writeln!(em.out, "  br i1 {p1}, label %{park_lbl}, label %{fin_lbl}");
            let _ = writeln!(em.out, "{park_lbl}:");
            let stp = em.next_tmp();
            let _ = writeln!(em.out, "  {stp} = getelementptr i8, ptr %__slime_frame, i32 8");
            let _ = writeln!(em.out, "  store i32 {drive_sid}, ptr {stp}, align 4");
            let _ = writeln!(em.out, "  ret i32 1");
            let _ = writeln!(em.out, "{fin_lbl}:");
            let fcf = em.next_tmp();
            let fnz = em.next_tmp();
            let _ = writeln!(em.out, "  {fcf} = load ptr, ptr %__slime_frame, align 4");
            let _ = writeln!(em.out, "  {fnz} = icmp ne ptr {fcf}, null");
            let _ = writeln!(em.out, "  br i1 {fnz}, label %{free_lbl}, label %{chk_trap}");
            let _ = writeln!(em.out, "{free_lbl}:");
            let _ = writeln!(em.out, "  call void @__slime_free(ptr {fcf})");
            let _ = writeln!(em.out, "  store ptr null, ptr %__slime_frame, align 4");
            let fcpp = em.next_tmp();
            let _ = writeln!(em.out, "  {fcpp} = getelementptr i8, ptr %__slime_frame, i32 4");
            let _ = writeln!(em.out, "  store ptr null, ptr {fcpp}, align 4");
            let _ = writeln!(em.out, "  br label %{chk_trap}");
            let _ = writeln!(em.out, "{chk_trap}:");
            let tcp = em.next_tmp();
            let tc = em.next_tmp();
            let is_tc = em.next_tmp();
            let _ = writeln!(em.out, "  {tcp} = getelementptr i8, ptr %__slime_task, i32 {TASK_OFF_TRAP_CODE}");
            let _ = writeln!(em.out, "  {tc} = load i32, ptr {tcp}, align 4");
            let _ = writeln!(em.out, "  {is_tc} = icmp ne i32 {tc}, 0");
            let _ = writeln!(em.out, "  br i1 {is_tc}, label %{trap_ret}, label %{ok_lbl}");
            let _ = writeln!(em.out, "{trap_ret}:");
            let _ = writeln!(em.out, "  ret i32 0");
            let _ = writeln!(em.out, "{ok_lbl}:");
            if let (Some(d), true) = (dst, ret_lty != "{}") {
                let roff = layout.child_ret_off.ok_or_else(|| CodegenError::new("missing child_ret slot"))?;
                let rp = em.next_tmp();
                let rv = em.next_tmp();
                let (_, al) = llvm_type_size_align(em.m, &sig.ret, Target::Wasm32);
                let _ = writeln!(em.out, "  {rp} = getelementptr i8, ptr %__slime_frame, i32 {roff}");
                let _ = writeln!(em.out, "  {rv} = load {ret_lty}, ptr {rp}, align {}", al.max(1));
                let (dp, dt) = em.place_address(d, crate::emit::view::Access::Write)?;
                em.store_place(d, &dp, &dt, &rv);
                em.finish_writes(false);
            }
            let _ = writeln!(em.out, "  br label %bb{next_bb}");
        }
    }
    Ok(())
}

fn emit_child_drive(
    em: &mut FnEmitter<'_>,
    layout: &FrameLayout,
    ret_ty: &Type,
    dst: Option<&Place>,
    next_bb: u32,
    next_state: &mut u32,
    dispatch_arms: &mut Vec<(u32, String)>,
) -> Result<(), CodegenError> {
    let ret_lty = llvm_type(em.m, ret_ty);
    let is_void = ret_lty == "{}";
    let drive_lbl = em.next_lbl("cc_drive");
    let park_lbl = em.next_lbl("cc_park");
    let fin_lbl = em.next_lbl("cc_fin");
    let trap_lbl = em.next_lbl("cc_trap");
    let ok_lbl = em.next_lbl("cc_ok");
    let sid = *next_state;
    *next_state += 1;
    dispatch_arms.push((sid, drive_lbl.clone()));

    let _ = writeln!(em.out, "  br label %{drive_lbl}");
    let _ = writeln!(em.out, "{drive_lbl}:");
    let cf = em.next_tmp();
    let cpp = em.next_tmp();
    let cp = em.next_tmp();
    let ret_p = if is_void {
        "null".to_owned()
    } else {
        let roff = layout.child_ret_off.ok_or_else(|| CodegenError::new("missing child_ret slot"))?;
        let rp = em.next_tmp();
        let _ = writeln!(em.out, "  {rp} = getelementptr i8, ptr %__slime_frame, i32 {roff}");
        rp
    };
    let _ = writeln!(em.out, "  {cf} = load ptr, ptr %__slime_frame, align 4");
    let _ = writeln!(em.out, "  {cpp} = getelementptr i8, ptr %__slime_frame, i32 4");
    let _ = writeln!(em.out, "  {cp} = load ptr, ptr {cpp}, align 4");
    let st = em.next_tmp();
    let _ = writeln!(em.out, "  {st} = call i32 {cp}(ptr {cf}, ptr %__slime_task, ptr {ret_p})");
    let is_p = em.next_tmp();
    let _ = writeln!(em.out, "  {is_p} = icmp ne i32 {st}, 0");
    let _ = writeln!(em.out, "  br i1 {is_p}, label %{park_lbl}, label %{fin_lbl}");
    let _ = writeln!(em.out, "{park_lbl}:");
    let stp = em.next_tmp();
    let _ = writeln!(em.out, "  {stp} = getelementptr i8, ptr %__slime_frame, i32 8");
    let _ = writeln!(em.out, "  store i32 {sid}, ptr {stp}, align 4");
    let _ = writeln!(em.out, "  ret i32 1");
    let _ = writeln!(em.out, "{fin_lbl}:");
    let _ = writeln!(em.out, "  call void @__slime_free(ptr {cf})");
    let _ = writeln!(em.out, "  store ptr null, ptr %__slime_frame, align 4");
    let _ = writeln!(em.out, "  store ptr null, ptr {cpp}, align 4");
    let tcp = em.next_tmp();
    let tc = em.next_tmp();
    let is_tc = em.next_tmp();
    let _ = writeln!(em.out, "  {tcp} = getelementptr i8, ptr %__slime_task, i32 {TASK_OFF_TRAP_CODE}");
    let _ = writeln!(em.out, "  {tc} = load i32, ptr {tcp}, align 4");
    let _ = writeln!(em.out, "  {is_tc} = icmp ne i32 {tc}, 0");
    let _ = writeln!(em.out, "  br i1 {is_tc}, label %{trap_lbl}, label %{ok_lbl}");
    let _ = writeln!(em.out, "{trap_lbl}:");
    let _ = writeln!(em.out, "  ret i32 0");
    let _ = writeln!(em.out, "{ok_lbl}:");
    if let (Some(d), false) = (dst, is_void) {
        let (_, al) = llvm_type_size_align(em.m, ret_ty, Target::Wasm32);
        let rv = em.next_tmp();
        let _ = writeln!(em.out, "  {rv} = load {ret_lty}, ptr {ret_p}, align {}", al.max(1));
        let (dp, dt) = em.place_address(d, crate::emit::view::Access::Write)?;
        em.store_place(d, &dp, &dt, &rv);
        em.finish_writes(false);
    }
    let _ = writeln!(em.out, "  br label %bb{next_bb}");
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn emit_sync_wrapper(
    out: &mut String,
    m: &Module,
    f: &Function,
    options: &CodegenOptions,
    layout: &FrameLayout,
    sroa_enum_rets: &HashMap<FuncId, (slime_mir::EnumId, u32)>,
    fn_facts: Option<&crate::facts::proved::FnFacts>,
    attr_group: usize,
) {
    let ret_lty = llvm_type(m, &f.ret_ty);
    let ret_is_void = ret_lty == "{}";
    let ret_hdr = match sroa_enum_rets.get(&f.id) {
        Some(&(_, words)) => sroa_enum_ret_ty(words),
        None if ret_is_void => "void",
        None => &ret_lty,
    };
    let is_exported = f.is_pub
        || f.name == "main"
        || m.entry_points.contains(&f.id)
        || options.wasm_exports.contains(&f.name);
    let linkage = if is_exported { "" } else { "internal " };
    let params = abi::signature_with_facts(m, f, options, fn_facts);
    let _ = writeln!(
        out,
        "define {linkage}{ret_hdr} @{}({}) nounwind #{attr_group} {{",
        f.name,
        params.join(", ")
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %fr = call ptr @__slime_alloc(i64 {})", layout.total_bytes);
    let _ = writeln!(out, "  call void @llvm.memset.p0.p0.i64(ptr %fr, i8 0, i64 {FRAME_HDR_BYTES}, i1 false)");
    let mut abi_params = abi::Parameters::new(m, options, &f.ret_ty);
    let mut tmp = 0u32;
    for (i, local) in f.param_locals().iter().enumerate() {
        let lty = llvm_type(m, &local.ty);
        let mode = abi_params.next(m, &local.ty, options);
        if lty == "{}" {
            continue;
        }
        let Some(&off) = layout.local_offsets.get(&local.id) else {
            continue;
        };
        let (_, al) = llvm_type_size_align(m, &local.ty, Target::Wasm32);
        let _ = writeln!(out, "  %fp{i} = getelementptr i8, ptr %fr, i32 {off}");
        match mode {
            abi::ParamAbi::StackSlice => {
                let _ = writeln!(out, "  %sl{i} = load %slime.Slice, ptr %p{i}, align 4");
                let _ = writeln!(out, "  store %slime.Slice %sl{i}, ptr %fp{i}, align 4");
            }
            abi::ParamAbi::Indirect(_) => {
                let _ = writeln!(out, "  %iv{i} = load {lty}, ptr %p{i}, align {}", al.max(1));
                let _ = writeln!(out, "  store {lty} %iv{i}, ptr %fp{i}, align {}", al.max(1));
            }
            abi::ParamAbi::Coerced(cty) => {
                let cal = abi::coerced_align(cty, al);
                let mut body = String::new();
                let loaded = abi::emit_coerce_from_abi(
                    &mut body,
                    &mut || {
                        let id = tmp;
                        tmp += 1;
                        format!("%ct{id}")
                    },
                    cty,
                    &format!("%p{i}"),
                    &lty,
                    cal,
                );
                out.push_str(&body);
                let _ = writeln!(out, "  store {lty} {loaded}, ptr %fp{i}, align {}", al.max(1));
            }
            abi::ParamAbi::Direct => {
                let _ = writeln!(out, "  store {lty} %p{i}, ptr %fp{i}, align {}", al.max(1));
            }
        }
    }
    let ret_p = if ret_is_void {
        "null".to_owned()
    } else {
        let (_, al) = llvm_type_size_align(m, &f.ret_ty, Target::Wasm32);
        let _ = writeln!(out, "  %ret_slot = alloca {ret_lty}, align {}", al.max(1));
        "%ret_slot".to_owned()
    };
    let _ = writeln!(
        out,
        "  %root = call ptr @__slime_ws_task_new(ptr %fr, ptr @__slime_coro_{}, ptr null, ptr null, i64 0)",
        f.id.0
    );
    let _ = writeln!(out, "  call void @__slime_ws_run_root(ptr %root, ptr {ret_p})");
    let _ = writeln!(out, "  %tcp = getelementptr i8, ptr %root, i32 {TASK_OFF_TRAP_CODE}");
    let _ = writeln!(out, "  %tc = load i32, ptr %tcp, align 4");
    let _ = writeln!(out, "  call void @__slime_free(ptr %root)");
    let _ = writeln!(out, "  %bad = icmp ne i32 %tc, 0");
    let _ = writeln!(out, "  br i1 %bad, label %trap, label %ok");
    let _ = writeln!(out, "trap:");
    let _ = writeln!(out, "  call void @__slime_trap(i32 %tc)");
    let _ = writeln!(out, "  unreachable");
    let _ = writeln!(out, "ok:");
    if ret_is_void {
        let _ = writeln!(out, "  ret void");
    } else {
        let (_, al) = llvm_type_size_align(m, &f.ret_ty, Target::Wasm32);
        let _ = writeln!(out, "  %rv = load {ret_lty}, ptr %ret_slot, align {}", al.max(1));
        if let Some(&(eid, words)) = sroa_enum_rets.get(&f.id) {
            let ety = format!("%enum.E{eid}");
            let _ = writeln!(out, "  %etag = extractvalue {ety} %rv, 0");
            if words == 0 {
                let _ = writeln!(out, "  ret i32 %etag");
            } else {
                let sty = sroa_enum_ret_ty(words);
                let _ = writeln!(out, "  %epay = extractvalue {ety} %rv, 1");
                let _ = writeln!(out, "  %ew0 = extractvalue [{words} x i64] %epay, 0");
                let _ = writeln!(out, "  %er0 = insertvalue {sty} undef, i32 %etag, 0");
                let _ = writeln!(out, "  %er1 = insertvalue {sty} %er0, i64 %ew0, 1");
                if words == 1 {
                    let _ = writeln!(out, "  ret {sty} %er1");
                } else {
                    let _ = writeln!(out, "  %ew1 = extractvalue [{words} x i64] %epay, 1");
                    let _ = writeln!(out, "  %er2 = insertvalue {sty} %er1, i64 %ew1, 2");
                    let _ = writeln!(out, "  ret {sty} %er2");
                }
            }
        } else {
            let _ = writeln!(out, "  ret {ret_lty} %rv");
        }
    }
    let _ = writeln!(out, "}}\n");
}
