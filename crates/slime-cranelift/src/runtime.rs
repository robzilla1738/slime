//! Safe Rust host state and `extern "C"` runtime hooks for Cranelift JIT code.
//!
//! Zero `unsafe` code lives in this module; all raw pointer access is delegated
//! to the audited scoped helpers in [`crate::trampoline`].

#[path = "buffer.rs"]
mod buffer;
use buffer::{Buffer, fetch_table_with_cols, insert_buffer_tree, is_buffer, rt_buffer_view};
#[path = "collection_trace.rs"]
mod collection_trace;
use collection_trace::CollectionTrace;
#[path = "columns.rs"]
mod columns;
use columns::HostColumns;
#[path = "conc.rs"]
mod conc;
use conc::JitSyncState;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use slime_mir::{pack_pair_u32, BlockId, FuncId, Module, Span, TrapCode, TrapOperandKind, Type};
use slime_vm::{TableInstance, Value};

use crate::layout::{
    array_elem_stride, marshal_value, marshal_value_with_cols, type_size_abi,
    unmarshal_value_with_cols, write_default_bytes, CollectionHandle,
};
use crate::shadow::{
    AccessMode, RegionKind, RetireReason, ShadowVerifier, SlotAction, JIT_VERIFY_TRAP_CODE,
};
use crate::trampoline::{
    call_dispatch, read_arg_bytes, read_raw_handle, with_bytes, with_bytes_mut, with_host_mut,
    with_str, with_u32_slice, with_u64_slice, write_raw_handle, write_raw_u32, write_raw_u64,
    write_raw_u8, AlignedBuf, JitContext, ScopedCapsSlot,
};

/// Active `TableGetMut` row buffer waiting to be synchronized back to its SoA table.
struct PendingRowBorrow {
    tbl_handle: u64,
    slot: u32,
    elem_ty: Type,
    buf: AlignedBuf,
    shadow_id: u64,
    shadow_epoch: u64,
}

/// Persistent table entry owned by [`JitHostState`].
struct HostTable {
    instance: TableInstance,
    elem_ty: Type,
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
    type_intern: HashMap<Type, u32>,
    /// Live SoA table instances keyed by non-zero handle IDs.
    tables: HashMap<u64, HostTable>,
    buffers: HashMap<u64, Buffer>,
    parent_inputs: Option<Arc<conc::ScopedInputs>>,
    next_table_handle: u64,
    /// Live handle-free `columns<T>` instances keyed by non-zero handle IDs.
    columns: HashMap<u64, HostColumns>,
    next_columns_handle: u64,
    collection_trace: Option<Box<CollectionTrace>>,
    /// Live explicit heap allocations (`Rvalue::Alloc`), 8-byte aligned.
    heap_cells: HashMap<u64, (AlignedBuf, u64, u64)>,
    heap_by_ptr: HashMap<usize, u64>,
    next_heap_id: u64,
    /// Active materialized row borrows produced by `Rvalue::TableGetMut`.
    pending_row_borrows: Vec<PendingRowBorrow>,
    /// Single-owner heap cells backing `Box<dyn Trait>` and stored closures `(buf, shadow_id)`.
    fat_cells: HashMap<u64, (AlignedBuf, u64)>,
    next_fat_id: u64,
    /// Temporary contiguous buffers lent to a single `MirIntrinsic::ExternCall` for narrow slices.
    extern_scratch: HashMap<u64, AlignedBuf>,
    next_extern_scratch_id: u64,
    /// Set whenever an `extern "c"` call carrying `MutPtr<T>` executes.
    pub boundary_tainted: bool,
    /// Shared T12b concurrency primitives across scoped worker threads.
    pub(crate) sync: Arc<JitSyncState>,
    /// First failed sibling of this particular synchronous task scope.
    pub(crate) scope_failure: Option<Arc<std::sync::atomic::AtomicI32>>,
    /// Explicit fiber handle for this task (avoids TLS reads across migrating fibers).
    pub(crate) fiber: Option<crate::trampoline::fiber::FiberHandle>,
    /// Scoped active capability provider installed during host calls.
    pub caps_slot: ScopedCapsSlot,
    /// Optional shadow memory and active-epoch verifier (`--jit-verify`).
    pub(crate) shadow: ShadowVerifier,
    /// Total heap/table allocation events observed (parity with `slime_vm::Vm`).
    pub alloc_count: u64,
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
}

impl JitHostState {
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
            next_table_handle: 1,
            columns: HashMap::new(),
            next_columns_handle: 1,
            collection_trace: None,
            heap_cells: HashMap::new(),
            heap_by_ptr: HashMap::new(),
            next_heap_id: 1,
            pending_row_borrows: Vec::new(),
            fat_cells: HashMap::new(),
            next_fat_id: 1,
            extern_scratch: HashMap::new(),
            next_extern_scratch_id: 1,
            boundary_tainted: false,
            sync: Arc::new(JitSyncState::new()),
            scope_failure: None,
            fiber: None,
            caps_slot: ScopedCapsSlot::default(),
            shadow: ShadowVerifier::new(verify_memory),
            alloc_count: 0,
            free_count: 0,
            drop_count: 0,
            stdout: String::new(),
            frame_stack: Vec::new(),
            pending_trap_ops: None,
            last_trap: None,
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
        self.next_table_handle += 1;
        if is_buffer(&self.module, tbl.table_id) {
            let mut next_tbl = self.next_table_handle;
            let mut next_col = self.next_columns_handle;
            insert_buffer_tree(
                &self.module,
                id,
                tbl.clone(),
                elem_ty,
                &mut next_tbl,
                &mut next_col,
                &mut self.buffers,
                &mut self.tables,
                &mut self.columns,
                &mut self.shadow,
            )?;
            self.next_table_handle = next_tbl;
            self.next_columns_handle = next_col;
            return Ok(id);
        }
        self.tables.insert(
            id,
            HostTable {
                instance: tbl.clone(),
                elem_ty,
            },
        );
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
        for (nid, nt, nt_ty) in new_tables {
            insert_buffer_tree(
                &self.module,
                nid,
                nt,
                nt_ty,
                &mut next_tbl,
                &mut next_col,
                &mut built_buffers,
                &mut built_tables,
                &mut built_cols,
                &mut self.shadow,
            )?;
        }
        self.next_table_handle = next_tbl;
        self.buffers.extend(built_buffers);
        self.tables.extend(built_tables);
        self.next_columns_handle = next_col;
        self.columns.extend(built_cols);
        for (cid, nc, n_et) in new_cols {
            self.columns.insert(cid, HostColumns::new(&self.module, nc, n_et));
        }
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
    fn release_collections(&mut self, roots: impl IntoIterator<Item = CollectionHandle>, count: bool) -> u32 {
        // Keep one deferred buffer per nesting level. The pending stack
        // contains only handles, even for very wide rows. Leaf releases
        // allocate neither stack.
        let mut parents: Vec<(usize, u64, Buffer)> = Vec::new();
        let mut pending = Vec::new();
        let mut roots = roots.into_iter();
        let mut first_error = ok();
        loop {
            let released = if parents.last().is_some_and(|p| p.0 == pending.len()) {
                let (_, id, buf) = parents.pop().expect("parent ready");
                self.shadow.retire_heap(buf.shadow_id, RetireReason::Freed);
                self.drop_pending_for(id, None);
                CollectionHandle::Table(id)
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
                                parents.push((start, id, buf));
                                continue;
                            }
                            self.shadow.retire_heap(buf.shadow_id, RetireReason::Freed);
                        } else if self.tables.remove(&id).is_none() {
                            continue;
                        }
                        self.drop_pending_for(id, None);
                    }
                    CollectionHandle::Columns(id) => {
                        let Some(mut cols) = self.columns.remove(&id) else { continue };
                        let status = cols.invalidate_bufs(&mut self.shadow, &self.module, RetireReason::Freed);
                        if first_error == 0 {
                            first_error = status;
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
                self.free_count += 1;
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
        self.next_columns_handle += 1;
        self.columns
            .insert(id, HostColumns::new(&self.module, cols.clone(), elem_ty.clone()));
        Ok(id)
    }

    /// Releases temporary host-registered columns created solely for one invocation.
    pub fn release_columns(&mut self, ids: &[u64]) {
        self.release_collections(ids.iter().copied().map(CollectionHandle::Columns), false);
    }

    /// Clones a `ColumnsInstance` out by opaque handle (for marshalling return values).
    pub fn fetch_columns(&self, id: u64) -> Option<slime_vm::ColumnsInstance> {
        self.columns.get(&id).map(|c| c.instance.clone())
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
        self.next_table_handle = next_tbl;
        self.next_columns_handle = next_col;
        for (id, tbl, elem_ty) in new_tables {
            insert_buffer_tree(
                module,
                id,
                tbl,
                elem_ty,
                &mut self.next_table_handle,
                &mut self.next_columns_handle,
                &mut self.buffers,
                &mut self.tables,
                &mut self.columns,
                &mut self.shadow,
            )?;
            arg_table_ids.push(id);
        }
        for (id, cols, elem_ty) in new_cols {
            self.columns
                .insert(id, HostColumns::new(module, cols, elem_ty));
        }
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
                unmarshal_value_with_cols(
                    &self.module,
                    &elem_ty,
                    bytes,
                    &|id| self.tables.get(&id).map(|t| t.instance.clone()),
                    &|id| self.columns.get(&id).map(|c| c.instance.clone()),
                )?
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
                let f = c.flush_dirty(&self.module, &self.tables, &self.buffers, &self.columns);
                self.columns.insert(k, c);
                f?;
            }
        }
        res
    }

    /// Removes pending row borrows belonging to a dropped table or removed slot.
    fn drop_pending_for(&mut self, tbl_handle: u64, slot: Option<u32>) {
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
        self.next_columns_handle = next_col_id;
        for (id, cols, elem_ty) in new_cols {
            self.columns
                .insert(id, HostColumns::new(&self.module, cols, elem_ty));
        }
        for (id, tbl, elem_ty) in new_tables {
            self.tables.insert(
                id,
                HostTable {
                    instance: tbl,
                    elem_ty,
                },
            );
        }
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
            ("slime_rt_f32_min", rt_f32_min as *const u8),
            ("slime_rt_f32_max", rt_f32_max as *const u8),
            ("slime_rt_f32_pow", rt_f32_pow as *const u8),
            ("slime_rt_f32_round", rt_f32_round as *const u8),
            ("slime_rt_f32_sin", rt_f32_sin as *const u8),
            ("slime_rt_f32_cos", rt_f32_cos as *const u8),
            ("slime_rt_f32_asin", rt_f32_asin as *const u8),
            ("slime_rt_f32_acos", rt_f32_acos as *const u8),
            ("slime_rt_f32_exp", rt_f32_exp as *const u8),
            ("slime_rt_f32_log", rt_f32_log as *const u8),
            ("slime_rt_f32_log2", rt_f32_log2 as *const u8),
            ("slime_rt_f32_tan", rt_f32_tan as *const u8),
            ("slime_rt_f32_atan2", rt_f32_atan2 as *const u8),
            ("slime_rt_f64_min", rt_f64_min as *const u8),
            ("slime_rt_f64_max", rt_f64_max as *const u8),
            ("slime_rt_f64_pow", rt_f64_pow as *const u8),
            ("slime_rt_f64_round", rt_f64_round as *const u8),
            ("slime_rt_f64_sin", rt_f64_sin as *const u8),
            ("slime_rt_f64_cos", rt_f64_cos as *const u8),
            ("slime_rt_f64_asin", rt_f64_asin as *const u8),
            ("slime_rt_f64_acos", rt_f64_acos as *const u8),
            ("slime_rt_f64_exp", rt_f64_exp as *const u8),
            ("slime_rt_f64_log", rt_f64_log as *const u8),
            ("slime_rt_f64_log2", rt_f64_log2 as *const u8),
            ("slime_rt_f64_tan", rt_f64_tan as *const u8),
            ("slime_rt_f64_atan2", rt_f64_atan2 as *const u8),
            ("slime_rt_alloc", rt_alloc as *const u8),
            ("slime_rt_drop_table", rt_drop_table as *const u8),
            ("slime_rt_drop_heap_ptr", rt_drop_heap_ptr as *const u8),
            ("slime_rt_table_new", rt_table_new as *const u8),
            ("slime_rt_buffer_view", rt_buffer_view as *const u8),
            ("slime_rt_table_len", rt_table_len as *const u8),
            ("slime_rt_table_reserve", rt_table_reserve as *const u8),
            ("slime_rt_table_contains", rt_table_contains as *const u8),
            ("slime_rt_table_insert", rt_table_insert as *const u8),
            ("slime_rt_table_try_insert", rt_table_try_insert as *const u8),
            ("slime_rt_table_get", rt_table_get as *const u8),
            ("slime_rt_table_get_mut", rt_table_get_mut as *const u8),
            ("slime_rt_table_get_at", rt_table_get_at as *const u8),
            ("slime_rt_table_handle_at", rt_table_handle_at as *const u8),
            ("slime_rt_table_set", rt_table_set as *const u8),
            ("slime_rt_table_set_at", rt_table_set_at as *const u8),
            ("slime_rt_table_remove", rt_table_remove as *const u8),
            ("slime_rt_table_swap_remove", rt_table_swap_remove as *const u8),
            ("slime_rt_table_retain_mut", rt_table_retain_mut as *const u8),
            ("slime_rt_table_pair_mut", rt_table_pair_mut as *const u8),
            (
                "slime_rt_table_for_each_pair_mut",
                rt_table_for_each_pair_mut as *const u8,
            ),
            ("slime_rt_columns_new", columns::rt_columns_new as *const u8),
            ("slime_rt_drop_columns", columns::rt_drop_columns as *const u8),
            ("slime_rt_columns_len", columns::rt_columns_len as *const u8),
            ("slime_rt_columns_cap", columns::rt_columns_cap as *const u8),
            ("slime_rt_columns_reserve", columns::rt_columns_reserve as *const u8),
            ("slime_rt_columns_clear", columns::rt_columns_clear as *const u8),
            ("slime_rt_columns_push", columns::rt_columns_push as *const u8),
            ("slime_rt_columns_try_push", columns::rt_columns_try_push as *const u8),
            ("slime_rt_columns_get_at", columns::rt_columns_get_at as *const u8),
            ("slime_rt_columns_set_at", columns::rt_columns_set_at as *const u8),
            ("slime_rt_columns_pop", columns::rt_columns_pop as *const u8),
            ("slime_rt_columns_remove", columns::rt_columns_remove as *const u8),
            ("slime_rt_columns_swap_remove", columns::rt_columns_swap_remove as *const u8),
            ("slime_rt_columns_retain_mut", columns::rt_columns_retain_mut as *const u8),
            ("slime_rt_columns_with_at", columns::rt_columns_with_at as *const u8),
            ("slime_rt_columns_project", columns::rt_columns_project as *const u8),
            ("slime_rt_table_into_columns", columns::rt_table_into_columns as *const u8),
            ("slime_rt_columns_into_table", columns::rt_columns_into_table as *const u8),
            ("slime_rt_capability_call", rt_capability_call as *const u8),
            ("slime_rt_print_empty", rt_print_empty as *const u8),
            ("slime_rt_print_str", rt_print_str as *const u8),
            ("slime_rt_print_string", rt_print_string as *const u8),
            ("slime_rt_print_bool", rt_print_bool as *const u8),
            ("slime_rt_print_signed", rt_print_signed as *const u8),
            ("slime_rt_print_unsigned", rt_print_unsigned as *const u8),
            ("slime_rt_print_f32", rt_print_f32 as *const u8),
            ("slime_rt_print_f64", rt_print_f64 as *const u8),
            ("slime_rt_shadow_frame_push", rt_shadow_frame_push as *const u8),
            ("slime_rt_shadow_frame_pop", rt_shadow_frame_pop as *const u8),
            ("slime_rt_shadow_register_slot", rt_shadow_register_slot as *const u8),
            ("slime_rt_shadow_set_block", rt_shadow_set_block as *const u8),
            ("slime_rt_shadow_check_access", rt_shadow_check_access as *const u8),
            ("slime_rt_shadow_mark_slot", rt_shadow_mark_slot as *const u8),
            ("slime_rt_mark_tainted", rt_mark_tainted as *const u8),
            ("slime_rt_shared_new", rt_shared_new as *const u8),
            ("slime_rt_shared_clone", rt_shared_clone as *const u8),
            ("slime_rt_shared_get", rt_shared_get as *const u8),
            ("slime_rt_shared_rc", rt_shared_rc as *const u8),
            ("slime_rt_shared_drop_take", rt_shared_drop_take as *const u8),
            ("slime_rt_fat_alloc", rt_fat_alloc as *const u8),
            ("slime_rt_fat_resolve", rt_fat_resolve as *const u8),
            ("slime_rt_fat_free", rt_fat_free as *const u8),
            ("slime_rt_atomic_u64_new", conc::rt_atomic_u64_new as *const u8),
            ("slime_rt_atomic_u64_load", conc::rt_atomic_u64_load as *const u8),
            ("slime_rt_atomic_u64_store", conc::rt_atomic_u64_store as *const u8),
            ("slime_rt_atomic_u64_fetch_add", conc::rt_atomic_u64_fetch_add as *const u8),
            ("slime_rt_atomic_u64_cas", conc::rt_atomic_u64_cas as *const u8),
            ("slime_rt_atomic_u64_drop", conc::rt_atomic_u64_drop as *const u8),
            ("slime_rt_atomic_bool_new", conc::rt_atomic_bool_new as *const u8),
            ("slime_rt_atomic_bool_load", conc::rt_atomic_bool_load as *const u8),
            ("slime_rt_atomic_bool_store", conc::rt_atomic_bool_store as *const u8),
            ("slime_rt_atomic_bool_swap", conc::rt_atomic_bool_swap as *const u8),
            ("slime_rt_atomic_bool_drop", conc::rt_atomic_bool_drop as *const u8),
            ("slime_rt_chan_new", conc::rt_chan_new as *const u8),
            ("slime_rt_chan_new_rendezvous", conc::rt_chan_new_rendezvous as *const u8),
            ("slime_rt_chan_send", conc::rt_chan_send as *const u8),
            ("slime_rt_chan_try_send_owned", conc::rt_chan_try_send_owned as *const u8),
            ("slime_rt_chan_recv", conc::rt_chan_recv as *const u8),
            ("slime_rt_chan_try_recv", conc::rt_chan_try_recv as *const u8),
            ("slime_rt_chan_recv_state", conc::rt_chan_recv_state as *const u8),
            ("slime_rt_net_wait", conc::rt_net_wait as *const u8),
            ("slime_rt_chan_recv_wait", conc::rt_chan_recv_wait as *const u8),
            ("slime_rt_chan_send_wait", conc::rt_chan_send_wait as *const u8),
            ("slime_rt_chan_close", conc::rt_chan_close as *const u8),
            ("slime_rt_chan_drop", conc::rt_chan_drop as *const u8),
            ("slime_rt_lock_new", conc::rt_lock_new as *const u8),
            ("slime_rt_lock_acquire", conc::rt_lock_acquire as *const u8),
            ("slime_rt_lock_release", conc::rt_lock_release as *const u8),
            ("slime_rt_lock_with", conc::rt_lock_with as *const u8),
            ("slime_rt_lock_drop", conc::rt_lock_drop as *const u8),
            ("slime_rt_task_scope_new", conc::rt_task_scope_new as *const u8),
            ("slime_rt_task_scope_set_limit", conc::rt_task_scope_set_limit as *const u8),
            ("slime_rt_task_spawn", conc::rt_task_spawn as *const u8),
            ("slime_rt_task_scope_join", conc::rt_task_scope_join as *const u8),
            ("slime_rt_par_for_reduce", conc::rt_par_for_reduce as *const u8),
            ("slime_rt_extern_pack_slice", rt_extern_pack_slice as *const u8),
            ("slime_rt_extern_unpack_slice", rt_extern_unpack_slice as *const u8),
        ]
    }

    /// Returns the live strong atomic reference count of a `Shared<T>` handle.
    pub fn shared_refcount(&self, handle: u64) -> Option<u64> {
        self.sync
            .shared_cells
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&handle)
            .map(|(rc, _)| rc.load(Ordering::Acquire))
    }
}

