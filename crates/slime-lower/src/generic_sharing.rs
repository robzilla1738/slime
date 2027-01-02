//! Generic body sharing, `@specialize` copy accounting (`SizeLedger`), and
//! direct-vs-indirect call dispatch reporting (`DispatchReport`).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};

use slime_mir::{
    AggregateKind, FuncId, Function, MirIntrinsic, Module, Operand, Rvalue, Statement, StructId,
    Terminator, Type,
};

/// Whether a MIR call site dispatches statically to a known function or indirectly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CallDispatchKind {
    /// Static call resolved at compile time to a concrete [`FuncId`].
    Direct,
    /// Dynamic call through a vtable/fat-pointer stub or runtime callee value.
    Indirect,
}

/// One call site classified by dispatch mechanism.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallDispatchSite {
    /// Name of the calling function.
    pub caller: String,
    /// Basic block index containing the call terminator.
    pub block: u32,
    /// Resolved callee symbol name (or `<indirect>` when unknown).
    pub callee_name: String,
    /// Target function ID when known.
    pub target_func: Option<FuncId>,
    /// Direct vs indirect dispatch classification.
    pub kind: CallDispatchKind,
}

/// Complete direct-vs-indirect dispatch summary for a compiled MIR module.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DispatchReport {
    /// Every call site inspected across the module.
    pub sites: Vec<CallDispatchSite>,
    /// Total number of direct calls.
    pub direct_count: usize,
    /// Total number of indirect calls.
    pub indirect_count: usize,
}

/// Classifies every call site in `module` as direct or indirect (vtable/closure/fn-ptr).
pub fn report_call_dispatch(module: &Module) -> DispatchReport {
    let mut report = DispatchReport::default();
    for func in &module.functions {
        for block in &func.blocks {
            if let Terminator::Call { callee, .. } = &block.terminator {
                let (kind, callee_name, target_func) = match callee {
                    Operand::FuncRef(fid) => {
                        let target = &module.functions[fid.index()];
                        if matches!(target.intrinsic, Some(MirIntrinsic::FatPtrCall { .. })) {
                            (CallDispatchKind::Indirect, target.name.clone(), Some(*fid))
                        } else {
                            (CallDispatchKind::Direct, target.name.clone(), Some(*fid))
                        }
                    }
                    _ => (CallDispatchKind::Indirect, "<indirect>".to_owned(), None),
                };
                match kind {
                    CallDispatchKind::Direct => report.direct_count += 1,
                    CallDispatchKind::Indirect => report.indirect_count += 1,
                }
                report.sites.push(CallDispatchSite {
                    caller: func.name.clone(),
                    block: block.id.0,
                    callee_name,
                    target_func,
                    kind,
                });
            }
        }
    }
    report
}

/// Reason a generic instantiation retained its own body or shared another body.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CopyReason {
    /// First compiled body for its canonical layout and behavior.
    Primary,
    /// Reused an existing body with identical layout and MIR behavior.
    Shared,
    /// Dedicated copy kept because of `@specialize`.
    Specialize,
    /// Dedicated copy kept because generic sharing was disabled.
    Unshared,
}

/// One row in the generic instantiation size ledger.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SizeLedgerEntry {
    /// Generated symbol name for this instantiation.
    pub symbol: String,
    /// Source generic function name.
    pub template: String,
    /// Why this copy was kept or merged.
    pub reason: CopyReason,
    /// Canonical symbol name that executes calls to this instantiation.
    pub canonical: String,
    /// Deterministic structural MIR byte estimate.
    pub ir_bytes: usize,
}

/// Size and deduplication accounting for generic instantiations in a MIR module.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SizeLedger {
    /// Whether layout-based generic body sharing was enabled.
    pub sharing_enabled: bool,
    /// Per-instantiation ledger entries.
    pub entries: Vec<SizeLedgerEntry>,
    /// Total generic instantiations observed before sharing.
    pub total_copies: usize,
    /// Distinct compiled bodies retained after sharing.
    pub unique_bodies: usize,
    /// Copies folded onto an earlier canonical body.
    pub shared_copies: usize,
    /// Dedicated copies preserved because of `@specialize`.
    pub specialized_copies: usize,
    /// Sum of estimated MIR bytes if every copy were kept separately.
    pub estimated_unshared_bytes: usize,
    /// Sum of estimated MIR bytes retained after sharing.
    pub estimated_shared_bytes: usize,
}

