//! Type-directed language test generators, independent core reference semantics,
//! deterministic observation-preserving shrinkers, and variant-independent
//! canonical program counting (T08).
//!
//! All code here is pure, deterministic, and free of wall-clock calls so it
//! stays identical across fresh hosts and compiles cleanly on `wasm32`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use crate::prop::SeededRng;

// ---------------------------------------------------------------------------
// 1. Small typed core language + independent executable reference semantics
// ---------------------------------------------------------------------------

/// Types in the small Core language checked independently of `slime-check`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CoreType {
    /// Checked 32-bit signed integer (`i32`).
    I32,
    /// Boolean (`bool`).
    Bool,
    /// Owned growable integer buffer (`Vec<i32>`), non-Copy with drop tracking.
    Buf,
    /// Immutable borrow of a `Buf` (slice view).
    View,
    /// Exclusive mutable borrow of a `Buf`.
    MutView,
    /// `@copy` two-field struct supporting disjoint field borrows (`a`, `b`).
    Pair,
}

/// Binary operators in the small Core language.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CoreBinOp {
    Add,
    Sub,
    Mul,
    Div,
    Lt,
    Eq,
}

/// Fields of [`CoreType::Pair`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CoreField {
    A,
    B,
}

impl CoreField {
    fn as_str(self) -> &'static str {
        match self {
            Self::A => "a",
            Self::B => "b",
        }
    }
}

/// Statements in the small Core language.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum CoreStmt {
    LetI32 {
        name: String,
        value: i32,
        is_mut: bool,
    },
    LetBool {
        name: String,
        value: bool,
    },
    NewBuf {
        name: String,
        initial: Vec<i32>,
        is_mut: bool,
    },
    NewPair {
        name: String,
        a: i32,
        b: i32,
        is_mut: bool,
    },
    MoveBuf {
        dst: String,
        src: String,
        is_mut: bool,
    },
    BorrowBuf {
        dst: String,
        src: String,
        is_mut: bool,
    },
    EndBorrow {
        name: String,
    },
    PushBuf {
        buf: String,
        val: i32,
    },
    BufLen {
        dst: String,
        buf: String,
    },
    ViewLen {
        dst: String,
        view: String,
    },
    WriteMutView {
        view: String,
        val: i32,
    },
    AssignI32 {
        name: String,
        value: i32,
    },
    AssignPairField {
        pair: String,
        field: CoreField,
        value: i32,
    },
    BorrowPairField {
        dst: String,
        pair: String,
        field: CoreField,
        is_mut: bool,
    },
    BinOp {
        dst: String,
        op: CoreBinOp,
        lhs: String,
        rhs: String,
    },
    DropBuf {
        name: String,
    },
    If {
        cond: String,
        then_body: Vec<CoreStmt>,
        else_body: Vec<CoreStmt>,
    },
    Assert {
        cond: String,
    },
}

/// A small Core program returning the final value of `result_var` (or `0`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CoreProgram {
    pub stmts: Vec<CoreStmt>,
    pub result_var: Option<String>,
}

/// Static error emitted by [`check_core`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CoreCheckError {
    pub code: &'static str,
    pub stmt_index: usize,
    pub message: String,
}

/// Runtime trap emitted by [`eval_core`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CoreTrap {
    Overflow,
    DivZero,
    AssertFailed,
    DoubleDrop,
    UseAfterDrop,
    AliasConflict,
}

/// Planted faults for proving that T08 generators & shrinkers catch real bugs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CoreFault {
    /// Skips dropping the last live owned `Buf` at scope exit.
    SkipDrop,
    /// Drops the first dropped `Buf` a second time.
    DoubleDrop,
    /// Drops scope-exit owned `Buf`s in FIFO order instead of LIFO.
    ReverseDropOrder,
    /// Checker falsely accepts a mutable borrow overlapping a live shared borrow.
    AllowMutSharedOverlap,
    /// Checker falsely rejects disjoint field borrows (`p.a` vs `p.b`).
    RejectDisjointFields,
}

/// Complete observable outcome of evaluating a [`CoreProgram`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoreEvalOutcome {
    pub value: i32,
    pub drop_order: Vec<String>,
    pub missing_drops: Vec<String>,
    pub double_drops: Vec<String>,
    pub trap: Option<CoreTrap>,
}

/// First mismatching observation between reference and candidate Core execution/checking.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum CoreMismatchObs {
    MissingDrop { name: String },
    DoubleDrop { name: String },
    DropOrder { index: usize, expected: String, actual: String },
    Trap { expected: Option<CoreTrap>, actual: Option<CoreTrap> },
    Value { expected: i32, actual: i32 },
    CheckDecision { expected_code: Option<&'static str>, actual_code: Option<&'static str> },
}

/// Well-typed, ownership-valid program produced by [`generate_positive_core`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PositiveCoreProgram(CoreProgram);

impl PositiveCoreProgram {
    /// Wraps a program only after verifying it passes the independent checker.
    pub fn try_new(program: CoreProgram) -> Result<Self, CoreCheckError> {
        check_core(&program, None)?;
        Ok(Self(program))
    }

    pub fn program(&self) -> &CoreProgram {
        &self.0
    }
}

/// Distinct ownership/alias error classes planted by [`generate_rejected_core`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CoreRejectKind {
    UseAfterMove,
    MutSharedConflict,
    MutMutConflict,
    AssignImmutable,
    MoveWhileBorrowed,
}

impl CoreRejectKind {
    pub const fn code(self) -> &'static str {
        match self {
            Self::UseAfterMove => "E0407",
            Self::MutSharedConflict | Self::MutMutConflict | Self::MoveWhileBorrowed => "E0404",
            Self::AssignImmutable => "E0405",
        }
    }

    pub const fn all() -> [Self; 5] {
        [
            Self::UseAfterMove,
            Self::MutSharedConflict,
            Self::MutMutConflict,
            Self::AssignImmutable,
            Self::MoveWhileBorrowed,
        ]
    }
}

/// Invalid program produced exclusively by [`generate_rejected_core`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RejectedCoreProgram {
    pub program: CoreProgram,
    pub kind: CoreRejectKind,
    pub expected_code: &'static str,
    pub planted_stmt: usize,
}

#[derive(Clone, Debug)]
struct PlaceBinding {
    ty: CoreType,
    is_mut: bool,
    moved: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ActiveLoan {
    borrower: String,
    owner: String,
    field: Option<CoreField>,
    is_mut: bool,
}

#[derive(Clone, Debug, Default)]
struct CheckEnv {
    bindings: BTreeMap<String, PlaceBinding>,
    loans: Vec<ActiveLoan>,
}

impl CheckEnv {
    fn loans_conflict(
        a_field: Option<CoreField>,
        b_field: Option<CoreField>,
        reject_disjoint: bool,
    ) -> bool {
        if reject_disjoint {
            return true;
        }
        match (a_field, b_field) {
            (Some(fa), Some(fb)) => fa == fb,
            _ => true,
        }
    }

    fn has_loan(&self, owner: &str, field: Option<CoreField>, reject_disjoint: bool) -> bool {
        self.loans.iter().any(|l| {
            l.owner == owner && Self::loans_conflict(l.field, field, reject_disjoint)
        })
    }

    fn has_mut_loan(&self, owner: &str, field: Option<CoreField>, reject_disjoint: bool) -> bool {
        self.loans.iter().any(|l| {
            l.is_mut && l.owner == owner && Self::loans_conflict(l.field, field, reject_disjoint)
        })
    }

    fn release_borrow(&mut self, name: &str) {
        self.loans.retain(|l| l.borrower != name);
    }

