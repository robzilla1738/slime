use super::*;
use crate::NarrowShape;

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

/// A typed exchange between a caller's Option and one execution's slot registry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HandleOp {
    Publish,
    Lease,
    Restore,
    Retire,
}

impl HandleOp {
    pub fn deposits(self) -> bool {
        matches!(self, Self::Publish | Self::Restore)
    }
}

/// Backend runtime intrinsic attached to a `Function` stub (preserves existing MIR enums).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum MirIntrinsic {
    /// The tag identifies the source type before carrier widening.
    HandleSlot { op: HandleOp, tag: u32 },
    /// Successful allocation events since the current execution context was created.
    HeapAllocs,
    /// Cumulative successful heap allocation requests, without subtracting frees.
    HeapBytes,
    /// Steps executed by this interpreter. Compiled code reports zero.
    VmSteps,
    /// Successful nonempty buffer copies in the current execution context.
    BufferCopies,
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
    /// Increment weak refcount of a live `Shared<T>` and return a `Weak<T>` handle.
    WeakDowngrade {
        shared_struct: StructId,
        weak_struct: StructId,
    },
    /// Increment weak refcount of a live `Weak<T>` and return the same `Weak<T>` handle.
    WeakClone { weak_struct: StructId },
    /// Attempt to upgrade `Weak<T>` to `Shared<T>`; returns handle `u64` or `0` if expired.
    WeakUpgrade { weak_struct: StructId },
    /// Atomic `Acquire` load of the live strong refcount (`u64`).
    WeakStrongCount { weak_struct: StructId },
    /// Atomic `Acquire` load of the live weak refcount excluding the implicit strong ref (`u64`).
    WeakWeakCount { weak_struct: StructId },
    /// Decrement weak refcount; frees control block when it reaches `0`.
    WeakDrop { weak_struct: StructId },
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
    /// Thread-safe lazy once-initialized module storage (`@once const`).
    OnceGet { id: u32, init_fn: FuncId, elem_ty: Type, drop_fn: Option<FuncId> },
    /// Clone an owned fat-pointer closure when its captured env is `is_copy_env`.
    FatPtrClone { fat_struct: StructId },
    /// Dynamic `OnceLock<T>` heap cell intrinsics (monotonic 0=empty -> 1=init -> 2=ready).
    OnceLockNew { elem_ty: Type, once_struct: StructId },
    OnceLockClone { once_struct: StructId },
    OnceLockDrop { elem_ty: Type, once_struct: StructId, drop_fn: Option<FuncId> },
    OnceLockIsInit { once_struct: StructId },
    OnceLockBegin { once_struct: StructId },
    OnceLockCommit { elem_ty: Type, once_struct: StructId },
    OnceLockAbort { once_struct: StructId },
    OnceLockRead { elem_ty: Type, once_struct: StructId },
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
    /// S07: Read a channel inspection stat (`(chan: u64, field: u64) -> u64`:
    /// 0=len, 1=cap, 2=closed(0/1), 3=send_waiters, 4=recv_waiters).
    ChanStat,
    /// T12b: Destroy channel (`(chan: u64) -> ()`).
    ChanDrop,
    /// T12b: Allocate a fair FIFO ticket lock protecting `T` (`(init: T) -> u64`).
    LockNew { elem_ty: Type },
    /// T12b: Acquire fair FIFO ticket lock (`(lock: u64) -> ()`).
    LockAcquire,
    /// T12b: Release fair FIFO ticket lock (`(lock: u64) -> ()`).
    LockRelease,
    /// T12b: Scoped lock execution calling `callback(data: &mut T, extra: u64) -> R`.
    LockWith { elem_ty: Type, callback: FuncId },
    /// Atomic refcount increment on `Lock<T>` returning the same handle.
    LockClone,
    /// Acquire load of `Lock<T>` strong refcount (`u64`).
    LockRefCount,
    /// Acquire lock, drop old `T` if needed, store new `T`, release lock.
    LockSet { elem_ty: Type, drop_fn: Option<FuncId> },
    /// Decrement `Lock<T>` refcount; drop `T` (via optional `drop_fn`) & free at 0.
    LockDrop { elem_ty: Type, drop_fn: Option<FuncId> },
    /// T12b: Run structured child tasks concurrently, unwinding `on_cancel` LIFO on trap (`(ctx: u64) -> i32`).
    TaskScopeRun {
        tasks: Vec<FuncId>,
        on_cancel: Vec<FuncId>,
    },
    /// T12b: Create a dynamic structured task scope (`() -> u64`).
    TaskScopeNew,
    /// Set a scope’s live or running bound (`(scope: u64, limit: u64, running: bool) -> ()`).
    TaskScopeSetLimit,
    /// S07: Attach an absolute monotonic deadline (ns) to a dynamic task scope (`(scope: u64, deadline_ns: u64) -> ()`).
    TaskScopeSetDeadline,
    /// S07: Cancel all tasks in a dynamic task scope (`(scope: u64) -> ()`).
    TaskScopeCancel,
    /// S07: Read a task scope inspection stat (`(scope: u64, field: u64) -> u64`:
    /// 0=active, 1=parked, 2=completed, 3=cancelled, 4=is_cancelled,
    /// 5=is_timed_out, 6=limit, 7=deadline_ns; `scope == 0` queries the current task's scope).
    TaskScopeStat,
    /// S07: Wait across multiple channels until one is ready/closed, all close, deadline expires, or cancelled (`(chans: &u64, count: u64, deadline_ns: u64) -> i32`: >=0 index, -1 all closed, -2 timeout, -3 cancelled).
    ChanSelectWait,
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
        disjoint_writes: Option<Box<ParWriteMeta>>,
    },
    /// T18: Correctly-rounded `asin(f32)` (`0 ULP` CORE-MATH; `llvm.asin.f32 fast` under `@fast_math`).
    FAsinF32,
    /// T18: Correctly-rounded `acos(f32)` (`0 ULP` CORE-MATH; `llvm.acos.f32 fast` under `@fast_math`).
    FAcosF32,
    /// T18: Correctly-rounded `asin(f64)` (`0 ULP` CORE-MATH; `llvm.asin.f64 fast` under `@fast_math`).
    FAsinF64,
    /// T18: Correctly-rounded `acos(f64)` (`0 ULP` CORE-MATH; `llvm.acos.f64 fast` under `@fast_math`).
    FAcosF64,
    /// D05: Mark a contiguous heap buffer (`&mut Table`) as carrying `Secret<T>` bytes
    /// so backends volatile-zero its backing capacity before free, realloc, or slot removal.
    SecretMarkBuf,
    /// Scoped single-call `extern "c"` invocation lending Slime slices/buffers or scalar places
    /// strictly for the duration of the call (with writeback for mutable arguments).
    ExternCall {
        extern_id: ExternFnId,
        args: Vec<ExternArgMode>,
    },
}

