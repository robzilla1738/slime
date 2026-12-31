//! Authoritative cross-backend semantics support matrix and numeric/safety contract
//! covering `slime-vm`, `slime-cranelift`, `slime-llvm` (Native x86-64), and `slime-llvm` (`wasm32`),
//! plus the versioned per-function semantic contract summary verified independently on MIR.

use std::collections::{BTreeMap, BTreeSet};

use crate::ir::{
    Function, MirIntrinsic, Module, Operand, Place, Projection, Rvalue, Statement, Terminator,
};
use crate::span::{MirDiagnostic, Span};
use crate::types::{FuncId, LocalId, TrapCode, Type};

/// Execution backend covered by the cross-backend equivalence suite.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BackendKind {
    Vm,
    Cranelift,
    LlvmNative,
    LlvmWasm32,
}

impl BackendKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Vm => "slime-vm",
            Self::Cranelift => "slime-cranelift",
            Self::LlvmNative => "slime-llvm (native x86-64)",
            Self::LlvmWasm32 => "slime-llvm (wasm32)",
        }
    }
}

/// Level of semantic support on a given backend.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SupportLevel {
    /// Fully supported with exact semantic parity (values, traps, drops).
    Full,
    /// Supported with an explicit, documented scope boundary (see `notes`).
    Partial,
    /// Rejected statically or at codegen time by design (never silently miscompiled).
    RejectedByDesign,
}

impl SupportLevel {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Partial => "partial",
            Self::RejectedByDesign => "rejected",
        }
    }
}

/// One row in Slime's cross-backend semantics support matrix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SemanticsMatrixEntry {
    pub category: &'static str,
    pub feature: &'static str,
    pub contract: &'static str,
    pub vm: SupportLevel,
    pub cranelift: SupportLevel,
    pub llvm_native: SupportLevel,
    pub llvm_wasm32: SupportLevel,
    pub notes: &'static str,
}

/// Frozen cross-backend semantics matrix for Slime v0.3 (Ticket 04).
pub const CROSS_BACKEND_SEMANTICS_MATRIX: &[SemanticsMatrixEntry] = &[
    SemanticsMatrixEntry {
        category: "integer",
        feature: "CheckedAdd / CheckedSub / CheckedMul / CheckedNeg (i32, i64, u32, u64)",
        contract: "Exact two's-complement result or TrapCode::IntegerOverflow (1); identical in -O0 and -O3/-Oz.",
        vm: SupportLevel::Full,
        cranelift: SupportLevel::Full,
        llvm_native: SupportLevel::Full,
        llvm_wasm32: SupportLevel::Full,
        notes: "No undefined wrapping on signed overflow; TrapMode::Unreachable uses wasm unreachable on release wasm.",
    },
    SemanticsMatrixEntry {
        category: "integer",
        feature: "WrapAdd / WrapSub / WrapMul / WrapNeg & SatAdd / SatSub / SatMul",
        contract: "Exact modular wraparound or clamping to [MIN, MAX]; never traps.",
        vm: SupportLevel::Full,
        cranelift: SupportLevel::Full,
        llvm_native: SupportLevel::Full,
        llvm_wasm32: SupportLevel::Full,
        notes: "Bit-identical across all 4 backends.",
    },
    SemanticsMatrixEntry {
        category: "integer",
        feature: "CheckedDiv / CheckedRem (i32, i64, u32, u64)",
        contract: "Divisor 0 -> TrapCode::DivideByZero (2); signed MIN / -1 and MIN % -1 -> TrapCode::IntegerOverflow (1).",
        vm: SupportLevel::Full,
        cranelift: SupportLevel::Full,
        llvm_native: SupportLevel::Full,
        llvm_wasm32: SupportLevel::Full,
        notes: "Checked before machine sdiv/srem to avoid SIGFPE/UB.",
    },
    SemanticsMatrixEntry {
        category: "integer",
        feature: "BitAnd / BitOr / BitXor / BitNot & Checked Shl / Shr",
        contract: "Shift amount (u32) >= lhs bitwidth (32 or 64) -> TrapCode::IntegerOverflow (1); Shr is arithmetic for signed, logical for unsigned.",
        vm: SupportLevel::Full,
        cranelift: SupportLevel::Full,
        llvm_native: SupportLevel::Full,
        llvm_wasm32: SupportLevel::Full,
        notes: "No LLVM poison shift amounts reach shl/ashr/lshr.",
    },
    SemanticsMatrixEntry {
        category: "casts",
        feature: "Integer widening/narrowing & signedness casts (14 integer CastKinds; 34 CastKinds total)",
        contract: "Checked narrowing/sign casts trap TrapCode::IntegerOverflow (1) outside target range; trunc/wrap casts are exact bit patterns; BoolToU32/U32ToBool convert canonical 0/1 flags.",
        vm: SupportLevel::Full,
        cranelift: SupportLevel::Full,
        llvm_native: SupportLevel::Full,
        llvm_wasm32: SupportLevel::Full,
        notes: "Covers all 34 CastKind variants in ir.rs across I32/I64/U32/U64/F32/F64/Bool (including F32ToBits/F64ToBits/BitsToF32/BitsToF64).",
    },
    SemanticsMatrixEntry {
        category: "casts",
        feature: "F32ToBits / F64ToBits / BitsToF32 / BitsToF64 IEEE bit reinterpretation",
        contract: "Exact bit-preserving conversion between f32/u32 and f64/u64, including -0.0, +/-Inf, subnormals, and NaN payloads.",
        vm: SupportLevel::Full,
        cranelift: SupportLevel::Full,
        llvm_native: SupportLevel::Full,
        llvm_wasm32: SupportLevel::Full,
        notes: "No canonicalization or trap on non-finite values.",
    },
    SemanticsMatrixEntry {
        category: "casts",
        feature: "Float <-> Int & Float <-> Float casts",
        contract: "Checked float casts (including f32/f64 to u32, domain [0, 2^32)) trap TrapCode::IntegerOverflow (1) on NaN, +/-Inf, or out-of-range; truncate toward zero otherwise.",
        vm: SupportLevel::Full,
        cranelift: SupportLevel::Full,
        llvm_native: SupportLevel::Full,
        llvm_wasm32: SupportLevel::Full,
        notes: "Ordered fcmp guards run prior to fptosi or fptoui.",
    },
    SemanticsMatrixEntry {
        category: "float",
        feature: "IEEE-754 FAdd / FSub / FMul / FDiv / FRem / FMin / FMax / FNeg & Comparisons",
        contract: "No fast-math by default (opt-in @fast_math emits LLVM fast flags). FRem is exact IEEE-754 fmod (slime_math::fmodf/fmod across all backends, preserving signed zero and returning NaN on b == 0 or |a| == Inf). FMin/FMax pick non-NaN over NaN and break +/-0.0 ties deterministically (-0.0 < +0.0). NaN comparisons are false except Ne (true).",
        vm: SupportLevel::Full,
        cranelift: SupportLevel::Full,
        llvm_native: SupportLevel::Full,
        llvm_wasm32: SupportLevel::Full,
        notes: "Arithmetic/fmod/min/max/round/sqrt/transcendental NaN results canonicalize to quiet NaN (0x7fc0_0000 for f32, 0x7ff8_0000_0000_0000 for f64).",
    },
    SemanticsMatrixEntry {
        category: "float",
        feature: "Scalar f32/f64 sqrt, abs, floor, ceil, round and round_i32",
        contract: "sqrt preserves signed zero and returns canonical quiet NaN for negative/NaN inputs. abs clears the sign bit. floor rounds toward negative infinity, ceil toward positive infinity and round to nearest with ties away from zero (canonical quiet NaN on NaN). round_i32 performs checked conversion after rounding.",
        vm: SupportLevel::Full,
        cranelift: SupportLevel::Full,
        llvm_native: SupportLevel::Full,
        llvm_wasm32: SupportLevel::Full,
        notes: "Conversion of non-finite or out-of-range results to i32 traps TrapCode::IntegerOverflow (1).",
    },
    SemanticsMatrixEntry {
        category: "float",
        feature: "Scalar f32/f64 pow, exp, log, log2, sin, cos, tan, asin, acos, atan2, step and smoothstep",
        contract: "Correctly-rounded 0-ULP round-to-nearest-even software implementations (crates/slime-math and freestanding C wasm_math/cr) with canonical quiet NaNs across VM, Cranelift, native LLVM, and freestanding wasm32. Step is one for x >= edge, otherwise zero. Smoothstep uses clamped cubic interpolation, with a hard step for equal edges.",
        vm: SupportLevel::Full,
        cranelift: SupportLevel::Full,
        llvm_native: SupportLevel::Full,
        llvm_wasm32: SupportLevel::Full,
        notes: "Verified against MPFR 1024-bit reference sweeps (0 mismatches) with zero implicit FMA contraction.",
    },
    SemanticsMatrixEntry {
        category: "vectors",
        feature: "Vec2 / Vec3 / Vec4 / Mat4 arithmetic, dot, cross, len, normalize, mat*vec, mat*mat",
        contract: "Component-wise IEEE-754 f32 (no fast-math); column-major Mat4; VecNormalize(0) returns zero vector.",
        vm: SupportLevel::Full,
        cranelift: SupportLevel::Full,
        llvm_native: SupportLevel::Full,
        llvm_wasm32: SupportLevel::Full,
        notes: "No FMA contraction differences allowed in strict mode.",
    },
    SemanticsMatrixEntry {
        category: "zst",
        feature: "Zero-sized values (Unit, empty struct, empty tuple, [Unit; N], Option<()>, Result<(), ()>)",
        contract: "Zero storage size, valid as locals/params/returns/fields/enum payloads without invalid GEP or alloca UB.",
        vm: SupportLevel::Full,
        cranelift: SupportLevel::Full,
        llvm_native: SupportLevel::Full,
        llvm_wasm32: SupportLevel::Full,
        notes: "Enums with only unit/ZST payloads emit compact { i32 } (4 B).",
    },
    SemanticsMatrixEntry {
        category: "order",
        feature: "Call argument evaluation, defaults, static/instance methods, and callbacks",
        contract: "Explicit call arguments evaluate once in source order (freezing by-value operands and establishing borrow/range loans at source position), then omitted defaults evaluate in declaration order with prior parameters in scope; cyclic omitted defaults (E0301), self/forward/moving defaults (E0301/E0211/E0407), duplicate slots (E0309), and labeled function-value calls (E0309) are rejected.",
        vm: SupportLevel::Full,
        cranelift: SupportLevel::Full,
        llvm_native: SupportLevel::Full,
        llvm_wasm32: SupportLevel::Full,
        notes: "Closure captures stay separate from explicit argument slots and resolve borrowed-view aliases in both orders (E0404). Fixed at 9986c29.",
    },
    SemanticsMatrixEntry {
        category: "order",
        feature: "Evaluation order (Assign, BinaryOp, Aggregate, Call)",
        contract: "Statement::Assign evaluates rvalue BEFORE place (e.g. arr[oob] = 1/0 traps DivideByZero). BinaryOp evaluates lhs before rhs. Aggregate and Call evaluate operands left-to-right.",
        vm: SupportLevel::Full,
        cranelift: SupportLevel::Full,
        llvm_native: SupportLevel::Full,
        llvm_wasm32: SupportLevel::Full,
        notes: "Deterministic trap selection across all backends.",
    },
    SemanticsMatrixEntry {
        category: "drops",
        feature: "Destruction order, nested table drops, and partial-move zeroing",
        contract: "Deterministic RAII Drop inserted by MIR ownership; moving a Table zeroes the source so moved-from drops are safe no-ops; __slime_tbl_drop is idempotent.",
        vm: SupportLevel::Full,
        cranelift: SupportLevel::Full,
        llvm_native: SupportLevel::Partial,
        llvm_wasm32: SupportLevel::Partial,
        notes: "LLVM walks owned struct and tuple fields. Read-only non-Copy structs borrow their storage. Arrays drop in index order and enums drop only the active payload. WASM32 free remains monotonic.",
    },
    SemanticsMatrixEntry {
        category: "enum",
        feature: "Enum layout, Rvalue::EnumTag, Projection::Downcast, SwitchInt",
        contract: "Unit-only enums are 4 B ({ i32 }); payload enums are 8-byte aligned. EnumTag checks tag < variant_count; Downcast(v) checks tag == v; mismatch or malformed foreign tag traps TrapCode::InvalidEnumTag (13).",
        vm: SupportLevel::Full,
        cranelift: SupportLevel::Full,
        llvm_native: SupportLevel::Full,
        llvm_wasm32: SupportLevel::Full,
        notes: "LLVM GVN folds redundant Downcast checks dominated by SwitchInt.",
    },
    SemanticsMatrixEntry {
        category: "slice",
        feature: "Foreign Slice ABI & boundary validation (len, alignment, null, stride overflow, WASM memory)",
        contract: "Native 64-bit: { ptr, i64 } (16 B, align 8); Wasm32: { ptr, i32 } (8 B, align 4). len > u32::MAX -> IntegerOverflow (1); len > 0 with null ptr or len*stride overflow or base+bytes wrap or idx >= len -> OutOfBounds (3); len > 0 with misaligned ptr -> Alignment (10). Empty { null, 0 } yields len()==0.",
        vm: SupportLevel::Partial,
        cranelift: SupportLevel::Partial,
        llvm_native: SupportLevel::Full,
        llvm_wasm32: SupportLevel::Full,
        notes: "VM models arrays/slices as safe Rust Vecs (no raw pointers); Cranelift checks length, address range, null and alignment on length and indexing. LLVM WASM32 also checks the full nonempty span against current linear memory. HostArg supplies owned backing storage. Native header checks alone cannot establish pointer provenance.",
    },
    SemanticsMatrixEntry {
        category: "slice",
        feature: "Rvalue::StaticBytes",
        contract: "Produces an immutable UTF-8 byte slice view (len <= u32::MAX, validated UTF-8) backed by static read-only storage without heap allocation.",
        vm: SupportLevel::Full,
        cranelift: SupportLevel::Full,
        llvm_native: SupportLevel::Full,
        llvm_wasm32: SupportLevel::Full,
        notes: "Used for string literals and str views.",
    },
    SemanticsMatrixEntry {
        category: "slice",
        feature: "Rvalue::Subslice",
        contract: "Creates a checked [start..end) view over an array or slice using u64 bounds; traps OutOfBounds (3) if start > end or end > len, tracks ActiveBorrow with BorrowRange (widening Local(k) bounds on overwrite/loop back-edge), and rejects mutable slicing of immutable storage.",
        vm: SupportLevel::Full,
        cranelift: SupportLevel::Full,
        llvm_native: SupportLevel::Full,
        llvm_wasm32: SupportLevel::Full,
        notes: "Proven disjoint constant or same-iteration split_at_mut ranges coexist; intervening mutation/growth is rejected at compile time with E_ALIAS_CONFLICT.",
    },
    SemanticsMatrixEntry {
        category: "table",
        feature: "Buffer / Vec<T> contiguous storage & Rvalue::BufferView",
        contract: "Single-column growable contiguous AoS buffer with RAII drop, Copy and non-Copy element support, and checked BufferView borrow locking length/address against push/pop/reserve/clear/remove while active.",
        vm: SupportLevel::Full,
        cranelift: SupportLevel::Full,
        llvm_native: SupportLevel::Full,
        llvm_wasm32: SupportLevel::Full,
        notes: "Len/TableLen remains sound during a slice view loan (cannot resize); resizing &mut Vec borrows still reject Len/TableLen. Cranelift Buffer::pop returns WrongTable (11) on table_id mismatch and allocates before bumping alloc_count.",
    },
    SemanticsMatrixEntry {
        category: "table",
        feature: "SoA table<T> ops (New, Reserve, Insert, TryInsert, Len, Contains, Get, GetAt, HandleAt, Set, SetAt, Remove, SwapRemove, RetainMut, PairMut, ForEachPairMut)",
        contract: "Generational Id<T> handles reject stale (StaleHandle=4), wrong-table (WrongTable=11), generation exhaustion (GenerationExhausted=12), aliased PairMut (AliasedPairMut=9), and OOB dense index (OutOfBounds=3). TryInsert never grows (@no_alloc safe). RetainMut preserves exact survivor order.",
        vm: SupportLevel::Full,
        cranelift: SupportLevel::Full,
        llvm_native: SupportLevel::Full,
        llvm_wasm32: SupportLevel::Full,
        notes: "Verified against independent slow RefTableModel.",
    },
    SemanticsMatrixEntry {
        category: "table",
        feature: "Rvalue::TableGetMut on multi-column SoA struct tables",
        contract: "Supported for single-column tables on all backends; multi-column SoA struct TableGetMut is supported in VM/Cranelift and rejected with an explicit CodegenError in LLVM (use TableRetainMut / TablePairMut / TableSet).",
        vm: SupportLevel::Full,
        cranelift: SupportLevel::Full,
        llvm_native: SupportLevel::Partial,
        llvm_wasm32: SupportLevel::Partial,
        notes: "Multi-column SoA rows have no single contiguous element pointer in LLVM.",
    },
    SemanticsMatrixEntry {
        category: "capabilities",
        feature: "Statement::CapabilityCall & BuildProfile::Release invariant",
        contract: "Dispatched dynamically in VM/Cranelift; unresolved capability traps MissingCapability (14) in LLVM. BuildProfile::Release statically rejects reachable Replay.* or __test_* functions (E_RELEASE_DEV_CAP).",
        vm: SupportLevel::Full,
        cranelift: SupportLevel::Full,
        llvm_native: SupportLevel::Partial,
        llvm_wasm32: SupportLevel::Partial,
        notes: "Dev-only Replay capability is strictly excluded from Release artifacts.",
    },
];

