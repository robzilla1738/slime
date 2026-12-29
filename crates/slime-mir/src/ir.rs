use crate::span::Span;
use crate::types::{
    BlockId, CapabilitySet, ElemTypeId, EnumDef, EnumId, ExternFnId, FuncId, FuncSig, FuncSigId,
    GlobalId, GpuParamAttr, GpuStage, LocalId, StructDef, StructId, TableDef, TableId,
    TableTypeDef, TrapCode, Type, VtableId,
};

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

/// A typed CFG MIR module.
#[derive(Clone, Debug)]
pub struct Module {
    pub name: String,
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
    /// Native element types whose slice ABI includes storage operations.
    /// Every view of the same type shares the descriptor, including views
    /// created from local arrays and passed to a foreign-capable helper.
    pub adapted_slice_elements: Vec<Type>,
    /// Decoded assertion messages retained for VM test diagnostics.
    pub assertion_messages: std::collections::BTreeMap<Span, String>,
    pub enums: Vec<EnumDef>,
    pub table_types: Vec<TableTypeDef>,
    pub tables: Vec<TableDef>,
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
    /// Expected collection release histories keyed by generated test symbol.
    pub release_tests: std::collections::BTreeMap<String, String>,
    pub entry_points: Vec<FuncId>,
    pub world_type: Option<StructId>,
    pub budget_binary_kb: Option<u32>,
    pub budget_frame_ms: Option<f32>,
    /// Atomic refcounted deeply-immutable `Shared<T>` carrier structs (`struct -> inner T`).
    pub shared_structs: std::collections::BTreeMap<StructId, Type>,
    /// Fat-pointer trait-object / stored-closure structs (`{ data: u64, vtable: u64 }`).
    pub fat_ptr_structs: std::collections::BTreeMap<StructId, FatPtrDef>,
    /// Dynamic dispatch vtables referenced by fat-pointer trait objects and stored closures.
    pub vtables: Vec<VtableDef>,
    /// Foreign `extern "c"` declarations callable across VM, Cranelift JIT, and native LLVM.
    pub extern_fns: Vec<ExternFnDef>,
}

impl Module {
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
            contains_secrets: false,
            embedded_assets: Default::default(),
            structs: Vec::new(),
            linear_structs: Default::default(),
            view_structs: Default::default(),
            owned_structs: Default::default(),
            linear_enums: Default::default(),
            unpacked_linear_temps: Default::default(),
            narrow_fields: Default::default(),
            adapted_slice_elements: Vec::new(),
            assertion_messages: Default::default(),
            enums: Vec::new(),
            table_types: Vec::new(),
            tables: Vec::new(),
            func_sigs: Vec::new(),
            globals: Vec::new(),
            functions: Vec::new(),
            specializations: Default::default(),
            forall_tests: Default::default(),
            provider_tests: Default::default(),
            release_tests: Default::default(),
            entry_points: Vec::new(),
            world_type: None,
            budget_binary_kb: None,
            budget_frame_ms: None,
            shared_structs: Default::default(),
            fat_ptr_structs: Default::default(),
            vtables: Vec::new(),
            extern_fns: Vec::new(),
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
                    || self.fat_ptr_structs.get(sid).is_some_and(|d| d.owned)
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

#[derive(Clone, Debug, PartialEq, Hash)]
pub struct GlobalDef {
    pub id: GlobalId,
    pub name: String,
    pub ty: Type,
    pub init: ConstValue,
    pub is_param: bool,
    pub is_mut: bool,
    pub span: Span,
}

/// Foreign C function declaration for `extern "c"` execution across VM, Cranelift JIT, and LLVM.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ExternFnDef {
    pub id: ExternFnId,
    pub symbol: String,
    /// Optional shared library path loaded via `dlopen` (e.g. `libz.dylib` / `libsqlite3.dylib`).
    pub library: Option<String>,
    pub params: Vec<Type>,
    /// Marks raw `MutPtr<T>` parameters that taint `.slimerun` replay fidelity.
    pub param_is_mut_ptr: Vec<bool>,
    pub ret: Type,
}

impl ExternFnDef {
    pub fn has_mut_ptr(&self) -> bool {
        self.param_is_mut_ptr.iter().any(|&m| m)
    }
}

/// Fat-pointer trait-object or stored-closure descriptor (`{ data: u64, vtable: u64 }`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FatPtrDef {
    /// True for single-owner heap objects (`Box<dyn Trait>` / stored closures freed on drop).
    pub owned: bool,
}

/// Dynamic dispatch vtable entry mapping a concrete implementation's methods and drop glue.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct VtableDef {
    pub id: VtableId,
    pub concrete_ty: Type,
    /// Optional drop glue invoked before freeing an owned `Box<dyn Trait>` / closure env.
    pub drop_fn: Option<FuncId>,
    /// Ordered method implementations; slot `0` is the call entry for stored closures.
    pub methods: Vec<FuncId>,
}

