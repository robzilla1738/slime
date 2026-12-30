//! Compiler-ready C-ABI and WebAssembly ABI model and exact layout calculator.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// Packed major version for the durable Slime C-facing ABI.
pub const SLIME_ABI_VERSION_MAJOR: u32 = 1;
/// Packed minor version for the durable Slime C-facing ABI.
pub const SLIME_ABI_VERSION_MINOR: u32 = 0;
/// Packed patch version for the durable Slime C-facing ABI.
pub const SLIME_ABI_VERSION_PATCH: u32 = 0;

/// Packs `(major, minor, patch)` identically to `SLIME_ABI_VERSION_PACK` in `slime_abi_v1.h`.
pub const fn pack_abi_version(major: u32, minor: u32, patch: u32) -> u32 {
    ((major & 0x3ff) << 22) | ((minor & 0x3ff) << 12) | (patch & 0xfff)
}

/// Current packed C-facing ABI version (`1.0.0`).
pub const SLIME_ABI_VERSION: u32 = pack_abi_version(
    SLIME_ABI_VERSION_MAJOR,
    SLIME_ABI_VERSION_MINOR,
    SLIME_ABI_VERSION_PATCH,
);

/// Standardized Slime runtime trap codes (0..=17), kept in exact sync with
/// `runtime/slime-rt-c/slime_rt.h` and `runtime/slime-rt-web/slime_host.mjs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(i32)]
pub enum TrapCode {
    /// Normal exit (no trap).
    Ok = 0,
    /// Checked integer overflow or invalid shift count.
    Overflow = 1,
    /// Integer division or remainder by zero.
    DivZero = 2,
    /// Array, slice, or vector index out of bounds.
    Bounds = 3,
    /// Stale or wrong-table generational handle lookup.
    Generation = 4,
    /// Explicit unrecoverable panic.
    Panic = 5,
    /// Failed `assert` statement.
    Assert = 6,
    /// Allocator exhaustion.
    Oom = 7,
    /// Reached supposedly unreachable branch.
    Unreachable = 8,
    /// Runtime exclusivity / aliased `pair_mut` trap.
    Exclusivity = 9,
    /// Misaligned memory or GPU buffer access.
    Alignment = 10,
    /// Wrong table.
    WrongTable = 11,
    /// Generation exhausted.
    GenerationExhausted = 12,
    /// Invalid enum tag.
    InvalidEnumTag = 13,
    /// Missing capability.
    MissingCapability = 14,
    /// Invalid refinement.
    InvalidRefinement = 15,
    /// Allocation in no alloc.
    AllocationInNoAlloc = 16,
    /// World constraint.
    WorldConstraint = 17,
}

impl TrapCode {
    /// All standardized trap codes in ascending discriminant order.
    pub const ALL: [TrapCode; 18] = [
        TrapCode::Ok,
        TrapCode::Overflow,
        TrapCode::DivZero,
        TrapCode::Bounds,
        TrapCode::Generation,
        TrapCode::Panic,
        TrapCode::Assert,
        TrapCode::Oom,
        TrapCode::Unreachable,
        TrapCode::Exclusivity,
        TrapCode::Alignment,
        TrapCode::WrongTable,
        TrapCode::GenerationExhausted,
        TrapCode::InvalidEnumTag,
        TrapCode::MissingCapability,
        TrapCode::InvalidRefinement,
        TrapCode::AllocationInNoAlloc,
        TrapCode::WorldConstraint,
    ];

    /// Symbolic uppercase name matching `SLIME_TRAP` in JS and `SlimeTrapCode` in C.
    pub fn name(self) -> &'static str {
        match self {
            TrapCode::Ok => "OK",
            TrapCode::Overflow => "OVERFLOW",
            TrapCode::DivZero => "DIV_ZERO",
            TrapCode::Bounds => "BOUNDS",
            TrapCode::Generation => "GENERATION",
            TrapCode::Panic => "PANIC",
            TrapCode::Assert => "ASSERT",
            TrapCode::Oom => "OOM",
            TrapCode::Unreachable => "UNREACHABLE",
            TrapCode::Exclusivity => "EXCLUSIVITY",
            TrapCode::Alignment => "ALIGNMENT",
            TrapCode::WrongTable => "WRONG_TABLE",
            TrapCode::GenerationExhausted => "GENERATION_EXHAUSTED",
            TrapCode::InvalidEnumTag => "INVALID_ENUM_TAG",
            TrapCode::MissingCapability => "MISSING_CAPABILITY",
            TrapCode::InvalidRefinement => "INVALID_REFINEMENT",
            TrapCode::AllocationInNoAlloc => "ALLOCATION_IN_NO_ALLOC",
            TrapCode::WorldConstraint => "WORLD_CONSTRAINT",
        }
    }
}

/// Target ABI pointer/size width parameters for deterministic layout calculation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TargetAbi {
    /// Pointer and `usize` width in bytes (`4` for `wasm32`, `8` for `x86_64`/`aarch64`).
    pub ptr_bytes: usize,
    /// Maximum alignment of `i64`/`u64`/`f64` (`8` on both `wasm32` and `x86_64`).
    pub align_64: usize,
}

impl TargetAbi {
    /// Freestanding `wasm32-unknown-unknown` ABI (32-bit pointers, 8-byte 64-bit scalars).
    pub const WASM32: TargetAbi = TargetAbi {
        ptr_bytes: 4,
        align_64: 8,
    };

    /// Standard 64-bit LP64 / SysV native ABI (`x86_64-unknown-linux-gnu`, `aarch64`).
    pub const NATIVE64: TargetAbi = TargetAbi {
        ptr_bytes: 8,
        align_64: 8,
    };
}

/// Identifier for an exported `@copy` struct in an [`ExportModule`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StructId(pub usize);

/// Identifier for an exported enum in an [`ExportModule`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EnumId(pub usize);

/// Identifier for an opaque owned handle in an [`ExportModule`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HandleId(pub usize);

/// ABI-stable type that may cross the TypeScript/WASM or C boundary.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum AbiType {
    /// Zero-sized unit type (`()`).
    Void,
    /// 1-byte boolean (`0` or `1`).
    Bool,
    /// Signed 8-bit integer.
    I8,
    /// Unsigned 8-bit integer.
    U8,
    /// Signed 16-bit integer.
    I16,
    /// Unsigned 16-bit integer.
    U16,
    /// Signed 32-bit integer.
    I32,
    /// Unsigned 32-bit integer.
    U32,
    /// Signed 64-bit integer.
    I64,
    /// Unsigned 64-bit integer.
    U64,
    /// Pointer-sized signed integer (`isize`).
    Isize,
    /// Pointer-sized unsigned integer (`usize`).
    Usize,
    /// IEEE-754 binary32 float.
    F32,
    /// IEEE-754 binary64 float.
    F64,
    /// Two-component `f32` vector (`x`, `y`), matching `SlimeVec2`.
    Vec2,
    /// Three-component `f32` vector (`x`, `y`, `z`), matching `SlimeVec3` (12 bytes, align 4).
    Vec3,
    /// Four-component `f32` vector (`x`, `y`, `z`, `w`), matching `SlimeVec4`.
    Vec4,
    /// 4x4 column-major `f32` matrix (`cols[16]`), matching `SlimeMat4`.
    Mat4,
    /// Borrowed UTF-8 string slice `(ptr, len)`.
    Str,
    /// Borrowed contiguous slice view `(ptr, len)`.
    Slice {
        /// Element type (must be fixed-size ABI data, not `Void`, `Slice`, or `Str`).
        elem: Box<AbiType>,
        /// Whether callee may mutate elements in place (copied back in JS wrappers).
        mutable: bool,
    },
    /// `@copy` struct with deterministic C layout.
    Struct(StructId),
    /// Unit-only or tagged-union enum.
    Enum(EnumId),
    /// Fixed-length tuple `(T0, T1, ...)`.
    Tuple(Vec<AbiType>),
    /// Fixed-size inline array, distinct from a borrowed slice descriptor.
    Array(Box<AbiType>, usize),
    /// `Option<T>` (`uint8_t is_some` + aligned payload).
    Option(Box<AbiType>),
    /// `Result<T, E>` (`uint8_t is_ok` + aligned union payload).
    Result {
        /// Success payload type (`AbiType::Void` permitted).
        ok: Box<AbiType>,
        /// Error payload type (`AbiType::Void` permitted).
        err: Box<AbiType>,
    },
    /// Opaque owned handle (`u32` handle token paired with a destructor export).
    Handle(HandleId),
    /// Type-erased C callback closure (`fn`, `user_data`, optional `drop_ctx`, `flags`).
    Callback {
        /// Callback parameter types (must not contain `Void`).
        params: Vec<AbiType>,
        /// Callback return type (`Void` permitted).
        ret: Box<AbiType>,
        /// Whether the callback may be invoked concurrently from multiple threads.
        thread_safe: bool,
        /// Whether reentrant calls into the boundary are permitted while active.
        reentrant: bool,
    },
    /// Exactly-once async completion record (`on_complete`, `user_data`, `drop_ctx`, `cancel`, `state`).
    AsyncCompletion {
        /// Payload type delivered on success (`Void` permitted).
        result: Box<AbiType>,
    },
    /// Caller-owned writable buffer descriptor (`ptr`, `cap`, `len`, `align`).
    CallerBuffer,
    /// Allocator-provenance owned buffer (`ptr`, `len`, `cap`, `align`, `flags`, `provenance`).
    OwnedBuffer,
    /// Structured non-unwinding error envelope (`SlimeAbiError`).
    AbiError,
}