/// Renders the cross-backend semantics support matrix as a GitHub-flavored Markdown table.
pub fn format_matrix_markdown() -> String {
    let mut out = String::from(
        "| Category | Feature | VM | Cranelift | LLVM Native | LLVM WASM32 | Contract |\n\
         | --- | --- | --- | --- | --- | --- | --- |\n",
    );
    for e in CROSS_BACKEND_SEMANTICS_MATRIX {
        out.push_str(&format!(
            "| `{}` | {} | `{}` | `{}` | `{}` | `{}` | {} |\n",
            e.category,
            e.feature,
            e.vm.as_str(),
            e.cranelift.as_str(),
            e.llvm_native.as_str(),
            e.llvm_wasm32.as_str(),
            e.contract
        ));
    }
    out
}

/// Canonical quiet NaN bit pattern for `f32`.
pub const CANON_NAN_F32_BITS: u32 = 0x7fc0_0000;
/// Canonical quiet NaN bit pattern for `f64`.
pub const CANON_NAN_F64_BITS: u64 = 0x7ff8_0000_0000_0000;

// Rust's min/max may return either operand on a signed-zero tie. Equal
// non-NaNs have identical bits except for that sign, so OR chooses -0 for
// minima and AND chooses +0 for maxima, just as the LLVM emitter does.
// When both operands are NaN, return the canonical quiet NaN bit pattern.
macro_rules! float_extrema {
    ($ty:ty, $canon:expr, $min:ident, $max:ident) => {
        /// Minimum with a deterministic signed-zero tie, number preferred to NaN,
        /// and canonical quiet NaN when both inputs are NaN.
        #[inline]
        pub fn $min(a: $ty, b: $ty) -> $ty {
            if a.is_nan() && b.is_nan() {
                <$ty>::from_bits($canon)
            } else if a == b {
                <$ty>::from_bits(a.to_bits() | b.to_bits())
            } else {
                a.min(b)
            }
        }

        /// Maximum with a deterministic signed-zero tie, number preferred to NaN,
        /// and canonical quiet NaN when both inputs are NaN.
        #[inline]
        pub fn $max(a: $ty, b: $ty) -> $ty {
            if a.is_nan() && b.is_nan() {
                <$ty>::from_bits($canon)
            } else if a == b {
                <$ty>::from_bits(a.to_bits() & b.to_bits())
            } else {
                a.max(b)
            }
        }
    };
}

float_extrema!(f32, CANON_NAN_F32_BITS, min_f32, max_f32);
float_extrema!(f64, CANON_NAN_F64_BITS, min_f64, max_f64);

/// Schema version of the canonical per-function semantic contract summary.
pub const SEMANTIC_CONTRACT_VERSION: u32 = 1;

/// How strongly a fact is established.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Certainty {
    /// Directly read from the checked body or an explicit declaration.
    Proven,
    /// Reached through a summarized call, specialization, or fixed point.
    Inferred,
    /// The current analysis cannot establish the fact.
    Unknown,
}

impl Certainty {
    /// Canonical lowercase spelling used in published contracts.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Proven => "proven",
            Self::Inferred => "inferred",
            Self::Unknown => "unknown",
        }
    }
}

/// Where a contract fact came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FactOrigin {
    /// Explicitly declared in source (attributes, parameter modes, `uses`).
    Declared,
    /// Directly read from the function body.
    Body,
    /// Inferred for a private helper and propagated to callers.
    PrivateInference,
    /// Published for a public function across the package boundary.
    PublicInference,
    /// Reached through a call summary.
    CallSummary,
    /// Produced after generic specialization.
    Specialization,
    /// Retained across a type-erasing wrapper such as `Secret<T>`.
    Erasure,
    /// Reached after inlining another body.
    Inline,
    /// Not established.
    Unknown,
}

impl FactOrigin {
    /// Canonical lowercase spelling used in published contracts.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Declared => "declared",
            Self::Body => "body",
            Self::PrivateInference => "private_inference",
            Self::PublicInference => "public_inference",
            Self::CallSummary => "call_summary",
            Self::Specialization => "specialization",
            Self::Erasure => "erasure",
            Self::Inline => "inline",
            Self::Unknown => "unknown",
        }
    }
}

/// One contract fact together with its source span, certainty, and origin.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Fact<T> {
    /// Canonical fact value.
    pub value: T,
    /// Span of the source construct establishing the fact.
    pub span: Span,
    /// How strongly the fact is established.
    pub certainty: Certainty,
    /// Where the fact came from.
    pub origin: FactOrigin,
}

impl<T> Fact<T> {
    /// Build a proven fact with a source span and origin.
    pub fn proven(value: T, span: Span, origin: FactOrigin) -> Self {
        Self {
            value,
            span,
            certainty: Certainty::Proven,
            origin,
        }
    }

    /// Build an inferred fact with a source span and origin.
    pub fn inferred(value: T, span: Span, origin: FactOrigin) -> Self {
        Self {
            value,
            span,
            certainty: Certainty::Inferred,
            origin,
        }
    }

    /// Build an explicitly unknown fact.
    pub fn unknown(value: T, span: Span, origin: FactOrigin) -> Self {
        Self {
            value,
            span,
            certainty: Certainty::Unknown,
            origin,
        }
    }
}

/// Two places proven not to overlap.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DisjointFact {
    /// Left place path.
    pub left: String,
    /// Right place path.
    pub right: String,
}

/// Allocation behavior of one function.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AllocationFact {
    /// No direct or transitive allocation or unknown boundary.
    NoAlloc,
    /// At least one reachable allocation site.
    MayAlloc,
    /// Allocation cannot be established.
    Unknown,
}

impl AllocationFact {
    /// Canonical spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoAlloc => "no_alloc",
            Self::MayAlloc => "may_alloc",
            Self::Unknown => "unknown",
        }
    }
}

/// Whether a function can suspend or block.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SuspensionFact {
    /// No blocking or suspending operation is reachable.
    NoSuspend,
    /// A channel wait, lock, task join, or blocking capability is reachable.
    MaySuspend,
    /// Suspension cannot be established.
    Unknown,
}

impl SuspensionFact {
    /// Canonical spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoSuspend => "no_suspend",
            Self::MaySuspend => "may_suspend",
            Self::Unknown => "unknown",
        }
    }
}

/// Availability of one target label.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TargetFact {
    /// Target label such as `native` or `web`.
    pub target: String,
    /// Whether the function is available on that target.
    pub available: bool,
}

/// Thread-transfer requirement carried by a contract.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum TransferRequirement {
    /// Value may move to another task or channel.
    Send,
    /// Shared reference may be observed from another task.
    Sync,
}

impl TransferRequirement {
    /// Canonical spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Send => "send",
            Self::Sync => "sync",
        }
    }
}

/// Status of a `Send`/`Sync` obligation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum TransferStatus {
    /// Proven to meet the requirement.
    Satisfied,
    /// Generic obligation that must be discharged at specialization.
    Required,
    /// Proven not to meet the requirement.
    Violated,
    /// Cannot be established.
    Unknown,
}

impl TransferStatus {
    /// Canonical spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Satisfied => "satisfied",
            Self::Required => "required",
            Self::Violated => "violated",
            Self::Unknown => "unknown",
        }
    }
}

/// One `Send` or `Sync` obligation recorded by a contract.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TransferObligation {
    /// Subject such as `param:x`, `return`, or `type_param:T`.
    pub subject: String,
    /// Requirement carried across boundaries.
    pub requirement: TransferRequirement,
    /// Current discharge status.
    pub status: TransferStatus,
    /// Type spelling or explanation retained across erasure/specialization.
    pub detail: String,
}