    fn release_scope_borrows(&mut self, before_names: &BTreeSet<String>) {
        self.loans
            .retain(|l| before_names.contains(&l.borrower));
    }
}

fn check_stmts(
    stmts: &[CoreStmt],
    env: &mut CheckEnv,
    base_idx: usize,
    fault: Option<CoreFault>,
) -> Result<(), CoreCheckError> {
    let allow_mut_shared = fault == Some(CoreFault::AllowMutSharedOverlap);
    let reject_disjoint = fault == Some(CoreFault::RejectDisjointFields);

    for (offset, stmt) in stmts.iter().enumerate() {
        let idx = base_idx + offset;
        let err = |code: &'static str, msg: &str| CoreCheckError {
            code,
            stmt_index: idx,
            message: msg.to_owned(),
        };
        match stmt {
            CoreStmt::LetI32 { name, is_mut, .. } => {
                env.bindings.insert(
                    name.clone(),
                    PlaceBinding {
                        ty: CoreType::I32,
                        is_mut: *is_mut,
                        moved: false,
                    },
                );
            }
            CoreStmt::LetBool { name, .. } => {
                env.bindings.insert(
                    name.clone(),
                    PlaceBinding {
                        ty: CoreType::Bool,
                        is_mut: false,
                        moved: false,
                    },
                );
            }
            CoreStmt::NewBuf { name, is_mut, .. } => {
                env.bindings.insert(
                    name.clone(),
                    PlaceBinding {
                        ty: CoreType::Buf,
                        is_mut: *is_mut,
                        moved: false,
                    },
                );
            }
            CoreStmt::NewPair { name, is_mut, .. } => {
                env.bindings.insert(
                    name.clone(),
                    PlaceBinding {
                        ty: CoreType::Pair,
                        is_mut: *is_mut,
                        moved: false,
                    },
                );
            }
            CoreStmt::MoveBuf { dst, src, is_mut } => {
                let b = env
                    .bindings
                    .get(src)
                    .ok_or_else(|| err("E0301", &format!("unknown buffer `{src}`")))?;
                if b.ty != CoreType::Buf {
                    return Err(err("E0301", &format!("`{src}` is not a Buf")));
                }
                if b.moved {
                    return Err(err("E0407", &format!("use of moved value `{src}`")));
                }
                if env.has_loan(src, None, reject_disjoint) {
                    return Err(err("E0404", &format!("cannot move `{src}` while borrowed")));
                }
                if let Some(sb) = env.bindings.get_mut(src) {
                    sb.moved = true;
                }
                env.bindings.insert(
                    dst.clone(),
                    PlaceBinding {
                        ty: CoreType::Buf,
                        is_mut: *is_mut,
                        moved: false,
                    },
                );
            }
            CoreStmt::BorrowBuf { dst, src, is_mut } => {
                let b = env
                    .bindings
                    .get(src)
                    .ok_or_else(|| err("E0301", &format!("unknown buffer `{src}`")))?;
                if b.ty != CoreType::Buf {
                    return Err(err("E0301", &format!("`{src}` is not a Buf")));
                }
                if b.moved {
                    return Err(err("E0407", &format!("cannot borrow moved value `{src}`")));
                }
                if *is_mut {
                    if !b.is_mut {
                        return Err(err(
                            "E0405",
                            &format!("cannot mutably borrow immutable `{src}`"),
                        ));
                    }
                    let conflict = if allow_mut_shared {
                        env.has_mut_loan(src, None, reject_disjoint)
                    } else {
                        env.has_loan(src, None, reject_disjoint)
                    };
                    if conflict {
                        return Err(err(
                            "E0404",
                            &format!("conflicting mutable borrow of `{src}`"),
                        ));
                    }
                } else if !allow_mut_shared && env.has_mut_loan(src, None, reject_disjoint) {
                    return Err(err(
                        "E0404",
                        &format!("cannot borrow `{src}` while mutably borrowed"),
                    ));
                }
                env.loans.push(ActiveLoan {
                    borrower: dst.clone(),
                    owner: src.clone(),
                    field: None,
                    is_mut: *is_mut,
                });
                env.bindings.insert(
                    dst.clone(),
                    PlaceBinding {
                        ty: if *is_mut {
                            CoreType::MutView
                        } else {
                            CoreType::View
                        },
                        is_mut: *is_mut,
                        moved: false,
                    },
                );
            }
            CoreStmt::BorrowPairField {
                dst,
                pair,
                field,
                is_mut,
            } => {
                let b = env
                    .bindings
                    .get(pair)
                    .ok_or_else(|| err("E0301", &format!("unknown pair `{pair}`")))?;
                if b.ty != CoreType::Pair {
                    return Err(err("E0301", &format!("`{pair}` is not a Pair")));
                }
                if *is_mut {
                    if !b.is_mut {
                        return Err(err(
                            "E0405",
                            &format!("cannot mutably borrow immutable `{pair}`"),
                        ));
                    }
                    let conflict = if allow_mut_shared {
                        env.has_mut_loan(pair, Some(*field), reject_disjoint)
                    } else {
                        env.has_loan(pair, Some(*field), reject_disjoint)
                    };
                    if conflict {
                        return Err(err(
                            "E0404",
                            &format!("conflicting mutable borrow of `{pair}.{}`", field.as_str()),
                        ));
                    }
                } else if !allow_mut_shared && env.has_mut_loan(pair, Some(*field), reject_disjoint) {
                    return Err(err(
                        "E0404",
                        &format!(
                            "cannot borrow `{pair}.{}` while mutably borrowed",
                            field.as_str()
                        ),
                    ));
                }
                env.loans.push(ActiveLoan {
                    borrower: dst.clone(),
                    owner: pair.clone(),
                    field: Some(*field),
                    is_mut: *is_mut,
                });
                env.bindings.insert(
                    dst.clone(),
                    PlaceBinding {
                        ty: if *is_mut {
                            CoreType::MutView
                        } else {
                            CoreType::View
                        },
                        is_mut: *is_mut,
                        moved: false,
                    },
                );
            }
            CoreStmt::EndBorrow { name } => {
                env.release_borrow(name);
                env.bindings.remove(name);
            }
            CoreStmt::PushBuf { buf, .. } => {
                let b = env
                    .bindings
                    .get(buf)
                    .ok_or_else(|| err("E0301", &format!("unknown buffer `{buf}`")))?;
                if b.ty != CoreType::Buf {
                    return Err(err("E0301", &format!("`{buf}` is not a Buf")));
                }
                if b.moved {
                    return Err(err("E0407", &format!("use of moved value `{buf}`")));
                }
                if !b.is_mut {
                    return Err(err("E0405", &format!("cannot mutate immutable `{buf}`")));
                }
                if env.has_loan(buf, None, reject_disjoint) {
                    return Err(err("E0404", &format!("cannot mutate `{buf}` while borrowed")));
                }
            }
            CoreStmt::BufLen { dst, buf } => {
                let b = env
                    .bindings
                    .get(buf)
                    .ok_or_else(|| err("E0301", &format!("unknown buffer `{buf}`")))?;
                if b.ty != CoreType::Buf {
                    return Err(err("E0301", &format!("`{buf}` is not a Buf")));
                }
                if b.moved {
                    return Err(err("E0407", &format!("use of moved value `{buf}`")));
                }
                if env.has_mut_loan(buf, None, reject_disjoint) {
                    return Err(err(
                        "E0404",
                        &format!("cannot read `{buf}` while mutably borrowed"),
                    ));
                }
                env.bindings.insert(
                    dst.clone(),
                    PlaceBinding {
                        ty: CoreType::I32,
                        is_mut: false,
                        moved: false,
                    },
                );
            }
            CoreStmt::ViewLen { dst, view } => {
                let b = env
                    .bindings
                    .get(view)
                    .ok_or_else(|| err("E0301", &format!("unknown view `{view}`")))?;
                if !matches!(b.ty, CoreType::View | CoreType::MutView) {
                    return Err(err("E0301", &format!("`{view}` is not a view")));
                }
                env.bindings.insert(
                    dst.clone(),
                    PlaceBinding {
                        ty: CoreType::I32,
                        is_mut: false,
                        moved: false,
                    },
                );
            }
            CoreStmt::WriteMutView { view, .. } => {
                let b = env
                    .bindings
                    .get(view)
                    .ok_or_else(|| err("E0301", &format!("unknown mut view `{view}`")))?;
                if b.ty != CoreType::MutView {
                    return Err(err("E0405", &format!("`{view}` is not a mutable view")));
                }
            }
            CoreStmt::AssignI32 { name, .. } => {
                let b = env
                    .bindings
                    .get(name)
                    .ok_or_else(|| err("E0301", &format!("unknown variable `{name}`")))?;
                if b.ty != CoreType::I32 {
                    return Err(err("E0301", &format!("`{name}` is not an i32")));
                }
                if !b.is_mut {
                    return Err(err("E0405", &format!("cannot assign to immutable `{name}`")));
                }
            }
            CoreStmt::AssignPairField { pair, field, .. } => {
                let b = env
                    .bindings
                    .get(pair)
                    .ok_or_else(|| err("E0301", &format!("unknown pair `{pair}`")))?;
                if b.ty != CoreType::Pair {
                    return Err(err("E0301", &format!("`{pair}` is not a Pair")));
                }
                if !b.is_mut {
                    return Err(err("E0405", &format!("cannot mutate immutable `{pair}`")));
                }
                if env.has_loan(pair, Some(*field), reject_disjoint) {
                    return Err(err(
                        "E0404",
                        &format!("cannot write `{pair}.{}` while borrowed", field.as_str()),
                    ));
                }
            }
            CoreStmt::BinOp { dst, op, lhs, rhs } => {
                let lt = env
                    .bindings
                    .get(lhs)
                    .ok_or_else(|| err("E0301", &format!("unknown lhs `{lhs}`")))?;
                let rt = env
                    .bindings
                    .get(rhs)
                    .ok_or_else(|| err("E0301", &format!("unknown rhs `{rhs}`")))?;
                if lt.ty != CoreType::I32 || rt.ty != CoreType::I32 {
                    return Err(err("E0301", "binary operator requires i32 operands"));
                }
                let out_ty = match op {
                    CoreBinOp::Lt | CoreBinOp::Eq => CoreType::Bool,
                    _ => CoreType::I32,
                };
                env.bindings.insert(
                    dst.clone(),
                    PlaceBinding {
                        ty: out_ty,
                        is_mut: false,
                        moved: false,
                    },
                );
            }
            CoreStmt::DropBuf { name } => {
                let b = env
                    .bindings
                    .get(name)
                    .ok_or_else(|| err("E0301", &format!("unknown buffer `{name}`")))?;
                if b.ty != CoreType::Buf {
                    return Err(err("E0301", &format!("`{name}` is not a Buf")));
                }
                if b.moved {
                    return Err(err("E0407", &format!("double drop of moved value `{name}`")));
                }
                if env.has_loan(name, None, reject_disjoint) {
                    return Err(err("E0409", &format!("cannot drop `{name}` while borrowed")));
                }
                if let Some(sb) = env.bindings.get_mut(name) {
                    sb.moved = true;
                }
            }
            CoreStmt::If {
                cond,
                then_body,
                else_body,
            } => {
                let c = env
                    .bindings
                    .get(cond)
                    .ok_or_else(|| err("E0301", &format!("unknown cond `{cond}`")))?;
                if c.ty != CoreType::Bool {
                    return Err(err("E0301", "if condition must be bool"));
                }
                let before_names: BTreeSet<String> = env.bindings.keys().cloned().collect();
                let mut then_env = env.clone();
                check_stmts(then_body, &mut then_env, idx + 1, fault)?;
                then_env.release_scope_borrows(&before_names);
                let mut else_env = env.clone();
                check_stmts(else_body, &mut else_env, idx + 1, fault)?;
                else_env.release_scope_borrows(&before_names);
                // Conservative join: any outer Buf moved in either branch is moved afterwards.
                for (name, binding) in &mut env.bindings {
                    if then_env.bindings.get(name).is_some_and(|b| b.moved)
                        || else_env.bindings.get(name).is_some_and(|b| b.moved)
                    {
                        binding.moved = true;
                    }
                }
            }
            CoreStmt::Assert { cond } => {
                let c = env
                    .bindings
                    .get(cond)
                    .ok_or_else(|| err("E0301", &format!("unknown cond `{cond}`")))?;
                if c.ty != CoreType::Bool {
                    return Err(err("E0301", "assert condition must be bool"));
                }
            }
        }
    }
    Ok(())
}

/// Independent static type, ownership, and alias checker for [`CoreProgram`].
pub fn check_core(program: &CoreProgram, fault: Option<CoreFault>) -> Result<(), CoreCheckError> {
    let mut env = CheckEnv::default();
    check_stmts(&program.stmts, &mut env, 0, fault)?;
    if let Some(res) = &program.result_var {
        let Some(b) = env.bindings.get(res) else {
            return Err(CoreCheckError {
                code: "E0301",
                stmt_index: program.stmts.len(),
                message: format!("unknown result variable `{res}`"),
            });
        };
        if b.ty != CoreType::I32 {
            return Err(CoreCheckError {
                code: "E0301",
                stmt_index: program.stmts.len(),
                message: format!("result variable `{res}` must be i32"),
            });
        }
    }
    Ok(())
}

#[derive(Clone, Debug)]
enum CoreVal {
    I32(i32),
    Bool(bool),
    Buf { items: Vec<i32>, live: bool },
    Pair { a: i32, b: i32 },
    View { owner: String, field: Option<CoreField>, is_mut: bool },
}

#[derive(Default)]
struct EvalState {
    vars: BTreeMap<String, CoreVal>,
    scopes: Vec<BTreeMap<String, Option<CoreVal>>>,
    live_stack: Vec<String>,
    dropped_once: BTreeSet<String>,
    drop_order: Vec<String>,
    double_drops: Vec<String>,
    missing_drops: Vec<String>,
}

impl EvalState {
    fn declare(&mut self, name: String, val: CoreVal) {
        if let Some(frame) = self.scopes.last_mut() {
            frame
                .entry(name.clone())
                .or_insert_with(|| self.vars.get(&name).cloned());
        }
        self.vars.insert(name, val);
    }

