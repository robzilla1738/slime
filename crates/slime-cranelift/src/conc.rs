//! Safe-Rust T12b concurrency runtime backing `AtomicU64`, `AtomicBool`, bounded MPMC
//! `Chan<T>`, fair ticket `Lock<T>`, structured `TaskScope` (`slime-tasks`), and
//! deterministic binary chunk-tree `ParForReduce` (`slime-tasks::par_for_reduce`).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use slime_io::IoErrorKind;
use slime_mir::{FuncId, Module, TrapCode, TrapOperandKind};
use slime_tasks::{
    monotonic_now_ns, par_for_reduce, Chan, Lock, RecvState, RecvWaitState, ScheduleMode,
    SendOwnedResult, SendWaitOutcome, SendWaitState, TaskId, TaskPool, TaskPoll, TaskScope,
};
use slime_vm::Value;

#[cfg(unix)]
use crate::net_wait::{WaitHandle, WaitOutcome};

pub(super) struct WaitNotify {
    mu: Mutex<u64>,
    cv: Condvar,
    net_waiters: Mutex<Vec<TaskId>>,
    #[cfg(unix)]
    blocking_waiters: Mutex<Vec<WaitHandle>>,
    pool_wake: Option<slime_tasks::sync::WakeFn>,
}

impl WaitNotify {
    fn for_pool(pool: &TaskPool) -> (Arc<Self>, slime_tasks::sync::WakeFn) {
        let pool_wake = pool.wake_callback();
        let notify = Arc::new(Self {
            mu: Mutex::new(0),
            cv: Condvar::new(),
            net_waiters: Mutex::new(Vec::new()),
            #[cfg(unix)]
            blocking_waiters: Mutex::new(Vec::new()),
            pool_wake: Some(Arc::clone(&pool_wake)),
        });
        let waiter = Arc::clone(&notify);
        let wake_for_chan = Arc::clone(&pool_wake);
        (notify, Arc::new(move |task| {
            wake_for_chan(task);
            waiter.notify();
        }))
    }

    fn gen(&self) -> u64 {
        *self.mu.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn notify(&self) {
        {
            let mut g = self.mu.lock().unwrap_or_else(|e| e.into_inner());
            *g = g.wrapping_add(1);
            self.cv.notify_all();
        }
        if let Some(pool_wake) = &self.pool_wake {
            let waiting = self
                .net_waiters
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            for task in waiting {
                pool_wake(task);
            }
        }
        #[cfg(unix)]
        {
            let blocking = self.blocking_waiters.lock().unwrap_or_else(|e| e.into_inner()).clone();
            for wait in blocking {
                wait.wake();
            }
        }
    }

    fn watch_net(&self, task: TaskId) {
        let mut waiting = self.net_waiters.lock().unwrap_or_else(|e| e.into_inner());
        if !waiting.contains(&task) {
            waiting.push(task);
        }
    }

    fn unwatch_net(&self, task: TaskId) {
        self.net_waiters
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|&id| id != task);
    }

    #[cfg(unix)]
    fn watch_blocking(&self, wait: WaitHandle) {
        self.blocking_waiters
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(wait);
    }

    #[cfg(unix)]
    fn unwatch_blocking(&self, id: u64) {
        self.blocking_waiters
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|wait| wait.id() != id);
    }

    fn wait_since(&self, seen: u64, timeout: Duration) {
        let g = self.mu.lock().unwrap_or_else(|e| e.into_inner());
        if *g == seen {
            let _ = self.cv.wait_timeout(g, timeout);
        }
    }
}

struct NetWatchGuard {
    notify: Arc<WaitNotify>,
    task: TaskId,
}

impl Drop for NetWatchGuard {
    fn drop(&mut self) {
        self.notify.unwatch_net(self.task);
    }
}

#[cfg(unix)]
struct BlockingNetGuard {
    notify: Arc<WaitNotify>,
    handle: WaitHandle,
}

#[cfg(unix)]
impl BlockingNetGuard {
    fn new(
        poller: &crate::net_wait::NetPoller,
        plan: Vec<(u64, i32, u8)>,
        deadline_ns: u64,
        notify: Arc<WaitNotify>,
    ) -> Self {
        let handle = poller.start_blocking(plan, deadline_ns);
        notify.watch_blocking(handle.clone());
        Self { notify, handle }
    }

    fn wait(&self) -> WaitOutcome {
        self.handle.wait()
    }
}

#[cfg(unix)]
impl Drop for BlockingNetGuard {
    fn drop(&mut self) {
        self.handle.wake();
        self.notify.unwatch_blocking(self.handle.id());
    }
}

pub(crate) enum DetachedCollection {
    Buffer(crate::iter::buffer::Buffer),
    Table(crate::runtime::HostTable),
    Columns(crate::iter::columns::HostColumns),
}

pub(crate) struct ChanTransfer {
    pub(crate) elem_ty: slime_mir::Type,
    pub(crate) entries: HashMap<crate::layout::CollectionHandle, DetachedCollection>,
}

/// Channel payload paired with any owned collection trees detached from the sender host.
pub(crate) struct ChanItem {
    pub(crate) bytes: Vec<u8>,
    pub(crate) transfer: Option<Box<ChanTransfer>>,
}

type ChanEntry = (Arc<Chan<ChanItem>>, Arc<WaitNotify>);
type SharedLock = Arc<Lock<Vec<u8>>>;
type LockEntry = (SharedLock, Arc<WaitNotify>);

