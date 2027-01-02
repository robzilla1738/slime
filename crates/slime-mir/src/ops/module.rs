use super::*;
use crate::NarrowShape;

/// Build observations, kept outside Function so timing cannot affect IR equality.
#[derive(Clone, Debug)]
pub struct SpecializationCost {
    pub template: String,
    pub arguments: Vec<String>,
    pub callbacks: Vec<String>,
    /// Excludes nested specializations created while lowering this body.
    pub lowering: std::time::Duration,
}

/// Variant descriptor for [`ForallType::Enum`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ForallVariantDef {
    pub name: String,
    pub payload: Vec<ForallType>,
}

/// Exact source-level schema for a quantified `forall` property test parameter.
/// Stored in [`Module::forall_tests`] outside `Function`/`Statement`/`Rvalue` so
/// codegen backends remain untouched and `--release` drops 100% of test metadata.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ForallType {
    Unit,
    Bool,
    I8,
    I16,
    I32,
    I64,
    Isize,
    U8,
    U16,
    U32,
    U64,
    Usize,
    F32,
    F64,
    String,
    Vec(Box<ForallType>),
    Array(Box<ForallType>, usize),
    Struct {
        name: String,
        is_copy: bool,
        fields: Vec<(String, ForallType)>,
    },
    Enum {
        name: String,
        variants: Vec<ForallVariantDef>,
    },
}

/// One quantified parameter declared on a `test "name" (forall x: T, ...)` item.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ForallParam {
    pub name: String,
    pub source_type: String,
    pub ty: ForallType,
}

/// Origin map entry linking a compile-time expansion or evaluation back to its declaration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComptimeOrigin {
    /// Kind (`"comptime_for"`, `"comptime_block"`, `"derive"`).
    pub kind: String,
    /// Human-readable name (e.g. derive name or reflected type name).
    pub name: String,
    /// Target type name if applicable.
    pub target: Option<String>,
    /// Declaration span blamed for diagnostics.
    pub decl_span: Span,
    /// Generated/unrolled span in expanded or lowered source.
    pub expanded_span: Span,
    /// Nesting/expansion depth when produced.
    pub depth: u32,
    /// Evaluation steps consumed (VM steps or unrolled descriptors).
    pub steps: u64,
    /// Estimated peak memory bytes consumed.
    pub memory_bytes: u64,
    /// Output size in bytes (expanded source or materialized static bytes).
    pub output_bytes: u64,
    /// Content-addressed cache key hex prefix.
    pub cache_key: String,
    /// Whether this entry reused a cached result.
    pub cache_hit: bool,
}

/// Aggregated compile-time evaluation and expansion counters for a module.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ComptimeStats {
    pub evaluations: u64,
    pub cache_hits: u64,
    pub total_steps: u64,
    pub peak_memory_bytes: u64,
    pub max_depth: u32,
    pub total_output_bytes: u64,
    pub expanded_items: u64,
}

/// Metadata for automatic runtime GPU dispatch of a GPU-eligible `forks(...)` call.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ForkGpuKernel {
    /// Worker leaf function emitted by `emit_par_for_reduce`.
    pub map_leaf: FuncId,
    /// Reduction merge function emitted by `emit_par_for_reduce`.
    pub merge: FuncId,
    /// Validated pointwise MIR element function (`__fork_gpu_*`), cleared if shaken post-MSL compile.
    pub kernel_fn: Option<FuncId>,
    /// Packed `env` struct holding captures, snapshot world, and output slice.
    pub env_struct: StructId,
    /// Field index of the snapshot world value inside `env_struct`.
    pub world_field: u32,
    /// Field index of the output `BufferView` slice inside `env_struct`.
    pub out_view_field: u32,
    /// Field indices of plain/scalar captures inside `env_struct`, in kernel param order.
    pub capture_fields: Vec<u32>,
    /// Pre-compiled MSL source with `#pragma clang fp contract(off)` for `MTLMathModeSafe`.
    pub msl_source: String,
    /// Metal entry-point function name inside `msl_source`.
    pub msl_entry: String,
    /// 1D compute workgroup X size.
    pub workgroup_x: u32,
    /// Exact little-endian ABI byte size of the snapshot world (`Abi == Std430`).
    pub world_bytes: u32,
    /// Exact little-endian ABI byte sizes of each capture (`Abi == Std430`).
    pub capture_bytes: Vec<u32>,
    /// Exact little-endian ABI byte size of each output element (`Abi == Std430`).
    pub out_bytes: u32,
}