impl AbiType {
    /// Returns true if this type is passed/returned directly as a single WASM scalar.
    pub fn is_wasm_scalar(&self) -> bool {
        matches!(
            self,
            AbiType::Bool
                | AbiType::I8
                | AbiType::U8
                | AbiType::I16
                | AbiType::U16
                | AbiType::I32
                | AbiType::U32
                | AbiType::I64
                | AbiType::U64
                | AbiType::Isize | AbiType::Usize
                | AbiType::F32
                | AbiType::F64
                | AbiType::Handle(_)
        )
    }

    /// Returns true if this type lowers to a `(ptr, len)` fat-pointer pair.
    pub fn is_fat_ptr(&self) -> bool {
        matches!(self, AbiType::Slice { .. } | AbiType::Str)
    }

    /// Returns true if this type is passed via pointer in the Slime WASM/indirect ABI.
    pub fn is_indirect_wasm(&self) -> bool {
        !matches!(self, AbiType::Void) && !self.is_wasm_scalar() && !self.is_fat_ptr()
    }
}

/// Struct field descriptor in an [`AbiStruct`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbiField {
    /// Field identifier.
    pub name: String,
    /// Field ABI type.
    pub ty: AbiType,
    /// Optional documentation comment.
    pub doc: Option<String>,
}

/// Exported `@copy` struct definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbiStruct {
    /// Struct name (must be unique in module).
    pub name: String,
    /// Ordered fields.
    pub fields: Vec<AbiField>,
    /// Optional documentation comment.
    pub doc: Option<String>,
}

/// Variant definition inside an [`AbiEnum`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbiEnumVariant {
    /// Variant name.
    pub name: String,
    /// Optional payload type (`None` for unit variants).
    pub payload: Option<AbiType>,
    /// Optional explicit integer discriminant (defaults to index order).
    pub tag: i32,
}

/// Exported enum definition (unit-only enums lower to `int32_t`; data enums to tagged unions).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbiEnum {
    /// Enum name.
    pub name: String,
    /// Variants in declaration order.
    pub variants: Vec<AbiEnumVariant>,
    /// Optional documentation comment.
    pub doc: Option<String>,
}

impl AbiEnum {
    /// Returns true if every variant has no payload.
    pub fn is_unit_only(&self) -> bool {
        self.variants.iter().all(|v| v.payload.is_none())
    }
}

/// Opaque owned handle declaration with explicit destructor symbol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpaqueHandle {
    /// Logical handle type name (e.g., `PhysicsWorld`).
    pub name: String,
    /// Exported destructor function symbol taking the handle token and freeing resources.
    pub destroy_symbol: String,
    /// Optional documentation comment.
    pub doc: Option<String>,
}

/// Function parameter descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbiParam {
    /// Parameter name.
    pub name: String,
    /// Parameter ABI type.
    pub ty: AbiType,
}

/// Exported function declaration (`@export` or `@export("custom_symbol")`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbiFunc {
    /// Idiomatic Slime/TypeScript function name (e.g., `integrate_batch`).
    pub name: String,
    /// Actual exported C / WASM symbol name (e.g., `slime_physics_integrate_batch`).
    pub export_symbol: String,
    /// Ordered parameters.
    pub params: Vec<AbiParam>,
    /// Return type (`AbiType::Void` for unit).
    pub ret: AbiType,
    /// Whether the function is verified `@no_alloc`.
    pub no_alloc: bool,
    /// Optional documentation comment.
    pub doc: Option<String>,
}

/// Module-level binary size budget (`@!budget(...)`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct BudgetDecl {
    /// Maximum raw linked binary size in KiB (`1024`-byte units).
    pub max_binary_kb: Option<f64>,
    /// Maximum gzipped WebAssembly size in KiB (`1024`-byte units).
    pub max_gzip_kb: Option<f64>,
    /// Maximum code-section size in KiB (`1024`-byte units).
    pub max_code_kb: Option<f64>,
}

/// Complete compiler-ready export specification for a Slime library module.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ExportModule {
    /// Module / package name (used for header guards and generated identifiers).
    pub name: String,
    /// Optional module-level doc comment.
    pub doc: Option<String>,
    /// Exported `@copy` structs.
    pub structs: Vec<AbiStruct>,
    /// Exported enums.
    pub enums: Vec<AbiEnum>,
    /// Exported opaque owned handles.
    pub handles: Vec<OpaqueHandle>,
    /// Exported functions.
    pub functions: Vec<AbiFunc>,
    /// Declared size budgets.
    pub budget: BudgetDecl,
    /// Source spans for exported C names, keyed by the diagnostic kind and emitted name.
    pub c_name_spans: std::collections::BTreeMap<(&'static str, String), slime_diagnostics::Span>,
}

