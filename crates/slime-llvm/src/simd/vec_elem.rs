//! Element types, arbitrary-lane-count vector types, and target ISA descriptors
//! for V03 multi-ISA SIMD code generation.

use slime_mir::Type;

/// Supported SIMD lane scalar element types (8-bit through 64-bit integer and IEEE float).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VecElemTy {
    I8,
    U8,
    I16,
    U16,
    I32,
    U32,
    I64,
    U64,
    F32,
    F64,
}

impl VecElemTy {
    pub fn from_mir(ty: &Type) -> Option<Self> {
        match ty {
            Type::I32 => Some(Self::I32),
            Type::U32 => Some(Self::U32),
            Type::I64 => Some(Self::I64),
            Type::U64 => Some(Self::U64),
            Type::F32 => Some(Self::F32),
            Type::F64 => Some(Self::F64),
            _ => None,
        }
    }

    pub const fn bits(self) -> u32 {
        match self {
            Self::I8 | Self::U8 => 8,
            Self::I16 | Self::U16 => 16,
            Self::I32 | Self::U32 | Self::F32 => 32,
            Self::I64 | Self::U64 | Self::F64 => 64,
        }
    }

    pub const fn bytes(self) -> u32 {
        self.bits() / 8
    }

    pub const fn is_float(self) -> bool {
        matches!(self, Self::F32 | Self::F64)
    }

    pub const fn is_signed(self) -> bool {
        matches!(
            self,
            Self::I8 | Self::I16 | Self::I32 | Self::I64
        )
    }

    pub const fn is_int(self) -> bool {
        !self.is_float()
    }

    pub const fn llvm_ty(self) -> &'static str {
        match self {
            Self::I8 | Self::U8 => "i8",
            Self::I16 | Self::U16 => "i16",
            Self::I32 | Self::U32 => "i32",
            Self::I64 | Self::U64 => "i64",
            Self::F32 => "float",
            Self::F64 => "double",
        }
    }

    pub const fn llvm_int_ty(self) -> &'static str {
        match self.bits() {
            8 => "i8",
            16 => "i16",
            32 => "i32",
            _ => "i64",
        }
    }

    pub const fn llvm_vec_suffix(self) -> &'static str {
        match self {
            Self::I8 | Self::U8 => "i8",
            Self::I16 | Self::U16 => "i16",
            Self::I32 | Self::U32 => "i32",
            Self::I64 | Self::U64 => "i64",
            Self::F32 => "f32",
            Self::F64 => "f64",
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::I8 => "i8",
            Self::U8 => "u8",
            Self::I16 => "i16",
            Self::U16 => "u16",
            Self::I32 => "i32",
            Self::U32 => "u32",
            Self::I64 => "i64",
            Self::U64 => "u64",
            Self::F32 => "f32",
            Self::F64 => "f64",
        }
    }

    /// Canonical quiet NaN bit pattern for strict IEEE-754 parity.
    pub const fn canonical_qnan_bits(self) -> &'static str {
        match self {
            Self::F32 => "2143289344",           // 0x7fc0_0000
            Self::F64 => "9221120237041090560",  // 0x7ff8_0000_0000_0000
            _ => "0",
        }
    }

    /// Sign-clear bitmask for IEEE-754 `abs`.
    pub const fn fabs_mask(self) -> &'static str {
        match self {
            Self::F32 => "2147483647",           // 0x7fff_ffff
            Self::F64 => "9223372036854775807",  // 0x7fff_ffff_ffff_ffff
            _ => "-1",
        }
    }

    /// Signed minimum constant as decimal string (for `MIN / -1` and `MIN % -1`).
    pub const fn signed_min_str(self) -> &'static str {
        match self {
            Self::I8 => "-128",
            Self::I16 => "-32768",
            Self::I32 => "-2147483648",
            Self::I64 => "-9223372036854775808",
            _ => "0",
        }
    }

    /// Additive identity literal for LLVM IR.
    pub const fn zero_lit(self) -> &'static str {
        if self.is_float() {
            "0.0"
        } else {
            "0"
        }
    }

    /// Minimum-width integer type capable of holding a bitmask of `lanes` elements.
    pub fn bitmask_int_bits(lanes: u32) -> u32 {
        if lanes <= 8 {
            8
        } else if lanes <= 16 {
            16
        } else if lanes <= 32 {
            32
        } else {
            64
        }
    }
}

/// Arbitrary-lane-count SIMD vector type descriptor (`<lanes x elem>`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SimdTy {
    pub elem: VecElemTy,
    pub lanes: u32,
}

