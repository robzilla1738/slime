//! Static data-race checker for `@gpu(compute)` kernels (`E_GPU_DATA_RACE`).
//!
//! Applies strict CPU-task exclusivity principles to GPU shared (`@workgroup_var`)
//! and writable storage (`@storage(read_write)`) memory:
//! - Cross-lane `@workgroup_var` RAW, WAR, or WAW hazards without an intervening
//!   `WorkGroup`/`All` barrier fail with `E_GPU_DATA_RACE` (including across loop
//!   back-edges when a trailing barrier is omitted).
//! - Non-atomic `@storage(read_write)` writes must be provably disjoint across
//!   invocations (injective global-id indexing, uniform row-major 2D indexing,
//!   bitonic swap guards, `if li == 0` for `workgroup_id` writes, or
//!   `if gid == 0` for scalar writes). Data-dependent scatters and colliding
//!   writes fail with `E_GPU_DATA_RACE`.
//! - Mixing atomic and non-atomic accesses on the same global fails with
//!   `E_GPU_DATA_RACE`.

use std::collections::{HashMap, HashSet};

use crate::error::{GpuError, GpuErrorKind};
use crate::ir::{
    GpuAddressSpace, GpuBarrier, GpuBinaryOp, GpuBuiltin, GpuExpr, GpuFunction, GpuGlobalId,
    GpuIoBinding, GpuLiteral, GpuModule, GpuPlaceProj, GpuPlaceRoot, GpuSpan, GpuStage, GpuStmt,
};

#[derive(Clone, Debug, PartialEq, Eq)]
enum Prov {
    Const(i64),
    Uniform,
    /// Identifiable uniform local variable (e.g. loop stride) for range disjointness proofs.
    UniformSym(u32),
    /// Linear function `mul * local_id[axis] + add` (axis 3 = flat `local_invocation_index`).
    LocalAffine { axis: u8, mul: i64, add: i64 },
    /// `local_id[axis] + sym_local` (provably `>= sym_local`).
    LocalPlusSym { axis: u8, sym_local: u32 },
    /// `local_id[row_axis] * mul + local_id[col_axis]` (injective within a workgroup).
    LocalRowMajor { row_axis: u8, col_axis: u8 },
    /// Linear function `mul * global_id[axis] + add`.
    GlobalAffine { axis: u8, mul: i64, add: i64 },
    /// `row_axis * uniform_or_const + col_axis` where axes are distinct global axes.
    GlobalRowMajor { row_axis: u8, col_axis: u8 },
    /// `local_id + workgroup_id * workgroup_dim` (globally injective!).
    GlobalFlat,
    /// `workgroup_id[axis]` (constant across lanes in a workgroup, distinct across workgroups).
    WorkgroupId(u8),
    /// XOR partner `base ^ mask` with uniform `mask` (for bitonic compare-exchange proofs).
    XorPartner { base_local: u32, mask_const: Option<u64>, mask_local: Option<u32> },
    /// `global_id[axis] ^ mask` or `local_id[axis] ^ mask` for workgroup access proofs.
    IdXor { is_global: bool, axis: u8, mask: i64 },
    /// Loaded from memory or derived from non-injective/data-dependent expression.
    Other,
}

impl Prov {
    fn is_workgroup_self(&self) -> bool {
        matches!(self, Self::LocalAffine { mul: 1, add: 0, .. })
    }