/// Metadata describing disjoint mutable write-slice fields in a `par for` environment.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ParWriteMeta {
    pub env_struct: StructId,
    pub write_fields: Vec<u32>,
    pub index_base: ParIndexBase,
    pub binder_signed_i32: bool,
}

/// How a `par for` loop converts its chunk index `0..len` into slice indices.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ParIndexBase {
    Zero,
    Const(u64),
    EnvField(u32),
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

/// Exhaustively visits every [`FuncId`] stored inside `MirIntrinsic` (no wildcard arm).
fn visit_intrinsic_func_ids(intr: &MirIntrinsic, visit: &mut impl FnMut(FuncId)) {
    match intr {
        MirIntrinsic::SharedDrop { drop_fn, .. }
        | MirIntrinsic::LockSet { drop_fn, .. }
        | MirIntrinsic::LockDrop { drop_fn, .. }
        | MirIntrinsic::OnceLockDrop { drop_fn, .. } => {
            if let Some(fid) = drop_fn {
                visit(*fid);
            }
        }
        MirIntrinsic::OnceGet { init_fn, drop_fn, .. } => {
            visit(*init_fn);
            if let Some(fid) = drop_fn {
                visit(*fid);
            }
        }
        MirIntrinsic::LockWith { callback, .. } => visit(*callback),
        MirIntrinsic::TaskScopeRun { tasks, on_cancel } => {
            for fid in tasks.iter().chain(on_cancel.iter()) {
                visit(*fid);
            }
        }
        MirIntrinsic::TaskSpawn { task_fn, on_cancel, discard } => {
            visit(*task_fn);
            if let Some(fid) = on_cancel {
                visit(*fid);
            }
            if let Some(fid) = discard {
                visit(*fid);
            }
        }
        MirIntrinsic::ParForReduce { map_leaf, merge, .. } => {
            visit(*map_leaf);
            visit(*merge);
        }
        MirIntrinsic::SharedNew { .. }
        | MirIntrinsic::SharedClone { .. }
        | MirIntrinsic::SharedGet { .. }
        | MirIntrinsic::SharedRefCount { .. }
        | MirIntrinsic::WeakDowngrade { .. }
        | MirIntrinsic::WeakClone { .. }
        | MirIntrinsic::WeakUpgrade { .. }
        | MirIntrinsic::WeakStrongCount { .. }
        | MirIntrinsic::WeakWeakCount { .. }
        | MirIntrinsic::WeakDrop { .. }
        | MirIntrinsic::FatPtrMake { .. }
        | MirIntrinsic::FatPtrCall { .. }
        | MirIntrinsic::FatPtrClone { .. }
        | MirIntrinsic::FatPtrDrop { .. }
        | MirIntrinsic::OnceLockNew { .. }
        | MirIntrinsic::OnceLockClone { .. }
        | MirIntrinsic::OnceLockIsInit { .. }
        | MirIntrinsic::OnceLockBegin { .. }
        | MirIntrinsic::OnceLockCommit { .. }
        | MirIntrinsic::OnceLockAbort { .. }
        | MirIntrinsic::OnceLockRead { .. }
        | MirIntrinsic::AtomicU64New
        | MirIntrinsic::AtomicU64Load
        | MirIntrinsic::AtomicU64Store
        | MirIntrinsic::AtomicU64FetchAdd
        | MirIntrinsic::AtomicU64CompareExchange
        | MirIntrinsic::AtomicU64Drop
        | MirIntrinsic::AtomicBoolNew
        | MirIntrinsic::AtomicBoolLoad
        | MirIntrinsic::AtomicBoolStore
        | MirIntrinsic::AtomicBoolSwap
        | MirIntrinsic::AtomicBoolDrop
        | MirIntrinsic::ChanNew { .. }
        | MirIntrinsic::ChanNewRendezvous { .. }
        | MirIntrinsic::ChanSend { .. }
        | MirIntrinsic::ChanTrySendOwned { .. }
        | MirIntrinsic::ChanRecv { .. }
        | MirIntrinsic::ChanTryRecv { .. }
        | MirIntrinsic::ChanRecvState { .. }
        | MirIntrinsic::ChanRecvWait { .. }
        | MirIntrinsic::ChanSendWait { .. }
        | MirIntrinsic::NetWait { .. }
        | MirIntrinsic::ChanClose
        | MirIntrinsic::ChanStat
        | MirIntrinsic::ChanDrop
        | MirIntrinsic::HandleSlot { .. }
        | MirIntrinsic::LockNew { .. }
        | MirIntrinsic::LockAcquire
        | MirIntrinsic::LockRelease
        | MirIntrinsic::LockClone
        | MirIntrinsic::LockRefCount
        | MirIntrinsic::TaskScopeNew
        | MirIntrinsic::TaskScopeSetLimit
        | MirIntrinsic::TaskScopeSetDeadline
        | MirIntrinsic::TaskScopeCancel
        | MirIntrinsic::TaskScopeStat
        | MirIntrinsic::HeapAllocs | MirIntrinsic::HeapBytes | MirIntrinsic::BufferCopies | MirIntrinsic::VmSteps
        | MirIntrinsic::ChanSelectWait
        | MirIntrinsic::TaskScopeJoin
        | MirIntrinsic::FAsinF32
        | MirIntrinsic::FAcosF32
        | MirIntrinsic::FAsinF64
        | MirIntrinsic::FAcosF64
        | MirIntrinsic::SecretMarkBuf
        | MirIntrinsic::ExternCall { .. } => {}
    }
}

