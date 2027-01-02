use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::Arc;

use slime_mir::{
    format_trap_detail, format_trap_report, AggregateKind, BlockId, FuncId, GlobalId, MirIntrinsic, Module, Place, Rvalue, Span, Statement, Terminator, TrapCode, TrapFrame, TrapOperandKind, Type, VtableId,
};

use crate::caps::CapabilityProvider;
use crate::ffi::ExternCRegistry;
use crate::trace::{BranchEdgeEvent, WriteEvent, WriteTarget, WriteTraceHook};
use crate::value::{CollectionId, ColumnData, ColumnsInstance, HandleValue, RefTarget, TableInstance, Value};

use crate::numeric::{eval_binop, eval_cast, eval_unop, StepErr};
use crate::conc::parked::{ParkRequest, ParkedWaitKind};
use crate::conc::scheduler::{StepOutcome, VmScheduler};
use crate::patterns::default_value;

pub use crate::patterns::const_to_value;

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
            max_call_depth: slime_mir::DEFAULT_MAX_CALL_DEPTH as usize,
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

pub(crate) struct Frame {
    pub(crate) func_id: FuncId,
    pub(crate) invocation: u64,
    pub(crate) call_span: Span,
    pub(crate) locals: Vec<Option<Value>>,
    pub(crate) block: BlockId,
    pub(crate) stmt_idx: usize,
    pub(crate) dst: Option<Place>,
    pub(crate) ret_block: BlockId,
    pub(crate) is_boundary: bool,
}

pub(crate) struct VmChan {
    pub(crate) cap: usize,
    pub(crate) closed: bool,
    pub(crate) buf: VecDeque<Value>,
    pub(crate) recv_waiters: VecDeque<u32>,
    pub(crate) send_waiters: VecDeque<(u32, Value)>,
}

pub(crate) struct VmLock {
    pub(crate) locked: bool,
    pub(crate) owner: Option<u32>,
    pub(crate) value: Value,
    pub(crate) waiters: VecDeque<u32>,
}

pub(crate) fn arg_u64(args: &[Value], idx: usize, op: &str) -> Result<u64, VmError> {
    match args.get(idx) {
        Some(Value::U64(v)) => Ok(*v),
        _ => Err(VmError::Runtime(format!("{op} expects u64 at arg {idx}"))),
    }
}

// Bound replay memory even for a long-running program. Incomplete history
// always fails verification. Ordinary execution has no trace allocation.
pub const MAX_COLLECTIONS: usize = 65_536;

#[derive(Default)]
pub(crate) struct CollectionTrace {
    pub(crate) created: u32,
    pub(crate) released: Vec<CollectionId>,
    pub(crate) incomplete: bool,
    pub(crate) pending: Option<TrapCleanup>,
    pub(crate) cleanup_start: Option<usize>,
}

pub(crate) struct TrapCleanup {
    pub(crate) invocation: u64,
    pub(crate) exit: BlockId,
    pub(crate) start: usize,
}

impl CollectionTrace {
    pub(crate) fn create(&mut self, kind: fn(u32) -> CollectionId) -> Option<CollectionId> {
        if self.created as usize == MAX_COLLECTIONS {
            self.incomplete = true;
            return None;
        }
        self.created += 1;
        Some(kind(self.created))
    }