/// A typed CFG MIR module.
#[derive(Clone, Debug)]
pub struct Module {
    pub name: String,
    /// Target label selected for this compiled artifact (`native` or `web`).
    pub target: Option<String>,
    /// Target labels declared by the package manifest (`["native", "web"]` by default).
    pub declared_targets: Option<Vec<String>>,
    /// Source-level nominal Send/Sync statuses preserved across type erasure for contract checks.
    pub carried_type_transfer: Vec<crate::semantics::Fact<crate::semantics::TypeTransferFact>>,
    /// Secret<T> erases to its payload. Value recorders must therefore redact
    /// the whole module until per-value provenance survives lowering.
    pub contains_secrets: bool,
    /// Logical asset paths for StaticBytes assignments produced by embed.
    pub embedded_assets: std::collections::BTreeMap<Span, std::path::PathBuf>,
    pub structs: Vec<StructDef>,
    /// Structs explicitly annotated `@linear` (must be consumed on every CFG path).
    pub linear_structs: std::collections::BTreeSet<StructId>,
    /// Structs declared with `view struct` (allowed to carry shared borrowed views).
    pub view_structs: std::collections::BTreeSet<StructId>,
    /// Source enums with checked, shared slice payloads. All uses retain
    /// the source loans and remain subject to storage and return checks.
    pub view_enums: std::collections::BTreeSet<EnumId>,
    /// Compiler-generated self-owning `Owned<V>` structs (`[value: V, buf: Buffer<u8>]`)
    /// whose internal buffer loans are absorbed inside the struct value.
    pub owned_structs: std::collections::BTreeSet<StructId>,
    /// Enums explicitly annotated `@linear` (must be consumed on every CFG path).
    pub linear_enums: std::collections::BTreeSet<EnumId>,
    /// Compiler-generated single-use destructuring temps verified by `ownership.rs`
    /// to have all linear fields/variant payloads moved out.
    pub unpacked_linear_temps: std::collections::BTreeMap<FuncId, std::collections::BTreeSet<LocalId>>,
    /// Physical integer widths (bits) at ABI boundaries. Values in MIR registers
    /// are still sign- or zero-extended to 32 bits for arithmetic.
    pub narrow_fields: std::collections::BTreeMap<(StructId, usize), u32>,
    /// Recursive narrow storage shapes for struct fields containing tuples with
    /// narrow integer arrays (plain scalar/array widths remain in `narrow_fields`).
    pub narrow_field_shapes: std::collections::BTreeMap<(StructId, usize), NarrowShape>,
    /// Recursive narrow storage shapes for contiguous buffer elements (`Vec<T>`)
    /// containing tuples with narrow integer arrays.
    pub narrow_buffer_shapes: std::collections::BTreeMap<ElemTypeId, NarrowShape>,
    /// Native element types whose slice ABI includes storage operations.
    /// Every view of the same type shares the descriptor, including views
    /// created from local arrays and passed to a foreign-capable helper.
    pub adapted_slice_elements: Vec<Type>,
    /// Decoded assertion messages retained for VM test diagnostics.
    pub assertion_messages: std::collections::BTreeMap<Span, String>,
    pub enums: Vec<EnumDef>,
    pub table_types: Vec<TableTypeDef>,
    pub tables: Vec<TableDef>,
    /// A separate construction site distinguishes owned copies from fresh
    /// storage without changing the element type, stride or buffer ABI.
    pub buffer_copy_tables: std::collections::BTreeMap<ElemTypeId, TableId>,
    pub func_sigs: Vec<FuncSig>,
    pub globals: Vec<GlobalDef>,
    pub functions: Vec<Function>,
    /// Keys are generated symbols, stable across function ID renumbering.
    pub specializations: std::collections::BTreeMap<String, SpecializationCost>,
    /// Parameter schemas for `test "name" (forall ...)` functions, keyed by generated
    /// `__test_*` symbol name so `FuncId` renumbering and `--release` shaking stay exact.
    pub forall_tests: std::collections::BTreeMap<String, Vec<ForallParam>>,
    /// Recorded provider fixtures keyed by generated test symbol.
    pub provider_tests: std::collections::BTreeMap<String, String>,
    /// Nonzero test step limits keyed by symbol, stable under function renumbering.
    pub test_step_limits: std::collections::BTreeMap<String, u64>,
    /// Expected collection release histories keyed by generated test symbol.
    pub release_tests: std::collections::BTreeMap<String, String>,
    /// Test roots receive the same implicit Console grant as main. Use IDs because
    /// ordinary public functions can also have names beginning with __test_.
    pub test_roots: std::collections::BTreeSet<FuncId>,
    pub entry_points: Vec<FuncId>,
    pub world_type: Option<StructId>,
    pub budget_binary_kb: Option<u32>,
    pub budget_frame_ms: Option<f32>,
    /// Atomic refcounted deeply-immutable `Shared<T>` carrier structs (`struct -> inner T`).
    pub shared_structs: std::collections::BTreeMap<StructId, Type>,
    /// Atomic refcounted write-once `OnceLock<T>` carrier structs (`struct -> inner T`).
    pub once_lock_structs: std::collections::BTreeMap<StructId, Type>,
    /// Closure vtables whose captured env contains only non-ref `Copy` values (supports `FatPtrClone`).
    pub copy_env_vtables: std::collections::BTreeSet<VtableId>,
    /// Dual-target `@cpu_gpu` functions checked against the target GPU profile by `check_gpu_for_target`.
    pub cpu_gpu_fns: std::collections::BTreeSet<FuncId>,
    /// Pre-compiled GPU dispatch metadata for pure GPU-eligible `forks(...)` calls (empty = zero cost).
    pub fork_gpu_kernels: Vec<ForkGpuKernel>,
    /// Validated `@lanes` SIMD kernel metadata keyed by `FuncId` (empty = zero cost).
    pub lanes_metadata: std::collections::BTreeMap<FuncId, crate::simd::LanesMetadata>,
    /// Fat-pointer trait-object / stored-closure structs (`{ data: u64, vtable: u64 }`).
    pub fat_ptr_structs: std::collections::BTreeMap<StructId, FatPtrDef>,
    /// Dynamic dispatch vtables referenced by fat-pointer trait objects and stored closures.
    pub vtables: Vec<VtableDef>,
    /// Foreign `extern "c"` declarations callable across VM, Cranelift JIT, and native LLVM.
    pub extern_fns: Vec<ExternFnDef>,
    /// Compile-time origin entries mapping generated/unrolled code to declarations.
    pub comptime_origins: Vec<ComptimeOrigin>,
    /// Aggregated compile-time evaluation and expansion metrics.
    pub comptime_stats: ComptimeStats,
    /// User-written `impl Drop for T` destructors (empty = zero cost).
    pub user_drops: crate::cleanup::DropRegistry,
}