/// Source-level transfer status of a named nominal type retained for specialization.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TypeTransferFact {
    /// Source type name.
    pub name: String,
    /// Requirement evaluated for that type.
    pub requirement: TransferRequirement,
    /// Discharge status in the source module.
    pub status: TransferStatus,
}

/// Visibility class of a contract.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ContractVisibility {
    /// Public package surface.
    Public,
    /// Private helper, inferred before publishing a caller.
    Private,
}

impl ContractVisibility {
    /// Canonical spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Private => "private",
        }
    }
}

/// Versioned canonical semantic contract summary for one function.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FunctionContract {
    /// Always [`SEMANTIC_CONTRACT_VERSION`].
    pub version: u32,
    /// Function name (interface path when published).
    pub function: String,
    /// Public or private inference class.
    pub visibility: ContractVisibility,
    /// Parameter places read by the function or its callees.
    pub reads: Vec<Fact<String>>,
    /// Parameter places written by the function or its callees.
    pub writes: Vec<Fact<String>>,
    /// Parameter places whose ownership is consumed.
    pub consumed: Vec<Fact<String>>,
    /// Origins that escape through the return value.
    pub escaping_origins: Vec<Fact<String>>,
    /// Proven disjoint place pairs.
    pub disjointness: Vec<Fact<DisjointFact>>,
    /// Capability and declared effects.
    pub effects: Vec<Fact<String>>,
    /// Allocation behavior.
    pub allocation: Fact<AllocationFact>,
    /// Possible suspension or blocking.
    pub possible_suspension: Fact<SuspensionFact>,
    /// Possible trap codes (or `none`/`unknown`).
    pub trap_behavior: Vec<Fact<String>>,
    /// Target availability facts.
    pub target_availability: Vec<Fact<TargetFact>>,
    /// `Send`/`Sync` obligations carried across boundaries.
    pub transfer_obligations: Vec<Fact<TransferObligation>>,
    /// Source nominal type transfer summaries retained for specialization.
    pub type_transfer: Vec<Fact<TypeTransferFact>>,
}

impl FunctionContract {
    /// Create a contract skeleton whose coupled facts start unknown.
    pub fn new(
        function: impl Into<String>,
        visibility: ContractVisibility,
        span: Span,
    ) -> Self {
        Self {
            version: SEMANTIC_CONTRACT_VERSION,
            function: function.into(),
            visibility,
            reads: Vec::new(),
            writes: Vec::new(),
            consumed: Vec::new(),
            escaping_origins: Vec::new(),
            disjointness: Vec::new(),
            effects: Vec::new(),
            allocation: Fact::unknown(AllocationFact::Unknown, span, FactOrigin::Unknown),
            possible_suspension: Fact::unknown(SuspensionFact::Unknown, span, FactOrigin::Unknown),
            trap_behavior: Vec::new(),
            target_availability: Vec::new(),
            transfer_obligations: Vec::new(),
            type_transfer: Vec::new(),
        }
    }

    /// Sort and deduplicate every fact vector into canonical order.
    pub fn canonicalize(&mut self) {
        fn normalize<T: Ord + Clone>(facts: &mut Vec<Fact<T>>) {
            facts.sort();
            facts.dedup();
            let mut compacted: Vec<Fact<T>> = Vec::with_capacity(facts.len());
            for fact in facts.drain(..) {
                if let Some(existing) = compacted.iter_mut().find(|candidate| {
                    candidate.value == fact.value
                        && candidate.certainty == fact.certainty
                        && candidate.origin == fact.origin
                }) {
                    if fact.span < existing.span {
                        existing.span = fact.span;
                    }
                } else {
                    compacted.push(fact);
                }
            }
            compacted.sort();
            *facts = compacted;
        }
        normalize(&mut self.reads);
        normalize(&mut self.writes);
        normalize(&mut self.consumed);
        normalize(&mut self.escaping_origins);
        normalize(&mut self.disjointness);
        normalize(&mut self.effects);
        normalize(&mut self.trap_behavior);
        normalize(&mut self.target_availability);
        normalize(&mut self.transfer_obligations);
        normalize(&mut self.type_transfer);
    }

    /// Canonical JSON serialization of this contract summary.
    pub fn canonical_json(&self) -> String {
        let mut copy = self.clone();
        copy.canonicalize();
        copy.canonical_json_unchecked()
    }

    fn canonical_json_unchecked(&self) -> String {
        let mut out = String::new();
        out.push('{');
        out.push_str(&format!("\"version\":{},", self.version));
        out.push_str("\"function\":");
        json_escape_into(&mut out, &self.function);
        out.push_str(",\"visibility\":");
        json_escape_into(&mut out, self.visibility.as_str());
        out.push_str(",\"reads\":");
        push_string_facts_json(&mut out, &self.reads);
        out.push_str(",\"writes\":");
        push_string_facts_json(&mut out, &self.writes);
        out.push_str(",\"consumed\":");
        push_string_facts_json(&mut out, &self.consumed);
        out.push_str(",\"escaping_origins\":");
        push_string_facts_json(&mut out, &self.escaping_origins);
        out.push_str(",\"disjointness\":[");
        for (i, fact) in self.disjointness.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("{\"value\":{\"left\":");
            json_escape_into(&mut out, &fact.value.left);
            out.push_str(",\"right\":");
            json_escape_into(&mut out, &fact.value.right);
            out.push_str("},\"span\":");
            push_span_json(&mut out, fact.span);
            out.push_str(",\"certainty\":");
            json_escape_into(&mut out, fact.certainty.as_str());
            out.push_str(",\"origin\":");
            json_escape_into(&mut out, fact.origin.as_str());
            out.push('}');
        }
        out.push_str("],\"effects\":");
        push_string_facts_json(&mut out, &self.effects);
        out.push_str(",\"allocation\":");
        out.push_str("{\"value\":");
        json_escape_into(&mut out, self.allocation.value.as_str());
        out.push_str(",\"span\":");
        push_span_json(&mut out, self.allocation.span);
        out.push_str(",\"certainty\":");
        json_escape_into(&mut out, self.allocation.certainty.as_str());
        out.push_str(",\"origin\":");
        json_escape_into(&mut out, self.allocation.origin.as_str());
        out.push('}');
        out.push_str(",\"possible_suspension\":");
        out.push_str("{\"value\":");
        json_escape_into(&mut out, self.possible_suspension.value.as_str());
        out.push_str(",\"span\":");
        push_span_json(&mut out, self.possible_suspension.span);
        out.push_str(",\"certainty\":");
        json_escape_into(&mut out, self.possible_suspension.certainty.as_str());
        out.push_str(",\"origin\":");
        json_escape_into(&mut out, self.possible_suspension.origin.as_str());
        out.push('}');
        out.push_str(",\"trap_behavior\":");
        push_string_facts_json(&mut out, &self.trap_behavior);
        out.push_str(",\"target_availability\":[");
        for (i, fact) in self.target_availability.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("{\"value\":{\"target\":");
            json_escape_into(&mut out, &fact.value.target);
            out.push_str(",\"available\":");
            out.push_str(if fact.value.available { "true" } else { "false" });
            out.push_str("},\"span\":");
            push_span_json(&mut out, fact.span);
            out.push_str(",\"certainty\":");
            json_escape_into(&mut out, fact.certainty.as_str());
            out.push_str(",\"origin\":");
            json_escape_into(&mut out, fact.origin.as_str());
            out.push('}');
        }
        out.push_str("],\"transfer_obligations\":[");
        for (i, fact) in self.transfer_obligations.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("{\"value\":{\"subject\":");
            json_escape_into(&mut out, &fact.value.subject);
            out.push_str(",\"requirement\":");
            json_escape_into(&mut out, fact.value.requirement.as_str());
            out.push_str(",\"status\":");
            json_escape_into(&mut out, fact.value.status.as_str());
            out.push_str(",\"detail\":");
            json_escape_into(&mut out, &fact.value.detail);
            out.push_str("},\"span\":");
            push_span_json(&mut out, fact.span);
            out.push_str(",\"certainty\":");
            json_escape_into(&mut out, fact.certainty.as_str());
            out.push_str(",\"origin\":");
            json_escape_into(&mut out, fact.origin.as_str());
            out.push('}');
        }
        out.push_str("],\"type_transfer\":[");
        for (i, fact) in self.type_transfer.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str("{\"value\":{\"name\":");
            json_escape_into(&mut out, &fact.value.name);
            out.push_str(",\"requirement\":");
            json_escape_into(&mut out, fact.value.requirement.as_str());
            out.push_str(",\"status\":");
            json_escape_into(&mut out, fact.value.status.as_str());
            out.push_str("},\"span\":");
            push_span_json(&mut out, fact.span);
            out.push_str(",\"certainty\":");
            json_escape_into(&mut out, fact.certainty.as_str());
            out.push_str(",\"origin\":");
            json_escape_into(&mut out, fact.origin.as_str());
            out.push('}');
        }
        out.push_str("]}");
        out
    }

    /// Stable FNV-1a digest of the canonical JSON summary.
    pub fn fingerprint(&self) -> String {
        let mut hash = 0xcbf29ce484222325u64;
        for byte in self.canonical_json().bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x100000001b3);
        }
        format!("{hash:016x}")
    }

    /// Compare semantic facts ignoring source spans, function name, and visibility.
    pub fn facts_equivalent(&self, other: &Self) -> bool {
        let strip = |contract: &Self| {
            let mut copy = contract.clone();
            copy.function.clear();
            copy.visibility = ContractVisibility::Public;
            for fact in &mut copy.reads {
                fact.span = Span::synthetic();
            }
            for fact in &mut copy.writes {
                fact.span = Span::synthetic();
            }
            for fact in &mut copy.consumed {
                fact.span = Span::synthetic();
            }
            for fact in &mut copy.escaping_origins {
                fact.span = Span::synthetic();
            }
            for fact in &mut copy.disjointness {
                fact.span = Span::synthetic();
            }
            for fact in &mut copy.effects {
                fact.span = Span::synthetic();
            }
            copy.allocation.span = Span::synthetic();
            copy.possible_suspension.span = Span::synthetic();
            for fact in &mut copy.trap_behavior {
                fact.span = Span::synthetic();
            }
            for fact in &mut copy.target_availability {
                fact.span = Span::synthetic();
            }
            for fact in &mut copy.transfer_obligations {
                fact.span = Span::synthetic();
            }
            for fact in &mut copy.type_transfer {
                fact.span = Span::synthetic();
            }
            copy.canonicalize();
            copy
        };
        strip(self) == strip(other)
    }

    /// Rewrite obligations when a generic template is specialized with concrete
    /// type arguments. Requirements are preserved; `Required` obligations are
    /// discharged against the concrete type spelling.
    pub fn specialize(&self, function: &str, substitutions: &BTreeMap<String, String>) -> Self {
        let mut out = self.clone();
        out.function = function.to_owned();
        for fact in &mut out.reads {
            fact.value = substitute_words(&fact.value, substitutions);
            fact.origin = FactOrigin::Specialization;
        }
        for fact in &mut out.writes {
            fact.value = substitute_words(&fact.value, substitutions);
            fact.origin = FactOrigin::Specialization;
        }
        for fact in &mut out.consumed {
            fact.value = substitute_words(&fact.value, substitutions);
            fact.origin = FactOrigin::Specialization;
        }
        for fact in &mut out.escaping_origins {
            fact.value = substitute_words(&fact.value, substitutions);
            fact.origin = FactOrigin::Specialization;
        }
        let type_transfer = out.type_transfer.clone();
        for fact in &mut out.transfer_obligations {
            let orig_subject = fact.value.subject.clone();
            let orig_detail = fact.value.detail.clone();
            let subject = if let Some(rest) = orig_subject.strip_prefix("type_param:") {
                format!("type_param:{}", substitute_words_fixed_point(rest, substitutions))
            } else if orig_subject.starts_with("param:") || orig_subject == "return" {
                orig_subject.clone()
            } else {
                substitute_words_fixed_point(&orig_subject, substitutions)
            };
            let detail = substitute_words_fixed_point(&orig_detail, substitutions);
            let status = if fact.value.status == TransferStatus::Required
                && (subject != orig_subject || detail != orig_detail)
            {
                let concrete = if !detail.is_empty() && !detail.starts_with("param:") {
                    detail.as_str()
                } else {
                    subject
                        .strip_prefix("type_param:")
                        .or_else(|| subject.strip_prefix("param:"))
                        .unwrap_or(detail.as_str())
                };
                match type_transfer_status(&type_transfer, concrete, fact.value.requirement) {
                    Some(status) => status,
                    None => TransferStatus::Unknown,
                }
            } else {
                fact.value.status
            };
            fact.value.subject = subject;
            fact.value.detail = detail;
            fact.value.status = status;
            fact.origin = FactOrigin::Specialization;
        }
        for fact in &mut out.type_transfer {
            fact.origin = FactOrigin::Specialization;
        }
        out.canonicalize();
        out
    }

    /// Remove an erasing wrapper such as `Secret<...>` from fact details while
    /// retaining the obligation and its requirement.
    pub fn erase_wrapper(&self, wrapper: &str) -> Self {
        let mut out = self.clone();
        let erase = |text: &str| erase_type_wrapper(text, wrapper);
        for fact in &mut out.transfer_obligations {
            fact.value.detail = erase(&fact.value.detail);
            fact.origin = FactOrigin::Erasure;
        }
        out.canonicalize();
        out
    }
}

