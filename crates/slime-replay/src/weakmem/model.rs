//! Core types, ordering rules, program IR, and JSON-serializable replay traces.

use std::collections::BTreeSet;
use std::fmt;

use crate::error::ReplayError;
use crate::mini_json::{parse as parse_json, Json};

/// Reserved thread identifier for initial memory writes that happen-before all threads.
pub const INIT_TID: ThreadId = ThreadId(u16::MAX);

/// Maximum register index permitted in a bounded weak-memory program.
pub const MAX_REGS: u16 = 64;

/// Named atomic memory ordering matching `SlimeMemOrder` (`runtime/slime-rt-c/slime_primitives.h`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u32)]
pub enum MemoryOrder {
    Relaxed = 0,
    Acquire = 1,
    Release = 2,
    AcqRel = 3,
    SeqCst = 4,
}

impl MemoryOrder {
    pub const fn code(self) -> u32 {
        self as u32
    }

    pub const fn from_code(code: u32) -> Option<Self> {
        match code {
            0 => Some(Self::Relaxed),
            1 => Some(Self::Acquire),
            2 => Some(Self::Release),
            3 => Some(Self::AcqRel),
            4 => Some(Self::SeqCst),
            _ => None,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Relaxed => "relaxed",
            Self::Acquire => "acquire",
            Self::Release => "release",
            Self::AcqRel => "acq_rel",
            Self::SeqCst => "seq_cst",
        }
    }

    pub fn parse_name(name: &str) -> Option<Self> {
        match name {
            "relaxed" => Some(Self::Relaxed),
            "acquire" => Some(Self::Acquire),
            "release" => Some(Self::Release),
            "acq_rel" => Some(Self::AcqRel),
            "seq_cst" => Some(Self::SeqCst),
            _ => None,
        }
    }

    pub const fn rank(self) -> u8 {
        match self {
            Self::Relaxed => 0,
            Self::Acquire | Self::Release => 1,
            Self::AcqRel => 2,
            Self::SeqCst => 3,
        }
    }

    pub const fn is_acquire(self) -> bool {
        matches!(self, Self::Acquire | Self::AcqRel | Self::SeqCst)
    }

    pub const fn is_release(self) -> bool {
        matches!(self, Self::Release | Self::AcqRel | Self::SeqCst)
    }

    pub const fn is_seq_cst(self) -> bool {
        matches!(self, Self::SeqCst)
    }

    pub const fn is_valid_load(self) -> bool {
        matches!(self, Self::Relaxed | Self::Acquire | Self::SeqCst)
    }

    pub const fn is_valid_store(self) -> bool {
        matches!(self, Self::Relaxed | Self::Release | Self::SeqCst)
    }

    pub const fn is_valid_fence(self) -> bool {
        matches!(self, Self::Acquire | Self::Release | Self::AcqRel | Self::SeqCst)
    }

    pub const fn validate_load(self) -> Result<Self, OrderingError> {
        if self.is_valid_load() {
            Ok(self)
        } else {
            Err(OrderingError::InvalidLoad(self))
        }
    }

    pub const fn validate_store(self) -> Result<Self, OrderingError> {
        if self.is_valid_store() {
            Ok(self)
        } else {
            Err(OrderingError::InvalidStore(self))
        }
    }

    pub const fn validate_fence(self) -> Result<Self, OrderingError> {
        if self.is_valid_fence() {
            Ok(self)
        } else {
            Err(OrderingError::InvalidFence(self))
        }
    }

    /// Validates a C11 §7.17.7.4 compare-exchange ordering pair (matches `slime_prim_order_valid_cas`).
    pub const fn validate_cas(success: Self, failure: Self) -> Result<(), OrderingError> {
        if !failure.is_valid_load() {
            return Err(OrderingError::InvalidCasFailure { success, failure });
        }
        if matches!((success, failure), (Self::Release, Self::Acquire))
            || failure.rank() > success.rank()
        {
            return Err(OrderingError::CasFailureStrongerThanSuccess { success, failure });
        }
        Ok(())
    }
}

/// Memory ordering validation failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OrderingError {
    InvalidLoad(MemoryOrder),
    InvalidStore(MemoryOrder),
    InvalidFence(MemoryOrder),
    InvalidCasFailure {
        success: MemoryOrder,
        failure: MemoryOrder,
    },
    CasFailureStrongerThanSuccess {
        success: MemoryOrder,
        failure: MemoryOrder,
    },
}