impl SimdTy {
    pub fn new(elem: VecElemTy, lanes: u32) -> Result<Self, String> {
        if lanes == 0 {
            return Err("SIMD vector lane count must be at least 1".to_owned());
        }
        Ok(Self { elem, lanes })
    }

    pub const fn total_bits(self) -> u32 {
        self.elem.bits().saturating_mul(self.lanes)
    }

    pub const fn total_bytes(self) -> u32 {
        self.elem.bytes().saturating_mul(self.lanes)
    }

    pub fn llvm_ty(self) -> String {
        if self.lanes == 1 {
            self.elem.llvm_ty().to_owned()
        } else {
            format!("<{} x {}>", self.lanes, self.elem.llvm_ty())
        }
    }

    pub fn llvm_vec_ty(self) -> String {
        format!("<{} x {}>", self.lanes, self.elem.llvm_ty())
    }

    pub fn llvm_mask_ty(self) -> String {
        if self.lanes == 1 {
            "i1".to_owned()
        } else {
            format!("<{} x i1>", self.lanes)
        }
    }

    /// Decomposes an arbitrary lane count into contiguous hardware-legal chunk
    /// widths `(offset, count)` for a fixed register width in bits (`0` = scalar).
    ///
    /// Example: `13 x f32` on `128`-bit NEON -> `[(0, 4), (4, 4), (8, 4), (12, 1)]`.
    pub fn legal_chunks(self, max_reg_bits: u32) -> Vec<(u32, u32)> {
        let mut chunks = Vec::new();
        let max_lanes = if max_reg_bits == 0 {
            1
        } else {
            (max_reg_bits / self.elem.bits()).max(1)
        };
        let mut off = 0u32;
        while off < self.lanes {
            let rem = self.lanes - off;
            let take = if rem >= max_lanes {
                max_lanes
            } else {
                // Largest power-of-two <= rem (so LLVM hits half-width or scalar cleanly).
                1u32 << (31 - rem.leading_zeros())
            };
            chunks.push((off, take));
            off += take;
        }
        chunks
    }
}

/// Hardware/virtual SIMD ISA tier supported by V03 code generation and dispatch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SimdIsa {
    Scalar,
    Sse2,
    Avx2,
    Avx512F,
    Neon,
    Sve,
    Rvv,
    WasmSimd128,
}

impl SimdIsa {
    /// Stable integer tier identifier returned by runtime multi-version dispatchers.
    pub const fn tier_id(self) -> i32 {
        match self {
            Self::Scalar => 0,
            Self::Sse2 => 1,
            Self::Avx2 => 2,
            Self::Avx512F => 3,
            Self::Neon => 4,
            Self::Sve => 5,
            Self::Rvv => 6,
            Self::WasmSimd128 => 7,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Scalar => "scalar",
            Self::Sse2 => "sse2",
            Self::Avx2 => "avx2",
            Self::Avx512F => "avx512f",
            Self::Neon => "neon",
            Self::Sve => "sve",
            Self::Rvv => "rvv",
            Self::WasmSimd128 => "wasm_simd128",
        }
    }

    pub const fn is_scalable(self) -> bool {
        matches!(self, Self::Sve | Self::Rvv)
    }

    /// Fixed register width in bits (`0` for scalar or scalable SVE/RVV).
    pub const fn fixed_width_bits(self) -> u32 {
        match self {
            Self::Scalar | Self::Sve | Self::Rvv => 0,
            Self::Sse2 | Self::Neon | Self::WasmSimd128 => 128,
            Self::Avx2 => 256,
            Self::Avx512F => 512,
        }
    }

    /// Preferred fixed lane count per loop step for `elem` (or scalable base `128 / elem.bits()`).
    pub const fn base_lanes(self, elem: VecElemTy) -> u32 {
        let bits = match self {
            Self::Scalar => return 1,
            Self::Sse2 | Self::Neon | Self::WasmSimd128 | Self::Sve | Self::Rvv => 128,
            Self::Avx2 => 256,
            Self::Avx512F => 512,
        };
        let n = bits / elem.bits();
        if n == 0 {
            1
        } else {
            n
        }
    }

