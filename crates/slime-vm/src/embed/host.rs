//! Reentrant [`EmbedHost`] managing isolated Slime VM instances and plugins.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::Arc;

use slime_mir::{
    verify_all, AggregateKind, Module, Place, Rvalue, Span, Statement, TrapCode, TrapOperandKind,
};

use crate::caps::{normalize_cap_value, NullCapabilities};
use crate::conc::parked::{ParkedWaitKind, VmParkedBytesReport};
use crate::conc::scheduler::{StepOutcome, VmScheduler};
use crate::ffi::ExternCRegistry;
use crate::patterns::step_mut;
use crate::trace::{BranchEdgeEvent, WriteTraceHook};
use crate::value::{RefTarget, Value};
use crate::vm::{
    CollectionTrace, SharedCell, Vm, VmChan, VmConfig, VmError, VmImage, VmLock, VmTaskScope,
    VmTrapDetail,
};

use super::record::{summarize_args, summarize_value, CallRecordKind, PluginRecording, RecordingTraceHook};
use super::trust::{NativePluginSlot, NativeTrustMode, PluginKind};
use super::{CancelToken, CapabilityGrant, DeterminismSeed, EmbedError, HostLimits, InstanceId};

const CLEANUP_MAX_STEPS: u64 = 1_024;

/// Specification for loading an isolated guest instance into [`EmbedHost`].
#[derive(Clone, Debug)]
pub struct InstanceSpec {
    pub name: String,
    pub limits: HostLimits,
    pub grants: Vec<CapabilityGrant>,
    pub determinism: DeterminismSeed,
    pub cancel: CancelToken,
    pub kind: PluginKind,
    pub trace_writes: bool,
}

impl InstanceSpec {
    /// Default sandboxed VM instance with zero capabilities (default-deny).
    pub fn sandboxed(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            limits: HostLimits::default(),
            grants: Vec::new(),
            determinism: DeterminismSeed::default(),
            cancel: CancelToken::new(),
            kind: PluginKind::SandboxedVm,
            trace_writes: false,
        }
    }
}

/// Controls how instance globals transition during a successful hot replacement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StateMigration {
    /// Start from the new module's initial globals (and optional `init_fn`).
    FreshInit,
    /// Preserve values of globals whose name and MIR type match the old module.
    /// Rejects non-migratable VM references, handles, functions, or tables.
    PreserveMatchingGlobals,
}

/// Read-only status snapshot of an isolated instance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstanceStats {
    pub id: InstanceId,
    pub name: String,
    pub generation: u64,
    pub calls_completed: u64,
    pub fault_count: u64,
    pub total_fuel_used: u64,
    pub reserved_bytes: u64,
    pub last_error: Option<String>,
    pub tainted: bool,
    pub kind: PluginKind,
    pub virtual_clock_ns: u64,
    pub rng_state: u64,
}

/// Optional caller-supplied validator run before committing a hot replacement.
pub type ModuleValidator<'a> = &'a dyn Fn(&Module) -> Result<(), String>;

/// Host-side capability handler invoked only after grant verification succeeds.
pub trait HostHandler {
    fn handle(
        &mut self,
        cap: &str,
        method: &str,
        args: &[Value],
        ctx: &mut HostCallCtx<'_, '_, '_>,
    ) -> Result<Value, EmbedError>;
}

/// Default handler rejecting any capability call even if granted.
#[derive(Default)]
pub struct NoHostHandler;

impl HostHandler for NoHostHandler {
    fn handle(
        &mut self,
        cap: &str,
        method: &str,
        _args: &[Value],
        ctx: &mut HostCallCtx<'_, '_, '_>,
    ) -> Result<Value, EmbedError> {
        Err(EmbedError::CapabilityDenied {
            instance: ctx.instance_id(),
            cap: cap.to_owned(),
            method: method.to_owned(),
        })
    }
}

struct InstanceState {
    globals: Vec<Value>,
    tick: u64,
    steps: u64,
    alloc_count: u64,
    alloc_bytes: u64,
    free_count: u64,
    drop_count: u64,
    max_memory_bytes: u64,
    reserved_bytes: u64,
    memory_budget: slime_mir::MemoryBudget,
    collection_trace: Option<Box<CollectionTrace>>,
    temp_cells: HashMap<u64, Value>,
    next_temp_id: u64,
    heap_cells: HashMap<u64, Value>,
    next_heap_id: u64,
    next_arena_id: u32,
    shared_cells: HashMap<u64, SharedCell>,
    next_shared_id: u64,
    borrowed_fat_refs: HashMap<u64, RefTarget>,
    next_fat_ref_id: u64,
    fat_cell_vtables: HashMap<u64, slime_mir::VtableId>,
    extern_c: ExternCRegistry,
    extern_c_tainted: bool,
    atomic_u64s: HashMap<u64, Arc<AtomicU64>>,
    atomic_bools: HashMap<u64, Arc<AtomicBool>>,
    chans: HashMap<u64, VmChan>,
    locks: HashMap<u64, VmLock>,
    poisoned_locks: HashMap<u64, slime_mir::containment::LockPoisonError>,
    task_id: u32,
    last_task_id: u32,
    task_scopes: HashMap<u64, VmTaskScope>,
    scheduler: Option<Box<VmScheduler>>,
    virtual_now_ns: u64,
    last_parked_bytes: VmParkedBytesReport,
    rng_state: u64,
    edge_trace: Option<Vec<BranchEdgeEvent>>,
    last_trap: Option<VmTrapDetail>,
    stdout: String,
    next_sync_id: u64,
}

impl InstanceState {
    fn fresh(module: &Module, limits: &HostLimits, determinism: DeterminismSeed) -> Self {
        let mut memory_budget = slime_mir::MemoryBudget::unlimited();
        memory_budget.set_limit(limits.max_memory_bytes);
        Self {
            globals: module
                .globals
                .iter()
                .map(|g| crate::vm::const_to_value(&g.init))
                .collect(),
            tick: 0,
            steps: 0,
            alloc_count: 0,
            alloc_bytes: 0,
            free_count: 0,
            drop_count: 0,
            max_memory_bytes: limits.max_memory_bytes,
            reserved_bytes: 0,
            memory_budget,
            collection_trace: None,
            temp_cells: HashMap::new(),
            next_temp_id: 1,
            heap_cells: HashMap::new(),
            next_heap_id: 1,
            next_arena_id: 1,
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
            poisoned_locks: HashMap::new(),
            task_id: 0,
            last_task_id: 0,
            task_scopes: HashMap::new(),
            scheduler: None,
            virtual_now_ns: determinism.virtual_clock_ns,
            last_parked_bytes: VmParkedBytesReport {
                header_bytes: std::mem::size_of::<crate::conc::parked::CompactTaskHeader>(),
                max_bytes_by_kind: [0; ParkedWaitKind::COUNT],
            },
            rng_state: determinism.rng_seed,
            edge_trace: None,
            last_trap: None,
            stdout: String::new(),
            next_sync_id: 1,
        }
    }

