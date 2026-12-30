//! Dense trap-site metadata table, structured operand packing, and canonical
//! crash report formatting shared across `slime-vm`, `slime-cranelift`,
//! `slime-llvm`, `runtime/slime-rt-c`, and `runtime/slime-rt-web`.

use std::fmt::Write as _;

use crate::types::TrapCode;

/// Sentinel stored when a trap originates outside an indexed trap site.
pub const TRAP_SITE_NONE: u32 = u32::MAX;

/// Dense identifier into a [`TrapTable::sites`] table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TrapSiteId(pub u32);

impl TrapSiteId {
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Wire tag describing how `(val0, val1)` emitted at a trap site decode.
/// Kept synchronized with `runtime/slime-rt-c/slime_rt.c` and
/// `runtime/slime-rt-web/slime_host.mjs`.
#[repr(u32)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TrapOperandKind {
    #[default]
    None = 0,
    Bounds = 1,
    SliceRange = 2,
    AddI32 = 3,
    AddI64 = 4,
    AddU32 = 5,
    AddU64 = 6,
    SubI32 = 7,
    SubI64 = 8,
    SubU32 = 9,
    SubU64 = 10,
    MulI32 = 11,
    MulI64 = 12,
    MulU32 = 13,
    MulU64 = 14,
    DivByZeroI32 = 15,
    DivByZeroI64 = 16,
    DivByZeroU32 = 17,
    DivByZeroU64 = 18,
    DivOverflowI32 = 19,
    DivOverflowI64 = 20,
    RemByZeroI32 = 21,
    RemByZeroI64 = 22,
    RemByZeroU32 = 23,
    RemByZeroU64 = 24,
    RemOverflowI32 = 25,
    RemOverflowI64 = 26,
    ShlOverflow = 27,
    ShrOverflow = 28,
    NegOverflowI32 = 29,
    NegOverflowI64 = 30,
    CastI64 = 31,
    CastU64 = 32,
    CastF32 = 33,
    CastF64 = 34,
    Generation = 35,
    WrongTable = 36,
    GenerationExhausted = 37,
    AliasedPairMut = 38,
    InvalidEnumTag = 39,
    InvalidEnumTagLt = 40,
    Alignment = 41,
    RefinementI64 = 42,
    RefinementU64 = 43,
    RefinementF32 = 44,
    RefinementF64 = 45,
    Oom = 46,
    CallDepth = 47,
    /// The parent panicked after joining its scope. val0 is the child status.
    TaskFailure = 48,
}