impl SizeLedger {
    /// Estimated byte savings fraction (`0.0..=1.0`) relative to full monomorphization.
    pub fn savings_ratio(&self) -> f64 {
        if self.estimated_unshared_bytes == 0 {
            return 0.0;
        }
        let saved = self
            .estimated_unshared_bytes
            .saturating_sub(self.estimated_shared_bytes);
        saved as f64 / self.estimated_unshared_bytes as f64
    }
}

/// Deterministic structural MIR size estimate for a function body (independent of host pointer width).
fn estimate_fn_ir_bytes(func: &Function) -> usize {
    let mut total = 32usize;
    total += func.locals.len() * 16;
    for bb in &func.blocks {
        total += 12 + bb.stmts.len() * 24;
        total += match &bb.terminator {
            Terminator::Call { args, .. } => 24 + args.len() * 8,
            Terminator::SwitchInt { targets, .. } => 20 + targets.len() * 12,
            _ => 12,
        };
    }
    total
}

fn is_generic_instance(module: &Module, func: &Function) -> bool {
    func.name.contains("_mono_") || module.specializations.contains_key(&func.name)
}

fn template_name(module: &Module, func: &Function) -> String {
    if let Some(cost) = module.specializations.get(&func.name) {
        return cost.template.clone();
    }
    if let Some(rest) = func.name.strip_prefix("__") {
        if let Some(pos) = rest.find("_mono_") {
            return rest[..pos].to_owned();
        }
    }
    func.name.clone()
}

/// Stable 64-bit FNV-1a-like wrapper using `std::collections::hash_map::DefaultHasher` is avoided;
/// use a deterministic sip/blake-free FNV-1a 128-bit digest pair for identical cross-run results.
#[derive(Default)]
struct DetHasher {
    a: u64,
    b: u64,
}

impl DetHasher {
    fn new() -> Self {
        Self {
            a: 0xcbf2_9ce4_8422_2325,
            b: 0x1000_0000_01b3_9e37,
        }
    }
    fn finish128(&self) -> (u64, u64) {
        (self.a, self.b)
    }
}

impl Hasher for DetHasher {
    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.a ^= u64::from(byte);
            self.a = self.a.wrapping_mul(0x0100_0000_01b3);
            self.b ^= u64::from(byte).rotate_left(7);
            self.b = self.b.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        }
    }
    fn finish(&self) -> u64 {
        self.a ^ self.b.rotate_left(17)
    }
}

fn fn_fingerprint(func: &Function, self_id: FuncId, remap: &HashMap<FuncId, FuncId>) -> (u64, u64) {
    let mut h = DetHasher::new();
    func.param_count.hash(&mut h);
    func.param_takes.hash(&mut h);
    func.ret_ty.hash(&mut h);
    func.needs.hash(&mut h);
    func.is_no_alloc.hash(&mut h);
    func.is_real_time.hash(&mut h);
    func.is_may_park.hash(&mut h);
    func.is_worker_blocking.hash(&mut h);
    func.is_pub.hash(&mut h);
    func.is_step.hash(&mut h);
    func.is_render.hash(&mut h);
    func.is_world_ctor.hash(&mut h);
    func.gpu_stage.hash(&mut h);
    func.gpu_io.hash(&mut h);
    func.narrow_views.hash(&mut h);
    func.narrow_local_shapes.hash(&mut h);
    func.secret_locals.hash(&mut h);
    func.return_loan_shared_mask.hash(&mut h);
    func.return_loan_mut_mask.hash(&mut h);
    func.is_fast_math.hash(&mut h);
    func.extern_c.hash(&mut h);
    func.trap_cleanup.hash(&mut h);
    func.call_cleanup.len().hash(&mut h);
    for (bb, entries) in &func.call_cleanup {
        bb.hash(&mut h);
        entries.len().hash(&mut h);
        for (local, fid) in entries {
            local.hash(&mut h);
            hash_fid(*fid, self_id, remap, &mut h);
        }
    }
    // Hash Send/Sync requirement and status only (not nominal type names) so
    // same-layout types with identical transferability share one body, while
    // Send and !Send types never collapse together.
    func.carried_transfer.len().hash(&mut h);
    for fact in &func.carried_transfer {
        fact.value.requirement.hash(&mut h);
        fact.value.status.hash(&mut h);
    }
    func.locals.len().hash(&mut h);
    for local in &func.locals {
        local.ty.hash(&mut h);
        local.mutable.hash(&mut h);
        local.is_temporary.hash(&mut h);
    }
    hash_intrinsic(&func.intrinsic, self_id, remap, &mut h);
    func.blocks.len().hash(&mut h);
    for bb in &func.blocks {
        bb.stmts.len().hash(&mut h);
        for stmt in &bb.stmts {
            hash_stmt(stmt, self_id, remap, &mut h);
        }
        hash_term(&bb.terminator, self_id, remap, &mut h);
    }
    h.finish128()
}

