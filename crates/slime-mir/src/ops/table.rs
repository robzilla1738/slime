//! Authoritative single table describing every MIR operation in Slime:
//! types, traps, effects, lowering class (`Simple` vs `Complex`), meaning,
//! per-backend support matrix (including check-time refusal codes), and tests.

use crate::ir::{
    BinOp, CastKind, MirIntrinsic, Rvalue, Statement, Terminator, UnOp,
};
use crate::semantics::BackendKind;
use crate::types::{TrapCode, Type};

/// High-level family of a MIR operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OpFamily {
    BinOp,
    UnOp,
    Cast,
    Rvalue,
    Statement,
    Terminator,
    Intrinsic,
}

impl OpFamily {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BinOp => "binop",
            Self::UnOp => "unop",
            Self::Cast => "cast",
            Self::Rvalue => "rvalue",
            Self::Statement => "statement",
            Self::Terminator => "terminator",
            Self::Intrinsic => "intrinsic",
        }
    }
}

/// Whether backend lowering is generated directly from the table or hand-written.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OpLowering {
    /// Generated uniformly across VM, Cranelift JIT, LLVM Native, and LLVM Wasm32.
    Simple,
    /// Requires custom backend lowering plus an explicit conformance test.
    Complex,
}

impl OpLowering {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Simple => "simple",
            Self::Complex => "complex",
        }
    }
}

/// Static side-effect summary for a MIR operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct OpEffects {
    pub may_alloc: bool,
    pub may_trap: bool,
    pub may_suspend: bool,
    pub writes_mem: bool,
    pub cap_dispatch: bool,
    pub dev_only: bool,
}

impl OpEffects {
    pub const PURE: Self = Self {
        may_alloc: false,
        may_trap: false,
        may_suspend: false,
        writes_mem: false,
        cap_dispatch: false,
        dev_only: false,
    };

    pub const fn from_bits(
        may_alloc: bool,
        may_trap: bool,
        may_suspend: bool,
        writes_mem: bool,
        cap_dispatch: bool,
        dev_only: bool,
    ) -> Self {
        Self {
            may_alloc,
            may_trap,
            may_suspend,
            writes_mem,
            cap_dispatch,
            dev_only,
        }
    }

    pub const fn is_pure(self) -> bool {
        !self.may_alloc
            && !self.may_trap
            && !self.may_suspend
            && !self.writes_mem
            && !self.cap_dispatch
            && !self.dev_only
    }
}

/// Support status for a MIR operation on a single backend.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BackendSupport {
    /// Full semantic parity on this backend.
    Supported,
    /// Supported within a documented boundary (never silently miscompiled).
    Partial(&'static str),
    /// Unavailable on this backend; rejected at check time with `code`.
    Unsupported {
        code: &'static str,
        reason: &'static str,
    },
}

impl BackendSupport {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Supported => "supported",
            Self::Partial(_) => "partial",
            Self::Unsupported { .. } => "unsupported",
        }
    }
}

/// Per-backend support matrix attached to every [`OpSpec`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BackendSupportMatrix {
    pub vm: BackendSupport,
    pub cranelift: BackendSupport,
    pub llvm_native: BackendSupport,
    pub llvm_wasm32: BackendSupport,
}

impl BackendSupportMatrix {
    pub const ALL: Self = Self {
        vm: BackendSupport::Supported,
        cranelift: BackendSupport::Supported,
        llvm_native: BackendSupport::Supported,
        llvm_wasm32: BackendSupport::Supported,
    };

    pub const fn get(self, backend: BackendKind) -> BackendSupport {
        match backend {
            BackendKind::Vm => self.vm,
            BackendKind::Cranelift => self.cranelift,
            BackendKind::LlvmNative => self.llvm_native,
            BackendKind::LlvmWasm32 => self.llvm_wasm32,
        }
    }
}

/// Type signature rule for a [`BinOp`], shared directly by the MIR verifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BinOpTypeRule {
    MatchingInt,
    IntU32,
    MatchingFloat,
    MatchingVec,
    VecScale,
    VecDot,
    VecCross,
    MatVecMul,
    MatMul,
    EqComparable,
    OrderedScalar,
    BoolBool,
}

impl BinOpTypeRule {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MatchingInt => "(Int, Int) -> Int",
            Self::IntU32 => "(Int, U32) -> Int",
            Self::MatchingFloat => "(Float, Float) -> Float",
            Self::MatchingVec => "(VecN, VecN) -> VecN",
            Self::VecScale => "(VecN, F32) -> VecN",
            Self::VecDot => "(VecN, VecN) -> F32",
            Self::VecCross => "(Vec3, Vec3) -> Vec3",
            Self::MatVecMul => "(Mat4, Vec4) -> Vec4",
            Self::MatMul => "(Mat4, Mat4) -> Mat4",
            Self::EqComparable => "(T: Eq, T) -> Bool",
            Self::OrderedScalar => "(T: Ord, T) -> Bool",
            Self::BoolBool => "(Bool, Bool) -> Bool",
        }
    }
}

/// Type signature rule for a [`UnOp`], shared directly by the MIR verifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UnOpTypeRule {
    SignedInt,
    Int,
    Float,
    Bool,
    UnsignedInt,
    VecSame,
    VecToF32,
}

impl UnOpTypeRule {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SignedInt => "SignedInt -> SignedInt",
            Self::Int => "Int -> Int",
            Self::Float => "Float -> Float",
            Self::Bool => "Bool -> Bool",
            Self::UnsignedInt => "UnsignedInt -> UnsignedInt",
            Self::VecSame => "VecN -> VecN",
            Self::VecToF32 => "VecN -> F32",
        }
    }
}

/// Canonical specification entry for one MIR operation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct OpSpec {
    pub id: &'static str,
    pub family: OpFamily,
    pub lowering: OpLowering,
    pub types: &'static str,
    pub traps: &'static [TrapCode],
    pub effects: OpEffects,
    pub meaning: &'static str,
    pub backends: BackendSupportMatrix,
    pub test_ref: &'static str,
}

// ----------------------------------------------------------------- BinOp / UnOp / CastKind

macro_rules! build_binop_table {
    ($(($variant:ident, $id:literal, $lowering:ident, $rule:ident, [$($trap:ident),*], ($ma:expr, $mt:expr, $ms:expr, $wm:expr, $cd:expr, $do:expr), $meaning:literal, $test_ref:literal)),* $(,)?) => {
        pub const BINOP_TABLE: &[OpSpec] = &[
            $(
                OpSpec {
                    id: $id,
                    family: OpFamily::BinOp,
                    lowering: OpLowering::$lowering,
                    types: BinOpTypeRule::$rule.as_str(),
                    traps: &[$(TrapCode::$trap),*],
                    effects: OpEffects::from_bits($ma, $mt, $ms, $wm, $cd, $do),
                    meaning: $meaning,
                    backends: BackendSupportMatrix::ALL,
                    test_ref: $test_ref,
                },
            )*
        ];

        /// Returns the authoritative [`BinOpTypeRule`] for `op`.
        pub const fn binop_type_rule(op: BinOp) -> BinOpTypeRule {
            match op {
                $(BinOp::$variant => BinOpTypeRule::$rule,)*
            }
        }

        /// Returns the authoritative [`OpSpec`] for `op`.
        pub const fn binop_spec(op: BinOp) -> &'static OpSpec {
            let idx = op as usize;
            &BINOP_TABLE[idx]
        }
    };
}
crate::for_each_binop!(build_binop_table);

