//! Safe Rust host state and `extern "C"` runtime hooks for Cranelift JIT code.
//!
//! Zero `unsafe` code lives in this module; all raw pointer access is delegated
//! to the audited scoped helpers in [`crate::trampoline`].

use crate::iter::buffer::{
    fetch_columns_with_tables, fetch_table_with_cols, insert_buffer_tree, rt_buffer_view, rt_secret_mark_buf,
};
#[path = "collection_trace.rs"]
pub(crate) mod collection_trace;
pub(crate) use collection_trace::{CollectionTrace, ReleaseLog};
use crate::iter::buffer::Buffer;
use crate::iter::columns::HostColumns;
use crate::conc::JitSyncState;
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use slime_mir::{pack_pair_u32, BlockId, FuncId, Module, Span, TrapCode, TrapOperandKind, Type};
use slime_vm::{TableInstance, Value};

use crate::layout::{
    collection_slots, decode_row, encode_row, marshal_value_with_cols, type_contains_table, type_size_abi,
    unmarshal_value_with_cols, CollectionHandle,
};
use crate::shadow::{
    AccessMode, RegionKind, RetireReason, ShadowVerifier, SlotAction, JIT_VERIFY_TRAP_CODE,
};
use crate::trampoline::{
    with_bytes, with_bytes_mut, with_host_mut, AlignedBuf, JitContext, ScopedCapsSlot,
};

/// Active `TableGetMut` row buffer waiting to be synchronized back to its SoA table.
pub(crate) struct PendingRowBorrow {
    pub(crate) tbl_handle: u64,
    pub(crate) slot: u32,
    pub(crate) elem_ty: Type,
    pub(crate) buf: AlignedBuf,
    pub(crate) shadow_id: u64,
    pub(crate) shadow_epoch: u64,
}

/// Persistent table entry owned by [`JitHostState`].
pub(crate) struct HostTable {
    pub(crate) instance: TableInstance,
    /// Only columns -> table allocates slot metadata independently of row storage.
    pub(crate) separate_slots: bool,
    pub(crate) elem_ty: Type,
    pub(crate) charged_bytes: u64,
}

impl RowHandles for HostTable {
    fn row_type(&self) -> &Type { &self.elem_ty }
    fn row_count(&self) -> u32 { self.instance.len() }
    fn row(&self, dense: u32) -> Result<Value, TrapCode> { self.instance.get_at(dense) }
    fn store_row(&mut self, dense: u32, val: Value) -> Result<(), TrapCode> {
        self.instance.set_at(dense, val)
    }
}

impl RowHandles for HostColumns {
    fn row_type(&self) -> &Type { &self.elem_ty }
    fn row_count(&self) -> u32 { self.instance.len }
    fn row(&self, dense: u32) -> Result<Value, TrapCode> { self.instance.get_at(dense) }
    fn store_row(&mut self, dense: u32, val: Value) -> Result<(), TrapCode> {
        self.instance.set_at(dense, val)
    }
}

/// Layout conversions move an unchanged set of dense rows. Both layouts
/// use the same rules for finding and transferring their owning handles.
pub(crate) trait RowHandles {
    fn row_type(&self) -> &Type;
    fn row_count(&self) -> u32;
    fn row(&self, dense: u32) -> Result<Value, TrapCode>;
    fn store_row(&mut self, dense: u32, val: Value) -> Result<(), TrapCode>;

    /// Enumerate live nested owners in dense row order, respecting enum
    /// discriminants. Reuse the same slot descriptors as contiguous buffers.
    fn owned_handles(
        &self,
        module: &Module,
        rows: impl IntoIterator<Item = u32>,
        out: &mut Vec<CollectionHandle>,
    ) -> Result<(), TrapCode> {
        if self.row_count() == 0 || !type_contains_table(module, self.row_type()) {
            return Ok(());
        }
        let mut slots = Vec::new();
        collection_slots(module, self.row_type(), 0, &mut slots);
        let mut data = vec![0; type_size_abi(module, self.row_type()).map_err(|_| TrapCode::Panic)? as usize];
        for dense in rows {
            encode_row(module, self.row_type(), &self.row(dense)?, &mut data)?;
            for slot in &slots {
                slot.collect(&data, out)?;
            }
        }
        Ok(())
    }

    fn remap_handles(
        &mut self,
        module: &Module,
        remap: &HashMap<CollectionHandle, u64>,
    ) -> Result<(), TrapCode> {
        if self.row_count() == 0 || !type_contains_table(module, self.row_type()) {
            return Ok(());
        }
        let mut slots = Vec::new();
        collection_slots(module, self.row_type(), 0, &mut slots);
        let mut data = vec![0; type_size_abi(module, self.row_type()).map_err(|_| TrapCode::Panic)? as usize];
        for dense in 0..self.row_count() {
            encode_row(module, self.row_type(), &self.row(dense)?, &mut data)?;
            for slot in &slots {
                slot.rewrite(&mut data, remap)?;
            }
            self.store_row(dense, decode_row(module, self.row_type(), &data)?)?;
        }
        Ok(())
    }
}