    fn record_drop(&mut self, name: &str, allow_double: bool) -> Result<(), CoreTrap> {
        let already = !self.dropped_once.insert(name.to_owned());
        self.drop_order.push(name.to_owned());
        if already {
            self.double_drops.push(name.to_owned());
            if !allow_double {
                return Err(CoreTrap::DoubleDrop);
            }
        }
        Ok(())
    }

    fn eval_block(&mut self, stmts: &[CoreStmt], fault: Option<CoreFault>) -> Result<(), CoreTrap> {
        self.scopes.push(BTreeMap::new());
        let res = self.eval_stmts(stmts, fault);
        if let Some(frame) = self.scopes.pop() {
            for (name, old_val) in frame {
                match old_val {
                    Some(v) => {
                        self.vars.insert(name, v);
                    }
                    None => {
                        self.vars.remove(&name);
                    }
                }
            }
        }
        res
    }

    fn eval_stmts(&mut self, stmts: &[CoreStmt], fault: Option<CoreFault>) -> Result<(), CoreTrap> {
        let mark = self.live_stack.len();
        let mut res = Ok(());
        for stmt in stmts {
            match stmt {
                CoreStmt::LetI32 { name, value, .. } => {
                    self.declare(name.clone(), CoreVal::I32(*value));
                }
                CoreStmt::LetBool { name, value } => {
                    self.declare(name.clone(), CoreVal::Bool(*value));
                }
                CoreStmt::NewBuf { name, initial, .. } => {
                    self.declare(
                        name.clone(),
                        CoreVal::Buf {
                            items: initial.clone(),
                            live: true,
                        },
                    );
                    self.live_stack.push(name.clone());
                }
                CoreStmt::NewPair { name, a, b, .. } => {
                    self.declare(name.clone(), CoreVal::Pair { a: *a, b: *b });
                }
                CoreStmt::MoveBuf { dst, src, .. } => {
                    let items = match self.vars.get_mut(src) {
                        Some(CoreVal::Buf { items, live }) if *live => {
                            *live = false;
                            std::mem::take(items)
                        }
                        _ => {
                            res = Err(CoreTrap::UseAfterDrop);
                            break;
                        }
                    };
                    self.live_stack.retain(|n| n != src);
                    self.declare(dst.clone(), CoreVal::Buf { items, live: true });
                    self.live_stack.push(dst.clone());
                }
                CoreStmt::BorrowBuf { dst, src, is_mut } => {
                    self.declare(
                        dst.clone(),
                        CoreVal::View {
                            owner: src.clone(),
                            field: None,
                            is_mut: *is_mut,
                        },
                    );
                }
                CoreStmt::BorrowPairField {
                    dst,
                    pair,
                    field,
                    is_mut,
                } => {
                    self.declare(
                        dst.clone(),
                        CoreVal::View {
                            owner: pair.clone(),
                            field: Some(*field),
                            is_mut: *is_mut,
                        },
                    );
                }
                CoreStmt::EndBorrow { name } => {
                    self.vars.remove(name);
                }
                CoreStmt::PushBuf { buf, val } => match self.vars.get_mut(buf) {
                    Some(CoreVal::Buf { items, live }) if *live => items.push(*val),
                    _ => {
                        res = Err(CoreTrap::UseAfterDrop);
                        break;
                    }
                },
                CoreStmt::BufLen { dst, buf } => {
                    let len = match self.vars.get(buf) {
                        Some(CoreVal::Buf { items, live }) if *live => items.len() as i32,
                        _ => {
                            res = Err(CoreTrap::UseAfterDrop);
                            break;
                        }
                    };
                    self.declare(dst.clone(), CoreVal::I32(len));
                }
                CoreStmt::ViewLen { dst, view } => {
                    let (owner, field) = match self.vars.get(view) {
                        Some(CoreVal::View { owner, field, .. }) => (owner.clone(), *field),
                        _ => {
                            res = Err(CoreTrap::AliasConflict);
                            break;
                        }
                    };
                    let val = match (self.vars.get(&owner), field) {
                        (Some(CoreVal::Buf { items, live }), None) if *live => items.len() as i32,
                        (Some(CoreVal::Pair { a, .. }), Some(CoreField::A)) => *a,
                        (Some(CoreVal::Pair { b, .. }), Some(CoreField::B)) => *b,
                        _ => {
                            res = Err(CoreTrap::UseAfterDrop);
                            break;
                        }
                    };
                    self.declare(dst.clone(), CoreVal::I32(val));
                }
                CoreStmt::WriteMutView { view, val } => {
                    let (owner, field, is_mut) = match self.vars.get(view) {
                        Some(CoreVal::View {
                            owner,
                            field,
                            is_mut,
                        }) => (owner.clone(), *field, *is_mut),
                        _ => {
                            res = Err(CoreTrap::AliasConflict);
                            break;
                        }
                    };
                    if !is_mut {
                        res = Err(CoreTrap::AliasConflict);
                        break;
                    }
                    match (self.vars.get_mut(&owner), field) {
                        (Some(CoreVal::Buf { items, live }), None) if *live => {
                            if let Some(first) = items.first_mut() {
                                *first = *val;
                            } else {
                                items.push(*val);
                            }
                        }
                        (Some(CoreVal::Pair { a, .. }), Some(CoreField::A)) => *a = *val,
                        (Some(CoreVal::Pair { b, .. }), Some(CoreField::B)) => *b = *val,
                        _ => {
                            res = Err(CoreTrap::UseAfterDrop);
                            break;
                        }
                    }
                }
                CoreStmt::AssignI32 { name, value } => {
                    self.vars.insert(name.clone(), CoreVal::I32(*value));
                }
                CoreStmt::AssignPairField { pair, field, value } => {
                    match self.vars.get_mut(pair) {
                        Some(CoreVal::Pair { a, b }) => match field {
                            CoreField::A => *a = *value,
                            CoreField::B => *b = *value,
                        },
                        _ => {
                            res = Err(CoreTrap::AliasConflict);
                            break;
                        }
                    }
                }
                CoreStmt::BinOp { dst, op, lhs, rhs } => {
                    let (Some(CoreVal::I32(l)), Some(CoreVal::I32(r))) =
                        (self.vars.get(lhs), self.vars.get(rhs))
                    else {
                        res = Err(CoreTrap::AliasConflict);
                        break;
                    };
                    let val = match op {
                        CoreBinOp::Add => match l.checked_add(*r) {
                            Some(v) => CoreVal::I32(v),
                            None => {
                                res = Err(CoreTrap::Overflow);
                                break;
                            }
                        },
                        CoreBinOp::Sub => match l.checked_sub(*r) {
                            Some(v) => CoreVal::I32(v),
                            None => {
                                res = Err(CoreTrap::Overflow);
                                break;
                            }
                        },
                        CoreBinOp::Mul => match l.checked_mul(*r) {
                            Some(v) => CoreVal::I32(v),
                            None => {
                                res = Err(CoreTrap::Overflow);
                                break;
                            }
                        },
                        CoreBinOp::Div => {
                            if *r == 0 {
                                res = Err(CoreTrap::DivZero);
                                break;
                            }
                            match l.checked_div(*r) {
                                Some(v) => CoreVal::I32(v),
                                None => {
                                    res = Err(CoreTrap::Overflow);
                                    break;
                                }
                            }
                        }
                        CoreBinOp::Lt => CoreVal::Bool(l < r),
                        CoreBinOp::Eq => CoreVal::Bool(l == r),
                    };
                    self.declare(dst.clone(), val);
                }
                CoreStmt::DropBuf { name } => {
                    match self.vars.get_mut(name) {
                        Some(CoreVal::Buf { live, items }) if *live => {
                            *live = false;
                            items.clear();
                        }
                        _ => {
                            res = Err(CoreTrap::DoubleDrop);
                            break;
                        }
                    }
                    self.live_stack.retain(|n| n != name);
                    if let Err(t) = self.record_drop(name, false) {
                        res = Err(t);
                        break;
                    }
                }
                CoreStmt::If {
                    cond,
                    then_body,
                    else_body,
                } => {
                    let take_then = matches!(self.vars.get(cond), Some(CoreVal::Bool(true)));
                    let branch = if take_then { then_body } else { else_body };
                    if let Err(t) = self.eval_block(branch, fault) {
                        res = Err(t);
                        break;
                    }
                }
                CoreStmt::Assert { cond } => {
                    if !matches!(self.vars.get(cond), Some(CoreVal::Bool(true))) {
                        res = Err(CoreTrap::AssertFailed);
                        break;
                    }
                }
            }
        }
        // Scope-exit drop in LIFO order (unless seeded drop fault alters behavior).
        if res.is_ok() {
            let mut to_drop = self.live_stack.split_off(mark);
            if fault != Some(CoreFault::ReverseDropOrder) {
                to_drop.reverse();
            }
            if fault == Some(CoreFault::SkipDrop) {
                if let Some(skipped) = to_drop.pop() {
                    self.missing_drops.push(skipped);
                }
            }
            for name in to_drop {
                if let Some(CoreVal::Buf { live, items }) = self.vars.get_mut(&name) {
                    *live = false;
                    items.clear();
                }
                if let Err(t) = self.record_drop(&name, false) {
                    res = Err(t);
                    break;
                }
                if fault == Some(CoreFault::DoubleDrop) && self.double_drops.is_empty() {
                    let _ = self.record_drop(&name, true);
                }
            }
        } else {
            self.live_stack.truncate(mark);
        }
        res
    }
}

/// Executes a [`CoreProgram`] against the independent reference semantics.
pub fn eval_core(program: &CoreProgram, fault: Option<CoreFault>) -> CoreEvalOutcome {
    let mut state = EvalState::default();
    let res = state.eval_stmts(&program.stmts, fault);
    let value = if res.is_ok() {
        program
            .result_var
            .as_ref()
            .and_then(|n| match state.vars.get(n) {
                Some(CoreVal::I32(v)) => Some(*v),
                _ => None,
            })
            .unwrap_or(0)
    } else {
        0
    };
    CoreEvalOutcome {
        value,
        drop_order: state.drop_order,
        missing_drops: state.missing_drops,
        double_drops: state.double_drops,
        trap: res.err(),
    }
}

/// Returns the first mismatching observation between reference and candidate Core outcomes.
pub fn first_core_mismatch(
    expected: &CoreEvalOutcome,
    actual: &CoreEvalOutcome,
) -> Option<CoreMismatchObs> {
    if let Some(name) = actual.double_drops.first() {
        return Some(CoreMismatchObs::DoubleDrop { name: name.clone() });
    }
    if let Some(name) = actual.missing_drops.first() {
        return Some(CoreMismatchObs::MissingDrop { name: name.clone() });
    }
    if expected.trap != actual.trap {
        return Some(CoreMismatchObs::Trap {
            expected: expected.trap,
            actual: actual.trap,
        });
    }
    for (i, (e, a)) in expected
        .drop_order
        .iter()
        .zip(&actual.drop_order)
        .enumerate()
    {
        if e != a {
            return Some(CoreMismatchObs::DropOrder {
                index: i,
                expected: e.clone(),
                actual: a.clone(),
            });
        }
    }
    if expected.drop_order.len() != actual.drop_order.len() {
        let i = expected.drop_order.len().min(actual.drop_order.len());
        return Some(CoreMismatchObs::DropOrder {
            index: i,
            expected: expected.drop_order.get(i).cloned().unwrap_or_default(),
            actual: actual.drop_order.get(i).cloned().unwrap_or_default(),
        });
    }
    if expected.value != actual.value {
        return Some(CoreMismatchObs::Value {
            expected: expected.value,
            actual: actual.value,
        });
    }
    None
}

