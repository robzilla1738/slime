use std::collections::BTreeSet;
use std::fmt;

use crate::span::Span;

macro_rules! id_type {
    ($name:ident) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(pub u32);

        impl $name {
            pub const fn index(self) -> usize {
                self.0 as usize
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.0)
            }
        }
    };
}

id_type!(StructId);
id_type!(EnumId);
id_type!(ElemTypeId);
id_type!(TableId);
id_type!(FuncSigId);
id_type!(FuncId);
id_type!(ExternFnId);
id_type!(VtableId);
id_type!(GlobalId);
id_type!(LocalId);
id_type!(BlockId);

/// Recursive physical integer bit-width descriptor for aggregates whose
/// narrow elements (`i8`/`u8`/`i16`/`u16`) are widened to 32-bit MIR carriers.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum NarrowShape {
    /// Scalar integer or (nested) fixed array whose leaf integer elements occupy `bits` (8 or 16).
    Bits(u32),
    /// Fixed array whose elements carry a composite shape (e.g. `[(u8, [u8; 4]); 2]`).
    Array(Box<NarrowShape>),
    /// Tuple whose elements may individually carry narrow storage shapes.
    Tuple(Vec<Option<NarrowShape>>),
}

impl NarrowShape {
    pub const fn as_bits(&self) -> Option<u32> {
        match self {
            Self::Bits(bits) => Some(*bits),
            _ => None,
        }
    }

    pub fn elem_shape(&self, elem_ty: &Type) -> Option<Self> {
        match self {
            Self::Bits(bits) => elem_ty.is_int_or_int_array().then_some(Self::Bits(*bits)),
            Self::Array(inner) => Some((**inner).clone()),
            Self::Tuple(_) => None,
        }
    }

    pub fn field_shape(&self, index: usize) -> Option<Self> {
        match self {
            Self::Tuple(fields) => fields.get(index).cloned().flatten(),
            _ => None,
        }
    }
}

/// Core MIR type system covering primitives, linear-algebra types, aggregates,
/// SoA tables, generational handles, non-escaping scoped views, and function refs.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Type {
    Unit,
    Bool,
    I32,
    I64,
    U32,
    U64,
    F32,
    F64,
    Vec2,
    Vec3,
    Vec4,
    Mat4,
    Struct(StructId),
    Enum(EnumId),
    Tuple(Vec<Type>),
    Array(Box<Type>, u32),
    Table(ElemTypeId),
    Columns(ElemTypeId),
    ColumnsView { mutable: bool, elem_type: ElemTypeId, fields: Vec<u32> },
    Handle(TableId),
    Ref { mutable: bool, inner: Box<Type> },
    Slice { mutable: bool, elem: Box<Type> },
    Func(FuncSigId),
}

impl Type {
    pub fn is_int(&self) -> bool {
        matches!(self, Type::I32 | Type::I64 | Type::U32 | Type::U64)
    }

    pub fn is_int_or_int_array(&self) -> bool {
        match self {
            Type::Array(elem, _) => elem.is_int_or_int_array(),
            _ => self.is_int(),
        }
    }

    pub fn is_signed_int(&self) -> bool {
        matches!(self, Type::I32 | Type::I64)
    }

    pub fn is_unsigned_int(&self) -> bool {
        matches!(self, Type::U32 | Type::U64)
    }

    pub fn int_bit_width(&self) -> Option<u32> {
        match self {
            Type::I32 | Type::U32 => Some(32),
            Type::I64 | Type::U64 => Some(64),
            _ => None,
        }
    }

    pub fn is_float(&self) -> bool {
        matches!(self, Type::F32 | Type::F64)
    }

    pub fn is_vec(&self) -> bool {
        matches!(self, Type::Vec2 | Type::Vec3 | Type::Vec4)
    }

    pub fn vec_len(&self) -> Option<usize> {
        match self {
            Type::Vec2 => Some(2),
            Type::Vec3 => Some(3),
            Type::Vec4 => Some(4),
            _ => None,
        }
    }

    pub fn is_ordered_scalar(&self) -> bool {
        self.is_int() || self.is_float() || matches!(self, Type::Bool)
    }

    pub fn is_ref(&self) -> bool {
        matches!(self, Type::Ref { .. })
    }

    pub fn is_slice(&self) -> bool {
        matches!(self, Type::Slice { .. })
    }