impl TrapOperandKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Bounds => "bounds",
            Self::SliceRange => "slice_range",
            Self::AddI32 => "add_i32",
            Self::AddI64 => "add_i64",
            Self::AddU32 => "add_u32",
            Self::AddU64 => "add_u64",
            Self::SubI32 => "sub_i32",
            Self::SubI64 => "sub_i64",
            Self::SubU32 => "sub_u32",
            Self::SubU64 => "sub_u64",
            Self::MulI32 => "mul_i32",
            Self::MulI64 => "mul_i64",
            Self::MulU32 => "mul_u32",
            Self::MulU64 => "mul_u64",
            Self::DivByZeroI32 => "div0_i32",
            Self::DivByZeroI64 => "div0_i64",
            Self::DivByZeroU32 => "div0_u32",
            Self::DivByZeroU64 => "div0_u64",
            Self::DivOverflowI32 => "div_ovf_i32",
            Self::DivOverflowI64 => "div_ovf_i64",
            Self::RemByZeroI32 => "rem0_i32",
            Self::RemByZeroI64 => "rem0_i64",
            Self::RemByZeroU32 => "rem0_u32",
            Self::RemByZeroU64 => "rem0_u64",
            Self::RemOverflowI32 => "rem_ovf_i32",
            Self::RemOverflowI64 => "rem_ovf_i64",
            Self::ShlOverflow => "shl_ovf",
            Self::ShrOverflow => "shr_ovf",
            Self::NegOverflowI32 => "neg_ovf_i32",
            Self::NegOverflowI64 => "neg_ovf_i64",
            Self::CastI64 => "cast_i64",
            Self::CastU64 => "cast_u64",
            Self::CastF32 => "cast_f32",
            Self::CastF64 => "cast_f64",
            Self::Generation => "generation",
            Self::WrongTable => "wrong_table",
            Self::GenerationExhausted => "gen_exhausted",
            Self::AliasedPairMut => "aliased_pair",
            Self::InvalidEnumTag => "enum_tag",
            Self::InvalidEnumTagLt => "enum_tag_lt",
            Self::Alignment => "alignment",
            Self::RefinementI64 => "refine_i64",
            Self::RefinementU64 => "refine_u64",
            Self::RefinementF32 => "refine_f32",
            Self::RefinementF64 => "refine_f64",
            Self::Oom => "oom",
            Self::CallDepth => "call_depth",
            Self::TaskFailure => "task_failure",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "none" => Self::None,
            "bounds" => Self::Bounds,
            "slice_range" => Self::SliceRange,
            "add_i32" => Self::AddI32,
            "add_i64" => Self::AddI64,
            "add_u32" => Self::AddU32,
            "add_u64" => Self::AddU64,
            "sub_i32" => Self::SubI32,
            "sub_i64" => Self::SubI64,
            "sub_u32" => Self::SubU32,
            "sub_u64" => Self::SubU64,
            "mul_i32" => Self::MulI32,
            "mul_i64" => Self::MulI64,
            "mul_u32" => Self::MulU32,
            "mul_u64" => Self::MulU64,
            "div0_i32" => Self::DivByZeroI32,
            "div0_i64" => Self::DivByZeroI64,
            "div0_u32" => Self::DivByZeroU32,
            "div0_u64" => Self::DivByZeroU64,
            "div_ovf_i32" => Self::DivOverflowI32,
            "div_ovf_i64" => Self::DivOverflowI64,
            "rem0_i32" => Self::RemByZeroI32,
            "rem0_i64" => Self::RemByZeroI64,
            "rem0_u32" => Self::RemByZeroU32,
            "rem0_u64" => Self::RemByZeroU64,
            "rem_ovf_i32" => Self::RemOverflowI32,
            "rem_ovf_i64" => Self::RemOverflowI64,
            "shl_ovf" => Self::ShlOverflow,
            "shr_ovf" => Self::ShrOverflow,
            "neg_ovf_i32" => Self::NegOverflowI32,
            "neg_ovf_i64" => Self::NegOverflowI64,
            "cast_i64" => Self::CastI64,
            "cast_u64" => Self::CastU64,
            "cast_f32" => Self::CastF32,
            "cast_f64" => Self::CastF64,
            "generation" => Self::Generation,
            "wrong_table" => Self::WrongTable,
            "gen_exhausted" => Self::GenerationExhausted,
            "aliased_pair" => Self::AliasedPairMut,
            "enum_tag" => Self::InvalidEnumTag,
            "enum_tag_lt" => Self::InvalidEnumTagLt,
            "alignment" => Self::Alignment,
            "refine_i64" => Self::RefinementI64,
            "refine_u64" => Self::RefinementU64,
            "refine_f32" => Self::RefinementF32,
            "refine_f64" => Self::RefinementF64,
            "oom" => Self::Oom,
            "call_depth" => Self::CallDepth,
            "task_failure" => Self::TaskFailure,
            _ => return Option::None,
        })
    }

    pub const fn from_u32(v: u32) -> Option<Self> {
        Some(match v {
            0 => Self::None,
            1 => Self::Bounds,
            2 => Self::SliceRange,
            3 => Self::AddI32,
            4 => Self::AddI64,
            5 => Self::AddU32,
            6 => Self::AddU64,
            7 => Self::SubI32,
            8 => Self::SubI64,
            9 => Self::SubU32,
            10 => Self::SubU64,
            11 => Self::MulI32,
            12 => Self::MulI64,
            13 => Self::MulU32,
            14 => Self::MulU64,
            15 => Self::DivByZeroI32,
            16 => Self::DivByZeroI64,
            17 => Self::DivByZeroU32,
            18 => Self::DivByZeroU64,
            19 => Self::DivOverflowI32,
            20 => Self::DivOverflowI64,
            21 => Self::RemByZeroI32,
            22 => Self::RemByZeroI64,
            23 => Self::RemByZeroU32,
            24 => Self::RemByZeroU64,
            25 => Self::RemOverflowI32,
            26 => Self::RemOverflowI64,
            27 => Self::ShlOverflow,
            28 => Self::ShrOverflow,
            29 => Self::NegOverflowI32,
            30 => Self::NegOverflowI64,
            31 => Self::CastI64,
            32 => Self::CastU64,
            33 => Self::CastF32,
            34 => Self::CastF64,
            35 => Self::Generation,
            36 => Self::WrongTable,
            37 => Self::GenerationExhausted,
            38 => Self::AliasedPairMut,
            39 => Self::InvalidEnumTag,
            40 => Self::InvalidEnumTagLt,
            41 => Self::Alignment,
            42 => Self::RefinementI64,
            43 => Self::RefinementU64,
            44 => Self::RefinementF32,
            45 => Self::RefinementF64,
            46 => Self::Oom,
            47 => Self::CallDepth,
            48 => Self::TaskFailure,
            _ => return Option::None,
        })
    }

    /// Fallback operand kind inferred solely from `TrapCode` when a shared
    /// runtime helper traps with a code different from the caller's site code.
    pub const fn default_for_code(code: TrapCode) -> Self {
        match code {
            TrapCode::OutOfBounds => Self::Bounds,
            TrapCode::StaleHandle => Self::Generation,
            TrapCode::WrongTable => Self::WrongTable,
            TrapCode::GenerationExhausted => Self::GenerationExhausted,
            TrapCode::AliasedPairMut => Self::AliasedPairMut,
            TrapCode::InvalidEnumTag => Self::InvalidEnumTag,
            TrapCode::Alignment => Self::Alignment,
            TrapCode::OutOfMemory => Self::Oom,
            TrapCode::DivideByZero => Self::DivByZeroI64,
            _ => Self::None,
        }
    }
}