    fn swap_into_vm(&mut self, vm: &mut Vm<'_>) {
        std::mem::swap(&mut vm.globals, &mut self.globals);
        std::mem::swap(&mut vm.tick, &mut self.tick);
        std::mem::swap(&mut vm.steps, &mut self.steps);
        std::mem::swap(&mut vm.alloc_count, &mut self.alloc_count);
        std::mem::swap(&mut vm.alloc_bytes, &mut self.alloc_bytes);
        std::mem::swap(&mut vm.free_count, &mut self.free_count);
        std::mem::swap(&mut vm.drop_count, &mut self.drop_count);
        std::mem::swap(&mut vm.max_memory_bytes, &mut self.max_memory_bytes);
        std::mem::swap(&mut vm.reserved_bytes, &mut self.reserved_bytes);
        std::mem::swap(&mut vm.memory_budget, &mut self.memory_budget);
        std::mem::swap(&mut vm.collection_trace, &mut self.collection_trace);
        std::mem::swap(&mut vm.temp_cells, &mut self.temp_cells);
        std::mem::swap(&mut vm.next_temp_id, &mut self.next_temp_id);
        std::mem::swap(&mut vm.heap_cells, &mut self.heap_cells);
        std::mem::swap(&mut vm.next_heap_id, &mut self.next_heap_id);
        std::mem::swap(&mut vm.next_arena_id, &mut self.next_arena_id);
        std::mem::swap(&mut vm.shared_cells, &mut self.shared_cells);
        std::mem::swap(&mut vm.next_shared_id, &mut self.next_shared_id);
        std::mem::swap(&mut vm.borrowed_fat_refs, &mut self.borrowed_fat_refs);
        std::mem::swap(&mut vm.next_fat_ref_id, &mut self.next_fat_ref_id);
        std::mem::swap(&mut vm.fat_cell_vtables, &mut self.fat_cell_vtables);
        std::mem::swap(&mut vm.extern_c, &mut self.extern_c);
        std::mem::swap(&mut vm.extern_c_tainted, &mut self.extern_c_tainted);
        std::mem::swap(&mut vm.atomic_u64s, &mut self.atomic_u64s);
        std::mem::swap(&mut vm.atomic_bools, &mut self.atomic_bools);
        std::mem::swap(&mut vm.chans, &mut self.chans);
        std::mem::swap(&mut vm.locks, &mut self.locks);
        std::mem::swap(&mut vm.poisoned_locks, &mut self.poisoned_locks);
        std::mem::swap(&mut vm.task_id, &mut self.task_id);
        std::mem::swap(&mut vm.last_task_id, &mut self.last_task_id);
        std::mem::swap(&mut vm.task_scopes, &mut self.task_scopes);
        std::mem::swap(&mut vm.scheduler, &mut self.scheduler);
        std::mem::swap(&mut vm.virtual_now_ns, &mut self.virtual_now_ns);
        std::mem::swap(&mut vm.last_parked_bytes, &mut self.last_parked_bytes);
        std::mem::swap(&mut vm.edge_trace, &mut self.edge_trace);
        std::mem::swap(&mut vm.last_trap, &mut self.last_trap);
        std::mem::swap(&mut vm.stdout, &mut self.stdout);
        std::mem::swap(&mut vm.next_sync_id, &mut self.next_sync_id);
    }

    fn copy_matching_globals(
        &mut self,
        old_mod: &Module,
        new_mod: &Module,
        old_globals: &[Value],
    ) -> Result<(), String> {
        for (new_idx, new_def) in new_mod.globals.iter().enumerate() {
            if let Some((old_idx, _)) = old_mod
                .globals
                .iter()
                .enumerate()
                .find(|(_, g)| g.name == new_def.name && g.ty == new_def.ty)
            {
                if let (Some(dst), Some(src)) =
                    (self.globals.get_mut(new_idx), old_globals.get(old_idx))
                {
                    if !is_migratable_value(src) {
                        return Err(format!(
                            "global `{}` holds non-migratable VM reference, handle, function, or collection",
                            new_def.name
                        ));
                    }
                    *dst = src.clone();
                }
            }
        }
        Ok(())
    }
}

fn is_migratable_value(value: &Value) -> bool {
    match value {
        Value::Unit
        | Value::Bool(_)
        | Value::I32(_)
        | Value::I64(_)
        | Value::U32(_)
        | Value::U64(_)
        | Value::F32(_)
        | Value::F64(_)
        | Value::Vec2(_)
        | Value::Vec3(_)
        | Value::Vec4(_)
        | Value::Mat4(_) => true,
        Value::Struct { fields, .. }
        | Value::Enum {
            payload: fields, ..
        }
        | Value::Tuple(fields)
        | Value::Array(fields) => fields.iter().all(is_migratable_value),
        Value::Table(_)
        | Value::Columns(_)
        | Value::ColumnsView { .. }
        | Value::Handle(_)
        | Value::Func(_)
        | Value::Ref(_)
        | Value::Slice { .. } => false,
    }
}

struct InstanceSlot {
    id: InstanceId,
    name: String,
    generation: u64,
    module: Arc<Module>,
    limits: HostLimits,
    grants: Vec<CapabilityGrant>,
    cancel: CancelToken,
    kind: PluginKind,
    trace_writes: bool,
    state: InstanceState,
    calls_completed: u64,
    fault_count: u64,
    total_fuel_used: u64,
    last_error: Option<String>,
}

struct ExecBudget {
    fuel_used: u64,
    fuel_limit: u64,
    host_calls_used: u64,
    host_calls_limit: u64,
    max_reentrancy_depth: usize,
    max_memory_bytes: u64,
    caught_faults: u64,
    cancel_tokens: Vec<CancelToken>,
}

impl ExecBudget {
    fn new(limits: &HostLimits, cancel: &CancelToken) -> Self {
        Self {
            fuel_used: 0,
            fuel_limit: limits.max_fuel,
            host_calls_used: 0,
            host_calls_limit: limits.max_host_calls,
            max_reentrancy_depth: limits.max_reentrancy_depth,
            max_memory_bytes: limits.max_memory_bytes,
            caught_faults: 0,
            cancel_tokens: vec![cancel.clone()],
        }
    }