macro_rules! build_unop_table {
    ($(($variant:ident, $id:literal, $lowering:ident, $rule:ident, [$($trap:ident),*], ($ma:expr, $mt:expr, $ms:expr, $wm:expr, $cd:expr, $do:expr), $meaning:literal, $test_ref:literal)),* $(,)?) => {
        pub const UNOP_TABLE: &[OpSpec] = &[
            $(
                OpSpec {
                    id: $id,
                    family: OpFamily::UnOp,
                    lowering: OpLowering::$lowering,
                    types: UnOpTypeRule::$rule.as_str(),
                    traps: &[$(TrapCode::$trap),*],
                    effects: OpEffects::from_bits($ma, $mt, $ms, $wm, $cd, $do),
                    meaning: $meaning,
                    backends: BackendSupportMatrix::ALL,
                    test_ref: $test_ref,
                },
            )*
        ];

        /// Returns the authoritative [`UnOpTypeRule`] for `op`.
        pub const fn unop_type_rule(op: UnOp) -> UnOpTypeRule {
            match op {
                $(UnOp::$variant => UnOpTypeRule::$rule,)*
            }
        }

        /// Returns the authoritative [`OpSpec`] for `op`.
        pub const fn unop_spec(op: UnOp) -> &'static OpSpec {
            let idx = op as usize;
            &UNOP_TABLE[idx]
        }
    };
}
crate::for_each_unop!(build_unop_table);

macro_rules! build_cast_table {
    ($(($variant:ident, $id:literal, $lowering:ident, $src:ident, $dst:ident, [$($trap:ident),*], ($ma:expr, $mt:expr, $ms:expr, $wm:expr, $cd:expr, $do:expr), $meaning:literal, $test_ref:literal)),* $(,)?) => {
        pub const CAST_TABLE: &[OpSpec] = &[
            $(
                OpSpec {
                    id: $id,
                    family: OpFamily::Cast,
                    lowering: OpLowering::$lowering,
                    types: concat!(stringify!($src), " -> ", stringify!($dst)),
                    traps: &[$(TrapCode::$trap),*],
                    effects: OpEffects::from_bits($ma, $mt, $ms, $wm, $cd, $do),
                    meaning: $meaning,
                    backends: BackendSupportMatrix::ALL,
                    test_ref: $test_ref,
                },
            )*
        ];

        /// Returns the authoritative `(src, dst)` [`Type`] pair for `kind`.
        pub const fn cast_type_rule(kind: CastKind) -> (Type, Type) {
            match kind {
                $(CastKind::$variant => (Type::$src, Type::$dst),)*
            }
        }

        /// Returns the authoritative [`OpSpec`] for `kind`.
        pub const fn cast_spec(kind: CastKind) -> &'static OpSpec {
            let idx = kind as usize;
            &CAST_TABLE[idx]
        }
    };
}
crate::for_each_cast!(build_cast_table);

// ----------------------------------------------------------------- Rvalue / Statement / Terminator / Intrinsic

#[allow(clippy::too_many_arguments)]
const fn spec(
    id: &'static str,
    family: OpFamily,
    types: &'static str,
    traps: &'static [TrapCode],
    effects: OpEffects,
    meaning: &'static str,
    backends: BackendSupportMatrix,
    test_ref: &'static str,
) -> OpSpec {
    OpSpec {
        id,
        family,
        lowering: OpLowering::Complex,
        types,
        traps,
        effects,
        meaning,
        backends,
        test_ref,
    }
}

const EFF_TRAP: OpEffects = OpEffects::from_bits(false, true, false, false, false, false);
const EFF_ALLOC: OpEffects = OpEffects::from_bits(true, true, false, true, false, false);
const EFF_WRITE: OpEffects = OpEffects::from_bits(false, true, false, true, false, false);
const EFF_WRITE_NO_TRAP: OpEffects = OpEffects::from_bits(false, false, false, true, false, false);
const EFF_SUSPEND: OpEffects = OpEffects::from_bits(false, true, true, true, false, false);
const EFF_CAP: OpEffects = OpEffects::from_bits(true, true, true, true, true, false);

const PARTIAL_LLVM_GET_MUT: BackendSupportMatrix = BackendSupportMatrix {
    vm: BackendSupport::Supported,
    cranelift: BackendSupport::Supported,
    llvm_native: BackendSupport::Partial("single-column tables only; multi-column SoA returns explicit CodegenError"),
    llvm_wasm32: BackendSupport::Partial("single-column tables only; multi-column SoA returns explicit CodegenError"),
};

const PARTIAL_LLVM_CAP: BackendSupportMatrix = BackendSupportMatrix {
    vm: BackendSupport::Supported,
    cranelift: BackendSupport::Supported,
    llvm_native: BackendSupport::Partial("unresolved capability traps MissingCapability (14); Replay rejected in release"),
    llvm_wasm32: BackendSupport::Partial("unresolved capability traps MissingCapability (14); Replay rejected in release"),
};

const PARTIAL_WASM_NET_WAIT: BackendSupportMatrix = BackendSupportMatrix {
    vm: BackendSupport::Supported,
    cranelift: BackendSupport::Supported,
    llvm_native: BackendSupport::Supported,
    llvm_wasm32: BackendSupport::Partial("emits unreachable on freestanding wasm32; Net capability calls trap MissingCapability (14) before reaching NetWait"),
};

macro_rules! complex_ops {
    ($table:ident, $fn_name:ident, $ty:ty, $family:ident, [ $( ($idx:expr, $pat:pat, $id:literal, $types:literal, $traps:expr, $eff:expr, $meaning:literal, $backends:expr, $test:literal) ),* $(,)? ]) => {
        pub const $table: &[OpSpec] = &[
            $(spec($id, OpFamily::$family, $types, $traps, $eff, $meaning, $backends, $test),)*
        ];

        pub fn $fn_name(op: &$ty) -> &'static OpSpec {
            match op {
                $($pat => &$table[$idx],)*
            }
        }
    };
}