/// Default human-readable message when no operand values or assertion text apply.
pub const fn default_trap_message(code: TrapCode) -> &'static str {
    match code {
        TrapCode::IntegerOverflow => "integer overflow",
        TrapCode::DivideByZero => "division by zero",
        TrapCode::OutOfBounds => "index out of bounds",
        TrapCode::StaleHandle => "stale generational handle",
        TrapCode::Panic => "panic",
        TrapCode::AssertFailed => "assertion failed",
        TrapCode::OutOfMemory => "out of memory",
        TrapCode::Unreachable => "entered unreachable code",
        TrapCode::AliasedPairMut => "aliased mutable pair access",
        TrapCode::Alignment => "unaligned memory access",
        TrapCode::WrongTable => "handle belongs to a different table",
        TrapCode::GenerationExhausted => "table slot generation exhausted",
        TrapCode::InvalidEnumTag => "invalid enum discriminant",
        TrapCode::MissingCapability => "missing capability handler",
        TrapCode::InvalidRefinement => "refinement predicate failed",
        TrapCode::AllocationInNoAlloc => "allocation in @no_alloc function",
        TrapCode::WorldConstraint => "world constraint violated",
    }
}

/// Format a floating-point operand identically in Rust, C (`slime_rt.c`), and
/// JS (`slime_host.mjs`).
pub fn format_trap_float(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return if value.is_sign_negative() { "-inf" } else { "inf" }.to_string();
    }
    if value == 0.0 {
        return "0".to_string();
    }
    if value.fract() == 0.0 && value.abs() < 1e15 {
        return format!("{}", value as i64);
    }
    let s = format!("{value:.6}");
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    trimmed.to_string()
}

/// Pack `(table_id, slot)` into one `u64` wire word.
#[inline]
pub const fn pack_pair_u32(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | (lo as u64)
}

/// Decode `(kind, val0, val1)` into the exact human-readable trap detail string.
pub fn format_trap_detail(
    kind: TrapOperandKind,
    val0: u64,
    val1: u64,
    code: TrapCode,
    site_detail: &str,
) -> String {
    match kind {
        TrapOperandKind::None => {
            if site_detail.is_empty() {
                default_trap_message(code).to_string()
            } else {
                site_detail.to_string()
            }
        }
        TrapOperandKind::Bounds => format!("index {val0} >= len {val1}"),
        TrapOperandKind::SliceRange => format!("range start {val0} > end {val1}"),
        TrapOperandKind::AddI32 => format!("{} + {} overflowed i32", val0 as i32, val1 as i32),
        TrapOperandKind::AddI64 => format!("{} + {} overflowed i64", val0 as i64, val1 as i64),
        TrapOperandKind::AddU32 => format!("{} + {} overflowed u32", val0 as u32, val1 as u32),
        TrapOperandKind::AddU64 => format!("{val0} + {val1} overflowed u64"),
        TrapOperandKind::SubI32 => format!("{} - {} overflowed i32", val0 as i32, val1 as i32),
        TrapOperandKind::SubI64 => format!("{} - {} overflowed i64", val0 as i64, val1 as i64),
        TrapOperandKind::SubU32 => format!("{} - {} overflowed u32", val0 as u32, val1 as u32),
        TrapOperandKind::SubU64 => format!("{val0} - {val1} overflowed u64"),
        TrapOperandKind::MulI32 => format!("{} * {} overflowed i32", val0 as i32, val1 as i32),
        TrapOperandKind::MulI64 => format!("{} * {} overflowed i64", val0 as i64, val1 as i64),
        TrapOperandKind::MulU32 => format!("{} * {} overflowed u32", val0 as u32, val1 as u32),
        TrapOperandKind::MulU64 => format!("{val0} * {val1} overflowed u64"),
        TrapOperandKind::DivByZeroI32 => format!("{} / 0", val0 as i32),
        TrapOperandKind::DivByZeroI64 => format!("{} / 0", val0 as i64),
        TrapOperandKind::DivByZeroU32 => format!("{} / 0", val0 as u32),
        TrapOperandKind::DivByZeroU64 => format!("{val0} / 0"),
        TrapOperandKind::DivOverflowI32 => format!("{} / {} overflowed i32", val0 as i32, val1 as i32),
        TrapOperandKind::DivOverflowI64 => format!("{} / {} overflowed i64", val0 as i64, val1 as i64),
        TrapOperandKind::RemByZeroI32 => format!("{} % 0", val0 as i32),
        TrapOperandKind::RemByZeroI64 => format!("{} % 0", val0 as i64),
        TrapOperandKind::RemByZeroU32 => format!("{} % 0", val0 as u32),
        TrapOperandKind::RemByZeroU64 => format!("{val0} % 0"),
        TrapOperandKind::RemOverflowI32 => format!("{} % {} overflowed i32", val0 as i32, val1 as i32),
        TrapOperandKind::RemOverflowI64 => format!("{} % {} overflowed i64", val0 as i64, val1 as i64),
        TrapOperandKind::ShlOverflow => format!("shift left amount {val0} >= bit width {val1}"),
        TrapOperandKind::ShrOverflow => format!("shift right amount {val0} >= bit width {val1}"),
        TrapOperandKind::NegOverflowI32 => format!("-({}) overflowed i32", val0 as i32),
        TrapOperandKind::NegOverflowI64 => format!("-({}) overflowed i64", val0 as i64),
        TrapOperandKind::CastI64 => format!("cast operand {} out of range", val0 as i64),
        TrapOperandKind::CastU64 => format!("cast operand {val0} out of range"),
        TrapOperandKind::CastF32 => {
            format!("cast operand {} out of range", format_trap_float(f32::from_bits(val0 as u32) as f64))
        }
        TrapOperandKind::CastF64 => {
            format!("cast operand {} out of range", format_trap_float(f64::from_bits(val0)))
        }
        TrapOperandKind::Generation => {
            let table_id = (val0 >> 32) as u32;
            let slot = val0 as u32;
            let expected = (val1 >> 32) as u32;
            let got = val1 as u32;
            format!(
                "stale handle (table {table_id}, slot {slot}, got gen {got}, expected gen {expected})"
            )
        }
        TrapOperandKind::WrongTable => {
            format!("handle belongs to table {val1}, expected table {val0}")
        }
        TrapOperandKind::GenerationExhausted => {
            let table_id = (val0 >> 32) as u32;
            let slot = val0 as u32;
            format!("generation exhausted (table {table_id}, slot {slot}, gen {val1})")
        }
        TrapOperandKind::AliasedPairMut => {
            format!("aliased mutable pair (table {val0}, slot {val1})")
        }
        TrapOperandKind::InvalidEnumTag => {
            format!("invalid enum tag {val0} (expected {val1})")
        }
        TrapOperandKind::InvalidEnumTagLt => {
            format!("invalid enum tag {val0} (expected < {val1})")
        }
        TrapOperandKind::Alignment => {
            format!("address 0x{val0:x} is not {val1}-byte aligned")
        }
        TrapOperandKind::RefinementI64 => format!("refinement failed for value {}", val0 as i64),
        TrapOperandKind::RefinementU64 => format!("refinement failed for value {val0}"),
        TrapOperandKind::RefinementF32 => {
            format!("refinement failed for value {}", format_trap_float(f32::from_bits(val0 as u32) as f64))
        }
        TrapOperandKind::RefinementF64 => {
            format!("refinement failed for value {}", format_trap_float(f64::from_bits(val0)))
        }
        TrapOperandKind::Oom => format!("out of memory requesting {val0} bytes"),
        TrapOperandKind::TaskFailure if !site_detail.is_empty() => site_detail.to_owned(),
        TrapOperandKind::TaskFailure => match u32::try_from(val0).ok().and_then(TrapCode::from_u32) {
            Some(child) => format!("panic after child task trapped with {child:?} ({val0})"),
            None => format!("panic after child task returned status {val0}"),
        },
        TrapOperandKind::CallDepth => format!("call depth {val0} exceeded limit {val1}"),
    }
}

