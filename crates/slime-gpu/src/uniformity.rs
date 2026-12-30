//! Static control-flow uniformity analysis for compute barriers (`E_GPU_DIVERGENT_BARRIER`)
//! and fragment derivatives / implicit-LOD texture samples (`E_GPU_DIVERGENT_DERIVATIVE`).
//!
//! Enforces WebGPU/WGSL uniformity rules across `@gpu(compute)` and `@gpu(fragment)` entry
//! points and any helpers they call:
//! - Compute barrier uniform sources: literals, constants, `@uniform` globals, `WorkgroupId`,
//!   `NumWorkgroups`.
//! - Non-uniform sources: `LocalInvocationId`, `LocalInvocationIndex`, `GlobalInvocationId`,
//!   fragment inputs (`@location`, `@interpolate(flat)`, `@builtin(position)`/`front_facing`),
//!   `@storage` loads, `@workgroup_var` loads, texture reads, and locals assigned inside
//!   non-uniform control flow or from non-uniform expressions.
//! - Divergent `return`, `discard`, `break`, or `continue` taints subsequent control flow
//!   within the enclosing function or loop; loops iterate to a monotone fixed point.
//! - Helper functions are summarized bottom-up over the validated DAG call graph.

use std::collections::{HashMap, HashSet};

use crate::error::{GpuError, GpuErrorKind};
use crate::ir::{
    GpuAddressSpace, GpuBarrier, GpuBuiltin, GpuExpr, GpuFuncId, GpuFunction, GpuIoBinding,
    GpuMathFn, GpuModule, GpuPlaceRoot, GpuSampleMode, GpuSpan, GpuStage, GpuStmt, GpuType,
};

const DERIV_HINT: &str = "hint: compute derivatives in uniform control flow before branching";
const SAMPLE_HINT: &str =
    "hint: use explicit-LOD sample_level or sample_grad inside non-uniform control flow";

#[derive(Clone, Copy, PartialEq, Eq)]
enum UniformityMode {
    Barrier,
    Derivative,
}

/// Parameter dependency set: `non_uniform` or membership in `params` tracks what drives
/// a value or barrier condition.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Dep {
    /// Inherently non-uniform (depends on thread ID, storage, workgroup memory, or texture).
    non_uniform: bool,
    /// Indices of parameters that contribute to this value or barrier condition.
    params: HashSet<u32>,
}

impl Dep {
    fn uniform() -> Self {
        Self::default()
    }

    fn non_uniform() -> Self {
        Self {
            non_uniform: true,
            params: HashSet::new(),
        }
    }

    fn param(idx: u32) -> Self {
        let mut params = HashSet::new();
        params.insert(idx);
        Self {
            non_uniform: false,
            params,
        }
    }

    fn is_uniform(&self) -> bool {
        !self.non_uniform && self.params.is_empty()
    }

    fn merge_from(&mut self, other: &Self) -> bool {
        let before_nu = self.non_uniform;
        let before_len = self.params.len();
        self.non_uniform |= other.non_uniform;
        self.params.extend(other.params.iter().copied());
        self.non_uniform != before_nu || self.params.len() != before_len
    }
}

/// An operation and the helper parameters controlling whether it executes.
#[derive(Clone, Debug)]
struct DerivativeSite {
    condition: Dep,
    span: Option<GpuSpan>,
    label: String,
    hint: &'static str,
}

#[derive(Clone, Debug, Default)]
struct FnSummary {
    contains_barrier: bool,
    /// Condition under which a barrier inside this callee executes.
    barrier_cond: Dep,
    /// Source span of the first barrier inside this callee, if recorded.
    barrier_span: Option<GpuSpan>,
    derivatives: Vec<DerivativeSite>,
    /// Dependency of the return value (if non-unit).
    ret_dep: Dep,
    /// Per-mutable-parameter dependency written into `*param`.
    mut_param_writes: HashMap<u32, Dep>,
}

#[derive(Clone, Debug)]
struct FlowState {
    /// Control-flow uniformity dependency at the current program point.
    cf: Dep,
    /// Local variable uniformity dependencies (absent => uniform).
    locals: HashMap<u32, Dep>,
    /// Dependency of any `return` reached so far in this function.
    ret_cf: Dep,
    /// Whether any `break` may have exited the innermost loop along a path governed by `Dep`.
    break_cf: Dep,
    /// Whether any `continue` may have skipped to the innermost loop's `continuing` block.
    continue_cf: Dep,
    /// True if all paths unconditionally terminated (`return`, `break`, or `continue`).
    terminated: bool,
}

impl FlowState {
    fn new(entry_cf: Dep) -> Self {
        Self {
            cf: entry_cf,
            locals: HashMap::new(),
            ret_cf: Dep::uniform(),
            break_cf: Dep::uniform(),
            continue_cf: Dep::uniform(),
            terminated: false,
        }
    }

    fn join_locals_from(&mut self, other: &HashMap<u32, Dep>) -> bool {
        let mut changed = false;
        for (&id, dep) in other {
            changed |= self.locals.entry(id).or_default().merge_from(dep);
        }
        changed
    }

    fn local_dep(&self, id: u32) -> Dep {
        self.locals.get(&id).cloned().unwrap_or_default()
    }
}