/// Separate type-directed generator for strictly positive, valid Core programs.
pub fn generate_positive_core(seed: u64) -> PositiveCoreProgram {
    let mut rng = SeededRng::new(seed ^ 0x51a1_c0de_0001_0001);
    let mut stmts = Vec::new();
    let mut next_id = 0usize;
    let mut fresh = |prefix: &str| {
        let n = format!("{prefix}{next_id}");
        next_id += 1;
        n
    };

    // Always exercise at least two live owned buffers + disjoint pair borrows.
    let buf_count = 2 + rng.gen_range_usize(3);
    let mut live_bufs: Vec<(String, bool)> = Vec::new();
    let mut i32_vars: Vec<String> = Vec::new();
    for _ in 0..buf_count {
        let name = fresh("b");
        let len = rng.gen_range_usize(4);
        let initial: Vec<i32> = (0..len)
            .map(|_| rng.gen_range_usize(20) as i32 - 10)
            .collect();
        let is_mut = true;
        stmts.push(CoreStmt::NewBuf {
            name: name.clone(),
            initial,
            is_mut,
        });
        live_bufs.push((name, is_mut));
    }

    let pair_name = fresh("p");
    let pa = rng.gen_range_usize(31) as i32 - 15;
    let pb = rng.gen_range_usize(31) as i32 - 15;
    stmts.push(CoreStmt::NewPair {
        name: pair_name.clone(),
        a: pa,
        b: pb,
        is_mut: true,
    });

    // Disjoint mutable field borrows on the pair (valid alias pattern).
    let va = fresh("va");
    let vb = fresh("vb");
    stmts.push(CoreStmt::BorrowPairField {
        dst: va.clone(),
        pair: pair_name.clone(),
        field: CoreField::A,
        is_mut: true,
    });
    stmts.push(CoreStmt::BorrowPairField {
        dst: vb.clone(),
        pair: pair_name.clone(),
        field: CoreField::B,
        is_mut: true,
    });
    stmts.push(CoreStmt::WriteMutView {
        view: va.clone(),
        val: rng.gen_range_usize(19) as i32 - 9,
    });
    stmts.push(CoreStmt::WriteMutView {
        view: vb.clone(),
        val: rng.gen_range_usize(19) as i32 - 9,
    });
    let la = fresh("la");
    let lb = fresh("lb");
    stmts.push(CoreStmt::ViewLen {
        dst: la.clone(),
        view: va.clone(),
    });
    stmts.push(CoreStmt::ViewLen {
        dst: lb.clone(),
        view: vb.clone(),
    });
    stmts.push(CoreStmt::EndBorrow { name: vb });
    stmts.push(CoreStmt::EndBorrow { name: va });
    i32_vars.push(la);
    i32_vars.push(lb);

    // Move one buffer, borrow/read another, and run safe checked arithmetic.
    if let Some((src, _)) = live_bufs.first().cloned() {
        let moved = fresh("m");
        stmts.push(CoreStmt::MoveBuf {
            dst: moved.clone(),
            src,
            is_mut: true,
        });
        live_bufs[0] = (moved, true);
    }
    if rng.next_bool() {
        let (target, _) = live_bufs[live_bufs.len() - 1].clone();
        stmts.push(CoreStmt::PushBuf {
            buf: target.clone(),
            val: rng.gen_range_usize(15) as i32,
        });
        let v = fresh("v");
        stmts.push(CoreStmt::BorrowBuf {
            dst: v.clone(),
            src: target,
            is_mut: false,
        });
        let vl = fresh("vl");
        stmts.push(CoreStmt::ViewLen {
            dst: vl.clone(),
            view: v.clone(),
        });
        stmts.push(CoreStmt::EndBorrow { name: v });
        i32_vars.push(vl);
    }

    // Add a couple of deterministic i32 ops + a conditional branch.
    let k = fresh("k");
    stmts.push(CoreStmt::LetI32 {
        name: k.clone(),
        value: rng.gen_range_usize(13) as i32 - 6,
        is_mut: false,
    });
    i32_vars.push(k);
    let mut acc = i32_vars[0].clone();
    for var in i32_vars.iter().skip(1) {
        let next = fresh("acc");
        stmts.push(CoreStmt::BinOp {
            dst: next.clone(),
            op: if rng.next_bool() {
                CoreBinOp::Add
            } else {
                CoreBinOp::Sub
            },
            lhs: acc,
            rhs: var.clone(),
        });
        acc = next;
    }

    if rng.next_bool() {
        let flag = fresh("flag");
        stmts.push(CoreStmt::LetBool {
            name: flag.clone(),
            value: rng.next_bool(),
        });
        let mut t_body = Vec::new();
        let mut e_body = Vec::new();
        let t_tmp = fresh("tb");
        t_body.push(CoreStmt::NewBuf {
            name: t_tmp,
            initial: vec![1],
            is_mut: false,
        });
        let e_tmp = fresh("eb");
        e_body.push(CoreStmt::NewBuf {
            name: e_tmp,
            initial: vec![2],
            is_mut: false,
        });
        stmts.push(CoreStmt::If {
            cond: flag,
            then_body: t_body,
            else_body: e_body,
        });
    }

    // Optionally drop one buffer explicitly so explicit + scope-exit drops mix.
    if rng.next_bool() && !live_bufs.is_empty() {
        let drop_name = live_bufs[0].0.clone();
        stmts.push(CoreStmt::DropBuf { name: drop_name });
    }

    let program = CoreProgram {
        stmts,
        result_var: Some(acc),
    };
    PositiveCoreProgram::try_new(program).expect("positive core generator must stay valid")
}

/// Separate rejection generator planting exactly one ownership or alias error.
pub fn generate_rejected_core(seed: u64) -> RejectedCoreProgram {
    let mut rng = SeededRng::new(seed ^ 0xbad0_c0de_0002_0002);
    let kinds = CoreRejectKind::all();
    let kind = kinds[rng.gen_range_usize(kinds.len())];
    let pad_count = rng.gen_range_usize(3);
    let mut stmts = Vec::new();
    for i in 0..pad_count {
        stmts.push(CoreStmt::LetI32 {
            name: format!("pad{i}"),
            value: rng.gen_range_usize(40) as i32 - 20,
            is_mut: false,
        });
    }
    let planted_stmt = match kind {
        CoreRejectKind::UseAfterMove => {
            stmts.push(CoreStmt::NewBuf {
                name: "b0".into(),
                initial: vec![rng.gen_range_usize(9) as i32],
                is_mut: true,
            });
            stmts.push(CoreStmt::MoveBuf {
                dst: "b1".into(),
                src: "b0".into(),
                is_mut: true,
            });
            let idx = stmts.len();
            stmts.push(CoreStmt::BufLen {
                dst: "n".into(),
                buf: "b0".into(),
            });
            idx
        }
        CoreRejectKind::MutSharedConflict => {
            stmts.push(CoreStmt::NewBuf {
                name: "b0".into(),
                initial: vec![rng.gen_range_usize(9) as i32],
                is_mut: true,
            });
            stmts.push(CoreStmt::BorrowBuf {
                dst: "v_shared".into(),
                src: "b0".into(),
                is_mut: false,
            });
            let idx = stmts.len();
            stmts.push(CoreStmt::BorrowBuf {
                dst: "v_mut".into(),
                src: "b0".into(),
                is_mut: true,
            });
            stmts.push(CoreStmt::ViewLen {
                dst: "use_shared".into(),
                view: "v_shared".into(),
            });
            stmts.push(CoreStmt::ViewLen {
                dst: "use_mut".into(),
                view: "v_mut".into(),
            });
            idx
        }
        CoreRejectKind::MutMutConflict => {
            stmts.push(CoreStmt::NewBuf {
                name: "b0".into(),
                initial: vec![rng.gen_range_usize(9) as i32],
                is_mut: true,
            });
            stmts.push(CoreStmt::BorrowBuf {
                dst: "m1".into(),
                src: "b0".into(),
                is_mut: true,
            });
            let idx = stmts.len();
            stmts.push(CoreStmt::BorrowBuf {
                dst: "m2".into(),
                src: "b0".into(),
                is_mut: true,
            });
            stmts.push(CoreStmt::WriteMutView {
                view: "m1".into(),
                val: 1,
            });
            stmts.push(CoreStmt::WriteMutView {
                view: "m2".into(),
                val: 2,
            });
            idx
        }
        CoreRejectKind::AssignImmutable => {
            stmts.push(CoreStmt::LetI32 {
                name: "x".into(),
                value: rng.gen_range_usize(9) as i32,
                is_mut: false,
            });
            let idx = stmts.len();
            stmts.push(CoreStmt::AssignI32 {
                name: "x".into(),
                value: 99,
            });
            idx
        }
        CoreRejectKind::MoveWhileBorrowed => {
            stmts.push(CoreStmt::NewBuf {
                name: "b0".into(),
                initial: vec![rng.gen_range_usize(9) as i32],
                is_mut: true,
            });
            stmts.push(CoreStmt::BorrowBuf {
                dst: "v0".into(),
                src: "b0".into(),
                is_mut: false,
            });
            let idx = stmts.len();
            stmts.push(CoreStmt::MoveBuf {
                dst: "b1".into(),
                src: "b0".into(),
                is_mut: true,
            });
            stmts.push(CoreStmt::ViewLen {
                dst: "use_v0".into(),
                view: "v0".into(),
            });
            idx
        }
    };
    let program = CoreProgram {
        stmts,
        result_var: None,
    };
    let err = check_core(&program, None).expect_err("rejected core generator must fail check");
    debug_assert_eq!(err.code, kind.code());
    RejectedCoreProgram {
        program,
        kind,
        expected_code: kind.code(),
        planted_stmt,
    }
}

/// Renders a subset of Core statements into runnable Slime code matching `eval_core`.
/// Borrows and disjoint fields use Slime's real `Vec<i32>` and `@copy struct` syntax.
pub fn render_core_to_slime(program: &CoreProgram) -> String {
    let mut out = String::new();
    out.push_str("@copy\nstruct CorePair { a: i32, b: i32 }\n\npub fn main() {\n");
    let mut view_targets: BTreeMap<String, (String, Option<CoreField>)> = BTreeMap::new();
    render_core_stmts(&program.stmts, 1, &mut view_targets, &mut out);
    if let Some(res) = &program.result_var {
        let _ = writeln!(out, "    println(\"result={{{res}}}\")");
    } else {
        out.push_str("    println(\"result=0\")\n");
    }
    out.push_str("}\n");
    out
}