use crate::trampoline::{
    call_dispatch, call_dispatch_with_child, snapshot_dispatch_header, with_bytes, with_bytes_mut, with_host_mut,
    write_raw_u32, write_raw_u64, write_raw_u8, AlignedBuf, DispatchHeader, JitContext,
};

use crate::runtime::JitHostState;
use crate::shadow::{RegionKind, RetireReason};

/// A task can follow read-only handles in a borrowed parameter, including
/// nested vectors. Each child receives a copy-on-write view of its parent's
/// buffer metadata; payload bytes are shared, never duplicated unless the
/// parent later mutates a buffer that a child snapshotted.
/// Workers allocate above the parent's IDs and cannot free or mutate them.
pub(crate) struct ScopedInputs {
    types: Arc<Vec<slime_mir::Type>>,
    buffers: HashMap<u64, crate::iter::buffer::Buffer>,
    parent: Option<Arc<ScopedInputs>>,
    next_handle: u64,
}

/// Why one live task is currently parked. Used to name each task and wait in a
/// deadlock report and to distinguish indefinite waits from timed or socket waits.
struct TaskWaitSlot {
    parked: AtomicBool,
    has_timer: AtomicBool,
    has_socket: AtomicBool,
    label: Mutex<String>,
}

impl TaskWaitSlot {
    fn new() -> Self {
        Self {
            parked: AtomicBool::new(false),
            has_timer: AtomicBool::new(false),
            has_socket: AtomicBool::new(false),
            label: Mutex::new(String::new()),
        }
    }

    fn begin(&self, label: &str, has_timer: bool, has_socket: bool) {
        *self.label.lock().unwrap_or_else(|e| e.into_inner()) = label.to_string();
        self.has_timer.store(has_timer, Ordering::Release);
        self.has_socket.store(has_socket, Ordering::Release);
        self.parked.store(true, Ordering::Release);
    }

    fn end(&self) {
        self.parked.store(false, Ordering::Release);
        self.has_timer.store(false, Ordering::Release);
        self.has_socket.store(false, Ordering::Release);
    }

    fn is_indefinite_parked(&self) -> bool {
        self.parked.load(Ordering::Acquire)
            && !self.has_timer.load(Ordering::Acquire)
            && !self.has_socket.load(Ordering::Acquire)
    }

    fn describe(&self) -> String {
        let label = self.label.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if label.is_empty() {
            "an unlabelled wait".to_string()
        } else {
            label
        }
    }
}

#[derive(Default)]
struct ChildResult {
    stdout: String,
    allocs: u64,
    frees: u64,
    drops: u64,
}

impl ChildResult {
    fn add(&mut self, child: &JitHostState) {
        self.stdout.push_str(&child.stdout);
        self.allocs += child.alloc_count;
        self.frees += child.free_count;
        self.drops += child.drop_count;
    }
}

struct ScopeChild {
    discard: Option<FuncId>,
    started: AtomicBool,
    cleanup: Option<FuncId>,
    ctx_arg: u64,
    inputs: Option<Arc<ScopedInputs>>,
    caps: crate::trampoline::ScopedCapsSlot,
    step_scopes: Vec<Arc<AtomicU64>>,
    result: Mutex<ChildResult>,
    wait_slot: Arc<TaskWaitSlot>,
    tid: AtomicU64,
    finished: AtomicBool,
    trapped: AtomicBool,
}

struct ScopeInner {
    scope: Option<TaskScope>,
    items: Vec<Arc<ScopeChild>>,
    limit: Option<usize>,
    running_limit: Option<usize>,
    has_deadline: bool,
    deadline_ns: Option<u64>,
    running_live: usize,
    live: usize,
    completed: usize,
    cancelled_count: usize,
    wait_gen: u64,
    waiters: Vec<TaskId>,
    joining: bool,
}

struct ScopeRuntime {
    deadlock: OnceLock<String>,
    id: u64,
    inner: Mutex<ScopeInner>,
    cv: Condvar,
    failed: Arc<AtomicI32>,
    cancel: Arc<dyn Fn() + Send + Sync>,
    wake: Arc<dyn Fn(TaskId) + Send + Sync>,
    types: Arc<Vec<slime_mir::Type>>,
}

pub(crate) const ONCE_HANDLE_BIT: u64 = 1u64 << 62;

#[derive(Default)]
pub(crate) struct OnceReadLayer {
    pub(crate) buffers: HashMap<u64, crate::iter::buffer::Buffer>,
    pub(crate) tables: HashMap<u64, crate::runtime::HostTable>,
    pub(crate) columns: HashMap<u64, crate::iter::columns::HostColumns>,
    pub(crate) shared_layers: Vec<Arc<OnceReadLayer>>,
}

impl OnceReadLayer {
    fn is_empty(&self) -> bool {
        self.buffers.is_empty()
            && self.tables.is_empty()
            && self.columns.is_empty()
            && self.shared_layers.is_empty()
    }

    fn get_buffer(&self, id: u64) -> Option<&crate::iter::buffer::Buffer> {
        self.buffers
            .get(&id)
            .or_else(|| self.shared_layers.iter().find_map(|s| s.get_buffer(id)))
    }

    fn get_table(&self, id: u64) -> Option<&crate::runtime::HostTable> {
        self.tables
            .get(&id)
            .or_else(|| self.shared_layers.iter().find_map(|s| s.get_table(id)))
    }

    fn get_columns(&self, id: u64) -> Option<&crate::iter::columns::HostColumns> {
        self.columns
            .get(&id)
            .or_else(|| self.shared_layers.iter().find_map(|s| s.get_columns(id)))
    }
}