/// Statically verify that every barrier reachable from any `@gpu(compute)` entry point
/// executes in workgroup-uniform control flow.
///
/// Returns `GpuErrorKind::DivergentBarrier` (`E_GPU_DIVERGENT_BARRIER`) on violation.
pub fn validate_barrier_uniformity(module: &GpuModule) -> Result<(), GpuError> {
    let mut visited = vec![false; module.functions.len()];
    let mut order = Vec::with_capacity(module.functions.len());
    for i in 0..module.functions.len() {
        if module.functions[i].stage.is_none() {
            topo_order(module, GpuFuncId(i as u32), &mut visited, &mut order);
        }
    }

    let mut summaries: HashMap<GpuFuncId, FnSummary> = HashMap::new();
    for fid in order {
        let func = &module.functions[fid.0 as usize];
        let summary = analyze_helper(module, fid, func, &summaries, UniformityMode::Barrier)?;
        summaries.insert(fid, summary);
    }

    for (idx, func) in module.functions.iter().enumerate() {
        if func.stage != Some(GpuStage::Compute) {
            continue;
        }
        let fid = GpuFuncId(idx as u32);
        let mut param_deps = Vec::with_capacity(func.params.len());
        for p in &func.params {
            let uniform = match p.binding {
                Some(GpuIoBinding::Builtin(b)) => is_uniform_builtin(b),
                Some(GpuIoBinding::Location(_) | GpuIoBinding::FlatLocation(_)) => false,
                None => !struct_has_non_uniform_builtin(module, &p.ty),
            };
            param_deps.push(if uniform { Dep::uniform() } else { Dep::non_uniform() });
        }
        let mut analyzer = Analyzer::new(
            module,
            fid,
            func,
            &summaries,
            param_deps,
            true,
            UniformityMode::Barrier,
        );
        let mut state = FlowState::new(Dep::uniform());
        analyzer.check_stmts(&func.body, &mut state)?;
    }
    Ok(())
}

/// Statically verify before Naga lowering that every `dpdx`, `dpdy`, `fwidth`, and
/// implicit-LOD `sample` reachable from any `@gpu(fragment)` entry point executes in
/// uniform control flow.
///
/// Returns `GpuErrorKind::DivergentDerivative` (`E_GPU_DIVERGENT_DERIVATIVE`) on violation.
pub fn validate_derivative_uniformity(module: &GpuModule) -> Result<(), GpuError> {
    let mut visited = vec![false; module.functions.len()];
    let mut order = Vec::with_capacity(module.functions.len());
    for i in 0..module.functions.len() {
        if module.functions[i].stage == Some(GpuStage::Fragment) {
            let mut callees = Vec::new();
            collect_callees_stmts(&module.functions[i].body, &mut callees);
            for callee in callees {
                if module.functions.get(callee.0 as usize).is_some_and(|f| f.stage.is_none()) {
                    topo_order(module, callee, &mut visited, &mut order);
                }
            }
        }
    }

    let mut summaries: HashMap<GpuFuncId, FnSummary> = HashMap::new();
    for fid in order {
        let func = &module.functions[fid.0 as usize];
        let summary = analyze_helper(module, fid, func, &summaries, UniformityMode::Derivative)?;
        summaries.insert(fid, summary);
    }

    for (idx, func) in module.functions.iter().enumerate() {
        if func.stage != Some(GpuStage::Fragment) {
            continue;
        }
        let fid = GpuFuncId(idx as u32);
        // All fragment stage inputs vary across pixels/primitives in a 2x2 quad.
        let param_deps = vec![Dep::non_uniform(); func.params.len()];
        let mut analyzer = Analyzer::new(
            module,
            fid,
            func,
            &summaries,
            param_deps,
            true,
            UniformityMode::Derivative,
        );
        let mut state = FlowState::new(Dep::uniform());
        analyzer.check_stmts(&func.body, &mut state)?;
    }
    Ok(())
}

fn is_uniform_builtin(b: GpuBuiltin) -> bool {
    matches!(
        b,
        GpuBuiltin::WorkgroupId
            | GpuBuiltin::NumWorkgroups
            | GpuBuiltin::SubgroupSize
            | GpuBuiltin::NumSubgroups
    )
}

fn struct_has_non_uniform_builtin(module: &GpuModule, ty: &GpuType) -> bool {
    let GpuType::Struct(sid) = ty else {
        return false;
    };
    let Some(def) = module.structs.get(sid.0 as usize) else {
        return true;
    };
    def.fields.iter().any(|f| match f.binding {
        Some(GpuIoBinding::Builtin(b)) => !is_uniform_builtin(b),
        Some(GpuIoBinding::Location(_) | GpuIoBinding::FlatLocation(_)) => true,
        None => false,
    })
}

fn field_builtin_dep(
    module: &GpuModule,
    base: &GpuExpr,
    field_index: u32,
    func: &GpuFunction,
    mode: UniformityMode,
) -> Option<Dep> {
    let GpuExpr::Param(pidx) = base else {
        return None;
    };
    let param = func.params.get(*pidx as usize)?;
    if param.binding.is_some() {
        return None;
    }
    let GpuType::Struct(sid) = param.ty else {
        return None;
    };
    let def = module.structs.get(sid.0 as usize)?;
    let field = def.fields.get(field_index as usize)?;
    match field.binding {
        Some(GpuIoBinding::Builtin(b)) => {
            let uniform = mode == UniformityMode::Barrier && is_uniform_builtin(b);
            Some(if uniform { Dep::uniform() } else { Dep::non_uniform() })
        }
        Some(GpuIoBinding::Location(_) | GpuIoBinding::FlatLocation(_)) => Some(Dep::non_uniform()),
        None => None,
    }
}