/// Host-side execution state shared across calls in a [`crate::LiveSession`].
///
/// Globals, allocation counters, and live table/heap metadata persist cleanly
/// across single-function hot-swaps.
pub struct JitHostState {
    /// Active verified module metadata (updated atomically on swap).
    pub module: Arc<Module>,
    /// Persistent encoded global variable values indexed by `GlobalId`.
    pub globals: Vec<Vec<u8>>,
    /// Interned MIR types referenced by runtime hooks (`rt_alloc`, `rt_capability_call`).
    pub type_pool: Vec<Type>,
    /// Type-interning lookup table.
    pub(crate) type_intern: HashMap<Type, u32>,
    /// Live SoA table instances keyed by non-zero handle IDs.
    pub(crate) tables: HashMap<u64, HostTable>,
    pub(crate) buffers: HashMap<u64, Buffer>,
    pub(crate) parent_inputs: Option<Arc<crate::conc::ScopedInputs>>,
    pub(crate) once_views: HashMap<u64, Arc<crate::conc::OnceReadLayer>>,
    pub(crate) next_table_handle: u64,
    /// Live handle-free `columns<T>` instances keyed by non-zero handle IDs.
    pub(crate) columns: HashMap<u64, HostColumns>,
    pub(crate) next_columns_handle: u64,
    pub(crate) collection_trace: Option<Box<CollectionTrace>>,
    /// Live explicit heap allocations (`Rvalue::Alloc`), 8-byte aligned.
    pub(crate) heap_cells: HashMap<u64, (AlignedBuf, u64, u64)>,
    pub(crate) heap_by_ptr: HashMap<usize, u64>,
    pub(crate) heap_charged: HashMap<u64, u64>,
    pub(crate) next_heap_id: u64,
    /// Active materialized row borrows produced by `Rvalue::TableGetMut`.
    pub(crate) pending_row_borrows: Vec<PendingRowBorrow>,
    /// Single-owner heap cells backing `Box<dyn Trait>` and stored closures `(buf, shadow_id)`.
    pub(crate) fat_cells: HashMap<u64, (AlignedBuf, u64)>,
    pub(crate) next_fat_id: u64,
    /// Temporary contiguous buffers lent to a single `MirIntrinsic::ExternCall` for narrow slices.
    pub(crate) extern_scratch: HashMap<u64, AlignedBuf>,
    pub(crate) next_extern_scratch_id: u64,
    /// Set whenever an `extern "c"` call carrying `MutPtr<T>` executes.
    pub boundary_tainted: bool,
    /// Shared T12b concurrency primitives across scoped worker threads.
    /// A worker inherits only its spawning call chain, never sibling limits.
    pub(crate) step_scopes: Vec<Arc<std::sync::atomic::AtomicU64>>,
    pub(crate) sync: Arc<JitSyncState>,
    /// First failed sibling of this particular synchronous task scope.
    pub(crate) scope_failure: Option<Arc<std::sync::atomic::AtomicI32>>,
    /// Enclosing task scope ID for source-level `TaskScope.*()` inspection (`0` outside a scope).
    pub(crate) current_scope_id: u64,
    /// Synchronous callbacks need identities distinct from sibling fibers.
    pub(crate) callback_task_id: std::sync::OnceLock<slime_tasks::TaskId>,
    /// Explicit fiber handle for this task (avoids TLS reads across migrating fibers).
    pub(crate) fiber: Option<crate::trampoline::fiber::FiberHandle>,
    /// Finalized heap-frame coroutine table for the active epoch (`S04`).
    pub(crate) coro_table: Option<Arc<crate::conc::coro::CoroTable>>,
    /// Active heap-frame coroutine execution context during a single poll (`S04`).
    pub(crate) coro_exec: Option<crate::conc::coro::CoroExecState>,
    /// Scoped active capability provider installed during host calls.
    pub caps_slot: ScopedCapsSlot,
    /// Optional shadow memory and active-epoch verifier (`--jit-verify`).
    pub(crate) shadow: ShadowVerifier,
    /// Total heap/table allocation events observed (parity with `slime_vm::Vm`).
    pub alloc_count: u64,
    /// Cumulative bytes requested for Slime payloads by this execution context.
    pub alloc_bytes: u64,
    /// Nonempty owned buffer copies performed in this execution context.
    pub buffer_copies: u64,
    /// Total table/heap free events observed.
    pub free_count: u64,
    /// Total RAII drop events observed.
    pub drop_count: u64,
    /// Captured stdout emitted by `print`/`println`.
    pub stdout: String,
    /// Reusable call-chain stack written by compiled Cranelift prologues/calls.
    pub(crate) frame_stack: Vec<crate::trampoline::TrapFrameSlot>,
    /// Operand metadata recorded by a runtime helper just before returning a trap code.
    pub(crate) pending_trap_ops: Option<(TrapOperandKind, u64, u64, Option<String>)>,
    /// Structured metadata for the most recent trap raised on this session.
    pub(crate) last_trap: Option<crate::session::JitTrapDetail>,
    /// Locks currently acquired via `LockAcquire` / `LockWith` on this host,
    /// unwound in LIFO poisoned order if execution traps.
    pub(crate) held_locks: Vec<(u64, slime_tasks::TaskId)>,
    /// Dynamic `OnceLock` handles currently in `Initializing` state on this host.
    pub(crate) initializing_once_locks: Vec<u64>,
    /// Instance-owned nested scope memory budget and N-th-allocation fault hook (`C03`).
    pub(crate) memory_budget: crate::limits::MemoryBudget,
}

impl JitHostState {
    /// Count the entire successful request, independently of any live-memory budget.
    pub(crate) fn record_alloc(&mut self, bytes: u64) {
        self.alloc_count += 1;
        self.alloc_bytes = self.alloc_bytes.saturating_add(bytes);
    }

    /// Initializes host state and encoded global slots from `module` with shadow verification off.
    pub fn new(module: Arc<Module>) -> Result<Self, String> {
        Self::new_with_verify(module, false)
    }

    /// Initializes host state with explicit shadow memory verification control.
    pub fn new_with_verify(module: Arc<Module>, verify_memory: bool) -> Result<Self, String> {
        let mut globals = Vec::with_capacity(module.globals.len());
        for g in &module.globals {
            let sz = type_size_abi(&module, &g.ty)? as usize;
            let mut buf = vec![0u8; sz];
            crate::layout::write_const_bytes(&g.init, &mut buf)?;
            globals.push(buf);
        }
        Ok(Self {
            module,
            globals,
            type_pool: Vec::new(),
            type_intern: HashMap::new(),
            tables: HashMap::new(),
            buffers: HashMap::new(),
            parent_inputs: None,
            once_views: HashMap::new(),
            next_table_handle: 1,
            columns: HashMap::new(),
            next_columns_handle: 1,
            collection_trace: None,
            heap_cells: HashMap::new(),
            heap_by_ptr: HashMap::new(),
            heap_charged: HashMap::new(),
            next_heap_id: 1,
            pending_row_borrows: Vec::new(),
            fat_cells: HashMap::new(),
            next_fat_id: 1,
            extern_scratch: HashMap::new(),
            next_extern_scratch_id: 1,
            boundary_tainted: false,
            step_scopes: Vec::new(),
            sync: Arc::new(JitSyncState::new()),
            scope_failure: None,
            current_scope_id: 0,
            callback_task_id: std::sync::OnceLock::new(),
            fiber: None,
            coro_table: None,
            coro_exec: None,
            caps_slot: ScopedCapsSlot::default(),
            shadow: ShadowVerifier::new(verify_memory),
            alloc_count: 0,
            alloc_bytes: 0,
            buffer_copies: 0,
            free_count: 0,
            drop_count: 0,
            stdout: String::new(),
            frame_stack: Vec::new(),
            pending_trap_ops: None,
            last_trap: None,
            held_locks: Vec::new(),
            initializing_once_locks: Vec::new(),
            memory_budget: crate::limits::MemoryBudget::unlimited(),
        })
    }

    pub(crate) fn record_rt_trap_ops(
        &mut self,
        kind: TrapOperandKind,
        val0: u64,
        val1: u64,
        detail: Option<String>,
    ) {
        if self.pending_trap_ops.is_none() {
            self.pending_trap_ops = Some((kind, val0, val1, detail));
        }
    }

    #[inline]
    pub(crate) fn shadow_enabled(&self) -> bool {
        self.shadow.enabled()
    }

    pub(crate) fn alloc_buf_zeroed(&mut self, byte_len: usize) -> AlignedBuf {
        AlignedBuf::new_zeroed_for(byte_len, self.shadow.next_guard_id())
    }

    pub(crate) fn shadow_check_read(&mut self, ptr: *const u8, len: usize) -> Result<(), u32> {
        if !self.shadow.enabled() || len == 0 {
            return Ok(());
        }
        let st = self
            .shadow
            .check_access(&self.module, ptr as usize, len, 1, AccessMode::ReadInit, 0, None);
        if st == 0 { Ok(()) } else { Err(st) }
    }