    fn child_for(&self, limits: &HostLimits, cancel: &CancelToken) -> Self {
        let mut cancel_tokens = self.cancel_tokens.clone();
        cancel_tokens.push(cancel.clone());
        Self {
            fuel_used: 0,
            fuel_limit: self.remaining_fuel().min(limits.max_fuel),
            host_calls_used: 0,
            host_calls_limit: self.remaining_host_calls().min(limits.max_host_calls),
            max_reentrancy_depth: self.max_reentrancy_depth.min(limits.max_reentrancy_depth),
            max_memory_bytes: limits.max_memory_bytes,
            caught_faults: 0,
            cancel_tokens,
        }
    }

    fn absorb_child(&mut self, child: &ExecBudget) {
        self.fuel_used = self.fuel_used.saturating_add(child.fuel_used);
        self.host_calls_used = self.host_calls_used.saturating_add(child.host_calls_used);
    }

    fn remaining_fuel(&self) -> u64 {
        self.fuel_limit.saturating_sub(self.fuel_used)
    }

    fn remaining_host_calls(&self) -> u64 {
        self.host_calls_limit.saturating_sub(self.host_calls_used)
    }

    fn is_cancelled(&self) -> bool {
        self.cancel_tokens.iter().any(CancelToken::is_cancelled)
    }

    fn consume_step(&mut self, instance: InstanceId) -> Result<(), EmbedError> {
        if self.is_cancelled() {
            return Err(EmbedError::Cancelled { instance });
        }
        if self.fuel_used >= self.fuel_limit {
            return Err(EmbedError::FuelExhausted {
                instance,
                used: self.fuel_used,
                limit: self.fuel_limit,
            });
        }
        self.fuel_used += 1;
        Ok(())
    }
}

/// Reentrant host context exposed to [`HostHandler::handle`].
pub struct HostCallCtx<'h, 'v, 'm> {
    host: &'h mut EmbedHost,
    current_id: InstanceId,
    current_generation: u64,
    current_grants: &'v [CapabilityGrant],
    current_cancel: &'v CancelToken,
    current_vm: &'v mut Vm<'m>,
    current_rng: &'v mut u64,
    current_trace_writes: bool,
    reentrancy_depth: usize,
    budget: &'v mut ExecBudget,
}

impl<'h, 'v, 'm> HostCallCtx<'h, 'v, 'm> {
    /// Active instance ID issuing the current capability call.
    pub fn instance_id(&self) -> InstanceId {
        self.current_id
    }

    /// Current reentrancy nesting depth.
    pub fn reentrancy_depth(&self) -> usize {
        self.reentrancy_depth
    }

    /// Fuel consumed so far in the enclosing top-level call.
    pub fn fuel_used(&self) -> u64 {
        self.budget.fuel_used
    }

    /// Deterministic virtual clock timestamp of the calling instance.
    pub fn virtual_clock_ns(&self) -> u64 {
        self.current_vm.virtual_now_ns
    }

    /// Advances the calling instance's virtual clock monotonically.
    pub fn advance_virtual_clock_ns(&mut self, delta_ns: u64) -> u64 {
        self.current_vm.virtual_now_ns = self.current_vm.virtual_now_ns.saturating_add(delta_ns);
        self.current_vm.virtual_now_ns
    }

    /// Next deterministic pseudo-random `u64` from the calling instance's seed.
    pub fn next_rand_u64(&mut self) -> u64 {
        DeterminismSeed::next_u64(self.current_rng)
    }

    /// Cooperatively cancels the calling instance.
    pub fn cancel_current(&self) {
        self.current_cancel.cancel();
    }

    /// Cooperatively cancels another instance owned by the same host.
    pub fn cancel_instance(&self, target: InstanceId) {
        if target == self.current_id {
            self.current_cancel.cancel();
        } else {
            self.host.cancel(target);
        }
    }

    /// Re-enters a function on the **same** live guest instance (sharing globals,
    /// heap, fuel, cancellation token, and recording).
    pub fn call_same(
        &mut self,
        function: &str,
        args: Vec<Value>,
        handler: &mut dyn HostHandler,
    ) -> Result<Value, EmbedError> {
        let next_depth = self.reentrancy_depth + 1;
        if next_depth > self.budget.max_reentrancy_depth {
            return Err(EmbedError::ReentrancyLimitExceeded {
                instance: self.current_id,
                depth: next_depth,
                limit: self.budget.max_reentrancy_depth,
            });
        }
        let fid = self
            .current_vm
            .module
            .func_by_name(function)
            .map(|f| f.id)
            .ok_or_else(|| EmbedError::FunctionNotFound {
                instance: self.current_id,
                function: function.to_owned(),
            })?;
        let redacted = self.current_vm.module.contains_secrets;
        self.host.recording.push(
            self.current_id,
            self.current_generation,
            next_depth,
            CallRecordKind::ReentrantEntry,
            function,
            summarize_args(&args, redacted),
            "enter",
            self.budget.fuel_used,
            false,
        );
        let saved_trap = self.current_vm.last_trap.clone();
        let res = drive_vm_call(
            self.host,
            self.current_id,
            self.current_generation,
            self.current_grants,
            self.current_cancel,
            self.current_vm,
            self.current_rng,
            self.current_trace_writes,
            fid,
            args,
            next_depth,
            self.budget,
            handler,
        );
        if let Err(ref err) = res {
            self.budget.caught_faults = self.budget.caught_faults.saturating_add(1);
            let kind = if matches!(err, EmbedError::Cancelled { .. }) {
                CallRecordKind::Cancel
            } else {
                CallRecordKind::Fault
            };
            self.host.recording.push(
                self.current_id,
                self.current_generation,
                next_depth,
                kind,
                function,
                vec![],
                format_error_outcome(err, redacted),
                self.budget.fuel_used,
                self.current_vm.extern_c_tainted,
            );
            self.current_vm.last_trap = saved_trap;
        }
        res
    }