/// One resolved stack frame for canonical crash formatting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrapFrame {
    pub function: String,
    pub file: String,
    pub line: u32,
    pub col: u32,
}

/// Metadata recorded for each function referenced in a [`TrapTable`] call stack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrapFuncEntry {
    pub id: u32,
    pub name: String,
    pub file: String,
    pub file_id: u32,
    pub line: u32,
    pub col: u32,
}

/// Metadata recorded for one dense [`TrapSiteId`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrapSiteEntry {
    pub id: TrapSiteId,
    pub file: String,
    pub file_id: u32,
    pub line: u32,
    pub col: u32,
    pub function: String,
    pub code: TrapCode,
    pub expr_label: String,
    pub operand_kind: TrapOperandKind,
    pub detail: String,
}

/// Sidecar table mapping dense `TrapSiteId` values and function IDs to source metadata.
/// Emitted outside `--release` `.wasm` / stripped native binaries for 0-byte release growth.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrapTable {
    pub funcs: Vec<TrapFuncEntry>,
    pub sites: Vec<TrapSiteEntry>,
}

impl TrapTable {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.funcs.is_empty() && self.sites.is_empty()
    }

    pub fn add_func(
        &mut self,
        name: impl Into<String>,
        file: impl Into<String>,
        file_id: u32,
        line: u32,
        col: u32,
    ) -> u32 {
        let id = self.funcs.len() as u32;
        self.funcs.push(TrapFuncEntry {
            id,
            name: name.into(),
            file: file.into(),
            file_id,
            line,
            col,
        });
        id
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add_site(
        &mut self,
        file: impl Into<String>,
        file_id: u32,
        line: u32,
        col: u32,
        function: impl Into<String>,
        code: TrapCode,
        expr_label: impl Into<String>,
        operand_kind: TrapOperandKind,
        detail: impl Into<String>,
    ) -> TrapSiteId {
        let id = TrapSiteId(self.sites.len() as u32);
        self.sites.push(TrapSiteEntry {
            id,
            file: file.into(),
            file_id,
            line,
            col,
            function: function.into(),
            code,
            expr_label: expr_label.into(),
            operand_kind,
            detail: detail.into(),
        });
        id
    }

    /// Format a trap report identically to `slime_rt.c` and `slime_host.mjs`.
    /// `call_stack` is ordered innermost-first `(func_id, call_site_id)`.
    pub fn format_report(
        &self,
        code: TrapCode,
        site_id: u32,
        val0: u64,
        val1: u64,
        call_stack: &[(u32, u32)],
    ) -> String {
        let site = (site_id != TRAP_SITE_NONE).then(|| self.sites.get(site_id as usize)).flatten();
        let (file, line, col, function, expr_label, operand_kind, site_detail) = match site {
            Some(s) => {
                let kind = if s.code == code {
                    s.operand_kind
                } else {
                    TrapOperandKind::default_for_code(code)
                };
                let detail = if s.code == code { s.detail.as_str() } else { "" };
                (
                    s.file.as_str(),
                    s.line,
                    s.col,
                    s.function.as_str(),
                    s.expr_label.as_str(),
                    kind,
                    detail,
                )
            }
            None => (
                "",
                0,
                0,
                "",
                "",
                TrapOperandKind::default_for_code(code),
                "",
            ),
        };
        let detail = format_trap_detail(operand_kind, val0, val1, code, site_detail);

        let mut frames = Vec::with_capacity(call_stack.len());
        for (idx, &(func_id, caller_site_id)) in call_stack.iter().enumerate() {
            let fn_entry = self.funcs.get(func_id as usize);
            let name = fn_entry.map_or("", |f| f.name.as_str());
            if idx == 0 && site.is_some() {
                frames.push(TrapFrame {
                    function: if name.is_empty() { function.to_string() } else { name.to_string() },
                    file: file.to_string(),
                    line,
                    col,
                });
            } else if caller_site_id != TRAP_SITE_NONE {
                if let Some(cs) = self.sites.get(caller_site_id as usize) {
                    frames.push(TrapFrame {
                        function: if name.is_empty() { cs.function.clone() } else { name.to_string() },
                        file: cs.file.clone(),
                        line: cs.line,
                        col: cs.col,
                    });
                } else if let Some(fe) = fn_entry {
                    frames.push(TrapFrame {
                        function: fe.name.clone(),
                        file: fe.file.clone(),
                        line: fe.line,
                        col: fe.col,
                    });
                }
            } else if let Some(fe) = fn_entry {
                frames.push(TrapFrame {
                    function: fe.name.clone(),
                    file: fe.file.clone(),
                    line: fe.line,
                    col: fe.col,
                });
            }
        }

        format_trap_report(code, &detail, file, line, col, function, expr_label, &frames)
    }

    /// Serialize this trap table as deterministic sidecar JSON (`*.traps.json`).
    pub fn to_json(&self) -> String {
        let mut out = String::with_capacity(128 + self.funcs.len() * 64 + self.sites.len() * 128);
        out.push_str("{\"version\":1,\"funcs\":[");
        for (i, f) in self.funcs.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let _ = write!(out, "{{\"id\":{},\"name\":", f.id);
            push_json_str(&mut out, &f.name);
            out.push_str(",\"file\":");
            push_json_str(&mut out, &f.file);
            let _ = write!(
                out,
                ",\"file_id\":{},\"line\":{},\"col\":{}}}",
                f.file_id, f.line, f.col
            );
        }
        out.push_str("],\"sites\":[");
        for (i, s) in self.sites.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let _ = write!(out, "{{\"id\":{},\"file\":", s.id.0);
            push_json_str(&mut out, &s.file);
            let _ = write!(
                out,
                ",\"file_id\":{},\"line\":{},\"col\":{},\"function\":",
                s.file_id, s.line, s.col
            );
            push_json_str(&mut out, &s.function);
            let _ = write!(
                out,
                ",\"code\":{},\"code_name\":\"{}\",\"expr\":",
                s.code as u32,
                s.code.short_name()
            );
            push_json_str(&mut out, &s.expr_label);
            let _ = write!(out, ",\"operand_kind\":\"{}\",\"detail\":", s.operand_kind.as_str());
            push_json_str(&mut out, &s.detail);
            out.push('}');
        }
        out.push_str("]}");
        out
    }

    /// Parse a sidecar `.traps.json` document emitted by [`Self::to_json`].
    pub fn from_json(input: &str) -> Result<Self, String> {
        let mut p = JsonParser::new(input);
        p.expect_byte(b'{')?;
        let mut table = Self::new();
        p.skip_ws();
        if p.peek() != Some(b'}') {
            loop {
                let key = p.parse_string()?;
                p.expect_byte(b':')?;
                match key.as_str() {
                    "version" => {
                        let v = p.parse_u64()?;
                        if v != 1 {
                            return Err(format!("unsupported trap table version {v}"));
                        }
                    }
                    "funcs" => {
                        p.expect_byte(b'[')?;
                        p.skip_ws();
                        if p.peek() != Some(b']') {
                            loop {
                                table.funcs.push(parse_func_entry(&mut p)?);
                                p.skip_ws();
                                if p.try_byte(b',') {
                                    continue;
                                }
                                break;
                            }
                        }
                        p.expect_byte(b']')?;
                    }
                    "sites" => {
                        p.expect_byte(b'[')?;
                        p.skip_ws();
                        if p.peek() != Some(b']') {
                            loop {
                                table.sites.push(parse_site_entry(&mut p)?);
                                p.skip_ws();
                                if p.try_byte(b',') {
                                    continue;
                                }
                                break;
                            }
                        }
                        p.expect_byte(b']')?;
                    }
                    _ => p.skip_value()?,
                }
                p.skip_ws();
                if p.try_byte(b',') {
                    continue;
                }
                break;
            }
        }
        p.expect_byte(b'}')?;
        Ok(table)
    }
}

