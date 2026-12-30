//! Step-by-step CPU-copy debugger for `@gpu(compute|vertex|fragment)` kernels.
//!
//! Steps every invocation in a workgroup cooperatively through the existing
//! deterministic oracle (`gpu::exec`), supporting statement breakpoints,
//! barrier inspection, per-invocation locals/params, and storage/workgroup views.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use slime_gpu::{
    validate_gpu_module_structural, BackendLimits, GpuAddressSpace, GpuBarrier, GpuFuncId,
    GpuModule, GpuStage, GpuStmt,
};

use super::exec::{build_compute_params, Cursor, ExecCtx, Fiber, FiberStep, FiberYield};
use super::{AccessEpoch, OracleError, OracleValue};

/// Snapshot of a single kernel invocation inside the CPU debug copy.
#[derive(Clone, Debug)]
pub struct KernelInvocationView {
    pub inv_id: u32,
    pub local_id: [u32; 3],
    pub global_id: [u32; 3],
    pub workgroup: [u32; 3],
    pub done: bool,
    pub discarded: bool,
    pub returned: bool,
    pub waiting_barrier: Option<GpuBarrier>,
    pub next_stmt: Option<String>,
    pub params: Vec<(String, OracleValue)>,
    pub locals: Vec<(String, OracleValue)>,
    pub ret_val: OracleValue,
}

/// Outcome of stepping one statement inside a GPU kernel CPU copy.
#[derive(Clone, Debug)]
pub enum KernelStepOutcome {
    /// Paused before or after executing one statement of `inv_id`.
    Stepped {
        inv_id: u32,
        stmt_index: u64,
        hit_breakpoint: bool,
        stmt_desc: String,
    },
    /// Invocation hit a barrier waiting for peer invocations in the workgroup.
    Barrier {
        inv_id: u32,
        barrier: GpuBarrier,
    },
    /// All invocations in the workgroup completed and passed race checks.
    Completed {
        steps: u64,
        barriers: u64,
    },
}

struct DebuggerFiber<'m> {
    fiber: Fiber<'m>,
    local_id: [u32; 3],
    global_id: [u32; 3],
    waiting_barrier: Option<GpuBarrier>,
}

/// Interactive CPU-copy debugger for one workgroup of a `@gpu` kernel.
pub struct GpuKernelDebugger<'m> {
    module: &'m GpuModule,
    entry_name: String,
    entry_idx: usize,
    workgroup: [u32; 3],
    num_workgroups: [u32; 3],
    globals: BTreeMap<u32, OracleValue>,
    wg_storage: BTreeMap<u32, OracleValue>,
    epoch: AccessEpoch,
    fibers: Vec<DebuggerFiber<'m>>,
    local_names: BTreeMap<u32, String>,
    next_fiber: usize,
    steps: u64,
    executed_stmts: u64,
    barriers: u64,
    step_limit: u64,
    stmt_breakpoints: BTreeSet<u64>,
    finished: bool,
}

fn collect_local_names(stmts: &[GpuStmt], out: &mut BTreeMap<u32, String>) {
    for stmt in stmts {
        match stmt {
            GpuStmt::Let { id, name, .. } => {
                out.insert(*id, name.clone());
            }
            GpuStmt::If {
                then_body,
                else_body,
                ..
            } => {
                collect_local_names(then_body, out);
                collect_local_names(else_body, out);
            }
            GpuStmt::Loop {
                body, continuing, ..
            } => {
                collect_local_names(body, out);
                collect_local_names(continuing, out);
            }
            GpuStmt::For {
                init, step, body, ..
            } => {
                if let Some(i) = init.as_deref() {
                    collect_local_names(std::slice::from_ref(i), out);
                }
                if let Some(s) = step.as_deref() {
                    collect_local_names(std::slice::from_ref(s), out);
                }
                collect_local_names(body, out);
            }
            GpuStmt::Atomic {
                result_local: Some(id),
                ..
            } => {
                out.entry(*id).or_insert_with(|| format!("atomic_{id}"));
            }
            _ => {}
        }
    }
}