    pub(crate) fn shadow_check_write(&mut self, ptr: *mut u8, len: usize) -> Result<(), u32> {
        if !self.shadow.enabled() || len == 0 {
            return Ok(());
        }
        let st = self
            .shadow
            .check_access(&self.module, ptr as usize, len, 1, AccessMode::Write, 0, None);
        if st == 0 { Ok(()) } else { Err(st) }
    }

    pub(crate) fn check_buf_canary(&mut self, buf: &AlignedBuf, epoch: u64) -> u32 {
        if !self.shadow.enabled() {
            return 0;
        }
        if let Err(off) = buf.verify_canary() {
            return self.shadow.record_canary_error(
                &self.module,
                buf.as_bytes().as_ptr() as usize,
                buf.byte_len(),
                epoch,
                off,
            );
        }
        0
    }

    pub(crate) fn verify_all_canaries(&mut self) -> u32 {
        if !self.shadow.enabled() {
            return 0;
        }
        for (buf, _, epoch) in self.heap_cells.values() {
            if let Err(off) = buf.verify_canary() {
                return self.shadow.record_canary_error(
                    &self.module,
                    buf.as_bytes().as_ptr() as usize,
                    buf.byte_len(),
                    *epoch,
                    off,
                );
            }
        }
        for buffer in self.buffers.values() {
            let st = buffer.verify_canary(&mut self.shadow, &self.module);
            if st != 0 {
                return st;
            }
        }
        for cols in self.columns.values() {
            let st = cols.verify_canaries(&mut self.shadow, &self.module);
            if st != 0 {
                return st;
            }
        }
        for borrow in &self.pending_row_borrows {
            if let Err(off) = borrow.buf.verify_canary() {
                return self.shadow.record_canary_error(
                    &self.module,
                    borrow.buf.as_bytes().as_ptr() as usize,
                    borrow.buf.byte_len(),
                    borrow.shadow_epoch,
                    off,
                );
            }
        }
        0
    }

    pub(crate) fn register_epoch_literals(
        &mut self,
        modules: &[Arc<crate::trampoline::PinnedCodeGen>],
    ) {
        if !self.shadow.enabled() {
            return;
        }
        self.shadow.scratch_ids.clear();
        for bundle in modules {
            for (base, bytes) in &bundle.literals {
                let byte_len = bytes.len() * 4;
                if byte_len == 0 {
                    continue;
                }
                let (sid, _) = self.shadow.register_heap(
                    None,
                    *base,
                    byte_len,
                    RegionKind::StaticLiteral,
                    false,
                    true,
                );
                self.shadow.scratch_ids.push(sid);
            }
        }
    }

    pub(crate) fn retire_epoch_literals(&mut self) {
        if !self.shadow.enabled() || self.shadow.scratch_ids.is_empty() {
            return;
        }
        let ids = std::mem::take(&mut self.shadow.scratch_ids);
        self.shadow.retire_heap_many(&ids, RetireReason::ScopeExit);
        self.shadow.scratch_ids = ids;
        self.shadow.scratch_ids.clear();
    }

    /// Interns `ty` in the persistent host type pool and returns its ID.
    pub fn intern_type(&mut self, ty: &Type) -> u32 {
        if let Some(&id) = self.type_intern.get(ty) {
            return id;
        }
        let id = self.type_pool.len() as u32;
        self.type_pool.push(ty.clone());
        self.type_intern.insert(ty.clone(), id);
        id
    }

    /// Registers an external `TableInstance`, resolving its exact element type from
    /// `self.module` using `tbl.table_id`.
    pub fn register_table(&mut self, tbl: &TableInstance) -> Result<u64, TrapCode> {
        let (_, _, elem_ty) = table_elem_ty_for_id(&self.module, tbl.table_id)?;
        let id = self.next_table_handle;
        self.commit_nested_handles(id + 1, vec![(id, tbl.clone(), elem_ty)], self.next_columns_handle, Vec::new())?;
        Ok(id)
    }

    /// Commits newly marshalled nested table/buffer/columns handles atomically.
    ///
    /// Builds all `Buffer` entries before mutating handle counters or maps so
    /// an error leaves zero dangling handles behind.
    pub(super) fn commit_nested_handles(
        &mut self,
        next_table_handle: u64,
        new_tables: Vec<(u64, TableInstance, Type)>,
        next_columns_handle: u64,
        new_cols: Vec<(u64, slime_vm::ColumnsInstance, Type)>,
    ) -> Result<(), TrapCode> {
        let mut next_tbl = next_table_handle;
        let mut next_col = next_columns_handle;
        let mut built_buffers = HashMap::new();
        let mut built_tables = HashMap::new();
        let mut built_cols = HashMap::new();
        insert_buffer_tree(
            &self.module, new_tables, new_cols, &mut next_tbl, &mut next_col,
            &mut built_buffers, &mut built_tables, &mut built_cols, &mut self.shadow,
        )?;
        self.next_table_handle = next_tbl;
        self.buffers.extend(built_buffers);
        self.tables.extend(built_tables);
        self.next_columns_handle = next_col;
        self.columns.extend(built_cols);
        Ok(())
    }

    /// Releases temporary host-registered tables created solely for one invocation.
    pub fn release_tables(&mut self, ids: &[u64]) {
        self.release_collections(ids.iter().copied().map(CollectionHandle::Table), false);
    }