impl fmt::Display for OrderingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidLoad(o) => write!(f, "invalid load ordering: {}", o.name()),
            Self::InvalidStore(o) => write!(f, "invalid store ordering: {}", o.name()),
            Self::InvalidFence(o) => write!(f, "invalid fence ordering: {}", o.name()),
            Self::InvalidCasFailure { success, failure } => write!(
                f,
                "invalid CAS failure ordering {} (success {})",
                failure.name(),
                success.name()
            ),
            Self::CasFailureStrongerThanSuccess { success, failure } => write!(
                f,
                "CAS failure ordering {} is stronger than success ordering {}",
                failure.name(),
                success.name()
            ),
        }
    }
}

impl std::error::Error for OrderingError {}

/// Errors produced when validating a [`Program`] before checking.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WeakMemError {
    Ordering(OrderingError),
    EmptyInit,
    DuplicateLocation(LocId),
    UnknownLocation(LocId),
    InvalidRegister(RegId),
    UnknownThread(ThreadId),
    InvalidReplay(String),
}

impl fmt::Display for WeakMemError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ordering(err) => write!(f, "{err}"),
            Self::EmptyInit => write!(f, "program must declare at least one memory location"),
            Self::DuplicateLocation(loc) => write!(f, "duplicate initial location {}", loc.0),
            Self::UnknownLocation(loc) => write!(f, "unknown memory location {}", loc.0),
            Self::InvalidRegister(reg) => {
                write!(f, "register r{} exceeds MAX_REGS ({MAX_REGS})", reg.0)
            }
            Self::UnknownThread(tid) => write!(f, "unknown thread {}", tid.0),
            Self::InvalidReplay(msg) => write!(f, "replay mismatch: {msg}"),
        }
    }
}

impl std::error::Error for WeakMemError {}

impl From<OrderingError> for WeakMemError {
    fn from(value: OrderingError) -> Self {
        Self::Ordering(value)
    }
}

/// Memory consistency model enforced by the checker.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MemoryModel {
    Sc,
    Tso,
    Pso,
    Rc11,
    ArmV8,
}

impl MemoryModel {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Sc => "SC",
            Self::Tso => "TSO",
            Self::Pso => "PSO",
            Self::Rc11 => "RC11",
            Self::ArmV8 => "ARMv8",
        }
    }

    pub fn parse_name(name: &str) -> Option<Self> {
        match name {
            "SC" => Some(Self::Sc),
            "TSO" => Some(Self::Tso),
            "PSO" => Some(Self::Pso),
            "RC11" => Some(Self::Rc11),
            "ARMv8" => Some(Self::ArmV8),
            _ => None,
        }
    }
}

/// Shared memory location identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LocId(pub u16);

/// Thread-local register identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RegId(pub u16);

/// Thread identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ThreadId(pub u16);

/// Atomic read-modify-write arithmetic/bitwise operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RmwKind {
    Swap,
    FetchAdd,
    FetchSub,
    FetchAnd,
    FetchOr,
    FetchXor,
}

impl RmwKind {
    pub const fn apply(self, current: u64, arg: u64) -> u64 {
        match self {
            Self::Swap => arg,
            Self::FetchAdd => current.wrapping_add(arg),
            Self::FetchSub => current.wrapping_sub(arg),
            Self::FetchAnd => current & arg,
            Self::FetchOr => current | arg,
            Self::FetchXor => current ^ arg,
        }
    }
}

/// Pure `u64` expression over thread-local registers (booleans are `0` / `1`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Expr {
    Const(u64),
    Reg(RegId),
    Add(Box<Expr>, Box<Expr>),
    Sub(Box<Expr>, Box<Expr>),
    BitAnd(Box<Expr>, Box<Expr>),
    BitOr(Box<Expr>, Box<Expr>),
    BitXor(Box<Expr>, Box<Expr>),
    Shl(Box<Expr>, Box<Expr>),
    Shr(Box<Expr>, Box<Expr>),
    Eq(Box<Expr>, Box<Expr>),
    Ne(Box<Expr>, Box<Expr>),
    Lt(Box<Expr>, Box<Expr>),
    Le(Box<Expr>, Box<Expr>),
    Gt(Box<Expr>, Box<Expr>),
    Ge(Box<Expr>, Box<Expr>),
    Not(Box<Expr>),
    Select {
        cond: Box<Expr>,
        then_val: Box<Expr>,
        else_val: Box<Expr>,
    },
}

