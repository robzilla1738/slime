//! First-class native CPU compute codegen: clean scalar oracle loops,
//! feature-selected vectorized variants (`W128`, `W256`, `W512`, or scalar
//! fallback), checked integer overflow with exact ascending-lane cold replay,
//! explicit bit-exact lane/binary-tree reductions, and bounded parallel chunk
//! schedules with zero hidden allocations or per-element dispatch.

use super::super::*;
use super::compute::{MissedOptReason, MissedOptReport};
use crate::ResolvedCpu;
use std::collections::BTreeSet;

/// Hard upper bound on parallel worker threads for generated CPU schedules.
pub const MAX_CPU_WORKERS: u32 = 64;

/// Supported native CPU scalar element types.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CpuElemTy {
    F32,
    F64,
    I32,
    U32,
    I64,
    U64,
}

impl CpuElemTy {
    pub fn from_mir(ty: &Type) -> Option<Self> {
        match ty {
            Type::F32 => Some(Self::F32),
            Type::F64 => Some(Self::F64),
            Type::I32 => Some(Self::I32),
            Type::U32 => Some(Self::U32),
            Type::I64 => Some(Self::I64),
            Type::U64 => Some(Self::U64),
            _ => None,
        }
    }

    pub fn bits(self) -> u32 {
        match self {
            Self::F32 | Self::I32 | Self::U32 => 32,
            Self::F64 | Self::I64 | Self::U64 => 64,
        }
    }

    pub fn bytes(self) -> u32 {
        self.bits() / 8
    }

    pub fn llvm_ty(self) -> &'static str {
        match self {
            Self::F32 => "float",
            Self::F64 => "double",
            Self::I32 | Self::U32 => "i32",
            Self::I64 | Self::U64 => "i64",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::F32 => "f32",
            Self::F64 => "f64",
            Self::I32 => "i32",
            Self::U32 => "u32",
            Self::I64 => "i64",
            Self::U64 => "u64",
        }
    }

    pub fn is_float(self) -> bool {
        matches!(self, Self::F32 | Self::F64)
    }

    pub fn is_signed(self) -> bool {
        matches!(self, Self::I32 | Self::I64)
    }

    /// Fixed lane count for explicit reduction trees so `Scalar`, `W128`, `W256`,
    /// `W512`, and arbitrary worker counts produce identical bit patterns.
    pub fn tree_lanes(self) -> u32 {
        match self.bits() {
            32 => 16,
            _ => 8,
        }
    }
}

/// Supported reduction operators with explicit binary-tree semantics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReduceOp {
    FAdd,
    FMin,
    FMax,
    WrapAdd,
    CheckedAdd,
    Min,
    Max,
}

impl ReduceOp {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FAdd => "fadd",
            Self::FMin => "fmin",
            Self::FMax => "fmax",
            Self::WrapAdd => "wrap_add",
            Self::CheckedAdd => "checked_add",
            Self::Min => "min",
            Self::Max => "max",
        }
    }

    fn is_additive(self) -> bool {
        matches!(self, Self::FAdd | Self::WrapAdd | Self::CheckedAdd)
    }

    fn zero_const(self, elem: CpuElemTy) -> &'static str {
        if elem.is_float() {
            "0.0"
        } else {
            "0"
        }
    }

    fn validate(self, elem: CpuElemTy) -> Result<(), &'static str> {
        match (self, elem.is_float()) {
            (Self::FAdd | Self::FMin | Self::FMax, true) => Ok(()),
            (Self::WrapAdd | Self::CheckedAdd | Self::Min | Self::Max, false) => Ok(()),
            _ => Err("reduction operator does not match element type"),
        }
    }
}

/// Full provenance and missed-optimization report for an emitted native CPU kernel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CpuKernelReport {
    pub function: String,
    pub kind: &'static str,
    pub elem_ty: String,
    pub target_triple: String,
    pub requested_cpu: String,
    pub resolved_cpu: String,
    pub available_bits: u32,
    pub selected_bits: u32,
    pub lanes: u32,
    pub tree_lanes: u32,
    pub emitted_variants: Vec<String>,
    pub missed: Vec<MissedOptReport>,
}

/// Generated LLVM IR fragment plus required intrinsic declarations and report.
#[derive(Clone, Debug)]
pub struct EmittedCpuKernel {
    pub ir: String,
    pub decls: BTreeSet<String>,
    pub report: CpuKernelReport,
}

#[derive(Clone)]
enum CpuExpr {
    Local(usize),
    Const(ConstValue),
}

enum CpuStep {
    Use {
        dst: usize,
        val: CpuExpr,
    },
    UnOp {
        index: usize,
        dst: usize,
        op: UnOp,
        operand: CpuExpr,
    },
    BinOp {
        index: usize,
        dst: usize,
        op: BinOp,
        lhs: CpuExpr,
        rhs: CpuExpr,
    },
}

struct MapIrPlan {
    elem: CpuElemTy,
    arity: usize,
    local_count: usize,
    steps: Vec<CpuStep>,
    result_local: usize,
}