/// Exhaustively rewrites every [`FuncId`] stored inside `MirIntrinsic` (no wildcard arm).
fn visit_intrinsic_func_ids_mut(
    intr: &mut MirIntrinsic,
    map: &mut impl FnMut(&FuncId) -> Option<FuncId>,
) -> Option<()> {
    match intr {
        MirIntrinsic::SharedDrop { drop_fn, .. }
        | MirIntrinsic::LockSet { drop_fn, .. }
        | MirIntrinsic::LockDrop { drop_fn, .. }
        | MirIntrinsic::OnceLockDrop { drop_fn, .. } => {
            if let Some(fid) = drop_fn {
                *fid = map(fid)?;
            }
        }
        MirIntrinsic::OnceGet { init_fn, drop_fn, .. } => {
            *init_fn = map(init_fn)?;
            if let Some(fid) = drop_fn {
                *fid = map(fid)?;
            }
        }
        MirIntrinsic::LockWith { callback, .. } => {
            *callback = map(callback)?;
        }
        MirIntrinsic::TaskScopeRun { tasks, on_cancel } => {
            for fid in tasks.iter_mut().chain(on_cancel.iter_mut()) {
                *fid = map(fid)?;
            }
        }
        MirIntrinsic::TaskSpawn { task_fn, on_cancel, discard } => {
            *task_fn = map(task_fn)?;
            if let Some(fid) = on_cancel {
                *fid = map(fid)?;
            }
            if let Some(fid) = discard {
                *fid = map(fid)?;
            }
        }
        MirIntrinsic::ParForReduce { map_leaf, merge, .. } => {
            *map_leaf = map(map_leaf)?;
            *merge = map(merge)?;
        }
        MirIntrinsic::SharedNew { .. }
        | MirIntrinsic::SharedClone { .. }
        | MirIntrinsic::SharedGet { .. }
        | MirIntrinsic::SharedRefCount { .. }
        | MirIntrinsic::WeakDowngrade { .. }
        | MirIntrinsic::WeakClone { .. }
        | MirIntrinsic::WeakUpgrade { .. }
        | MirIntrinsic::WeakStrongCount { .. }
        | MirIntrinsic::WeakWeakCount { .. }
        | MirIntrinsic::WeakDrop { .. }
        | MirIntrinsic::FatPtrMake { .. }
        | MirIntrinsic::FatPtrCall { .. }
        | MirIntrinsic::FatPtrClone { .. }
        | MirIntrinsic::FatPtrDrop { .. }
        | MirIntrinsic::OnceLockNew { .. }
        | MirIntrinsic::OnceLockClone { .. }
        | MirIntrinsic::OnceLockIsInit { .. }
        | MirIntrinsic::OnceLockBegin { .. }
        | MirIntrinsic::OnceLockCommit { .. }
        | MirIntrinsic::OnceLockAbort { .. }
        | MirIntrinsic::OnceLockRead { .. }
        | MirIntrinsic::AtomicU64New
        | MirIntrinsic::AtomicU64Load
        | MirIntrinsic::AtomicU64Store
        | MirIntrinsic::AtomicU64FetchAdd
        | MirIntrinsic::AtomicU64CompareExchange
        | MirIntrinsic::AtomicU64Drop
        | MirIntrinsic::AtomicBoolNew
        | MirIntrinsic::AtomicBoolLoad
        | MirIntrinsic::AtomicBoolStore
        | MirIntrinsic::AtomicBoolSwap
        | MirIntrinsic::AtomicBoolDrop
        | MirIntrinsic::ChanNew { .. }
        | MirIntrinsic::ChanNewRendezvous { .. }
        | MirIntrinsic::ChanSend { .. }
        | MirIntrinsic::ChanTrySendOwned { .. }
        | MirIntrinsic::ChanRecv { .. }
        | MirIntrinsic::ChanTryRecv { .. }
        | MirIntrinsic::ChanRecvState { .. }
        | MirIntrinsic::ChanRecvWait { .. }
        | MirIntrinsic::ChanSendWait { .. }
        | MirIntrinsic::NetWait { .. }
        | MirIntrinsic::ChanClose
        | MirIntrinsic::ChanStat
        | MirIntrinsic::ChanDrop
        | MirIntrinsic::HandleSlot { .. }
        | MirIntrinsic::LockNew { .. }
        | MirIntrinsic::LockAcquire
        | MirIntrinsic::LockRelease
        | MirIntrinsic::LockClone
        | MirIntrinsic::LockRefCount
        | MirIntrinsic::TaskScopeNew
        | MirIntrinsic::TaskScopeSetLimit
        | MirIntrinsic::TaskScopeSetDeadline
        | MirIntrinsic::TaskScopeCancel
        | MirIntrinsic::TaskScopeStat
        | MirIntrinsic::HeapAllocs | MirIntrinsic::HeapBytes | MirIntrinsic::BufferCopies | MirIntrinsic::VmSteps
        | MirIntrinsic::ChanSelectWait
        | MirIntrinsic::TaskScopeJoin
        | MirIntrinsic::FAsinF32
        | MirIntrinsic::FAcosF32
        | MirIntrinsic::FAsinF64
        | MirIntrinsic::FAcosF64
        | MirIntrinsic::SecretMarkBuf
        | MirIntrinsic::ExternCall { .. } => {}
    }
    Some(())
}