impl ExportModule {
    /// Creates an empty export module.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ..Self::default()
        }
    }

    /// Registers an exported struct and returns its [`StructId`].
    pub fn add_struct(&mut self, s: AbiStruct) -> StructId {
        let id = StructId(self.structs.len());
        self.structs.push(s);
        id
    }

    /// Registers an exported enum and returns its [`EnumId`].
    pub fn add_enum(&mut self, e: AbiEnum) -> EnumId {
        let id = EnumId(self.enums.len());
        self.enums.push(e);
        id
    }

    /// Registers an opaque owned handle and returns its [`HandleId`].
    pub fn add_handle(&mut self, h: OpaqueHandle) -> HandleId {
        let id = HandleId(self.handles.len());
        self.handles.push(h);
        id
    }

    /// Registers an exported function.
    pub fn add_function(&mut self, f: AbiFunc) {
        self.functions.push(f);
    }

    /// Validates identifiers, references, handle destructors, slice element types,
    /// and absence of cyclic by-value struct/enum definitions.
    pub fn validate(&self) -> Result<(), AbiError> {
        if !is_valid_ident(&self.name) {
            return Err(AbiError::InvalidIdent {
                kind: "module",
                name: self.name.clone(),
            });
        }

        let mut type_names = BTreeSet::new();
        for s in &self.structs {
            if !is_valid_ident(&s.name) {
                return Err(AbiError::InvalidIdent {
                    kind: "struct",
                    name: s.name.clone(),
                });
            }
            if !type_names.insert(s.name.clone()) {
                return Err(AbiError::DuplicateName {
                    kind: "type",
                    name: s.name.clone(),
                });
            }
            if s.fields.is_empty() {
                return Err(AbiError::EmptyAggregate {
                    kind: "struct",
                    name: s.name.clone(),
                });
            }
            let mut field_names = BTreeSet::new();
            for f in &s.fields {
                if !is_valid_ident(&f.name) {
                    return Err(AbiError::InvalidIdent {
                        kind: "field",
                        name: f.name.clone(),
                    });
                }
                if !field_names.insert(f.name.clone()) {
                    return Err(AbiError::DuplicateName {
                        kind: "field",
                        name: format!("{}.{}", s.name, f.name),
                    });
                }
                self.validate_type(&f.ty, false)?;
            }
        }

        for e in &self.enums {
            if !is_valid_ident(&e.name) {
                return Err(AbiError::InvalidIdent {
                    kind: "enum",
                    name: e.name.clone(),
                });
            }
            if !type_names.insert(e.name.clone()) {
                return Err(AbiError::DuplicateName {
                    kind: "type",
                    name: e.name.clone(),
                });
            }
            if e.variants.is_empty() {
                return Err(AbiError::EmptyAggregate {
                    kind: "enum",
                    name: e.name.clone(),
                });
            }
            let mut tags = BTreeSet::new();
            let mut vnames = BTreeSet::new();
            for v in &e.variants {
                if !is_valid_ident(&v.name) {
                    return Err(AbiError::InvalidIdent {
                        kind: "enum variant",
                        name: v.name.clone(),
                    });
                }
                if !vnames.insert(v.name.clone()) {
                    return Err(AbiError::DuplicateName {
                        kind: "enum variant",
                        name: format!("{}.{}", e.name, v.name),
                    });
                }
                if !tags.insert(v.tag) {
                    return Err(AbiError::DuplicateEnumTag {
                        enum_name: e.name.clone(),
                        tag: v.tag,
                    });
                }
                if let Some(payload) = &v.payload {
                    self.validate_type(payload, false)?;
                }
            }
        }

        let mut destroy_syms = BTreeSet::new();
        for h in &self.handles {
            if !is_valid_ident(&h.name) {
                return Err(AbiError::InvalidIdent {
                    kind: "handle",
                    name: h.name.clone(),
                });
            }
            if !is_valid_ident(&h.destroy_symbol) {
                return Err(AbiError::InvalidIdent {
                    kind: "handle destructor",
                    name: h.destroy_symbol.clone(),
                });
            }
            if !type_names.insert(h.name.clone()) {
                return Err(AbiError::DuplicateName {
                    kind: "type",
                    name: h.name.clone(),
                });
            }
            if !destroy_syms.insert(h.destroy_symbol.clone()) {
                return Err(AbiError::DuplicateName {
                    kind: "handle destructor",
                    name: h.destroy_symbol.clone(),
                });
            }
        }

        let mut fn_names = BTreeSet::new();
        let mut symbols = BTreeSet::new();
        for f in &self.functions {
            if !is_valid_ident(&f.name) {
                return Err(AbiError::InvalidIdent {
                    kind: "function",
                    name: f.name.clone(),
                });
            }
            if !is_valid_ident(&f.export_symbol) {
                return Err(AbiError::InvalidIdent {
                    kind: "export symbol",
                    name: f.export_symbol.clone(),
                });
            }
            if !fn_names.insert(f.name.clone()) {
                return Err(AbiError::DuplicateName {
                    kind: "function",
                    name: f.name.clone(),
                });
            }
            if !symbols.insert(f.export_symbol.clone()) {
                return Err(AbiError::DuplicateName {
                    kind: "export symbol",
                    name: f.export_symbol.clone(),
                });
            }
            let mut pnames = BTreeSet::new();
            for p in &f.params {
                if !is_valid_ident(&p.name) {
                    return Err(AbiError::InvalidIdent {
                        kind: "parameter",
                        name: p.name.clone(),
                    });
                }
                if !pnames.insert(p.name.clone()) {
                    return Err(AbiError::DuplicateName {
                        kind: "parameter",
                        name: format!("{}.{}", f.name, p.name),
                    });
                }
                self.validate_type(&p.ty, true)?;
                if matches!(p.ty, AbiType::Void) {
                    return Err(AbiError::InvalidVoidPosition {
                        context: format!("parameter `{}.{}`", f.name, p.name),
                    });
                }
            }
            self.validate_type(&f.ret, true)?;
        }

        // If a handle's destructor symbol also appears in `functions`, require matching signature.
        for (hi, h) in self.handles.iter().enumerate() {
            if let Some(f) = self.functions.iter().find(|f| f.export_symbol == h.destroy_symbol) {
                let sig_ok = f.params.len() == 1
                    && matches!(f.params[0].ty, AbiType::Handle(id) if id.0 == hi)
                    && matches!(f.ret, AbiType::Void);
                if !sig_ok {
                    return Err(AbiError::DuplicateName {
                        kind: "handle destructor signature mismatch",
                        name: h.destroy_symbol.clone(),
                    });
                }
            }
        }

        // Reject cyclic by-value struct/enum definitions via DFS coloring.
        let mut visiting = BTreeSet::new();
        let mut visited = BTreeSet::new();
        for i in 0..self.structs.len() {
            self.check_struct_cycle(StructId(i), &mut visiting, &mut visited)?;
        }
        for i in 0..self.enums.len() {
            self.check_enum_cycle(EnumId(i), &mut visiting, &mut visited)?;
        }

        // Reject size/offset overflow on both 32-bit and 64-bit targets.
        for target in [TargetAbi::WASM32, TargetAbi::NATIVE64] {
            let ctx = LayoutContext {
                module: self,
                handles: &[],
            };
            for i in 0..self.structs.len() {
                let _ = ctx.checked_of(&AbiType::Struct(StructId(i)), target)?;
            }
            for i in 0..self.enums.len() {
                let _ = ctx.checked_of(&AbiType::Enum(EnumId(i)), target)?;
            }
            for f in &self.functions {
                for p in &f.params {
                    let _ = ctx.checked_of(&p.ty, target)?;
                }
                let _ = ctx.checked_of(&f.ret, target)?;
            }
        }

        if let Some(v) = self.budget.max_binary_kb {
            if !v.is_finite() || v < 0.0 {
                return Err(AbiError::InvalidBudget("max_binary_kb"));
            }
        }
        if let Some(v) = self.budget.max_gzip_kb {
            if !v.is_finite() || v < 0.0 {
                return Err(AbiError::InvalidBudget("max_gzip_kb"));
            }
        }
        if let Some(v) = self.budget.max_code_kb {
            if !v.is_finite() || v < 0.0 {
                return Err(AbiError::InvalidBudget("max_code_kb"));
            }
        }

        Ok(())
    }

    fn validate_type(&self, ty: &AbiType, allow_void: bool) -> Result<(), AbiError> {
        match ty {
            AbiType::Void => {
                if allow_void {
                    Ok(())
                } else {
                    Err(AbiError::InvalidVoidPosition {
                        context: "value position".to_string(),
                    })
                }
            }
            AbiType::Bool
            | AbiType::I8
            | AbiType::U8
            | AbiType::I16
            | AbiType::U16
            | AbiType::I32
            | AbiType::U32
            | AbiType::I64
            | AbiType::U64
            | AbiType::Isize | AbiType::Usize
            | AbiType::F32
            | AbiType::F64
            | AbiType::Vec2
            | AbiType::Vec3
            | AbiType::Vec4
            | AbiType::Mat4
            | AbiType::Str => Ok(()),
            AbiType::Slice { elem, .. } => {
                if elem.is_fat_ptr() || matches!(**elem, AbiType::Void) {
                    return Err(AbiError::InvalidSliceElement {
                        detail: format!("{elem:?}"),
                    });
                }
                self.validate_type(elem, false)
            }
            AbiType::Struct(id) => {
                if id.0 >= self.structs.len() {
                    Err(AbiError::UnknownTypeId {
                        kind: "struct",
                        id: id.0,
                    })
                } else {
                    Ok(())
                }
            }
            AbiType::Enum(id) => {
                if id.0 >= self.enums.len() {
                    Err(AbiError::UnknownTypeId {
                        kind: "enum",
                        id: id.0,
                    })
                } else {
                    Ok(())
                }
            }
            AbiType::Handle(id) => {
                if id.0 >= self.handles.len() {
                    Err(AbiError::UnknownTypeId {
                        kind: "handle",
                        id: id.0,
                    })
                } else {
                    Ok(())
                }
            }
            AbiType::Tuple(elems) => {
                if elems.is_empty() {
                    return Err(AbiError::EmptyAggregate {
                        kind: "tuple",
                        name: "()".to_string(),
                    });
                }
                for e in elems {
                    self.validate_type(e, false)?;
                }
                Ok(())
            }
            AbiType::Array(_, 0) => Err(AbiError::EmptyAggregate {
                kind: "array", name: "[_; 0]".to_string(),
            }),
            AbiType::Array(inner, _) | AbiType::Option(inner) => self.validate_type(inner, false),
            AbiType::Result { ok, err } => {
                self.validate_type(ok, true)?;
                self.validate_type(err, true)
            }
            AbiType::Callback { params, ret, .. } => {
                for p in params {
                    self.validate_type(p, false)?;
                }
                self.validate_type(ret, true)
            }
            AbiType::AsyncCompletion { result } => self.validate_type(result, true),
            AbiType::CallerBuffer | AbiType::OwnedBuffer | AbiType::AbiError => Ok(()),
        }
    }

    fn check_struct_cycle(
        &self,
        id: StructId,
        visiting: &mut BTreeSet<(u8, usize)>,
        visited: &mut BTreeSet<(u8, usize)>,
    ) -> Result<(), AbiError> {
        let key = (0, id.0);
        if visited.contains(&key) {
            return Ok(());
        }
        if !visiting.insert(key) {
            return Err(AbiError::CyclicType {
                name: self.structs[id.0].name.clone(),
            });
        }
        for f in &self.structs[id.0].fields {
            self.check_type_cycle(&f.ty, visiting, visited)?;
        }
        visiting.remove(&key);
        visited.insert(key);
        Ok(())
    }

    fn check_enum_cycle(
        &self,
        id: EnumId,
        visiting: &mut BTreeSet<(u8, usize)>,
        visited: &mut BTreeSet<(u8, usize)>,
    ) -> Result<(), AbiError> {
        let key = (1, id.0);
        if visited.contains(&key) {
            return Ok(());
        }
        if !visiting.insert(key) {
            return Err(AbiError::CyclicType {
                name: self.enums[id.0].name.clone(),
            });
        }
        for v in &self.enums[id.0].variants {
            if let Some(payload) = &v.payload {
                self.check_type_cycle(payload, visiting, visited)?;
            }
        }
        visiting.remove(&key);
        visited.insert(key);
        Ok(())
    }

    fn check_type_cycle(
        &self,
        ty: &AbiType,
        visiting: &mut BTreeSet<(u8, usize)>,
        visited: &mut BTreeSet<(u8, usize)>,
    ) -> Result<(), AbiError> {
        match ty {
            AbiType::Struct(id) => self.check_struct_cycle(*id, visiting, visited),
            AbiType::Enum(id) => self.check_enum_cycle(*id, visiting, visited),
            AbiType::Tuple(elems) => {
                for e in elems {
                    self.check_type_cycle(e, visiting, visited)?;
                }
                Ok(())
            }
            AbiType::Array(inner, _) | AbiType::Option(inner) => self.check_type_cycle(inner, visiting, visited),
            AbiType::Result { ok, err } => {
                self.check_type_cycle(ok, visiting, visited)?;
                self.check_type_cycle(err, visiting, visited)
            }
            // Slices sit behind a pointer, breaking value-layout cycles.
            _ => Ok(()),
        }
    }

    /// Computes exact byte size, alignment, and field/payload offsets for `ty` under `target`.
    pub fn layout_of(&self, ty: &AbiType, target: TargetAbi) -> Result<TypeLayout, AbiError> {
        self.validate_type(ty, true)?;
        LayoutContext {
            module: self,
            handles: &[],
        }
        .checked_of(ty, target)
    }

    pub(crate) fn layout_unchecked(&self, ty: &AbiType, target: TargetAbi) -> TypeLayout {
        LayoutContext {
            module: self,
            handles: &[],
        }
        .of(ty, target)
    }

    /// Computes a deterministic 64-bit FNV-1a interface fingerprint for versioned ABI checks.
    pub fn abi_digest(&self, target: TargetAbi) -> Result<u64, AbiError> {
        self.abi_digest_with_handles(target, &[])
    }

    /// Computes a deterministic 64-bit FNV-1a fingerprint including concrete native handle layouts.
    pub fn abi_digest_with_handles(
        &self,
        target: TargetAbi,
        handles: &[(usize, usize)],
    ) -> Result<u64, AbiError> {
        self.validate()?;
        let ctx = LayoutContext { module: self, handles };
        let mut h = Fnv64::new();
        h.u32(SLIME_ABI_VERSION);
        h.u32(target.ptr_bytes as u32);
        h.u32(target.align_64 as u32);
        h.str(&self.name);
        h.usize(self.structs.len());
        for (i, s) in self.structs.iter().enumerate() {
            h.str(c_symbol_name(&s.name).as_ref());
            let l = ctx.checked_of(&AbiType::Struct(StructId(i)), target)?;
            h.usize(l.size);
            h.usize(l.align);
            h.usize(s.fields.len());
            for (f, fl) in s.fields.iter().zip(&l.fields) {
                h.str(&f.name);
                self.hash_abi_type(&f.ty, &mut h);
                h.usize(fl.offset);
                h.usize(fl.size);
                h.usize(fl.align);
            }
        }
        h.usize(self.enums.len());
        for (i, e) in self.enums.iter().enumerate() {
            h.str(c_symbol_name(&e.name).as_ref());
            let l = ctx.checked_of(&AbiType::Enum(EnumId(i)), target)?;
            h.usize(l.size);
            h.usize(l.align);
            h.usize(e.variants.len());
            for v in &e.variants {
                h.str(&v.name);
                h.u32(v.tag as u32);
                match &v.payload {
                    Some(p) => {
                        h.u8(1);
                        self.hash_abi_type(p, &mut h);
                    }
                    None => h.u8(0),
                }
            }
        }
        h.usize(self.handles.len());
        for (i, hd) in self.handles.iter().enumerate() {
            h.str(c_symbol_name(&hd.name).as_ref());
            h.str(&hd.destroy_symbol);
            let (sz, al) = handles.get(i).copied().unwrap_or((4, 4));
            h.usize(sz);
            h.usize(al);
        }
        h.usize(self.functions.len());
        for f in &self.functions {
            h.str(&f.name);
            h.str(&f.export_symbol);
            h.u8(u8::from(f.no_alloc));
            h.usize(f.params.len());
            for p in &f.params {
                h.str(&p.name);
                self.hash_abi_type(&p.ty, &mut h);
            }
            self.hash_abi_type(&f.ret, &mut h);
        }
        Ok(h.finish())
    }

    fn hash_abi_type(&self, ty: &AbiType, h: &mut Fnv64) {
        match ty {
            AbiType::Void => h.u8(0),
            AbiType::Bool => h.u8(1),
            AbiType::I8 => h.u8(2),
            AbiType::U8 => h.u8(3),
            AbiType::I16 => h.u8(4),
            AbiType::U16 => h.u8(5),
            AbiType::I32 => h.u8(6),
            AbiType::U32 => h.u8(7),
            AbiType::I64 => h.u8(8),
            AbiType::U64 => h.u8(9),
            AbiType::Isize => h.u8(10),
            AbiType::Usize => h.u8(11),
            AbiType::F32 => h.u8(12),
            AbiType::F64 => h.u8(13),
            AbiType::Vec2 => h.u8(14),
            AbiType::Vec3 => h.u8(15),
            AbiType::Vec4 => h.u8(16),
            AbiType::Mat4 => h.u8(17),
            AbiType::Str => h.u8(18),
            AbiType::Slice { elem, mutable } => {
                h.u8(19);
                h.u8(u8::from(*mutable));
                self.hash_abi_type(elem, h);
            }
            AbiType::Struct(id) => {
                h.u8(20);
                h.str(c_symbol_name(&self.structs[id.0].name).as_ref());
            }
            AbiType::Enum(id) => {
                h.u8(21);
                h.str(c_symbol_name(&self.enums[id.0].name).as_ref());
            }
            AbiType::Tuple(elems) => {
                h.u8(22);
                h.usize(elems.len());
                for e in elems {
                    self.hash_abi_type(e, h);
                }
            }
            AbiType::Array(elem, len) => {
                h.u8(23);
                h.usize(*len);
                self.hash_abi_type(elem, h);
            }
            AbiType::Option(inner) => {
                h.u8(24);
                self.hash_abi_type(inner, h);
            }
            AbiType::Result { ok, err } => {
                h.u8(25);
                self.hash_abi_type(ok, h);
                self.hash_abi_type(err, h);
            }
            AbiType::Handle(id) => {
                h.u8(26);
                h.str(c_symbol_name(&self.handles[id.0].name).as_ref());
            }
            AbiType::Callback { params, ret, thread_safe, reentrant } => {
                h.u8(27);
                h.u8(u8::from(*thread_safe));
                h.u8(u8::from(*reentrant));
                h.usize(params.len());
                for p in params {
                    self.hash_abi_type(p, h);
                }
                self.hash_abi_type(ret, h);
            }
            AbiType::AsyncCompletion { result } => {
                h.u8(28);
                self.hash_abi_type(result, h);
            }
            AbiType::CallerBuffer => h.u8(29),
            AbiType::OwnedBuffer => h.u8(30),
            AbiType::AbiError => h.u8(31),
        }
    }

    pub(crate) fn structural_type_key(&self, ty: &AbiType) -> String {
        let mut h = Fnv64::new();
        self.hash_abi_type(ty, &mut h);
        format!("{:016x}:{:?}", h.finish(), self.type_name_parts(ty))
    }

    fn type_name_parts(&self, ty: &AbiType) -> String {
        match ty {
            AbiType::Struct(id) => format!("S({})", c_symbol_name(&self.structs[id.0].name)),
            AbiType::Enum(id) => format!("E({})", c_symbol_name(&self.enums[id.0].name)),
            AbiType::Handle(id) => format!("H({})", c_symbol_name(&self.handles[id.0].name)),
            AbiType::Slice { elem, mutable } => {
                format!("Sl({},{})", u8::from(*mutable), self.type_name_parts(elem))
            }
            AbiType::Tuple(elems) => {
                let ps: Vec<String> = elems.iter().map(|e| self.type_name_parts(e)).collect();
                format!("T({})", ps.join(","))
            }
            AbiType::Array(elem, len) => format!("A({},{len})", self.type_name_parts(elem)),
            AbiType::Option(inner) => format!("O({})", self.type_name_parts(inner)),
            AbiType::Result { ok, err } => {
                format!("R({},{})", self.type_name_parts(ok), self.type_name_parts(err))
            }
            AbiType::Callback { params, ret, thread_safe, reentrant } => {
                let ps: Vec<String> = params.iter().map(|p| self.type_name_parts(p)).collect();
                format!(
                    "Cb({},{},{},{})",
                    ps.join(","),
                    self.type_name_parts(ret),
                    u8::from(*thread_safe),
                    u8::from(*reentrant)
                )
            }
            AbiType::AsyncCompletion { result } => {
                format!("Ac({})", self.type_name_parts(result))
            }
            other => format!("{other:?}"),
        }
    }
}

