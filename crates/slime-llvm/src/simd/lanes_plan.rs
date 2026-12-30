//! Validation, local typing, and pointer/alias guard emission for `@lanes`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Write as _;

use slime_mir::{
    BinOp, BlockId, ConstValue, Function, Operand, Rvalue, Statement, Terminator, Type, UnOp,
};

use super::compute::{MissedOptReason, MissedOptReport};
use super::vec_elem::{fmt_vec_or_scalar, SimdIsa, VecElemTy};
use crate::emit::{fmt_f32, fmt_f64};

/// Options controlling `@lanes` lowering and strict NaN canonicalization.
#[derive(Clone, Copy, Debug)]
pub struct LanesOptions {
    /// Canonicalize NaN outputs of FP arithmetic to match Slime's scalar NaN contract.
    pub strict_nan: bool,
    /// Optional explicit lane count override (`None` = natural `isa.base_lanes(ret_elem)`).
    pub explicit_lanes: Option<u32>,
    /// LLVM loop metadata node ID disabling auto-vectorization of the scalar oracle/tail.
    pub scalar_loop_md: usize,
    /// Optional `!prof !<id>` node ID weighting cold trap/overflow branches as unlikely.
    pub cold_true_md: Option<usize>,
}

impl Default for LanesOptions {
    fn default() -> Self {
        Self {
            strict_nan: true,
            explicit_lanes: None,
            scalar_loop_md: 0,
            cold_true_md: None,
        }
    }
}

/// Validated acyclic CFG plan for a `@lanes` function.
pub struct LanesPlan {
    pub func_name: String,
    pub param_elems: Vec<LaneLocalTy>,
    pub ret_elem: LaneLocalTy,
    pub local_tys: Vec<LaneLocalTy>,
    /// Blocks in topological order (entry block is always first).
    pub topo: Vec<BlockId>,
    /// Predecessors for each block in `topo`.
    pub preds: BTreeMap<BlockId, Vec<BlockId>>,
}

/// Scalar type permitted inside `@lanes` locals (primitives + `bool`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LaneLocalTy {
    Bool,
    Val(VecElemTy),
}

impl LaneLocalTy {
    pub fn from_mir(ty: &Type) -> Option<Self> {
        match ty {
            Type::Bool => Some(Self::Bool),
            other => VecElemTy::from_mir(other).map(Self::Val),
        }
    }

    pub const fn llvm_scalar_ty(self) -> &'static str {
        match self {
            Self::Bool => "i1",
            Self::Val(v) => v.llvm_ty(),
        }
    }

    pub const fn mem_bytes(self) -> u32 {
        match self {
            Self::Bool => 1,
            Self::Val(v) => v.bytes(),
        }
    }

    pub const fn bit_width(self) -> u32 {
        match self {
            Self::Bool => 1,
            Self::Val(v) => v.bits(),
        }
    }

    pub fn zero_scalar(self) -> &'static str {
        match self {
            Self::Bool => "false",
            Self::Val(v) => v.zero_lit(),
        }
    }

    pub fn llvm_ty(self, lanes: u32) -> String {
        fmt_vec_or_scalar(self.llvm_scalar_ty(), lanes)
    }

    pub fn storage_llvm_ty(self) -> &'static str {
        match self {
            Self::Bool => "i8",
            Self::Val(v) => v.llvm_ty(),
        }
    }
}

/// Emitted `@lanes` kernel IR fragment for a single ISA variant.
#[derive(Clone, Debug)]
pub struct EmittedLanesVariant {
    pub symbol: String,
    pub isa: SimdIsa,
    pub lanes: u32,
    pub ir: String,
    pub decls: BTreeSet<String>,
    pub attr_group: String,
}