    /// LLVM `"target-features"` string guaranteeing strict feature-scoped codegen
    /// (zero accidental illegal instruction leakage across multi-version variants).
    pub fn llvm_target_features(self, triple: &str) -> &'static str {
        match self {
            // Keep baseline SSE2 enabled on x86-64 so SysV/Windows FP ABI and
            // intrinsics like `llvm.minnum.f32` remain legal; disable AVX/AVX2/AVX-512
            // and rely on `llvm.loop.vectorize.enable = false` to stay strictly scalar.
            Self::Scalar if triple.starts_with("x86_64") => {
                "-avx512f,-avx512dq,-avx512bw,-avx512vl,-avx2,-avx,-fma,-sse4.2,+sse2"
            }
            Self::Scalar if triple.starts_with("i686") => {
                "-avx512f,-avx512dq,-avx512bw,-avx512vl,-avx2,-avx,-fma,-sse4.2,-sse2,-sse"
            }
            Self::Scalar if triple.starts_with("aarch64") || triple.starts_with("arm64") => {
                "-sve,-neon"
            }
            Self::Scalar if triple.starts_with("riscv64") => "+m,+a,+f,+d,+c,-v",
            Self::Scalar if triple.starts_with("wasm32") => "-simd128",
            Self::Scalar => "",
            Self::Sse2 => "+sse2,-avx,-avx2,-avx512f,-fma",
            Self::Avx2 => "+sse2,+sse4.2,+avx,+avx2,-avx512f,-fma",
            // Note: AVX-512F implies FMA/F16C in LLVM's subtarget graph, so `-fma`
            // would silently disable AVX-512F and downgrade %zmm to %ymm. Strict
            // non-contraction is guaranteed by omitting `contract` fast-math flags.
            Self::Avx512F => "+sse2,+sse4.2,+avx,+avx2,+avx512f,+avx512dq,+avx512bw,+avx512vl",
            Self::Neon => "+neon,-sve",
            Self::Sve => "+neon,+sve",
            Self::Rvv => "+m,+a,+f,+d,+c,+v",
            Self::WasmSimd128 => "+simd128",
        }
    }

    /// Extra LLVM function attributes required for full-width lowering on this tier.
    pub const fn llvm_extra_attrs(self) -> &'static str {
        match self {
            Self::Avx512F => " \"prefer-vector-width\"=\"512\" \"min-legal-vector-width\"=\"512\"",
            Self::Avx2 => " \"prefer-vector-width\"=\"256\" \"min-legal-vector-width\"=\"256\"",
            _ => "",
        }
    }

    /// Formats the complete LLVM `attributes #<id> = { ... }` line for this tier.
    pub fn llvm_target_attr_group(self, triple: &str, attr_id: usize) -> String {
        // Windows longjmp unwinds through the throwing lane and its dispatcher.
        // Match the native emitter even though the IR functions are nounwind.
        let uwtable = if triple.contains("windows") {
            " uwtable(sync)"
        } else {
            ""
        };
        format!(
            "attributes #{attr_id} = {{ \"target-cpu\"=\"{}\" \"target-features\"=\"{}\"{}{uwtable} }}",
            self.llvm_target_cpu(triple),
            self.llvm_target_features(triple),
            self.llvm_extra_attrs()
        )
    }

    /// LLVM `"target-cpu"` string for emitting a standalone variant function attribute.
    pub fn llvm_target_cpu(self, triple: &str) -> &'static str {
        match self {
            Self::Sse2 | Self::Avx2 | Self::Avx512F => "x86-64",
            Self::Neon | Self::Sve if triple.contains("apple") => "apple-m1",
            Self::Neon | Self::Sve => "generic",
            Self::Rvv => "generic-rv64",
            Self::WasmSimd128 => "generic",
            Self::Scalar if triple.starts_with("x86_64") || triple.starts_with("i686") => "x86-64",
            Self::Scalar if triple.contains("apple") => "apple-m1",
            Self::Scalar if triple.starts_with("riscv64") => "generic-rv64",
            Self::Scalar => "generic",
        }
    }
}

/// Formats a splat vector literal (or scalar literal when `lanes == 1`).
pub fn fmt_splat(ty: &str, scalar: &str, lanes: u32) -> String {
    if lanes == 1 {
        scalar.to_owned()
    } else {
        let items = std::iter::repeat_n(format!("{ty} {scalar}"), lanes as usize)
            .collect::<Vec<_>>()
            .join(", ");
        format!("<{items}>")
    }
}

/// Formats a `type` string for scalar or fixed-width vector `<lanes x ty>`.
pub fn fmt_vec_or_scalar(ty: &str, lanes: u32) -> String {
    if lanes == 1 {
        ty.to_owned()
    } else {
        format!("<{lanes} x {ty}>")
    }
}