    /// Invokes a function on a **different** isolated instance inside the same host,
    /// charging fuel, host calls, and cancellation against the caller's budget.
    ///
    /// If `target == self.instance_id()`, dispatches via [`Self::call_same`].
    /// A fault in another instance is returned as `Err` without corrupting the caller.
    pub fn call_instance(
        &mut self,
        target: InstanceId,
        function: &str,
        args: Vec<Value>,
        handler: &mut dyn HostHandler,
    ) -> Result<Value, EmbedError> {
        if target == self.current_id {
            return self.call_same(function, args, handler);
        }
        let next_depth = self.reentrancy_depth + 1;
        if next_depth > self.budget.max_reentrancy_depth {
            return Err(EmbedError::ReentrancyLimitExceeded {
                instance: target,
                depth: next_depth,
                limit: self.budget.max_reentrancy_depth,
            });
        }
        self.host
            .call_inner(target, function, args, next_depth, Some(self.budget), handler)
    }
}

/// Multi-instance embedded Slime host enforcing isolation, grants, bounds,
/// rollback-safe hot replacement, separate native trust, and unified recording.
pub struct EmbedHost {
    next_id: u64,
    instances: BTreeMap<InstanceId, InstanceSlot>,
    active_instances: BTreeSet<InstanceId>,
    native_plugins: BTreeMap<String, NativePluginSlot>,
    recording: PluginRecording,
}

impl Default for EmbedHost {
    fn default() -> Self {
        Self::new(8_192)
    }
}

impl EmbedHost {
    /// Creates an empty host retaining up to `max_record_events` call records.
    pub fn new(max_record_events: usize) -> Self {
        Self {
            next_id: 1,
            instances: BTreeMap::new(),
            active_instances: BTreeSet::new(),
            native_plugins: BTreeMap::new(),
            recording: PluginRecording::new(max_record_events),
        }
    }

    /// Loads and verifies an isolated sandboxed guest instance from MIR `module`.
    /// Native plugins are rejected here and must use [`Self::register_native_plugin`].
    pub fn load_instance(
        &mut self,
        mut module: Module,
        spec: InstanceSpec,
    ) -> Result<InstanceId, EmbedError> {
        spec.limits.validate()?;
        if matches!(spec.kind, PluginKind::Native { .. }) {
            return Err(EmbedError::NativeTrustDenied {
                reason: "native plugins cannot be loaded as sandboxed VM instances; use register_native_plugin".into(),
            });
        }
        if let Err(diags) = verify_all(&mut module) {
            return Err(EmbedError::InvalidPlugin {
                reason: format!("MIR verification failed ({} diagnostic(s)): {:?}", diags.len(), diags.first()),
            });
        }
        let id = InstanceId(self.next_id);
        self.next_id += 1;
        let state = InstanceState::fresh(&module, &spec.limits, spec.determinism);
        self.instances.insert(
            id,
            InstanceSlot {
                id,
                name: spec.name,
                generation: 1,
                module: Arc::new(module),
                limits: spec.limits,
                grants: spec.grants,
                cancel: spec.cancel,
                kind: spec.kind,
                trace_writes: spec.trace_writes,
                state,
                calls_completed: 0,
                fault_count: 0,
                total_fuel_used: 0,
                last_error: None,
            },
        );
        Ok(id)
    }

    /// Registers a verified native plugin under the separate [`NativeTrustMode`],
    /// hashing `artifact_bytes` directly before accepting the plugin.
    pub fn register_native_plugin(
        &mut self,
        name: impl Into<String>,
        func: fn(i64) -> i64,
        artifact_bytes: &[u8],
        trust: NativeTrustMode,
    ) -> Result<NativePluginSlot, EmbedError> {
        let slot = NativePluginSlot::verify_and_new(name, func, artifact_bytes, &trust)?;
        self.native_plugins.insert(slot.name.clone(), slot.clone());
        Ok(slot)
    }

    /// Invokes a registered native plugin and appends the call to the recording log,
    /// marking the recording tainted because execution crossed outside the sandbox.
    pub fn call_native_recorded(&mut self, name: &str, arg: i64) -> Result<i64, EmbedError> {
        let slot = self
            .native_plugins
            .get(name)
            .ok_or_else(|| EmbedError::NativeTrustDenied {
                reason: format!("native plugin `{name}` is not registered"),
            })?;
        let ret = slot.call_fast(arg);
        self.recording.push(
            InstanceId(0),
            1,
            0,
            CallRecordKind::NativePlugin,
            format!("native:{name}[{}]", slot.trust_label),
            vec![format!("i64:{arg}")],
            format!("ok:i64:{ret}"),
            1,
            true,
        );
        Ok(ret)
    }

    /// Returns a cloneable cooperative cancellation handle for `id`.
    pub fn cancel_token(&self, id: InstanceId) -> Result<CancelToken, EmbedError> {
        self.instances
            .get(&id)
            .map(|s| s.cancel.clone())
            .ok_or(EmbedError::InstanceNotFound(id))
    }

    /// Requests cooperative cancellation for `id`.
    pub fn cancel(&self, id: InstanceId) {
        if let Some(slot) = self.instances.get(&id) {
            slot.cancel.cancel();
        }
    }

    /// Resets the cooperative cancellation token on `id`.
    pub fn reset_cancel(&self, id: InstanceId) {
        if let Some(slot) = self.instances.get(&id) {
            slot.cancel.reset();
        }
    }

    /// Returns a read-only status snapshot of `id`.
    pub fn instance_stats(&self, id: InstanceId) -> Result<InstanceStats, EmbedError> {
        let slot = self.instances.get(&id).ok_or(EmbedError::InstanceNotFound(id))?;
        Ok(InstanceStats {
            id: slot.id,
            name: slot.name.clone(),
            generation: slot.generation,
            calls_completed: slot.calls_completed,
            fault_count: slot.fault_count,
            total_fuel_used: slot.total_fuel_used,
            reserved_bytes: slot.state.reserved_bytes,
            last_error: slot.last_error.clone(),
            tainted: slot.state.extern_c_tainted || slot.state.extern_c.is_boundary_tainted(),
            kind: slot.kind.clone(),
            virtual_clock_ns: slot.state.virtual_now_ns,
            rng_state: slot.state.rng_state,
        })
    }

    /// Read-only access to the host-wide plugin call recording.
    pub fn recording(&self) -> &PluginRecording {
        &self.recording
    }

    /// Mutable access to clear or inspect the host-wide recording.
    pub fn recording_mut(&mut self) -> &mut PluginRecording {
        &mut self.recording
    }

    /// Executes a guest function with no host capability callbacks permitted.
    pub fn call(
        &mut self,
        id: InstanceId,
        function: &str,
        args: Vec<Value>,
    ) -> Result<Value, EmbedError> {
        let mut none = NoHostHandler;
        self.call_with_handler(id, function, args, &mut none)
    }