fn analyze_helper(
    module: &GpuModule,
    fid: GpuFuncId,
    func: &GpuFunction,
    summaries: &HashMap<GpuFuncId, FnSummary>,
    mode: UniformityMode,
) -> Result<FnSummary, GpuError> {
    let param_deps = (0..func.params.len())
        .map(|i| {
            if module.storage_param_space(fid, i as u32).is_some() {
                Dep::non_uniform()
            } else {
                Dep::param(i as u32)
            }
        })
        .collect();
    let mut analyzer = Analyzer::new(module, fid, func, summaries, param_deps, false, mode);
    let mut state = FlowState::new(Dep::uniform());
    let contains_barrier = analyzer.check_stmts(&func.body, &mut state)?;
    if mode == UniformityMode::Barrier && contains_barrier && analyzer.barrier_cond.non_uniform {
        return Err(divergent_barrier_error(
            &func.name,
            "barrier inside helper depends on non-uniform control flow or data",
            analyzer.barrier_span,
        ));
    }
    Ok(FnSummary {
        contains_barrier,
        barrier_cond: analyzer.barrier_cond,
        barrier_span: analyzer.barrier_span,
        derivatives: analyzer.derivatives,
        ret_dep: analyzer.ret_dep,
        mut_param_writes: analyzer.mut_param_writes,
    })
}

fn divergent_barrier_error(func_name: &str, detail: &str, span: Option<GpuSpan>) -> GpuError {
    GpuError::with_context(GpuErrorKind::DivergentBarrier, func_name, detail).with_span(span)
}

fn divergent_derivative_error(func_name: &str, detail: &str, span: Option<GpuSpan>) -> GpuError {
    GpuError::with_context(GpuErrorKind::DivergentDerivative, func_name, detail).with_span(span)
}

fn barrier_label(b: GpuBarrier) -> &'static str {
    match b {
        GpuBarrier::WorkGroup => "workgroup_barrier()",
        GpuBarrier::Storage => "storage_barrier()",
        GpuBarrier::All => "barrier()",
        GpuBarrier::Subgroup => "subgroup_barrier()",
    }
}

struct Analyzer<'a> {
    module: &'a GpuModule,
    fid: GpuFuncId,
    func: &'a GpuFunction,
    summaries: &'a HashMap<GpuFuncId, FnSummary>,
    param_deps: Vec<Dep>,
    is_entry: bool,
    mode: UniformityMode,
    barrier_cond: Dep,
    barrier_span: Option<GpuSpan>,
    deriv_cond: Dep,
    derivatives: Vec<DerivativeSite>,
    mut_param_writes: HashMap<u32, Dep>,
    ret_dep: Dep,
}

impl<'a> Analyzer<'a> {
    fn new(
        module: &'a GpuModule,
        fid: GpuFuncId,
        func: &'a GpuFunction,
        summaries: &'a HashMap<GpuFuncId, FnSummary>,
        param_deps: Vec<Dep>,
        is_entry: bool,
        mode: UniformityMode,
    ) -> Self {
        Self {
            module,
            fid,
            func,
            summaries,
            param_deps,
            is_entry,
            mode,
            barrier_cond: Dep::uniform(),
            barrier_span: None,
            deriv_cond: Dep::uniform(),
            derivatives: Vec::new(),
            mut_param_writes: HashMap::new(),
            ret_dep: Dep::uniform(),
        }
    }

    fn check_barrier(
        &mut self,
        state: &FlowState,
        label: &str,
        span: Option<GpuSpan>,
    ) -> Result<(), GpuError> {
        if self.mode != UniformityMode::Barrier {
            return Ok(());
        }
        if self.is_entry && !state.cf.is_uniform() {
            return Err(divergent_barrier_error(
                &self.func.name,
                &format!("{label} must execute in uniform control flow"),
                span,
            ));
        }
        if !self.is_entry && state.cf.non_uniform {
            return Err(divergent_barrier_error(
                &self.func.name,
                &format!("{label} inside helper executes in non-uniform control flow"),
                span,
            ));
        }
        if self.barrier_span.is_none() {
            self.barrier_span = span;
        }
        self.barrier_cond.merge_from(&state.cf);
        Ok(())
    }

    fn check_derivative(
        &mut self,
        state: &FlowState,
        label: &str,
        hint: &'static str,
        span: Option<GpuSpan>,
    ) -> Result<(), GpuError> {
        if self.mode != UniformityMode::Derivative {
            return Ok(());
        }
        let fallback = || self.module.func_span(self.fid);
        if self.is_entry && !state.cf.is_uniform() {
            return Err(divergent_derivative_error(
                &self.func.name,
                &format!("{label} must execute in uniform control flow; {hint}"),
                span.or_else(fallback),
            ));
        }
        if !self.is_entry && state.cf.non_uniform {
            return Err(divergent_derivative_error(
                &self.func.name,
                &format!("{label} inside helper executes in non-uniform control flow; {hint}"),
                span.or_else(fallback),
            ));
        }
        // Retain the first site for a divergent call and the first site affected
        // by each parameter. This bounds summary size even for deep call graphs.
        if !self.is_entry && (self.deriv_cond.merge_from(&state.cf) || self.derivatives.is_empty()) {
            self.derivatives.push(DerivativeSite {
                condition: state.cf.clone(),
                span,
                label: label.to_owned(),
                hint,
            });
        }
        Ok(())
    }