impl Expr {
    pub fn eval(&self, regs: &[u64; MAX_REGS as usize]) -> u64 {
        match self {
            Self::Const(v) => *v,
            Self::Reg(r) => regs[r.0 as usize],
            Self::Add(a, b) => a.eval(regs).wrapping_add(b.eval(regs)),
            Self::Sub(a, b) => a.eval(regs).wrapping_sub(b.eval(regs)),
            Self::BitAnd(a, b) => a.eval(regs) & b.eval(regs),
            Self::BitOr(a, b) => a.eval(regs) | b.eval(regs),
            Self::BitXor(a, b) => a.eval(regs) ^ b.eval(regs),
            Self::Shl(a, b) => a.eval(regs).wrapping_shl((b.eval(regs) & 63) as u32),
            Self::Shr(a, b) => a.eval(regs).wrapping_shr((b.eval(regs) & 63) as u32),
            Self::Eq(a, b) => u64::from(a.eval(regs) == b.eval(regs)),
            Self::Ne(a, b) => u64::from(a.eval(regs) != b.eval(regs)),
            Self::Lt(a, b) => u64::from(a.eval(regs) < b.eval(regs)),
            Self::Le(a, b) => u64::from(a.eval(regs) <= b.eval(regs)),
            Self::Gt(a, b) => u64::from(a.eval(regs) > b.eval(regs)),
            Self::Ge(a, b) => u64::from(a.eval(regs) >= b.eval(regs)),
            Self::Not(a) => u64::from(a.eval(regs) == 0),
            Self::Select {
                cond,
                then_val,
                else_val,
            } => {
                if cond.eval(regs) != 0 {
                    then_val.eval(regs)
                } else {
                    else_val.eval(regs)
                }
            }
        }
    }

    pub(crate) fn used_regs_mask(&self) -> u64 {
        match self {
            Self::Const(_) => 0,
            Self::Reg(r) => 1u64 << r.0,
            Self::Not(a) => a.used_regs_mask(),
            Self::Add(a, b)
            | Self::Sub(a, b)
            | Self::BitAnd(a, b)
            | Self::BitOr(a, b)
            | Self::BitXor(a, b)
            | Self::Shl(a, b)
            | Self::Shr(a, b)
            | Self::Eq(a, b)
            | Self::Ne(a, b)
            | Self::Lt(a, b)
            | Self::Le(a, b)
            | Self::Gt(a, b)
            | Self::Ge(a, b) => a.used_regs_mask() | b.used_regs_mask(),
            Self::Select {
                cond,
                then_val,
                else_val,
            } => cond.used_regs_mask() | then_val.used_regs_mask() | else_val.used_regs_mask(),
        }
    }

    pub(crate) fn validate_regs(&self) -> Result<(), WeakMemError> {
        match self {
            Self::Const(_) => Ok(()),
            Self::Reg(r) => {
                if r.0 >= MAX_REGS {
                    Err(WeakMemError::InvalidRegister(*r))
                } else {
                    Ok(())
                }
            }
            Self::Not(a) => a.validate_regs(),
            Self::Add(a, b)
            | Self::Sub(a, b)
            | Self::BitAnd(a, b)
            | Self::BitOr(a, b)
            | Self::BitXor(a, b)
            | Self::Shl(a, b)
            | Self::Shr(a, b)
            | Self::Eq(a, b)
            | Self::Ne(a, b)
            | Self::Lt(a, b)
            | Self::Le(a, b)
            | Self::Gt(a, b)
            | Self::Ge(a, b) => {
                a.validate_regs()?;
                b.validate_regs()
            }
            Self::Select {
                cond,
                then_val,
                else_val,
            } => {
                cond.validate_regs()?;
                then_val.validate_regs()?;
                else_val.validate_regs()
            }
        }
    }
}

/// One instruction in a thread program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Op {
    Load {
        dst: RegId,
        loc: LocId,
        order: MemoryOrder,
    },
    Store {
        loc: LocId,
        val: Expr,
        order: MemoryOrder,
    },
    PlainLoad {
        dst: RegId,
        loc: LocId,
    },
    PlainStore {
        loc: LocId,
        val: Expr,
    },
    Rmw {
        dst: RegId,
        loc: LocId,
        kind: RmwKind,
        arg: Expr,
        order: MemoryOrder,
    },
    Cas {
        dst_prev: RegId,
        dst_ok: RegId,
        loc: LocId,
        expected: Expr,
        desired: Expr,
        success: MemoryOrder,
        failure: MemoryOrder,
    },
    Fence {
        order: MemoryOrder,
    },
    Local {
        dst: RegId,
        expr: Expr,
    },
    If {
        cond: Expr,
        then_ops: Vec<Op>,
        else_ops: Vec<Op>,
    },
    Assume {
        cond: Expr,
    },
    Assert {
        cond: Expr,
        label: String,
    },
}

