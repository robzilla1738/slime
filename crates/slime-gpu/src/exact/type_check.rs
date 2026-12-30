//! Static `@within(ulps)` tolerance checker enforcing exactness boundaries in `GpuModule`.
//!
//! Lattice rule: `Exact` (0 ULP) <= `WithinUlps(1)` <= `WithinUlps(2)` <= ...
//! - Exact values may flow freely into any `@within(k)` context.
//! - Inexact values (`WithinUlps(k)` with `k > 0`) MUST NOT flow into an exact sink
//!   (exact function return, exact parameter, exact local, exact storage output) or
//!   into a narrower `@within(m)` context with `m < k`. Any violation fails with
//!   [`GpuErrorKind::PrecisionLoss`] (`E_GPU_PRECISION_LOSS`).

use std::collections::BTreeMap;

use crate::error::{GpuError, GpuErrorKind};
use crate::exact::precision::FloatPrecision;
use crate::ir::{
    GpuExpr, GpuFuncId, GpuFunction, GpuGlobalId, GpuModule, GpuPlaceRoot, GpuStmt,
};

/// Declared `@within(ulps)` contracts attached to a [`GpuModule`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PrecisionAnnotations {
    /// Per-function maximum allowed ULP tolerance (default: `Exact`).
    pub fn_precision: BTreeMap<GpuFuncId, FloatPrecision>,
    /// Per-parameter declared tolerance `(func_id, param_idx)` (default: `Exact`).
    pub param_precision: BTreeMap<(GpuFuncId, usize), FloatPrecision>,
    /// Per-global storage/uniform precision contract (default: `Exact`).
    pub global_precision: BTreeMap<GpuGlobalId, FloatPrecision>,
    /// Per-local declared tolerance `(func_id, local_id)` (default: inferred, never wider than fn).
    pub local_precision: BTreeMap<(GpuFuncId, u32), FloatPrecision>,
    /// Optional explicit return tolerance when narrower or wider than `fn_precision`.
    pub return_precision: BTreeMap<GpuFuncId, FloatPrecision>,
}

impl PrecisionAnnotations {
    /// Effective precision contract for a function's operations.
    pub fn fn_mode(&self, fid: GpuFuncId) -> FloatPrecision {
        self.fn_precision
            .get(&fid)
            .copied()
            .unwrap_or(FloatPrecision::Exact)
    }

    /// Expected precision of parameter `idx` of function `fid`.
    pub fn param_mode(&self, fid: GpuFuncId, idx: usize) -> FloatPrecision {
        self.param_precision
            .get(&(fid, idx))
            .copied()
            .unwrap_or(FloatPrecision::Exact)
    }

    /// Expected precision of storage/uniform global `gid`.
    pub fn global_mode(&self, gid: GpuGlobalId) -> FloatPrecision {
        self.global_precision
            .get(&gid)
            .copied()
            .unwrap_or(FloatPrecision::Exact)
    }

    /// Required precision of function `fid`'s return value.
    pub fn return_mode(&self, fid: GpuFuncId) -> FloatPrecision {
        self.return_precision
            .get(&fid)
            .copied()
            .unwrap_or_else(|| self.fn_mode(fid))
    }

    /// True if any function, parameter, global, local, or return declares `@within(k)` (`k > 0`).
    pub fn has_any_inexact(&self) -> bool {
        self.fn_precision.values().any(|p| p.max_ulps() > 0)
            || self.param_precision.values().any(|p| p.max_ulps() > 0)
            || self.global_precision.values().any(|p| p.max_ulps() > 0)
            || self.local_precision.values().any(|p| p.max_ulps() > 0)
            || self.return_precision.values().any(|p| p.max_ulps() > 0)
    }
}

/// Validate that no inexact `@within(ulps)` value escapes into an exact or tighter sink.
pub fn validate_precision_flow(
    module: &GpuModule,
    annotations: &PrecisionAnnotations,
) -> Result<(), GpuError> {
    for (idx, func) in module.functions.iter().enumerate() {
        let fid = GpuFuncId(idx as u32);
        let mut checker = FnPrecisionChecker {
            module,
            annotations,
            fid,
            func,
            locals: BTreeMap::new(),
        };
        checker.check_stmts(&func.body)?;
    }
    Ok(())
}

struct FnPrecisionChecker<'a> {
    module: &'a GpuModule,
    annotations: &'a PrecisionAnnotations,
    fid: GpuFuncId,
    func: &'a GpuFunction,
    locals: BTreeMap<u32, FloatPrecision>,
}