/// Validates that `func` is a pure, acyclic scalar function eligible for `@lanes`.
pub fn plan_lanes_func(func: &Function) -> Result<LanesPlan, Box<MissedOptReport>> {
    let stage = "lanes-ifconv";
    if func.is_fast_math {
        return Err(Box::new(MissedOptReport::new(
            &func.name,
            stage,
            MissedOptReason::FastMathEnabled,
            "fast-math `@lanes` kernels are rejected to preserve bit-exact scalar parity",
            "remove `@fast_math` from the `@lanes` function",
        )));
    }
    if func.param_count == 0 || func.param_count > 16 {
        return Err(Box::new(MissedOptReport::new(
            &func.name,
            stage,
            MissedOptReason::UnsupportedParamCount {
                expected: "1..=16",
                got: func.param_count,
            },
            format!(
                "`@lanes` function has {} parameters (expected 1..=16)",
                func.param_count
            ),
            "use 1 to 16 scalar lane parameters",
        )));
    }
    let ret_elem = LaneLocalTy::from_mir(&func.ret_ty).ok_or_else(|| {
        Box::new(MissedOptReport::new(
            &func.name,
            stage,
            MissedOptReason::UnsupportedReturnType {
                ty: format!("{:?}", func.ret_ty),
            },
            format!("unsupported `@lanes` return type {:?}", func.ret_ty),
            "return a scalar integer, float, or bool",
        ))
    })?;
    let mut local_tys = Vec::with_capacity(func.locals.len());
    for (idx, local) in func.locals.iter().enumerate() {
        let lty = LaneLocalTy::from_mir(&local.ty).ok_or_else(|| {
            Box::new(MissedOptReport::new(
                &func.name,
                stage,
                MissedOptReason::UnsupportedParamType {
                    index: idx,
                    ty: format!("{:?}", local.ty),
                },
                format!("unsupported `@lanes` local %{idx} type {:?}", local.ty),
                "keep all `@lanes` parameters and locals scalar primitives or bool",
            ))
        })?;
        local_tys.push(lty);
    }
    let param_elems = local_tys[..func.param_count].to_vec();

    // Verify all statements/terminators are supported and build predecessor map.
    let block_count = func.blocks.len();
    let mut preds: BTreeMap<BlockId, Vec<BlockId>> = BTreeMap::new();
    let mut in_deg = vec![0usize; block_count];
    for bb in &func.blocks {
        preds.entry(bb.id).or_default();
        for (si, stmt) in bb.stmts.iter().enumerate() {
            match stmt {
                Statement::StorageLive { .. }
                | Statement::StorageDead { .. }
                | Statement::Nop { .. }
                | Statement::Assert { .. } => {}
                Statement::Assign { place, rvalue, .. } if place.projections.is_empty() => {
                    validate_rvalue(&func.name, stage, si, rvalue)?;
                }
                other => {
                    return Err(Box::new(MissedOptReport::new(
                        &func.name,
                        stage,
                        MissedOptReason::NonArithmeticStatement {
                            index: si,
                            detail: format!("{other:?}"),
                        },
                        format!("unsupported `@lanes` statement {other:?}"),
                        "remove memory, heap, table, or capability operations from `@lanes`",
                    )));
                }
            }
        }
        match &bb.terminator {
            Terminator::Goto(_)
            | Terminator::Branch { .. }
            | Terminator::SwitchInt { .. }
            | Terminator::Return { .. }
            | Terminator::Trap { .. }
            | Terminator::Unreachable { .. } => {}
            Terminator::Call { .. } => {
                return Err(Box::new(MissedOptReport::new(
                    &func.name,
                    stage,
                    MissedOptReason::NonArithmeticStatement {
                        index: 0,
                        detail: "call terminator".to_owned(),
                    },
                    "non-inlined calls are not supported inside `@lanes`",
                    "inline helper expressions or restrict body to scalar ops and branches",
                )));
            }
        }
        let mut seen = BTreeSet::new();
        for succ in bb.terminator.successors() {
            if succ.index() >= block_count {
                return Err(Box::new(MissedOptReport::new(
                    &func.name,
                    stage,
                    MissedOptReason::NonReturnTerminator,
                    format!("successor block {} out of bounds", succ.0),
                    "ensure valid MIR CFG",
                )));
            }
            if seen.insert(succ) {
                preds.entry(succ).or_default().push(bb.id);
                in_deg[succ.index()] += 1;
            }
        }
    }

    // Kahn's topological sort; rejects cycles cleanly.
    let mut queue = VecDeque::new();
    for bb in &func.blocks {
        if in_deg[bb.id.index()] == 0 {
            queue.push_back(bb.id);
        }
    }
    let mut topo = Vec::with_capacity(block_count);
    while let Some(bid) = queue.pop_front() {
        topo.push(bid);
        let mut seen = BTreeSet::new();
        for succ in func.blocks[bid.index()].terminator.successors() {
            if seen.insert(succ) {
                let d = &mut in_deg[succ.index()];
                *d -= 1;
                if *d == 0 {
                    queue.push_back(succ);
                }
            }
        }
    }
    if topo.len() != block_count {
        return Err(Box::new(MissedOptReport::new(
            &func.name,
            stage,
            MissedOptReason::MultipleBasicBlocks { count: block_count },
            "`@lanes` CFG contains a loop/cycle; only acyclic branches are if-converted",
            "unroll inner loops or keep `@lanes` control flow acyclic",
        )));
    }
    // Guarantee entry_block is processed first (ignore unreachable blocks outside entry reachability).
    let mut reachable = BTreeSet::new();
    let mut stack = vec![func.entry_block];
    while let Some(b) = stack.pop() {
        if reachable.insert(b) {
            for s in func.blocks[b.index()].terminator.successors() {
                stack.push(s);
            }
        }
    }
    topo.retain(|b| reachable.contains(b));
    for list in preds.values_mut() {
        list.retain(|p| reachable.contains(p));
    }

    Ok(LanesPlan {
        func_name: func.name.clone(),
        param_elems,
        ret_elem,
        local_tys,
        topo,
        preds,
    })
}