fn plan_map_func(func: &Function) -> Result<MapIrPlan, Box<MissedOptReport>> {
    let stage = "native-cpu-map";
    if func.is_fast_math {
        return Err(Box::new(MissedOptReport::new(
            &func.name,
            stage,
            MissedOptReason::FastMathEnabled,
            "fast-math kernels are rejected to preserve IEEE-754 bit parity",
            "remove fast-math from the kernel",
        )));
    }
    if func.param_count == 0 || func.param_count > 8 {
        return Err(Box::new(MissedOptReport::new(
            &func.name,
            stage,
            MissedOptReason::UnsupportedParamCount {
                expected: "1..=8",
                got: func.param_count,
            },
            format!("map kernel arity {} is outside 1..=8", func.param_count),
            "use 1 to 8 scalar input arrays",
        )));
    }
    let elem = CpuElemTy::from_mir(&func.ret_ty).ok_or_else(|| {
        Box::new(MissedOptReport::new(
            &func.name,
            stage,
            MissedOptReason::UnsupportedReturnType {
                ty: format!("{:?}", func.ret_ty),
            },
            format!("unsupported element type {:?}", func.ret_ty),
            "use f32, f64, i32, u32, i64, or u64",
        ))
    })?;
    for (idx, p) in func.param_locals().iter().enumerate() {
        if p.ty != func.ret_ty {
            return Err(Box::new(MissedOptReport::new(
                &func.name,
                stage,
                MissedOptReason::UnsupportedParamType {
                    index: idx,
                    ty: format!("{:?}", p.ty),
                },
                format!("parameter {idx} type {:?} differs from return type {:?}", p.ty, func.ret_ty),
                "match all parameter types to the return type",
            )));
        }
    }
    let [block] = func.blocks.as_slice() else {
        return Err(Box::new(MissedOptReport::new(
            &func.name,
            stage,
            MissedOptReason::MultipleBasicBlocks {
                count: func.blocks.len(),
            },
            format!("kernel has {} basic blocks; branches prevent flat vector emission", func.blocks.len()),
            "express element logic as straight-line arithmetic",
        )));
    };
    let mut assigned = vec![false; func.locals.len()];
    for slot in assigned.iter_mut().take(func.param_count) {
        *slot = true;
    }
    let read_expr = |op: &Operand, assigned: &[bool]| -> Result<CpuExpr, Box<MissedOptReport>> {
        match op {
            Operand::Copy(p) | Operand::Move(p) if p.projections.is_empty() => {
                let li = p.local.index();
                if !assigned.get(li).copied().unwrap_or(false) {
                    return Err(Box::new(MissedOptReport::new(
                        &func.name,
                        stage,
                        MissedOptReason::NonArithmeticStatement {
                            index: 0,
                            detail: format!("read of unassigned local %{li}"),
                        },
                        format!("local %{li} is read before assignment"),
                        "initialize all locals from parameters or constants",
                    )));
                }
                Ok(CpuExpr::Local(li))
            }
            Operand::Const(c) => {
                let ok = match (elem, c) {
                    (CpuElemTy::F32, ConstValue::F32(v)) => v.is_finite(),
                    (CpuElemTy::F64, ConstValue::F64(v)) => v.is_finite(),
                    (CpuElemTy::I32, ConstValue::I32(_))
                    | (CpuElemTy::U32, ConstValue::U32(_))
                    | (CpuElemTy::I64, ConstValue::I64(_))
                    | (CpuElemTy::U64, ConstValue::U64(_)) => true,
                    _ => false,
                };
                if ok {
                    Ok(CpuExpr::Const(c.clone()))
                } else {
                    Err(Box::new(MissedOptReport::new(
                        &func.name,
                        stage,
                        MissedOptReason::NonFiniteConstant,
                        format!("constant {c:?} is non-finite or mismatched for {}", elem.name()),
                        "use finite constants matching the element type",
                    )))
                }
            }
            other => Err(Box::new(MissedOptReport::new(
                &func.name,
                stage,
                MissedOptReason::NonArithmeticStatement {
                    index: 0,
                    detail: format!("unsupported operand {other:?}"),
                },
                format!("unsupported operand {other:?}"),
                "use scalar locals, parameters, or finite constants",
            ))),
        }
    };
    let mut steps = Vec::new();
    for (index, stmt) in block.stmts.iter().enumerate() {
        match stmt {
            Statement::StorageLive { .. }
            | Statement::StorageDead { .. }
            | Statement::Nop { .. } => {}
            Statement::Assign { place, rvalue, .. }
                if place.projections.is_empty()
                    && func.locals.get(place.local.index()).is_some_and(|l| l.ty == func.ret_ty) =>
            {
                let dst = place.local.index();
                match rvalue {
                    Rvalue::Use(op) => {
                        let val = read_expr(op, &assigned)?;
                        steps.push(CpuStep::Use { dst, val });
                        assigned[dst] = true;
                    }
                    Rvalue::UnaryOp { op, operand } => {
                        let supported = matches!(
                            (elem.is_float(), op),
                            (true, UnOp::FNeg | UnOp::FAbs)
                                | (false, UnOp::CheckedNeg | UnOp::WrapNeg | UnOp::BitNot)
                        );
                        if !supported {
                            return Err(Box::new(MissedOptReport::new(
                                &func.name,
                                stage,
                                MissedOptReason::UnsupportedOperator { op: format!("{op:?}") },
                                format!("unsupported unary operator {op:?} on {}", elem.name()),
                                "use FNeg/FAbs for floats or CheckedNeg/WrapNeg/BitNot for integers",
                            )));
                        }
                        if matches!(elem, CpuElemTy::U32 | CpuElemTy::U64) && *op == UnOp::CheckedNeg {
                            return Err(Box::new(MissedOptReport::new(
                                &func.name,
                                stage,
                                MissedOptReason::UnsupportedOperator { op: "CheckedNeg(unsigned)".to_owned() },
                                "CheckedNeg is only supported on signed integers",
                                "use signed i32/i64 or WrapNeg",
                            )));
                        }
                        let operand = read_expr(operand, &assigned)?;
                        steps.push(CpuStep::UnOp { index, dst, op: *op, operand });
                        assigned[dst] = true;
                    }
                    Rvalue::BinaryOp { op, lhs, rhs } => {
                        let supported = if elem.is_float() {
                            matches!(
                                op,
                                BinOp::FAdd
                                    | BinOp::FSub
                                    | BinOp::FMul
                                    | BinOp::FDiv
                                    | BinOp::FMin
                                    | BinOp::FMax
                            )
                        } else {
                            matches!(
                                op,
                                BinOp::WrapAdd
                                    | BinOp::WrapSub
                                    | BinOp::WrapMul
                                    | BinOp::CheckedAdd
                                    | BinOp::CheckedSub
                                    | BinOp::CheckedMul
                                    | BinOp::BitAnd
                                    | BinOp::BitOr
                                    | BinOp::BitXor
                            )
                        };
                        if !supported {
                            return Err(Box::new(MissedOptReport::new(
                                &func.name,
                                stage,
                                MissedOptReason::UnsupportedOperator { op: format!("{op:?}") },
                                format!("unsupported binary operator {op:?} on {}", elem.name()),
                                "use strict arithmetic, min/max, or bitwise operations",
                            )));
                        }
                        let lhs = read_expr(lhs, &assigned)?;
                        let rhs = read_expr(rhs, &assigned)?;
                        steps.push(CpuStep::BinOp { index, dst, op: *op, lhs, rhs });
                        assigned[dst] = true;
                    }
                    other => {
                        return Err(Box::new(MissedOptReport::new(
                            &func.name,
                            stage,
                            MissedOptReason::NonArithmeticStatement {
                                index,
                                detail: format!("{other:?}"),
                            },
                            format!("unsupported rvalue {other:?} at statement {index}"),
                            "keep the map body strictly arithmetic with no calls or memory ops",
                        )));
                    }
                }
            }
            other => {
                return Err(Box::new(MissedOptReport::new(
                    &func.name,
                    stage,
                    MissedOptReason::NonArithmeticStatement {
                        index,
                        detail: format!("{other:?}"),
                    },
                    format!("unsupported statement {other:?} at index {index}"),
                    "remove non-arithmetic statements from the map body",
                )));
            }
        }
    }
    let Terminator::Return { value, .. } = &block.terminator else {
        return Err(Box::new(MissedOptReport::new(
            &func.name,
            stage,
            MissedOptReason::NonReturnTerminator,
            "map block does not end with Return",
            "remove branches, calls, and traps",
        )));
    };
    let result_local = match read_expr(value, &assigned)? {
        CpuExpr::Local(l) => l,
        CpuExpr::Const(_) => {
            return Err(Box::new(MissedOptReport::new(
                &func.name,
                stage,
                MissedOptReason::EmptyKernelBody,
                "constant-only map does not require a compute kernel",
                "fill the buffer with a scalar constant loop",
            )));
        }
    };
    if steps.is_empty() {
        return Err(Box::new(MissedOptReport::new(
            &func.name,
            stage,
            MissedOptReason::EmptyKernelBody,
            "map contains no operations",
            "add at least one arithmetic operation",
        )));
    }
    Ok(MapIrPlan {
        elem,
        arity: func.param_count,
        local_count: func.locals.len(),
        steps,
        result_local,
    })
}

fn format_const(elem: CpuElemTy, c: &ConstValue) -> String {
    match (elem, c) {
        (CpuElemTy::F32, ConstValue::F32(v)) => fmt_f32(*v),
        (CpuElemTy::F64, ConstValue::F64(v)) => fmt_f64(*v),
        (CpuElemTy::I32, ConstValue::I32(v)) => v.to_string(),
        (CpuElemTy::U32, ConstValue::U32(v)) => (*v as i32).to_string(),
        (CpuElemTy::I64, ConstValue::I64(v)) => v.to_string(),
        (CpuElemTy::U64, ConstValue::U64(v)) => (*v as i64).to_string(),
        _ => unreachable!(),
    }
}

fn format_expr_val(expr: &CpuExpr, elem: CpuElemTy, lanes: u32, locals: &[Option<String>]) -> String {
    match expr {
        CpuExpr::Local(i) => locals[*i].clone().expect("local assigned"),
        CpuExpr::Const(c) => {
            let s = format_const(elem, c);
            if lanes == 1 {
                s
            } else {
                let sty = elem.llvm_ty();
                let items = std::iter::repeat_n(format!("{sty} {s}"), lanes as usize)
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("<{items}>")
            }
        }
    }
}

fn type_for(elem: CpuElemTy, lanes: u32) -> String {
    if lanes == 1 {
        elem.llvm_ty().to_owned()
    } else {
        format!("<{lanes} x {}>", elem.llvm_ty())
    }
}

fn emit_fminmax_expr(
    out: &mut String,
    op: BinOp,
    elem: CpuElemTy,
    lanes: u32,
    l: &str,
    r: &str,
    pfx: &str,
) -> String {
    let ty = type_for(elem, lanes);
    let ity = if lanes == 1 {
        if elem == CpuElemTy::F32 { "i32".to_owned() } else { "i64".to_owned() }
    } else if elem == CpuElemTy::F32 {
        format!("<{lanes} x i32>")
    } else {
        format!("<{lanes} x i64>")
    };
    let bty = if lanes == 1 { "i1".to_owned() } else { format!("<{lanes} x i1>") };
    let canon_scalar = if elem == CpuElemTy::F32 { "2143289344" } else { "9221120237041090560" };
    let canon = if lanes == 1 {
        canon_scalar.to_owned()
    } else {
        let s_ity = if elem == CpuElemTy::F32 { "i32" } else { "i64" };
        let items = std::iter::repeat_n(format!("{s_ity} {canon_scalar}"), lanes as usize)
            .collect::<Vec<_>>()
            .join(", ");
        format!("<{items}>")
    };
    let pred = if op == BinOp::FMin { "olt" } else { "ogt" };
    let tie = if op == BinOp::FMin { "or" } else { "and" };
    let _ = writeln!(out, "  %{pfx}_an = fcmp uno {ty} {l}, {l}");
    let _ = writeln!(out, "  %{pfx}_bn = fcmp uno {ty} {r}, {r}");
    let _ = writeln!(out, "  %{pfx}_both = and {bty} %{pfx}_an, %{pfx}_bn");
    let _ = writeln!(out, "  %{pfx}_cmp = fcmp {pred} {ty} {l}, {r}");
    let _ = writeln!(out, "  %{pfx}_eq = fcmp oeq {ty} {l}, {r}");
    let _ = writeln!(out, "  %{pfx}_li = bitcast {ty} {l} to {ity}");
    let _ = writeln!(out, "  %{pfx}_ri = bitcast {ty} {r} to {ity}");
    let _ = writeln!(out, "  %{pfx}_ti = {tie} {ity} %{pfx}_li, %{pfx}_ri");
    let _ = writeln!(out, "  %{pfx}_tf = bitcast {ity} %{pfx}_ti to {ty}");
    let _ = writeln!(out, "  %{pfx}_cf = bitcast {ity} {canon} to {ty}");
    let _ = writeln!(out, "  %{pfx}_s1 = select {bty} %{pfx}_cmp, {ty} {l}, {ty} {r}");
    let _ = writeln!(out, "  %{pfx}_seq = select {bty} %{pfx}_eq, {ty} %{pfx}_tf, {ty} %{pfx}_s1");
    let _ = writeln!(out, "  %{pfx}_s2 = select {bty} %{pfx}_an, {ty} {r}, {ty} %{pfx}_seq");
    let _ = writeln!(out, "  %{pfx}_s3 = select {bty} %{pfx}_bn, {ty} {l}, {ty} %{pfx}_s2");
    let _ = writeln!(out, "  %{pfx}_res = select {bty} %{pfx}_both, {ty} %{pfx}_cf, {ty} %{pfx}_s3");
    format!("%{pfx}_res")
}