    /// Mirror insert_buffer_tree without cloning values out of the ABI storage.
    /// Remove each owner before following its children. Zeroed move sentinels and
    /// already retired handles cannot trigger a second free. Only program drops
    /// contribute to the observable counters, unlike temporary call arguments.
    pub(crate) fn release_collections(&mut self, roots: impl IntoIterator<Item = CollectionHandle>, count: bool) -> u32 {
        // Keep one deferred buffer per nesting level. The pending stack
        // contains only handles, even for very wide rows. Leaf releases
        // allocate neither stack.
        enum Parent {
            Buffer(Buffer),
            Rows(u32),
        }
        let mut parents: Vec<(usize, CollectionHandle, Parent)> = Vec::new();
        let mut pending = Vec::new();
        let mut roots = roots.into_iter();
        let mut first_error = ok();
        loop {
            let capacity;
            let released = if parents.last().is_some_and(|p| p.0 == pending.len()) {
                let (_, handle, parent) = parents.pop().expect("parent ready");
                capacity = match parent {
                    Parent::Buffer(buf) => {
                        self.memory_budget.release(buf.charged_bytes);
                        self.shadow.retire_heap(buf.shadow_id, RetireReason::Freed);
                        buf.capacity
                    }
                    Parent::Rows(cap) => cap,
                };
                if let CollectionHandle::Table(id) = handle {
                    self.drop_pending_for(id, None);
                }
                handle
            } else if let Some(handle) = pending.pop().or_else(|| roots.next()) {
                match handle {
                    CollectionHandle::Table(id) => {
                        if let Some(buf) = self.buffers.remove(&id) {
                            let start = pending.len();
                            let mut status = buf.verify_canary(&mut self.shadow, &self.module);
                            if status == 0 {
                                if let Err(code) = buf.owned_handles(&self.module, 0..buf.len, &mut pending) {
                                    status = err_code(code);
                                }
                            }
                            if first_error == 0 {
                                first_error = status;
                            }
                            if pending.len() > start {
                                pending[start..].reverse();
                                parents.push((start, handle, Parent::Buffer(buf)));
                                continue;
                            }
                            capacity = buf.capacity;
                            self.memory_budget.release(buf.charged_bytes);
                            self.shadow.retire_heap(buf.shadow_id, RetireReason::Freed);
                        } else if let Some(tbl) = self.tables.remove(&id) {
                            capacity = tbl.instance.capacity;
                            if count && tbl.separate_slots { self.free_count += 1; }
                            self.memory_budget.release(tbl.charged_bytes);
                            let start = pending.len();
                            if let Err(code) = tbl.owned_handles(&self.module, 0..tbl.instance.len(), &mut pending) {
                                if first_error == 0 { first_error = err_code(code); }
                            }
                            if pending.len() > start {
                                pending[start..].reverse();
                                parents.push((start, handle, Parent::Rows(capacity)));
                                continue;
                            }
                        } else {
                            continue;
                        }
                        self.drop_pending_for(id, None);
                    }
                    CollectionHandle::Columns(id) => {
                        let Some(mut cols) = self.columns.remove(&id) else { continue };
                        capacity = cols.instance.capacity;
                        self.memory_budget.release(cols.charged_bytes);
                        let start = pending.len();
                        let handles = cols.flush_dirty(&self.module).and_then(|()| {
                            cols.owned_handles(&self.module, 0..cols.instance.len, &mut pending)
                        });
                        let status = cols.invalidate_bufs(&mut self.shadow, &self.module, RetireReason::Freed);
                        if first_error == 0 {
                            first_error = handles.map_or_else(err_code, |()| status);
                        }
                        if pending.len() > start {
                            pending[start..].reverse();
                            parents.push((start, handle, Parent::Rows(capacity)));
                            continue;
                        }
                    }
                }
                handle
            } else {
                break;
            };
            if count {
                if let Some(trace) = &mut self.collection_trace {
                    trace.release(released);
                }
                self.drop_count += 1;
                self.free_count += u64::from(capacity != 0);
            }
        }
        first_error
    }

    /// Clones a `TableInstance` out by opaque handle (for marshalling return values).
    pub fn fetch_table(&self, id: u64) -> Option<TableInstance> {
        fetch_table_with_cols(&self.module, id, &self.buffers, &self.tables, &self.columns)
    }

    /// Registers an external `ColumnsInstance` under a fresh opaque handle.
    pub fn register_columns(
        &mut self,
        elem_ty: &Type,
        cols: &slime_vm::ColumnsInstance,
    ) -> Result<u64, TrapCode> {
        let id = self.next_columns_handle;
        self.commit_nested_handles(
            self.next_table_handle, Vec::new(), id + 1, vec![(id, cols.clone(), elem_ty.clone())],
        )?;
        Ok(id)
    }

    /// Releases temporary host-registered columns created solely for one invocation.
    pub fn release_columns(&mut self, ids: &[u64]) {
        self.release_collections(ids.iter().copied().map(CollectionHandle::Columns), false);
    }

    /// Clones a `ColumnsInstance` out by opaque handle (for marshalling return values).
    pub fn fetch_columns(&self, id: u64) -> Option<slime_vm::ColumnsInstance> {
        fetch_columns_with_tables(&self.module, id, &self.buffers, &self.tables, &self.columns)
    }

    /// Marshals `val` into `dst`, registering any nested tables/columns only if encoding succeeds.
    pub(crate) fn marshal_value_registered(
        &mut self,
        module: &Module,
        ty: &Type,
        val: &Value,
        dst: &mut [u8],
        arg_table_ids: &mut Vec<u64>,
    ) -> Result<(), TrapCode> {
        let mut new_tables = Vec::new();
        let mut new_cols = Vec::new();
        let mut next_tbl = self.next_table_handle;
        let mut next_col = self.next_columns_handle;
        marshal_value_with_cols(
            module,
            ty,
            val,
            dst,
            &mut |tbl| {
                let (_, _, elem_ty) = table_elem_ty_for_id(module, tbl.table_id)?;
                let id = next_tbl;
                next_tbl += 1;
                new_tables.push((id, tbl.clone(), elem_ty));
                Ok(id)
            },
            &mut |elem_ty, cols| {
                let id = next_col;
                next_col += 1;
                new_cols.push((id, cols.clone(), elem_ty.clone()));
                Ok(id)
            },
        )?;
        let ids = new_tables.iter().map(|entry| entry.0).collect::<Vec<_>>();
        self.commit_nested_handles(next_tbl, new_tables, next_col, new_cols)?;
        arg_table_ids.extend(ids);
        Ok(())
    }

    /// Flushes all pending `TableGetMut` materialized row buffers back to their tables.
    pub fn flush_table_borrows(&mut self, only_table: Option<u64>) -> Result<(), TrapCode> {
        for i in 0..self.pending_row_borrows.len() {
            if let Some(target) = only_table {
                if self.pending_row_borrows[i].tbl_handle != target {
                    continue;
                }
            }
            let tbl_handle = self.pending_row_borrows[i].tbl_handle;
            let slot = self.pending_row_borrows[i].slot;
            let dense = {
                let Some(tbl) = self.tables.get(&tbl_handle) else {
                    continue;
                };
                let Some(entry) = tbl.instance.slots.get(slot as usize) else {
                    continue;
                };
                if !entry.alive {
                    continue;
                }
                entry.dense_idx as usize
            };
            let elem_ty = self.pending_row_borrows[i].elem_ty.clone();
            let val = {
                let bytes = self.pending_row_borrows[i].buf.as_bytes();
                decode_row(&self.module, &elem_ty, bytes)?
            };
            if let Some(tbl) = self.tables.get_mut(&tbl_handle) {
                tbl.instance.write_row(dense, val)?;
            }
        }
        Ok(())
    }

    /// Releases per-invocation temporary `TableGetMut` buffers after flushing them.
    pub fn end_invocation(&mut self) -> Result<(), TrapCode> {
        let res = self.flush_table_borrows(None);
        let pending = std::mem::take(&mut self.pending_row_borrows);
        for borrow in pending {
            let _ = self.check_buf_canary(&borrow.buf, borrow.shadow_epoch);
            self.shadow.retire_heap(borrow.shadow_id, RetireReason::ScopeExit);
        }
        let keys: Vec<u64> = self.columns.keys().copied().collect();
        for k in keys {
            if let Some(mut c) = self.columns.remove(&k) {
                let f = c.flush_dirty(&self.module);
                self.columns.insert(k, c);
                f?;
            }
        }
        res
    }