struct Fnv64(u64);

impl Fnv64 {
    fn new() -> Self {
        Self(0xcbf29ce484222325)
    }
    fn bytes(&mut self, data: &[u8]) {
        for &b in data {
            self.0 ^= u64::from(b);
            self.0 = self.0.wrapping_mul(0x100000001b3);
        }
    }
    fn u8(&mut self, v: u8) {
        self.bytes(&[v]);
    }
    fn u32(&mut self, v: u32) {
        self.bytes(&v.to_le_bytes());
    }
    fn usize(&mut self, v: usize) {
        self.bytes(&(v as u64).to_le_bytes());
    }
    fn str(&mut self, s: &str) {
        self.usize(s.len());
        self.bytes(s.as_bytes());
    }
    fn finish(self) -> u64 {
        self.0
    }
}

/// Describes a breaking ABI mismatch detected by [`check_abi_compatibility`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbiIncompatibility {
    /// Item kind (`"struct"`, `"enum"`, `"handle"`, `"function"`, `"module"`).
    pub kind: &'static str,
    /// Item name or export symbol.
    pub name: String,
    /// Human-readable description of the incompatibility.
    pub reason: String,
}

impl fmt::Display for AbiIncompatibility {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} `{}`: {}", self.kind, self.name, self.reason)
    }
}