fn render_core_stmts(
    stmts: &[CoreStmt],
    indent: usize,
    views: &mut BTreeMap<String, (String, Option<CoreField>)>,
    out: &mut String,
) {
    let pad = "    ".repeat(indent);
    for stmt in stmts {
        match stmt {
            CoreStmt::LetI32 {
                name,
                value,
                is_mut,
            } => {
                let kw = if *is_mut { "let mut" } else { "let" };
                let _ = writeln!(out, "{pad}{kw} {name}: i32 = {value}i32");
            }
            CoreStmt::LetBool { name, value } => {
                let _ = writeln!(out, "{pad}let {name}: bool = {value}");
            }
            CoreStmt::NewBuf {
                name,
                initial,
                is_mut,
            } => {
                let kw = if *is_mut || !initial.is_empty() {
                    "let mut"
                } else {
                    "let"
                };
                let _ = writeln!(out, "{pad}{kw} {name}: Vec<i32> = Vec.new()");
                for item in initial {
                    let _ = writeln!(out, "{pad}{name}.push({item}i32)");
                }
            }
            CoreStmt::NewPair {
                name,
                a,
                b,
                is_mut,
            } => {
                let kw = if *is_mut { "let mut" } else { "let" };
                let _ = writeln!(out, "{pad}{kw} {name} = CorePair {{ a: {a}i32, b: {b}i32 }}");
            }
            CoreStmt::MoveBuf { dst, src, is_mut } => {
                let kw = if *is_mut { "let mut" } else { "let" };
                let _ = writeln!(out, "{pad}{kw} {dst} = {src}");
            }
            CoreStmt::BorrowBuf { dst, src, is_mut } => {
                views.insert(dst.clone(), (src.clone(), None));
                let _ = if *is_mut {
                    writeln!(out, "{pad}let mut {dst} = {src}.as_mut_slice()")
                } else {
                    writeln!(out, "{pad}let {dst} = {src}.as_slice()")
                };
            }
            CoreStmt::BorrowPairField {
                dst, pair, field, ..
            } => {
                // Slime represents disjoint struct-field access via direct place
                // projections (`p.a` / `p.b`), so record the target place for
                // subsequent `ViewLen`/`WriteMutView` lowering without emitting a
                // dead comment pretending to bind a field reference local.
                views.insert(dst.clone(), (pair.clone(), Some(*field)));
            }
            CoreStmt::EndBorrow { name } => {
                views.remove(name);
            }
            CoreStmt::PushBuf { buf, val } => {
                let _ = writeln!(out, "{pad}{buf}.push({val}i32)");
            }
            CoreStmt::BufLen { dst, buf } => {
                let _ = writeln!(out, "{pad}let {dst}: i32 = {buf}.len().to_i32()");
            }
            CoreStmt::ViewLen { dst, view } => match views.get(view) {
                Some((owner, Some(field))) => {
                    let _ = writeln!(out, "{pad}let {dst}: i32 = {owner}.{}", field.as_str());
                }
                _ => {
                    let _ = writeln!(out, "{pad}let {dst}: i32 = {view}.len().to_i32()");
                }
            },
            CoreStmt::WriteMutView { view, val } => match views.get(view) {
                Some((owner, Some(field))) => {
                    let _ = writeln!(out, "{pad}{owner}.{} = {val}i32", field.as_str());
                }
                _ => {
                    let _ = writeln!(out, "{pad}if {view}.len() > 0usize {{ {view}[0usize] = {val}i32 }}");
                }
            },
            CoreStmt::AssignI32 { name, value } => {
                let _ = writeln!(out, "{pad}{name} = {value}i32");
            }
            CoreStmt::AssignPairField { pair, field, value } => {
                let _ = writeln!(out, "{pad}{pair}.{} = {value}i32", field.as_str());
            }
            CoreStmt::BinOp { dst, op, lhs, rhs } => {
                let sym = match op {
                    CoreBinOp::Add => "+",
                    CoreBinOp::Sub => "-",
                    CoreBinOp::Mul => "*",
                    CoreBinOp::Div => "/",
                    CoreBinOp::Lt => "<",
                    CoreBinOp::Eq => "==",
                };
                let _ = writeln!(out, "{pad}let {dst} = {lhs} {sym} {rhs}");
            }
            CoreStmt::DropBuf { name } => {
                let _ = writeln!(out, "{pad}let _drop_{name} = {name}");
            }
            CoreStmt::If {
                cond,
                then_body,
                else_body,
            } => {
                let _ = writeln!(out, "{pad}if {cond} {{");
                let mut then_views = views.clone();
                render_core_stmts(then_body, indent + 1, &mut then_views, out);
                let _ = writeln!(out, "{pad}}} else {{");
                let mut else_views = views.clone();
                render_core_stmts(else_body, indent + 1, &mut else_views, out);
                let _ = writeln!(out, "{pad}}}");
            }
            CoreStmt::Assert { cond } => {
                let _ = writeln!(out, "{pad}assert {cond}");
            }
        }
    }
}

fn shrink_core_stmts<F>(
    stmts: &[CoreStmt],
    max_steps: usize,
    steps: &mut usize,
    accept: &mut F,
) -> Vec<CoreStmt>
where
    F: FnMut(&[CoreStmt]) -> bool,
{
    let mut best = stmts.to_vec();
    if best.is_empty() {
        return best;
    }
    let mut chunk = best.len().div_ceil(2);
    while chunk >= 1 && !best.is_empty() && *steps < max_steps {
        let mut idx = 0usize;
        let mut removed = false;
        while idx < best.len() && *steps < max_steps {
            let end = (idx + chunk).min(best.len());
            if end - idx == best.len() {
                break;
            }
            let mut cand = Vec::with_capacity(best.len() - (end - idx));
            cand.extend_from_slice(&best[..idx]);
            cand.extend_from_slice(&best[end..]);
            *steps += 1;
            if accept(&cand) {
                best = cand;
                removed = true;
            } else {
                idx += chunk;
            }
        }
        if !removed {
            if chunk == 1 {
                break;
            }
            chunk /= 2;
        } else {
            chunk = chunk.min(best.len().div_ceil(2)).max(1);
        }
    }
    // Simplify integer literals inside surviving statements toward 0.
    for i in 0..best.len() {
        if *steps >= max_steps {
            break;
        }
        let simplified = match &best[i] {
            CoreStmt::LetI32 {
                name,
                value,
                is_mut,
            } if *value != 0 => Some(CoreStmt::LetI32 {
                name: name.clone(),
                value: 0,
                is_mut: *is_mut,
            }),
            CoreStmt::NewBuf {
                name,
                initial,
                is_mut,
            } if !initial.is_empty() => Some(CoreStmt::NewBuf {
                name: name.clone(),
                initial: Vec::new(),
                is_mut: *is_mut,
            }),
            CoreStmt::PushBuf { buf, val } if *val != 0 => Some(CoreStmt::PushBuf {
                buf: buf.clone(),
                val: 0,
            }),
            CoreStmt::NewPair {
                name,
                a,
                b,
                is_mut,
            } if *a != 0 || *b != 0 => Some(CoreStmt::NewPair {
                name: name.clone(),
                a: 0,
                b: 0,
                is_mut: *is_mut,
            }),
            _ => None,
        };
        if let Some(next_stmt) = simplified {
            let mut cand = best.clone();
            cand[i] = next_stmt;
            *steps += 1;
            if accept(&cand) {
                best = cand;
            }
        }
    }
    best
}

/// Deterministic shrinker for positive Core programs: preserves well-typedness
/// (`check_core(cand, None).is_ok()`) and the exact first mismatching observation kind.
pub fn shrink_core_positive(
    input: &PositiveCoreProgram,
    max_steps: usize,
    mut mismatch: impl FnMut(&CoreProgram) -> Option<CoreMismatchObs>,
) -> Option<(CoreProgram, CoreMismatchObs, usize)> {
    let target = mismatch(input.program())?;
    let mut steps = 0usize;
    // First try dropping result_var if the mismatch does not depend on Value.
    let mut result_var = input.program().result_var.clone();
    if result_var.is_some() && !matches!(target, CoreMismatchObs::Value { .. }) {
        let trial = CoreProgram {
            stmts: input.program().stmts.clone(),
            result_var: None,
        };
        steps += 1;
        if check_core(&trial, None).is_ok() && mismatch(&trial).as_ref() == Some(&target) {
            result_var = None;
        }
    }
    let stmts = shrink_core_stmts(&input.program().stmts, max_steps, &mut steps, &mut |c| {
        let cand = CoreProgram {
            stmts: c.to_vec(),
            result_var: result_var.clone(),
        };
        check_core(&cand, None).is_ok() && obs_same_kind_and_slot(&target, mismatch(&cand).as_ref())
    });
    let final_prog = CoreProgram { stmts, result_var };
    let final_obs = mismatch(&final_prog)?;
    Some((final_prog, final_obs, steps))
}

fn obs_same_kind_and_slot(target: &CoreMismatchObs, cand: Option<&CoreMismatchObs>) -> bool {
    cand == Some(target)
}

/// Deterministic shrinker for rejected Core programs: preserves the exact
/// diagnostic code (`expected_code`) and first mismatching checker decision.
pub fn shrink_core_rejected(
    input: &RejectedCoreProgram,
    max_steps: usize,
    mut mismatch: impl FnMut(&CoreProgram) -> Option<CoreMismatchObs>,
) -> Option<(CoreProgram, CoreMismatchObs, usize)> {
    let target = mismatch(&input.program)?;
    let mut steps = 0usize;
    let stmts = shrink_core_stmts(&input.program.stmts, max_steps, &mut steps, &mut |c| {
        let cand = CoreProgram {
            stmts: c.to_vec(),
            result_var: None,
        };
        let ref_err = check_core(&cand, None).err();
        ref_err.is_some_and(|e| e.code == input.expected_code)
            && obs_same_kind_and_slot(&target, mismatch(&cand).as_ref())
    });
    let final_prog = CoreProgram {
        stmts,
        result_var: None,
    };
    let final_obs = mismatch(&final_prog)?;
    Some((final_prog, final_obs, steps))
}

// ---------------------------------------------------------------------------
// 2. Type-directed task schedule generator + reference model + shrinker
// ---------------------------------------------------------------------------

/// One step in a typed concurrent task schedule matching `docs/v0.0.10-runtime.md`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TaskSchedOp {
    Send { task: u8, chan: u8, val: i32 },
    Recv { task: u8, chan: u8 },
    Close { task: u8, chan: u8 },
    Lock { task: u8, lock: u8 },
    Unlock { task: u8, lock: u8 },
    Cancel { task: u8, target: u8 },
    Trap { task: u8, code: u32 },
    Yield { task: u8 },
}

/// Well-formed multi-task schedule over bounded channels and locks.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TaskSchedule {
    pub num_tasks: u8,
    pub num_chans: u8,
    pub chan_cap: usize,
    pub num_locks: u8,
    pub ops: Vec<TaskSchedOp>,
}