/// Backend runtime intrinsic attached to a `Function` stub (preserves existing MIR enums).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum MirIntrinsic {
    /// Allocate & freeze `take val: T` into an atomic refcounted `Shared<T>` handle.
    SharedNew { inner_ty: Type, shared_struct: StructId },
    /// Atomic `fetch_add(1)` clone returning the same `Shared<T>` handle.
    SharedClone { shared_struct: StructId },
    /// O(1) read of deeply-immutable `T` payload from a `Shared<T>` handle.
    SharedGet { inner_ty: Type, shared_struct: StructId },
    /// Atomic `Acquire` load of the current strong refcount (`u64`).
    SharedRefCount { shared_struct: StructId },
    /// Atomic `fetch_sub(1, AcqRel)` drop; drops inner `T` (via optional `drop_fn`) & frees at 0.
    SharedDrop {
        inner_ty: Type,
        shared_struct: StructId,
        drop_fn: Option<FuncId>,
    },
    /// Pack `(data, vtable_id)` into a fat-pointer struct; heap-allocates `data` when `owned`.
    FatPtrMake {
        fat_struct: StructId,
        vtable: VtableId,
        data_ty: Type,
        owned: bool,
    },
    /// Indirectly dispatch `vtable.methods[method_index](data, args...)`.
    /// When `consumes` is true (`FnOnce`), runs `drop_fn` and frees `owned` env after call.
    FatPtrCall {
        fat_struct: StructId,
        method_index: u32,
        consumes: bool,
    },
    /// Drop an owned fat pointer (`Box<dyn Trait>` / stored closure); no-op when borrowed.
    FatPtrDrop { fat_struct: StructId },
    /// T12b: Allocate an atomic `u64` cell (`(init: u64) -> u64`).
    AtomicU64New,
    /// T12b: Sequentially-consistent load (`(h: u64) -> u64`).
    AtomicU64Load,
    /// T12b: Sequentially-consistent store (`(h: u64, val: u64) -> ()`).
    AtomicU64Store,
    /// T12b: Atomic `fetch_add` returning previous value (`(h: u64, delta: u64) -> u64`).
    AtomicU64FetchAdd,
    /// T12b: Atomic CAS returning previous value (`(h: u64, expected: u64, new: u64) -> u64`).
    AtomicU64CompareExchange,
    /// T12b: Free an atomic `u64` cell (`(h: u64) -> ()`).
    AtomicU64Drop,
    /// T12b: Allocate an atomic `bool` cell (`(init: bool) -> u64`).
    AtomicBoolNew,
    /// T12b: Sequentially-consistent load (`(h: u64) -> bool`).
    AtomicBoolLoad,
    /// T12b: Sequentially-consistent store (`(h: u64, val: bool) -> ()`).
    AtomicBoolStore,
    /// T12b: Atomic swap returning previous value (`(h: u64, val: bool) -> bool`).
    AtomicBoolSwap,
    /// T12b: Free an atomic `bool` cell (`(h: u64) -> ()`).
    AtomicBoolDrop,
    /// T12b: Allocate a bounded MPMC channel (`(capacity: u64) -> u64`).
    ChanNew { elem_ty: Type },
    /// v0.0.7: Allocate a zero-capacity rendezvous channel (`() -> u64`).
    ChanNewRendezvous { elem_ty: Type },
    /// T12b: Send item into bounded channel (`(chan: u64, item: T) -> bool`).
    ChanSend { elem_ty: Type },
    /// v0.0.7: Non-blocking owned send (`(chan: u64, item: T) -> i32`: 1=ok, 0=full, -1=closed).
    ChanTrySendOwned { elem_ty: Type },
    /// T12b: Receive item from channel (`(chan: u64, out: &mut T) -> bool`).
    ChanRecv { elem_ty: Type },
    /// T12b: Non-blocking receive (`(chan: u64, out: &mut T) -> i32`: 1=ok, 0=empty, -1=closed).
    ChanTryRecv { elem_ty: Type },
    /// v0.0.7: Atomic receive state (`(chan: u64, out: &mut T) -> i32`: 1=item, 0=empty, -1=closed).
    ChanRecvState { elem_ty: Type },
    /// v0.0.7: Deadline receive (`(chan: u64, deadline_ns: u64, out: &mut T) -> i32`: 1=item, -1=closed, -2=timeout, -3=cancelled).
    ChanRecvWait { elem_ty: Type },
    /// v0.0.7: Deadline owned send (`(chan: u64, item: T, deadline_ns: u64) -> i32`: 1=ok, -1=closed, -2=timeout, -3=cancelled).
    ChanSendWait { elem_ty: Type },
    /// v0.0.9 (Ticket 27): Multiplexed reactor wait on listener + conns + chan + deadline.
    /// `(listener: u64, conns: &Vec<u64>, chan: u64, dl: u64, out_stream: &mut u64, out_ready: &mut Vec<usize>, out_msg: &mut T) -> u32`.
    NetWait { elem_ty: Type },
    /// T12b: Close channel (`(chan: u64) -> ()`).
    ChanClose,
    /// T12b: Destroy channel (`(chan: u64) -> ()`).
    ChanDrop,
    /// T12b: Allocate a fair FIFO ticket lock protecting `T` (`(init: T) -> u64`).
    LockNew { elem_ty: Type },
    /// T12b: Acquire fair FIFO ticket lock (`(lock: u64) -> ()`).
    LockAcquire,
    /// T12b: Release fair FIFO ticket lock (`(lock: u64) -> ()`).
    LockRelease,
    /// T12b: Scoped lock execution calling `callback(data: &mut T, extra: u64) -> i64`.
    LockWith { elem_ty: Type, callback: FuncId },
    /// T12b: Destroy lock (`(lock: u64) -> ()`).
    LockDrop,
    /// T12b: Run structured child tasks concurrently, unwinding `on_cancel` LIFO on trap (`(ctx: u64) -> i32`).
    TaskScopeRun {
        tasks: Vec<FuncId>,
        on_cancel: Vec<FuncId>,
    },
    /// T12b: Create a dynamic structured task scope (`() -> u64`).
    TaskScopeNew,
    /// Set a scope’s live or running bound (`(scope: u64, limit: u64, running: bool) -> ()`).
    TaskScopeSetLimit,
    /// T12b: Spawn a task closure into a dynamic scope (`(scope: u64, ctx: u64) -> u64`).
    TaskSpawn {
        task_fn: FuncId,
        on_cancel: Option<FuncId>,
        /// Release the transferred context only if the task never started.
        discard: Option<FuncId>,
    },
    /// T12b: Join all tasks in a dynamic scope, running `on_cancel` LIFO on trap (`(scope: u64) -> i32`).
    TaskScopeJoin,
    /// T12b: Deterministic binary chunk-tree reduction (`(threads, len, leaf, identity, ctx) -> T`).
    ParForReduce {
        elem_ty: Type,
        map_leaf: FuncId,
        merge: FuncId,
    },
    /// T18: Correctly-rounded `asin(f32)` (`0 ULP` CORE-MATH; `llvm.asin.f32 fast` under `@fast_math`).
    FAsinF32,
    /// T18: Correctly-rounded `acos(f32)` (`0 ULP` CORE-MATH; `llvm.acos.f32 fast` under `@fast_math`).
    FAcosF32,
    /// T18: Correctly-rounded `asin(f64)` (`0 ULP` CORE-MATH; `llvm.asin.f64 fast` under `@fast_math`).
    FAsinF64,
    /// T18: Correctly-rounded `acos(f64)` (`0 ULP` CORE-MATH; `llvm.acos.f64 fast` under `@fast_math`).
    FAcosF64,
    /// Scoped single-call `extern "c"` invocation lending Slime slices/buffers or scalar places
    /// strictly for the duration of the call (with writeback for mutable arguments).
    ExternCall {
        extern_id: ExternFnId,
        args: Vec<ExternArgMode>,
    },
}

/// Argument marshaling mode for a scoped single-call [`MirIntrinsic::ExternCall`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ExternArgMode {
    /// Pass scalar or raw pointer (`Ptr<T>` / `MutPtr<T>`) by value.
    Direct,
    /// Lend a slice/buffer (`[T]` / `mut [T]`) as a C pointer for this single call.
    /// `narrow_bits` is `Some(8)` or `Some(16)` for packed byte/halfword buffers.
    Slice {
        mutable: bool,
        elem: Type,
        narrow_bits: Option<u32>,
        signed: bool,
    },
    /// Lend a scalar place (`&T` / `&mut T`) as a C pointer for this single call.
    /// `narrow_bits` is `Some(8)` or `Some(16)` for `i8`/`u8`/`i16`/`u16` scalars stored in 32-bit slots.
    ScalarRef {
        mutable: bool,
        elem: Type,
        narrow_bits: Option<u32>,
        signed: bool,
    },
}

impl ExternArgMode {
    pub fn is_mut(&self) -> bool {
        matches!(self, Self::Slice { mutable: true, .. } | Self::ScalarRef { mutable: true, .. })
    }
}