/// Format a crash report identically across VM, Cranelift, native LLVM (`slime-rt-c`),
/// and WebAssembly (`slime_host.mjs`).
#[allow(clippy::too_many_arguments)]
pub fn format_trap_report(
    code: TrapCode,
    detail: &str,
    file: &str,
    line: u32,
    col: u32,
    function: &str,
    expr_label: &str,
    frames: &[TrapFrame],
) -> String {
    let mut out = format!("trap [{}] {}: {}", code as u32, code.short_name(), detail);
    if !file.is_empty() || !function.is_empty() || !expr_label.is_empty() {
        out.push_str("\n  at ");
        if !file.is_empty() {
            out.push_str(file);
            if line > 0 {
                let _ = write!(out, ":{line}:{col}");
            }
        } else {
            out.push_str("<unknown>");
        }
        if !function.is_empty() {
            let _ = write!(out, " in {function}");
        }
        if !expr_label.is_empty() {
            let _ = write!(out, " ({expr_label})");
        }
    }
    if !frames.is_empty() {
        out.push_str("\n  stack:");
        for (i, frame) in frames.iter().enumerate() {
            let name = if frame.function.is_empty() {
                "<unknown>"
            } else {
                frame.function.as_str()
            };
            let _ = write!(out, "\n    {i}: {name}");
            if !frame.file.is_empty() {
                if frame.line > 0 {
                    let _ = write!(out, " ({}:{}:{})", frame.file, frame.line, frame.col);
                } else {
                    let _ = write!(out, " ({})", frame.file);
                }
            }
        }
    }
    out
}