fn emit_map_steps(
    out: &mut String,
    plan: &MapIrPlan,
    lanes: u32,
    decls: &mut BTreeSet<String>,
) -> (String, Option<String>) {
    let elem = plan.elem;
    let ty = type_for(elem, lanes);
    let bty = if lanes == 1 { "i1".to_owned() } else { format!("<{lanes} x i1>") };
    let bits = elem.bits();
    let sign_pfx = if elem.is_signed() { "s" } else { "u" };
    let mut locals: Vec<Option<String>> = vec![None; plan.local_count];
    for (i, slot) in locals.iter_mut().enumerate().take(plan.arity) {
        *slot = Some(format!("%in_v{i}"));
    }
    let mut ovf_acc: Option<String> = None;
    let mut record_ovf = |out: &mut String, flag: String, idx: usize| {
        ovf_acc = Some(match ovf_acc.take() {
            None => flag,
            Some(prev) => {
                let merged = format!("%ovfa{idx}");
                let _ = writeln!(out, "  {merged} = or {bty} {prev}, {flag}");
                merged
            }
        });
    };
    for step in &plan.steps {
        match step {
            CpuStep::Use { dst, val, .. } => {
                let v = format_expr_val(val, elem, lanes, &locals);
                locals[*dst] = Some(v);
            }
            CpuStep::UnOp { index, dst, op, operand } => {
                let v = format_expr_val(operand, elem, lanes, &locals);
                let res = format!("%op{index}");
                match op {
                    UnOp::FNeg => {
                        let _ = writeln!(out, "  {res} = fneg {ty} {v}");
                    }
                    UnOp::FAbs => {
                        let ity = if lanes == 1 {
                            format!("i{bits}")
                        } else {
                            format!("<{lanes} x i{bits}>")
                        };
                        let abs_mask_s = if bits == 32 { "2147483647" } else { "9223372036854775807" };
                        let mask = if lanes == 1 {
                            abs_mask_s.to_owned()
                        } else {
                            let items = std::iter::repeat_n(format!("i{bits} {abs_mask_s}"), lanes as usize)
                                .collect::<Vec<_>>()
                                .join(", ");
                            format!("<{items}>")
                        };
                        let _ = writeln!(out, "  %ab{index} = bitcast {ty} {v} to {ity}");
                        let _ = writeln!(out, "  %am{index} = and {ity} %ab{index}, {mask}");
                        let _ = writeln!(out, "  {res} = bitcast {ity} %am{index} to {ty}");
                    }
                    UnOp::WrapNeg => {
                        let zero = if lanes == 1 { "0" } else { "zeroinitializer" };
                        let _ = writeln!(out, "  {res} = sub {ty} {zero}, {v}");
                    }
                    UnOp::BitNot => {
                        let ones = if lanes == 1 {
                            "-1".to_owned()
                        } else {
                            let items = std::iter::repeat_n(format!("i{bits} -1"), lanes as usize)
                                .collect::<Vec<_>>()
                                .join(", ");
                            format!("<{items}>")
                        };
                        let _ = writeln!(out, "  {res} = xor {ty} {v}, {ones}");
                    }
                    UnOp::CheckedNeg => {
                        let zero = if lanes == 1 {
                            "0".to_owned()
                        } else {
                            "zeroinitializer".to_owned()
                        };
                        let intr = if lanes == 1 {
                            format!("llvm.ssub.with.overflow.i{bits}")
                        } else {
                            format!("llvm.ssub.with.overflow.v{lanes}i{bits}")
                        };
                        decls.insert(format!("declare {{ {ty}, {bty} }} @{intr}({ty}, {ty})"));
                        let pair = format!("%negp{index}");
                        let flag = format!("%negf{index}");
                        let _ = writeln!(out, "  {pair} = call {{ {ty}, {bty} }} @{intr}({ty} {zero}, {ty} {v})");
                        let _ = writeln!(out, "  {res} = extractvalue {{ {ty}, {bty} }} {pair}, 0");
                        let _ = writeln!(out, "  {flag} = extractvalue {{ {ty}, {bty} }} {pair}, 1");
                        record_ovf(out, flag, *index);
                    }
                    _ => unreachable!(),
                }
                locals[*dst] = Some(res);
            }
            CpuStep::BinOp { index, dst, op, lhs, rhs } => {
                let l = format_expr_val(lhs, elem, lanes, &locals);
                let r = format_expr_val(rhs, elem, lanes, &locals);
                let res = match op {
                    BinOp::FAdd | BinOp::FSub | BinOp::FMul | BinOp::FDiv => {
                        let kw = match op {
                            BinOp::FAdd => "fadd",
                            BinOp::FSub => "fsub",
                            BinOp::FMul => "fmul",
                            BinOp::FDiv => "fdiv",
                            _ => unreachable!(),
                        };
                        let name = format!("%op{index}");
                        let _ = writeln!(out, "  {name} = {kw} {ty} {l}, {r}");
                        name
                    }
                    BinOp::FMin | BinOp::FMax => {
                        emit_fminmax_expr(out, *op, elem, lanes, &l, &r, &format!("mm{index}"))
                    }
                    BinOp::WrapAdd | BinOp::WrapSub | BinOp::WrapMul | BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor => {
                        let kw = match op {
                            BinOp::WrapAdd => "add",
                            BinOp::WrapSub => "sub",
                            BinOp::WrapMul => "mul",
                            BinOp::BitAnd => "and",
                            BinOp::BitOr => "or",
                            BinOp::BitXor => "xor",
                            _ => unreachable!(),
                        };
                        let name = format!("%op{index}");
                        let _ = writeln!(out, "  {name} = {kw} {ty} {l}, {r}");
                        name
                    }
                    BinOp::CheckedAdd | BinOp::CheckedSub | BinOp::CheckedMul => {
                        let stem = match op {
                            BinOp::CheckedAdd => "add",
                            BinOp::CheckedSub => "sub",
                            BinOp::CheckedMul => "mul",
                            _ => unreachable!(),
                        };
                        let intr = if lanes == 1 {
                            format!("llvm.{sign_pfx}{stem}.with.overflow.i{bits}")
                        } else {
                            format!("llvm.{sign_pfx}{stem}.with.overflow.v{lanes}i{bits}")
                        };
                        decls.insert(format!("declare {{ {ty}, {bty} }} @{intr}({ty}, {ty})"));
                        let pair = format!("%ovfp{index}");
                        let name = format!("%op{index}");
                        let flag = format!("%ovff{index}");
                        let _ = writeln!(out, "  {pair} = call {{ {ty}, {bty} }} @{intr}({ty} {l}, {ty} {r})");
                        let _ = writeln!(out, "  {name} = extractvalue {{ {ty}, {bty} }} {pair}, 0");
                        let _ = writeln!(out, "  {flag} = extractvalue {{ {ty}, {bty} }} {pair}, 1");
                        record_ovf(out, flag, *index);
                        name
                    }
                    _ => unreachable!(),
                };
                locals[*dst] = Some(res);
            }
        }
    }
    let ret = locals[plan.result_local].clone().expect("result assigned");
    (ret, ovf_acc)
}