    fn check_stmts(&mut self, stmts: &[GpuStmt], state: &mut FlowState) -> Result<bool, GpuError> {
        let mut saw_barrier = false;
        for stmt in stmts {
            if state.terminated {
                break;
            }
            match stmt {
                GpuStmt::Let { id, init, .. } => {
                    let (mut dep, b) = self.eval_expr(init, state)?;
                    saw_barrier |= b;
                    dep.merge_from(&state.cf);
                    state.locals.insert(*id, dep);
                }
                GpuStmt::Assign { target, value } => {
                    let (mut val_dep, mut b) = self.eval_expr(value, state)?;
                    for proj in &target.projections {
                        if let crate::ir::GpuPlaceProj::Index(idx) = proj {
                            let (idx_dep, ib) = self.eval_expr(idx, state)?;
                            b |= ib;
                            val_dep.merge_from(&idx_dep);
                        }
                    }
                    saw_barrier |= b;
                    val_dep.merge_from(&state.cf);
                    match target.root {
                        GpuPlaceRoot::Local(id) => {
                            state.locals.entry(id).or_default().merge_from(&val_dep);
                        }
                        GpuPlaceRoot::Param(pidx) => {
                            self.mut_param_writes
                                .entry(pidx)
                                .or_default()
                                .merge_from(&val_dep);
                            if let Some(pd) = self.param_deps.get_mut(pidx as usize) {
                                pd.merge_from(&val_dep);
                            }
                        }
                        GpuPlaceRoot::Global(_) => {}
                    }
                }
                GpuStmt::If {
                    cond,
                    then_body,
                    else_body,
                } => {
                    let (cond_dep, cb) = self.eval_expr(cond, state)?;
                    saw_barrier |= cb;

                    let mut branch_cf = state.cf.clone();
                    branch_cf.merge_from(&cond_dep);

                    let mut then_state = FlowState {
                        cf: branch_cf.clone(),
                        locals: state.locals.clone(),
                        ret_cf: Dep::uniform(),
                        break_cf: Dep::uniform(),
                        continue_cf: Dep::uniform(),
                        terminated: false,
                    };
                    let mut else_state = FlowState {
                        cf: branch_cf,
                        locals: state.locals.clone(),
                        ret_cf: Dep::uniform(),
                        break_cf: Dep::uniform(),
                        continue_cf: Dep::uniform(),
                        terminated: false,
                    };
                    saw_barrier |= self.check_stmts(then_body, &mut then_state)?;
                    saw_barrier |= self.check_stmts(else_body, &mut else_state)?;
                    merge_branch_states(state, &cond_dep, &then_state, &else_state);
                }
                GpuStmt::Loop { body, continuing } => {
                    saw_barrier |= self.check_loop(None, body, continuing, state)?;
                }
                GpuStmt::For {
                    init,
                    cond,
                    step,
                    body,
                } => {
                    if let Some(init_stmt) = init {
                        saw_barrier |= self.check_stmts(std::slice::from_ref(init_stmt.as_ref()), state)?;
                    }
                    let cont = step.as_deref().map(std::slice::from_ref).unwrap_or(&[]);
                    saw_barrier |= self.check_loop(Some(cond), body, cont, state)?;
                }
                GpuStmt::Break => {
                    state.break_cf.merge_from(&state.cf);
                    state.terminated = true;
                }
                GpuStmt::Continue => {
                    state.continue_cf.merge_from(&state.cf);
                    state.terminated = true;
                }
                GpuStmt::Return(expr) => {
                    if let Some(e) = expr {
                        let (mut dep, b) = self.eval_expr(e, state)?;
                        saw_barrier |= b;
                        dep.merge_from(&state.cf);
                        self.ret_dep.merge_from(&dep);
                    }
                    state.ret_cf.merge_from(&state.cf);
                    state.terminated = true;
                }
                GpuStmt::Discard => {
                    state.ret_cf.merge_from(&state.cf);
                    state.terminated = true;
                }
                GpuStmt::Barrier { barrier, span } => {
                    self.check_barrier(state, barrier_label(*barrier), *span)?;
                    saw_barrier = true;
                }
                GpuStmt::Expr(GpuExpr::Barrier(b)) => {
                    self.check_barrier(state, barrier_label(*b), None)?;
                    saw_barrier = true;
                }
                GpuStmt::Expr(expr) => {
                    let (_, b) = self.eval_expr(expr, state)?;
                    saw_barrier |= b;
                }
                GpuStmt::Atomic { target, value, compare, result_local, .. } => {
                    for proj in &target.projections {
                        if let crate::ir::GpuPlaceProj::Index(idx) = proj {
                            let (_, b) = self.eval_expr(idx, state)?;
                            saw_barrier |= b;
                        }
                    }
                    let (_, b) = self.eval_expr(value, state)?;
                    saw_barrier |= b;
                    if let Some(c) = compare {
                        let (_, bc) = self.eval_expr(c, state)?;
                        saw_barrier |= bc;
                    }
                    if let Some(id) = result_local {
                        state.locals.insert(*id, Dep::non_uniform());
                    }
                }
                GpuStmt::TextureStore { texture, coord, value } => {
                    let (_, b1) = self.eval_expr(texture, state)?;
                    let (_, b2) = self.eval_expr(coord, state)?;
                    let (_, b3) = self.eval_expr(value, state)?;
                    saw_barrier |= b1 || b2 || b3;
                }
                GpuStmt::SubgroupBallot { predicate, result_local } => {
                    if let Some(p) = predicate {
                        let (_, b) = self.eval_expr(p, state)?;
                        saw_barrier |= b;
                    }
                    state.locals.insert(*result_local, Dep::non_uniform());
                }
                GpuStmt::SubgroupCollective { value, result_local, .. } => {
                    let (_, b) = self.eval_expr(value, state)?;
                    saw_barrier |= b;
                    state.locals.insert(*result_local, Dep::non_uniform());
                }
                GpuStmt::SubgroupShuffle { value, lane_or_mask, result_local, .. } => {
                    let (_, b) = self.eval_expr(value, state)?;
                    saw_barrier |= b;
                    if let Some(l) = lane_or_mask {
                        let (_, bl) = self.eval_expr(l, state)?;
                        saw_barrier |= bl;
                    }
                    state.locals.insert(*result_local, Dep::non_uniform());
                }
                GpuStmt::MatrixUnitMulAdd { dst, a, b, c, .. } => {
                    for place in [dst, a, b, c] {
                        for proj in &place.projections {
                            if let crate::ir::GpuPlaceProj::Index(idx) = proj {
                                let (_, bi) = self.eval_expr(idx, state)?;
                                saw_barrier |= bi;
                            }
                        }
                    }
                }
            }
        }
        Ok(saw_barrier)
    }