fn describe_stmt(stmt: &GpuStmt) -> String {
    match stmt {
        GpuStmt::Let { name, .. } => format!("let {name}"),
        GpuStmt::Assign { .. } => "assign".to_owned(),
        GpuStmt::If { .. } => "if".to_owned(),
        GpuStmt::Loop { .. } => "loop".to_owned(),
        GpuStmt::For { .. } => "for".to_owned(),
        GpuStmt::Break => "break".to_owned(),
        GpuStmt::Continue => "continue".to_owned(),
        GpuStmt::Return(_) => "return".to_owned(),
        GpuStmt::Discard => "discard".to_owned(),
        GpuStmt::Barrier { barrier, .. } => format!("barrier({barrier:?})"),
        GpuStmt::Expr(_) => "expr".to_owned(),
        GpuStmt::Atomic { op, .. } => format!("atomic({op:?})"),
        GpuStmt::TextureStore { .. } => "texture_store".to_owned(),
        GpuStmt::SubgroupBallot { .. } => "subgroup_ballot".to_owned(),
        GpuStmt::SubgroupCollective { .. } => "subgroup_collective".to_owned(),
        GpuStmt::SubgroupShuffle { .. } => "subgroup_shuffle".to_owned(),
        GpuStmt::MatrixUnitMulAdd { .. } => "matrix_unit_mul_add".to_owned(),
    }
}

fn peek_stmt_desc(fiber: &Fiber<'_>) -> Option<String> {
    match fiber.cursors.last()? {
        Cursor::Seq { stmts, idx } => stmts.get(*idx).map(describe_stmt),
        Cursor::Loop { .. } => Some("loop".to_owned()),
        Cursor::For { .. } => Some("for".to_owned()),
    }
}

impl<'m> GpuKernelDebugger<'m> {
    /// Open a CPU-copy debug session for one workgroup of `entry_name`.
    pub fn new(
        module: &'m GpuModule,
        entry_name: &str,
        workgroup: [u32; 3],
        num_workgroups: [u32; 3],
        mut globals: BTreeMap<u32, OracleValue>,
        step_limit: u64,
    ) -> Result<Self, OracleError> {
        validate_gpu_module_structural(module, &BackendLimits::default())
            .map_err(OracleError::Validation)?;
        let entry_idx = module
            .functions
            .iter()
            .position(|f| f.name == entry_name && f.stage.is_some())
            .ok_or_else(|| OracleError::Execution(format!("kernel entry `{entry_name}` not found")))?;
        let entry_func = &module.functions[entry_idx];
        let mut wg_storage = BTreeMap::new();
        for (idx, g) in module.globals.iter().enumerate() {
            if g.space == GpuAddressSpace::WorkGroup {
                wg_storage.insert(idx as u32, OracleValue::zero_for(module, &g.ty));
            } else {
                globals
                    .entry(idx as u32)
                    .or_insert_with(|| OracleValue::zero_for(module, &g.ty));
            }
        }
        let mut local_names = BTreeMap::new();
        collect_local_names(&entry_func.body, &mut local_names);

        let wg_size = if entry_func.stage == Some(GpuStage::Compute) {
            entry_func.workgroup_size.unwrap_or([1, 1, 1])
        } else {
            [1, 1, 1]
        };
        let mut fibers = Vec::new();
        for lz in 0..wg_size[2] {
            for ly in 0..wg_size[1] {
                for lx in 0..wg_size[0] {
                    let lidx = lz * (wg_size[0] * wg_size[1]) + ly * wg_size[0] + lx;
                    let gid = [
                        workgroup[0] * wg_size[0] + lx,
                        workgroup[1] * wg_size[1] + ly,
                        workgroup[2] * wg_size[2] + lz,
                    ];
                    let params = build_compute_params(
                        module,
                        entry_func,
                        [lx, ly, lz],
                        lidx,
                        gid,
                        workgroup,
                        num_workgroups,
                    );
                    let fiber = Fiber::new(GpuFuncId(entry_idx as u32), entry_func, params, lidx);
                    fibers.push(DebuggerFiber {
                        fiber,
                        local_id: [lx, ly, lz],
                        global_id: gid,
                        waiting_barrier: None,
                    });
                }
            }
        }
        Ok(Self {
            module,
            entry_name: entry_name.to_owned(),
            entry_idx,
            workgroup,
            num_workgroups,
            globals,
            wg_storage,
            epoch: AccessEpoch::default(),
            fibers,
            local_names,
            next_fiber: 0,
            steps: 0,
            executed_stmts: 0,
            barriers: 0,
            step_limit,
            stmt_breakpoints: BTreeSet::new(),
            finished: false,
        })
    }

