use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use slime_mir::{
    format_trap_detail, format_trap_report, pack_pair_u32, AggregateKind, BinOp, BlockId,
    CastKind, ConstValue, ExternFnId, FuncId, GlobalId, MirIntrinsic, Module, Operand, Place,
    Projection, Rvalue, Span, Statement, Terminator, TrapCode, TrapFrame, TrapOperandKind, Type,
    UnOp, VtableId,
};

use crate::caps::{CapabilityProvider, NullCapabilities};
use crate::ffi::ExternCRegistry;
use crate::trace::{resolved_path, BranchEdgeEvent, WriteEvent, WriteTarget, WriteTraceHook};
use crate::value::{CollectionId, ColumnData, ColumnsInstance, HandleValue, RefStep, RefTarget, TableInstance, Value};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VmError {
    Trap {
        code: TrapCode,
        message: String,
        span: Span,
    },
    Runtime(String),
}

impl std::fmt::Display for VmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VmError::Trap {
                code,
                message,
                span,
            } => write!(f, "trap {:?} ({}): {} at {}", code, *code as u32, message, span),
            VmError::Runtime(m) => write!(f, "vm error: {}", m),
        }
    }
}

impl std::error::Error for VmError {}

#[derive(Clone, Debug)]
pub struct VmConfig {
    pub max_steps: u64,
    pub max_call_depth: usize,
}

impl Default for VmConfig {
    fn default() -> Self {
        Self {
            max_steps: 10_000_000,
            max_call_depth: 512,
        }
    }
}

/// Structured runtime metadata captured for the most recent trap in [`Vm`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VmTrapDetail {
    pub code: TrapCode,
    pub span: Span,
    pub operand_kind: TrapOperandKind,
    pub val0: u64,
    pub val1: u64,
    pub detail: String,
    /// Call stack ordered innermost-first: `(func_id, site_span_in_func)`.
    pub stack: Vec<(FuncId, Span)>,
}

struct Frame {
    func_id: FuncId,
    invocation: u64,
    call_span: Span,
    locals: Vec<Option<Value>>,
    block: BlockId,
    stmt_idx: usize,
    dst: Option<Place>,
    ret_block: BlockId,
    is_boundary: bool,
}

struct VmChan {
    cap: usize,
    closed: bool,
    buf: VecDeque<Value>,
}

struct VmLock {
    locked: bool,
    value: Value,
}

fn arg_u64(args: &[Value], idx: usize, op: &str) -> Result<u64, VmError> {
    match args.get(idx) {
        Some(Value::U64(v)) => Ok(*v),
        _ => Err(VmError::Runtime(format!("{op} expects u64 at arg {idx}"))),
    }
}

// Bound replay memory even for a long-running program. Incomplete history
// always fails verification. Ordinary execution has no trace allocation.
pub const MAX_COLLECTIONS: usize = 65_536;

#[derive(Default)]
struct CollectionTrace {
    created: u32,
    released: Vec<CollectionId>,
    incomplete: bool,
    pending: Option<TrapCleanup>,
    cleanup_start: Option<usize>,
}

struct TrapCleanup {
    invocation: u64,
    exit: BlockId,
    start: usize,
}

impl CollectionTrace {
    fn create(&mut self, kind: fn(u32) -> CollectionId) -> Option<CollectionId> {
        if self.created as usize == MAX_COLLECTIONS {
            self.incomplete = true;
            return None;
        }
        self.created += 1;
        Some(kind(self.created))
    }

    fn record(&mut self, releases: &Releases) {
        if releases.ids.len() as u64 != releases.collections
            || self.released.len() + releases.ids.len() > MAX_COLLECTIONS
        {
            self.incomplete = true;
        } else {
            self.released.extend_from_slice(&releases.ids);
        }
    }
}

// A table borrow precludes mutating VM counters during compaction. Walk
// live owners before their slots are overwritten and defer only the counters
// and ownership IDs. Never allocate a second vector of rejected rows.
#[derive(Default)]
struct Releases {
    collections: u64,
    ids: Vec<CollectionId>,
    heap_ids: Vec<u64>,
}

impl Releases {
    fn discarded(columns: &[ColumnData], keep: &[bool]) -> Self {
        let mut releases = Self::default();
        releases.visit_columns(columns, keep);
        releases
    }

    fn visit_columns(&mut self, columns: &[ColumnData], keep: &[bool]) {
        // Physical columns are separate, but ownership follows logical rows.
        // Skip primitive-only tables without scanning any rows.
        let mut fields = columns.iter().filter_map(|column| match column {
            ColumnData::Generic(values) => Some(values),
            _ => None,
        });
        let Some(first) = fields.next() else { return };
        for (index, value) in first.iter().enumerate() {
            if keep.get(index).copied().unwrap_or(false) {
                continue;
            }
            self.visit(value);
            for field in fields.clone() {
                self.visit(&field[index]);
            }
        }
    }

    fn visit(&mut self, value: &Value) {
        match value {
            Value::Table(TableInstance { columns, collection_id, .. })
            | Value::Columns(ColumnsInstance { columns, collection_id, .. }) => {
                self.visit_columns(columns, &[]);
                self.collections += 1;
                if let Some(id) = collection_id {
                    if self.ids.len() < MAX_COLLECTIONS {
                        self.ids.push(*id);
                    }
                }
            }
            Value::Ref(RefTarget::Heap { alloc_id, .. }) => self.heap_ids.push(*alloc_id),
            Value::Struct { fields, .. }
            | Value::Enum { payload: fields, .. }
            | Value::Tuple(fields)
            | Value::Array(fields) => {
                for field in fields {
                    self.visit(field);
                }
            }
            _ => {}
        }
    }
}

type LiteralPool = Option<Arc<std::collections::HashSet<Arc<[u8]>>>>;

fn requires_parking(function: &slime_mir::Function) -> bool {
    matches!(
        function.intrinsic,
        Some(MirIntrinsic::ChanRecvWait { .. } | MirIntrinsic::ChanSendWait { .. })
    )
}

fn parked_task_error() -> VmError {
    VmError::Runtime(
        "[E0426] Chan.recv_wait / Chan.send_wait require parked-task resumption, which is unavailable on the single-threaded VM (use Chan.recv_state / Chan.try_send_owned, or run on --backend jit|native)".into(),
    )
}

/// Cached `VmImage` metadata (`StaticBytes` literal set, first `is_step`
/// `FuncId`, and `requires_parking`). Valid only for the module it was built
/// from, or after leaf-only patches that preserve all three invariants.
#[derive(Clone)]
pub struct VmImageCache {
    literals: LiteralPool,
    step: Option<FuncId>,
    needs_parking: bool,
}

impl VmImageCache {
    pub fn new(module: &Module) -> Self {
        let mut pool = std::collections::HashSet::new();
        let mut step = None;
        let mut needs_parking = false;
        for function in &module.functions {
            needs_parking |= requires_parking(function);
            if step.is_none() && function.is_step {
                step = Some(function.id);
            }
            for stmt in function.blocks.iter().flat_map(|b| &b.stmts) {
                if let Statement::Assign { rvalue: Rvalue::StaticBytes(bytes), .. } = stmt {
                    if !pool.contains(bytes.as_slice()) {
                        pool.insert(Arc::from(bytes.as_slice()));
                    }
                }
            }
        }
        let literals = (!pool.is_empty()).then(|| Arc::new(pool));
        Self { literals, step, needs_parking }
    }
}

/// Read-only data compiled once for a group of isolated VM invocations.
pub struct VmImage<'m> {
    module: &'m Module,
    literals: LiteralPool,
    step: Option<FuncId>,
    needs_parking: bool,
}

impl<'m> VmImage<'m> {
    pub fn new(module: &'m Module) -> Self {
        Self::from_cache(module, &VmImageCache::new(module))
    }

    /// Bind `cache` to `module`. Callers must guarantee `cache` matches
    /// `module`'s `StaticBytes` literals, first `is_step` function, and
    /// parking-intrinsic presence; otherwise `Vm::call` may return stale
    /// metadata or panic on a missing literal.
    pub fn from_cache(module: &'m Module, cache: &VmImageCache) -> Self {
        Self {
            module,
            literals: cache.literals.clone(),
            step: cache.step,
            needs_parking: cache.needs_parking,
        }
    }

    pub fn module(&self) -> &'m Module {
        self.module
    }

    pub fn default_step(&self) -> Option<FuncId> {
        self.step
    }

    /// No globals, handles, counters, capabilities or output cross this boundary.
    pub fn instantiate(&self) -> Vm<'m> {
        Vm::from_image(self, VmConfig::default())
    }
}

struct PendingChild {
    function: FuncId,
    on_cancel: Option<FuncId>,
    discard: Option<FuncId>,
    context: u64,
}

#[derive(Default)]
struct VmTaskScope {
    ready: VecDeque<PendingChild>,
    limit: Option<usize>,
    failed: i32,
    admitted: u64,
    cleanups: Vec<(FuncId, u64)>,
}

/// Deterministic MIR Reference Oracle interpreter.
pub struct Vm<'m> {
    pub module: &'m Module,
    // The public module reference can be replaced. Only reuse preflight for
    // the exact immutable module checked when constructing the image.
    checked_module: &'m Module,
    needs_parking: bool,
    pub config: VmConfig,
    pub globals: Vec<Value>,
    pub tick: u64,
    pub steps: u64,
    pub alloc_count: u64,
    pub free_count: u64,
    pub drop_count: u64,
    collection_trace: Option<Box<CollectionTrace>>,
    frames: Vec<Frame>,
    literals: LiteralPool,
    temp_cells: HashMap<u64, Value>,
    next_temp_id: u64,
    heap_cells: HashMap<u64, Value>,
    next_heap_id: u64,
    shared_cells: HashMap<u64, (Arc<AtomicU64>, Value)>,
    next_shared_id: u64,
    borrowed_fat_refs: HashMap<u64, RefTarget>,
    next_fat_ref_id: u64,
    fat_cell_vtables: HashMap<u64, VtableId>,
    extern_c: ExternCRegistry,
    extern_c_tainted: bool,
    atomic_u64s: HashMap<u64, Arc<AtomicU64>>,
    atomic_bools: HashMap<u64, Arc<AtomicBool>>,
    chans: HashMap<u64, VmChan>,
    locks: HashMap<u64, VmLock>,
    task_schedule: Option<crate::TaskSchedule>,
    task_id: u32,
    last_task_id: u32,
    task_scopes: HashMap<u64, VmTaskScope>,
    next_sync_id: u64,
    edge_trace: Option<Vec<BranchEdgeEvent>>,
    last_trap: Option<VmTrapDetail>,
    stdout: String,
}

impl<'m> Vm<'m> {
    pub fn new(module: &'m Module) -> Self {
        Self::with_config(module, VmConfig::default())
    }

    pub fn with_config(module: &'m Module, config: VmConfig) -> Self {
        Self::from_image(&VmImage::new(module), config)
    }

    fn from_image(image: &VmImage<'m>, config: VmConfig) -> Self {
        let module = image.module;
        let globals = module.globals.iter().map(|g| const_to_value(&g.init)).collect();
        Self {
            literals: image.literals.clone(),
            checked_module: module,
            needs_parking: image.needs_parking,
            module,
            config,
            globals,
            tick: 0,
            steps: 0,
            alloc_count: 0,
            free_count: 0,
            drop_count: 0,
            collection_trace: None,
            frames: Vec::new(),
            temp_cells: HashMap::new(),
            next_temp_id: 1,
            heap_cells: HashMap::new(),
            next_heap_id: 1,
            shared_cells: HashMap::new(),
            next_shared_id: 1,
            borrowed_fat_refs: HashMap::new(),
            next_fat_ref_id: 1,
            fat_cell_vtables: HashMap::new(),
            extern_c: ExternCRegistry::new(),
            extern_c_tainted: false,
            atomic_u64s: HashMap::new(),
            atomic_bools: HashMap::new(),
            chans: HashMap::new(),
            locks: HashMap::new(),
            task_schedule: None,
            task_id: 0,
            last_task_id: 0,
            task_scopes: HashMap::new(),
            next_sync_id: 1,
            edge_trace: None,
            last_trap: None,
            stdout: String::new(),
        }
    }

    /// Start tracking collection identity before replay. Enabling twice
    /// must never erase evidence already gathered by the caller.
    pub fn trace_collections(&mut self) {
        self.collection_trace.get_or_insert_with(Box::default);
    }

