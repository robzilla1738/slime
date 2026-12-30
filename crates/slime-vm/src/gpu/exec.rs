use super::*;

/// Observed coverage of a pointwise dispatch. The output sentinel is not
/// representable by a host-shareable element, including an all-zero record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PointwiseCoverage {
    pub verified_records: usize,
    pub untouched_tail: usize,
}

/// Exercise a full group and one additional record. Short input arrays
/// also catch reads incorrectly hoisted above the generated count guard.
/// This checks execution and output coverage, not numerical accuracy.
pub fn probe_pointwise(
    module: &GpuModule,
    entry: GpuFuncId,
) -> Result<PointwiseCoverage, OracleError> {
    let func = module
        .functions
        .get(entry.0 as usize)
        .ok_or_else(|| OracleError::Execution("unknown pointwise entry".into()))?;
    let map = module
        .pointwise
        .get(&entry.0)
        .ok_or_else(|| OracleError::Execution("missing pointwise layout".into()))?;
    if map.width == 0
        || map.width > BackendLimits::default().max_workgroup_size_x
        || func.workgroup_size != Some([map.width, 1, 1])
    {
        return Err(OracleError::Execution(
            "invalid pointwise workgroup width".into(),
        ));
    }
    let binding = |name: &str| {
        module
            .globals
            .iter()
            .enumerate()
            .find(|(_, g)| g.name == name)
            .map(|(id, g)| (id as u32, &g.ty))
            .ok_or_else(|| OracleError::Execution(format!("missing pointwise binding {name}")))
    };
    let count = map.width + 1;
    let capacity = 2 * map.width as usize;
    let mut globals = BTreeMap::new();
    for name in &map.inputs {
        let (id, ty) = binding(name)?;
        let input = match ty {
            GpuType::RuntimeArray { elem } => {
                OracleValue::Array(vec![OracleValue::zero_for(module, elem); count as usize])
            }
            _ => OracleValue::zero_for(module, ty),
        };
        globals.insert(id, input);
    }
    let (output, GpuType::RuntimeArray { elem }) = binding(&map.output)? else {
        return Err(OracleError::Execution(
            "expected pointwise output array".into(),
        ));
    };
    globals.insert(
        output,
        OracleValue::Array(vec![OracleValue::Unit; capacity]),
    );
    globals.insert(binding(&map.count)?.0, OracleValue::U32(count));
    run_compute(module, &func.name, [2, 1, 1], &mut globals)?;
    let Some(OracleValue::Array(rows)) = globals.get(&output) else {
        return Err(OracleError::Execution(
            "missing pointwise output array".into(),
        ));
    };
    if rows.len() != capacity {
        return Err(OracleError::Execution(
            "pointwise output length changed".into(),
        ));
    }
    let (live, tail) = rows.split_at(count as usize);
    if let Some(i) = live.iter().position(|row| !row.matches_type(module, elem)) {
        return Err(OracleError::Execution(format!(
            "missing or invalid output at record {i}"
        )));
    }
    if let Some(i) = tail
        .iter()
        .position(|row| !matches!(row, OracleValue::Unit))
    {
        return Err(OracleError::Execution(format!(
            "write past count at record {}",
            live.len() + i
        )));
    }
    Ok(PointwiseCoverage {
        verified_records: live.len(),
        untouched_tail: tail.len(),
    })
}

/// Runs a `@gpu(compute)` entry point deterministically across `workgroups`, checking
/// barrier uniformity and shared/storage memory races in cooperative lockstep.
pub fn run_compute(
    module: &GpuModule,
    entry_name: &str,
    workgroups: [u32; 3],
    globals: &mut BTreeMap<u32, OracleValue>,
) -> Result<OracleStats, OracleError> {
    run_compute_with_limit(module, entry_name, workgroups, globals, 2_000_000)
}