/// One thread in a bounded concurrent test.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadProgram {
    pub name: String,
    pub ops: Vec<Op>,
}

/// Binding source for [`Invariant::RequireFinalExpr`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Binding {
    ThreadReg(ThreadId, RegId),
    FinalMem(LocId),
}

/// Serializable invariant checked on every consistent complete execution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Invariant {
    ForbidFinalRegs {
        name: String,
        conds: Vec<(ThreadId, RegId, u64)>,
    },
    ForbidFinalState {
        name: String,
        regs: Vec<(ThreadId, RegId, u64)>,
        mem: Vec<(LocId, u64)>,
    },
    RequireFinalExpr {
        name: String,
        bindings: Vec<(RegId, Binding)>,
        cond: Expr,
    },
}

/// Complete bounded concurrent program checked by [`crate::weakmem::check_program`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program {
    pub name: String,
    pub init: Vec<(LocId, u64)>,
    pub loc_names: Vec<String>,
    pub threads: Vec<ThreadProgram>,
    pub invariants: Vec<Invariant>,
    pub check_data_races: bool,
}

impl Program {
    pub fn loc_name(&self, loc: LocId) -> &str {
        self.loc_names
            .get(loc.0 as usize)
            .map(String::as_str)
            .unwrap_or("?")
    }