    /// Executes a guest function with an explicit host capability handler.
    pub fn call_with_handler(
        &mut self,
        id: InstanceId,
        function: &str,
        args: Vec<Value>,
        handler: &mut dyn HostHandler,
    ) -> Result<Value, EmbedError> {
        self.call_inner(id, function, args, 0, None, handler)
    }

    fn call_inner(
        &mut self,
        id: InstanceId,
        function: &str,
        args: Vec<Value>,
        reentrancy_depth: usize,
        parent_budget: Option<&mut ExecBudget>,
        handler: &mut dyn HostHandler,
    ) -> Result<Value, EmbedError> {
        if self.active_instances.contains(&id) {
            return Err(EmbedError::InstanceBusy(id));
        }
        let mut slot = self
            .instances
            .remove(&id)
            .ok_or(EmbedError::InstanceNotFound(id))?;
        self.active_instances.insert(id);

        let fid = match slot.module.func_by_name(function) {
            Some(f) => f.id,
            None => {
                self.active_instances.remove(&id);
                self.instances.insert(id, slot);
                return Err(EmbedError::FunctionNotFound {
                    instance: id,
                    function: function.to_owned(),
                });
            }
        };

        let mut budget = match &parent_budget {
            Some(parent) => parent.child_for(&slot.limits, &slot.cancel),
            None => ExecBudget::new(&slot.limits, &slot.cancel),
        };
        let module = Arc::clone(&slot.module);
        let redacted = module.contains_secrets;
        let image = VmImage::new(&module);
        let mut vm = Vm::with_config(
            image.module(),
            VmConfig {
                max_steps: slot.state.steps.saturating_add(budget.remaining_fuel()),
                max_call_depth: slot.limits.max_call_depth,
            },
        );
        slot.state.swap_into_vm(&mut vm);
        vm.max_memory_bytes = slot.limits.max_memory_bytes;
        vm.memory_budget.set_limit(slot.limits.max_memory_bytes);

        self.recording.push(
            id,
            slot.generation,
            reentrancy_depth,
            CallRecordKind::GuestEntry,
            function,
            summarize_args(&args, redacted),
            "enter",
            0,
            false,
        );

        let res = drive_vm_call(
            self,
            id,
            slot.generation,
            &slot.grants,
            &slot.cancel,
            &mut vm,
            &mut slot.state.rng_state,
            slot.trace_writes,
            fid,
            args,
            reentrancy_depth,
            &mut budget,
            handler,
        );

        slot.state.swap_into_vm(&mut vm);
        slot.total_fuel_used = slot.total_fuel_used.saturating_add(budget.fuel_used);
        slot.fault_count = slot.fault_count.saturating_add(budget.caught_faults);
        if let Some(parent) = parent_budget {
            parent.absorb_child(&budget);
        }
        match &res {
            Ok(val) => {
                slot.calls_completed += 1;
                let ok_out = if redacted {
                    "ok:<redacted>".to_owned()
                } else {
                    format!("ok:{}", summarize_value(val))
                };
                self.recording.push(
                    id,
                    slot.generation,
                    reentrancy_depth,
                    CallRecordKind::GuestEntry,
                    function,
                    vec![],
                    ok_out,
                    budget.fuel_used,
                    slot.state.extern_c_tainted,
                );
            }
            Err(err) => {
                slot.fault_count += 1;
                slot.last_error = Some(format_error_outcome(err, redacted));
                let kind = if matches!(err, EmbedError::Cancelled { .. }) {
                    CallRecordKind::Cancel
                } else {
                    CallRecordKind::Fault
                };
                self.recording.push(
                    id,
                    slot.generation,
                    reentrancy_depth,
                    kind,
                    function,
                    vec![],
                    format_error_outcome(err, redacted),
                    budget.fuel_used,
                    slot.state.extern_c_tainted,
                );
            }
        }
        self.active_instances.remove(&id);
        self.instances.insert(id, slot);
        res
    }

