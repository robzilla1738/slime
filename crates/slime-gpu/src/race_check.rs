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

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::error::{GpuError, GpuErrorKind};
use crate::ir::{
    GpuAddressSpace, GpuBarrier, GpuBinaryOp, GpuBuiltin, GpuExpr, GpuFuncId, GpuFunction,
    GpuGlobalId, GpuIoBinding, GpuLiteral, GpuModule, GpuPlaceProj, GpuPlaceRoot, GpuSpan,
    GpuStage, GpuStmt,
};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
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
    /// `global_id[axis] * uniform_stride` (not injective alone; forms `GlobalRowMajor` when `+ col`).
    GlobalScaledByUniform(u8),
    /// `row_axis * uniform_or_const + col_axis` where axes are distinct global axes.
    GlobalRowMajor { row_axis: u8, col_axis: u8 },
    /// `workgroup_id[axis] * wg_dims[axis]` ready to add `local_id[axis]`.
    WorkgroupScaled(u8),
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ExactLane {
    Flat(i64),
    Xyz(i64, i64, i64),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct TexCoordKey {
    axes: Vec<Option<u8>>,
    consts: Vec<Option<i64>>,
    disjoint_global: bool,
}

impl TexCoordKey {
    fn same_thread_match(&self, other: &Self) -> bool {
        self.disjoint_global && other.disjoint_global && self.axes == other.axes && self.consts == other.consts
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct GuardState {
    lane_eq: [Option<i64>; 4],
    wg_eq: [Option<i64>; 3],
    /// Active `local_id[axis] < sym_local` bound (e.g. `li < stride` in tree reduction).
    lt_uniform_sym: Option<(u8, u32)>,
    /// Pairs `(base_local, partner_local)` proved ordered (`partner > base` or `base < partner`).
    ordered_xor_pairs: BTreeSet<(u32, u32)>,
    wg_dims: [u32; 3],
}

impl GuardState {
    fn new(wg_dims: [u32; 3]) -> Self {
        Self {
            lane_eq: [
                (wg_dims[0] == 1).then_some(0),
                (wg_dims[1] == 1).then_some(0),
                (wg_dims[2] == 1).then_some(0),
                (wg_dims[0] == 1 && wg_dims[1] == 1 && wg_dims[2] == 1).then_some(0),
            ],
            wg_eq: [None, None, None],
            lt_uniform_sym: None,
            ordered_xor_pairs: BTreeSet::new(),
            wg_dims,
        }
    }

    fn exact_lane(&self) -> Option<ExactLane> {
        if let Some(f) = self.lane_eq[3] {
            Some(ExactLane::Flat(f))
        } else if let (Some(x), Some(y), Some(z)) = (self.lane_eq[0], self.lane_eq[1], self.lane_eq[2]) {
            Some(ExactLane::Xyz(x, y, z))
        } else {
            None
        }
    }

    fn exact_wg(&self) -> Option<[i64; 3]> {
        Some([self.wg_eq[0]?, self.wg_eq[1]?, self.wg_eq[2]?])
    }

    fn single_lane_in_wg(&self) -> bool {
        self.exact_lane().is_some()
    }

    fn single_lane_global(&self) -> bool {
        self.exact_lane().is_some() && self.exact_wg().is_some()
    }

    fn same_guarded_lane(&self, other: Option<ExactLane>) -> bool {
        matches!((self.exact_lane(), other), (Some(a), Some(b)) if a == b)
    }

    fn same_guarded_global(&self, other_lane: Option<ExactLane>, other_wg: Option<[i64; 3]>) -> bool {
        self.same_guarded_lane(other_lane)
            && matches!((self.exact_wg(), other_wg), (Some(a), Some(b)) if a == b)
    }
}

type StorageAccessEntry = (Prov, Option<ExactLane>, Option<[i64; 3]>);
type TexWriteEntry = (TexCoordKey, Option<ExactLane>, Option<[i64; 3]>);

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
struct EpochState {
    wg_reads: BTreeMap<GpuGlobalId, Vec<(WgKey, Option<ExactLane>)>>,
    wg_writes: BTreeMap<GpuGlobalId, Vec<(WgKey, Option<ExactLane>)>>,
    storage_writes: BTreeMap<GpuGlobalId, Vec<StorageAccessEntry>>,
    storage_reads: BTreeMap<GpuGlobalId, Vec<StorageAccessEntry>>,
    tex_writes: BTreeMap<GpuGlobalId, Vec<TexWriteEntry>>,
    atomic_globals: BTreeSet<GpuGlobalId>,
    nonatomic_globals: BTreeSet<GpuGlobalId>,
}

/// Record `item` unless an identical access is already tracked: conflict checks are
/// pairwise per entry, so duplicates never change a verdict and only grow the epoch.
fn push_unique<T: PartialEq>(list: &mut Vec<T>, item: T) {
    if !list.contains(&item) {
        list.push(item);
    }
}

impl EpochState {
    fn merge_from(&mut self, other: &Self) {
        for (&gid, list) in &other.wg_reads {
            let entry = self.wg_reads.entry(gid).or_default();
            for item in list {
                push_unique(entry, *item);
            }
        }
        for (&gid, list) in &other.wg_writes {
            let entry = self.wg_writes.entry(gid).or_default();
            for item in list {
                push_unique(entry, *item);
            }
        }
        for (&gid, list) in &other.storage_writes {
            let entry = self.storage_writes.entry(gid).or_default();
            for item in list {
                push_unique(entry, item.clone());
            }
        }
        for (&gid, list) in &other.storage_reads {
            let entry = self.storage_reads.entry(gid).or_default();
            for item in list {
                push_unique(entry, item.clone());
            }
        }
        for (&gid, list) in &other.tex_writes {
            let entry = self.tex_writes.entry(gid).or_default();
            for item in list {
                push_unique(entry, item.clone());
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
        self.tex_writes.clear();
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
        let fid = GpuFuncId(idx as u32);
        let wg_dims = func.workgroup_size.unwrap_or([1, 1, 1]);
        let mut call_stack = BTreeSet::new();
        call_stack.insert(fid);
        let mut checker = RaceChecker {
            module,
            func,
            locals: BTreeMap::new(),
            param_provs: Vec::new(),
            call_stack,
            span: module.func_span(fid),
            memo: HashMap::new(),
        };
        let mut epoch = EpochState::default();
        let guard = GuardState::new(wg_dims);
        checker.walk_stmts(&func.body, &mut epoch, &guard)?;
    }
    Ok(())
}

struct RaceChecker<'a> {
    module: &'a GpuModule,
    func: &'a GpuFunction,
    locals: BTreeMap<u32, Prov>,
    param_provs: Vec<Prov>,
    call_stack: BTreeSet<GpuFuncId>,
    span: Option<GpuSpan>,
    memo: HashMap<MemoKey, MemoResult>,
}

/// Complete input state of one `check_stmts` walk. The walk is a pure function of it
/// (the statement slice identifies its function; `call_stack` decides recursion and
/// depth refusals), so a successful result can be replayed for an identical state.
/// Without this, every loop checks its body twice and every helper call re-walks the
/// callee, which is exponential in loop nesting times call depth.
#[derive(PartialEq, Eq, Hash)]
struct MemoKey {
    stmts: (usize, usize),
    locals: BTreeMap<u32, Prov>,
    param_provs: Vec<Prov>,
    call_stack: BTreeSet<GpuFuncId>,
    guard: GuardState,
    epoch: EpochState,
}

struct MemoResult {
    epoch: EpochState,
    locals: BTreeMap<u32, Prov>,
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
        if stmts.is_empty() {
            return Ok(());
        }
        let key = MemoKey {
            stmts: (stmts.as_ptr() as usize, stmts.len()),
            locals: self.locals.clone(),
            param_provs: self.param_provs.clone(),
            call_stack: self.call_stack.clone(),
            guard: guard.clone(),
            epoch: epoch.clone(),
        };
        if let Some(hit) = self.memo.get(&key) {
            *epoch = hit.epoch.clone();
            self.locals = hit.locals.clone();
            return Ok(());
        }
        self.walk_stmts(stmts, epoch, guard)?;
        self.memo.insert(key, MemoResult {
            epoch: epoch.clone(),
            locals: self.locals.clone(),
        });
        Ok(())
    }

    fn walk_stmts(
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
                    self.walk_stmts(then_body, &mut then_epoch, &then_guard)?;
                    let then_locals = std::mem::replace(&mut self.locals, saved_locals);
                    self.walk_stmts(else_body, &mut else_epoch, &else_guard)?;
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
                        self.walk_stmts(std::slice::from_ref(i.as_ref()), epoch, guard)?;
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
                        self.walk_stmts(std::slice::from_ref(s.as_ref()), epoch, guard)?;
                    }
                    // Second pass catches cross-iteration workgroup hazards without trailing barrier.
                    let mut iter_epoch = epoch.clone();
                    self.eval_expr(cond, &mut iter_epoch, guard)?;
                    self.check_stmts(body, &mut iter_epoch, guard)?;
                    if let Some(s) = step {
                        self.walk_stmts(std::slice::from_ref(s.as_ref()), &mut iter_epoch, guard)?;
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
                    let coord_key = self.eval_tex_coord(coord, epoch, guard)?;
                    self.eval_expr(value, epoch, guard)?;
                    if !coord_key.disjoint_global && !guard.single_lane_global() {
                        return Err(self.race_err(
                            "texture_store lacks a proof of disjoint invocation coordinates",
                        ));
                    }
                    if let GpuExpr::Global(gid) = *texture {
                        if let Some(prevs) = epoch.tex_writes.get(&gid) {
                            for (pk, p_lane, p_wg) in prevs {
                                let same_global = guard.same_guarded_global(*p_lane, *p_wg);
                                if !same_global && !coord_key.same_thread_match(pk) {
                                    return Err(self.race_err(format!(
                                        "storage texture `{}` write-after-write data race without synchronization",
                                        self.global_name(gid)
                                    )));
                                }
                            }
                        }
                        push_unique(
                            epoch.tex_writes.entry(gid).or_default(),
                            (coord_key, guard.exact_lane(), guard.exact_wg()),
                        );
                    }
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
                    for src in [a, b, c] {
                        let mut idx_prov = None;
                        for proj in &src.projections {
                            if let GpuPlaceProj::Index(idx) = proj {
                                let p = self.eval_expr(idx, epoch, guard)?;
                                if idx_prov.is_none() {
                                    idx_prov = Some(p);
                                }
                            }
                        }
                        if let GpuPlaceRoot::Global(gid) = src.root {
                            // Matrix loads span an entire tile; track conservatively as `Prov::Other`.
                            self.record_global_read(gid, Prov::Other, epoch, guard)?;
                        }
                    }
                    for proj in &dst.projections {
                        if let GpuPlaceProj::Index(idx) = proj {
                            self.eval_expr(idx, epoch, guard)?;
                        }
                    }
                    if let GpuPlaceRoot::Global(gid) = dst.root {
                        if self.is_workgroup(gid) {
                            if !guard.single_lane_in_wg() {
                                return Err(self.race_err(format!(
                                    "matrix_unit_mul_add write to workgroup `{}` requires a single-lane guard",
                                    self.global_name(gid)
                                )));
                            }
                            self.record_global_write(gid, Prov::Other, epoch, guard)?;
                        } else if self.is_rw_storage(gid) {
                            if !guard.single_lane_global() {
                                return Err(self.race_err(format!(
                                    "matrix_unit_mul_add write to storage `{}` requires a single-invocation global guard",
                                    self.global_name(gid)
                                )));
                            }
                            self.record_global_write(gid, Prov::Const(0), epoch, guard)?;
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

    fn eval_tex_coord(
        &mut self,
        coord: &GpuExpr,
        epoch: &mut EpochState,
        guard: &GuardState,
    ) -> Result<TexCoordKey, GpuError> {
        let components: Vec<Prov> = match coord {
            GpuExpr::Located { expr, .. } => return self.eval_tex_coord(expr, epoch, guard),
            GpuExpr::VectorCompose { args, .. } => {
                let mut out = Vec::with_capacity(args.len());
                for a in args {
                    out.push(self.eval_expr(a, epoch, guard)?);
                }
                out
            }
            other => vec![self.eval_expr(other, epoch, guard)?],
        };
        let mut seen_axes = HashSet::new();
        let mut axes = Vec::with_capacity(components.len());
        let mut consts = Vec::with_capacity(components.len());
        let mut disjoint_global = true;
        let mut has_global_axis = false;
        for prov in &components {
            match prov {
                Prov::GlobalAffine { axis, mul, .. } if *mul != 0 => {
                    if !seen_axes.insert(*axis) {
                        disjoint_global = false;
                    }
                    has_global_axis = true;
                    axes.push(Some(*axis));
                    consts.push(None);
                }
                Prov::GlobalFlat | Prov::GlobalRowMajor { .. } if components.len() == 1 => {
                    has_global_axis = true;
                    axes.push(Some(3));
                    consts.push(None);
                }
                Prov::Const(c) => {
                    axes.push(None);
                    consts.push(Some(*c));
                }
                _ => {
                    disjoint_global = false;
                    axes.push(None);
                    consts.push(None);
                }
            }
        }
        Ok(TexCoordKey {
            axes,
            consts,
            disjoint_global: disjoint_global && has_global_axis,
        })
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
                for &(wk, w_lane) in writes {
                    if guard.same_guarded_lane(w_lane) {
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
            push_unique(epoch.wg_reads.entry(gid).or_default(), (rk, guard.exact_lane()));
        } else if self.is_rw_storage(gid) {
            self.mark_access_mode(gid, false, epoch)?;
            let r_lane = guard.exact_lane();
            let r_wg = guard.exact_wg();
            if let Some(writes) = epoch.storage_writes.get(&gid) {
                for (wp, w_lane, w_wg) in writes {
                    if !storage_same_thread_access(&idx, wp, r_lane, r_wg, *w_lane, *w_wg, guard, &self.locals) {
                        return Err(self.race_err(format!(
                            "storage read-after-write data race on `{}` without synchronization",
                            self.global_name(gid)
                        )));
                    }
                }
            }
            push_unique(epoch.storage_reads.entry(gid).or_default(), (idx, r_lane, r_wg));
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
            let w_lane = guard.exact_lane();
            // Reject colliding writes from multiple lanes to the same shared slot.
            match wk {
                WgKey::Const(_) | WgKey::Any if w_lane.is_none() => {
                    return Err(self.race_err(format!(
                        "workgroup write-write data race on `{}`: multiple lanes may write the same slot without a lane guard",
                        self.global_name(gid)
                    )));
                }
                _ => {}
            }
            if let Some(reads) = epoch.wg_reads.get(&gid) {
                for &(rk, r_lane) in reads {
                    if guard.same_guarded_lane(r_lane) {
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
                for &(pwk, pw_lane) in writes {
                    if guard.same_guarded_lane(pw_lane) {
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
            push_unique(epoch.wg_writes.entry(gid).or_default(), (wk, w_lane));
        } else if self.is_rw_storage(gid) {
            self.mark_access_mode(gid, false, epoch)?;
            let w_lane = guard.exact_lane();
            let w_wg = guard.exact_wg();
            let safe_unique = match &idx {
                Prov::Const(_) => guard.single_lane_global(),
                Prov::Uniform | Prov::UniformSym(_) => guard.single_lane_global(),
                Prov::WorkgroupId(_) | Prov::WorkgroupScaled(_) => guard.single_lane_in_wg(),
                Prov::LocalAffine { mul, .. } => *mul != 0 && guard.exact_wg().is_some(),
                Prov::LocalRowMajor { .. } | Prov::LocalPlusSym { .. } => guard.exact_wg().is_some(),
                Prov::XorPartner { base_local, mask_const, mask_local } => guard
                    .ordered_xor_pairs
                    .iter()
                    .any(|&(a, p)| a == *base_local && xor_partner_matches_guard(self.locals.get(&p), *base_local, *mask_const, *mask_local)),
                Prov::GlobalAffine { mul, .. } => *mul != 0,
                Prov::GlobalRowMajor { .. } | Prov::GlobalFlat => true,
                Prov::IdXor { .. } | Prov::GlobalScaledByUniform(_) | Prov::Other => false,
            };
            if !safe_unique {
                return Err(self.race_err(format!(
                    "non-atomic write to storage buffer `{}` lacks a proof of disjoint invocation indexing",
                    self.global_name(gid)
                )));
            }
            if let Some(reads) = epoch.storage_reads.get(&gid) {
                for (rp, r_lane, r_wg) in reads {
                    if !storage_same_thread_access(rp, &idx, *r_lane, *r_wg, w_lane, w_wg, guard, &self.locals) {
                        return Err(self.race_err(format!(
                            "storage write-after-read data race on `{}` without synchronization",
                            self.global_name(gid)
                        )));
                    }
                }
            }
            if let Some(writes) = epoch.storage_writes.get(&gid) {
                for (wp, pw_lane, pw_wg) in writes {
                    if !storage_same_thread_access(wp, &idx, *pw_lane, *pw_wg, w_lane, w_wg, guard, &self.locals) {
                        return Err(self.race_err(format!(
                            "storage write-after-write data race on `{}` without synchronization",
                            self.global_name(gid)
                        )));
                    }
                }
            }
            push_unique(epoch.storage_writes.entry(gid).or_default(), (idx, w_lane, w_wg));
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
                    if let Prov::Const(c) = *b {
                        match a {
                            Prov::LocalAffine { axis: 0, mul: 1, add: 0 } => g.lane_eq[0] = Some(c),
                            Prov::LocalAffine { axis: 1, mul: 1, add: 0 } => g.lane_eq[1] = Some(c),
                            Prov::LocalAffine { axis: 2, mul: 1, add: 0 } => g.lane_eq[2] = Some(c),
                            Prov::LocalAffine { axis: 3, mul: 1, add: 0 } => g.lane_eq[3] = Some(c),
                            Prov::GlobalAffine { axis: 0, mul: 1, add: 0 } => {
                                g.lane_eq[0] = Some(c);
                                g.wg_eq[0] = Some(c);
                            }
                            Prov::GlobalAffine { axis: 1, mul: 1, add: 0 } => {
                                g.lane_eq[1] = Some(c);
                                g.wg_eq[1] = Some(c);
                            }
                            Prov::GlobalAffine { axis: 2, mul: 1, add: 0 } => {
                                g.lane_eq[2] = Some(c);
                                g.wg_eq[2] = Some(c);
                            }
                            Prov::WorkgroupId(0) => g.wg_eq[0] = Some(c),
                            Prov::WorkgroupId(1) => g.wg_eq[1] = Some(c),
                            Prov::WorkgroupId(2) => g.wg_eq[2] = Some(c),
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
                None => self.param_provs.get(*pidx as usize).cloned().unwrap_or(Prov::Other),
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
                None => self.param_provs.get(*pidx as usize).cloned().unwrap_or(Prov::Other),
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
                Ok(combine_binary(*op, lhs, rhs, lp, rp, guard.wg_dims))
            }
            GpuExpr::Unary { expr, .. }
            | GpuExpr::Cast { expr, .. }
            | GpuExpr::Bitcast { expr, .. } => self.eval_expr(expr, epoch, guard),
            GpuExpr::Call { func, args } => {
                let mut arg_provs = Vec::with_capacity(args.len());
                for a in args {
                    arg_provs.push(self.eval_expr(a, epoch, guard)?);
                }
                if self.call_stack.len() >= 16 || !self.call_stack.insert(*func) {
                    return Err(self.race_err("recursive or overly deep GPU helper call cannot be race-checked"));
                }
                if let Some(callee) = self.module.functions.get(func.0 as usize) {
                    let prev_func = std::mem::replace(&mut self.func, callee);
                    let prev_locals = std::mem::take(&mut self.locals);
                    let prev_params = std::mem::replace(&mut self.param_provs, arg_provs);
                    let prev_span = std::mem::replace(&mut self.span, self.module.func_span(*func));
                    let res = self.check_stmts(&callee.body, epoch, guard);
                    self.func = prev_func;
                    self.locals = prev_locals;
                    self.param_provs = prev_params;
                    self.span = prev_span;
                    self.call_stack.remove(func);
                    res?;
                } else {
                    self.call_stack.remove(func);
                }
                Ok(Prov::Other)
            }
            GpuExpr::VectorCompose { args, .. }
            | GpuExpr::ArrayCompose { args, .. }
            | GpuExpr::StructCompose { args, .. }
            | GpuExpr::Math { args, .. } => {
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
                self.walk_stmts(then_body, &mut te, &tg)?;
                self.eval_expr(then_value, &mut te, &tg)?;
                self.locals = saved;
                self.walk_stmts(else_body, &mut ee, &eg)?;
                self.eval_expr(else_value, &mut ee, &eg)?;
                te.merge_from(&ee);
                *epoch = te;
                Ok(Prov::Other)
            }
            GpuExpr::Barrier(_) => Ok(Prov::Other),
        }
    }
}

fn combine_binary(
    op: GpuBinaryOp,
    lhs: &GpuExpr,
    rhs: &GpuExpr,
    lp: Prov,
    rp: Prov,
    wg_dims: [u32; 3],
) -> Prov {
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
            (Prov::WorkgroupScaled(wa), Prov::LocalAffine { axis, mul: 1, add: 0 })
            | (Prov::LocalAffine { axis, mul: 1, add: 0 }, Prov::WorkgroupScaled(wa))
                if wa == axis =>
            {
                Prov::GlobalFlat
            }
            (Prov::LocalAffine { axis: a1, mul: m1, .. }, Prov::LocalAffine { axis: a2, mul: m2, .. })
                if a1 != a2
                    && m1 != 0
                    && m2 != 0
                    && (a2 < 3 && m1.abs() >= i64::from(wg_dims[a2 as usize])
                        || a1 < 3 && m2.abs() >= i64::from(wg_dims[a1 as usize])) =>
            {
                Prov::LocalRowMajor { row_axis: a1, col_axis: a2 }
            }
            (Prov::GlobalAffine { axis: a1, mul: m1, .. }, Prov::GlobalAffine { axis: a2, mul: m2, .. })
                if a1 != a2
                    && m1 != 0
                    && m2 != 0
                    && (a2 < 3 && m1.abs() >= i64::from(wg_dims[a2 as usize])
                        || a1 < 3 && m2.abs() >= i64::from(wg_dims[a1 as usize])) =>
            {
                Prov::GlobalRowMajor { row_axis: a1, col_axis: a2 }
            }
            (Prov::GlobalScaledByUniform(r), Prov::GlobalAffine { axis: c, mul: 1, add: 0 })
            | (Prov::GlobalAffine { axis: c, mul: 1, add: 0 }, Prov::GlobalScaledByUniform(r))
                if r != c =>
            {
                Prov::GlobalRowMajor { row_axis: r, col_axis: c }
            }
            (Prov::GlobalRowMajor { row_axis, col_axis }, Prov::Const(_))
            | (Prov::Const(_), Prov::GlobalRowMajor { row_axis, col_axis }) => {
                Prov::GlobalRowMajor { row_axis, col_axis }
            }
            (Prov::LocalAffine { axis, mul: 1, add: 0 }, Prov::UniformSym(sym_local))
            | (Prov::UniformSym(sym_local), Prov::LocalAffine { axis, mul: 1, add: 0 }) => {
                Prov::LocalPlusSym { axis, sym_local }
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
            (Prov::GlobalAffine { axis, mul: 1, add: 0 }, Prov::Uniform | Prov::UniformSym(_))
            | (Prov::Uniform | Prov::UniformSym(_), Prov::GlobalAffine { axis, mul: 1, add: 0 }) => {
                // Not injective alone (`out[gid.x * u.scale]` still fails); only pairs with `+ col`.
                Prov::GlobalScaledByUniform(axis)
            }
            (Prov::WorkgroupId(axis), Prov::Const(c))
            | (Prov::Const(c), Prov::WorkgroupId(axis))
                if c != 0 =>
            {
                if (axis as usize) < 3 && c == i64::from(wg_dims[axis as usize]) {
                    Prov::WorkgroupScaled(axis)
                } else {
                    Prov::WorkgroupId(axis)
                }
            }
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
        _ => Prov::Other,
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

#[allow(clippy::too_many_arguments)]
fn storage_same_thread_access(
    a: &Prov,
    b: &Prov,
    a_lane: Option<ExactLane>,
    a_wg: Option<[i64; 3]>,
    b_lane: Option<ExactLane>,
    b_wg: Option<[i64; 3]>,
    guard: &GuardState,
    locals: &BTreeMap<u32, Prov>,
) -> bool {
    let same_global = matches!((a_lane, b_lane, a_wg, b_wg), (Some(la), Some(lb), Some(wa), Some(wb)) if la == lb && wa == wb);
    if same_global {
        return true;
    }
    let partner_ok = |base_local: u32, mask_const: Option<u64>, mask_local: Option<u32>| {
        guard.ordered_xor_pairs.iter().any(|&(a_id, p)| {
            a_id == base_local
                && xor_partner_matches_guard(locals.get(&p), base_local, mask_const, mask_local)
        })
    };
    match (a, b) {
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
        (Prov::WorkgroupId(ax1), Prov::WorkgroupId(ax2)) => {
            ax1 == ax2 && matches!((a_lane, b_lane), (Some(la), Some(lb)) if la == lb)
        }
        (Prov::Const(c1), Prov::Const(c2)) => c1 == c2 && same_global,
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