    fn check_loop(
        &mut self,
        cond: Option<&GpuExpr>,
        body: &[GpuStmt],
        continuing: &[GpuStmt],
        outer: &mut FlowState,
    ) -> Result<bool, GpuError> {
        let saved_cf = outer.cf.clone();
        let mut iter_cf = outer.cf.clone();
        let mut locals = outer.locals.clone();
        let mut ret_cf = Dep::uniform();
        let mut saw_barrier = false;

        loop {
            let mut body_state = FlowState {
                cf: iter_cf.clone(),
                locals: locals.clone(),
                ret_cf: Dep::uniform(),
                break_cf: Dep::uniform(),
                continue_cf: Dep::uniform(),
                terminated: false,
            };

            if let Some(c) = cond {
                let mut cond_state = body_state.clone();
                let (cond_dep, cb) = self.eval_expr(c, &mut cond_state)?;
                body_state = cond_state;
                saw_barrier |= cb;
                body_state.cf.merge_from(&cond_dep);
                body_state.break_cf.merge_from(&body_state.cf);
            }

            saw_barrier |= self.check_stmts(body, &mut body_state)?;

            // Continuing block runs for surviving threads and threads that executed `continue`.
            let mut cont_cf = if body_state.terminated {
                body_state.continue_cf.clone()
            } else {
                let mut c = body_state.cf.clone();
                c.merge_from(&body_state.continue_cf);
                c
            };
            let mut cont_state = FlowState {
                cf: cont_cf.clone(),
                locals: body_state.locals.clone(),
                ret_cf: Dep::uniform(),
                break_cf: Dep::uniform(),
                continue_cf: Dep::uniform(),
                terminated: false,
            };
            saw_barrier |= self.check_stmts(continuing, &mut cont_state)?;

            let mut changed = false;
            for (&id, dep) in &cont_state.locals {
                changed |= locals.entry(id).or_default().merge_from(dep);
            }
            changed |= ret_cf.merge_from(&body_state.ret_cf);
            changed |= ret_cf.merge_from(&cont_state.ret_cf);

            // If any break/continue/return depended on non-uniform control flow, the next
            // iteration runs on only a subset of the workgroup.
            if !body_state.break_cf.is_uniform() {
                changed |= iter_cf.merge_from(&body_state.break_cf);
            }
            if !cont_state.break_cf.is_uniform() {
                changed |= iter_cf.merge_from(&cont_state.break_cf);
            }
            if !body_state.continue_cf.is_uniform() {
                cont_cf.merge_from(&body_state.continue_cf);
                changed |= iter_cf.merge_from(&cont_cf);
            }
            if !ret_cf.is_uniform() {
                changed |= iter_cf.merge_from(&ret_cf);
            }

            // Also propagate a uniform `For` condition back into the next iteration check.
            if cond.is_some() && !body_state.cf.is_uniform() && !body_state.break_cf.is_uniform() {
                changed |= iter_cf.merge_from(&body_state.cf);
            }

            if !changed {
                break;
            }
        }

        outer.join_locals_from(&locals);
        outer.ret_cf.merge_from(&ret_cf);
        // Structured control flow reconverges after a loop unless some thread returned.
        outer.cf = saved_cf;
        if !ret_cf.is_uniform() {
            outer.cf.merge_from(&ret_cf);
        }
        Ok(saw_barrier)
    }

    fn eval_expr(&mut self, expr: &GpuExpr, state: &mut FlowState) -> Result<(Dep, bool), GpuError> {
        self.eval_at(expr, state, None)
    }