/// Rejects incompatible declarations between an expected and actual [`ExportModule`] on `target`.
pub fn check_abi_compatibility(
    expected: &ExportModule,
    actual: &ExportModule,
    target: TargetAbi,
) -> Result<(), Vec<AbiIncompatibility>> {
    let mut issues = Vec::new();
    if let Err(e) = expected.validate() {
        issues.push(AbiIncompatibility {
            kind: "module",
            name: expected.name.clone(),
            reason: format!("expected module invalid: {e}"),
        });
    }
    if let Err(e) = actual.validate() {
        issues.push(AbiIncompatibility {
            kind: "module",
            name: actual.name.clone(),
            reason: format!("actual module invalid: {e}"),
        });
    }
    if !issues.is_empty() {
        return Err(issues);
    }

    let exp_structs: BTreeMap<String, usize> = expected
        .structs
        .iter()
        .enumerate()
        .map(|(i, s)| (c_symbol_name(&s.name).into_owned(), i))
        .collect();
    let act_structs: BTreeMap<String, usize> = actual
        .structs
        .iter()
        .enumerate()
        .map(|(i, s)| (c_symbol_name(&s.name).into_owned(), i))
        .collect();
    for (name, ei) in &exp_structs {
        let Some(&ai) = act_structs.get(name) else {
            issues.push(AbiIncompatibility {
                kind: "struct",
                name: name.clone(),
                reason: "missing exported struct".to_owned(),
            });
            continue;
        };
        let es = &expected.structs[*ei];
        let a_s = &actual.structs[ai];
        let el = expected.layout_unchecked(&AbiType::Struct(StructId(*ei)), target);
        let al = actual.layout_unchecked(&AbiType::Struct(StructId(ai)), target);
        if el.size != al.size || el.align != al.align {
            issues.push(AbiIncompatibility {
                kind: "struct",
                name: name.clone(),
                reason: format!(
                    "layout changed from (size={}, align={}) to (size={}, align={})",
                    el.size, el.align, al.size, al.align
                ),
            });
        }
        if es.fields.len() != a_s.fields.len() {
            issues.push(AbiIncompatibility {
                kind: "struct",
                name: name.clone(),
                reason: format!(
                    "field count changed from {} to {}",
                    es.fields.len(),
                    a_s.fields.len()
                ),
            });
            continue;
        }
        for ((ef, efl), (af, afl)) in es
            .fields
            .iter()
            .zip(&el.fields)
            .zip(a_s.fields.iter().zip(&al.fields))
        {
            if ef.name != af.name
                || efl.offset != afl.offset
                || expected.structural_type_key(&ef.ty) != actual.structural_type_key(&af.ty)
            {
                issues.push(AbiIncompatibility {
                    kind: "struct",
                    name: name.clone(),
                    reason: format!(
                        "field mismatch: expected `{}` @{} ({}) vs `{}` @{} ({})",
                        ef.name,
                        efl.offset,
                        expected.type_name_parts(&ef.ty),
                        af.name,
                        afl.offset,
                        actual.type_name_parts(&af.ty),
                    ),
                });
            }
        }
    }

    let exp_enums: BTreeMap<String, usize> = expected
        .enums
        .iter()
        .enumerate()
        .map(|(i, e)| (c_symbol_name(&e.name).into_owned(), i))
        .collect();
    let act_enums: BTreeMap<String, usize> = actual
        .enums
        .iter()
        .enumerate()
        .map(|(i, e)| (c_symbol_name(&e.name).into_owned(), i))
        .collect();
    for (name, ei) in &exp_enums {
        let Some(&ai) = act_enums.get(name) else {
            issues.push(AbiIncompatibility {
                kind: "enum",
                name: name.clone(),
                reason: "missing exported enum".to_owned(),
            });
            continue;
        };
        let ee = &expected.enums[*ei];
        let ae = &actual.enums[ai];
        if ee.variants.len() != ae.variants.len() {
            issues.push(AbiIncompatibility {
                kind: "enum",
                name: name.clone(),
                reason: format!(
                    "variant count changed from {} to {}",
                    ee.variants.len(),
                    ae.variants.len()
                ),
            });
            continue;
        }
        for (ev, av) in ee.variants.iter().zip(&ae.variants) {
            let ek = ev.payload.as_ref().map(|p| expected.structural_type_key(p));
            let ak = av.payload.as_ref().map(|p| actual.structural_type_key(p));
            if ev.name != av.name || ev.tag != av.tag || ek != ak {
                issues.push(AbiIncompatibility {
                    kind: "enum",
                    name: name.clone(),
                    reason: format!(
                        "variant mismatch: expected `{}={}` vs `{}={}`",
                        ev.name, ev.tag, av.name, av.tag
                    ),
                });
            }
        }
    }

    let exp_handles: BTreeMap<String, &OpaqueHandle> = expected
        .handles
        .iter()
        .map(|h| (c_symbol_name(&h.name).into_owned(), h))
        .collect();
    let act_handles: BTreeMap<String, &OpaqueHandle> = actual
        .handles
        .iter()
        .map(|h| (c_symbol_name(&h.name).into_owned(), h))
        .collect();
    for (name, eh) in &exp_handles {
        match act_handles.get(name) {
            None => issues.push(AbiIncompatibility {
                kind: "handle",
                name: name.clone(),
                reason: "missing exported opaque handle".to_owned(),
            }),
            Some(ah) if ah.destroy_symbol != eh.destroy_symbol => issues.push(AbiIncompatibility {
                kind: "handle",
                name: name.clone(),
                reason: format!(
                    "destructor symbol changed from `{}` to `{}`",
                    eh.destroy_symbol, ah.destroy_symbol
                ),
            }),
            Some(_) => {}
        }
    }

    let exp_fns: BTreeMap<&str, &AbiFunc> = expected
        .functions
        .iter()
        .map(|f| (f.export_symbol.as_str(), f))
        .collect();
    let act_fns: BTreeMap<&str, &AbiFunc> = actual
        .functions
        .iter()
        .map(|f| (f.export_symbol.as_str(), f))
        .collect();
    for (sym, ef) in &exp_fns {
        let Some(af) = act_fns.get(sym) else {
            issues.push(AbiIncompatibility {
                kind: "function",
                name: (*sym).to_owned(),
                reason: "missing exported function symbol".to_owned(),
            });
            continue;
        };
        if ef.params.len() != af.params.len() {
            issues.push(AbiIncompatibility {
                kind: "function",
                name: (*sym).to_owned(),
                reason: format!(
                    "parameter count changed from {} to {}",
                    ef.params.len(),
                    af.params.len()
                ),
            });
            continue;
        }
        for (i, (ep, ap)) in ef.params.iter().zip(&af.params).enumerate() {
            if expected.structural_type_key(&ep.ty) != actual.structural_type_key(&ap.ty) {
                issues.push(AbiIncompatibility {
                    kind: "function",
                    name: (*sym).to_owned(),
                    reason: format!(
                        "parameter {i} type changed from {} to {}",
                        expected.type_name_parts(&ep.ty),
                        actual.type_name_parts(&ap.ty)
                    ),
                });
            }
        }
        if expected.structural_type_key(&ef.ret) != actual.structural_type_key(&af.ret) {
            issues.push(AbiIncompatibility {
                kind: "function",
                name: (*sym).to_owned(),
                reason: format!(
                    "return type changed from {} to {}",
                    expected.type_name_parts(&ef.ret),
                    actual.type_name_parts(&af.ret)
                ),
            });
        }
        if ef.no_alloc && !af.no_alloc {
            issues.push(AbiIncompatibility {
                kind: "function",
                name: (*sym).to_owned(),
                reason: "dropped @no_alloc guarantee".to_owned(),
            });
        }
    }

    if issues.is_empty() {
        Ok(())
    } else {
        Err(issues)
    }
}