/// Resolve a substituted source type spelling against retained nominal
/// transfer facts and recursively parsed built-in type forms.
fn type_transfer_status(
    type_transfer: &[Fact<TypeTransferFact>],
    text: &str,
    requirement: TransferRequirement,
) -> Option<TransferStatus> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    if let Some(fact) = type_transfer
        .iter()
        .find(|fact| fact.value.name == t && fact.value.requirement == requirement)
    {
        return Some(fact.value.status);
    }
    if matches!(t, "()" | "bool" | "char" | "i8" | "i16" | "i32" | "i64" | "isize"
        | "u8" | "u16" | "u32" | "u64" | "usize" | "f32" | "f64" | "String"
        | "StrSpan" | "ByteSpan" | "StrSpan64" | "AtomicU64" | "AtomicBool"
        | "IoError" | "DbError" | "FmtError") {
        return Some(TransferStatus::Satisfied);
    }
    if t.starts_with("mut ")
        || t.starts_with("&mut ")
        || t.starts_with("Ptr<")
        || t.starts_with("MutPtr<")
        || t.starts_with("Fn(")
        || t.starts_with("FnMut")
        || t.starts_with("FnOnce")
        || t.starts_with("fn(")
        || t.starts_with("Box<dyn")
        || t.starts_with("ColumnsView")
        || t.starts_with("MapEntry")
        || t.starts_with("WaitEvent")
    {
        return Some(TransferStatus::Violated);
    }
    if t == "str" || t.starts_with("dyn ") {
        return Some(match requirement {
            TransferRequirement::Send => TransferStatus::Violated,
            TransferRequirement::Sync => TransferStatus::Satisfied,
        });
    }
    if let Some(inner) = t.strip_prefix("view ").or_else(|| t.strip_prefix('&')) {
        return match requirement {
            TransferRequirement::Send => Some(TransferStatus::Violated),
            TransferRequirement::Sync => type_transfer_status(type_transfer, inner, requirement),
        };
    }
    for container in [
        "Option", "Result", "Vec", "VecList", "Map", "Table", "Columns", "Set", "Owned",
        "Shared", "Box", "Secret", "Id", "Iter",
    ] {
        if let Some(inner) = strip_type_call(t, container) {
            let mut worst = TransferStatus::Satisfied;
            for part in split_top_level(inner) {
                let status = type_transfer_status(type_transfer, part, requirement)?;
                worst = combine_status(worst, status);
            }
            return Some(worst);
        }
    }
    for container in ["Chan", "Lock"] {
        if let Some(inner) = strip_type_call(t, container) {
            let mut worst = TransferStatus::Satisfied;
            for part in split_top_level(inner) {
                let status =
                    type_transfer_status(type_transfer, part, TransferRequirement::Send)?;
                worst = combine_status(worst, status);
            }
            return Some(worst);
        }
    }
    if t.starts_with('[') && t.ends_with(']') {
        let inside = &t[1..t.len() - 1];
        if let Some((elem, _)) = split_once_top_level(inside, ';') {
            return type_transfer_status(type_transfer, elem, requirement);
        }
        return match requirement {
            TransferRequirement::Send => Some(TransferStatus::Violated),
            TransferRequirement::Sync => type_transfer_status(type_transfer, inside, requirement),
        };
    }
    if t.starts_with('(') && t.ends_with(')') {
        let mut worst = TransferStatus::Satisfied;
        for part in split_top_level(&t[1..t.len() - 1]) {
            if part.trim().is_empty() {
                continue;
            }
            let status = type_transfer_status(type_transfer, part, requirement)?;
            worst = combine_status(worst, status);
        }
        return Some(worst);
    }
    None
}

fn pkg_owner_of(func_name: &str) -> Option<&str> {
    let rest = func_name.strip_prefix("__pkg_")?;
    let (pkg, _) = rest.split_once("__")?;
    Some(pkg)
}

fn normalize_pkg_qualifiers(text: &str, owner: Option<&str>) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut idx = 0;
    while idx < bytes.len() {
        if is_ident_byte(bytes[idx]) {
            let start = idx;
            while idx < bytes.len() && is_ident_byte(bytes[idx]) {
                idx += 1;
            }
            let word = &text[start..idx];
            if let Some(rest) = word.strip_prefix("__pkg_") {
                if let Some((pkg, item)) = rest.split_once("__") {
                    if owner == Some(pkg) {
                        out.push_str(item);
                    } else {
                        out.push_str(pkg);
                        out.push('.');
                        out.push_str(item);
                    }
                    continue;
                }
            }
            out.push_str(word);
        } else {
            let ch = text[idx..].chars().next().expect("valid utf-8 boundary");
            out.push(ch);
            idx += ch.len_utf8();
        }
    }
    out
}

fn substitute_words_fixed_point(text: &str, substitutions: &BTreeMap<String, String>) -> String {
    let limit = substitutions.len().min(16) + 1;
    let mut cur = text.to_owned();
    for _ in 0..limit {
        let next = substitute_words(&cur, substitutions);
        if next == cur {
            break;
        }
        cur = next;
    }
    cur
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn substitute_words(text: &str, substitutions: &BTreeMap<String, String>) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut idx = 0;
    while idx < bytes.len() {
        if is_ident_byte(bytes[idx]) {
            let start = idx;
            while idx < bytes.len() && is_ident_byte(bytes[idx]) {
                idx += 1;
            }
            let word = &text[start..idx];
            match substitutions.get(word) {
                Some(replacement) => out.push_str(replacement),
                None => out.push_str(word),
            }
        } else {
            let ch = text[idx..].chars().next().expect("valid utf-8 boundary");
            out.push(ch);
            idx += ch.len_utf8();
        }
    }
    out
}