    fn eval_at(
        &mut self,
        expr: &GpuExpr,
        state: &mut FlowState,
        span: Option<GpuSpan>,
    ) -> Result<(Dep, bool), GpuError> {
        match expr {
            GpuExpr::Located { span, expr } => self.eval_at(expr, state, Some(*span)),
            GpuExpr::Literal(_) | GpuExpr::Const(_) => Ok((Dep::uniform(), false)),
            GpuExpr::Param(idx) => {
                let dep = self.param_deps.get(*idx as usize).cloned().unwrap_or_else(Dep::non_uniform);
                Ok((dep, false))
            }
            GpuExpr::Local(id) => Ok((state.local_dep(*id), false)),
            GpuExpr::Global(gid) => {
                let uniform = matches!(
                    self.module.globals.get(gid.0 as usize).map(|g| g.space),
                    Some(GpuAddressSpace::Uniform)
                );
                Ok((if uniform { Dep::uniform() } else { Dep::non_uniform() }, false))
            }
            GpuExpr::Field { base, index } => {
                if let Some(dep) = field_builtin_dep(self.module, base, *index, self.func, self.mode) {
                    return Ok((dep, false));
                }
                self.eval_expr(base, state)
            }
            GpuExpr::Swizzle { base, .. }
            | GpuExpr::Unary { expr: base, .. }
            | GpuExpr::Cast { expr: base, .. }
            | GpuExpr::Bitcast { expr: base, .. } => self.eval_expr(base, state),
            GpuExpr::Index { base, index } => {
                let (mut d, b1) = self.eval_expr(base, state)?;
                let (id, b2) = self.eval_expr(index, state)?;
                d.merge_from(&id);
                Ok((d, b1 || b2))
            }
            GpuExpr::Binary { lhs, rhs, .. } => {
                let (mut d, b1) = self.eval_expr(lhs, state)?;
                let (rd, b2) = self.eval_expr(rhs, state)?;
                d.merge_from(&rd);
                Ok((d, b1 || b2))
            }
            GpuExpr::Select {
                cond,
                then_val,
                else_val,
            } => {
                let (mut d, b1) = self.eval_expr(cond, state)?;
                let (td, b2) = self.eval_expr(then_val, state)?;
                let (ed, b3) = self.eval_expr(else_val, state)?;
                d.merge_from(&td);
                d.merge_from(&ed);
                Ok((d, b1 || b2 || b3))
            }
            GpuExpr::VectorCompose { args, .. }
            | GpuExpr::ArrayCompose { args, .. }
            | GpuExpr::StructCompose { args, .. } => self.eval_list(args, state),
            GpuExpr::Math { func: math_fn, args } => {
                if matches!(math_fn, GpuMathFn::Dpdx | GpuMathFn::Dpdy | GpuMathFn::Fwidth) {
                    self.check_derivative(state, &format!("{math_fn:?}"), DERIV_HINT, span)?;
                }
                self.eval_list(args, state)
            }
            GpuExpr::MatrixCompose { columns, .. } => self.eval_list(columns, state),
            GpuExpr::IfElse {
                cond,
                then_body,
                then_value,
                else_body,
                else_value,
                ..
            } => {
                let (mut d, mut b) = self.eval_expr(cond, state)?;
                let mut branch_cf = state.cf.clone();
                branch_cf.merge_from(&d);
                let mut ts = FlowState::new(branch_cf.clone());
                ts.locals = state.locals.clone();
                b |= self.check_stmts(then_body, &mut ts)?;
                if !ts.terminated {
                    let (tv, tb) = self.eval_expr(then_value, &mut ts)?;
                    b |= tb;
                    d.merge_from(&tv);
                }
                let mut es = FlowState::new(branch_cf);
                es.locals = state.locals.clone();
                b |= self.check_stmts(else_body, &mut es)?;
                if !es.terminated {
                    let (ev, eb) = self.eval_expr(else_value, &mut es)?;
                    b |= eb;
                    d.merge_from(&ev);
                }
                merge_branch_states(state, &d, &ts, &es);
                Ok((d, b))
            }
            GpuExpr::Sample { mode, args, .. } => {
                if *mode == GpuSampleMode::Auto {
                    self.check_derivative(state, "implicit-LOD sample", SAMPLE_HINT, span)?;
                }
                let (_, b) = self.eval_list(args, state)?;
                Ok((Dep::non_uniform(), b))
            }
            GpuExpr::Load { coord, level, .. } => {
                let (_, b1) = self.eval_expr(coord, state)?;
                let (_, b2) = self.eval_expr(level, state)?;
                Ok((Dep::non_uniform(), b1 || b2))
            }
            GpuExpr::Call { func: callee, args } => {
                let mut arg_deps = Vec::with_capacity(args.len());
                let mut saw_barrier = false;
                for a in args {
                    let (d, b) = self.eval_expr(a, state)?;
                    arg_deps.push(d);
                    saw_barrier |= b;
                }
                let Some(summary) = self.summaries.get(callee) else {
                    return Ok((Dep::non_uniform(), saw_barrier));
                };
                if summary.contains_barrier {
                    let mut cond = state.cf.clone();
                    if summary.barrier_cond.non_uniform {
                        cond.non_uniform = true;
                    }
                    for &pidx in &summary.barrier_cond.params {
                        if let Some(ad) = arg_deps.get(pidx as usize) {
                            cond.merge_from(ad);
                        }
                    }
                    let temp_state = FlowState::new(cond);
                    let callee_name = &self.module.functions[callee.0 as usize].name;
                    self.check_barrier(
                        &temp_state,
                        &format!("call to `{callee_name}` (contains barrier)"),
                        summary.barrier_span,
                    )?;
                    saw_barrier = self.mode == UniformityMode::Barrier;
                }
                for site in &summary.derivatives {
                    let mut cond = state.cf.clone();
                    for &pidx in &site.condition.params {
                        if let Some(ad) = arg_deps.get(pidx as usize) {
                            cond.merge_from(ad);
                        }
                    }
                    let callee_name = &self.module.functions[callee.0 as usize].name;
                    self.check_derivative(
                        &FlowState::new(cond),
                        &format!("call to `{callee_name}` ({})", site.label),
                        site.hint,
                        site.span,
                    )?;
                }
                for (&mut_pidx, write_dep) in &summary.mut_param_writes {
                    let mut combined = state.cf.clone();
                    combined.non_uniform |= write_dep.non_uniform;
                    for &src_pidx in &write_dep.params {
                        if let Some(ad) = arg_deps.get(src_pidx as usize) {
                            combined.merge_from(ad);
                        }
                    }
                    if let Some(target_arg) = args.get(mut_pidx as usize) {
                        if let Some(local_id) = root_local_id(target_arg) {
                            state.locals.entry(local_id).or_default().merge_from(&combined);
                        } else if let Some(param_id) = root_param_id(target_arg) {
                            self.mut_param_writes.entry(param_id).or_default().merge_from(&combined);
                            if let Some(pd) = self.param_deps.get_mut(param_id as usize) {
                                pd.merge_from(&combined);
                            }
                        }
                    }
                }
                let mut ret = Dep {
                    non_uniform: summary.ret_dep.non_uniform,
                    params: HashSet::new(),
                };
                for &pidx in &summary.ret_dep.params {
                    if let Some(ad) = arg_deps.get(pidx as usize) {
                        ret.merge_from(ad);
                    }
                }
                Ok((ret, saw_barrier))
            }
            GpuExpr::Barrier(b) => {
                self.check_barrier(state, barrier_label(*b), None)?;
                Ok((Dep::uniform(), true))
            }
        }
    }