type TableElemSpec = (Option<slime_mir::StructId>, Vec<(String, Type)>, Type);

fn table_elem_ty_for_id(module: &Module, table_id: u32) -> Result<TableElemSpec, TrapCode> {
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

fn ok() -> u32 {
    0
}

fn err_code(code: TrapCode) -> u32 {
    code as u32
}

fn record_table_trap_ops(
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

extern "C" fn rt_f32_exp(x: f32) -> f32 {
    slime_math::expf(x)
}

extern "C" fn rt_f32_log(x: f32) -> f32 {
    slime_math::logf(x)
}
extern "C" fn rt_f32_log2(x: f32) -> f32 {
    slime_math::log2f(x)
}

extern "C" fn rt_f32_tan(x: f32) -> f32 {
    slime_math::tanf(x)
}

extern "C" fn rt_f32_atan2(y: f32, x: f32) -> f32 {
    slime_math::atan2f(y, x)
}

extern "C" fn rt_f32_round(x: f32) -> f32 {
    x.round()
}

extern "C" fn rt_f32_sin(x: f32) -> f32 {
    slime_math::sinf(x)
}

extern "C" fn rt_f32_cos(x: f32) -> f32 {
    slime_math::cosf(x)
}

extern "C" fn rt_f32_asin(x: f32) -> f32 {
    slime_math::asinf(x)
}

extern "C" fn rt_f32_acos(x: f32) -> f32 {
    slime_math::acosf(x)
}

extern "C" fn rt_f32_pow(a: f32, b: f32) -> f32 {
    slime_math::powf(a, b)
}

extern "C" fn rt_f64_exp(x: f64) -> f64 {
    slime_math::exp(x)
}

extern "C" fn rt_f64_log(x: f64) -> f64 {
    slime_math::log(x)
}
extern "C" fn rt_f64_log2(x: f64) -> f64 {
    slime_math::log2(x)
}

extern "C" fn rt_f64_tan(x: f64) -> f64 {
    slime_math::tan(x)
}

extern "C" fn rt_f64_atan2(y: f64, x: f64) -> f64 {
    slime_math::atan2(y, x)
}

extern "C" fn rt_f64_round(x: f64) -> f64 {
    x.round()
}

extern "C" fn rt_f64_sin(x: f64) -> f64 {
    slime_math::sin(x)
}

extern "C" fn rt_f64_cos(x: f64) -> f64 {
    slime_math::cos(x)
}

extern "C" fn rt_f64_asin(x: f64) -> f64 {
    slime_math::asin(x)
}

extern "C" fn rt_f64_acos(x: f64) -> f64 {
    slime_math::acos(x)
}

extern "C" fn rt_f64_pow(a: f64, b: f64) -> f64 {
    slime_math::pow(a, b)
}

extern "C" fn rt_f32_min(a: f32, b: f32) -> f32 {
    slime_mir::semantics::min_f32(a, b)
}

extern "C" fn rt_f32_max(a: f32, b: f32) -> f32 {
    slime_mir::semantics::max_f32(a, b)
}

extern "C" fn rt_f64_min(a: f64, b: f64) -> f64 {
    slime_mir::semantics::min_f64(a, b)
}

extern "C" fn rt_f64_max(a: f64, b: f64) -> f64 {
    slime_mir::semantics::max_f64(a, b)
}

extern "C" fn rt_alloc(ctx: *mut JitContext, type_idx: u32, count: u32, out_ptr: *mut u8) -> u32 {
    with_host_mut(ctx, |host| {
        let Some(ty) = host.read_type(type_idx as usize).cloned() else {
            return err_code(TrapCode::Panic);
        };
        let Ok(elem_size) = type_size_abi(&host.module, &ty) else {
            return err_code(TrapCode::Panic);
        };
        let stride = if count <= 1 {
            elem_size
        } else {
            let Some(s) = array_elem_stride(&host.module, &ty) else {
                return err_code(TrapCode::Panic);
            };
            s
        };
        let total = if count == 0 {
            // Allocate 1 byte sentinel slot so unique pointer tracking works cleanly.
            1usize
        } else {
            let Some(bytes) = stride.checked_mul(count) else {
                return err_code(TrapCode::OutOfMemory);
            };
            (bytes as usize).max(1)
        };
        let guard_id = host.shadow.next_guard_id();
        let mut buf = AlignedBuf::new_zeroed_for(total, guard_id);
        {
            let bytes = buf.as_bytes_mut();
            if count <= 1 {
                if elem_size > 0
                    && write_default_bytes(&host.module, &ty, &mut bytes[..elem_size as usize])
                        .is_err()
                {
                    return err_code(TrapCode::Panic);
                }
            } else {
                let s = stride as usize;
                let e = elem_size as usize;
                for i in 0..(count as usize) {
                    if e > 0
                        && write_default_bytes(&host.module, &ty, &mut bytes[i * s..i * s + e])
                            .is_err()
                    {
                        return err_code(TrapCode::Panic);
                    }
                }
            }
        }
        let ptr_addr = buf.as_mut_ptr() as usize;
        if let Err(st) = host.shadow_check_write(out_ptr, 8) {
            return st;
        }
        if !write_raw_u64(out_ptr, ptr_addr as u64) {
            return err_code(TrapCode::Panic);
        }
        let (sid, epoch) = host.shadow.register_heap(
            guard_id,
            ptr_addr,
            total,
            RegionKind::HeapCell,
            true,
            true,
        );
        let id = host.next_heap_id;
        host.next_heap_id += 1;
        host.heap_cells.insert(id, (buf, sid, epoch));
        host.heap_by_ptr.insert(ptr_addr, id);
        host.alloc_count += 1;
        ok()
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

extern "C" fn rt_drop_table(ctx: *mut JitContext, tbl_handle: u64) -> u32 {
    if tbl_handle == 0 {
        return ok();
    }
    with_host_mut(ctx, |host| host.release_collections([CollectionHandle::Table(tbl_handle)], true))
        .unwrap_or_else(|| err_code(TrapCode::Panic))
}

extern "C" fn rt_drop_heap_ptr(ctx: *mut JitContext, ptr: u64) -> u32 {
    if ptr == 0 {
        return ok();
    }
    with_host_mut(ctx, |host| {
        if let Some(id) = host.heap_by_ptr.remove(&(ptr as usize)) {
            if let Some((buf, sid, epoch)) = host.heap_cells.remove(&id) {
                let can_st = host.check_buf_canary(&buf, epoch);
                host.shadow.retire_heap(sid, RetireReason::Freed);
                host.drop_count += 1;
                host.free_count += 1;
                if can_st != 0 {
                    return can_st;
                }
            }
        }
        ok()
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

extern "C" fn rt_table_new(
    ctx: *mut JitContext,
    table_id: u32,
    capacity: u32,
    out_handle: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        let (sid, cols, elem_ty) = match table_elem_ty_for_id(&host.module, table_id) {
            Ok(v) => v,
            Err(code) => return err_code(code),
        };
        if out_handle.is_null() {
            return err_code(TrapCode::Panic);
        }
        if let Err(st) = host.shadow_check_write(out_handle, 8) {
            return st;
        }
        let id = host.next_table_handle;
        if is_buffer(&host.module, table_id) {
            let buf = match Buffer::new(&host.module, table_id, elem_ty, capacity, &mut host.shadow) {
                Ok(buf) => buf,
                Err(code) => return err_code(code),
            };
            host.buffers.insert(id, buf);
        } else {
            host.tables.insert(id, HostTable {
                instance: TableInstance::new(table_id, sid, cols, capacity), elem_ty,
            });
        }
        host.next_table_handle += 1;
        if capacity > 0 {
            host.alloc_count += 1;
        }
        if !write_raw_u64(out_handle, id) {
            return err_code(TrapCode::Panic);
        }
        if let Some(trace) = &mut host.collection_trace {
            trace.create(CollectionHandle::Table(id));
        }
        ok()
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

extern "C" fn rt_table_len(ctx: *mut JitContext, tbl_handle: u64, out_len: *mut u8) -> u32 {
    with_host_mut(ctx, |host| {
        if let Err(st) = host.shadow_check_write(out_len, 4) {
            return st;
        }
        if let Some(buf) = host.read_buffer(tbl_handle) {
            return if write_raw_u32(out_len, buf.len) { ok() } else { err_code(TrapCode::Panic) };
        }
        if let Err(code) = host.flush_table_borrows(Some(tbl_handle)) {
            return err_code(code);
        }
        let Some(tbl) = host.tables.get(&tbl_handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        if !write_raw_u32(out_len, tbl.instance.len()) {
            return err_code(TrapCode::Panic);
        }
        ok()
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

extern "C" fn rt_table_reserve(ctx: *mut JitContext, tbl_handle: u64, additional: u32) -> u32 {
    with_host_mut(ctx, |host| {
        let module = Arc::clone(&host.module);
        if let Some(buf) = host.buffers.get_mut(&tbl_handle) {
            return match buf.reserve(additional, &mut host.shadow, &module) {
                Ok(grew) => {
                    host.alloc_count += u64::from(grew);
                    ok()
                }
                Err(code) => code,
            };
        }
        let Some(tbl) = host.tables.get_mut(&tbl_handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        if tbl.instance.reserve(additional) {
            host.alloc_count += 1;
        }
        ok()
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

extern "C" fn rt_table_contains(
    ctx: *mut JitContext,
    tbl_handle: u64,
    h_ptr: *const u8,
    out_bool: *mut u8,
) -> u32 {
    if let Err(st) = with_host_mut(ctx, |host| {
        host.shadow_check_read(h_ptr, 12)?;
        host.shadow_check_write(out_bool, 1)
    })
    .unwrap_or(Ok(()))
    {
        return st;
    }
    let Some(h) = read_raw_handle(h_ptr) else {
        return err_code(TrapCode::Panic);
    };
    with_host_mut(ctx, |host| {
        let Some(tbl) = host.tables.get(&tbl_handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        let has = tbl.instance.contains(h);
        if !write_raw_u8(out_bool, u8::from(has)) {
            return err_code(TrapCode::Panic);
        }
        ok()
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

extern "C" fn rt_table_insert(
    ctx: *mut JitContext,
    tbl_handle: u64,
    val_ptr: *const u8,
    val_len: u32,
    out_h_ptr: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        if val_len > 0 {
            if let Err(st) = host.shadow_check_read(val_ptr, val_len as usize) {
                return st;
            }
        }
        if let Err(st) = host.shadow_check_write(out_h_ptr, 12) {
            return st;
        }
        let module = Arc::clone(&host.module);
        if let Some(buf) = host.buffers.get_mut(&tbl_handle) {
            return match buf.push(val_ptr, val_len, out_h_ptr, &mut host.shadow, &module) {
                Ok(grew) => {
                    host.alloc_count += u64::from(grew);
                    ok()
                }
                Err(code) => code,
            };
        }
        let Some(elem_ty) = host.tables.get(&tbl_handle).map(|t| t.elem_ty.clone()) else {
            return err_code(TrapCode::StaleHandle);
        };
        let val = match with_bytes(val_ptr, val_len as usize, |b| {
            unmarshal_value_with_cols(
                &host.module,
                &elem_ty,
                b,
                &|id| host.fetch_table(id),
                &|id| host.fetch_columns(id),
            )
        }) {
            Some(Ok(v)) => v,
            Some(Err(code)) => return err_code(code),
            None => return err_code(TrapCode::Panic),
        };
        let Some(tbl) = host.tables.get_mut(&tbl_handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        match tbl.instance.insert(val) {
            Ok((h, did_alloc)) => {
                if did_alloc {
                    host.alloc_count += 1;
                }
                if !write_raw_handle(out_h_ptr, h) {
                    return err_code(TrapCode::Panic);
                }
                ok()
            }
            Err(code) => err_code(code),
        }
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

extern "C" fn rt_table_try_insert(
    ctx: *mut JitContext,
    tbl_handle: u64,
    val_ptr: *const u8,
    val_len: u32,
    result_enum_id: u32,
    out_enum_ptr: *mut u8,
    out_enum_len: u32,
) -> u32 {
    with_host_mut(ctx, |host| {
        if val_len > 0 {
            if let Err(st) = host.shadow_check_read(val_ptr, val_len as usize) {
                return st;
            }
        }
        if let Err(st) = host.shadow_check_write(out_enum_ptr, out_enum_len as usize) {
            return st;
        }
        let Some(elem_ty) = host.tables.get(&tbl_handle).map(|t| t.elem_ty.clone()) else {
            return err_code(TrapCode::StaleHandle);
        };
        let val = match with_bytes(val_ptr, val_len as usize, |b| {
            unmarshal_value_with_cols(
                &host.module,
                &elem_ty,
                b,
                &|id| host.fetch_table(id),
                &|id| host.fetch_columns(id),
            )
        }) {
            Some(Ok(v)) => v,
            Some(Err(code)) => return err_code(code),
            None => return err_code(TrapCode::Panic),
        };
        let maybe_h = {
            let Some(tbl) = host.tables.get_mut(&tbl_handle) else {
                return err_code(TrapCode::StaleHandle);
            };
            match tbl.instance.try_insert(val) {
                Ok(h) => h,
                Err(code) => return err_code(code),
            }
        };
        let eid = slime_mir::EnumId(result_enum_id);
        let module = Arc::clone(&host.module);
        let res = with_bytes_mut(out_enum_ptr, out_enum_len as usize, |dst| {
            dst.fill(0);
            let Some(edef) = module.enums.get(eid.index()) else {
                return Err(TrapCode::InvalidEnumTag);
            };
            let Some(elay) = crate::layout::compute_enum_layout(&module, eid) else {
                return Err(TrapCode::InvalidEnumTag);
            };
            match maybe_h {
                Some(h) => {
                    let ev = Value::Enum {
                        id: eid,
                        variant: 0,
                        payload: vec![Value::Handle(h)],
                    };
                    marshal_value(&module, &Type::Enum(eid), &ev, dst, &mut |_| Err(TrapCode::Panic))
                }
                None => {
                    let Some(tag_slot) = dst.get_mut(0..4) else {
                        return Err(TrapCode::Panic);
                    };
                    tag_slot.copy_from_slice(&1u32.to_ne_bytes());
                    if let (Some(vdef), Some(vlay)) = (edef.variants.get(1), elay.variants.get(1)) {
                        for (pty, &off) in vdef.payload.iter().zip(vlay.field_offsets.iter()) {
                            let psz = type_size_abi(&module, pty).map_err(|_| TrapCode::Panic)? as usize;
                            let start = off as usize;
                            let end = start + psz;
                            let slice = dst.get_mut(start..end).ok_or(TrapCode::Panic)?;
                            write_default_bytes(&module, pty, slice).map_err(|_| TrapCode::Panic)?;
                        }
                    }
                    Ok(())
                }
            }
        });
        match res {
            Some(Ok(())) => ok(),
            Some(Err(code)) => err_code(code),
            None => err_code(TrapCode::Panic),
        }
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

extern "C" fn rt_table_get(
    ctx: *mut JitContext,
    tbl_handle: u64,
    h_ptr: *const u8,
    out_val_ptr: *mut u8,
    out_val_len: u32,
) -> u32 {
    if let Err(st) = with_host_mut(ctx, |host| {
        host.shadow_check_read(h_ptr, 12)?;
        host.shadow_check_write(out_val_ptr, out_val_len as usize)
    })
    .unwrap_or(Ok(()))
    {
        return st;
    }
    let Some(h) = read_raw_handle(h_ptr) else {
        return err_code(TrapCode::Panic);
    };
    with_host_mut(ctx, |host| {
        if let Err(code) = host.flush_table_borrows(Some(tbl_handle)) {
            return err_code(code);
        }
        let Some(tbl) = host.tables.get(&tbl_handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        let val = match tbl.instance.get(h) {
            Ok(v) => v,
            Err(code) => {
                let expected = tbl.instance.slots.get(h.slot as usize).map_or(0, |e| e.gen);
                let tid = tbl.instance.table_id;
                record_table_trap_ops(host, tid, tbl.instance.len(), expected, Some(h), None, code);
                return err_code(code);
            }
        };
        let elem_ty = tbl.elem_ty.clone();
        let module = Arc::clone(&host.module);
        let mut new_nested = Vec::new();
        let mut next_id = host.next_table_handle;
        let mut new_nested_cols = Vec::new();
        let mut next_col_id = host.next_columns_handle;
        let res = with_bytes_mut(out_val_ptr, out_val_len as usize, |dst| {
            marshal_value_with_cols(
                &module,
                &elem_ty,
                &val,
                dst,
                &mut |t| {
                    let (_, _, nt_ty) = table_elem_ty_for_id(&module, t.table_id)?;
                    let nid = next_id;
                    next_id += 1;
                    new_nested.push((nid, t.clone(), nt_ty));
                    Ok(nid)
                },
                &mut |et, c| {
                    let cid = next_col_id;
                    next_col_id += 1;
                    new_nested_cols.push((cid, c.clone(), et.clone()));
                    Ok(cid)
                },
            )
        });
        match res {
            Some(Ok(())) => host
                .commit_nested_handles(next_id, new_nested, next_col_id, new_nested_cols)
                .map_or_else(err_code, |()| ok()),
            Some(Err(code)) => err_code(code),
            None => err_code(TrapCode::Panic),
        }
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

extern "C" fn rt_table_get_mut(
    ctx: *mut JitContext,
    tbl_handle: u64,
    h_ptr: *const u8,
    out_ref_ptr: *mut u8,
) -> u32 {
    if let Err(st) = with_host_mut(ctx, |host| {
        host.shadow_check_read(h_ptr, 12)?;
        host.shadow_check_write(out_ref_ptr, 8)
    })
    .unwrap_or(Ok(()))
    {
        return st;
    }
    let Some(h) = read_raw_handle(h_ptr) else {
        return err_code(TrapCode::Panic);
    };
    with_host_mut(ctx, |host| {
        if let Err(code) = host.flush_table_borrows(Some(tbl_handle)) {
            return err_code(code);
        }
        let Some(tbl) = host.tables.get(&tbl_handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        let dense = match tbl.instance.resolve_handle(h) {
            Ok(d) => d,
            Err(code) => {
                let expected = tbl.instance.slots.get(h.slot as usize).map_or(0, |e| e.gen);
                let tid = tbl.instance.table_id;
                record_table_trap_ops(host, tid, tbl.instance.len(), expected, Some(h), None, code);
                return err_code(code);
            }
        };
        let elem_ty = tbl.elem_ty.clone();
        let Ok(elem_size) = type_size_abi(&host.module, &elem_ty) else {
            return err_code(TrapCode::Panic);
        };
        let val = tbl.instance.read_row(dense);
        let guard_id = host.shadow.next_guard_id();
        let mut buf = AlignedBuf::new_zeroed_for(elem_size as usize, guard_id);
        let module = Arc::clone(&host.module);
        let mut new_nested = Vec::new();
        let mut next_id = host.next_table_handle;
        let mut new_nested_cols = Vec::new();
        let mut next_col_id = host.next_columns_handle;
        let mres = if elem_size > 0 {
            marshal_value_with_cols(
                &module,
                &elem_ty,
                &val,
                buf.as_bytes_mut(),
                &mut |t| {
                    let (_, _, nt_ty) = table_elem_ty_for_id(&module, t.table_id)?;
                    let nid = next_id;
                    next_id += 1;
                    new_nested.push((nid, t.clone(), nt_ty));
                    Ok(nid)
                },
                &mut |et, c| {
                    let cid = next_col_id;
                    next_col_id += 1;
                    new_nested_cols.push((cid, c.clone(), et.clone()));
                    Ok(cid)
                },
            )
        } else {
            Ok(())
        };
        if let Err(code) = mres {
            return err_code(code);
        }
        if let Err(code) = host.commit_nested_handles(next_id, new_nested, next_col_id, new_nested_cols) {
            return err_code(code);
        }
        let ptr_addr = buf.as_mut_ptr() as u64;
        let (shadow_id, shadow_epoch) = host.shadow.register_heap(
            guard_id,
            ptr_addr as usize,
            elem_size as usize,
            RegionKind::TableRowBorrow,
            true,
            true,
        );
        host.pending_row_borrows.push(PendingRowBorrow {
            tbl_handle,
            slot: h.slot,
            elem_ty,
            buf,
            shadow_id,
            shadow_epoch,
        });
        if !write_raw_u64(out_ref_ptr, ptr_addr) {
            return err_code(TrapCode::Panic);
        }
        ok()
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

extern "C" fn rt_table_get_at(
    ctx: *mut JitContext,
    tbl_handle: u64,
    dense_idx: u32,
    out_val_ptr: *mut u8,
    out_val_len: u32,
) -> u32 {
    with_host_mut(ctx, |host| {
        if let Err(st) = host.shadow_check_write(out_val_ptr, out_val_len as usize) {
            return st;
        }
        if let Some(buf) = host.read_buffer(tbl_handle) {
            return buf.read(dense_idx, out_val_ptr, out_val_len).map_or_else(err_code, |()| ok());
        }
        if let Err(code) = host.flush_table_borrows(Some(tbl_handle)) {
            return err_code(code);
        }
        let Some(tbl) = host.tables.get(&tbl_handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        let val = match tbl.instance.get_at(dense_idx) {
            Ok(v) => v,
            Err(code) => {
                let tid = tbl.instance.table_id;
                let len = tbl.instance.len();
                record_table_trap_ops(host, tid, len, 0, None, Some(dense_idx as u64), code);
                return err_code(code);
            }
        };
        let elem_ty = tbl.elem_ty.clone();
        let module = Arc::clone(&host.module);
        let mut new_nested = Vec::new();
        let mut next_id = host.next_table_handle;
        let mut new_nested_cols = Vec::new();
        let mut next_col_id = host.next_columns_handle;
        let res = with_bytes_mut(out_val_ptr, out_val_len as usize, |dst| {
            marshal_value_with_cols(
                &module,
                &elem_ty,
                &val,
                dst,
                &mut |t| {
                    let (_, _, nt_ty) = table_elem_ty_for_id(&module, t.table_id)?;
                    let nid = next_id;
                    next_id += 1;
                    new_nested.push((nid, t.clone(), nt_ty));
                    Ok(nid)
                },
                &mut |et, c| {
                    let cid = next_col_id;
                    next_col_id += 1;
                    new_nested_cols.push((cid, c.clone(), et.clone()));
                    Ok(cid)
                },
            )
        });
        match res {
            Some(Ok(())) => host
                .commit_nested_handles(next_id, new_nested, next_col_id, new_nested_cols)
                .map_or_else(err_code, |()| ok()),
            Some(Err(code)) => err_code(code),
            None => err_code(TrapCode::Panic),
        }
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

extern "C" fn rt_table_handle_at(
    ctx: *mut JitContext,
    tbl_handle: u64,
    dense_idx: u32,
    out_h_ptr: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        if let Err(st) = host.shadow_check_write(out_h_ptr, 12) {
            return st;
        }
        if let Some(buf) = host.read_buffer(tbl_handle) {
            return buf.handle(dense_idx, out_h_ptr).map_or_else(err_code, |()| ok());
        }
        let Some(tbl) = host.tables.get(&tbl_handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        match tbl.instance.handle_at(dense_idx) {
            Ok(h) => {
                if !write_raw_handle(out_h_ptr, h) {
                    return err_code(TrapCode::Panic);
                }
                ok()
            }
            Err(code) => {
                let tid = tbl.instance.table_id;
                let len = tbl.instance.len();
                record_table_trap_ops(host, tid, len, 0, None, Some(dense_idx as u64), code);
                err_code(code)
            }
        }
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

extern "C" fn rt_table_set(
    ctx: *mut JitContext,
    tbl_handle: u64,
    h_ptr: *const u8,
    val_ptr: *const u8,
    val_len: u32,
) -> u32 {
    if let Err(st) = with_host_mut(ctx, |host| {
        host.shadow_check_read(h_ptr, 12)?;
        host.shadow_check_read(val_ptr, val_len as usize)
    })
    .unwrap_or(Ok(()))
    {
        return st;
    }
    let Some(h) = read_raw_handle(h_ptr) else {
        return err_code(TrapCode::Panic);
    };
    with_host_mut(ctx, |host| {
        if let Err(code) = host.flush_table_borrows(Some(tbl_handle)) {
            return err_code(code);
        }
        let Some(elem_ty) = host.tables.get(&tbl_handle).map(|t| t.elem_ty.clone()) else {
            return err_code(TrapCode::StaleHandle);
        };
        let val = match with_bytes(val_ptr, val_len as usize, |b| {
            unmarshal_value_with_cols(
                &host.module,
                &elem_ty,
                b,
                &|id| host.fetch_table(id),
                &|id| host.fetch_columns(id),
            )
        }) {
            Some(Ok(v)) => v,
            Some(Err(code)) => return err_code(code),
            None => return err_code(TrapCode::Panic),
        };
        let Some(tbl) = host.tables.get_mut(&tbl_handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        match tbl.instance.set(h, val) {
            Ok(()) => {
                host.drop_pending_for(tbl_handle, Some(h.slot));
                ok()
            }
            Err(code) => {
                let expected = tbl.instance.slots.get(h.slot as usize).map_or(0, |e| e.gen);
                let tid = tbl.instance.table_id;
                let len = tbl.instance.len();
                record_table_trap_ops(host, tid, len, expected, Some(h), None, code);
                err_code(code)
            }
        }
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

extern "C" fn rt_table_set_at(
    ctx: *mut JitContext,
    tbl_handle: u64,
    dense_idx: u32,
    val_ptr: *const u8,
    val_len: u32,
) -> u32 {
    with_host_mut(ctx, |host| {
        if val_len > 0 {
            if let Err(st) = host.shadow_check_read(val_ptr, val_len as usize) {
                return st;
            }
        }
        if let Some(buf) = host.buffers.get_mut(&tbl_handle) {
            return buf.write(dense_idx, val_ptr, val_len).map_or_else(err_code, |()| ok());
        }
        if let Err(code) = host.flush_table_borrows(Some(tbl_handle)) {
            return err_code(code);
        }
        let Some(elem_ty) = host.tables.get(&tbl_handle).map(|t| t.elem_ty.clone()) else {
            return err_code(TrapCode::StaleHandle);
        };
        let val = match with_bytes(val_ptr, val_len as usize, |b| {
            unmarshal_value_with_cols(
                &host.module,
                &elem_ty,
                b,
                &|id| host.fetch_table(id),
                &|id| host.fetch_columns(id),
            )
        }) {
            Some(Ok(v)) => v,
            Some(Err(code)) => return err_code(code),
            None => return err_code(TrapCode::Panic),
        };
        let Some(tbl) = host.tables.get_mut(&tbl_handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        let slot = tbl.instance.dense_to_slot.get(dense_idx as usize).copied();
        match tbl.instance.set_at(dense_idx, val) {
            Ok(()) => {
                if let Some(s) = slot {
                    host.drop_pending_for(tbl_handle, Some(s));
                }
                ok()
            }
            Err(code) => {
                let tid = tbl.instance.table_id;
                let len = tbl.instance.len();
                record_table_trap_ops(host, tid, len, 0, None, Some(dense_idx as u64), code);
                err_code(code)
            }
        }
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

extern "C" fn rt_table_remove(
    ctx: *mut JitContext,
    tbl_handle: u64,
    h_ptr: *const u8,
    out_bool: *mut u8,
) -> u32 {
    if let Err(st) = with_host_mut(ctx, |host| {
        host.shadow_check_read(h_ptr, 12)?;
        if !out_bool.is_null() {
            host.shadow_check_write(out_bool, 1)?;
        }
        Ok(())
    })
    .unwrap_or(Ok(()))
    {
        return st;
    }
    let Some(h) = read_raw_handle(h_ptr) else {
        return err_code(TrapCode::Panic);
    };
    with_host_mut(ctx, |host| {
        if let Some(buf) = host.buffers.get_mut(&tbl_handle) {
            return buf.remove(h, out_bool, &mut host.shadow, false).map_or_else(err_code, |()| ok());
        }
        if let Err(code) = host.flush_table_borrows(Some(tbl_handle)) {
            return err_code(code);
        }
        let Some(tbl) = host.tables.get_mut(&tbl_handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        match tbl.instance.remove_stable(h) {
            Ok(removed) => {
                if removed {
                    host.drop_pending_for(tbl_handle, Some(h.slot));
                }
                if !out_bool.is_null() && !write_raw_u8(out_bool, u8::from(removed)) {
                    return err_code(TrapCode::Panic);
                }
                ok()
            }
            Err(code) => {
                let expected = tbl.instance.slots.get(h.slot as usize).map_or(0, |e| e.gen);
                let tid = tbl.instance.table_id;
                let len = tbl.instance.len();
                record_table_trap_ops(host, tid, len, expected, Some(h), None, code);
                err_code(code)
            }
        }
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

extern "C" fn rt_table_swap_remove(
    ctx: *mut JitContext,
    tbl_handle: u64,
    h_ptr: *const u8,
    out_bool: *mut u8,
) -> u32 {
    if let Err(st) = with_host_mut(ctx, |host| {
        host.shadow_check_read(h_ptr, 12)?;
        if !out_bool.is_null() {
            host.shadow_check_write(out_bool, 1)?;
        }
        Ok(())
    })
    .unwrap_or(Ok(()))
    {
        return st;
    }
    let Some(h) = read_raw_handle(h_ptr) else {
        return err_code(TrapCode::Panic);
    };
    with_host_mut(ctx, |host| {
        if let Some(buf) = host.buffers.get_mut(&tbl_handle) {
            return buf.remove(h, out_bool, &mut host.shadow, true).map_or_else(err_code, |()| ok());
        }
        if let Err(code) = host.flush_table_borrows(Some(tbl_handle)) {
            return err_code(code);
        }
        let Some(tbl) = host.tables.get_mut(&tbl_handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        match tbl.instance.swap_remove(h) {
            Ok(removed) => {
                if removed {
                    host.drop_pending_for(tbl_handle, Some(h.slot));
                }
                if !out_bool.is_null() && !write_raw_u8(out_bool, u8::from(removed)) {
                    return err_code(TrapCode::Panic);
                }
                ok()
            }
            Err(code) => {
                let expected = tbl.instance.slots.get(h.slot as usize).map_or(0, |e| e.gen);
                let tid = tbl.instance.table_id;
                let len = tbl.instance.len();
                record_table_trap_ops(host, tid, len, expected, Some(h), None, code);
                err_code(code)
            }
        }
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

extern "C" fn rt_table_retain_mut(
    ctx: *mut JitContext,
    tbl_handle: u64,
    callback_id: u32,
    extra_ptr: *const u64,
    extra_len: u32,
) -> u32 {
    if extra_len > 0 {
        let st = with_host_mut(ctx, |host| {
            host.shadow_check_read(extra_ptr.cast::<u8>(), extra_len as usize * 8)
                .err()
                .unwrap_or(0)
        })
        .unwrap_or(0);
        if st != 0 {
            return st;
        }
    }
    let Some(extras) = with_u64_slice(extra_ptr, extra_len as usize, |s| s.to_vec()) else {
        return err_code(TrapCode::Panic);
    };
    let buf_info = with_host_mut(ctx, |host| {
        let buf = host.buffers.get(&tbl_handle)?;
        Some(buf.len)
    })
    .flatten();
    if let Some(orig_len) = buf_info {
        let mut keep = Vec::with_capacity(orig_len as usize);
        let mut cb_args = Vec::with_capacity(1 + extras.len());
        let elem_size = match with_host_mut(ctx, |host| {
            let buf = host.buffers.get(&tbl_handle).ok_or(TrapCode::StaleHandle)?;
            type_size_abi(&host.module, &buf.elem)
                .map(|s| s as usize)
                .map_err(|_| TrapCode::Panic)
        }) {
            Some(Ok(sz)) => sz,
            Some(Err(code)) => return err_code(code),
            None => return err_code(TrapCode::Panic),
        };
        let mut row_buf = with_host_mut(ctx, |host| host.alloc_buf_zeroed(elem_size))
            .unwrap_or_else(|| AlignedBuf::new_zeroed(elem_size));
        for dense_idx in 0..orig_len {
            let rd = with_host_mut(ctx, |host| {
                let buf = host.buffers.get(&tbl_handle).ok_or(TrapCode::StaleHandle)?;
                buf.read(dense_idx, row_buf.as_mut_ptr(), elem_size as u32)
            });
            match rd {
                Some(Ok(())) => {}
                Some(Err(code)) => return err_code(code),
                None => return err_code(TrapCode::Panic),
            }
            let (row_sid, row_epoch) = with_host_mut(ctx, |host| {
                host.shadow.register_heap(
                    row_buf.guard_id(),
                    row_buf.as_mut_ptr() as usize,
                    elem_size,
                    RegionKind::TableRowBorrow,
                    true,
                    true,
                )
            })
            .unwrap_or((0, 0));
            cb_args.clear();
            cb_args.push(row_buf.as_mut_ptr() as u64);
            cb_args.extend_from_slice(&extras);
            let mut ret_byte = [0u8; 1];
            let status = call_dispatch(ctx, callback_id, &cb_args, &mut ret_byte);
            let can_st = with_host_mut(ctx, |host| {
                let st = host.check_buf_canary(&row_buf, row_epoch);
                host.shadow.retire_heap(row_sid, RetireReason::ScopeExit);
                st
            })
            .unwrap_or(0);
            if can_st != 0 {
                return can_st;
            }
            if status != 0 {
                return status;
            }
            let wr = with_host_mut(ctx, |host| {
                let buf = host.buffers.get_mut(&tbl_handle).ok_or(TrapCode::StaleHandle)?;
                buf.write(dense_idx, row_buf.as_bytes().as_ptr(), elem_size as u32)
            });
            match wr {
                Some(Ok(())) => {}
                Some(Err(code)) => return err_code(code),
                None => return err_code(TrapCode::Panic),
            }
            keep.push(ret_byte[0] != 0);
        }
        return with_host_mut(ctx, |host| {
            let Some(buf) = host.buffers.get_mut(&tbl_handle) else {
                return err_code(TrapCode::StaleHandle);
            };
            let discarded = match buf.retain(&host.module, &keep, &mut host.shadow) {
                Ok(discarded) => discarded,
                Err(code) => return err_code(code),
            };
            host.release_collections(discarded, true)
        })
        .unwrap_or_else(|| err_code(TrapCode::Panic));
    }
    let setup = with_host_mut(ctx, |host| {
        host.flush_table_borrows(Some(tbl_handle))?;
        host.drop_pending_for(tbl_handle, None);
        let tbl = host.tables.get(&tbl_handle).ok_or(TrapCode::StaleHandle)?;
        let elem_size = type_size_abi(&host.module, &tbl.elem_ty).map_err(|_| TrapCode::Panic)?;
        Ok((tbl.instance.len(), tbl.elem_ty.clone(), elem_size as usize))
    });
    let (orig_len, elem_ty, elem_size) = match setup {
        Some(Ok(v)) => v,
        Some(Err(code)) => return err_code(code),
        None => return err_code(TrapCode::Panic),
    };

    let mut keep = Vec::with_capacity(orig_len as usize);
    let mut row_buf = with_host_mut(ctx, |host| host.alloc_buf_zeroed(elem_size))
        .unwrap_or_else(|| AlignedBuf::new_zeroed(elem_size));
    let mut cb_args = Vec::with_capacity(1 + extras.len());

    for dense_idx in 0..orig_len {
        let read_res = with_host_mut(ctx, |host| {
            let tbl = host.tables.get(&tbl_handle).ok_or(TrapCode::StaleHandle)?;
            let row = tbl.instance.read_row(dense_idx as usize);
            if elem_size > 0 {
                let module = Arc::clone(&host.module);
                let mut new_nested = Vec::new();
                let mut next_id = host.next_table_handle;
                let mut new_nested_cols = Vec::new();
                let mut next_col_id = host.next_columns_handle;
                marshal_value_with_cols(
                    &module,
                    &elem_ty,
                    &row,
                    row_buf.as_bytes_mut(),
                    &mut |t| {
                        let (_, _, nt_ty) = table_elem_ty_for_id(&module, t.table_id)?;
                        let nid = next_id;
                        next_id += 1;
                        new_nested.push((nid, t.clone(), nt_ty));
                        Ok(nid)
                    },
                    &mut |et, c| {
                        let cid = next_col_id;
                        next_col_id += 1;
                        new_nested_cols.push((cid, c.clone(), et.clone()));
                        Ok(cid)
                    },
                )?;
                host.next_table_handle = next_id;
                host.next_columns_handle = next_col_id;
                for (nid, nt, nt_ty) in new_nested {
                    insert_buffer_tree(
                        &module,
                        nid,
                        nt,
                        nt_ty,
                        &mut host.next_table_handle,
                        &mut host.next_columns_handle,
                        &mut host.buffers,
                        &mut host.tables,
                        &mut host.columns,
                        &mut host.shadow,
                    )?;
                }
                for (cid, nc, n_et) in new_nested_cols {
                    host.columns.insert(cid, HostColumns::new(&module, nc, n_et));
                }
            }
            Ok(())
        });
        match read_res {
            Some(Ok(())) => {}
            Some(Err(code)) => return err_code(code),
            None => return err_code(TrapCode::Panic),
        }

        let (row_sid, row_epoch) = with_host_mut(ctx, |host| {
            host.shadow.register_heap(
                row_buf.guard_id(),
                row_buf.as_mut_ptr() as usize,
                elem_size,
                RegionKind::TableRowBorrow,
                true,
                true,
            )
        })
        .unwrap_or((0, 0));
        cb_args.clear();
        cb_args.push(row_buf.as_mut_ptr() as u64);
        cb_args.extend_from_slice(&extras);
        let mut ret_byte = [0u8; 1];
        let status = call_dispatch(ctx, callback_id, &cb_args, &mut ret_byte);
        let can_st = with_host_mut(ctx, |host| {
            let st = host.check_buf_canary(&row_buf, row_epoch);
            host.shadow.retire_heap(row_sid, RetireReason::ScopeExit);
            st
        })
        .unwrap_or(0);
        if can_st != 0 {
            return can_st;
        }
        if status != 0 {
            return status;
        }

        let write_res = with_host_mut(ctx, |host| {
            let updated = if elem_size == 0 {
                Value::Unit
            } else {
                unmarshal_value_with_cols(
                    &host.module,
                    &elem_ty,
                    row_buf.as_bytes(),
                    &|id| host.fetch_table(id),
                    &|id| host.fetch_columns(id),
                )?
            };
            let tbl = host
                .tables
                .get_mut(&tbl_handle)
                .ok_or(TrapCode::StaleHandle)?;
            tbl.instance.write_row(dense_idx as usize, updated)
        });
        match write_res {
            Some(Ok(())) => {}
            Some(Err(code)) => return err_code(code),
            None => return err_code(TrapCode::Panic),
        }
        keep.push(ret_byte[0] != 0);
    }

    with_host_mut(ctx, |host| {
        let Some(tbl) = host.tables.get_mut(&tbl_handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        tbl.instance.compact_by_mask(&keep);
        ok()
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

extern "C" fn rt_table_pair_mut(
    ctx: *mut JitContext,
    tbl_handle: u64,
    ha_ptr: *const u8,
    hb_ptr: *const u8,
    callback_id: u32,
    extra_ptr: *const u64,
    extra_len: u32,
) -> u32 {
    if let Err(st) = with_host_mut(ctx, |host| {
        host.shadow_check_read(ha_ptr, 12)?;
        host.shadow_check_read(hb_ptr, 12)?;
        host.shadow_check_read(extra_ptr.cast::<u8>(), extra_len as usize * 8)
    })
    .unwrap_or(Ok(()))
    {
        return st;
    }
    let (Some(ha), Some(hb)) = (read_raw_handle(ha_ptr), read_raw_handle(hb_ptr)) else {
        return err_code(TrapCode::Panic);
    };
    let Some(extras) = with_u64_slice(extra_ptr, extra_len as usize, |s| s.to_vec()) else {
        return err_code(TrapCode::Panic);
    };

    let prep = with_host_mut(ctx, |host| {
        host.flush_table_borrows(Some(tbl_handle))?;
        host.drop_pending_for(tbl_handle, None);
        let (da, db, elem_ty, elem_size, ra, rb) = {
            let tbl = host.tables.get(&tbl_handle).ok_or(TrapCode::StaleHandle)?;
            let (da, db) = match tbl.instance.resolve_pair_mut(ha, hb) {
                Ok(pair) => pair,
                Err(code) => {
                    let tid = tbl.instance.table_id;
                    let len = tbl.instance.len();
                    let expected = tbl.instance.slots.get(ha.slot as usize).map_or(0, |e| e.gen);
                    record_table_trap_ops(host, tid, len, expected, Some(ha), None, code);
                    return Err(code);
                }
            };
            let elem_ty = tbl.elem_ty.clone();
            let elem_size =
                type_size_abi(&host.module, &elem_ty).map_err(|_| TrapCode::Panic)? as usize;
            let (ra, rb) = if elem_size > 0 {
                (Some(tbl.instance.read_row(da)), Some(tbl.instance.read_row(db)))
            } else {
                (None, None)
            };
            (da, db, elem_ty, elem_size, ra, rb)
        };
        let mut buf_a = host.alloc_buf_zeroed(elem_size);
        let mut buf_b = host.alloc_buf_zeroed(elem_size);
        if let (Some(ra), Some(rb)) = (ra, rb) {
            let module = Arc::clone(&host.module);
            let mut new_nested = Vec::new();
            let mut next_id = host.next_table_handle;
            let mut new_nested_cols = Vec::new();
            let mut next_col_id = host.next_columns_handle;
            let mut reg_t = |t: &TableInstance| {
                let (_, _, nt_ty) = table_elem_ty_for_id(&module, t.table_id)?;
                let nid = next_id;
                next_id += 1;
                new_nested.push((nid, t.clone(), nt_ty));
                Ok(nid)
            };
            let mut reg_c = |et: &Type, c: &slime_vm::ColumnsInstance| {
                let cid = next_col_id;
                next_col_id += 1;
                new_nested_cols.push((cid, c.clone(), et.clone()));
                Ok(cid)
            };
            marshal_value_with_cols(&module, &elem_ty, &ra, buf_a.as_bytes_mut(), &mut reg_t, &mut reg_c)?;
            marshal_value_with_cols(&module, &elem_ty, &rb, buf_b.as_bytes_mut(), &mut reg_t, &mut reg_c)?;
            host.next_table_handle = next_id;
            host.next_columns_handle = next_col_id;
            for (nid, nt, nt_ty) in new_nested {
                insert_buffer_tree(
                    &module,
                    nid,
                    nt,
                    nt_ty,
                    &mut host.next_table_handle,
                    &mut host.next_columns_handle,
                    &mut host.buffers,
                    &mut host.tables,
                    &mut host.columns,
                    &mut host.shadow,
                )?;
            }
            for (cid, nc, n_et) in new_nested_cols {
                host.columns.insert(cid, HostColumns::new(&module, nc, n_et));
            }
        }
        let (sid_a, ep_a) = host.shadow.register_heap(
            buf_a.guard_id(),
            buf_a.as_mut_ptr() as usize,
            elem_size,
            RegionKind::TableRowBorrow,
            true,
            true,
        );
        let (sid_b, ep_b) = host.shadow.register_heap(
            buf_b.guard_id(),
            buf_b.as_mut_ptr() as usize,
            elem_size,
            RegionKind::TableRowBorrow,
            true,
            true,
        );
        Ok((da, db, elem_ty, elem_size, buf_a, buf_b, sid_a, ep_a, sid_b, ep_b))
    });
    let (da, db, elem_ty, elem_size, mut buf_a, mut buf_b, sid_a, ep_a, sid_b, ep_b) = match prep {
        Some(Ok(v)) => v,
        Some(Err(code)) => return err_code(code),
        None => return err_code(TrapCode::Panic),
    };

    let mut cb_args = Vec::with_capacity(2 + extras.len());
    cb_args.push(buf_a.as_mut_ptr() as u64);
    cb_args.push(buf_b.as_mut_ptr() as u64);
    cb_args.extend_from_slice(&extras);
    let mut ret_dummy = [0u8; 0];
    let status = call_dispatch(ctx, callback_id, &cb_args, &mut ret_dummy);
    let can_st = with_host_mut(ctx, |host| {
        let sa = host.check_buf_canary(&buf_a, ep_a);
        let sb = host.check_buf_canary(&buf_b, ep_b);
        host.shadow.retire_heap_many(&[sid_a, sid_b], RetireReason::ScopeExit);
        if sa != 0 { sa } else { sb }
    })
    .unwrap_or(0);
    if can_st != 0 {
        return can_st;
    }
    if status != 0 {
        return status;
    }

    with_host_mut(ctx, |host| {
        let ua = if elem_size == 0 {
            Value::Unit
        } else {
            match unmarshal_value_with_cols(
                &host.module,
                &elem_ty,
                buf_a.as_bytes(),
                &|id| host.fetch_table(id),
                &|id| host.fetch_columns(id),
            ) {
                Ok(v) => v,
                Err(code) => return err_code(code),
            }
        };
        let ub = if elem_size == 0 {
            Value::Unit
        } else {
            match unmarshal_value_with_cols(
                &host.module,
                &elem_ty,
                buf_b.as_bytes(),
                &|id| host.fetch_table(id),
                &|id| host.fetch_columns(id),
            ) {
                Ok(v) => v,
                Err(code) => return err_code(code),
            }
        };
        let Some(tbl) = host.tables.get_mut(&tbl_handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        if let Err(code) = tbl.instance.write_row(da, ua) {
            return err_code(code);
        }
        if let Err(code) = tbl.instance.write_row(db, ub) {
            return err_code(code);
        }
        ok()
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

extern "C" fn rt_table_for_each_pair_mut(
    ctx: *mut JitContext,
    tbl_handle: u64,
    callback_id: u32,
    extra_ptr: *const u64,
    extra_len: u32,
) -> u32 {
    if extra_len > 0 {
        let st = with_host_mut(ctx, |host| {
            host.shadow_check_read(extra_ptr.cast::<u8>(), extra_len as usize * 8)
                .err()
                .unwrap_or(0)
        })
        .unwrap_or(0);
        if st != 0 {
            return st;
        }
    }
    let Some(extras) = with_u64_slice(extra_ptr, extra_len as usize, |s| s.to_vec()) else {
        return err_code(TrapCode::Panic);
    };
    let setup = with_host_mut(ctx, |host| {
        host.flush_table_borrows(Some(tbl_handle))?;
        host.drop_pending_for(tbl_handle, None);
        let tbl = host.tables.get(&tbl_handle).ok_or(TrapCode::StaleHandle)?;
        let elem_size = type_size_abi(&host.module, &tbl.elem_ty).map_err(|_| TrapCode::Panic)?;
        Ok((tbl.instance.len(), tbl.elem_ty.clone(), elem_size as usize))
    });
    let (len, elem_ty, elem_size) = match setup {
        Some(Ok(v)) => v,
        Some(Err(code)) => return err_code(code),
        None => return err_code(TrapCode::Panic),
    };

    let (mut buf_a, mut buf_b) = with_host_mut(ctx, |host| {
        (host.alloc_buf_zeroed(elem_size), host.alloc_buf_zeroed(elem_size))
    })
    .unwrap_or_else(|| (AlignedBuf::new_zeroed(elem_size), AlignedBuf::new_zeroed(elem_size)));
    let mut cb_args = Vec::with_capacity(2 + extras.len());

    for i in 0..len {
        for j in (i + 1)..len {
            let read_res = with_host_mut(ctx, |host| {
                let tbl = host.tables.get(&tbl_handle).ok_or(TrapCode::StaleHandle)?;
                if elem_size > 0 {
                    let ra = tbl.instance.read_row(i as usize);
                    let rb = tbl.instance.read_row(j as usize);
                    let module = Arc::clone(&host.module);
                    let mut new_nested = Vec::new();
                    let mut next_id = host.next_table_handle;
                    let mut new_nested_cols = Vec::new();
                    let mut next_col_id = host.next_columns_handle;
                    let mut reg_t = |t: &TableInstance| {
                        let (_, _, nt_ty) = table_elem_ty_for_id(&module, t.table_id)?;
                        let nid = next_id;
                        next_id += 1;
                        new_nested.push((nid, t.clone(), nt_ty));
                        Ok(nid)
                    };
                    let mut reg_c = |et: &Type, c: &slime_vm::ColumnsInstance| {
                        let cid = next_col_id;
                        next_col_id += 1;
                        new_nested_cols.push((cid, c.clone(), et.clone()));
                        Ok(cid)
                    };
                    marshal_value_with_cols(&module, &elem_ty, &ra, buf_a.as_bytes_mut(), &mut reg_t, &mut reg_c)?;
                    marshal_value_with_cols(&module, &elem_ty, &rb, buf_b.as_bytes_mut(), &mut reg_t, &mut reg_c)?;
                    host.next_table_handle = next_id;
                    host.next_columns_handle = next_col_id;
                    for (nid, nt, nt_ty) in new_nested {
                        insert_buffer_tree(
                            &module,
                            nid,
                            nt,
                            nt_ty,
                            &mut host.next_table_handle,
                            &mut host.next_columns_handle,
                            &mut host.buffers,
                            &mut host.tables,
                            &mut host.columns,
                            &mut host.shadow,
                        )?;
                    }
                    for (cid, nc, n_et) in new_nested_cols {
                        host.columns.insert(cid, HostColumns::new(&module, nc, n_et));
                    }
                }
                Ok(())
            });
            match read_res {
                Some(Ok(())) => {}
                Some(Err(code)) => return err_code(code),
                None => return err_code(TrapCode::Panic),
            }

            let (sid_a, ep_a, sid_b, ep_b) = with_host_mut(ctx, |host| {
                let (sa, ea) = host.shadow.register_heap(
                    buf_a.guard_id(),
                    buf_a.as_mut_ptr() as usize,
                    elem_size,
                    RegionKind::TableRowBorrow,
                    true,
                    true,
                );
                let (sb, eb) = host.shadow.register_heap(
                    buf_b.guard_id(),
                    buf_b.as_mut_ptr() as usize,
                    elem_size,
                    RegionKind::TableRowBorrow,
                    true,
                    true,
                );
                (sa, ea, sb, eb)
            })
            .unwrap_or((0, 0, 0, 0));
            cb_args.clear();
            cb_args.push(buf_a.as_mut_ptr() as u64);
            cb_args.push(buf_b.as_mut_ptr() as u64);
            cb_args.extend_from_slice(&extras);
            let mut ret_dummy = [0u8; 0];
            let status = call_dispatch(ctx, callback_id, &cb_args, &mut ret_dummy);
            let can_st = with_host_mut(ctx, |host| {
                let sa = host.check_buf_canary(&buf_a, ep_a);
                let sb = host.check_buf_canary(&buf_b, ep_b);
                host.shadow.retire_heap_many(&[sid_a, sid_b], RetireReason::ScopeExit);
                if sa != 0 { sa } else { sb }
            })
            .unwrap_or(0);
            if can_st != 0 {
                return can_st;
            }
            if status != 0 {
                return status;
            }

            let write_res = with_host_mut(ctx, |host| {
                let ua = if elem_size == 0 {
                    Value::Unit
                } else {
                    unmarshal_value_with_cols(
                        &host.module,
                        &elem_ty,
                        buf_a.as_bytes(),
                        &|id| host.fetch_table(id),
                        &|id| host.fetch_columns(id),
                    )?
                };
                let ub = if elem_size == 0 {
                    Value::Unit
                } else {
                    unmarshal_value_with_cols(
                        &host.module,
                        &elem_ty,
                        buf_b.as_bytes(),
                        &|id| host.fetch_table(id),
                        &|id| host.fetch_columns(id),
                    )?
                };
                let tbl = host
                    .tables
                    .get_mut(&tbl_handle)
                    .ok_or(TrapCode::StaleHandle)?;
                tbl.instance.write_row(i as usize, ua)?;
                tbl.instance.write_row(j as usize, ub)
            });
            match write_res {
                Some(Ok(())) => {}
                Some(Err(code)) => return err_code(code),
                None => return err_code(TrapCode::Panic),
            }
        }
    }
    ok()
}

#[allow(clippy::too_many_arguments)]
extern "C" fn rt_capability_call(
    ctx: *mut JitContext,
    cap_ptr: *const u8,
    cap_len: u32,
    method_ptr: *const u8,
    method_len: u32,
    arg_types_ptr: *const u32,
    arg_vals_ptr: *const u64,
    arg_count: u32,
    ret_type_idx: u32,
    out_ptr: *mut u8,
    out_len: u32,
) -> u32 {
    if arg_count > 0 {
        let st = with_host_mut(ctx, |host| {
            host.shadow_check_read(arg_vals_ptr.cast::<u8>(), arg_count as usize * 8)
                .err()
                .unwrap_or(0)
        })
        .unwrap_or(0);
        if st != 0 {
            return st;
        }
    }
    let Some(cap) = with_str(cap_ptr, cap_len as usize, str::to_string) else {
        return err_code(TrapCode::Panic);
    };
    let Some(method) = with_str(method_ptr, method_len as usize, str::to_string) else {
        return err_code(TrapCode::Panic);
    };
    let Some(arg_type_ids) = with_u32_slice(arg_types_ptr, arg_count as usize, |s| s.to_vec()) else {
        return err_code(TrapCode::Panic);
    };
    let Some(arg_raws) = with_u64_slice(arg_vals_ptr, arg_count as usize, |s| s.to_vec()) else {
        return err_code(TrapCode::Panic);
    };

    with_host_mut(ctx, |host| {
        let mut vals = Vec::with_capacity(arg_count as usize);
        let mut slice_ptrs: Vec<Option<(*mut u8, usize, usize)>> = Vec::with_capacity(arg_count as usize);
        for (&tid, &raw) in arg_type_ids.iter().zip(arg_raws.iter()) {
            let Some(ty) = host.read_type(tid as usize).cloned() else {
                return err_code(TrapCode::Panic);
            };
            let mut sptr = None;
            let v = match ty {
                Type::Unit => Value::Unit,
                Type::Bool => Value::Bool(raw != 0),
                Type::I32 => Value::I32(raw as u32 as i32),
                Type::U32 => Value::U32(raw as u32),
                Type::I64 => Value::I64(raw as i64),
                Type::U64 => Value::U64(raw),
                Type::F32 => Value::F32(f32::from_bits(raw as u32)),
                Type::F64 => Value::F64(f64::from_bits(raw)),
                Type::Func(_) => Value::Func(slime_mir::FuncId(raw as u32)),
                Type::Slice { ref elem, .. } => {
                    let stride = array_elem_stride(&host.module, elem).unwrap_or(1) as usize;
                    if let Err(st) = host.shadow_check_read(raw as *const u8, 16) {
                        return st;
                    }
                    let hdr = read_arg_bytes(raw as *const u8, 16, |b| {
                        let ptr = u64::from_ne_bytes(b[0..8].try_into().unwrap_or([0; 8])) as usize;
                        let len = u64::from_ne_bytes(b[8..16].try_into().unwrap_or([0; 8])) as usize;
                        (ptr, len)
                    });
                    let Some((data_ptr, len)) = hdr else {
                        return err_code(TrapCode::Panic);
                    };
                    let byte_len = len.saturating_mul(stride);
                    if byte_len > 0 {
                        if let Err(st) = host.shadow_check_read(data_ptr as *const u8, byte_len) {
                            return st;
                        }
                    }
                    let Some(raw_bytes) = read_arg_bytes(data_ptr as *const u8, byte_len, |b| b.to_vec()) else {
                        return err_code(TrapCode::Panic);
                    };
                    sptr = Some((data_ptr as *mut u8, len, stride));
                    let elems = (0..len)
                        .map(|i| {
                            let off = i * stride;
                            let v = if stride >= 4 {
                                u32::from_ne_bytes(raw_bytes[off..off + 4].try_into().unwrap_or([0; 4]))
                            } else {
                                u32::from(raw_bytes[off])
                            };
                            Value::U32(v)
                        })
                        .collect();
                    Value::Array(elems)
                }
                Type::Columns(_) => {
                    let Some(cols) = host.fetch_columns(raw) else {
                        return err_code(TrapCode::StaleHandle);
                    };
                    Value::Columns(cols)
                }
                _ => {
                    let Ok(sz) = type_size_abi(&host.module, &ty) else {
                        return err_code(TrapCode::Panic);
                    };
                    if let Err(st) = host.shadow_check_read(raw as *const u8, sz as usize) {
                        return st;
                    }
                    let decoded = read_arg_bytes(raw as *const u8, sz as usize, |b| {
                        unmarshal_value_with_cols(
                            &host.module,
                            &ty,
                            b,
                            &|id| host.fetch_table(id),
                            &|id| host.fetch_columns(id),
                        )
                    });
                    match decoded {
                        Some(Ok(v)) => v,
                        Some(Err(code)) => return err_code(code),
                        None => return err_code(TrapCode::Panic),
                    }
                }
            };
            slice_ptrs.push(sptr);
            vals.push(v);
        }

        let read_wb = if (cap == "Fs" && method == "file_read")
            || (cap == "Net" && method == "tcpstream_read")
            || (cap == "Tls" && method == "tlsstream_read")
        {
            slice_ptrs.get(1).copied().flatten()
        } else {
            None
        };
        let (call_method, call_vals): (&str, Vec<Value>) = if let Some((_, cap_len, _)) = read_wb {
            let mut cv = vec![vals[0].clone(), Value::U64(cap_len as u64)];
            if cap == "Net" {
                if let Some(dl) = vals.get(2) {
                    cv.push(dl.clone());
                }
            }
            let mname = match cap.as_str() {
                "Fs" => "file_read_into",
                "Net" => "tcpstream_read_into",
                _ => "tlsstream_read_into",
            };
            (mname, cv)
        } else {
            (method.as_str(), vals)
        };

        let net_dl_idx = if host.fiber.is_some() && cap == "Net" {
            match call_method {
                "tcplistener_accept" | "tcp_connect" => Some(1),
                "tcpstream_read_into" | "tcpstream_write" => Some(2),
                _ => None,
            }
        } else {
            None
        };
        let call_res = if let Some(dl_idx) = net_dl_idx {
            let orig_dl = match call_vals.get(dl_idx) {
                Some(Value::U64(dl)) => *dl,
                _ => 0,
            };
            if orig_dl == 0 {
                host.caps_slot
                    .call_provider(|caps| caps.call(&cap, call_method, &call_vals))
            } else {
                // Poll with deadline 0 so worker threads never hold `caps_slot`'s mutex
                // across blocking `accept`/`connect`/`read`/`write` waits (prevents deadlock).
                let mut poll_vals = call_vals;
                poll_vals[dl_idx] = Value::U64(0);
                loop {
                    let res = host
                        .caps_slot
                        .call_provider(|caps| caps.call(&cap, call_method, &poll_vals));
                    let is_would_block = matches!(
                        res,
                        Some(Ok(Value::Enum { variant: 1, ref payload, .. }))
                            if payload.first() == Some(&Value::U32(4))
                    );
                    if !is_would_block {
                        break res;
                    }
                    if host.task_cancelled() {
                        break Some(Ok(Value::Enum {
                            id: slime_mir::EnumId(0),
                            variant: 1,
                            payload: vec![Value::U32(11)],
                        }));
                    }
                    if orig_dl != u64::MAX {
                        let now = match host
                            .caps_slot
                            .call_provider(|caps| caps.call("Clock", "now_ns", &[]))
                        {
                            Some(Ok(Value::U64(t))) => t,
                            _ => break res,
                        };
                        if now >= orig_dl {
                            break Some(Ok(Value::Enum {
                                id: slime_mir::EnumId(0),
                                variant: 1,
                                payload: vec![Value::U32(11)],
                            }));
                        }
                        let rem = orig_dl - now;
                        std::thread::sleep(std::time::Duration::from_nanos(rem.min(1_000_000)));
                    } else {
                        std::thread::sleep(std::time::Duration::from_millis(1));
                    }
                }
            }
        } else {
            host.caps_slot
                .call_provider(|caps| caps.call(&cap, call_method, &call_vals))
        };
        let mut val = match call_res {
            Some(Ok(v)) => v,
            Some(Err(code)) => {
                host.record_rt_trap_ops(
                    TrapOperandKind::None,
                    0,
                    0,
                    Some(format!("capability call `{cap}.{method}` failed")),
                );
                return err_code(code);
            }
            None => {
                host.record_rt_trap_ops(
                    TrapOperandKind::None,
                    0,
                    0,
                    Some(format!("capability call `{cap}.{method}` failed")),
                );
                return err_code(TrapCode::MissingCapability);
            }
        };

        if let Some((buf_ptr, cap_len, stride)) = read_wb {
            if let Value::Enum { id, variant: 0, ref payload } = val {
                let bytes: Vec<u8> = match payload.first() {
                    Some(Value::Array(items)) => items
                        .iter()
                        .filter_map(|v| match v {
                            Value::U32(b) => Some(*b as u8),
                            _ => None,
                        })
                        .collect(),
                    _ => Vec::new(),
                };
                let n = bytes.len().min(cap_len);
                let byte_n = n.saturating_mul(stride);
                if byte_n > 0 {
                    if let Err(st) = host.shadow_check_write(buf_ptr, byte_n) {
                        return st;
                    }
                    if with_bytes_mut(buf_ptr, byte_n, |dst| {
                        if stride >= 4 {
                            for (i, &b) in bytes[..n].iter().enumerate() {
                                dst[i * stride..i * stride + 4].copy_from_slice(&u32::from(b).to_ne_bytes());
                            }
                        } else {
                            dst[..n].copy_from_slice(&bytes[..n]);
                        }
                    }).is_none() {
                        return err_code(TrapCode::Panic);
                    }
                }
                val = Value::Enum { id, variant: 0, payload: vec![Value::U64(n as u64)] };
            }
        }

        if ret_type_idx != u32::MAX {
            if let Err(st) = host.shadow_check_write(out_ptr, out_len as usize) {
                return st;
            }
            let Some(ret_ty) = host.read_type(ret_type_idx as usize).cloned() else {
                return err_code(TrapCode::Panic);
            };
            slime_vm::normalize_cap_value(&host.module, &ret_ty, &mut val);
            let module = Arc::clone(&host.module);
            let mut new_tables = Vec::new();
            let mut new_cols = Vec::new();
            let mut next_id = host.next_table_handle;
            let mut next_col_id = host.next_columns_handle;
            let marshalled = with_bytes_mut(out_ptr, out_len as usize, |dst| {
                marshal_value_with_cols(
                    &module,
                    &ret_ty,
                    &val,
                    dst,
                    &mut |tbl| {
                        let (_, _, nt_ty) = table_elem_ty_for_id(&module, tbl.table_id)?;
                        let id = next_id;
                        next_id += 1;
                        new_tables.push((id, tbl.clone(), nt_ty));
                        Ok(id)
                    },
                    &mut |elem_ty, cols| {
                        let id = next_col_id;
                        next_col_id += 1;
                        new_cols.push((id, cols.clone(), elem_ty.clone()));
                        Ok(id)
                    },
                )
            });
            let res = match marshalled {
                Some(Ok(())) => host.commit_nested_handles(next_id, new_tables, next_col_id, new_cols),
                Some(Err(code)) => Err(code),
                None => Err(TrapCode::Panic),
            };
            if let Err(code) = res {
                return err_code(code);
            }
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

extern "C" fn rt_print_empty(ctx: *mut JitContext) -> u32 {
    with_host_mut(ctx, |host| {
        host.stdout.push('\n');
        0
    })
    .unwrap_or(1)
}

extern "C" fn rt_print_str(
    ctx: *mut JitContext,
    ptr: *const u8,
    len: i64,
    newline: u32,
) -> u32 {
    with_host_mut(ctx, |host| {
        let count = len.max(0) as usize;
        let byte_len = count.saturating_mul(4);
        if count > 0 {
            if let Err(st) = host.shadow_check_read(ptr, byte_len) {
                return st;
            }
            let ok = with_bytes(ptr, byte_len, |raw| {
                let mut bytes = Vec::with_capacity(count);
                for &chunk in raw.as_chunks::<4>().0 {
                    bytes.push(u32::from_ne_bytes(chunk) as u8);
                }
                host.stdout.push_str(&String::from_utf8_lossy(&bytes));
            });
            if ok.is_none() {
                return TrapCode::Panic as u32;
            }
        }
        if newline != 0 {
            host.stdout.push('\n');
        }
        0
    })
    .unwrap_or(1)
}

extern "C" fn rt_print_string(
    ctx: *mut JitContext,
    tbl_handle: u64,
    newline: u32,
) -> u32 {
    with_host_mut(ctx, |host| {
        let Some(buf) = host.read_buffer(tbl_handle) else {
            return TrapCode::WrongTable as u32;
        };
        let used = buf.len as usize * 4;
        let raw = &buf.data.as_bytes()[..used];
        let mut bytes = Vec::with_capacity(buf.len as usize);
        for &chunk in raw.as_chunks::<4>().0 {
            bytes.push(u32::from_ne_bytes(chunk) as u8);
        }
        host.stdout.push_str(&String::from_utf8_lossy(&bytes));
        if newline != 0 {
            host.stdout.push('\n');
        }
        0
    })
    .unwrap_or(1)
}

extern "C" fn rt_print_bool(ctx: *mut JitContext, val: u32, newline: u32) -> u32 {
    with_host_mut(ctx, |host| {
        host.stdout.push_str(if val != 0 { "true" } else { "false" });
        if newline != 0 {
            host.stdout.push('\n');
        }
        0
    })
    .unwrap_or(1)
}

extern "C" fn rt_print_signed(ctx: *mut JitContext, val: i64, newline: u32) -> u32 {
    use std::fmt::Write as _;
    with_host_mut(ctx, |host| {
        let _ = write!(host.stdout, "{val}");
        if newline != 0 {
            host.stdout.push('\n');
        }
        0
    })
    .unwrap_or(1)
}

extern "C" fn rt_print_unsigned(ctx: *mut JitContext, val: u64, newline: u32) -> u32 {
    use std::fmt::Write as _;
    with_host_mut(ctx, |host| {
        let _ = write!(host.stdout, "{val}");
        if newline != 0 {
            host.stdout.push('\n');
        }
        0
    })
    .unwrap_or(1)
}

extern "C" fn rt_print_f32(ctx: *mut JitContext, val: f32, newline: u32) -> u32 {
    use std::fmt::Write as _;
    with_host_mut(ctx, |host| {
        let _ = write!(host.stdout, "{val}");
        if newline != 0 {
            host.stdout.push('\n');
        }
        0
    })
    .unwrap_or(1)
}

extern "C" fn rt_print_f64(ctx: *mut JitContext, val: f64, newline: u32) -> u32 {
    use std::fmt::Write as _;
    with_host_mut(ctx, |host| {
        let _ = write!(host.stdout, "{val}");
        if newline != 0 {
            host.stdout.push('\n');
        }
        0
    })
    .unwrap_or(1)
}

extern "C" fn rt_mark_tainted(ctx: *mut JitContext) -> u32 {
    with_host_mut(ctx, |host| {
        host.boundary_tainted = true;
        0
    })
    .unwrap_or(TrapCode::Panic as u32)
}

extern "C" fn rt_shared_new(
    ctx: *mut JitContext,
    src_ptr: *const u8,
    byte_len: u32,
    _align: u32,
    out_handle_ptr: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        let n = byte_len as usize;
        let mut buf = AlignedBuf::new_zeroed(n);
        if n > 0 {
            let copied = with_bytes(src_ptr, n, |src| {
                buf.as_bytes_mut()[..n].copy_from_slice(src);
            });
            if copied.is_none() {
                return TrapCode::Panic as u32;
            }
        }
        let id = host.sync.next_shared_id.fetch_add(1, Ordering::Relaxed);
        host.alloc_count += 1;
        host.sync
            .shared_cells
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, (Arc::new(AtomicU64::new(1)), buf));
        if write_raw_u64(out_handle_ptr, id) {
            0
        } else {
            TrapCode::Panic as u32
        }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

extern "C" fn rt_shared_clone(
    ctx: *mut JitContext,
    handle: u64,
    out_handle_ptr: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        let cells = host.sync.shared_cells.lock().unwrap_or_else(|e| e.into_inner());
        let Some((rc, _)) = cells.get(&handle) else {
            return TrapCode::StaleHandle as u32;
        };
        rc.fetch_add(1, Ordering::Relaxed);
        drop(cells);
        if write_raw_u64(out_handle_ptr, handle) {
            0
        } else {
            TrapCode::Panic as u32
        }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

extern "C" fn rt_shared_get(
    ctx: *mut JitContext,
    handle: u64,
    out_ptr: *mut u8,
    byte_len: u32,
) -> u32 {
    with_host_mut(ctx, |host| {
        let cells = host.sync.shared_cells.lock().unwrap_or_else(|e| e.into_inner());
        let Some((_, buf)) = cells.get(&handle) else {
            return TrapCode::StaleHandle as u32;
        };
        let n = byte_len as usize;
        if n == 0 {
            return 0;
        }
        if n > buf.as_bytes().len() {
            return TrapCode::OutOfBounds as u32;
        }
        if with_bytes_mut(out_ptr, n, |dst| {
            dst.copy_from_slice(&buf.as_bytes()[..n]);
        })
        .is_some()
        {
            0
        } else {
            TrapCode::Panic as u32
        }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

extern "C" fn rt_shared_rc(ctx: *mut JitContext, handle: u64, out_rc_ptr: *mut u8) -> u32 {
    with_host_mut(ctx, |host| {
        let rc = host
            .sync
            .shared_cells
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&handle)
            .map_or(0, |(c, _)| c.load(Ordering::Acquire));
        if write_raw_u64(out_rc_ptr, rc) {
            0
        } else {
            TrapCode::Panic as u32
        }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

extern "C" fn rt_shared_drop_take(
    ctx: *mut JitContext,
    handle: u64,
    out_payload_ptr: *mut u8,
    byte_len: u32,
    out_is_last_ptr: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        let removed = {
            let mut cells = host.sync.shared_cells.lock().unwrap_or_else(|e| e.into_inner());
            let Some((rc, _)) = cells.get(&handle) else {
                return TrapCode::StaleHandle as u32;
            };
            if rc.fetch_sub(1, Ordering::AcqRel) == 1 {
                cells.remove(&handle).map(|(_, buf)| buf)
            } else {
                None
            }
        };
        if let Some(buf) = removed {
            let n = byte_len as usize;
            if n > buf.as_bytes().len() {
                return TrapCode::OutOfBounds as u32;
            }
            if n > 0
                && with_bytes_mut(out_payload_ptr, n, |dst| {
                    dst.copy_from_slice(&buf.as_bytes()[..n]);
                })
                .is_none()
            {
                return TrapCode::Panic as u32;
            }
            host.free_count += 1;
            host.drop_count += 1;
            if write_raw_u32(out_is_last_ptr, 1) {
                0
            } else {
                TrapCode::Panic as u32
            }
        } else if write_raw_u32(out_is_last_ptr, 0) {
            0
        } else {
            TrapCode::Panic as u32
        }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

extern "C" fn rt_fat_alloc(
    ctx: *mut JitContext,
    src_ptr: *const u8,
    byte_len: u32,
    _vtable_id: u32,
    out_data_id_ptr: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        let n = byte_len as usize;
        let mut buf = AlignedBuf::new_zeroed(n);
        if n > 0 {
            let copied = with_bytes(src_ptr, n, |src| {
                buf.as_bytes_mut()[..n].copy_from_slice(src);
            });
            if copied.is_none() {
                return TrapCode::Panic as u32;
            }
        }
        let id = host.next_fat_id;
        host.next_fat_id += 1;
        host.alloc_count += 1;
        let (sid, _) = host.shadow.register_heap(
            None,
            buf.as_mut_ptr() as usize,
            n,
            RegionKind::HeapCell,
            true,
            true,
        );
        host.fat_cells.insert(id, (buf, sid));
        if write_raw_u64(out_data_id_ptr, id) {
            0
        } else {
            TrapCode::Panic as u32
        }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

extern "C" fn rt_fat_resolve(
    ctx: *mut JitContext,
    data_id: u64,
    owned: u32,
    out_ptr: *mut u8,
) -> u32 {
    if owned == 0 {
        return if write_raw_u64(out_ptr, data_id) {
            0
        } else {
            TrapCode::Panic as u32
        };
    }
    with_host_mut(ctx, |host| {
        let Some((buf, _)) = host.fat_cells.get_mut(&data_id) else {
            return TrapCode::StaleHandle as u32;
        };
        let ptr_val = buf.as_mut_ptr() as usize as u64;
        if write_raw_u64(out_ptr, ptr_val) {
            0
        } else {
            TrapCode::Panic as u32
        }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

extern "C" fn rt_fat_free(ctx: *mut JitContext, data_id: u64, owned: u32) -> u32 {
    if owned == 0 {
        return 0;
    }
    with_host_mut(ctx, |host| {
        let Some((_, sid)) = host.fat_cells.remove(&data_id) else {
            return TrapCode::StaleHandle as u32;
        };
        if sid != 0 {
            host.shadow.retire_heap(sid, RetireReason::Freed);
        }
        host.free_count += 1;
        host.drop_count += 1;
        0
    })
    .unwrap_or(TrapCode::Panic as u32)
}

extern "C" fn rt_extern_pack_slice(
    ctx: *mut JitContext,
    slice_hdr: *const u8,
    narrow_bits: u32,
    out_id_ptr: *mut u8,
    out_ptr: *mut u8,
) -> u32 {
    with_host_mut(ctx, |host| {
        let Some((base_addr, count)) = read_slice_header(slice_hdr) else {
            return TrapCode::Panic as u32;
        };
        let bytes_per_elem = match narrow_bits {
            8 => 1usize,
            16 => 2usize,
            _ => return TrapCode::Panic as u32,
        };
        let packed_len = match count.checked_mul(bytes_per_elem) {
            Some(n) => n,
            None => return TrapCode::IntegerOverflow as u32,
        };
        let mut buf = AlignedBuf::new_zeroed(packed_len);
        if count > 0 {
            let wide_len = match count.checked_mul(4) {
                Some(n) => n,
                None => return TrapCode::IntegerOverflow as u32,
            };
            let ok = with_bytes(base_addr as *const u8, wide_len, |raw| {
                let dst = buf.as_bytes_mut();
                for (i, chunk) in raw.chunks_exact(4).enumerate() {
                    let word = u32::from_ne_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                    if narrow_bits == 8 {
                        dst[i] = word as u8;
                    } else {
                        let le = (word as u16).to_le_bytes();
                        dst[i * 2] = le[0];
                        dst[i * 2 + 1] = le[1];
                    }
                }
            });
            if ok.is_none() {
                return TrapCode::OutOfBounds as u32;
            }
        }
        let ptr_val = buf.as_mut_ptr() as usize as u64;
        let id = host.next_extern_scratch_id;
        host.next_extern_scratch_id = id.wrapping_add(1).max(1);
        host.extern_scratch.insert(id, buf);
        if write_raw_u64(out_id_ptr, id) && write_raw_u64(out_ptr, ptr_val) {
            0
        } else {
            host.extern_scratch.remove(&id);
            TrapCode::Panic as u32
        }
    })
    .unwrap_or(TrapCode::Panic as u32)
}

extern "C" fn rt_extern_unpack_slice(
    ctx: *mut JitContext,
    scratch_id: u64,
    slice_hdr: *const u8,
    narrow_bits: u32,
    writeback: u32,
    signed: u32,
) -> u32 {
    with_host_mut(ctx, |host| {
        let Some(buf) = host.extern_scratch.remove(&scratch_id) else {
            return TrapCode::StaleHandle as u32;
        };
        if writeback == 0 {
            return 0;
        }
        let bytes_per_elem = match narrow_bits {
            8 => 1usize,
            16 => 2usize,
            _ => return TrapCode::Panic as u32,
        };
        let Some((base_addr, count)) = read_slice_header(slice_hdr) else {
            return TrapCode::Panic as u32;
        };
        if count > 0 {
            let Some(packed_len) = count.checked_mul(bytes_per_elem) else {
                return TrapCode::IntegerOverflow as u32;
            };
            let Some(wide_len) = count.checked_mul(4) else {
                return TrapCode::IntegerOverflow as u32;
            };
            let src = buf.as_bytes();
            if src.len() < packed_len {
                return TrapCode::OutOfBounds as u32;
            }
            let ok = with_bytes_mut(base_addr as *mut u8, wide_len, |dst| {
                for (i, chunk) in dst.chunks_exact_mut(4).enumerate() {
                    let word = match (narrow_bits, signed != 0) {
                        (8, false) => u32::from(src[i]),
                        (8, true) => src[i] as i8 as i32 as u32,
                        (16, false) => u32::from(u16::from_le_bytes([src[i * 2], src[i * 2 + 1]])),
                        (16, true) => i16::from_le_bytes([src[i * 2], src[i * 2 + 1]]) as i32 as u32,
                        _ => unreachable!("narrow_bits validated as 8 or 16"),
                    };
                    chunk.copy_from_slice(&word.to_ne_bytes());
                }
            });
            if ok.is_none() {
                return TrapCode::OutOfBounds as u32;
            }
        }
        0
    })
    .unwrap_or(TrapCode::Panic as u32)
}

fn read_slice_header(slice_hdr: *const u8) -> Option<(usize, usize)> {
    with_bytes(slice_hdr, crate::NATIVE_SLICE_SIZE as usize, |raw| {
        let p_off = crate::NATIVE_SLICE_PTR_OFF as usize;
        let l_off = crate::NATIVE_SLICE_LEN_OFF as usize;
        let base = u64::from_ne_bytes(raw[p_off..p_off + 8].try_into().ok()?) as usize;
        let len = u64::from_ne_bytes(raw[l_off..l_off + 8].try_into().ok()?) as usize;
        Some((base, len))
    })
    .flatten()
}