/// Returns `true` when `name` looks like a compiler-generated MIR temporary
/// (e.g. `_t0`, `local_3`, `_tmp1`, `__tmp`) that must not leak into diagnostics.
pub fn is_internal_temp_name(name: &str) -> bool {
    if let Some(rest) = name.strip_prefix("_t") {
        return !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit());
    }
    if let Some(rest) = name.strip_prefix("local_") {
        return !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit());
    }
    name.starts_with("_tmp") || name.starts_with("__tmp")
}

/// A source `tasks` block tests its scope result against zero after releasing
/// captures. Recover the live status local from that exact call, never from an
/// earlier trap, an unrelated equality or a raw scope status handled by user code.
pub fn task_status_for_assert(
    module: &crate::Module,
    func: &crate::Function,
    block: &crate::BasicBlock,
    stmt_idx: usize,
) -> Option<crate::Operand> {
    let crate::Statement::Assert { cond, code: TrapCode::Panic, span } =
        block.stmts.get(stmt_idx)? else { return None };
    task_status_test(module, func, block.stmts.get(stmt_idx.checked_sub(1)?)?, cond, *span)
}

/// A failed join branches through cleanup before the terminal panic. The
/// originating comparison and scope call share the tasks expression's span.
pub fn task_status_for_trap(
    module: &crate::Module,
    func: &crate::Function,
    span: crate::Span,
) -> Option<crate::Operand> {
    let mut matches = func.blocks.iter().filter_map(|block| {
        let crate::Terminator::Branch { cond, span: site, .. } = &block.terminator else { return None };
        if *site != span { return None; }
        task_status_test(module, func, block.stmts.last()?, cond, span)
    });
    let status = matches.next()?;
    matches.next().is_none().then_some(status)
}

fn task_status_test(
    module: &crate::Module,
    func: &crate::Function,
    comparison: &crate::Statement,
    cond: &crate::Operand,
    span: crate::Span,
) -> Option<crate::Operand> {
    use crate::{BinOp, ConstValue, MirIntrinsic, Operand, Rvalue, Statement, Terminator};
    let (Operand::Copy(test) | Operand::Move(test)) = cond else { return None };
    let Statement::Assign {
        place,
        rvalue: Rvalue::BinaryOp {
            op: BinOp::Eq,
            lhs: Operand::Copy(status),
            rhs: Operand::Const(ConstValue::I32(0)),
        },
        ..
    } = comparison else { return None };
    if place != test || !status.is_plain_local() {
        return None;
    }
    func.blocks.iter().any(|b| matches!(
        &b.terminator,
        Terminator::Call { callee: Operand::FuncRef(id), dst: Some(dst), span: site, .. }
        if *site == span && dst == status &&
            matches!(module.functions[id.index()].intrinsic, Some(MirIntrinsic::TaskScopeRun { .. } | MirIntrinsic::TaskScopeJoin))
    )).then(|| Operand::Copy(status.clone()))
}