#[derive(Clone, Debug, PartialEq, Hash)]
pub struct Function {
    pub id: FuncId,
    pub name: String,
    pub is_pub: bool,
    pub is_no_alloc: bool,
    /// Inclusive MIR execution limit for each invocation and its callees.
    pub step_budget: Option<u64>,
    pub is_real_time: bool,
    pub is_may_park: bool,
    pub is_worker_blocking: bool,
    pub gpu_stage: Option<GpuStage>,
    pub is_world_ctor: bool,
    pub is_step: bool,
    pub is_render: bool,
    pub needs: CapabilitySet,
    pub param_count: usize,
    /// Source parameter modes marked `take`, parallel to `locals[..param_count]`.
    pub param_takes: Vec<bool>,
    /// Send/Sync obligations carried across type erasure from the checked source signature.
    pub carried_transfer: Vec<crate::semantics::Fact<crate::semantics::TransferObligation>>,
    /// Original lexical block ranges, retained across CFG lowering for debuggers.
    pub lexical_scopes: Vec<Span>,
    /// Lexical cleanup glue for resources represented as ordinary scalar handles
    /// or carriers. A failed call runs these in order before the MIR exit drops.
    pub call_cleanup: std::collections::BTreeMap<BlockId, Vec<(LocalId, FuncId)>>,
    /// Failure-only cleanup entry -> terminal scalar trap. Cleanup may call
    /// drop glue across several blocks. Task joins are observable boundaries.
    pub trap_cleanup: std::collections::BTreeMap<BlockId, BlockId>,
    pub narrow_views: std::collections::BTreeMap<LocalId, u32>,
    /// Recursive narrow storage shapes for locals/params containing tuples or
    /// arrays of tuples with narrow integer arrays.
    pub narrow_local_shapes: std::collections::BTreeMap<LocalId, NarrowShape>,
    /// Owned locals holding or transitively containing `Secret<T>` material
    /// that must be scrubbed with a non-elidable zero write on scope exit or return.
    pub secret_locals: std::collections::BTreeSet<LocalId>,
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
        for fact in &mut self.carried_transfer {
            fact.span = blank;
        }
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