    pub fn validate(&self) -> Result<(), WeakMemError> {
        if self.init.is_empty() {
            return Err(WeakMemError::EmptyInit);
        }
        let mut locs = BTreeSet::new();
        for &(loc, _) in &self.init {
            if !locs.insert(loc) {
                return Err(WeakMemError::DuplicateLocation(loc));
            }
        }
        for thread in &self.threads {
            validate_ops(&thread.ops, &locs)?;
        }
        let thread_count = self.threads.len();
        for inv in &self.invariants {
            match inv {
                Invariant::ForbidFinalRegs { conds, .. } => {
                    for &(tid, reg, _) in conds {
                        check_tid(tid, thread_count)?;
                        check_reg(reg)?;
                    }
                }
                Invariant::ForbidFinalState { regs, mem, .. } => {
                    for &(tid, reg, _) in regs {
                        check_tid(tid, thread_count)?;
                        check_reg(reg)?;
                    }
                    for &(loc, _) in mem {
                        check_loc(loc, &locs)?;
                    }
                }
                Invariant::RequireFinalExpr { bindings, cond, .. } => {
                    cond.validate_regs()?;
                    for &(dst, binding) in bindings {
                        check_reg(dst)?;
                        match binding {
                            Binding::ThreadReg(tid, reg) => {
                                check_tid(tid, thread_count)?;
                                check_reg(reg)?;
                            }
                            Binding::FinalMem(loc) => check_loc(loc, &locs)?,
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

fn check_loc(loc: LocId, locs: &BTreeSet<LocId>) -> Result<(), WeakMemError> {
    if locs.contains(&loc) {
        Ok(())
    } else {
        Err(WeakMemError::UnknownLocation(loc))
    }
}

fn check_reg(reg: RegId) -> Result<(), WeakMemError> {
    if reg.0 < MAX_REGS {
        Ok(())
    } else {
        Err(WeakMemError::InvalidRegister(reg))
    }
}

fn check_tid(tid: ThreadId, thread_count: usize) -> Result<(), WeakMemError> {
    if (tid.0 as usize) < thread_count {
        Ok(())
    } else {
        Err(WeakMemError::UnknownThread(tid))
    }
}

fn validate_ops(ops: &[Op], locs: &BTreeSet<LocId>) -> Result<(), WeakMemError> {
    for op in ops {
        match op {
            Op::Load { dst, loc, order } => {
                check_reg(*dst)?;
                check_loc(*loc, locs)?;
                order.validate_load()?;
            }
            Op::Store { loc, val, order } => {
                check_loc(*loc, locs)?;
                val.validate_regs()?;
                order.validate_store()?;
            }
            Op::PlainLoad { dst, loc } => {
                check_reg(*dst)?;
                check_loc(*loc, locs)?;
            }
            Op::PlainStore { loc, val } => {
                check_loc(*loc, locs)?;
                val.validate_regs()?;
            }
            Op::Rmw {
                dst,
                loc,
                arg,
                order,
                ..
            } => {
                check_reg(*dst)?;
                check_loc(*loc, locs)?;
                arg.validate_regs()?;
                let _ = order;
            }
            Op::Cas {
                dst_prev,
                dst_ok,
                loc,
                expected,
                desired,
                success,
                failure,
            } => {
                check_reg(*dst_prev)?;
                check_reg(*dst_ok)?;
                check_loc(*loc, locs)?;
                expected.validate_regs()?;
                desired.validate_regs()?;
                MemoryOrder::validate_cas(*success, *failure)?;
            }
            Op::Fence { order } => {
                order.validate_fence()?;
            }
            Op::Local { dst, expr } => {
                check_reg(*dst)?;
                expr.validate_regs()?;
            }
            Op::If {
                cond,
                then_ops,
                else_ops,
            } => {
                cond.validate_regs()?;
                validate_ops(then_ops, locs)?;
                validate_ops(else_ops, locs)?;
            }
            Op::Assume { cond } | Op::Assert { cond, .. } => {
                cond.validate_regs()?;
            }
        }
    }
    Ok(())
}

/// Kind of event in a concrete weak-memory execution graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EventKind {
    InitWrite,
    Load,
    Store,
    Rmw,
    CasSuccess,
    CasFail,
    Fence,
}

impl EventKind {
    pub const fn is_read(self) -> bool {
        matches!(self, Self::Load | Self::Rmw | Self::CasSuccess | Self::CasFail)
    }

    pub const fn is_write(self) -> bool {
        matches!(self, Self::InitWrite | Self::Store | Self::Rmw | Self::CasSuccess)
    }

    pub const fn is_rmw(self) -> bool {
        matches!(self, Self::Rmw | Self::CasSuccess)
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::InitWrite => "init",
            Self::Load => "load",
            Self::Store => "store",
            Self::Rmw => "rmw",
            Self::CasSuccess => "cas_ok",
            Self::CasFail => "cas_fail",
            Self::Fence => "fence",
        }
    }

    pub fn parse_name(name: &str) -> Option<Self> {
        match name {
            "init" => Some(Self::InitWrite),
            "load" => Some(Self::Load),
            "store" => Some(Self::Store),
            "rmw" => Some(Self::Rmw),
            "cas_ok" => Some(Self::CasSuccess),
            "cas_fail" => Some(Self::CasFail),
            "fence" => Some(Self::Fence),
            _ => None,
        }
    }
}

/// One memory event in an execution graph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub id: usize,
    pub tid: ThreadId,
    pub po_idx: usize,
    pub loc: Option<LocId>,
    pub kind: EventKind,
    pub order: MemoryOrder,
    pub is_plain: bool,
    pub read_val: Option<u64>,
    pub write_val: Option<u64>,
    pub rf_from: Option<usize>,
    pub data_deps: Vec<usize>,
    pub ctrl_deps: Vec<usize>,
}

/// Serializable snapshot of an event inside a [`ReplayTrace`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TraceEvent {
    pub id: usize,
    pub tid: ThreadId,
    pub po_idx: usize,
    pub loc: Option<LocId>,
    pub kind: EventKind,
    pub order: MemoryOrder,
    pub is_plain: bool,
    pub read_val: Option<u64>,
    pub write_val: Option<u64>,
    pub rf_from: Option<usize>,
    pub data_deps: Vec<usize>,
    pub ctrl_deps: Vec<usize>,
}

impl From<&Event> for TraceEvent {
    fn from(e: &Event) -> Self {
        Self {
            id: e.id,
            tid: e.tid,
            po_idx: e.po_idx,
            loc: e.loc,
            kind: e.kind,
            order: e.order,
            is_plain: e.is_plain,
            read_val: e.read_val,
            write_val: e.write_val,
            rf_from: e.rf_from,
            data_deps: e.data_deps.clone(),
            ctrl_deps: e.ctrl_deps.clone(),
        }
    }
}

impl From<&TraceEvent> for Event {
    fn from(e: &TraceEvent) -> Self {
        Self {
            id: e.id,
            tid: e.tid,
            po_idx: e.po_idx,
            loc: e.loc,
            kind: e.kind,
            order: e.order,
            is_plain: e.is_plain,
            read_val: e.read_val,
            write_val: e.write_val,
            rf_from: e.rf_from,
            data_deps: e.data_deps.clone(),
            ctrl_deps: e.ctrl_deps.clone(),
        }
    }
}

/// Concrete defect reported on a consistent execution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ViolationKind {
    AssertionFailed {
        tid: ThreadId,
        label: String,
    },
    InvariantViolated {
        name: String,
    },
    DataRace {
        a: usize,
        b: usize,
        loc: LocId,
    },
}

/// Complete, self-contained, JSON-serializable counterexample witness.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplayTrace {
    pub program_name: String,
    pub model: MemoryModel,
    pub events: Vec<TraceEvent>,
    pub co_orders: Vec<(LocId, Vec<usize>)>,
    pub final_regs: Vec<Vec<(RegId, u64)>>,
    pub final_mem: Vec<(LocId, u64)>,
    pub violation: ViolationKind,
}

impl ReplayTrace {
    /// Encodes the witness into deterministic compact JSON via `crate::mini_json`.
    pub fn encode_json(&self) -> String {
        let events = Json::Arr(
            self.events
                .iter()
                .map(|e| {
                    Json::obj([
                        ("id", Json::Uint(e.id as u64)),
                        ("tid", Json::Uint(u64::from(e.tid.0))),
                        ("po_idx", Json::Uint(e.po_idx as u64)),
                        (
                            "loc",
                            e.loc.map_or(Json::Null, |l| Json::Uint(u64::from(l.0))),
                        ),
                        ("kind", Json::s(e.kind.name())),
                        ("order", Json::s(e.order.name())),
                        ("is_plain", Json::Bool(e.is_plain)),
                        ("read_val", e.read_val.map_or(Json::Null, Json::Uint)),
                        ("write_val", e.write_val.map_or(Json::Null, Json::Uint)),
                        (
                            "rf_from",
                            e.rf_from.map_or(Json::Null, |r| Json::Uint(r as u64)),
                        ),
                        (
                            "data_deps",
                            Json::Arr(e.data_deps.iter().map(|&d| Json::Uint(d as u64)).collect()),
                        ),
                        (
                            "ctrl_deps",
                            Json::Arr(e.ctrl_deps.iter().map(|&d| Json::Uint(d as u64)).collect()),
                        ),
                    ])
                })
                .collect(),
        );
        let co_orders = Json::Arr(
            self.co_orders
                .iter()
                .map(|(loc, order)| {
                    Json::obj([
                        ("loc", Json::Uint(u64::from(loc.0))),
                        (
                            "writes",
                            Json::Arr(order.iter().map(|&id| Json::Uint(id as u64)).collect()),
                        ),
                    ])
                })
                .collect(),
        );
        let final_regs = Json::Arr(
            self.final_regs
                .iter()
                .map(|regs| {
                    Json::Arr(
                        regs.iter()
                            .map(|&(reg, val)| {
                                Json::Arr(vec![Json::Uint(u64::from(reg.0)), Json::Uint(val)])
                            })
                            .collect(),
                    )
                })
                .collect(),
        );
        let final_mem = Json::Arr(
            self.final_mem
                .iter()
                .map(|&(loc, val)| Json::Arr(vec![Json::Uint(u64::from(loc.0)), Json::Uint(val)]))
                .collect(),
        );
        let violation = match &self.violation {
            ViolationKind::AssertionFailed { tid, label } => Json::obj([
                ("kind", Json::s("assertion_failed")),
                ("tid", Json::Uint(u64::from(tid.0))),
                ("label", Json::s(label.clone())),
            ]),
            ViolationKind::InvariantViolated { name } => Json::obj([
                ("kind", Json::s("invariant_violated")),
                ("name", Json::s(name.clone())),
            ]),
            ViolationKind::DataRace { a, b, loc } => Json::obj([
                ("kind", Json::s("data_race")),
                ("a", Json::Uint(*a as u64)),
                ("b", Json::Uint(*b as u64)),
                ("loc", Json::Uint(u64::from(loc.0))),
            ]),
        };
        Json::obj([
            ("version", Json::Uint(1)),
            ("program", Json::s(self.program_name.clone())),
            ("model", Json::s(self.model.name())),
            ("events", events),
            ("co_orders", co_orders),
            ("final_regs", final_regs),
            ("final_mem", final_mem),
            ("violation", violation),
        ])
        .to_compact()
    }