/// Concrete native records replace the token representation throughout
/// aggregates, including nested structs, arrays, and tagged payloads.
pub(crate) struct LayoutContext<'a> {
    pub module: &'a ExportModule,
    pub handles: &'a [(usize, usize)],
}

impl LayoutContext<'_> {
    pub fn of(&self, ty: &AbiType, target: TargetAbi) -> TypeLayout {
        self.checked_of(ty, target).expect("validated ABI type layout overflow")
    }

    pub fn checked_of(&self, ty: &AbiType, target: TargetAbi) -> Result<TypeLayout, AbiError> {
        let ov = |detail: String| AbiError::LayoutOverflow { detail };
        match ty {
            AbiType::Void => Ok(TypeLayout::scalar(0, 1)),
            AbiType::Bool | AbiType::I8 | AbiType::U8 => Ok(TypeLayout::scalar(1, 1)),
            AbiType::I16 | AbiType::U16 => Ok(TypeLayout::scalar(2, 2)),
            AbiType::I32 | AbiType::U32 | AbiType::F32 => Ok(TypeLayout::scalar(4, 4)),
            AbiType::I64 | AbiType::U64 | AbiType::F64 => Ok(TypeLayout::scalar(8, target.align_64)),
            AbiType::Isize | AbiType::Usize => Ok(TypeLayout::scalar(target.ptr_bytes, target.ptr_bytes)),
            AbiType::Handle(id) => {
                let (size, align) = self.handles.get(id.0).copied().unwrap_or((4, 4));
                Ok(TypeLayout::scalar(size, align))
            }
            AbiType::Vec2 => Ok(TypeLayout::scalar(8, 4)),
            AbiType::Vec3 => Ok(TypeLayout::scalar(12, 4)),
            AbiType::Vec4 => Ok(TypeLayout::scalar(16, 4)),
            AbiType::Mat4 => Ok(TypeLayout::scalar(64, 4)),
            AbiType::Array(elem, len) => {
                let l = self.checked_of(elem, target)?;
                let size = l
                    .size
                    .checked_mul(*len)
                    .ok_or_else(|| ov(format!("array length {len} * {} overflows usize", l.size)))?;
                check_target_size(size, target, "array size")?;
                Ok(TypeLayout::scalar(size, l.align))
            }
            AbiType::Str | AbiType::Slice { .. } => {
                let ptr_size = target.ptr_bytes;
                let align = target.ptr_bytes;
                let fields = vec![
                    FieldLayout {
                        name: "ptr".to_string(),
                        offset: 0,
                        size: ptr_size,
                        align,
                    },
                    FieldLayout {
                        name: "len".to_string(),
                        offset: ptr_size,
                        size: ptr_size,
                        align,
                    },
                ];
                Ok(TypeLayout {
                    size: ptr_size.checked_mul(2).ok_or_else(|| ov("slice descriptor".to_owned()))?,
                    align,
                    fields,
                    variants: Vec::new(),
                    payload_offset: None,
                })
            }
            AbiType::CallerBuffer => {
                let items = vec![
                    ("ptr".to_owned(), AbiType::Usize),
                    ("cap".to_owned(), AbiType::Usize),
                    ("len".to_owned(), AbiType::Usize),
                    ("align".to_owned(), AbiType::Usize),
                ];
                self.compute_struct_layout(&items, target)
            }
            AbiType::OwnedBuffer => {
                // Matches `SlimeOwnedBuffer` in `runtime/slime-rt-abi/slime_abi_v1.h`.
                let ptr = AbiType::Usize;
                let items = vec![
                    ("ptr".to_owned(), ptr.clone()),
                    ("len".to_owned(), ptr.clone()),
                    ("cap".to_owned(), ptr.clone()),
                    ("align".to_owned(), ptr.clone()),
                    ("flags".to_owned(), AbiType::U32),
                    ("reserved".to_owned(), AbiType::U32),
                    ("provenance_owner_id".to_owned(), AbiType::U64),
                    ("provenance_vtable".to_owned(), ptr.clone()),
                    ("provenance_ctx".to_owned(), ptr),
                ];
                self.compute_struct_layout(&items, target)
            }
            AbiType::AbiError => {
                let items = vec![
                    ("code".to_owned(), AbiType::I32),
                    ("trap_code".to_owned(), AbiType::I32),
                    ("domain".to_owned(), AbiType::U32),
                    ("reserved".to_owned(), AbiType::U32),
                    ("required_len".to_owned(), AbiType::U64),
                    ("message".to_owned(), AbiType::Str),
                ];
                self.compute_struct_layout(&items, target)
            }
            AbiType::Callback { .. } => {
                let items = vec![
                    ("fn".to_owned(), AbiType::Usize),
                    ("user_data".to_owned(), AbiType::Usize),
                    ("drop_ctx".to_owned(), AbiType::Usize),
                    ("flags".to_owned(), AbiType::U32),
                    ("reserved".to_owned(), AbiType::U32),
                ];
                self.compute_struct_layout(&items, target)
            }
            AbiType::AsyncCompletion { .. } => {
                let items = vec![
                    ("on_complete".to_owned(), AbiType::Usize),
                    ("user_data".to_owned(), AbiType::Usize),
                    ("drop_ctx".to_owned(), AbiType::Usize),
                    ("cancel".to_owned(), AbiType::Usize),
                    ("state".to_owned(), AbiType::U32),
                    ("reserved".to_owned(), AbiType::U32),
                ];
                self.compute_struct_layout(&items, target)
            }
            AbiType::Struct(id) => {
                let s = &self.module.structs[id.0];
                let items: Vec<(String, AbiType)> = s
                    .fields
                    .iter()
                    .map(|f| (f.name.clone(), f.ty.clone()))
                    .collect();
                self.compute_struct_layout(&items, target)
            }
            AbiType::Tuple(elems) => {
                let items: Vec<(String, AbiType)> = elems
                    .iter()
                    .enumerate()
                    .map(|(i, t)| (format!("_{i}"), t.clone()))
                    .collect();
                self.compute_struct_layout(&items, target)
            }
            AbiType::Enum(id) => {
                let e = &self.module.enums[id.0];
                if e.is_unit_only() {
                    return Ok(TypeLayout::scalar(4, 4));
                }
                let mut union_size = 0usize;
                let mut union_align = 1usize;
                let mut variants = Vec::with_capacity(e.variants.len());
                for v in &e.variants {
                    if let Some(payload) = &v.payload {
                        let pl = self.checked_of(payload, target)?;
                        union_size = union_size.max(pl.size);
                        union_align = union_align.max(pl.align);
                        variants.push(VariantLayout {
                            name: v.name.clone(),
                            tag: v.tag,
                            payload_size: pl.size,
                            payload_align: pl.align,
                        });
                    } else {
                        variants.push(VariantLayout {
                            name: v.name.clone(),
                            tag: v.tag,
                            payload_size: 0,
                            payload_align: 1,
                        });
                    }
                }
                let union_total = checked_align_up(union_size, union_align)
                    .ok_or_else(|| ov(format!("enum `{}` union size", e.name)))?;
                let payload_offset = checked_align_up(4, union_align)
                    .ok_or_else(|| ov(format!("enum `{}` payload offset", e.name)))?;
                let total_align = 4usize.max(union_align);
                let total_size = payload_offset
                    .checked_add(union_total)
                    .and_then(|s| checked_align_up(s, total_align))
                    .ok_or_else(|| ov(format!("enum `{}` total size", e.name)))?;
                check_target_size(total_size, target, &format!("enum `{}` size", e.name))?;
                Ok(TypeLayout {
                    size: total_size,
                    align: total_align,
                    fields: vec![FieldLayout {
                        name: "tag".to_string(),
                        offset: 0,
                        size: 4,
                        align: 4,
                    }],
                    variants,
                    payload_offset: Some(payload_offset),
                })
            }
            AbiType::Option(inner) => {
                let inner_layout = self.checked_of(inner, target)?;
                let val_offset = checked_align_up(1, inner_layout.align)
                    .ok_or_else(|| ov("Option value offset".to_owned()))?;
                let total_align = 1usize.max(inner_layout.align);
                let total_size = val_offset
                    .checked_add(inner_layout.size)
                    .and_then(|s| checked_align_up(s, total_align))
                    .ok_or_else(|| ov("Option total size".to_owned()))?;
                check_target_size(total_size, target, "Option size")?;
                Ok(TypeLayout {
                    size: total_size,
                    align: total_align,
                    fields: vec![
                        FieldLayout {
                            name: "is_some".to_string(),
                            offset: 0,
                            size: 1,
                            align: 1,
                        },
                        FieldLayout {
                            name: "value".to_string(),
                            offset: val_offset,
                            size: inner_layout.size,
                            align: inner_layout.align,
                        },
                    ],
                    variants: Vec::new(),
                    payload_offset: Some(val_offset),
                })
            }
            AbiType::Result { ok, err } => {
                let ok_l = self.checked_of(ok, target)?;
                let err_l = self.checked_of(err, target)?;
                let has_payload =
                    !matches!(**ok, AbiType::Void) || !matches!(**err, AbiType::Void);
                if !has_payload {
                    return Ok(TypeLayout::scalar(1, 1));
                }
                let mut union_size = 0usize;
                let mut union_align = 1usize;
                if !matches!(**ok, AbiType::Void) {
                    union_size = union_size.max(ok_l.size);
                    union_align = union_align.max(ok_l.align);
                }
                if !matches!(**err, AbiType::Void) {
                    union_size = union_size.max(err_l.size);
                    union_align = union_align.max(err_l.align);
                }
                let union_total = checked_align_up(union_size, union_align)
                    .ok_or_else(|| ov("Result union size".to_owned()))?;
                let payload_offset = checked_align_up(1, union_align)
                    .ok_or_else(|| ov("Result payload offset".to_owned()))?;
                let total_align = 1usize.max(union_align);
                let total_size = payload_offset
                    .checked_add(union_total)
                    .and_then(|s| checked_align_up(s, total_align))
                    .ok_or_else(|| ov("Result total size".to_owned()))?;
                check_target_size(total_size, target, "Result size")?;
                Ok(TypeLayout {
                    size: total_size,
                    align: total_align,
                    fields: vec![FieldLayout {
                        name: "is_ok".to_string(),
                        offset: 0,
                        size: 1,
                        align: 1,
                    }],
                    variants: vec![
                        VariantLayout {
                            name: "ok".to_string(),
                            tag: 1,
                            payload_size: ok_l.size,
                            payload_align: ok_l.align,
                        },
                        VariantLayout {
                            name: "err".to_string(),
                            tag: 0,
                            payload_size: err_l.size,
                            payload_align: err_l.align,
                        },
                    ],
                    payload_offset: Some(payload_offset),
                })
            }
        }
    }

    fn compute_struct_layout(
        &self,
        items: &[(String, AbiType)],
        target: TargetAbi,
    ) -> Result<TypeLayout, AbiError> {
        let mut offset = 0usize;
        let mut max_align = 1usize;
        let mut fields = Vec::with_capacity(items.len());
        for (name, ty) in items {
            let l = self.checked_of(ty, target)?;
            offset = checked_align_up(offset, l.align).ok_or_else(|| AbiError::LayoutOverflow {
                detail: format!("struct field `{name}` alignment overflow"),
            })?;
            fields.push(FieldLayout {
                name: name.clone(),
                offset,
                size: l.size,
                align: l.align,
            });
            offset = offset.checked_add(l.size).ok_or_else(|| AbiError::LayoutOverflow {
                detail: format!("struct field `{name}` size overflow"),
            })?;
            max_align = max_align.max(l.align);
        }
        let size = checked_align_up(offset, max_align).ok_or_else(|| AbiError::LayoutOverflow {
            detail: "struct trailing padding overflow".to_owned(),
        })?;
        check_target_size(size, target, "struct size")?;
        Ok(TypeLayout {
            size,
            align: max_align,
            fields,
            variants: Vec::new(),
            payload_offset: None,
        })
    }
}