impl FnPrecisionChecker<'_> {
    fn check_flow(
        &self,
        actual: FloatPrecision,
        required: FloatPrecision,
        sink: &str,
    ) -> Result<(), GpuError> {
        if !actual.can_flow_into(required) {
            return Err(GpuError::with_context(
                GpuErrorKind::PrecisionLoss,
                &self.func.name,
                format!(
                    "inexact value ({actual}) cannot flow into {sink} requiring {required}"
                ),
            )
            .with_span(self.module.func_span(self.fid)));
        }
        Ok(())
    }

    fn check_stmts(&mut self, stmts: &[GpuStmt]) -> Result<(), GpuError> {
        for stmt in stmts {
            match stmt {
                GpuStmt::Let { id, init, .. } => {
                    let val_p = self.infer_expr(init)?;
                    let declared = self.annotations.local_precision.get(&(self.fid, *id)).copied();
                    if let Some(req) = declared {
                        self.check_flow(val_p, req, &format!("local `_{id}`"))?;
                        self.locals.insert(*id, req);
                    } else {
                        self.locals.insert(*id, val_p);
                    }
                }
                GpuStmt::Assign { target, value } => {
                    for proj in &target.projections {
                        if let crate::ir::GpuPlaceProj::Index(idx) = proj {
                            let _ = self.infer_expr(idx)?;
                        }
                    }
                    let val_p = self.infer_expr(value)?;
                    match target.root {
                        GpuPlaceRoot::Global(gid) => {
                            let gname = self
                                .module
                                .globals
                                .get(gid.0 as usize)
                                .map_or("global", |g| g.name.as_str());
                            let req = self.annotations.global_mode(gid);
                            self.check_flow(val_p, req, &format!("storage/global `{gname}`"))?;
                        }
                        GpuPlaceRoot::Param(pidx) => {
                            let req = self.annotations.param_mode(self.fid, pidx as usize);
                            self.check_flow(val_p, req, &format!("parameter `{pidx}`"))?;
                        }
                        GpuPlaceRoot::Local(lid) => {
                            if let Some(&req) =
                                self.annotations.local_precision.get(&(self.fid, lid))
                            {
                                self.check_flow(val_p, req, &format!("local `_{lid}`"))?;
                            } else {
                                let merged = self
                                    .locals
                                    .get(&lid)
                                    .copied()
                                    .unwrap_or(FloatPrecision::Exact)
                                    .join(val_p);
                                self.locals.insert(lid, merged);
                            }
                        }
                    }
                }
                GpuStmt::If {
                    cond,
                    then_body,
                    else_body,
                } => {
                    let _ = self.infer_expr(cond)?;
                    let saved = self.locals.clone();
                    self.check_stmts(then_body)?;
                    let then_locals = std::mem::replace(&mut self.locals, saved);
                    self.check_stmts(else_body)?;
                    for (k, v) in then_locals {
                        let merged = self
                            .locals
                            .get(&k)
                            .copied()
                            .unwrap_or(FloatPrecision::Exact)
                            .join(v);
                        self.locals.insert(k, merged);
                    }
                }
                GpuStmt::Loop { body, continuing } => {
                    // Iterate monotonically until local precision annotations reach a true fixpoint.
                    loop {
                        let before = self.locals.clone();
                        self.check_stmts(body)?;
                        self.check_stmts(continuing)?;
                        if self.locals == before {
                            break;
                        }
                    }
                }
                GpuStmt::For {
                    init,
                    cond,
                    step,
                    body,
                } => {
                    if let Some(i) = init {
                        self.check_stmts(std::slice::from_ref(i.as_ref()))?;
                    }
                    let _ = self.infer_expr(cond)?;
                    loop {
                        let before = self.locals.clone();
                        self.check_stmts(body)?;
                        if let Some(s) = step {
                            self.check_stmts(std::slice::from_ref(s.as_ref()))?;
                        }
                        let _ = self.infer_expr(cond)?;
                        if self.locals == before {
                            break;
                        }
                    }
                }
                GpuStmt::Return(Some(expr)) => {
                    let val_p = self.infer_expr(expr)?;
                    let req = self.annotations.return_mode(self.fid);
                    self.check_flow(val_p, req, "return value")?;
                }
                GpuStmt::Expr(expr) => {
                    let _ = self.infer_expr(expr)?;
                }
                GpuStmt::Atomic {
                    target,
                    value,
                    compare,
                    result_local,
                    ..
                } => {
                    let proj_p = self.check_place_projections(target)?;
                    let val_p = self.infer_expr(value)?;
                    let cmp_p = match compare {
                        Some(c) => self.infer_expr(c)?,
                        None => FloatPrecision::Exact,
                    };
                    let combined = proj_p.join(val_p).join(cmp_p);
                    let target_p = self.check_place_write(target, combined, "atomic target")?;
                    if let Some(res_id) = result_local {
                        self.assign_local_precision(*res_id, target_p.join(combined))?;
                    }
                }
                GpuStmt::TextureStore {
                    texture,
                    coord,
                    value,
                } => {
                    let _ = self.infer_expr(coord)?;
                    let val_p = self.infer_expr(value)?;
                    let tex_req = self.texture_precision(texture);
                    self.check_flow(val_p, tex_req, "texture store")?;
                }
                GpuStmt::SubgroupBallot {
                    predicate,
                    result_local,
                } => {
                    let pred_p = match predicate {
                        Some(p) => self.infer_expr(p)?,
                        None => FloatPrecision::Exact,
                    };
                    self.assign_local_precision(*result_local, pred_p)?;
                }
                GpuStmt::SubgroupShuffle {
                    value,
                    lane_or_mask,
                    result_local,
                    ..
                } => {
                    let mut p = self.infer_expr(value)?;
                    if let Some(l) = lane_or_mask {
                        p = p.join(self.infer_expr(l)?);
                    }
                    self.assign_local_precision(*result_local, p)?;
                }
                GpuStmt::SubgroupCollective {
                    value,
                    result_local,
                    ..
                } => {
                    let p = self.infer_expr(value)?;
                    self.assign_local_precision(*result_local, p)?;
                }
                GpuStmt::MatrixUnitMulAdd { dst, a, b, c, .. } => {
                    let pa = self.read_place_precision(a)?;
                    let pb = self.read_place_precision(b)?;
                    let pc = self.read_place_precision(c)?;
                    let pd = self.check_place_projections(dst)?;
                    let combined = pa
                        .join(pb)
                        .join(pc)
                        .join(pd)
                        .join(self.annotations.fn_mode(self.fid));
                    let _ = self.check_place_write(dst, combined, "matrix_unit_mul_add dst")?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn check_place_projections(
        &mut self,
        place: &crate::ir::GpuPlace,
    ) -> Result<FloatPrecision, GpuError> {
        let mut acc = FloatPrecision::Exact;
        for proj in &place.projections {
            if let crate::ir::GpuPlaceProj::Index(idx) = proj {
                acc = acc.join(self.infer_expr(idx)?);
            }
        }
        Ok(acc)
    }

    fn read_place_precision(
        &mut self,
        place: &crate::ir::GpuPlace,
    ) -> Result<FloatPrecision, GpuError> {
        let proj_p = self.check_place_projections(place)?;
        let root_p = match place.root {
            GpuPlaceRoot::Global(gid) => self.annotations.global_mode(gid),
            GpuPlaceRoot::Param(pidx) => self.annotations.param_mode(self.fid, pidx as usize),
            GpuPlaceRoot::Local(lid) => self
                .locals
                .get(&lid)
                .copied()
                .unwrap_or(FloatPrecision::Exact),
        };
        Ok(root_p.join(proj_p))
    }

    fn assign_local_precision(
        &mut self,
        lid: u32,
        actual: FloatPrecision,
    ) -> Result<(), GpuError> {
        if let Some(&req) = self.annotations.local_precision.get(&(self.fid, lid)) {
            self.check_flow(actual, req, &format!("local `_{lid}`"))?;
            self.locals.insert(lid, req);
        } else {
            let merged = self
                .locals
                .get(&lid)
                .copied()
                .unwrap_or(FloatPrecision::Exact)
                .join(actual);
            self.locals.insert(lid, merged);
        }
        Ok(())
    }

    fn check_place_write(
        &mut self,
        place: &crate::ir::GpuPlace,
        actual: FloatPrecision,
        label: &str,
    ) -> Result<FloatPrecision, GpuError> {
        match place.root {
            GpuPlaceRoot::Global(gid) => {
                let gname = self
                    .module
                    .globals
                    .get(gid.0 as usize)
                    .map_or("global", |g| g.name.as_str());
                let req = self.annotations.global_mode(gid);
                self.check_flow(actual, req, &format!("{label} `{gname}`"))?;
                Ok(req)
            }
            GpuPlaceRoot::Param(pidx) => {
                let req = self.annotations.param_mode(self.fid, pidx as usize);
                self.check_flow(actual, req, &format!("{label} parameter `{pidx}`"))?;
                Ok(req)
            }
            GpuPlaceRoot::Local(lid) => {
                self.assign_local_precision(lid, actual)?;
                Ok(self.locals.get(&lid).copied().unwrap_or(FloatPrecision::Exact))
            }
        }
    }

    fn texture_precision(&self, expr: &GpuExpr) -> FloatPrecision {
        match expr {
            GpuExpr::Located { expr, .. } => self.texture_precision(expr),
            GpuExpr::Global(gid) => self.annotations.global_mode(*gid),
            GpuExpr::Param(pidx) => self.annotations.param_mode(self.fid, *pidx as usize),
            _ => self.annotations.fn_mode(self.fid),
        }
    }

    fn infer_expr(&mut self, expr: &GpuExpr) -> Result<FloatPrecision, GpuError> {
        let fn_mode = self.annotations.fn_mode(self.fid);
        match expr {
            GpuExpr::Located { expr, .. } => self.infer_expr(expr),
            GpuExpr::Literal(_) | GpuExpr::Const(_) | GpuExpr::Barrier(_) => {
                Ok(FloatPrecision::Exact)
            }
            GpuExpr::Param(idx) => Ok(self.annotations.param_mode(self.fid, *idx as usize)),
            GpuExpr::Local(id) => Ok(self
                .locals
                .get(id)
                .copied()
                .unwrap_or(FloatPrecision::Exact)),
            GpuExpr::Global(gid) => Ok(self.annotations.global_mode(*gid)),
            GpuExpr::Unary { expr, .. }
            | GpuExpr::Cast { expr, .. }
            | GpuExpr::Bitcast { expr, .. }
            | GpuExpr::Field { base: expr, .. }
            | GpuExpr::Swizzle { base: expr, .. } => self.infer_expr(expr),
            GpuExpr::Index { base, index } => {
                let bp = self.infer_expr(base)?;
                let ip = self.infer_expr(index)?;
                Ok(bp.join(ip))
            }
            GpuExpr::Binary { lhs, rhs, .. } => {
                let lp = self.infer_expr(lhs)?;
                let rp = self.infer_expr(rhs)?;
                Ok(lp.join(rp).join(fn_mode))
            }
            GpuExpr::VectorCompose { args, .. }
            | GpuExpr::MatrixCompose { columns: args, .. }
            | GpuExpr::ArrayCompose { args, .. }
            | GpuExpr::StructCompose { args, .. } => {
                let mut acc = FloatPrecision::Exact;
                for a in args {
                    acc = acc.join(self.infer_expr(a)?);
                }
                Ok(acc)
            }
            GpuExpr::Math { args, .. } => {
                let mut acc = fn_mode;
                for a in args {
                    acc = acc.join(self.infer_expr(a)?);
                }
                Ok(acc)
            }
            GpuExpr::Call { func, args } => {
                let callee_name = self
                    .module
                    .functions
                    .get(func.0 as usize)
                    .map_or("helper", |f| f.name.as_str());
                for (i, a) in args.iter().enumerate() {
                    let arg_p = self.infer_expr(a)?;
                    let req = self.annotations.param_mode(*func, i);
                    self.check_flow(
                        arg_p,
                        req,
                        &format!("argument {i} of `{callee_name}`"),
                    )?;
                }
                Ok(self.annotations.return_mode(*func))
            }
            GpuExpr::Select {
                cond,
                then_val,
                else_val,
            } => {
                let _ = self.infer_expr(cond)?;
                Ok(self.infer_expr(then_val)?.join(self.infer_expr(else_val)?))
            }
            GpuExpr::IfElse {
                cond,
                then_body,
                then_value,
                else_body,
                else_value,
                ..
            } => {
                let _ = self.infer_expr(cond)?;
                let saved = self.locals.clone();
                self.check_stmts(then_body)?;
                let tp = self.infer_expr(then_value)?;
                let then_locals = std::mem::replace(&mut self.locals, saved);
                self.check_stmts(else_body)?;
                let ep = self.infer_expr(else_value)?;
                for (k, v) in then_locals {
                    let merged = self
                        .locals
                        .get(&k)
                        .copied()
                        .unwrap_or(FloatPrecision::Exact)
                        .join(v);
                    self.locals.insert(k, merged);
                }
                Ok(tp.join(ep))
            }
            GpuExpr::Sample { args, .. } => {
                let mut acc = fn_mode;
                for a in args {
                    acc = acc.join(self.infer_expr(a)?);
                }
                Ok(acc)
            }
            GpuExpr::Load { coord, level, .. } => {
                let cp = self.infer_expr(coord)?;
                let lp = self.infer_expr(level)?;
                Ok(cp.join(lp))
            }
        }
    }
}