    /// Removes pending row borrows belonging to a dropped table or removed slot.
    pub(crate) fn drop_pending_for(&mut self, tbl_handle: u64, slot: Option<u32>) {
        let mut i = 0;
        while i < self.pending_row_borrows.len() {
            let remove = self.pending_row_borrows[i].tbl_handle == tbl_handle
                && slot.is_none_or(|s| self.pending_row_borrows[i].slot == s);
            if remove {
                let borrow = self.pending_row_borrows.swap_remove(i);
                let _ = self.check_buf_canary(&borrow.buf, borrow.shadow_epoch);
                self.shadow.retire_heap(borrow.shadow_id, RetireReason::Freed);
            } else {
                i += 1;
            }
        }
    }

    /// Reads a global variable decoded as a `Value`.
    pub fn read_global_value(&self, idx: usize) -> Option<Value> {
        let g = self.module.globals.get(idx)?;
        let bytes = self.globals.get(idx)?;
        unmarshal_value_with_cols(
            &self.module,
            &g.ty,
            bytes,
            &|id| self.fetch_table(id),
            &|id| self.fetch_columns(id),
        )
        .ok()
    }

    /// Encodes and stores a global variable from a `Value`.
    pub fn write_global_value(&mut self, idx: usize, val: &Value) -> Result<(), String> {
        let g = self
            .module
            .globals
            .get(idx)
            .ok_or_else(|| format!("invalid global index {}", idx))?
            .clone();
        let sz = type_size_abi(&self.module, &g.ty)? as usize;
        let mut buf = vec![0u8; sz];
        let mut new_tables = Vec::new();
        let mut new_cols = Vec::new();
        let mut next_col_id = self.next_columns_handle;
        marshal_value_with_cols(
            &self.module,
            &g.ty,
            val,
            &mut buf,
            &mut |tbl| {
                let (_, _, elem_ty) = table_elem_ty_for_id(&self.module, tbl.table_id)?;
                let id = self.next_table_handle;
                self.next_table_handle += 1;
                new_tables.push((id, tbl.clone(), elem_ty));
                Ok(id)
            },
            &mut |elem_ty, cols| {
                let id = next_col_id;
                next_col_id += 1;
                new_cols.push((id, cols.clone(), elem_ty.clone()));
                Ok(id)
            },
        )
        .map_err(|code| format!("failed to marshal global `{}`: {:?}", g.name, code))?;
        self.commit_nested_handles(self.next_table_handle, new_tables, next_col_id, new_cols)
            .map_err(|code| format!("failed to register global collections: {code:?}"))?;
        if let Some(slot) = self.globals.get_mut(idx) {
            *slot = buf;
            Ok(())
        } else {
            Err(format!("invalid global index {}", idx))
        }
    }