fn hash_fid(fid: FuncId, self_id: FuncId, remap: &HashMap<FuncId, FuncId>, h: &mut DetHasher) {
    let mapped = remap.get(&fid).copied().unwrap_or(fid);
    if mapped == self_id {
        0u8.hash(h);
    } else {
        1u8.hash(h);
        mapped.0.hash(h);
    }
}

fn hash_operand(op: &Operand, self_id: FuncId, remap: &HashMap<FuncId, FuncId>, h: &mut DetHasher) {
    match op {
        Operand::FuncRef(fid) => {
            10u8.hash(h);
            hash_fid(*fid, self_id, remap, h);
        }
        other => {
            11u8.hash(h);
            other.hash(h);
        }
    }
}

fn hash_stmt(stmt: &Statement, self_id: FuncId, remap: &HashMap<FuncId, FuncId>, h: &mut DetHasher) {
    match stmt {
        Statement::Assign { place, rvalue, .. } => {
            0u8.hash(h);
            place.hash(h);
            hash_rvalue(rvalue, self_id, remap, h);
        }
        Statement::Swap { a, b, .. } => {
            1u8.hash(h);
            a.hash(h);
            b.hash(h);
        }
        Statement::Nop { .. } => 2u8.hash(h),
        other => {
            3u8.hash(h);
            other.hash(h);
        }
    }
}

fn hash_rvalue(rv: &Rvalue, self_id: FuncId, remap: &HashMap<FuncId, FuncId>, h: &mut DetHasher) {
    match rv {
        Rvalue::Use(op) => {
            0u8.hash(h);
            hash_operand(op, self_id, remap, h);
        }
        Rvalue::BinaryOp { op, lhs, rhs } => {
            1u8.hash(h);
            op.hash(h);
            hash_operand(lhs, self_id, remap, h);
            hash_operand(rhs, self_id, remap, h);
        }
        Rvalue::UnaryOp { op, operand } => {
            2u8.hash(h);
            op.hash(h);
            hash_operand(operand, self_id, remap, h);
        }
        Rvalue::Cast { kind, operand } => {
            3u8.hash(h);
            kind.hash(h);
            hash_operand(operand, self_id, remap, h);
        }
        Rvalue::Aggregate { kind, operands } => {
            4u8.hash(h);
            kind.hash(h);
            operands.len().hash(h);
            for op in operands {
                hash_operand(op, self_id, remap, h);
            }
        }
        Rvalue::TableInsert { table, value } => {
            5u8.hash(h);
            table.hash(h);
            hash_operand(value, self_id, remap, h);
        }
        other => {
            6u8.hash(h);
            other.hash(h);
        }
    }
}

fn hash_term(term: &Terminator, self_id: FuncId, remap: &HashMap<FuncId, FuncId>, h: &mut DetHasher) {
    match term {
        Terminator::Call { callee, args, dst, next, .. } => {
            0u8.hash(h);
            hash_operand(callee, self_id, remap, h);
            args.len().hash(h);
            for a in args {
                hash_operand(a, self_id, remap, h);
            }
            dst.hash(h);
            next.hash(h);
        }
        Terminator::Return { value, .. } => {
            2u8.hash(h);
            hash_operand(value, self_id, remap, h);
        }
        Terminator::Branch { cond, then_block, else_block, .. } => {
            3u8.hash(h);
            hash_operand(cond, self_id, remap, h);
            then_block.hash(h);
            else_block.hash(h);
        }
        Terminator::SwitchInt { discr, targets, otherwise, .. } => {
            4u8.hash(h);
            hash_operand(discr, self_id, remap, h);
            targets.hash(h);
            otherwise.hash(h);
        }
        other => {
            5u8.hash(h);
            other.hash(h);
        }
    }
}