    /// Return the creation count and ordered automatic collection releases.
    /// Host values and imported snapshots have no local creation identity.
    pub fn collection_releases(&self) -> Result<(u32, &[CollectionId]), &'static str> {
        let trace = self.collection_trace.as_ref().ok_or("collection tracing disabled")?;
        if trace.incomplete {
            return Err("collection trace exceeded its limit or has an unknown owner");
        }
        Ok((trace.created, &trace.released))
    }

    /// Index of the first release caused by the terminal scalar failure.
    /// The full trace remains available for cleanup and saved-test checks.
    pub fn trap_cleanup_start(&self) -> Option<usize> {
        self.collection_trace.as_ref()?.cleanup_start
    }

    /// Structured metadata for the most recent trap recorded by this VM instance.
    pub fn last_trap(&self) -> Option<&VmTrapDetail> {
        self.last_trap.as_ref()
    }

    /// Borrow the safe-Rust `extern "c"` dispatch registry for this VM.
    pub fn extern_c(&self) -> &ExternCRegistry {
        &self.extern_c
    }

    /// Mutably borrow the safe-Rust `extern "c"` dispatch registry to register C symbols.
    pub fn extern_c_mut(&mut self) -> &mut ExternCRegistry {
        &mut self.extern_c
    }

    /// True if any executed `extern "c"` call crossed a `MutPtr<T>` (`boundary_tainted`) edge.
    pub fn is_boundary_tainted(&self) -> bool {
        self.extern_c_tainted || self.extern_c.is_boundary_tainted()
    }

    /// Inspect the live strong atomic reference count of a `Shared<T>` handle.
    pub fn shared_refcount(&self, handle: u64) -> Option<u64> {
        self.shared_cells
            .get(&handle)
            .map(|(rc, _)| rc.load(Ordering::Acquire))
    }

    fn run_nested_call(
        &mut self,
        fid: FuncId,
        args: Vec<Value>,
        span: Span,
        caps: &mut dyn CapabilityProvider,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<Value, VmError> {
        let base_depth = self.frames.len();
        if base_depth == 0 {
            self.last_trap = None;
            if let Some(trace) = &mut self.collection_trace {
                trace.pending = None;
                trace.cleanup_start = None;
            }
        }
        let first_temp = self.next_temp_id;
        self.push_frame(fid, args, None, BlockId(0), true, span)?;
        let result = self.run_until_depth(base_depth, caps, tracer);
        if result.is_err() {
            // A trap bypasses Return and callback writeback. Discard this
            // invocation's frames and scratch cells, preserving the caller's
            // references, cumulative step budget and observable writes.
            self.frames.truncate(base_depth);
            self.temp_cells.retain(|&id, _| id < first_temp);
        }
        result
    }

    fn exec_extern_c_call(
        &mut self,
        eid: ExternFnId,
        args: Vec<Value>,
    ) -> Result<Value, VmError> {
        let ext = self
            .module
            .extern_fns
            .get(eid.index())
            .ok_or_else(|| VmError::Runtime(format!("invalid ExternFnId {:?}", eid)))?;
        if ext.has_mut_ptr() {
            self.extern_c_tainted = true;
        }
        let sym = ext.symbol.clone();
        self.extern_c.call(&sym, &args).map_err(VmError::Runtime)
    }

    fn extract_carrier_u64(val: &Value, label: &str) -> Result<u64, VmError> {
        match val {
            Value::Struct { fields, .. } if !fields.is_empty() => match fields[0] {
                Value::U64(h) => Ok(h),
                _ => Err(VmError::Runtime(format!("{label} field 0 must be u64"))),
            },
            Value::U64(h) => Ok(*h),
            _ => Err(VmError::Runtime(format!("{label} expected struct/u64 carrier"))),
        }
    }

    fn extract_fat_pair(val: &Value) -> Result<(u64, u64), VmError> {
        match val {
            Value::Struct { fields, .. } if fields.len() == 2 => match (&fields[0], &fields[1]) {
                (Value::U64(data), Value::U64(vt)) => Ok((*data, *vt)),
                _ => Err(VmError::Runtime("fat pointer fields must be (u64, u64)".into())),
            },
            _ => Err(VmError::Runtime("expected fat-pointer struct (data, vtable)".into())),
        }
    }

    fn drop_fat_object(
        &mut self,
        data_id: u64,
        vt_id: u64,
        owned: bool,
        span: Span,
        caps: &mut dyn CapabilityProvider,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<(), VmError> {
        if !owned {
            self.borrowed_fat_refs.remove(&data_id);
            return Ok(());
        }
        let Some(val) = self.heap_cells.remove(&data_id) else {
            return Err(self.record_trap(
                TrapCode::StaleHandle,
                TrapOperandKind::None,
                data_id,
                vt_id,
                "double-drop or invalid owned fat pointer",
                span,
            ));
        };
        let vt = self
            .fat_cell_vtables
            .remove(&data_id)
            .unwrap_or(VtableId(vt_id as u32));
        if let Some(drop_fn) = self.module.vtables.get(vt.index()).and_then(|v| v.drop_fn) {
            if matches!(
                self.module.functions[drop_fn.index()].locals.first().map(|l| &l.ty),
                Some(Type::Ref { .. })
            ) {
                self.heap_cells.insert(data_id, val);
                let _ = self.run_nested_call(
                    drop_fn,
                    vec![Value::Ref(RefTarget::Heap {
                        alloc_id: data_id,
                        steps: Vec::new(),
                    })],
                    span,
                    caps,
                    tracer,
                )?;
                let _ = self.heap_cells.remove(&data_id);
            } else {
                let _ = self.run_nested_call(drop_fn, vec![val], span, caps, tracer)?;
            }
        }
        self.free_count += 1;
        self.drop_count += 1;
        Ok(())
    }

    fn write_ref_simple(&mut self, rt: &RefTarget, val: Value, span: Span) -> Result<(), VmError> {
        self.mutate_target(rt, span, |slot, steps| {
            if steps.is_empty() {
                *slot = val;
                Ok(())
            } else {
                Err(VmError::Runtime("nested projection ref write unsupported in intrinsic".into()))
            }
        })
    }

    /// Dispatch one admitted child. A successful return makes one slot
    /// available, even if other children are still waiting for their turn.
    fn run_ready_child(
        &mut self,
        scope: &mut VmTaskScope,
        span: Span,
        caps: &mut dyn CapabilityProvider,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<(), VmError> {
        let index = match &mut self.task_schedule {
            Some(schedule) if scope.ready.len() > 1 => schedule.select(scope.ready.len())?,
            _ => 0,
        };
        let child = scope.ready.remove(index).expect("admitted child");
        if let Some(cleanup) = child.on_cancel {
            scope.cleanups.push((cleanup, child.context));
        }
        let item = (child.function, None, child.context);
        let result = self.run_vm_task_items(&[item], span, caps, tracer);
        if let Ok(Value::I32(0)) = result {
            return Ok(());
        }
        // A child that never ran still owns its capture wrapper. Started
        // children have already released it and only need their cancel hooks.
        for pending in scope.ready.drain(..).rev() {
            if let Some(discard) = pending.discard {
                let _ = self.run_nested_call(discard, vec![Value::U64(pending.context)], span, caps, tracer);
            }
        }
        for (cleanup, context) in scope.cleanups.drain(..).rev() {
            let _ = self.run_nested_call(cleanup, vec![Value::U64(context)], span, caps, tracer);
        }
        let Value::I32(rc) = result? else {
            return Err(VmError::Runtime("invalid child status".into()));
        };
        scope.failed = rc;
        Ok(())
    }

    fn run_vm_task_items(
        &mut self,
        items: &[(FuncId, Option<FuncId>, u64)],
        span: Span,
        caps: &mut dyn CapabilityProvider,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<Value, VmError> {
        let parent = self.task_id;
        let base = self.last_task_id;
        self.last_task_id = u32::try_from(items.len())
            .ok()
            .and_then(|count| base.checked_add(count))
            .ok_or_else(|| VmError::Runtime("VM task identity exhausted".into()))?;
        let mut invoke = |vm: &mut Self, index: usize, function: FuncId| {
            vm.task_id = base + index as u32 + 1;
            let result = vm.run_nested_call(function, vec![Value::U64(items[index].2)], span, caps, tracer);
            vm.task_id = parent;
            result
        };
        let mut armed = Vec::new();
        let mut trap_rc = 0i32;
        // Preserve the ordinary VM's allocation-free traversal. Only a
        // controlled run needs a permutation of the original spawn indices.
        let mut pending = self.task_schedule.as_ref().filter(|_| items.len() > 1)
            .map(|_| (0..items.len()).collect::<Vec<_>>());
        for i in 0..items.len() {
            let index = match (&mut self.task_schedule, &mut pending) {
                (Some(schedule), Some(tasks)) => {
                    if i + 1 < tasks.len() {
                        let offset = schedule.select(tasks.len() - i)?;
                        tasks.swap(i, i + offset);
                    }
                    tasks[i]
                }
                _ => i,
            };
            let (tf, cancel_fn, _) = items[index];
            if let Some(cf) = cancel_fn {
                armed.push((index, cf));
            }
            match invoke(self, index, tf) {
                Ok(Value::I32(0)) | Ok(Value::Unit) => {}
                Ok(Value::I32(code)) => {
                    trap_rc = code;
                    break;
                }
                Err(VmError::Trap { code, .. }) => {
                    trap_rc = code as i32;
                    break;
                }
                Err(e) => return Err(e),
                _ => {}
            }
        }
        if trap_rc != 0 {
            for (index, cf) in armed.into_iter().rev() {
                let _ = invoke(self, index, cf);
            }
        }
        Ok(Value::I32(trap_rc))
    }

    #[allow(clippy::too_many_arguments)]
    fn vm_par_reduce(
        &mut self,
        start: usize,
        end: usize,
        leaf: usize,
        identity: &Value,
        map_leaf: FuncId,
        merge: FuncId,
        user_ctx: u64,
        span: Span,
        caps: &mut dyn CapabilityProvider,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<Value, VmError> {
        let n = end - start;
        if n <= leaf {
            let hid = self.next_heap_id;
            self.next_heap_id += 1;
            self.heap_cells.insert(hid, identity.clone());
            let res = self.run_nested_call(
                map_leaf,
                vec![
                    Value::U64(start as u64),
                    Value::U64(end as u64),
                    Value::Ref(RefTarget::Heap { alloc_id: hid, steps: Vec::new() }),
                    Value::U64(user_ctx),
                ],
                span,
                caps,
                tracer,
            );
            let acc = self.heap_cells.remove(&hid).ok_or_else(|| VmError::Runtime("par leaf cell missing".into()))?;
            let _ = res?;
            return Ok(acc);
        }
        let mid = start + n / 2;
        let left = self.vm_par_reduce(start, mid, leaf, identity, map_leaf, merge, user_ctx, span, caps, tracer)?;
        let right = self.vm_par_reduce(mid, end, leaf, identity, map_leaf, merge, user_ctx, span, caps, tracer)?;
        let hl = self.next_heap_id;
        self.next_heap_id += 1;
        let hr = self.next_heap_id;
        self.next_heap_id += 1;
        let ho = self.next_heap_id;
        self.next_heap_id += 1;
        self.heap_cells.insert(hl, left);
        self.heap_cells.insert(hr, right);
        self.heap_cells.insert(ho, identity.clone());
        let res = self.run_nested_call(
            merge,
            vec![
                Value::Ref(RefTarget::Heap { alloc_id: hl, steps: Vec::new() }),
                Value::Ref(RefTarget::Heap { alloc_id: hr, steps: Vec::new() }),
                Value::Ref(RefTarget::Heap { alloc_id: ho, steps: Vec::new() }),
                Value::U64(user_ctx),
            ],
            span,
            caps,
            tracer,
        );
        let _ = self.heap_cells.remove(&hl);
        let _ = self.heap_cells.remove(&hr);
        let out = self.heap_cells.remove(&ho).ok_or_else(|| VmError::Runtime("par merge cell missing".into()))?;
        let _ = res?;
        Ok(out)
    }

    fn exec_mir_intrinsic(
        &mut self,
        intr: MirIntrinsic,
        mut args: Vec<Value>,
        span: Span,
        caps: &mut dyn CapabilityProvider,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<Value, VmError> {
        match intr {
            MirIntrinsic::SharedNew { shared_struct, .. } => {
                let val = args
                    .pop()
                    .ok_or_else(|| VmError::Runtime("SharedNew expects 1 argument".into()))?;
                let id = self.next_shared_id;
                self.next_shared_id += 1;
                self.alloc_count += 1;
                self.shared_cells
                    .insert(id, (Arc::new(AtomicU64::new(1)), val));
                Ok(Value::Struct {
                    id: shared_struct,
                    fields: vec![Value::U64(id)],
                })
            }
            MirIntrinsic::SharedClone { shared_struct } => {
                let h = Self::extract_carrier_u64(
                    args.first()
                        .ok_or_else(|| VmError::Runtime("SharedClone expects 1 argument".into()))?,
                    "Shared",
                )?;
                let Some((rc, _)) = self.shared_cells.get(&h) else {
                    return Err(self.record_trap(
                        TrapCode::StaleHandle,
                        TrapOperandKind::None,
                        h,
                        0,
                        "Shared<T> clone on dropped handle",
                        span,
                    ));
                };
                rc.fetch_add(1, Ordering::Relaxed);
                Ok(Value::Struct {
                    id: shared_struct,
                    fields: vec![Value::U64(h)],
                })
            }
            MirIntrinsic::SharedGet { .. } => {
                let h = Self::extract_carrier_u64(
                    args.first()
                        .ok_or_else(|| VmError::Runtime("SharedGet expects 1 argument".into()))?,
                    "Shared",
                )?;
                let Some((_, val)) = self.shared_cells.get(&h) else {
                    return Err(self.record_trap(
                        TrapCode::StaleHandle,
                        TrapOperandKind::None,
                        h,
                        0,
                        "Shared<T> deref on dropped handle",
                        span,
                    ));
                };
                Ok(val.clone())
            }
            MirIntrinsic::SharedRefCount { .. } => {
                let h = Self::extract_carrier_u64(
                    args.first().ok_or_else(|| {
                        VmError::Runtime("SharedRefCount expects 1 argument".into())
                    })?,
                    "Shared",
                )?;
                let rc = self
                    .shared_cells
                    .get(&h)
                    .map_or(0, |(c, _)| c.load(Ordering::Acquire));
                Ok(Value::U64(rc))
            }
            MirIntrinsic::SharedDrop { drop_fn, .. } => {
                let h = Self::extract_carrier_u64(
                    args.first()
                        .ok_or_else(|| VmError::Runtime("SharedDrop expects 1 argument".into()))?,
                    "Shared",
                )?;
                let Some((rc, _)) = self.shared_cells.get(&h) else {
                    return Err(self.record_trap(
                        TrapCode::StaleHandle,
                        TrapOperandKind::None,
                        h,
                        0,
                        "Shared<T> double-drop",
                        span,
                    ));
                };
                if rc.fetch_sub(1, Ordering::AcqRel) == 1 {
                    let (_, val) = self.shared_cells.remove(&h).ok_or_else(|| {
                        VmError::Runtime("Shared<T> slot vanished during drop".into())
                    })?;
                    if let Some(df) = drop_fn {
                        if matches!(
                            self.module.functions[df.index()]
                                .locals
                                .first()
                                .map(|l| &l.ty),
                            Some(Type::Ref { .. })
                        ) {
                            let hid = self.next_heap_id;
                            self.next_heap_id += 1;
                            self.heap_cells.insert(hid, val);
                            let res = self.run_nested_call(
                                df,
                                vec![Value::Ref(RefTarget::Heap {
                                    alloc_id: hid,
                                    steps: Vec::new(),
                                })],
                                span,
                                caps,
                                tracer,
                            );
                            let _ = self.heap_cells.remove(&hid);
                            let _ = res?;
                        } else {
                            let _ = self.run_nested_call(df, vec![val], span, caps, tracer)?;
                        }
                    }
                    self.free_count += 1;
                    self.drop_count += 1;
                }
                Ok(Value::Unit)
            }
            MirIntrinsic::FatPtrMake {
                fat_struct,
                vtable,
                owned,
                ..
            } => {
                let val = args
                    .pop()
                    .ok_or_else(|| VmError::Runtime("FatPtrMake expects 1 argument".into()))?;
                let data_id = if owned {
                    let hid = self.next_heap_id;
                    self.next_heap_id += 1;
                    self.alloc_count += 1;
                    self.heap_cells.insert(hid, val);
                    self.fat_cell_vtables.insert(hid, vtable);
                    hid
                } else {
                    let target = match val {
                        Value::Ref(rt) => rt,
                        _ => {
                            return Err(VmError::Runtime(
                                "borrowed dyn FatPtrMake expects a Ref operand".into(),
                            ));
                        }
                    };
                    let rid = self.next_fat_ref_id;
                    self.next_fat_ref_id += 1;
                    self.borrowed_fat_refs.insert(rid, target);
                    rid
                };
                Ok(Value::Struct {
                    id: fat_struct,
                    fields: vec![Value::U64(data_id), Value::U64(vtable.0 as u64)],
                })
            }
            MirIntrinsic::FatPtrCall {
                fat_struct,
                method_index,
                consumes,
            } => {
                if args.is_empty() {
                    return Err(VmError::Runtime("FatPtrCall expects fat pointer arg 0".into()));
                }
                let fat = args.remove(0);
                let (data_id, vt_id) = Self::extract_fat_pair(&fat)?;
                let owned = self
                    .module
                    .fat_ptr_structs
                    .get(&fat_struct)
                    .is_some_and(|d| d.owned);
                let vt = self
                    .module
                    .vtables
                    .get(vt_id as usize)
                    .ok_or_else(|| VmError::Runtime(format!("invalid vtable id {vt_id}")))?;
                let target_fid = *vt
                    .methods
                    .get(method_index as usize)
                    .ok_or_else(|| {
                        VmError::Runtime(format!(
                            "vtable {vt_id} missing method index {method_index}"
                        ))
                    })?;
                let wants_ref = matches!(
                    self.module.functions[target_fid.index()]
                        .locals
                        .first()
                        .map(|l| &l.ty),
                    Some(Type::Ref { .. })
                );
                let recv = if owned {
                    if let Some(&actual_vt) = self.fat_cell_vtables.get(&data_id) {
                        if actual_vt.0 as u64 != vt_id {
                            return Err(self.record_trap(
                                TrapCode::InvalidEnumTag,
                                TrapOperandKind::None,
                                data_id,
                                vt_id,
                                "FatPtrCall vtable mismatch on owned object",
                                span,
                            ));
                        }
                    } else {
                        return Err(self.record_trap(
                            TrapCode::StaleHandle,
                            TrapOperandKind::None,
                            data_id,
                            vt_id,
                            "FatPtrCall on dropped owned object",
                            span,
                        ));
                    }
                    if wants_ref {
                        if !self.heap_cells.contains_key(&data_id) {
                            return Err(self.record_trap(
                                TrapCode::StaleHandle,
                                TrapOperandKind::None,
                                data_id,
                                vt_id,
                                "FatPtrCall on dropped owned object",
                                span,
                            ));
                        }
                        Value::Ref(RefTarget::Heap {
                            alloc_id: data_id,
                            steps: Vec::new(),
                        })
                    } else {
                        self.heap_cells.get(&data_id).cloned().ok_or_else(|| {
                            self.record_trap(
                                TrapCode::StaleHandle,
                                TrapOperandKind::None,
                                data_id,
                                vt_id,
                                "FatPtrCall on dropped owned object",
                                span,
                            )
                        })?
                    }
                } else {
                    let rt = self
                        .borrowed_fat_refs
                        .get(&data_id)
                        .cloned()
                        .ok_or_else(|| {
                            self.record_trap(
                                TrapCode::StaleHandle,
                                TrapOperandKind::None,
                                data_id,
                                vt_id,
                                "FatPtrCall on expired borrowed object",
                                span,
                            )
                        })?;
                    if wants_ref {
                        Value::Ref(rt)
                    } else {
                        self.read_ref_target(&rt, span)?
                    }
                };
                let mut call_args = Vec::with_capacity(args.len() + 1);
                call_args.push(recv);
                call_args.extend(args);
                let ret = self.run_nested_call(target_fid, call_args, span, caps, tracer)?;
                if consumes {
                    self.drop_fat_object(data_id, vt_id, owned, span, caps, tracer)?;
                }
                Ok(ret)
            }
            MirIntrinsic::FatPtrDrop { fat_struct } => {
                let fat = args
                    .first()
                    .ok_or_else(|| VmError::Runtime("FatPtrDrop expects 1 argument".into()))?;
                let (data_id, vt_id) = Self::extract_fat_pair(fat)?;
                let owned = self
                    .module
                    .fat_ptr_structs
                    .get(&fat_struct)
                    .is_some_and(|d| d.owned);
                self.drop_fat_object(data_id, vt_id, owned, span, caps, tracer)?;
                Ok(Value::Unit)
            }
            MirIntrinsic::AtomicU64New => {
                let init = arg_u64(&args, 0, "AtomicU64New")?;
                let id = self.next_sync_id;
                self.next_sync_id += 1;
                self.alloc_count += 1;
                self.atomic_u64s.insert(id, Arc::new(AtomicU64::new(init)));
                Ok(Value::U64(id))
            }
            MirIntrinsic::AtomicU64Load => {
                let h = arg_u64(&args, 0, "AtomicU64Load")?;
                let Some(a) = self.atomic_u64s.get(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "AtomicU64 dropped", span));
                };
                Ok(Value::U64(a.load(Ordering::SeqCst)))
            }
            MirIntrinsic::AtomicU64Store => {
                let h = arg_u64(&args, 0, "AtomicU64Store")?;
                let v = arg_u64(&args, 1, "AtomicU64Store")?;
                let Some(a) = self.atomic_u64s.get(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "AtomicU64 dropped", span));
                };
                a.store(v, Ordering::SeqCst);
                Ok(Value::Unit)
            }
            MirIntrinsic::AtomicU64FetchAdd => {
                let h = arg_u64(&args, 0, "AtomicU64FetchAdd")?;
                let d = arg_u64(&args, 1, "AtomicU64FetchAdd")?;
                let Some(a) = self.atomic_u64s.get(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "AtomicU64 dropped", span));
                };
                Ok(Value::U64(a.fetch_add(d, Ordering::AcqRel)))
            }
            MirIntrinsic::AtomicU64CompareExchange => {
                let h = arg_u64(&args, 0, "AtomicU64CompareExchange")?;
                let exp = arg_u64(&args, 1, "AtomicU64CompareExchange")?;
                let new_v = arg_u64(&args, 2, "AtomicU64CompareExchange")?;
                let Some(a) = self.atomic_u64s.get(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "AtomicU64 dropped", span));
                };
                let prev = match a.compare_exchange(exp, new_v, Ordering::AcqRel, Ordering::Acquire) {
                    Ok(p) | Err(p) => p,
                };
                Ok(Value::U64(prev))
            }
            MirIntrinsic::AtomicU64Drop => {
                let h = arg_u64(&args, 0, "AtomicU64Drop")?;
                if self.atomic_u64s.remove(&h).is_none() {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "AtomicU64 double-drop", span));
                }
                self.free_count += 1;
                self.drop_count += 1;
                Ok(Value::Unit)
            }
            MirIntrinsic::AtomicBoolNew => {
                let Some(Value::Bool(init)) = args.first() else {
                    return Err(VmError::Runtime("AtomicBoolNew expects bool".into()));
                };
                let id = self.next_sync_id;
                self.next_sync_id += 1;
                self.alloc_count += 1;
                self.atomic_bools.insert(id, Arc::new(AtomicBool::new(*init)));
                Ok(Value::U64(id))
            }
            MirIntrinsic::AtomicBoolLoad => {
                let h = arg_u64(&args, 0, "AtomicBoolLoad")?;
                let Some(a) = self.atomic_bools.get(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "AtomicBool dropped", span));
                };
                Ok(Value::Bool(a.load(Ordering::SeqCst)))
            }
            MirIntrinsic::AtomicBoolStore => {
                let h = arg_u64(&args, 0, "AtomicBoolStore")?;
                let Some(Value::Bool(v)) = args.get(1) else {
                    return Err(VmError::Runtime("AtomicBoolStore expects bool".into()));
                };
                let Some(a) = self.atomic_bools.get(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "AtomicBool dropped", span));
                };
                a.store(*v, Ordering::SeqCst);
                Ok(Value::Unit)
            }
            MirIntrinsic::AtomicBoolSwap => {
                let h = arg_u64(&args, 0, "AtomicBoolSwap")?;
                let Some(Value::Bool(v)) = args.get(1) else {
                    return Err(VmError::Runtime("AtomicBoolSwap expects bool".into()));
                };
                let Some(a) = self.atomic_bools.get(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "AtomicBool dropped", span));
                };
                Ok(Value::Bool(a.swap(*v, Ordering::AcqRel)))
            }
            MirIntrinsic::AtomicBoolDrop => {
                let h = arg_u64(&args, 0, "AtomicBoolDrop")?;
                if self.atomic_bools.remove(&h).is_none() {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "AtomicBool double-drop", span));
                }
                self.free_count += 1;
                self.drop_count += 1;
                Ok(Value::Unit)
            }
            MirIntrinsic::ChanNew { .. } => {
                let cap = arg_u64(&args, 0, "ChanNew")?.max(1) as usize;
                let id = self.next_sync_id;
                self.next_sync_id += 1;
                self.alloc_count += 1;
                self.chans.insert(id, VmChan { cap, closed: false, buf: VecDeque::with_capacity(cap.min(64)) });
                Ok(Value::U64(id))
            }
            MirIntrinsic::ChanNewRendezvous { .. } => {
                let id = self.next_sync_id;
                self.next_sync_id += 1;
                self.alloc_count += 1;
                self.chans.insert(id, VmChan { cap: 0, closed: false, buf: VecDeque::new() });
                Ok(Value::U64(id))
            }
            MirIntrinsic::ChanSend { .. } => {
                let h = arg_u64(&args, 0, "ChanSend")?;
                let item = args.get(1).cloned().ok_or_else(|| VmError::Runtime("ChanSend expects item".into()))?;
                let Some(ch) = self.chans.get_mut(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "Chan dropped", span));
                };
                if ch.closed {
                    return Ok(Value::Bool(false));
                }
                if ch.buf.len() >= ch.cap {
                    return Ok(Value::Bool(false));
                }
                ch.buf.push_back(item);
                Ok(Value::Bool(true))
            }
            MirIntrinsic::ChanTrySendOwned { .. } => {
                let h = arg_u64(&args, 0, "ChanTrySendOwned")?;
                let item = args.get(1).cloned().ok_or_else(|| VmError::Runtime("ChanTrySendOwned expects item".into()))?;
                let Some(Value::Ref(rej_rt)) = args.get(2).cloned() else {
                    return Err(VmError::Runtime("ChanTrySendOwned expects &mut T out_rejected".into()));
                };
                let Some(ch) = self.chans.get_mut(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "Chan dropped", span));
                };
                if ch.closed {
                    self.write_ref_simple(&rej_rt, item, span)?;
                    return Ok(Value::I32(-1));
                }
                if ch.buf.len() >= ch.cap {
                    self.write_ref_simple(&rej_rt, item, span)?;
                    return Ok(Value::I32(0));
                }
                ch.buf.push_back(item);
                Ok(Value::I32(1))
            }
            MirIntrinsic::ChanRecv { .. } => {
                let h = arg_u64(&args, 0, "ChanRecv")?;
                let Some(Value::Ref(rt)) = args.get(1).cloned() else {
                    return Err(VmError::Runtime("ChanRecv expects &mut T".into()));
                };
                let Some(ch) = self.chans.get_mut(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "Chan dropped", span));
                };
                if let Some(val) = ch.buf.pop_front() {
                    self.write_ref_simple(&rt, val, span)?;
                    Ok(Value::Bool(true))
                } else {
                    Ok(Value::Bool(false))
                }
            }
            MirIntrinsic::ChanTryRecv { .. } | MirIntrinsic::ChanRecvState { .. } => {
                let h = arg_u64(&args, 0, "ChanTryRecv")?;
                let Some(Value::Ref(rt)) = args.get(1).cloned() else {
                    return Err(VmError::Runtime("ChanTryRecv expects &mut T".into()));
                };
                let Some(ch) = self.chans.get_mut(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "Chan dropped", span));
                };
                if let Some(val) = ch.buf.pop_front() {
                    self.write_ref_simple(&rt, val, span)?;
                    Ok(Value::I32(1))
                } else if ch.closed {
                    Ok(Value::I32(-1))
                } else {
                    Ok(Value::I32(0))
                }
            }
            MirIntrinsic::ChanRecvWait { .. } | MirIntrinsic::ChanSendWait { .. } => {
                Err(parked_task_error())
            }
            MirIntrinsic::NetWait { .. } => {
                let listener = arg_u64(&args, 0, "NetWait")?;
                let Some(Value::Ref(conns_rt)) = args.get(1).cloned() else {
                    return Err(VmError::Runtime("NetWait expects &Vec<TcpStream>".into()));
                };
                let chan_h = arg_u64(&args, 2, "NetWait")?;
                let deadline_ns = arg_u64(&args, 3, "NetWait")?;
                let Some(Value::Ref(out_stream_rt)) = args.get(4).cloned() else {
                    return Err(VmError::Runtime("NetWait expects &mut u64".into()));
                };
                let Some(Value::Ref(out_ready_rt)) = args.get(5).cloned() else {
                    return Err(VmError::Runtime("NetWait expects &mut Vec<usize>".into()));
                };
                let Some(Value::Ref(out_msg_rt)) = args.get(6).cloned() else {
                    return Err(VmError::Runtime("NetWait expects &mut T".into()));
                };
                let conns_val = self.read_ref_target(&conns_rt, span)?;
                let mut stream_handles = Vec::new();
                if let Value::Table(tbl) = conns_val {
                    for i in 0..tbl.len() {
                        if let Ok(Value::U64(sh)) = tbl.get_at(i) {
                            stream_handles.push(sh);
                        }
                    }
                }
                let mut chan_open = true;
                loop {
                    if chan_open {
                        let Some(ch) = self.chans.get_mut(&chan_h) else {
                            return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, chan_h, 0, "Chan dropped", span));
                        };
                        if let Some(val) = ch.buf.pop_front() {
                            self.write_ref_simple(&out_msg_rt, val, span)?;
                            return Ok(Value::U32(2));
                        }
                        if ch.closed {
                            chan_open = false;
                        }
                    }
                    if listener != 0 {
                        match caps.call_in_task(self.task_id, "Net", "tcplistener_accept", &[Value::U64(listener), Value::U64(0)]) {
                            Ok(Value::Enum { variant: 0, payload, .. }) => {
                                if let Some(Value::Tuple(items)) = payload.first() {
                                    if let Some(Value::U64(sh)) = items.first() {
                                        self.write_ref_simple(&out_stream_rt, Value::U64(*sh), span)?;
                                        return Ok(Value::U32(0));
                                    }
                                }
                            }
                            Ok(Value::Enum { variant: 1, payload, .. }) => {
                                if let Some(Value::U32(code)) = payload.first() {
                                    if *code == 3 {
                                        return Err(self.record_trap(TrapCode::MissingCapability, TrapOperandKind::None, 0, 0, "Net.wait denied", span));
                                    }
                                    if *code == 16 {
                                        return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, listener, 0, "listener closed", span));
                                    }
                                }
                            }
                            Err(code) => {
                                return Err(self.record_trap(code, TrapOperandKind::None, 0, 0, "Net.wait denied", span));
                            }
                            _ => {}
                        }
                    }
                    let mut ready = Vec::new();
                    for (i, &sh) in stream_handles.iter().enumerate() {
                        match caps.call_in_task(self.task_id, "Net", "tcpstream_poll_ready", &[Value::U64(sh), Value::U32(1 | 8), Value::U64(0)]) {
                            Ok(Value::Enum { variant: 0, payload, .. }) => {
                                if let Some(Value::U32(ev)) = payload.first() {
                                    if *ev != 0 {
                                        ready.push(i as u64);
                                    }
                                }
                            }
                            Err(code) => {
                                return Err(self.record_trap(code, TrapOperandKind::None, 0, 0, "Net.wait denied", span));
                            }
                            _ => {}
                        }
                    }
                    if !ready.is_empty() {
                        self.mutate_target(&out_ready_rt, span, |slot, steps| {
                            if steps.is_empty() {
                                if let Value::Table(ref mut tbl) = slot {
                                    for idx in ready {
                                        let _ = tbl.insert(Value::U64(idx));
                                    }
                                }
                                Ok(())
                            } else {
                                Err(VmError::Runtime("nested projection ref write unsupported in NetWait".into()))
                            }
                        })?;
                        return Ok(Value::U32(1));
                    }
                    if deadline_ns == 0 {
                        return Ok(Value::U32(3));
                    }
                    let now = match caps.call_in_task(self.task_id, "Clock", "now_ns", &[]) {
                        Ok(Value::U64(ns)) => ns,
                        _ => 0,
                    };
                    if deadline_ns != u64::MAX && now >= deadline_ns {
                        return Ok(Value::U32(3));
                    }
                    let sleep_dur = if deadline_ns == u64::MAX {
                        std::time::Duration::from_micros(500)
                    } else {
                        std::time::Duration::from_nanos((deadline_ns - now).min(500_000))
                    };
                    std::thread::sleep(sleep_dur);
                }
            }
            MirIntrinsic::ChanClose => {
                let h = arg_u64(&args, 0, "ChanClose")?;
                let Some(ch) = self.chans.get_mut(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "Chan dropped", span));
                };
                ch.closed = true;
                Ok(Value::Unit)
            }
            MirIntrinsic::ChanDrop => {
                let h = arg_u64(&args, 0, "ChanDrop")?;
                if self.chans.remove(&h).is_none() {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "Chan double-drop", span));
                }
                self.free_count += 1;
                self.drop_count += 1;
                Ok(Value::Unit)
            }
            MirIntrinsic::LockNew { .. } => {
                let init = args.into_iter().next().ok_or_else(|| VmError::Runtime("LockNew expects init".into()))?;
                let id = self.next_sync_id;
                self.next_sync_id += 1;
                self.alloc_count += 1;
                self.locks.insert(id, VmLock { locked: false, value: init });
                Ok(Value::U64(id))
            }
            MirIntrinsic::LockAcquire => {
                let h = arg_u64(&args, 0, "LockAcquire")?;
                let Some(lk) = self.locks.get_mut(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "Lock dropped", span));
                };
                if lk.locked {
                    return Err(self.record_trap(TrapCode::Panic, TrapOperandKind::None, h, 0, "re-entrant lock deadlock in VM", span));
                }
                lk.locked = true;
                Ok(Value::Unit)
            }
            MirIntrinsic::LockRelease => {
                let h = arg_u64(&args, 0, "LockRelease")?;
                let Some(lk) = self.locks.get_mut(&h) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "Lock dropped", span));
                };
                lk.locked = false;
                Ok(Value::Unit)
            }
            MirIntrinsic::LockWith { callback, .. } => {
                let h = arg_u64(&args, 0, "LockWith")?;
                let extra = arg_u64(&args, 1, "LockWith")?;
                let val = {
                    let Some(lk) = self.locks.get_mut(&h) else {
                        return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "Lock dropped", span));
                    };
                    if lk.locked {
                        return Err(self.record_trap(TrapCode::Panic, TrapOperandKind::None, h, 0, "re-entrant lock deadlock in VM", span));
                    }
                    lk.locked = true;
                    lk.value.clone()
                };
                let hid = self.next_heap_id;
                self.next_heap_id += 1;
                self.heap_cells.insert(hid, val);
                let res = self.run_nested_call(
                    callback,
                    vec![Value::Ref(RefTarget::Heap { alloc_id: hid, steps: Vec::new() }), Value::U64(extra)],
                    span,
                    caps,
                    tracer,
                );
                let updated = self.heap_cells.remove(&hid);
                if let Some(lk) = self.locks.get_mut(&h) {
                    if let Some(u) = updated {
                        lk.value = u;
                    }
                    lk.locked = false;
                }
                res
            }
            MirIntrinsic::LockDrop => {
                let h = arg_u64(&args, 0, "LockDrop")?;
                if self.locks.remove(&h).is_none() {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, h, 0, "Lock double-drop", span));
                }
                self.free_count += 1;
                self.drop_count += 1;
                Ok(Value::Unit)
            }
            MirIntrinsic::TaskScopeRun { tasks, on_cancel } => {
                let ctx_arg = arg_u64(&args, 0, "TaskScopeRun")?;
                let items: Vec<(FuncId, Option<FuncId>, u64)> = tasks
                    .into_iter()
                    .enumerate()
                    .map(|(i, tf)| (tf, on_cancel.get(i).copied(), ctx_arg))
                    .collect();
                self.run_vm_task_items(&items, span, caps, tracer)
            }
            MirIntrinsic::TaskScopeNew => {
                let id = self.next_sync_id;
                self.next_sync_id += 1;
                self.alloc_count += 1;
                self.task_scopes.insert(id, VmTaskScope::default());
                Ok(Value::U64(id))
            }
            MirIntrinsic::TaskScopeSetLimit => {
                let sid = arg_u64(&args, 0, "TaskScopeSetLimit")?;
                let lim = arg_u64(&args, 1, "TaskScopeSetLimit")?;
                if lim == 0 {
                    return Err(self.record_trap(TrapCode::Panic, TrapOperandKind::None, sid, 0, "tasks(max: ...) limit must be >= 1", span));
                }
                let Some(entry) = self.task_scopes.get_mut(&sid) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, sid, 0, "TaskScope closed", span));
                };
                // The serial VM runs at most one child at a time. A running
                // permit never changes the number of admitted children.
                match args.get(2) {
                    Some(Value::Bool(false)) => entry.limit = Some(lim as usize),
                    Some(Value::Bool(true)) => {}
                    _ => return Err(VmError::Runtime("TaskScopeSetLimit expects a running flag".into())),
                }
                Ok(Value::Unit)
            }
            MirIntrinsic::TaskSpawn { task_fn, on_cancel, discard } => {
                let sid = arg_u64(&args, 0, "TaskSpawn")?;
                let ctx_arg = arg_u64(&args, 1, "TaskSpawn")?;
                let Some(mut scope) = self.task_scopes.remove(&sid) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, sid, 0, "TaskScope closed", span));
                };
                if scope.limit.is_some_and(|limit| scope.ready.len() >= limit) {
                    self.run_ready_child(&mut scope, span, caps, tracer)?;
                }
                let tid = if scope.failed == 0 {
                    scope.admitted += 1;
                    scope.ready.push_back(PendingChild {
                        function: task_fn, on_cancel, discard, context: ctx_arg,
                    });
                    scope.admitted
                } else {
                    // Rejected: generated parent code still owns the context.
                    0
                };
                self.task_scopes.insert(sid, scope);
                Ok(Value::U64(tid))
            }
            MirIntrinsic::TaskScopeJoin => {
                let sid = arg_u64(&args, 0, "TaskScopeJoin")?;
                let Some(mut scope) = self.task_scopes.remove(&sid) else {
                    return Err(self.record_trap(TrapCode::StaleHandle, TrapOperandKind::None, sid, 0, "TaskScope double-join", span));
                };
                self.free_count += 1;
                while !scope.ready.is_empty() {
                    self.run_ready_child(&mut scope, span, caps, tracer)?;
                }
                Ok(Value::I32(scope.failed))
            }
            MirIntrinsic::ParForReduce { map_leaf, merge, .. } => {
                let _threads = arg_u64(&args, 0, "ParForReduce")?;
                let len = arg_u64(&args, 1, "ParForReduce")? as usize;
                let raw_leaf = arg_u64(&args, 2, "ParForReduce")? as usize;
                let leaf = if raw_leaf > 0 { raw_leaf } else { len.div_ceil(256).max(1) };
                let identity = args.get(3).cloned().ok_or_else(|| VmError::Runtime("ParForReduce expects identity".into()))?;
                let user_ctx = arg_u64(&args, 4, "ParForReduce")?;
                if len == 0 {
                    return Ok(identity);
                }
                self.vm_par_reduce(0, len, leaf, &identity, map_leaf, merge, user_ctx, span, caps, tracer)
            }
            MirIntrinsic::FAsinF32 => match args.first() {
                Some(Value::F32(x)) => Ok(Value::F32(slime_math::asinf(*x))),
                _ => Err(VmError::Runtime("FAsinF32 expects f32".into())),
            },
            MirIntrinsic::FAcosF32 => match args.first() {
                Some(Value::F32(x)) => Ok(Value::F32(slime_math::acosf(*x))),
                _ => Err(VmError::Runtime("FAcosF32 expects f32".into())),
            },
            MirIntrinsic::FAsinF64 => match args.first() {
                Some(Value::F64(x)) => Ok(Value::F64(slime_math::asin(*x))),
                _ => Err(VmError::Runtime("FAsinF64 expects f64".into())),
            },
            MirIntrinsic::FAcosF64 => match args.first() {
                Some(Value::F64(x)) => Ok(Value::F64(slime_math::acos(*x))),
                _ => Err(VmError::Runtime("FAcosF64 expects f64".into())),
            },
            MirIntrinsic::ExternCall { extern_id, args: ext_modes } => {
                self.exec_extern_call_intrinsic(extern_id, &ext_modes, args, span)
            }
        }
    }

    fn exec_extern_call_intrinsic(
        &mut self,
        extern_id: ExternFnId,
        ext_modes: &[slime_mir::ExternArgMode],
        args: Vec<Value>,
        span: Span,
    ) -> Result<Value, VmError> {
        let ext = self
            .module
            .extern_fns
            .get(extern_id.index())
            .ok_or_else(|| VmError::Runtime(format!("invalid ExternFnId {extern_id:?}")))?
            .clone();
        if ext.has_mut_ptr() || ext_modes.iter().any(slime_mir::ExternArgMode::is_mut) {
            self.extern_c_tainted = true;
        }
        if args.len() != ext_modes.len() {
            return Err(VmError::Runtime(format!(
                "extern \"c\" `{}` expects {} arg(s), got {}",
                ext.symbol,
                ext_modes.len(),
                args.len()
            )));
        }
        let mut bufs: Vec<Option<Vec<u8>>> = Vec::with_capacity(ext_modes.len());
        for (val, mode) in args.iter().zip(ext_modes) {
            match mode {
                slime_mir::ExternArgMode::Direct => bufs.push(None),
                slime_mir::ExternArgMode::Slice { elem, narrow_bits, .. } => {
                    bufs.push(Some(self.pack_extern_slice(val, elem, *narrow_bits, span)?));
                }
                slime_mir::ExternArgMode::ScalarRef { elem, narrow_bits, .. } => {
                    let inner = match val {
                        Value::Ref(rt) => self.read_ref_target(rt, span)?,
                        other => return Err(VmError::Runtime(format!("expected ref for extern ScalarRef, got {other:?}"))),
                    };
                    bufs.push(Some(encode_extern_scalar(&inner, elem, *narrow_bits)?));
                }
            }
        }
        let mut call_vals = Vec::with_capacity(ext_modes.len());
        for (val, slot) in args.iter().zip(bufs.iter_mut()) {
            if let Some(buf) = slot.as_mut() {
                call_vals.push(Value::U64(buf.as_mut_ptr() as usize as u64));
            } else {
                call_vals.push(val.clone());
            }
        }
        let ret = self.extern_c.call(&ext.symbol, &call_vals).map_err(VmError::Runtime)?;
        for ((val, mode), slot) in args.iter().zip(ext_modes).zip(bufs.iter()) {
            let Some(buf) = slot.as_ref() else { continue };
            match mode {
                slime_mir::ExternArgMode::Slice { mutable: true, elem, narrow_bits, .. } => {
                    self.unpack_extern_slice(val, elem, *narrow_bits, buf, span)?;
                }
                slime_mir::ExternArgMode::ScalarRef { mutable: true, elem, narrow_bits, .. } => {
                    let Value::Ref(rt) = val else {
                        return Err(VmError::Runtime("expected ref for mutable extern ScalarRef".into()));
                    };
                    let decoded = decode_extern_scalar(buf, elem, *narrow_bits)?;
                    self.mutate_target(rt, span, |root, steps| {
                        *step_mut(root, steps, span)? = decoded;
                        Ok(())
                    })?;
                }
                _ => {}
            }
        }
        Ok(ret)
    }

    fn pack_extern_slice(
        &self,
        val: &Value,
        elem: &Type,
        narrow_bits: Option<u32>,
        span: Span,
    ) -> Result<Vec<u8>, VmError> {
        let (target, start, len) = match val {
            Value::Slice { target, start, len } => (target.clone(), *start, *len),
            Value::Ref(rt) => match self.read_ref_target(rt, span)? {
                Value::Slice { target, start, len } => (target, start, len),
                other => return Err(VmError::Runtime(format!("expected slice for extern call, got {other:?}"))),
            },
            other => return Err(VmError::Runtime(format!("expected slice for extern call, got {other:?}"))),
        };
        let stride = extern_elem_byte_size(elem, narrow_bits)?;
        let mut out = Vec::with_capacity(len.saturating_mul(stride));
        match &target {
            RefTarget::StaticBytes { bytes, .. } => {
                let end = start.checked_add(len).ok_or_else(|| trap(TrapCode::OutOfBounds, "extern slice overflow", span))?;
                let slice = bytes.get(start..end).ok_or_else(|| trap(TrapCode::OutOfBounds, "extern slice out of bounds", span))?;
                out.extend_from_slice(slice);
            }
            other => {
                self.inspect_target(other, span, |root, steps| {
                    let base = step_ref(root, steps, span)?;
                    let end = start.checked_add(len).ok_or_else(|| trap(TrapCode::OutOfBounds, "extern slice overflow", span))?;
                    match base {
                        Value::Table(tbl) => {
                            if end > tbl.len() as usize {
                                return Err(trap(TrapCode::OutOfBounds, "extern buffer slice out of bounds", span));
                            }
                            for i in start..end {
                                out.extend_from_slice(&encode_extern_scalar(&tbl.read_row(i), elem, narrow_bits)?);
                            }
                            Ok(())
                        }
                        Value::Array(items) => {
                            let slice = items.get(start..end).ok_or_else(|| trap(TrapCode::OutOfBounds, "extern array slice out of bounds", span))?;
                            for item in slice {
                                out.extend_from_slice(&encode_extern_scalar(item, elem, narrow_bits)?);
                            }
                            Ok(())
                        }
                        bad => Err(VmError::Runtime(format!("unsupported extern slice backing {bad:?}"))),
                    }
                })?;
            }
        }
        Ok(out)
    }

    fn unpack_extern_slice(
        &mut self,
        val: &Value,
        elem: &Type,
        narrow_bits: Option<u32>,
        buf: &[u8],
        span: Span,
    ) -> Result<(), VmError> {
        let (target, start, len) = match val {
            Value::Slice { target, start, len } => (target.clone(), *start, *len),
            Value::Ref(rt) => match self.read_ref_target(rt, span)? {
                Value::Slice { target, start, len } => (target, start, len),
                other => return Err(VmError::Runtime(format!("expected mutable slice for extern call, got {other:?}"))),
            },
            other => return Err(VmError::Runtime(format!("expected mutable slice for extern call, got {other:?}"))),
        };
        let stride = extern_elem_byte_size(elem, narrow_bits)?;
        self.mutate_target(&target, span, |root, steps| {
            let base = step_mut(root, steps, span)?;
            let end = start.checked_add(len).ok_or_else(|| trap(TrapCode::OutOfBounds, "extern slice overflow", span))?;
            match base {
                Value::Table(tbl) => {
                    if end > tbl.len() as usize {
                        return Err(trap(TrapCode::OutOfBounds, "extern buffer slice out of bounds", span));
                    }
                    for i in 0..len {
                        let off = i * stride;
                        let v = decode_extern_scalar(&buf[off..off + stride], elem, narrow_bits)?;
                        tbl.write_row(start + i, v).map_err(|code| trap(code, "extern buffer writeback", span))?;
                    }
                    Ok(())
                }
                Value::Array(items) => {
                    let slice = items.get_mut(start..end).ok_or_else(|| trap(TrapCode::OutOfBounds, "extern array slice out of bounds", span))?;
                    for (i, slot) in slice.iter_mut().enumerate() {
                        let off = i * stride;
                        *slot = decode_extern_scalar(&buf[off..off + stride], elem, narrow_bits)?;
                    }
                    Ok(())
                }
                bad => Err(VmError::Runtime(format!("unsupported mutable extern slice backing {bad:?}"))),
            }
        })
    }

    /// Format the most recent trap identically to `slime-cranelift`, native LLVM
    /// (`slime-rt-c`), and `wasm32` (`slime_host.mjs`).
    ///
    /// `resolve` maps a MIR `Span` to `(file, line, col, expr_label)`.
    pub fn format_last_trap_with(
        &self,
        resolve: impl Fn(Span) -> (String, u32, u32, String),
    ) -> Option<String> {
        let info = self.last_trap.as_ref()?;
        let (file, line, col, expr_label) = resolve(info.span);
        let top_fn = info
            .stack
            .first()
            .and_then(|(fid, _)| self.module.functions.get(fid.index()))
            .map_or("", |f| f.name.as_str());
        let mut frames = Vec::with_capacity(info.stack.len());
        for (i, &(fid, caller_span)) in info.stack.iter().enumerate() {
            let func = self.module.functions.get(fid.index());
            let name = func.map_or("<unknown>", |f| f.name.as_str()).to_string();
            let (ff, fl, fc) = if i == 0 {
                (file.clone(), line, col)
            } else if !caller_span.is_synthetic() {
                let (cf, cl, cc, _) = resolve(caller_span);
                (cf, cl, cc)
            } else if let Some(f) = func {
                let (ff, fl, fc, _) = resolve(f.span);
                (ff, fl, fc)
            } else {
                (String::new(), 0, 0)
            };
            frames.push(TrapFrame {
                function: name,
                file: ff,
                line: fl,
                col: fc,
            });
        }
        Some(format_trap_report(
            info.code,
            &info.detail,
            &file,
            line,
            col,
            top_fn,
            &expr_label,
            &frames,
        ))
    }

    fn record_trap(
        &mut self,
        code: TrapCode,
        operand_kind: TrapOperandKind,
        val0: u64,
        val1: u64,
        site_detail: &str,
        span: Span,
    ) -> VmError {
        let detail = format_trap_detail(operand_kind, val0, val1, code, site_detail);
        let len = self.frames.len();
        let stack = (0..len)
            .rev()
            .map(|i| {
                let site_span = if i + 1 < len {
                    self.frames[i + 1].call_span
                } else {
                    span
                };
                (self.frames[i].func_id, site_span)
            })
            .collect();
        self.last_trap = Some(VmTrapDetail {
            code,
            span,
            operand_kind,
            val0,
            val1,
            detail: detail.clone(),
            stack,
        });
        VmError::Trap {
            code,
            message: detail,
            span,
        }
    }

    fn capture_step_err(&mut self, err: StepErr, span: Span) -> VmError {
        match err {
            StepErr::Trap {
                code,
                kind,
                val0,
                val1,
                detail,
            } => self.record_trap(code, kind, val0, val1, detail, span),
            StepErr::Error(e) => e,
        }
    }

    /// Returns accumulated stdout emitted by `print`/`println`.
    pub fn stdout(&self) -> &str {
        &self.stdout
    }

    /// Returns and clears accumulated stdout emitted by `print`/`println`.
    pub fn take_stdout(&mut self) -> String {
        std::mem::take(&mut self.stdout)
    }

    /// Enables or disables optional MIR branch-edge tracing `(func, from_bb, to_bb)`.
    pub fn set_edge_tracing(&mut self, enabled: bool) {
        if enabled {
            self.edge_trace = Some(Vec::new());
        } else {
            self.edge_trace = None;
        }
    }

    /// Returns and clears accumulated branch-edge events recorded since tracing was enabled.
    pub fn take_edge_trace(&mut self) -> Vec<BranchEdgeEvent> {
        self.edge_trace
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default()
    }

    fn read_str_bytes(&self, val: &Value, span: Span) -> Result<Vec<u8>, VmError> {
        match val {
            Value::Ref(rt) => {
                let inner = self.inspect_target(rt, span, |root, steps| {
                    step_read(root, steps, span)
                })?;
                self.read_str_bytes(&inner, span)
            }
            Value::Slice { target, start, len } => match target {
                RefTarget::StaticBytes { bytes, .. } => {
                    let end = start.checked_add(*len).ok_or_else(|| VmError::Trap {
                        code: TrapCode::OutOfBounds,
                        message: "str slice bounds overflow".into(),
                        span,
                    })?;
                    let slice = bytes.get(*start..end).ok_or_else(|| VmError::Trap {
                        code: TrapCode::OutOfBounds,
                        message: "str slice out of bounds".into(),
                        span,
                    })?;
                    Ok(slice.to_vec())
                }
                other => {
                    let mut out = Vec::with_capacity(*len);
                    self.inspect_target(other, span, |root, steps| {
                        let base = step_ref(root, steps, span)?;
                        match base {
                            Value::Table(tbl) => {
                                let end = start.checked_add(*len).ok_or_else(|| VmError::Trap {
                                    code: TrapCode::OutOfBounds,
                                    message: "str buffer bounds overflow".into(),
                                    span,
                                })?;
                                if end > tbl.len() as usize {
                                    return Err(VmError::Trap {
                                        code: TrapCode::OutOfBounds,
                                        message: "str buffer index out of bounds".into(),
                                        span,
                                    });
                                }
                                for i in *start..end {
                                    if let Value::U32(b) = tbl.read_row(i) {
                                        out.push(b as u8);
                                    }
                                }
                                Ok(())
                            }
                            Value::Array(items) => {
                                let end = start.checked_add(*len).ok_or_else(|| VmError::Trap {
                                    code: TrapCode::OutOfBounds,
                                    message: "str array bounds overflow".into(),
                                    span,
                                })?;
                                let slice = items.get(*start..end).ok_or_else(|| VmError::Trap {
                                    code: TrapCode::OutOfBounds,
                                    message: "str array index out of bounds".into(),
                                    span,
                                })?;
                                for item in slice {
                                    if let Value::U32(b) = item {
                                        out.push(*b as u8);
                                    }
                                }
                                Ok(())
                            }
                            other_val => Err(VmError::Runtime(format!("unsupported str backing {other_val:?}"))),
                        }
                    })?;
                    Ok(out)
                }
            },
            other => Err(VmError::Runtime(format!("expected str slice for print, got {other:?}"))),
        }
    }

    fn read_string_bytes(&self, val: &Value, span: Span) -> Result<Vec<u8>, VmError> {
        match val {
            Value::Ref(rt) => self.inspect_target(rt, span, |root, steps| {
                let v = step_ref(root, steps, span)?;
                extract_table_bytes(v)
            }),
            other => extract_table_bytes(other),
        }
    }

    pub fn read_global(&self, gid: GlobalId) -> Option<&Value> {
        self.globals.get(gid.index())
    }

    pub fn write_global(&mut self, gid: GlobalId, val: Value) -> Result<(), VmError> {
        let slot = self
            .globals
            .get_mut(gid.index())
            .ok_or_else(|| VmError::Runtime(format!("invalid global {:?}", gid)))?;
        *slot = val;
        Ok(())
    }

    /// Run whole tasks in controlled order with no external capability provider.
    /// A default schedule follows the ordinary VM order. Advance it only after
    /// a completed run and use a fresh VM for each independent exploration.
    pub fn call_scheduled(
        &mut self,
        name: &str,
        args: Vec<Value>,
        schedule: &mut crate::TaskSchedule,
    ) -> Result<Value, VmError> {
        self.call_scheduled_with_caps(name, args, schedule, &mut NullCapabilities, None)
    }

    /// Capture the reference dispatch history while tracing the same execution.
    pub fn call_scheduled_with_caps(
        &mut self,
        name: &str,
        args: Vec<Value>,
        schedule: &mut crate::TaskSchedule,
        caps: &mut dyn CapabilityProvider,
        tracer: Option<&mut dyn WriteTraceHook>,
    ) -> Result<Value, VmError> {
        schedule.rewind();
        self.task_schedule = Some(std::mem::take(schedule));
        let result = self.call_by_name_with_caps(name, args, caps, tracer);
        *schedule = self.task_schedule.take().expect("installed VM task schedule");
        if result.is_ok() && !schedule.complete() {
            return Err(VmError::Runtime("task replay stopped before its requested dispatch".into()));
        }
        result
    }

    pub fn call_by_name(&mut self, name: &str, args: Vec<Value>) -> Result<Value, VmError> {
        let mut caps = NullCapabilities;
        self.call_by_name_with_caps(name, args, &mut caps, None)
    }

    pub fn call_by_name_with_caps(
        &mut self,
        name: &str,
        args: Vec<Value>,
        caps: &mut dyn CapabilityProvider,
        tracer: Option<&mut dyn WriteTraceHook>,
    ) -> Result<Value, VmError> {
        let fid = self
            .module
            .func_by_name(name)
            .map(|f| f.id)
            .ok_or_else(|| VmError::Runtime(format!("function `{}` not found", name)))?;
        self.call(fid, args, caps, tracer)
    }

    pub fn call(
        &mut self,
        func_id: FuncId,
        args: Vec<Value>,
        caps: &mut dyn CapabilityProvider,
        mut tracer: Option<&mut dyn WriteTraceHook>,
    ) -> Result<Value, VmError> {
        if !std::ptr::eq(self.module, self.checked_module) {
            self.needs_parking = self.module.functions.iter().any(requires_parking);
            self.checked_module = self.module;
        }
        if self.needs_parking {
            return Err(parked_task_error());
        }
        self.call_with_tracer_ref(func_id, args, caps, &mut tracer)
    }

    fn call_with_tracer_ref(
        &mut self,
        func_id: FuncId,
        args: Vec<Value>,
        caps: &mut dyn CapabilityProvider,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<Value, VmError> {
        self.run_nested_call(func_id, args, Span::synthetic(), caps, tracer)
    }

    /// Calls `func_id` passing `first` via a temporary mutable reference (`mut` param),
    /// returning `(updated_first, return_value)`.
    pub fn call_with_mut_first(
        &mut self,
        func_id: FuncId,
        first: Value,
        mut rest: Vec<Value>,
        caps: &mut dyn CapabilityProvider,
        tracer: Option<&mut dyn WriteTraceHook>,
    ) -> Result<(Value, Value), VmError> {
        let tid = self.alloc_temp(first);
        let mut args = Vec::with_capacity(1 + rest.len());
        args.push(Value::Ref(RefTarget::Temp {
            id: tid,
            steps: Vec::new(),
        }));
        args.append(&mut rest);
        let result = self.call(func_id, args, caps, tracer);
        let updated = self.take_temp(tid);
        result.map(|ret| (updated, ret))
    }

    fn push_frame(
        &mut self,
        func_id: FuncId,
        args: Vec<Value>,
        dst: Option<Place>,
        ret_block: BlockId,
        is_boundary: bool,
        call_span: Span,
    ) -> Result<(), VmError> {
        if self.frames.len() >= self.config.max_call_depth {
            return Err(self.record_trap(
                TrapCode::OutOfMemory,
                TrapOperandKind::CallDepth,
                self.frames.len() as u64,
                self.config.max_call_depth as u64,
                "call stack depth exceeded",
                call_span,
            ));
        }
        let func = self
            .module
            .functions
            .get(func_id.index())
            .ok_or_else(|| VmError::Runtime(format!("invalid FuncId {:?}", func_id)))?;
        if args.len() != func.param_count {
            return Err(VmError::Runtime(format!(
                "function `{}` expects {} args, got {}",
                func.name,
                func.param_count,
                args.len()
            )));
        }
        let mut locals = vec![None; func.locals.len()];
        for (i, a) in args.into_iter().enumerate() {
            locals[i] = Some(a);
        }
        self.frames.push(Frame {
            func_id,
            invocation: self.steps + 1,
            call_span,
            locals,
            block: func.entry_block,
            stmt_idx: 0,
            dst,
            ret_block,
            is_boundary,
        });
        Ok(())
    }

    fn run_until_depth(
        &mut self,
        target_depth: usize,
        caps: &mut dyn CapabilityProvider,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<Value, VmError> {
        loop {
            self.steps += 1;
            if self.steps > self.config.max_steps {
                return Err(VmError::Trap {
                    code: TrapCode::Panic,
                    message: "VM step limit exceeded".into(),
                    span: Span::synthetic(),
                });
            }

            let cur_depth = self.frames.len();
            if cur_depth <= target_depth {
                return Ok(Value::Unit);
            }
            let frame_idx = cur_depth - 1;
            let (func_id, block_id, stmt_idx) = {
                let fr = &self.frames[frame_idx];
                (fr.func_id, fr.block, fr.stmt_idx)
            };
            let func = &self.module.functions[func_id.index()];
            let block = &func.blocks[block_id.index()];

            // A worker failure is observed at its join. Its cleanup must
            // remain in the caller's history, including cancellation.
            if stmt_idx == 0 && self.task_id == 0 && !func.trap_cleanup.is_empty() {
                if let Some(trace) = &mut self.collection_trace {
                    if let Some(&exit) = func.trap_cleanup.get(&block_id) {
                        trace.pending = Some(TrapCleanup {
                            invocation: self.frames[frame_idx].invocation,
                            exit,
                            start: trace.released.len(),
                        });
                    }
                }
            }
            if stmt_idx < block.stmts.len() {
                let stmt = &block.stmts[stmt_idx];
                self.frames[frame_idx].stmt_idx += 1;
                if let Err(err) = self.exec_stmt(frame_idx, stmt, caps, tracer) {
                    self.capture_missing_trap(&err);
                    return Err(err);
                }
            } else {
                let term = &block.terminator;
                let maybe_ret = match self.exec_term(frame_idx, term, caps, tracer) {
                    Ok(v) => v,
                    Err(err) => {
                        self.capture_missing_trap(&err);
                        return Err(err);
                    }
                };
                if let Some(ret_val) = maybe_ret {
                    if self.frames.len() == target_depth {
                        return Ok(ret_val);
                    }
                }
            }
        }
    }

    fn exec_stmt(
        &mut self,
        frame_idx: usize,
        stmt: &Statement,
        caps: &mut dyn CapabilityProvider,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<(), VmError> {
        match stmt {
            Statement::Assign {
                place,
                rvalue,
                span,
            } => {
                let val = self.eval_rvalue(frame_idx, rvalue, *span)?;
                self.write_place(frame_idx, place, val, *span, tracer)?;
            }
            Statement::WriteGlobal {
                global,
                value,
                span,
            } => {
                let val = self.eval_operand(frame_idx, value, *span)?;
                let g = self
                    .globals
                    .get_mut(global.index())
                    .ok_or_else(|| VmError::Runtime(format!("invalid global {:?}", global)))?;
                let trace = tracer.as_deref_mut().is_some_and(|h| h.wants_write(false, &val));
                if let Some(hook) = tracer.as_deref_mut().filter(|_| trace) {
                    let old = std::mem::replace(g, val.clone());
                    let fid = self.frames[frame_idx].func_id;
                    hook.on_write(WriteEvent {
                        task_id: self.task_id,
                        tick: self.tick,
                        frame: self.frames[frame_idx].invocation,
                        target: Some(WriteTarget {
                            frame: 0,
                            slot: global.0,
                            name: self.module.globals[global.index()].name.clone(),
                        }),
                        span: *span,
                        func: fid,
                        local_name: format!("global#{}", global.0),
                        field_path: self.module.globals[global.index()].name.clone(),
                        old_value: Some(old),
                        new_value: val,
                    });
                } else {
                    *g = val;
                }
            }
            Statement::TableReserve {
                table,
                additional,
                span,
            } => {
                let add = self.eval_operand(frame_idx, additional, *span)?;
                let n = as_u32(&add, *span)?;
                let did_alloc = self.with_table_mut(frame_idx, table, *span, |t| Ok(t.reserve(n)))?;
                if did_alloc {
                    self.alloc_count += 1;
                }
            }
            Statement::TableSet {
                table,
                handle,
                value,
                span,
            } => {
                let h = as_handle(&self.eval_operand(frame_idx, handle, *span)?, *span)?;
                let val = self.eval_operand(frame_idx, value, *span)?;
                self.with_table_mut_diag(frame_idx, table, Some(h), None, *span, |t| t.set(h, val))?;
            }
            Statement::TableSetAt {
                table,
                dense_index,
                value,
                span,
            } => {
                let idx = as_u32(&self.eval_operand(frame_idx, dense_index, *span)?, *span)?;
                let val = self.eval_operand(frame_idx, value, *span)?;
                self.with_table_mut_diag(frame_idx, table, None, Some(idx as u64), *span, |t| t.set_at(idx, val))?;
            }
            Statement::TableRemove {
                table,
                handle,
                dst,
                span,
            } => {
                let h = as_handle(&self.eval_operand(frame_idx, handle, *span)?, *span)?;
                let removed =
                    self.with_table_mut_diag(frame_idx, table, Some(h), None, *span, |t| t.remove_stable(h))?;
                if let Some(d) = dst {
                    self.write_place(frame_idx, d, Value::Bool(removed), *span, tracer)?;
                }
            }
            Statement::TableSwapRemove {
                table,
                handle,
                dst,
                span,
            } => {
                let h = as_handle(&self.eval_operand(frame_idx, handle, *span)?, *span)?;
                let removed =
                    self.with_table_mut_diag(frame_idx, table, Some(h), None, *span, |t| t.swap_remove(h))?;
                if let Some(d) = dst {
                    self.write_place(frame_idx, d, Value::Bool(removed), *span, tracer)?;
                }
            }
            Statement::TableRetainMut {
                table,
                callback,
                extra_args,
                span,
            } => {
                let mut extras = Vec::with_capacity(extra_args.len());
                for ea in extra_args {
                    extras.push(self.eval_operand(frame_idx, ea, *span)?);
                }
                let orig_len = self.with_table(frame_idx, table, *span, |t| Ok(t.len()))?;
                let mut keep = Vec::with_capacity(orig_len as usize);
                for dense_idx in 0..orig_len {
                    let row = self.with_table(frame_idx, table, *span, |t| Ok(t.read_row(dense_idx as usize)))?;
                    let tid = self.alloc_temp(row);
                    let mut cb_args = Vec::with_capacity(1 + extras.len());
                    cb_args.push(Value::Ref(RefTarget::Temp {
                        id: tid,
                        steps: Vec::new(),
                    }));
                    cb_args.extend(extras.iter().cloned());
                    let res = self.call_with_tracer_ref(*callback, cb_args, caps, tracer)?;
                    let updated = self.take_temp(tid);
                    self.with_table_mut(frame_idx, table, *span, |t| {
                        t.write_row(dense_idx as usize, updated)
                    })?;
                    keep.push(as_bool(&res, *span)?);
                }
                let removed = self.with_table_mut(frame_idx, table, *span, |t| {
                    let removed = Releases::discarded(&t.columns, &keep);
                    t.compact_by_mask(&keep);
                    Ok(removed)
                })?;
                self.account_releases(removed);
            }
            Statement::ColumnsReserve { columns, additional, span } => {
                let n = as_u32(&self.eval_operand(frame_idx, additional, *span)?, *span)?;
                let did_alloc = self.with_columns_mut(frame_idx, columns, *span, |c| c.reserve(n))?;
                if did_alloc {
                    self.alloc_count += 1;
                }
            }
            Statement::ColumnsClear { columns, span } => {
                let removed = self.with_columns_mut(frame_idx, columns, *span, |c| {
                    let removed = Releases::discarded(&c.columns, &[]);
                    c.clear();
                    Ok(removed)
                })?;
                self.account_releases(removed);
            }
            Statement::ColumnsPush { columns, value, span } => {
                let val = self.eval_operand(frame_idx, value, *span)?;
                let did_alloc = self.with_columns_mut(frame_idx, columns, *span, |c| c.push(val))?;
                if did_alloc {
                    self.alloc_count += 1;
                }
            }
            Statement::ColumnsSetAt { columns, index, value, span } => {
                let idx = as_u32(&self.eval_operand(frame_idx, index, *span)?, *span)?;
                let val = self.eval_operand(frame_idx, value, *span)?;
                self.with_columns_mut_diag(frame_idx, columns, Some(idx as u64), *span, |c| c.set_at(idx, val))?;
            }
            Statement::ColumnsPop { columns, dst, span } => {
                let popped = self.with_columns_mut_diag(frame_idx, columns, Some(0), *span, |c| c.pop())?;
                if let Some(d) = dst {
                    self.write_place(frame_idx, d, popped, *span, tracer)?;
                } else {
                    self.drop_value(popped);
                }
            }
            Statement::ColumnsRemove { columns, index, dst, span } => {
                let idx = as_u32(&self.eval_operand(frame_idx, index, *span)?, *span)?;
                let removed = self.with_columns_mut_diag(frame_idx, columns, Some(idx as u64), *span, |c| c.remove_stable(idx))?;
                if let Some(d) = dst {
                    self.write_place(frame_idx, d, removed, *span, tracer)?;
                } else {
                    self.drop_value(removed);
                }
            }
            Statement::ColumnsSwapRemove { columns, index, dst, span } => {
                let idx = as_u32(&self.eval_operand(frame_idx, index, *span)?, *span)?;
                let removed = self.with_columns_mut_diag(frame_idx, columns, Some(idx as u64), *span, |c| c.swap_remove(idx))?;
                if let Some(d) = dst {
                    self.write_place(frame_idx, d, removed, *span, tracer)?;
                } else {
                    self.drop_value(removed);
                }
            }
            Statement::ColumnsRetainMut { columns, callback, extra_args, span } => {
                let mut extras = Vec::with_capacity(extra_args.len());
                for ea in extra_args {
                    extras.push(self.eval_operand(frame_idx, ea, *span)?);
                }
                let orig_len = self.with_columns(frame_idx, columns, *span, |c| Ok(c.len()))?;
                let mut keep = Vec::with_capacity(orig_len as usize);
                for idx in 0..orig_len {
                    let row = self.with_columns(frame_idx, columns, *span, |c| Ok(c.read_row(idx as usize)))?;
                    let tid = self.alloc_temp(row);
                    let mut cb_args = Vec::with_capacity(1 + extras.len());
                    cb_args.push(Value::Ref(RefTarget::Temp { id: tid, steps: Vec::new() }));
                    cb_args.extend(extras.iter().cloned());
                    let res = self.call_with_tracer_ref(*callback, cb_args, caps, tracer)?;
                    let updated = self.take_temp(tid);
                    self.with_columns_mut(frame_idx, columns, *span, |c| c.write_row(idx as usize, updated))?;
                    keep.push(as_bool(&res, *span)?);
                }
                let removed = self.with_columns_mut(frame_idx, columns, *span, |c| {
                    let removed = Releases::discarded(&c.columns, &keep);
                    c.compact_by_mask(&keep);
                    Ok(removed)
                })?;
                self.account_releases(removed);
            }
            Statement::ColumnsWithAt {
                columns,
                index,
                mutable,
                callback,
                extra_args,
                dst,
                span,
            } => {
                let idx = as_u32(&self.eval_operand(frame_idx, index, *span)?, *span)?;
                let mut extras = Vec::with_capacity(extra_args.len());
                for ea in extra_args {
                    extras.push(self.eval_operand(frame_idx, ea, *span)?);
                }
                let row = self.with_columns_diag(frame_idx, columns, Some(idx as u64), *span, |c| {
                    if idx >= c.len() {
                        return Err(TrapCode::OutOfBounds);
                    }
                    Ok(c.read_row(idx as usize))
                })?;
                let tid = self.alloc_temp(row);
                let mut cb_args = Vec::with_capacity(1 + extras.len());
                cb_args.push(Value::Ref(RefTarget::Temp { id: tid, steps: Vec::new() }));
                cb_args.extend(extras);
                let res = self.call_with_tracer_ref(*callback, cb_args, caps, tracer)?;
                let updated = self.take_temp(tid);
                if *mutable {
                    self.with_columns_mut(frame_idx, columns, *span, |c| {
                        c.write_row(idx as usize, updated)
                    })?;
                }
                if let Some(d) = dst {
                    self.write_place(frame_idx, d, res, *span, tracer)?;
                }
            }
            Statement::Swap { a, b, span } => {
                let va = self.read_place(frame_idx, a, *span)?;
                let vb = self.read_place(frame_idx, b, *span)?;
                self.write_place(frame_idx, a, vb, *span, tracer)?;
                self.write_place(frame_idx, b, va, *span, tracer)?;
            }
            Statement::TablePairMut {
                table,
                handle_a,
                handle_b,
                callback,
                extra_args,
                span,
            } => {
                let ha = as_handle(&self.eval_operand(frame_idx, handle_a, *span)?, *span)?;
                let hb = as_handle(&self.eval_operand(frame_idx, handle_b, *span)?, *span)?;
                let mut extras = Vec::with_capacity(extra_args.len());
                for ea in extra_args {
                    extras.push(self.eval_operand(frame_idx, ea, *span)?);
                }
                let (da, db) =
                    self.with_table_diag(frame_idx, table, Some(ha), None, *span, |t| t.resolve_pair_mut(ha, hb))?;
                let row_a = self.with_table(frame_idx, table, *span, |t| Ok(t.read_row(da)))?;
                let row_b = self.with_table(frame_idx, table, *span, |t| Ok(t.read_row(db)))?;
                let ta = self.alloc_temp(row_a);
                let tb = self.alloc_temp(row_b);
                let mut cb_args = Vec::with_capacity(2 + extras.len());
                cb_args.push(Value::Ref(RefTarget::Temp {
                    id: ta,
                    steps: Vec::new(),
                }));
                cb_args.push(Value::Ref(RefTarget::Temp {
                    id: tb,
                    steps: Vec::new(),
                }));
                cb_args.extend(extras);
                let _ = self.call_with_tracer_ref(*callback, cb_args, caps, tracer)?;
                let ua = self.take_temp(ta);
                let ub = self.take_temp(tb);
                self.with_table_mut(frame_idx, table, *span, |t| {
                    t.write_row(da, ua)?;
                    t.write_row(db, ub)
                })?;
            }
            Statement::TableForEachPairMut {
                table,
                callback,
                extra_args,
                span,
            } => {
                let mut extras = Vec::with_capacity(extra_args.len());
                for ea in extra_args {
                    extras.push(self.eval_operand(frame_idx, ea, *span)?);
                }
                let len = self.with_table(frame_idx, table, *span, |t| Ok(t.len()))?;
                for i in 0..len {
                    for j in (i + 1)..len {
                        let row_a = self
                            .with_table(frame_idx, table, *span, |t| Ok(t.read_row(i as usize)))?;
                        let row_b = self
                            .with_table(frame_idx, table, *span, |t| Ok(t.read_row(j as usize)))?;
                        let ta = self.alloc_temp(row_a);
                        let tb = self.alloc_temp(row_b);
                        let mut cb_args = Vec::with_capacity(2 + extras.len());
                        cb_args.push(Value::Ref(RefTarget::Temp {
                            id: ta,
                            steps: Vec::new(),
                        }));
                        cb_args.push(Value::Ref(RefTarget::Temp {
                            id: tb,
                            steps: Vec::new(),
                        }));
                        cb_args.extend(extras.iter().cloned());
                        let _ = self.call_with_tracer_ref(*callback, cb_args, caps, tracer)?;
                        let ua = self.take_temp(ta);
                        let ub = self.take_temp(tb);
                        self.with_table_mut(frame_idx, table, *span, |t| {
                            t.write_row(i as usize, ua)?;
                            t.write_row(j as usize, ub)
                        })?;
                    }
                }
            }
            Statement::CapabilityCall {
                cap,
                method,
                args,
                dst,
                span,
            } => {
                let mut eval_args = Vec::with_capacity(args.len());
                for a in args {
                    eval_args.push(self.eval_operand(frame_idx, a, *span)?);
                }
                let slice_target = if (cap == "Fs" && method == "file_read")
                    || (cap == "Net" && method == "tcpstream_read")
                    || (cap == "Tls" && method == "tlsstream_read")
                {
                    match eval_args.get(1) {
                        Some(Value::Slice { target, start, len }) => {
                            Some((target.clone(), *start, *len))
                        }
                        _ => None,
                    }
                } else {
                    None
                };
                let (call_method, call_args) = if let Some((_, _, cap_len)) = &slice_target {
                    let mut cargs = vec![eval_args[0].clone(), Value::U64(*cap_len as u64)];
                    if cap == "Net" {
                        if let Some(dl) = eval_args.get(2) {
                            cargs.push(dl.clone());
                        }
                    }
                    let mname = match cap.as_str() {
                        "Fs" => "file_read_into",
                        "Net" => "tcpstream_read_into",
                        _ => "tlsstream_read_into",
                    };
                    (mname, cargs)
                } else {
                    let mut norm_args = Vec::with_capacity(eval_args.len());
                    for v in &eval_args {
                        match v {
                            Value::Slice { .. } => {
                                let bytes = self.read_str_bytes(v, *span)?;
                                norm_args.push(Value::Array(
                                    bytes.into_iter().map(|b| Value::U32(u32::from(b))).collect(),
                                ));
                            }
                            _ => norm_args.push(v.clone()),
                        }
                    }
                    (method.as_str(), norm_args)
                };
                let res = caps.call_in_task(self.task_id, cap, call_method, &call_args);
                if let Some(hook) = tracer.as_deref_mut() {
                    hook.on_capability_in_task(self.task_id, cap, method, &call_args, res.as_ref().map_err(|code| *code));
                }
                let mut res = res.map_err(|code| {
                    let msg = format!("capability call `{}.{}` failed", cap, method);
                    self.record_trap(code, TrapOperandKind::None, 0, 0, &msg, *span)
                })?;
                if let Some((target, start, cap_len)) = slice_target {
                    if let Value::Enum { id, variant: 0, ref payload } = res {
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
                        self.mutate_target(&target, *span, |root, steps| {
                            let base = step_mut(root, steps, *span)?;
                            match base {
                                Value::Table(tbl) => {
                                    for (i, &b) in bytes[..n].iter().enumerate() {
                                        if let Err(code) = tbl.write_row(start + i, Value::U32(u32::from(b))) {
                                            return Err(VmError::Trap {
                                                code,
                                                message: "read buffer write failed".into(),
                                                span: *span,
                                            });
                                        }
                                    }
                                    Ok(())
                                }
                                Value::Array(items) => {
                                    for (i, &b) in bytes[..n].iter().enumerate() {
                                        if let Some(slot) = items.get_mut(start + i) {
                                            *slot = Value::U32(u32::from(b));
                                        }
                                    }
                                    Ok(())
                                }
                                _ => Err(VmError::Runtime("read buffer must be byte array/table".into())),
                            }
                        })?;
                        res = Value::Enum { id, variant: 0, payload: vec![Value::U64(n as u64)] };
                    }
                }
                if let Some(d) = dst {
                    let func = &self.module.functions[self.frames[frame_idx].func_id.index()];
                    if let Ok((dst_ty, _)) = slime_mir::place_type(self.module, func, d) {
                        crate::caps::normalize_cap_value(self.module, &dst_ty, &mut res);
                    }
                    self.write_place(frame_idx, d, res, *span, tracer)?;
                }
            }
            Statement::Print {
                format,
                value,
                newline,
                span,
            } => {
                use slime_mir::PrintFormat;
                let start = self.stdout.len();
                match format {
                    PrintFormat::Empty => {}
                    PrintFormat::Str => {
                        let op = value.as_ref().ok_or_else(|| VmError::Runtime("missing print operand".into()))?;
                        let val = self.eval_operand(frame_idx, op, *span)?;
                        let bytes = self.read_str_bytes(&val, *span)?;
                        self.stdout.push_str(&String::from_utf8_lossy(&bytes));
                    }
                    PrintFormat::String => {
                        let op = value.as_ref().ok_or_else(|| VmError::Runtime("missing print operand".into()))?;
                        let val = self.eval_operand(frame_idx, op, *span)?;
                        let bytes = self.read_string_bytes(&val, *span)?;
                        self.stdout.push_str(&String::from_utf8_lossy(&bytes));
                    }
                    PrintFormat::Bool => {
                        let op = value.as_ref().ok_or_else(|| VmError::Runtime("missing print operand".into()))?;
                        let Value::Bool(b) = self.eval_operand(frame_idx, op, *span)? else {
                            return Err(VmError::Runtime("expected bool for print".into()));
                        };
                        self.stdout.push_str(if b { "true" } else { "false" });
                    }
                    PrintFormat::Signed => {
                        let op = value.as_ref().ok_or_else(|| VmError::Runtime("missing print operand".into()))?;
                        match self.eval_operand(frame_idx, op, *span)? {
                            Value::I32(n) => {
                                use std::fmt::Write as _;
                                let _ = write!(self.stdout, "{n}");
                            }
                            Value::I64(n) => {
                                use std::fmt::Write as _;
                                let _ = write!(self.stdout, "{n}");
                            }
                            other => return Err(VmError::Runtime(format!("expected signed int for print, got {other:?}"))),
                        }
                    }
                    PrintFormat::Unsigned => {
                        let op = value.as_ref().ok_or_else(|| VmError::Runtime("missing print operand".into()))?;
                        match self.eval_operand(frame_idx, op, *span)? {
                            Value::U32(n) => {
                                use std::fmt::Write as _;
                                let _ = write!(self.stdout, "{n}");
                            }
                            Value::U64(n) => {
                                use std::fmt::Write as _;
                                let _ = write!(self.stdout, "{n}");
                            }
                            other => return Err(VmError::Runtime(format!("expected unsigned int for print, got {other:?}"))),
                        }
                    }
                }
                if *newline {
                    self.stdout.push('\n');
                }
                if let Some(hook) = tracer.as_deref_mut() {
                    hook.on_print_in_task(self.task_id, &self.stdout[start..]);
                }
            }
            Statement::Drop { place, span } => {
                if place.is_plain_local() {
                    if let Some(val) = self.frames[frame_idx].locals[place.local.index()].take() {
                        self.drop_value(val);
                    }
                } else if let Ok(val) = self.read_place(frame_idx, place, *span) {
                    let mut no_trace = None;
                    let _ = self.write_place(frame_idx, place, Value::Unit, *span, &mut no_trace);
                    self.drop_value(val);
                }
            }
            Statement::StorageLive { local, .. } => {
                self.frames[frame_idx].locals[local.index()] = None;
            }
            Statement::StorageDead { local, .. } => {
                if let Some(val) = self.frames[frame_idx].locals[local.index()].take() {
                    self.drop_value(val);
                }
            }
            Statement::Assert { cond, code, span } => {
                let c = self.eval_operand(frame_idx, cond, *span)?;
                if !as_bool(&c, *span)? {
                    let msg = self
                        .module
                        .assertion_messages
                        .get(span)
                        .cloned()
                        .unwrap_or_default();
                    if *code == TrapCode::Panic {
                        let frame = &self.frames[frame_idx];
                        let func = &self.module.functions[frame.func_id.index()];
                        let block = &func.blocks[frame.block.index()];
                        let index = frame.stmt_idx.saturating_sub(1);
                        if let Some(op) = slime_mir::trap::task_status_for_assert(self.module, func, block, index) {
                            if let Ok(Value::I32(status)) = self.eval_operand(frame_idx, &op, *span) {
                                return Err(self.record_trap(*code, TrapOperandKind::TaskFailure, status as u32 as u64, 0, "", *span));
                            }
                        }
                    }
                    if *code == TrapCode::InvalidRefinement {
                        let func_id = self.frames[frame_idx].func_id;
                        let block_id = self.frames[frame_idx].block;
                        let stmt_idx = self.frames[frame_idx].stmt_idx.saturating_sub(1);
                        let func = &self.module.functions[func_id.index()];
                        let block = &func.blocks[block_id.index()];
                        if let Some((op, ty)) =
                            slime_mir::refinement_operand_for_assert(func, block, stmt_idx, cond)
                        {
                            if let Ok(val) = self.eval_operand(frame_idx, &op, *span) {
                                let (kind, v0) = match (ty, val) {
                                    (Type::I32, Value::I32(x)) => (TrapOperandKind::RefinementI64, x as i64 as u64),
                                    (Type::I64, Value::I64(x)) => (TrapOperandKind::RefinementI64, x as u64),
                                    (Type::U32, Value::U32(x)) => (TrapOperandKind::RefinementU64, x as u64),
                                    (Type::U64, Value::U64(x)) => (TrapOperandKind::RefinementU64, x),
                                    (Type::F32, Value::F32(x)) => (TrapOperandKind::RefinementF32, x.to_bits() as u64),
                                    (Type::F64, Value::F64(x)) => (TrapOperandKind::RefinementF64, x.to_bits()),
                                    _ => (TrapOperandKind::None, 0),
                                };
                                if kind != TrapOperandKind::None {
                                    return Err(self.record_trap(*code, kind, v0, 0, &msg, *span));
                                }
                            }
                        }
                    }
                    return Err(self.record_trap(*code, TrapOperandKind::None, 0, 0, &msg, *span));
                }
            }
            Statement::Nop { .. } => {}
        }
        Ok(())
    }

    fn account_releases(&mut self, releases: Releases) {
        if let Some(trace) = &mut self.collection_trace {
            trace.record(&releases);
        }
        let mut count = releases.collections;
        for id in releases.heap_ids {
            count += u64::from(self.heap_cells.remove(&id).is_some());
        }
        self.free_count += count;
        self.drop_count += count;
    }

    fn drop_value(&mut self, val: Value) {
        let mut releases = Releases::default();
        releases.visit(&val);
        self.account_releases(releases);
    }

    fn exec_term(
        &mut self,
        frame_idx: usize,
        term: &Terminator,
        caps: &mut dyn CapabilityProvider,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<Option<Value>, VmError> {
        match term {
            Terminator::Goto(b) => {
                self.frames[frame_idx].block = *b;
                self.frames[frame_idx].stmt_idx = 0;
                Ok(None)
            }
            Terminator::Branch {
                cond,
                then_block,
                else_block,
                span,
            } => {
                let c = as_bool(&self.eval_operand(frame_idx, cond, *span)?, *span)?;
                let from = self.frames[frame_idx].block;
                let to = if c { *then_block } else { *else_block };
                if let Some(trace) = self.edge_trace.as_mut() {
                    trace.push(BranchEdgeEvent {
                        func: self.frames[frame_idx].func_id,
                        from,
                        to,
                    });
                }
                self.frames[frame_idx].block = to;
                self.frames[frame_idx].stmt_idx = 0;
                Ok(None)
            }
            Terminator::SwitchInt {
                discr,
                targets,
                otherwise,
                span,
            } => {
                let v = self.eval_operand(frame_idx, discr, *span)?;
                let dv = match v {
                    Value::Bool(b) => b as u64,
                    Value::I32(x) => x as i64 as u64,
                    Value::I64(x) => x as u64,
                    Value::U32(x) => x as u64,
                    Value::U64(x) => x,
                    _ => return Err(VmError::Runtime("SwitchInt expects int or bool".into())),
                };
                let from = self.frames[frame_idx].block;
                let next = targets
                    .iter()
                    .find(|(k, _)| *k == dv)
                    .map(|(_, b)| *b)
                    .unwrap_or(*otherwise);
                if let Some(trace) = self.edge_trace.as_mut() {
                    trace.push(BranchEdgeEvent {
                        func: self.frames[frame_idx].func_id,
                        from,
                        to: next,
                    });
                }
                self.frames[frame_idx].block = next;
                self.frames[frame_idx].stmt_idx = 0;
                Ok(None)
            }
            Terminator::Call {
                callee,
                args,
                dst,
                next,
                span,
            } => {
                let cv = self.eval_operand(frame_idx, callee, *span)?;
                let fid = match cv {
                    Value::Func(fid) => fid,
                    _ => return Err(VmError::Runtime("callee is not a function".into())),
                };
                let mut eval_args = Vec::with_capacity(args.len());
                for a in args {
                    eval_args.push(self.eval_operand(frame_idx, a, *span)?);
                }
                let callee_fn = self
                    .module
                    .functions
                    .get(fid.index())
                    .ok_or_else(|| VmError::Runtime(format!("invalid FuncId {:?}", fid)))?;
                if let Some(eid) = callee_fn.extern_c {
                    let ret = self.exec_extern_c_call(eid, eval_args)?;
                    if let Some(ref d) = dst {
                        self.write_place(frame_idx, d, ret, *span, tracer)?;
                    }
                    self.frames[frame_idx].block = *next;
                    self.frames[frame_idx].stmt_idx = 0;
                    return Ok(None);
                }
                if let Some(intr) = callee_fn.intrinsic.clone() {
                    let ret = self.exec_mir_intrinsic(intr, eval_args, *span, caps, tracer)?;
                    if let Some(ref d) = dst {
                        self.write_place(frame_idx, d, ret, *span, tracer)?;
                    }
                    self.frames[frame_idx].block = *next;
                    self.frames[frame_idx].stmt_idx = 0;
                    return Ok(None);
                }
                self.push_frame(fid, eval_args, dst.clone(), *next, false, *span)?;
                Ok(None)
            }
            Terminator::Return { value, span } => {
                let ret = self.eval_operand(frame_idx, value, *span)?;
                let popped = self
                    .frames
                    .pop()
                    .ok_or_else(|| VmError::Runtime("return with empty call stack".into()))?;
                if !popped.is_boundary {
                    if let Some(caller_idx) = self.frames.len().checked_sub(1) {
                        if let Some(ref d) = popped.dst {
                            self.write_place(caller_idx, d, ret.clone(), *span, tracer)?;
                        }
                        self.frames[caller_idx].block = popped.ret_block;
                        self.frames[caller_idx].stmt_idx = 0;
                    }
                }
                Ok(Some(ret))
            }
            Terminator::Trap { code, span } => {
                if let Some(trace) = &mut self.collection_trace {
                    let frame = &self.frames[frame_idx];
                    trace.cleanup_start = trace.pending.as_ref()
                        .filter(|p| p.invocation == frame.invocation && p.exit == frame.block)
                        .map(|p| p.start);
                }
                if *code == TrapCode::Panic {
                    let func = &self.module.functions[self.frames[frame_idx].func_id.index()];
                    if let Some(op) = slime_mir::trap::task_status_for_trap(self.module, func, *span) {
                        if let Ok(Value::I32(status)) = self.eval_operand(frame_idx, &op, *span) {
                            return Err(self.record_trap(*code, TrapOperandKind::TaskFailure, status as u32 as u64, 0, "", *span));
                        }
                    }
                }
                let msg = self
                    .module
                    .assertion_messages
                    .get(span)
                    .cloned()
                    .unwrap_or_default();
                Err(self.record_trap(*code, TrapOperandKind::None, 0, 0, &msg, *span))
            }
            Terminator::Unreachable { span } => Err(self.record_trap(
                TrapCode::Unreachable,
                TrapOperandKind::None,
                0,
                0,
                "",
                *span,
            )),
        }
    }

    fn eval_rvalue(
        &mut self,
        frame_idx: usize,
        rv: &Rvalue,
        span: Span,
    ) -> Result<Value, VmError> {
        match rv {
            Rvalue::Use(op) => self.eval_operand(frame_idx, op, span),
            Rvalue::Borrow { place, .. } => {
                let target = self.make_ref_target(frame_idx, place, span)?;
                Ok(Value::Ref(target))
            }
            Rvalue::BinaryOp { op, lhs, rhs } => {
                let l = self.eval_operand(frame_idx, lhs, span)?;
                let r = self.eval_operand(frame_idx, rhs, span)?;
                eval_binop(*op, l, r, span).map_err(|e| self.capture_step_err(e, span))
            }
            Rvalue::UnaryOp { op, operand } => {
                let v = self.eval_operand(frame_idx, operand, span)?;
                eval_unop(*op, v, span).map_err(|e| self.capture_step_err(e, span))
            }
            Rvalue::Cast { kind, operand } => {
                let v = self.eval_operand(frame_idx, operand, span)?;
                eval_cast(*kind, v, span).map_err(|e| self.capture_step_err(e, span))
            }
            Rvalue::Aggregate { kind, operands } => {
                let mut vals = Vec::with_capacity(operands.len());
                for op in operands {
                    vals.push(self.eval_operand(frame_idx, op, span)?);
                }
                Ok(match kind {
                    AggregateKind::Struct(sid) => Value::Struct {
                        id: *sid,
                        fields: vals,
                    },
                    AggregateKind::Enum { enum_id, variant } => Value::Enum {
                        id: *enum_id,
                        variant: *variant,
                        payload: vals,
                    },
                    AggregateKind::Tuple => Value::Tuple(vals),
                    AggregateKind::Array(_) => Value::Array(vals),
                    AggregateKind::Vec2 => Value::Vec2([
                        as_f32(&vals[0], span)?,
                        as_f32(&vals[1], span)?,
                    ]),
                    AggregateKind::Vec3 => Value::Vec3([
                        as_f32(&vals[0], span)?,
                        as_f32(&vals[1], span)?,
                        as_f32(&vals[2], span)?,
                    ]),
                    AggregateKind::Vec4 => Value::Vec4([
                        as_f32(&vals[0], span)?,
                        as_f32(&vals[1], span)?,
                        as_f32(&vals[2], span)?,
                        as_f32(&vals[3], span)?,
                    ]),
                    AggregateKind::Mat4 => {
                        let mut m = [0.0f32; 16];
                        for (i, v) in vals.iter().enumerate() {
                            m[i] = as_f32(v, span)?;
                        }
                        Value::Mat4(m)
                    }
                })
            }
            Rvalue::EnumTag(place) => {
                let v = self.read_place(frame_idx, place, span)?;
                match v {
                    Value::Enum { variant, .. } => Ok(Value::U32(variant)),
                    _ => Err(VmError::Runtime("EnumTag on non-enum".into())),
                }
            }
            Rvalue::StaticBytes(bytes) => Ok(Value::Slice {
                target: RefTarget::StaticBytes {
                    bytes: self
                        .literals
                        .as_ref()
                        .and_then(|pool| pool.get(bytes.as_slice()))
                        .expect("module literal pool")
                        .clone(),
                    steps: Vec::new(),
                },
                start: 0,
                len: bytes.len(),
            }),
            Rvalue::Subslice { place, start, end, .. } => {
                let target = self.make_ref_target(frame_idx, place, span)?;
                let (backing, offset, len) = self.slice_window(&target, span)?;
                let target = backing.unwrap_or(target);
                let (Value::U64(lo), Value::U64(hi)) = (
                    self.eval_operand(frame_idx, start, span)?,
                    self.eval_operand(frame_idx, end, span)?,
                ) else {
                    return Err(VmError::Runtime("expected u64 slice bounds".into()));
                };
                if lo > hi {
                    return Err(self.record_trap(
                        TrapCode::OutOfBounds,
                        TrapOperandKind::SliceRange,
                        lo,
                        hi,
                        "",
                        span,
                    ));
                }
                if hi > len as u64 {
                    return Err(self.record_trap(
                        TrapCode::OutOfBounds,
                        TrapOperandKind::Bounds,
                        hi,
                        len as u64,
                        "",
                        span,
                    ));
                }
                Ok(Value::Slice { target, start: offset + lo as usize, len: (hi - lo) as usize })
            }
            Rvalue::Len(place) => {
                let target = self.make_ref_target(frame_idx, place, span)?;
                self.inspect_target(&target, span, |root, path| {
                    let len = match step_ref(root, path, span)? {
                        Value::Array(a) => a.len(),
                        Value::Slice { len, .. } => *len,
                        Value::Table(t) => t.len() as usize,
                        Value::Columns(c) => c.len() as usize,
                        Value::ColumnsView { len, .. } => *len as usize,
                        _ => return Err(VmError::Runtime("Len on unsupported value".into())),
                    };
                    Ok(Value::U32(len as u32))
                })
            }
            Rvalue::ReadGlobal(gid) => self
                .globals
                .get(gid.index())
                .cloned()
                .ok_or_else(|| VmError::Runtime(format!("invalid global {:?}", gid))),
            Rvalue::TableNew { table_id, capacity } => {
                let cap = as_u32(&self.eval_operand(frame_idx, capacity, span)?, span)?;
                let tdef = self
                    .module
                    .tables
                    .get(table_id.index())
                    .ok_or_else(|| VmError::Runtime(format!("invalid table id {:?}", table_id)))?;
                let tt = &self.module.table_types[tdef.elem_type.index()];
                let sid = match tt.elem_ty {
                    Type::Struct(sid) if tt.buffer.is_none() => Some(sid),
                    _ => None,
                };
                let cols = if tt.buffer.is_some() {
                    vec![("value".into(), tt.elem_ty.clone())]
                } else {
                    self.module.soa_columns_for(&tt.elem_ty)
                };
                if cap > 0 {
                    self.alloc_count += 1;
                }
                let mut owner = TableInstance::new(table_id.0, sid, cols, cap);
                if let Some(trace) = &mut self.collection_trace {
                    owner.collection_id = trace.create(CollectionId::Table);
                }
                Ok(Value::Table(owner))
            }
            Rvalue::ColumnsNew { elem_type, capacity } => {
                let cap = as_u32(&self.eval_operand(frame_idx, capacity, span)?, span)?;
                let tt = self
                    .module
                    .table_types
                    .get(elem_type.index())
                    .ok_or_else(|| VmError::Runtime(format!("invalid columns elem type {:?}", elem_type)))?;
                let sid = match tt.elem_ty {
                    Type::Struct(sid) => Some(sid),
                    _ => None,
                };
                let cols = self.module.soa_columns_for(&tt.elem_ty);
                if cap > 0 {
                    self.alloc_count += 1;
                }
                let mut owner = ColumnsInstance::new(sid, cols, cap);
                if let Some(trace) = &mut self.collection_trace {
                    owner.collection_id = trace.create(CollectionId::Columns);
                }
                Ok(Value::Columns(owner))
            }
            Rvalue::ColumnsLen { columns } => {
                let len = self.with_columns(frame_idx, columns, span, |c| Ok(c.len()))?;
                Ok(Value::U32(len))
            }
            Rvalue::ColumnsCap { columns } => {
                let cap = self.with_columns(frame_idx, columns, span, |c| Ok(c.capacity))?;
                Ok(Value::U32(cap))
            }
            Rvalue::ColumnsTryPush { columns, value, result_enum } => {
                let val = self.eval_operand(frame_idx, value, span)?;
                let ok = self.with_columns_mut(frame_idx, columns, span, |c| c.try_push(val))?;
                if ok {
                    Ok(Value::Enum { id: *result_enum, variant: 0, payload: vec![Value::Unit] })
                } else {
                    let err_payload = self
                        .module
                        .enums
                        .get(result_enum.index())
                        .and_then(|e| e.variants.get(1))
                        .map(|v| v.payload.iter().map(|ty| default_value(self.module, ty)).collect())
                        .unwrap_or_default();
                    Ok(Value::Enum { id: *result_enum, variant: 1, payload: err_payload })
                }
            }
            Rvalue::ColumnsGetAt { columns, index } => {
                let idx = as_u32(&self.eval_operand(frame_idx, index, span)?, span)?;
                self.with_columns_diag(frame_idx, columns, Some(idx as u64), span, |c| c.get_at(idx))
            }
            Rvalue::ColumnsProject { columns, fields, .. } => {
                let len = self.with_columns(frame_idx, columns, span, |c| Ok(c.len()))?;
                let owner = self.make_ref_target(frame_idx, columns, span)?;
                Ok(Value::ColumnsView {
                    owner: Box::new(owner),
                    fields: fields.clone(),
                    len,
                })
            }
            Rvalue::ColumnsViewLen { view } => {
                let Value::ColumnsView { len, .. } = self.read_place(frame_idx, view, span)? else {
                    return Err(VmError::Runtime("expected ColumnsView".into()));
                };
                Ok(Value::U32(len))
            }
            Rvalue::ColumnsViewField { view, field_pos } => {
                let Value::ColumnsView { owner, fields, len } = self.read_place(frame_idx, view, span)? else {
                    return Err(VmError::Runtime("expected ColumnsView".into()));
                };
                let Some(&col_idx) = fields.get(*field_pos as usize) else {
                    return Err(VmError::Runtime("column field_pos out of bounds".into()));
                };
                Ok(Value::Slice {
                    target: RefTarget::ColumnSlice { owner, col_idx, steps: Vec::new() },
                    start: 0,
                    len: len as usize,
                })
            }
            Rvalue::TableIntoColumns { table } => {
                let rt = self.make_ref_target(frame_idx, table, span)?;
                let val = self.take_target_value(&rt, span, "table local uninitialized")?;
                let Value::Table(tbl) = val else {
                    return Err(VmError::Runtime("expected Table value".into()));
                };
                Ok(Value::Columns(tbl.into_columns()))
            }
            Rvalue::ColumnsIntoTable { columns, table_id } => {
                let rt = self.make_ref_target(frame_idx, columns, span)?;
                let val = self.take_target_value(&rt, span, "columns local uninitialized")?;
                let Value::Columns(cols) = val else {
                    return Err(VmError::Runtime("expected Columns value".into()));
                };
                if cols.capacity.max(cols.len) > 0 {
                    self.alloc_count += 1;
                }
                Ok(Value::Table(cols.into_table(table_id.0)))
            }
            Rvalue::FreezeBuffer { table } => {
                let bytes = self.with_table_mut(frame_idx, table, span, |t| {
                    if let Some(ref arc) = t.frozen {
                        return Ok(std::sync::Arc::clone(arc));
                    }
                    let mut raw = Vec::with_capacity(t.len() as usize);
                    for i in 0..t.len() {
                        match t.get_at(i)? {
                            Value::U32(b) => raw.push(b as u8),
                            Value::U64(b) => raw.push(b as u8),
                            Value::I32(b) => raw.push(b as u8),
                            _ => return Err(TrapCode::Panic),
                        }
                    }
                    let arc: std::sync::Arc<[u8]> = std::sync::Arc::from(raw);
                    t.frozen = Some(std::sync::Arc::clone(&arc));
                    Ok(arc)
                })?;
                let len = bytes.len();
                Ok(Value::Slice {
                    target: RefTarget::StaticBytes { bytes, steps: Vec::new() },
                    start: 0,
                    len,
                })
            }
            Rvalue::SliceOffset { base, sub } => {
                let bt = self.make_ref_target(frame_idx, base, span)?;
                let st = self.make_ref_target(frame_idx, sub, span)?;
                let (b_back, b_start, b_len) = self.slice_window(&bt, span)?;
                let (s_back, s_start, s_len) = self.slice_window(&st, span)?;
                let b_root = b_back.unwrap_or(bt);
                let s_root = s_back.unwrap_or(st);
                let same_provenance = match (&b_root, &s_root) {
                    (
                        RefTarget::StaticBytes { bytes: a, steps: sa },
                        RefTarget::StaticBytes { bytes: b, steps: sb },
                    ) => std::sync::Arc::ptr_eq(a, b) && sa == sb,
                    _ => b_root == s_root,
                };
                if !same_provenance
                    || s_start < b_start
                    || s_len > b_len
                    || (s_start - b_start) > b_len - s_len
                {
                    return Err(self.record_trap(
                        TrapCode::OutOfBounds,
                        TrapOperandKind::Bounds,
                        s_start as u64,
                        b_len as u64,
                        "",
                        span,
                    ));
                }
                Ok(Value::U64((s_start - b_start) as u64))
            }
            Rvalue::BufferView { table, .. } => {
                let len = self.with_table(frame_idx, table, span, |t| Ok(t.len()))?;
                let target = self.make_ref_target(frame_idx, table, span)?;
                Ok(Value::Slice { target, start: 0, len: len as usize })
            }
            Rvalue::TableLen { table } => {
                let len = self.with_table(frame_idx, table, span, |t| Ok(t.len()))?;
                Ok(Value::U32(len))
            }
            Rvalue::TableContains { table, handle } => {
                let h = as_handle(&self.eval_operand(frame_idx, handle, span)?, span)?;
                let has = self.with_table(frame_idx, table, span, |t| Ok(t.contains(h)))?;
                Ok(Value::Bool(has))
            }
            Rvalue::TableInsert { table, value } => {
                let val = self.eval_operand(frame_idx, value, span)?;
                let (h, did_alloc) =
                    self.with_table_mut(frame_idx, table, span, |t| t.insert(val))?;
                if did_alloc {
                    self.alloc_count += 1;
                }
                Ok(Value::Handle(h))
            }
            Rvalue::TableTryInsert {
                table,
                value,
                result_enum,
            } => {
                let val = self.eval_operand(frame_idx, value, span)?;
                let maybe_h =
                    self.with_table_mut(frame_idx, table, span, |t| t.try_insert(val))?;
                match maybe_h {
                    Some(h) => Ok(Value::Enum {
                        id: *result_enum,
                        variant: 0,
                        payload: vec![Value::Handle(h)],
                    }),
                    None => {
                        let err_payload = self
                            .module
                            .enums
                            .get(result_enum.index())
                            .and_then(|e| e.variants.get(1))
                            .map(|v| {
                                v.payload
                                    .iter()
                                    .map(|ty| default_value(self.module, ty))
                                    .collect()
                            })
                            .unwrap_or_default();
                        Ok(Value::Enum {
                            id: *result_enum,
                            variant: 1,
                            payload: err_payload,
                        })
                    }
                }
            }
            Rvalue::TableGet { table, handle } => {
                let h = as_handle(&self.eval_operand(frame_idx, handle, span)?, span)?;
                self.with_table_diag(frame_idx, table, Some(h), None, span, |t| t.get(h))
            }
            Rvalue::TableGetMut { table, handle } => {
                let h = as_handle(&self.eval_operand(frame_idx, handle, span)?, span)?;
                let slot = self.with_table_diag(frame_idx, table, Some(h), None, span, |t| {
                    let _ = t.resolve_handle(h)?;
                    Ok(h.slot)
                })?;
                let owner = self.make_ref_target(frame_idx, table, span)?;
                Ok(Value::Ref(RefTarget::TableRow {
                    owner: Box::new(owner),
                    slot,
                    row_steps: Vec::new(),
                }))
            }
            Rvalue::TableGetAt { table, dense_index } => {
                let idx = as_u32(&self.eval_operand(frame_idx, dense_index, span)?, span)?;
                self.with_table_diag(frame_idx, table, None, Some(idx as u64), span, |t| t.get_at(idx))
            }
            Rvalue::TableHandleAt { table, dense_index } => {
                let idx = as_u32(&self.eval_operand(frame_idx, dense_index, span)?, span)?;
                let h = self.with_table_diag(frame_idx, table, None, Some(idx as u64), span, |t| t.handle_at(idx))?;
                Ok(Value::Handle(h))
            }
            Rvalue::Alloc { ty, count } => {
                let n = as_u32(&self.eval_operand(frame_idx, count, span)?, span)?;
                self.alloc_count += 1;
                let init = if n <= 1 {
                    default_value(self.module, ty)
                } else {
                    Value::Array(vec![default_value(self.module, ty); n as usize])
                };
                let id = self.next_heap_id;
                self.next_heap_id += 1;
                self.heap_cells.insert(id, init);
                Ok(Value::Ref(RefTarget::Heap {
                    alloc_id: id,
                    steps: Vec::new(),
                }))
            }
        }
    }

    fn alloc_temp(&mut self, val: Value) -> u64 {
        let id = self.next_temp_id;
        self.next_temp_id += 1;
        self.temp_cells.insert(id, val);
        id
    }

    fn take_temp(&mut self, id: u64) -> Value {
        self.temp_cells.remove(&id).unwrap_or(Value::Unit)
    }

    fn eval_operand(
        &mut self,
        frame_idx: usize,
        op: &Operand,
        span: Span,
    ) -> Result<Value, VmError> {
        match op {
            Operand::Const(c) => Ok(const_to_value(c)),
            Operand::FuncRef(fid) => Ok(Value::Func(*fid)),
            Operand::Copy(p) => self.read_place(frame_idx, p, span),
            Operand::Move(p) => {
                // The ownership pass treats a Move of Copy data as a read.
                // Check the projected type: an owning aggregate can contain
                // scalars that remain readable after a field access.
                let function = &self.module.functions[self.frames[frame_idx].func_id.index()];
                let copy = if p.is_plain_local() {
                    self.module.is_type_copy(&function.locals[p.local.index()].ty)
                } else {
                    let (ty, _) = slime_mir::place_type(self.module, function, p)
                        .map_err(VmError::Runtime)?;
                    self.module.is_type_copy(&ty)
                };
                if copy {
                    return self.read_place(frame_idx, p, span);
                }
                if p.is_plain_local() {
                    let val = self.frames[frame_idx].locals[p.local.index()]
                        .take()
                        .ok_or_else(|| VmError::Runtime("reading uninitialized/moved local".into()))?;
                    Ok(val)
                } else {
                    let val = self.read_place(frame_idx, p, span)?;
                    let mut no_trace = None;
                    self.write_place(frame_idx, p, Value::Unit, span, &mut no_trace)?;
                    Ok(val)
                }
            }
        }
    }

    fn eval_steps(
        &self,
        frame_idx: usize,
        projs: &[Projection],
        span: Span,
    ) -> Result<Vec<RefStep>, VmError> {
        let mut steps = Vec::with_capacity(projs.len());
        for p in projs {
            match p {
                Projection::Field(i) => steps.push(RefStep::Field(*i)),
                Projection::Downcast(v) => steps.push(RefStep::Downcast(*v)),
                Projection::Index(idx_local) => {
                    let iv = self.frames[frame_idx].locals[idx_local.index()]
                        .as_ref()
                        .ok_or_else(|| VmError::Runtime("uninitialized index local".into()))?;
                    let idx = match iv {
                        Value::U32(x) => *x as usize,
                        Value::U64(x) => *x as usize,
                        Value::I32(x) if *x >= 0 => *x as usize,
                        Value::I64(x) if *x >= 0 => *x as usize,
                        _ => {
                            return Err(VmError::Trap {
                                code: TrapCode::OutOfBounds,
                                message: "negative or invalid index".into(),
                                span,
                            })
                        }
                    };
                    steps.push(RefStep::Index(idx));
                }
                Projection::Deref => {
                    return Err(VmError::Runtime("unexpected Deref in eval_steps".into()));
                }
            }
        }
        Ok(steps)
    }

    fn make_ref_target(
        &self,
        frame_idx: usize,
        place: &Place,
        span: Span,
    ) -> Result<RefTarget, VmError> {
        let frame = &self.frames[frame_idx];
        let decl = &self.module.functions[frame.func_id.index()].locals[place.local.index()];
        let (mut target, ty, projections) = match place.projections.split_first() {
            Some((Projection::Deref, rest)) => {
                let (Some(Value::Ref(target)), Type::Ref { inner, .. }) =
                    (&frame.locals[place.local.index()], &decl.ty)
                else {
                    return Err(VmError::Runtime("cannot deref non-ref".into()));
                };
                (target.clone(), inner.as_ref(), rest)
            }
            _ => (RefTarget::Local { frame: frame_idx, local: place.local.0, steps: Vec::new() },
                &decl.ty, place.projections.as_slice()),
        };
        let mut tail = self.eval_steps(frame_idx, projections, span)?;
        let slice_index_pos = if ty.is_slice() && matches!(tail.first(), Some(RefStep::Index(_))) {
            Some(0)
        } else if tail.len() > 1 {
            tail.iter().position(|s| matches!(s, RefStep::Index(_)))
        } else {
            None
        };
        if let Some(pos) = slice_index_pos {
            let prefix_target = if pos == 0 {
                target.clone()
            } else {
                let mut pt = target.clone();
                match &mut pt {
                    RefTarget::StaticBytes { steps, .. }
                    | RefTarget::Local { steps, .. }
                    | RefTarget::TableRow { row_steps: steps, .. }
                    | RefTarget::Temp { steps, .. }
                    | RefTarget::Heap { steps, .. }
                    | RefTarget::ColumnSlice { steps, .. } => steps.extend_from_slice(&tail[..pos]),
                }
                pt
            };
            if let (Some(storage), start, len) = self.slice_window(&prefix_target, span)? {
                let RefStep::Index(index) = &mut tail[pos] else {
                    unreachable!("checked index step");
                };
                if *index >= len {
                    return Err(trap(
                        TrapCode::OutOfBounds,
                        &format_trap_detail(
                            TrapOperandKind::Bounds,
                            *index as u64,
                            len as u64,
                            TrapCode::OutOfBounds,
                            "",
                        ),
                        span,
                    ));
                }
                *index += start;
                if !matches!(
                    storage,
                    RefTarget::StaticBytes { .. } | RefTarget::ColumnSlice { .. }
                ) {
                    let slot = self.inspect_target(&storage, span, |root, path| {
                        let Value::Table(t) = step_ref(root, path, span)? else {
                            return Ok(None);
                        };
                        t.handle_at(*index as u32)
                            .map(|h| Some(h.slot))
                            .map_err(|code| trap(code, "invalid buffer index", span))
                    })?;
                    if let Some(slot) = slot {
                        return Ok(RefTarget::TableRow {
                            owner: Box::new(storage),
                            slot,
                            row_steps: tail[pos + 1..].to_vec(),
                        });
                    }
                }
                target = storage;
                tail.drain(..pos);
            }
        }
        match &mut target {
            RefTarget::StaticBytes { steps, .. }
            | RefTarget::Local { steps, .. }
            | RefTarget::TableRow { row_steps: steps, .. }
            | RefTarget::Temp { steps, .. }
            | RefTarget::Heap { steps, .. }
            | RefTarget::ColumnSlice { steps, .. } => steps.extend(tail),
        }
        Ok(target)
    }

    fn read_place(&self, frame_idx: usize, place: &Place, span: Span) -> Result<Value, VmError> {
        let rt = self.make_ref_target(frame_idx, place, span)?;
        self.read_ref_target(&rt, span)
    }

    fn read_ref_target(&self, rt: &RefTarget, span: Span) -> Result<Value, VmError> {
        self.inspect_target(rt, span, |root, path| step_read(root, path, span))
    }

    // Taking a view or inspecting its bounds must never clone the backing array.
    fn slice_window(&self, rt: &RefTarget, span: Span) -> Result<(Option<RefTarget>, usize, usize), VmError> {
        self.inspect_target(rt, span, |root, path| match step_ref(root, path, span)? {
            Value::Array(a) => Ok((None, 0, a.len())),
            Value::Slice { target, start, len } => Ok((Some(target.clone()), *start, *len)),
            _ => Err(VmError::Runtime("expected array or slice".into())),
        })
    }

    fn inspect_target<T>(
        &self,
        rt: &RefTarget,
        span: Span,
        inspect: impl FnOnce(&Value, &[RefStep]) -> Result<T, VmError>,
    ) -> Result<T, VmError> {
        let mut once = Some(inspect);
        self.inspect_target_dyn(rt, span, &mut |v, steps| {
            match once.take() {
                Some(f) => f(v, steps),
                None => Err(VmError::Runtime("inspect_target called twice".into())),
            }
        })
    }

    #[allow(clippy::type_complexity)]
    fn inspect_target_dyn<T>(
        &self,
        rt: &RefTarget,
        span: Span,
        inspect: &mut dyn FnMut(&Value, &[RefStep]) -> Result<T, VmError>,
    ) -> Result<T, VmError> {
        match rt {
            RefTarget::StaticBytes { bytes, steps } => {
                let [RefStep::Index(i)] = steps.as_slice() else {
                    return Err(VmError::Runtime("expected a string byte index".into()));
                };
                let byte = bytes.get(*i).ok_or_else(|| trap(TrapCode::OutOfBounds, "string index", span))?;
                inspect(&Value::U32(u32::from(*byte)), &[])
            }
            RefTarget::Local {
                frame,
                local,
                steps,
            } => {
                let root = self.frames[*frame].locals[*local as usize]
                    .as_ref()
                    .ok_or_else(|| VmError::Runtime("read of uninitialized/moved local".into()))?;
                inspect(root, steps)
            }
            RefTarget::Temp { id, steps } => {
                let root = self
                    .temp_cells
                    .get(id)
                    .ok_or_else(|| VmError::Trap {
                        code: TrapCode::StaleHandle,
                        message: "temp cell expired".into(),
                        span,
                    })?;
                inspect(root, steps)
            }
            RefTarget::Heap { alloc_id, steps } => {
                let root = self.heap_cells.get(alloc_id).ok_or_else(|| VmError::Trap {
                    code: TrapCode::StaleHandle,
                    message: "heap allocation already dropped".into(),
                    span,
                })?;
                inspect(root, steps)
            }
            RefTarget::TableRow {
                owner,
                slot,
                row_steps,
            } => {
                let slot = *slot;
                self.inspect_target_dyn(owner, span, &mut |root, path| {
                    let Value::Table(tbl) = step_ref(root, path, span)? else {
                        return Err(VmError::Runtime("expected table".into()));
                    };
                    let dense = live_slot_dense_idx(tbl, slot, span)?;
                    let row = tbl.read_row(dense);
                    inspect(&row, row_steps)
                })
            }
            RefTarget::ColumnSlice { owner, col_idx, steps } => {
                let Some((RefStep::Index(row_idx), rest)) = steps.split_first() else {
                    return Err(VmError::Runtime("expected index into column slice".into()));
                };
                let row_idx = *row_idx;
                let col_idx = *col_idx as usize;
                self.inspect_target_dyn(owner, span, &mut |root, path| {
                    let Value::Columns(cols) = step_ref(root, path, span)? else {
                        return Err(VmError::Runtime("expected Columns".into()));
                    };
                    if row_idx >= cols.len as usize {
                        return Err(trap(TrapCode::OutOfBounds, "column index out of bounds", span));
                    }
                    let elem = cols.columns[col_idx].get(row_idx);
                    inspect(&elem, rest)
                })
            }
        }
    }

    fn mutate_target<T>(
        &mut self,
        rt: &RefTarget,
        span: Span,
        mutate: impl FnOnce(&mut Value, &[RefStep]) -> Result<T, VmError>,
    ) -> Result<T, VmError> {
        let mut once = Some(mutate);
        self.mutate_target_dyn(rt, span, &mut |v, steps| match once.take() {
            Some(f) => f(v, steps),
            None => Err(VmError::Runtime("mutate_target called twice".into())),
        })
    }

    #[allow(clippy::type_complexity)]
    fn mutate_target_dyn<T>(
        &mut self,
        rt: &RefTarget,
        span: Span,
        mutate: &mut dyn FnMut(&mut Value, &[RefStep]) -> Result<T, VmError>,
    ) -> Result<T, VmError> {
        match rt {
            RefTarget::StaticBytes { .. } => {
                Err(trap(TrapCode::AliasedPairMut, "immutable string", span))
            }
            RefTarget::Local { frame, local, steps } => {
                let root = self.frames[*frame].locals[*local as usize]
                    .as_mut()
                    .ok_or_else(|| VmError::Runtime("write through uninit local".into()))?;
                mutate(root, steps)
            }
            RefTarget::Temp { id, steps } => {
                let root = self.temp_cells.get_mut(id).ok_or_else(|| VmError::Trap {
                    code: TrapCode::StaleHandle,
                    message: "temp cell expired".into(),
                    span,
                })?;
                mutate(root, steps)
            }
            RefTarget::Heap { alloc_id, steps } => {
                let root = self.heap_cells.get_mut(alloc_id).ok_or_else(|| VmError::Trap {
                    code: TrapCode::StaleHandle,
                    message: "heap allocation already dropped".into(),
                    span,
                })?;
                mutate(root, steps)
            }
            RefTarget::TableRow { owner, slot, row_steps } => {
                let slot = *slot;
                self.mutate_target_dyn(owner, span, &mut |root, path| {
                    let Value::Table(ref mut tbl) = step_mut(root, path, span)? else {
                        return Err(VmError::Runtime("expected table".into()));
                    };
                    let dense = live_slot_dense_idx(tbl, slot, span)?;
                    let mut row = tbl.read_row(dense);
                    let out = mutate(&mut row, row_steps)?;
                    tbl.write_row(dense, row)
                        .map_err(|code| trap(code, code.as_str(), span))?;
                    Ok(out)
                })
            }
            RefTarget::ColumnSlice { owner, col_idx, steps } => {
                let Some((RefStep::Index(row_idx), rest)) = steps.split_first() else {
                    return Err(VmError::Runtime("expected index into column slice".into()));
                };
                let row_idx = *row_idx;
                let col_idx = *col_idx as usize;
                self.mutate_target_dyn(owner, span, &mut |root, path| {
                    let Value::Columns(ref mut cols) = step_mut(root, path, span)? else {
                        return Err(VmError::Runtime("expected Columns".into()));
                    };
                    if row_idx >= cols.len as usize {
                        return Err(trap(TrapCode::OutOfBounds, "column index out of bounds", span));
                    }
                    let mut elem = cols.columns[col_idx].get(row_idx);
                    let out = mutate(&mut elem, rest)?;
                    cols.columns[col_idx]
                        .set(row_idx, elem)
                        .map_err(|code| trap(code, code.as_str(), span))?;
                    Ok(out)
                })
            }
        }
    }

    fn take_target_value(
        &mut self,
        rt: &RefTarget,
        span: Span,
        uninit_msg: &str,
    ) -> Result<Value, VmError> {
        if let RefTarget::Local { frame, local, steps } = rt {
            if steps.is_empty() {
                return self.frames[*frame].locals[*local as usize]
                    .take()
                    .ok_or_else(|| VmError::Runtime(uninit_msg.into()));
            }
        }
        self.mutate_target(rt, span, |root, steps| {
            let slot = step_mut(root, steps, span)?;
            Ok(std::mem::replace(slot, Value::Unit))
        })
    }

    fn write_place(
        &mut self,
        frame_idx: usize,
        place: &Place,
        val: Value,
        span: Span,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<(), VmError> {
        let rt = self.make_ref_target(frame_idx, place, span)?;
        let fid = self.frames[frame_idx].func_id;
        let trace = tracer.as_deref_mut().is_some_and(|hook| {
            let temporary = match &rt {
                RefTarget::Local { frame, local, .. } => {
                    self.module.functions[self.frames[*frame].func_id.index()].locals[*local as usize].is_temporary
                }
                _ => true,
            };
            hook.wants_write(temporary, &val)
        });
        let old = if trace {
            self.read_ref_target(&rt, span).ok()
        } else {
            None
        };
        match &rt {
            RefTarget::Local { frame, local, steps } if steps.is_empty() => {
                self.frames[*frame].locals[*local as usize] = Some(val.clone());
            }
            _ => {
                let write_val = val.clone();
                self.mutate_target(&rt, span, |root, steps| {
                    if steps.is_empty() {
                        *root = write_val;
                        Ok(())
                    } else {
                        step_write(root, steps, write_val, span)
                    }
                })?;
            }
        }
        if let Some(hook) = tracer.as_deref_mut().filter(|_| trace) {
            let target = match &rt {
                RefTarget::Local { frame, local, steps } => {
                    let owner = &self.frames[*frame];
                    let decl = &self.module.functions[owner.func_id.index()].locals[*local as usize];
                    Some(WriteTarget {
                        frame: owner.invocation,
                        slot: *local,
                        name: resolved_path(self.module, decl.name.clone(), &decl.ty, steps),
                    })
                }
                _ => None,
            };
            let local_name = self.module.functions[fid.index()].locals[place.local.index()].name.clone();
            let field_path = place
                .projections
                .iter()
                .map(|p| match p {
                    Projection::Field(i) => format!(".{}", i),
                    Projection::Index(l) => match &self.frames[frame_idx].locals[l.index()] {
                        Some(Value::U32(i)) => format!("[{i}]"),
                        Some(Value::U64(i)) => format!("[{i}]"),
                        Some(Value::I32(i)) => format!("[{i}]"),
                        Some(Value::I64(i)) => format!("[{i}]"),
                        _ => "[?]".to_owned(),
                    },
                    Projection::Deref => ".*".into(),
                    Projection::Downcast(v) => format!("@{}", v),
                })
                .collect::<String>();
            hook.on_write(WriteEvent {
                task_id: self.task_id,
                tick: self.tick,
                frame: self.frames[frame_idx].invocation,
                target,
                span,
                func: fid,
                local_name,
                field_path,
                old_value: old,
                new_value: val,
            });
        }
        Ok(())
    }

    fn with_table_diag<R>(
        &mut self,
        frame_idx: usize,
        table: &Place,
        handle: Option<HandleValue>,
        idx: Option<u64>,
        span: Span,
        f: impl FnOnce(&TableInstance) -> Result<R, TrapCode>,
    ) -> Result<R, VmError> {
        let rt = self.make_ref_target(frame_idx, table, span)?;
        let res = self.inspect_target(&rt, span, |root, steps| {
            let Value::Table(ref tbl) = step_ref(root, steps, span)? else {
                return Err(VmError::Runtime("expected Table value".into()));
            };
            match f(tbl) {
                Ok(v) => Ok(Ok(v)),
                Err(code) => {
                    let expected_gen = handle
                        .and_then(|h| tbl.slots.get(h.slot as usize))
                        .map_or(0, |e| e.gen);
                    Ok(Err((code, tbl.table_id, tbl.len(), expected_gen)))
                }
            }
        })?;
        match res {
            Ok(v) => Ok(v),
            Err((code, table_id, len, expected_gen)) => Err(self.record_table_code(
                table_id, len, expected_gen, handle, idx, code, span,
            )),
        }
    }

    fn with_table_mut_diag<R>(
        &mut self,
        frame_idx: usize,
        table: &Place,
        handle: Option<HandleValue>,
        idx: Option<u64>,
        span: Span,
        f: impl FnOnce(&mut TableInstance) -> Result<R, TrapCode>,
    ) -> Result<R, VmError> {
        let rt = self.make_ref_target(frame_idx, table, span)?;
        let res = self.mutate_target(&rt, span, |root, steps| {
            let Value::Table(ref mut tbl) = step_mut(root, steps, span)? else {
                return Err(VmError::Runtime("expected Table value".into()));
            };
            match f(tbl) {
                Ok(v) => Ok(Ok(v)),
                Err(code) => {
                    let expected_gen = handle
                        .and_then(|h| tbl.slots.get(h.slot as usize))
                        .map_or(0, |e| e.gen);
                    Ok(Err((code, tbl.table_id, tbl.len(), expected_gen)))
                }
            }
        })?;
        match res {
            Ok(v) => Ok(v),
            Err((code, table_id, len, expected_gen)) => Err(self.record_table_code(
                table_id, len, expected_gen, handle, idx, code, span,
            )),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn record_table_code(
        &mut self,
        table_id: u32,
        len: u32,
        expected_gen: u32,
        handle: Option<HandleValue>,
        idx: Option<u64>,
        code: TrapCode,
        span: Span,
    ) -> VmError {
        match (code, handle) {
            (TrapCode::WrongTable, Some(h)) => self.record_trap(
                code,
                TrapOperandKind::WrongTable,
                table_id as u64,
                h.table_id as u64,
                "",
                span,
            ),
            (TrapCode::StaleHandle, Some(h)) => self.record_trap(
                code,
                TrapOperandKind::Generation,
                pack_pair_u32(table_id, h.slot),
                pack_pair_u32(expected_gen, h.gen),
                "",
                span,
            ),
            (TrapCode::GenerationExhausted, Some(h)) => self.record_trap(
                code,
                TrapOperandKind::GenerationExhausted,
                pack_pair_u32(table_id, h.slot),
                h.gen as u64,
                "",
                span,
            ),
            (TrapCode::AliasedPairMut, Some(h)) => self.record_trap(
                code,
                TrapOperandKind::AliasedPairMut,
                table_id as u64,
                h.slot as u64,
                "",
                span,
            ),
            (TrapCode::OutOfBounds, _) => self.record_trap(
                code,
                TrapOperandKind::Bounds,
                idx.unwrap_or(0),
                len as u64,
                "",
                span,
            ),
            _ => self.record_trap(code, TrapOperandKind::None, 0, 0, "", span),
        }
    }

    fn with_columns_diag<R>(
        &mut self,
        frame_idx: usize,
        columns: &Place,
        idx: Option<u64>,
        span: Span,
        f: impl FnOnce(&ColumnsInstance) -> Result<R, TrapCode>,
    ) -> Result<R, VmError> {
        let rt = self.make_ref_target(frame_idx, columns, span)?;
        let res = self.inspect_target(&rt, span, |root, steps| {
            let Value::Columns(ref cols) = step_ref(root, steps, span)? else {
                return Err(VmError::Runtime("expected Columns value".into()));
            };
            Ok(f(cols).map_err(|code| (code, cols.len())))
        })?;
        match res {
            Ok(v) => Ok(v),
            Err((TrapCode::OutOfBounds, len)) => Err(self.record_trap_err(
                TrapCode::OutOfBounds,
                TrapOperandKind::Bounds,
                idx.unwrap_or(0),
                len as u64,
                span,
            )),
            Err((code, _)) => Err(self.record_trap_err(code, TrapOperandKind::None, 0, 0, span)),
        }
    }

    fn with_columns_mut_diag<R>(
        &mut self,
        frame_idx: usize,
        columns: &Place,
        idx: Option<u64>,
        span: Span,
        f: impl FnOnce(&mut ColumnsInstance) -> Result<R, TrapCode>,
    ) -> Result<R, VmError> {
        let rt = self.make_ref_target(frame_idx, columns, span)?;
        let res = self.mutate_target(&rt, span, |root, steps| {
            let Value::Columns(ref mut cols) = step_mut(root, steps, span)? else {
                return Err(VmError::Runtime("expected Columns value".into()));
            };
            Ok(f(cols).map_err(|code| (code, cols.len())))
        })?;
        match res {
            Ok(v) => Ok(v),
            Err((TrapCode::OutOfBounds, len)) => Err(self.record_trap_err(
                TrapCode::OutOfBounds,
                TrapOperandKind::Bounds,
                idx.unwrap_or(0),
                len as u64,
                span,
            )),
            Err((code, _)) => Err(self.record_trap_err(code, TrapOperandKind::None, 0, 0, span)),
        }
    }

    fn record_trap_err(
        &mut self,
        code: TrapCode,
        kind: TrapOperandKind,
        val0: u64,
        val1: u64,
        span: Span,
    ) -> VmError {
        self.record_trap(code, kind, val0, val1, "", span)
    }

    fn capture_missing_trap(&mut self, err: &VmError) {
        if self.last_trap.is_some() {
            return;
        }
        if let VmError::Trap { code, message, span } = err {
            let len = self.frames.len();
            let stack = (0..len)
                .rev()
                .map(|i| {
                    let site_span = if i + 1 < len {
                        self.frames[i + 1].call_span
                    } else {
                        *span
                    };
                    (self.frames[i].func_id, site_span)
                })
                .collect();
            self.last_trap = Some(VmTrapDetail {
                code: *code,
                span: *span,
                operand_kind: TrapOperandKind::None,
                val0: 0,
                val1: 0,
                detail: message.clone(),
                stack,
            });
        }
    }

    fn with_table<R>(
        &self,
        frame_idx: usize,
        table: &Place,
        span: Span,
        f: impl FnOnce(&TableInstance) -> Result<R, TrapCode>,
    ) -> Result<R, VmError> {
        let rt = self.make_ref_target(frame_idx, table, span)?;
        self.inspect_target(&rt, span, |root, steps| {
            let Value::Table(ref tbl) = step_ref(root, steps, span)? else {
                return Err(VmError::Runtime("expected Table value".into()));
            };
            f(tbl).map_err(|code| trap(code, code.as_str(), span))
        })
    }

    fn with_table_mut<R>(
        &mut self,
        frame_idx: usize,
        table: &Place,
        span: Span,
        f: impl FnOnce(&mut TableInstance) -> Result<R, TrapCode>,
    ) -> Result<R, VmError> {
        let rt = self.make_ref_target(frame_idx, table, span)?;
        self.mutate_target(&rt, span, |root, steps| {
            let Value::Table(ref mut tbl) = step_mut(root, steps, span)? else {
                return Err(VmError::Runtime("expected Table value".into()));
            };
            f(tbl).map_err(|code| trap(code, code.as_str(), span))
        })
    }

    fn with_columns<R>(
        &self,
        frame_idx: usize,
        columns: &Place,
        span: Span,
        f: impl FnOnce(&ColumnsInstance) -> Result<R, TrapCode>,
    ) -> Result<R, VmError> {
        let rt = self.make_ref_target(frame_idx, columns, span)?;
        self.inspect_target(&rt, span, |root, steps| {
            let Value::Columns(ref cols) = step_ref(root, steps, span)? else {
                return Err(VmError::Runtime("expected Columns value".into()));
            };
            f(cols).map_err(|code| trap(code, code.as_str(), span))
        })
    }

    fn with_columns_mut<R>(
        &mut self,
        frame_idx: usize,
        columns: &Place,
        span: Span,
        f: impl FnOnce(&mut ColumnsInstance) -> Result<R, TrapCode>,
    ) -> Result<R, VmError> {
        let rt = self.make_ref_target(frame_idx, columns, span)?;
        self.mutate_target(&rt, span, |root, steps| {
            let Value::Columns(ref mut cols) = step_mut(root, steps, span)? else {
                return Err(VmError::Runtime("expected Columns value".into()));
            };
            f(cols).map_err(|code| trap(code, code.as_str(), span))
        })
    }
}

fn live_slot_dense_idx(tbl: &TableInstance, slot: u32, span: Span) -> Result<usize, VmError> {
    let entry = tbl.slots.get(slot as usize).ok_or_else(|| VmError::Trap {
        code: TrapCode::StaleHandle,
        message: "slot out of bounds".into(),
        span,
    })?;
    if !entry.alive {
        return Err(VmError::Trap {
            code: TrapCode::StaleHandle,
            message: "row no longer alive".into(),
            span,
        });
    }
    Ok(entry.dense_idx as usize)
}

fn step_ref<'a>(mut cur: &'a Value, steps: &[RefStep], span: Span) -> Result<&'a Value, VmError> {
    for step in steps {
        match (cur, step) {
            (Value::Struct { fields, .. }, RefStep::Field(i)) => {
                cur = fields
                    .get(*i as usize)
                    .ok_or_else(|| VmError::Runtime("struct field OOB".into()))?;
            }
            (Value::Tuple(elems), RefStep::Field(i)) => {
                cur = elems
                    .get(*i as usize)
                    .ok_or_else(|| VmError::Runtime("tuple field OOB".into()))?;
            }
            (Value::Enum { variant, payload, .. }, RefStep::Downcast(v)) => {
                if *variant != *v {
                    return Err(VmError::Trap {
                        code: TrapCode::InvalidEnumTag,
                        message: format_trap_detail(
                            TrapOperandKind::InvalidEnumTag,
                            *variant as u64,
                            *v as u64,
                            TrapCode::InvalidEnumTag,
                            "",
                        ),
                        span,
                    });
                }
                let _ = payload;
            }
            (Value::Enum { payload, .. }, RefStep::Field(i)) => {
                cur = payload
                    .get(*i as usize)
                    .ok_or_else(|| VmError::Runtime("enum payload OOB".into()))?;
            }
            (Value::Array(elems), RefStep::Index(i)) => {
                let len = elems.len();
                cur = elems.get(*i).ok_or_else(|| VmError::Trap {
                    code: TrapCode::OutOfBounds,
                    message: format_trap_detail(
                        TrapOperandKind::Bounds,
                        *i as u64,
                        len as u64,
                        TrapCode::OutOfBounds,
                        "",
                    ),
                    span,
                })?;
            }
            _ => return Err(VmError::Runtime("invalid projection step".into())),
        }
    }
    Ok(cur)
}

fn extract_table_bytes(val: &Value) -> Result<Vec<u8>, VmError> {
    let Value::Table(tbl) = val else {
        return Err(VmError::Runtime(format!("expected String table for print, got {val:?}")));
    };
    let len = tbl.len() as usize;
    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        if let Value::U32(b) = tbl.read_row(i) {
            out.push(b as u8);
        }
    }
    Ok(out)
}

fn step_read(cur: &Value, steps: &[RefStep], span: Span) -> Result<Value, VmError> {
    if steps.len() == 1 {
        if let RefStep::Field(_) | RefStep::Index(_) = steps[0] {
            let idx = match steps[0] {
                RefStep::Field(i) => i as usize,
                RefStep::Index(i) => i,
                _ => unreachable!(),
            };
            match cur {
                Value::Vec2(v) => {
                    return v.get(idx).copied().map(Value::F32).ok_or_else(|| VmError::Trap {
                        code: TrapCode::OutOfBounds,
                        message: "vec2 OOB".into(),
                        span,
                    })
                }
                Value::Vec3(v) => {
                    return v.get(idx).copied().map(Value::F32).ok_or_else(|| VmError::Trap {
                        code: TrapCode::OutOfBounds,
                        message: "vec3 OOB".into(),
                        span,
                    })
                }
                Value::Vec4(v) => {
                    return v.get(idx).copied().map(Value::F32).ok_or_else(|| VmError::Trap {
                        code: TrapCode::OutOfBounds,
                        message: "vec4 OOB".into(),
                        span,
                    })
                }
                Value::Mat4(v) => {
                    return v.get(idx).copied().map(Value::F32).ok_or_else(|| VmError::Trap {
                        code: TrapCode::OutOfBounds,
                        message: "mat4 OOB".into(),
                        span,
                    })
                }
                _ => {}
            }
        }
    }
    if steps.len() >= 2 {
        let last = steps[steps.len() - 1];
        if let RefStep::Field(_) | RefStep::Index(_) = last {
            let parent = step_ref(cur, &steps[..steps.len() - 1], span)?;
            if matches!(
                parent,
                Value::Vec2(_) | Value::Vec3(_) | Value::Vec4(_) | Value::Mat4(_)
            ) {
                return step_read(parent, &[last], span);
            }
        }
    }
    Ok(step_ref(cur, steps, span)?.clone())
}

fn extern_elem_byte_size(elem: &Type, narrow_bits: Option<u32>) -> Result<usize, VmError> {
    match (elem, narrow_bits) {
        (_, Some(8)) | (Type::Bool, None) => Ok(1),
        (_, Some(16)) => Ok(2),
        (Type::I32 | Type::U32 | Type::F32, None) => Ok(4),
        (Type::I64 | Type::U64 | Type::F64, None) => Ok(8),
        _ => Err(VmError::Runtime(format!("unsupported extern element type {elem:?} (narrow={narrow_bits:?})"))),
    }
}

fn encode_extern_scalar(val: &Value, elem: &Type, narrow_bits: Option<u32>) -> Result<Vec<u8>, VmError> {
    match (elem, narrow_bits, val) {
        (Type::U32, Some(8), Value::U32(x)) => Ok(vec![*x as u8]),
        (Type::I32, Some(8), Value::I32(x)) => Ok(vec![*x as i8 as u8]),
        (Type::U32, Some(16), Value::U32(x)) => Ok((*x as u16).to_le_bytes().to_vec()),
        (Type::I32, Some(16), Value::I32(x)) => Ok((*x as i16).to_le_bytes().to_vec()),
        (Type::Bool, None, Value::Bool(b)) => Ok(vec![u8::from(*b)]),
        (Type::I32, None, Value::I32(x)) => Ok(x.to_le_bytes().to_vec()),
        (Type::U32, None, Value::U32(x)) => Ok(x.to_le_bytes().to_vec()),
        (Type::I64, None, Value::I64(x)) => Ok(x.to_le_bytes().to_vec()),
        (Type::U64, None, Value::U64(x)) => Ok(x.to_le_bytes().to_vec()),
        (Type::F32, None, Value::F32(x)) => Ok(x.to_le_bytes().to_vec()),
        (Type::F64, None, Value::F64(x)) => Ok(x.to_le_bytes().to_vec()),
        _ => Err(VmError::Runtime(format!("extern scalar encode mismatch: {elem:?} (narrow={narrow_bits:?}) vs {val:?}"))),
    }
}

fn decode_extern_scalar(bytes: &[u8], elem: &Type, narrow_bits: Option<u32>) -> Result<Value, VmError> {
    let bad = || VmError::Runtime(format!("extern scalar decode mismatch: {elem:?} (narrow={narrow_bits:?}), len={}", bytes.len()));
    match (elem, narrow_bits) {
        (Type::U32, Some(8)) => Ok(Value::U32(u32::from(*bytes.first().ok_or_else(bad)?))),
        (Type::I32, Some(8)) => Ok(Value::I32(i32::from(*bytes.first().ok_or_else(bad)? as i8))),
        (Type::U32, Some(16)) => Ok(Value::U32(u32::from(u16::from_le_bytes(bytes.try_into().map_err(|_| bad())?)))),
        (Type::I32, Some(16)) => Ok(Value::I32(i32::from(i16::from_le_bytes(bytes.try_into().map_err(|_| bad())?)))),
        (Type::Bool, None) => Ok(Value::Bool(*bytes.first().ok_or_else(bad)? != 0)),
        (Type::I32, None) => Ok(Value::I32(i32::from_le_bytes(bytes.try_into().map_err(|_| bad())?))),
        (Type::U32, None) => Ok(Value::U32(u32::from_le_bytes(bytes.try_into().map_err(|_| bad())?))),
        (Type::I64, None) => Ok(Value::I64(i64::from_le_bytes(bytes.try_into().map_err(|_| bad())?))),
        (Type::U64, None) => Ok(Value::U64(u64::from_le_bytes(bytes.try_into().map_err(|_| bad())?))),
        (Type::F32, None) => Ok(Value::F32(f32::from_le_bytes(bytes.try_into().map_err(|_| bad())?))),
        (Type::F64, None) => Ok(Value::F64(f64::from_le_bytes(bytes.try_into().map_err(|_| bad())?))),
        _ => Err(bad()),
    }
}

fn step_mut<'a>(
    mut cur: &'a mut Value,
    steps: &[RefStep],
    span: Span,
) -> Result<&'a mut Value, VmError> {
    for step in steps {
        // Downcasting validates the tag without changing the base address.
        // The next field projection selects the active payload slot.
        if matches!(step, RefStep::Downcast(_)) {
            step_ref(cur, std::slice::from_ref(step), span)?;
            continue;
        }
        match (cur, step) {
            (Value::Struct { fields, .. }, RefStep::Field(i)) => {
                cur = fields
                    .get_mut(*i as usize)
                    .ok_or_else(|| VmError::Runtime("struct field OOB".into()))?;
            }
            (Value::Tuple(elems), RefStep::Field(i)) => {
                cur = elems
                    .get_mut(*i as usize)
                    .ok_or_else(|| VmError::Runtime("tuple field OOB".into()))?;
            }
            (Value::Enum { payload, .. }, RefStep::Field(i)) => {
                cur = payload
                    .get_mut(*i as usize)
                    .ok_or_else(|| VmError::Runtime("enum payload OOB".into()))?;
            }
            (Value::Array(elems), RefStep::Index(i)) => {
                let len = elems.len();
                cur = elems.get_mut(*i).ok_or_else(|| VmError::Trap {
                    code: TrapCode::OutOfBounds,
                    message: format_trap_detail(
                        TrapOperandKind::Bounds,
                        *i as u64,
                        len as u64,
                        TrapCode::OutOfBounds,
                        "",
                    ),
                    span,
                })?;
            }
            _ => return Err(VmError::Runtime("invalid mutable projection step".into())),
        }
    }
    Ok(cur)
}

fn step_write(cur: &mut Value, steps: &[RefStep], val: Value, span: Span) -> Result<(), VmError> {
    if !steps.is_empty() {
        let last = steps[steps.len() - 1];
        if let RefStep::Field(i) = last {
            let parent = step_mut(cur, &steps[..steps.len() - 1], span)?;
            match parent {
                Value::Vec2(v) => {
                    let f = as_f32(&val, span)?;
                    *v.get_mut(i as usize).ok_or_else(|| VmError::Trap {
                        code: TrapCode::OutOfBounds,
                        message: "vec2 OOB".into(),
                        span,
                    })? = f;
                    return Ok(());
                }
                Value::Vec3(v) => {
                    let f = as_f32(&val, span)?;
                    *v.get_mut(i as usize).ok_or_else(|| VmError::Trap {
                        code: TrapCode::OutOfBounds,
                        message: "vec3 OOB".into(),
                        span,
                    })? = f;
                    return Ok(());
                }
                Value::Vec4(v) => {
                    let f = as_f32(&val, span)?;
                    *v.get_mut(i as usize).ok_or_else(|| VmError::Trap {
                        code: TrapCode::OutOfBounds,
                        message: "vec4 OOB".into(),
                        span,
                    })? = f;
                    return Ok(());
                }
                Value::Mat4(v) => {
                    let f = as_f32(&val, span)?;
                    *v.get_mut(i as usize).ok_or_else(|| VmError::Trap {
                        code: TrapCode::OutOfBounds,
                        message: "mat4 OOB".into(),
                        span,
                    })? = f;
                    return Ok(());
                }
                _ => {
                    *step_mut(parent, &[last], span)? = val;
                    return Ok(());
                }
            }
        }
        if let RefStep::Index(i) = last {
            let parent = step_mut(cur, &steps[..steps.len() - 1], span)?;
            match parent {
                Value::Vec2(v) => {
                    let f = as_f32(&val, span)?;
                    *v.get_mut(i).ok_or_else(|| VmError::Trap {
                        code: TrapCode::OutOfBounds,
                        message: "vec2 OOB".into(),
                        span,
                    })? = f;
                    return Ok(());
                }
                Value::Vec3(v) => {
                    let f = as_f32(&val, span)?;
                    *v.get_mut(i).ok_or_else(|| VmError::Trap {
                        code: TrapCode::OutOfBounds,
                        message: "vec3 OOB".into(),
                        span,
                    })? = f;
                    return Ok(());
                }
                Value::Vec4(v) => {
                    let f = as_f32(&val, span)?;
                    *v.get_mut(i).ok_or_else(|| VmError::Trap {
                        code: TrapCode::OutOfBounds,
                        message: "vec4 OOB".into(),
                        span,
                    })? = f;
                    return Ok(());
                }
                Value::Mat4(v) => {
                    let f = as_f32(&val, span)?;
                    *v.get_mut(i).ok_or_else(|| VmError::Trap {
                        code: TrapCode::OutOfBounds,
                        message: "mat4 OOB".into(),
                        span,
                    })? = f;
                    return Ok(());
                }
                _ => {
                    *step_mut(parent, &[last], span)? = val;
                    return Ok(());
                }
            }
        }
    }
    *step_mut(cur, steps, span)? = val;
    Ok(())
}

pub fn const_to_value(c: &ConstValue) -> Value {
    match c {
        ConstValue::Unit => Value::Unit,
        ConstValue::Bool(b) => Value::Bool(*b),
        ConstValue::I32(x) => Value::I32(*x),
        ConstValue::I64(x) => Value::I64(*x),
        ConstValue::U32(x) => Value::U32(*x),
        ConstValue::U64(x) => Value::U64(*x),
        ConstValue::F32(x) => Value::F32(*x),
        ConstValue::F64(x) => Value::F64(*x),
        ConstValue::Vec2(v) => Value::Vec2(*v),
        ConstValue::Vec3(v) => Value::Vec3(*v),
        ConstValue::Vec4(v) => Value::Vec4(*v),
        ConstValue::Mat4(m) => Value::Mat4(*m),
    }
}

fn default_value(module: &Module, ty: &Type) -> Value {
    match ty {
        Type::Unit => Value::Unit,
        Type::Bool => Value::Bool(false),
        Type::I32 => Value::I32(0),
        Type::I64 => Value::I64(0),
        Type::U32 => Value::U32(0),
        Type::U64 => Value::U64(0),
        Type::F32 => Value::F32(0.0),
        Type::F64 => Value::F64(0.0),
        Type::Vec2 => Value::Vec2([0.0; 2]),
        Type::Vec3 => Value::Vec3([0.0; 3]),
        Type::Vec4 => Value::Vec4([0.0; 4]),
        Type::Mat4 => Value::Mat4([0.0; 16]),
        Type::Array(elem, n) => Value::Array(vec![default_value(module, elem); *n as usize]),
        Type::Tuple(elems) => Value::Tuple(elems.iter().map(|e| default_value(module, e)).collect()),
        Type::Struct(sid) => {
            let s = &module.structs[sid.index()];
            Value::Struct {
                id: *sid,
                fields: s
                    .fields
                    .iter()
                    .map(|f| {
                        f.default_value
                            .as_ref()
                            .map(const_to_value)
                            .unwrap_or_else(|| default_value(module, &f.ty))
                    })
                    .collect(),
            }
        }
        Type::Enum(eid) => {
            if let Some(e) = module.enums.get(eid.index()) {
                let payload = e
                    .variants
                    .first()
                    .map(|v| v.payload.iter().map(|p| default_value(module, p)).collect())
                    .unwrap_or_default();
                Value::Enum {
                    id: *eid,
                    variant: 0,
                    payload,
                }
            } else {
                Value::Unit
            }
        }
        _ => Value::Unit,
    }
}

fn as_bool(v: &Value, span: Span) -> Result<bool, VmError> {
    match v {
        Value::Bool(b) => Ok(*b),
        _ => Err(VmError::Runtime(format!("expected bool at {}", span))),
    }
}
fn as_u32(v: &Value, span: Span) -> Result<u32, VmError> {
    match v {
        Value::U32(x) => Ok(*x),
        _ => Err(VmError::Runtime(format!("expected u32 at {}", span))),
    }
}
fn as_f32(v: &Value, span: Span) -> Result<f32, VmError> {
    match v {
        Value::F32(x) => Ok(*x),
        _ => Err(VmError::Runtime(format!("expected f32 at {}", span))),
    }
}
fn as_handle(v: &Value, span: Span) -> Result<HandleValue, VmError> {
    match v {
        Value::Handle(h) => Ok(*h),
        _ => Err(VmError::Runtime(format!("expected handle at {}", span))),
    }
}

fn trap(code: TrapCode, msg: &str, span: Span) -> VmError {
    VmError::Trap {
        code,
        message: msg.to_string(),
        span,
    }
}

enum StepErr {
    Trap {
        code: TrapCode,
        kind: TrapOperandKind,
        val0: u64,
        val1: u64,
        detail: &'static str,
    },
    Error(VmError),
}

fn step_trap(code: TrapCode, kind: TrapOperandKind, val0: u64, val1: u64) -> StepErr {
    StepErr::Trap {
        code,
        kind,
        val0,
        val1,
        detail: "",
    }
}

fn eval_binop(op: BinOp, l: Value, r: Value, span: Span) -> Result<Value, StepErr> {
    Ok(match (op, l, r) {
        // Checked integer arithmetic
        (BinOp::CheckedAdd, Value::I32(a), Value::I32(b)) => Value::I32(
            a.checked_add(b)
                .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::AddI32, a as i64 as u64, b as i64 as u64))?,
        ),
        (BinOp::CheckedAdd, Value::I64(a), Value::I64(b)) => Value::I64(
            a.checked_add(b)
                .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::AddI64, a as u64, b as u64))?,
        ),
        (BinOp::CheckedAdd, Value::U32(a), Value::U32(b)) => Value::U32(
            a.checked_add(b)
                .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::AddU32, a as u64, b as u64))?,
        ),
        (BinOp::CheckedAdd, Value::U64(a), Value::U64(b)) => Value::U64(
            a.checked_add(b)
                .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::AddU64, a, b))?,
        ),
        (BinOp::CheckedSub, Value::I32(a), Value::I32(b)) => Value::I32(
            a.checked_sub(b)
                .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::SubI32, a as i64 as u64, b as i64 as u64))?,
        ),
        (BinOp::CheckedSub, Value::I64(a), Value::I64(b)) => Value::I64(
            a.checked_sub(b)
                .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::SubI64, a as u64, b as u64))?,
        ),
        (BinOp::CheckedSub, Value::U32(a), Value::U32(b)) => Value::U32(
            a.checked_sub(b)
                .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::SubU32, a as u64, b as u64))?,
        ),
        (BinOp::CheckedSub, Value::U64(a), Value::U64(b)) => Value::U64(
            a.checked_sub(b)
                .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::SubU64, a, b))?,
        ),
        (BinOp::CheckedMul, Value::I32(a), Value::I32(b)) => Value::I32(
            a.checked_mul(b)
                .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::MulI32, a as i64 as u64, b as i64 as u64))?,
        ),
        (BinOp::CheckedMul, Value::I64(a), Value::I64(b)) => Value::I64(
            a.checked_mul(b)
                .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::MulI64, a as u64, b as u64))?,
        ),
        (BinOp::CheckedMul, Value::U32(a), Value::U32(b)) => Value::U32(
            a.checked_mul(b)
                .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::MulU32, a as u64, b as u64))?,
        ),
        (BinOp::CheckedMul, Value::U64(a), Value::U64(b)) => Value::U64(
            a.checked_mul(b)
                .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::MulU64, a, b))?,
        ),
        (BinOp::CheckedDiv, Value::I32(a), Value::I32(b)) => {
            if b == 0 {
                return Err(step_trap(TrapCode::DivideByZero, TrapOperandKind::DivByZeroI32, a as i64 as u64, 0));
            }
            Value::I32(
                a.checked_div(b)
                    .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::DivOverflowI32, a as i64 as u64, b as i64 as u64))?,
            )
        }
        (BinOp::CheckedDiv, Value::I64(a), Value::I64(b)) => {
            if b == 0 {
                return Err(step_trap(TrapCode::DivideByZero, TrapOperandKind::DivByZeroI64, a as u64, 0));
            }
            Value::I64(
                a.checked_div(b)
                    .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::DivOverflowI64, a as u64, b as u64))?,
            )
        }
        (BinOp::CheckedDiv, Value::U32(a), Value::U32(b)) => {
            if b == 0 {
                return Err(step_trap(TrapCode::DivideByZero, TrapOperandKind::DivByZeroU32, a as u64, 0));
            }
            Value::U32(a / b)
        }
        (BinOp::CheckedDiv, Value::U64(a), Value::U64(b)) => {
            if b == 0 {
                return Err(step_trap(TrapCode::DivideByZero, TrapOperandKind::DivByZeroU64, a, 0));
            }
            Value::U64(a / b)
        }
        (BinOp::CheckedRem, Value::I32(a), Value::I32(b)) => {
            if b == 0 {
                return Err(step_trap(TrapCode::DivideByZero, TrapOperandKind::RemByZeroI32, a as i64 as u64, 0));
            }
            Value::I32(
                a.checked_rem(b)
                    .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::RemOverflowI32, a as i64 as u64, b as i64 as u64))?,
            )
        }
        (BinOp::CheckedRem, Value::I64(a), Value::I64(b)) => {
            if b == 0 {
                return Err(step_trap(TrapCode::DivideByZero, TrapOperandKind::RemByZeroI64, a as u64, 0));
            }
            Value::I64(
                a.checked_rem(b)
                    .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::RemOverflowI64, a as u64, b as u64))?,
            )
        }
        (BinOp::CheckedRem, Value::U32(a), Value::U32(b)) => {
            if b == 0 {
                return Err(step_trap(TrapCode::DivideByZero, TrapOperandKind::RemByZeroU32, a as u64, 0));
            }
            Value::U32(a % b)
        }
        (BinOp::CheckedRem, Value::U64(a), Value::U64(b)) => {
            if b == 0 {
                return Err(step_trap(TrapCode::DivideByZero, TrapOperandKind::RemByZeroU64, a, 0));
            }
            Value::U64(a % b)
        }
        // Wrapping arithmetic
        (BinOp::WrapAdd, Value::I32(a), Value::I32(b)) => Value::I32(a.wrapping_add(b)),
        (BinOp::WrapAdd, Value::I64(a), Value::I64(b)) => Value::I64(a.wrapping_add(b)),
        (BinOp::WrapAdd, Value::U32(a), Value::U32(b)) => Value::U32(a.wrapping_add(b)),
        (BinOp::WrapAdd, Value::U64(a), Value::U64(b)) => Value::U64(a.wrapping_add(b)),
        (BinOp::WrapSub, Value::I32(a), Value::I32(b)) => Value::I32(a.wrapping_sub(b)),
        (BinOp::WrapSub, Value::I64(a), Value::I64(b)) => Value::I64(a.wrapping_sub(b)),
        (BinOp::WrapSub, Value::U32(a), Value::U32(b)) => Value::U32(a.wrapping_sub(b)),
        (BinOp::WrapSub, Value::U64(a), Value::U64(b)) => Value::U64(a.wrapping_sub(b)),
        (BinOp::WrapMul, Value::I32(a), Value::I32(b)) => Value::I32(a.wrapping_mul(b)),
        (BinOp::WrapMul, Value::I64(a), Value::I64(b)) => Value::I64(a.wrapping_mul(b)),
        (BinOp::WrapMul, Value::U32(a), Value::U32(b)) => Value::U32(a.wrapping_mul(b)),
        (BinOp::WrapMul, Value::U64(a), Value::U64(b)) => Value::U64(a.wrapping_mul(b)),
        // Saturating arithmetic
        (BinOp::SatAdd, Value::I32(a), Value::I32(b)) => Value::I32(a.saturating_add(b)),
        (BinOp::SatAdd, Value::I64(a), Value::I64(b)) => Value::I64(a.saturating_add(b)),
        (BinOp::SatAdd, Value::U32(a), Value::U32(b)) => Value::U32(a.saturating_add(b)),
        (BinOp::SatAdd, Value::U64(a), Value::U64(b)) => Value::U64(a.saturating_add(b)),
        (BinOp::SatSub, Value::I32(a), Value::I32(b)) => Value::I32(a.saturating_sub(b)),
        (BinOp::SatSub, Value::I64(a), Value::I64(b)) => Value::I64(a.saturating_sub(b)),
        (BinOp::SatSub, Value::U32(a), Value::U32(b)) => Value::U32(a.saturating_sub(b)),
        (BinOp::SatSub, Value::U64(a), Value::U64(b)) => Value::U64(a.saturating_sub(b)),
        (BinOp::SatMul, Value::I32(a), Value::I32(b)) => Value::I32(a.saturating_mul(b)),
        (BinOp::SatMul, Value::I64(a), Value::I64(b)) => Value::I64(a.saturating_mul(b)),
        (BinOp::SatMul, Value::U32(a), Value::U32(b)) => Value::U32(a.saturating_mul(b)),
        (BinOp::SatMul, Value::U64(a), Value::U64(b)) => Value::U64(a.saturating_mul(b)),
        // Bitwise & checked shifts
        (BinOp::BitAnd, Value::I32(a), Value::I32(b)) => Value::I32(a & b),
        (BinOp::BitAnd, Value::I64(a), Value::I64(b)) => Value::I64(a & b),
        (BinOp::BitAnd, Value::U32(a), Value::U32(b)) => Value::U32(a & b),
        (BinOp::BitAnd, Value::U64(a), Value::U64(b)) => Value::U64(a & b),
        (BinOp::BitOr, Value::I32(a), Value::I32(b)) => Value::I32(a | b),
        (BinOp::BitOr, Value::I64(a), Value::I64(b)) => Value::I64(a | b),
        (BinOp::BitOr, Value::U32(a), Value::U32(b)) => Value::U32(a | b),
        (BinOp::BitOr, Value::U64(a), Value::U64(b)) => Value::U64(a | b),
        (BinOp::BitXor, Value::I32(a), Value::I32(b)) => Value::I32(a ^ b),
        (BinOp::BitXor, Value::I64(a), Value::I64(b)) => Value::I64(a ^ b),
        (BinOp::BitXor, Value::U32(a), Value::U32(b)) => Value::U32(a ^ b),
        (BinOp::BitXor, Value::U64(a), Value::U64(b)) => Value::U64(a ^ b),
        (BinOp::Shl, Value::I32(a), Value::U32(b)) => {
            if b >= 32 { return Err(step_trap(TrapCode::IntegerOverflow, TrapOperandKind::ShlOverflow, b as u64, 32)); }
            Value::I32(a << b)
        }
        (BinOp::Shl, Value::U32(a), Value::U32(b)) => {
            if b >= 32 { return Err(step_trap(TrapCode::IntegerOverflow, TrapOperandKind::ShlOverflow, b as u64, 32)); }
            Value::U32(a << b)
        }
        (BinOp::Shl, Value::I64(a), Value::U32(b)) => {
            if b >= 64 { return Err(step_trap(TrapCode::IntegerOverflow, TrapOperandKind::ShlOverflow, b as u64, 64)); }
            Value::I64(a << b)
        }
        (BinOp::Shl, Value::U64(a), Value::U32(b)) => {
            if b >= 64 { return Err(step_trap(TrapCode::IntegerOverflow, TrapOperandKind::ShlOverflow, b as u64, 64)); }
            Value::U64(a << b)
        }
        (BinOp::Shr, Value::I32(a), Value::U32(b)) => {
            if b >= 32 { return Err(step_trap(TrapCode::IntegerOverflow, TrapOperandKind::ShrOverflow, b as u64, 32)); }
            Value::I32(a >> b)
        }
        (BinOp::Shr, Value::U32(a), Value::U32(b)) => {
            if b >= 32 { return Err(step_trap(TrapCode::IntegerOverflow, TrapOperandKind::ShrOverflow, b as u64, 32)); }
            Value::U32(a >> b)
        }
        (BinOp::Shr, Value::I64(a), Value::U32(b)) => {
            if b >= 64 { return Err(step_trap(TrapCode::IntegerOverflow, TrapOperandKind::ShrOverflow, b as u64, 64)); }
            Value::I64(a >> b)
        }
        (BinOp::Shr, Value::U64(a), Value::U32(b)) => {
            if b >= 64 { return Err(step_trap(TrapCode::IntegerOverflow, TrapOperandKind::ShrOverflow, b as u64, 64)); }
            Value::U64(a >> b)
        }
        // Float ops
        (BinOp::FAdd, Value::F32(a), Value::F32(b)) => Value::F32(a + b),
        (BinOp::FAdd, Value::F64(a), Value::F64(b)) => Value::F64(a + b),
        (BinOp::FSub, Value::F32(a), Value::F32(b)) => Value::F32(a - b),
        (BinOp::FSub, Value::F64(a), Value::F64(b)) => Value::F64(a - b),
        (BinOp::FMul, Value::F32(a), Value::F32(b)) => Value::F32(a * b),
        (BinOp::FMul, Value::F64(a), Value::F64(b)) => Value::F64(a * b),
        (BinOp::FDiv, Value::F32(a), Value::F32(b)) => Value::F32(a / b),
        (BinOp::FDiv, Value::F64(a), Value::F64(b)) => Value::F64(a / b),
        (BinOp::FRem, Value::F32(a), Value::F32(b)) => Value::F32(a - (a / b).trunc() * b),
        (BinOp::FRem, Value::F64(a), Value::F64(b)) => Value::F64(a - (a / b).trunc() * b),
        (BinOp::FMin, Value::F32(a), Value::F32(b)) => Value::F32(slime_mir::semantics::min_f32(a, b)),
        (BinOp::FMin, Value::F64(a), Value::F64(b)) => Value::F64(slime_mir::semantics::min_f64(a, b)),
        (BinOp::FAtan2, Value::F32(y), Value::F32(x)) => Value::F32(slime_math::atan2f(y, x)),
        (BinOp::FPow, Value::F32(a), Value::F32(b)) => Value::F32(slime_math::powf(a, b)),
        (BinOp::FAtan2, Value::F64(y), Value::F64(x)) => Value::F64(slime_math::atan2(y, x)),
        (BinOp::FPow, Value::F64(a), Value::F64(b)) => Value::F64(slime_math::pow(a, b)),
        (BinOp::FMax, Value::F32(a), Value::F32(b)) => Value::F32(slime_mir::semantics::max_f32(a, b)),
        (BinOp::FMax, Value::F64(a), Value::F64(b)) => Value::F64(slime_mir::semantics::max_f64(a, b)),
        // Vector & Matrix ops
        (BinOp::VecAdd, Value::Vec2(a), Value::Vec2(b)) => Value::Vec2([a[0] + b[0], a[1] + b[1]]),
        (BinOp::VecAdd, Value::Vec3(a), Value::Vec3(b)) => Value::Vec3([a[0] + b[0], a[1] + b[1], a[2] + b[2]]),
        (BinOp::VecAdd, Value::Vec4(a), Value::Vec4(b)) => Value::Vec4([a[0] + b[0], a[1] + b[1], a[2] + b[2], a[3] + b[3]]),
        (BinOp::VecSub, Value::Vec2(a), Value::Vec2(b)) => Value::Vec2([a[0] - b[0], a[1] - b[1]]),
        (BinOp::VecSub, Value::Vec3(a), Value::Vec3(b)) => Value::Vec3([a[0] - b[0], a[1] - b[1], a[2] - b[2]]),
        (BinOp::VecSub, Value::Vec4(a), Value::Vec4(b)) => Value::Vec4([a[0] - b[0], a[1] - b[1], a[2] - b[2], a[3] - b[3]]),
        (BinOp::VecMul, Value::Vec2(a), Value::Vec2(b)) => Value::Vec2([a[0] * b[0], a[1] * b[1]]),
        (BinOp::VecMul, Value::Vec3(a), Value::Vec3(b)) => Value::Vec3([a[0] * b[0], a[1] * b[1], a[2] * b[2]]),
        (BinOp::VecMul, Value::Vec4(a), Value::Vec4(b)) => Value::Vec4([a[0] * b[0], a[1] * b[1], a[2] * b[2], a[3] * b[3]]),
        (BinOp::VecDiv, Value::Vec2(a), Value::Vec2(b)) => Value::Vec2([a[0] / b[0], a[1] / b[1]]),
        (BinOp::VecDiv, Value::Vec3(a), Value::Vec3(b)) => Value::Vec3([a[0] / b[0], a[1] / b[1], a[2] / b[2]]),
        (BinOp::VecDiv, Value::Vec4(a), Value::Vec4(b)) => Value::Vec4([a[0] / b[0], a[1] / b[1], a[2] / b[2], a[3] / b[3]]),
        (BinOp::VecScale, Value::Vec2(a), Value::F32(s)) => Value::Vec2([a[0] * s, a[1] * s]),
        (BinOp::VecScale, Value::Vec3(a), Value::F32(s)) => Value::Vec3([a[0] * s, a[1] * s, a[2] * s]),
        (BinOp::VecScale, Value::Vec4(a), Value::F32(s)) => Value::Vec4([a[0] * s, a[1] * s, a[2] * s, a[3] * s]),
        (BinOp::VecDot, Value::Vec2(a), Value::Vec2(b)) => Value::F32(a[0] * b[0] + a[1] * b[1]),
        (BinOp::VecDot, Value::Vec3(a), Value::Vec3(b)) => Value::F32(a[0] * b[0] + a[1] * b[1] + a[2] * b[2]),
        (BinOp::VecDot, Value::Vec4(a), Value::Vec4(b)) => Value::F32(a[0] * b[0] + a[1] * b[1] + a[2] * b[2] + a[3] * b[3]),
        (BinOp::VecCross, Value::Vec3(a), Value::Vec3(b)) => Value::Vec3([
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]),
        (BinOp::MatVecMul, Value::Mat4(m), Value::Vec4(v)) => {
            // Column-major mat4 * vec4
            let mut out = [0.0f32; 4];
            for row in 0..4 {
                out[row] = m[row] * v[0] + m[4 + row] * v[1] + m[8 + row] * v[2] + m[12 + row] * v[3];
            }
            Value::Vec4(out)
        }
        (BinOp::MatMul, Value::Mat4(a), Value::Mat4(b)) => {
            let mut out = [0.0f32; 16];
            for col in 0..4 {
                for row in 0..4 {
                    out[col * 4 + row] = a[row] * b[col * 4]
                        + a[4 + row] * b[col * 4 + 1]
                        + a[8 + row] * b[col * 4 + 2]
                        + a[12 + row] * b[col * 4 + 3];
                }
            }
            Value::Mat4(out)
        }
        // Comparisons
        (BinOp::Eq, a, b) => Value::Bool(a == b),
        (BinOp::Ne, a, b) => Value::Bool(a != b),
        (BinOp::Lt, Value::Bool(a), Value::Bool(b)) => Value::Bool(!a & b),
        (BinOp::Lt, Value::I32(a), Value::I32(b)) => Value::Bool(a < b),
        (BinOp::Lt, Value::I64(a), Value::I64(b)) => Value::Bool(a < b),
        (BinOp::Lt, Value::U32(a), Value::U32(b)) => Value::Bool(a < b),
        (BinOp::Lt, Value::U64(a), Value::U64(b)) => Value::Bool(a < b),
        (BinOp::Lt, Value::F32(a), Value::F32(b)) => Value::Bool(a < b),
        (BinOp::Lt, Value::F64(a), Value::F64(b)) => Value::Bool(a < b),
        (BinOp::Le, Value::Bool(a), Value::Bool(b)) => Value::Bool(a <= b),
        (BinOp::Le, Value::I32(a), Value::I32(b)) => Value::Bool(a <= b),
        (BinOp::Le, Value::I64(a), Value::I64(b)) => Value::Bool(a <= b),
        (BinOp::Le, Value::U32(a), Value::U32(b)) => Value::Bool(a <= b),
        (BinOp::Le, Value::U64(a), Value::U64(b)) => Value::Bool(a <= b),
        (BinOp::Le, Value::F32(a), Value::F32(b)) => Value::Bool(a <= b),
        (BinOp::Le, Value::F64(a), Value::F64(b)) => Value::Bool(a <= b),
        (BinOp::Gt, Value::Bool(a), Value::Bool(b)) => Value::Bool(a & !b),
        (BinOp::Gt, Value::I32(a), Value::I32(b)) => Value::Bool(a > b),
        (BinOp::Gt, Value::I64(a), Value::I64(b)) => Value::Bool(a > b),
        (BinOp::Gt, Value::U32(a), Value::U32(b)) => Value::Bool(a > b),
        (BinOp::Gt, Value::U64(a), Value::U64(b)) => Value::Bool(a > b),
        (BinOp::Gt, Value::F32(a), Value::F32(b)) => Value::Bool(a > b),
        (BinOp::Gt, Value::F64(a), Value::F64(b)) => Value::Bool(a > b),
        (BinOp::Ge, Value::Bool(a), Value::Bool(b)) => Value::Bool(a >= b),
        (BinOp::Ge, Value::I32(a), Value::I32(b)) => Value::Bool(a >= b),
        (BinOp::Ge, Value::I64(a), Value::I64(b)) => Value::Bool(a >= b),
        (BinOp::Ge, Value::U32(a), Value::U32(b)) => Value::Bool(a >= b),
        (BinOp::Ge, Value::U64(a), Value::U64(b)) => Value::Bool(a >= b),
        (BinOp::Ge, Value::F32(a), Value::F32(b)) => Value::Bool(a >= b),
        (BinOp::Ge, Value::F64(a), Value::F64(b)) => Value::Bool(a >= b),
        // Logical
        (BinOp::And, Value::Bool(a), Value::Bool(b)) => Value::Bool(a && b),
        (BinOp::Or, Value::Bool(a), Value::Bool(b)) => Value::Bool(a || b),
        _ => return Err(StepErr::Error(VmError::Runtime(format!("invalid binop {:?} at {}", op, span)))),
    })
}

