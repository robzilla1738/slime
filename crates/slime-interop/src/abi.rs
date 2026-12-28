//! Compiler-ready C-ABI and WebAssembly ABI model and exact layout calculator.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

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

        // Reject cyclic by-value struct/enum definitions via DFS coloring.
        let mut visiting = BTreeSet::new();
        let mut visited = BTreeSet::new();
        for i in 0..self.structs.len() {
            self.check_struct_cycle(StructId(i), &mut visiting, &mut visited)?;
        }
        for i in 0..self.enums.len() {
            self.check_enum_cycle(EnumId(i), &mut visiting, &mut visited)?;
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
        Ok(self.layout_unchecked(ty, target))
    }

    pub(crate) fn layout_unchecked(&self, ty: &AbiType, target: TargetAbi) -> TypeLayout {
        LayoutContext {
            module: self,
            handles: &[],
        }
        .of(ty, target)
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
        match ty {
            AbiType::Void => TypeLayout::scalar(0, 1),
            AbiType::Bool | AbiType::I8 | AbiType::U8 => TypeLayout::scalar(1, 1),
            AbiType::I16 | AbiType::U16 => TypeLayout::scalar(2, 2),
            AbiType::I32 | AbiType::U32 | AbiType::F32 => TypeLayout::scalar(4, 4),
            AbiType::I64 | AbiType::U64 | AbiType::F64 => TypeLayout::scalar(8, target.align_64),
            AbiType::Isize | AbiType::Usize => TypeLayout::scalar(target.ptr_bytes, target.ptr_bytes),
            AbiType::Handle(id) => {
                let (size, align) = self.handles.get(id.0).copied().unwrap_or((4, 4));
                TypeLayout::scalar(size, align)
            }
            AbiType::Vec2 => TypeLayout::scalar(8, 4),
            AbiType::Vec3 => TypeLayout::scalar(12, 4),
            AbiType::Vec4 => TypeLayout::scalar(16, 4),
            AbiType::Mat4 => TypeLayout::scalar(64, 4),
            AbiType::Array(elem, len) => {
                let l = self.of(elem, target);
                TypeLayout::scalar(l.size.saturating_mul(*len), l.align)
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
                TypeLayout {
                    size: ptr_size * 2,
                    align,
                    fields,
                    variants: Vec::new(),
                    payload_offset: None,
                }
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
                    return TypeLayout::scalar(4, 4);
                }
                let mut union_size = 0usize;
                let mut union_align = 1usize;
                let mut variants = Vec::with_capacity(e.variants.len());
                for v in &e.variants {
                    if let Some(payload) = &v.payload {
                        let pl = self.of(payload, target);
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
                let union_total = align_up(union_size, union_align);
                let payload_offset = align_up(4, union_align);
                let total_align = 4usize.max(union_align);
                let total_size = align_up(payload_offset + union_total, total_align);
                TypeLayout {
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
                }
            }
            AbiType::Option(inner) => {
                let inner_layout = self.of(inner, target);
                let val_offset = align_up(1, inner_layout.align);
                let total_align = 1usize.max(inner_layout.align);
                let total_size = align_up(val_offset + inner_layout.size, total_align);
                TypeLayout {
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
                }
            }
            AbiType::Result { ok, err } => {
                let ok_l = self.of(ok, target);
                let err_l = self.of(err, target);
                let has_payload =
                    !matches!(**ok, AbiType::Void) || !matches!(**err, AbiType::Void);
                if !has_payload {
                    return TypeLayout::scalar(1, 1);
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
                let union_total = align_up(union_size, union_align);
                let payload_offset = align_up(1, union_align);
                let total_align = 1usize.max(union_align);
                let total_size = align_up(payload_offset + union_total, total_align);
                TypeLayout {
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
                }
            }
        }
    }

    fn compute_struct_layout(&self, items: &[(String, AbiType)], target: TargetAbi) -> TypeLayout {
        let mut offset = 0usize;
        let mut max_align = 1usize;
        let mut fields = Vec::with_capacity(items.len());
        for (name, ty) in items {
            let l = self.of(ty, target);
            offset = align_up(offset, l.align);
            fields.push(FieldLayout {
                name: name.clone(),
                offset,
                size: l.size,
                align: l.align,
            });
            offset += l.size;
            max_align = max_align.max(l.align);
        }
        TypeLayout {
            size: align_up(offset, max_align),
            align: max_align,
            fields,
            variants: Vec::new(),
            payload_offset: None,
        }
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
        }
    }
}

impl std::error::Error for AbiError {}

pub(crate) fn align_up(value: usize, align: usize) -> usize {
    if align <= 1 {
        return value;
    }
    let rem = value % align;
    if rem == 0 {
        value
    } else {
        value + (align - rem)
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