    pub(crate) fn record(&mut self, releases: &Releases) {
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
pub(crate) struct Releases {
    pub(crate) collections: u64,
    // A zero-capacity owner still appears in logical release traces.
    pub(crate) backed_collections: u64,
    pub(crate) ids: Vec<CollectionId>,
    pub(crate) heap_ids: Vec<u64>,
}

pub(crate) fn dismantle_value(root: Value) {
    match root {
        Value::Table(_)
        | Value::Columns(_)
        | Value::Struct { .. }
        | Value::Enum { .. }
        | Value::Tuple(_)
        | Value::Array(_) => {}
        _ => return,
    }
    let mut stack = vec![root];
    while let Some(value) = stack.pop() {
        match value {
            Value::Table(TableInstance { columns, .. })
            | Value::Columns(ColumnsInstance { columns, .. }) => {
                for column in columns {
                    if let ColumnData::Generic(values) = column {
                        stack.extend(values);
                    }
                }
            }
            Value::Struct { fields, .. }
            | Value::Enum { payload: fields, .. }
            | Value::Tuple(fields)
            | Value::Array(fields) => {
                stack.extend(fields);
            }
            _ => {}
        }
    }
}

impl Releases {
    pub(crate) fn discarded(columns: &[ColumnData], keep: &[bool]) -> Self {
        let mut releases = Self::default();
        releases.visit_columns(columns, keep);
        releases
    }

    pub(crate) fn visit_columns(&mut self, columns: &[ColumnData], keep: &[bool]) {
        enum Item<'a> {
            Val(&'a Value),
            Collection(Option<CollectionId>),
        }
        let mut stack: Vec<Item<'_>> = Vec::new();
        Self::push_columns(columns, keep, &mut |v| stack.push(Item::Val(v)));
        while let Some(item) = stack.pop() {
            match item {
                Item::Collection(collection_id) => {
                    self.collections += 1;
                    if let Some(id) = collection_id {
                        if self.ids.len() < MAX_COLLECTIONS {
                            self.ids.push(id);
                        }
                    }
                }
                Item::Val(value) => match value {
                    Value::Table(TableInstance { columns, capacity, collection_id, .. })
                    | Value::Columns(ColumnsInstance { columns, capacity, collection_id, .. }) => {
                        self.backed_collections += u64::from(*capacity != 0);
                        stack.push(Item::Collection(*collection_id));
                        Self::push_columns(columns, &[], &mut |v| stack.push(Item::Val(v)));
                    }
                    Value::Ref(RefTarget::Heap { alloc_id, .. }) => self.heap_ids.push(*alloc_id),
                    Value::Struct { fields, .. }
                    | Value::Enum { payload: fields, .. }
                    | Value::Tuple(fields)
                    | Value::Array(fields) => {
                        for field in fields.iter().rev() {
                            stack.push(Item::Val(field));
                        }
                    }
                    _ => {}
                },
            }
        }
    }

    fn push_columns<'a>(
        columns: &'a [ColumnData],
        keep: &[bool],
        push: &mut impl FnMut(&'a Value),
    ) {
        // Physical columns are separate, but ownership follows logical rows.
        // Skip primitive-only tables without scanning any rows.
        let fields: Vec<&Vec<Value>> = columns
            .iter()
            .filter_map(|column| match column {
                ColumnData::Generic(values) => Some(values),
                _ => None,
            })
            .collect();
        let Some(first) = fields.first() else { return };
        for index in (0..first.len()).rev() {
            if keep.get(index).copied().unwrap_or(false) {
                continue;
            }
            for col in fields.iter().rev() {
                push(&col[index]);
            }
        }
    }

    /// Iteratively records and dismantles `root` so deep recursive structures
    /// neither overflow `Releases` traversal nor Rust's recursive `Drop`.
    pub(crate) fn consume(&mut self, root: Value) {
        enum Item {
            Val(Value),
            Collection(Option<CollectionId>),
        }
        let mut stack = vec![Item::Val(root)];
        while let Some(item) = stack.pop() {
            match item {
                Item::Collection(collection_id) => {
                    self.collections += 1;
                    if let Some(id) = collection_id {
                        if self.ids.len() < MAX_COLLECTIONS {
                            self.ids.push(id);
                        }
                    }
                }
                Item::Val(value) => match value {
                    Value::Table(TableInstance { columns, capacity, collection_id, .. })
                    | Value::Columns(ColumnsInstance { columns, capacity, collection_id, .. }) => {
                        self.backed_collections += u64::from(capacity != 0);
                        stack.push(Item::Collection(collection_id));
                        let mut generic: Vec<Vec<Value>> = columns
                            .into_iter()
                            .filter_map(|column| match column {
                                ColumnData::Generic(values) => Some(values),
                                _ => None,
                            })
                            .collect();
                        if !generic.is_empty() {
                            while !generic[0].is_empty() {
                                for col in generic.iter_mut().rev() {
                                    if let Some(v) = col.pop() {
                                        stack.push(Item::Val(v));
                                    }
                                }
                            }
                        }
                    }
                    Value::Ref(RefTarget::Heap { alloc_id, .. }) => self.heap_ids.push(alloc_id),
                    Value::Struct { fields, .. }
                    | Value::Enum { payload: fields, .. }
                    | Value::Tuple(fields)
                    | Value::Array(fields) => {
                        for field in fields.into_iter().rev() {
                            stack.push(Item::Val(field));
                        }
                    }
                    _ => {}
                },
            }
        }
    }
}

pub(crate) type LiteralPool = Option<Arc<std::collections::HashSet<Arc<[u8]>>>>;

pub(crate) fn requires_parking(function: &slime_mir::Function) -> bool {
    matches!(
        function.intrinsic,
        Some(MirIntrinsic::ChanRecvWait { .. } | MirIntrinsic::ChanSendWait { .. } | MirIntrinsic::ChanSelectWait)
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
            for block in &function.blocks {
                for stmt in &block.stmts {
                    let Statement::Assign { rvalue: Rvalue::StaticBytes(bytes), .. } = stmt else {
                        continue;
                    };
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
    function_budgets: bool,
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
            function_budgets: module.has_function_budgets(),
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

#[derive(Default)]
pub(crate) struct VmTaskScope {
    pub(crate) limit: Option<usize>,
    pub(crate) running_limit: Option<usize>,
    pub(crate) deadline_ns: Option<u64>,
    pub(crate) failed: i32,
}

/// Deterministic MIR Reference Oracle interpreter.
pub(crate) type SharedCell = (Arc<AtomicU64>, Arc<AtomicU64>, Option<Value>);

pub struct Vm<'m> {
    pub module: &'m Module,
    // The public module reference can be replaced. Only reuse preflight for
    // the exact immutable module checked when constructing the image.
    pub(crate) checked_module: &'m Module,
    function_budgets: bool,
    pub(crate) needs_parking: bool,
    pub config: VmConfig,
    pub globals: Vec<Value>,
    pub tick: u64,
    pub steps: u64,
    pub alloc_count: u64,
    /// Sum of successful allocation requests in the current VM execution.
    pub alloc_bytes: u64,
    /// Nonempty owned buffer copies performed in this execution context.
    pub buffer_copies: u64,
    pub free_count: u64,
    pub drop_count: u64,
    pub(crate) max_memory_bytes: u64,
    pub(crate) reserved_bytes: u64,
    pub(crate) memory_budget: slime_mir::MemoryBudget,
    pub(crate) collection_trace: Option<Box<CollectionTrace>>,
    pub(crate) frames: Vec<Frame>,
    pub(crate) literals: LiteralPool,
    pub(crate) temp_cells: HashMap<u64, Value>,
    pub(crate) next_temp_id: u64,
    pub(crate) heap_cells: HashMap<u64, Value>,
    pub(crate) next_heap_id: u64,
    pub(crate) next_arena_id: u32,
    pub(crate) shared_cells: HashMap<u64, SharedCell>,
    pub(crate) next_shared_id: u64,
    pub(crate) once_cells: HashMap<u32, u64>,
    pub(crate) once_initializing: std::collections::HashSet<u32>,
    pub(crate) dyn_once_locks: HashMap<u64, crate::calls::once_lock::DynOnceCell>,
    pub(crate) lock_refcounts: HashMap<u64, u64>,
    pub(crate) borrowed_fat_refs: HashMap<u64, RefTarget>,
    pub(crate) next_fat_ref_id: u64,
    pub(crate) fat_cell_vtables: HashMap<u64, VtableId>,
    pub(crate) extern_c: ExternCRegistry,
    pub(crate) extern_c_tainted: bool,
    pub(crate) atomic_u64s: HashMap<u64, Arc<AtomicU64>>,
    pub(crate) atomic_bools: HashMap<u64, Arc<AtomicBool>>,
    pub(crate) chans: HashMap<u64, VmChan>,
    pub(crate) handles: slime_mir::handles::Handles<Value>,
    pub(crate) locks: HashMap<u64, VmLock>,
    pub(crate) poisoned_locks: HashMap<u64, slime_mir::containment::LockPoisonError>,
    pub(crate) task_schedule: Option<crate::TaskSchedule>,
    pub(crate) task_id: u32,
    pub(crate) last_task_id: u32,
    pub(crate) task_scopes: HashMap<u64, VmTaskScope>,
    pub(crate) scheduler: Option<Box<VmScheduler>>,
    pub(crate) virtual_now_ns: u64,
    pub(crate) last_parked_bytes: crate::conc::parked::VmParkedBytesReport,
    pub(crate) next_sync_id: u64,
    pub(crate) edge_trace: Option<Vec<BranchEdgeEvent>>,
    pub(crate) last_trap: Option<VmTrapDetail>,
    pub(crate) stdout: String,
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
            function_budgets: image.function_budgets,
            needs_parking: image.needs_parking,
            module,
            config,
            globals,
            tick: 0,
            steps: 0,
            alloc_count: 0,
            alloc_bytes: 0,
            buffer_copies: 0,
            free_count: 0,
            drop_count: 0,
            max_memory_bytes: u64::MAX,
            reserved_bytes: 0,
            memory_budget: slime_mir::MemoryBudget::unlimited(),
            collection_trace: None,
            frames: Vec::new(),
            temp_cells: HashMap::new(),
            next_temp_id: 1,
            heap_cells: HashMap::new(),
            next_heap_id: 1,
            next_arena_id: 1,
            shared_cells: HashMap::new(),
            next_shared_id: 1,
            once_cells: HashMap::new(),
            once_initializing: std::collections::HashSet::new(),
            dyn_once_locks: HashMap::new(),
            lock_refcounts: HashMap::new(),
            borrowed_fat_refs: HashMap::new(),
            next_fat_ref_id: 1,
            fat_cell_vtables: HashMap::new(),
            extern_c: ExternCRegistry::new(),
            extern_c_tainted: false,
            atomic_u64s: HashMap::new(),
            atomic_bools: HashMap::new(),
            chans: HashMap::new(),
            handles: Default::default(),
            locks: HashMap::new(),
            poisoned_locks: HashMap::new(),
            task_schedule: None,
            task_id: 0,
            last_task_id: 0,
            task_scopes: HashMap::new(),
            scheduler: None,
            virtual_now_ns: 0,
            last_parked_bytes: crate::conc::parked::VmParkedBytesReport {
                header_bytes: std::mem::size_of::<crate::conc::parked::CompactTaskHeader>(),
                max_bytes_by_kind: [0; ParkedWaitKind::COUNT],
            },
            next_sync_id: 1,
            edge_trace: None,
            last_trap: None,
            stdout: String::new(),
        }
    }

    /// Bounds reserved VM allocation bytes (used by compile-time evaluation).
    pub fn set_max_memory_bytes(&mut self, limit: u64) {
        self.max_memory_bytes = limit;
        self.memory_budget.set_limit(limit);
    }

    /// Reserved allocation bytes charged while a memory limit is active.
    pub fn reserved_bytes(&self) -> u64 {
        self.reserved_bytes
    }

    #[inline(never)]
    pub(crate) fn charge_memory(&mut self, bytes: u64, span: Span) -> Result<(), VmError> {
        if !self.memory_budget.is_active() {
            return Ok(());
        }
        match self.memory_budget.try_charge(bytes) {
            Ok(()) => {
                self.reserved_bytes = self.memory_budget.used_bytes();
                Ok(())
            }
            Err(err) => Err(self.alloc_error_to_trap(err, span)),
        }
    }

    #[inline(never)]
    pub(crate) fn release_memory(&mut self, bytes: u64) {
        self.memory_budget.release(bytes);
        self.reserved_bytes = self.memory_budget.used_bytes();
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





















    fn exec_mir_intrinsic(
        &mut self,
        intr: MirIntrinsic,
        args: Vec<Value>,
        site: (Option<&Place>, BlockId, Span),
        ret_is_ref: bool,
        caps: &mut dyn CapabilityProvider,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<Result<Value, ParkRequest>, VmError> {
        let (dst, next, span) = site;
        match intr {
            MirIntrinsic::VmSteps => Ok(Ok(Value::U64(self.steps))),
            MirIntrinsic::BufferCopies => Ok(Ok(Value::U64(self.buffer_copies))),
            MirIntrinsic::HeapBytes => Ok(Ok(Value::U64(self.alloc_bytes))),
            MirIntrinsic::HeapAllocs => Ok(Ok(Value::U64(self.alloc_count))),
            intr @ (MirIntrinsic::ExternCall { .. } | MirIntrinsic::FatPtrCall { .. } | MirIntrinsic::FatPtrDrop { .. } | MirIntrinsic::FatPtrMake { .. } | MirIntrinsic::OnceGet { .. } | MirIntrinsic::SharedClone { .. } | MirIntrinsic::SharedDrop { .. } | MirIntrinsic::SharedGet { .. } | MirIntrinsic::SharedNew { .. } | MirIntrinsic::SharedRefCount { .. } | MirIntrinsic::WeakClone { .. } | MirIntrinsic::WeakDowngrade { .. } | MirIntrinsic::WeakDrop { .. } | MirIntrinsic::WeakStrongCount { .. } | MirIntrinsic::WeakUpgrade { .. } | MirIntrinsic::WeakWeakCount { .. }) => self.exec_calls_intrinsic(intr, args, ret_is_ref, span, caps, tracer).map(Ok),
            intr @ (MirIntrinsic::FatPtrClone { .. } | MirIntrinsic::OnceLockNew { .. } | MirIntrinsic::OnceLockClone { .. } | MirIntrinsic::OnceLockDrop { .. } | MirIntrinsic::OnceLockIsInit { .. } | MirIntrinsic::OnceLockBegin { .. } | MirIntrinsic::OnceLockCommit { .. } | MirIntrinsic::OnceLockAbort { .. } | MirIntrinsic::OnceLockRead { .. }) => self.exec_once_lock_intrinsic(intr, args, ret_is_ref, span, caps, tracer).map(Ok),
            intr @ (MirIntrinsic::HandleSlot { .. } | MirIntrinsic::AtomicBoolDrop | MirIntrinsic::AtomicBoolLoad | MirIntrinsic::AtomicBoolNew | MirIntrinsic::AtomicBoolStore | MirIntrinsic::AtomicBoolSwap | MirIntrinsic::AtomicU64CompareExchange | MirIntrinsic::AtomicU64Drop | MirIntrinsic::AtomicU64FetchAdd | MirIntrinsic::AtomicU64Load | MirIntrinsic::AtomicU64New | MirIntrinsic::AtomicU64Store | MirIntrinsic::ChanClose | MirIntrinsic::ChanDrop | MirIntrinsic::ChanNew { .. } | MirIntrinsic::ChanNewRendezvous { .. } | MirIntrinsic::ChanRecv { .. } | MirIntrinsic::ChanRecvState { .. } | MirIntrinsic::ChanRecvWait { .. } | MirIntrinsic::ChanSelectWait | MirIntrinsic::ChanSend { .. } | MirIntrinsic::ChanSendWait { .. } | MirIntrinsic::ChanStat | MirIntrinsic::ChanTryRecv { .. } | MirIntrinsic::ChanTrySendOwned { .. } | MirIntrinsic::LockAcquire | MirIntrinsic::LockClone | MirIntrinsic::LockDrop { .. } | MirIntrinsic::LockNew { .. } | MirIntrinsic::LockRefCount | MirIntrinsic::LockRelease | MirIntrinsic::LockSet { .. } | MirIntrinsic::LockWith { .. } | MirIntrinsic::NetWait { .. } | MirIntrinsic::ParForReduce { .. } | MirIntrinsic::TaskScopeCancel | MirIntrinsic::TaskScopeJoin | MirIntrinsic::TaskScopeNew | MirIntrinsic::TaskScopeRun { .. } | MirIntrinsic::TaskScopeSetDeadline | MirIntrinsic::TaskScopeSetLimit | MirIntrinsic::TaskScopeStat | MirIntrinsic::TaskSpawn { .. }) => self.exec_conc_intrinsic(intr, args, dst, next, span, caps, tracer),
            intr @ (MirIntrinsic::FAcosF32 | MirIntrinsic::FAcosF64 | MirIntrinsic::FAsinF32 | MirIntrinsic::FAsinF64 | MirIntrinsic::SecretMarkBuf) => self.exec_numeric_intrinsic(intr, args, span, caps, tracer).map(Ok),
        }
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

    pub(crate) fn record_trap(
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

    pub(crate) fn capture_step_err(&mut self, err: StepErr, span: Span) -> VmError {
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

















    pub(crate) fn run_until_depth(
        &mut self,
        target_depth: usize,
        caps: &mut dyn CapabilityProvider,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<Value, VmError> {
        loop {
            match self.run_until_depth_step(target_depth, u64::MAX, caps, tracer)? {
                StepOutcome::Returned(val) => return Ok(val),
                StepOutcome::Parked(req) => {
                    return self.drive_park(target_depth, *req, caps, tracer);
                }
                StepOutcome::Continue => continue,
            }
        }
    }

    pub(crate) fn run_until_depth_step(
        &mut self,
        target_depth: usize,
        step_yield_at: u64,
        caps: &mut dyn CapabilityProvider,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<StepOutcome, VmError> {
        loop {
            if self.steps >= step_yield_at {
                return Ok(StepOutcome::Continue);
            }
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
                return Ok(StepOutcome::Returned(Value::Unit));
            }
            if self.function_budgets || !std::ptr::eq(self.checked_module, self.module) {
                // Invocation is the first step of the frame and survives replay.
                // A recursive child cannot reset an ancestor's limit.
                for frame in &self.frames {
                    let owner = &self.module.functions[frame.func_id.index()];
                    if owner.step_budget.is_some_and(|limit| self.steps.saturating_sub(frame.invocation) >= limit) {
                        return Err(VmError::Trap {
                            code: TrapCode::Panic,
                            message: format!("function step limit exceeded in {}", owner.name),
                            span: owner.span,
                        });
                    }
                }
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
                match self.exec_stmt(frame_idx, stmt, caps, tracer) {
                    Ok(None) => {}
                    Ok(Some(req)) => return Ok(StepOutcome::Parked(Box::new(req))),
                    Err(err) => {
                        self.capture_missing_trap(&err);
                        return Err(err);
                    }
                }
            } else {
                let term = &block.terminator;
                match self.exec_term(frame_idx, term, caps, tracer) {
                    Ok(StepOutcome::Continue) => {}
                    Ok(StepOutcome::Parked(req)) => return Ok(StepOutcome::Parked(req)),
                    Ok(StepOutcome::Returned(ret_val)) => {
                        if let Some(guard) = self.maybe_pop_lock_guard(self.frames.len()) {
                            let caller_idx = self.frames.len() - 1;
                            self.release_lock_guard(guard.clone());
                            if let Some(d) = guard.caller_dst() {
                                self.write_place(caller_idx, &d, ret_val, guard.span, tracer)?;
                            }
                            self.frames[caller_idx].block = guard.caller_next;
                            self.frames[caller_idx].stmt_idx = 0;
                            continue;
                        }
                        if self.frames.len() == target_depth {
                            return Ok(StepOutcome::Returned(ret_val));
                        }
                    }
                    Err(err) => {
                        self.capture_missing_trap(&err);
                        return Err(err);
                    }
                }
            }
        }
    }

    pub(crate) fn exec_stmt(
        &mut self,
        frame_idx: usize,
        stmt: &Statement,
        caps: &mut dyn CapabilityProvider,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<Option<ParkRequest>, VmError> {
        match stmt {
            stmt @ (Statement::ColumnsClear { .. } | Statement::ColumnsPop { .. } | Statement::ColumnsPush { .. } | Statement::ColumnsRemove { .. } | Statement::ColumnsReserve { .. } | Statement::ColumnsRetainMut { .. } | Statement::ColumnsSetAt { .. } | Statement::ColumnsSwapRemove { .. } | Statement::ColumnsWithAt { .. } | Statement::TableForEachPairMut { .. } | Statement::TablePairMut { .. } | Statement::TableRemove { .. } | Statement::TableReserve { .. } | Statement::TableRetainMut { .. } | Statement::TableSet { .. } | Statement::TableSetAt { .. } | Statement::TableSwapRemove { .. } | Statement::TableTake { .. }) => { self.exec_collection_stmt(frame_idx, stmt, caps, tracer)?; return Ok(None); }
            stmt @ Statement::CapabilityCall { .. } => { return self.exec_capability_call_stmt(frame_idx, stmt, caps, tracer); }
            stmt @ Statement::Print { .. } => { self.exec_print_stmt(frame_idx, stmt, tracer)?; return Ok(None); }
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
                    let prev = std::mem::replace(g, val);
                    dismantle_value(prev);
                }
            }
            Statement::Swap { a, b, span } => {
                let va = self.read_place(frame_idx, a, *span)?;
                let vb = self.read_place(frame_idx, b, *span)?;
                self.write_place(frame_idx, a, vb, *span, tracer)?;
                self.write_place(frame_idx, b, va, *span, tracer)?;
            }
            Statement::Drop { place, span } => {
                if place.is_plain_local() {
                    if let Some(val) = self.frames[frame_idx].locals[place.local.index()].take() {
                        self.drop_value(val);
                    }
                } else if let Ok(rt) = self.make_ref_target(frame_idx, place, *span) {
                    if let Ok(val) = self.take_target_value(&rt, *span, "dropping uninitialized value") {
                        self.drop_value(val);
                    }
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
        Ok(None)
    }





    pub(crate) fn exec_term(
        &mut self,
        frame_idx: usize,
        term: &Terminator,
        caps: &mut dyn CapabilityProvider,
        tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<StepOutcome, VmError> {
        match term {
            Terminator::Goto(b) => {
                self.frames[frame_idx].block = *b;
                self.frames[frame_idx].stmt_idx = 0;
                Ok(StepOutcome::Continue)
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
                Ok(StepOutcome::Continue)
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
                Ok(StepOutcome::Continue)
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
                    return Ok(StepOutcome::Continue);
                }
                if let Some(intr) = callee_fn.intrinsic.clone() {
                    let ret_is_ref = matches!(callee_fn.ret_ty, Type::Ref { .. });
                    match self.exec_mir_intrinsic(intr, eval_args, (dst.as_ref(), *next, *span), ret_is_ref, caps, tracer)? {
                        Ok(ret) => {
                            if let Some(ref d) = dst {
                                self.write_place(frame_idx, d, ret, *span, tracer)?;
                            }
                            self.frames[frame_idx].block = *next;
                            self.frames[frame_idx].stmt_idx = 0;
                            return Ok(StepOutcome::Continue);
                        }
                        Err(req) => return Ok(StepOutcome::Parked(Box::new(req))),
                    }
                }
                self.push_frame(fid, eval_args, dst.clone(), *next, false, *span)?;
                Ok(StepOutcome::Continue)
            }
            Terminator::Return { value, span } => {
                let ret = self.eval_operand(frame_idx, value, *span)?;
                let mut popped = self
                    .frames
                    .pop()
                    .ok_or_else(|| VmError::Runtime("return with empty call stack".into()))?;
                for slot in popped.locals.iter_mut() {
                    if let Some(val) = slot.take() {
                        dismantle_value(val);
                    }
                }
                if !popped.is_boundary && !self.has_lock_guard_at(self.frames.len()) {
                    if let Some(caller_idx) = self.frames.len().checked_sub(1) {
                        if let Some(ref d) = popped.dst {
                            self.write_place(caller_idx, d, ret, *span, tracer)?;
                        }
                        self.frames[caller_idx].block = popped.ret_block;
                        self.frames[caller_idx].stmt_idx = 0;
                        return Ok(StepOutcome::Continue);
                    }
                }
                Ok(StepOutcome::Returned(ret))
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

    pub(crate) fn eval_rvalue(
        &mut self,
        frame_idx: usize,
        rv: &Rvalue,
        span: Span,
    ) -> Result<Value, VmError> {
        match rv {
            rv @ (Rvalue::BufferView { .. } | Rvalue::ColumnsCap { .. } | Rvalue::ColumnsGetAt { .. } | Rvalue::ColumnsIntoTable { .. } | Rvalue::ColumnsLen { .. } | Rvalue::ColumnsNew { .. } | Rvalue::ColumnsProject { .. } | Rvalue::ColumnsTryPush { .. } | Rvalue::ColumnsViewField { .. } | Rvalue::ColumnsViewLen { .. } | Rvalue::FreezeBuffer { .. } | Rvalue::Len { .. } | Rvalue::SliceOffset { .. } | Rvalue::Subslice { .. } | Rvalue::TableContains { .. } | Rvalue::TableGet { .. } | Rvalue::TableGetAt { .. } | Rvalue::TableGetMut { .. } | Rvalue::TableHandleAt { .. } | Rvalue::TableInsert { .. } | Rvalue::TableIntoColumns { .. } | Rvalue::TableLen { .. } | Rvalue::BufferCapacity { .. } | Rvalue::TableMetric { .. } | Rvalue::TableNew { .. } | Rvalue::TableTryInsert { .. }) => self.eval_collection_rvalue(frame_idx, rv, span),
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
                let rt = self.make_ref_target(frame_idx, place, span)?;
                self.inspect_target(&rt, span, |root, path| match crate::patterns::step_ref(root, path, span)? {
                    Value::Enum { variant, .. } => Ok(Value::U32(*variant)),
                    _ => Err(VmError::Runtime("EnumTag on non-enum".into())),
                })
            }
            Rvalue::HandleParts(op) => {
                let v = self.eval_operand(frame_idx, op, span)?;
                match v {
                    Value::Handle(h) => Ok(Value::Tuple(vec![
                        Value::U32(h.table_id),
                        Value::U32(h.slot),
                        Value::U32(h.gen),
                    ])),
                    _ => Err(VmError::Runtime("HandleParts on non-handle".into())),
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
            Rvalue::ReadGlobal(gid) => self
                .globals
                .get(gid.index())
                .cloned()
                .ok_or_else(|| VmError::Runtime(format!("invalid global {:?}", gid))),
            Rvalue::Alloc { ty, count } => {
                let n = as_u32(&self.eval_operand(frame_idx, count, span)?, span)?;
                let elem_bytes = Self::vm_type_bytes_in(self.module, ty, 0).max(1);
                let total = slime_mir::checked_alloc_bytes(n as u64, elem_bytes)
                    .map_err(|err| self.alloc_error_to_trap(err, span))?;
                // Prevent lazy OS virtual-overcommit from succeeding and OOM-killing
                // the process during element initialization on impossible requests.
                if total > (1u64 << 40) {
                    return Err(self.record_trap(
                        TrapCode::OutOfMemory,
                        TrapOperandKind::Oom,
                        total,
                        self.max_memory_bytes,
                        "allocation exceeds addressable VM limit",
                        span,
                    ));
                }
                self.charge_memory(total, span)?;
                self.record_alloc(u64::from(n).saturating_mul(slime_mir::layout::allocation_width(self.module, ty).max(1)));
                let init = if n <= 1 {
                    default_value(self.module, ty)
                } else {
                    let len = n as usize;
                    let mut elems = Vec::new();
                    elems.try_reserve_exact(len).map_err(|_| {
                        self.memory_budget.release(total);
                        self.reserved_bytes = self.memory_budget.used_bytes();
                        self.record_trap(
                            TrapCode::OutOfMemory,
                            TrapOperandKind::Oom,
                            total,
                            self.max_memory_bytes,
                            "out of memory allocating array",
                            span,
                        )
                    })?;
                    elems.resize_with(len, || default_value(self.module, ty));
                    Value::Array(elems)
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

    pub(crate) fn alloc_temp(&mut self, val: Value) -> u64 {
        let id = self.next_temp_id;
        self.next_temp_id += 1;
        self.temp_cells.insert(id, val);
        id
    }

    pub(crate) fn take_temp(&mut self, id: u64) -> Value {
        self.temp_cells.remove(&id).unwrap_or(Value::Unit)
    }











    // Taking a view or inspecting its bounds must never clone the backing array.


























    pub(crate) fn capture_missing_trap(&mut self, err: &VmError) {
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








}























pub(crate) fn as_bool(v: &Value, span: Span) -> Result<bool, VmError> {
    match v {
        Value::Bool(b) => Ok(*b),
        _ => Err(VmError::Runtime(format!("expected bool at {}", span))),
    }
}
pub(crate) fn as_u32(v: &Value, span: Span) -> Result<u32, VmError> {
    match v {
        Value::U32(x) => Ok(*x),
        _ => Err(VmError::Runtime(format!("expected u32 at {}", span))),
    }
}
pub(crate) fn as_f32(v: &Value, span: Span) -> Result<f32, VmError> {
    match v {
        Value::F32(x) => Ok(*x),
        _ => Err(VmError::Runtime(format!("expected f32 at {}", span))),
    }
}
pub(crate) fn as_handle(v: &Value, span: Span) -> Result<HandleValue, VmError> {
    match v {
        Value::Handle(h) => Ok(*h),
        _ => Err(VmError::Runtime(format!("expected handle at {}", span))),
    }
}

pub(crate) fn trap(code: TrapCode, msg: &str, span: Span) -> VmError {
    VmError::Trap {
        code,
        message: msg.to_string(),
        span,
    }
}













#[cfg(test)]
mod tests;

impl Vm<'_> {
    /// Cumulative requests are independent of the live-memory quota.
    pub(crate) fn record_alloc(&mut self, bytes: u64) {
        self.alloc_count += 1;
        self.alloc_bytes = self.alloc_bytes.saturating_add(bytes);
    }
}