impl ExportModule {
    /// Collects all unique named composite helper types (`Option<T>`, `Result<T, E>`, tuples)
    /// reachable from exported functions, structs, and enums in deterministic dependency order.
    pub fn collect_helper_types(&self) -> Vec<AbiType> {
        let mut seen = BTreeMap::new();
        let mut ordered = Vec::new();
        for s in &self.structs {
            for f in &s.fields {
                self.visit_helpers(&f.ty, &mut seen, &mut ordered);
            }
        }
        for e in &self.enums {
            for v in &e.variants {
                if let Some(p) = &v.payload {
                    self.visit_helpers(p, &mut seen, &mut ordered);
                }
            }
        }
        for f in &self.functions {
            for p in &f.params {
                self.visit_helpers(&p.ty, &mut seen, &mut ordered);
            }
            self.visit_helpers(&f.ret, &mut seen, &mut ordered);
        }
        ordered
    }

    fn visit_helpers(
        &self,
        ty: &AbiType,
        seen: &mut BTreeMap<String, ()>,
        ordered: &mut Vec<AbiType>,
    ) {
        match ty {
            AbiType::Slice { elem, .. } => self.visit_helpers(elem, seen, ordered),
            AbiType::Tuple(elems) => {
                for e in elems {
                    self.visit_helpers(e, seen, ordered);
                }
                let key = self.mangle_type_name(ty);
                if seen.insert(key, ()).is_none() {
                    ordered.push(ty.clone());
                }
            }
            AbiType::Array(inner, _) | AbiType::Option(inner) => {
                self.visit_helpers(inner, seen, ordered);
                let key = self.mangle_type_name(ty);
                if seen.insert(key, ()).is_none() {
                    ordered.push(ty.clone());
                }
            }
            AbiType::Result { ok, err } => {
                self.visit_helpers(ok, seen, ordered);
                self.visit_helpers(err, seen, ordered);
                let key = self.mangle_type_name(ty);
                if seen.insert(key, ()).is_none() {
                    ordered.push(ty.clone());
                }
            }
            AbiType::Callback { params, ret, .. } => {
                for p in params {
                    self.visit_helpers(p, seen, ordered);
                }
                self.visit_helpers(ret, seen, ordered);
                let key = self.mangle_type_name(ty);
                if seen.insert(key, ()).is_none() {
                    ordered.push(ty.clone());
                }
            }
            AbiType::AsyncCompletion { result } => {
                self.visit_helpers(result, seen, ordered);
                let key = self.mangle_type_name(ty);
                if seen.insert(key, ()).is_none() {
                    ordered.push(ty.clone());
                }
            }
            _ => {}
        }
    }

    /// Deterministic C-identifier mangling for ABI types (e.g., `Result_Body2D_PhysicsError`).
    pub fn mangle_type_name(&self, ty: &AbiType) -> String {
        match ty {
            AbiType::Void => "Void".to_string(),
            AbiType::Bool => "Bool".to_string(),
            AbiType::I8 => "I8".to_string(),
            AbiType::U8 => "U8".to_string(),
            AbiType::I16 => "I16".to_string(),
            AbiType::U16 => "U16".to_string(),
            AbiType::I32 => "I32".to_string(),
            AbiType::U32 => "U32".to_string(),
            AbiType::I64 => "I64".to_string(),
            AbiType::U64 => "U64".to_string(),
            AbiType::Isize => "Isize".to_string(),
            AbiType::Usize => "Usize".to_string(),
            AbiType::F32 => "F32".to_string(),
            AbiType::F64 => "F64".to_string(),
            AbiType::Vec2 => "Vec2".to_string(),
            AbiType::Vec3 => "Vec3".to_string(),
            AbiType::Vec4 => "Vec4".to_string(),
            AbiType::Mat4 => "Mat4".to_string(),
            AbiType::Str => "Str".to_string(),
            AbiType::Slice { elem, mutable } => {
                let prefix = if *mutable { "MutSlice" } else { "Slice" };
                format!("{prefix}_{}", self.mangle_type_name(elem))
            }
            AbiType::Struct(id) => c_symbol_name(&self.structs[id.0].name).into_owned(),
            AbiType::Enum(id) => c_symbol_name(&self.enums[id.0].name).into_owned(),
            AbiType::Handle(id) => c_symbol_name(&self.handles[id.0].name).into_owned(),
            AbiType::Tuple(elems) => {
                let parts: Vec<String> = elems.iter().map(|e| self.mangle_type_name(e)).collect();
                format!("Tuple_{}", parts.join("_"))
            }
            AbiType::Array(elem, len) => format!("Array_{len}_{}", self.mangle_type_name(elem)),
            AbiType::Option(inner) => format!("Option_{}", self.mangle_type_name(inner)),
            AbiType::Result { ok, err } => {
                format!(
                    "Result_{}_{}",
                    self.mangle_type_name(ok),
                    self.mangle_type_name(err)
                )
            }
            AbiType::Callback { params, ret, thread_safe, reentrant } => {
                let ps: Vec<String> = params.iter().map(|p| self.mangle_type_name(p)).collect();
                let mut suffix = String::new();
                if *thread_safe {
                    suffix.push_str("_Ts");
                }
                if *reentrant {
                    suffix.push_str("_Re");
                }
                if ps.is_empty() {
                    format!("Callback_Void_to_{}{suffix}", self.mangle_type_name(ret))
                } else {
                    format!("Callback_{}_to_{}{suffix}", ps.join("_"), self.mangle_type_name(ret))
                }
            }
            AbiType::AsyncCompletion { result } => {
                format!("AsyncCompletion_{}", self.mangle_type_name(result))
            }
            AbiType::CallerBuffer => "CallerBuffer".to_string(),
            AbiType::OwnedBuffer => "OwnedBuffer".to_string(),
            AbiType::AbiError => "AbiError".to_string(),
        }
    }
}

