//! Content-addressed in-process cache of finalized Cranelift JIT code bundles.
//!
//! Each entry is keyed by a 256-bit BLAKE3 digest covering the target host,
//! compilation options, normalized function MIR (including embedded trap spans),
//! referenced module layout/global definitions, and callee signatures. Because
//! finalized `PinnedCodeGen` pages are immutable and reference-counted, hits
//! reuse native code across `LiveSession` and `TieredSession` instances without
//! duplicating executable mappings or risking dangling pointers.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex};

use slime_mir::{
    BlockId, ElemTypeId, EnumId, FuncId, FuncSigId, GlobalId, Module, Operand, Rvalue, Statement,
    StructId, Terminator, Type, VtableId,
};

use crate::runtime::JitHostState;
use crate::trampoline::PinnedCodeGen;

const CACHE_SCHEMA: &str = "slime-jit-content-v1";
/// Default upper bound on cached finalized code bundles.
pub const DEFAULT_CODE_CACHE_CAPACITY: usize = 4_096;

/// Snapshot of content-cache activity.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CodeCacheStats {
    /// Lookups served without invoking Cranelift.
    pub hits: u64,
    /// Lookups requiring Cranelift compilation.
    pub misses: u64,
    /// Entries currently retained in the cache.
    pub entries: usize,
    /// Entries evicted due to capacity bounds.
    pub evictions: u64,
}

/// Immutable finalized code entry stored inside [`ContentCodeCache`].
#[derive(Clone)]
pub struct CachedCodeEntry {
    /// Reference-counted finalized Cranelift module owning `code_ptr`.
    pub pinned: Arc<PinnedCodeGen>,
    /// Finalized entry address for the compiled function matching [`crate::trampoline::JitFn`].
    pub code_ptr: usize,
    /// Exact `(Type, intern_id)` bindings embedded in the compiled machine code,
    /// sorted by ID and deduplicated. Cache hits must validate and populate these
    /// slots on the caller's `JitHostState` before invoking `code_ptr`.
    pub interned_types: Arc<[(Type, u32)]>,
}

struct CacheInner {
    max_entries: usize,
    map: HashMap<blake3::Hash, CachedCodeEntry>,
    order: VecDeque<blake3::Hash>,
    hits: u64,
    misses: u64,
    evictions: u64,
}

/// Thread-safe, bounded content-addressed cache of compiled Cranelift functions.
pub struct ContentCodeCache {
    inner: Mutex<CacheInner>,
}

impl std::fmt::Debug for ContentCodeCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ContentCodeCache")
            .field("stats", &self.stats())
            .finish()
    }
}

impl Default for ContentCodeCache {
    fn default() -> Self {
        Self::new(DEFAULT_CODE_CACHE_CAPACITY)
    }
}

impl ContentCodeCache {
    /// Creates an empty cache retaining at most `max_entries` bundles.
    pub fn new(max_entries: usize) -> Self {
        Self {
            inner: Mutex::new(CacheInner {
                max_entries,
                map: HashMap::new(),
                order: VecDeque::new(),
                hits: 0,
                misses: 0,
                evictions: 0,
            }),
        }
    }

    /// Looks up finalized code matching `key`, recording a hit or miss.
    pub fn get(&self, key: &blake3::Hash) -> Option<CachedCodeEntry> {
        self.get_if(key, |_| true)
    }

    /// Looks up finalized code matching `key` that also satisfies `accept`
    /// (for example, validating session-local `type_intern` ID compatibility).
    /// Increments `hits` only when `accept` returns `true`, otherwise `misses`.
    pub fn get_if<F: FnOnce(&CachedCodeEntry) -> bool>(
        &self,
        key: &blake3::Hash,
        accept: F,
    ) -> Option<CachedCodeEntry> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = inner.map.get(key) {
            if accept(entry) {
                let cloned = entry.clone();
                inner.hits += 1;
                return Some(cloned);
            }
        }
        inner.misses += 1;
        None
    }

    /// Inserts finalized code under `key`, evicting oldest entries past capacity.
    pub fn insert(&self, key: blake3::Hash, entry: CachedCodeEntry) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.max_entries == 0 {
            return;
        }
        if inner.map.insert(key, entry).is_some() {
            return;
        }
        inner.order.push_back(key);
        while inner.map.len() > inner.max_entries {
            if let Some(oldest) = inner.order.pop_front() {
                if inner.map.remove(&oldest).is_some() {
                    inner.evictions += 1;
                }
            } else {
                break;
            }
        }
    }

    /// Explicitly removes a single cached entry.
    pub fn invalidate(&self, key: &blake3::Hash) -> bool {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.map.remove(key).is_some() {
            inner.order.retain(|k| k != key);
            true
        } else {
            false
        }
    }

    /// Explicitly drops all cached entries.
    pub fn clear(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.map.clear();
        inner.order.clear();
    }

    /// Returns cumulative hit, miss, size, and eviction counts.
    pub fn stats(&self) -> CodeCacheStats {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        CodeCacheStats {
            hits: inner.hits,
            misses: inner.misses,
            entries: inner.map.len(),
            evictions: inner.evictions,
        }
    }
}