fn eval_unop(op: UnOp, v: Value, span: Span) -> Result<Value, StepErr> {
    Ok(match (op, v) {
        (UnOp::CheckedNeg, Value::I32(x)) => Value::I32(
            x.checked_neg()
                .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::NegOverflowI32, x as i64 as u64, 0))?,
        ),
        (UnOp::CheckedNeg, Value::I64(x)) => Value::I64(
            x.checked_neg()
                .ok_or_else(|| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::NegOverflowI64, x as u64, 0))?,
        ),
        (UnOp::WrapNeg, Value::I32(x)) => Value::I32(x.wrapping_neg()),
        (UnOp::WrapNeg, Value::I64(x)) => Value::I64(x.wrapping_neg()),
        (UnOp::WrapNeg, Value::U32(x)) => Value::U32(x.wrapping_neg()),
        (UnOp::WrapNeg, Value::U64(x)) => Value::U64(x.wrapping_neg()),
        (UnOp::FExp, Value::F32(x)) => Value::F32(slime_math::expf(x)),
        (UnOp::FLog, Value::F32(x)) => Value::F32(slime_math::logf(x)),
        (UnOp::FLog2, Value::F32(x)) => Value::F32(slime_math::log2f(x)),
        (UnOp::FTan, Value::F32(x)) => Value::F32(slime_math::tanf(x)),
        (UnOp::FAbs, Value::F32(x)) => Value::F32(x.abs()),
        (UnOp::FSqrt, Value::F32(x)) => Value::F32(slime_math::sqrtf(x)),
        (UnOp::FFloor, Value::F32(x)) => Value::F32(x.floor()),
        (UnOp::FCeil, Value::F32(x)) => Value::F32(x.ceil()),
        (UnOp::FRound, Value::F32(x)) => Value::F32(x.round()),
        (UnOp::FSin, Value::F32(x)) => Value::F32(slime_math::sinf(x)),
        (UnOp::FCos, Value::F32(x)) => Value::F32(slime_math::cosf(x)),
        (UnOp::FNeg, Value::F32(x)) => Value::F32(-x),
        (UnOp::FExp, Value::F64(x)) => Value::F64(slime_math::exp(x)),
        (UnOp::FLog, Value::F64(x)) => Value::F64(slime_math::log(x)),
        (UnOp::FLog2, Value::F64(x)) => Value::F64(slime_math::log2(x)),
        (UnOp::FTan, Value::F64(x)) => Value::F64(slime_math::tan(x)),
        (UnOp::FAbs, Value::F64(x)) => Value::F64(x.abs()),
        (UnOp::FSqrt, Value::F64(x)) => Value::F64(slime_math::sqrt(x)),
        (UnOp::FFloor, Value::F64(x)) => Value::F64(x.floor()),
        (UnOp::FCeil, Value::F64(x)) => Value::F64(x.ceil()),
        (UnOp::FRound, Value::F64(x)) => Value::F64(x.round()),
        (UnOp::FSin, Value::F64(x)) => Value::F64(slime_math::sin(x)),
        (UnOp::FCos, Value::F64(x)) => Value::F64(slime_math::cos(x)),
        (UnOp::FNeg, Value::F64(x)) => Value::F64(-x),
        (UnOp::Not, Value::Bool(b)) => Value::Bool(!b),
        (UnOp::CountOnes, Value::U32(x)) => Value::U32(x.count_ones()),
        (UnOp::LeadingZeros, Value::U32(x)) => Value::U32(x.leading_zeros()),
        (UnOp::TrailingZeros, Value::U32(x)) => Value::U32(x.trailing_zeros()),
        (UnOp::CountOnes, Value::U64(x)) => Value::U64(x.count_ones().into()),
        (UnOp::LeadingZeros, Value::U64(x)) => Value::U64(x.leading_zeros().into()),
        (UnOp::TrailingZeros, Value::U64(x)) => Value::U64(x.trailing_zeros().into()),
        (UnOp::BitNot, Value::I32(x)) => Value::I32(!x),
        (UnOp::BitNot, Value::I64(x)) => Value::I64(!x),
        (UnOp::BitNot, Value::U32(x)) => Value::U32(!x),
        (UnOp::BitNot, Value::U64(x)) => Value::U64(!x),
        (UnOp::VecNeg, Value::Vec2(a)) => Value::Vec2([-a[0], -a[1]]),
        (UnOp::VecNeg, Value::Vec3(a)) => Value::Vec3([-a[0], -a[1], -a[2]]),
        (UnOp::VecNeg, Value::Vec4(a)) => Value::Vec4([-a[0], -a[1], -a[2], -a[3]]),
        (UnOp::VecLen, Value::Vec2(a)) => Value::F32((a[0] * a[0] + a[1] * a[1]).sqrt()),
        (UnOp::VecLen, Value::Vec3(a)) => Value::F32((a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt()),
        (UnOp::VecLen, Value::Vec4(a)) => Value::F32((a[0] * a[0] + a[1] * a[1] + a[2] * a[2] + a[3] * a[3]).sqrt()),
        (UnOp::VecNormalize, Value::Vec2(a)) => {
            let l = (a[0] * a[0] + a[1] * a[1]).sqrt();
            if l == 0.0 { Value::Vec2([0.0, 0.0]) } else { Value::Vec2([a[0] / l, a[1] / l]) }
        }
        (UnOp::VecNormalize, Value::Vec3(a)) => {
            let l = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
            if l == 0.0 { Value::Vec3([0.0, 0.0, 0.0]) } else { Value::Vec3([a[0] / l, a[1] / l, a[2] / l]) }
        }
        (UnOp::VecNormalize, Value::Vec4(a)) => {
            let l = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2] + a[3] * a[3]).sqrt();
            if l == 0.0 { Value::Vec4([0.0, 0.0, 0.0, 0.0]) } else { Value::Vec4([a[0] / l, a[1] / l, a[2] / l, a[3] / l]) }
        }
        _ => return Err(StepErr::Error(VmError::Runtime(format!("invalid unop {:?} at {}", op, span)))),
    })
}

