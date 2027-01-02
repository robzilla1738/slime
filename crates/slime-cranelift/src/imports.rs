//! Each module declares its runtime dependencies once. A function only
//! imports the helpers actually referenced by the instructions it emits.
use super::*;
use cranelift_codegen::ir::{FuncRef, Inst};
use std::cell::OnceCell;

macro_rules! runtime_api {
    ($ptr:ident; $($id:ident => $name:ident($($arg:ident),*) -> $ret:ident,)*) => {
        #[derive(Copy,Clone)]
        pub(crate) enum Helper { $($id,)* }
        const ALL: &[Helper] = &[$(Helper::$id,)*];

        impl Helper {
            fn declare(self,jit:&mut JITModule)->Result<ClFuncId,String>{
                let $ptr = jit.target_config().pointer_type();
                use types::{I32,I64,F32,F64};
                let (name,params,ret):(&str,&[ClType],ClType)=match self {
                    $(Self::$id => (concat!("slime_rt_",stringify!($name)), &[$($arg),*], $ret),)*
                };
                let mut sig = jit.make_signature();
                sig.params.extend(params.iter().copied().map(AbiParam::new));
                sig.returns.push(AbiParam::new(ret));
                jit.declare_function(name,Linkage::Import,&sig).map_err(|err|format!("failed to declare {name}: {err}"))
            }
        }
    };
}

