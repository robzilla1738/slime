//! Authoritative cross-backend semantics support matrix and numeric/safety contract
//! covering `slime-vm`, `slime-cranelift`, `slime-llvm` (Native x86-64), and `slime-llvm` (`wasm32`).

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