/// Same as [`run_compute`] with an explicit per-dispatch instruction limit.
pub fn run_compute_with_limit(
    module: &GpuModule,
    entry_name: &str,
    workgroups: [u32; 3],
    globals: &mut BTreeMap<u32, OracleValue>,
    step_limit: u64,
) -> Result<OracleStats, OracleError> {
    validate_gpu_module_structural(module, &BackendLimits::default()).map_err(OracleError::Validation)?;
    let entry_idx = module
        .functions
        .iter()
        .position(|f| f.stage == Some(GpuStage::Compute) && f.name == entry_name)
        .ok_or_else(|| OracleError::Execution(format!("compute entry `{entry_name}` not found")))?;
    let entry_func = &module.functions[entry_idx];
    let wg_size = entry_func.workgroup_size.unwrap_or([1, 1, 1]);
    let inv_count = (wg_size[0] as usize)
        .saturating_mul(wg_size[1] as usize)
        .saturating_mul(wg_size[2] as usize);

    // Ensure every non-workgroup global has an entry.
    for (idx, g) in module.globals.iter().enumerate() {
        if g.space != GpuAddressSpace::WorkGroup {
            globals
                .entry(idx as u32)
                .or_insert_with(|| OracleValue::zero_for(module, &g.ty));
        }
    }

    let mut stats = OracleStats::default();
    let mut wg_storage: BTreeMap<u32, OracleValue> = BTreeMap::new();

    for wz in 0..workgroups[2] {
        for wy in 0..workgroups[1] {
            for wx in 0..workgroups[0] {
                let wg = [wx, wy, wz];
                stats.workgroups += 1;
                wg_storage.clear();
                for (idx, g) in module.globals.iter().enumerate() {
                    if g.space == GpuAddressSpace::WorkGroup {
                        wg_storage.insert(idx as u32, OracleValue::zero_for(module, &g.ty));
                    }
                }

                let mut fibers = Vec::with_capacity(inv_count);
                for lz in 0..wg_size[2] {
                    for ly in 0..wg_size[1] {
                        for lx in 0..wg_size[0] {
                            let lidx = lz * (wg_size[0] * wg_size[1]) + ly * wg_size[0] + lx;
                            let gid = [
                                wx * wg_size[0] + lx,
                                wy * wg_size[1] + ly,
                                wz * wg_size[2] + lz,
                            ];
                            let params = build_compute_params(
                                module,
                                entry_func,
                                [lx, ly, lz],
                                lidx,
                                gid,
                                wg,
                                workgroups,
                            );
                            fibers.push(Fiber::new(GpuFuncId(entry_idx as u32), entry_func, params, lidx));
                            stats.invocations += 1;
                        }
                    }
                }

                let mut epoch = AccessEpoch::default();
                loop {
                    let mut barrier_kind: Option<GpuBarrier> = None;
                    let mut any_barrier = false;
                    let mut any_done = false;

                    for fiber in &mut fibers {
                        let mut ctx = ExecCtx {
                            module,
                            entry_name,
                            inv_id: fiber.inv_id,
                            globals,
                            wg_storage: &mut wg_storage,
                            epoch: &mut epoch,
                            steps: &mut stats.steps,
                            step_limit,
                            storage_bindings: HashMap::new(),
                        };
                        match ctx.run_fiber(fiber)? {
                            FiberYield::Done => any_done = true,
                            FiberYield::Barrier(b) => {
                                any_barrier = true;
                                match barrier_kind {
                                    None => barrier_kind = Some(b),
                                    Some(prev) if prev == b => {}
                                    Some(prev) => {
                                        return Err(OracleError::DivergentBarrier {
                                            entry: entry_name.to_owned(),
                                            workgroup: wg,
                                            detail: format!(
                                                "invocation {} hit {:?} while peer hit {:?}",
                                                fiber.inv_id, b, prev
                                            ),
                                        });
                                    }
                                }
                            }
                        }
                    }

                    if any_barrier && any_done {
                        return Err(OracleError::DivergentBarrier {
                            entry: entry_name.to_owned(),
                            workgroup: wg,
                            detail: "some invocations reached a barrier while others terminated".into(),
                        });
                    }
                    if !any_barrier {
                        // All invocations exited cleanly: check final epoch for races.
                        epoch.check_races(module, entry_name, wg, Some(GpuAddressSpace::WorkGroup))?;
                        epoch.check_races(module, entry_name, wg, Some(GpuAddressSpace::StorageReadWrite))?;
                        break;
                    }
                    let kind = barrier_kind.unwrap_or(GpuBarrier::All);
                    stats.barriers += 1;
                    match kind {
                        GpuBarrier::WorkGroup => {
                            epoch.check_races(module, entry_name, wg, Some(GpuAddressSpace::WorkGroup))?;
                            epoch.clear_space(module, Some(GpuAddressSpace::WorkGroup));
                        }
                        GpuBarrier::Storage => {
                            epoch.check_races(module, entry_name, wg, Some(GpuAddressSpace::StorageReadWrite))?;
                            epoch.clear_space(module, Some(GpuAddressSpace::StorageReadWrite));
                        }
                        GpuBarrier::All => {
                            epoch.check_races(module, entry_name, wg, None)?;
                            epoch.clear_space(module, None);
                        }
                        GpuBarrier::Subgroup => {
                            // Subgroup barriers synchronize within a subgroup without clearing workgroup epochs.
                        }
                    }
                }
            }
        }
    }

    Ok(stats)
}