struct HashWriter<'a>(&'a mut blake3::Hasher);

impl Hasher for HashWriter<'_> {
    fn write(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }

    fn finish(&self) -> u64 {
        0
    }
}

/// Computes the sound content key for compiling `func_id` (optionally as an OSR entry).
pub fn function_content_hash(
    module: &Module,
    func_id: FuncId,
    opt_level: &str,
    verify_memory: bool,
    edit_words: usize,
    osr_entry: Option<(BlockId, &[bool])>,
) -> blake3::Hash {
    let mut hasher = blake3::Hasher::new();
    let func = &module.functions[func_id.index()];
    let mut w = HashWriter(&mut hasher);
    (
        CACHE_SCHEMA,
        env!("CARGO_PKG_VERSION"),
        std::env::consts::ARCH,
        std::env::consts::OS,
        opt_level,
        verify_memory,
        edit_words,
        osr_entry,
        &module.target,
        &module.adapted_slice_elements,
        module.world_type,
    )
        .hash(&mut w);

    // Exact function body including spans (trap locations are embedded in code).
    module.has_function_budgets().hash(&mut w);
    module.test_step_limits.is_empty().hash(&mut w);
    func.hash(&mut w);

    // Collect every module definition reachable from this function's types and body.
    let mut structs = BTreeSet::new();
    let mut enums = BTreeSet::new();
    let mut tables = BTreeSet::new();
    let mut elem_types = BTreeSet::new();
    let mut sigs = BTreeSet::new();
    let mut globals = BTreeSet::new();
    let mut callees = BTreeSet::new();
    let mut vtables = BTreeSet::new();
    let mut externs = BTreeSet::new();

    if let Some(eid) = func.extern_c {
        externs.insert(eid);
    }
    if let Some(slime_mir::MirIntrinsic::ExternCall { extern_id, .. }) = &func.intrinsic {
        externs.insert(*extern_id);
    }

    let mut pending_types: Vec<&Type> = func.locals.iter().map(|l| &l.ty).collect();
    pending_types.push(&func.ret_ty);

    let mut visit_op = |op: &Operand| {
        if let Operand::FuncRef(fid) = op {
            callees.insert(*fid);
        }
    };
    for bb in &func.blocks {
        for stmt in &bb.stmts {
            match stmt {
                Statement::Assign { rvalue, .. } => match rvalue {
                    Rvalue::Use(op)
                    | Rvalue::UnaryOp { operand: op, .. }
                    | Rvalue::Cast { operand: op, .. } => visit_op(op),
                    Rvalue::BinaryOp { lhs, rhs, .. } => {
                        visit_op(lhs);
                        visit_op(rhs);
                    }
                    Rvalue::Aggregate { operands, .. } => operands.iter().for_each(&mut visit_op),
                    Rvalue::ReadGlobal(gid) => {
                        globals.insert(*gid);
                    }
                    Rvalue::TableNew { table_id, .. } => {
                        tables.insert(*table_id);
                    }
                    Rvalue::Alloc { ty, count } => {
                        pending_types.push(ty);
                        visit_op(count);
                    }
                    Rvalue::ColumnsNew { elem_type, capacity } => {
                        elem_types.insert(*elem_type);
                        visit_op(capacity);
                    }
                    _ => {}
                },
                Statement::WriteGlobal { global, value, .. } => {
                    globals.insert(*global);
                    visit_op(value);
                }
                Statement::CapabilityCall { args, .. } => args.iter().for_each(&mut visit_op),
                Statement::Assert { cond, .. } => visit_op(cond),
                Statement::TableRetainMut { callback, .. }
                | Statement::TablePairMut { callback, .. }
                | Statement::TableForEachPairMut { callback, .. }
                | Statement::ColumnsRetainMut { callback, .. } => {
                    visit_op(&Operand::FuncRef(*callback));
                }
                _ => {}
            }
        }
        match &bb.terminator {
            Terminator::Call { callee, args, .. } => {
                visit_op(callee);
                args.iter().for_each(&mut visit_op);
            }
            Terminator::Branch { cond, .. } => visit_op(cond),
            Terminator::SwitchInt { discr, .. } => visit_op(discr),
            Terminator::Return { value, .. } => visit_op(value),
            Terminator::Goto(_) | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
        }
    }

    let mut seen_structs = BTreeSet::<StructId>::new();
    let mut seen_enums = BTreeSet::<EnumId>::new();
    let mut seen_elem_types = BTreeSet::<ElemTypeId>::new();
    let mut seen_sigs = BTreeSet::<FuncSigId>::new();

    while let Some(ty) = pending_types.pop() {
        match ty {
            Type::Struct(sid) => {
                if seen_structs.insert(*sid) {
                    structs.insert(*sid);
                    if let Some(def) = module.structs.get(sid.index()) {
                        for f in &def.fields {
                            pending_types.push(&f.ty);
                        }
                    }
                }
            }
            Type::Enum(eid) => {
                if seen_enums.insert(*eid) {
                    enums.insert(*eid);
                    if let Some(def) = module.enums.get(eid.index()) {
                        for v in &def.variants {
                            for p in &v.payload {
                                pending_types.push(p);
                            }
                        }
                    }
                }
            }
            Type::Table(etid)
            | Type::Columns(etid)
            | Type::ColumnsView {
                elem_type: etid, ..
            } => {
                if seen_elem_types.insert(*etid) {
                    elem_types.insert(*etid);
                    if let Some(def) = module.table_types.get(etid.index()) {
                        pending_types.push(&def.elem_ty);
                    }
                }
            }
            Type::Handle(tid) => {
                tables.insert(*tid);
            }
            Type::Func(sig_id) => {
                if seen_sigs.insert(*sig_id) {
                    sigs.insert(*sig_id);
                    if let Some(sig) = module.func_sigs.get(sig_id.index()) {
                        for p in &sig.params {
                            pending_types.push(p);
                        }
                        pending_types.push(&sig.ret);
                    }
                }
            }
            Type::Ref { inner, .. } | Type::Array(inner, _) | Type::Slice { elem: inner, .. } => {
                pending_types.push(inner);
            }
            Type::Tuple(items) => {
                for item in items {
                    pending_types.push(item);
                }
            }
            _ => {}
        }
    }

    // Include every referenced table's element type definition.
    for tid in &tables {
        if let Some(def) = module.tables.get(tid.index()) {
            def.hash(&mut w);
            if seen_elem_types.insert(def.elem_type) {
                elem_types.insert(def.elem_type);
            }
        }
    }

    // Include vtable metadata when indirect calls or fat pointers exist.
    for sid in &structs {
        if let Some(def) = module.structs.get(sid.index()) {
            def.hash(&mut w);
            for fi in 0..def.fields.len() {
                module.narrow_fields.get(&(*sid, fi)).hash(&mut w);
                module.narrow_field_shapes.get(&(*sid, fi)).hash(&mut w);
            }
        }
        module.shared_structs.get(sid).hash(&mut w);
        module.owned_structs.contains(sid).hash(&mut w);
        module.view_structs.contains(sid).hash(&mut w);
        module.linear_structs.contains(sid).hash(&mut w);
        if let Some(fp) = module.fat_ptr_structs.get(sid) {
            fp.hash(&mut w);
            for (vi, vt) in module.vtables.iter().enumerate() {
                vtables.insert(VtableId(vi as u32));
                let _ = vt;
            }
        }
    }
    for eid in &enums {
        if let Some(def) = module.enums.get(eid.index()) {
            def.hash(&mut w);
        }
        module.linear_enums.contains(eid).hash(&mut w);
    }
    for etid in &elem_types {
        if let Some(def) = module.table_types.get(etid.index()) {
            def.hash(&mut w);
        }
    }
    for sig_id in &sigs {
        if let Some(sig) = module.func_sigs.get(sig_id.index()) {
            sig.hash(&mut w);
        }
    }
    for gid in &globals {
        if let Some(def) = module.globals.get(gid.index()) {
            def.hash(&mut w);
        }
    }
    for fid in &callees {
        if let Some(callee) = module.functions.get(fid.index()) {
            (
                callee.id,
                &callee.name,
                callee.param_count,
                &callee.ret_ty,
                &callee.intrinsic,
                callee.extern_c,
            )
                .hash(&mut w);
            for l in callee.locals.iter().take(callee.param_count) {
                (&l.ty, l.mutable).hash(&mut w);
            }
        }
    }
    for vid in &vtables {
        if let Some(vt) = module.vtables.get(vid.index()) {
            vt.hash(&mut w);
        }
    }
    for eid in &externs {
        if let Some(ext) = module.extern_fns.get(eid.index()) {
            ext.hash(&mut w);
        }
    }
    // Include `module.functions.len()` because `dispatch_len` checks bounds.
    module.functions.len().hash(&mut w);
    hasher.finalize()
}