    /// Replace statement-index breakpoints (1-based step index inside the kernel).
    pub fn set_step_breakpoints(&mut self, steps: impl IntoIterator<Item = u64>) {
        self.stmt_breakpoints = steps.into_iter().collect();
    }

    /// Execute one statement on the active invocation and advance cooperatively.
    pub fn step_one(&mut self) -> Result<KernelStepOutcome, OracleError> {
        if self.finished {
            return Ok(KernelStepOutcome::Completed {
                steps: self.steps,
                barriers: self.barriers,
            });
        }
        if self.fibers.iter().all(|df| df.fiber.done) {
            self.epoch.check_races(
                self.module,
                &self.entry_name,
                self.workgroup,
                Some(GpuAddressSpace::WorkGroup),
            )?;
            self.epoch.check_races(
                self.module,
                &self.entry_name,
                self.workgroup,
                Some(GpuAddressSpace::StorageReadWrite),
            )?;
            self.finished = true;
            return Ok(KernelStepOutcome::Completed {
                steps: self.steps,
                barriers: self.barriers,
            });
        }

        // If all non-done invocations are waiting at a barrier, release the barrier epoch.
        if self
            .fibers
            .iter()
            .filter(|df| !df.fiber.done)
            .all(|df| df.waiting_barrier.is_some())
        {
            let mut kind: Option<GpuBarrier> = None;
            for df in &mut self.fibers {
                if df.fiber.done {
                    continue;
                }
                let b = df.waiting_barrier.take().expect("checked waiting at barrier");
                match kind {
                    None => kind = Some(b),
                    Some(prev) if prev == b => {}
                    Some(prev) => {
                        return Err(OracleError::DivergentBarrier {
                            entry: self.entry_name.clone(),
                            workgroup: self.workgroup,
                            detail: format!("invocation {} hit {b:?} while peer hit {prev:?}", df.fiber.inv_id),
                        });
                    }
                }
            }
            if self.fibers.iter().any(|df| df.fiber.done) && kind.is_some() {
                return Err(OracleError::DivergentBarrier {
                    entry: self.entry_name.clone(),
                    workgroup: self.workgroup,
                    detail: "some invocations reached a barrier while others terminated".into(),
                });
            }
            self.barriers += 1;
            match kind.unwrap_or(GpuBarrier::All) {
                GpuBarrier::WorkGroup => {
                    self.epoch.check_races(
                        self.module,
                        &self.entry_name,
                        self.workgroup,
                        Some(GpuAddressSpace::WorkGroup),
                    )?;
                    self.epoch
                        .clear_space(self.module, Some(GpuAddressSpace::WorkGroup));
                }
                GpuBarrier::Storage => {
                    self.epoch.check_races(
                        self.module,
                        &self.entry_name,
                        self.workgroup,
                        Some(GpuAddressSpace::StorageReadWrite),
                    )?;
                    self.epoch
                        .clear_space(self.module, Some(GpuAddressSpace::StorageReadWrite));
                }
                GpuBarrier::All => {
                    self.epoch
                        .check_races(self.module, &self.entry_name, self.workgroup, None)?;
                    self.epoch.clear_space(self.module, None);
                }
                GpuBarrier::Subgroup => {}
            }
        }

        // Advance `next_fiber` to the next runnable invocation.
        let n = self.fibers.len();
        let mut chosen = None;
        for off in 0..n {
            let idx = (self.next_fiber + off) % n;
            if !self.fibers[idx].fiber.done && self.fibers[idx].waiting_barrier.is_none() {
                chosen = Some(idx);
                break;
            }
        }
        let Some(idx) = chosen else {
            return Err(OracleError::Execution(
                "no runnable kernel invocations remain".into(),
            ));
        };
        let inv_id = self.fibers[idx].fiber.inv_id;
        let stmt_desc = peek_stmt_desc(&self.fibers[idx].fiber).unwrap_or_else(|| "done".to_owned());
        let step_result = {
            let mut ctx = ExecCtx {
                module: self.module,
                entry_name: &self.entry_name,
                inv_id,
                globals: &mut self.globals,
                wg_storage: &mut self.wg_storage,
                epoch: &mut self.epoch,
                steps: &mut self.steps,
                step_limit: self.step_limit,
                storage_bindings: HashMap::new(),
            };
            ctx.step_fiber(&mut self.fibers[idx].fiber)?
        };
        self.next_fiber = (idx + 1) % n;
        match step_result {
            FiberStep::Yield(FiberYield::Barrier(b)) => {
                self.fibers[idx].waiting_barrier = Some(b);
                Ok(KernelStepOutcome::Barrier { inv_id, barrier: b })
            }
            FiberStep::Continue | FiberStep::Yield(FiberYield::Done) => {
                self.executed_stmts += 1;
                let hit_breakpoint = self.stmt_breakpoints.contains(&self.executed_stmts);
                Ok(KernelStepOutcome::Stepped {
                    inv_id,
                    stmt_index: self.executed_stmts,
                    hit_breakpoint,
                    stmt_desc,
                })
            }
        }
    }