    /// Atomically replaces `id`'s module only after verification, interface
    /// compatibility checks, optional custom validation, and optional staging
    /// `init_fn` all succeed. Any failure leaves the previous guest, cancel
    /// token, clock, taint, and recording intact.
    #[allow(clippy::too_many_arguments)]
    pub fn hot_replace(
        &mut self,
        id: InstanceId,
        mut new_module: Module,
        migration: StateMigration,
        validator: Option<ModuleValidator<'_>>,
        init_fn: Option<(&str, Vec<Value>)>,
        handler: &mut dyn HostHandler,
    ) -> Result<u64, EmbedError> {
        if self.active_instances.contains(&id) {
            return Err(EmbedError::InstanceBusy(id));
        }
        let (old_gen, old_mod, limits, grants, trace_writes, prev_clock, prev_rng, prev_tainted, old_globals, redacted) = {
            let slot = self
                .instances
                .get(&id)
                .ok_or(EmbedError::InstanceNotFound(id))?;
            let globals = if migration == StateMigration::PreserveMatchingGlobals {
                Some(slot.state.globals.clone())
            } else {
                None
            };
            (
                slot.generation,
                Arc::clone(&slot.module),
                slot.limits.clone(),
                slot.grants.clone(),
                slot.trace_writes,
                slot.state.virtual_now_ns,
                slot.state.rng_state,
                slot.state.extern_c_tainted || slot.state.extern_c.is_boundary_tainted(),
                globals,
                slot.module.contains_secrets,
            )
        };

        let record_rollback = |this: &mut Self, reason: String, fuel: u64| -> EmbedError {
            let logged = if redacted {
                "rollback:<redacted>".to_owned()
            } else {
                format!("rollback:{reason}")
            };
            this.recording.push(
                id,
                old_gen,
                0,
                CallRecordKind::HotReplace,
                "hot_replace",
                vec![],
                logged,
                fuel,
                prev_tainted,
            );
            EmbedError::HotReplaceFailed { instance: id, reason }
        };

        if let Err(diags) = verify_all(&mut new_module) {
            return Err(record_rollback(
                self,
                format!("MIR verify failed ({} diagnostic(s))", diags.len()),
                0,
            ));
        }
        if let Err(reason) = check_module_interface_compat(&old_mod, &new_module) {
            return Err(record_rollback(self, reason, 0));
        }
        if let Some(check) = validator {
            if let Err(reason) = check(&new_module) {
                return Err(record_rollback(self, reason, 0));
            }
        }

        let new_arc = Arc::new(new_module);
        let staging_seed = DeterminismSeed {
            virtual_clock_ns: prev_clock,
            rng_seed: prev_rng,
            input_digest: 0,
        };
        let mut staging_state = InstanceState::fresh(&new_arc, &limits, staging_seed);
        staging_state.extern_c_tainted = prev_tainted;
        if let Some(prev_globals) = old_globals {
            if let Err(reason) = staging_state.copy_matching_globals(&old_mod, &new_arc, &prev_globals) {
                return Err(record_rollback(self, reason, 0));
            }
        }

        let mut init_fuel = 0u64;
        let mut staged_recording = PluginRecording::new_staged(limits.max_record_events, id);
        if let Some((init_name, init_args)) = init_fn {
            let Some(fid) = new_arc.func_by_name(init_name).map(|f| f.id) else {
                return Err(record_rollback(
                    self,
                    format!("missing init function `{init_name}`"),
                    0,
                ));
            };
            // Isolate staging cancellation and recording so a failed update never
            // cancels v1 or leaks uncommitted generation records.
            let staging_cancel = CancelToken::new();
            let image = VmImage::new(&new_arc);
            let mut vm = Vm::with_config(
                image.module(),
                VmConfig {
                    max_steps: staging_state.steps.saturating_add(limits.max_fuel),
                    max_call_depth: limits.max_call_depth,
                },
            );
            staging_state.swap_into_vm(&mut vm);
            vm.max_memory_bytes = limits.max_memory_bytes;
            vm.memory_budget.set_limit(limits.max_memory_bytes);
            let mut budget = ExecBudget::new(&limits, &staging_cancel);
            let saved_recording = std::mem::replace(&mut self.recording, staged_recording);
            self.active_instances.insert(id);
            let init_res = drive_vm_call(
                self,
                id,
                old_gen + 1,
                &grants,
                &staging_cancel,
                &mut vm,
                &mut staging_state.rng_state,
                trace_writes,
                fid,
                init_args,
                0,
                &mut budget,
                handler,
            );
            self.active_instances.remove(&id);
            staged_recording = std::mem::replace(&mut self.recording, saved_recording);
            staging_state.swap_into_vm(&mut vm);
            init_fuel = budget.fuel_used;
            if let Some(slot) = self.instances.get_mut(&id) {
                slot.total_fuel_used = slot.total_fuel_used.saturating_add(init_fuel);
            }
            if let Err(err) = init_res {
                self.recording.absorb_excluding(staged_recording, Some(id));
                return Err(record_rollback(
                    self,
                    format!("init failed: {}", format_error_outcome(&err, redacted || new_arc.contains_secrets)),
                    init_fuel,
                ));
            }
        }

        let slot = self
            .instances
            .get_mut(&id)
            .ok_or(EmbedError::InstanceNotFound(id))?;
        staging_state.extern_c_tainted |= slot.state.extern_c_tainted;
        slot.module = new_arc;
        slot.state = staging_state;
        slot.generation += 1;
        slot.last_error = None;
        let new_gen = slot.generation;
        self.recording.absorb(staged_recording);
        self.recording.push(
            id,
            new_gen,
            0,
            CallRecordKind::HotReplace,
            "hot_replace",
            vec![format!("from:g{old_gen}")],
            format!("committed:g{new_gen}"),
            init_fuel,
            prev_tainted,
        );
        Ok(new_gen)
    }
}

fn format_error_outcome(err: &EmbedError, redacted: bool) -> String {
    if redacted {
        "<redacted>".to_owned()
    } else {
        err.to_string()
    }
}