impl Module {
    /// Meter ordinary callees too, since their callers may have active limits.
    pub fn has_function_budgets(&self) -> bool {
        self.functions.iter().any(|f| f.step_budget.is_some())
    }

    /// Logical paths paired with the actual bytes consumed by each embed site.
    pub fn asset_inputs(&self) -> impl Iterator<Item = (Span, &std::path::Path, &[u8])> {
        self.functions.iter()
            .flat_map(|f| &f.blocks)
            .flat_map(|block| &block.stmts)
            .filter_map(|stmt| {
                let Statement::Assign { span, rvalue: Rvalue::StaticBytes(bytes), .. } = stmt else {
                    return None;
                };
                let path = self.embedded_assets.get(span)?;
                Some((*span, path.as_path(), bytes.as_slice()))
            })
    }

    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            target: None,
            declared_targets: None,
            carried_type_transfer: Vec::new(),
            contains_secrets: false,
            embedded_assets: Default::default(),
            structs: Vec::new(),
            linear_structs: Default::default(),
            view_structs: Default::default(),
            view_enums: Default::default(),
            owned_structs: Default::default(),
            linear_enums: Default::default(),
            unpacked_linear_temps: Default::default(),
            narrow_fields: Default::default(),
            narrow_field_shapes: Default::default(),
            narrow_buffer_shapes: Default::default(),
            adapted_slice_elements: Vec::new(),
            assertion_messages: Default::default(),
            enums: Vec::new(),
            table_types: Vec::new(),
            tables: Vec::new(),
            buffer_copy_tables: Default::default(),
            func_sigs: Vec::new(),
            globals: Vec::new(),
            functions: Vec::new(),
            specializations: Default::default(),
            forall_tests: Default::default(),
            provider_tests: Default::default(),
            test_step_limits: Default::default(),
            release_tests: Default::default(),
            test_roots: Default::default(),
            entry_points: Vec::new(),
            world_type: None,
            budget_binary_kb: None,
            budget_frame_ms: None,
            shared_structs: Default::default(),
            once_lock_structs: Default::default(),
            copy_env_vtables: Default::default(),
            cpu_gpu_fns: Default::default(),
            fork_gpu_kernels: Vec::new(),
            lanes_metadata: Default::default(),
            fat_ptr_structs: Default::default(),
            vtables: Vec::new(),
            extern_fns: Vec::new(),
            comptime_origins: Vec::new(),
            comptime_stats: ComptimeStats::default(),
            user_drops: Default::default(),
        }
    }

    /// Register a foreign `extern "c"` declaration and return its dense [`ExternFnId`].
    pub fn add_extern_fn(&mut self, mut def: ExternFnDef) -> ExternFnId {
        let id = ExternFnId(self.extern_fns.len() as u32);
        def.id = id;
        self.extern_fns.push(def);
        id
    }

    /// Register a vtable entry for `dyn Trait`, `Box<dyn Trait>`, or stored closures.
    pub fn add_vtable(&mut self, mut def: VtableDef) -> VtableId {
        let id = VtableId(self.vtables.len() as u32);
        def.id = id;
        self.vtables.push(def);
        id
    }

    /// True if any fat-pointer descriptor or `Shared<T>` struct requires heap allocation.
    pub fn has_runtime_objects(&self) -> bool {
        !self.shared_structs.is_empty()
            || !self.once_lock_structs.is_empty()
            || !self.fat_ptr_structs.is_empty()
            || !self.vtables.is_empty()
    }

    /// Public C slices are always two words. This selects the internal
    /// storage-aware ABI for a slice value or a reference to its header.
    pub fn adapted_slice(&self, ty: &Type) -> bool {
        match ty {
            Type::Slice { elem, .. } => self.adapted_slice_elements.contains(elem),
            Type::Ref { inner, .. } => self.adapted_slice(inner),
            _ => false,
        }
    }

    pub fn add_struct(&mut self, mut def: StructDef) -> StructId {
        let id = StructId(self.structs.len() as u32);
        def.id = id;
        self.structs.push(def);
        id
    }

    pub fn add_enum(&mut self, mut def: EnumDef) -> EnumId {
        let id = EnumId(self.enums.len() as u32);
        def.id = id;
        self.enums.push(def);
        id
    }

    pub fn add_table_type(&mut self, name: impl Into<String>, elem_ty: Type) -> ElemTypeId {
        let id = ElemTypeId(self.table_types.len() as u32);
        self.table_types.push(TableTypeDef {
            buffer: None,
            id,
            name: name.into(),
            elem_ty,
        });
        id
    }

    pub fn is_buffer_copy(&self, id: TableId) -> bool {
        self.tables.get(id.index()).is_some_and(|t| self.buffer_copy_tables.get(&t.elem_type) == Some(&id))
    }

    pub fn add_table(&mut self, name: impl Into<String>, elem_type: ElemTypeId) -> TableId {
        let id = TableId(self.tables.len() as u32);
        self.tables.push(TableDef {
            id,
            name: name.into(),
            elem_type,
        });
        id
    }

    pub fn intern_sig(&mut self, sig: FuncSig) -> FuncSigId {
        if let Some((idx, _)) = self
            .func_sigs
            .iter()
            .enumerate()
            .find(|(_, existing)| **existing == sig)
        {
            return FuncSigId(idx as u32);
        }
        let id = FuncSigId(self.func_sigs.len() as u32);
        self.func_sigs.push(sig);
        id
    }

    pub fn add_global(&mut self, mut global: GlobalDef) -> GlobalId {
        let id = GlobalId(self.globals.len() as u32);
        global.id = id;
        self.globals.push(global);
        id
    }

    pub fn add_function(&mut self, mut func: Function) -> FuncId {
        let id = FuncId(self.functions.len() as u32);
        func.id = id;
        self.functions.push(func);
        id
    }

    pub fn func_sig(&self, fid: FuncId) -> Option<FuncSig> {
        let f = self.functions.get(fid.index())?;
        let params = f.locals.iter().take(f.param_count).map(|l| l.ty.clone()).collect();
        Some(FuncSig {
            params,
            ret: f.ret_ty.clone(),
        })
    }

    pub fn func_by_name(&self, name: &str) -> Option<&Function> {
        self.functions.iter().find(|f| f.name == name)
    }

    pub fn is_type_copy(&self, ty: &Type) -> bool {
        self.is_type_copy_inner(ty, &mut Vec::new())
    }

    fn is_type_copy_inner(&self, ty: &Type, visiting: &mut Vec<(bool, u32)>) -> bool {
        match ty {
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
            | Type::Mat4
            | Type::Handle(_)
            | Type::Func(_) => true,
            Type::Ref { mutable, .. } => !*mutable,
            Type::Slice { mutable, .. } => !*mutable,
            Type::Table(_) | Type::Columns(_) => false,
            Type::ColumnsView { mutable, .. } => !*mutable,
            Type::Tuple(elems) => elems.iter().all(|e| self.is_type_copy_inner(e, visiting)),
            Type::Array(elem, _) => self.is_type_copy_inner(elem, visiting),
            Type::Struct(sid) => {
                let Some(def) = self.structs.get(sid.index()) else {
                    return false;
                };
                if !def.is_copy {
                    return false;
                }
                let key = (false, sid.0);
                if visiting.contains(&key) {
                    return false;
                }
                visiting.push(key);
                let ok = def
                    .fields
                    .iter()
                    .all(|f| self.is_type_copy_inner(&f.ty, visiting));
                visiting.pop();
                ok
            }
            Type::Enum(eid) => {
                let Some(def) = self.enums.get(eid.index()) else {
                    return false;
                };
                if !def.is_copy {
                    return false;
                }
                let key = (true, eid.0);
                if visiting.contains(&key) {
                    return false;
                }
                visiting.push(key);
                let ok = def.variants.iter().all(|v| {
                    v.payload
                        .iter()
                        .all(|p| self.is_type_copy_inner(p, visiting))
                });
                visiting.pop();
                ok
            }
        }
    }

    /// Fast check for whether this module declares any `@linear` resource type.
    pub fn has_linear_types(&self) -> bool {
        !self.linear_structs.is_empty() || !self.linear_enums.is_empty()
    }

    /// Returns `true` if `ty` is `@linear` or transitively owns a `@linear` value.
    /// Scoped borrows (`Ref`, `Slice`, `ColumnsView`) do not own the resource.
    pub fn is_type_linear(&self, ty: &Type) -> bool {
        if !self.has_linear_types() {
            return false;
        }
        self.is_type_linear_inner(ty, &mut Vec::new())
    }

    fn is_type_linear_inner(&self, ty: &Type, visiting: &mut Vec<(bool, u32)>) -> bool {
        match ty {
            Type::Tuple(elems) => elems.iter().any(|e| self.is_type_linear_inner(e, visiting)),
            Type::Array(elem, _) => self.is_type_linear_inner(elem, visiting),
            Type::Table(etid) | Type::Columns(etid) => self
                .table_types
                .get(etid.index())
                .is_some_and(|tt| self.is_type_linear_inner(&tt.elem_ty, visiting)),
            Type::Struct(sid) => {
                if self.linear_structs.contains(sid) {
                    return true;
                }
                let key = (false, sid.0);
                if visiting.contains(&key) {
                    return false;
                }
                let Some(def) = self.structs.get(sid.index()) else {
                    return false;
                };
                visiting.push(key);
                let found = def.fields.iter().any(|f| self.is_type_linear_inner(&f.ty, visiting));
                visiting.pop();
                found
            }
            Type::Enum(eid) => {
                if self.linear_enums.contains(eid) {
                    return true;
                }
                let key = (true, eid.0);
                if visiting.contains(&key) {
                    return false;
                }
                let Some(def) = self.enums.get(eid.index()) else {
                    return false;
                };
                visiting.push(key);
                let found = def.variants.iter().any(|v| {
                    v.payload.iter().any(|p| self.is_type_linear_inner(p, visiting))
                });
                visiting.pop();
                found
            }
            Type::Ref { .. } | Type::Slice { .. } | Type::ColumnsView { .. } => false,
            _ => false,
        }
    }

    pub fn type_needs_drop(&self, ty: &Type) -> bool {
        self.type_needs_drop_inner(ty, &mut Vec::new())
    }

    fn type_needs_drop_inner(&self, ty: &Type, visiting: &mut Vec<(bool, u32)>) -> bool {
        match ty {
            Type::Table(_) | Type::Columns(_) => true,
            Type::Tuple(elems) => elems.iter().any(|e| self.type_needs_drop_inner(e, visiting)),
            Type::Array(elem, _) => self.type_needs_drop_inner(elem, visiting),
            Type::Struct(sid) => {
                if self.shared_structs.contains_key(sid)
                    || self.once_lock_structs.contains_key(sid)
                    || self.fat_ptr_structs.get(sid).is_some_and(|d| d.owned)
                    || self.user_drops.struct_drops.contains_key(sid)
                {
                    return true;
                }
                let key = (false, sid.0);
                if visiting.contains(&key) {
                    return false;
                }
                let Some(def) = self.structs.get(sid.index()) else {
                    return false;
                };
                visiting.push(key);
                let res = def
                    .fields
                    .iter()
                    .any(|f| self.type_needs_drop_inner(&f.ty, visiting));
                visiting.pop();
                res
            }
            Type::Enum(eid) => {
                if self.user_drops.enum_drops.contains_key(eid) {
                    return true;
                }
                let key = (true, eid.0);
                if visiting.contains(&key) {
                    return false;
                }
                let Some(def) = self.enums.get(eid.index()) else {
                    return false;
                };
                visiting.push(key);
                let res = def.variants.iter().any(|v| {
                    v.payload
                        .iter()
                        .any(|p| self.type_needs_drop_inner(p, visiting))
                });
                visiting.pop();
                res
            }
            _ => false,
        }
    }

    pub fn field_narrow_shape(&self, id: StructId, field: usize) -> Option<NarrowShape> {
        self.narrow_field_shapes
            .get(&(id, field))
            .cloned()
            .or_else(|| self.narrow_fields.get(&(id, field)).copied().map(NarrowShape::Bits))
    }

    pub fn buffer_narrow_shape(&self, id: ElemTypeId) -> Option<NarrowShape> {
        self.narrow_buffer_shapes.get(&id).cloned().or_else(|| {
            self.table_types
                .get(id.index())
                .and_then(|tt| tt.buffer.as_ref())
                .and_then(|b| b.narrow_bits)
                .map(NarrowShape::Bits)
        })
    }

    pub fn soa_columns_for(&self, elem_ty: &Type) -> Vec<(String, Type)> {
        if let Type::Struct(sid) = elem_ty {
            if let Some(def) = self.structs.get(sid.index()) {
                return def
                    .fields
                    .iter()
                    .map(|f| (f.name.clone(), f.ty.clone()))
                    .collect();
            }
        }
        vec![("value".to_string(), elem_ty.clone())]
    }
}