impl JitHostState {
    pub(crate) fn read_buffer(&self, id: u64) -> Option<&crate::iter::buffer::Buffer> {
        if let Some(buf) = self.buffers.get(&id) {
            return Some(buf);
        }
        if id & ONCE_HANDLE_BIT != 0 {
            for layer in self.once_views.values() {
                if let Some(buf) = layer.get_buffer(id) {
                    return Some(buf);
                }
            }
            return None;
        }
        let mut scope = self.parent_inputs.as_deref();
        while let Some(layer) = scope {
            if let Some(buf) = layer.buffers.get(&id) {
                return Some(buf);
            }
            scope = layer.parent.as_deref();
        }
        None
    }

    pub(crate) fn read_table(&self, id: u64) -> Option<&crate::runtime::HostTable> {
        if let Some(tbl) = self.tables.get(&id) {
            return Some(tbl);
        }
        if id & ONCE_HANDLE_BIT != 0 {
            for layer in self.once_views.values() {
                if let Some(tbl) = layer.get_table(id) {
                    return Some(tbl);
                }
            }
        }
        None
    }

    pub(crate) fn read_columns(&self, id: u64) -> Option<&crate::iter::columns::HostColumns> {
        if let Some(cols) = self.columns.get(&id) {
            return Some(cols);
        }
        if id & ONCE_HANDLE_BIT != 0 {
            for layer in self.once_views.values() {
                if let Some(cols) = layer.get_columns(id) {
                    return Some(cols);
                }
            }
        }
        None
    }

    // Compiled allocation and capability helpers embed indices into the
    // parent session's type pool. Child hosts do not re-intern those IDs.
    pub(crate) fn read_type(&self, index: usize) -> Option<&slime_mir::Type> {
        if let Some(ty) = self.type_pool.get(index) {
            return Some(ty);
        }
        let mut scope = self.parent_inputs.as_deref();
        while let Some(layer) = scope {
            if let Some(ty) = layer.types.get(index) {
                return Some(ty);
            }
            scope = layer.parent.as_deref();
        }
        None
    }

    fn inherit_inputs(&mut self, parent: Option<Arc<ScopedInputs>>) {
        if let Some(scope) = &parent {
            self.next_table_handle = scope.next_handle;
        }
        self.parent_inputs = parent;
    }
}

pub(crate) type SharedCell = (Arc<AtomicU64>, Arc<AtomicU64>, Option<AlignedBuf>);

pub(crate) struct JitSyncState {
    // A test and all its workers consume one budget. Separate instances never share it.
    steps_remaining: AtomicU64,
    steps_exceeded: AtomicBool,
    next_id: AtomicU64,
    pub(super) release_log: OnceLock<Arc<Mutex<crate::runtime::ReleaseLog>>>,
    pool: OnceLock<TaskPool>,
    #[cfg(unix)]
    net_poller: OnceLock<Option<crate::net_wait::NetPoller>>,
    atomic_u64s: Mutex<HashMap<u64, Arc<AtomicU64>>>,
    atomic_bools: Mutex<HashMap<u64, Arc<AtomicBool>>>,
    chans: Mutex<HashMap<u64, ChanEntry>>,
    typed_handles: Mutex<slime_mir::handles::Handles<ChanItem, Vec<u8>>>,
    locks: Mutex<HashMap<u64, LockEntry>>,
    scopes: Mutex<HashMap<u64, Arc<ScopeRuntime>>>,
    task_waits: Mutex<HashMap<TaskId, Arc<TaskWaitSlot>>>,
    pub(crate) poisoned_lock_spans: Mutex<HashMap<u64, slime_mir::Span>>,
    pub(crate) next_shared_id: AtomicU64,
    pub(crate) shared_cells: Mutex<HashMap<u64, SharedCell>>,
    pub(crate) shared_once_layers: Mutex<HashMap<u64, Arc<OnceReadLayer>>>,
    pub(crate) once_cells: Mutex<HashMap<u32, OnceEntry>>,
    pub(crate) once_cv: Condvar,
    pub(crate) dyn_once: crate::calls::once_lock::DynOnceRegistry,
    pub(crate) lock_refcounts: Mutex<HashMap<u64, u64>>,
    pub(crate) idle_hosts: Mutex<Vec<JitHostState>>,
    pub(crate) coro_spawned: AtomicU64,
    pub(crate) coro_live_frame_bytes: Arc<AtomicU64>,
    pub(crate) fiber_spawned: AtomicU64,
}

pub(crate) enum OnceEntry {
    Initializing(std::thread::ThreadId),
    Ready(crate::trampoline::AlignedBuf, Option<Arc<OnceReadLayer>>),
}

enum SharedSlot {
    Shared(u32, slime_mir::Type),
    Variant(u32, Vec<Vec<SharedSlot>>),
}

impl SharedSlot {
    fn collect(&self, row: &[u8], out: &mut Vec<(u64, slime_mir::Type)>) -> Result<(), u32> {
        match self {
            Self::Shared(offset, inner_ty) => {
                let off = *offset as usize;
                let end = off.checked_add(8).ok_or(TrapCode::Panic as u32)?;
                let b = row.get(off..end).ok_or(TrapCode::Panic as u32)?;
                let h = u64::from_ne_bytes(b.try_into().map_err(|_| TrapCode::Panic as u32)?);
                if h != 0 {
                    out.push((h, inner_ty.clone()));
                }
            }
            Self::Variant(offset, variants) => {
                let off = *offset as usize;
                let end = off.checked_add(4).ok_or(TrapCode::Panic as u32)?;
                let b = row.get(off..end).ok_or(TrapCode::Panic as u32)?;
                let tag = u32::from_ne_bytes(b.try_into().map_err(|_| TrapCode::Panic as u32)?);
                for slot in variants.get(tag as usize).ok_or(TrapCode::InvalidEnumTag as u32)? {
                    slot.collect(row, out)?;
                }
            }
        }
        Ok(())
    }
}