/// Returns every function ID directly referenced by `func` (calls, funcrefs, callbacks).
pub(crate) fn direct_callees(func: &slime_mir::Function) -> Vec<FuncId> {
    let mut out = Vec::new();
    let mut push_op = |op: &Operand| {
        if let Operand::FuncRef(fid) = op {
            out.push(*fid);
        }
    };
    for bb in &func.blocks {
        for stmt in &bb.stmts {
            match stmt {
                Statement::Assign { rvalue, .. } => match rvalue {
                    Rvalue::Use(op)
                    | Rvalue::UnaryOp { operand: op, .. }
                    | Rvalue::Cast { operand: op, .. } => push_op(op),
                    Rvalue::BinaryOp { lhs, rhs, .. } => {
                        push_op(lhs);
                        push_op(rhs);
                    }
                    Rvalue::Aggregate { operands, .. } => operands.iter().for_each(&mut push_op),
                    Rvalue::Alloc { count, .. } => push_op(count),
                    Rvalue::ColumnsNew { capacity, .. } => push_op(capacity),
                    _ => {}
                },
                Statement::WriteGlobal { value, .. } => push_op(value),
                Statement::CapabilityCall { args, .. } => args.iter().for_each(&mut push_op),
                Statement::Assert { cond, .. } => push_op(cond),
                Statement::TableRetainMut { callback, .. }
                | Statement::TablePairMut { callback, .. }
                | Statement::TableForEachPairMut { callback, .. }
                | Statement::ColumnsRetainMut { callback, .. } => push_op(&Operand::FuncRef(*callback)),
                _ => {}
            }
        }
        match &bb.terminator {
            Terminator::Call { callee, args, .. } => {
                push_op(callee);
                args.iter().for_each(&mut push_op);
            }
            Terminator::Branch { cond, .. } => push_op(cond),
            Terminator::SwitchInt { discr, .. } => push_op(discr),
            Terminator::Return { value, .. } => push_op(value),
            Terminator::Goto(_) | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
        }
    }
    out
}