fn validate_rvalue(
    fn_name: &str,
    stage: &'static str,
    index: usize,
    rv: &Rvalue,
) -> Result<(), Box<MissedOptReport>> {
    match rv {
        Rvalue::Use(_) | Rvalue::Cast { .. } => Ok(()),
        Rvalue::UnaryOp { op, .. } => match op {
            UnOp::CheckedNeg
            | UnOp::WrapNeg
            | UnOp::FNeg
            | UnOp::FAbs
            | UnOp::FSqrt
            | UnOp::FFloor
            | UnOp::FCeil
            | UnOp::Not
            | UnOp::BitNot
            | UnOp::CountOnes
            | UnOp::LeadingZeros
            | UnOp::TrailingZeros => Ok(()),
            other => Err(Box::new(MissedOptReport::new(
                fn_name,
                stage,
                MissedOptReason::UnsupportedOperator {
                    op: format!("{other:?}"),
                },
                format!("unsupported `@lanes` unary operator {other:?}"),
                "use arithmetic, bitwise, not, abs, sqrt, floor, ceil, or bit counts",
            ))),
        },
        Rvalue::BinaryOp { op, .. } => match op {
            BinOp::CheckedAdd
            | BinOp::CheckedSub
            | BinOp::CheckedMul
            | BinOp::CheckedDiv
            | BinOp::CheckedRem
            | BinOp::WrapAdd
            | BinOp::WrapSub
            | BinOp::WrapMul
            | BinOp::SatAdd
            | BinOp::SatSub
            | BinOp::BitAnd
            | BinOp::BitOr
            | BinOp::BitXor
            | BinOp::Shl
            | BinOp::Shr
            | BinOp::FAdd
            | BinOp::FSub
            | BinOp::FMul
            | BinOp::FDiv
            | BinOp::FMin
            | BinOp::FMax
            | BinOp::Eq
            | BinOp::Ne
            | BinOp::Lt
            | BinOp::Le
            | BinOp::Gt
            | BinOp::Ge
            | BinOp::And
            | BinOp::Or => Ok(()),
            other => Err(Box::new(MissedOptReport::new(
                fn_name,
                stage,
                MissedOptReason::UnsupportedOperator {
                    op: format!("{other:?}"),
                },
                format!("unsupported `@lanes` binary operator {other:?}"),
                "remove transcendental or vector-aggregate ops inside scalar `@lanes` body",
            ))),
        },
        other => Err(Box::new(MissedOptReport::new(
            fn_name,
            stage,
            MissedOptReason::NonArithmeticStatement {
                index,
                detail: format!("{other:?}"),
            },
            format!("unsupported `@lanes` rvalue {other:?}"),
            "use plain scalar operations and branches",
        ))),
    }
}

pub(crate) fn fmt_const_scalar(lty: LaneLocalTy, c: &ConstValue) -> Result<String, String> {
    match (lty, c) {
        (LaneLocalTy::Bool, ConstValue::Bool(b)) => Ok(if *b { "true" } else { "false" }.to_owned()),
        (LaneLocalTy::Val(VecElemTy::I32), ConstValue::I32(v)) => Ok(v.to_string()),
        (LaneLocalTy::Val(VecElemTy::U32), ConstValue::U32(v)) => Ok((*v as i32).to_string()),
        (LaneLocalTy::Val(VecElemTy::I64), ConstValue::I64(v)) => Ok(v.to_string()),
        (LaneLocalTy::Val(VecElemTy::U64), ConstValue::U64(v)) => Ok((*v as i64).to_string()),
        (LaneLocalTy::Val(VecElemTy::F32), ConstValue::F32(v)) => Ok(fmt_f32(*v)),
        (LaneLocalTy::Val(VecElemTy::F64), ConstValue::F64(v)) => Ok(fmt_f64(*v)),
        _ => Err(format!("constant {c:?} does not match lane type {lty:?}")),
    }
}