    fn wg_key(&self) -> WgKey {
        match self {
            Self::Const(v) => WgKey::Const(*v),
            Self::LocalAffine { axis, mul, add } => WgKey::LocalAffine(*axis, *mul, *add),
            Self::LocalPlusSym { axis, sym_local } => WgKey::LocalPlusSym(*axis, *sym_local),
            Self::LocalRowMajor { row_axis, col_axis } => WgKey::LocalRowMajor(*row_axis, *col_axis),
            Self::GlobalAffine { axis, mul, add } => WgKey::LocalAffine(*axis, *mul, *add),
            Self::IdXor { axis, mask, .. } => WgKey::LocalXor(*axis, *mask),
            _ => WgKey::Any,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum WgKey {
    Const(i64),
    LocalAffine(u8, i64, i64),
    LocalPlusSym(u8, u32),
    LocalRowMajor(u8, u8),
    LocalXor(u8, i64),
    Any,
}

impl WgKey {
    fn same_lane_only(self, other: Self) -> bool {
        match (self, other) {
            (Self::LocalAffine(a1, m1, o1), Self::LocalAffine(a2, m2, o2)) => {
                a1 == a2 && m1 == m2 && o1 == o2 && m1 != 0
            }
            (Self::LocalXor(a1, m1), Self::LocalXor(a2, m2)) => a1 == a2 && m1 == m2,
            (Self::LocalRowMajor(r1, c1), Self::LocalRowMajor(r2, c2)) => r1 == r2 && c1 == c2,
            (Self::Const(c1), Self::Const(c2)) => c1 == c2,
            _ => false,
        }
    }

    /// True when `self` and `other` cannot alias under `guard` (e.g. `li < sym` vs `li + sym >= sym`).
    fn disjoint_under(self, other: Self, guard: Option<(u8, u32)>) -> bool {
        let Some((ga, gs)) = guard else {
            return false;
        };
        matches!(
            (self, other),
            (Self::LocalAffine(a1, 1, 0), Self::LocalPlusSym(a2, s))
                | (Self::LocalPlusSym(a2, s), Self::LocalAffine(a1, 1, 0))
                if a1 == ga && a2 == ga && s == gs
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct GuardState {
    single_lane_x: bool,
    single_lane_y: bool,
    single_lane_z: bool,
    single_lane_flat: bool,
    single_wg_x: bool,
    single_wg_y: bool,
    single_wg_z: bool,
    /// Active `local_id[axis] < sym_local` bound (e.g. `li < stride` in tree reduction).
    lt_uniform_sym: Option<(u8, u32)>,
    /// Pairs `(base_local, partner_local)` proved ordered (`partner > base` or `base < partner`).
    ordered_xor_pairs: HashSet<(u32, u32)>,
    wg_dims: [u32; 3],
}

impl GuardState {
    fn new(wg_dims: [u32; 3]) -> Self {
        Self {
            single_lane_x: wg_dims[0] == 1,
            single_lane_y: wg_dims[1] == 1,
            single_lane_z: wg_dims[2] == 1,
            single_lane_flat: wg_dims[0] == 1 && wg_dims[1] == 1 && wg_dims[2] == 1,
            single_wg_x: false,
            single_wg_y: false,
            single_wg_z: false,
            lt_uniform_sym: None,
            ordered_xor_pairs: HashSet::new(),
            wg_dims,
        }
    }

    fn single_lane_in_wg(&self) -> bool {
        self.single_lane_flat || (self.single_lane_x && self.single_lane_y && self.single_lane_z)
    }

    fn single_lane_global(&self) -> bool {
        self.single_lane_in_wg() && self.single_wg_x && self.single_wg_y && self.single_wg_z
    }
}

#[derive(Clone, Debug, Default)]
struct EpochState {
    wg_reads: HashMap<GpuGlobalId, Vec<(WgKey, bool)>>,
    wg_writes: HashMap<GpuGlobalId, Vec<(WgKey, bool)>>,
    storage_writes: HashMap<GpuGlobalId, Vec<(Prov, bool)>>,
    storage_reads: HashMap<GpuGlobalId, Vec<Prov>>,
    atomic_globals: HashSet<GpuGlobalId>,
    nonatomic_globals: HashSet<GpuGlobalId>,
}

impl EpochState {
    fn merge_from(&mut self, other: &Self) {
        for (&gid, list) in &other.wg_reads {
            let entry = self.wg_reads.entry(gid).or_default();
            for item in list {
                if !entry.contains(item) {
                    entry.push(*item);
                }
            }
        }
        for (&gid, list) in &other.wg_writes {
            let entry = self.wg_writes.entry(gid).or_default();
            for item in list {
                if !entry.contains(item) {
                    entry.push(*item);
                }
            }
        }
        for (&gid, list) in &other.storage_writes {
            let entry = self.storage_writes.entry(gid).or_default();
            for item in list {
                if !entry.contains(item) {
                    entry.push(item.clone());
                }
            }
        }
        for (&gid, list) in &other.storage_reads {
            let entry = self.storage_reads.entry(gid).or_default();
            for item in list {
                if !entry.contains(item) {
                    entry.push(item.clone());
                }
            }
        }
        self.atomic_globals.extend(&other.atomic_globals);
        self.nonatomic_globals.extend(&other.nonatomic_globals);
    }

    fn clear_workgroup(&mut self) {
        self.wg_reads.clear();
        self.wg_writes.clear();
    }

    fn clear_storage(&mut self) {
        self.storage_reads.clear();
        self.storage_writes.clear();
    }
}

/// Statically verify all `@gpu(compute)` entry points are free of workgroup and
/// non-atomic storage data races.
///
/// Returns [`GpuErrorKind::DataRace`] (`E_GPU_DATA_RACE`) on any unproved race.
pub fn validate_compute_races(module: &GpuModule) -> Result<(), GpuError> {
    for (idx, func) in module.functions.iter().enumerate() {
        if func.stage != Some(GpuStage::Compute) {
            continue;
        }
        let wg_dims = func.workgroup_size.unwrap_or([1, 1, 1]);
        let mut checker = RaceChecker {
            module,
            func,
            locals: HashMap::new(),
            span: module.func_span(crate::ir::GpuFuncId(idx as u32)),
        };
        let mut epoch = EpochState::default();
        let guard = GuardState::new(wg_dims);
        checker.check_stmts(&func.body, &mut epoch, &guard)?;
    }
    Ok(())
}

struct RaceChecker<'a> {
    module: &'a GpuModule,
    func: &'a GpuFunction,
    locals: HashMap<u32, Prov>,
    span: Option<GpuSpan>,
}

impl<'a> RaceChecker<'a> {
    fn race_err(&self, msg: impl Into<String>) -> GpuError {
        GpuError::with_context(GpuErrorKind::DataRace, &self.func.name, msg).with_span(self.span)
    }

    fn global_name(&self, gid: GpuGlobalId) -> &str {
        self.module
            .globals
            .get(gid.0 as usize)
            .map_or("?", |g| g.name.as_str())
    }

    fn is_workgroup(&self, gid: GpuGlobalId) -> bool {
        self.module
            .globals
            .get(gid.0 as usize)
            .is_some_and(|g| g.space == GpuAddressSpace::WorkGroup)
    }

    fn is_rw_storage(&self, gid: GpuGlobalId) -> bool {
        self.module
            .globals
            .get(gid.0 as usize)
            .is_some_and(|g| g.space == GpuAddressSpace::StorageReadWrite)
    }

    fn mark_access_mode(&self, gid: GpuGlobalId, atomic: bool, epoch: &mut EpochState) -> Result<(), GpuError> {
        if atomic {
            if epoch.nonatomic_globals.contains(&gid) {
                return Err(self.race_err(format!(
                    "global `{}` mixes atomic and non-atomic accesses in the same compute kernel",
                    self.global_name(gid)
                )));
            }
            epoch.atomic_globals.insert(gid);
        } else {
            if epoch.atomic_globals.contains(&gid) {
                return Err(self.race_err(format!(
                    "global `{}` mixes non-atomic and atomic accesses in the same compute kernel",
                    self.global_name(gid)
                )));
            }
            epoch.nonatomic_globals.insert(gid);
        }
        Ok(())
    }

    fn check_stmts(
        &mut self,
        stmts: &[GpuStmt],
        epoch: &mut EpochState,
        guard: &GuardState,
    ) -> Result<(), GpuError> {
        for stmt in stmts {
            match stmt {
                GpuStmt::Let { id, init, .. } => {
                    let prov = self.eval_expr(init, epoch, guard)?;
                    self.locals.insert(*id, prov);
                }
                GpuStmt::Assign { target, value } => {
                    let val_prov = self.eval_expr(value, epoch, guard)?;
                    let mut idx_prov = None;
                    for proj in &target.projections {
                        if let GpuPlaceProj::Index(idx) = proj {
                            let p = self.eval_expr(idx, epoch, guard)?;
                            if idx_prov.is_none() {
                                idx_prov = Some(p);
                            }
                        }
                    }
                    match target.root {
                        GpuPlaceRoot::Local(id) => {
                            if target.projections.is_empty() {
                                self.locals.insert(id, val_prov);
                            } else {
                                self.locals.insert(id, Prov::Other);
                            }
                        }
                        GpuPlaceRoot::Global(gid) => {
                            let idx = idx_prov.unwrap_or(Prov::Const(0));
                            self.record_global_write(gid, idx, epoch, guard)?;
                        }
                        GpuPlaceRoot::Param(_) => {}
                    }
                }
                GpuStmt::If { cond, then_body, else_body } => {
                    self.eval_expr(cond, epoch, guard)?;
                    let then_guard = self.refine_guard(cond, true, guard);
                    let else_guard = self.refine_guard(cond, false, guard);
                    let saved_locals = self.locals.clone();
                    let mut then_epoch = epoch.clone();
                    let mut else_epoch = epoch.clone();
                    self.check_stmts(then_body, &mut then_epoch, &then_guard)?;
                    let then_locals = std::mem::replace(&mut self.locals, saved_locals);
                    self.check_stmts(else_body, &mut else_epoch, &else_guard)?;
                    for (k, v) in then_locals {
                        if self.locals.get(&k) != Some(&v) {
                            self.locals.insert(k, Prov::Other);
                        }
                    }
                    let mut merged = then_epoch;
                    merged.merge_from(&else_epoch);
                    *epoch = merged;
                }
                GpuStmt::Loop { body, continuing } => {
                    let saved_locals = self.locals.clone();
                    // Check two unrolled iterations to catch missing trailing barriers.
                    self.check_stmts(body, epoch, guard)?;
                    self.check_stmts(continuing, epoch, guard)?;
                    let mut iter_epoch = epoch.clone();
                    self.check_stmts(body, &mut iter_epoch, guard)?;
                    self.check_stmts(continuing, &mut iter_epoch, guard)?;
                    epoch.merge_from(&iter_epoch);
                    for (k, v) in saved_locals {
                        if self.locals.get(&k) != Some(&v) {
                            self.locals.insert(k, Prov::Other);
                        }
                    }
                }
                GpuStmt::For { init, cond, step, body } => {
                    if let Some(i) = init {
                        self.check_stmts(std::slice::from_ref(i.as_ref()), epoch, guard)?;
                    }
                    let saved_locals = self.locals.clone();
                    let mut body_prov = self.locals.clone();
                    if let Some(GpuStmt::Let { id, .. }) = init.as_deref() {
                        body_prov.insert(*id, Prov::UniformSym(*id));
                    }
                    self.locals = body_prov;
                    self.eval_expr(cond, epoch, guard)?;
                    self.check_stmts(body, epoch, guard)?;
                    if let Some(s) = step {
                        self.check_stmts(std::slice::from_ref(s.as_ref()), epoch, guard)?;
                    }
                    // Second pass catches cross-iteration workgroup hazards without trailing barrier.
                    let mut iter_epoch = epoch.clone();
                    self.eval_expr(cond, &mut iter_epoch, guard)?;
                    self.check_stmts(body, &mut iter_epoch, guard)?;
                    if let Some(s) = step {
                        self.check_stmts(std::slice::from_ref(s.as_ref()), &mut iter_epoch, guard)?;
                    }
                    epoch.merge_from(&iter_epoch);
                    for (k, v) in saved_locals {
                        if self.locals.get(&k) != Some(&v) {
                            self.locals.insert(k, Prov::Other);
                        }
                    }
                }
                GpuStmt::Barrier { barrier, .. } | GpuStmt::Expr(GpuExpr::Barrier(barrier)) => {
                    match barrier {
                        GpuBarrier::WorkGroup => epoch.clear_workgroup(),
                        GpuBarrier::Storage => epoch.clear_storage(),
                        GpuBarrier::All => {
                            epoch.clear_workgroup();
                            epoch.clear_storage();
                        }
                        GpuBarrier::Subgroup => {}
                    }
                }
                GpuStmt::Atomic { target, value, compare, result_local, .. } => {
                    for proj in &target.projections {
                        if let GpuPlaceProj::Index(idx) = proj {
                            self.eval_expr(idx, epoch, guard)?;
                        }
                    }
                    self.eval_expr(value, epoch, guard)?;
                    if let Some(c) = compare {
                        self.eval_expr(c, epoch, guard)?;
                    }
                    if let GpuPlaceRoot::Global(gid) = target.root {
                        self.mark_access_mode(gid, true, epoch)?;
                    }
                    if let Some(id) = result_local {
                        self.locals.insert(*id, Prov::Other);
                    }
                }
                GpuStmt::TextureStore { texture, coord, value } => {
                    self.eval_expr(texture, epoch, guard)?;
                    self.eval_expr(coord, epoch, guard)?;
                    self.eval_expr(value, epoch, guard)?;
                }
                GpuStmt::SubgroupBallot { predicate, result_local } => {
                    if let Some(p) = predicate {
                        self.eval_expr(p, epoch, guard)?;
                    }
                    self.locals.insert(*result_local, Prov::Other);
                }
                GpuStmt::SubgroupCollective { value, result_local, .. } => {
                    self.eval_expr(value, epoch, guard)?;
                    self.locals.insert(*result_local, Prov::Other);
                }
                GpuStmt::SubgroupShuffle { value, lane_or_mask, result_local, .. } => {
                    self.eval_expr(value, epoch, guard)?;
                    if let Some(l) = lane_or_mask {
                        self.eval_expr(l, epoch, guard)?;
                    }
                    self.locals.insert(*result_local, Prov::Other);
                }
                GpuStmt::MatrixUnitMulAdd { dst, a, b, c, .. } => {
                    for p in [&a.projections, &b.projections, &c.projections, &dst.projections] {
                        for proj in p {
                            if let GpuPlaceProj::Index(idx) = proj {
                                self.eval_expr(idx, epoch, guard)?;
                            }
                        }
                    }
                }
                GpuStmt::Return(Some(e)) | GpuStmt::Expr(e) => {
                    self.eval_expr(e, epoch, guard)?;
                }
                GpuStmt::Return(None) | GpuStmt::Break | GpuStmt::Continue | GpuStmt::Discard => {}
            }
        }
        Ok(())
    }

    fn record_global_read(
        &self,
        gid: GpuGlobalId,
        idx: Prov,
        epoch: &mut EpochState,
        guard: &GuardState,
    ) -> Result<(), GpuError> {
        if self.is_workgroup(gid) {
            self.mark_access_mode(gid, false, epoch)?;
            let rk = idx.wg_key();
            if let Some(writes) = epoch.wg_writes.get(&gid) {
                for &(wk, w_single) in writes {
                    if guard.single_lane_in_wg() && w_single {
                        continue;
                    }
                    if !rk.same_lane_only(wk) && !rk.disjoint_under(wk, guard.lt_uniform_sym) {
                        return Err(self.race_err(format!(
                            "workgroup read-after-write data race on `{}` without intervening workgroup barrier",
                            self.global_name(gid)
                        )));
                    }
                }
            }
            epoch
                .wg_reads
                .entry(gid)
                .or_default()
                .push((rk, guard.single_lane_in_wg()));
        } else if self.is_rw_storage(gid) {
            self.mark_access_mode(gid, false, epoch)?;
            if let Some(writes) = epoch.storage_writes.get(&gid) {
                for (wp, w_single) in writes {
                    if !storage_same_thread_access(&idx, wp, *w_single, guard, &self.locals) {
                        return Err(self.race_err(format!(
                            "storage read-after-write data race on `{}` without synchronization",
                            self.global_name(gid)
                        )));
                    }
                }
            }
            epoch.storage_reads.entry(gid).or_default().push(idx);
        }
        Ok(())
    }

    fn record_global_write(
        &self,
        gid: GpuGlobalId,
        idx: Prov,
        epoch: &mut EpochState,
        guard: &GuardState,
    ) -> Result<(), GpuError> {
        if self.is_workgroup(gid) {
            self.mark_access_mode(gid, false, epoch)?;
            let wk = idx.wg_key();
            let single = guard.single_lane_in_wg();
            // Reject colliding writes from multiple lanes to the same shared slot.
            match wk {
                WgKey::Const(_) | WgKey::Any if !single => {
                    return Err(self.race_err(format!(
                        "workgroup write-write data race on `{}`: multiple lanes may write the same slot without a lane guard",
                        self.global_name(gid)
                    )));
                }
                _ => {}
            }
            if let Some(reads) = epoch.wg_reads.get(&gid) {
                for &(rk, r_single) in reads {
                    if single && r_single {
                        continue;
                    }
                    if !wk.same_lane_only(rk) && !wk.disjoint_under(rk, guard.lt_uniform_sym) {
                        return Err(self.race_err(format!(
                            "workgroup write-after-read data race on `{}` without intervening workgroup barrier",
                            self.global_name(gid)
                        )));
                    }
                }
            }
            if let Some(writes) = epoch.wg_writes.get(&gid) {
                for &(pwk, pw_single) in writes {
                    if single && pw_single {
                        continue;
                    }
                    if !wk.same_lane_only(pwk) {
                        return Err(self.race_err(format!(
                            "workgroup write-after-write data race on `{}` without intervening workgroup barrier",
                            self.global_name(gid)
                        )));
                    }
                }
            }
            epoch.wg_writes.entry(gid).or_default().push((wk, single));
        } else if self.is_rw_storage(gid) {
            self.mark_access_mode(gid, false, epoch)?;
            let safe_unique = match &idx {
                Prov::Const(_) => guard.single_lane_global() || guard.single_lane_in_wg() && guard.wg_dims[0] == 1,
                Prov::Uniform | Prov::UniformSym(_) => guard.single_lane_global(),
                Prov::WorkgroupId(_) => guard.single_lane_in_wg(),
                Prov::LocalAffine { mul, .. } => *mul != 0 && guard.single_wg_x && guard.single_wg_y && guard.single_wg_z,
                Prov::LocalRowMajor { .. } => guard.single_wg_x && guard.single_wg_y && guard.single_wg_z,
                Prov::LocalPlusSym { .. } => guard.single_wg_x && guard.single_wg_y && guard.single_wg_z,
                Prov::XorPartner { base_local, mask_const, mask_local } => guard
                .ordered_xor_pairs
                .iter()
                .any(|&(a, p)| a == *base_local && xor_partner_matches_guard(self.locals.get(&p), *base_local, *mask_const, *mask_local)),
                Prov::GlobalAffine { .. } | Prov::GlobalRowMajor { .. } | Prov::GlobalFlat => true,
                Prov::IdXor { is_global: true, .. } => false,
                Prov::IdXor { is_global: false, .. } | Prov::Other => false,
            };
            if !safe_unique {
                return Err(self.race_err(format!(
                    "non-atomic write to storage buffer `{}` lacks a proof of disjoint invocation indexing",
                    self.global_name(gid)
                )));
            }
            if let Some(reads) = epoch.storage_reads.get(&gid) {
                for rp in reads {
                    if !storage_same_thread_access(rp, &idx, guard.single_lane_in_wg(), guard, &self.locals) {
                        return Err(self.race_err(format!(
                            "storage write-after-read data race on `{}` without synchronization",
                            self.global_name(gid)
                        )));
                    }
                }
            }
            epoch
                .storage_writes
                .entry(gid)
                .or_default()
                .push((idx, guard.single_lane_in_wg()));
        }
        Ok(())
    }

    fn refine_guard(&self, cond: &GpuExpr, branch_true: bool, base: &GuardState) -> GuardState {
        let mut g = base.clone();
        if !branch_true {
            return g;
        }
        match cond {
            GpuExpr::Binary { op: GpuBinaryOp::And, lhs, rhs } => {
                g = self.refine_guard(lhs, true, &g);
                g = self.refine_guard(rhs, true, &g);
            }
            GpuExpr::Binary { op: GpuBinaryOp::Eq, lhs, rhs } => {
                let lp = self.peek_prov(lhs);
                let rp = self.peek_prov(rhs);
                for (a, b) in [(&lp, &rp), (&rp, &lp)] {
                    if matches!(b, Prov::Const(0)) || matches!(b, Prov::Const(_)) {
                        match a {
                            Prov::LocalAffine { axis: 0, mul: 1, add: 0 } => g.single_lane_x = true,
                            Prov::LocalAffine { axis: 1, mul: 1, add: 0 } => g.single_lane_y = true,
                            Prov::LocalAffine { axis: 2, mul: 1, add: 0 } => g.single_lane_z = true,
                            Prov::LocalAffine { axis: 3, mul: 1, add: 0 } => g.single_lane_flat = true,
                            Prov::GlobalAffine { axis: 0, mul: 1, add: 0 } => {
                                g.single_lane_x = true;
                                g.single_wg_x = true;
                            }
                            Prov::GlobalAffine { axis: 1, mul: 1, add: 0 } => {
                                g.single_lane_y = true;
                                g.single_wg_y = true;
                            }
                            Prov::GlobalAffine { axis: 2, mul: 1, add: 0 } => {
                                g.single_lane_z = true;
                                g.single_wg_z = true;
                            }
                            Prov::WorkgroupId(0) => g.single_wg_x = true,
                            Prov::WorkgroupId(1) => g.single_wg_y = true,
                            Prov::WorkgroupId(2) => g.single_wg_z = true,
                            _ => {}
                        }
                    }
                }
            }
            GpuExpr::Binary { op: GpuBinaryOp::Gt, lhs, rhs } => {
                if let (GpuExpr::Local(p), GpuExpr::Local(b)) = (lhs.as_ref(), rhs.as_ref()) {
                    if matches!(self.locals.get(p), Some(Prov::XorPartner { base_local, .. }) if base_local == b) {
                        g.ordered_xor_pairs.insert((*b, *p));
                    }
                }
            }
            GpuExpr::Binary { op: GpuBinaryOp::Lt, lhs, rhs } => {
                if let (GpuExpr::Local(b), GpuExpr::Local(p)) = (lhs.as_ref(), rhs.as_ref()) {
                    if matches!(self.locals.get(p), Some(Prov::XorPartner { base_local, .. }) if base_local == b) {
                        g.ordered_xor_pairs.insert((*b, *p));
                    }
                    if let (
                        Some(Prov::LocalAffine { axis, mul: 1, add: 0 }),
                        Some(Prov::UniformSym(sym)),
                    ) = (self.locals.get(b), self.locals.get(p))
                    {
                        g.lt_uniform_sym = Some((*axis, *sym));
                    }
                }
            }
            _ => {}
        }
        g
    }

    fn peek_prov(&self, expr: &GpuExpr) -> Prov {
        match expr {
            GpuExpr::Located { expr, .. } => self.peek_prov(expr),
            GpuExpr::Literal(GpuLiteral::U32(v)) => Prov::Const(i64::from(*v)),
            GpuExpr::Literal(GpuLiteral::I32(v)) => Prov::Const(i64::from(*v)),
            GpuExpr::Local(id) => self.locals.get(id).cloned().unwrap_or(Prov::Other),
            GpuExpr::Swizzle { base, components } if components.len() == 1 => {
                let axis = components[0];
                if let GpuExpr::Param(pidx) = base.as_ref() {
                    if let Some(p) = self.func.params.get(*pidx as usize) {
                        return match p.binding {
                            Some(GpuIoBinding::Builtin(GpuBuiltin::LocalInvocationId)) => {
                                Prov::LocalAffine { axis, mul: 1, add: 0 }
                            }
                            Some(GpuIoBinding::Builtin(GpuBuiltin::GlobalInvocationId)) => {
                                Prov::GlobalAffine { axis, mul: 1, add: 0 }
                            }
                            Some(GpuIoBinding::Builtin(GpuBuiltin::WorkgroupId)) => {
                                Prov::WorkgroupId(axis)
                            }
                            Some(GpuIoBinding::Builtin(GpuBuiltin::NumWorkgroups)) => Prov::Uniform,
                            _ => Prov::Other,
                        };
                    }
                }
                Prov::Other
            }
            GpuExpr::Param(pidx) => match self.func.params.get(*pidx as usize).and_then(|p| p.binding) {
                Some(GpuIoBinding::Builtin(GpuBuiltin::LocalInvocationIndex)) => {
                    Prov::LocalAffine { axis: 3, mul: 1, add: 0 }
                }
                _ => Prov::Other,
            },
            _ => Prov::Other,
        }
    }

    fn eval_expr(
        &mut self,
        expr: &GpuExpr,
        epoch: &mut EpochState,
        guard: &GuardState,
    ) -> Result<Prov, GpuError> {
        match expr {
            GpuExpr::Located { expr, .. } => self.eval_expr(expr, epoch, guard),
            GpuExpr::Literal(GpuLiteral::U32(v)) => Ok(Prov::Const(i64::from(*v))),
            GpuExpr::Literal(GpuLiteral::I32(v)) => Ok(Prov::Const(i64::from(*v))),
            GpuExpr::Literal(_) => Ok(Prov::Uniform),
            GpuExpr::Const(cid) => match self.module.constants.get(cid.0 as usize).map(|c| c.value) {
                Some(GpuLiteral::U32(v)) => Ok(Prov::Const(i64::from(v))),
                Some(GpuLiteral::I32(v)) => Ok(Prov::Const(i64::from(v))),
                _ => Ok(Prov::Uniform),
            },
            GpuExpr::Local(id) => Ok(self.locals.get(id).cloned().unwrap_or(Prov::Other)),
            GpuExpr::Param(pidx) => Ok(match self.func.params.get(*pidx as usize).and_then(|p| p.binding) {
                Some(GpuIoBinding::Builtin(GpuBuiltin::LocalInvocationIndex)) => {
                    Prov::LocalAffine { axis: 3, mul: 1, add: 0 }
                }
                Some(GpuIoBinding::Builtin(GpuBuiltin::SubgroupSize | GpuBuiltin::NumSubgroups)) => {
                    Prov::Uniform
                }
                _ => Prov::Other,
            }),
            GpuExpr::Global(gid) => {
                let space = self.module.globals.get(gid.0 as usize).map(|g| g.space);
                Ok(if space == Some(GpuAddressSpace::Uniform) {
                    Prov::Uniform
                } else {
                    Prov::Other
                })
            }
            GpuExpr::Field { base, .. } => {
                let bp = self.eval_expr(base, epoch, guard)?;
                Ok(if bp == Prov::Uniform { Prov::Uniform } else { Prov::Other })
            }
            GpuExpr::Swizzle { base, components } => {
                if components.len() == 1 {
                    let axis = components[0];
                    if let GpuExpr::Param(pidx) = base.as_ref() {
                        if let Some(binding) = self.func.params.get(*pidx as usize).and_then(|p| p.binding) {
                            return Ok(match binding {
                                GpuIoBinding::Builtin(GpuBuiltin::LocalInvocationId) => {
                                    Prov::LocalAffine { axis, mul: 1, add: 0 }
                                }
                                GpuIoBinding::Builtin(GpuBuiltin::GlobalInvocationId) => {
                                    Prov::GlobalAffine { axis, mul: 1, add: 0 }
                                }
                                GpuIoBinding::Builtin(GpuBuiltin::WorkgroupId) => {
                                    Prov::WorkgroupId(axis)
                                }
                                GpuIoBinding::Builtin(GpuBuiltin::NumWorkgroups) => Prov::Uniform,
                                _ => Prov::Other,
                            });
                        }
                    }
                }
                self.eval_expr(base, epoch, guard)?;
                Ok(Prov::Other)
            }
            GpuExpr::Index { base, index } => {
                let idx_prov = self.eval_expr(index, epoch, guard)?;
                if let GpuExpr::Global(gid) = base.as_ref() {
                    self.record_global_read(*gid, idx_prov, epoch, guard)?;
                    return Ok(Prov::Other);
                }
                self.eval_expr(base, epoch, guard)?;
                Ok(Prov::Other)
            }
            GpuExpr::Binary { op, lhs, rhs } => {
                let lp = self.eval_expr(lhs, epoch, guard)?;
                let rp = self.eval_expr(rhs, epoch, guard)?;
                Ok(combine_binary(*op, lhs, rhs, lp, rp))
            }
            GpuExpr::Unary { expr, .. }
            | GpuExpr::Cast { expr, .. }
            | GpuExpr::Bitcast { expr, .. } => self.eval_expr(expr, epoch, guard),
            GpuExpr::VectorCompose { args, .. }
            | GpuExpr::ArrayCompose { args, .. }
            | GpuExpr::StructCompose { args, .. }
            | GpuExpr::Math { args, .. }
            | GpuExpr::Call { args, .. } => {
                for a in args {
                    self.eval_expr(a, epoch, guard)?;
                }
                Ok(Prov::Other)
            }
            GpuExpr::MatrixCompose { columns, .. } => {
                for c in columns {
                    self.eval_expr(c, epoch, guard)?;
                }
                Ok(Prov::Other)
            }
            GpuExpr::Sample { texture, sampler, args, .. } => {
                self.eval_expr(texture, epoch, guard)?;
                self.eval_expr(sampler, epoch, guard)?;
                for a in args {
                    self.eval_expr(a, epoch, guard)?;
                }
                Ok(Prov::Other)
            }
            GpuExpr::Load { texture, coord, level } => {
                self.eval_expr(texture, epoch, guard)?;
                self.eval_expr(coord, epoch, guard)?;
                self.eval_expr(level, epoch, guard)?;
                Ok(Prov::Other)
            }
            GpuExpr::Select { cond, then_val, else_val } => {
                self.eval_expr(cond, epoch, guard)?;
                self.eval_expr(then_val, epoch, guard)?;
                self.eval_expr(else_val, epoch, guard)?;
                Ok(Prov::Other)
            }
            GpuExpr::IfElse { cond, then_body, then_value, else_body, else_value, .. } => {
                self.eval_expr(cond, epoch, guard)?;
                let tg = self.refine_guard(cond, true, guard);
                let eg = self.refine_guard(cond, false, guard);
                let saved = self.locals.clone();
                let mut te = epoch.clone();
                let mut ee = epoch.clone();
                self.check_stmts(then_body, &mut te, &tg)?;
                self.eval_expr(then_value, &mut te, &tg)?;
                self.locals = saved;
                self.check_stmts(else_body, &mut ee, &eg)?;
                self.eval_expr(else_value, &mut ee, &eg)?;
                te.merge_from(&ee);
                *epoch = te;
                Ok(Prov::Other)
            }
            GpuExpr::Barrier(_) => Ok(Prov::Other),
        }
    }
}

fn combine_binary(op: GpuBinaryOp, lhs: &GpuExpr, rhs: &GpuExpr, lp: Prov, rp: Prov) -> Prov {
    match op {
        GpuBinaryOp::Add => match (lp, rp) {
            (Prov::Const(a), Prov::Const(b)) => a.checked_add(b).map_or(Prov::Other, Prov::Const),
            (Prov::LocalAffine { axis, mul, add }, Prov::Const(c))
            | (Prov::Const(c), Prov::LocalAffine { axis, mul, add }) => {
                add.checked_add(c).map_or(Prov::Other, |a| Prov::LocalAffine { axis, mul, add: a })
            }
            (Prov::GlobalAffine { axis, mul, add }, Prov::Const(c))
            | (Prov::Const(c), Prov::GlobalAffine { axis, mul, add }) => {
                add.checked_add(c).map_or(Prov::Other, |a| Prov::GlobalAffine { axis, mul, add: a })
            }
            (Prov::WorkgroupId(wa), Prov::LocalAffine { axis, mul: 1, add: 0 })
            | (Prov::LocalAffine { axis, mul: 1, add: 0 }, Prov::WorkgroupId(wa))
                if wa == axis =>
            {
                Prov::GlobalFlat
            }
            (Prov::LocalAffine { axis: a1, mul: m1, .. }, Prov::LocalAffine { axis: a2, mul: m2, .. })
                if a1 != a2 && m1 != 0 && m2 != 0 =>
            {
                Prov::LocalRowMajor { row_axis: a1, col_axis: a2 }
            }
            (Prov::GlobalAffine { axis: a1, mul: m1, .. }, Prov::GlobalAffine { axis: a2, mul: m2, .. })
                if a1 != a2 && m1 != 0 && m2 != 0 =>
            {
                Prov::GlobalRowMajor { row_axis: a1, col_axis: a2 }
            }
            (Prov::GlobalAffine { axis: a1, .. }, Prov::LocalAffine { axis: a2, .. })
            | (Prov::LocalAffine { axis: a2, .. }, Prov::GlobalAffine { axis: a1, .. })
                if a1 != a2 =>
            {
                Prov::GlobalRowMajor { row_axis: a1, col_axis: a2 }
            }
            (Prov::Uniform, Prov::GlobalAffine { axis, mul, add })
            | (Prov::GlobalAffine { axis, mul, add }, Prov::Uniform) => {
                Prov::GlobalAffine { axis, mul, add }
            }
            // Note: `row * n + col` yields `GlobalRowMajor` via the `Mul` arm below.
            (Prov::GlobalRowMajor { row_axis, col_axis }, Prov::Const(_))
            | (Prov::Const(_), Prov::GlobalRowMajor { row_axis, col_axis }) => {
                Prov::GlobalRowMajor { row_axis, col_axis }
            }
            (Prov::LocalAffine { axis, mul: 1, add: 0 }, Prov::UniformSym(sym_local))
            | (Prov::UniformSym(sym_local), Prov::LocalAffine { axis, mul: 1, add: 0 }) => {
                Prov::LocalPlusSym { axis, sym_local }
            }
            (Prov::LocalAffine { axis, mul, add }, Prov::Uniform)
            | (Prov::Uniform, Prov::LocalAffine { axis, mul, add })
            | (Prov::LocalAffine { axis, mul, add }, Prov::UniformSym(_))
            | (Prov::UniformSym(_), Prov::LocalAffine { axis, mul, add }) => {
                Prov::LocalAffine { axis, mul, add }
            }
            _ => Prov::Other,
        },
        GpuBinaryOp::Sub => match (lp, rp) {
            (Prov::Const(a), Prov::Const(b)) => a.checked_sub(b).map_or(Prov::Other, Prov::Const),
            (Prov::LocalAffine { axis, mul, add }, Prov::Const(c)) => {
                add.checked_sub(c).map_or(Prov::Other, |a| Prov::LocalAffine { axis, mul, add: a })
            }
            (Prov::GlobalAffine { axis, mul, add }, Prov::Const(c)) => {
                add.checked_sub(c).map_or(Prov::Other, |a| Prov::GlobalAffine { axis, mul, add: a })
            }
            _ => Prov::Other,
        },
        GpuBinaryOp::Mul => match (lp, rp) {
            (Prov::Const(a), Prov::Const(b)) => a.checked_mul(b).map_or(Prov::Other, Prov::Const),
            (Prov::LocalAffine { axis, mul, add }, Prov::Const(c))
            | (Prov::Const(c), Prov::LocalAffine { axis, mul, add })
                if c != 0 =>
            {
                mul.checked_mul(c).zip(add.checked_mul(c)).map_or(Prov::Other, |(m, a)| {
                    Prov::LocalAffine { axis, mul: m, add: a }
                })
            }
            (Prov::GlobalAffine { axis, mul, add }, Prov::Const(c))
            | (Prov::Const(c), Prov::GlobalAffine { axis, mul, add })
                if c != 0 =>
            {
                mul.checked_mul(c).zip(add.checked_mul(c)).map_or(Prov::Other, |(m, a)| {
                    Prov::GlobalAffine { axis, mul: m, add: a }
                })
            }
            (Prov::GlobalAffine { axis, mul, add }, Prov::Uniform)
            | (Prov::Uniform, Prov::GlobalAffine { axis, mul, add })
            | (Prov::GlobalAffine { axis, mul, add }, Prov::UniformSym(_))
            | (Prov::UniformSym(_), Prov::GlobalAffine { axis, mul, add }) => {
                Prov::GlobalAffine { axis, mul, add }
            }
            (Prov::WorkgroupId(axis), Prov::Const(_))
            | (Prov::Const(_), Prov::WorkgroupId(axis)) => Prov::WorkgroupId(axis),
            (Prov::WorkgroupId(axis), Prov::Uniform)
            | (Prov::Uniform, Prov::WorkgroupId(axis))
            | (Prov::WorkgroupId(axis), Prov::UniformSym(_))
            | (Prov::UniformSym(_), Prov::WorkgroupId(axis)) => Prov::WorkgroupId(axis),
            (Prov::Uniform, Prov::Uniform)
            | (Prov::UniformSym(_), Prov::UniformSym(_))
            | (Prov::Uniform, Prov::UniformSym(_))
            | (Prov::UniformSym(_), Prov::Uniform) => Prov::Uniform,
            _ => Prov::Other,
        },
        GpuBinaryOp::BitXor => match (lp, rp) {
            (Prov::Const(a), Prov::Const(b)) => Prov::Const(a ^ b),
            (Prov::LocalAffine { axis, mul: 1, add: 0 }, Prov::Const(m)) => {
                Prov::IdXor { is_global: false, axis, mask: m }
            }
            (Prov::GlobalAffine { axis, mul: 1, add: 0 }, Prov::Const(m)) => {
                if let GpuExpr::Local(base_local) = lhs {
                    return Prov::XorPartner {
                        base_local: *base_local,
                        mask_const: Some(m as u64),
                        mask_local: None,
                    };
                }
                Prov::IdXor { is_global: true, axis, mask: m }
            }
            (Prov::GlobalAffine { axis: 0, mul: 1, add: 0 }, Prov::Uniform | Prov::UniformSym(_))
            | (Prov::GlobalFlat, Prov::Uniform | Prov::UniformSym(_)) => {
                if let GpuExpr::Local(base_local) = lhs {
                    let mask_local = match rhs {
                        GpuExpr::Local(ml) => Some(*ml),
                        _ => None,
                    };
                    return Prov::XorPartner {
                        base_local: *base_local,
                        mask_const: None,
                        mask_local,
                    };
                }
                Prov::Other
            }
            _ => Prov::Other,
        },
        GpuBinaryOp::Shr | GpuBinaryOp::Shl | GpuBinaryOp::Div => match (lp, rp) {
            (Prov::UniformSym(id), Prov::Const(_))
            | (Prov::UniformSym(id), Prov::Uniform) => Prov::UniformSym(id),
            (Prov::Uniform, Prov::Const(_)) | (Prov::Uniform, Prov::Uniform) => Prov::Uniform,
            _ => Prov::Other,
        },
        _ => {
            if lp.is_workgroup_self() || rp.is_workgroup_self() {
                Prov::Other
            } else {
                Prov::Other
            }
        }
    }
}

fn xor_partner_matches_guard(
    guarded: Option<&Prov>,
    base_local: u32,
    mask_const: Option<u64>,
    mask_local: Option<u32>,
) -> bool {
    matches!(
        guarded,
        Some(Prov::XorPartner { base_local: gb, mask_const: gm, mask_local: gl })
            if *gb == base_local && *gm == mask_const && *gl == mask_local
    )
}

fn storage_same_thread_access(
    read: &Prov,
    write: &Prov,
    write_single: bool,
    guard: &GuardState,
    locals: &HashMap<u32, Prov>,
) -> bool {
    if write_single && guard.single_lane_in_wg() {
        return true;
    }
    let partner_ok = |base_local: u32, mask_const: Option<u64>, mask_local: Option<u32>| {
        guard.ordered_xor_pairs.iter().any(|&(a, p)| {
            a == base_local
                && xor_partner_matches_guard(locals.get(&p), base_local, mask_const, mask_local)
        })
    };
    match (read, write) {
        (Prov::GlobalAffine { axis: a1, mul: m1, add: o1 }, Prov::GlobalAffine { axis: a2, mul: m2, add: o2 }) => {
            a1 == a2
                && m1 == m2
                && *m1 != 0
                && (o1 == o2 || o1.rem_euclid(m1.abs()) != o2.rem_euclid(m2.abs()))
        }
        (Prov::GlobalFlat, Prov::GlobalFlat) => true,
        (Prov::GlobalRowMajor { row_axis: r1, col_axis: c1 }, Prov::GlobalRowMajor { row_axis: r2, col_axis: c2 }) => {
            r1 == r2 && c1 == c2
        }
        (Prov::Const(a), Prov::Const(b)) => a == b,
        (Prov::XorPartner { base_local, mask_const, mask_local }, Prov::GlobalAffine { axis: 0, mul: 1, add: 0 })
        | (Prov::GlobalAffine { axis: 0, mul: 1, add: 0 }, Prov::XorPartner { base_local, mask_const, mask_local })
        | (Prov::XorPartner { base_local, mask_const, mask_local }, Prov::GlobalFlat)
        | (Prov::GlobalFlat, Prov::XorPartner { base_local, mask_const, mask_local }) => {
            partner_ok(*base_local, *mask_const, *mask_local)
        }
        (
            Prov::XorPartner { base_local: b1, mask_const: m1, mask_local: l1 },
            Prov::XorPartner { base_local: b2, mask_const: m2, mask_local: l2 },
        ) => b1 == b2 && m1 == m2 && l1 == l2 && partner_ok(*b1, *m1, *l1),
        _ => false,
    }
}