fn collect_shared_slots(module: &Module, ty: &slime_mir::Type, base: u32, out: &mut Vec<SharedSlot>) {
    use crate::layout::{array_elem_stride, compute_enum_layout, type_size_align_abi};
    use slime_mir::{align_up, compute_struct_layout, LayoutRule, Type};
    if module.shared_structs.is_empty() {
        return;
    }
    match ty {
        Type::Struct(sid) => {
            if let Some(inner_ty) = module.shared_structs.get(sid) {
                out.push(SharedSlot::Shared(base, inner_ty.clone()));
            } else if let (Some(def), Some(layout)) = (
                module.structs.get(sid.index()),
                compute_struct_layout(module, *sid, LayoutRule::Abi),
            ) {
                for (f, fl) in def.fields.iter().zip(layout.fields.iter()) {
                    collect_shared_slots(module, &f.ty, base + fl.offset, out);
                }
            }
        }
        Type::Enum(eid) => {
            if let (Some(def), Some(layout)) = (
                module.enums.get(eid.index()),
                compute_enum_layout(module, *eid),
            ) {
                let mut variants = Vec::with_capacity(def.variants.len());
                let mut any = false;
                for (variant, offsets) in def.variants.iter().zip(layout.variants) {
                    let mut slots = Vec::new();
                    for (field, off) in variant.payload.iter().zip(offsets.field_offsets) {
                        collect_shared_slots(module, field, base + off, &mut slots);
                    }
                    any |= !slots.is_empty();
                    variants.push(slots);
                }
                if any {
                    out.push(SharedSlot::Variant(base, variants));
                }
            }
        }
        Type::Tuple(elems) => {
            let mut off = 0u32;
            for elem in elems {
                if let Some((s, a)) = type_size_align_abi(module, elem) {
                    off = align_up(off, a);
                    collect_shared_slots(module, elem, base + off, out);
                    off = off.saturating_add(s);
                }
            }
        }
        Type::Array(elem, len) => {
            if let Some(stride) = array_elem_stride(module, elem) {
                for i in 0..*len {
                    collect_shared_slots(module, elem, base + i * stride, out);
                }
            }
        }
        _ => {}
    }
}

fn snapshot_shared_handles(
    host: &mut JitHostState,
    handles: Vec<(u64, slime_mir::Type)>,
    layer: &mut OnceReadLayer,
    seen_shared: &mut std::collections::HashSet<u64>,
) -> Result<(), u32> {
    for (h, inner_ty) in handles {
        if !seen_shared.insert(h) {
            continue;
        }
        let inner_bytes = {
            let cells = host.sync.shared_cells.lock().unwrap_or_else(|e| e.into_inner());
            cells.get(&h).and_then(|(_, _, b)| b.as_ref().map(|buf| buf.as_bytes().to_vec()))
        };
        let Some(inner_bytes) = inner_bytes else {
            continue;
        };
        let mut sub_layer = OnceReadLayer::default();
        let new_bytes = snapshot_once_into(host, inner_ty, inner_bytes, &mut sub_layer, seen_shared)?;
        if !sub_layer.is_empty() {
            let mut new_buf = AlignedBuf::new_zeroed(new_bytes.len());
            if !new_bytes.is_empty() {
                new_buf.as_bytes_mut()[..new_bytes.len()].copy_from_slice(&new_bytes);
            }
            {
                let mut cells = host.sync.shared_cells.lock().unwrap_or_else(|e| e.into_inner());
                if let Some((_, _, slot)) = cells.get_mut(&h) {
                    *slot = Some(new_buf);
                }
            }
            let sub_arc = Arc::new(sub_layer);
            host.sync
                .shared_once_layers
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(h, Arc::clone(&sub_arc));
            layer.shared_layers.push(sub_arc);
        }
    }
    Ok(())
}