/// Validates that every `(ty, id)` embedded in a cached function is compatible
/// with `host`'s intern table (no ID conflicts and no sparse gaps in `type_pool`),
/// populating missing suffix entries atomically on success.
pub(crate) fn apply_cached_types(host: &mut JitHostState, bindings: &[(Type, u32)]) -> bool {
    let mut next_id = host.type_pool.len() as u32;
    let mut to_push = Vec::new();
    for (ty, id) in bindings {
        let idx = *id as usize;
        if let Some(&existing) = host.type_intern.get(ty) {
            if existing != *id || host.type_pool.get(idx) != Some(ty) {
                return false;
            }
            continue;
        }
        if idx < host.type_pool.len() || *id != next_id {
            return false;
        }
        next_id += 1;
        to_push.push((ty.clone(), *id));
    }
    for (ty, id) in to_push {
        host.type_pool.push(ty.clone());
        host.type_intern.insert(ty, id);
    }
    true
}

/// Deduplicates and sorts `(Type, id)` bindings captured while compiling one function.
pub(crate) fn normalize_interned_types(mut raw: Vec<(Type, u32)>) -> Arc<[(Type, u32)]> {
    raw.sort_by_key(|(_, id)| *id);
    raw.dedup_by_key(|(_, id)| *id);
    Arc::from(raw)
}

/// Suppress unused-import warning when `GlobalId` is only referenced in type paths.
const _: fn(GlobalId) -> usize = GlobalId::index;