    pub fn is_scoped_borrow(&self) -> bool {
        matches!(self, Type::Ref { .. } | Type::Slice { .. } | Type::ColumnsView { .. })
    }

    pub fn is_table(&self) -> bool {
        matches!(self, Type::Table(_))
    }

    pub fn is_columns(&self) -> bool {
        matches!(self, Type::Columns(_))
    }

    pub fn is_scalar_comparable(&self) -> bool {
        matches!(
            self,
            Type::Unit
                | Type::Bool
                | Type::I32
                | Type::I64
                | Type::U32
                | Type::U64
                | Type::F32
                | Type::F64
                | Type::Vec2
                | Type::Vec3
                | Type::Vec4
                | Type::Handle(_)
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FuncSig {
    pub params: Vec<Type>,
    pub ret: Type,
}

#[derive(Clone, Debug, PartialEq, Hash)]
pub struct FieldDef {
    pub name: String,
    pub ty: Type,
    pub span: Span,
    pub default_value: Option<crate::ir::ConstValue>,
}

#[derive(Clone, Debug, PartialEq, Hash)]
pub struct StructDef {
    pub id: StructId,
    pub name: String,
    pub fields: Vec<FieldDef>,
    pub is_copy: bool,
    pub is_world: bool,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Hash)]
pub struct VariantDef {
    pub name: String,
    pub payload: Vec<Type>,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Hash)]
pub struct EnumDef {
    pub id: EnumId,
    pub name: String,
    pub variants: Vec<VariantDef>,
    pub is_copy: bool,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Hash)]
pub struct BufferLayout {
    /// Narrow scalar storage in native code. Other targets use MIR carrier widths.
    pub narrow_bits: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Hash)]
pub struct TableTypeDef {
    /// Contiguous rows that may be borrowed as a slice. Ordinary tables use SoA.
    pub buffer: Option<BufferLayout>,
    pub id: ElemTypeId,
    pub name: String,
    pub elem_ty: Type,
}

#[derive(Clone, Debug, PartialEq, Hash)]
pub struct TableDef {
    pub id: TableId,
    pub name: String,
    pub elem_type: ElemTypeId,
}

/// GPU shader execution stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GpuStage {
    Vertex,
    Fragment,
    Compute,
}

/// Optional GPU parameter/return binding metadata.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum GpuParamAttr {
    None,
    Uniform { binding: u32 },
    Storage { binding: u32, mutable: bool },
    Location(u32),
    Builtin(String),
}

/// Explicit capability set declared in `uses { ... }`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct CapabilitySet {
    pub caps: BTreeSet<String>,
}

impl CapabilitySet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_names<I, S>(names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            caps: names.into_iter().map(Into::into).collect(),
        }
    }

    pub fn insert(&mut self, name: impl Into<String>) {
        self.caps.insert(name.into());
    }

    pub fn contains(&self, name: &str) -> bool {
        self.caps.contains(name)
    }

    pub fn is_empty(&self) -> bool {
        self.caps.is_empty()
    }

    pub fn is_subset_of(&self, other: &CapabilitySet) -> bool {
        self.caps.is_subset(&other.caps)
    }
}

/// Deterministic runtime trap codes shared across `slime-vm`, native LLVM,
/// `wasm32`, `runtime/slime-rt-c`, and `runtime/slime-rt-web`.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TrapCode {
    IntegerOverflow = 1,
    DivideByZero = 2,
    OutOfBounds = 3,
    StaleHandle = 4,
    Panic = 5,
    AssertFailed = 6,
    OutOfMemory = 7,
    Unreachable = 8,
    AliasedPairMut = 9,
    Alignment = 10,
    WrongTable = 11,
    GenerationExhausted = 12,
    InvalidEnumTag = 13,
    MissingCapability = 14,
    InvalidRefinement = 15,
    AllocationInNoAlloc = 16,
    WorldConstraint = 17,
}