    fn eval_list(&mut self, args: &[GpuExpr], state: &mut FlowState) -> Result<(Dep, bool), GpuError> {
        let mut combined = Dep::uniform();
        let mut saw_barrier = false;
        for a in args {
            let (d, b) = self.eval_expr(a, state)?;
            combined.merge_from(&d);
            saw_barrier |= b;
        }
        Ok((combined, saw_barrier))
    }
}

fn merge_branch_states(
    state: &mut FlowState,
    cond_dep: &Dep,
    then_state: &FlowState,
    else_state: &FlowState,
) {
    state.join_locals_from(&then_state.locals);
    state.join_locals_from(&else_state.locals);

    let then_exited = then_state.terminated
        || !then_state.ret_cf.is_uniform()
        || !then_state.break_cf.is_uniform()
        || !then_state.continue_cf.is_uniform();
    let else_exited = else_state.terminated
        || !else_state.ret_cf.is_uniform()
        || !else_state.break_cf.is_uniform()
        || !else_state.continue_cf.is_uniform();

    state.ret_cf.merge_from(&then_state.ret_cf);
    state.ret_cf.merge_from(&else_state.ret_cf);
    state.break_cf.merge_from(&then_state.break_cf);
    state.break_cf.merge_from(&else_state.break_cf);
    state.continue_cf.merge_from(&then_state.continue_cf);
    state.continue_cf.merge_from(&else_state.continue_cf);

    if then_state.terminated && else_state.terminated {
        state.terminated = true;
    } else if then_exited || else_exited {
        if !cond_dep.is_uniform() {
            state.cf.merge_from(cond_dep);
        }
        if !then_state.ret_cf.is_uniform() || !else_state.ret_cf.is_uniform() {
            state.cf.merge_from(&then_state.ret_cf);
            state.cf.merge_from(&else_state.ret_cf);
        }
        if !then_state.break_cf.is_uniform() || !else_state.break_cf.is_uniform() {
            state.cf.merge_from(&then_state.break_cf);
            state.cf.merge_from(&else_state.break_cf);
        }
        if !then_state.continue_cf.is_uniform() || !else_state.continue_cf.is_uniform() {
            state.cf.merge_from(&then_state.continue_cf);
            state.cf.merge_from(&else_state.continue_cf);
        }
    }
}

fn root_local_id(expr: &GpuExpr) -> Option<u32> {
    match expr {
        GpuExpr::Local(id) => Some(*id),
        GpuExpr::Field { base, .. } | GpuExpr::Index { base, .. } => root_local_id(base),
        _ => None,
    }
}

fn root_param_id(expr: &GpuExpr) -> Option<u32> {
    match expr {
        GpuExpr::Param(id) => Some(*id),
        GpuExpr::Field { base, .. } | GpuExpr::Index { base, .. } => root_param_id(base),
        _ => None,
    }
}

fn topo_order(
    module: &GpuModule,
    fid: GpuFuncId,
    visited: &mut [bool],
    order: &mut Vec<GpuFuncId>,
) {
    let idx = fid.0 as usize;
    if visited[idx] {
        return;
    }
    visited[idx] = true;
    let mut callees = Vec::new();
    collect_callees_stmts(&module.functions[idx].body, &mut callees);
    for callee in callees {
        if let Some(cf) = module.functions.get(callee.0 as usize) {
            if cf.stage.is_none() {
                topo_order(module, callee, visited, order);
            }
        }
    }
    order.push(fid);
}