/// Seeded scheduler faults for T08 schedule-divergence detection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SchedFault {
    /// Picks the last/highest trapping task ID instead of lowest task ID.
    DivergentTrapOrder,
    /// Delivers queued channel items in LIFO instead of FIFO order.
    FifoReversal,
    /// Leaves a parked receiver unawakened after a matching send/close.
    LostWakeup,
}

/// Observable outcome of evaluating a [`TaskSchedule`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SchedOutcome {
    pub delivered: Vec<(u8, u8, i32)>,
    pub trap: Option<(u8, u32)>,
    pub parked_receivers: Vec<(u8, u8)>,
    pub cancelled: Vec<u8>,
}

/// First diverging observation between reference and candidate schedule runs.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SchedMismatchObs {
    Trap { expected: Option<(u8, u32)>, actual: Option<(u8, u32)> },
    Delivered { index: usize, expected: Option<(u8, u8, i32)>, actual: Option<(u8, u8, i32)> },
    Parked { expected: Vec<(u8, u8)>, actual: Vec<(u8, u8)> },
}

/// Type-directed generator for well-formed concurrent task schedules.
pub fn generate_task_schedule(seed: u64, max_tasks: u8, max_steps: usize) -> TaskSchedule {
    let mut rng = SeededRng::new(seed ^ 0x7a5c_5c4e_0003_0003);
    let num_tasks = (2 + rng.gen_range_usize(max_tasks.saturating_sub(1).max(1) as usize)) as u8;
    let num_chans = 1 + rng.gen_range_usize(2) as u8;
    let num_locks = 1 + rng.gen_range_usize(2) as u8;
    let chan_cap = 1 + rng.gen_range_usize(3);
    let mut held_by: Vec<Option<u8>> = vec![None; num_locks as usize];
    let mut ops = Vec::with_capacity(max_steps);
    let mut next_val = 1i32;

    for _ in 0..max_steps {
        let task = rng.gen_range_usize(num_tasks as usize) as u8;
        let chan = rng.gen_range_usize(num_chans as usize) as u8;
        let lock = rng.gen_range_usize(num_locks as usize) as u8;
        let op = match rng.gen_range_u64(10) {
            0..=2 => {
                let v = next_val;
                next_val += 1;
                TaskSchedOp::Send { task, chan, val: v }
            }
            3..=4 => TaskSchedOp::Recv { task, chan },
            5 => {
                if held_by[lock as usize] == Some(task) {
                    held_by[lock as usize] = None;
                    TaskSchedOp::Unlock { task, lock }
                } else if held_by[lock as usize].is_none() {
                    held_by[lock as usize] = Some(task);
                    TaskSchedOp::Lock { task, lock }
                } else {
                    TaskSchedOp::Yield { task }
                }
            }
            6 => TaskSchedOp::Close { task, chan },
            7 => TaskSchedOp::Trap {
                task,
                code: 6 + (rng.gen_range_usize(3) as u32),
            },
            8 => TaskSchedOp::Cancel {
                task,
                target: rng.gen_range_usize(num_tasks as usize) as u8,
            },
            _ => TaskSchedOp::Yield { task },
        };
        ops.push(op);
    }
    // Balance remaining held locks.
    for (lock_idx, owner) in held_by.into_iter().enumerate() {
        if let Some(task) = owner {
            ops.push(TaskSchedOp::Unlock {
                task,
                lock: lock_idx as u8,
            });
        }
    }
    TaskSchedule {
        num_tasks,
        num_chans,
        chan_cap,
        num_locks,
        ops,
    }
}

/// Checks whether all task, channel, and lock IDs in `sched` are in bounds.
pub fn task_schedule_well_formed(sched: &TaskSchedule) -> bool {
    sched.num_tasks > 0
        && sched.num_chans > 0
        && sched.chan_cap > 0
        && sched.ops.iter().all(|op| match *op {
            TaskSchedOp::Send { task, chan, .. }
            | TaskSchedOp::Recv { task, chan }
            | TaskSchedOp::Close { task, chan } => task < sched.num_tasks && chan < sched.num_chans,
            TaskSchedOp::Lock { task, lock } | TaskSchedOp::Unlock { task, lock } => {
                task < sched.num_tasks && lock < sched.num_locks
            }
            TaskSchedOp::Cancel { task, target } => {
                task < sched.num_tasks && target < sched.num_tasks
            }
            TaskSchedOp::Trap { task, .. } | TaskSchedOp::Yield { task } => task < sched.num_tasks,
        })
}

/// Independent reference evaluator matching S01 lowest-task-id trap selection
/// and FIFO bounded channels.
pub fn eval_task_schedule(sched: &TaskSchedule, fault: Option<SchedFault>) -> SchedOutcome {
    let mut queues: Vec<Vec<i32>> = vec![Vec::new(); sched.num_chans as usize];
    let mut closed: Vec<bool> = vec![false; sched.num_chans as usize];
    let mut parked: Vec<(u8, u8)> = Vec::new(); // (task, chan)
    let mut locks: Vec<Option<u8>> = vec![None; sched.num_locks as usize];
    let mut traps: BTreeMap<u8, u32> = BTreeMap::new();
    let mut last_trap: Option<(u8, u32)> = None;
    let mut cancelled: BTreeSet<u8> = BTreeSet::new();
    let mut delivered: Vec<(u8, u8, i32)> = Vec::new();

    for &op in &sched.ops {
        match op {
            TaskSchedOp::Send { task, chan, val } => {
                let ci = chan as usize;
                if closed[ci] {
                    continue;
                }
                if let Some(pos) = parked.iter().position(|(_, c)| *c == chan) {
                    if fault != Some(SchedFault::LostWakeup) {
                        let (waiter, _) = parked.remove(pos);
                        delivered.push((waiter, chan, val));
                    } else if queues[ci].len() < sched.chan_cap {
                        queues[ci].push(val);
                    }
                } else if queues[ci].len() < sched.chan_cap {
                    queues[ci].push(val);
                }
                let _ = task;
            }
            TaskSchedOp::Recv { task, chan } => {
                let ci = chan as usize;
                if queues[ci].is_empty() {
                    if !closed[ci] && !parked.contains(&(task, chan)) {
                        parked.push((task, chan));
                    }
                } else {
                    let val = if fault == Some(SchedFault::FifoReversal) {
                        queues[ci].pop().unwrap_or_default()
                    } else {
                        queues[ci].remove(0)
                    };
                    delivered.push((task, chan, val));
                }
            }
            TaskSchedOp::Close { chan, .. } => {
                let ci = chan as usize;
                closed[ci] = true;
                if fault != Some(SchedFault::LostWakeup) {
                    parked.retain(|(_, c)| *c != chan);
                }
            }
            TaskSchedOp::Lock { task, lock } => {
                let li = lock as usize;
                if locks[li] == Some(task) {
                    // Re-entrant lock traps with Panic (5) per S01 contract.
                    traps.entry(task).or_insert(5);
                    last_trap = Some((task, 5));
                } else if locks[li].is_none() {
                    locks[li] = Some(task);
                }
            }
            TaskSchedOp::Unlock { task, lock } => {
                let li = lock as usize;
                if locks[li] == Some(task) {
                    locks[li] = None;
                }
            }
            TaskSchedOp::Cancel { target, .. } => {
                cancelled.insert(target);
                if fault != Some(SchedFault::LostWakeup) {
                    parked.retain(|(t, _)| *t != target);
                }
            }
            TaskSchedOp::Trap { task, code } => {
                traps.entry(task).or_insert(code);
                last_trap = Some((task, code));
            }
            TaskSchedOp::Yield { .. } => {}
        }
    }

    let trap = if fault == Some(SchedFault::DivergentTrapOrder) {
        last_trap
    } else {
        traps.into_iter().next()
    };

    SchedOutcome {
        delivered,
        trap,
        parked_receivers: parked,
        cancelled: cancelled.into_iter().collect(),
    }
}

/// First mismatching observation between reference and candidate schedule outcomes.
pub fn first_schedule_mismatch(
    expected: &SchedOutcome,
    actual: &SchedOutcome,
) -> Option<SchedMismatchObs> {
    if expected.trap != actual.trap {
        return Some(SchedMismatchObs::Trap {
            expected: expected.trap,
            actual: actual.trap,
        });
    }
    let max_len = expected.delivered.len().max(actual.delivered.len());
    for i in 0..max_len {
        if expected.delivered.get(i) != actual.delivered.get(i) {
            return Some(SchedMismatchObs::Delivered {
                index: i,
                expected: expected.delivered.get(i).copied(),
                actual: actual.delivered.get(i).copied(),
            });
        }
    }
    if expected.parked_receivers != actual.parked_receivers {
        return Some(SchedMismatchObs::Parked {
            expected: expected.parked_receivers.clone(),
            actual: actual.parked_receivers.clone(),
        });
    }
    None
}

fn sched_mismatch_same_class(a: &SchedMismatchObs, b: Option<&SchedMismatchObs>) -> bool {
    match (a, b) {
        (
            SchedMismatchObs::Trap {
                expected: e1,
                actual: a1,
            },
            Some(SchedMismatchObs::Trap {
                expected: e2,
                actual: a2,
            }),
        ) => e1 == e2 && a1 == a2,
        (
            SchedMismatchObs::Delivered {
                expected: e1,
                actual: a1,
                ..
            },
            Some(SchedMismatchObs::Delivered {
                expected: e2,
                actual: a2,
                ..
            }),
        ) => e1 == e2 && a1 == a2,
        (
            SchedMismatchObs::Parked {
                expected: e1,
                actual: a1,
            },
            Some(SchedMismatchObs::Parked {
                expected: e2,
                actual: a2,
            }),
        ) => e1 == e2 && a1 == a2,
        _ => false,
    }
}

/// Deterministic delta-debugging shrinker for task schedules preserving
/// well-formedness and the first diverging observation class.
pub fn shrink_task_schedule(
    sched: &TaskSchedule,
    max_steps: usize,
    mut mismatch: impl FnMut(&TaskSchedule) -> Option<SchedMismatchObs>,
) -> Option<(TaskSchedule, SchedMismatchObs, usize)> {
    let target = mismatch(sched)?;
    let mut best = sched.ops.clone();
    let mut steps = 0usize;
    let mut chunk = best.len().div_ceil(2);
    while chunk >= 1 && !best.is_empty() && steps < max_steps {
        let mut idx = 0usize;
        let mut removed = false;
        while idx < best.len() && steps < max_steps {
            let end = (idx + chunk).min(best.len());
            if end - idx == best.len() {
                break;
            }
            let mut ops = Vec::with_capacity(best.len() - (end - idx));
            ops.extend_from_slice(&best[..idx]);
            ops.extend_from_slice(&best[end..]);
            let cand = TaskSchedule {
                num_tasks: sched.num_tasks,
                num_chans: sched.num_chans,
                chan_cap: sched.chan_cap,
                num_locks: sched.num_locks,
                ops,
            };
            steps += 1;
            if task_schedule_well_formed(&cand)
                && sched_mismatch_same_class(&target, mismatch(&cand).as_ref())
            {
                best = cand.ops;
                removed = true;
            } else {
                idx += chunk;
            }
        }
        if !removed {
            if chunk == 1 {
                break;
            }
            chunk /= 2;
        } else {
            chunk = chunk.min(best.len().div_ceil(2)).max(1);
        }
    }
    let final_sched = TaskSchedule {
        num_tasks: sched.num_tasks,
        num_chans: sched.num_chans,
        chan_cap: sched.chan_cap,
        num_locks: sched.num_locks,
        ops: best,
    };
    let obs = mismatch(&final_sched)?;
    Some((final_sched, obs, steps))
}