    /// Run until a step breakpoint hits or the workgroup completes.
    pub fn continue_run(&mut self) -> Result<KernelStepOutcome, OracleError> {
        loop {
            let out = self.step_one()?;
            match out {
                KernelStepOutcome::Stepped {
                    hit_breakpoint: true,
                    ..
                }
                | KernelStepOutcome::Completed { .. } => return Ok(out),
                KernelStepOutcome::Stepped { .. } | KernelStepOutcome::Barrier { .. } => {}
            }
        }
    }

    /// Kernel entry name.
    pub fn entry_name(&self) -> &str {
        &self.entry_name
    }

    /// Dispatched workgroup grid dimensions.
    pub fn num_workgroups(&self) -> [u32; 3] {
        self.num_workgroups
    }

    /// Read-only view of all invocations in the debugged workgroup.
    pub fn invocations(&self) -> Vec<KernelInvocationView> {
        let func = &self.module.functions[self.entry_idx];
        self.fibers
            .iter()
            .map(|df| {
                let f = &df.fiber;
                let params = func
                    .params
                    .iter()
                    .zip(&f.params)
                    .map(|(p, v)| (p.name.clone(), v.clone()))
                    .collect();
                let mut locals: Vec<(String, OracleValue)> = f
                    .locals
                    .iter()
                    .map(|(&id, v)| {
                        let name = self
                            .local_names
                            .get(&id)
                            .cloned()
                            .unwrap_or_else(|| format!("local_{id}"));
                        (name, v.clone())
                    })
                    .collect();
                locals.sort_by(|a, b| a.0.cmp(&b.0));
                KernelInvocationView {
                    inv_id: f.inv_id,
                    local_id: df.local_id,
                    global_id: df.global_id,
                    workgroup: self.workgroup,
                    done: f.done,
                    discarded: f.discarded,
                    returned: f.returned,
                    waiting_barrier: df.waiting_barrier,
                    next_stmt: peek_stmt_desc(f),
                    params,
                    locals,
                    ret_val: f.ret_val.clone(),
                }
            })
            .collect()
    }

    /// Read-only snapshot of storage/uniform globals indexed by global name.
    pub fn globals(&self) -> BTreeMap<String, OracleValue> {
        self.globals
            .iter()
            .map(|(&id, v)| {
                let name = self
                    .module
                    .globals
                    .get(id as usize)
                    .map_or_else(|| format!("global_{id}"), |g| g.name.clone());
                (name, v.clone())
            })
            .collect()
    }

    /// Read-only snapshot of workgroup shared memory indexed by global name.
    pub fn workgroup_storage(&self) -> BTreeMap<String, OracleValue> {
        self.wg_storage
            .iter()
            .map(|(&id, v)| {
                let name = self
                    .module
                    .globals
                    .get(id as usize)
                    .map_or_else(|| format!("wg_{id}"), |g| g.name.clone());
                (name, v.clone())
            })
            .collect()
    }
}