#[derive(Clone, Debug, PartialEq, Hash)]
pub struct Function {
    pub id: FuncId,
    pub name: String,
    pub is_pub: bool,
    pub is_no_alloc: bool,
    pub gpu_stage: Option<GpuStage>,
    pub is_world_ctor: bool,
    pub is_step: bool,
    pub is_render: bool,
    pub needs: CapabilitySet,
    pub param_count: usize,
    /// Original lexical block ranges, retained across CFG lowering for debuggers.
    pub lexical_scopes: Vec<Span>,
    /// Lexical cleanup glue for resources represented as ordinary scalar handles
    /// or carriers. A failed call runs these in order before the MIR exit drops.
    pub call_cleanup: std::collections::BTreeMap<BlockId, Vec<(LocalId, FuncId)>>,
    /// Failure-only cleanup entry -> terminal scalar trap. Cleanup may call
    /// drop glue across several blocks. Task joins are observable boundaries.
    pub trap_cleanup: std::collections::BTreeMap<BlockId, BlockId>,
    pub narrow_views: std::collections::BTreeMap<LocalId, u32>,
    pub locals: Vec<LocalDecl>,
    pub ret_ty: Type,
    pub blocks: Vec<BasicBlock>,
    pub entry_block: BlockId,
    pub span: Span,
    pub gpu_io: Vec<GpuParamAttr>,
    /// Parameter bitmask (bit `i` = param `i`) borrowed shared by the return value.
    pub return_loan_shared_mask: u64,
    /// Parameter bitmask (bit `i` = param `i`) borrowed mutably by the return value.
    pub return_loan_mut_mask: u64,
    /// Emit LLVM `fast` floating-point flags on ops/math calls (non-portable replay).
    pub is_fast_math: bool,
    /// Links this function stub directly to a foreign `extern "c"` declaration.
    pub extern_c: Option<ExternFnId>,
    /// Marks this function stub as a backend-lowered `T10` runtime intrinsic.
    pub intrinsic: Option<MirIntrinsic>,
}

impl Function {
    /// Remove source positions from a copy for comparing behavior only.
    /// Keep the original function for execution and diagnostics.
    pub fn erase_source_locations(&mut self) {
        let blank = Span::synthetic();
        self.span = blank;
        self.lexical_scopes.clear();
        for local in &mut self.locals {
            local.span = blank;
        }
        for block in &mut self.blocks {
            for stmt in &mut block.stmts {
                *stmt.span_mut() = blank;
            }
            if let Some(span) = block.terminator.span_mut() {
                *span = blank;
            }
        }
    }

    /// Copy a verified function after its byte-identical source moved in the
    /// file. Every retained source location must belong to that function;
    /// generated locations stay synthetic. A caller can fall back to lowering
    /// when an embedded location does not satisfy that invariant.
    pub fn relocated_source_spans(&self, old: Span, new: Span) -> Option<Self> {
        let mut function = self.clone();
        function
            .relocate_source_spans_in_place(old, new)
            .then_some(function)
    }

    /// Return whether every embedded source location can be relocated from `old` to `new`
    /// without mutating this function.
    pub fn can_relocate_source_spans(&self, old: Span, new: Span) -> bool {
        if old.is_synthetic() || new.is_synthetic() || old.file != new.file {
            return false;
        }
        let (Some(old_len), Some(new_len)) = (
            old.end.checked_sub(old.start),
            new.end.checked_sub(new.start),
        ) else {
            return false;
        };
        if old_len != new_len {
            return false;
        }
        if old == new {
            return true;
        }
        let ok = |span: Span| -> bool {
            if span.is_synthetic() {
                return true;
            }
            if span.file != old.file || span.start < old.start || span.end > old.end {
                return false;
            }
            new.start.checked_add(span.start - old.start).is_some()
                && new.start.checked_add(span.end - old.start).is_some()
        };
        if !ok(self.span)
            || !self.lexical_scopes.iter().all(|&s| ok(s))
            || !self.locals.iter().all(|l| ok(l.span))
        {
            return false;
        }
        for block in &self.blocks {
            if !block.stmts.iter().all(|s| ok(s.span())) {
                return false;
            }
            if !ok(block.terminator.span()) {
                return false;
            }
        }
        true
    }

    /// Relocate every source location in place after a byte-identical move.
    /// Shifts in a single pass and rolls back if any non-synthetic span falls outside `old`.
    pub fn relocate_source_spans_in_place(&mut self, old: Span, new: Span) -> bool {
        self.relocate_spans(old, new, None)
    }

    /// A test header changed length. Only the enclosing test (including
    /// implicit returns) may extend outside the byte-identical body.
    pub fn relocate_test_body(&mut self, old: Span, new: Span) -> bool {
        let root = self.span;
        if root.file != old.file || root.end != old.end || root.start >= old.start.min(new.start) {
            return false;
        }
        self.relocate_spans(old, new, Some((root, Span::new(root.file, root.start, new.end))))
    }