fn emit_n_guard(arity: usize, minimum: u32, elem_bytes: u32) -> String {
    let shift = elem_bytes.trailing_zeros();
    let align_mask = elem_bytes - 1;
    let mut g = format!("  %short_count = icmp slt i32 %count, {minimum}\n");
    let _ = writeln!(g, "  %oo = ptrtoint ptr %out to i64");
    let _ = writeln!(g, "  %null_acc0 = icmp eq i64 %oo, 0");
    let _ = writeln!(g, "  %bits_acc0 = or i64 %oo, 0");
    let _ = writeln!(g, "  %length = zext i32 %count to i64");
    let _ = writeln!(g, "  %bytes = shl i64 %length, {shift}");
    for i in 0..arity {
        let next = i + 1;
        let _ = writeln!(g, "  %pi{i} = ptrtoint ptr %in{i} to i64");
        let _ = writeln!(g, "  %ni{i} = icmp eq i64 %pi{i}, 0");
        let _ = writeln!(g, "  %null_acc{next} = or i1 %null_acc{i}, %ni{i}");
        let _ = writeln!(g, "  %bits_acc{next} = or i64 %bits_acc{i}, %pi{i}");
        let _ = writeln!(g, "  %d_io{i} = sub i64 %pi{i}, %oo");
        let _ = writeln!(g, "  %d_oi{i} = sub i64 %oo, %pi{i}");
        let _ = writeln!(g, "  %a_io{i} = icmp ult i64 %d_io{i}, %bytes");
        let _ = writeln!(g, "  %a_oi{i} = icmp ult i64 %d_oi{i}, %bytes");
        let _ = writeln!(g, "  %al{i} = or i1 %a_io{i}, %a_oi{i}");
        if i == 0 {
            let _ = writeln!(g, "  %alias_acc{next} = or i1 %al{i}, false");
        } else {
            let _ = writeln!(g, "  %alias_acc{next} = or i1 %alias_acc{i}, %al{i}");
        }
    }
    let _ = writeln!(g, "  %low = and i64 %bits_acc{arity}, {align_mask}");
    let _ = writeln!(g, "  %unaligned = icmp ne i64 %low, 0");
    let _ = writeln!(g, "  %bad_ptr = or i1 %null_acc{arity}, %unaligned");
    let _ = writeln!(g, "  %bad_range = or i1 %short_count, %alias_acc{arity}");
    let _ = writeln!(g, "  %reject = or i1 %bad_ptr, %bad_range");
    let _ = writeln!(g, "  br i1 %reject, label %invalid, label %start");
    let _ = writeln!(g, "invalid:\n  ret i32 0\nstart:");
    g
}

fn ptr_params(arity: usize) -> String {
    (0..arity)
        .map(|i| format!("ptr %in{i}"))
        .chain(["ptr %out".to_owned()])
        .collect::<Vec<_>>()
        .join(", ")
}

fn prof_suffix(cold_true_md: Option<usize>) -> String {
    cold_true_md.map_or_else(String::new, |id| format!(", !prof !{id}"))
}

fn select_cpu_width(
    kernel_name: &str,
    stage: &'static str,
    triple: &str,
    resolved: &ResolvedCpu,
    requested_bits: Option<u32>,
) -> (u32, Vec<MissedOptReport>) {
    let legal = resolved.legal_vector_widths_bits(triple);
    let available_bits = legal.iter().copied().max().unwrap_or(0);
    let mut missed = Vec::new();
    if available_bits == 0 {
        missed.push(MissedOptReport::new(
            kernel_name,
            stage,
            MissedOptReason::TargetLacksFeature {
                required: if triple.starts_with("aarch64") || triple.starts_with("arm64") {
                    "neon".to_owned()
                } else {
                    "sse2".to_owned()
                },
                triple: triple.to_owned(),
                cpu: resolved.cpu.clone(),
            },
            format!("target {triple} ({}) exposes no legal SIMD register width; emitted scalar fallback", resolved.cpu),
            "enable baseline NEON (ARM64) or SSE2/AVX2 (x86-64) for packed variants",
        ));
        return (0, missed);
    }
    let Some(req) = requested_bits else {
        return (available_bits, missed);
    };
    if req == 0 || legal.contains(&req) {
        return (req, missed);
    }
    let clamped = legal.iter().copied().rev().find(|&w| w <= req).unwrap_or(0);
    missed.push(MissedOptReport::new(
        kernel_name,
        stage,
        MissedOptReason::VectorWidthFallback {
            requested_bits: req,
            selected_bits: clamped,
            reason: format!("target {triple} ({}) does not support {req}-bit SIMD", resolved.cpu),
        },
        format!("requested {req}-bit SIMD unavailable on {}; fell back to {clamped}-bit", resolved.cpu),
        "select a legal target width (128/256/512) supported by the target CPU",
    ));
    (clamped, missed)
}

/// Emits a complete native CPU map family (`_scalar`, legal `_simd_w{bits}`,
/// feature-selected `_simd`, `_auto`, and bounded chunk-scheduled `_chunk`)
/// for any 1..=8 input strict scalar arithmetic kernel.
pub fn emit_native_map_kernel(
    func: &Function,
    symbol: &str,
    triple: &str,
    resolved: &ResolvedCpu,
    requested_bits: Option<u32>,
    scalar_loop_md: usize,
) -> Result<EmittedCpuKernel, Box<MissedOptReport>> {
    emit_native_map_kernel_with_prof(func, symbol, triple, resolved, requested_bits, scalar_loop_md, None)
}