/// Executes one `@gpu(vertex)` invocation and returns its output `OracleValue`.
pub fn run_vertex(
    module: &GpuModule,
    entry_name: &str,
    params: Vec<OracleValue>,
    globals: &BTreeMap<u32, OracleValue>,
) -> Result<OracleValue, OracleError> {
    run_single_stage(module, GpuStage::Vertex, entry_name, params, globals)
}

/// Executes one `@gpu(fragment)` invocation and returns `Some(color)` or `None` on `discard`.
pub fn run_fragment(
    module: &GpuModule,
    entry_name: &str,
    params: Vec<OracleValue>,
    globals: &BTreeMap<u32, OracleValue>,
) -> Result<Option<OracleValue>, OracleError> {
    let entry_idx = module
        .functions
        .iter()
        .position(|f| f.stage == Some(GpuStage::Fragment) && f.name == entry_name)
        .ok_or_else(|| OracleError::Execution(format!("fragment entry `{entry_name}` not found")))?;
    let mut g_mut = globals.clone();
    let mut wg_empty = BTreeMap::new();
    let mut epoch = AccessEpoch::default();
    let mut steps = 0u64;
    let mut ctx = ExecCtx {
        module,
        entry_name,
        inv_id: 0,
        globals: &mut g_mut,
        wg_storage: &mut wg_empty,
        epoch: &mut epoch,
        steps: &mut steps,
        step_limit: 500_000,
        storage_bindings: HashMap::new(),
    };
    let mut fiber = Fiber::new(GpuFuncId(entry_idx as u32), &module.functions[entry_idx], params, 0);
    let _ = ctx.run_fiber(&mut fiber)?;
    if fiber.discarded {
        Ok(None)
    } else {
        fiber.ret_val.checked_return(module, &module.functions[entry_idx]).map(Some)
    }
}

fn run_single_stage(
    module: &GpuModule,
    stage: GpuStage,
    entry_name: &str,
    params: Vec<OracleValue>,
    globals: &BTreeMap<u32, OracleValue>,
) -> Result<OracleValue, OracleError> {
    let entry_idx = module
        .functions
        .iter()
        .position(|f| f.stage == Some(stage) && f.name == entry_name)
        .ok_or_else(|| OracleError::Execution(format!("{stage:?} entry `{entry_name}` not found")))?;
    let mut g_mut = globals.clone();
    let mut wg_empty = BTreeMap::new();
    let mut epoch = AccessEpoch::default();
    let mut steps = 0u64;
    let mut ctx = ExecCtx {
        module,
        entry_name,
        inv_id: 0,
        globals: &mut g_mut,
        wg_storage: &mut wg_empty,
        epoch: &mut epoch,
        steps: &mut steps,
        step_limit: 500_000,
        storage_bindings: HashMap::new(),
    };
    let mut fiber = Fiber::new(GpuFuncId(entry_idx as u32), &module.functions[entry_idx], params, 0);
    let _ = ctx.run_fiber(&mut fiber)?;
    fiber.ret_val.checked_return(module, &module.functions[entry_idx])
}

pub(super) fn build_compute_params(
    module: &GpuModule,
    func: &GpuFunction,
    lid: [u32; 3],
    lidx: u32,
    gid: [u32; 3],
    wg: [u32; 3],
    num_wg: [u32; 3],
) -> Vec<OracleValue> {
    func.params
        .iter()
        .map(|p| match p.binding {
            Some(GpuIoBinding::Builtin(b)) => builtin_value(b, lid, lidx, gid, wg, num_wg),
            _ => {
                if let GpuType::Struct(sid) = p.ty {
                    if let Some(s) = module.structs.get(sid.0 as usize) {
                        let fields = s
                            .fields
                            .iter()
                            .map(|f| match f.binding {
                                Some(GpuIoBinding::Builtin(b)) => {
                                    builtin_value(b, lid, lidx, gid, wg, num_wg)
                                }
                                _ => OracleValue::zero_for(module, &f.ty),
                            })
                            .collect();
                        return OracleValue::Struct { id: sid, fields };
                    }
                }
                OracleValue::zero_for(module, &p.ty)
            }
        })
        .collect()
}