fn snapshot_once_into(
    host: &mut JitHostState,
    elem_ty: slime_mir::Type,
    bytes: Vec<u8>,
    layer: &mut OnceReadLayer,
    seen_shared: &mut std::collections::HashSet<u64>,
) -> Result<Vec<u8>, u32> {
    use crate::layout::{collection_slots, encode_row, type_contains_table, type_size_abi};
    use crate::runtime::RowHandles;
    let has_table = type_contains_table(&host.module, &elem_ty);
    let mut final_bytes = bytes;
    let mut new_buf_ids = Vec::new();
    let mut new_tbl_ids = Vec::new();
    let mut new_col_ids = Vec::new();
    if has_table {
        let mut item = channels::detach_owned_item(host, elem_ty.clone(), final_bytes, false)?;
        if let Some(tr) = item.transfer.take() {
            let mut remap = HashMap::with_capacity(tr.entries.len());
            for &key in tr.entries.keys() {
                let new_id = ONCE_HANDLE_BIT | host.sync.next_id.fetch_add(1, Ordering::Relaxed);
                remap.insert(key, new_id);
            }
            let mut root_slots = Vec::new();
            collection_slots(&host.module, &tr.elem_ty, 0, &mut root_slots);
            for slot in &root_slots {
                slot.rewrite(&mut item.bytes, &remap).map_err(|c| c as u32)?;
            }
            for (old_key, entry) in tr.entries {
                let new_id = remap[&old_key];
                match entry {
                    DetachedCollection::Buffer(mut buf) => {
                        if buf.len > 0 && type_contains_table(&host.module, &buf.elem) {
                            let mut slots = Vec::new();
                            collection_slots(&host.module, &buf.elem, 0, &mut slots);
                            let stride = buf.stride;
                            let count = buf.len as usize;
                            let data = buf.data.as_bytes_mut();
                            for i in 0..count {
                                let row = &mut data[i * stride..(i + 1) * stride];
                                for slot in &slots {
                                    slot.rewrite(row, &remap).map_err(|c| c as u32)?;
                                }
                            }
                        }
                        layer.buffers.insert(new_id, buf);
                        new_buf_ids.push(new_id);
                    }
                    DetachedCollection::Table(mut tbl) => {
                        tbl.remap_handles(&host.module, &remap).map_err(|c| c as u32)?;
                        layer.tables.insert(new_id, tbl);
                        new_tbl_ids.push(new_id);
                    }
                    DetachedCollection::Columns(mut cols) => {
                        cols.flush_dirty(&host.module).map_err(|c| c as u32)?;
                        cols.remap_handles(&host.module, &remap).map_err(|c| c as u32)?;
                        layer.columns.insert(new_id, cols);
                        new_col_ids.push(new_id);
                    }
                }
            }
        }
        final_bytes = item.bytes;
    }
    if !host.module.shared_structs.is_empty() {
        let mut shared_handles = Vec::new();
        let mut root_shared = Vec::new();
        collect_shared_slots(&host.module, &elem_ty, 0, &mut root_shared);
        for slot in &root_shared {
            slot.collect(&final_bytes, &mut shared_handles)?;
        }
        for id in new_buf_ids {
            if let Some(buf) = layer.buffers.get(&id) {
                let mut slots = Vec::new();
                collect_shared_slots(&host.module, &buf.elem, 0, &mut slots);
                if !slots.is_empty() {
                    let data = buf.data.as_bytes();
                    for i in 0..(buf.len as usize) {
                        let row = &data[i * buf.stride..(i + 1) * buf.stride];
                        for slot in &slots {
                            slot.collect(row, &mut shared_handles)?;
                        }
                    }
                }
            }
        }
        for id in new_tbl_ids {
            if let Some(tbl) = layer.tables.get(&id) {
                let mut slots = Vec::new();
                collect_shared_slots(&host.module, &tbl.elem_ty, 0, &mut slots);
                if !slots.is_empty() {
                    let sz = type_size_abi(&host.module, &tbl.elem_ty).map_err(|_| TrapCode::Panic as u32)? as usize;
                    let mut row_bytes = vec![0u8; sz];
                    for i in 0..tbl.row_count() {
                        encode_row(&host.module, &tbl.elem_ty, &tbl.row(i).map_err(|c| c as u32)?, &mut row_bytes)
                            .map_err(|c| c as u32)?;
                        for slot in &slots {
                            slot.collect(&row_bytes, &mut shared_handles)?;
                        }
                    }
                }
            }
        }
        for id in new_col_ids {
            if let Some(cols) = layer.columns.get(&id) {
                let mut slots = Vec::new();
                collect_shared_slots(&host.module, &cols.elem_ty, 0, &mut slots);
                if !slots.is_empty() {
                    let sz = type_size_abi(&host.module, &cols.elem_ty).map_err(|_| TrapCode::Panic as u32)? as usize;
                    let mut row_bytes = vec![0u8; sz];
                    for i in 0..cols.row_count() {
                        encode_row(&host.module, &cols.elem_ty, &cols.row(i).map_err(|c| c as u32)?, &mut row_bytes)
                            .map_err(|c| c as u32)?;
                        for slot in &slots {
                            slot.collect(&row_bytes, &mut shared_handles)?;
                        }
                    }
                }
            }
        }
        if !shared_handles.is_empty() {
            snapshot_shared_handles(host, shared_handles, layer, seen_shared)?;
        }
    }
    Ok(final_bytes)
}

pub(crate) fn snapshot_once_value(
    host: &mut JitHostState,
    elem_ty: slime_mir::Type,
    bytes: Vec<u8>,
) -> Result<(Vec<u8>, Option<Arc<OnceReadLayer>>), u32> {
    let mut layer = OnceReadLayer::default();
    let mut seen_shared = std::collections::HashSet::new();
    let out = snapshot_once_into(host, elem_ty, bytes, &mut layer, &mut seen_shared)?;
    if layer.is_empty() {
        Ok((out, None))
    } else {
        Ok((out, Some(Arc::new(layer))))
    }
}

impl JitSyncState {
    pub(crate) fn start_step_budget(&self, limit: Option<u64>) {
        self.steps_remaining.store(limit.unwrap_or(u64::MAX), Ordering::Relaxed);
        self.steps_exceeded.store(false, Ordering::Relaxed);
    }