    fn relocate_spans(&mut self, old: Span, new: Span, root: Option<(Span, Span)>) -> bool {
        if old.is_synthetic() || new.is_synthetic() || old.file != new.file {
            return false;
        }
        let (Some(old_len), Some(new_len)) = (
            old.end.checked_sub(old.start),
            new.end.checked_sub(new.start),
        ) else {
            return false;
        };
        if old_len != new_len {
            return false;
        }
        if old == new {
            return true;
        }
        let old_start = old.start;
        let old_end = old.end;
        let old_file = old.file;
        let new_start = new.start;
        let new_file = new.file;
        let delta = i64::from(new_start) - i64::from(old_start);
        let fits_u32 = delta >= 0
            || old_start >= (-delta) as u32;
        let fits_top = delta <= 0 || old_end.checked_add(delta as u32).is_some();
        let shift_one = |span: &mut Span| -> bool {
            if span.is_synthetic() {
                return true;
            }
            if let Some((before, after)) = root {
                if *span == before {
                    *span = after;
                    return true;
                }
            }
            if span.file != old_file || span.start < old_start || span.end > old_end {
                return false;
            }
            if fits_u32 && fits_top {
                span.file = new_file;
                span.start = (i64::from(span.start) + delta) as u32;
                span.end = (i64::from(span.end) + delta) as u32;
                true
            } else {
                let (Some(s), Some(e)) = (
                    new_start.checked_add(span.start - old_start),
                    new_start.checked_add(span.end - old_start),
                ) else {
                    return false;
                };
                *span = Span::new(new_file, s, e);
                true
            }
        };
        let undo_one = |span: &mut Span| {
            if let Some((before, after)) = root {
                if *span == after {
                    *span = before;
                    return;
                }
            }
            if !span.is_synthetic() {
                let s = old_start + (span.start - new_start);
                let e = old_start + (span.end - new_start);
                *span = Span::new(old_file, s, e);
            }
        };
        if !shift_one(&mut self.span) {
            return false;
        }
        let mut fail_scope = None;
        for (i, s) in self.lexical_scopes.iter_mut().enumerate() {
            if !shift_one(s) {
                fail_scope = Some(i);
                break;
            }
        }
        if let Some(i) = fail_scope {
            for s in self.lexical_scopes[..i].iter_mut().rev() {
                undo_one(s);
            }
            undo_one(&mut self.span);
            return false;
        }
        let mut fail_local = None;
        for (i, l) in self.locals.iter_mut().enumerate() {
            if !shift_one(&mut l.span) {
                fail_local = Some(i);
                break;
            }
        }
        if let Some(i) = fail_local {
            for l in self.locals[..i].iter_mut().rev() {
                undo_one(&mut l.span);
            }
            for s in self.lexical_scopes.iter_mut().rev() {
                undo_one(s);
            }
            undo_one(&mut self.span);
            return false;
        }
        let mut fail_block: Option<(usize, Option<usize>)> = None;
        'blocks: for (bi, block) in self.blocks.iter_mut().enumerate() {
            for (si, st) in block.stmts.iter_mut().enumerate() {
                if !shift_one(st.span_mut()) {
                    fail_block = Some((bi, Some(si)));
                    break 'blocks;
                }
            }
            if let Some(sp) = block.terminator.span_mut() {
                if !shift_one(sp) {
                    fail_block = Some((bi, None));
                    break 'blocks;
                }
            }
        }
        if let Some((bi, fail_stmt)) = fail_block {
            let undo_len = fail_stmt.unwrap_or(self.blocks[bi].stmts.len());
            for st in self.blocks[bi].stmts[..undo_len].iter_mut().rev() {
                undo_one(st.span_mut());
            }
            for block in self.blocks[..bi].iter_mut().rev() {
                if let Some(t_sp) = block.terminator.span_mut() {
                    undo_one(t_sp);
                }
                for st in block.stmts.iter_mut().rev() {
                    undo_one(st.span_mut());
                }
            }
            for l in self.locals.iter_mut().rev() {
                undo_one(&mut l.span);
            }
            for s in self.lexical_scopes.iter_mut().rev() {
                undo_one(s);
            }
            undo_one(&mut self.span);
            return false;
        }
        true
    }

    /// Verify every referenced [`FuncId`] satisfies `allowed`, without allocating a map.
    pub fn has_allowed_func_ids(&mut self, allowed: &[bool]) -> bool {
        self.visit_func_ids_mut(|id| {
            allowed
                .get(id.index())
                .copied()
                .unwrap_or(false)
                .then_some(*id)
        })
        .is_some()
    }

    /// Rekey every executable function reference after declaration-order IDs
    /// change. The caller discards this copied body if any target is absent.
    pub fn remap_function_ids(
        &mut self,
        id: FuncId,
        ids: &std::collections::HashMap<FuncId, FuncId>,
    ) -> Option<()> {
        self.id = id;
        self.visit_func_ids_mut(|target| ids.get(target).copied())
    }

    /// Returns `true` if any operand or callback inside this function references a `FuncId` in `targets`.
    pub fn references_any_func(&mut self, targets: &std::collections::BTreeSet<FuncId>) -> bool {
        if targets.is_empty() {
            return false;
        }
        if targets.len() == 1 {
            let only = *targets.iter().next().expect("checked len == 1");
            return self.visit_func_ids_mut(|id| (*id != only).then_some(*id)).is_none();
        }
        self.visit_func_ids_mut(|id| (!targets.contains(id)).then_some(*id))
            .is_none()
    }

    fn visit_func_ids_mut(
        &mut self,
        mut map: impl FnMut(&FuncId) -> Option<FuncId>,
    ) -> Option<()> {
        fn operand(value: &mut Operand, map: &mut impl FnMut(&FuncId) -> Option<FuncId>) -> Option<()> {
            if let Operand::FuncRef(id) = value {
                *id = map(id)?;
            }
            Some(())
        }
        fn operands(values: &mut [Operand], map: &mut impl FnMut(&FuncId) -> Option<FuncId>) -> Option<()> {
            for value in values {
                operand(value, map)?;
            }
            Some(())
        }
        fn rvalue(value: &mut Rvalue, map: &mut impl FnMut(&FuncId) -> Option<FuncId>) -> Option<()> {
            match value {
                Rvalue::Use(value) | Rvalue::UnaryOp { operand: value, .. }
                | Rvalue::Cast { operand: value, .. } => operand(value, map)?,
                Rvalue::BinaryOp { lhs, rhs, .. } => {
                    operand(lhs, map)?;
                    operand(rhs, map)?;
                }
                Rvalue::Aggregate { operands: values, .. } => operands(values, map)?,
                Rvalue::Subslice { start, end, .. } => {
                    operand(start, map)?;
                    operand(end, map)?;
                }
                Rvalue::TableNew { capacity, .. } | Rvalue::Alloc { count: capacity, .. }
                | Rvalue::TableContains { handle: capacity, .. }
                | Rvalue::TableInsert { value: capacity, .. }
                | Rvalue::TableTryInsert { value: capacity, .. }
                | Rvalue::TableGet { handle: capacity, .. }
                | Rvalue::TableGetMut { handle: capacity, .. }
                | Rvalue::TableGetAt { dense_index: capacity, .. }
                | Rvalue::TableHandleAt { dense_index: capacity, .. } => operand(capacity, map)?,
                Rvalue::Borrow { .. } | Rvalue::EnumTag(_) | Rvalue::StaticBytes(_)
                | Rvalue::Len(_) | Rvalue::SliceOffset { .. } | Rvalue::ReadGlobal(_)
                | Rvalue::TableLen { .. } | Rvalue::BufferView { .. } | Rvalue::FreezeBuffer { .. }
                | Rvalue::ColumnsLen { .. } | Rvalue::ColumnsCap { .. }
                | Rvalue::ColumnsProject { .. } | Rvalue::ColumnsViewLen { .. }
                | Rvalue::ColumnsViewField { .. } | Rvalue::TableIntoColumns { .. }
                | Rvalue::ColumnsIntoTable { .. } => {}
                Rvalue::ColumnsNew { capacity, .. }
                | Rvalue::ColumnsGetAt { index: capacity, .. }
                | Rvalue::ColumnsTryPush { value: capacity, .. } => operand(capacity, map)?,
            }
            Some(())
        }
        for (_, drop_fn) in self.call_cleanup.values_mut().flatten() {
            *drop_fn = map(drop_fn)?;
        }
        for block in &mut self.blocks {
            for statement in &mut block.stmts {
                match statement {
                    Statement::Assign { rvalue: value, .. } => rvalue(value, &mut map)?,
                    Statement::WriteGlobal { value, .. } | Statement::TableReserve { additional: value, .. }
                    | Statement::Assert { cond: value, .. } => operand(value, &mut map)?,
                    Statement::TableSet { handle, value, .. } => {
                        operand(handle, &mut map)?;
                        operand(value, &mut map)?;
                    }
                    Statement::TableRemove { handle, .. }
                    | Statement::TableSwapRemove { handle, .. } => operand(handle, &mut map)?,
                    Statement::TableSetAt { dense_index, value, .. } => {
                        operand(dense_index, &mut map)?;
                        operand(value, &mut map)?;
                    }
                    Statement::TableRetainMut { callback, extra_args, .. }
                    | Statement::ColumnsRetainMut { callback, extra_args, .. }
                    | Statement::TableForEachPairMut { callback, extra_args, .. } => {
                        *callback = map(callback)?;
                        operands(extra_args, &mut map)?;
                    }
                    Statement::ColumnsWithAt { index, callback, extra_args, .. } => {
                        operand(index, &mut map)?;
                        *callback = map(callback)?;
                        operands(extra_args, &mut map)?;
                    }
                    Statement::Swap { .. } => {}
                    Statement::ColumnsReserve { additional: value, .. }
                    | Statement::ColumnsPush { value, .. }
                    | Statement::ColumnsRemove { index: value, .. }
                    | Statement::ColumnsSwapRemove { index: value, .. } => operand(value, &mut map)?,
                    Statement::ColumnsSetAt { index, value, .. } => {
                        operand(index, &mut map)?;
                        operand(value, &mut map)?;
                    }
                    Statement::ColumnsClear { .. } | Statement::ColumnsPop { .. } => {}
                    Statement::TablePairMut { callback, handle_a, handle_b, extra_args, .. } => {
                        *callback = map(callback)?;
                        operand(handle_a, &mut map)?;
                        operand(handle_b, &mut map)?;
                        operands(extra_args, &mut map)?;
                    }
                    Statement::CapabilityCall { args, .. } => operands(args, &mut map)?,
                    Statement::Print { value, .. } => {
                        if let Some(op) = value {
                            operand(op, &mut map)?;
                        }
                    }
                    Statement::Drop { .. } | Statement::StorageLive { .. }
                    | Statement::StorageDead { .. } | Statement::Nop { .. } => {}
                }
            }
            match &mut block.terminator {
                Terminator::Branch { cond, .. } | Terminator::SwitchInt { discr: cond, .. }
                | Terminator::Return { value: cond, .. } => operand(cond, &mut map)?,
                Terminator::Call { callee, args, .. } => {
                    operand(callee, &mut map)?;
                    operands(args, &mut map)?;
                }
                Terminator::Goto(_) | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
            }
        }
        Some(())
    }

    pub fn new(
        name: impl Into<String>,
        ret_ty: Type,
        span: Span,
    ) -> Self {
        Self {
            id: FuncId(0),
            name: name.into(),
            is_pub: false,
            is_no_alloc: false,
            gpu_stage: None,
            is_world_ctor: false,
            is_step: false,
            is_render: false,
            needs: CapabilitySet::new(),
            param_count: 0,
            lexical_scopes: Vec::new(),
            narrow_views: Default::default(),
            call_cleanup: Default::default(),
            trap_cleanup: Default::default(),
            locals: Vec::new(),
            ret_ty,
            blocks: Vec::new(),
            entry_block: BlockId(0),
            span,
            gpu_io: Vec::new(),
            return_loan_shared_mask: 0,
            return_loan_mut_mask: 0,
            is_fast_math: false,
            extern_c: None,
            intrinsic: None,
        }
    }

    pub fn add_param(&mut self, name: impl Into<String>, ty: Type, mutable: bool, span: Span) -> LocalId {
        assert_eq!(
            self.locals.len(),
            self.param_count,
            "add_param must be called before add_local"
        );
        let id = LocalId(self.locals.len() as u32);
        self.locals.push(LocalDecl {
            id,
            name: name.into(),
            ty,
            mutable,
            is_temporary: false,
            span,
        });
        self.param_count += 1;
        id
    }

    pub fn add_local(&mut self, name: impl Into<String>, ty: Type, mutable: bool, span: Span) -> LocalId {
        let id = LocalId(self.locals.len() as u32);
        self.locals.push(LocalDecl {
            id,
            name: name.into(),
            ty,
            mutable,
            is_temporary: false,
            span,
        });
        id
    }

    pub fn add_block(&mut self) -> BlockId {
        let id = BlockId(self.blocks.len() as u32);
        self.blocks.push(BasicBlock {
            id,
            stmts: Vec::new(),
            terminator: Terminator::Unreachable {
                span: Span::synthetic(),
            },
        });
        id
    }

    pub fn block_mut(&mut self, id: BlockId) -> &mut BasicBlock {
        &mut self.blocks[id.index()]
    }

    pub fn param_locals(&self) -> &[LocalDecl] {
        &self.locals[..self.param_count]
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LocalDecl {
    pub id: LocalId,
    /// Compiler storage with no user-visible binding.
    pub is_temporary: bool,
    pub name: String,
    pub ty: Type,
    pub mutable: bool,
    pub span: Span,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Place {
    pub local: LocalId,
    pub projections: Vec<Projection>,
}

impl Place {
    pub fn local(local: LocalId) -> Self {
        Self {
            local,
            projections: Vec::new(),
        }
    }

    pub fn field(mut self, idx: u32) -> Self {
        self.projections.push(Projection::Field(idx));
        self
    }

    pub fn index(mut self, idx_local: LocalId) -> Self {
        self.projections.push(Projection::Index(idx_local));
        self
    }

    pub fn deref(mut self) -> Self {
        self.projections.push(Projection::Deref);
        self
    }

    pub fn downcast(mut self, variant: u32) -> Self {
        self.projections.push(Projection::Downcast(variant));
        self
    }

    pub fn is_plain_local(&self) -> bool {
        self.projections.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Projection {
    Field(u32),
    Index(LocalId),
    Deref,
    Downcast(u32),
}

#[derive(Clone, Debug, PartialEq, Hash)]
pub enum Operand {
    Copy(Place),
    Move(Place),
    Const(ConstValue),
    FuncRef(FuncId),
}

impl Operand {
    pub fn copy_local(l: LocalId) -> Self {
        Self::Copy(Place::local(l))
    }

    pub fn move_local(l: LocalId) -> Self {
        Self::Move(Place::local(l))
    }
}

#[derive(Clone, Debug)]
pub enum ConstValue {
    Unit,
    Bool(bool),
    I32(i32),
    I64(i64),
    U32(u32),
    U64(u64),
    F32(f32),
    F64(f64),
    Vec2([f32; 2]),
    Vec3([f32; 3]),
    Vec4([f32; 4]),
    Mat4([f32; 16]),
}

impl PartialEq for ConstValue {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (ConstValue::Unit, ConstValue::Unit) => true,
            (ConstValue::Bool(a), ConstValue::Bool(b)) => a == b,
            (ConstValue::I32(a), ConstValue::I32(b)) => a == b,
            (ConstValue::I64(a), ConstValue::I64(b)) => a == b,
            (ConstValue::U32(a), ConstValue::U32(b)) => a == b,
            (ConstValue::U64(a), ConstValue::U64(b)) => a == b,
            (ConstValue::F32(a), ConstValue::F32(b)) => a.to_bits() == b.to_bits(),
            (ConstValue::F64(a), ConstValue::F64(b)) => a.to_bits() == b.to_bits(),
            (ConstValue::Vec2(a), ConstValue::Vec2(b)) => {
                a.iter().zip(b.iter()).all(|(x, y)| x.to_bits() == y.to_bits())
            }
            (ConstValue::Vec3(a), ConstValue::Vec3(b)) => {
                a.iter().zip(b.iter()).all(|(x, y)| x.to_bits() == y.to_bits())
            }
            (ConstValue::Vec4(a), ConstValue::Vec4(b)) => {
                a.iter().zip(b.iter()).all(|(x, y)| x.to_bits() == y.to_bits())
            }
            (ConstValue::Mat4(a), ConstValue::Mat4(b)) => {
                a.iter().zip(b.iter()).all(|(x, y)| x.to_bits() == y.to_bits())
            }
            _ => false,
        }
    }
}

// Preserve the same bit identity as PartialEq, including signed zeros and
// distinct NaN payloads. This matters for incremental behavior fingerprints.
impl std::hash::Hash for ConstValue {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        std::mem::discriminant(self).hash(state);
        match self {
            Self::Unit => (),
            Self::Bool(x) => x.hash(state),
            Self::I32(x) => x.hash(state),
            Self::I64(x) => x.hash(state),
            Self::U32(x) => x.hash(state),
            Self::U64(x) => x.hash(state),
            Self::F32(x) => x.to_bits().hash(state),
            Self::F64(x) => x.to_bits().hash(state),
            Self::Vec2(x) => x.map(f32::to_bits).hash(state),
            Self::Vec3(x) => x.map(f32::to_bits).hash(state),
            Self::Vec4(x) => x.map(f32::to_bits).hash(state),
            Self::Mat4(x) => x.map(f32::to_bits).hash(state),
        }
    }
}

impl ConstValue {
    pub fn ty(&self) -> Type {
        match self {
            ConstValue::Unit => Type::Unit,
            ConstValue::Bool(_) => Type::Bool,
            ConstValue::I32(_) => Type::I32,
            ConstValue::I64(_) => Type::I64,
            ConstValue::U32(_) => Type::U32,
            ConstValue::U64(_) => Type::U64,
            ConstValue::F32(_) => Type::F32,
            ConstValue::F64(_) => Type::F64,
            ConstValue::Vec2(_) => Type::Vec2,
            ConstValue::Vec3(_) => Type::Vec3,
            ConstValue::Vec4(_) => Type::Vec4,
            ConstValue::Mat4(_) => Type::Mat4,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BinOp {
    // Checked integer arithmetic (traps on overflow/div0 in debug & release)
    CheckedAdd,
    CheckedSub,
    CheckedMul,
    CheckedDiv,
    CheckedRem,
    // Explicit wrapping integer arithmetic
    WrapAdd,
    WrapSub,
    WrapMul,
    // Explicit saturating integer arithmetic
    SatAdd,
    SatSub,
    SatMul,
    // Bitwise & checked shifts (trap if rhs >= bit_width)
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
    // Floating-point arithmetic
    FAdd,
    FSub,
    FMul,
    FDiv,
    FRem,
    FMin,
    FMax,
    FPow,
    FAtan2,
    // Vector & Matrix arithmetic
    VecAdd,
    VecSub,
    VecMul,
    VecDiv,
    VecScale,
    VecDot,
    VecCross,
    MatVecMul,
    MatMul,
    // Comparisons
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    // Boolean logic
    And,
    Or,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UnOp {
    CheckedNeg,
    WrapNeg,
    FNeg,
    FExp,
    FLog,
    FLog2,
    FTan,
    FAbs,
    FSqrt,
    FFloor,
    FCeil,
    FRound,
    FSin,
    FCos,
    Not,
    BitNot,
    CountOnes,
    LeadingZeros,
    TrailingZeros,
    VecNeg,
    VecLen,
    VecNormalize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CastKind {
    I32ToI64,
    I64ToI32Checked,
    I64ToI32Trunc,
    U32ToU64,
    U32ToI64,
    U64ToU32Checked,
    I64ToU64Checked,
    U64ToI64Checked,
    I32ToU32Checked,
    U32ToI32Checked,
    I32ToU32Wrap,
    U32ToI32Wrap,
    I32ToF32,
    I32ToF64,
    I64ToF32,
    U64ToF32,
    U64ToF64,
    I64ToF64,
    U32ToF32,
    U32ToF64,
    F32ToF64,
    F64ToF32,
    F32ToI32Checked,
    F32ToU32Checked,
    F64ToU32Checked,
    F64ToI64Checked,
    I64ToU64Wrap,
    U64ToI64Wrap,
    F32ToBits,
    F64ToBits,
    BitsToF32,
    BitsToF64,
    BoolToU32,
    U32ToBool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum AggregateKind {
    Struct(StructId),
    Enum { enum_id: EnumId, variant: u32 },
    Tuple,
    Array(Type),
    Vec2,
    Vec3,
    Vec4,
    Mat4,
}

#[derive(Clone, Debug, PartialEq, Hash)]
pub enum Rvalue {
    Use(Operand),
    Borrow { mutable: bool, place: Place },
    BinaryOp { op: BinOp, lhs: Operand, rhs: Operand },
    UnaryOp { op: UnOp, operand: Operand },
    Cast { kind: CastKind, operand: Operand },
    Aggregate { kind: AggregateKind, operands: Vec<Operand> },
    EnumTag(Place),
    /// Immutable UTF-8 or raw `embed` data. Each byte uses the U32 register carrier.
    StaticBytes(Vec<u8>),
    /// Checked, non-owning half-open view. Both bounds are u64 on every backend.
    Subslice { place: Place, start: Operand, end: Operand, mutable: bool },
    /// O(1) provenance-checked byte/element offset of `sub` within `base` (`u64`).
    /// Traps `OutOfBounds` if `sub` does not derive from `base`'s backing buffer.
    SliceOffset { base: Place, sub: Place },
    Len(Place),
    ReadGlobal(GlobalId),
    /// Allocates a new SoA table (counts as an allocation site for `@no_alloc`).
    TableNew { table_id: TableId, capacity: Operand },
    TableLen { table: Place },
    /// A scoped, zero-copy view of a contiguous collection.
    BufferView { table: Place, mutable: bool },
    /// Immutable backing view of an `Owned<V>` buffer (stable provenance across moves).
    FreezeBuffer { table: Place },
    TableContains { table: Place, handle: Operand },
    /// Inserts value into table, returning a generational `Handle(table_id)`.
    /// Counts as an allocation site for `@no_alloc` (may grow backing columns).
    TableInsert { table: Place, value: Operand },
    /// Fixed-capacity, `@no_alloc`-safe insert returning `result_enum`
    /// (variant 0 = `Ok(Handle(tid))`, variant 1 = `Err(CapacityError)` when full or slot-exhausted).
    TableTryInsert {
        table: Place,
        value: Operand,
        result_enum: EnumId,
    },
    TableGet { table: Place, handle: Operand },
    TableGetMut { table: Place, handle: Operand },
    TableGetAt { table: Place, dense_index: Operand },
    TableHandleAt { table: Place, dense_index: Operand },
    /// Allocates a new handle-free SoA columns store (counts as an allocation site for `@no_alloc`).
    ColumnsNew { elem_type: ElemTypeId, capacity: Operand },
    ColumnsLen { columns: Place },
    ColumnsCap { columns: Place },
    /// Fixed-capacity, `@no_alloc`-safe append returning `result_enum` (`Ok(())` / `Err(CapacityError)`).
    ColumnsTryPush {
        columns: Place,
        value: Operand,
        result_enum: EnumId,
    },
    ColumnsGetAt { columns: Place, index: Operand },
    /// Scoped, zero-copy borrowed view over a compile-time subset of columns.
    ColumnsProject {
        columns: Place,
        fields: Vec<u32>,
        mutable: bool,
    },
    ColumnsViewLen { view: Place },
    /// Yields a borrowed slice for projected column index `field_pos` within the view.
    ColumnsViewField { view: Place, field_pos: u32 },
    /// Moves a `table<T>`'s dense columns directly into a handle-free `columns<T>`, freeing handle metadata.
    TableIntoColumns { table: Place },
    /// Moves a `columns<T>`'s dense columns directly into a generational `table<T>` with fresh identity slots.
    ColumnsIntoTable { columns: Place, table_id: TableId },
    /// Explicit heap allocation returning an owned scoped mutable reference.
    Alloc { ty: Type, count: Operand },
}

/// Formatting kind for [`Statement::Print`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PrintFormat {
    Empty,
    Str,
    String,
    Bool,
    Signed,
    Unsigned,
}

#[derive(Clone, Debug, PartialEq, Hash)]
pub enum Statement {
    Assign { place: Place, rvalue: Rvalue, span: Span },
    WriteGlobal { global: GlobalId, value: Operand, span: Span },
    TableReserve { table: Place, additional: Operand, span: Span },
    TableSet { table: Place, handle: Operand, value: Operand, span: Span },
    TableSetAt { table: Place, dense_index: Operand, value: Operand, span: Span },
    TableRemove { table: Place, handle: Operand, dst: Option<Place>, span: Span },
    TableSwapRemove { table: Place, handle: Operand, dst: Option<Place>, span: Span },
    TableRetainMut {
        table: Place,
        callback: FuncId,
        extra_args: Vec<Operand>,
        span: Span,
    },
    TablePairMut {
        table: Place,
        handle_a: Operand,
        handle_b: Operand,
        callback: FuncId,
        extra_args: Vec<Operand>,
        span: Span,
    },
    TableForEachPairMut {
        table: Place,
        callback: FuncId,
        extra_args: Vec<Operand>,
        span: Span,
    },
    ColumnsReserve { columns: Place, additional: Operand, span: Span },
    ColumnsClear { columns: Place, span: Span },
    ColumnsPush { columns: Place, value: Operand, span: Span },
    ColumnsSetAt { columns: Place, index: Operand, value: Operand, span: Span },
    ColumnsPop { columns: Place, dst: Option<Place>, span: Span },
    ColumnsRemove { columns: Place, index: Operand, dst: Option<Place>, span: Span },
    ColumnsSwapRemove { columns: Place, index: Operand, dst: Option<Place>, span: Span },
    ColumnsRetainMut {
        columns: Place,
        callback: FuncId,
        extra_args: Vec<Operand>,
        span: Span,
    },
    ColumnsWithAt {
        columns: Place,
        index: Operand,
        mutable: bool,
        callback: FuncId,
        extra_args: Vec<Operand>,
        dst: Option<Place>,
        span: Span,
    },
    Swap {
        a: Place,
        b: Place,
        span: Span,
    },
    CapabilityCall {
        cap: String,
        method: String,
        args: Vec<Operand>,
        dst: Option<Place>,
        span: Span,
    },
    Print {
        format: PrintFormat,
        value: Option<Operand>,
        newline: bool,
        span: Span,
    },
    Drop { place: Place, span: Span },
    StorageLive { local: LocalId, span: Span },
    StorageDead { local: LocalId, span: Span },
    Assert { cond: Operand, code: TrapCode, span: Span },
    Nop { span: Span },
}

impl Statement {
    fn span_mut(&mut self) -> &mut Span {
        match self {
            Statement::Assign { span, .. }
            | Statement::WriteGlobal { span, .. }
            | Statement::TableReserve { span, .. }
            | Statement::TableSet { span, .. }
            | Statement::TableSetAt { span, .. }
            | Statement::TableRemove { span, .. }
            | Statement::TableSwapRemove { span, .. }
            | Statement::TableRetainMut { span, .. }
            | Statement::TablePairMut { span, .. }
            | Statement::TableForEachPairMut { span, .. }
            | Statement::ColumnsReserve { span, .. }
            | Statement::ColumnsClear { span, .. }
            | Statement::ColumnsPush { span, .. }
            | Statement::ColumnsSetAt { span, .. }
            | Statement::ColumnsPop { span, .. }
            | Statement::ColumnsRemove { span, .. }
            | Statement::ColumnsSwapRemove { span, .. }
            | Statement::ColumnsRetainMut { span, .. }
            | Statement::ColumnsWithAt { span, .. }
            | Statement::Swap { span, .. }
            | Statement::CapabilityCall { span, .. }
            | Statement::Print { span, .. }
            | Statement::Drop { span, .. }
            | Statement::StorageLive { span, .. }
            | Statement::StorageDead { span, .. }
            | Statement::Assert { span, .. }
            | Statement::Nop { span } => span,
        }
    }

    pub fn span(&self) -> Span {
        match self {
            Statement::Assign { span, .. }
            | Statement::WriteGlobal { span, .. }
            | Statement::TableReserve { span, .. }
            | Statement::TableSet { span, .. }
            | Statement::TableSetAt { span, .. }
            | Statement::TableRemove { span, .. }
            | Statement::TableSwapRemove { span, .. }
            | Statement::TableRetainMut { span, .. }
            | Statement::TablePairMut { span, .. }
            | Statement::TableForEachPairMut { span, .. }
            | Statement::ColumnsReserve { span, .. }
            | Statement::ColumnsClear { span, .. }
            | Statement::ColumnsPush { span, .. }
            | Statement::ColumnsSetAt { span, .. }
            | Statement::ColumnsPop { span, .. }
            | Statement::ColumnsRemove { span, .. }
            | Statement::ColumnsSwapRemove { span, .. }
            | Statement::ColumnsRetainMut { span, .. }
            | Statement::ColumnsWithAt { span, .. }
            | Statement::Swap { span, .. }
            | Statement::CapabilityCall { span, .. }
            | Statement::Print { span, .. }
            | Statement::Drop { span, .. }
            | Statement::StorageLive { span, .. }
            | Statement::StorageDead { span, .. }
            | Statement::Assert { span, .. }
            | Statement::Nop { span } => *span,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Hash)]
pub enum Terminator {
    Goto(BlockId),
    Branch {
        cond: Operand,
        then_block: BlockId,
        else_block: BlockId,
        span: Span,
    },
    SwitchInt {
        discr: Operand,
        targets: Vec<(u64, BlockId)>,
        otherwise: BlockId,
        span: Span,
    },
    Call {
        callee: Operand,
        args: Vec<Operand>,
        dst: Option<Place>,
        next: BlockId,
        span: Span,
    },
    Return { value: Operand, span: Span },
    Trap { code: TrapCode, span: Span },
    Unreachable { span: Span },
}

impl Terminator {
    fn span_mut(&mut self) -> Option<&mut Span> {
        match self {
            Terminator::Goto(_) => None,
            Terminator::Branch { span, .. }
            | Terminator::SwitchInt { span, .. }
            | Terminator::Call { span, .. }
            | Terminator::Return { span, .. }
            | Terminator::Trap { span, .. }
            | Terminator::Unreachable { span } => Some(span),
        }
    }

    pub fn successors(&self) -> Vec<BlockId> {
        match self {
            Terminator::Goto(b) => vec![*b],
            Terminator::Branch {
                then_block,
                else_block,
                ..
            } => vec![*then_block, *else_block],
            Terminator::SwitchInt {
                targets, otherwise, ..
            } => {
                let mut v: Vec<BlockId> = targets.iter().map(|(_, b)| *b).collect();
                v.push(*otherwise);
                v
            }
            Terminator::Call { next, .. } => vec![*next],
            Terminator::Return { .. }
            | Terminator::Trap { .. }
            | Terminator::Unreachable { .. } => Vec::new(),
        }
    }

    pub fn span(&self) -> Span {
        match self {
            Terminator::Goto(_) => Span::synthetic(),
            Terminator::Branch { span, .. }
            | Terminator::SwitchInt { span, .. }
            | Terminator::Call { span, .. }
            | Terminator::Return { span, .. }
            | Terminator::Trap { span, .. }
            | Terminator::Unreachable { span } => *span,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Hash)]
pub struct BasicBlock {
    pub id: BlockId,
    pub stmts: Vec<Statement>,
    pub terminator: Terminator,
}

impl BasicBlock {
    pub fn push(&mut self, stmt: Statement) {
        self.stmts.push(stmt);
    }

    pub fn set_term(&mut self, term: Terminator) {
        self.terminator = term;
    }
}

#[cfg(test)]
mod relocation_tests {
    use super::*;

    #[test]
    fn rekeys_direct_calls_and_table_callback_slots_or_rejects_missing_targets() {
        let span = Span::new(0, 10, 30);
        let mut function = Function::new("caller", Type::Unit, span);
        let block = function.add_block();
        function.block_mut(block).push(Statement::TableRetainMut {
            table: Place::local(LocalId(0)),
            callback: FuncId(2),
            extra_args: vec![Operand::FuncRef(FuncId(3))],
            span,
        });
        function.block_mut(block).push(Statement::TableForEachPairMut {
            table: Place::local(LocalId(0)),
            callback: FuncId(2),
            extra_args: Vec::new(),
            span,
        });
        function.block_mut(block).push(Statement::TablePairMut {
            table: Place::local(LocalId(0)),
            handle_a: Operand::FuncRef(FuncId(3)),
            handle_b: Operand::Const(ConstValue::U32(0)),
            callback: FuncId(2),
            extra_args: Vec::new(),
            span,
        });
        function.block_mut(block).set_term(Terminator::Call {
            callee: Operand::FuncRef(FuncId(2)),
            args: vec![Operand::FuncRef(FuncId(3))],
            dst: None,
            next: block,
            span,
        });
        let ids = std::collections::HashMap::from([(FuncId(2), FuncId(5)), (FuncId(3), FuncId(6))]);
        let mut mapped = function.clone();
        mapped.remap_function_ids(FuncId(7), &ids).expect("all references map");
        assert_eq!(mapped.id, FuncId(7));
        for statement in &mapped.blocks[0].stmts {
            match statement {
                Statement::TableRetainMut { callback, extra_args, .. } => {
                    assert_eq!(*callback, FuncId(5));
                    assert!(matches!(extra_args[0], Operand::FuncRef(FuncId(6))));
                }
                Statement::TableForEachPairMut { callback, .. }
                | Statement::TablePairMut { callback, .. } => assert_eq!(*callback, FuncId(5)),
                _ => unreachable!(),
            }
        }
        assert!(matches!(mapped.blocks[0].terminator, Terminator::Call { callee: Operand::FuncRef(FuncId(5)), .. }));
        let mut missing = function;
        assert!(missing.remap_function_ids(FuncId(7), &std::collections::HashMap::from([(FuncId(2), FuncId(5))])).is_none());
    }

    #[test]
    fn moves_every_function_location_and_rejects_foreign_spans() {
        let old = Span::new(3, 100, 150);
        let new = Span::new(3, 200, 250);
        let mut function = Function::new("f", Type::Unit, old);
        function.lexical_scopes.push(Span::new(3, 110, 140));
        function.add_local("x", Type::U32, false, Span::new(3, 112, 113));
        let block = function.add_block();
        function.block_mut(block).push(Statement::StorageLive {
            local: LocalId(0),
            span: Span::new(3, 113, 114),
        });
        function.block_mut(block).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span: Span::new(3, 145, 149),
        });

        let moved = function.relocated_source_spans(old, new).expect("all spans relocate");
        assert_eq!(moved.span, new);
        assert_eq!(moved.lexical_scopes, [Span::new(3, 210, 240)]);
        assert_eq!(moved.locals[0].span, Span::new(3, 212, 213));
        assert_eq!(moved.blocks[0].stmts[0].span(), Span::new(3, 213, 214));
        assert_eq!(moved.blocks[0].terminator.span(), Span::new(3, 245, 249));
        assert_eq!(function.span, old);

        function.locals[0].span = Span::new(3, 99, 100);
        assert!(function.relocated_source_spans(old, new).is_none());
    }

    #[test]
    fn failed_relocation_leaves_function_spans_unmodified() {
        let old = Span::new(3, 100, 150);
        let new = Span::new(3, 200, 250);
        let mut function = Function::new("f", Type::Unit, old);
        function.lexical_scopes.push(Span::new(3, 110, 140));
        function.add_local("x", Type::U32, false, Span::new(3, 112, 113));
        let block = function.add_block();
        function.block_mut(block).push(Statement::StorageLive {
            local: LocalId(0),
            span: Span::new(3, 113, 114),
        });
        function.block_mut(block).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span: Span::new(3, 90, 95),
        });
        let before = function.clone();
        assert!(!function.relocate_source_spans_in_place(old, new));
        assert_eq!(function.span, before.span);
        assert_eq!(function.lexical_scopes, before.lexical_scopes);
        assert_eq!(function.locals[0].span, before.locals[0].span);
        assert_eq!(
            function.blocks[0].stmts[0].span(),
            before.blocks[0].stmts[0].span()
        );
        assert_eq!(
            function.blocks[0].terminator.span(),
            before.blocks[0].terminator.span()
        );
    }
}