    /// Registers all runtime symbols consumed by compiled Cranelift modules.
    pub fn symbol_table() -> &'static [(&'static str, *const u8)] {
        &[
            ("slime_rt_read_global", rt_read_global as *const u8),
            ("slime_rt_write_global", rt_write_global as *const u8),
            ("slime_rt_f32_min", crate::numeric::rt::rt_f32_min as *const u8),
            ("slime_rt_f32_max", crate::numeric::rt::rt_f32_max as *const u8),
            ("slime_rt_f32_pow", crate::numeric::rt::rt_f32_pow as *const u8),
            ("slime_rt_f32_fmod", crate::numeric::rt::rt_f32_fmod as *const u8),
            ("slime_rt_f32_round", crate::numeric::rt::rt_f32_round as *const u8),
            ("slime_rt_f32_sin", crate::numeric::rt::rt_f32_sin as *const u8),
            ("slime_rt_f32_cos", crate::numeric::rt::rt_f32_cos as *const u8),
            ("slime_rt_f32_asin", crate::numeric::rt::rt_f32_asin as *const u8),
            ("slime_rt_f32_acos", crate::numeric::rt::rt_f32_acos as *const u8),
            ("slime_rt_f32_exp", crate::numeric::rt::rt_f32_exp as *const u8),
            ("slime_rt_f32_log", crate::numeric::rt::rt_f32_log as *const u8),
            ("slime_rt_f32_log2", crate::numeric::rt::rt_f32_log2 as *const u8),
            ("slime_rt_f32_tan", crate::numeric::rt::rt_f32_tan as *const u8),
            ("slime_rt_f32_atan2", crate::numeric::rt::rt_f32_atan2 as *const u8),
            ("slime_rt_f64_min", crate::numeric::rt::rt_f64_min as *const u8),
            ("slime_rt_f64_max", crate::numeric::rt::rt_f64_max as *const u8),
            ("slime_rt_f64_pow", crate::numeric::rt::rt_f64_pow as *const u8),
            ("slime_rt_f64_fmod", crate::numeric::rt::rt_f64_fmod as *const u8),
            ("slime_rt_f64_round", crate::numeric::rt::rt_f64_round as *const u8),
            ("slime_rt_f64_sin", crate::numeric::rt::rt_f64_sin as *const u8),
            ("slime_rt_f64_cos", crate::numeric::rt::rt_f64_cos as *const u8),
            ("slime_rt_f64_asin", crate::numeric::rt::rt_f64_asin as *const u8),
            ("slime_rt_f64_acos", crate::numeric::rt::rt_f64_acos as *const u8),
            ("slime_rt_f64_exp", crate::numeric::rt::rt_f64_exp as *const u8),
            ("slime_rt_f64_log", crate::numeric::rt::rt_f64_log as *const u8),
            ("slime_rt_f64_log2", crate::numeric::rt::rt_f64_log2 as *const u8),
            ("slime_rt_f64_tan", crate::numeric::rt::rt_f64_tan as *const u8),
            ("slime_rt_f64_atan2", crate::numeric::rt::rt_f64_atan2 as *const u8),
            ("slime_rt_alloc", crate::patterns::rt::rt_alloc as *const u8),
            ("slime_rt_drop_table", crate::patterns::rt::rt_drop_table as *const u8),
            ("slime_rt_secret_mark_buf", rt_secret_mark_buf as *const u8),
            ("slime_rt_drop_heap_ptr", crate::patterns::rt::rt_drop_heap_ptr as *const u8),
            ("slime_rt_table_new", crate::iter::table::rt_table_new as *const u8),
            ("slime_rt_buffer_view", rt_buffer_view as *const u8),
            ("slime_rt_table_len", crate::iter::table::rt_table_len as *const u8),
            ("slime_rt_buffer_capacity", crate::iter::table::rt_buffer_capacity as *const u8),
            ("slime_rt_table_metric", crate::iter::table::rt_table_metric as *const u8),
            ("slime_rt_table_reserve", crate::iter::table::rt_table_reserve as *const u8),
            ("slime_rt_table_contains", crate::iter::table::rt_table_contains as *const u8),
            ("slime_rt_table_insert", crate::iter::table::rt_table_insert as *const u8),
            ("slime_rt_table_try_insert", crate::iter::table::rt_table_try_insert as *const u8),
            ("slime_rt_table_get", crate::iter::table::rt_table_get as *const u8),
            ("slime_rt_table_get_mut", crate::iter::table::rt_table_get_mut as *const u8),
            ("slime_rt_table_get_at", crate::iter::table::rt_table_get_at as *const u8),
            ("slime_rt_table_handle_at", crate::iter::table::rt_table_handle_at as *const u8),
            ("slime_rt_table_set", crate::iter::table::rt_table_set as *const u8),
            ("slime_rt_table_set_at", crate::iter::table::rt_table_set_at as *const u8),
            ("slime_rt_table_take", crate::iter::table::rt_table_take as *const u8),
            ("slime_rt_table_remove", crate::iter::table::rt_table_remove as *const u8),
            ("slime_rt_table_swap_remove", crate::iter::table::rt_table_swap_remove as *const u8),
            ("slime_rt_table_retain_mut", crate::iter::table::rt_table_retain_mut as *const u8),
            ("slime_rt_table_pair_mut", crate::iter::table::rt_table_pair_mut as *const u8),
            (
                "slime_rt_table_for_each_pair_mut",
                crate::iter::table::rt_table_for_each_pair_mut as *const u8,
            ),
            ("slime_rt_columns_new", crate::iter::columns::rt_columns_new as *const u8),
            ("slime_rt_drop_columns", crate::iter::columns::rt_drop_columns as *const u8),
            ("slime_rt_columns_len", crate::iter::columns::rt_columns_len as *const u8),
            ("slime_rt_columns_cap", crate::iter::columns::rt_columns_cap as *const u8),
            ("slime_rt_columns_reserve", crate::iter::columns::rt_columns_reserve as *const u8),
            ("slime_rt_columns_clear", crate::iter::columns::rt_columns_clear as *const u8),
            ("slime_rt_columns_push", crate::iter::columns::rt_columns_push as *const u8),
            ("slime_rt_columns_try_push", crate::iter::columns::rt_columns_try_push as *const u8),
            ("slime_rt_columns_get_at", crate::iter::columns::rt_columns_get_at as *const u8),
            ("slime_rt_columns_set_at", crate::iter::columns::rt_columns_set_at as *const u8),
            ("slime_rt_columns_pop", crate::iter::columns::rt_columns_pop as *const u8),
            ("slime_rt_columns_remove", crate::iter::columns::rt_columns_remove as *const u8),
            ("slime_rt_columns_swap_remove", crate::iter::columns::rt_columns_swap_remove as *const u8),
            ("slime_rt_columns_retain_mut", crate::iter::columns::rt_columns_retain_mut as *const u8),
            ("slime_rt_columns_with_at", crate::iter::columns::rt_columns_with_at as *const u8),
            ("slime_rt_columns_project", crate::iter::columns::rt_columns_project as *const u8),
            ("slime_rt_table_into_columns", crate::iter::columns::rt_table_into_columns as *const u8),
            ("slime_rt_columns_into_table", crate::iter::columns::rt_columns_into_table as *const u8),
            ("slime_rt_capability_call", crate::calls::rt::rt_capability_call as *const u8),
            ("slime_rt_print_empty", crate::text::rt::rt_print_empty as *const u8),
            ("slime_rt_print_str", crate::text::rt::rt_print_str as *const u8),
            ("slime_rt_print_string", crate::text::rt::rt_print_string as *const u8),
            ("slime_rt_print_bool", crate::text::rt::rt_print_bool as *const u8),
            ("slime_rt_print_signed", crate::text::rt::rt_print_signed as *const u8),
            ("slime_rt_print_unsigned", crate::text::rt::rt_print_unsigned as *const u8),
            ("slime_rt_shadow_frame_push", rt_shadow_frame_push as *const u8),
            ("slime_rt_shadow_frame_pop", rt_shadow_frame_pop as *const u8),
            ("slime_rt_shadow_register_slot", rt_shadow_register_slot as *const u8),
            ("slime_rt_shadow_set_block", rt_shadow_set_block as *const u8),
            ("slime_rt_shadow_check_access", rt_shadow_check_access as *const u8),
            ("slime_rt_shadow_mark_slot", rt_shadow_mark_slot as *const u8),
            ("slime_rt_mark_tainted", crate::calls::rt::rt_mark_tainted as *const u8),
            ("slime_rt_shared_new", crate::calls::rt::rt_shared_new as *const u8),
            ("slime_rt_shared_clone", crate::calls::rt::rt_shared_clone as *const u8),
            ("slime_rt_shared_get", crate::calls::rt::rt_shared_get as *const u8),
            ("slime_rt_heap_allocs", crate::calls::rt::rt_heap_allocs as *const u8),
            ("slime_rt_enter_steps", crate::calls::rt::rt_enter_steps as *const u8),
            ("slime_rt_leave_steps", crate::calls::rt::rt_leave_steps as *const u8),
            ("slime_rt_charge_step", crate::calls::rt::rt_charge_step as *const u8),
            ("slime_rt_buffer_copies", crate::calls::rt::rt_buffer_copies as *const u8),
            ("slime_rt_heap_bytes", crate::calls::rt::rt_heap_bytes as *const u8),
            ("slime_rt_shared_rc", crate::calls::rt::rt_shared_rc as *const u8),
            ("slime_rt_shared_drop_take", crate::calls::rt::rt_shared_drop_take as *const u8),
            ("slime_rt_weak_downgrade", crate::calls::rt::rt_weak_downgrade as *const u8),
            ("slime_rt_weak_clone", crate::calls::rt::rt_weak_clone as *const u8),
            ("slime_rt_weak_upgrade", crate::calls::rt::rt_weak_upgrade as *const u8),
            ("slime_rt_weak_strong_rc", crate::calls::rt::rt_weak_strong_rc as *const u8),
            ("slime_rt_weak_weak_rc", crate::calls::rt::rt_weak_weak_rc as *const u8),
            ("slime_rt_weak_drop", crate::calls::rt::rt_weak_drop as *const u8),
            ("slime_rt_once_begin", crate::calls::rt::rt_once_begin as *const u8),
            ("slime_rt_once_commit", crate::calls::rt::rt_once_commit as *const u8),
            ("slime_rt_once_abort", crate::calls::rt::rt_once_abort as *const u8),
            ("slime_rt_fat_alloc", crate::calls::rt::rt_fat_alloc as *const u8),
            ("slime_rt_fat_resolve", crate::calls::rt::rt_fat_resolve as *const u8),
            ("slime_rt_fat_free", crate::calls::rt::rt_fat_free as *const u8),
            ("slime_rt_atomic_u64_new", crate::conc::rt_atomic_u64_new as *const u8),
            ("slime_rt_atomic_u64_load", crate::conc::rt_atomic_u64_load as *const u8),
            ("slime_rt_atomic_u64_store", crate::conc::rt_atomic_u64_store as *const u8),
            ("slime_rt_atomic_u64_fetch_add", crate::conc::rt_atomic_u64_fetch_add as *const u8),
            ("slime_rt_atomic_u64_cas", crate::conc::rt_atomic_u64_cas as *const u8),
            ("slime_rt_atomic_u64_drop", crate::conc::rt_atomic_u64_drop as *const u8),
            ("slime_rt_atomic_bool_new", crate::conc::rt_atomic_bool_new as *const u8),
            ("slime_rt_atomic_bool_load", crate::conc::rt_atomic_bool_load as *const u8),
            ("slime_rt_atomic_bool_store", crate::conc::rt_atomic_bool_store as *const u8),
            ("slime_rt_atomic_bool_swap", crate::conc::rt_atomic_bool_swap as *const u8),
            ("slime_rt_atomic_bool_drop", crate::conc::rt_atomic_bool_drop as *const u8),
            ("slime_rt_chan_new", crate::conc::rt_chan_new as *const u8),
            ("slime_rt_chan_new_rendezvous", crate::conc::rt_chan_new_rendezvous as *const u8),
            ("slime_rt_chan_send", crate::conc::rt_chan_send as *const u8),
            ("slime_rt_chan_try_send_owned", crate::conc::rt_chan_try_send_owned as *const u8),
            ("slime_rt_chan_recv", crate::conc::rt_chan_recv as *const u8),
            ("slime_rt_chan_try_recv", crate::conc::rt_chan_try_recv as *const u8),
            ("slime_rt_chan_recv_state", crate::conc::rt_chan_recv_state as *const u8),
            ("slime_rt_net_wait", crate::conc::rt_net_wait as *const u8),
            ("slime_rt_chan_recv_wait", crate::conc::rt_chan_recv_wait as *const u8),
            ("slime_rt_chan_select_wait", crate::conc::rt_chan_select_wait as *const u8),
            ("slime_rt_chan_send_wait", crate::conc::rt_chan_send_wait as *const u8),
            ("slime_rt_chan_close", crate::conc::rt_chan_close as *const u8),
            ("slime_rt_chan_stat", crate::conc::rt_chan_stat as *const u8),
            ("slime_rt_chan_drop", crate::conc::rt_chan_drop as *const u8),
            ("slime_rt_handle_slot", crate::conc::rt_handle_slot as *const u8),
            ("slime_rt_lock_new", crate::conc::rt_lock_new as *const u8),
            ("slime_rt_lock_acquire", crate::conc::rt_lock_acquire as *const u8),
            ("slime_rt_lock_release", crate::conc::rt_lock_release as *const u8),
            ("slime_rt_lock_with", crate::conc::rt_lock_with as *const u8),
            ("slime_rt_lock_clone", crate::calls::once_lock::rt_lock_clone as *const u8),
            ("slime_rt_lock_refcount", crate::calls::once_lock::rt_lock_refcount as *const u8),
            ("slime_rt_lock_set", crate::calls::once_lock::rt_lock_set as *const u8),
            ("slime_rt_lock_drop", crate::conc::rt_lock_drop as *const u8),
            ("slime_rt_fat_clone", crate::calls::once_lock::rt_fat_clone as *const u8),
            ("slime_rt_once_lock_new", crate::calls::once_lock::rt_once_lock_new as *const u8),
            ("slime_rt_once_lock_clone", crate::calls::once_lock::rt_once_lock_clone as *const u8),
            ("slime_rt_once_lock_drop", crate::calls::once_lock::rt_once_lock_drop as *const u8),
            ("slime_rt_once_lock_is_init", crate::calls::once_lock::rt_once_lock_is_init as *const u8),
            ("slime_rt_once_lock_begin", crate::calls::once_lock::rt_once_lock_begin as *const u8),
            ("slime_rt_once_lock_commit", crate::calls::once_lock::rt_once_lock_commit as *const u8),
            ("slime_rt_once_lock_abort", crate::calls::once_lock::rt_once_lock_abort as *const u8),
            ("slime_rt_once_lock_read", crate::calls::once_lock::rt_once_lock_read as *const u8),
            ("slime_rt_task_scope_new", crate::conc::rt_task_scope_new as *const u8),
            ("slime_rt_task_scope_set_limit", crate::conc::rt_task_scope_set_limit as *const u8),
            ("slime_rt_task_scope_set_deadline", crate::conc::rt_task_scope_set_deadline as *const u8),
            ("slime_rt_task_scope_cancel", crate::conc::rt_task_scope_cancel as *const u8),
            ("slime_rt_task_scope_stat", crate::conc::rt_task_scope_stat as *const u8),
            ("slime_rt_task_spawn", crate::conc::rt_task_spawn as *const u8),
            ("slime_rt_task_scope_join", crate::conc::rt_task_scope_join as *const u8),
            ("slime_rt_par_for_reduce", crate::conc::rt_par_for_reduce as *const u8),
            ("slime_rt_extern_pack_slice", crate::calls::rt::rt_extern_pack_slice as *const u8),
            ("slime_rt_extern_unpack_slice", crate::calls::rt::rt_extern_unpack_slice as *const u8),
            ("slime_rt_coro_frame_ptr", crate::conc::coro::rt_coro_frame_ptr as *const u8),
            ("slime_rt_coro_get_state", crate::conc::coro::rt_coro_get_state as *const u8),
            ("slime_rt_coro_poll_lock_with", crate::conc::rt_coro_poll_lock_with as *const u8),
            ("slime_rt_coro_poll_scope", crate::conc::rt_coro_poll_scope as *const u8),
            ("slime_rt_coro_poll_lock", crate::conc::coro::rt_coro_poll_lock as *const u8),
            ("slime_rt_coro_poll_select_wait", crate::conc::coro::rt_coro_poll_select_wait as *const u8),
            ("slime_rt_coro_poll_net_wait", crate::conc::rt_coro_poll_net_wait as *const u8),
            ("slime_rt_coro_poll_recv_wait", crate::conc::coro::rt_coro_poll_recv_wait as *const u8),
            ("slime_rt_coro_poll_send_wait", crate::conc::coro::rt_coro_poll_send_wait as *const u8),
            ("slime_rt_coro_call_child", crate::conc::coro::rt_coro_call_child as *const u8),
        ]
    }

    /// Returns the live strong atomic reference count of a `Shared<T>` handle.
    pub fn shared_refcount(&self, handle: u64) -> Option<u64> {
        self.sync
            .shared_cells
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&handle)
            .map(|(rc, _, _)| rc.load(Ordering::Acquire))
    }
}