/// Recover the scalar operand tested by a refinement `Assert` emitted immediately
/// after a comparison (such as `ranges.rs` checking `step > 0`).
pub fn refinement_operand_for_assert(
    func: &crate::ir::Function,
    block: &crate::ir::BasicBlock,
    stmt_idx: usize,
    cond: &crate::ir::Operand,
) -> Option<(crate::ir::Operand, crate::types::Type)> {
    let (crate::ir::Operand::Copy(p) | crate::ir::Operand::Move(p)) = cond else {
        return None;
    };
    if !p.is_plain_local() || stmt_idx == 0 {
        return None;
    }
    let crate::ir::Statement::Assign {
        place,
        rvalue: crate::ir::Rvalue::BinaryOp { op, lhs, .. },
        ..
    } = block.stmts.get(stmt_idx - 1)?
    else {
        return None;
    };
    if place != p
        || !matches!(
            op,
            crate::ir::BinOp::Gt
                | crate::ir::BinOp::Ge
                | crate::ir::BinOp::Lt
                | crate::ir::BinOp::Le
                | crate::ir::BinOp::Eq
                | crate::ir::BinOp::Ne
        )
    {
        return None;
    }
    let ty = match lhs {
        crate::ir::Operand::Const(c) => c.ty(),
        crate::ir::Operand::Copy(lp) | crate::ir::Operand::Move(lp) => {
            if !lp.is_plain_local() {
                return None;
            }
            func.locals.get(lp.local.index())?.ty.clone()
        }
        crate::ir::Operand::FuncRef(_) => return None,
    };
    matches!(
        ty,
        crate::types::Type::I32
            | crate::types::Type::I64
            | crate::types::Type::U32
            | crate::types::Type::U64
            | crate::types::Type::F32
            | crate::types::Type::F64
    )
    .then(|| (lhs.clone(), ty))
}

/// Normalize a source expression slice into a clean single-line label (<= 64 chars).
pub fn clean_expr_label(raw: &str) -> String {
    let mut out = String::new();
    let mut last_space = false;
    for ch in raw.trim().chars() {
        if ch.is_whitespace() {
            if !last_space && !out.is_empty() {
                out.push(' ');
                last_space = true;
            }
        } else {
            out.push(ch);
            last_space = false;
        }
        if out.chars().count() >= 64 {
            out.push_str("...");
            break;
        }
    }
    out
}