/// Like [`emit_native_map_kernel`], attaching `!prof !<id>` branch weights to
/// cold overflow checks only when the caller provides a valid metadata node ID.
pub fn emit_native_map_kernel_with_prof(
    func: &Function,
    symbol: &str,
    triple: &str,
    resolved: &ResolvedCpu,
    requested_bits: Option<u32>,
    scalar_loop_md: usize,
    cold_true_md: Option<usize>,
) -> Result<EmittedCpuKernel, Box<MissedOptReport>> {
    let plan = plan_map_func(func)?;
    let elem = plan.elem;
    let sty = elem.llvm_ty();
    let available_bits = resolved.simd_width_bits(triple);
    let (selected_bits, missed) = select_cpu_width(&func.name, "native-cpu-map", triple, resolved, requested_bits);
    let cold_prof = prof_suffix(cold_true_md);
    let mut ir = String::with_capacity(4096);
    let mut decls = BTreeSet::new();
    let mut emitted_variants = Vec::new();
    let p_params = ptr_params(plan.arity);

    // 1. Clean scalar loop (never auto-vectorized) with exact overflow traps.
    let _ = writeln!(ir, "\ndefine internal void @{symbol}_scalar_body(i32 %count, {p_params}) nounwind #0 {{");
    let _ = writeln!(ir, "entry:\n  %empty = icmp eq i32 %count, 0\n  br i1 %empty, label %done, label %loop\nloop:");
    let _ = writeln!(ir, "  %i = phi i32 [0, %entry], [%next, %cont]");
    for i in 0..plan.arity {
        let _ = writeln!(ir, "  %p{i} = getelementptr {sty}, ptr %in{i}, i32 %i");
        let _ = writeln!(ir, "  %in_v{i} = load {sty}, ptr %p{i}, align {}", elem.bytes());
    }
    let (s_res, s_ovf) = emit_map_steps(&mut ir, &plan, 1, &mut decls);
    if let Some(ovf) = s_ovf {
        let _ = writeln!(ir, "  br i1 {ovf}, label %trap, label %cont{cold_prof}\ntrap:");
        let _ = writeln!(ir, "  call void @__slime_trap(i32 {})\n  unreachable", TrapCode::IntegerOverflow as u32);
        let _ = writeln!(ir, "cont:");
    } else {
        let _ = writeln!(ir, "  br label %cont\ncont:");
    }
    let _ = writeln!(ir, "  %po = getelementptr {sty}, ptr %out, i32 %i");
    let _ = writeln!(ir, "  store {sty} {s_res}, ptr %po, align {}", elem.bytes());
    let _ = writeln!(ir, "  %next = add i32 %i, 1\n  %more = icmp ult i32 %next, %count");
    let _ = writeln!(ir, "  br i1 %more, label %loop, label %done, !llvm.loop !{scalar_loop_md}\ndone:\n  ret void\n}}");

    let _ = writeln!(ir, "\ndefine i32 @{symbol}_scalar(i32 %count, {p_params}) nounwind #0 {{\nentry:");
    ir.push_str(&emit_n_guard(plan.arity, 1, elem.bytes()));
    let scalar_call_ptrs = (0..plan.arity)
        .map(|i| format!("ptr %in{i}"))
        .chain(["ptr %out".to_owned()])
        .collect::<Vec<_>>()
        .join(", ");
    let _ = writeln!(ir, "  call void @{symbol}_scalar_body(i32 %count, {scalar_call_ptrs})\n  ret i32 %count\n}}");
    emitted_variants.push(format!("{symbol}_scalar"));

    // 2. Legal width-specific vector variants (W128, W256, W512).
    let legal_widths: Vec<u32> = resolved
        .legal_vector_widths_bits(triple)
        .into_iter()
        .filter(|&w| w <= selected_bits)
        .collect();
    let mut best_variant = format!("{symbol}_scalar");
    let mut best_lanes = 1u32;
    for w in legal_widths {
        let lanes = w / elem.bits();
        if lanes < 2 {
            continue;
        }
        let vname = format!("{symbol}_simd_w{w}");
        let vty = format!("<{lanes} x {sty}>");
        let mask = -(lanes as i32);
        let shift = lanes.trailing_zeros();
        let _ = writeln!(ir, "\ndefine i32 @{vname}(i32 %count, {p_params}) nounwind #0 {{\nentry:");
        ir.push_str(&emit_n_guard(plan.arity, lanes, elem.bytes()));
        let _ = writeln!(ir, "  %end = and i32 %count, {mask}\n  %short = icmp eq i32 %end, 0\n  br i1 %short, label %tail, label %vector\nvector:");
        let _ = writeln!(ir, "  %i = phi i32 [0, %start], [%next, %commit]");
        for i in 0..plan.arity {
            let _ = writeln!(ir, "  %p{i} = getelementptr {sty}, ptr %in{i}, i32 %i");
            let _ = writeln!(ir, "  %in_v{i} = load {vty}, ptr %p{i}, align 1");
        }
        let (v_res, v_ovf) = emit_map_steps(&mut ir, &plan, lanes, &mut decls);
        if let Some(ovf_vec) = v_ovf {
            let intr = format!("llvm.vector.reduce.or.v{lanes}i1");
            decls.insert(format!("declare i1 @{intr}(<{lanes} x i1>)"));
            let _ = writeln!(ir, "  %any_ovf = call i1 @{intr}(<{lanes} x i1> {ovf_vec})");
            let _ = writeln!(ir, "  br i1 %any_ovf, label %ovf_tail, label %commit{cold_prof}\ncommit:");
        } else {
            let _ = writeln!(ir, "  br label %commit\ncommit:");
        }
        let _ = writeln!(ir, "  %po = getelementptr {sty}, ptr %out, i32 %i");
        let _ = writeln!(ir, "  store {vty} {v_res}, ptr %po, align 1");
        let _ = writeln!(ir, "  %next = add i32 %i, {lanes}\n  %more = icmp ult i32 %next, %end\n  br i1 %more, label %vector, label %tail");
        if s_ovf_present(&plan) {
            let _ = writeln!(ir, "ovf_tail:\n  %orem = sub i32 %count, %i");
            for i in 0..plan.arity {
                let _ = writeln!(ir, "  %oi{i} = getelementptr {sty}, ptr %in{i}, i32 %i");
            }
            let _ = writeln!(ir, "  %oo_p = getelementptr {sty}, ptr %out, i32 %i");
            let oargs = (0..plan.arity)
                .map(|i| format!("ptr %oi{i}"))
                .chain(["ptr %oo_p".to_owned()])
                .collect::<Vec<_>>()
                .join(", ");
            let _ = writeln!(ir, "  call void @{symbol}_scalar_body(i32 %orem, {oargs})");
            let _ = writeln!(ir, "  %og = lshr i32 %count, {shift}\n  ret i32 %og");
        }
        let _ = writeln!(ir, "tail:\n  %rem = sub i32 %count, %end");
        for i in 0..plan.arity {
            let _ = writeln!(ir, "  %ti{i} = getelementptr {sty}, ptr %in{i}, i32 %end");
        }
        let _ = writeln!(ir, "  %to_p = getelementptr {sty}, ptr %out, i32 %end");
        let targs = (0..plan.arity)
            .map(|i| format!("ptr %ti{i}"))
            .chain(["ptr %to_p".to_owned()])
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(ir, "  call void @{symbol}_scalar_body(i32 %rem, {targs})");
        let _ = writeln!(ir, "  %groups = lshr i32 %count, {shift}\n  ret i32 %groups\n}}");
        emitted_variants.push(vname.clone());
        best_variant = vname;
        best_lanes = lanes;
    }

    // 3. Feature-selected `_simd` and `_auto` entry points (scalar fallback when width == 0).
    let call_ptrs = (0..plan.arity)
        .map(|i| format!("ptr %in{i}"))
        .chain(["ptr %out".to_owned()])
        .collect::<Vec<_>>()
        .join(", ");
    let _ = writeln!(ir, "\ndefine i32 @{symbol}_simd(i32 %count, {p_params}) nounwind #0 {{");
    let _ = writeln!(ir, "  %r = tail call i32 @{best_variant}(i32 %count, {call_ptrs})\n  ret i32 %r\n}}");
    emitted_variants.push(format!("{symbol}_simd"));

    let _ = writeln!(ir, "\ndefine i32 @{symbol}_auto(i32 %count, {p_params}) nounwind #0 {{\nentry:");
    if best_lanes > 1 {
        let _ = writeln!(ir, "  %short = icmp ult i32 %count, {best_lanes}\n  br i1 %short, label %scalar, label %simd");
        let _ = writeln!(ir, "scalar:\n  %es = tail call i32 @{symbol}_scalar(i32 %count, {call_ptrs}) noinline\n  ret i32 %es");
        let _ = writeln!(ir, "simd:\n  %gs = call i32 @{best_variant}(i32 %count, {call_ptrs}) noinline");
        let _ = writeln!(ir, "  %ok = icmp ne i32 %gs, 0\n  %res = select i1 %ok, i32 %count, i32 0\n  ret i32 %res\n}}");
    } else {
        let _ = writeln!(ir, "  %es = tail call i32 @{symbol}_scalar(i32 %count, {call_ptrs}) noinline\n  ret i32 %es\n}}");
    }
    emitted_variants.push(format!("{symbol}_auto"));

    // 4. Chunk entry point for bounded parallel map execution (zero allocations,
    //    caller runs `lo..hi` chunks across at most MAX_CPU_WORKERS threads).
    let _ = writeln!(ir, "\ndefine i32 @{symbol}_chunk(i32 %lo, i32 %hi, {p_params}) nounwind #0 {{\nentry:");
    let _ = writeln!(ir, "  %neg_lo = icmp slt i32 %lo, 0\n  %neg_hi = icmp slt i32 %hi, 0\n  %ge = icmp sge i32 %lo, %hi");
    let _ = writeln!(ir, "  %bad0 = or i1 %neg_lo, %neg_hi\n  %bad = or i1 %bad0, %ge");
    let _ = writeln!(ir, "  br i1 %bad, label %empty, label %run\nempty:\n  ret i32 0\nrun:");
    let _ = writeln!(ir, "  %n = sub i32 %hi, %lo");
    for i in 0..plan.arity {
        let _ = writeln!(ir, "  %cp{i} = getelementptr {sty}, ptr %in{i}, i32 %lo");
    }
    let _ = writeln!(ir, "  %co = getelementptr {sty}, ptr %out, i32 %lo");
    let cargs = (0..plan.arity)
        .map(|i| format!("ptr %cp{i}"))
        .chain(["ptr %co".to_owned()])
        .collect::<Vec<_>>()
        .join(", ");
    let _ = writeln!(ir, "  %r = tail call i32 @{symbol}_auto(i32 %n, {cargs})\n  ret i32 %r\n}}");
    emitted_variants.push(format!("{symbol}_chunk"));

    Ok(EmittedCpuKernel {
        ir,
        decls,
        report: CpuKernelReport {
            function: func.name.clone(),
            kind: "map",
            elem_ty: elem.name().to_owned(),
            target_triple: triple.to_owned(),
            requested_cpu: resolved.requested.clone(),
            resolved_cpu: resolved.cpu.clone(),
            available_bits,
            selected_bits: if best_lanes > 1 { best_lanes * elem.bits() } else { 0 },
            lanes: best_lanes,
            tree_lanes: 0,
            emitted_variants,
            missed,
        },
    })
}

fn s_ovf_present(plan: &MapIrPlan) -> bool {
    plan.steps.iter().any(|s| match s {
        CpuStep::UnOp { op: UnOp::CheckedNeg, .. } => true,
        CpuStep::BinOp { op, .. } => matches!(
            op,
            BinOp::CheckedAdd | BinOp::CheckedSub | BinOp::CheckedMul
        ),
        _ => false,
    })
}

fn emit_scalar_reduce_pair(
    out: &mut String,
    op: ReduceOp,
    elem: CpuElemTy,
    pair: (&str, &str),
    pfx: &str,
    cold_prof: &str,
    decls: &mut BTreeSet<String>,
) -> String {
    let (l, r) = pair;
    let sty = elem.llvm_ty();
    match op {
        ReduceOp::FAdd => {
            let _ = writeln!(out, "  %{pfx} = fadd {sty} {l}, {r}");
            format!("%{pfx}")
        }
        ReduceOp::WrapAdd => {
            let _ = writeln!(out, "  %{pfx} = add {sty} {l}, {r}");
            format!("%{pfx}")
        }
        ReduceOp::CheckedAdd => {
            let sign = if elem.is_signed() { "s" } else { "u" };
            let intr = format!("llvm.{sign}add.with.overflow.i{}", elem.bits());
            decls.insert(format!("declare {{ {sty}, i1 }} @{intr}({sty}, {sty})"));
            let _ = writeln!(out, "  %{pfx}_p = call {{ {sty}, i1 }} @{intr}({sty} {l}, {sty} {r})");
            let _ = writeln!(out, "  %{pfx} = extractvalue {{ {sty}, i1 }} %{pfx}_p, 0");
            let _ = writeln!(out, "  %{pfx}_o = extractvalue {{ {sty}, i1 }} %{pfx}_p, 1");
            let _ = writeln!(out, "  br i1 %{pfx}_o, label %{pfx}_trap, label %{pfx}_ok{cold_prof}");
            let _ = writeln!(out, "{pfx}_trap:\n  call void @__slime_trap(i32 {})\n  unreachable\n{pfx}_ok:", TrapCode::IntegerOverflow as u32);
            format!("%{pfx}")
        }
        ReduceOp::FMin | ReduceOp::FMax => {
            let bop = if op == ReduceOp::FMin { BinOp::FMin } else { BinOp::FMax };
            emit_fminmax_expr(out, bop, elem, 1, l, r, pfx)
        }
        ReduceOp::Min | ReduceOp::Max => {
            let pred = match (op, elem.is_signed()) {
                (ReduceOp::Min, true) => "slt",
                (ReduceOp::Min, false) => "ult",
                (ReduceOp::Max, true) => "sgt",
                (ReduceOp::Max, false) => "ugt",
                _ => unreachable!(),
            };
            let _ = writeln!(out, "  %{pfx}_c = icmp {pred} {sty} {l}, {r}");
            let _ = writeln!(out, "  %{pfx} = select i1 %{pfx}_c, {sty} {l}, {sty} {r}");
            format!("%{pfx}")
        }
    }
}