    /// Return whether every non-synthetic source location in this function lies within `range`.
    /// Functions that inline an external `const` initializer fail this check so incremental
    /// reuse/shifting cannot leave stale spans when the constant moves.
    pub fn all_spans_within(&self, range: Span) -> bool {
        let ok = |span: Span| -> bool {
            span.is_synthetic()
                || (span.file == range.file && span.start >= range.start && span.end <= range.end)
        };
        if !ok(self.span)
            || !self.carried_transfer.iter().all(|f| ok(f.span))
            || !self.lexical_scopes.iter().all(|&s| ok(s))
            || !self.locals.iter().all(|l| ok(l.span))
        {
            return false;
        }
        for block in &self.blocks {
            if !block.stmts.iter().all(|s| ok(s.span())) || !ok(block.terminator.span()) {
                return false;
            }
        }
        true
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
        if self.has_embedded_dbg_offset() || !self.all_spans_within(old) {
            return false;
        }
        let max_off = old.end - old.start;
        new.start.checked_add(max_off).is_some()
    }

    fn has_embedded_dbg_offset(&self) -> bool {
        // `dbg(expr)` bakes `dbg@<byte_offset>: ` into StaticBytes, so moving
        // the function changes its runtime output and must re-lower cleanly.
        self.blocks.iter().flat_map(|b| &b.stmts).any(|stmt| {
            matches!(
                stmt,
                Statement::Assign { rvalue: Rvalue::StaticBytes(bytes), .. }
                    if bytes
                        .strip_prefix(b"dbg@")
                        .and_then(|rest| rest.strip_suffix(b": "))
                        .is_some_and(|digits| !digits.is_empty() && digits.iter().all(u8::is_ascii_digit))
            )
        })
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
        if self.has_embedded_dbg_offset() {
            return false;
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
        let mut fail_fact = None;
        for (i, fact) in self.carried_transfer.iter_mut().enumerate() {
            if !shift_one(&mut fact.span) {
                fail_fact = Some(i);
                break;
            }
        }
        if let Some(i) = fail_fact {
            for fact in self.carried_transfer[..i].iter_mut().rev() {
                undo_one(&mut fact.span);
            }
            undo_one(&mut self.span);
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
            for fact in self.carried_transfer.iter_mut().rev() {
                undo_one(&mut fact.span);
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
            for fact in self.carried_transfer.iter_mut().rev() {
                undo_one(&mut fact.span);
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
            for fact in self.carried_transfer.iter_mut().rev() {
                undo_one(&mut fact.span);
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

    /// Visits every [`FuncId`] referenced by `call_cleanup`, `intrinsic`, statements, or terminators.
    pub fn visit_func_ids(&self, mut visit: impl FnMut(FuncId)) {
        fn operand(value: &Operand, visit: &mut impl FnMut(FuncId)) {
            if let Operand::FuncRef(id) = value {
                visit(*id);
            }
        }
        fn operands(values: &[Operand], visit: &mut impl FnMut(FuncId)) {
            for value in values {
                operand(value, visit);
            }
        }
        for (_, drop_fn) in self.call_cleanup.values().flatten() {
            visit(*drop_fn);
        }
        if let Some(intr) = &self.intrinsic {
            visit_intrinsic_func_ids(intr, &mut visit);
        }
        for block in &self.blocks {
            for statement in &block.stmts {
                match statement {
                    Statement::Assign { rvalue, .. } => match rvalue {
                        Rvalue::Use(op)
                        | Rvalue::UnaryOp { operand: op, .. }
                        | Rvalue::Cast { operand: op, .. }
                        | Rvalue::TableNew { capacity: op, .. }
                        | Rvalue::Alloc { count: op, .. }
                        | Rvalue::TableContains { handle: op, .. }
                        | Rvalue::TableInsert { value: op, .. }
                        | Rvalue::TableTryInsert { value: op, .. }
                        | Rvalue::TableGet { handle: op, .. }
                        | Rvalue::TableGetMut { handle: op, .. }
                        | Rvalue::TableGetAt { dense_index: op, .. }
                        | Rvalue::TableHandleAt { dense_index: op, .. }
                        | Rvalue::ColumnsNew { capacity: op, .. }
                        | Rvalue::ColumnsGetAt { index: op, .. }
                        | Rvalue::ColumnsTryPush { value: op, .. } => operand(op, &mut visit),
                        Rvalue::BinaryOp { lhs, rhs, .. } => {
                            operand(lhs, &mut visit);
                            operand(rhs, &mut visit);
                        }
                        Rvalue::Aggregate { operands: values, .. } => operands(values, &mut visit),
                        Rvalue::Subslice { start, end, .. } => {
                            operand(start, &mut visit);
                            operand(end, &mut visit);
                        }
                        Rvalue::Borrow { .. }
                        | Rvalue::EnumTag(_)
                        | Rvalue::HandleParts(_)
                        | Rvalue::StaticBytes(_)
                        | Rvalue::Len(_)
                        | Rvalue::SliceOffset { .. }
                        | Rvalue::ReadGlobal(_)
                        | Rvalue::TableLen { .. }
                        | Rvalue::BufferCapacity { .. }
                        | Rvalue::TableMetric { .. }
                        | Rvalue::BufferView { .. }
                        | Rvalue::FreezeBuffer { .. }
                        | Rvalue::ColumnsLen { .. }
                        | Rvalue::ColumnsCap { .. }
                        | Rvalue::ColumnsProject { .. }
                        | Rvalue::ColumnsViewLen { .. }
                        | Rvalue::ColumnsViewField { .. }
                        | Rvalue::TableIntoColumns { .. }
                        | Rvalue::ColumnsIntoTable { .. } => {}
                    },
                    Statement::WriteGlobal { value, .. }
                    | Statement::TableReserve { additional: value, .. }
                    | Statement::TableRemove { handle: value, .. }
                    | Statement::TableSwapRemove { handle: value, .. }
                    | Statement::TableTake { handle: value, .. }
                    | Statement::ColumnsReserve { additional: value, .. }
                    | Statement::ColumnsPush { value, .. }
                    | Statement::ColumnsRemove { index: value, .. }
                    | Statement::ColumnsSwapRemove { index: value, .. }
                    | Statement::Assert { cond: value, .. } => operand(value, &mut visit),
                    Statement::TableSet { handle: a, value: b, .. }
                    | Statement::TableSetAt { dense_index: a, value: b, .. }
                    | Statement::ColumnsSetAt { index: a, value: b, .. } => {
                        operand(a, &mut visit);
                        operand(b, &mut visit);
                    }
                    Statement::TableRetainMut { callback, extra_args, .. }
                    | Statement::ColumnsRetainMut { callback, extra_args, .. }
                    | Statement::TableForEachPairMut { callback, extra_args, .. } => {
                        visit(*callback);
                        operands(extra_args, &mut visit);
                    }
                    Statement::ColumnsWithAt { index, callback, extra_args, .. } => {
                        operand(index, &mut visit);
                        visit(*callback);
                        operands(extra_args, &mut visit);
                    }
                    Statement::TablePairMut {
                        callback,
                        handle_a,
                        handle_b,
                        extra_args,
                        ..
                    } => {
                        visit(*callback);
                        operand(handle_a, &mut visit);
                        operand(handle_b, &mut visit);
                        operands(extra_args, &mut visit);
                    }
                    Statement::CapabilityCall { args, .. } => operands(args, &mut visit),
                    Statement::Print { value: Some(op), .. } => operand(op, &mut visit),
                    Statement::Print { value: None, .. }
                    | Statement::Swap { .. }
                    | Statement::ColumnsClear { .. }
                    | Statement::ColumnsPop { .. }
                    | Statement::Drop { .. }
                    | Statement::StorageLive { .. }
                    | Statement::StorageDead { .. }
                    | Statement::Nop { .. } => {}
                }
            }
            match &block.terminator {
                Terminator::Branch { cond, .. }
                | Terminator::SwitchInt { discr: cond, .. }
                | Terminator::Return { value: cond, .. } => operand(cond, &mut visit),
                Terminator::Call { callee, args, .. } => {
                    operand(callee, &mut visit);
                    operands(args, &mut visit);
                }
                Terminator::Goto(_) | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
            }
        }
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
                | Rvalue::TableHandleAt { dense_index: capacity, .. }
                | Rvalue::HandleParts(capacity) => operand(capacity, map)?,
                Rvalue::Borrow { .. } | Rvalue::EnumTag(_) | Rvalue::StaticBytes(_)
                | Rvalue::Len(_) | Rvalue::SliceOffset { .. } | Rvalue::ReadGlobal(_)
                | Rvalue::TableLen { .. } | Rvalue::BufferCapacity { .. } | Rvalue::TableMetric { .. } | Rvalue::BufferView { .. } | Rvalue::FreezeBuffer { .. }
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
        if let Some(intr) = &mut self.intrinsic {
            visit_intrinsic_func_ids_mut(intr, &mut map)?;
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
                    | Statement::TableSwapRemove { handle, .. }
                    | Statement::TableTake { handle, .. } => operand(handle, &mut map)?,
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
            step_budget: None,
            is_real_time: false,
            is_may_park: false,
            is_worker_blocking: false,
            gpu_stage: None,
            is_world_ctor: false,
            is_step: false,
            is_render: false,
            needs: CapabilitySet::new(),
            param_count: 0,
            param_takes: Vec::new(),
            carried_transfer: Vec::new(),
            lexical_scopes: Vec::new(),
            narrow_views: Default::default(),
            narrow_local_shapes: Default::default(),
            secret_locals: Default::default(),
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

    pub fn local_narrow_shape(&self, id: LocalId) -> Option<NarrowShape> {
        self.narrow_local_shapes
            .get(&id)
            .cloned()
            .or_else(|| self.narrow_views.get(&id).copied().map(NarrowShape::Bits))
    }

    pub fn place_narrow_shape(&self, module: &Module, place: &Place) -> Option<NarrowShape> {
        self.project_narrow_shape(module, place, self.local_narrow_shape(place.local))
    }

    pub fn project_narrow_shape(
        &self,
        module: &Module,
        place: &Place,
        mut shape: Option<NarrowShape>,
    ) -> Option<NarrowShape> {
        let mut ty = self.locals[place.local.index()].ty.clone();
        let mut downcast: Option<u32> = None;
        for proj in &place.projections {
            match proj {
                Projection::Deref => {
                    let Type::Ref { inner, .. } = ty else { return None };
                    ty = *inner;
                    downcast = None;
                }
                Projection::Field(idx) => {
                    let i = *idx as usize;
                    match ty {
                        Type::Struct(sid) => {
                            shape = module.field_narrow_shape(sid, i);
                            ty = module.structs.get(sid.index())?.fields.get(i)?.ty.clone();
                        }
                        Type::Tuple(elems) => {
                            shape = shape.and_then(|s| s.field_shape(i));
                            ty = elems.get(i)?.clone();
                        }
                        Type::Enum(eid) => {
                            let variant = downcast?;
                            shape = None;
                            ty = module
                                .enums
                                .get(eid.index())?
                                .variants
                                .get(variant as usize)?
                                .payload
                                .get(i)?
                                .clone();
                        }
                        _ => return None,
                    }
                    downcast = None;
                }
                Projection::Index(_) => match ty {
                    Type::Array(elem, _) | Type::Slice { elem, .. } => {
                        shape = shape.and_then(|s| s.elem_shape(&elem));
                        ty = *elem;
                    }
                    _ => return None,
                },
                Projection::Downcast(variant) => {
                    shape = None;
                    downcast = Some(*variant);
                }
            }
        }
        shape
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

    /// Ordinary callbacks receive a mutable row. For indexed retain and
    /// pair callbacks, each mutable row is preceded by its typed handle.
    pub fn table_callback_handle(&self) -> Option<crate::types::TableId> {
        match self.param_locals().first()?.ty {
            Type::Handle(id) => Some(id),
            _ => None,
        }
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