complex_ops!(
    RVALUE_TABLE,
    rvalue_spec,
    Rvalue,
    Rvalue,
    [
        (0, Rvalue::Use(_), "rvalue.use", "Operand<T> -> T", &[], OpEffects::PURE, "Copy or move an operand value.", BackendSupportMatrix::ALL, "conformance::feature.types_scalars_math"),
        (1, Rvalue::Borrow { .. }, "rvalue.borrow", "Place<T> -> &T | &mut T", &[TrapCode::OutOfBounds], EFF_TRAP, "Take a scoped shared or mutable reference to a place.", BackendSupportMatrix::ALL, "conformance::feature.ownership_move_copy"),
        (2, Rvalue::BinaryOp { .. }, "rvalue.binary_op", "(BinOp, L, R) -> Out", &[TrapCode::IntegerOverflow, TrapCode::DivideByZero], EFF_TRAP, "Dispatch binary op per BINOP_TABLE.", BackendSupportMatrix::ALL, "v01_op_table_parity::binop_checked_arith"),
        (3, Rvalue::UnaryOp { .. }, "rvalue.unary_op", "(UnOp, T) -> Out", &[TrapCode::IntegerOverflow], EFF_TRAP, "Dispatch unary op per UNOP_TABLE.", BackendSupportMatrix::ALL, "v01_op_table_parity::unop_scalar_ops"),
        (4, Rvalue::Cast { .. }, "rvalue.cast", "(CastKind, Src) -> Dst", &[TrapCode::IntegerOverflow], EFF_TRAP, "Dispatch cast per CAST_TABLE.", BackendSupportMatrix::ALL, "v01_op_table_parity::cast_all_ops"),
        (5, Rvalue::Aggregate { .. }, "rvalue.aggregate", "(AggregateKind, Vec<Operand>) -> Agg", &[], OpEffects::PURE, "Construct struct, enum, tuple, array, vec, or mat.", BackendSupportMatrix::ALL, "conformance::feature.types_compound"),
        (6, Rvalue::EnumTag(_), "rvalue.enum_tag", "Place<Enum> -> U32", &[TrapCode::InvalidEnumTag], EFF_TRAP, "Read validated enum discriminant tag.", BackendSupportMatrix::ALL, "conformance::feature.types_compound"),
        (7, Rvalue::StaticBytes(_), "rvalue.static_bytes", "Vec<u8> -> &[U32]", &[], OpEffects::PURE, "Return immutable slice over static UTF-8 or embedded bytes.", BackendSupportMatrix::ALL, "conformance::feature.types_scalars_math"),
        (8, Rvalue::Subslice { .. }, "rvalue.subslice", "(Array|Slice, u64, u64) -> Slice", &[TrapCode::OutOfBounds], EFF_TRAP, "Create checked half-open slice view [start..end).", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (9, Rvalue::SliceOffset { .. }, "rvalue.slice_offset", "(Slice|Array, Slice|Array) -> U64", &[TrapCode::OutOfBounds], EFF_TRAP, "Provenance-checked element offset of subslice inside base.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (10, Rvalue::Len(_), "rvalue.len", "Array|Slice|Table|Columns|ColumnsView -> U32", &[TrapCode::OutOfBounds, TrapCode::IntegerOverflow], EFF_TRAP, "Return element count of sized container or view.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (11, Rvalue::ReadGlobal(_), "rvalue.read_global", "GlobalId -> T", &[], OpEffects::PURE, "Read module global slot.", BackendSupportMatrix::ALL, "conformance::feature.types_scalars_math"),
        (12, Rvalue::TableNew { .. }, "rvalue.table_new", "(TableId, U32) -> Table<E>", &[TrapCode::OutOfMemory, TrapCode::IntegerOverflow], EFF_ALLOC, "Allocate a new SoA table or contiguous Vec buffer.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (13, Rvalue::TableLen { .. }, "rvalue.table_len", "Table<E> -> U32", &[], OpEffects::PURE, "Return live row count of a table or Vec.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (14, Rvalue::BufferView { .. }, "rvalue.buffer_view", "Table<E> -> Slice<E>", &[TrapCode::WrongTable], EFF_TRAP, "Scoped zero-copy slice over a contiguous buffer.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (15, Rvalue::FreezeBuffer { .. }, "rvalue.freeze_buffer", "Table<E> -> &[E]", &[TrapCode::WrongTable], EFF_TRAP, "Immutable backing slice for Owned<V>.", BackendSupportMatrix::ALL, "conformance::feature.ownership_move_copy"),
        (16, Rvalue::TableContains { .. }, "rvalue.table_contains", "(Table<E>, Handle<T>) -> Bool", &[TrapCode::WrongTable], EFF_TRAP, "Test whether generational handle is live in table.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (17, Rvalue::TableInsert { .. }, "rvalue.table_insert", "(mut Table<E>, E) -> Handle<T>", &[TrapCode::OutOfMemory, TrapCode::GenerationExhausted, TrapCode::WrongTable], EFF_ALLOC, "Insert row into table, growing if needed.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (18, Rvalue::TableTryInsert { .. }, "rvalue.table_try_insert", "(mut Table<E>, E, EnumId) -> Result<Handle<T>, CapacityError>", &[TrapCode::WrongTable], EFF_WRITE, "Fixed-capacity @no_alloc-safe table insert.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (19, Rvalue::TableGet { .. }, "rvalue.table_get", "(Table<E>, Handle<T>) -> E", &[TrapCode::StaleHandle, TrapCode::WrongTable], EFF_TRAP, "Read row by generational handle.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (20, Rvalue::TableGetMut { .. }, "rvalue.table_get_mut", "(mut Table<E>, Handle<T>) -> &mut E", &[TrapCode::StaleHandle, TrapCode::WrongTable], EFF_TRAP, "Borrow row mutably (single-column on LLVM).", PARTIAL_LLVM_GET_MUT, "conformance::feature.types_collections"),
        (21, Rvalue::TableGetAt { .. }, "rvalue.table_get_at", "(Table<E>, U32) -> E", &[TrapCode::OutOfBounds, TrapCode::WrongTable], EFF_TRAP, "Read row by dense index.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (22, Rvalue::TableHandleAt { .. }, "rvalue.table_handle_at", "(Table<E>, U32) -> Handle<T>", &[TrapCode::OutOfBounds, TrapCode::WrongTable], EFF_TRAP, "Read generational handle at dense index.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (23, Rvalue::ColumnsNew { .. }, "rvalue.columns_new", "(ElemTypeId, U32) -> Columns<E>", &[TrapCode::OutOfMemory, TrapCode::IntegerOverflow], EFF_ALLOC, "Allocate handle-free SoA columns store.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (24, Rvalue::ColumnsLen { .. }, "rvalue.columns_len", "Columns<E> -> U32", &[], OpEffects::PURE, "Return live row count of columns store.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (25, Rvalue::ColumnsCap { .. }, "rvalue.columns_cap", "Columns<E> -> U32", &[], OpEffects::PURE, "Return allocated capacity of columns store.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (26, Rvalue::ColumnsTryPush { .. }, "rvalue.columns_try_push", "(mut Columns<E>, E, EnumId) -> Result<(), CapacityError>", &[], EFF_WRITE, "Fixed-capacity @no_alloc-safe columns append.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (27, Rvalue::ColumnsGetAt { .. }, "rvalue.columns_get_at", "(Columns<E>, U32) -> E", &[TrapCode::OutOfBounds], EFF_TRAP, "Read row by index from columns store.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (28, Rvalue::ColumnsProject { .. }, "rvalue.columns_project", "(Columns<E>, Vec<u32>, bool) -> ColumnsView", &[], OpEffects::PURE, "Create zero-copy projected view over subset of columns.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (29, Rvalue::ColumnsViewLen { .. }, "rvalue.columns_view_len", "ColumnsView -> U32", &[], OpEffects::PURE, "Return row count of projected columns view.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (30, Rvalue::ColumnsViewField { .. }, "rvalue.columns_view_field", "(ColumnsView, u32) -> Slice<Col>", &[], OpEffects::PURE, "Yield borrowed slice for projected column.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (31, Rvalue::TableIntoColumns { .. }, "rvalue.table_into_columns", "Table<E> -> Columns<E>", &[TrapCode::WrongTable], EFF_WRITE, "Move table dense columns into handle-free columns store.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (32, Rvalue::ColumnsIntoTable { .. }, "rvalue.columns_into_table", "(Columns<E>, TableId) -> Table<E>", &[TrapCode::OutOfMemory, TrapCode::GenerationExhausted], EFF_ALLOC, "Move columns store into generational table.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (33, Rvalue::Alloc { .. }, "rvalue.alloc", "(Type, U32) -> &mut T", &[TrapCode::OutOfMemory, TrapCode::IntegerOverflow], EFF_ALLOC, "Explicit heap allocation returning owned mutable ref.", BackendSupportMatrix::ALL, "conformance::feature.ownership_move_copy"),
        (34, Rvalue::HandleParts(_), "rvalue.handle_parts", "Handle<T> -> (U32, U32, U32)", &[], OpEffects::PURE, "Extract (table_id, slot, generation) from a generational handle.", BackendSupportMatrix::ALL, "l03_recursive_structures"),
        (35, Rvalue::BufferCapacity { .. }, "rvalue.buffer_capacity", "Buffer<E> -> U32", &[], OpEffects::PURE, "Read the allocated capacity of a dense vector or string in elements.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (36, Rvalue::TableMetric { .. }, "rvalue.table_metric", "Table<E> -> U32", &[], OpEffects::PURE, "Read capacity, reusable or retired slots, or growth count.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
    ]
);

complex_ops!(
    STATEMENT_TABLE,
    statement_spec,
    Statement,
    Statement,
    [
        (0, Statement::Assign { .. }, "stmt.assign", "(mut Place<T>, Rvalue<T>)", &[TrapCode::OutOfBounds, TrapCode::InvalidEnumTag], EFF_WRITE, "Evaluate rvalue first, then store to place.", BackendSupportMatrix::ALL, "conformance::feature.types_scalars_math"),
        (1, Statement::WriteGlobal { .. }, "stmt.write_global", "(GlobalId, T)", &[], EFF_WRITE_NO_TRAP, "Write mutable module global.", BackendSupportMatrix::ALL, "conformance::feature.types_scalars_math"),
        (2, Statement::TableReserve { .. }, "stmt.table_reserve", "(mut Table<E>, U32)", &[TrapCode::OutOfMemory, TrapCode::IntegerOverflow], EFF_ALLOC, "Reserve additional capacity on table or Vec.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (3, Statement::TableSet { .. }, "stmt.table_set", "(mut Table<E>, Handle<T>, E)", &[TrapCode::StaleHandle, TrapCode::WrongTable], EFF_WRITE, "Overwrite row addressed by generational handle.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (4, Statement::TableSetAt { .. }, "stmt.table_set_at", "(mut Table<E>, U32, E)", &[TrapCode::OutOfBounds, TrapCode::WrongTable], EFF_WRITE, "Overwrite row addressed by dense index.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (5, Statement::TableRemove { .. }, "stmt.table_remove", "(mut Table<E>, Handle<T>, Option<mut Bool>)", &[TrapCode::WrongTable], EFF_WRITE, "Remove row preserving dense order; writes removed flag.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (6, Statement::TableSwapRemove { .. }, "stmt.table_swap_remove", "(mut Table<E>, Handle<T>, Option<mut Bool>)", &[TrapCode::WrongTable], EFF_WRITE, "O(1) swap-remove row; writes removed flag.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (7, Statement::TableRetainMut { .. }, "stmt.table_retain_mut", "(mut Table<E>, FuncId, Vec<Operand>)", &[TrapCode::WrongTable], EFF_WRITE, "Filter table rows in place preserving survivor order.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (8, Statement::TablePairMut { .. }, "stmt.table_pair_mut", "(mut Table<E>, Handle<T>, Handle<T>, FuncId, Vec<Operand>)", &[TrapCode::StaleHandle, TrapCode::WrongTable, TrapCode::AliasedPairMut], EFF_WRITE, "Borrow two distinct table rows mutably.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (9, Statement::TableForEachPairMut { .. }, "stmt.table_for_each_pair_mut", "(mut Table<E>, FuncId, Vec<Operand>)", &[TrapCode::WrongTable], EFF_WRITE, "Visit every unordered distinct row pair mutably.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (10, Statement::ColumnsReserve { .. }, "stmt.columns_reserve", "(mut Columns<E>, U32)", &[TrapCode::OutOfMemory, TrapCode::IntegerOverflow], EFF_ALLOC, "Reserve additional capacity on columns store.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (11, Statement::ColumnsClear { .. }, "stmt.columns_clear", "mut Columns<E>", &[], EFF_WRITE_NO_TRAP, "Drop and remove all rows from columns store.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (12, Statement::ColumnsPush { .. }, "stmt.columns_push", "(mut Columns<E>, E)", &[TrapCode::OutOfMemory], EFF_ALLOC, "Append row to columns store, growing if needed.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (13, Statement::ColumnsSetAt { .. }, "stmt.columns_set_at", "(mut Columns<E>, U32, E)", &[TrapCode::OutOfBounds], EFF_WRITE, "Overwrite row at index in columns store.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (14, Statement::ColumnsPop { .. }, "stmt.columns_pop", "(mut Columns<E>, Option<mut E>)", &[TrapCode::OutOfBounds], EFF_WRITE, "Pop last row from columns store.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (15, Statement::ColumnsRemove { .. }, "stmt.columns_remove", "(mut Columns<E>, U32, Option<mut E>)", &[TrapCode::OutOfBounds], EFF_WRITE, "Order-preserving remove from columns store.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (16, Statement::ColumnsSwapRemove { .. }, "stmt.columns_swap_remove", "(mut Columns<E>, U32, Option<mut E>)", &[TrapCode::OutOfBounds], EFF_WRITE, "O(1) swap-remove from columns store.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (17, Statement::ColumnsRetainMut { .. }, "stmt.columns_retain_mut", "(mut Columns<E>, FuncId, Vec<Operand>)", &[], EFF_WRITE, "Filter columns rows in place preserving survivor order.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (18, Statement::ColumnsWithAt { .. }, "stmt.columns_with_at", "((Columns<E>, U32) | (Table<E>, Handle<E>), bool, FuncId, Vec<Operand>, Option<mut R>)", &[TrapCode::OutOfBounds, TrapCode::StaleHandle], EFF_WRITE, "Scoped borrow callback over one SoA row.", BackendSupportMatrix::ALL, "conformance::feature.types_collections"),
        (19, Statement::Swap { .. }, "stmt.swap", "(mut Place<T>, mut Place<T>)", &[TrapCode::OutOfBounds], EFF_WRITE, "Swap contents of two matching mutable places.", BackendSupportMatrix::ALL, "conformance::feature.ownership_move_copy"),
        (20, Statement::CapabilityCall { .. }, "stmt.capability_call", "(cap, method, args, dst)", &[TrapCode::MissingCapability, TrapCode::Panic], EFF_CAP, "Dispatch explicit capability operation.", PARTIAL_LLVM_CAP, "conformance::feature.caps_uses_with"),
        (21, Statement::Print { .. }, "stmt.print", "(PrintFormat, Option<Operand>, bool)", &[], EFF_WRITE_NO_TRAP, "Format scalar or text to stdout/host print sink.", BackendSupportMatrix::ALL, "conformance::library.builtin.builtin.println.free"),
        (22, Statement::Drop { .. }, "stmt.drop", "Place<T>", &[], EFF_WRITE_NO_TRAP, "Run deterministic RAII destruction and zero moved storage.", BackendSupportMatrix::ALL, "conformance::feature.ownership_move_copy"),
        (23, Statement::StorageLive { .. }, "stmt.storage_live", "LocalId", &[], OpEffects::PURE, "Begin local slot lifetime.", BackendSupportMatrix::ALL, "conformance::feature.ownership_move_copy"),
        (24, Statement::StorageDead { .. }, "stmt.storage_dead", "LocalId", &[], OpEffects::PURE, "End local slot lifetime.", BackendSupportMatrix::ALL, "conformance::feature.ownership_move_copy"),
        (25, Statement::Assert { .. }, "stmt.assert", "(Bool, TrapCode)", &[TrapCode::AssertFailed, TrapCode::Panic], EFF_TRAP, "Trap with given TrapCode when condition is false.", BackendSupportMatrix::ALL, "conformance::feature.types_scalars_math"),
        (26, Statement::Nop { .. }, "stmt.nop", "()", &[], OpEffects::PURE, "No-operation placeholder.", BackendSupportMatrix::ALL, "conformance::feature.types_scalars_math"),
        (27, Statement::TableTake { .. }, "stmt.table_take", "(mut Table<E>, Handle<T>, bool, mut E)", &[TrapCode::StaleHandle, TrapCode::WrongTable], EFF_WRITE, "Move live row at handle into dst and remove slot without running element drop.", BackendSupportMatrix::ALL, "l03_recursive_structures"),
    ]
);

complex_ops!(
    TERMINATOR_TABLE,
    terminator_spec,
    Terminator,
    Terminator,
    [
        (0, Terminator::Goto(_), "term.goto", "BlockId", &[], OpEffects::PURE, "Unconditional branch to block.", BackendSupportMatrix::ALL, "conformance::feature.types_scalars_math"),
        (1, Terminator::Branch { .. }, "term.branch", "(Bool, BlockId, BlockId)", &[], OpEffects::PURE, "Conditional branch on bool.", BackendSupportMatrix::ALL, "conformance::feature.types_scalars_math"),
        (2, Terminator::SwitchInt { .. }, "term.switch_int", "(Int|Bool, Vec<(u64, BlockId)>, BlockId)", &[], OpEffects::PURE, "Multi-way integer/bool dispatch.", BackendSupportMatrix::ALL, "conformance::feature.types_compound"),
        (3, Terminator::Call { .. }, "term.call", "(Func, args) -> Option<Place>", &[TrapCode::Panic], EFF_CAP, "Direct or indirect function call.", BackendSupportMatrix::ALL, "conformance::feature.types_scalars_math"),
        (4, Terminator::Return { .. }, "term.return", "T", &[], OpEffects::PURE, "Return value from current function.", BackendSupportMatrix::ALL, "conformance::feature.types_scalars_math"),
        (5, Terminator::Trap { .. }, "term.trap", "TrapCode", &[TrapCode::Panic], EFF_TRAP, "Terminate execution with standardized trap code.", BackendSupportMatrix::ALL, "conformance::feature.types_scalars_math"),
        (6, Terminator::Unreachable { .. }, "term.unreachable", "!", &[TrapCode::Unreachable], EFF_TRAP, "Statically unreachable control-flow point.", BackendSupportMatrix::ALL, "conformance::feature.types_scalars_math"),
    ]
);

complex_ops!(
    INTRINSIC_TABLE,
    intrinsic_spec,
    MirIntrinsic,
    Intrinsic,
    [
        (0, MirIntrinsic::SharedNew { .. }, "intrinsic.shared_new", "(T) -> Shared<T>", &[TrapCode::OutOfMemory], EFF_ALLOC, "Allocate atomic refcounted Shared<T>.", BackendSupportMatrix::ALL, "t10_shared_dyn_closures_llvm"),
        (1, MirIntrinsic::SharedClone { .. }, "intrinsic.shared_clone", "(Shared<T>) -> Shared<T>", &[TrapCode::StaleHandle], EFF_WRITE, "Atomic refcount increment on Shared<T>.", BackendSupportMatrix::ALL, "t10_shared_dyn_closures_llvm"),
        (2, MirIntrinsic::SharedGet { .. }, "intrinsic.shared_get", "(Shared<T>) -> T", &[TrapCode::StaleHandle], EFF_TRAP, "Read immutable payload of Shared<T>.", BackendSupportMatrix::ALL, "t10_shared_dyn_closures_llvm"),
        (3, MirIntrinsic::SharedRefCount { .. }, "intrinsic.shared_refcount", "(Shared<T>) -> U64", &[TrapCode::StaleHandle], EFF_TRAP, "Acquire load of Shared<T> strong count.", BackendSupportMatrix::ALL, "t10_shared_dyn_closures_llvm"),
        (4, MirIntrinsic::SharedDrop { .. }, "intrinsic.shared_drop", "(Shared<T>) -> ()", &[TrapCode::StaleHandle], EFF_WRITE, "Atomic refcount decrement; frees at 0.", BackendSupportMatrix::ALL, "t10_shared_dyn_closures_llvm"),
        (5, MirIntrinsic::FatPtrMake { .. }, "intrinsic.fat_ptr_make", "(data, vtable) -> FatPtr", &[TrapCode::OutOfMemory], EFF_ALLOC, "Construct trait-object or closure fat pointer.", BackendSupportMatrix::ALL, "t10_shared_dyn_closures_llvm"),
        (6, MirIntrinsic::FatPtrCall { .. }, "intrinsic.fat_ptr_call", "(FatPtr, args...) -> R", &[TrapCode::StaleHandle, TrapCode::Panic], EFF_CAP, "Dispatch vtable method on fat pointer.", BackendSupportMatrix::ALL, "t10_shared_dyn_closures_llvm"),
        (7, MirIntrinsic::FatPtrDrop { .. }, "intrinsic.fat_ptr_drop", "(FatPtr) -> ()", &[TrapCode::StaleHandle], EFF_WRITE, "Drop owned fat pointer payload.", BackendSupportMatrix::ALL, "t10_shared_dyn_closures_llvm"),
        (8, MirIntrinsic::AtomicU64New, "intrinsic.atomic_u64_new", "(U64) -> U64", &[TrapCode::OutOfMemory], EFF_ALLOC, "Allocate AtomicU64 cell.", BackendSupportMatrix::ALL, "t12b_concurrency_llvm"),
        (9, MirIntrinsic::AtomicU64Load, "intrinsic.atomic_u64_load", "(U64) -> U64", &[TrapCode::StaleHandle], EFF_TRAP, "SeqCst load from AtomicU64.", BackendSupportMatrix::ALL, "t12b_concurrency_llvm"),
        (10, MirIntrinsic::AtomicU64Store, "intrinsic.atomic_u64_store", "(U64, U64) -> ()", &[TrapCode::StaleHandle], EFF_WRITE, "SeqCst store to AtomicU64.", BackendSupportMatrix::ALL, "t12b_concurrency_llvm"),
        (11, MirIntrinsic::AtomicU64FetchAdd, "intrinsic.atomic_u64_fetch_add", "(U64, U64) -> U64", &[TrapCode::StaleHandle], EFF_WRITE, "SeqCst fetch_add on AtomicU64.", BackendSupportMatrix::ALL, "t12b_concurrency_llvm"),
        (12, MirIntrinsic::AtomicU64CompareExchange, "intrinsic.atomic_u64_cas", "(U64, U64, U64) -> U64", &[TrapCode::StaleHandle], EFF_WRITE, "SeqCst compare_exchange on AtomicU64.", BackendSupportMatrix::ALL, "t12b_concurrency_llvm"),
        (13, MirIntrinsic::AtomicU64Drop, "intrinsic.atomic_u64_drop", "(U64) -> ()", &[TrapCode::StaleHandle], EFF_WRITE, "Free AtomicU64 cell.", BackendSupportMatrix::ALL, "t12b_concurrency_llvm"),
        (14, MirIntrinsic::AtomicBoolNew, "intrinsic.atomic_bool_new", "(Bool) -> U64", &[TrapCode::OutOfMemory], EFF_ALLOC, "Allocate AtomicBool cell.", BackendSupportMatrix::ALL, "t12b_concurrency_llvm"),
        (15, MirIntrinsic::AtomicBoolLoad, "intrinsic.atomic_bool_load", "(U64) -> Bool", &[TrapCode::StaleHandle], EFF_TRAP, "SeqCst load from AtomicBool.", BackendSupportMatrix::ALL, "t12b_concurrency_llvm"),
        (16, MirIntrinsic::AtomicBoolStore, "intrinsic.atomic_bool_store", "(U64, Bool) -> ()", &[TrapCode::StaleHandle], EFF_WRITE, "SeqCst store to AtomicBool.", BackendSupportMatrix::ALL, "t12b_concurrency_llvm"),
        (17, MirIntrinsic::AtomicBoolSwap, "intrinsic.atomic_bool_swap", "(U64, Bool) -> Bool", &[TrapCode::StaleHandle], EFF_WRITE, "SeqCst swap on AtomicBool.", BackendSupportMatrix::ALL, "t12b_concurrency_llvm"),
        (18, MirIntrinsic::AtomicBoolDrop, "intrinsic.atomic_bool_drop", "(U64) -> ()", &[TrapCode::StaleHandle], EFF_WRITE, "Free AtomicBool cell.", BackendSupportMatrix::ALL, "t12b_concurrency_llvm"),
        (19, MirIntrinsic::ChanNew { .. }, "intrinsic.chan_new", "(U64) -> U64", &[TrapCode::OutOfMemory], EFF_ALLOC, "Allocate bounded MPMC channel.", BackendSupportMatrix::ALL, "conformance::library.op.401"),
        (20, MirIntrinsic::ChanNewRendezvous { .. }, "intrinsic.chan_new_rendezvous", "() -> U64", &[TrapCode::OutOfMemory], EFF_ALLOC, "Allocate zero-capacity rendezvous channel.", BackendSupportMatrix::ALL, "conformance::library.op.402"),
        (21, MirIntrinsic::ChanSend { .. }, "intrinsic.chan_send", "(U64, T) -> Bool", &[TrapCode::StaleHandle], EFF_WRITE, "Non-blocking bounded channel send.", BackendSupportMatrix::ALL, "conformance::library.op.403"),
        (22, MirIntrinsic::ChanTrySendOwned { .. }, "intrinsic.chan_try_send_owned", "(U64, T, &mut T) -> I32", &[TrapCode::StaleHandle], EFF_WRITE, "Non-blocking owned send returning rejected item on full/closed.", BackendSupportMatrix::ALL, "conformance::library.op.404"),
        (23, MirIntrinsic::ChanRecv { .. }, "intrinsic.chan_recv", "(U64, &mut T) -> Bool", &[TrapCode::StaleHandle], EFF_WRITE, "Non-blocking channel receive.", BackendSupportMatrix::ALL, "conformance::library.op.405"),
        (24, MirIntrinsic::ChanTryRecv { .. }, "intrinsic.chan_try_recv", "(U64, &mut T) -> I32", &[TrapCode::StaleHandle], EFF_WRITE, "Non-blocking channel try_recv (1/0/-1).", BackendSupportMatrix::ALL, "conformance::library.op.406"),
        (25, MirIntrinsic::ChanRecvState { .. }, "intrinsic.chan_recv_state", "(U64, &mut T) -> I32", &[TrapCode::StaleHandle], EFF_WRITE, "Atomic channel receive state (1/0/-1).", BackendSupportMatrix::ALL, "conformance::library.op.407"),
        (26, MirIntrinsic::ChanRecvWait { .. }, "intrinsic.chan_recv_wait", "(U64, U64, &mut T) -> I32", &[TrapCode::StaleHandle, TrapCode::Panic], EFF_SUSPEND, "Deadline-bounded parked channel receive.", BackendSupportMatrix::ALL, "conformance::library.op.408"),
        (27, MirIntrinsic::ChanSendWait { .. }, "intrinsic.chan_send_wait", "(U64, T, U64, &mut T) -> I32", &[TrapCode::StaleHandle, TrapCode::Panic], EFF_SUSPEND, "Deadline-bounded parked channel send.", BackendSupportMatrix::ALL, "conformance::library.op.409"),
        (28, MirIntrinsic::NetWait { .. }, "intrinsic.net_wait", "(U64, &Vec<U64>, U64, U64, &mut U64, &mut Vec<usize>, &mut T) -> U32", &[TrapCode::MissingCapability, TrapCode::StaleHandle, TrapCode::Panic], EFF_SUSPEND, "Multiplexed reactor wait across listener, streams, channel, and deadline.", PARTIAL_WASM_NET_WAIT, "conformance::library.builtin.Net.wait.cap"),
        (29, MirIntrinsic::ChanClose, "intrinsic.chan_close", "(U64) -> ()", &[TrapCode::StaleHandle], EFF_WRITE, "Close channel and wake waiters.", BackendSupportMatrix::ALL, "conformance::library.op.410"),
        (30, MirIntrinsic::ChanDrop, "intrinsic.chan_drop", "(U64) -> ()", &[TrapCode::StaleHandle], EFF_WRITE, "Free channel storage.", BackendSupportMatrix::ALL, "conformance::library.op.401"),
        (31, MirIntrinsic::LockNew { .. }, "intrinsic.lock_new", "(T) -> U64", &[TrapCode::OutOfMemory], EFF_ALLOC, "Allocate fair FIFO ticket lock protecting T.", BackendSupportMatrix::ALL, "t12b_concurrency_llvm"),
        (32, MirIntrinsic::LockAcquire, "intrinsic.lock_acquire", "(U64) -> ()", &[TrapCode::StaleHandle, TrapCode::Panic], EFF_SUSPEND, "Acquire fair FIFO ticket lock.", BackendSupportMatrix::ALL, "t12b_concurrency_llvm"),
        (33, MirIntrinsic::LockRelease, "intrinsic.lock_release", "(U64) -> ()", &[TrapCode::StaleHandle], EFF_WRITE, "Release fair FIFO ticket lock.", BackendSupportMatrix::ALL, "t12b_concurrency_llvm"),
        (34, MirIntrinsic::LockWith { .. }, "intrinsic.lock_with", "(U64, FuncId, U64) -> R", &[TrapCode::StaleHandle, TrapCode::Panic], EFF_SUSPEND, "Run scoped callback while holding fair FIFO ticket lock.", BackendSupportMatrix::ALL, "helium3_z01_lang_v3"),
        (35, MirIntrinsic::LockDrop { .. }, "intrinsic.lock_drop", "(U64) -> ()", &[TrapCode::StaleHandle], EFF_WRITE, "Decrement refcount on fair FIFO ticket lock; drop T and free at 0.", BackendSupportMatrix::ALL, "helium3_z01_lang_v3"),
        (36, MirIntrinsic::TaskScopeRun { .. }, "intrinsic.task_scope_run", "(U64) -> I32", &[TrapCode::Panic], EFF_SUSPEND, "Execute structured child tasks concurrently with LIFO on_cancel.", BackendSupportMatrix::ALL, "t12b_concurrency_llvm"),
        (37, MirIntrinsic::TaskScopeNew, "intrinsic.task_scope_new", "() -> U64", &[TrapCode::OutOfMemory], EFF_ALLOC, "Create dynamic structured task scope.", BackendSupportMatrix::ALL, "t12b_concurrency_llvm"),
        (38, MirIntrinsic::TaskScopeSetLimit, "intrinsic.task_scope_set_limit", "(U64, U64, Bool) -> ()", &[TrapCode::StaleHandle], EFF_WRITE, "Configure live or running bound on task scope.", BackendSupportMatrix::ALL, "t12b_concurrency_llvm"),
        (39, MirIntrinsic::TaskSpawn { .. }, "intrinsic.task_spawn", "(U64, U64) -> U64", &[TrapCode::OutOfMemory, TrapCode::StaleHandle], EFF_ALLOC, "Spawn child task into dynamic task scope.", BackendSupportMatrix::ALL, "t12b_concurrency_llvm"),
        (40, MirIntrinsic::TaskScopeJoin, "intrinsic.task_scope_join", "(U64) -> I32", &[TrapCode::Panic], EFF_SUSPEND, "Join all tasks in dynamic scope with LIFO on_cancel on trap.", BackendSupportMatrix::ALL, "t12b_concurrency_llvm"),
        (41, MirIntrinsic::ParForReduce { .. }, "intrinsic.par_for_reduce", "(threads, len, leaf, identity, ctx) -> T", &[TrapCode::Panic], EFF_SUSPEND, "Deterministic binary chunk-tree parallel reduction.", BackendSupportMatrix::ALL, "t12b_concurrency_llvm"),
        (42, MirIntrinsic::FAsinF32, "intrinsic.fasin_f32", "(F32) -> F32", &[], OpEffects::PURE, "Correctly-rounded asin(f32) with canonical qNaN.", BackendSupportMatrix::ALL, "t18_asin_acos_parity"),
        (43, MirIntrinsic::FAcosF32, "intrinsic.facos_f32", "(F32) -> F32", &[], OpEffects::PURE, "Correctly-rounded acos(f32) with canonical qNaN.", BackendSupportMatrix::ALL, "t18_asin_acos_parity"),
        (44, MirIntrinsic::FAsinF64, "intrinsic.fasin_f64", "(F64) -> F64", &[], OpEffects::PURE, "Correctly-rounded asin(f64) with canonical qNaN.", BackendSupportMatrix::ALL, "t18_asin_acos_parity"),
        (45, MirIntrinsic::FAcosF64, "intrinsic.facos_f64", "(F64) -> F64", &[], OpEffects::PURE, "Correctly-rounded acos(f64) with canonical qNaN.", BackendSupportMatrix::ALL, "t18_asin_acos_parity"),
        (46, MirIntrinsic::ExternCall { .. }, "intrinsic.extern_call", "(ExternFnId, args...) -> R", &[TrapCode::MissingCapability, TrapCode::Panic], EFF_CAP, "Scoped single-call extern \"c\" invocation.", BackendSupportMatrix::ALL, "t13b_llvm_extern_c"),
        (47, MirIntrinsic::WeakDowngrade { .. }, "intrinsic.weak_downgrade", "(Shared<T>) -> Weak<T>", &[TrapCode::StaleHandle], EFF_WRITE, "Increment weak refcount of a live Shared<T> and return Weak<T>.", BackendSupportMatrix::ALL, "l03_recursive_structures"),
        (48, MirIntrinsic::WeakClone { .. }, "intrinsic.weak_clone", "(Weak<T>) -> Weak<T>", &[TrapCode::StaleHandle], EFF_WRITE, "Increment weak refcount of a live Weak<T>.", BackendSupportMatrix::ALL, "l03_recursive_structures"),
        (49, MirIntrinsic::WeakUpgrade { .. }, "intrinsic.weak_upgrade", "(Weak<T>) -> U64", &[TrapCode::StaleHandle], EFF_WRITE, "Attempt to upgrade Weak<T> to Shared<T>; returns 0 if expired.", BackendSupportMatrix::ALL, "l03_recursive_structures"),
        (50, MirIntrinsic::WeakStrongCount { .. }, "intrinsic.weak_strong_count", "(Weak<T>) -> U64", &[TrapCode::StaleHandle], EFF_TRAP, "Acquire load of live strong refcount.", BackendSupportMatrix::ALL, "l03_recursive_structures"),
        (51, MirIntrinsic::WeakWeakCount { .. }, "intrinsic.weak_weak_count", "(Weak<T>) -> U64", &[TrapCode::StaleHandle], EFF_TRAP, "Acquire load of live weak refcount excluding implicit strong ref.", BackendSupportMatrix::ALL, "l03_recursive_structures"),
        (52, MirIntrinsic::WeakDrop { .. }, "intrinsic.weak_drop", "(Weak<T>) -> ()", &[TrapCode::StaleHandle], EFF_WRITE, "Decrement weak refcount; frees control block at 0.", BackendSupportMatrix::ALL, "l03_recursive_structures"),
        (53, MirIntrinsic::ChanStat, "intrinsic.chan_stat", "(U64, U64) -> U64", &[TrapCode::StaleHandle, TrapCode::Panic], EFF_TRAP, "Read channel snapshot field (len/cap/closed/send_waiters/recv_waiters).", BackendSupportMatrix::ALL, "s07_chan_inspect"),
        (54, MirIntrinsic::TaskScopeSetDeadline, "intrinsic.task_scope_set_deadline", "(U64, U64) -> ()", &[TrapCode::StaleHandle, TrapCode::Panic], EFF_WRITE, "Attach absolute monotonic deadline (ns) to dynamic task scope.", BackendSupportMatrix::ALL, "s07_deadline_race"),
        (55, MirIntrinsic::TaskScopeCancel, "intrinsic.task_scope_cancel", "(U64) -> ()", &[TrapCode::StaleHandle], EFF_WRITE, "Cancel all child tasks in a dynamic task scope.", BackendSupportMatrix::ALL, "s07_deadline_race"),
        (56, MirIntrinsic::ChanSelectWait, "intrinsic.chan_select_wait", "(&U64, U64, U64) -> I32", &[TrapCode::StaleHandle, TrapCode::Panic], EFF_SUSPEND, "Wait across channels for readiness, close, deadline, or cancellation.", BackendSupportMatrix::ALL, "s07_select"),
        (57, MirIntrinsic::SecretMarkBuf, "intrinsic.secret_mark_buf", "(&mut Table) -> ()", &[], EFF_WRITE_NO_TRAP, "Mark a heap buffer as carrying secret bytes for volatile zeroing on free/realloc/remove.", BackendSupportMatrix::ALL, "d05_secret_closure"),
        (58, MirIntrinsic::TaskScopeStat, "intrinsic.task_scope_stat", "(U64, U64) -> U64", &[TrapCode::StaleHandle, TrapCode::Panic], EFF_TRAP, "Read task scope snapshot field (active/parked/completed/cancelled/is_cancelled/is_timed_out/limit/deadline_ns).", BackendSupportMatrix::ALL, "s07_task_scope_inspect"),
        (59, MirIntrinsic::HeapAllocs, "intrinsic.heap_allocs", "() -> U64", &[], EFF_WRITE_NO_TRAP, "Observe runtime heap allocation count in program order.", BackendSupportMatrix::ALL, "heap_allocs"),
        (60, MirIntrinsic::HeapBytes, "intrinsic.heap_bytes", "() -> U64", &[], EFF_WRITE_NO_TRAP, "Observe successful heap allocation bytes in program order.", BackendSupportMatrix::ALL, "heap_bytes"),
        (61, MirIntrinsic::VmSteps, "intrinsic.vm_steps", "() -> U64", &[], EFF_WRITE_NO_TRAP, "Observe interpreter steps in program order or zero in compiled code.", BackendSupportMatrix::ALL, "vm_steps"),
        (62, MirIntrinsic::BufferCopies, "intrinsic.buffer_copies", "() -> U64", &[], EFF_WRITE_NO_TRAP, "Observe independent buffer copies in program order.", BackendSupportMatrix::ALL, "buffer_copies"),
        (63, MirIntrinsic::HandleSlot { .. }, "intrinsic.handle_slot", "(U64, mut Option<T>) -> U64", &[], EFF_ALLOC, "Transfer a typed owned value through a checked, exclusive slot.", BackendSupportMatrix::ALL, "typed_handles"),
        (64, MirIntrinsic::OnceGet { .. }, "intrinsic.once_get", "() -> T | &T", &[TrapCode::OutOfMemory, TrapCode::Panic], EFF_CAP, "Thread-safe lazy once-initialized constant storage.", BackendSupportMatrix::ALL, "helium2_z01_once"),
        (65, MirIntrinsic::FatPtrClone { .. }, "intrinsic.fat_ptr_clone", "(FatPtr) -> FatPtr", &[TrapCode::OutOfMemory, TrapCode::StaleHandle, TrapCode::Panic], EFF_ALLOC, "Clone an owned closure fat pointer when its env is Copy and non-ref.", BackendSupportMatrix::ALL, "helium3_z01_lang_v3"),
        (66, MirIntrinsic::LockClone, "intrinsic.lock_clone", "(U64) -> U64", &[TrapCode::StaleHandle], EFF_WRITE, "Atomic refcount increment on Lock<T>.", BackendSupportMatrix::ALL, "helium3_z01_lang_v3"),
        (67, MirIntrinsic::LockRefCount, "intrinsic.lock_refcount", "(U64) -> U64", &[TrapCode::StaleHandle], EFF_TRAP, "Acquire load of Lock<T> refcount.", BackendSupportMatrix::ALL, "helium3_z01_lang_v3"),
        (68, MirIntrinsic::LockSet { .. }, "intrinsic.lock_set", "(U64, T) -> ()", &[TrapCode::StaleHandle, TrapCode::Panic], EFF_SUSPEND, "Acquire Lock<T>, drop old value if needed, store new T, and release.", BackendSupportMatrix::ALL, "helium3_z01_lang_v3"),
        (69, MirIntrinsic::OnceLockNew { .. }, "intrinsic.once_lock_new", "() -> OnceLock<T>", &[TrapCode::OutOfMemory], EFF_ALLOC, "Allocate empty atomic refcounted OnceLock<T> cell.", BackendSupportMatrix::ALL, "helium3_z01_lang_v3"),
        (70, MirIntrinsic::OnceLockClone { .. }, "intrinsic.once_lock_clone", "(OnceLock<T>) -> OnceLock<T>", &[TrapCode::StaleHandle], EFF_WRITE, "Atomic refcount increment on OnceLock<T>.", BackendSupportMatrix::ALL, "helium3_z01_lang_v3"),
        (71, MirIntrinsic::OnceLockDrop { .. }, "intrinsic.once_lock_drop", "(OnceLock<T>) -> ()", &[TrapCode::StaleHandle], EFF_WRITE, "Decrement OnceLock<T> refcount; drop T (if initialized) and free at 0.", BackendSupportMatrix::ALL, "helium3_z01_lang_v3"),
        (72, MirIntrinsic::OnceLockIsInit { .. }, "intrinsic.once_lock_is_init", "(OnceLock<T>) -> Bool", &[TrapCode::StaleHandle], EFF_TRAP, "Acquire load checking whether OnceLock<T> is initialized.", BackendSupportMatrix::ALL, "helium3_z01_lang_v3"),
        (73, MirIntrinsic::OnceLockBegin { .. }, "intrinsic.once_lock_begin", "(OnceLock<T>) -> U32", &[TrapCode::StaleHandle, TrapCode::Panic], EFF_SUSPEND, "Begin monotonic OnceLock<T> init (1=won, 0=already ready, traps on re-entrancy).", BackendSupportMatrix::ALL, "helium3_z01_lang_v3"),
        (74, MirIntrinsic::OnceLockCommit { .. }, "intrinsic.once_lock_commit", "(OnceLock<T>, T) -> ()", &[TrapCode::StaleHandle, TrapCode::Panic], EFF_WRITE, "Store OnceLock<T> payload, publish ready state, and snapshot read layer.", BackendSupportMatrix::ALL, "helium3_z01_lang_v3"),
        (75, MirIntrinsic::OnceLockAbort { .. }, "intrinsic.once_lock_abort", "(OnceLock<T>) -> ()", &[TrapCode::StaleHandle], EFF_WRITE, "Rollback in-progress OnceLock<T> init on trap so waiters never deadlock.", BackendSupportMatrix::ALL, "helium3_z01_lang_v3"),
        (76, MirIntrinsic::OnceLockRead { .. }, "intrinsic.once_lock_read", "(OnceLock<T>) -> T | &T", &[TrapCode::StaleHandle, TrapCode::Panic], EFF_TRAP, "Read initialized OnceLock<T> payload (by value if Copy, else immutable ref).", BackendSupportMatrix::ALL, "helium3_z01_lang_v3"),
    ]
);

/// Iterates over every [`OpSpec`] in the single authoritative MIR operation table.
pub fn all_op_specs() -> impl Iterator<Item = &'static OpSpec> {
    BINOP_TABLE
        .iter()
        .chain(UNOP_TABLE.iter())
        .chain(CAST_TABLE.iter())
        .chain(RVALUE_TABLE.iter())
        .chain(STATEMENT_TABLE.iter())
        .chain(TERMINATOR_TABLE.iter())
        .chain(INTRINSIC_TABLE.iter())
}

/// Renders the full MIR operation table as GitHub-flavored Markdown.
pub fn format_op_table_markdown() -> String {
    let mut out = String::from(
        "| ID | Family | Lowering | Types | Traps | Effects | VM | JIT | Native | Wasm32 | Test |\n\
         | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |\n",
    );
    for op in all_op_specs() {
        let traps = if op.traps.is_empty() {
            "none".to_owned()
        } else {
            op.traps
                .iter()
                .map(|t| format!("{t:?}"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let mut effs = Vec::new();
        if op.effects.may_alloc { effs.push("alloc"); }
        if op.effects.may_trap { effs.push("trap"); }
        if op.effects.may_suspend { effs.push("suspend"); }
        if op.effects.writes_mem { effs.push("write"); }
        if op.effects.cap_dispatch { effs.push("cap"); }
        if op.effects.dev_only { effs.push("dev"); }
        let eff = if effs.is_empty() { "pure".to_owned() } else { effs.join(",") };
        let fmt_b = |b: BackendSupport| match b {
            BackendSupport::Supported => "ok".to_owned(),
            BackendSupport::Partial(_) => "partial".to_owned(),
            BackendSupport::Unsupported { code, .. } => format!("refused:{code}"),
        };
        out.push_str(&format!(
            "| `{}` | `{}` | `{}` | `{}` | {} | {} | `{}` | `{}` | `{}` | `{}` | `{}` |\n",
            op.id,
            op.family.as_str(),
            op.lowering.as_str(),
            op.types,
            traps,
            eff,
            fmt_b(op.backends.vm),
            fmt_b(op.backends.cranelift),
            fmt_b(op.backends.llvm_native),
            fmt_b(op.backends.llvm_wasm32),
            op.test_ref,
        ));
    }
    out
}

/// Renders the full MIR operation table as deterministic JSON.
pub fn format_op_table_json() -> String {
    fn esc(s: &str) -> String {
        let mut out = String::with_capacity(s.len() + 2);
        out.push('"');
        for ch in s.chars() {
            match ch {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
                c => out.push(c),
            }
        }
        out.push('"');
        out
    }
    fn backend_json(b: BackendSupport) -> String {
        match b {
            BackendSupport::Supported => "\"supported\"".to_owned(),
            BackendSupport::Partial(note) => format!("{{\"status\":\"partial\",\"note\":{}}}", esc(note)),
            BackendSupport::Unsupported { code, reason } => {
                format!("{{\"status\":\"unsupported\",\"code\":{},\"reason\":{}}}", esc(code), esc(reason))
            }
        }
    }
    let mut out = String::from("[");
    for (i, op) in all_op_specs().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let traps = op
            .traps
            .iter()
            .map(|t| esc(&format!("{t:?}")))
            .collect::<Vec<_>>()
            .join(",");
        out.push_str(&format!(
            "{{\"id\":{},\"family\":{},\"lowering\":{},\"types\":{},\"traps\":[{traps}],\"effects\":{{\"may_alloc\":{},\"may_trap\":{},\"may_suspend\":{},\"writes_mem\":{},\"cap_dispatch\":{},\"dev_only\":{}}},\"meaning\":{},\"backends\":{{\"vm\":{},\"cranelift\":{},\"llvm_native\":{},\"llvm_wasm32\":{}}},\"test_ref\":{}}}",
            esc(op.id),
            esc(op.family.as_str()),
            esc(op.lowering.as_str()),
            esc(op.types),
            op.effects.may_alloc,
            op.effects.may_trap,
            op.effects.may_suspend,
            op.effects.writes_mem,
            op.effects.cap_dispatch,
            op.effects.dev_only,
            esc(op.meaning),
            backend_json(op.backends.vm),
            backend_json(op.backends.cranelift),
            backend_json(op.backends.llvm_native),
            backend_json(op.backends.llvm_wasm32),
            esc(op.test_ref),
        ));
    }
    out.push(']');
    out
}