/// Converts compiler-internal cross-package / submodule symbol mangling
/// (`__pkg_<pkg>__<Item>`, `__module_<len>_<pkg>_<len>_<part>...`) into a
/// clean C/ABI identifier (`<pkg>_<Item>`, `<pkg>_<part>...`).
/// User-written identifiers (including leading `_` or `__`) pass through unchanged.
pub fn c_symbol_name(raw: &str) -> std::borrow::Cow<'_, str> {
    if let Some(rest) = raw.strip_prefix("__pkg_") {
        if let Some((pkg, item)) = rest.split_once("__") {
            if !pkg.is_empty() && !item.is_empty() {
                return std::borrow::Cow::Owned(format!("{pkg}_{item}"));
            }
        }
    }
    if let Some(mut rest) = raw.strip_prefix("__module_") {
        let mut parts = Vec::new();
        while !rest.is_empty() {
            let Some((len_str, tail)) = rest.split_once('_') else {
                parts.clear();
                break;
            };
            let Ok(len) = len_str.parse::<usize>() else {
                parts.clear();
                break;
            };
            if len == 0 || !tail.is_char_boundary(len) {
                parts.clear();
                break;
            }
            parts.push(&tail[..len]);
            let after = &tail[len..];
            if after.is_empty() {
                rest = "";
            } else if let Some(next) = after.strip_prefix('_') {
                if next.is_empty() {
                    parts.clear();
                    break;
                }
                rest = next;
            } else {
                parts.clear();
                break;
            }
        }
        if parts.len() >= 2 {
            return std::borrow::Cow::Owned(parts.join("_"));
        }
    }
    std::borrow::Cow::Borrowed(raw)
}

/// Byte layout of a single struct/tuple/header field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldLayout {
    /// Field name.
    pub name: String,
    /// Byte offset from start of enclosing type.
    pub offset: usize,
    /// Field size in bytes.
    pub size: usize,
    /// Field alignment in bytes.
    pub align: usize,
}

/// Byte layout metadata for a tagged union variant or `Result` arm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariantLayout {
    /// Variant name.
    pub name: String,
    /// Discriminant tag value.
    pub tag: i32,
    /// Payload size in bytes (`0` for unit variants).
    pub payload_size: usize,
    /// Payload alignment in bytes.
    pub payload_align: usize,
}

/// Computed C-ABI byte layout of an [`AbiType`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeLayout {
    /// Total size in bytes (including trailing alignment padding).
    pub size: usize,
    /// Alignment in bytes (power of two).
    pub align: usize,
    /// Offset metadata for struct/tuple/header fields.
    pub fields: Vec<FieldLayout>,
    /// Variant metadata for tagged enums and `Result`.
    pub variants: Vec<VariantLayout>,
    /// Byte offset of union/payload storage for `Option`, `Result`, and tagged enums.
    pub payload_offset: Option<usize>,
}

impl TypeLayout {
    pub(crate) fn scalar(size: usize, align: usize) -> Self {
        Self {
            size,
            align,
            fields: Vec::new(),
            variants: Vec::new(),
            payload_offset: None,
        }
    }

    /// Look up the byte offset of a named field.
    pub fn field_offset(&self, name: &str) -> Option<usize> {
        self.fields.iter().find(|f| f.name == name).map(|f| f.offset)
    }
}

/// Validation errors returned by [`ExportModule::validate`] or emitters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AbiError {
    /// Identifier is empty or not a valid ASCII C/JS identifier.
    InvalidIdent {
        /// Item kind (module, struct, field, function, etc.).
        kind: &'static str,
        /// Offending identifier string.
        name: String,
    },
    /// Duplicate name or export symbol.
    DuplicateName {
        /// Item kind.
        kind: &'static str,
        /// Colliding name.
        name: String,
    },
    /// Empty struct, enum, or tuple.
    EmptyAggregate {
        /// Aggregate kind.
        kind: &'static str,
        /// Aggregate name.
        name: String,
    },
    /// Duplicate discriminant inside an enum.
    DuplicateEnumTag {
        /// Enum name.
        enum_name: String,
        /// Colliding tag value.
        tag: i32,
    },
    /// Type ID out of bounds.
    UnknownTypeId {
        /// Type kind.
        kind: &'static str,
        /// Raw index.
        id: usize,
    },
    /// `Void` used outside return or `Result` arm position.
    InvalidVoidPosition {
        /// Description of the invalid location.
        context: String,
    },
    /// Unsupported slice element type (nested slices, strings, or `Void`).
    InvalidSliceElement {
        /// Debug representation of the element type.
        detail: String,
    },
    /// Infinite-size cyclic by-value struct or enum.
    CyclicType {
        /// Name of the cyclic type.
        name: String,
    },
    /// Negative or non-finite budget value.
    InvalidBudget(&'static str),
    /// Byte size, offset, or padding overflowed `usize`.
    LayoutOverflow {
        /// Description of the overflowing computation.
        detail: String,
    },
    /// Alignment is zero or not a power of two.
    InvalidAlignment {
        /// Item kind.
        kind: &'static str,
        /// Item name.
        name: String,
        /// Offending alignment value.
        align: usize,
    },
}

impl fmt::Display for AbiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AbiError::InvalidIdent { kind, name } => {
                write!(f, "invalid {kind} identifier `{name}`")
            }
            AbiError::DuplicateName { kind, name } => write!(f, "duplicate {kind} name `{name}`"),
            AbiError::EmptyAggregate { kind, name } => write!(f, "empty {kind} `{name}`"),
            AbiError::DuplicateEnumTag { enum_name, tag } => {
                write!(f, "duplicate tag {tag} in enum `{enum_name}`")
            }
            AbiError::UnknownTypeId { kind, id } => write!(f, "unknown {kind} id {id}"),
            AbiError::InvalidVoidPosition { context } => {
                write!(f, "`Void` is not permitted in {context}")
            }
            AbiError::InvalidSliceElement { detail } => {
                write!(f, "unsupported slice element type `{detail}`")
            }
            AbiError::CyclicType { name } => write!(f, "cyclic by-value ABI type `{name}`"),
            AbiError::InvalidBudget(field) => {
                write!(f, "invalid budget value for `{field}` (must be finite >= 0)")
            }
            AbiError::LayoutOverflow { detail } => {
                write!(f, "ABI layout overflow: {detail}")
            }
            AbiError::InvalidAlignment { kind, name, align } => {
                write!(f, "invalid {kind} alignment {align} for `{name}` (must be power of two)")
            }
        }
    }
}

impl std::error::Error for AbiError {}

fn check_target_size(size: usize, target: TargetAbi, detail: &str) -> Result<(), AbiError> {
    if target.ptr_bytes == 4 && size > u32::MAX as usize {
        return Err(AbiError::LayoutOverflow {
            detail: format!("{detail} ({size} bytes) exceeds 32-bit address space"),
        });
    }
    Ok(())
}

fn checked_align_up(value: usize, align: usize) -> Option<usize> {
    if align <= 1 {
        return Some(value);
    }
    let rem = value % align;
    if rem == 0 {
        Some(value)
    } else {
        value.checked_add(align - rem)
    }
}

pub(crate) fn is_valid_ident(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Converts `snake_case` to `PascalCase`.
pub fn to_pascal_case(s: &str) -> String {
    let mut out = String::new();
    for part in s.split('_').filter(|p| !p.is_empty()) {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.push(first.to_ascii_uppercase());
            out.extend(chars);
        }
    }
    if out.is_empty() {
        "Module".to_string()
    } else {
        out
    }
}

pub(crate) fn to_camel_case(s: &str) -> String {
    let mut out = String::new();
    for (i, part) in s.split('_').filter(|p| !p.is_empty()).enumerate() {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            if i == 0 {
                out.push(first.to_ascii_lowercase());
            } else {
                out.push(first.to_ascii_uppercase());
            }
            out.extend(chars);
        }
    }
    if out.is_empty() {
        "fn".to_string()
    } else {
        out
    }
}
