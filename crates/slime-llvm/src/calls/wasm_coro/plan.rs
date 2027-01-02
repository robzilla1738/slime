//! Transitive suspension analysis, frame layout computation, and coroutine helpers.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;

use slime_mir::{
    align_up, place_type, BlockId, FuncId, FuncSig, FuncSigId, Function, LocalId, MirIntrinsic, Module,
    Operand, Place, Rvalue, Statement, Terminator, Type,
};

use crate::emit::{
    abi, llvm_type, llvm_type_size_align, shaped_storage_layout, view_shapes, CodegenOptions,
    Target,
};
use crate::runtime::wasm_sched::{module_uses_wasm_parked_waits, FRAME_HDR_BYTES};

#[derive(Clone, Debug)]
pub(crate) struct FrameLayout {
    pub(crate) total_bytes: u32,
    pub(crate) local_offsets: BTreeMap<LocalId, u32>,
    pub(crate) child_ret_off: Option<u32>,
    pub(crate) send_buf_off: Option<u32>,
    pub(crate) lock_blk_off: Option<u32>,
    pub(crate) lock_extra_off: Option<u32>,
    pub(crate) wait_chan_off: Option<u32>,
    pub(crate) wait_out_off: Option<u32>,
    pub(crate) wait_dl_off: Option<u32>,
    pub(crate) srun_ctx_off: Option<u32>,
    pub(crate) alloc_sz_offsets: BTreeMap<LocalId, u32>,
}

pub(crate) const NATIVE_FRAME_HDR_BYTES: u32 = 24;