pub(crate) type TableElemSpec = (Option<slime_mir::StructId>, Vec<(String, Type)>, Type);

pub(crate) fn table_elem_ty_for_id(module: &Module, table_id: u32) -> Result<TableElemSpec, TrapCode> {
    let tdef = module
        .tables
        .get(table_id as usize)
        .ok_or(TrapCode::Panic)?;
    let tt = module
        .table_types
        .get(tdef.elem_type.index())
        .ok_or(TrapCode::Panic)?;
    let sid = match tt.elem_ty {
        Type::Struct(sid) => Some(sid),
        _ => None,
    };
    let cols = module.soa_columns_for(&tt.elem_ty);
    Ok((sid, cols, tt.elem_ty.clone()))
}

pub(crate) fn ok() -> u32 {
    0
}

pub(crate) fn err_code(code: TrapCode) -> u32 {
    code as u32
}

pub(crate) fn record_table_trap_ops(
    host: &mut JitHostState,
    table_id: u32,
    len: u32,
    expected_gen: u32,
    handle: Option<slime_vm::HandleValue>,
    idx: Option<u64>,
    code: TrapCode,
) {
    match (code, handle) {
        (TrapCode::WrongTable, Some(h)) => {
            host.record_rt_trap_ops(TrapOperandKind::WrongTable, table_id as u64, h.table_id as u64, None);
        }
        (TrapCode::StaleHandle, Some(h)) => {
            host.record_rt_trap_ops(
                TrapOperandKind::Generation,
                pack_pair_u32(table_id, h.slot),
                pack_pair_u32(expected_gen, h.gen),
                None,
            );
        }
        (TrapCode::GenerationExhausted, Some(h)) => {
            host.record_rt_trap_ops(
                TrapOperandKind::GenerationExhausted,
                pack_pair_u32(table_id, h.slot),
                h.gen as u64,
                None,
            );
        }
        (TrapCode::AliasedPairMut, Some(h)) => {
            host.record_rt_trap_ops(
                TrapOperandKind::AliasedPairMut,
                table_id as u64,
                h.slot as u64,
                None,
            );
        }
        (TrapCode::OutOfBounds, _) => {
            host.record_rt_trap_ops(TrapOperandKind::Bounds, idx.unwrap_or(0), len as u64, None);
        }
        _ => {}
    }
}