fn check_module_interface_compat(old_mod: &Module, new_mod: &Module) -> Result<(), String> {
    for old_fn in old_mod.functions.iter().filter(|f| f.is_pub) {
        let Some(new_fn) = new_mod.func_by_name(&old_fn.name) else {
            return Err(format!("missing public export `{}`", old_fn.name));
        };
        if !new_fn.is_pub {
            return Err(format!("export `{}` is no longer public", old_fn.name));
        }
        if old_fn.param_count != new_fn.param_count {
            return Err(format!(
                "export `{}` param_count changed ({} -> {})",
                old_fn.name, old_fn.param_count, new_fn.param_count
            ));
        }
        for i in 0..old_fn.param_count {
            if old_fn.locals.get(i).map(|l| &l.ty) != new_fn.locals.get(i).map(|l| &l.ty) {
                return Err(format!(
                    "export `{}` param {i} type changed",
                    old_fn.name
                ));
            }
        }
        if old_fn.ret_ty != new_fn.ret_ty {
            return Err(format!(
                "export `{}` return type changed ({:?} -> {:?})",
                old_fn.name, old_fn.ret_ty, new_fn.ret_ty
            ));
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn drive_vm_call(
    host: &mut EmbedHost,
    instance: InstanceId,
    generation: u64,
    grants: &[CapabilityGrant],
    cancel: &CancelToken,
    vm: &mut Vm<'_>,
    rng_state: &mut u64,
    trace_writes: bool,
    func_id: slime_mir::FuncId,
    args: Vec<Value>,
    reentrancy_depth: usize,
    budget: &mut ExecBudget,
    handler: &mut dyn HostHandler,
) -> Result<Value, EmbedError> {
    let base_depth = vm.frames.len();
    if base_depth == 0 {
        vm.last_trap = None;
        if let Some(trace) = &mut vm.collection_trace {
            trace.pending = None;
            trace.cleanup_start = None;
        }
    }
    let first_temp = vm.next_temp_id;
    vm.push_frame(func_id, args, None, slime_mir::BlockId(0), true, Span::synthetic())
        .map_err(|e| map_vm_error(instance, vm, budget, e))?;

    let result = step_loop(
        host,
        instance,
        generation,
        grants,
        cancel,
        vm,
        rng_state,
        trace_writes,
        base_depth,
        reentrancy_depth,
        budget,
        handler,
    );
    if result.is_err() {
        let mut null_caps = NullCapabilities;
        let mut no_trace: Option<&mut dyn WriteTraceHook> = None;
        if base_depth == 0 {
            let (code, sp, msg) = match &result {
                Err(EmbedError::GuestTrap {
                    code,
                    span,
                    message,
                    ..
                }) => (*code, *span, message.clone()),
                Err(EmbedError::MemoryExhausted { .. }) => {
                    (TrapCode::OutOfMemory, Span::synthetic(), "memory limit exceeded".into())
                }
                Err(EmbedError::CapabilityDenied { cap, method, .. }) => (
                    TrapCode::MissingCapability,
                    Span::synthetic(),
                    format!("undeclared capability {cap}.{method}"),
                ),
                _ => (TrapCode::Panic, Span::synthetic(), "host abort".into()),
            };
            vm.unwind_task_locks_with_poison(vm.task_id, Some((code, sp, msg)));
        }
        // Strictly bound user `Drop` cleanups so a looping destructor cannot hang the host.
        let prev_max_steps = vm.config.max_steps;
        let cleanup_budget = if budget.is_cancelled() {
            CLEANUP_MAX_STEPS
        } else {
            budget.remaining_fuel().min(CLEANUP_MAX_STEPS)
        };
        let steps_before = vm.steps;
        vm.config.max_steps = steps_before.saturating_add(cleanup_budget);
        vm.run_call_cleanups_down_to(base_depth, &mut null_caps, &mut no_trace);
        budget.fuel_used = budget.fuel_used.saturating_add(vm.steps.saturating_sub(steps_before));
        vm.config.max_steps = prev_max_steps;
        vm.frames.truncate(base_depth);
        vm.temp_cells.retain(|&id, _| id < first_temp);
    }
    result
}

#[allow(clippy::too_many_arguments)]
fn step_loop(
    host: &mut EmbedHost,
    instance: InstanceId,
    generation: u64,
    grants: &[CapabilityGrant],
    cancel: &CancelToken,
    vm: &mut Vm<'_>,
    rng_state: &mut u64,
    trace_writes: bool,
    target_depth: usize,
    reentrancy_depth: usize,
    budget: &mut ExecBudget,
    handler: &mut dyn HostHandler,
) -> Result<Value, EmbedError> {
    let redacted = vm.module.contains_secrets;
    loop {
        budget.consume_step(instance)?;
        vm.steps = vm.steps.saturating_add(1);
        vm.config.max_steps = vm.steps.saturating_add(budget.remaining_fuel());

        let cur_depth = vm.frames.len();
        if cur_depth <= target_depth {
            return Ok(Value::Unit);
        }
        let frame_idx = cur_depth - 1;
        let (func_id, block_id, stmt_idx) = {
            let fr = &vm.frames[frame_idx];
            (fr.func_id, fr.block, fr.stmt_idx)
        };
        let func = &vm.module.functions[func_id.index()];
        let block = &func.blocks[block_id.index()];
        if stmt_idx < block.stmts.len() {
            let stmt = block.stmts[stmt_idx].clone();
            vm.frames[frame_idx].stmt_idx += 1;
            if let Statement::CapabilityCall {
                cap,
                method,
                args,
                dst,
                span,
            } = stmt
            {
                handle_capability_call(
                    host,
                    instance,
                    generation,
                    grants,
                    cancel,
                    vm,
                    rng_state,
                    trace_writes,
                    frame_idx,
                    cap,
                    method,
                    args,
                    dst,
                    span,
                    reentrancy_depth,
                    budget,
                    handler,
                )?;
                continue;
            }
            let mut array_charge = 0u64;
            if let Statement::Assign {
                rvalue:
                    Rvalue::Aggregate {
                        kind: AggregateKind::Array(elem_ty),
                        operands,
                    },
                ..
            } = &stmt
            {
                if vm.memory_budget.is_active() && !operands.is_empty() {
                    let elem_bytes = Vm::vm_type_bytes_in(vm.module, elem_ty, 0).max(8);
                    let approx = slime_mir::checked_alloc_bytes(operands.len() as u64, elem_bytes)
                        .map_err(|err| {
                            let trap = vm.alloc_error_to_trap(err, stmt.span());
                            map_vm_error(instance, vm, budget, trap)
                        })?;
                    vm.charge_memory(approx, stmt.span())
                        .map_err(|err| map_vm_error(instance, vm, budget, err))?;
                    array_charge = approx;
                }
            }
            let prev_stdout_len = vm.stdout.len();
            let mut null_caps = NullCapabilities;
            let mut hook = RecordingTraceHook {
                recording: &mut host.recording,
                instance,
                generation,
                reentrancy_depth,
                redacted,
                trace_writes,
            };
            let mut tracer: Option<&mut dyn WriteTraceHook> = Some(&mut hook);
            match vm.exec_stmt(frame_idx, &stmt, &mut null_caps, &mut tracer) {
                Ok(None) => {
                    if vm.stdout.len() > prev_stdout_len {
                        let delta = (vm.stdout.len() - prev_stdout_len) as u64;
                        if let Err(err) = vm.charge_memory(delta, Span::synthetic()) {
                            if array_charge > 0 {
                                vm.release_memory(array_charge);
                            }
                            vm.stdout.truncate(prev_stdout_len);
                            return Err(map_vm_error(instance, vm, budget, err));
                        }
                    }
                }
                Ok(Some(_req)) => {
                    if array_charge > 0 {
                        vm.release_memory(array_charge);
                    }
                    return Err(EmbedError::GuestTrap {
                        instance,
                        code: TrapCode::MissingCapability,
                        message: "parking wait rejected inside embedded host step loop".into(),
                        span: stmt.span(),
                    });
                }
                Err(err) => {
                    if array_charge > 0 {
                        vm.release_memory(array_charge);
                    }
                    vm.capture_missing_trap(&err);
                    return Err(map_vm_error(instance, vm, budget, err));
                }
            }
        } else {
            let term = block.terminator.clone();
            let mut null_caps = NullCapabilities;
            let mut hook = RecordingTraceHook {
                recording: &mut host.recording,
                instance,
                generation,
                reentrancy_depth,
                redacted,
                trace_writes,
            };
            let mut tracer: Option<&mut dyn WriteTraceHook> = Some(&mut hook);
            match vm.exec_term(frame_idx, &term, &mut null_caps, &mut tracer) {
                Ok(StepOutcome::Continue) => {}
                Ok(StepOutcome::Parked(_req)) => {
                    return Err(EmbedError::GuestTrap {
                        instance,
                        code: TrapCode::MissingCapability,
                        message: "parking wait rejected inside embedded host step loop".into(),
                        span: term.span(),
                    });
                }
                Ok(StepOutcome::Returned(ret_val)) => {
                    if let Some(guard) = vm.maybe_pop_lock_guard(vm.frames.len()) {
                        let caller_idx = vm.frames.len() - 1;
                        vm.release_lock_guard(guard.clone());
                        if let Some(d) = guard.caller_dst() {
                            vm.write_place(caller_idx, &d, ret_val, guard.span, &mut tracer)
                                .map_err(|e| map_vm_error(instance, vm, budget, e))?;
                        }
                        vm.frames[caller_idx].block = guard.caller_next;
                        vm.frames[caller_idx].stmt_idx = 0;
                        continue;
                    }
                    if vm.frames.len() == target_depth {
                        return Ok(ret_val);
                    }
                }
                Err(err) => {
                    vm.capture_missing_trap(&err);
                    return Err(map_vm_error(instance, vm, budget, err));
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_capability_call(
    host: &mut EmbedHost,
    instance: InstanceId,
    generation: u64,
    grants: &[CapabilityGrant],
    cancel: &CancelToken,
    vm: &mut Vm<'_>,
    rng_state: &mut u64,
    trace_writes: bool,
    frame_idx: usize,
    cap: String,
    method: String,
    args: Vec<slime_mir::Operand>,
    dst: Option<Place>,
    span: Span,
    reentrancy_depth: usize,
    budget: &mut ExecBudget,
    handler: &mut dyn HostHandler,
) -> Result<(), EmbedError> {
    let redacted = vm.module.contains_secrets;

    // Enforce explicit grant allowlist BEFORE evaluating or copying slice arguments.
    let allowed = grants.iter().any(|g| g.allows(&cap, &method));
    if !allowed {
        host.recording.push(
            instance,
            generation,
            reentrancy_depth,
            CallRecordKind::CapabilityDenied,
            format!("{cap}.{method}"),
            vec![],
            "denied:MISSING_CAPABILITY",
            budget.fuel_used,
            false,
        );
        let _ = vm.record_trap(
            TrapCode::MissingCapability,
            TrapOperandKind::None,
            0,
            0,
            &format!("undeclared capability `{cap}.{method}`"),
            span,
        );
        return Err(EmbedError::CapabilityDenied {
            instance,
            cap,
            method,
        });
    }

    if budget.host_calls_used >= budget.host_calls_limit {
        return Err(EmbedError::HostCallLimitExceeded {
            instance,
            used: budget.host_calls_used,
            limit: budget.host_calls_limit,
        });
    }
    budget.host_calls_used += 1;

    let mut eval_args = Vec::with_capacity(args.len());
    for a in &args {
        eval_args.push(
            vm.eval_operand(frame_idx, a, span)
                .map_err(|e| map_vm_error(instance, vm, budget, e))?,
        );
    }
    let slice_target = if (cap == "Fs" && method == "file_read")
        || (cap == "Net" && method == "tcpstream_read")
        || (cap == "Tls" && method == "tlsstream_read")
    {
        match eval_args.get(1) {
            Some(Value::Slice { target, start, len }) => Some((target.clone(), *start, *len)),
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
                    let bytes = vm
                        .read_str_bytes(v, span)
                        .map_err(|e| map_vm_error(instance, vm, budget, e))?;
                    norm_args.push(Value::Array(
                        bytes.into_iter().map(|b| Value::U32(u32::from(b))).collect(),
                    ));
                }
                _ => norm_args.push(v.clone()),
            }
        }
        (method.as_str(), norm_args)
    };

    let call_res = {
        let mut ctx = HostCallCtx {
            host,
            current_id: instance,
            current_generation: generation,
            current_grants: grants,
            current_cancel: cancel,
            current_vm: vm,
            current_rng: rng_state,
            current_trace_writes: trace_writes,
            reentrancy_depth,
            budget,
        };
        handler.handle(&cap, call_method, &call_args, &mut ctx)
    };

    let outcome_str = match &call_res {
        Ok(v) if redacted => {
            let _ = v;
            "ok:<redacted>".to_owned()
        }
        Ok(v) => format!("ok:{}", summarize_value(v)),
        Err(err) => format!("err:{}", format_error_outcome(err, redacted)),
    };
    host.recording.push(
        instance,
        generation,
        reentrancy_depth,
        CallRecordKind::Capability,
        format!("{cap}.{method}"),
        summarize_args(&call_args, redacted),
        outcome_str,
        budget.fuel_used,
        false,
    );

    let mut res = call_res.map_err(|err| {
        if let EmbedError::GuestTrap {
            code,
            ref message,
            span: esp,
            ..
        } = err
        {
            let _ = vm.record_trap(code, TrapOperandKind::None, 0, 0, message, esp);
        }
        err
    })?;

    if let Some((target, start, cap_len)) = slice_target {
        if let Value::Enum {
            id,
            variant: 0,
            ref payload,
        } = res
        {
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
            vm.mutate_target(&target, span, |root, steps| {
                let base = step_mut(root, steps, span)?;
                match base {
                    Value::Table(tbl) => {
                        for (i, &b) in bytes[..n].iter().enumerate() {
                            if let Err(code) = tbl.write_row(start + i, Value::U32(u32::from(b))) {
                                return Err(VmError::Trap {
                                    code,
                                    message: "read buffer write failed".into(),
                                    span,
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
            })
            .map_err(|e| map_vm_error(instance, vm, budget, e))?;
            res = Value::Enum {
                id,
                variant: 0,
                payload: vec![Value::U64(n as u64)],
            };
        }
    }

    if let Some(d) = dst {
        let func = &vm.module.functions[vm.frames[frame_idx].func_id.index()];
        if let Ok((dst_ty, _)) = slime_mir::place_type(vm.module, func, &d) {
            normalize_cap_value(vm.module, &dst_ty, &mut res);
        }
        let mut hook = RecordingTraceHook {
            recording: &mut host.recording,
            instance,
            generation,
            reentrancy_depth,
            redacted,
            trace_writes,
        };
        let mut tracer: Option<&mut dyn WriteTraceHook> = Some(&mut hook);
        vm.write_place(frame_idx, &d, res, span, &mut tracer)
            .map_err(|e| map_vm_error(instance, vm, budget, e))?;
    }
    Ok(())
}

fn map_vm_error(
    instance: InstanceId,
    vm: &Vm<'_>,
    budget: &ExecBudget,
    err: VmError,
) -> EmbedError {
    match err {
        VmError::Trap {
            code: TrapCode::OutOfMemory,
            message,
            span,
        } => {
            let is_oom = vm
                .last_trap()
                .is_some_and(|d| d.operand_kind == TrapOperandKind::Oom)
                || message.contains("memory budget");
            if is_oom {
                EmbedError::MemoryExhausted {
                    instance,
                    used: vm.reserved_bytes(),
                    limit: budget.max_memory_bytes,
                }
            } else {
                EmbedError::GuestTrap {
                    instance,
                    code: TrapCode::OutOfMemory,
                    message,
                    span,
                }
            }
        }
        VmError::Trap {
            code,
            message,
            span,
        } => EmbedError::GuestTrap {
            instance,
            code,
            message,
            span,
        },
        VmError::Runtime(msg) => EmbedError::Runtime(msg),
    }
}