    pub(crate) fn charge_step(&self) -> bool {
        if self.steps_remaining.load(Ordering::Relaxed) == u64::MAX {
            return true;
        }
        if self.steps_remaining.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1)).is_ok() {
            return true;
        }
        self.steps_exceeded.store(true, Ordering::Relaxed);
        false
    }

    pub(crate) fn mark_step_failure(&self) {
        self.steps_exceeded.store(true, Ordering::Relaxed);
    }

    pub(crate) fn step_limit_exceeded(&self) -> bool {
        self.steps_exceeded.load(Ordering::Relaxed)
    }

    pub(crate) fn new() -> Self {
        Self {
            steps_remaining: AtomicU64::new(u64::MAX),
            steps_exceeded: AtomicBool::new(false),
            next_id: AtomicU64::new(1),
            release_log: OnceLock::new(),
            pool: OnceLock::new(),
            #[cfg(unix)]
            net_poller: OnceLock::new(),
            atomic_u64s: Mutex::new(HashMap::new()),
            atomic_bools: Mutex::new(HashMap::new()),
            chans: Mutex::new(HashMap::new()),
            typed_handles: Mutex::default(),
            locks: Mutex::new(HashMap::new()),
            scopes: Mutex::new(HashMap::new()),
            task_waits: Mutex::new(HashMap::new()),
            poisoned_lock_spans: Mutex::new(HashMap::new()),
            next_shared_id: AtomicU64::new(1),
            shared_cells: Mutex::new(HashMap::new()),
            shared_once_layers: Mutex::new(HashMap::new()),
            once_cells: Mutex::new(HashMap::new()),
            once_cv: Condvar::new(),
            dyn_once: crate::calls::once_lock::DynOnceRegistry::default(),
            lock_refcounts: Mutex::new(HashMap::new()),
            idle_hosts: Mutex::new(Vec::new()),
            coro_spawned: AtomicU64::new(0),
            coro_live_frame_bytes: Arc::new(AtomicU64::new(0)),
            fiber_spawned: AtomicU64::new(0),
        }
    }

    pub(crate) fn poison_lock(&self, handle: u64, info: slime_tasks::LockPoisonInfo) -> bool {
        let Ok((lock, _)) = self.lock_entry(handle) else {
            return false;
        };
        if let Some(owner) = lock.owner_task_id() {
            let _ = lock.release_poisoned(owner, info);
        } else {
            lock.mark_poisoned(info);
        }
        true
    }

    fn pool(&self) -> &TaskPool {
        self.pool.get_or_init(|| {
            // Match the native explicit worker setting, keeping the JIT default.
            let threads = std::env::var("SLIME_TASK_WORKERS").ok()
                .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|s| s.parse::<usize>().ok())
                .filter(|n| (1..=4096).contains(n))
                .unwrap_or(4);
            TaskPool::new(ScheduleMode::WorkStealing { threads }, None)
        })
    }

    pub(crate) fn lock_entry(&self, handle: u64) -> Result<LockEntry, TrapCode> {
        self.locks.lock().unwrap_or_else(|e| e.into_inner())
            .get(&handle).cloned().ok_or(TrapCode::StaleHandle)
    }

    pub(crate) fn alloc_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    fn lock_drop(&self, handle: u64) -> Result<Option<LockEntry>, TrapCode> {
        let mut locks = self.locks.lock().unwrap_or_else(|e| e.into_inner());
        if !locks.contains_key(&handle) {
            return Err(TrapCode::StaleHandle);
        }
        let mut rcs = self.lock_refcounts.lock().unwrap_or_else(|e| e.into_inner());
        let rc = rcs.entry(handle).or_insert(1);
        if *rc > 1 {
            *rc -= 1;
            return Ok(None);
        }
        rcs.remove(&handle);
        Ok(locks.remove(&handle))
    }

    #[cfg(unix)]
    fn net_poller(&self) -> Option<&crate::net_wait::NetPoller> {
        self.net_poller
            .get_or_init(|| {
                let wake = self.pool().wake_callback();
                crate::net_wait::NetPoller::new(wake)
            })
            .as_ref()
    }
}

impl JitHostState {
    fn task_id(&self) -> TaskId {
        if let Some(coro) = &self.coro_exec {
            return coro.tid;
        }
        match &self.fiber {
            Some(fiber) => fiber.task_id(),
            None => *self.callback_task_id.get_or_init(|| self.sync.pool().reserve_task_id()),
        }
    }

    fn parking_fiber(&self) -> Option<&crate::trampoline::fiber::FiberHandle> {
        // Match the fiber implementations in `trampoline::fiber::imp`: Windows
        // uses CreateFiberEx/SwitchToFiber, and 64-bit Unix uses the stackful
        // assembly swap. Other hosts keep the cooperative fallback.
        if cfg!(any(
            windows,
            all(unix, any(target_arch = "aarch64", target_arch = "x86_64"))
        )) {
            self.fiber.as_ref()
        } else {
            None
        }
    }