fn collect_callees_stmts(stmts: &[GpuStmt], out: &mut Vec<GpuFuncId>) {
    for stmt in stmts {
        match stmt {
            GpuStmt::Let { init, .. } | GpuStmt::Expr(init) | GpuStmt::Return(Some(init)) => {
                collect_callees_expr(init, out);
            }
            GpuStmt::Assign { target, value } => {
                for proj in &target.projections {
                    if let crate::ir::GpuPlaceProj::Index(idx) = proj {
                        collect_callees_expr(idx, out);
                    }
                }
                collect_callees_expr(value, out);
            }
            GpuStmt::If {
                cond,
                then_body,
                else_body,
            } => {
                collect_callees_expr(cond, out);
                collect_callees_stmts(then_body, out);
                collect_callees_stmts(else_body, out);
            }
            GpuStmt::Loop { body, continuing } => {
                collect_callees_stmts(body, out);
                collect_callees_stmts(continuing, out);
            }
            GpuStmt::For {
                init,
                cond,
                step,
                body,
            } => {
                if let Some(i) = init {
                    collect_callees_stmts(std::slice::from_ref(i.as_ref()), out);
                }
                collect_callees_expr(cond, out);
                if let Some(s) = step {
                    collect_callees_stmts(std::slice::from_ref(s.as_ref()), out);
                }
                collect_callees_stmts(body, out);
            }
            GpuStmt::Atomic { target, value, compare, .. } => {
                for proj in &target.projections {
                    if let crate::ir::GpuPlaceProj::Index(idx) = proj {
                        collect_callees_expr(idx, out);
                    }
                }
                collect_callees_expr(value, out);
                if let Some(c) = compare {
                    collect_callees_expr(c, out);
                }
            }
            GpuStmt::TextureStore { texture, coord, value } => {
                collect_callees_expr(texture, out);
                collect_callees_expr(coord, out);
                collect_callees_expr(value, out);
            }
            GpuStmt::SubgroupBallot { predicate, .. } => {
                if let Some(p) = predicate {
                    collect_callees_expr(p, out);
                }
            }
            GpuStmt::SubgroupCollective { value, .. } => collect_callees_expr(value, out),
            GpuStmt::SubgroupShuffle { value, lane_or_mask, .. } => {
                collect_callees_expr(value, out);
                if let Some(l) = lane_or_mask {
                    collect_callees_expr(l, out);
                }
            }
            GpuStmt::MatrixUnitMulAdd { dst, a, b, c, .. } => {
                for place in [dst, a, b, c] {
                    for proj in &place.projections {
                        if let crate::ir::GpuPlaceProj::Index(idx) = proj {
                            collect_callees_expr(idx, out);
                        }
                    }
                }
            }
            GpuStmt::Return(None)
            | GpuStmt::Break
            | GpuStmt::Continue
            | GpuStmt::Discard
            | GpuStmt::Barrier { .. } => {}
        }
    }
}

fn collect_callees_expr(expr: &GpuExpr, out: &mut Vec<GpuFuncId>) {
    match expr {
        GpuExpr::Call { func, args } => {
            out.push(*func);
            for a in args {
                collect_callees_expr(a, out);
            }
        }
        GpuExpr::VectorCompose { args, .. }
        | GpuExpr::ArrayCompose { args, .. }
        | GpuExpr::StructCompose { args, .. }
        | GpuExpr::Math { args, .. }
        | GpuExpr::Sample { args, .. } => {
            for a in args {
                collect_callees_expr(a, out);
            }
        }
        GpuExpr::Load { coord, level, .. } => {
            collect_callees_expr(coord, out);
            collect_callees_expr(level, out);
        }
        GpuExpr::IfElse {
            cond,
            then_body,
            then_value,
            else_body,
            else_value,
            ..
        } => {
            collect_callees_expr(cond, out);
            collect_callees_stmts(then_body, out);
            collect_callees_expr(then_value, out);
            collect_callees_stmts(else_body, out);
            collect_callees_expr(else_value, out);
        }
        GpuExpr::MatrixCompose { columns, .. } => {
            for c in columns {
                collect_callees_expr(c, out);
            }
        }
        GpuExpr::Field { base, .. }
        | GpuExpr::Swizzle { base, .. }
        | GpuExpr::Unary { expr: base, .. }
        | GpuExpr::Located { expr: base, .. }
        | GpuExpr::Cast { expr: base, .. }
        | GpuExpr::Bitcast { expr: base, .. } => collect_callees_expr(base, out),
        GpuExpr::Index { base, index } => {
            collect_callees_expr(base, out);
            collect_callees_expr(index, out);
        }
        GpuExpr::Binary { lhs, rhs, .. } => {
            collect_callees_expr(lhs, out);
            collect_callees_expr(rhs, out);
        }
        GpuExpr::Select {
            cond,
            then_val,
            else_val,
        } => {
            collect_callees_expr(cond, out);
            collect_callees_expr(then_val, out);
            collect_callees_expr(else_val, out);
        }
        GpuExpr::Literal(_)
        | GpuExpr::Param(_)
        | GpuExpr::Local(_)
        | GpuExpr::Global(_)
        | GpuExpr::Const(_)
        | GpuExpr::Barrier(_) => {}
    }
}