fn push_json_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ws(&mut self) {
        while let Some(&b) = self.bytes.get(self.pos) {
            if matches!(b, b' ' | b'\n' | b'\r' | b'\t') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn try_byte(&mut self, expected: u8) -> bool {
        self.skip_ws();
        if self.peek() == Some(expected) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect_byte(&mut self, expected: u8) -> Result<(), String> {
        self.skip_ws();
        match self.bytes.get(self.pos).copied() {
            Some(b) if b == expected => {
                self.pos += 1;
                Ok(())
            }
            other => Err(format!(
                "expected '{}' at byte {}, found {:?}",
                expected as char,
                self.pos,
                other.map(|b| b as char)
            )),
        }
    }

    fn parse_u64(&mut self) -> Result<u64, String> {
        self.skip_ws();
        let start = self.pos;
        while let Some(&b) = self.bytes.get(self.pos) {
            if b.is_ascii_digit() {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == start {
            return Err(format!("expected integer at byte {}", self.pos));
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| "invalid UTF-8 integer".to_string())?;
        s.parse::<u64>().map_err(|e| format!("invalid integer `{s}`: {e}"))
    }

    fn parse_string(&mut self) -> Result<String, String> {
        self.expect_byte(b'"')?;
        let mut out = String::new();
        while let Some(&b) = self.bytes.get(self.pos) {
            self.pos += 1;
            if b == b'"' {
                return Ok(out);
            }
            if b == b'\\' {
                let Some(&esc) = self.bytes.get(self.pos) else {
                    return Err("unterminated escape sequence".to_string());
                };
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'b' => out.push('\x08'),
                    b'f' => out.push('\x0c'),
                    b'u' => {
                        let end = self.pos.checked_add(4).ok_or("truncated unicode escape")?;
                        let hex = self.bytes.get(self.pos..end).ok_or("truncated unicode escape")?;
                        self.pos = end;
                        let hex_str = std::str::from_utf8(hex).map_err(|_| "invalid unicode escape")?;
                        let code = u32::from_str_radix(hex_str, 16)
                            .map_err(|_| format!("invalid unicode escape `{hex_str}`"))?;
                        let ch = char::from_u32(code).ok_or("invalid unicode scalar")?;
                        out.push(ch);
                    }
                    other => return Err(format!("invalid escape `\\{}`", other as char)),
                }
            } else {
                let start = self.pos - 1;
                let ch_len = match b {
                    0x00..=0x7F => 1,
                    0xC0..=0xDF => 2,
                    0xE0..=0xEF => 3,
                    _ => 4,
                };
                let slice_end = start.checked_add(ch_len).ok_or("truncated UTF-8")?;
                let ch_bytes = self.bytes.get(start..slice_end).ok_or("truncated UTF-8")?;
                let ch_str = std::str::from_utf8(ch_bytes).map_err(|_| "invalid UTF-8")?;
                out.push_str(ch_str);
                self.pos = slice_end;
            }
        }
        Err("unterminated JSON string".to_string())
    }

    fn skip_value(&mut self) -> Result<(), String> {
        self.skip_ws();
        match self.peek() {
            Some(b'"') => {
                let _ = self.parse_string()?;
                Ok(())
            }
            Some(b'{') => {
                self.pos += 1;
                self.skip_ws();
                if self.try_byte(b'}') {
                    return Ok(());
                }
                loop {
                    let _ = self.parse_string()?;
                    self.expect_byte(b':')?;
                    self.skip_value()?;
                    if self.try_byte(b',') {
                        continue;
                    }
                    break;
                }
                self.expect_byte(b'}')
            }
            Some(b'[') => {
                self.pos += 1;
                self.skip_ws();
                if self.try_byte(b']') {
                    return Ok(());
                }
                loop {
                    self.skip_value()?;
                    if self.try_byte(b',') {
                        continue;
                    }
                    break;
                }
                self.expect_byte(b']')
            }
            Some(b'-' | b'0'..=b'9') => {
                while let Some(&b) = self.bytes.get(self.pos) {
                    if matches!(b, b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9') {
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
                Ok(())
            }
            Some(b't') if self.bytes[self.pos..].starts_with(b"true") => {
                self.pos += 4;
                Ok(())
            }
            Some(b'f') if self.bytes[self.pos..].starts_with(b"false") => {
                self.pos += 5;
                Ok(())
            }
            Some(b'n') if self.bytes[self.pos..].starts_with(b"null") => {
                self.pos += 4;
                Ok(())
            }
            other => Err(format!("unexpected JSON token {:?} at byte {}", other, self.pos)),
        }
    }
}

fn parse_func_entry(p: &mut JsonParser<'_>) -> Result<TrapFuncEntry, String> {
    p.expect_byte(b'{')?;
    let mut entry = TrapFuncEntry {
        id: 0,
        name: String::new(),
        file: String::new(),
        file_id: u32::MAX,
        line: 0,
        col: 0,
    };
    p.skip_ws();
    if p.peek() != Some(b'}') {
        loop {
            let key = p.parse_string()?;
            p.expect_byte(b':')?;
            match key.as_str() {
                "id" => entry.id = p.parse_u64()? as u32,
                "name" => entry.name = p.parse_string()?,
                "file" => entry.file = p.parse_string()?,
                "file_id" => entry.file_id = p.parse_u64()? as u32,
                "line" => entry.line = p.parse_u64()? as u32,
                "col" => entry.col = p.parse_u64()? as u32,
                _ => p.skip_value()?,
            }
            if p.try_byte(b',') {
                continue;
            }
            break;
        }
    }
    p.expect_byte(b'}')?;
    Ok(entry)
}

fn parse_site_entry(p: &mut JsonParser<'_>) -> Result<TrapSiteEntry, String> {
    p.expect_byte(b'{')?;
    let mut entry = TrapSiteEntry {
        id: TrapSiteId(0),
        file: String::new(),
        file_id: u32::MAX,
        line: 0,
        col: 0,
        function: String::new(),
        code: TrapCode::Panic,
        expr_label: String::new(),
        operand_kind: TrapOperandKind::None,
        detail: String::new(),
    };
    p.skip_ws();
    if p.peek() != Some(b'}') {
        loop {
            let key = p.parse_string()?;
            p.expect_byte(b':')?;
            match key.as_str() {
                "id" => entry.id = TrapSiteId(p.parse_u64()? as u32),
                "file" => entry.file = p.parse_string()?,
                "file_id" => entry.file_id = p.parse_u64()? as u32,
                "line" => entry.line = p.parse_u64()? as u32,
                "col" => entry.col = p.parse_u64()? as u32,
                "function" => entry.function = p.parse_string()?,
                "code" => {
                    let raw = p.parse_u64()? as u32;
                    entry.code = TrapCode::from_u32(raw)
                        .ok_or_else(|| format!("unknown trap code {raw}"))?;
                }
                "expr" => entry.expr_label = p.parse_string()?,
                "operand_kind" => {
                    let name = p.parse_string()?;
                    entry.operand_kind = TrapOperandKind::from_name(&name)
                        .ok_or_else(|| format!("unknown operand kind `{name}`"))?;
                }
                "detail" => entry.detail = p.parse_string()?,
                _ => p.skip_value()?,
            }
            if p.try_byte(b',') {
                continue;
            }
            break;
        }
    }
    p.expect_byte(b'}')?;
    Ok(entry)
}