fn builtin_value(
    b: GpuBuiltin,
    lid: [u32; 3],
    lidx: u32,
    gid: [u32; 3],
    wg: [u32; 3],
    num_wg: [u32; 3],
) -> OracleValue {
    match b {
        GpuBuiltin::LocalInvocationId => OracleValue::vec_u32(&lid),
        GpuBuiltin::LocalInvocationIndex => OracleValue::U32(lidx),
        GpuBuiltin::GlobalInvocationId => OracleValue::vec_u32(&gid),
        GpuBuiltin::WorkgroupId => OracleValue::vec_u32(&wg),
        GpuBuiltin::NumWorkgroups => OracleValue::vec_u32(&num_wg),
        _ => OracleValue::U32(0),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FiberYield {
    Done,
    Barrier(GpuBarrier),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum LoopPhase {
    Cond,
    Body,
    Step,
}

#[derive(Clone)]
pub(super) enum Cursor<'m> {
    Seq {
        stmts: &'m [GpuStmt],
        idx: usize,
    },
    Loop {
        body: &'m [GpuStmt],
        continuing: &'m [GpuStmt],
        phase: LoopPhase,
    },
    For {
        cond: &'m GpuExpr,
        step: Option<&'m GpuStmt>,
        body: &'m [GpuStmt],
        phase: LoopPhase,
    },
}

#[derive(Clone)]
pub(super) struct Fiber<'m> {
    pub(super) inv_id: u32,
    pub(super) params: Vec<OracleValue>,
    pub(super) locals: HashMap<u32, OracleValue>,
    pub(super) cursors: Vec<Cursor<'m>>,
    pub(super) ret_val: OracleValue,
    pub(super) done: bool,
    pub(super) discarded: bool,
    pub(super) returned: bool,
}

impl<'m> Fiber<'m> {
    pub(super) fn new(_fid: GpuFuncId, func: &'m GpuFunction, params: Vec<OracleValue>, inv_id: u32) -> Self {
        Self {
            inv_id,
            params,
            locals: HashMap::new(),
            cursors: vec![Cursor::Seq {
                stmts: &func.body,
                idx: 0,
            }],
            ret_val: OracleValue::Unit,
            done: false,
            discarded: false,
            returned: false,
        }
    }
}

pub(super) struct ExecCtx<'a, 'm> {
    pub(super) module: &'m GpuModule,
    pub(super) entry_name: &'a str,
    pub(super) inv_id: u32,
    pub(super) globals: &'a mut BTreeMap<u32, OracleValue>,
    pub(super) wg_storage: &'a mut BTreeMap<u32, OracleValue>,
    pub(super) epoch: &'a mut AccessEpoch,
    pub(super) steps: &'a mut u64,
    pub(super) step_limit: u64,
    pub(super) storage_bindings: HashMap<u32, GpuGlobalId>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FiberStep {
    Continue,
    Yield(FiberYield),
}

impl<'a, 'm> ExecCtx<'a, 'm> {
    pub(super) fn tick(&mut self) -> Result<(), OracleError> {
        *self.steps += 1;
        if *self.steps > self.step_limit {
            return Err(OracleError::StepLimit {
                entry: self.entry_name.to_owned(),
                limit: self.step_limit,
            });
        }
        Ok(())
    }

    pub(super) fn run_fiber(&mut self, fiber: &mut Fiber<'m>) -> Result<FiberYield, OracleError> {
        loop {
            match self.step_fiber(fiber)? {
                FiberStep::Continue => {}
                FiberStep::Yield(y) => return Ok(y),
            }
        }
    }

    pub(super) fn step_fiber(&mut self, fiber: &mut Fiber<'m>) -> Result<FiberStep, OracleError> {
        if fiber.done {
            return Ok(FiberStep::Yield(FiberYield::Done));
        }
        loop {
            self.tick()?;
            let Some(top) = fiber.cursors.pop() else {
                fiber.done = true;
                return Ok(FiberStep::Yield(FiberYield::Done));
            };
            match top {
                Cursor::Seq { stmts, idx } => {
                    if idx >= stmts.len() {
                        continue;
                    }
                    let stmt = &stmts[idx];
                    // Push remainder of sequence before processing `stmt`.
                    if idx + 1 < stmts.len() {
                        fiber.cursors.push(Cursor::Seq {
                            stmts,
                            idx: idx + 1,
                        });
                    }
                    match stmt {
                        GpuStmt::Let { id, init, .. } => {
                            let val = self.eval(init, &mut fiber.params, &mut fiber.locals)?;
                            fiber.locals.insert(*id, val);
                        }
                        GpuStmt::Assign { target, value } => {
                            let val = self.eval(value, &mut fiber.params, &mut fiber.locals)?;
                            self.assign(target, val, &mut fiber.params, &mut fiber.locals)?;
                        }
                        GpuStmt::If {
                            cond,
                            then_body,
                            else_body,
                        } => {
                            let c = self.eval(cond, &mut fiber.params, &mut fiber.locals)?.as_bool()?;
                            let branch = if c { then_body } else { else_body };
                            fiber.cursors.push(Cursor::Seq {
                                stmts: branch,
                                idx: 0,
                            });
                        }
                        GpuStmt::Loop { body, continuing } => {
                            fiber.cursors.push(Cursor::Loop {
                                body,
                                continuing,
                                phase: LoopPhase::Body,
                            });
                        }
                        GpuStmt::For {
                            init,
                            cond,
                            step,
                            body,
                        } => {
                            fiber.cursors.push(Cursor::For {
                                cond,
                                step: step.as_deref(),
                                body,
                                phase: LoopPhase::Cond,
                            });
                            if let Some(init_stmt) = init.as_deref() {
                                fiber.cursors.push(Cursor::Seq {
                                    stmts: std::slice::from_ref(init_stmt),
                                    idx: 0,
                                });
                            }
                        }
                        GpuStmt::Break => {
                            while let Some(c) = fiber.cursors.pop() {
                                if matches!(c, Cursor::Loop { .. } | Cursor::For { .. }) {
                                    break;
                                }
                            }
                        }
                        GpuStmt::Continue => {
                            while let Some(mut c) = fiber.cursors.pop() {
                                match &mut c {
                                    Cursor::Loop {
                                        continuing, phase, ..
                                    } => {
                                        *phase = LoopPhase::Step;
                                        let cont = *continuing;
                                        fiber.cursors.push(c);
                                        if !cont.is_empty() {
                                            fiber.cursors.push(Cursor::Seq {
                                                stmts: cont,
                                                idx: 0,
                                            });
                                        }
                                        break;
                                    }
                                    Cursor::For { step, phase, .. } => {
                                        *phase = LoopPhase::Step;
                                        let st = *step;
                                        fiber.cursors.push(c);
                                        if let Some(s) = st {
                                            fiber.cursors.push(Cursor::Seq {
                                                stmts: std::slice::from_ref(s),
                                                idx: 0,
                                            });
                                        }
                                        break;
                                    }
                                    _ => {}
                                }
                            }
                        }
                        GpuStmt::Return(expr) => {
                            if let Some(e) = expr {
                                fiber.ret_val = self.eval(e, &mut fiber.params, &mut fiber.locals)?;
                            }
                            fiber.cursors.clear();
                            fiber.returned = true;
                            fiber.done = true;
                            return Ok(FiberStep::Yield(FiberYield::Done));
                        }
                        GpuStmt::Discard => {
                            fiber.discarded = true;
                            fiber.cursors.clear();
                            fiber.done = true;
                            return Ok(FiberStep::Yield(FiberYield::Done));
                        }
                        GpuStmt::Barrier { barrier: b, .. } | GpuStmt::Expr(GpuExpr::Barrier(b)) => {
                            return Ok(FiberStep::Yield(FiberYield::Barrier(*b)));
                        }
                        GpuStmt::Expr(e) => {
                            let _ = self.eval(e, &mut fiber.params, &mut fiber.locals)?;
                        }
                        GpuStmt::Atomic {
                            target,
                            op,
                            value,
                            compare,
                            result_local,
                        } => {
                            let new_val = self.eval(value, &mut fiber.params, &mut fiber.locals)?;
                            let cmp_val = match compare {
                                Some(c) => Some(self.eval(c, &mut fiber.params, &mut fiber.locals)?),
                                None => None,
                            };
                            let idx_opt = match target.projections.first() {
                                Some(GpuPlaceProj::Index(e)) => {
                                    let iv = self.eval(e, &mut fiber.params, &mut fiber.locals)?;
                                    Some(match iv {
                                        OracleValue::U32(v) => v as usize,
                                        OracleValue::I32(v) if v >= 0 => v as usize,
                                        _ => {
                                            return Err(OracleError::Execution(
                                                "atomic index must be a non-negative integer".into(),
                                            ));
                                        }
                                    })
                                }
                                _ => None,
                            };
                            let cur = match target.root {
                                GpuPlaceRoot::Global(gid) => {
                                    let space = self.module.globals.get(gid.0 as usize).map(|g| g.space);
                                    if space == Some(GpuAddressSpace::WorkGroup) {
                                        self.wg_storage.get(&gid.0)
                                    } else {
                                        self.globals.get(&gid.0)
                                    }
                                    .cloned()
                                    .unwrap_or(OracleValue::U32(0))
                                }
                                _ => OracleValue::U32(0),
                            };
                            let old = match &cur {
                                OracleValue::Array(items) => match idx_opt {
                                    Some(i) => items.get(i).cloned().unwrap_or(OracleValue::U32(0)),
                                    None => OracleValue::U32(0),
                                },
                                other => other.clone(),
                            };
                            let is_float_global = match target.root {
                                GpuPlaceRoot::Global(gid) => self
                                    .module
                                    .globals
                                    .get(gid.0 as usize)
                                    .is_some_and(|g| match &g.ty {
                                        GpuType::Atomic(s) | GpuType::Scalar(s) => {
                                            matches!(s, GpuScalar::F32 | GpuScalar::F16)
                                        }
                                        GpuType::RuntimeArray { elem } | GpuType::Array { elem, .. } => {
                                            matches!(
                                                elem.as_ref(),
                                                GpuType::Atomic(GpuScalar::F32 | GpuScalar::F16)
                                                    | GpuType::Scalar(GpuScalar::F32 | GpuScalar::F16)
                                            )
                                        }
                                        _ => false,
                                    }),
                                _ => false,
                            };
                            if is_float_global
                                || matches!(old, OracleValue::F32(_))
                                || matches!(new_val, OracleValue::F32(_))
                                || matches!(cmp_val, Some(OracleValue::F32(_)))
                            {
                                return Err(OracleError::Unsupported(
                                    "floating-point atomic operations are not supported in the CPU oracle".into(),
                                ));
                            }
                            let updated = match old {
                                OracleValue::I32(old_i) => {
                                    let arg_i = match new_val {
                                        OracleValue::I32(v) => v,
                                        OracleValue::U32(v) => v as i32,
                                        other => {
                                            return Err(OracleError::Unsupported(format!(
                                                "atomic<i32> operand mismatch: {other:?}"
                                            )));
                                        }
                                    };
                                    let next_i = match op {
                                        slime_gpu::GpuAtomicOp::Load => old_i,
                                        slime_gpu::GpuAtomicOp::Store
                                        | slime_gpu::GpuAtomicOp::Exchange => arg_i,
                                        slime_gpu::GpuAtomicOp::Add => old_i.wrapping_add(arg_i),
                                        slime_gpu::GpuAtomicOp::Sub => old_i.wrapping_sub(arg_i),
                                        slime_gpu::GpuAtomicOp::And => old_i & arg_i,
                                        slime_gpu::GpuAtomicOp::Or => old_i | arg_i,
                                        slime_gpu::GpuAtomicOp::Xor => old_i ^ arg_i,
                                        slime_gpu::GpuAtomicOp::Min => old_i.min(arg_i),
                                        slime_gpu::GpuAtomicOp::Max => old_i.max(arg_i),
                                        slime_gpu::GpuAtomicOp::CompareExchange => {
                                            let exp = match cmp_val {
                                                Some(OracleValue::I32(v)) => v,
                                                Some(OracleValue::U32(v)) => v as i32,
                                                other => {
                                                    return Err(OracleError::Unsupported(format!(
                                                        "atomic<i32> compare operand mismatch: {other:?}"
                                                    )));
                                                }
                                            };
                                            if old_i == exp { arg_i } else { old_i }
                                        }
                                    };
                                    OracleValue::I32(next_i)
                                }
                                OracleValue::U32(old_u) => {
                                    let arg_u = match new_val {
                                        OracleValue::U32(v) => v,
                                        OracleValue::I32(v) => v as u32,
                                        other => {
                                            return Err(OracleError::Unsupported(format!(
                                                "atomic<u32> operand mismatch: {other:?}"
                                            )));
                                        }
                                    };
                                    let next_u = match op {
                                        slime_gpu::GpuAtomicOp::Load => old_u,
                                        slime_gpu::GpuAtomicOp::Store
                                        | slime_gpu::GpuAtomicOp::Exchange => arg_u,
                                        slime_gpu::GpuAtomicOp::Add => old_u.wrapping_add(arg_u),
                                        slime_gpu::GpuAtomicOp::Sub => old_u.wrapping_sub(arg_u),
                                        slime_gpu::GpuAtomicOp::And => old_u & arg_u,
                                        slime_gpu::GpuAtomicOp::Or => old_u | arg_u,
                                        slime_gpu::GpuAtomicOp::Xor => old_u ^ arg_u,
                                        slime_gpu::GpuAtomicOp::Min => old_u.min(arg_u),
                                        slime_gpu::GpuAtomicOp::Max => old_u.max(arg_u),
                                        slime_gpu::GpuAtomicOp::CompareExchange => {
                                            let exp = match cmp_val {
                                                Some(OracleValue::U32(v)) => v,
                                                Some(OracleValue::I32(v)) => v as u32,
                                                other => {
                                                    return Err(OracleError::Unsupported(format!(
                                                        "atomic<u32> compare operand mismatch: {other:?}"
                                                    )));
                                                }
                                            };
                                            if old_u == exp { arg_u } else { old_u }
                                        }
                                    };
                                    OracleValue::U32(next_u)
                                }
                                other => {
                                    return Err(OracleError::Unsupported(format!(
                                        "atomic operation unsupported on value {other:?}"
                                    )));
                                }
                            };
                            if *op != slime_gpu::GpuAtomicOp::Load {
                                if let GpuPlaceRoot::Global(gid) = target.root {
                                    let space = self.module.globals.get(gid.0 as usize).map(|g| g.space);
                                    let slot = if space == Some(GpuAddressSpace::WorkGroup) {
                                        self.wg_storage.get_mut(&gid.0)
                                    } else {
                                        self.globals.get_mut(&gid.0)
                                    };
                                    if let Some(root) = slot {
                                        if let (OracleValue::Array(items), Some(i)) = (&mut *root, idx_opt) {
                                            if let Some(elem) = items.get_mut(i) {
                                                *elem = updated;
                                            }
                                        } else if idx_opt.is_none() {
                                            *root = updated;
                                        }
                                    }
                                }
                            }
                            if let Some(id) = result_local {
                                fiber.locals.insert(*id, old);
                            }
                        }
                        GpuStmt::TextureStore { .. } => {
                            return Err(OracleError::Unsupported(
                                "storage texture writes require a GPU backend runtime".into(),
                            ));
                        }
                        GpuStmt::SubgroupBallot { .. }
                        | GpuStmt::SubgroupCollective { .. }
                        | GpuStmt::SubgroupShuffle { .. } => {
                            return Err(OracleError::Unsupported(
                                "subgroup operations require a subgroup-capable GPU backend or portable fallback".into(),
                            ));
                        }
                        GpuStmt::MatrixUnitMulAdd { .. } => {
                            return Err(OracleError::Unsupported(
                                "matrix unit multiply-add requires a matrix-unit GPU backend or tiled fallback".into(),
                            ));
                        }
                    }
                    return Ok(FiberStep::Continue);
                }
                Cursor::Loop {
                    body,
                    continuing,
                    phase,
                } => match phase {
                    LoopPhase::Body | LoopPhase::Cond => {
                        fiber.cursors.push(Cursor::Loop {
                            body,
                            continuing,
                            phase: LoopPhase::Step,
                        });
                        fiber.cursors.push(Cursor::Seq {
                            stmts: body,
                            idx: 0,
                        });
                    }
                    LoopPhase::Step => {
                        fiber.cursors.push(Cursor::Loop {
                            body,
                            continuing,
                            phase: LoopPhase::Body,
                        });
                        if !continuing.is_empty() {
                            fiber.cursors.push(Cursor::Seq {
                                stmts: continuing,
                                idx: 0,
                            });
                        }
                    }
                },
                Cursor::For {
                    cond,
                    step,
                    body,
                    phase,
                } => match phase {
                    LoopPhase::Cond => {
                        let c = self.eval(cond, &mut fiber.params, &mut fiber.locals)?.as_bool()?;
                        if c {
                            fiber.cursors.push(Cursor::For {
                                cond,
                                step,
                                body,
                                phase: LoopPhase::Step,
                            });
                            fiber.cursors.push(Cursor::Seq {
                                stmts: body,
                                idx: 0,
                            });
                        }
                    }
                    LoopPhase::Step => {
                        fiber.cursors.push(Cursor::For {
                            cond,
                            step,
                            body,
                            phase: LoopPhase::Cond,
                        });
                        if let Some(s) = step {
                            fiber.cursors.push(Cursor::Seq {
                                stmts: std::slice::from_ref(s),
                                idx: 0,
                            });
                        }
                    }
                    LoopPhase::Body => {}
                },
            }
        }
    }

    pub(super) fn call_helper(
        &mut self,
        fid: GpuFuncId,
        args: Vec<OracleValue>,
        callee_storage: HashMap<u32, GpuGlobalId>,
    ) -> Result<(OracleValue, Vec<OracleValue>), OracleError> {
        let func = self
            .module
            .functions
            .get(fid.0 as usize)
            .ok_or_else(|| OracleError::Execution(format!("invalid helper func id {fid:?}")))?;
        let saved_bindings = std::mem::replace(&mut self.storage_bindings, callee_storage);
        let mut hf = Fiber::new(fid, func, args, self.inv_id);
        let result = self.run_fiber(&mut hf);
        self.storage_bindings = saved_bindings;
        match result? {
            FiberYield::Done => Ok((hf.ret_val.checked_return(self.module, func)?, hf.params)),
            FiberYield::Barrier(_) => Err(OracleError::Unsupported(
                "barriers inside called helper functions are not supported by oracle".into(),
            )),
        }
    }

}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use crate::gpu::{run_compute, OracleError, OracleValue};
    use slime_gpu::{
        GpuAddressSpace, GpuAtomicOp, GpuExpr, GpuFunction, GpuGlobalVar, GpuLiteral, GpuModule,
        GpuPlace, GpuReturn, GpuScalar, GpuStage, GpuStmt, GpuType,
    };

    #[test]
    fn atomic_i32_min_max_signed_and_atomic_f32_unsupported() {
        let mut m = GpuModule::new("i32_minmax");
        let a = m.add_global(GpuGlobalVar {
            name: "a".into(),
            group: 0,
            binding: 0,
            space: GpuAddressSpace::StorageReadWrite,
            ty: GpuType::runtime_array(GpuType::Atomic(GpuScalar::I32)),
            source_table: None,
            source_column: None,
        });
        m.add_function(GpuFunction {
            name: "main".into(),
            params: vec![],
            ret: GpuReturn { ty: GpuType::Unit, binding: None },
            stage: Some(GpuStage::Compute),
            workgroup_size: Some([1, 1, 1]),
            body: vec![
                GpuStmt::Atomic {
                    target: GpuPlace::global(a).index(GpuExpr::Literal(GpuLiteral::U32(0))),
                    op: GpuAtomicOp::Min,
                    value: GpuExpr::Literal(GpuLiteral::I32(-5)),
                    compare: None,
                    result_local: None,
                },
                GpuStmt::Atomic {
                    target: GpuPlace::global(a).index(GpuExpr::Literal(GpuLiteral::U32(1))),
                    op: GpuAtomicOp::Max,
                    value: GpuExpr::Literal(GpuLiteral::I32(-5)),
                    compare: None,
                    result_local: None,
                },
            ],
        });
        let mut globals = BTreeMap::new();
        globals.insert(
            0,
            OracleValue::Array(vec![OracleValue::I32(3), OracleValue::I32(-10)]),
        );
        run_compute(&m, "main", [1, 1, 1], &mut globals).expect("atomic<i32> min/max run");
        assert_eq!(
            globals.get(&0),
            Some(&OracleValue::Array(vec![OracleValue::I32(-5), OracleValue::I32(-5)]))
        );

        let mut mf = GpuModule::new("f32_atomic");
        let af = mf.add_global(GpuGlobalVar {
            name: "af".into(),
            group: 0,
            binding: 0,
            space: GpuAddressSpace::StorageReadWrite,
            ty: GpuType::runtime_array(GpuType::Atomic(GpuScalar::F32)),
            source_table: None,
            source_column: None,
        });
        mf.add_function(GpuFunction {
            name: "main".into(),
            params: vec![],
            ret: GpuReturn { ty: GpuType::Unit, binding: None },
            stage: Some(GpuStage::Compute),
            workgroup_size: Some([1, 1, 1]),
            body: vec![GpuStmt::Atomic {
                target: GpuPlace::global(af).index(GpuExpr::Literal(GpuLiteral::U32(0))),
                op: GpuAtomicOp::Add,
                value: GpuExpr::Literal(GpuLiteral::F32(1.0)),
                compare: None,
                result_local: None,
            }],
        });
        let mut fglobals = BTreeMap::new();
        fglobals.insert(0, OracleValue::Array(vec![OracleValue::F32(1.0)]));
        let err = run_compute(&mf, "main", [1, 1, 1], &mut fglobals)
            .expect_err("atomic<f32> must fail explicitly");
        assert!(matches!(err, OracleError::Unsupported(_)), "unexpected error: {err:?}");
    }
}