fn erase_type_wrapper(text: &str, wrapper: &str) -> String {
    let prefix = format!("{wrapper}<");
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find(&prefix) {
        let before_is_ident = pos > 0 && is_ident_byte(rest.as_bytes()[pos - 1]);
        if before_is_ident {
            let split = pos + prefix.len();
            out.push_str(&rest[..split]);
            rest = &rest[split..];
            continue;
        }
        out.push_str(&rest[..pos]);
        let after = &rest[pos + prefix.len()..];
        let mut depth = 1usize;
        let mut end = None;
        for (idx, ch) in after.char_indices() {
            match ch {
                '<' => depth += 1,
                '>' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(idx);
                        break;
                    }
                }
                _ => {}
            }
        }
        match end {
            Some(idx) => {
                out.push_str(&after[..idx]);
                rest = &after[idx + 1..];
            }
            None => {
                out.push_str(&rest[pos..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

fn combine_status(a: TransferStatus, b: TransferStatus) -> TransferStatus {
    if a == TransferStatus::Violated || b == TransferStatus::Violated {
        TransferStatus::Violated
    } else if a == TransferStatus::Unknown || b == TransferStatus::Unknown {
        TransferStatus::Unknown
    } else if a == TransferStatus::Required || b == TransferStatus::Required {
        TransferStatus::Required
    } else {
        TransferStatus::Satisfied
    }
}

fn strip_type_call<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let rest = text.strip_prefix(name)?;
    let rest = rest.strip_prefix('<')?;
    let rest = rest.strip_suffix('>')?;
    Some(rest)
}

fn split_top_level(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut depth = 0i32;
    for (idx, ch) in text.char_indices() {
        match ch {
            '<' | '(' | '[' => depth += 1,
            '>' | ')' | ']' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(text[start..idx].trim());
                start = idx + 1;
            }
            _ => {}
        }
    }
    parts.push(text[start..].trim());
    parts
}

fn split_once_top_level(text: &str, sep: char) -> Option<(&str, &str)> {
    let mut depth = 0i32;
    for (idx, ch) in text.char_indices() {
        match ch {
            '<' | '(' | '[' => depth += 1,
            '>' | ')' | ']' => depth -= 1,
            c if c == sep && depth == 0 => return Some((&text[..idx], &text[idx + 1..])),
            _ => {}
        }
    }
    None
}

fn json_escape_into(out: &mut String, text: &str) {
    out.push('"');
    for ch in text.chars() {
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
}

fn push_span_json(out: &mut String, span: Span) {
    out.push_str(&format!(
        "{{\"file\":{},\"start\":{},\"end\":{}}}",
        span.file, span.start, span.end
    ));
}

fn push_string_facts_json(out: &mut String, facts: &[Fact<String>]) {
    out.push('[');
    for (i, fact) in facts.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str("{\"value\":");
        json_escape_into(out, &fact.value);
        out.push_str(",\"span\":");
        push_span_json(out, fact.span);
        out.push_str(",\"certainty\":");
        json_escape_into(out, fact.certainty.as_str());
        out.push_str(",\"origin\":");
        json_escape_into(out, fact.origin.as_str());
        out.push('}');
    }
    out.push(']');
}

fn push_unique_fact<T: PartialEq>(facts: &mut Vec<Fact<T>>, fact: Fact<T>) {
    if let Some(existing) = facts.iter_mut().find(|existing| {
        existing.value == fact.value
            && existing.certainty == fact.certainty
            && existing.origin == fact.origin
    }) {
        if fact.span < existing.span {
            existing.span = fact.span;
        }
    } else {
        facts.push(fact);
    }
}

struct MirContractScan<'a> {
    module: &'a Module,
    func: &'a Function,
    contract: FunctionContract,
    field_accesses: BTreeMap<String, BTreeMap<String, Span>>,
}

impl<'a> MirContractScan<'a> {
    fn place_label(&mut self, place: &Place, span: Span) -> Option<String> {
        if place.local.index() >= self.func.param_count {
            return None;
        }
        let decl = self.func.locals.get(place.local.index())?;
        let name = if decl.name.is_empty() || decl.name == "_" {
            format!("local#{}", place.local.0)
        } else {
            decl.name.clone()
        };
        let root = format!("param:{name}");
        let mut label = root.clone();
        let mut cur_ty = &decl.ty;
        for projection in &place.projections {
            match projection {
                Projection::Deref => {
                    if let Type::Ref { inner, .. } = cur_ty {
                        cur_ty = inner;
                    }
                }
                Projection::Field(index) => {
                    let field = match cur_ty {
                        Type::Struct(sid) => self
                            .module
                            .structs
                            .get(sid.index())
                            .and_then(|def| def.fields.get(*index as usize)),
                        _ => None,
                    };
                    if let Some(field) = field {
                        label.push('.');
                        label.push_str(&field.name);
                        cur_ty = &field.ty;
                    } else {
                        label.push_str(&format!(".f{index}"));
                    }
                }
                Projection::Index(_) => {
                    label.push_str("[]");
                    match cur_ty {
                        Type::Array(elem, _) | Type::Slice { elem, .. } => cur_ty = elem,
                        _ => {}
                    }
                }
                Projection::Downcast(variant) => {
                    label.push_str(&format!(".variant{variant}"));
                }
            }
        }
        if let Some(rest) = label.strip_prefix(&format!("{root}.")) {
            if !rest.contains('.') && !rest.contains('[') {
                let entry = self
                    .field_accesses
                    .entry(root)
                    .or_default()
                    .entry(rest.to_owned())
                    .or_insert(span);
                if span < *entry {
                    *entry = span;
                }
            }
        }
        Some(label)
    }

    fn note_read(&mut self, place: &Place, span: Span) {
        if let Some(label) = self.place_label(place, span) {
            push_unique_fact(
                &mut self.contract.reads,
                Fact::proven(label, span, FactOrigin::Body),
            );
        }
    }

    fn note_write(&mut self, place: &Place, span: Span) {
        if let Some(label) = self.place_label(place, span) {
            push_unique_fact(
                &mut self.contract.writes,
                Fact::proven(label, span, FactOrigin::Body),
            );
        }
    }

    fn note_consumed(&mut self, place: &Place, span: Span) {
        if crate::verify::place_type(self.module, self.func, place)
            .is_ok_and(|(ty, _)| self.module.is_type_copy(&ty))
        {
            return;
        }
        if let Some(label) = self.place_label(place, span) {
            push_unique_fact(
                &mut self.contract.consumed,
                Fact::proven(label, span, FactOrigin::Body),
            );
        }
    }

    fn note_operand(&mut self, operand: &Operand, span: Span) {
        match operand {
            Operand::Copy(place) => self.note_read(place, span),
            Operand::Move(place) => {
                self.note_read(place, span);
                self.note_consumed(place, span);
            }
            Operand::Const(_) | Operand::FuncRef(_) => {}
        }
    }

    fn note_trap(&mut self, code: TrapCode, span: Span) {
        push_unique_fact(
            &mut self.contract.trap_behavior,
            Fact::proven(code.as_str().to_owned(), span, FactOrigin::Body),
        );
    }

    fn note_rvalue(&mut self, rvalue: &Rvalue, span: Span) {
        match rvalue {
            Rvalue::Use(operand) => self.note_operand(operand, span),
            Rvalue::Borrow { place, mutable, .. } => {
                if *mutable {
                    self.note_write(place, span);
                } else {
                    self.note_read(place, span);
                }
            }
            Rvalue::BinaryOp { op, lhs, rhs } => {
                self.note_operand(lhs, span);
                self.note_operand(rhs, span);
                match op {
                    crate::ir::BinOp::CheckedAdd
                    | crate::ir::BinOp::CheckedSub
                    | crate::ir::BinOp::CheckedMul
                    | crate::ir::BinOp::CheckedDiv
                    | crate::ir::BinOp::CheckedRem => {
                        self.note_trap(TrapCode::IntegerOverflow, span)
                    }
                    _ => {}
                }
                match op {
                    crate::ir::BinOp::CheckedDiv | crate::ir::BinOp::CheckedRem => {
                        self.note_trap(TrapCode::DivideByZero, span);
                    }
                    crate::ir::BinOp::Shl | crate::ir::BinOp::Shr => {
                        self.note_trap(TrapCode::IntegerOverflow, span);
                    }
                    _ => {}
                }
            }
            Rvalue::UnaryOp { op, operand } => {
                self.note_operand(operand, span);
                if matches!(op, crate::ir::UnOp::CheckedNeg) {
                    self.note_trap(TrapCode::IntegerOverflow, span);
                }
            }
            Rvalue::Cast { operand, .. } | Rvalue::HandleParts(operand) => self.note_operand(operand, span),
            Rvalue::Aggregate { operands, .. } => {
                for operand in operands {
                    self.note_operand(operand, span);
                }
            }
            Rvalue::EnumTag(place)
            | Rvalue::TableLen { table: place }
            | Rvalue::FreezeBuffer { table: place }
            | Rvalue::TableIntoColumns { table: place }
            | Rvalue::ColumnsLen { columns: place }
            | Rvalue::ColumnsCap { columns: place } => self.note_read(place, span),
            Rvalue::StaticBytes(_) | Rvalue::ReadGlobal(_) => {}
            Rvalue::Subslice {
                place, start, end, ..
            } => {
                self.note_read(place, span);
                self.note_operand(start, span);
                self.note_operand(end, span);
                self.note_trap(TrapCode::OutOfBounds, span);
            }
            Rvalue::SliceOffset { base, sub } => {
                self.note_read(base, span);
                self.note_read(sub, span);
                self.note_trap(TrapCode::OutOfBounds, span);
            }
            Rvalue::Len(place) => self.note_read(place, span),
            Rvalue::TableNew { capacity, .. } => self.note_operand(capacity, span),
            Rvalue::BufferView { table, .. } => self.note_read(table, span),
            Rvalue::TableContains { table, handle } => {
                self.note_read(table, span);
                self.note_operand(handle, span);
            }
            Rvalue::TableInsert { table, value } => {
                self.note_read(table, span);
                self.note_write(table, span);
                self.note_operand(value, span);
            }
            Rvalue::TableTryInsert { table, value, .. } => {
                self.note_read(table, span);
                self.note_write(table, span);
                self.note_operand(value, span);
            }
            Rvalue::TableGet { table, handle } => {
                self.note_read(table, span);
                self.note_operand(handle, span);
            }
            Rvalue::TableGetMut { table, handle } => {
                self.note_read(table, span);
                self.note_write(table, span);
                self.note_operand(handle, span);
            }
            Rvalue::TableGetAt { dense_index, .. }
            | Rvalue::TableHandleAt { dense_index, .. } => {
                self.note_operand(dense_index, span);
            }
            Rvalue::ColumnsNew { capacity, .. } => self.note_operand(capacity, span),
            Rvalue::ColumnsTryPush { columns, value, .. } => {
                self.note_read(columns, span);
                self.note_write(columns, span);
                self.note_operand(value, span);
            }
            Rvalue::ColumnsGetAt { columns, index } => {
                self.note_read(columns, span);
                self.note_operand(index, span);
            }
            Rvalue::ColumnsProject { columns, .. } => self.note_read(columns, span),
            Rvalue::ColumnsViewLen { view } | Rvalue::ColumnsViewField { view, .. } => {
                self.note_read(view, span)
            }
            Rvalue::ColumnsIntoTable { columns, .. } => self.note_read(columns, span),
            Rvalue::Alloc { count, .. } => self.note_operand(count, span),
        }
    }

    fn note_statement(&mut self, statement: &Statement) {
        match statement {
            Statement::Assign {
                place,
                rvalue,
                span,
            } => {
                self.note_write(place, *span);
                self.note_rvalue(rvalue, *span);
            }
            Statement::WriteGlobal { value, span, .. } => self.note_operand(value, *span),
            Statement::TableReserve {
                table,
                additional,
                span,
            } => {
                self.note_read(table, *span);
                self.note_write(table, *span);
                self.note_operand(additional, *span);
            }
            Statement::TableSet {
                table,
                handle,
                value,
                span,
            } => {
                self.note_read(table, *span);
                self.note_write(table, *span);
                self.note_operand(handle, *span);
                self.note_operand(value, *span);
            }
            Statement::TableSetAt {
                table,
                dense_index,
                value,
                span,
            } => {
                self.note_read(table, *span);
                self.note_write(table, *span);
                self.note_operand(dense_index, *span);
                self.note_operand(value, *span);
            }
            Statement::TableRemove {
                table,
                handle,
                dst,
                span,
            }
            | Statement::TableSwapRemove {
                table,
                handle,
                dst,
                span,
            } => {
                self.note_read(table, *span);
                self.note_write(table, *span);
                self.note_operand(handle, *span);
                if let Some(dst) = dst {
                    self.note_write(dst, *span);
                }
            }
            Statement::TableTake {
                table,
                handle,
                dst,
                span,
                ..
            } => {
                self.note_read(table, *span);
                self.note_write(table, *span);
                self.note_operand(handle, *span);
                self.note_write(dst, *span);
            }
            Statement::TableRetainMut {
                table,
                extra_args,
                span,
                ..
            } => {
                self.note_read(table, *span);
                self.note_write(table, *span);
                for arg in extra_args {
                    self.note_operand(arg, *span);
                }
            }
            Statement::TablePairMut {
                table,
                handle_a,
                handle_b,
                extra_args,
                span,
                ..
            } => {
                self.note_read(table, *span);
                self.note_write(table, *span);
                self.note_operand(handle_a, *span);
                self.note_operand(handle_b, *span);
                for arg in extra_args {
                    self.note_operand(arg, *span);
                }
            }
            Statement::TableForEachPairMut {
                table,
                extra_args,
                span,
                ..
            } => {
                self.note_read(table, *span);
                self.note_write(table, *span);
                for arg in extra_args {
                    self.note_operand(arg, *span);
                }
            }
            Statement::ColumnsReserve {
                columns,
                additional,
                span,
            } => {
                self.note_read(columns, *span);
                self.note_write(columns, *span);
                self.note_operand(additional, *span);
            }
            Statement::ColumnsClear { columns, span } => {
                self.note_read(columns, *span);
                self.note_write(columns, *span);
            }
            Statement::ColumnsPush {
                columns,
                value,
                span,
            } => {
                self.note_read(columns, *span);
                self.note_write(columns, *span);
                self.note_operand(value, *span);
            }
            Statement::ColumnsSetAt {
                columns,
                index,
                value,
                span,
            } => {
                self.note_read(columns, *span);
                self.note_write(columns, *span);
                self.note_operand(index, *span);
                self.note_operand(value, *span);
            }
            Statement::ColumnsPop { columns, dst, span } => {
                self.note_read(columns, *span);
                self.note_write(columns, *span);
                if let Some(dst) = dst {
                    self.note_write(dst, *span);
                }
            }
            Statement::ColumnsRemove {
                columns,
                index,
                dst,
                span,
            }
            | Statement::ColumnsSwapRemove {
                columns,
                index,
                dst,
                span,
            } => {
                self.note_read(columns, *span);
                self.note_write(columns, *span);
                self.note_operand(index, *span);
                if let Some(dst) = dst {
                    self.note_write(dst, *span);
                }
            }
            Statement::ColumnsRetainMut {
                columns,
                extra_args,
                span,
                ..
            } => {
                self.note_read(columns, *span);
                self.note_write(columns, *span);
                for arg in extra_args {
                    self.note_operand(arg, *span);
                }
            }
            Statement::ColumnsWithAt {
                columns,
                index,
                extra_args,
                dst,
                span,
                ..
            } => {
                self.note_read(columns, *span);
                self.note_write(columns, *span);
                self.note_operand(index, *span);
                for arg in extra_args {
                    self.note_operand(arg, *span);
                }
                if let Some(dst) = dst {
                    self.note_write(dst, *span);
                }
            }
            Statement::Swap { a, b, span } => {
                self.note_read(a, *span);
                self.note_read(b, *span);
                self.note_write(a, *span);
                self.note_write(b, *span);
            }
            Statement::CapabilityCall {
                cap,
                method,
                args,
                dst,
                span,
            } => {
                push_unique_fact(
                    &mut self.contract.effects,
                    Fact::proven(cap.clone(), *span, FactOrigin::Body),
                );
                if capability_method_may_suspend(method) {
                    self.contract.possible_suspension = Fact::proven(
                        SuspensionFact::MaySuspend,
                        *span,
                        FactOrigin::Body,
                    );
                }
                for arg in args {
                    self.note_operand(arg, *span);
                }
                if let Some(dst) = dst {
                    self.note_write(dst, *span);
                }
            }
            Statement::Print { value, span, .. } => {
                if let Some(value) = value {
                    self.note_operand(value, *span);
                }
                push_unique_fact(
                    &mut self.contract.effects,
                    Fact::proven("io".to_owned(), *span, FactOrigin::Body),
                );
            }
            Statement::Drop { place, span } => self.note_read(place, *span),
            Statement::StorageLive { .. } | Statement::StorageDead { .. } | Statement::Nop { .. } => {}
            Statement::Assert { cond, code, span } => {
                self.note_operand(cond, *span);
                self.note_trap(*code, *span);
            }
        }
    }
}

fn capability_method_may_suspend(method: &str) -> bool {
    matches!(
        method,
        "recv"
            | "send"
            | "recv_wait"
            | "send_wait"
            | "wait"
            | "wait_event"
            | "join"
            | "sleep"
            | "acquire"
            | "lock"
            | "with"
    ) || method.contains("recv")
        || method.contains("wait")
        || method.contains("sleep")
}

fn intrinsic_may_suspend(intrinsic: &MirIntrinsic) -> bool {
    matches!(
        intrinsic,
        MirIntrinsic::ChanRecv { .. }
            | MirIntrinsic::ChanSend { .. }
            | MirIntrinsic::ChanRecvWait { .. }
            | MirIntrinsic::ChanSendWait { .. }
            | MirIntrinsic::ChanSelectWait
            | MirIntrinsic::NetWait { .. }
            | MirIntrinsic::LockAcquire
            | MirIntrinsic::LockWith { .. }
            | MirIntrinsic::TaskScopeRun { .. }
            | MirIntrinsic::TaskScopeJoin
            | MirIntrinsic::TaskScopeNew
            | MirIntrinsic::TaskSpawn { .. }
            | MirIntrinsic::ParForReduce { .. }
    )
}

fn mir_transfer_status(
    module: &Module,
    ty: &Type,
    requirement: TransferRequirement,
) -> TransferStatus {
    fn check(
        module: &Module,
        ty: &Type,
        requirement: TransferRequirement,
        seen: &mut Vec<(Type, TransferRequirement)>,
    ) -> bool {
        if seen.iter().any(|(seen_ty, seen_req)| seen_ty == ty && *seen_req == requirement) {
            return true;
        }
        seen.push((ty.clone(), requirement));
        let ok = match ty {
            Type::Unit | Type::Bool | Type::I32 | Type::I64 | Type::U32 | Type::U64
            | Type::F32 | Type::F64 | Type::Vec2 | Type::Vec3 | Type::Vec4 | Type::Mat4 => true,
            Type::Func(_) => false,
            Type::Ref { mutable, inner } => {
                requirement == TransferRequirement::Sync
                    && !*mutable
                    && check(module, inner, requirement, seen)
            }
            Type::Slice { mutable, elem } => {
                requirement == TransferRequirement::Sync
                    && !*mutable
                    && check(module, elem, requirement, seen)
            }
            Type::ColumnsView { mutable, .. } => {
                requirement == TransferRequirement::Sync && !*mutable
            }
            Type::Tuple(items) => items.iter().all(|ty| check(module, ty, requirement, seen)),
            Type::Array(inner, _) => check(module, inner, requirement, seen),
            Type::Struct(id) => {
                if module.linear_structs.contains(id) {
                    false
                } else {
                    module.structs.get(id.index()).is_some_and(|def| {
                        def.fields
                            .iter()
                            .all(|field| check(module, &field.ty, requirement, seen))
                    })
                }
            }
            Type::Enum(id) => {
                if module.linear_enums.contains(id) {
                    false
                } else {
                    module.enums.get(id.index()).is_some_and(|def| {
                        def.variants.iter().all(|variant| {
                            variant
                                .payload
                                .iter()
                                .all(|ty| check(module, ty, requirement, seen))
                        })
                    })
                }
            }
            Type::Table(elem) | Type::Columns(elem) => module
                .table_types
                .get(elem.index())
                .is_some_and(|def| check(module, &def.elem_ty, requirement, seen)),
            Type::Handle(table) => module
                .tables
                .get(table.index())
                .and_then(|def| module.table_types.get(def.elem_type.index()))
                .is_some_and(|def| check(module, &def.elem_ty, requirement, seen)),
        };
        seen.pop();
        ok
    }
    let mut seen = Vec::new();
    if check(module, ty, requirement, &mut seen) {
        TransferStatus::Satisfied
    } else {
        TransferStatus::Violated
    }
}

fn mir_direct_contract(module: &Module, func: &Function) -> FunctionContract {
    let visibility = if func.is_pub {
        ContractVisibility::Public
    } else {
        ContractVisibility::Private
    };
    let mut contract = FunctionContract::new(func.name.clone(), visibility, func.span);
    contract.allocation = Fact::proven(AllocationFact::NoAlloc, func.span, FactOrigin::Body);
    contract.possible_suspension =
        Fact::proven(SuspensionFact::NoSuspend, func.span, FactOrigin::Body);

    for cap in &func.needs.caps {
        push_unique_fact(
            &mut contract.effects,
            Fact::proven(cap.clone(), func.span, FactOrigin::Declared),
        );
    }
    if func.is_no_alloc {
        push_unique_fact(
            &mut contract.effects,
            Fact::proven("@no_alloc".to_owned(), func.span, FactOrigin::Declared),
        );
    }

    for (index, decl) in func.param_locals().iter().enumerate() {
        if func.param_takes.get(index) == Some(&true) {
            push_unique_fact(
                &mut contract.consumed,
                Fact::proven(format!("param:{}", decl.name), decl.span, FactOrigin::Declared),
            );
        }
    }

    if func.return_loan_shared_mask != 0 || func.return_loan_mut_mask != 0 {
        for (index, param) in func.param_locals().iter().enumerate() {
            if index < 64 && (func.return_loan_shared_mask & (1u64 << index)) != 0 {
                push_unique_fact(
                    &mut contract.escaping_origins,
                    Fact::proven(
                        format!("return<-param:{}:shared", param.name),
                        func.span,
                        FactOrigin::Body,
                    ),
                );
            }
            if index < 64 && (func.return_loan_mut_mask & (1u64 << index)) != 0 {
                push_unique_fact(
                    &mut contract.escaping_origins,
                    Fact::proven(
                        format!("return<-param:{}:mut", param.name),
                        func.span,
                        FactOrigin::Body,
                    ),
                );
            }
        }
    }

    if let Some(intrinsic) = &func.intrinsic {
        if intrinsic_may_suspend(intrinsic) {
            contract.possible_suspension =
                Fact::proven(SuspensionFact::MaySuspend, func.span, FactOrigin::Body);
        }
        match intrinsic {
            MirIntrinsic::SharedNew { .. }
            | MirIntrinsic::SharedClone { .. }
            | MirIntrinsic::SharedGet { .. }
            | MirIntrinsic::SharedRefCount { .. }
            | MirIntrinsic::SharedDrop { .. }
            | MirIntrinsic::WeakDowngrade { .. }
            | MirIntrinsic::WeakClone { .. }
            | MirIntrinsic::WeakUpgrade { .. }
            | MirIntrinsic::WeakStrongCount { .. }
            | MirIntrinsic::WeakWeakCount { .. }
            | MirIntrinsic::WeakDrop { .. }
            | MirIntrinsic::FatPtrMake { owned: true, .. }
            | MirIntrinsic::AtomicU64New
            | MirIntrinsic::AtomicBoolNew
            | MirIntrinsic::ChanNew { .. }
            | MirIntrinsic::ChanNewRendezvous { .. }
            | MirIntrinsic::LockNew { .. }
            | MirIntrinsic::TaskScopeRun { .. }
            | MirIntrinsic::TaskScopeNew
            | MirIntrinsic::TaskSpawn { .. }
            | MirIntrinsic::TaskScopeJoin
            | MirIntrinsic::ParForReduce { .. } => {
                contract.allocation =
                    Fact::proven(AllocationFact::MayAlloc, func.span, FactOrigin::Body);
            }
            MirIntrinsic::ExternCall { .. } => {
                contract.allocation =
                    Fact::unknown(AllocationFact::Unknown, func.span, FactOrigin::Unknown);
                contract.possible_suspension =
                    Fact::unknown(SuspensionFact::Unknown, func.span, FactOrigin::Unknown);
                push_unique_fact(
                    &mut contract.trap_behavior,
                    Fact::unknown("unknown".to_owned(), func.span, FactOrigin::Unknown),
                );
                push_unique_fact(
                    &mut contract.writes,
                    Fact::unknown("unknown".to_owned(), func.span, FactOrigin::Unknown),
                );
                push_unique_fact(
                    &mut contract.effects,
                    Fact::unknown("unknown".to_owned(), func.span, FactOrigin::Unknown),
                );
            }
            _ => {}
        }
    }
    if func.extern_c.is_some() {
        contract.allocation =
            Fact::unknown(AllocationFact::Unknown, func.span, FactOrigin::Unknown);
        contract.possible_suspension =
            Fact::unknown(SuspensionFact::Unknown, func.span, FactOrigin::Unknown);
        push_unique_fact(
            &mut contract.trap_behavior,
            Fact::unknown("unknown".to_owned(), func.span, FactOrigin::Unknown),
        );
        push_unique_fact(
            &mut contract.writes,
            Fact::unknown("unknown".to_owned(), func.span, FactOrigin::Unknown),
        );
        push_unique_fact(
            &mut contract.effects,
            Fact::unknown("unknown".to_owned(), func.span, FactOrigin::Unknown),
        );
    }

    let mut scan = MirContractScan {
        module,
        func,
        contract,
        field_accesses: BTreeMap::new(),
    };
    for block in &func.blocks {
        for statement in &block.stmts {
            scan.note_statement(statement);
        }
        match &block.terminator {
            Terminator::Branch { cond, span, .. } => scan.note_operand(cond, *span),
            Terminator::SwitchInt { discr, span, .. } => scan.note_operand(discr, *span),
            Terminator::Call {
                callee,
                args,
                dst,
                span,
                ..
            } => {
                scan.note_operand(callee, *span);
                for arg in args {
                    scan.note_operand(arg, *span);
                }
                if let Some(dst) = dst {
                    scan.note_write(dst, *span);
                }
            }
            Terminator::Return { value, span } => scan.note_operand(value, *span),
            Terminator::Trap { code, span } => scan.note_trap(*code, *span),
            Terminator::Unreachable { span } => scan.note_trap(TrapCode::Unreachable, *span),
            Terminator::Goto(_) => {}
        }
    }
    let mut contract = scan.contract;
    for (root, fields) in &scan.field_accesses {
        let entries: Vec<(&String, &Span)> = fields.iter().collect();
        for (i, (left, left_span)) in entries.iter().enumerate() {
            for (right, _) in entries.iter().skip(i + 1) {
                if left == right {
                    continue;
                }
                let mut pair = [left.as_str(), right.as_str()];
                pair.sort_unstable();
                push_unique_fact(
                    &mut contract.disjointness,
                    Fact::proven(
                        DisjointFact {
                            left: format!("{root}.{}", pair[0]),
                            right: format!("{root}.{}", pair[1]),
                        },
                        **left_span,
                        FactOrigin::Body,
                    ),
                );
            }
        }
    }

    if matches!(contract.allocation.value, AllocationFact::NoAlloc) {
        let mut allocating_span = None;
        let mut unknown_span = None;
        for path in crate::no_alloc::allocation_paths(module, func) {
            let span = path
                .hops
                .last()
                .map_or(func.span, |(_, span)| if span.is_synthetic() { func.span } else { *span });
            match path.kind {
                "IndirectCall" | "ForeignCall" | "ProviderCall" => {
                    unknown_span.get_or_insert(span);
                }
                _ => {
                    allocating_span.get_or_insert(span);
                    break;
                }
            }
        }
        if let Some(span) = allocating_span {
            contract.allocation =
                Fact::proven(AllocationFact::MayAlloc, span, FactOrigin::Body);
        } else if let Some(span) = unknown_span {
            contract.allocation =
                Fact::unknown(AllocationFact::Unknown, span, FactOrigin::Unknown);
        }
    }

    if !func.carried_transfer.is_empty() {
        for carried in &func.carried_transfer {
            let mut fact = carried.clone();
            // Lowering preserves source obligations across type erasure, while MIR
            // still overrides any false `Satisfied` when it can directly prove a violation.
            let subject_ty = if fact.value.subject == "return" {
                Some(&func.ret_ty)
            } else {
                fact.value.subject.strip_prefix("param:").and_then(|name| {
                    func.param_locals()
                        .iter()
                        .find(|decl| decl.name == name)
                        .map(|decl| match &decl.ty {
                            // Unwrap calling-convention refs added for `mut` or by-ref reads.
                            Type::Ref { inner, .. } => inner.as_ref(),
                            other => other,
                        })
                })
            };
            if let Some(ty) = subject_ty {
                if fact.value.status == TransferStatus::Satisfied
                    && mir_transfer_status(module, ty, fact.value.requirement)
                        == TransferStatus::Violated
                {
                    fact.value.status = TransferStatus::Violated;
                }
            }
            push_unique_fact(&mut contract.transfer_obligations, fact);
        }
    } else {
        for index in 0..func.param_count.min(64) {
            let local = LocalId(index as u32);
            let decl = &func.locals[local.index()];
            for requirement in [TransferRequirement::Send, TransferRequirement::Sync] {
                let status = mir_transfer_status(module, &decl.ty, requirement);
                push_unique_fact(
                    &mut contract.transfer_obligations,
                    Fact::proven(
                        TransferObligation {
                            subject: format!("param:{}", decl.name),
                            requirement,
                            status,
                            detail: format!("{:?}", decl.ty),
                        },
                        decl.span,
                        FactOrigin::Body,
                    ),
                );
            }
        }
        for requirement in [TransferRequirement::Send, TransferRequirement::Sync] {
            let status = mir_transfer_status(module, &func.ret_ty, requirement);
            push_unique_fact(
                &mut contract.transfer_obligations,
                Fact::proven(
                    TransferObligation {
                        subject: "return".to_owned(),
                        requirement,
                        status,
                        detail: format!("{:?}", func.ret_ty),
                    },
                    func.span,
                    FactOrigin::Body,
                ),
            );
        }
    }

    if module.target.is_some() || module.declared_targets.is_some() {
        let declared = module.declared_targets.as_deref();
        let native_only = func.extern_c.is_some()
            || matches!(func.intrinsic, Some(MirIntrinsic::ExternCall { .. }));
        for label in ["native", "web"] {
            let in_manifest = match declared {
                None => true,
                Some(targets) => targets.iter().any(|t| t == label),
            };
            let available = in_manifest && !(native_only && label == "web");
            push_unique_fact(
                &mut contract.target_availability,
                Fact::proven(
                    TargetFact {
                        target: label.to_owned(),
                        available,
                    },
                    func.span,
                    FactOrigin::Declared,
                ),
            );
        }
    }

    if contract.trap_behavior.is_empty() {
        push_unique_fact(
            &mut contract.trap_behavior,
            Fact::proven("none".to_owned(), func.span, FactOrigin::Body),
        );
    }
    contract.canonicalize();
    contract
}

type MirCallEdges = BTreeMap<FuncId, (Vec<(FuncId, Span)>, Vec<Span>)>;

/// Infer the MIR-backed semantic contract for every function in `module`.
pub fn infer_mir_contracts(module: &Module) -> BTreeMap<FuncId, FunctionContract> {
    let mut contracts: BTreeMap<FuncId, FunctionContract> = module
        .functions
        .iter()
        .map(|func| (func.id, mir_direct_contract(module, func)))
        .collect();

    let direct: MirCallEdges = module
        .functions
        .iter()
        .map(|func| {
            let (direct, indirect) = crate::no_alloc::callees_of(func);
            (func.id, (direct, indirect))
        })
        .collect();

    let limit = module.functions.len().max(1) + 2;
    let mut converged = false;
    for _ in 0..limit {
        let snapshot = contracts.clone();
        for func in &module.functions {
            let Some(contract) = contracts.get_mut(&func.id) else {
                continue;
            };
            let Some((calls, indirect)) = direct.get(&func.id) else {
                continue;
            };
            if let Some(span) = indirect.first().copied() {
                if contract.allocation.value != AllocationFact::MayAlloc
                    && contract.allocation.value != AllocationFact::Unknown
                {
                    contract.allocation =
                        Fact::unknown(AllocationFact::Unknown, span, FactOrigin::Unknown);
                }
                if contract.possible_suspension.value == SuspensionFact::NoSuspend {
                    contract.possible_suspension =
                        Fact::unknown(SuspensionFact::Unknown, span, FactOrigin::Unknown);
                }
                if !contract
                    .trap_behavior
                    .iter()
                    .any(|fact| fact.value == "unknown" && fact.certainty == Certainty::Unknown)
                {
                    contract.trap_behavior.retain(|fact| fact.value != "none");
                    push_unique_fact(
                        &mut contract.trap_behavior,
                        Fact::unknown("unknown".to_owned(), span, FactOrigin::Unknown),
                    );
                }
                if !contract
                    .writes
                    .iter()
                    .any(|fact| fact.value == "unknown" && fact.certainty == Certainty::Unknown)
                {
                    push_unique_fact(
                        &mut contract.writes,
                        Fact::unknown("unknown".to_owned(), span, FactOrigin::Unknown),
                    );
                }
                if !contract
                    .effects
                    .iter()
                    .any(|fact| fact.value == "unknown" && fact.certainty == Certainty::Unknown)
                {
                    push_unique_fact(
                        &mut contract.effects,
                        Fact::unknown("unknown".to_owned(), span, FactOrigin::Unknown),
                    );
                }
            }
            for &(callee, call_span) in calls {
                let Some(callee_contract) = snapshot.get(&callee) else {
                    continue;
                };
                for fact in &callee_contract.effects {
                    // `@no_alloc` is a function-local contract attribute, never a transitive effect.
                    if fact.value == "@no_alloc" {
                        continue;
                    }
                    if fact.certainty == Certainty::Unknown {
                        if !contract.effects.iter().any(|existing| {
                            existing.value == "unknown" && existing.certainty == Certainty::Unknown
                        }) {
                            push_unique_fact(
                                &mut contract.effects,
                                Fact::unknown("unknown".to_owned(), call_span, FactOrigin::CallSummary),
                            );
                        }
                        continue;
                    }
                    if !contract.effects.iter().any(|existing| {
                        existing.value == fact.value && existing.certainty != Certainty::Unknown
                    }) {
                        let mut propagated = fact.clone();
                        propagated.span = call_span;
                        if propagated.certainty == Certainty::Proven {
                            propagated.certainty = Certainty::Inferred;
                        }
                        propagated.origin = FactOrigin::CallSummary;
                        contract.effects.push(propagated);
                    }
                }
                for fact in &callee_contract.writes {
                    if fact.certainty == Certainty::Unknown
                        && !contract.writes.iter().any(|existing| {
                            existing.value == "unknown" && existing.certainty == Certainty::Unknown
                        })
                    {
                        push_unique_fact(
                            &mut contract.writes,
                            Fact::unknown("unknown".to_owned(), call_span, FactOrigin::CallSummary),
                        );
                    }
                }
                let alloc = &callee_contract.allocation;
                match alloc.value {
                    AllocationFact::MayAlloc
                        if contract.allocation.value != AllocationFact::MayAlloc =>
                    {
                        contract.allocation = Fact {
                            value: AllocationFact::MayAlloc,
                            span: call_span,
                            certainty: if alloc.certainty == Certainty::Proven {
                                Certainty::Inferred
                            } else {
                                alloc.certainty
                            },
                            origin: FactOrigin::CallSummary,
                        };
                        }
                    AllocationFact::Unknown
                        if contract.allocation.value == AllocationFact::NoAlloc =>
                    {
                        contract.allocation = Fact {
                            value: AllocationFact::Unknown,
                            span: call_span,
                            certainty: Certainty::Unknown,
                            origin: FactOrigin::CallSummary,
                        };
                        }
                    _ => {}
                }
                let susp = &callee_contract.possible_suspension;
                match susp.value {
                    SuspensionFact::MaySuspend
                        if contract.possible_suspension.value != SuspensionFact::MaySuspend =>
                    {
                        contract.possible_suspension = Fact {
                            value: SuspensionFact::MaySuspend,
                            span: call_span,
                            certainty: if susp.certainty == Certainty::Proven {
                                Certainty::Inferred
                            } else {
                                susp.certainty
                            },
                            origin: FactOrigin::CallSummary,
                        };
                        }
                    SuspensionFact::Unknown
                        if contract.possible_suspension.value == SuspensionFact::NoSuspend =>
                    {
                        contract.possible_suspension = Fact {
                            value: SuspensionFact::Unknown,
                            span: call_span,
                            certainty: Certainty::Unknown,
                            origin: FactOrigin::CallSummary,
                        };
                        }
                    _ => {}
                }
                for fact in &callee_contract.trap_behavior {
                    if fact.value == "none" {
                        continue;
                    }
                    if fact.certainty == Certainty::Unknown {
                        if !contract.trap_behavior.iter().any(|existing| {
                            existing.value == "unknown" && existing.certainty == Certainty::Unknown
                        }) {
                            contract.trap_behavior.retain(|existing| existing.value != "none");
                            push_unique_fact(
                                &mut contract.trap_behavior,
                                Fact::unknown("unknown".to_owned(), call_span, FactOrigin::CallSummary),
                            );
                        }
                        continue;
                    }
                    if !contract.trap_behavior.iter().any(|existing| {
                        existing.value == fact.value && existing.certainty == fact.certainty
                    }) {
                        let mut propagated = fact.clone();
                        propagated.span = call_span;
                        if propagated.certainty == Certainty::Proven {
                            propagated.certainty = Certainty::Inferred;
                        }
                        propagated.origin = FactOrigin::CallSummary;
                        contract.trap_behavior.push(propagated);
                    }
                }
            }
            if !contract.trap_behavior.is_empty() {
                let only_none = contract
                    .trap_behavior
                    .iter()
                    .all(|fact| fact.value == "none");
                if !only_none {
                    contract.trap_behavior.retain(|fact| fact.value != "none");
                }
            }
        }
        for contract in contracts.values_mut() {
            contract.canonicalize();
        }
        if contracts == snapshot {
            converged = true;
            break;
        }
    }
    if !converged {
        for contract in contracts.values_mut() {
            contract.allocation =
                Fact::unknown(AllocationFact::Unknown, contract.allocation.span, FactOrigin::Unknown);
            contract.possible_suspension = Fact::unknown(
                SuspensionFact::Unknown,
                contract.possible_suspension.span,
                FactOrigin::Unknown,
            );
            let span = contract.allocation.span;
            contract.trap_behavior.retain(|fact| fact.value != "none");
            push_unique_fact(
                &mut contract.trap_behavior,
                Fact::unknown("unknown".to_owned(), span, FactOrigin::Unknown),
            );
            push_unique_fact(
                &mut contract.effects,
                Fact::unknown("unknown".to_owned(), span, FactOrigin::Unknown),
            );
            push_unique_fact(
                &mut contract.writes,
                Fact::unknown("unknown".to_owned(), span, FactOrigin::Unknown),
            );
            contract.canonicalize();
        }
    }
    contracts
}

/// Infer the MIR-backed semantic contract for one function.
pub fn infer_mir_contract(module: &Module, func: &Function) -> FunctionContract {
    infer_mir_contracts(module)
        .remove(&func.id)
        .unwrap_or_else(|| mir_direct_contract(module, func))
}

fn check_contract_fact_set<T: PartialEq + Clone + std::fmt::Debug>(
    field: &str,
    declared: &[Fact<T>],
    inferred: &[Fact<T>],
    func: &str,
    span: Span,
    diagnostics: &mut Vec<MirDiagnostic>,
) {
    for fact in declared {
        if fact.certainty == Certainty::Unknown {
            continue;
        }
        if !inferred
            .iter()
            .any(|actual| actual.value == fact.value && actual.certainty != Certainty::Unknown)
        {
            diagnostics.push(
                MirDiagnostic::error(
                    "E_CONTRACT_MISMATCH",
                    format!(
                        "declared {field} fact {:?} for `{func}` is not established by MIR",
                        fact.value
                    ),
                    if fact.span.is_synthetic() { span } else { fact.span },
                )
                .with_func(func)
                .with_secondary(span, "function body"),
            );
        }
    }
    for fact in inferred {
        if fact.certainty == Certainty::Unknown {
            continue;
        }
        if !declared.iter().any(|claimed| {
            claimed.certainty != Certainty::Unknown && claimed.value == fact.value
        }) {
            diagnostics.push(
                MirDiagnostic::error(
                    "E_CONTRACT_UNDERAPPROX",
                    format!(
                        "declared contract for `{func}` omits MIR-proven {field} fact {:?}",
                        fact.value
                    ),
                    span,
                )
                .with_func(func)
                .with_secondary(fact.span, format!("{field} established here")),
            );
        }
    }
}

/// Independently verify declared function contracts against the MIR body and
/// call graph. A mutated or under-approximated declared fact fails here even
/// when the source checker accepted the program.
pub fn verify_semantic_contracts(
    module: &Module,
    declared: &[FunctionContract],
) -> Result<(), Vec<MirDiagnostic>> {
    let inferred = infer_mir_contracts(module);
    let mut diagnostics = Vec::new();
    for contract in declared {
        let exact = module.func_by_name(&contract.function);
        let suffix = format!("__{}", contract.function);
        let func = exact.or_else(|| {
            let mut matches = module
                .functions
                .iter()
                .filter(|func| func.name.ends_with(&suffix));
            let first = matches.next()?;
            matches.next().is_none().then_some(first)
        });
        let Some(func) = func else {
            diagnostics.push(MirDiagnostic::error(
                "E_CONTRACT_TARGET",
                format!(
                    "declared contract for `{}` has no MIR function",
                    contract.function
                ),
                contract.allocation.span,
            ));
            continue;
        };
        if contract.version != SEMANTIC_CONTRACT_VERSION {
            diagnostics.push(MirDiagnostic::error(
                "E_CONTRACT_VERSION",
                format!(
                    "unsupported semantic contract version {} for `{}`",
                    contract.version, contract.function
                ),
                func.span,
            ));
            continue;
        }
        let Some(actual) = inferred.get(&func.id) else {
            continue;
        };
        check_contract_fact_set(
            "reads",
            &contract.reads,
            &actual.reads,
            &contract.function,
            func.span,
            &mut diagnostics,
        );
        check_contract_fact_set(
            "writes",
            &contract.writes,
            &actual.writes,
            &contract.function,
            func.span,
            &mut diagnostics,
        );
        check_contract_fact_set(
            "consumed",
            &contract.consumed,
            &actual.consumed,
            &contract.function,
            func.span,
            &mut diagnostics,
        );
        check_contract_fact_set(
            "escaping_origins",
            &contract.escaping_origins,
            &actual.escaping_origins,
            &contract.function,
            func.span,
            &mut diagnostics,
        );
        check_contract_fact_set(
            "disjointness",
            &contract.disjointness,
            &actual.disjointness,
            &contract.function,
            func.span,
            &mut diagnostics,
        );
        check_contract_fact_set(
            "effects",
            &contract.effects,
            &actual.effects,
            &contract.function,
            func.span,
            &mut diagnostics,
        );
        check_contract_fact_set(
            "trap_behavior",
            &contract.trap_behavior,
            &actual.trap_behavior,
            &contract.function,
            func.span,
            &mut diagnostics,
        );
        let owner = pkg_owner_of(&func.name);
        let normalized_declared_transfer: Vec<Fact<TransferObligation>> = contract
            .transfer_obligations
            .iter()
            .cloned()
            .map(|mut fact| {
                fact.value.detail = normalize_pkg_qualifiers(&fact.value.detail, owner);
                fact
            })
            .collect();
        let normalized_actual_transfer: Vec<Fact<TransferObligation>> = actual
            .transfer_obligations
            .iter()
            .cloned()
            .map(|mut fact| {
                fact.value.detail = normalize_pkg_qualifiers(&fact.value.detail, owner);
                fact
            })
            .collect();
        check_contract_fact_set(
            "transfer_obligations",
            &normalized_declared_transfer,
            &normalized_actual_transfer,
            &contract.function,
            func.span,
            &mut diagnostics,
        );
        if contract.allocation.certainty == Certainty::Unknown {
            if actual.allocation.certainty != Certainty::Unknown
                && actual.allocation.value == AllocationFact::MayAlloc
            {
                diagnostics.push(
                    MirDiagnostic::error(
                        "E_CONTRACT_UNDERAPPROX",
                        format!(
                            "declared allocation `unknown` for `{}` hides MIR-proven `may_alloc`",
                            contract.function
                        ),
                        contract.allocation.span,
                    )
                    .with_func(&contract.function),
                );
            }
        } else if contract.allocation.value != actual.allocation.value {
            diagnostics.push(
                MirDiagnostic::error(
                    "E_CONTRACT_MISMATCH",
                    format!(
                        "declared allocation `{}` for `{}` disagrees with MIR `{}`",
                        contract.allocation.value.as_str(),
                        contract.function,
                        actual.allocation.value.as_str()
                    ),
                    contract.allocation.span,
                )
                .with_func(&contract.function),
            );
        }
        if contract.possible_suspension.certainty == Certainty::Unknown {
            if actual.possible_suspension.certainty != Certainty::Unknown
                && actual.possible_suspension.value == SuspensionFact::MaySuspend
            {
                diagnostics.push(
                    MirDiagnostic::error(
                        "E_CONTRACT_UNDERAPPROX",
                        format!(
                            "declared suspension `unknown` for `{}` hides MIR-proven `may_suspend`",
                            contract.function
                        ),
                        contract.possible_suspension.span,
                    )
                    .with_func(&contract.function),
                );
            }
        } else if contract.possible_suspension.value != actual.possible_suspension.value {
            diagnostics.push(
                MirDiagnostic::error(
                    "E_CONTRACT_MISMATCH",
                    format!(
                        "declared suspension `{}` for `{}` disagrees with MIR `{}`",
                        contract.possible_suspension.value.as_str(),
                        contract.function,
                        actual.possible_suspension.value.as_str()
                    ),
                    contract.possible_suspension.span,
                )
                .with_func(&contract.function),
            );
        }
        let mut seen_targets = BTreeSet::new();
        for fact in &contract.target_availability {
            if fact.value.target.is_empty()
                || !matches!(fact.value.target.as_str(), "native" | "web")
                || !seen_targets.insert(fact.value.target.as_str())
            {
                diagnostics.push(
                    MirDiagnostic::error(
                        "E_CONTRACT_MISMATCH",
                        format!(
                            "invalid or duplicate target label `{}` in contract for `{}`",
                            fact.value.target, contract.function
                        ),
                        fact.span,
                    )
                    .with_func(&contract.function),
                );
            }
        }
        if module.target.is_some() || module.declared_targets.is_some() {
            check_contract_fact_set(
                "target_availability",
                &contract.target_availability,
                &actual.target_availability,
                &contract.function,
                func.span,
                &mut diagnostics,
            );
        }
        for fact in &contract.type_transfer {
            let declared_name = normalize_pkg_qualifiers(&fact.value.name, owner);
            if let Some(expected) = module.carried_type_transfer.iter().find(|entry| {
                normalize_pkg_qualifiers(&entry.value.name, owner) == declared_name
                    && entry.value.requirement == fact.value.requirement
            }) {
                if expected.value.status != fact.value.status {
                    diagnostics.push(
                        MirDiagnostic::error(
                            "E_CONTRACT_MISMATCH",
                            format!(
                                "declared type_transfer for `{}` claims {} {}, contradicting source/erased obligation `{}`",
                                fact.value.name,
                                fact.value.requirement.as_str(),
                                fact.value.status.as_str(),
                                expected.value.status.as_str(),
                            ),
                            if fact.span.is_synthetic() { func.span } else { fact.span },
                        )
                        .with_func(&contract.function),
                    );
                }
                continue;
            }
            if fact.value.status != TransferStatus::Satisfied {
                continue;
            }
            let mir_violated = module
                .structs
                .iter()
                .find(|def| def.name == fact.value.name || def.name.ends_with(&format!("__{}", fact.value.name)))
                .is_some_and(|def| {
                    mir_transfer_status(module, &Type::Struct(def.id), fact.value.requirement)
                        == TransferStatus::Violated
                })
                || module
                    .enums
                    .iter()
                    .find(|def| def.name == fact.value.name || def.name.ends_with(&format!("__{}", fact.value.name)))
                    .is_some_and(|def| {
                        mir_transfer_status(module, &Type::Enum(def.id), fact.value.requirement)
                            == TransferStatus::Violated
                    });
            if mir_violated {
                diagnostics.push(
                    MirDiagnostic::error(
                        "E_CONTRACT_MISMATCH",
                        format!(
                            "declared type_transfer for `{}` claims {} satisfied, contradicting MIR",
                            fact.value.name,
                            fact.value.requirement.as_str()
                        ),
                        if fact.span.is_synthetic() { func.span } else { fact.span },
                    )
                    .with_func(&contract.function),
                );
            }
        }
        let contains_type_ident = |haystack: &str, needle: &str| {
            if needle.is_empty() {
                return false;
            }
            let is_type_ident_byte = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'.';
            let hb = haystack.as_bytes();
            let nb = needle.len();
            let mut from = 0;
            while let Some(rel) = haystack[from..].find(needle) {
                let start = from + rel;
                let end = start + nb;
                let left_ok = start == 0 || !is_type_ident_byte(hb[start - 1]);
                let right_ok = end == hb.len() || !is_type_ident_byte(hb[end]);
                if left_ok && right_ok {
                    return true;
                }
                from = start + 1;
            }
            false
        };
        for expected in &module.carried_type_transfer {
            if expected.value.status != TransferStatus::Violated {
                continue;
            }
            let expected_name = normalize_pkg_qualifiers(&expected.value.name, owner);
            let in_scope = owner.is_none()
                || pkg_owner_of(&expected.value.name) == owner
                || contract.transfer_obligations.iter().any(|ob| {
                    contains_type_ident(&normalize_pkg_qualifiers(&ob.value.detail, owner), &expected_name)
                });
            if !in_scope {
                continue;
            }
            let declared_present = contract.type_transfer.iter().any(|fact| {
                normalize_pkg_qualifiers(&fact.value.name, owner) == expected_name
                    && fact.value.requirement == expected.value.requirement
            });
            if !declared_present {
                diagnostics.push(
                    MirDiagnostic::error(
                        "E_CONTRACT_MISMATCH",
                        format!(
                            "contract for `{}` omits carried violated type_transfer `{}` ({})",
                            contract.function,
                            expected.value.name,
                            expected.value.requirement.as_str(),
                        ),
                        if expected.span.is_synthetic() { func.span } else { expected.span },
                    )
                    .with_func(&contract.function),
                );
            }
        }
    }
    if diagnostics.is_empty() {
        Ok(())
    } else {
        Err(diagnostics)
    }
}

/// Verify a contract's effects, allocation, suspension, traps, ownership facts,
/// targets, and transfer obligations are no wider than an older consumer-visible contract.
pub fn contract_widens(previous: &FunctionContract, next: &FunctionContract) -> Vec<String> {
    let mut widened = Vec::new();
    let previous_effects: BTreeSet<_> =
        previous.effects.iter().map(|fact| fact.value.as_str()).collect();
    for fact in &next.effects {
        if fact.value != "@no_alloc" && !previous_effects.contains(fact.value.as_str()) {
            widened.push(format!("effect `{}`", fact.value));
        }
    }
    let previous_writes: BTreeSet<_> =
        previous.writes.iter().map(|fact| fact.value.as_str()).collect();
    for fact in &next.writes {
        if !previous_writes.contains(fact.value.as_str()) {
            widened.push(format!("write `{}`", fact.value));
        }
    }
    let previous_consumed: BTreeSet<_> =
        previous.consumed.iter().map(|fact| fact.value.as_str()).collect();
    for fact in &next.consumed {
        if !previous_consumed.contains(fact.value.as_str()) {
            widened.push(format!("consumed `{}`", fact.value));
        }
    }
    let previous_escaping: BTreeSet<_> = previous
        .escaping_origins
        .iter()
        .map(|fact| fact.value.as_str())
        .collect();
    for fact in &next.escaping_origins {
        if !previous_escaping.contains(fact.value.as_str()) {
            widened.push(format!("escaping origin `{}`", fact.value));
        }
    }
    let next_disjoint: BTreeSet<_> = next
        .disjointness
        .iter()
        .map(|fact| (&fact.value.left, &fact.value.right))
        .collect();
    for fact in &previous.disjointness {
        if !next_disjoint.contains(&(&fact.value.left, &fact.value.right)) {
            widened.push(format!(
                "lost disjointness `{}` / `{}`",
                fact.value.left, fact.value.right
            ));
        }
    }
    let previous_traps: BTreeSet<_> = previous
        .trap_behavior
        .iter()
        .map(|fact| fact.value.as_str())
        .collect();
    for fact in &next.trap_behavior {
        if fact.value != "none" && !previous_traps.contains(fact.value.as_str()) {
            if fact.value == "unknown" {
                widened.push("trap unknown".to_owned());
            } else {
                widened.push(format!("trap `{}`", fact.value));
            }
        }
    }
    if matches!(next.allocation.value, AllocationFact::MayAlloc)
        && !matches!(previous.allocation.value, AllocationFact::MayAlloc)
    {
        widened.push("allocation".to_owned());
    }
    if matches!(next.allocation.value, AllocationFact::Unknown)
        && matches!(previous.allocation.value, AllocationFact::NoAlloc)
    {
        widened.push("allocation unknown".to_owned());
    }
    if matches!(next.possible_suspension.value, SuspensionFact::MaySuspend)
        && !matches!(previous.possible_suspension.value, SuspensionFact::MaySuspend)
    {
        widened.push("suspension".to_owned());
    }
    if matches!(next.possible_suspension.value, SuspensionFact::Unknown)
        && matches!(previous.possible_suspension.value, SuspensionFact::NoSuspend)
    {
        widened.push("suspension unknown".to_owned());
    }
    for prev_target in &previous.target_availability {
        if !prev_target.value.available {
            continue;
        }
        let still_available = next.target_availability.iter().any(|fact| {
            fact.value.target == prev_target.value.target
                && fact.value.available
                && fact.certainty != Certainty::Unknown
        });
        if !still_available {
            widened.push(format!("target `{}` unavailable", prev_target.value.target));
        }
    }
    for next_fact in &next.transfer_obligations {
        let old_status = previous
            .transfer_obligations
            .iter()
            .find(|fact| {
                fact.value.subject == next_fact.value.subject
                    && fact.value.requirement == next_fact.value.requirement
            })
            .map(|fact| fact.value.status);
        if matches!(
            next_fact.value.status,
            TransferStatus::Violated | TransferStatus::Required | TransferStatus::Unknown
        ) && old_status != Some(next_fact.value.status)
            && old_status != Some(TransferStatus::Violated)
        {
            widened.push(format!(
                "{} obligation on {}",
                next_fact.value.requirement.as_str(),
                next_fact.value.subject
            ));
        }
    }
    widened.sort();
    widened.dedup();
    widened
}