    /// Decodes a JSON trace produced by [`Self::encode_json`], validating every field.
    pub fn decode_json(input: &str) -> Result<Self, ReplayError> {
        let root = parse_json(input).map_err(invalid_tape)?;
        let version = req_u64(&root, "version")?;
        if version != 1 {
            return Err(invalid_tape(format!("unsupported weakmem trace version {version}")));
        }
        let program_name = req_str(&root, "program")?.to_owned();
        let model_name = req_str(&root, "model")?;
        let model = MemoryModel::parse_name(model_name)
            .ok_or_else(|| invalid_tape(format!("unknown memory model `{model_name}`")))?;

        let raw_events = req_arr(&root, "events")?;
        let mut events = Vec::with_capacity(raw_events.len());
        for ev in raw_events {
            let id = req_usize(ev, "id")?;
            let tid = ThreadId(req_u16(ev, "tid")?);
            let po_idx = req_usize(ev, "po_idx")?;
            let loc = opt_u16(ev, "loc")?.map(LocId);
            let kind_name = req_str(ev, "kind")?;
            let kind = EventKind::parse_name(kind_name)
                .ok_or_else(|| invalid_tape(format!("unknown event kind `{kind_name}`")))?;
            let order_name = req_str(ev, "order")?;
            let order = MemoryOrder::parse_name(order_name)
                .ok_or_else(|| invalid_tape(format!("unknown memory order `{order_name}`")))?;
            let is_plain = ev
                .get("is_plain")
                .and_then(Json::as_bool)
                .ok_or_else(|| invalid_tape("missing bool field `is_plain`"))?;
            let read_val = opt_u64(ev, "read_val")?;
            let write_val = opt_u64(ev, "write_val")?;
            let rf_from = opt_u64(ev, "rf_from")?
                .map(|v| usize::try_from(v).map_err(|_| invalid_tape("rf_from overflow")))
                .transpose()?;
            let data_deps = req_usize_arr(ev, "data_deps")?;
            let ctrl_deps = req_usize_arr(ev, "ctrl_deps")?;
            events.push(TraceEvent {
                id,
                tid,
                po_idx,
                loc,
                kind,
                order,
                is_plain,
                read_val,
                write_val,
                rf_from,
                data_deps,
                ctrl_deps,
            });
        }

        let raw_co = req_arr(&root, "co_orders")?;
        let mut co_orders = Vec::with_capacity(raw_co.len());
        for entry in raw_co {
            let loc = LocId(req_u16(entry, "loc")?);
            let writes = req_usize_arr(entry, "writes")?;
            co_orders.push((loc, writes));
        }

        let raw_fregs = req_arr(&root, "final_regs")?;
        let mut final_regs = Vec::with_capacity(raw_fregs.len());
        for tregs in raw_fregs {
            let arr = tregs
                .as_arr()
                .ok_or_else(|| invalid_tape("final_regs entry must be array"))?;
            let mut decoded = Vec::with_capacity(arr.len());
            for pair in arr {
                let items = pair
                    .as_arr()
                    .ok_or_else(|| invalid_tape("register pair must be array"))?;
                if items.len() != 2 {
                    return Err(invalid_tape("register pair must have length 2"));
                }
                let reg = RegId(
                    u16::try_from(
                        items[0]
                            .as_u64()
                            .ok_or_else(|| invalid_tape("register id must be u64"))?,
                    )
                    .map_err(|_| invalid_tape("register id overflow"))?,
                );
                let val = items[1]
                    .as_u64()
                    .ok_or_else(|| invalid_tape("register value must be u64"))?;
                decoded.push((reg, val));
            }
            final_regs.push(decoded);
        }

        let raw_fmem = req_arr(&root, "final_mem")?;
        let mut final_mem = Vec::with_capacity(raw_fmem.len());
        for pair in raw_fmem {
            let items = pair
                .as_arr()
                .ok_or_else(|| invalid_tape("final_mem entry must be array"))?;
            if items.len() != 2 {
                return Err(invalid_tape("final_mem entry must have length 2"));
            }
            let loc = LocId(
                u16::try_from(
                    items[0]
                        .as_u64()
                        .ok_or_else(|| invalid_tape("loc id must be u64"))?,
                )
                .map_err(|_| invalid_tape("loc id overflow"))?,
            );
            let val = items[1]
                .as_u64()
                .ok_or_else(|| invalid_tape("mem value must be u64"))?;
            final_mem.push((loc, val));
        }

        let vobj = root
            .get("violation")
            .ok_or_else(|| invalid_tape("missing `violation`"))?;
        let violation = match req_str(vobj, "kind")? {
            "assertion_failed" => ViolationKind::AssertionFailed {
                tid: ThreadId(req_u16(vobj, "tid")?),
                label: req_str(vobj, "label")?.to_owned(),
            },
            "invariant_violated" => ViolationKind::InvariantViolated {
                name: req_str(vobj, "name")?.to_owned(),
            },
            "data_race" => ViolationKind::DataRace {
                a: req_usize(vobj, "a")?,
                b: req_usize(vobj, "b")?,
                loc: LocId(req_u16(vobj, "loc")?),
            },
            other => return Err(invalid_tape(format!("unknown violation kind `{other}`"))),
        };

        Ok(Self {
            program_name,
            model,
            events,
            co_orders,
            final_regs,
            final_mem,
            violation,
        })
    }