runtime_api! {
    ptr;
    ReadGlobal => read_global(ptr, I32, ptr, I32) -> I32,
    WriteGlobal => write_global(ptr, I32, ptr, I32) -> I32,
    F32Min => f32_min(F32, F32) -> F32,
    F32Max => f32_max(F32, F32) -> F32,
    F32Pow => f32_pow(F32, F32) -> F32,
    F32Fmod => f32_fmod(F32, F32) -> F32,
    F32Round => f32_round(F32) -> F32,
    F32Sin => f32_sin(F32) -> F32,
    F32Cos => f32_cos(F32) -> F32,
    F32Asin => f32_asin(F32) -> F32,
    F32Acos => f32_acos(F32) -> F32,
    F32Exp => f32_exp(F32) -> F32,
    F32Log => f32_log(F32) -> F32,
    F32Log2 => f32_log2(F32) -> F32,
    F32Tan => f32_tan(F32) -> F32,
    F32Atan2 => f32_atan2(F32, F32) -> F32,
    F64Min => f64_min(F64, F64) -> F64,
    F64Max => f64_max(F64, F64) -> F64,
    F64Pow => f64_pow(F64, F64) -> F64,
    F64Fmod => f64_fmod(F64, F64) -> F64,
    F64Round => f64_round(F64) -> F64,
    F64Sin => f64_sin(F64) -> F64,
    F64Cos => f64_cos(F64) -> F64,
    F64Asin => f64_asin(F64) -> F64,
    F64Acos => f64_acos(F64) -> F64,
    F64Exp => f64_exp(F64) -> F64,
    F64Log => f64_log(F64) -> F64,
    F64Log2 => f64_log2(F64) -> F64,
    F64Tan => f64_tan(F64) -> F64,
    F64Atan2 => f64_atan2(F64, F64) -> F64,
    Alloc => alloc(ptr, I32, I32, ptr) -> I32,
    DropTable => drop_table(ptr, I64) -> I32,
    SecretMarkBuf => secret_mark_buf(ptr, I64) -> I32,
    DropHeapPtr => drop_heap_ptr(ptr, I64) -> I32,
    TableNew => table_new(ptr, I32, I32, ptr) -> I32,
    TableLen => table_len(ptr, I64, ptr) -> I32,
    BufferCapacity => buffer_capacity(ptr, I64, ptr) -> I32,
    TableMetric => table_metric(ptr, I64, I32, ptr) -> I32,
    BufferView => buffer_view(ptr, I64, I32, ptr) -> I32,
    TableReserve => table_reserve(ptr, I64, I32) -> I32,
    TableContains => table_contains(ptr, I64, ptr, ptr) -> I32,
    TableInsert => table_insert(ptr, I64, ptr, I32, ptr) -> I32,
    TableTryInsert => table_try_insert(ptr, I64, ptr, I32, I32, ptr, I32) -> I32,
    TableGet => table_get(ptr, I64, ptr, ptr, I32) -> I32,
    TableGetMut => table_get_mut(ptr, I64, ptr, ptr) -> I32,
    TableGetAt => table_get_at(ptr, I64, I32, ptr, I32) -> I32,
    TableHandleAt => table_handle_at(ptr, I64, I32, ptr) -> I32,
    TableSet => table_set(ptr, I64, ptr, ptr, I32) -> I32,
    TableSetAt => table_set_at(ptr, I64, I32, ptr, I32) -> I32,
    TableTake => table_take(ptr, I64, ptr, ptr, I32, I32) -> I32,
    TableRemove => table_remove(ptr, I64, ptr, ptr) -> I32,
    TableSwapRemove => table_swap_remove(ptr, I64, ptr, ptr) -> I32,
    TableRetainMut => table_retain_mut(ptr, I64, I32, ptr, I32) -> I32,
    TablePairMut => table_pair_mut(ptr, I64, ptr, ptr, I32, ptr, I32) -> I32,
    TableForEachPairMut => table_for_each_pair_mut(ptr, I64, I32, ptr, I32) -> I32,
    ColumnsNew => columns_new(ptr, I32, I32, ptr) -> I32,
    DropColumns => drop_columns(ptr, I64) -> I32,
    ColumnsLen => columns_len(ptr, I64, ptr) -> I32,
    ColumnsCap => columns_cap(ptr, I64, ptr) -> I32,
    ColumnsReserve => columns_reserve(ptr, I64, I32) -> I32,
    ColumnsClear => columns_clear(ptr, I64) -> I32,
    ColumnsPush => columns_push(ptr, I64, ptr, I32) -> I32,
    ColumnsTryPush => columns_try_push(ptr, I64, ptr, I32, I32, ptr, I32) -> I32,
    ColumnsGetAt => columns_get_at(ptr, I64, I32, ptr, I32) -> I32,
    ColumnsSetAt => columns_set_at(ptr, I64, I32, ptr, I32) -> I32,
    ColumnsPop => columns_pop(ptr, I64, ptr, I32) -> I32,
    ColumnsRemove => columns_remove(ptr, I64, I32, ptr, I32) -> I32,
    ColumnsSwapRemove => columns_swap_remove(ptr, I64, I32, ptr, I32) -> I32,
    ColumnsRetainMut => columns_retain_mut(ptr, I64, I32, ptr, I32) -> I32,
    ColumnsWithAt => columns_with_at(ptr, I64, I32, ptr, I32, I32, ptr, I32, ptr, I32) -> I32,
    ColumnsProject => columns_project(ptr, I64, ptr, I32, I32, ptr) -> I32,
    TableIntoColumns => table_into_columns(ptr, I64, ptr) -> I32,
    ColumnsIntoTable => columns_into_table(ptr, I64, I32, ptr) -> I32,
    CapabilityCall => capability_call(ptr, ptr, I32, ptr, I32, ptr, ptr, I32, I32, ptr, I32) -> I32,
    PrintEmpty => print_empty(ptr) -> I32,
    PrintStr => print_str(ptr, ptr, I64, I32) -> I32,
    PrintString => print_string(ptr, I64, I32) -> I32,
    PrintBool => print_bool(ptr, I32, I32) -> I32,
    PrintSigned => print_signed(ptr, I64, I32) -> I32,
    PrintUnsigned => print_unsigned(ptr, I64, I32) -> I32,
    ShadowFramePush => shadow_frame_push(ptr, I32, I32, I32, I32, I32) -> I32,
    ShadowFramePop => shadow_frame_pop(ptr) -> I32,
    ShadowRegisterSlot => shadow_register_slot(ptr, ptr, I32, I32, I32) -> I32,
    ShadowSetBlock => shadow_set_block(ptr, I32) -> I32,
    ShadowCheckAccess => shadow_check_access(ptr, ptr, I32, I32, I32, I32, I32, I32) -> I32,
    ShadowMarkSlot => shadow_mark_slot(ptr, ptr, I32, I32) -> I32,
    MarkTainted => mark_tainted(ptr) -> I32,
    SharedNew => shared_new(ptr, ptr, I32, I32, ptr) -> I32,
    SharedClone => shared_clone(ptr, I64, ptr) -> I32,
    SharedGet => shared_get(ptr, I64, ptr, I32) -> I32,
    OnceBegin => once_begin(ptr, I32, ptr, I32) -> I32,
    OnceCommit => once_commit(ptr, I32, ptr, I32, ptr, I32) -> I32,
    OnceAbort => once_abort(ptr, I32) -> I32,
    HeapAllocs => heap_allocs(ptr, ptr) -> I32,
    EnterSteps => enter_steps(ptr, I64) -> I32,
    LeaveSteps => leave_steps(ptr) -> I32,
    ChargeStep => charge_step(ptr) -> I32,
    BufferCopies => buffer_copies(ptr, ptr) -> I32,
    HeapBytes => heap_bytes(ptr, ptr) -> I32,
    SharedRc => shared_rc(ptr, I64, ptr) -> I32,
    SharedDropTake => shared_drop_take(ptr, I64, ptr, I32, ptr) -> I32,
    WeakDowngrade => weak_downgrade(ptr, I64, ptr) -> I32,
    WeakClone => weak_clone(ptr, I64, ptr) -> I32,
    WeakUpgrade => weak_upgrade(ptr, I64, ptr) -> I32,
    WeakStrongRc => weak_strong_rc(ptr, I64, ptr) -> I32,
    WeakWeakRc => weak_weak_rc(ptr, I64, ptr) -> I32,
    WeakDrop => weak_drop(ptr, I64) -> I32,
    FatAlloc => fat_alloc(ptr, ptr, I32, I32, ptr) -> I32,
    FatResolve => fat_resolve(ptr, I64, I32, ptr) -> I32,
    FatFree => fat_free(ptr, I64, I32) -> I32,
    AtomicU64New => atomic_u64_new(ptr, I64, ptr) -> I32,
    AtomicU64Load => atomic_u64_load(ptr, I64, ptr) -> I32,
    AtomicU64Store => atomic_u64_store(ptr, I64, I64) -> I32,
    AtomicU64FetchAdd => atomic_u64_fetch_add(ptr, I64, I64, ptr) -> I32,
    AtomicU64Cas => atomic_u64_cas(ptr, I64, I64, I64, ptr) -> I32,
    AtomicU64Drop => atomic_u64_drop(ptr, I64) -> I32,
    AtomicBoolNew => atomic_bool_new(ptr, I32, ptr) -> I32,
    AtomicBoolLoad => atomic_bool_load(ptr, I64, ptr) -> I32,
    AtomicBoolStore => atomic_bool_store(ptr, I64, I32) -> I32,
    AtomicBoolSwap => atomic_bool_swap(ptr, I64, I32, ptr) -> I32,
    AtomicBoolDrop => atomic_bool_drop(ptr, I64) -> I32,
    ChanNew => chan_new(ptr, I64, I32, ptr) -> I32,
    ChanNewRendezvous => chan_new_rendezvous(ptr, ptr) -> I32,
    ChanSend => chan_send(ptr, I64, ptr, I32, I32, ptr) -> I32,
    ChanTrySendOwned => chan_try_send_owned(ptr, I64, ptr, I32, I32, ptr, ptr) -> I32,
    ChanRecv => chan_recv(ptr, I64, ptr, I32, ptr) -> I32,
    ChanTryRecv => chan_try_recv(ptr, I64, ptr, I32, ptr) -> I32,
    ChanRecvState => chan_recv_state(ptr, I64, ptr, I32, ptr) -> I32,
    ChanRecvWait => chan_recv_wait(ptr, I64, I64, ptr, I32, ptr) -> I32,
    ChanSelectWait => chan_select_wait(ptr, ptr, I64, I64, ptr) -> I32,
    ChanSendWait => chan_send_wait(ptr, I64, ptr, I32, I32, I64, ptr, ptr) -> I32,
    NetWait => net_wait(ptr, I64, ptr, I64, I64, ptr, ptr, ptr, I32, ptr) -> I32,
    ChanClose => chan_close(ptr, I64) -> I32,
    ChanStat => chan_stat(ptr, I64, I64, ptr) -> I32,
    ChanDrop => chan_drop(ptr, I64) -> I32,
    HandleSlot => handle_slot(ptr, I32, I64, ptr, ptr) -> I32,
    LockNew => lock_new(ptr, ptr, I32, ptr) -> I32,
    LockAcquire => lock_acquire(ptr, I64) -> I32,
    LockRelease => lock_release(ptr, I64) -> I32,
    LockWith => lock_with(ptr, I64, I32, I64, I32, ptr) -> I32,
    LockClone => lock_clone(ptr, I64, ptr) -> I32,
    LockRefCount => lock_refcount(ptr, I64, ptr) -> I32,
    LockSet => lock_set(ptr, I64, ptr, I32, I32) -> I32,
    LockDrop => lock_drop(ptr, I64, I32) -> I32,
    FatClone => fat_clone(ptr, I64, I64, ptr) -> I32,
    OnceLockNew => once_lock_new(ptr, I32, ptr) -> I32,
    OnceLockClone => once_lock_clone(ptr, I64, ptr) -> I32,
    OnceLockDrop => once_lock_drop(ptr, I64, I32) -> I32,
    OnceLockIsInit => once_lock_is_init(ptr, I64, ptr) -> I32,
    OnceLockBegin => once_lock_begin(ptr, I64, ptr) -> I32,
    OnceLockCommit => once_lock_commit(ptr, I64, ptr, I32) -> I32,
    OnceLockAbort => once_lock_abort(ptr, I64) -> I32,
    OnceLockRead => once_lock_read(ptr, I64, ptr, I32) -> I32,
    TaskScopeNew => task_scope_new(ptr, ptr) -> I32,
    TaskScopeSetLimit => task_scope_set_limit(ptr, I64, I64, I32) -> I32,
    TaskScopeSetDeadline => task_scope_set_deadline(ptr, I64, I64) -> I32,
    TaskScopeCancel => task_scope_cancel(ptr, I64) -> I32,
    TaskScopeStat => task_scope_stat(ptr, I64, I64, ptr) -> I32,
    TaskSpawn => task_spawn(ptr, I64, I32, I32, I32, I64, ptr) -> I32,
    TaskScopeJoin => task_scope_join(ptr, I64, ptr) -> I32,
    ParForReduce => par_for_reduce(ptr, I64, I64, I64, ptr, I32, I32, I32, I64, ptr) -> I32,
    ExternPackSlice => extern_pack_slice(ptr, ptr, I32, ptr, ptr) -> I32,
    ExternUnpackSlice => extern_unpack_slice(ptr, I64, ptr, I32, I32, I32) -> I32,
    CoroFramePtr => coro_frame_ptr(ptr) -> ptr,
    CoroGetState => coro_get_state(ptr) -> I32,
    CoroPollLockWith => coro_poll_lock_with(ptr, I64, I32, I64, I32, ptr) -> I32,
    CoroPollScope => coro_poll_scope(ptr, I32, I64, I64, I32, ptr) -> I32,
    CoroPollLock => coro_poll_lock(ptr, I64, I32) -> I32,
    CoroPollSelectWait => coro_poll_select_wait(ptr, ptr, I64, I32, I64, I32, ptr) -> I32,
    CoroPollNetWait => coro_poll_net_wait(ptr, I64, ptr, I64, I64, ptr, ptr, ptr, I32, I32, ptr) -> I32,
    CoroPollRecvWait => coro_poll_recv_wait(ptr, I64, I64, ptr, I32, I32, ptr) -> I32,
    CoroPollSendWait => coro_poll_send_wait(ptr, I64, ptr, I32, I32, I64, ptr, I32, ptr) -> I32,
    CoroCallChild => coro_call_child(ptr, I32, ptr, ptr, I32) -> I32,
}