// ---------------------------------------------------------------------------
// 3. Type-directed incremental edit generator + cache oracle + shrinker
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FuncModel {
    pub name: String,
    pub is_pub: bool,
    pub param_count: usize,
    pub body_const: i32,
    pub comment: String,
    pub calls: Vec<String>,
    pub reads_struct_field: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct StructModel {
    pub name: String,
    pub fields: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ModuleModel {
    pub funcs: BTreeMap<String, FuncModel>,
    pub structs: BTreeMap<String, StructModel>,
}

impl ModuleModel {
    /// Small typed module fixture with a callee, caller, and struct consumer.
    pub fn sample() -> Self {
        let mut funcs = BTreeMap::new();
        funcs.insert(
            "leaf".into(),
            FuncModel {
                name: "leaf".into(),
                is_pub: true,
                param_count: 1,
                body_const: 7,
                comment: String::new(),
                calls: Vec::new(),
                reads_struct_field: None,
            },
        );
        funcs.insert(
            "caller".into(),
            FuncModel {
                name: "caller".into(),
                is_pub: true,
                param_count: 0,
                body_const: 1,
                comment: String::new(),
                calls: vec!["leaf".into()],
                reads_struct_field: Some("Row".into()),
            },
        );
        let mut structs = BTreeMap::new();
        structs.insert(
            "Row".into(),
            StructModel {
                name: "Row".into(),
                fields: vec!["id".into()],
            },
        );
        Self { funcs, structs }
    }
}

/// One typed source edit applied sequentially to a [`ModuleModel`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum EditOp {
    Comment { func: String, text: String },
    BodyConst { func: String, delta: i32 },
    TogglePub { func: String },
    ChangeSignature { func: String, new_param_count: usize },
    AddStructField { struct_name: String, field: String },
}

/// Seeded incremental cache invalidation bugs for T08 stale-cache proof.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CacheFault {
    /// Fails to invalidate callers when a callee signature changes.
    StaleSignature,
    /// Fails to invalidate struct readers when a struct gains a field.
    StaleStructLayout,
    /// Skips recomputing a function's own body digest after a body edit.
    StaleBody,
}

/// First mismatch observed between incremental cache and fresh clean rebuild.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct EditMismatch {
    pub edit_index: usize,
    pub item: String,
    pub clean_digest: u64,
    pub cached_digest: u64,
}

fn fnv1a(seed: u64, bytes: &[u8]) -> u64 {
    let mut h = seed;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn clean_item_digest(module: &ModuleModel, name: &str) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    if let Some(f) = module.funcs.get(name) {
        h = fnv1a(h, f.name.as_bytes());
        h = fnv1a(h, &[u8::from(f.is_pub), f.param_count as u8]);
        h = fnv1a(h, &f.body_const.to_le_bytes());
        for callee in &f.calls {
            if let Some(cf) = module.funcs.get(callee) {
                h = fnv1a(h, cf.name.as_bytes());
                h = fnv1a(h, &[cf.param_count as u8, u8::from(cf.is_pub)]);
            }
        }
        if let Some(sn) = &f.reads_struct_field {
            if let Some(st) = module.structs.get(sn) {
                h = fnv1a(h, st.name.as_bytes());
                h = fnv1a(h, &(st.fields.len() as u32).to_le_bytes());
                for field in &st.fields {
                    h = fnv1a(h, field.as_bytes());
                }
            }
        }
    }
    h
}

fn apply_edit(module: &mut ModuleModel, edit: &EditOp) {
    match edit {
        EditOp::Comment { func, text } => {
            if let Some(f) = module.funcs.get_mut(func) {
                f.comment = text.clone();
            }
        }
        EditOp::BodyConst { func, delta } => {
            if let Some(f) = module.funcs.get_mut(func) {
                f.body_const = f.body_const.wrapping_add(*delta);
            }
        }
        EditOp::TogglePub { func } => {
            if let Some(f) = module.funcs.get_mut(func) {
                f.is_pub = !f.is_pub;
            }
        }
        EditOp::ChangeSignature {
            func,
            new_param_count,
        } => {
            if let Some(f) = module.funcs.get_mut(func) {
                f.param_count = *new_param_count;
            }
        }
        EditOp::AddStructField { struct_name, field } => {
            if let Some(s) = module.structs.get_mut(struct_name) {
                if !s.fields.contains(field) {
                    s.fields.push(field.clone());
                }
            }
        }
    }
}

/// Generates a deterministic sequence of typed incremental edits over `base`.
pub fn generate_edit_sequence(base: &ModuleModel, seed: u64, len: usize) -> Vec<EditOp> {
    let mut rng = SeededRng::new(seed ^ 0xed17_5e90_0004_0004);
    let func_names: Vec<String> = base.funcs.keys().cloned().collect();
    let struct_names: Vec<String> = base.structs.keys().cloned().collect();
    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        let f = func_names[rng.gen_range_usize(func_names.len())].clone();
        let op = match rng.gen_range_u64(5) {
            0 => EditOp::Comment {
                func: f,
                text: format!("note {i}"),
            },
            1 => EditOp::BodyConst {
                func: f,
                delta: (rng.gen_range_usize(7) as i32) - 3,
            },
            2 => EditOp::TogglePub { func: f },
            3 => EditOp::ChangeSignature {
                func: f,
                new_param_count: 1 + rng.gen_range_usize(4),
            },
            _ => EditOp::AddStructField {
                struct_name: struct_names[rng.gen_range_usize(struct_names.len())].clone(),
                field: format!("f{i}"),
            },
        };
        out.push(op);
    }
    out
}

/// Applies `edits` sequentially, comparing an incremental cache against a clean
/// rebuild after every single edit.
pub fn check_edit_sequence(
    base: &ModuleModel,
    edits: &[EditOp],
    fault: Option<CacheFault>,
) -> Option<EditMismatch> {
    let mut model = base.clone();
    let mut cached: BTreeMap<String, u64> = model
        .funcs
        .keys()
        .map(|k| (k.clone(), clean_item_digest(&model, k)))
        .collect();

    for (edit_index, edit) in edits.iter().enumerate() {
        apply_edit(&mut model, edit);
        match edit {
            EditOp::Comment { .. } => {}
            EditOp::BodyConst { func, .. } => {
                if fault != Some(CacheFault::StaleBody) {
                    cached.insert(func.clone(), clean_item_digest(&model, func));
                }
            }
            EditOp::TogglePub { func } | EditOp::ChangeSignature { func, .. } => {
                cached.insert(func.clone(), clean_item_digest(&model, func));
                if fault != Some(CacheFault::StaleSignature) {
                    let callers: Vec<String> = model
                        .funcs
                        .values()
                        .filter(|f| f.calls.contains(func))
                        .map(|f| f.name.clone())
                        .collect();
                    for caller in callers {
                        cached.insert(caller.clone(), clean_item_digest(&model, &caller));
                    }
                }
            }
            EditOp::AddStructField { struct_name, .. } => {
                if fault != Some(CacheFault::StaleStructLayout) {
                    let readers: Vec<String> = model
                        .funcs
                        .values()
                        .filter(|f| f.reads_struct_field.as_deref() == Some(struct_name.as_str()))
                        .map(|f| f.name.clone())
                        .collect();
                    for reader in readers {
                        cached.insert(reader.clone(), clean_item_digest(&model, &reader));
                    }
                }
            }
        }
        for name in model.funcs.keys() {
            let clean = clean_item_digest(&model, name);
            let got = cached.get(name).copied().unwrap_or(0);
            if clean != got {
                return Some(EditMismatch {
                    edit_index,
                    item: name.clone(),
                    clean_digest: clean,
                    cached_digest: got,
                });
            }
        }
    }
    None
}

/// Shrinks an edit sequence to the minimal sequence reproducing the same
/// stale-cache mismatch item.
pub fn shrink_edit_sequence(
    edits: &[EditOp],
    max_steps: usize,
    mut check: impl FnMut(&[EditOp]) -> Option<EditMismatch>,
) -> Option<(Vec<EditOp>, EditMismatch, usize)> {
    let target = check(edits)?;
    let mut best = edits.to_vec();
    let mut steps = 0usize;
    let mut chunk = best.len().div_ceil(2);
    while chunk >= 1 && !best.is_empty() && steps < max_steps {
        let mut idx = 0usize;
        let mut removed = false;
        while idx < best.len() && steps < max_steps {
            let end = (idx + chunk).min(best.len());
            if end - idx == best.len() {
                break;
            }
            let mut cand = Vec::with_capacity(best.len() - (end - idx));
            cand.extend_from_slice(&best[..idx]);
            cand.extend_from_slice(&best[end..]);
            steps += 1;
            if check(&cand).is_some_and(|m| {
                m.item == target.item
                    && m.clean_digest == target.clean_digest
                    && m.cached_digest == target.cached_digest
            }) {
                best = cand;
                removed = true;
            } else {
                idx += chunk;
            }
        }
        if !removed {
            if chunk == 1 {
                break;
            }
            chunk /= 2;
        } else {
            chunk = chunk.min(best.len().div_ceil(2)).max(1);
        }
    }
    let final_mismatch = check(&best)?;
    Some((best, final_mismatch, steps))
}