impl TrapCode {
    pub fn from_u32(code: u32) -> Option<Self> {
        match code {
            1 => Some(Self::IntegerOverflow),
            2 => Some(Self::DivideByZero),
            3 => Some(Self::OutOfBounds),
            4 => Some(Self::StaleHandle),
            5 => Some(Self::Panic),
            6 => Some(Self::AssertFailed),
            7 => Some(Self::OutOfMemory),
            8 => Some(Self::Unreachable),
            9 => Some(Self::AliasedPairMut),
            10 => Some(Self::Alignment),
            11 => Some(Self::WrongTable),
            12 => Some(Self::GenerationExhausted),
            13 => Some(Self::InvalidEnumTag),
            14 => Some(Self::MissingCapability),
            15 => Some(Self::InvalidRefinement),
            16 => Some(Self::AllocationInNoAlloc),
            17 => Some(Self::WorldConstraint),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::IntegerOverflow => "IntegerOverflow",
            Self::DivideByZero => "DivideByZero",
            Self::OutOfBounds => "OutOfBounds",
            Self::StaleHandle => "StaleHandle",
            Self::Panic => "Panic",
            Self::AssertFailed => "AssertFailed",
            Self::OutOfMemory => "OutOfMemory",
            Self::Unreachable => "Unreachable",
            Self::AliasedPairMut => "AliasedPairMut",
            Self::Alignment => "Alignment",
            Self::WrongTable => "WrongTable",
            Self::GenerationExhausted => "GenerationExhausted",
            Self::InvalidEnumTag => "InvalidEnumTag",
            Self::MissingCapability => "MissingCapability",
            Self::InvalidRefinement => "InvalidRefinement",
            Self::AllocationInNoAlloc => "AllocationInNoAlloc",
            Self::WorldConstraint => "WorldConstraint",
        }
    }

    /// Canonical short name matching `runtime/slime-rt-c/slime_rt.h` and
    /// `runtime/slime-rt-web/slime_host.mjs`.
    pub fn short_name(self) -> &'static str {
        match self {
            Self::IntegerOverflow => "OVERFLOW",
            Self::DivideByZero => "DIV_ZERO",
            Self::OutOfBounds => "BOUNDS",
            Self::StaleHandle => "GENERATION",
            Self::Panic => "PANIC",
            Self::AssertFailed => "ASSERT",
            Self::OutOfMemory => "OOM",
            Self::Unreachable => "UNREACHABLE",
            Self::AliasedPairMut => "EXCLUSIVITY",
            Self::Alignment => "ALIGNMENT",
            Self::WrongTable => "WRONG_TABLE",
            Self::GenerationExhausted => "GENERATION_EXHAUSTED",
            Self::InvalidEnumTag => "INVALID_ENUM_TAG",
            Self::MissingCapability => "MISSING_CAPABILITY",
            Self::InvalidRefinement => "INVALID_REFINEMENT",
            Self::AllocationInNoAlloc => "ALLOCATION_IN_NO_ALLOC",
            Self::WorldConstraint => "WORLD_CONSTRAINT",
        }
    }
}

/// Memory/buffer layout rules (`std140`, `std430`, 64-bit native C-ABI, and `wasm32` ABI).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LayoutRule {
    Std140,
    Std430,
    /// Natural 64-bit native C-ABI alignment (`Slice` = `{ ptr, i64 }` = 16 B, align 8).
    Abi,
    /// `wasm32-unknown-unknown` C-ABI alignment (`Slice` = `{ ptr, i32 }` = 8 B, align 4).
    Wasm32Abi,
}

/// Compilation profile enforcing the §13 hard release invariant.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BuildProfile {
    #[default]
    Dev,
    /// Shipping profile: excludes all test/replay/trace items and rejects reachable `Replay.*` calls.
    Release,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldLayout {
    pub name: String,
    pub offset: u32,
    pub size: u32,
    pub align: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructLayout {
    pub struct_id: StructId,
    pub name: String,
    pub rule: LayoutRule,
    pub size: u32,
    pub align: u32,
    pub fields: Vec<FieldLayout>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SoaColumnLayout {
    pub index: usize,
    pub name: String,
    pub ty: Type,
    pub elem_size: u32,
    pub elem_align: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableSoaLayout {
    pub elem_type: ElemTypeId,
    pub name: String,
    pub columns: Vec<SoaColumnLayout>,
    pub row_logical_bytes: u32,
}

pub fn align_up(offset: u32, align: u32) -> u32 {
    if align <= 1 {
        return offset;
    }
    let rem = offset % align;
    if rem == 0 {
        offset
    } else {
        offset + (align - rem)
    }
}