fn hash_intrinsic(
    intrinsic: &Option<MirIntrinsic>,
    self_id: FuncId,
    remap: &HashMap<FuncId, FuncId>,
    h: &mut DetHasher,
) {
    match intrinsic {
        None => 0u8.hash(h),
        Some(MirIntrinsic::SharedDrop { inner_ty, shared_struct, drop_fn }) => {
            1u8.hash(h);
            inner_ty.hash(h);
            shared_struct.hash(h);
            if let Some(fid) = drop_fn {
                hash_fid(*fid, self_id, remap, h);
            }
        }
        Some(MirIntrinsic::LockSet { elem_ty, drop_fn })
        | Some(MirIntrinsic::LockDrop { elem_ty, drop_fn }) => {
            10u8.hash(h);
            elem_ty.hash(h);
            if let Some(fid) = drop_fn {
                hash_fid(*fid, self_id, remap, h);
            }
        }
        Some(MirIntrinsic::OnceLockDrop { elem_ty, once_struct, drop_fn }) => {
            11u8.hash(h);
            elem_ty.hash(h);
            once_struct.hash(h);
            if let Some(fid) = drop_fn {
                hash_fid(*fid, self_id, remap, h);
            }
        }
        Some(MirIntrinsic::OnceGet { id, init_fn, elem_ty, drop_fn }) => {
            9u8.hash(h);
            id.hash(h);
            elem_ty.hash(h);
            hash_fid(*init_fn, self_id, remap, h);
            if let Some(fid) = drop_fn {
                hash_fid(*fid, self_id, remap, h);
            }
        }
        Some(MirIntrinsic::LockWith { elem_ty, callback }) => {
            2u8.hash(h);
            elem_ty.hash(h);
            hash_fid(*callback, self_id, remap, h);
        }
        Some(MirIntrinsic::TaskScopeRun { tasks, on_cancel }) => {
            3u8.hash(h);
            tasks.len().hash(h);
            for fid in tasks {
                hash_fid(*fid, self_id, remap, h);
            }
            on_cancel.len().hash(h);
            for fid in on_cancel {
                hash_fid(*fid, self_id, remap, h);
            }
        }
        Some(MirIntrinsic::TaskSpawn { task_fn, on_cancel, discard }) => {
            4u8.hash(h);
            hash_fid(*task_fn, self_id, remap, h);
            on_cancel.is_some().hash(h);
            if let Some(fid) = on_cancel {
                hash_fid(*fid, self_id, remap, h);
            }
            discard.is_some().hash(h);
            if let Some(fid) = discard {
                hash_fid(*fid, self_id, remap, h);
            }
        }
        Some(MirIntrinsic::ParForReduce { elem_ty, map_leaf, merge, disjoint_writes }) => {
            5u8.hash(h);
            elem_ty.hash(h);
            hash_fid(*map_leaf, self_id, remap, h);
            hash_fid(*merge, self_id, remap, h);
            disjoint_writes.hash(h);
        }
        Some(other) => {
            6u8.hash(h);
            other.hash(h);
        }
    }
}