extern "C" fn rt_read_global(ctx: *mut JitContext, gid: u32, out_ptr: *mut u8, out_len: u32) -> u32 {
    with_host_mut(ctx, |host| {
        if let Err(st) = host.shadow_check_write(out_ptr, out_len as usize) {
            return st;
        }
        let Some(bytes) = host.globals.get(gid as usize) else {
            return err_code(TrapCode::Panic);
        };
        let len = out_len as usize;
        if bytes.len() != len {
            return err_code(TrapCode::Panic);
        }
        if with_bytes_mut(out_ptr, len, |dst| dst.copy_from_slice(bytes)).is_none() {
            return err_code(TrapCode::Panic);
        }
        ok()
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

extern "C" fn rt_write_global(ctx: *mut JitContext, gid: u32, in_ptr: *const u8, in_len: u32) -> u32 {
    with_host_mut(ctx, |host| {
        if let Err(st) = host.shadow_check_read(in_ptr, in_len as usize) {
            return st;
        }
        let Some(slot) = host.globals.get_mut(gid as usize) else {
            return err_code(TrapCode::Panic);
        };
        let len = in_len as usize;
        if slot.len() != len {
            return err_code(TrapCode::Panic);
        }
        if with_bytes(in_ptr, len, |src| slot.copy_from_slice(src)).is_none() {
            return err_code(TrapCode::Panic);
        }
        ok()
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}





























































































extern "C" fn rt_shadow_frame_push(
    ctx: *mut JitContext,
    func_id: u32,
    block_id: u32,
    span_file: u32,
    span_start: u32,
    span_end: u32,
) -> u32 {
    with_host_mut(ctx, |host| {
        host.shadow.push_frame(
            FuncId(func_id),
            BlockId(block_id),
            Span::new(span_file, span_start, span_end),
        )
    })
    .unwrap_or(JIT_VERIFY_TRAP_CODE)
}

extern "C" fn rt_shadow_frame_pop(ctx: *mut JitContext) -> u32 {
    with_host_mut(ctx, |host| host.shadow.pop_frame()).unwrap_or(0)
}

extern "C" fn rt_shadow_register_slot(
    ctx: *mut JitContext,
    addr: *mut u8,
    size: u32,
    _align: u32,
    init_mode: u32,
) -> u32 {
    with_host_mut(ctx, |host| {
        let (writable, initialized, kind) = match init_mode {
            0 => (true, false, RegionKind::StackSlot),
            1 => (true, true, RegionKind::StackSlot),
            2 => (false, true, RegionKind::EditWords),
            _ => return JIT_VERIFY_TRAP_CODE,
        };
        host.shadow
            .register_stack_slot(addr as usize, size as usize, writable, initialized, kind);
        0
    })
    .unwrap_or(JIT_VERIFY_TRAP_CODE)
}

extern "C" fn rt_shadow_set_block(ctx: *mut JitContext, block_id: u32) -> u32 {
    with_host_mut(ctx, |host| {
        host.shadow.set_block(BlockId(block_id));
        0
    })
    .unwrap_or(0)
}

#[allow(clippy::too_many_arguments)]
extern "C" fn rt_shadow_check_access(
    ctx: *mut JitContext,
    addr: *const u8,
    size: u32,
    align: u32,
    mode: u32,
    span_file: u32,
    span_start: u32,
    span_end: u32,
) -> u32 {
    with_host_mut(ctx, |host| {
        let Some(access_mode) = AccessMode::from_u32(mode) else {
            return JIT_VERIFY_TRAP_CODE;
        };
        host.shadow.check_access(
            &host.module,
            addr as usize,
            size as usize,
            align as usize,
            access_mode,
            0,
            Some(Span::new(span_file, span_start, span_end)),
        )
    })
    .unwrap_or(JIT_VERIFY_TRAP_CODE)
}

extern "C" fn rt_shadow_mark_slot(
    ctx: *mut JitContext,
    addr: *mut u8,
    size: u32,
    action: u32,
) -> u32 {
    with_host_mut(ctx, |host| {
        let Some(slot_action) = SlotAction::from_u32(action) else {
            return JIT_VERIFY_TRAP_CODE;
        };
        host.shadow.mark_slot(addr as usize, size as usize, slot_action);
        0
    })
    .unwrap_or(JIT_VERIFY_TRAP_CODE)
}

/// Both try_push and try_insert consume the row even on a full collection.
pub(crate) fn release_rejected_row(
    host: &mut JitHostState, elem_ty: &Type, val_ptr: *const u8, val_len: u32,
) -> u32 {
    let mut slots = Vec::new();
    crate::layout::collection_slots(&host.module, elem_ty, 0, &mut slots);
    let mut discarded = Vec::new();
    match crate::trampoline::with_bytes(val_ptr, val_len as usize, |bytes| {
        slots.iter().try_for_each(|slot| slot.collect(bytes, &mut discarded))
    }) {
        Some(Ok(())) => {}
        Some(Err(code)) => return err_code(code),
        None => return err_code(TrapCode::Panic),
    }
    host.release_collections(discarded, true)
}