    fn wait_slot_for(&self, tid: TaskId) -> Option<Arc<TaskWaitSlot>> {
        self.sync
            .task_waits
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&tid)
            .cloned()
    }

    fn yield_fiber_wait(&self, label: &str, has_timer: bool, has_socket: bool) {
        let Some(fiber) = self.parking_fiber() else {
            return;
        };
        let slot = self.wait_slot_for(fiber.task_id());
        if let Some(slot) = &slot {
            slot.begin(label, has_timer, has_socket);
        }
        fiber.yield_pending();
        if let Some(slot) = &slot {
            slot.end();
        }
    }

    /// The fair lock owns its ticket queue. A repeated poll by the same
    /// task keeps the original ticket. Finishing the task cleans up its
    /// wait-graph registration, including the queued ticket on cancellation.
    fn poll_lock(&mut self, handle: u64, lock: &SharedLock, task: TaskId) -> Result<bool, TrapCode> {
        if self.task_cancelled()
            || self.parking_fiber().is_some_and(|f| f.is_cancelled())
            || lock.is_owned_by(task)
        {
            return Err(TrapCode::Panic);
        }
        match lock.poll_acquire_checked(task) {
            Ok(true) => {
                self.held_locks.push((handle, task));
                Ok(true)
            }
            Ok(false) => Ok(false),
            Err(slime_tasks::TaskError::LockPoisoned(info)) => {
                self.record_rt_trap_ops(TrapOperandKind::None, handle, 0, Some(info.to_string()));
                Err(TrapCode::from_u32(info.trap_code).unwrap_or(TrapCode::Panic))
            }
            Err(_) => Err(TrapCode::Panic),
        }
    }

    pub(crate) fn lock_acquire(&mut self, handle: u64) -> Result<(SharedLock, TaskId), TrapCode> {
        let (lock, notify) = self.sync.lock_entry(handle)?;
        let task = self.task_id();
        let on_fiber = self.parking_fiber().is_some();
        let wait_label = format!("Lock.acquire(lock #{handle})");
        loop {
            let seen = if on_fiber { 0 } else { notify.gen() };
            if self.poll_lock(handle, &lock, task)? {
                return Ok((lock, task));
            }
            if on_fiber {
                self.yield_fiber_wait(&wait_label, false, false);
            } else {
                notify.wait_since(seen, Duration::from_millis(5));
            }
        }
    }

    pub(crate) fn pop_held_lock(&mut self, handle: u64) {
        if let Some(pos) = self.held_locks.iter().rposition(|&(h, _)| h == handle) {
            let _ = self.held_locks.remove(pos);
        }
    }

    pub(crate) fn unwind_held_locks_with_poison(
        &mut self,
        code: TrapCode,
        span: slime_mir::Span,
        detail: &str,
    ) {
        let held = std::mem::take(&mut self.held_locks);
        let inits = std::mem::take(&mut self.initializing_once_locks);
        if !inits.is_empty() {
            let mut map = self.sync.dyn_once.map.lock().unwrap_or_else(|e| e.into_inner());
            for h in inits {
                if let Some(entry) = map.get_mut(&h) {
                    if matches!(entry.state, crate::calls::once_lock::DynOnceState::Initializing(_)) {
                        entry.state = crate::calls::once_lock::DynOnceState::Empty;
                    }
                }
            }
            self.sync.dyn_once.cv.notify_all();
        }
        for (handle, task) in held.into_iter().rev() {
            if let Ok((lock, _)) = self.sync.lock_entry(handle) {
                self.sync
                    .poisoned_lock_spans
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(handle, span);
                let info = slime_tasks::LockPoisonInfo {
                    lock_id: lock.id().0,
                    poisoned_by_task: task,
                    trap_code: code as u32,
                    source_file: String::new(),
                    source_line: 0,
                    message: format!("{detail} (at file#{} offset {})", span.file, span.start),
                };
                let _ = lock.release_poisoned(task, info);
            }
        }
    }

    fn lock_release(&mut self, handle: u64) -> Result<(), TrapCode> {
        let (lock, _) = self.sync.lock_entry(handle)?;
        self.pop_held_lock(handle);
        lock.release(self.task_id()).map_err(|_| TrapCode::Panic)
    }

    pub(crate) fn task_cancelled(&self) -> bool {
        self.scope_failure.as_ref().is_some_and(|signal| signal.load(Ordering::Acquire) != 0)
            || self.coro_exec.as_ref().is_some_and(|coro| coro.cancelled)
    }

    pub(crate) fn is_coro_recyclable(&self) -> bool {
        self.buffers.is_empty()
            && self.tables.is_empty()
            && self.columns.is_empty()
            && self.heap_cells.is_empty()
            && self.fat_cells.is_empty()
            && self.extern_scratch.is_empty()
            && self.pending_row_borrows.is_empty()
            && self.held_locks.is_empty()
            && self.initializing_once_locks.is_empty()
            && self.stdout.is_empty()
            && !self.shadow_enabled()
            && self.collection_trace.is_none()
            && self.globals.iter().all(|g| g.is_empty())
    }

    pub(crate) fn reset_for_coro_recycle(&mut self) {
        self.parent_inputs = None;
        self.once_views.clear();
        self.scope_failure = None;
        self.current_scope_id = 0;
        self.fiber = None;
        self.coro_table = None;
        self.coro_exec = None;
        self.caps_slot = crate::trampoline::ScopedCapsSlot::default();
        self.alloc_count = 0;
        self.alloc_bytes = 0;
        self.buffer_copies = 0;
        self.free_count = 0;
        self.drop_count = 0;
        self.stdout.clear();
        self.pending_trap_ops = None;
        self.last_trap = None;
    }

    #[cfg(unix)]
    fn network_plan(&mut self, method: &str, args: &[Value]) -> Option<Vec<(u64, i32, u8)>> {
        self.caps_slot
            .call_provider(|caps| caps.net_poll_plan(method, args))
            .flatten()
    }

    #[cfg(unix)]
    fn network_wait_plan(
        &mut self,
        listener: u64,
        streams: &[u64],
    ) -> Option<Vec<(u64, i32, u8)>> {
        self.caps_slot
            .call_provider(|caps| caps.net_wait_poll_plan(listener, streams))
            .flatten()
    }

    #[cfg(unix)]
    fn park_net(
        &mut self,
        plan: Vec<(u64, i32, u8)>,
        deadline_ns: u64,
    ) -> Option<crate::net_wait::WaitOutcome> {
        let Some(fiber) = self.parking_fiber().cloned() else {
            let sync = Arc::clone(&self.sync);
            return sync
                .net_poller()
                .map(|poller| poller.wait_blocking(plan, deadline_ns));
        };
        let sync = Arc::clone(&self.sync);
        let poller = sync.net_poller()?;
        let scope_failure = self.scope_failure.clone();
        let cancelled = || {
            scope_failure
                .as_ref()
                .is_some_and(|signal| signal.load(Ordering::Acquire) != 0)
                || fiber.is_cancelled()
        };
        let yield_fiber = || fiber.yield_pending();
        Some(poller.wait(plan, deadline_ns, fiber.task_id(), cancelled, yield_fiber))
    }

    // Net providers own the sockets (possibly in another process). Probe them
    // without blocking, and release the capability mutex before parking.
    pub(crate) fn call_capability(
        &mut self,
        cap: &str,
        method: &str,
        mut args: Vec<Value>,
    ) -> Option<Result<Value, TrapCode>> {
        let deadline_slot = match (self.fiber.as_ref(), cap, method) {
            (Some(_), "Net", "tcplistener_accept" | "tcp_connect") => args.get_mut(1),
            (Some(_), "Net", "tcpstream_read_into" | "tcpstream_write" | "tcpstream_poll_ready") => {
                args.get_mut(2)
            }
            _ => None,
        };
        let Some(Value::U64(slot)) = deadline_slot else {
            return self.caps_slot.call_provider(|caps| caps.call(cap, method, &args));
        };
        let deadline = std::mem::take(slot);
        loop {
            let result = self.caps_slot.call_provider(|caps| caps.call(cap, method, &args));
            let Some(Ok(Value::Enum { variant: 1, ref payload, .. })) = result else {
                return result;
            };
            let retry = payload.first() == Some(&Value::U32(IoErrorKind::WouldBlock as u32))
                || (method == "tcpstream_poll_ready"
                    && payload.first() == Some(&Value::U32(IoErrorKind::TimedOut as u32)));
            if deadline == 0 || !retry {
                return result;
            }

            // Provider clocks can have a different epoch from the worker pool.
            let remaining = if deadline == u64::MAX {
                u64::MAX
            } else {
                let clock = self.caps_slot.call_provider(|caps| caps.call("Clock", "now_ns", &[]));
                let Some(Ok(Value::U64(now))) = clock else {
                    return result;
                };
                if now >= deadline {
                    return Some(Ok(net_error(IoErrorKind::TimedOut)));
                }
                deadline - now
            };
            #[cfg(unix)]
            if let Some(plan) = self.network_plan(method, &args) {
                let host_deadline = monotonic_now_ns().saturating_add(remaining);
                if let Some(outcome) = self.park_net(plan, host_deadline) {
                    match outcome {
                        WaitOutcome::Cancelled => {
                            return Some(Ok(net_error(IoErrorKind::Cancelled)));
                        }
                        WaitOutcome::TimedOut => {
                            return Some(Ok(net_error(IoErrorKind::TimedOut)));
                        }
                        WaitOutcome::Ready(_) | WaitOutcome::Woken => continue,
                    }
                }
            }
            let retry_at = monotonic_now_ns().saturating_add(remaining.min(1_000_000));
            if !self.wait_for_net(retry_at) {
                return Some(Ok(net_error(IoErrorKind::Cancelled)));
            }
        }
    }

    fn wait_for_net(&self, retry_at: u64) -> bool {
        if self.task_cancelled() {
            return false;
        }
        if let Some(fiber) = self.parking_fiber() {
            let tid = fiber.task_id();
            let _alarm = self.sync.pool().wake_at(tid, retry_at);
            self.yield_fiber_wait("Net wait", true, true);
            return !self.task_cancelled() && !fiber.is_cancelled();
        }
        std::thread::sleep(Duration::from_nanos(retry_at.saturating_sub(monotonic_now_ns())));
        !self.task_cancelled()
    }
}

