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
        contract: "No fast-math. FRem = a - trunc(a / b) * b. FMin/FMax pick non-NaN over NaN and break +/-0.0 ties deterministically (-0.0 < +0.0). NaN comparisons are false except Ne (true).",
        vm: SupportLevel::Full,
        cranelift: SupportLevel::Full,
        llvm_native: SupportLevel::Full,
        llvm_wasm32: SupportLevel::Full,
        notes: "NaN payload bits are not part of the cross-backend equality contract (any NaN == any NaN in differential oracle).",
    },
    SemanticsMatrixEntry {
        category: "float",
        feature: "Scalar f32/f64 sqrt, abs, floor, ceil, round and round_i32",
        contract: "sqrt preserves signed zero and returns NaN for negative inputs. abs clears the sign bit. floor rounds toward negative infinity, ceil toward positive infinity and round to nearest with ties away from zero. round_i32 performs checked conversion after rounding.",
        vm: SupportLevel::Full,
        cranelift: SupportLevel::Full,
        llvm_native: SupportLevel::Full,
        llvm_wasm32: SupportLevel::Full,
        notes: "NaN payloads are unspecified. Conversion of non-finite or out-of-range results to i32 traps.",
    },
    SemanticsMatrixEntry {
        category: "float",
        feature: "Scalar f32/f64 pow, exp, log, log2, sin, cos, tan, atan2, step and smoothstep",
        contract: "Natural and base-2 logarithms, radians and atan2(y,x). Step is one for x >= edge, otherwise zero. Smoothstep uses clamped cubic interpolation, with a hard step for equal edges.",
        vm: SupportLevel::Partial,
        cranelift: SupportLevel::Partial,
        llvm_native: SupportLevel::Partial,
        llvm_wasm32: SupportLevel::Partial,
        notes: "Exact parity on the integer power, power-of-two log2, and dyadic interpolation corpus. Transcendentals use system math or freestanding musl (including wasm_math/log2.c and log2f.c) with tolerance checks. No bit-exact portable libm guarantee.",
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

// Rust's min/max may return either operand on a signed-zero tie. Equal
// non-NaNs have identical bits except for that sign, so OR chooses -0 for
// minima and AND chooses +0 for maxima, just as the LLVM emitter does.
macro_rules! float_extrema {
    ($ty:ty, $min:ident, $max:ident) => {
        /// Minimum with a deterministic signed-zero tie and number preferred to NaN.
        #[inline]
        pub fn $min(a: $ty, b: $ty) -> $ty {
            if a == b {
                <$ty>::from_bits(a.to_bits() | b.to_bits())
            } else {
                a.min(b)
            }
        }

        /// Maximum with a deterministic signed-zero tie and number preferred to NaN.
        #[inline]
        pub fn $max(a: $ty, b: $ty) -> $ty {
            if a == b {
                <$ty>::from_bits(a.to_bits() & b.to_bits())
            } else {
                a.max(b)
            }
        }
    };
}

float_extrema!(f32, min_f32, max_f32);
float_extrema!(f64, min_f64, max_f64);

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
        for fact in &mut out.transfer_obligations {
            let subject = substitute_words(&fact.value.subject, substitutions);
            let detail = substitute_words(&fact.value.detail, substitutions);
            let status = if fact.value.status == TransferStatus::Required {
                let concrete = detail
                    .strip_prefix("param:")
                    .or_else(|| subject.strip_prefix("type_param:"))
                    .unwrap_or(&detail);
                match out.type_status(concrete, fact.value.requirement) {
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

    /// Resolve a substituted source type spelling against retained nominal
    /// transfer facts and recursively parsed built-in type forms.
    fn type_status(&self, text: &str, requirement: TransferRequirement) -> Option<TransferStatus> {
        let t = text.trim();
        if t.is_empty() {
            return None;
        }
        if let Some(fact) = self
            .type_transfer
            .iter()
            .find(|fact| fact.value.name == t && fact.value.requirement == requirement)
        {
            return Some(fact.value.status);
        }
        if matches!(t, "()" | "bool" | "char" | "i8" | "i16" | "i32" | "i64" | "isize"
            | "u8" | "u16" | "u32" | "u64" | "usize" | "f32" | "f64" | "String"
            | "StrSpan" | "ByteSpan" | "StrSpan64") {
            return Some(TransferStatus::Satisfied);
        }
        if t == "str"
            || t.starts_with("view ")
            || t.starts_with("mut ")
            || t.starts_with("dyn ")
            || t.starts_with("fn(")
            || t.starts_with("&")
            || t.contains("Ptr<")
            || t.contains("FnMut")
            || t.contains("FnOnce")
            || t.starts_with("Box<dyn")
        {
            return Some(TransferStatus::Violated);
        }
        for container in [
            "Option", "Result", "Vec", "Table", "Columns", "Set", "Owned", "Shared", "Box",
            "Secret", "Chan", "Lock", "Id", "Iter",
        ] {
            if let Some(inner) = strip_type_call(t, container) {
                let mut worst = TransferStatus::Satisfied;
                for part in split_top_level(inner) {
                    let status = self.type_status(part, requirement)?;
                    worst = combine_status(worst, status);
                }
                return Some(worst);
            }
        }
        if t.starts_with('[') && t.ends_with(']') {
            let inside = &t[1..t.len() - 1];
            if let Some((elem, _)) = split_once_top_level(inside, ';') {
                return self.type_status(elem, requirement);
            }
            return Some(TransferStatus::Violated);
        }
        if t.starts_with('(') && t.ends_with(')') {
            let mut worst = TransferStatus::Satisfied;
            for part in split_top_level(&t[1..t.len() - 1]) {
                if part.trim().is_empty() {
                    continue;
                }
                let status = self.type_status(part, requirement)?;
                worst = combine_status(worst, status);
            }
            return Some(worst);
        }
        None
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

fn substitute_words(text: &str, substitutions: &BTreeMap<String, String>) -> String {
    let mut out = text.to_owned();
    for (from, to) in substitutions {
        out = out.replace(from, to);
    }
    out
}

fn erase_type_wrapper(text: &str, wrapper: &str) -> String {
    let prefix = format!("{wrapper}<");
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find(&prefix) {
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

fn place_label(func: &Function, place: &Place) -> String {
    let name = func
        .locals
        .get(place.local.index())
        .map(|decl| {
            if decl.name.is_empty() || decl.name == "_" {
                format!("{}#{}", if decl.is_temporary { "temp" } else { "local" }, place.local.0)
            } else {
                decl.name.clone()
            }
        })
        .unwrap_or_else(|| format!("local#{}", place.local.0));
    let mut label = if place.local.index() < func.param_count {
        format!("param:{name}")
    } else {
        format!("local:{name}")
    };
    for projection in &place.projections {
        match projection {
            Projection::Field(index) => label.push_str(&format!(".f{index}")),
            Projection::Index(local) => label.push_str(&format!("[local#{}]", local.0)),
            Projection::Deref => label.push('*'),
            Projection::Downcast(variant) => label.push_str(&format!(".variant{variant}")),
        }
    }
    label
}

fn note_read(contract: &mut FunctionContract, func: &Function, place: &Place, span: Span) {
    push_unique_fact(
        &mut contract.reads,
        Fact::proven(place_label(func, place), span, FactOrigin::Body),
    );
}

fn note_write(contract: &mut FunctionContract, func: &Function, place: &Place, span: Span) {
    push_unique_fact(
        &mut contract.writes,
        Fact::proven(place_label(func, place), span, FactOrigin::Body),
    );
}

fn note_consumed(contract: &mut FunctionContract, func: &Function, place: &Place, span: Span) {
    push_unique_fact(
        &mut contract.consumed,
        Fact::proven(place_label(func, place), span, FactOrigin::Body),
    );
}

fn note_trap(contract: &mut FunctionContract, code: TrapCode, span: Span) {
    push_unique_fact(
        &mut contract.trap_behavior,
        Fact::proven(code.as_str().to_owned(), span, FactOrigin::Body),
    );
}

fn note_operand(
    contract: &mut FunctionContract,
    func: &Function,
    operand: &Operand,
    span: Span,
) {
    match operand {
        Operand::Copy(place) => note_read(contract, func, place, span),
        Operand::Move(place) => {
            note_read(contract, func, place, span);
            note_consumed(contract, func, place, span);
        }
        Operand::Const(_) | Operand::FuncRef(_) => {}
    }
}

fn note_rvalue(
    contract: &mut FunctionContract,
    func: &Function,
    rvalue: &Rvalue,
    span: Span,
) {
    match rvalue {
        Rvalue::Use(operand) => note_operand(contract, func, operand, span),
        Rvalue::Borrow { place, .. } => note_read(contract, func, place, span),
        Rvalue::BinaryOp { op, lhs, rhs } => {
            note_operand(contract, func, lhs, span);
            note_operand(contract, func, rhs, span);
            match op {
                crate::ir::BinOp::CheckedAdd
                | crate::ir::BinOp::CheckedSub
                | crate::ir::BinOp::CheckedMul
                | crate::ir::BinOp::CheckedDiv
                | crate::ir::BinOp::CheckedRem => {
                    note_trap(contract, TrapCode::IntegerOverflow, span)
                }
                _ => {}
            }
            match op {
                crate::ir::BinOp::CheckedDiv | crate::ir::BinOp::CheckedRem => {
                    note_trap(contract, TrapCode::DivideByZero, span);
                }
                crate::ir::BinOp::Shl | crate::ir::BinOp::Shr => {
                    note_trap(contract, TrapCode::IntegerOverflow, span);
                }
                _ => {}
            }
        }
        Rvalue::UnaryOp { op, operand } => {
            note_operand(contract, func, operand, span);
            if matches!(op, crate::ir::UnOp::CheckedNeg) {
                note_trap(contract, TrapCode::IntegerOverflow, span);
            }
        }
        Rvalue::Cast { operand, .. } => note_operand(contract, func, operand, span),
        Rvalue::Aggregate { operands, .. } => {
            for operand in operands {
                note_operand(contract, func, operand, span);
            }
        }
        Rvalue::EnumTag(place)
        | Rvalue::TableLen { table: place }
        | Rvalue::FreezeBuffer { table: place }
        | Rvalue::TableIntoColumns { table: place }
        | Rvalue::ColumnsLen { columns: place }
        | Rvalue::ColumnsCap { columns: place } => note_read(contract, func, place, span),
        Rvalue::StaticBytes(_) | Rvalue::ReadGlobal(_) => {}
        Rvalue::Subslice {
            place, start, end, ..
        } => {
            note_read(contract, func, place, span);
            note_operand(contract, func, start, span);
            note_operand(contract, func, end, span);
            note_trap(contract, TrapCode::OutOfBounds, span);
        }
        Rvalue::SliceOffset { base, sub } => {
            note_read(contract, func, base, span);
            note_read(contract, func, sub, span);
            note_trap(contract, TrapCode::OutOfBounds, span);
        }
        Rvalue::Len(place) => note_read(contract, func, place, span),
        Rvalue::TableNew { table_id: _, capacity } => {
            note_operand(contract, func, capacity, span)
        }
        Rvalue::BufferView { table, .. } => note_read(contract, func, table, span),
        Rvalue::TableContains { table, handle } => {
            note_read(contract, func, table, span);
            note_operand(contract, func, handle, span);
        }
        Rvalue::TableInsert { table, value } => {
            note_read(contract, func, table, span);
            note_write(contract, func, table, span);
            note_operand(contract, func, value, span);
        }
        Rvalue::TableTryInsert { table, value, .. } => {
            note_read(contract, func, table, span);
            note_write(contract, func, table, span);
            note_operand(contract, func, value, span);
        }
        Rvalue::TableGet { table, handle } => {
            note_read(contract, func, table, span);
            note_operand(contract, func, handle, span);
        }
        Rvalue::TableGetMut { table, handle } => {
            note_read(contract, func, table, span);
            note_write(contract, func, table, span);
            note_operand(contract, func, handle, span);
        }
        Rvalue::TableGetAt { table: _, dense_index }
        | Rvalue::TableHandleAt { table: _, dense_index } => {
            note_operand(contract, func, dense_index, span);
        }
        Rvalue::ColumnsNew { capacity, .. } => note_operand(contract, func, capacity, span),
        Rvalue::ColumnsTryPush { columns, value, .. } => {
            note_read(contract, func, columns, span);
            note_write(contract, func, columns, span);
            note_operand(contract, func, value, span);
        }
        Rvalue::ColumnsGetAt { columns, index } => {
            note_read(contract, func, columns, span);
            note_operand(contract, func, index, span);
        }
        Rvalue::ColumnsProject { columns, .. } => note_read(contract, func, columns, span),
        Rvalue::ColumnsViewLen { view } | Rvalue::ColumnsViewField { view, .. } => {
            note_read(contract, func, view, span)
        }
        Rvalue::ColumnsIntoTable { columns, .. } => note_read(contract, func, columns, span),
        Rvalue::Alloc { count, .. } => note_operand(contract, func, count, span),
    }
}

fn note_statement(contract: &mut FunctionContract, func: &Function, statement: &Statement) {
    match statement {
        Statement::Assign {
            place,
            rvalue,
            span,
        } => {
            note_write(contract, func, place, *span);
            note_rvalue(contract, func, rvalue, *span);
        }
        Statement::WriteGlobal { value, span, .. } => {
            note_operand(contract, func, value, *span);
        }
        Statement::TableReserve {
            table,
            additional,
            span,
        } => {
            note_read(contract, func, table, *span);
            note_write(contract, func, table, *span);
            note_operand(contract, func, additional, *span);
        }
        Statement::TableSet {
            table,
            handle,
            value,
            span,
        } => {
            note_read(contract, func, table, *span);
            note_write(contract, func, table, *span);
            note_operand(contract, func, handle, *span);
            note_operand(contract, func, value, *span);
        }
        Statement::TableSetAt {
            table,
            dense_index,
            value,
            span,
        } => {
            note_read(contract, func, table, *span);
            note_write(contract, func, table, *span);
            note_operand(contract, func, dense_index, *span);
            note_operand(contract, func, value, *span);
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
            note_read(contract, func, table, *span);
            note_write(contract, func, table, *span);
            note_operand(contract, func, handle, *span);
            if let Some(dst) = dst {
                note_write(contract, func, dst, *span);
            }
        }
        Statement::TableRetainMut {
            table,
            extra_args,
            span,
            ..
        } => {
            note_read(contract, func, table, *span);
            note_write(contract, func, table, *span);
            for arg in extra_args {
                note_operand(contract, func, arg, *span);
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
            note_read(contract, func, table, *span);
            note_write(contract, func, table, *span);
            note_operand(contract, func, handle_a, *span);
            note_operand(contract, func, handle_b, *span);
            for arg in extra_args {
                note_operand(contract, func, arg, *span);
            }
        }
        Statement::TableForEachPairMut {
            table,
            extra_args,
            span,
            ..
        } => {
            note_read(contract, func, table, *span);
            note_write(contract, func, table, *span);
            for arg in extra_args {
                note_operand(contract, func, arg, *span);
            }
        }
        Statement::ColumnsReserve {
            columns,
            additional,
            span,
        } => {
            note_read(contract, func, columns, *span);
            note_write(contract, func, columns, *span);
            note_operand(contract, func, additional, *span);
        }
        Statement::ColumnsClear { columns, span } => {
            note_read(contract, func, columns, *span);
            note_write(contract, func, columns, *span);
        }
        Statement::ColumnsPush {
            columns,
            value,
            span,
        } => {
            note_read(contract, func, columns, *span);
            note_write(contract, func, columns, *span);
            note_operand(contract, func, value, *span);
        }
        Statement::ColumnsSetAt {
            columns,
            index,
            value,
            span,
        } => {
            note_read(contract, func, columns, *span);
            note_write(contract, func, columns, *span);
            note_operand(contract, func, index, *span);
            note_operand(contract, func, value, *span);
        }
        Statement::ColumnsPop { columns, dst, span } => {
            note_read(contract, func, columns, *span);
            note_write(contract, func, columns, *span);
            if let Some(dst) = dst {
                note_write(contract, func, dst, *span);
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
            note_read(contract, func, columns, *span);
            note_write(contract, func, columns, *span);
            note_operand(contract, func, index, *span);
            if let Some(dst) = dst {
                note_write(contract, func, dst, *span);
            }
        }
        Statement::ColumnsRetainMut {
            columns,
            extra_args,
            span,
            ..
        } => {
            note_read(contract, func, columns, *span);
            note_write(contract, func, columns, *span);
            for arg in extra_args {
                note_operand(contract, func, arg, *span);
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
            note_read(contract, func, columns, *span);
            note_write(contract, func, columns, *span);
            note_operand(contract, func, index, *span);
            for arg in extra_args {
                note_operand(contract, func, arg, *span);
            }
            if let Some(dst) = dst {
                note_write(contract, func, dst, *span);
            }
        }
        Statement::Swap { a, b, span } => {
            note_read(contract, func, a, *span);
            note_read(contract, func, b, *span);
            note_write(contract, func, a, *span);
            note_write(contract, func, b, *span);
        }
        Statement::CapabilityCall {
            cap,
            method,
            args,
            dst,
            span,
        } => {
            push_unique_fact(
                &mut contract.effects,
                Fact::proven(cap.clone(), *span, FactOrigin::Body),
            );
            if capability_method_may_suspend(method) {
                contract.possible_suspension = Fact::proven(
                    SuspensionFact::MaySuspend,
                    *span,
                    FactOrigin::Body,
                );
            }
            for arg in args {
                note_operand(contract, func, arg, *span);
            }
            if let Some(dst) = dst {
                note_write(contract, func, dst, *span);
            }
        }
        Statement::Print { value, span, .. } => {
            if let Some(value) = value {
                note_operand(contract, func, value, *span);
            }
            push_unique_fact(
                &mut contract.effects,
                Fact::proven("io".to_owned(), *span, FactOrigin::Body),
            );
        }
        Statement::Drop { place, span } => note_read(contract, func, place, *span),
        Statement::StorageLive { .. } | Statement::StorageDead { .. } | Statement::Nop { .. } => {}
        Statement::Assert { cond, code, span } => {
            note_operand(contract, func, cond, *span);
            note_trap(contract, *code, *span);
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

fn mir_transfer_status(module: &Module, ty: &Type) -> TransferStatus {
    fn check(module: &Module, ty: &Type, seen: &mut Vec<Type>) -> bool {
        if seen.iter().any(|seen_ty| seen_ty == ty) {
            return true;
        }
        seen.push(ty.clone());
        let ok = match ty {
            Type::Unit | Type::Bool | Type::I32 | Type::I64 | Type::U32 | Type::U64
            | Type::F32 | Type::F64 | Type::Vec2 | Type::Vec3 | Type::Vec4 | Type::Mat4 => true,
            Type::Ref { .. } | Type::Slice { .. } | Type::ColumnsView { .. } | Type::Func(_) => {
                false
            }
            Type::Tuple(items) => items.iter().all(|ty| check(module, ty, seen)),
            Type::Array(inner, _) => check(module, inner, seen),
            Type::Struct(id) => {
                if module.linear_structs.contains(id) {
                    false
                } else {
                    module.structs.get(id.index()).is_some_and(|def| {
                        def.fields.iter().all(|field| check(module, &field.ty, seen))
                    })
                }
            }
            Type::Enum(id) => {
                if module.linear_enums.contains(id) {
                    false
                } else {
                    module.enums.get(id.index()).is_some_and(|def| {
                        def.variants
                            .iter()
                            .all(|variant| variant.payload.iter().all(|ty| check(module, ty, seen)))
                    })
                }
            }
            Type::Table(elem) | Type::Columns(elem) => module
                .table_types
                .get(elem.index())
                .is_some_and(|def| check(module, &def.elem_ty, seen)),
            Type::Handle(table) => module
                .tables
                .get(table.index())
                .and_then(|def| module.table_types.get(def.elem_type.index()))
                .is_some_and(|def| check(module, &def.elem_ty, seen)),
        };
        seen.pop();
        ok
    }
    let mut seen = Vec::new();
    if check(module, ty, &mut seen) {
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
            }
            _ => {}
        }
    }
    if func.extern_c.is_some() {
        contract.allocation =
            Fact::unknown(AllocationFact::Unknown, func.span, FactOrigin::Unknown);
    }

    for block in &func.blocks {
        for statement in &block.stmts {
            note_statement(&mut contract, func, statement);
        }
        match &block.terminator {
            Terminator::Branch { cond, span, .. } => note_operand(&mut contract, func, cond, *span),
            Terminator::SwitchInt { discr, span, .. } => {
                note_operand(&mut contract, func, discr, *span)
            }
            Terminator::Call {
                callee,
                args,
                dst,
                span,
                ..
            } => {
                note_operand(&mut contract, func, callee, *span);
                for arg in args {
                    note_operand(&mut contract, func, arg, *span);
                }
                if let Some(dst) = dst {
                    note_write(&mut contract, func, dst, *span);
                }
            }
            Terminator::Return { value, span } => {
                note_operand(&mut contract, func, value, *span)
            }
            Terminator::Trap { code, span } => note_trap(&mut contract, *code, *span),
            Terminator::Unreachable { span } => {
                note_trap(&mut contract, TrapCode::Unreachable, *span)
            }
            Terminator::Goto(_) => {}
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

    for index in 0..func.param_count.min(64) {
        let local = LocalId(index as u32);
        let decl = &func.locals[local.index()];
        for requirement in [TransferRequirement::Send, TransferRequirement::Sync] {
            let status = mir_transfer_status(module, &decl.ty);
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
        let status = mir_transfer_status(module, &func.ret_ty);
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
            }
            for &(callee, call_span) in calls {
                let Some(callee_contract) = snapshot.get(&callee) else {
                    continue;
                };
                for fact in &callee_contract.effects {
                    if !contract.effects.iter().any(|existing| existing.value == fact.value
                        && existing.certainty == fact.certainty)
                    {
                        let mut propagated = fact.clone();
                        propagated.span = call_span;
                        if propagated.certainty == Certainty::Proven {
                            propagated.certainty = Certainty::Inferred;
                        }
                        propagated.origin = FactOrigin::CallSummary;
                        contract.effects.push(propagated);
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
                    if fact.value == "none" || fact.value == "unknown" {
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
        check_contract_fact_set(
            "transfer_obligations",
            &contract.transfer_obligations,
            &actual.transfer_obligations,
            &contract.function,
            func.span,
            &mut diagnostics,
        );
        if contract.allocation.certainty != Certainty::Unknown
            && contract.allocation.value != actual.allocation.value
        {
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
        if contract.possible_suspension.certainty != Certainty::Unknown
            && contract.possible_suspension.value != actual.possible_suspension.value
        {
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
        // Target availability is checked structurally here; the package layer
        // binds it to the exact manifest target table.
        for fact in &contract.target_availability {
            if fact.value.target.is_empty() {
                diagnostics.push(
                    MirDiagnostic::error(
                        "E_CONTRACT_MISMATCH",
                        format!("empty target label in contract for `{}`", contract.function),
                        fact.span,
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

/// Verify a contract's effects, allocation, and suspension are no wider than
/// an older consumer-visible contract.
pub fn contract_widens(previous: &FunctionContract, next: &FunctionContract) -> Vec<String> {
    let mut widened = Vec::new();
    let previous_effects: BTreeSet<_> =
        previous.effects.iter().map(|fact| fact.value.as_str()).collect();
    for fact in &next.effects {
        if !previous_effects.contains(fact.value.as_str()) {
            widened.push(format!("effect `{}`", fact.value));
        }
    }
    let previous_traps: BTreeSet<_> = previous
        .trap_behavior
        .iter()
        .map(|fact| fact.value.as_str())
        .collect();
    for fact in &next.trap_behavior {
        if fact.value != "none"
            && fact.value != "unknown"
            && !previous_traps.contains(fact.value.as_str())
        {
            widened.push(format!("trap `{}`", fact.value));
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
            TransferStatus::Violated | TransferStatus::Required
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