// ---------------------------------------------------------------------------
// 4. Type-directed API-sequence generator + state model + Slime renderer
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ApiCall {
    VecPush(i32),
    VecPop,
    VecGet(usize),
    VecSet { index: usize, value: i32 },
    VecLen,
    VecClear,
    MapInsert { key: String, value: i32 },
    MapGet { key: String },
    MapRemove { key: String },
    MapLen,
    StrAppend(String),
    StrLen,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ApiObs {
    Unit,
    Int(i32),
    OptInt(Option<i32>),
    Len(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ApiFault {
    /// Pops oldest element instead of newest in `VecPop`.
    VecPopFifo,
    /// Reports stale `MapLen` off by one when non-empty.
    MapLenOffByOne,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ApiMismatch {
    pub step: usize,
    pub expected: ApiObs,
    pub actual: ApiObs,
}

/// Generates a type-directed, trap-free API sequence over `Vec<i32>`,
/// `Map<String, i32>`, and `String`.
pub fn generate_api_sequence(seed: u64, len: usize) -> Vec<ApiCall> {
    let mut rng = SeededRng::new(seed ^ 0xa915_e005_0005_0005);
    const KEYS: &[&str] = &["alpha", "beta", "gamma", "delta"];
    const WORDS: &[&str] = &["x", "ok", "hi", "é"];
    let mut model_len = 0usize;
    let mut seq = Vec::with_capacity(len);
    for _ in 0..len {
        let call = match rng.gen_range_u64(12) {
            0..=1 => {
                model_len += 1;
                ApiCall::VecPush(rng.gen_range_usize(100) as i32 - 50)
            }
            2 => {
                model_len = model_len.saturating_sub(1);
                ApiCall::VecPop
            }
            3 => ApiCall::VecGet(rng.gen_range_usize(model_len.saturating_add(2))),
            4 if model_len > 0 => ApiCall::VecSet {
                index: rng.gen_range_usize(model_len),
                value: rng.gen_range_usize(100) as i32 - 50,
            },
            5 => ApiCall::VecLen,
            6 => {
                model_len = 0;
                ApiCall::VecClear
            }
            7 => ApiCall::MapInsert {
                key: KEYS[rng.gen_range_usize(KEYS.len())].to_owned(),
                value: rng.gen_range_usize(50) as i32 - 25,
            },
            8 => ApiCall::MapGet {
                key: KEYS[rng.gen_range_usize(KEYS.len())].to_owned(),
            },
            9 => ApiCall::MapRemove {
                key: KEYS[rng.gen_range_usize(KEYS.len())].to_owned(),
            },
            10 => ApiCall::MapLen,
            _ => ApiCall::StrAppend(WORDS[rng.gen_range_usize(WORDS.len())].to_owned()),
        };
        seq.push(call);
    }
    seq.push(ApiCall::StrLen);
    seq
}

/// Independent executable state model for [`ApiCall`] sequences.
pub fn eval_api_sequence(seq: &[ApiCall], fault: Option<ApiFault>) -> Vec<ApiObs> {
    let mut v: Vec<i32> = Vec::new();
    let mut m: BTreeMap<String, i32> = BTreeMap::new();
    let mut s = String::new();
    let mut obs = Vec::with_capacity(seq.len());
    for call in seq {
        let o = match call {
            ApiCall::VecPush(x) => {
                v.push(*x);
                ApiObs::Unit
            }
            ApiCall::VecPop => {
                let item = if fault == Some(ApiFault::VecPopFifo) && !v.is_empty() {
                    Some(v.remove(0))
                } else {
                    v.pop()
                };
                ApiObs::OptInt(item)
            }
            ApiCall::VecGet(i) => ApiObs::OptInt(v.get(*i).copied()),
            ApiCall::VecSet { index, value } => {
                if *index < v.len() {
                    v[*index] = *value;
                }
                ApiObs::Unit
            }
            ApiCall::VecLen => ApiObs::Len(v.len()),
            ApiCall::VecClear => {
                v.clear();
                ApiObs::Unit
            }
            ApiCall::MapInsert { key, value } => {
                m.insert(key.clone(), *value);
                ApiObs::Unit
            }
            ApiCall::MapGet { key } => ApiObs::OptInt(m.get(key).copied()),
            ApiCall::MapRemove { key } => {
                m.remove(key);
                ApiObs::Unit
            }
            ApiCall::MapLen => {
                let len = if fault == Some(ApiFault::MapLenOffByOne) && !m.is_empty() {
                    m.len().saturating_sub(1)
                } else {
                    m.len()
                };
                ApiObs::Len(len)
            }
            ApiCall::StrAppend(w) => {
                s.push_str(w);
                ApiObs::Unit
            }
            ApiCall::StrLen => ApiObs::Len(s.len()),
        };
        obs.push(o);
    }
    obs
}

/// First mismatching step observation between reference and candidate API runs.
pub fn first_api_mismatch(expected: &[ApiObs], actual: &[ApiObs]) -> Option<ApiMismatch> {
    let max_len = expected.len().max(actual.len());
    for i in 0..max_len {
        if expected.get(i) != actual.get(i) {
            return Some(ApiMismatch {
                step: i,
                expected: expected.get(i).cloned().unwrap_or(ApiObs::Unit),
                actual: actual.get(i).cloned().unwrap_or(ApiObs::Unit),
            });
        }
    }
    None
}

/// Shrinks an API sequence while keeping the first mismatching observation variant.
pub fn shrink_api_sequence(
    seq: &[ApiCall],
    max_steps: usize,
    mut mismatch: impl FnMut(&[ApiCall]) -> Option<ApiMismatch>,
) -> Option<(Vec<ApiCall>, ApiMismatch, usize)> {
    let target = mismatch(seq)?;
    let same_kind = |cand: Option<&ApiMismatch>| {
        cand.is_some_and(|c| c.expected == target.expected && c.actual == target.actual)
    };
    let mut best = seq.to_vec();
    let mut steps = 0usize;
    let mut chunk = best.len().div_ceil(2);
    while chunk >= 1 && !best.is_empty() && steps < max_steps {
        let mut idx = 0usize;
        let mut removed = false;
        while idx < best.len() && steps < max_steps {
            let end = (idx + chunk).min(best.len());
            if end - idx == best.len() {
                break;
            }
            let mut cand = Vec::with_capacity(best.len() - (end - idx));
            cand.extend_from_slice(&best[..idx]);
            cand.extend_from_slice(&best[end..]);
            steps += 1;
            if same_kind(mismatch(&cand).as_ref()) {
                best = cand;
                removed = true;
            } else {
                idx += chunk;
            }
        }
        if !removed {
            if chunk == 1 {
                break;
            }
            chunk /= 2;
        } else {
            chunk = chunk.min(best.len().div_ceil(2)).max(1);
        }
    }
    let final_mismatch = mismatch(&best)?;
    Some((best, final_mismatch, steps))
}

/// Renders an API sequence into a runnable Slime program printing each observation.
pub fn render_api_sequence_to_slime(seq: &[ApiCall]) -> String {
    let mut out = String::new();
    out.push_str("pub fn main() {\n");
    out.push_str("    let mut v: Vec<i32> = Vec.new()\n");
    out.push_str("    let mut m: Map<String, i32> = Map.new()\n");
    out.push_str("    let mut s = String.from(\"\")\n");
    for call in seq {
        match call {
            ApiCall::VecPush(x) => {
                let _ = writeln!(out, "    v.push({x}i32)");
                out.push_str("    println(\"u\")\n");
            }
            ApiCall::VecPop => {
                out.push_str("    match v.pop() { Some(x) => println(\"opt:{x}\"), None => println(\"none\") }\n");
            }
            ApiCall::VecGet(i) => {
                let _ = writeln!(
                    out,
                    "    match v.get({i}usize) {{ Some(x) => println(\"opt:{{x}}\"), None => println(\"none\") }}"
                );
            }
            ApiCall::VecSet { index, value } => {
                let _ = writeln!(
                    out,
                    "    if {index}usize < v.len() {{ v[{index}usize] = {value}i32 }}"
                );
                out.push_str("    println(\"u\")\n");
            }
            ApiCall::VecLen => {
                out.push_str("    let vl = v.len()\n    println(\"len:{vl}\")\n");
            }
            ApiCall::VecClear => {
                out.push_str("    v.clear()\n    println(\"u\")\n");
            }
            ApiCall::MapInsert { key, value } => {
                out.push_str("    m.insert(String.from(");
                crate::prop::write_escaped_slime_string(&mut out, key);
                let _ = writeln!(out, "), {value}i32)");
                out.push_str("    println(\"u\")\n");
            }
            ApiCall::MapGet { key } => {
                out.push_str("    match m.get(");
                crate::prop::write_escaped_slime_string(&mut out, key);
                out.push_str(") { Some(x) => println(\"opt:{x}\"), None => println(\"none\") }\n");
            }
            ApiCall::MapRemove { key } => {
                out.push_str("    let _ = m.remove(");
                crate::prop::write_escaped_slime_string(&mut out, key);
                out.push_str(")\n    println(\"u\")\n");
            }
            ApiCall::MapLen => {
                out.push_str("    let ml = m.len()\n    println(\"len:{ml}\")\n");
            }
            ApiCall::StrAppend(w) => {
                out.push_str("    s.push_str(");
                crate::prop::write_escaped_slime_string(&mut out, w);
                out.push_str(")\n    println(\"u\")\n");
            }
            ApiCall::StrLen => {
                out.push_str("    let sl = s.len()\n    println(\"len:{sl}\")\n");
            }
        }
    }
    out.push_str("}\n");
    out
}

/// Formats expected [`ApiObs`] lines matching [`render_api_sequence_to_slime`] stdout.
pub fn format_api_obs_stdout(obs: &[ApiObs]) -> String {
    let mut out = String::new();
    for item in obs {
        match item {
            ApiObs::Unit => out.push_str("u\n"),
            ApiObs::Int(x) => {
                let _ = writeln!(out, "int:{x}");
            }
            ApiObs::OptInt(Some(x)) => {
                let _ = writeln!(out, "opt:{x}");
            }
            ApiObs::OptInt(None) => out.push_str("none\n"),
            ApiObs::Len(n) => {
                let _ = writeln!(out, "len:{n}");
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// 5. Distinct program counting independent of optimization and target variants
// ---------------------------------------------------------------------------

fn strip_line_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
        } else if b == b'"' {
            in_string = true;
        } else if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            return &line[..i];
        }
        i += 1;
    }
    line
}

/// Normalizes Slime source text by removing comments (outside string literals),
/// generation headers, target/optimization directives, and redundant whitespace
/// so identical programs built under different targets or opt levels deduplicate
/// to one key.
pub fn normalize_slime_for_dedup(source: &str) -> String {
    let mut tokens = Vec::new();
    for line in source.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("//") || trimmed.starts_with("@!budget(") {
            continue;
        }
        let code = strip_line_comment(trimmed).trim();
        if !code.is_empty() {
            tokens.push(code);
        }
    }
    tokens.join("\n")
}

/// Tracks distinct positive and rejection programs independently of how many
/// `(target, opt_level)` variant executions were run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProgramLedger {
    distinct_positive: BTreeSet<String>,
    distinct_rejected: BTreeSet<String>,
    pub variant_executions: usize,
}

impl ProgramLedger {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record_positive(&mut self, source: &str, _target: &str, _opt_level: &str) {
        self.distinct_positive
            .insert(normalize_slime_for_dedup(source));
        self.variant_executions += 1;
    }

    pub fn record_rejected(&mut self, source: &str, _target: &str, _opt_level: &str) {
        self.distinct_rejected
            .insert(normalize_slime_for_dedup(source));
        self.variant_executions += 1;
    }

    pub fn distinct_positive_count(&self) -> usize {
        self.distinct_positive.len()
    }

    pub fn distinct_rejected_count(&self) -> usize {
        self.distinct_rejected.len()
    }
}