/// Imported runtime helper function IDs owned by a single JIT module.
pub struct RuntimeImports {
    ids: [OnceCell<ClFuncId>; ALL.len()],
}

impl RuntimeImports {
    pub(crate) fn lazy() -> Self {
        Self {
            ids: std::array::from_fn(|_| OnceCell::new()),
        }
    }

    /// Declare the complete runtime API for clients that need the full set.
    pub fn declare(jit: &mut JITModule) -> Result<Self, String> {
        let imports = Self::lazy();
        for &helper in ALL {
            imports.id(jit, helper)?;
        }
        Ok(imports)
    }

    pub(crate) fn id(&self, jit: &mut JITModule, helper: Helper) -> Result<ClFuncId, String> {
        let cell = &self.ids[helper as usize];
        if let Some(id) = cell.get() {
            return Ok(*id);
        }
        let id = helper.declare(jit)?;
        let _ = cell.set(id);
        Ok(id)
    }
}

pub(crate) struct Calls<'a> {
    jit: &'a mut JITModule,
    imports: &'a RuntimeImports,
    refs: [Option<FuncRef>; ALL.len()],
}

impl<'a> Calls<'a> {
    pub(crate) fn new(jit: &'a mut JITModule, imports: &'a RuntimeImports) -> Self {
        Self {
            jit,
            imports,
            refs: [None; ALL.len()],
        }
    }
}

impl FnLowerer<'_, '_> {
    pub(crate) fn runtime_call(
        &mut self,
        helper: Helper,
        args: &[ClValue],
    ) -> Result<Inst, String> {
        let calls = &mut self.calls;
        let slot = &mut calls.refs[helper as usize];
        let f = if let Some(f) = *slot {
            f
        } else {
            let id = calls.imports.id(calls.jit, helper)?;
            let f = calls.jit.declare_func_in_func(id, self.builder.func);
            *slot = Some(f);
            f
        };
        Ok(self.builder.ins().call(f, args))
    }
}