#[derive(Default)]
pub(crate) struct CoroPlan {
    pub(crate) coro_fns: BTreeSet<FuncId>,
    pub(crate) coro_indirect: BTreeSet<FuncSigId>,
    indirect_candidates: BTreeMap<FuncSigId, Vec<FuncId>>,
    pub(crate) layouts: BTreeMap<FuncId, FrameLayout>,
    task_wraps: BTreeSet<FuncId>,
    pub(crate) native_roots: BTreeSet<FuncId>,
    pub(crate) needs_child_free: BTreeSet<FuncId>,
    pub(crate) frame_drops: BTreeMap<FuncId, BTreeMap<BlockId, Vec<LocalId>>>,
    pub(crate) needs_unlock_cb: bool,
    pub(crate) uses_chan_recv_wait: bool,
    pub(crate) uses_chan_send_wait: bool,
    pub(crate) uses_chan_select: bool,
    pub(crate) uses_net_wait: bool,
    pub(crate) uses_task_spawn: bool,
    pub(crate) uses_scope_join: bool,
    pub(crate) uses_task_scope_run: bool,
    pub(crate) uses_lock_poll: bool,
    pub(crate) uses_lock_with_coro: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Node {
    Fn(FuncId),
    Ind(FuncSigId),
}

pub(crate) enum SuspendKind {
    ChanRecvWait { elem_ty: Type },
    ChanSendWait { elem_ty: Type },
    ChanSelectWait,
    NetWait { ready_etid: u32 },
    LockAcquire,
    LockWith { elem_ty: Type, callback: FuncId },
    TaskScopeJoin,
    TaskScopeRun { intr_fid: FuncId, tasks: Vec<FuncId>, on_cancel: Vec<FuncId> },
    TaskSpawn { intr_fid: FuncId, task_fn: FuncId, discard: Option<FuncId> },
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
            | MirIntrinsic::ChanSelectWait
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
            let layout = compute_frame_layout(m, &m.functions[fid.index()], &plan, Target::Wasm32, FRAME_HDR_BYTES);
            plan.layouts.insert(fid, layout);
        }
        plan
    }

    /// Analyzes statically pollable native `TaskSpawn` and `TaskScopeRun`
    /// roots that transitively suspend on `ChanRecvWait`, `ChanSendWait`,
    /// `ChanSelectWait`, `LockAcquire`, `LockWith`, `TaskScopeJoin`, or
    /// `TaskScopeRun`. Non-pollable roots stay on the OS fiber path untouched.
    pub(crate) fn analyze_native(
        m: &Module,
        options: &CodegenOptions,
        depth_plan: &slime_mir::CallDepthPlan,
        track_stack: &[bool],
    ) -> Self {
        let mut plan = Self::default();
        let mut candidates = BTreeSet::new();
        for f in &m.functions {
            match &f.intrinsic {
                Some(MirIntrinsic::TaskSpawn { task_fn, .. }) => {
                    candidates.insert(*task_fn);
                }
                Some(MirIntrinsic::TaskScopeRun { tasks, .. }) => {
                    candidates.extend(tasks.iter().copied());
                }
                _ => {}
            }
        }
        if candidates.is_empty() {
            return plan;
        }

        let mut callers: BTreeMap<FuncId, Vec<FuncId>> = BTreeMap::new();
        let mut seeds: Vec<FuncId> = Vec::new();
        let mut eligible_fns: BTreeSet<FuncId> = BTreeSet::new();
        let mut root_subgraphs: BTreeMap<FuncId, BTreeSet<FuncId>> = BTreeMap::new();

        for &root in &candidates {
            let mut visited = BTreeSet::new();
            let mut stack = vec![root];
            let mut pollable = true;
            let mut has_suspend = false;
            let mut local_callers: Vec<(FuncId, FuncId)> = Vec::new();
            let mut local_seeds: Vec<FuncId> = Vec::new();

            while let Some(fid) = stack.pop() {
                if !visited.insert(fid) {
                    continue;
                }
                let f = &m.functions[fid.index()];
                if f.extern_c.is_some() {
                    pollable = false;
                    break;
                }
                if let Some(intr) = &f.intrinsic {
                    match intr {
                        MirIntrinsic::ChanRecvWait { .. }
                        | MirIntrinsic::ChanSendWait { .. }
                        | MirIntrinsic::ChanSelectWait
                        | MirIntrinsic::TaskScopeJoin
                        | MirIntrinsic::TaskScopeRun { .. }
                        | MirIntrinsic::TaskSpawn { .. }
                        | MirIntrinsic::LockAcquire => {
                            has_suspend = true;
                            local_seeds.push(fid);
                        }
                        MirIntrinsic::NetWait { .. }
                            if !options.native_triple.contains("windows")
                                && f.param_locals().len() == 7 =>
                        {
                            has_suspend = true;
                            local_seeds.push(fid);
                        }
                        MirIntrinsic::LockWith { callback, .. } => {
                            has_suspend = true;
                            local_seeds.push(fid);
                            local_callers.push((*callback, fid));
                            stack.push(*callback);
                        }
                        MirIntrinsic::NetWait { .. }
                        | MirIntrinsic::ParForReduce { .. }
                        | MirIntrinsic::FatPtrCall { .. } => {
                            pollable = false;
                            break;
                        }
                        _ => {}
                    }
                    continue;
                }
                if depth_plan.needs_check(fid) || track_stack.get(fid.index()).copied().unwrap_or(false) {
                    pollable = false;
                    break;
                }
                for b in &f.blocks {
                    if b.stmts.iter().any(|s| matches!(s, Statement::CapabilityCall { .. })) {
                        pollable = false;
                        break;
                    }
                    match &b.terminator {
                        Terminator::Call { callee: Operand::FuncRef(cid), .. } => {
                            local_callers.push((*cid, fid));
                            stack.push(*cid);
                        }
                        Terminator::Call { .. } => {
                            pollable = false;
                            break;
                        }
                        _ => {}
                    }
                }
                if !pollable {
                    break;
                }
            }

            if pollable && has_suspend {
                plan.native_roots.insert(root);
                eligible_fns.extend(visited.iter().copied());
                for (callee, caller) in local_callers {
                    callers.entry(callee).or_default().push(caller);
                }
                seeds.extend(local_seeds);
                root_subgraphs.insert(root, visited);
            }
        }

        if plan.native_roots.is_empty() {
            return plan;
        }

        let mut visited_seeds = BTreeSet::new();
        while let Some(fid) = seeds.pop() {
            if !visited_seeds.insert(fid) {
                continue;
            }
            let f = &m.functions[fid.index()];
            if f.intrinsic.is_none() && eligible_fns.contains(&fid) {
                plan.coro_fns.insert(fid);
            }
            if let Some(parents) = callers.get(&fid) {
                for &p in parents {
                    if !visited_seeds.contains(&p) {
                        seeds.push(p);
                    }
                }
            }
        }

        // Reject any root whose synchronous LockWith callback requires sret/coerced return ABI.
        let bad_roots: Vec<FuncId> = root_subgraphs
            .iter()
            .filter(|(_, sub)| {
                sub.iter().any(|&fid| {
                    let Some(MirIntrinsic::LockWith { callback, .. }) = &m.functions[fid.index()].intrinsic else {
                        return false;
                    };
                    if plan.coro_fns.contains(callback) {
                        return false;
                    }
                    let cb_fn = &m.functions[callback.index()];
                    !matches!(abi::return_abi(m, &cb_fn.ret_ty, options), abi::ReturnAbi::Direct)
                })
            })
            .map(|(&r, _)| r)
            .collect();
        for r in bad_roots {
            plan.native_roots.remove(&r);
            root_subgraphs.remove(&r);
        }
        if plan.native_roots.is_empty() {
            plan.coro_fns.clear();
            return plan;
        }

        let live_fns: BTreeSet<FuncId> = root_subgraphs.values().flatten().copied().collect();
        plan.coro_fns.retain(|fid| live_fns.contains(fid));
        for &fid in &live_fns {
            match &m.functions[fid.index()].intrinsic {
                Some(MirIntrinsic::ChanRecvWait { .. }) => plan.uses_chan_recv_wait = true,
                Some(MirIntrinsic::ChanSendWait { .. }) => plan.uses_chan_send_wait = true,
                Some(MirIntrinsic::ChanSelectWait) => plan.uses_chan_select = true,
                Some(MirIntrinsic::NetWait { .. }) => plan.uses_net_wait = true,
                Some(MirIntrinsic::TaskSpawn { .. }) => plan.uses_task_spawn = true,
                Some(MirIntrinsic::TaskScopeJoin) => plan.uses_scope_join = true,
                Some(MirIntrinsic::TaskScopeRun { .. }) => {
                    plan.uses_scope_join = true;
                    plan.uses_task_scope_run = true;
                }
                Some(MirIntrinsic::LockAcquire) => plan.uses_lock_poll = true,
                Some(MirIntrinsic::LockWith { callback, .. }) => {
                    plan.uses_lock_poll = true;
                    if plan.coro_fns.contains(callback) {
                        plan.uses_lock_with_coro = true;
                    }
                }
                _ => {}
            }
        }
        for (&root, sub) in &root_subgraphs {
            let needs_free = sub.iter().any(|&fid| {
                let f = &m.functions[fid.index()];
                plan.coro_fns.contains(&fid)
                    && f.blocks.iter().any(|b| match &b.terminator {
                        Terminator::Call { callee: Operand::FuncRef(cid), .. } => {
                            plan.coro_fns.contains(cid)
                                || matches!(
                                    &m.functions[cid.index()].intrinsic,
                                    Some(MirIntrinsic::LockWith { callback, .. }) if plan.coro_fns.contains(callback)
                                )
                        }
                        _ => false,
                    })
            });
            if needs_free {
                plan.needs_child_free.insert(root);
            }
        }
        plan.needs_unlock_cb = plan.uses_lock_with_coro;

        let fids: Vec<FuncId> = plan.coro_fns.iter().copied().collect();
        for fid in fids {
            let layout = compute_frame_layout(
                m,
                &m.functions[fid.index()],
                &plan,
                Target::Native,
                NATIVE_FRAME_HDR_BYTES,
            );
            let f = &m.functions[fid.index()];
            let suspend_blocks: BTreeSet<BlockId> = f
                .blocks
                .iter()
                .filter_map(|b| match &b.terminator {
                    Terminator::Call { callee, .. } if plan.classify_call(m, f, callee).is_some() => {
                        Some(b.id)
                    }
                    _ => None,
                })
                .collect();
            let mut drops = slime_mir::ownership::call_failure_drops(m, f, &suspend_blocks);
            for locals in drops.values_mut() {
                locals.retain(|l| layout.local_offsets.contains_key(l));
            }
            drops.retain(|_, locals| !locals.is_empty());
            if !drops.is_empty() {
                plan.frame_drops.insert(fid, drops);
            }
            plan.layouts.insert(fid, layout);
        }
        for (&root, sub) in &root_subgraphs {
            if sub.iter().any(|fid| plan.frame_drops.contains_key(fid)) {
                plan.needs_child_free.insert(root);
            }
        }
        plan
    }

    pub(crate) fn is_native_root(&self, fid: FuncId) -> bool {
        self.native_roots.contains(&fid)
    }

    pub(crate) fn root_frame_bytes(&self, fid: FuncId) -> Option<u32> {
        self.native_roots.contains(&fid).then(|| self.layouts[&fid].total_bytes)
    }

    pub(crate) fn is_coro(&self, fid: FuncId) -> bool {
        self.coro_fns.contains(&fid)
    }

    pub(crate) fn layout(&self, fid: FuncId) -> Option<&FrameLayout> {
        self.layouts.get(&fid)
    }

    pub(crate) fn classify_call(&self, m: &Module, f: &Function, callee: &Operand) -> Option<SuspendKind> {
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
                    Some(MirIntrinsic::ChanSelectWait) => Some(SuspendKind::ChanSelectWait),
                    Some(MirIntrinsic::NetWait { .. })
                        if !self.native_roots.is_empty() && target.param_locals().len() == 7 =>
                    {
                        let ready_etid = match target.param_locals().get(5).map(|p| &p.ty) {
                            Some(Type::Ref { inner, .. }) => match inner.as_ref() {
                                Type::Table(etid) => etid.0,
                                _ => return None,
                            },
                            _ => return None,
                        };
                        Some(SuspendKind::NetWait { ready_etid })
                    }
                    Some(MirIntrinsic::TaskSpawn { task_fn, discard, .. }) if !self.native_roots.is_empty() => {
                        Some(SuspendKind::TaskSpawn {
                            intr_fid: *fid,
                            task_fn: *task_fn,
                            discard: *discard,
                        })
                    }
                    Some(MirIntrinsic::LockAcquire) => Some(SuspendKind::LockAcquire),
                    Some(MirIntrinsic::LockWith { elem_ty, callback }) => Some(SuspendKind::LockWith {
                        elem_ty: elem_ty.clone(),
                        callback: *callback,
                    }),
                    Some(MirIntrinsic::TaskScopeJoin) => Some(SuspendKind::TaskScopeJoin),
                    Some(MirIntrinsic::TaskScopeRun { tasks, on_cancel }) => {
                        Some(SuspendKind::TaskScopeRun {
                            intr_fid: *fid,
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
        | Rvalue::BufferCapacity { table: p }
        | Rvalue::TableMetric { table: p, .. }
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

fn compute_frame_layout(
    m: &Module,
    f: &Function,
    plan: &CoroPlan,
    target: Target,
    hdr_bytes: u32,
) -> FrameLayout {
    let mut spilled: BTreeSet<LocalId> = BTreeSet::new();
    let mut addr_taken: BTreeSet<LocalId> = BTreeSet::new();
    let mut alloc_sz_locals: BTreeSet<LocalId> = BTreeSet::new();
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
    let mut need_wait_chan = false;
    let mut need_wait_out = false;
    let mut need_wait_dl = false;
    let mut need_srun_ctx = false;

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
                        SuspendKind::NetWait { .. } => {
                            // Resume block re-evaluates live operand addresses (listener, conns ref, out refs).
                            for a in args {
                                collect_operand_uses(a, &mut spilled);
                            }
                            let (sz, al) = llvm_type_size_align(m, &Type::I32, target);
                            bump_max(&mut max_child_ret, sz, al);
                            if target == Target::Native {
                                need_wait_chan = true;
                                need_wait_out = true;
                                need_wait_dl = true;
                            }
                        }
                        SuspendKind::ChanRecvWait { .. } | SuspendKind::ChanSelectWait => {
                            let (sz, al) = llvm_type_size_align(m, &Type::I32, target);
                            bump_max(&mut max_child_ret, sz, al);
                            if target == Target::Native {
                                need_wait_chan = true;
                                need_wait_out = true;
                                need_wait_dl = true;
                            }
                        }
                        SuspendKind::ChanSendWait { elem_ty } => {
                            let (sz, al) = llvm_type_size_align(m, &elem_ty, target);
                            bump_max(&mut max_send_buf, sz.max(1), al.max(1));
                            if target == Target::Native {
                                need_wait_chan = true;
                                need_wait_out = true;
                            }
                        }
                        SuspendKind::LockWith { callback, .. } => {
                            need_lock_blk = true;
                            need_lock_extra = true;
                            let cb_ret = &m.functions[callback.index()].ret_ty;
                            if !matches!(cb_ret, Type::Unit) {
                                let (sz, al) = llvm_type_size_align(m, cb_ret, target);
                                bump_max(&mut max_child_ret, sz, al);
                            }
                        }
                        SuspendKind::CoroCall(fid) => {
                            let rty = &m.functions[fid.index()].ret_ty;
                            if !matches!(rty, Type::Unit) {
                                let (sz, al) = llvm_type_size_align(m, rty, target);
                                bump_max(&mut max_child_ret, sz, al);
                            }
                        }
                        SuspendKind::IndirectCall(sid) => {
                            let rty = &m.func_sigs[sid.index()].ret;
                            if !matches!(rty, Type::Unit) {
                                let (sz, al) = llvm_type_size_align(m, rty, target);
                                bump_max(&mut max_child_ret, sz, al);
                            }
                        }
                        SuspendKind::LockAcquire => {
                            need_lock_blk = true;
                        }
                        SuspendKind::TaskScopeJoin => {
                            if target == Target::Native {
                                need_wait_chan = true;
                                need_wait_out = true;
                            }
                        }
                        SuspendKind::TaskSpawn { .. } => {
                            // Resume block re-evaluates scope and context operands on retry after parking.
                            for a in args {
                                collect_operand_uses(a, &mut spilled);
                            }
                        }
                        SuspendKind::TaskScopeRun { .. } => {
                            if target == Target::Native {
                                need_wait_chan = true;
                                need_srun_ctx = true;
                            }
                        }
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
            if target == Target::Native && m.contains_secrets {
                if let Statement::Assign { place, rvalue: Rvalue::Alloc { .. }, .. } = stmt {
                    if place.is_plain_local() {
                        alloc_sz_locals.insert(place.local);
                    }
                }
            }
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

    let shapes = view_shapes(f, target);
    let mut off = hdr_bytes;
    let mut local_offsets = BTreeMap::new();
    for l in &f.locals {
        if !spilled.contains(&l.id) {
            continue;
        }
        let shape = shapes[l.id.index()].as_ref();
        let (sz, al) = shaped_storage_layout(m, &l.ty, target, shape);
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
    let ptr_sz = if target == Target::Wasm32 { 4 } else { 8 };
    let lock_blk_off = need_lock_blk.then(|| {
        off = align_up(off, ptr_sz);
        let slot = off;
        off += ptr_sz;
        slot
    });
    let lock_extra_off = need_lock_extra.then(|| {
        off = align_up(off, 8);
        let slot = off;
        off += 8;
        slot
    });
    let wait_chan_off = need_wait_chan.then(|| {
        off = align_up(off, 8);
        let slot = off;
        off += 8;
        slot
    });
    let wait_out_off = need_wait_out.then(|| {
        off = align_up(off, 8);
        let slot = off;
        off += 8;
        slot
    });
    let wait_dl_off = need_wait_dl.then(|| {
        off = align_up(off, 8);
        let slot = off;
        off += 8;
        slot
    });
    let srun_ctx_off = need_srun_ctx.then(|| {
        off = align_up(off, 8);
        let slot = off;
        off += 16;
        slot
    });
    // Keep secret Rvalue::Alloc sizes in the frame across suspend/resume and cancel drops.
    let mut alloc_sz_offsets = BTreeMap::new();
    for lid in alloc_sz_locals {
        if local_offsets.contains_key(&lid) {
            off = align_up(off, 8);
            alloc_sz_offsets.insert(lid, off);
            off += 8;
        }
    }

    FrameLayout {
        total_bytes: align_up(off, 8).max(hdr_bytes),
        local_offsets,
        child_ret_off,
        send_buf_off,
        lock_blk_off,
        lock_extra_off,
        wait_chan_off,
        wait_out_off,
        wait_dl_off,
        srun_ctx_off,
        alloc_sz_offsets,
    }
}

fn bump_max(slot: &mut Option<(u32, u32)>, sz: u32, al: u32) {
    let al = al.max(1);
    *slot = Some(match *slot {
        Some((cs, ca)) => (cs.max(sz), ca.max(al)),
        None => (sz, al),
    });
}