    /// Formats a human-readable execution trace for diagnostics and evidence logs.
    pub fn format_human(&self, program: &Program) -> String {
        use std::fmt::Write as _;
        let mut out = String::new();
        let _ = writeln!(
            out,
            "program={} model={} violation={:?}",
            self.program_name,
            self.model.name(),
            self.violation
        );
        for ev in &self.events {
            let tid_s = if ev.tid == INIT_TID {
                "init".to_owned()
            } else {
                format!("T{}", ev.tid.0)
            };
            let loc_s = ev
                .loc
                .map_or("-", |l| program.loc_name(l));
            let order_s = if ev.is_plain { "plain" } else { ev.order.name() };
            let _ = writeln!(
                out,
                "  e{}: {}#{} {} {}({}) r={:?} w={:?} rf={:?}",
                ev.id, tid_s, ev.po_idx, ev.kind.name(), loc_s, order_s, ev.read_val, ev.write_val, ev.rf_from
            );
        }
        out
    }
}

fn invalid_tape(reason: impl Into<String>) -> ReplayError {
    ReplayError::InvalidTape {
        reason: reason.into(),
    }
}

fn req_u64(obj: &Json, key: &str) -> Result<u64, ReplayError> {
    obj.get(key)
        .and_then(Json::as_u64)
        .ok_or_else(|| invalid_tape(format!("missing u64 field `{key}`")))
}

fn opt_u64(obj: &Json, key: &str) -> Result<Option<u64>, ReplayError> {
    match obj.get(key) {
        Some(Json::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .map(Some)
            .ok_or_else(|| invalid_tape(format!("field `{key}` must be u64 or null"))),
        None => Err(invalid_tape(format!("missing field `{key}`"))),
    }
}

fn req_u16(obj: &Json, key: &str) -> Result<u16, ReplayError> {
    u16::try_from(req_u64(obj, key)?).map_err(|_| invalid_tape(format!("field `{key}` overflows u16")))
}

fn opt_u16(obj: &Json, key: &str) -> Result<Option<u16>, ReplayError> {
    opt_u64(obj, key)?
        .map(|v| u16::try_from(v).map_err(|_| invalid_tape(format!("field `{key}` overflows u16"))))
        .transpose()
}

fn req_usize(obj: &Json, key: &str) -> Result<usize, ReplayError> {
    usize::try_from(req_u64(obj, key)?)
        .map_err(|_| invalid_tape(format!("field `{key}` overflows usize")))
}

fn req_str<'a>(obj: &'a Json, key: &str) -> Result<&'a str, ReplayError> {
    obj.get(key)
        .and_then(Json::as_str)
        .ok_or_else(|| invalid_tape(format!("missing string field `{key}`")))
}

fn req_arr<'a>(obj: &'a Json, key: &str) -> Result<&'a [Json], ReplayError> {
    obj.get(key)
        .and_then(Json::as_arr)
        .ok_or_else(|| invalid_tape(format!("missing array field `{key}`")))
}

fn req_usize_arr(obj: &Json, key: &str) -> Result<Vec<usize>, ReplayError> {
    req_arr(obj, key)?
        .iter()
        .map(|v| {
            v.as_u64()
                .ok_or_else(|| invalid_tape(format!("array `{key}` elements must be u64")))
                .and_then(|n| {
                    usize::try_from(n)
                        .map_err(|_| invalid_tape(format!("array `{key}` element overflow")))
                })
        })
        .collect()
}