/// Canonicalizes structurally identical plain user structs (same field layout, copy flag,
/// narrow widths, and defaults) so generic functions over distinct same-layout records
/// share one verified MIR body without violating `verify_module` `StructId` equality.
fn canonicalize_plain_structs(module: &mut Module, protected_fids: &HashSet<FuncId>) {
    let mut protected: HashSet<StructId> = HashSet::new();
    if let Some(wt) = module.world_type {
        protected.insert(wt);
    }
    protected.extend(&module.linear_structs);
    protected.extend(&module.view_structs);
    protected.extend(&module.owned_structs);
    protected.extend(module.shared_structs.keys().copied());
    protected.extend(module.fat_ptr_structs.keys().copied());
    protected.extend(module.user_drops.struct_drops.keys().copied());
    // Protect structs directly appearing in public/entry/GPU-kernel signatures so
    // contract field names, ABI identities, and pointwise `canStep` types never collapse.
    for func in &module.functions {
        if func.is_pub
            || module.entry_points.contains(&func.id)
            || func.gpu_stage.is_some()
            || protected_fids.contains(&func.id)
        {
            collect_type_structs(&func.ret_ty, &mut protected);
            for p in func.param_locals() {
                collect_type_structs(&p.ty, &mut protected);
            }
        }
    }
    for tt in &module.table_types {
        collect_type_structs(&tt.elem_ty, &mut protected);
    }
    for g in &module.globals {
        collect_type_structs(&g.ty, &mut protected);
    }
    for ef in &module.extern_fns {
        collect_type_structs(&ef.ret, &mut protected);
        for p in &ef.params {
            collect_type_structs(p, &mut protected);
        }
    }

    let mut transfer_status_by_name: BTreeMap<&str, Vec<_>> = BTreeMap::new();
    for fact in &module.carried_type_transfer {
        transfer_status_by_name
            .entry(fact.value.name.as_str())
            .or_default()
            .push((fact.value.requirement, fact.value.status));
    }
    for statuses in transfer_status_by_name.values_mut() {
        statuses.sort_by_key(|(req, st)| (*req as u8, *st as u8));
    }
    let mut struct_map: HashMap<StructId, StructId> = HashMap::new();
    loop {
        let mut by_layout: BTreeMap<(u64, u64), StructId> = BTreeMap::new();
        let mut changed = false;
        for s in &module.structs {
            if protected.contains(&s.id) || struct_map.contains_key(&s.id) {
                continue;
            }
            let mut h = DetHasher::new();
            s.is_copy.hash(&mut h);
            s.is_world.hash(&mut h);
            transfer_status_by_name.get(s.name.as_str()).hash(&mut h);
            s.fields.len().hash(&mut h);
            for (idx, f) in s.fields.iter().enumerate() {
                let mut ty = f.ty.clone();
                remap_type_structs(&mut ty, &struct_map);
                ty.hash(&mut h);
                module.narrow_fields.get(&(s.id, idx)).hash(&mut h);
                module.narrow_field_shapes.get(&(s.id, idx)).hash(&mut h);
                f.default_value.hash(&mut h);
            }
            let key = h.finish128();
            if let Some(&canon) = by_layout.get(&key) {
                if canon != s.id {
                    struct_map.insert(s.id, canon);
                    changed = true;
                }
            } else {
                by_layout.insert(key, s.id);
            }
        }
        if !changed {
            break;
        }
        // Flatten transitive mappings.
        let keys: Vec<StructId> = struct_map.keys().copied().collect();
        for k in keys {
            let mut cur = struct_map[&k];
            while let Some(&next) = struct_map.get(&cur) {
                cur = next;
            }
            struct_map.insert(k, cur);
        }
    }

    if struct_map.is_empty() {
        return;
    }

    // Rewrite every Type / AggregateKind::Struct reference across the module.
    for s in &mut module.structs {
        for f in &mut s.fields {
            remap_type_structs(&mut f.ty, &struct_map);
        }
    }
    for e in &mut module.enums {
        for v in &mut e.variants {
            for p in &mut v.payload {
                remap_type_structs(p, &struct_map);
            }
        }
    }
    for tt in &mut module.table_types {
        remap_type_structs(&mut tt.elem_ty, &struct_map);
    }
    for sig in &mut module.func_sigs {
        for p in &mut sig.params {
            remap_type_structs(p, &struct_map);
        }
        remap_type_structs(&mut sig.ret, &struct_map);
    }
    for g in &mut module.globals {
        remap_type_structs(&mut g.ty, &struct_map);
    }
    for vt in &mut module.vtables {
        remap_type_structs(&mut vt.concrete_ty, &struct_map);
    }
    for inner_ty in module.shared_structs.values_mut() {
        remap_type_structs(inner_ty, &struct_map);
    }
    for ty in &mut module.adapted_slice_elements {
        remap_type_structs(ty, &struct_map);
    }
    for func in &mut module.functions {
        remap_type_structs(&mut func.ret_ty, &struct_map);
        for local in &mut func.locals {
            remap_type_structs(&mut local.ty, &struct_map);
        }
        if let Some(intr) = &mut func.intrinsic {
            remap_intrinsic_structs(intr, &struct_map);
        }
        for bb in &mut func.blocks {
            for stmt in &mut bb.stmts {
                if let Statement::Assign { rvalue, .. } = stmt {
                    match rvalue {
                        Rvalue::Aggregate { kind: AggregateKind::Struct(sid), .. } => {
                            if let Some(&canon) = struct_map.get(sid) {
                                *sid = canon;
                            }
                        }
                        Rvalue::Aggregate { kind: AggregateKind::Array(t), .. }
                        | Rvalue::Alloc { ty: t, .. } => {
                            remap_type_structs(t, &struct_map);
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    let old_narrow = std::mem::take(&mut module.narrow_fields);
    for ((sid, idx), bits) in old_narrow {
        let mapped = struct_map.get(&sid).copied().unwrap_or(sid);
        module.narrow_fields.entry((mapped, idx)).or_insert(bits);
    }
    let old_narrow_shapes = std::mem::take(&mut module.narrow_field_shapes);
    for ((sid, idx), shape) in old_narrow_shapes {
        let mapped = struct_map.get(&sid).copied().unwrap_or(sid);
        module.narrow_field_shapes.entry((mapped, idx)).or_insert(shape);
    }
}

fn collect_type_structs(ty: &Type, out: &mut HashSet<StructId>) {
    match ty {
        Type::Struct(sid) => {
            out.insert(*sid);
        }
        Type::Ref { inner, .. } | Type::Slice { elem: inner, .. } | Type::Array(inner, _) => {
            collect_type_structs(inner, out);
        }
        Type::Tuple(ts) => {
            for t in ts {
                collect_type_structs(t, out);
            }
        }
        _ => {}
    }
}

fn remap_type_structs(ty: &mut Type, map: &HashMap<StructId, StructId>) {
    match ty {
        Type::Struct(sid) => {
            if let Some(&canon) = map.get(sid) {
                *sid = canon;
            }
        }
        Type::Ref { inner, .. } | Type::Slice { elem: inner, .. } | Type::Array(inner, _) => {
            remap_type_structs(inner, map);
        }
        Type::Tuple(ts) => {
            for t in ts {
                remap_type_structs(t, map);
            }
        }
        _ => {}
    }
}

fn remap_intrinsic_structs(intr: &mut MirIntrinsic, map: &HashMap<StructId, StructId>) {
    match intr {
        MirIntrinsic::SharedNew { inner_ty, .. }
        | MirIntrinsic::SharedGet { inner_ty, .. }
        | MirIntrinsic::SharedDrop { inner_ty, .. }
        | MirIntrinsic::OnceGet { elem_ty: inner_ty, .. }
        | MirIntrinsic::FatPtrMake { data_ty: inner_ty, .. }
        | MirIntrinsic::ChanNew { elem_ty: inner_ty }
        | MirIntrinsic::ChanNewRendezvous { elem_ty: inner_ty }
        | MirIntrinsic::ChanSend { elem_ty: inner_ty }
        | MirIntrinsic::ChanTrySendOwned { elem_ty: inner_ty }
        | MirIntrinsic::ChanSendWait { elem_ty: inner_ty }
        | MirIntrinsic::ChanRecv { elem_ty: inner_ty }
        | MirIntrinsic::ChanRecvWait { elem_ty: inner_ty }
        | MirIntrinsic::ChanTryRecv { elem_ty: inner_ty }
        | MirIntrinsic::ChanRecvState { elem_ty: inner_ty }
        | MirIntrinsic::NetWait { elem_ty: inner_ty }
        | MirIntrinsic::LockNew { elem_ty: inner_ty }
        | MirIntrinsic::LockSet { elem_ty: inner_ty, .. }
        | MirIntrinsic::LockDrop { elem_ty: inner_ty, .. }
        | MirIntrinsic::OnceLockNew { elem_ty: inner_ty, .. }
        | MirIntrinsic::OnceLockDrop { elem_ty: inner_ty, .. }
        | MirIntrinsic::OnceLockCommit { elem_ty: inner_ty, .. }
        | MirIntrinsic::OnceLockRead { elem_ty: inner_ty, .. }
        | MirIntrinsic::LockWith { elem_ty: inner_ty, .. }
        | MirIntrinsic::ParForReduce { elem_ty: inner_ty, .. } => {
            remap_type_structs(inner_ty, map);
        }
        MirIntrinsic::ExternCall { args, .. } => {
            for arg in args {
                match arg {
                    slime_mir::ExternArgMode::Slice { elem, .. }
                    | slime_mir::ExternArgMode::ScalarRef { elem, .. } => {
                        remap_type_structs(elem, map);
                    }
                    slime_mir::ExternArgMode::Direct => {}
                }
            }
        }
        _ => {}
    }
}

fn remap_operand_func_ids(op: &mut Operand, remap: &impl Fn(&mut FuncId)) {
    if let Operand::FuncRef(fid) = op {
        remap(fid);
    }
}

fn remap_rvalue_func_ids(rv: &mut Rvalue, remap: &impl Fn(&mut FuncId)) {
    match rv {
        Rvalue::Use(op) | Rvalue::UnaryOp { operand: op, .. } | Rvalue::Cast { operand: op, .. } => {
            remap_operand_func_ids(op, remap);
        }
        Rvalue::BinaryOp { lhs, rhs, .. } => {
            remap_operand_func_ids(lhs, remap);
            remap_operand_func_ids(rhs, remap);
        }
        Rvalue::Aggregate { operands, .. } => {
            for op in operands {
                remap_operand_func_ids(op, remap);
            }
        }
        Rvalue::TableInsert { value, .. } => remap_operand_func_ids(value, remap),
        _ => {}
    }
}

fn remap_func_ids_in_module(module: &mut Module, map: &HashMap<FuncId, FuncId>) {
    let remap = |fid: &mut FuncId| {
        if let Some(&target) = map.get(fid) {
            *fid = target;
        }
    };
    for ep in &mut module.entry_points {
        remap(ep);
    }
    for df in module.user_drops.struct_drops.values_mut() {
        remap(df);
    }
    for df in module.user_drops.enum_drops.values_mut() {
        remap(df);
    }
    if !module.user_drops.stmt_trap_cleanup.is_empty() {
        let old = std::mem::take(&mut module.user_drops.stmt_trap_cleanup);
        for ((mut owner, bb, si), mut entries) in old {
            remap(&mut owner);
            for (_, df) in &mut entries {
                remap(df);
            }
            module
                .user_drops
                .stmt_trap_cleanup
                .insert((owner, bb, si), entries);
        }
    }
    for vt in &mut module.vtables {
        if let Some(df) = &mut vt.drop_fn {
            remap(df);
        }
        for m in &mut vt.methods {
            remap(m);
        }
    }
    for func in &mut module.functions {
        for cleanups in func.call_cleanup.values_mut() {
            for (_, fid) in cleanups {
                remap(fid);
            }
        }
        for bb in &mut func.blocks {
            for stmt in &mut bb.stmts {
                if let Statement::Assign { rvalue, .. } = stmt {
                    remap_rvalue_func_ids(rvalue, &remap);
                }
            }
            match &mut bb.terminator {
                Terminator::Call { callee, args, .. } => {
                    remap_operand_func_ids(callee, &remap);
                    for a in args {
                        remap_operand_func_ids(a, &remap);
                    }
                }
                Terminator::Return { value, .. } => remap_operand_func_ids(value, &remap),
                Terminator::Branch { cond, .. } => remap_operand_func_ids(cond, &remap),
                Terminator::SwitchInt { discr, .. } => remap_operand_func_ids(discr, &remap),
                _ => {}
            }
        }
        if let Some(intr) = &mut func.intrinsic {
            match intr {
                MirIntrinsic::SharedDrop { drop_fn: Some(fid), .. }
                | MirIntrinsic::LockSet { drop_fn: Some(fid), .. }
                | MirIntrinsic::LockDrop { drop_fn: Some(fid), .. }
                | MirIntrinsic::OnceLockDrop { drop_fn: Some(fid), .. } => remap(fid),
                MirIntrinsic::OnceGet { init_fn, drop_fn, .. } => {
                    remap(init_fn);
                    if let Some(fid) = drop_fn {
                        remap(fid);
                    }
                }
                MirIntrinsic::LockWith { callback, .. } => remap(callback),
                MirIntrinsic::TaskScopeRun { tasks, on_cancel } => {
                    for fid in tasks {
                        remap(fid);
                    }
                    for fid in on_cancel {
                        remap(fid);
                    }
                }
                MirIntrinsic::TaskSpawn { task_fn, on_cancel, discard } => {
                    remap(task_fn);
                    if let Some(fid) = on_cancel {
                        remap(fid);
                    }
                    if let Some(fid) = discard {
                        remap(fid);
                    }
                }
                MirIntrinsic::ParForReduce { map_leaf, merge, .. } => {
                    remap(map_leaf);
                    remap(merge);
                }
                _ => {}
            }
        }
    }
}

/// Deduplicates generic monomorphizations with identical layout and behavior (skipping
/// `@specialize` copies) and returns the complete [`SizeLedger`].
pub fn share_generic_bodies(
    module: &mut Module,
    specialized_fids: &HashSet<FuncId>,
    enabled: bool,
) -> SizeLedger {
    share_generic_bodies_with_protected(module, specialized_fids, &HashSet::new(), enabled)
}

pub(crate) fn share_generic_bodies_for_hir(
    module: &mut Module,
    hir: &slime_hir::hir::HirModule,
    func_map: &HashMap<slime_hir::DefId, FuncId>,
    specialized_fids: &HashSet<FuncId>,
    enabled: bool,
) -> SizeLedger {
    let protected_fids: HashSet<FuncId> = hir
        .fns
        .iter()
        .filter(|(_, f)| f.attrs.is_cpu_gpu || f.attrs.gpu_stage.is_some())
        .filter_map(|(did, _)| func_map.get(did).copied())
        .collect();
    share_generic_bodies_with_protected(module, specialized_fids, &protected_fids, enabled)
}

fn share_generic_bodies_with_protected(
    module: &mut Module,
    specialized_fids: &HashSet<FuncId>,
    protected_fids: &HashSet<FuncId>,
    enabled: bool,
) -> SizeLedger {
    let mut ledger = SizeLedger {
        sharing_enabled: enabled,
        ..SizeLedger::default()
    };

    if enabled {
        canonicalize_plain_structs(module, protected_fids);
    }

    let entry_set: BTreeSet<FuncId> = module.entry_points.iter().copied().collect();
    let generic_fids: Vec<FuncId> = module
        .functions
        .iter()
        .filter(|f| f.gpu_stage.is_none() && is_generic_instance(module, f))
        .map(|f| f.id)
        .collect();

    let mut original_bytes: HashMap<FuncId, usize> = HashMap::new();
    let mut original_names: HashMap<FuncId, String> = HashMap::new();
    let mut original_templates: HashMap<FuncId, String> = HashMap::new();
    for &fid in &generic_fids {
        let f = &module.functions[fid.index()];
        original_bytes.insert(fid, estimate_fn_ir_bytes(f));
        original_names.insert(fid, f.name.clone());
        original_templates.insert(fid, template_name(module, f));
    }

    let mut merge_map: HashMap<FuncId, FuncId> = HashMap::new();
    if enabled {
        loop {
            let mut by_fp: BTreeMap<(u64, u64), FuncId> = BTreeMap::new();
            let mut changed = false;
            for &fid in &generic_fids {
                if merge_map.contains_key(&fid)
                    || specialized_fids.contains(&fid)
                    || entry_set.contains(&fid)
                {
                    continue;
                }
                let fp = fn_fingerprint(&module.functions[fid.index()], fid, &merge_map);
                if let Some(&canon) = by_fp.get(&fp) {
                    if canon != fid {
                        merge_map.insert(fid, canon);
                        changed = true;
                    }
                } else {
                    by_fp.insert(fp, fid);
                }
            }
            if !changed {
                break;
            }
            let keys: Vec<FuncId> = merge_map.keys().copied().collect();
            for k in keys {
                let mut cur = merge_map[&k];
                while let Some(&next) = merge_map.get(&cur) {
                    cur = next;
                }
                merge_map.insert(k, cur);
            }
        }
    }

    for &fid in &generic_fids {
        let bytes = original_bytes[&fid];
        let symbol = original_names[&fid].clone();
        let template = original_templates[&fid].clone();
        ledger.total_copies += 1;
        ledger.estimated_unshared_bytes += bytes;
        let (reason, canon_fid) = if specialized_fids.contains(&fid) {
            ledger.specialized_copies += 1;
            ledger.unique_bodies += 1;
            ledger.estimated_shared_bytes += bytes;
            (CopyReason::Specialize, fid)
        } else if !enabled {
            ledger.unique_bodies += 1;
            ledger.estimated_shared_bytes += bytes;
            (CopyReason::Unshared, fid)
        } else if let Some(&canon) = merge_map.get(&fid) {
            ledger.shared_copies += 1;
            (CopyReason::Shared, canon)
        } else {
            ledger.unique_bodies += 1;
            ledger.estimated_shared_bytes += bytes;
            (CopyReason::Primary, fid)
        };
        ledger.entries.push(SizeLedgerEntry {
            symbol,
            template,
            reason,
            canonical: original_names[&canon_fid].clone(),
            ir_bytes: bytes,
        });
    }

    if !merge_map.is_empty() {
        remap_func_ids_in_module(module, &merge_map);
        // Compact merged functions out of module.functions and remap all remaining FuncIds densely.
        let mut dense_map: HashMap<FuncId, FuncId> = HashMap::new();
        let mut kept: Vec<Function> = Vec::with_capacity(module.functions.len() - merge_map.len());
        let old_fns = std::mem::take(&mut module.functions);
        for mut func in old_fns {
            if merge_map.contains_key(&func.id) {
                continue;
            }
            let new_id = FuncId(kept.len() as u32);
            dense_map.insert(func.id, new_id);
            func.id = new_id;
            kept.push(func);
        }
        module.functions = kept;
        let old_unpacked = std::mem::take(&mut module.unpacked_linear_temps);
        for (fid, locals) in old_unpacked {
            if let Some(&new_fid) = dense_map.get(&fid) {
                module.unpacked_linear_temps.insert(new_fid, locals);
            }
        }
        remap_func_ids_in_module(module, &dense_map);
    }

    ledger
}