fn checked_float_to_u32(x: f64, kind: TrapOperandKind, raw: u64) -> Result<Value, StepErr> {
    if !(0.0..4294967296.0).contains(&x) {
        return Err(step_trap(TrapCode::IntegerOverflow, kind, raw, 0));
    }
    Ok(Value::U32(x.trunc() as u32))
}

fn eval_cast(kind: CastKind, v: Value, span: Span) -> Result<Value, StepErr> {
    Ok(match (kind, v) {
        (CastKind::I32ToI64, Value::I32(x)) => Value::I64(x as i64),
        (CastKind::I64ToI32Checked, Value::I64(x)) => Value::I32(
            i32::try_from(x).map_err(|_| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::CastI64, x as u64, 0))?,
        ),
        (CastKind::I64ToI32Trunc, Value::I64(x)) => Value::I32(x as i32),
        (CastKind::U32ToI64, Value::U32(x)) => Value::I64(i64::from(x)),
        (CastKind::U32ToU64, Value::U32(x)) => Value::U64(x as u64),
        (CastKind::I64ToU64Checked, Value::I64(x)) => Value::U64(
            u64::try_from(x).map_err(|_| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::CastI64, x as u64, 0))?,
        ),
        (CastKind::U64ToI64Checked, Value::U64(x)) => Value::I64(
            i64::try_from(x).map_err(|_| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::CastU64, x, 0))?,
        ),
        (CastKind::U64ToU32Checked, Value::U64(x)) => Value::U32(
            u32::try_from(x).map_err(|_| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::CastU64, x, 0))?,
        ),
        (CastKind::I32ToU32Checked, Value::I32(x)) => Value::U32(
            u32::try_from(x).map_err(|_| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::CastI64, x as i64 as u64, 0))?,
        ),
        (CastKind::U32ToI32Checked, Value::U32(x)) => Value::I32(
            i32::try_from(x).map_err(|_| step_trap(TrapCode::IntegerOverflow, TrapOperandKind::CastU64, x as u64, 0))?,
        ),
        (CastKind::I32ToU32Wrap, Value::I32(x)) => Value::U32(x as u32),
        (CastKind::U32ToI32Wrap, Value::U32(x)) => Value::I32(x as i32),
        (CastKind::I32ToF32, Value::I32(x)) => Value::F32(x as f32),
        (CastKind::I32ToF64, Value::I32(x)) => Value::F64(x as f64),
        (CastKind::I64ToF32, Value::I64(x)) => Value::F32(x as f32),
        (CastKind::U64ToF32, Value::U64(x)) => Value::F32(x as f32),
        (CastKind::U64ToF64, Value::U64(x)) => Value::F64(x as f64),
        (CastKind::I64ToF64, Value::I64(x)) => Value::F64(x as f64),
        (CastKind::U32ToF32, Value::U32(x)) => Value::F32(x as f32),
        (CastKind::U32ToF64, Value::U32(x)) => Value::F64(x as f64),
        (CastKind::F32ToF64, Value::F32(x)) => Value::F64(x as f64),
        (CastKind::F64ToF32, Value::F64(x)) => Value::F32(x as f32),
        (CastKind::F32ToU32Checked, Value::F32(x)) => {
            checked_float_to_u32(f64::from(x), TrapOperandKind::CastF32, x.to_bits() as u64)?
        }
        (CastKind::F64ToU32Checked, Value::F64(x)) => {
            checked_float_to_u32(x, TrapOperandKind::CastF64, x.to_bits())?
        }
        (CastKind::F32ToI32Checked, Value::F32(x)) => {
            if !x.is_finite() || x < -2147483648.0f32 || x >= 2147483648.0f32 {
                return Err(step_trap(TrapCode::IntegerOverflow, TrapOperandKind::CastF32, x.to_bits() as u64, 0));
            }
            Value::I32(x.trunc() as i32)
        }
        (CastKind::F64ToI64Checked, Value::F64(x)) => {
            if !x.is_finite() || x < -9223372036854775808.0f64 || x >= 9223372036854775808.0f64 {
                return Err(step_trap(TrapCode::IntegerOverflow, TrapOperandKind::CastF64, x.to_bits(), 0));
            }
            Value::I64(x.trunc() as i64)
        }
        (CastKind::I64ToU64Wrap, Value::I64(x)) => Value::U64(x as u64),
        (CastKind::U64ToI64Wrap, Value::U64(x)) => Value::I64(x as i64),
        (CastKind::F32ToBits, Value::F32(x)) => Value::U32(x.to_bits()),
        (CastKind::F64ToBits, Value::F64(x)) => Value::U64(x.to_bits()),
        (CastKind::BitsToF32, Value::U32(x)) => Value::F32(f32::from_bits(x)),
        (CastKind::BitsToF64, Value::U64(x)) => Value::F64(f64::from_bits(x)),
        (CastKind::BoolToU32, Value::Bool(b)) => Value::U32(b as u32),
        (CastKind::U32ToBool, Value::U32(x)) => Value::Bool(x != 0),
        _ => return Err(StepErr::Error(VmError::Runtime(format!("invalid cast {:?} at {}", kind, span)))),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use slime_mir::{verify_all, Function};

    #[test]
    fn collection_trace_requires_known_owners_and_complete_history() {
        let module = Module::new("release_limits");
        let mut vm = Vm::new(&module);
        assert!(vm.collection_releases().is_err());
        vm.trace_collections();
        let trace = vm.collection_trace.as_mut().expect("enabled");
        let mut owner = TableInstance::new(0, None, vec![("v".into(), Type::I32)], 1);
        owner.collection_id = trace.create(CollectionId::Table);
        let converted = owner.into_columns().into_table(1);
        vm.drop_value(Value::Table(converted));
        vm.trace_collections();
        assert_eq!(vm.collection_releases(), Ok((1, &[CollectionId::Table(1)][..])));
        let trace = vm.collection_trace.as_mut().expect("enabled");
        for i in 2..=MAX_COLLECTIONS as u32 {
            assert_eq!(trace.create(CollectionId::Columns), Some(CollectionId::Columns(i)));
        }
        assert_eq!(trace.create(CollectionId::Table), None);
        assert!(vm.collection_releases().is_err());

        let mut external = Vm::new(&module);
        external.trace_collections();
        external.drop_value(Value::Columns(ColumnsInstance::new(None, Vec::new(), 0)));
        assert!(external.collection_releases().is_err());
    }

    #[test]
    fn release_visits_discarded_rows_in_field_order() {
        let owner = |alloc_id| Value::Ref(RefTarget::Heap { alloc_id, steps: Vec::new() });
        let columns = [
            ColumnData::Generic(vec![owner(1), owner(3), owner(5)]),
            ColumnData::I32(vec![100, 200, 300]),
            ColumnData::Generic(vec![owner(2), owner(4), owner(6)]),
        ];
        let discarded = Releases::discarded(&columns, &[false, true, false]);
        assert_eq!(discarded.heap_ids, [1, 2, 5, 6]);
        assert_eq!(Releases::discarded(&columns, &[]).heap_ids, [1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn callback_trap_reclaims_row_and_mutable_argument_scratch() {
        let span = Span::synthetic();
        let mut m = Module::new("trap_scratch");
        let elem = m.add_table_type("ints", Type::I32);
        let mut fail = Function::new("fail", Type::Bool, span);
        let reference = Type::Ref { mutable: true, inner: Box::new(Type::I32) };
        fail.add_param("row", reference.clone(), false, span);
        let entry = fail.add_block();
        fail.block_mut(entry).set_term(Terminator::Trap { code: TrapCode::Panic, span });
        let callback = m.add_function(fail);

        let mut outer = Function::new("outer", Type::Unit, span);
        outer.add_param("state", reference, false, span);
        let rows = outer.add_param("rows", Type::Table(elem), true, span);
        let entry = outer.add_block();
        outer.block_mut(entry).push(Statement::TableRetainMut {
            table: Place::local(rows),
            callback,
            extra_args: vec![],
            span,
        });
        outer.block_mut(entry).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span,
        });
        let id = m.add_function(outer);
        verify_all(&mut m).expect("verify");
        let mut vm = Vm::new(&m);
        let saved = vm.alloc_temp(Value::I32(99));
        let mut table = TableInstance::new(0, None, vec![("value".into(), Type::I32)], 1);
        table.insert(Value::I32(7)).expect("insert");
        for _ in 0..4 {
            let before = vm.steps;
            let result = vm.call_with_mut_first(
                id, Value::I32(0), vec![Value::Table(table.clone())], &mut NullCapabilities, None,
            );
            assert!(matches!(result, Err(VmError::Trap { code: TrapCode::Panic, .. })));
            assert!(vm.steps > before);
            assert!(vm.frames.is_empty());
            assert_eq!(vm.temp_cells.len(), 1);
            assert_eq!(vm.temp_cells.get(&saved), Some(&Value::I32(99)));
        }
    }

    #[test]
    fn vm_image_cache_reuses_literals_step_and_parking_metadata() {
        let span = slime_mir::Span::default();
        let mut module = Module::new("cache");
        let mut first = Function::new("lit_a", Type::U64, span);
        let a_local = first.add_local(
            "s",
            Type::Slice {
                mutable: false,
                elem: Box::new(Type::U32),
            },
            false,
            span,
        );
        let a_entry = first.add_block();
        first.block_mut(a_entry).push(Statement::Assign {
            place: Place::local(a_local),
            rvalue: Rvalue::StaticBytes(b"abc".to_vec()),
            span,
        });
        first.block_mut(a_entry).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::U64(3)),
            span,
        });
        let a_id = module.add_function(first);

        let mut second = Function::new("step_fn", Type::Unit, span);
        second.is_step = true;
        let b_local = second.add_local(
            "s",
            Type::Slice {
                mutable: false,
                elem: Box::new(Type::U32),
            },
            false,
            span,
        );
        let b_entry = second.add_block();
        second.block_mut(b_entry).push(Statement::Assign {
            place: Place::local(b_local),
            rvalue: Rvalue::StaticBytes(b"abc".to_vec()),
            span,
        });
        second.block_mut(b_entry).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span,
        });
        let step_id = module.add_function(second);

        let cache = VmImageCache::new(&module);
        assert_eq!(cache.literals.as_ref().map(|p| p.len()), Some(1));
        assert_eq!(cache.step, Some(step_id));
        assert!(!cache.needs_parking);

        let image = VmImage::from_cache(&module, &cache);
        assert_eq!(image.default_step(), Some(step_id));
        let mut vm = image.instantiate();
        assert_eq!(
            vm.call(a_id, Vec::new(), &mut NullCapabilities, None)
                .expect("cached literal call"),
            Value::U64(3)
        );

        let mut parked = Module::new("parked");
        let mut wait_fn = Function::new("wait_fn", Type::Unit, span);
        wait_fn.intrinsic = Some(MirIntrinsic::ChanRecvWait { elem_ty: Type::I32 });
        let wait_entry = wait_fn.add_block();
        wait_fn.block_mut(wait_entry).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::Unit),
            span,
        });
        let wait_id = parked.add_function(wait_fn);
        let parked_cache = VmImageCache::new(&parked);
        assert!(parked_cache.needs_parking);
        let mut parked_vm = VmImage::from_cache(&parked, &parked_cache).instantiate();
        assert!(matches!(
            parked_vm.call(wait_id, Vec::new(), &mut NullCapabilities, None),
            Err(VmError::Runtime(msg)) if msg.contains("parked-task resumption")
        ));
    }
}