fn emit_vec_reduce_pair(
    out: &mut String,
    op: ReduceOp,
    elem: CpuElemTy,
    lanes: u32,
    pair: (&str, &str),
    pfx: &str,
    decls: &mut BTreeSet<String>,
) -> (String, Option<String>) {
    let (l, r) = pair;
    let sty = elem.llvm_ty();
    let vty = format!("<{lanes} x {sty}>");
    let bty = format!("<{lanes} x i1>");
    match op {
        ReduceOp::FAdd => {
            let _ = writeln!(out, "  %{pfx} = fadd {vty} {l}, {r}");
            (format!("%{pfx}"), None)
        }
        ReduceOp::WrapAdd => {
            let _ = writeln!(out, "  %{pfx} = add {vty} {l}, {r}");
            (format!("%{pfx}"), None)
        }
        ReduceOp::CheckedAdd => {
            let sign = if elem.is_signed() { "s" } else { "u" };
            let intr = format!("llvm.{sign}add.with.overflow.v{lanes}i{}", elem.bits());
            decls.insert(format!("declare {{ {vty}, {bty} }} @{intr}({vty}, {vty})"));
            let _ = writeln!(out, "  %{pfx}_p = call {{ {vty}, {bty} }} @{intr}({vty} {l}, {vty} {r})");
            let _ = writeln!(out, "  %{pfx} = extractvalue {{ {vty}, {bty} }} %{pfx}_p, 0");
            let _ = writeln!(out, "  %{pfx}_o = extractvalue {{ {vty}, {bty} }} %{pfx}_p, 1");
            (format!("%{pfx}"), Some(format!("%{pfx}_o")))
        }
        ReduceOp::FMin | ReduceOp::FMax => {
            let bop = if op == ReduceOp::FMin { BinOp::FMin } else { BinOp::FMax };
            (emit_fminmax_expr(out, bop, elem, lanes, l, r, pfx), None)
        }
        ReduceOp::Min | ReduceOp::Max => {
            let pred = match (op, elem.is_signed()) {
                (ReduceOp::Min, true) => "slt",
                (ReduceOp::Min, false) => "ult",
                (ReduceOp::Max, true) => "sgt",
                (ReduceOp::Max, false) => "ugt",
                _ => unreachable!(),
            };
            let _ = writeln!(out, "  %{pfx}_c = icmp {pred} {vty} {l}, {r}");
            let _ = writeln!(out, "  %{pfx} = select {bty} %{pfx}_c, {vty} {l}, {vty} {r}");
            (format!("%{pfx}"), None)
        }
    }
}

/// Emits a deterministic explicit-tree reduction family over `elem` using
/// `elem.tree_lanes()` lane accumulators so `Scalar`, `W128`, `W256`, `W512`, and
/// any worker count (`slime_par_for_reduce` callbacks included) agree bit-for-bit.
pub fn emit_native_reduce_kernel(
    symbol: &str,
    op: ReduceOp,
    elem: CpuElemTy,
    triple: &str,
    resolved: &ResolvedCpu,
    requested_bits: Option<u32>,
    scalar_loop_md: usize,
) -> Result<EmittedCpuKernel, Box<MissedOptReport>> {
    emit_native_reduce_kernel_with_prof(symbol, op, elem, triple, resolved, requested_bits, scalar_loop_md, None)
}