fn yield_slot_wait(
    fiber: &crate::trampoline::fiber::FiberHandle,
    slot: Option<&TaskWaitSlot>,
    label: &str,
    has_timer: bool,
    has_socket: bool,
) {
    if let Some(slot) = slot {
        slot.begin(label, has_timer, has_socket);
    }
    fiber.yield_pending();
    if let Some(slot) = slot {
        slot.end();
    }
}

fn net_error(kind: IoErrorKind) -> Value {
    Value::Enum {
        id: slime_mir::EnumId(0),
        variant: 1,
        payload: vec![Value::U32(kind as u32)],
    }
}

fn spawn_child_host(
    module: Arc<Module>,
    sync: Arc<JitSyncState>,
    caps_slot: crate::trampoline::ScopedCapsSlot,
) -> JitHostState {
    let mut child = JitHostState::new_with_verify(module, false).unwrap_or_else(|_| unreachable!());
    child.collection_trace = sync.release_log.get().map(crate::runtime::CollectionTrace::new);
    child.sync = sync;
    child.caps_slot = caps_slot;
    child
}

mod atomics;
mod channels;
pub(crate) mod coro;
mod intrinsics;
mod handles;
mod locks;
mod par_handles;
mod scope;
#[cfg(test)]
mod tests;

pub(crate) use atomics::*;
pub(crate) use channels::*;
pub(crate) use handles::*;
pub(crate) use locks::*;
pub(crate) use scope::*;

#[cfg(all(test, unix, any(target_arch = "aarch64", target_arch = "x86_64")))]
#[path = "net_park_tests.rs"]
mod net_park_tests;