pub(crate) fn operand_local_ty(plan: &LanesPlan, op: &Operand) -> Result<LaneLocalTy, String> {
    match op {
        Operand::Copy(p) | Operand::Move(p) if p.projections.is_empty() => {
            Ok(plan.local_tys[p.local.index()])
        }
        Operand::Const(c) => match c {
            ConstValue::Bool(_) => Ok(LaneLocalTy::Bool),
            ConstValue::I32(_) => Ok(LaneLocalTy::Val(VecElemTy::I32)),
            ConstValue::U32(_) => Ok(LaneLocalTy::Val(VecElemTy::U32)),
            ConstValue::I64(_) => Ok(LaneLocalTy::Val(VecElemTy::I64)),
            ConstValue::U64(_) => Ok(LaneLocalTy::Val(VecElemTy::U64)),
            ConstValue::F32(_) => Ok(LaneLocalTy::Val(VecElemTy::F32)),
            ConstValue::F64(_) => Ok(LaneLocalTy::Val(VecElemTy::F64)),
            other => Err(format!("unsupported `@lanes` constant {other:?}")),
        },
        other => Err(format!("unsupported `@lanes` operand {other:?}")),
    }
}

pub(crate) fn ptr_param_list(arity: usize, with_noalias: bool) -> String {
    let qa = if with_noalias { " noalias readonly" } else { "" };
    let qo = if with_noalias { " noalias" } else { "" };
    (0..arity)
        .map(|i| format!("ptr{qa} %in{i}"))
        .chain([format!("ptr{qo} %out")])
        .collect::<Vec<_>>()
        .join(", ")
}

pub(crate) fn emit_lanes_guard(
    param_elems: &[LaneLocalTy],
    ret_elem: LaneLocalTy,
    minimum: u32,
) -> String {
    let mut g = format!("  %short_count = icmp slt i32 %count, {minimum}\n");
    let _ = writeln!(g, "  %oo = ptrtoint ptr %out to i64");
    let _ = writeln!(g, "  %null_acc0 = icmp eq i64 %oo, 0");
    let _ = writeln!(g, "  %ret_low = and i64 %oo, {}", ret_elem.mem_bytes() - 1);
    let _ = writeln!(g, "  %align_acc0 = icmp ne i64 %ret_low, 0");
    let _ = writeln!(g, "  %len64 = zext i32 %count to i64");
    let _ = writeln!(g, "  %out_bytes = mul i64 %len64, {}", ret_elem.mem_bytes());
    let mut alias_acc = "false".to_owned();
    for (i, ty) in param_elems.iter().enumerate() {
        let next = i + 1;
        let eb = ty.mem_bytes();
        let _ = writeln!(g, "  %pi{i} = ptrtoint ptr %in{i} to i64");
        let _ = writeln!(g, "  %ni{i} = icmp eq i64 %pi{i}, 0");
        let _ = writeln!(g, "  %null_acc{next} = or i1 %null_acc{i}, %ni{i}");
        let _ = writeln!(g, "  %alow{i} = and i64 %pi{i}, {}", eb - 1);
        let _ = writeln!(g, "  %abad{i} = icmp ne i64 %alow{i}, 0");
        let _ = writeln!(g, "  %align_acc{next} = or i1 %align_acc{i}, %abad{i}");
        let _ = writeln!(g, "  %in_bytes{i} = mul i64 %len64, {eb}");
        let _ = writeln!(g, "  %d_io{i} = sub i64 %pi{i}, %oo");
        let _ = writeln!(g, "  %d_oi{i} = sub i64 %oo, %pi{i}");
        let _ = writeln!(g, "  %ov_io{i} = icmp ult i64 %d_io{i}, %out_bytes");
        let _ = writeln!(g, "  %ov_oi{i} = icmp ult i64 %d_oi{i}, %in_bytes{i}");
        let _ = writeln!(g, "  %al{i} = or i1 %ov_io{i}, %ov_oi{i}");
        let next_alias = format!("%alias_acc{next}");
        let _ = writeln!(g, "  {next_alias} = or i1 {alias_acc}, %al{i}");
        alias_acc = next_alias;
    }
    let n = param_elems.len();
    let _ = writeln!(g, "  %bad_ptr = or i1 %null_acc{n}, %align_acc{n}");
    let _ = writeln!(g, "  %bad_range = or i1 %short_count, {alias_acc}");
    let _ = writeln!(g, "  %reject = or i1 %bad_ptr, %bad_range");
    let _ = writeln!(
        g,
        "  br i1 %reject, label %invalid, label %start\ninvalid:\n  ret i32 0\nstart:"
    );
    g
}