/// Like [`emit_native_reduce_kernel`], attaching `!prof !<id>` branch weights
/// only when the caller supplies a valid metadata node ID.
#[allow(clippy::too_many_arguments)]
pub fn emit_native_reduce_kernel_with_prof(
    symbol: &str,
    op: ReduceOp,
    elem: CpuElemTy,
    triple: &str,
    resolved: &ResolvedCpu,
    requested_bits: Option<u32>,
    scalar_loop_md: usize,
    cold_true_md: Option<usize>,
) -> Result<EmittedCpuKernel, Box<MissedOptReport>> {
    if let Err(msg) = op.validate(elem) {
        return Err(Box::new(MissedOptReport::new(
            symbol,
            "native-cpu-reduce",
            MissedOptReason::UnsupportedOperator { op: format!("{op:?}({:?})", elem) },
            msg,
            "match float reductions (FAdd/FMin/FMax) with floats and integer ops with integers",
        )));
    }
    let sty = elem.llvm_ty();
    let k = elem.tree_lanes();
    let available_bits = resolved.simd_width_bits(triple);
    let (selected_bits, missed) = select_cpu_width(symbol, "native-cpu-reduce", triple, resolved, requested_bits);
    let cold_prof = prof_suffix(cold_true_md);

    let mut ir = String::with_capacity(4096);
    let mut decls = BTreeSet::new();
    let mut emitted_variants = Vec::new();
    let al = elem.bytes();
    let z = op.zero_const(elem);

    // Helper: balanced binary tree reduction of K lane slots stored in `ptr %acc_arr`.
    let tree_fn = format!("{symbol}_fold_lanes");
    let _ = writeln!(ir, "\ndefine internal {sty} @{tree_fn}(ptr %lanes, i32 %active) nounwind #0 {{\nentry:");
    let _ = writeln!(ir, "  %empty = icmp eq i32 %active, 0\n  br i1 %empty, label %ret_z, label %load_all\nret_z:\n  ret {sty} {z}\nload_all:");
    let mut vals = Vec::with_capacity(k as usize);
    for r in 0..k {
        let _ = writeln!(ir, "  %lp{r} = getelementptr {sty}, ptr %lanes, i32 {r}");
        let _ = writeln!(ir, "  %lv{r} = load {sty}, ptr %lp{r}, align {al}");
        vals.push(format!("%lv{r}"));
    }
    if op.is_additive() {
        let mut level = vals;
        let mut depth = 0usize;
        while level.len() > 1 {
            let mut next = Vec::with_capacity(level.len() / 2);
            for (pair_i, pair) in level.as_chunks::<2>().0.iter().enumerate() {
                next.push(emit_scalar_reduce_pair(
                    &mut ir,
                    op,
                    elem,
                    (&pair[0], &pair[1]),
                    &format!("tr{depth}_{pair_i}"),
                    &cold_prof,
                    &mut decls,
                ));
            }
            level = next;
            depth += 1;
        }
        let _ = writeln!(ir, "  ret {sty} {}", level[0]);
    } else {
        // For Min/Max/FMin/FMax, fold only populated lanes `0..min(active, K)` in ascending binary-tree order.
        let _ = writeln!(ir, "  %full = icmp uge i32 %active, {k}\n  br i1 %full, label %tree_full, label %tree_part\ntree_full:");
        let mut level = vals;
        let mut depth = 0usize;
        while level.len() > 1 {
            let mut next = Vec::with_capacity(level.len() / 2);
            for (pair_i, pair) in level.as_chunks::<2>().0.iter().enumerate() {
                next.push(emit_scalar_reduce_pair(
                    &mut ir,
                    op,
                    elem,
                    (&pair[0], &pair[1]),
                    &format!("tfm{depth}_{pair_i}"),
                    &cold_prof,
                    &mut decls,
                ));
            }
            level = next;
            depth += 1;
        }
        let _ = writeln!(ir, "  ret {sty} {}\ntree_part:", level[0]);
        let _ = writeln!(ir, "  %p0 = load {sty}, ptr %lanes, align {al}\n  %one = icmp eq i32 %active, 1\n  br i1 %one, label %pdone, label %ploop\nploop:");
        let _ = writeln!(ir, "  %pi = phi i32 [1, %tree_part], [%pnext, %pcont]");
        let _ = writeln!(ir, "  %pacc = phi {sty} [%p0, %tree_part], [%pmerged, %pcont]");
        let _ = writeln!(ir, "  %pp = getelementptr {sty}, ptr %lanes, i32 %pi");
        let _ = writeln!(ir, "  %pv = load {sty}, ptr %pp, align {al}");
        let pmerged = emit_scalar_reduce_pair(&mut ir, op, elem, ("%pacc", "%pv"), "pm", &cold_prof, &mut decls);
        let _ = writeln!(ir, "  br label %pcont\npcont:");
        let _ = writeln!(ir, "  %pmerged = phi {sty} [{pmerged}, %ploop]\n  %pnext = add i32 %pi, 1\n  %pmore = icmp ult i32 %pnext, %active");
        let _ = writeln!(ir, "  br i1 %pmore, label %ploop, label %pdone, !llvm.loop !{scalar_loop_md}\npdone:");
        let _ = writeln!(ir, "  %pret = phi {sty} [%p0, %tree_part], [%pmerged, %pcont]\n  ret {sty} %pret");
    }
    let _ = writeln!(ir, "}}");

    // Helper: scalar replay from `start..hi` into `lanes[0..K]` (used for scalar oracle, tails, and cold overflow replay).
    let replay_fn = format!("{symbol}_scalar_tail");
    let _ = writeln!(ir, "\ndefine internal void @{replay_fn}(i32 %start, i32 %hi, i32 %base_lo, ptr %in, ptr %lanes) nounwind #0 {{\nentry:");
    let _ = writeln!(ir, "  %done0 = icmp uge i32 %start, %hi\n  br i1 %done0, label %done, label %loop\nloop:");
    let _ = writeln!(ir, "  %i = phi i32 [%start, %entry], [%next, %cont]");
    let _ = writeln!(ir, "  %rel = sub i32 %i, %base_lo\n  %lane = and i32 %rel, {}", k - 1);
    let _ = writeln!(ir, "  %ep = getelementptr {sty}, ptr %in, i32 %i\n  %ev = load {sty}, ptr %ep, align {al}");
    let _ = writeln!(ir, "  %lp = getelementptr {sty}, ptr %lanes, i32 %lane\n  %lv = load {sty}, ptr %lp, align {al}");
    let merged = emit_scalar_reduce_pair(&mut ir, op, elem, ("%lv", "%ev"), "rm", &cold_prof, &mut decls);
    let _ = writeln!(ir, "  br label %cont\ncont:\n  store {sty} {merged}, ptr %lp, align {al}");
    let _ = writeln!(ir, "  %next = add i32 %i, 1\n  %more = icmp ult i32 %next, %hi");
    let _ = writeln!(ir, "  br i1 %more, label %loop, label %done, !llvm.loop !{scalar_loop_md}\ndone:\n  ret void\n}}");

    // 1. Scalar leaf function.
    let emit_leaf_init = |ir: &mut String| {
        if op.is_additive() {
            for r in 0..k {
                let _ = writeln!(ir, "  %zlp{r} = getelementptr {sty}, ptr %lanes, i32 {r}");
                let _ = writeln!(ir, "  store {sty} {z}, ptr %zlp{r}, align {al}");
            }
            let _ = writeln!(ir, "  br label %after_init\nafter_init:");
            let _ = writeln!(ir, "  %body_start = add i32 %lo, 0");
        } else {
            let _ = writeln!(ir, "  %init_n = select i1 %lt_k, i32 %n, i32 {k}");
            let _ = writeln!(ir, "  br label %init_loop\ninit_loop:");
            let _ = writeln!(ir, "  %ir = phi i32 [0, %non_empty], [%ir_n, %init_loop]");
            let _ = writeln!(ir, "  %isrc_i = add i32 %lo, %ir\n  %isrc = getelementptr {sty}, ptr %in, i32 %isrc_i\n  %iv = load {sty}, ptr %isrc, align {al}");
            let _ = writeln!(ir, "  %idst = getelementptr {sty}, ptr %lanes, i32 %ir\n  store {sty} %iv, ptr %idst, align {al}");
            let _ = writeln!(ir, "  %ir_n = add i32 %ir, 1\n  %imore = icmp ult i32 %ir_n, %init_n\n  br i1 %imore, label %init_loop, label %after_init, !llvm.loop !{scalar_loop_md}");
            let _ = writeln!(ir, "after_init:");
            let _ = writeln!(ir, "  %body_start = add i32 %lo, %init_n");
        }
    };

    let _ = writeln!(ir, "\ndefine void @{symbol}_scalar_leaf(i32 %lo, i32 %hi, ptr %in, ptr %out) nounwind #0 {{\nentry:");
    let _ = writeln!(ir, "  %lanes = alloca [{k} x {sty}], align 64");
    let _ = writeln!(ir, "  %empty = icmp uge i32 %lo, %hi\n  br i1 %empty, label %ret_z, label %non_empty\nret_z:\n  store {sty} {z}, ptr %out, align {al}\n  ret void\nnon_empty:");
    let _ = writeln!(ir, "  %n = sub i32 %hi, %lo\n  %lt_k = icmp ult i32 %n, {k}");
    emit_leaf_init(&mut ir);
    let _ = writeln!(ir, "  call void @{replay_fn}(i32 %body_start, i32 %hi, i32 %lo, ptr %in, ptr %lanes)");
    let _ = writeln!(ir, "  %res = call {sty} @{tree_fn}(ptr %lanes, i32 %n)\n  store {sty} %res, ptr %out, align {al}\n  ret void\n}}");
    emitted_variants.push(format!("{symbol}_scalar_leaf"));

    // 2. Vector leaf variants (`W128`, `W256`, `W512` where legal and `lanes <= K`).
    let legal_widths: Vec<u32> = resolved
        .legal_vector_widths_bits(triple)
        .into_iter()
        .filter(|&w| w <= selected_bits && (w / elem.bits()) <= k)
        .collect();
    let mut best_leaf = format!("{symbol}_scalar_leaf");
    let mut best_lanes = 1u32;
    for w in legal_widths {
        let lanes = w / elem.bits();
        if lanes < 2 {
            continue;
        }
        let groups = k / lanes;
        let vty = format!("<{lanes} x {sty}>");
        let name = format!("{symbol}_simd_leaf_w{w}");
        let _ = writeln!(ir, "\ndefine void @{name}(i32 %lo, i32 %hi, ptr %in, ptr %out) nounwind #0 {{\nentry:");
        let _ = writeln!(ir, "  %lanes = alloca [{k} x {sty}], align 64");
        let _ = writeln!(ir, "  %empty = icmp uge i32 %lo, %hi\n  br i1 %empty, label %ret_z, label %non_empty\nret_z:\n  store {sty} {z}, ptr %out, align {al}\n  ret void\nnon_empty:");
        let _ = writeln!(ir, "  %n = sub i32 %hi, %lo\n  %lt_k = icmp ult i32 %n, {k}");
        emit_leaf_init(&mut ir);
        let _ = writeln!(ir, "  %full_n = and i32 %n, {}", -(k as i32));
        let _ = writeln!(ir, "  %vec_end = add i32 %lo, %full_n\n  %has_vec = icmp ult i32 %body_start, %vec_end\n  br i1 %has_vec, label %vprep, label %tail\nvprep:");
        for g in 0..groups {
            let off = g * lanes;
            let _ = writeln!(ir, "  %ap{g} = getelementptr {sty}, ptr %lanes, i32 {off}");
            let _ = writeln!(ir, "  %av0_{g} = load {vty}, ptr %ap{g}, align {al}");
        }
        let _ = writeln!(ir, "  br label %vloop\nvloop:");
        let _ = writeln!(ir, "  %vi = phi i32 [%body_start, %vprep], [%vnext, %vcommit]");
        let mut phi_names = Vec::with_capacity(groups as usize);
        let mut phi_lines = String::new();
        let mut body_lines = String::new();
        let mut upd_names = Vec::with_capacity(groups as usize);
        let mut ovf_acc: Option<String> = None;
        for g in 0..groups {
            let pname = format!("%vacc{g}");
            let off = g * lanes;
            let _ = writeln!(body_lines, "  %vi_off{g} = add i32 %vi, {off}");
            let _ = writeln!(body_lines, "  %vp{g} = getelementptr {sty}, ptr %in, i32 %vi_off{g}");
            let _ = writeln!(body_lines, "  %vl{g} = load {vty}, ptr %vp{g}, align 1");
            let (upd, ovf) = emit_vec_reduce_pair(
                &mut body_lines,
                op,
                elem,
                lanes,
                (&pname, &format!("%vl{g}")),
                &format!("vr{g}"),
                &mut decls,
            );
            let _ = writeln!(phi_lines, "  {pname} = phi {vty} [%av0_{g}, %vprep], [{upd}, %vcommit]");
            phi_names.push(pname);
            upd_names.push(upd);
            if let Some(flag) = ovf {
                ovf_acc = Some(match ovf_acc {
                    None => flag,
                    Some(prev) => {
                        let m = format!("%vovfm{g}");
                        let _ = writeln!(body_lines, "  {m} = or <{lanes} x i1> {prev}, {flag}");
                        m
                    }
                });
            }
        }
        ir.push_str(&phi_lines);
        ir.push_str(&body_lines);
        if let Some(ovf_vec) = ovf_acc {
            let intr = format!("llvm.vector.reduce.or.v{lanes}i1");
            decls.insert(format!("declare i1 @{intr}(<{lanes} x i1>)"));
            let _ = writeln!(ir, "  %any_ovf = call i1 @{intr}(<{lanes} x i1> {ovf_vec})");
            let _ = writeln!(ir, "  br i1 %any_ovf, label %ovf_replay, label %vcommit{cold_prof}");
        } else {
            let _ = writeln!(ir, "  br label %vcommit");
        }
        let _ = writeln!(ir, "vcommit:");
        let _ = writeln!(ir, "  %vnext = add i32 %vi, {k}\n  %vmore = icmp ult i32 %vnext, %vec_end\n  br i1 %vmore, label %vloop, label %vstore\nvstore:");
        for (g, upd) in upd_names.iter().enumerate() {
            let _ = writeln!(ir, "  store {vty} {upd}, ptr %ap{g}, align {al}");
        }
        let _ = writeln!(ir, "  br label %tail");
        if op == ReduceOp::CheckedAdd {
            let _ = writeln!(ir, "ovf_replay:");
            for (g, pname) in phi_names.iter().enumerate() {
                let _ = writeln!(ir, "  store {vty} {pname}, ptr %ap{g}, align {al}");
            }
            let _ = writeln!(ir, "  call void @{replay_fn}(i32 %vi, i32 %hi, i32 %lo, ptr %in, ptr %lanes)");
            let _ = writeln!(ir, "  %ores = call {sty} @{tree_fn}(ptr %lanes, i32 %n)\n  store {sty} %ores, ptr %out, align {al}\n  ret void");
        }
        let _ = writeln!(ir, "tail:");
        let _ = writeln!(ir, "  %tail_start = phi i32 [%body_start, %after_init], [%vec_end, %vstore]");
        let _ = writeln!(ir, "  call void @{replay_fn}(i32 %tail_start, i32 %hi, i32 %lo, ptr %in, ptr %lanes)");
        let _ = writeln!(ir, "  %res = call {sty} @{tree_fn}(ptr %lanes, i32 %n)\n  store {sty} %res, ptr %out, align {al}\n  ret void\n}}");
        emitted_variants.push(name.clone());
        best_leaf = name;
        best_lanes = lanes;
    }

    // 3. Merge & recursive binary-tree reduction over leaf results (matching slime_par_for_reduce).
    let _ = writeln!(ir, "\ndefine void @{symbol}_merge(ptr %left, ptr %right, ptr %out) nounwind #0 {{\nentry:");
    let _ = writeln!(ir, "  %lv = load {sty}, ptr %left, align {al}\n  %rv = load {sty}, ptr %right, align {al}");
        let mres = emit_scalar_reduce_pair(&mut ir, op, elem, ("%lv", "%rv"), "mg", &cold_prof, &mut decls);
    let _ = writeln!(ir, "  br label %done\ndone:\n  store {sty} {mres}, ptr %out, align {al}\n  ret void\n}}");
    emitted_variants.push(format!("{symbol}_merge"));

    // C-ABI callbacks compatible directly with `slime_par_for_reduce`.
    let _ = writeln!(ir, "\ndefine void @{symbol}_leaf_cb(i64 %lo, i64 %hi, ptr %out, ptr %in_ctx) nounwind #0 {{\nentry:");
    let _ = writeln!(ir, "  %neg_lo = icmp slt i64 %lo, 0\n  %neg_hi = icmp slt i64 %hi, 0");
    let _ = writeln!(ir, "  %inv = icmp sgt i64 %lo, %hi\n  %big_hi = icmp sgt i64 %hi, 2147483647");
    let _ = writeln!(ir, "  %b0 = or i1 %neg_lo, %neg_hi\n  %b1 = or i1 %inv, %big_hi\n  %bad = or i1 %b0, %b1");
    let _ = writeln!(ir, "  br i1 %bad, label %oob, label %ok{cold_prof}\noob:");
    let _ = writeln!(ir, "  call void @__slime_trap(i32 {})\n  unreachable\nok:", TrapCode::OutOfBounds as u32);
    let _ = writeln!(ir, "  %lo32 = trunc i64 %lo to i32\n  %hi32 = trunc i64 %hi to i32");
    let _ = writeln!(ir, "  tail call void @{best_leaf}(i32 %lo32, i32 %hi32, ptr %in_ctx, ptr %out)\n  ret void\n}}");
    let _ = writeln!(ir, "\ndefine void @{symbol}_merge_cb(ptr %left, ptr %right, ptr %out, ptr %ctx) nounwind #0 {{");
    let _ = writeln!(ir, "  tail call void @{symbol}_merge(ptr %left, ptr %right, ptr %out)\n  ret void\n}}");
    emitted_variants.push(format!("{symbol}_leaf_cb"));
    emitted_variants.push(format!("{symbol}_merge_cb"));

    let _ = writeln!(ir, "\ndefine void @{symbol}_reduce_leaves(i32 %lo, i32 %hi, ptr %leaves, ptr %out) nounwind #0 {{\nentry:");
    let _ = writeln!(ir, "  %n = sub i32 %hi, %lo\n  %empty = icmp eq i32 %n, 0\n  br i1 %empty, label %ret_z, label %chk1\nret_z:\n  store {sty} {z}, ptr %out, align {al}\n  ret void\nchk1:");
    let _ = writeln!(ir, "  %one = icmp eq i32 %n, 1\n  br i1 %one, label %leaf, label %split\nleaf:");
    let _ = writeln!(ir, "  %sp = getelementptr {sty}, ptr %leaves, i32 %lo\n  %sv = load {sty}, ptr %sp, align {al}\n  store {sty} %sv, ptr %out, align {al}\n  ret void\nsplit:");
    let _ = writeln!(ir, "  %half = lshr i32 %n, 1\n  %mid = add i32 %lo, %half");
    let _ = writeln!(ir, "  %lbuf = alloca {sty}, align {al}\n  %rbuf = alloca {sty}, align {al}");
    let _ = writeln!(ir, "  call void @{symbol}_reduce_leaves(i32 %lo, i32 %mid, ptr %leaves, ptr %lbuf)");
    let _ = writeln!(ir, "  call void @{symbol}_reduce_leaves(i32 %mid, i32 %hi, ptr %leaves, ptr %rbuf)");
    let _ = writeln!(ir, "  call void @{symbol}_merge(ptr %lbuf, ptr %rbuf, ptr %out)\n  ret void\n}}");
    emitted_variants.push(format!("{symbol}_reduce_leaves"));

    // 4. Top-level guarded scalar / simd / auto entry points.
    let emit_reduce_guard = |ir: &mut String| {
        let mask = elem.bytes() - 1;
        let _ = writeln!(ir, "  %neg = icmp slt i32 %count, 0");
        let _ = writeln!(ir, "  %ip = ptrtoint ptr %in to i64\n  %op = ptrtoint ptr %out to i64");
        let _ = writeln!(ir, "  %ni = icmp eq i64 %ip, 0\n  %no = icmp eq i64 %op, 0\n  %null = or i1 %ni, %no");
        let _ = writeln!(ir, "  %bits = or i64 %ip, %op\n  %low = and i64 %bits, {mask}\n  %unaligned = icmp ne i64 %low, 0");
        let _ = writeln!(ir, "  %badp = or i1 %null, %unaligned\n  %reject = or i1 %neg, %badp");
        let _ = writeln!(ir, "  br i1 %reject, label %invalid, label %start\ninvalid:\n  ret i32 0\nstart:");
    };
    let _ = writeln!(ir, "\ndefine i32 @{symbol}_scalar(i32 %count, ptr %in, ptr %out) nounwind #0 {{\nentry:");
    emit_reduce_guard(&mut ir);
    let _ = writeln!(ir, "  call void @{symbol}_scalar_leaf(i32 0, i32 %count, ptr %in, ptr %out)\n  ret i32 1\n}}");
    let _ = writeln!(ir, "\ndefine i32 @{symbol}_simd(i32 %count, ptr %in, ptr %out) nounwind #0 {{\nentry:");
    emit_reduce_guard(&mut ir);
    let _ = writeln!(ir, "  call void @{best_leaf}(i32 0, i32 %count, ptr %in, ptr %out)\n  ret i32 1\n}}");
    let _ = writeln!(ir, "\ndefine i32 @{symbol}_auto(i32 %count, ptr %in, ptr %out) nounwind #0 {{\nentry:");
    if best_lanes > 1 {
        let _ = writeln!(ir, "  %short = icmp ult i32 %count, {k}\n  br i1 %short, label %scalar, label %simd");
        let _ = writeln!(ir, "scalar:\n  %es = tail call i32 @{symbol}_scalar(i32 %count, ptr %in, ptr %out) noinline\n  ret i32 %es");
        let _ = writeln!(ir, "simd:\n  %vs = tail call i32 @{symbol}_simd(i32 %count, ptr %in, ptr %out) noinline\n  ret i32 %vs\n}}");
    } else {
        let _ = writeln!(ir, "  %es = tail call i32 @{symbol}_scalar(i32 %count, ptr %in, ptr %out) noinline\n  ret i32 %es\n}}");
    }
    emitted_variants.push(format!("{symbol}_scalar"));
    emitted_variants.push(format!("{symbol}_simd"));
    emitted_variants.push(format!("{symbol}_auto"));

    Ok(EmittedCpuKernel {
        ir,
        decls,
        report: CpuKernelReport {
            function: symbol.to_owned(),
            kind: "reduce",
            elem_ty: elem.name().to_owned(),
            target_triple: triple.to_owned(),
            requested_cpu: resolved.requested.clone(),
            resolved_cpu: resolved.cpu.clone(),
            available_bits,
            selected_bits: if best_lanes > 1 { best_lanes * elem.bits() } else { 0 },
            lanes: best_lanes,
            tree_lanes: k,
            emitted_variants,
            missed,
        },
    })
}
