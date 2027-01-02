//! Tiered VM -> Cranelift JIT execution engine with parallel multi-core
//! compilation, content-addressed code caching, and mid-loop On-Stack
//! Replacement (OSR).
//!
//! Execution starts immediately inside `slime_vm::Vm` (zero eager Cranelift
//! compilation), compiles hot functions and reachable callees across worker
//! threads, reuses finalized code bundles through [`ContentCodeCache`], and
//! transfers live frames into native Cranelift loop headers once a backedge
//! crosses `osr_threshold`. Setting [`TieredOptions::oracle_mode`] preserves
//! pure VM oracle execution without installing JIT code.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use cranelift_codegen::isa::OwnedTargetIsa;
use cranelift_frontend::FunctionBuilderContext;
use slime_mir::{
    BlockId, FuncId, FuncSig, Function, Module, Operand, Rvalue, Span, Statement, Terminator,
    TrapCode, Type,
};
use slime_vm::tiered_hook::{PendingTierCall, TierEvent};
use slime_vm::{
    CapabilityProvider, NullCapabilities, Value, Vm, VmConfig, VmError, VmImage, VmImageCache,
    VmTrapDetail,
};

use crate::cache::{
    apply_cached_types, direct_callees, function_content_hash, normalize_interned_types,
    CachedCodeEntry, ContentCodeCache,
};
use crate::layout::{encode_direct_arg, is_direct_arg_type, type_size_abi, unmarshal_value};
use crate::lower::RuntimeImports;
use crate::runtime::JitHostState;
use crate::session::{
    build_host_isa, finalize_jit_trap, new_jit_module, verify_module_with_mode_reusing,
    CraneliftError, JitOptions, SwapReport,
};
use crate::shadow::JIT_VERIFY_TRAP_CODE;
use crate::trampoline::{
    call_dispatch, read_trap_capture, with_scoped_host, AlignedBuf, DispatchTable, PinnedCodeGen,
    TrapCapture,
};

/// Execution policy for [`TieredSession`].
#[derive(Clone, Debug)]
pub struct TieredOptions {
    /// Number of VM calls before compiling a callee to native Cranelift code (`0` disables call tiering).
    pub call_threshold: u64,
    /// Number of loop backedges before compiling an OSR entry for a hot loop (`0` disables OSR).
    pub osr_threshold: u64,
    /// Maximum worker threads used to compile reachable function batches in parallel.
    pub compile_threads: usize,
    /// Cranelift codegen and verification settings.
    pub jit_options: JitOptions,
    /// Shared content-addressed cache of finalized code bundles.
    pub cache: Arc<ContentCodeCache>,
    /// When `true`, execute strictly in the reference VM oracle without compiling JIT code.
    pub oracle_mode: bool,
    /// VM step limit applied to interpreted prefixes (`0` disables the step limit).
    pub max_steps: u64,
}

impl Default for TieredOptions {
    fn default() -> Self {
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        Self {
            call_threshold: 8,
            osr_threshold: 32,
            compile_threads: cores,
            jit_options: JitOptions::default(),
            cache: Arc::new(ContentCodeCache::default()),
            oracle_mode: false,
            max_steps: 100_000_000,
        }
    }
}

/// Telemetry recorded across tiered calls and OSR switches.
#[derive(Clone, Debug, Default)]
pub struct TieredStats {
    /// Top-level calls executed directly via VM (including oracle mode).
    pub vm_calls: u64,
    /// Invocations dispatched into compiled Cranelift machine code.
    pub jit_calls: u64,
    /// Mid-loop switches from an active VM frame into a compiled OSR entry.
    pub osr_entries: u64,
    /// Functions compiled on Cranelift misses in this session.
    pub compiled_functions: u64,
    /// Lookups served from [`ContentCodeCache`] without Cranelift compilation.
    pub cache_hits: u64,
    /// Worker count used by the parallel compiler.
    pub compile_threads: usize,
    /// Wall time from session creation to the first executed invocation return.
    pub first_start_time: Option<Duration>,
    /// Current hot-swap generation.
    pub generation: u64,
}

struct OsrEntry {
    dispatch: DispatchTable,
    modules: Vec<Arc<PinnedCodeGen>>,
}

/// Tiered VM -> Cranelift JIT execution session supporting instant startup,
/// parallel multi-core compilation, content-addressed code reuse, mid-loop OSR,
/// and live single-function hot-swapping.
pub struct TieredSession {
    options: TieredOptions,
    isa: OwnedTargetIsa,
    module: Arc<Module>,
    vm_cache: VmImageCache,
    dispatch: DispatchTable,
    modules: Vec<Arc<PinnedCodeGen>>,
    slot_owners: Vec<Option<usize>>,
    osr_entries: HashMap<(FuncId, BlockId, Vec<bool>), OsrEntry>,
    host: JitHostState,
    call_counts: Vec<u64>,
    loop_counts: HashMap<(FuncId, BlockId), u64>,
    osr_blocked: HashSet<(FuncId, BlockId)>,
    ineligible: Vec<bool>,
    fast_eligible: Vec<Option<bool>>,
    stdout: String,
    stats: TieredStats,
    created_at: Instant,
}

impl TieredSession {
    /// Creates an instant-start session from an already-verified MIR module.
    /// Zero Cranelift compilation happens during startup.
    pub fn new_verified(module: Module, options: TieredOptions) -> Result<Self, CraneliftError> {
        let created_at = Instant::now();
        let isa = build_host_isa(&options.jit_options)?;
        let vm_cache = VmImageCache::new(&module);
        let func_count = module.functions.len();
        let module_arc = Arc::new(module);
        let host = JitHostState::new_with_verify(
            Arc::clone(&module_arc),
            options.jit_options.verify_memory,
        )
        .map_err(CraneliftError::Compile)?;
        let compile_threads = options.compile_threads.max(1);
        Ok(Self {
            options,
            isa,
            module: module_arc,
            vm_cache,
            dispatch: DispatchTable::new(func_count),
            modules: Vec::new(),
            slot_owners: vec![None; func_count],
            osr_entries: HashMap::new(),
            host,
            call_counts: vec![0; func_count],
            loop_counts: HashMap::new(),
            osr_blocked: HashSet::new(),
            ineligible: vec![false; func_count],
            fast_eligible: vec![None; func_count],
            stdout: String::new(),
            stats: TieredStats {
                compile_threads,
                ..TieredStats::default()
            },
            created_at,
        })
    }

    /// Verifies `module` according to `options.jit_options.verify_mode` and
    /// initializes an instant-start tiered session.
    pub fn new_checked(mut module: Module, options: TieredOptions) -> Result<Self, CraneliftError> {
        verify_module_with_mode_reusing(&mut module, options.jit_options.verify_mode, &[])?;
        Self::new_verified(module, options)
    }

    /// Returns the active verified module.
    pub fn module(&self) -> &Module {
        &self.module
    }

    /// Returns current tiered execution statistics.
    pub fn stats(&self) -> &TieredStats {
        &self.stats
    }

    /// Returns the shared content-addressed code cache.
    pub fn content_cache(&self) -> &Arc<ContentCodeCache> {
        &self.options.cache
    }

    /// Drains stdout captured during the most recent tiered call.
    pub fn take_stdout(&mut self) -> String {
        std::mem::take(&mut self.stdout)
    }

    /// Returns whether `func_id` already has compiled native code installed.
    pub fn is_compiled(&self, func_id: FuncId) -> bool {
        self.dispatch.load(func_id) != 0
    }

    /// Returns the number of currently installed compiled functions.
    pub fn compiled_count(&self) -> usize {
        self.slot_owners.iter().filter(|s| s.is_some()).count()
    }

    /// Explicitly drops all compiled slots and OSR entries for this session.
    pub fn invalidate_all(&mut self) {
        let count = self.module.functions.len();
        self.dispatch = DispatchTable::new(count);
        self.modules.clear();
        self.slot_owners.fill(None);
        self.osr_entries.clear();
        self.call_counts.fill(0);
        self.loop_counts.clear();
        self.osr_blocked.clear();
        self.ineligible.fill(false);
        self.fast_eligible.fill(None);
    }

    /// Explicitly compiles `func_id` and its reachable callees in parallel across
    /// `options.compile_threads`, reusing hits from [`ContentCodeCache`].
    pub fn compile_reachable(&mut self, root: FuncId) -> Result<usize, CraneliftError> {
        let targets = self.collect_uncompiled_reachable(root);
        if targets.is_empty() {
            return Ok(0);
        }
        self.compile_batch(&targets)
    }

    /// Calls a function by name using `NullCapabilities`.
    pub fn call_by_name(&mut self, name: &str, args: Vec<Value>) -> Result<Value, VmError> {
        let mut caps = NullCapabilities;
        self.call_by_name_with_caps(name, args, &mut caps)
    }

    /// Calls a function by name with a custom capability provider.
    pub fn call_by_name_with_caps(
        &mut self,
        name: &str,
        args: Vec<Value>,
        caps: &mut dyn CapabilityProvider,
    ) -> Result<Value, VmError> {
        let fid = self
            .module
            .func_by_name(name)
            .map(|f| f.id)
            .ok_or_else(|| VmError::Runtime(format!("function `{name}` not found")))?;
        self.call(fid, args, caps)
    }

    /// Executes `func_id`, starting in the VM and switching to Cranelift JIT on
    /// hot calls and hot loop backedges unless `oracle_mode` is enabled.
    ///
    /// Each top-level call starts with fresh globals initialized from
    /// `module.globals`, matching `VmImage::instantiate` and `JitImage::instantiate`.
    pub fn call(
        &mut self,
        func_id: FuncId,
        args: Vec<Value>,
        caps: &mut dyn CapabilityProvider,
    ) -> Result<Value, VmError> {
        self.stdout.clear();
        if !self.options.oracle_mode && self.is_compiled(func_id) {
            let eligible = match self.fast_eligible.get(func_id.index()).copied().flatten() {
                Some(v) => v,
                None => {
                    let v = self.compute_call_transferable(func_id);
                    if let Some(slot) = self.fast_eligible.get_mut(func_id.index()) {
                        *slot = Some(v);
                    }
                    v
                }
            };
            if eligible {
                self.stats.jit_calls += 1;
                let remaining = self.options.jit_options.max_call_depth;
                let res = self.run_jit_call_isolated(func_id, &args, remaining, caps);
                self.record_first_start();
                return res;
            }
        }

        let module = Arc::clone(&self.module);
        let vm_cache = self.vm_cache.clone();
        let image = VmImage::from_cache(&module, &vm_cache);
        let mut vm = image.instantiate();
        vm.config = VmConfig {
            max_steps: if self.options.max_steps == 0 {
                u64::MAX
            } else {
                self.options.max_steps
            },
            max_call_depth: self.options.jit_options.max_call_depth as usize,
        };

        if self.options.oracle_mode {
            self.stats.vm_calls += 1;
            let res = vm.call(func_id, args, caps, None);
            self.stdout = vm.take_stdout();
            self.record_first_start();
            return res;
        }

        // Count top-level invocations too so hot entry points tier up to JIT.
        let top_count = self
            .call_counts
            .get_mut(func_id.index())
            .map(|c| {
                *c += 1;
                *c
            })
            .unwrap_or(0);
        if !self.is_compiled(func_id)
            && self.options.call_threshold > 0
            && top_count >= self.options.call_threshold
            && self.can_transfer_call(&vm, func_id, &args)
            && self.compile_reachable(func_id).is_err()
        {
            if let Some(slot) = self.ineligible.get_mut(func_id.index()) {
                *slot = true;
            }
        }

        // Fast path: already-compiled eligible top-level call goes straight to JIT.
        if self.is_compiled(func_id) && self.can_transfer_call(&vm, func_id, &args) {
            self.stats.jit_calls += 1;
            let remaining = vm.config.max_call_depth;
            let res = self.run_jit_call_synced(&mut vm, func_id, &args, remaining, caps);
            self.stdout = vm.take_stdout();
            self.record_first_start();
            return res;
        }

        let target_depth = vm.begin_tiered_call(func_id, args)?;
        let mut tracer = None;
        let res = loop {
            let event = match vm.run_tiered_step(
                target_depth,
                caps,
                &mut tracer,
                &mut self.call_counts,
                &mut self.loop_counts,
                self.options.call_threshold,
                self.options.osr_threshold,
                |fid| self.dispatch.load(fid) != 0,
            ) {
                Ok(ev) => ev,
                Err(err) => break Err(err),
            };
            match event {
                TierEvent::Returned(val) => {
                    self.stats.vm_calls += 1;
                    break Ok(val);
                }
                TierEvent::CallReady {
                    func_id: callee,
                    args: call_args,
                    dst,
                    next_block,
                    span,
                    remaining_depth,
                } => {
                    let pending = PendingTierCall {
                        dst,
                        next_block,
                        span,
                    };
                    if !self.is_compiled(callee)
                        && self.can_transfer_call(&vm, callee, &call_args)
                        && self.compile_reachable(callee).is_err()
                    {
                        if let Some(slot) = self.ineligible.get_mut(callee.index()) {
                            *slot = true;
                        }
                    }
                    if self.is_compiled(callee) && self.can_transfer_call(&vm, callee, &call_args) {
                        self.stats.jit_calls += 1;
                        match self.run_jit_call_synced(
                            &mut vm,
                            callee,
                            &call_args,
                            remaining_depth,
                            caps,
                        ) {
                            Ok(val) => {
                                if let Err(e) = vm.complete_call_from_jit(pending, val, &mut tracer)
                                {
                                    break Err(e);
                                }
                            }
                            Err(err) => break Err(err),
                        }
                    } else if let Err(e) = vm.fallback_push_call(callee, call_args, pending) {
                        break Err(e);
                    }
                }
                TierEvent::LoopHot {
                    func_id: osr_fid,
                    header,
                    remaining_depth,
                } => {
                    let Some(snap) = vm.snapshot_top_frame_for_osr() else {
                        continue;
                    };
                    if self.osr_blocked.contains(&(osr_fid, header)) || !self.can_osr_frame(&vm, &snap) {
                        self.osr_blocked.insert((osr_fid, header));
                        self.loop_counts.remove(&(osr_fid, header));
                        continue;
                    }
                    match self.run_osr_synced(&mut vm, &snap, remaining_depth, caps) {
                        Ok(ret_val) => {
                            match vm.complete_top_frame_from_osr(target_depth, ret_val, &mut tracer)
                            {
                                Ok(Some(done)) => break Ok(done),
                                Ok(None) => continue,
                                Err(e) => break Err(e),
                            }
                        }
                        Err(OsrFailure::Trap(err)) => break Err(err),
                        Err(OsrFailure::Declined) => {
                            self.osr_blocked.insert((osr_fid, header));
                            self.loop_counts.remove(&(osr_fid, header));
                        }
                    }
                }
            }
        };
        self.stdout = vm.take_stdout();
        self.record_first_start();
        res
    }

    /// Hot-swaps a single function using incremental per-function verification,
    /// invalidating only its dispatch slot and OSR entries.
    pub fn hot_swap_function(&mut self, mut candidate: Function) -> Result<SwapReport, CraneliftError> {
        let total_start = Instant::now();
        let verify_start = Instant::now();
        let fid = candidate.id;
        let existing = self
            .module
            .functions
            .get(fid.index())
            .ok_or_else(|| CraneliftError::FunctionNotFound(format!("{fid:?}")))?;
        if existing.name != candidate.name {
            return Err(CraneliftError::FunctionNotFound(format!(
                "id {fid:?} belongs to `{}`, not `{}`",
                existing.name, candidate.name
            )));
        }
        let expected_sig = self
            .module
            .func_sig(fid)
            .ok_or_else(|| CraneliftError::FunctionNotFound(format!("{fid:?}")))?;
        candidate.id = fid;
        let found_sig = FuncSig {
            params: candidate
                .locals
                .iter()
                .take(candidate.param_count)
                .map(|l| l.ty.clone())
                .collect(),
            ret: candidate.ret_ty.clone(),
        };
        if expected_sig != found_sig {
            return Err(CraneliftError::SignatureMismatch {
                func_name: candidate.name,
                expected: format!("{expected_sig:?}"),
                found: format!("{found_sig:?}"),
            });
        }
        let mut next = (*self.module).clone();
        next.functions[fid.index()] = candidate;
        let reused: Vec<FuncId> = (0..next.functions.len())
            .filter(|&i| i != fid.index())
            .map(|i| FuncId(i as u32))
            .collect();
        verify_module_with_mode_reusing(&mut next, self.options.jit_options.verify_mode, &reused)?;
        let verify_time = verify_start.elapsed();
        let func_name = next.functions[fid.index()].name.clone();

        // Stage compilation against `next` before mutating session state so any
        // compilation error leaves the active module, dispatch slots, and caches intact.
        let compile_start = Instant::now();
        let was_compiled = self.dispatch.load(fid) != 0;
        let staged = if was_compiled {
            Some(self.compile_one_for_module(&next, fid)?)
        } else {
            None
        };
        let compile_time = compile_start.elapsed();
        let swap_start = Instant::now();
        let next_arc = Arc::new(next);
        self.module = Arc::clone(&next_arc);
        self.host.module = next_arc;
        self.vm_cache = VmImageCache::new(&self.module);
        self.osr_entries.retain(|(id, _, _), _| *id != fid);
        self.loop_counts.retain(|(id, _), _| *id != fid);
        self.osr_blocked.retain(|(id, _)| *id != fid);
        self.ineligible[fid.index()] = false;
        self.fast_eligible.fill(None);
        let reused_code = if let Some((pinned, code_ptr, cache_hit)) = staged {
            let owner_idx = push_dedup(&mut self.modules, pinned);
            self.slot_owners[fid.index()] = Some(owner_idx);
            self.dispatch.store(fid, code_ptr as *const u8);
            if cache_hit {
                self.stats.cache_hits += 1;
            } else {
                self.stats.compiled_functions += 1;
            }
            cache_hit
        } else {
            self.dispatch.store(fid, std::ptr::null());
            self.slot_owners[fid.index()] = None;
            false
        };
        self.stats.generation += 1;
        Ok(SwapReport {
            func_id: fid,
            func_name,
            generation: self.stats.generation,
            verify_time,
            reused_code,
            compile_time,
            swap_time: swap_start.elapsed(),
            total_time: total_start.elapsed(),
        })
    }

    fn record_first_start(&mut self) {
        if self.stats.first_start_time.is_none() {
            self.stats.first_start_time = Some(self.created_at.elapsed());
        }
    }

    fn can_transfer_type(&self, ty: &Type, seen: &mut HashSet<Type>) -> bool {
        if !seen.insert(ty.clone()) {
            return true;
        }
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
            | Type::Mat4 => true,
            Type::Array(inner, _) => self.can_transfer_type(inner, seen),
            Type::Tuple(items) => items.iter().all(|t| self.can_transfer_type(t, seen)),
            Type::Struct(sid) => {
                if self.module.shared_structs.contains_key(sid)
                    || self.module.owned_structs.contains(sid)
                    || self.module.view_structs.contains(sid)
                    || self.module.linear_structs.contains(sid)
                    || self.module.fat_ptr_structs.contains_key(sid)
                {
                    return false;
                }
                self.module.structs.get(sid.index()).is_some_and(|def| {
                    !def.is_world && def.fields.iter().all(|f| self.can_transfer_type(&f.ty, seen))
                })
            }
            Type::Enum(eid) => {
                if self.module.linear_enums.contains(eid) {
                    return false;
                }
                self.module.enums.get(eid.index()).is_some_and(|def| {
                    def.variants
                        .iter()
                        .all(|v| v.payload.iter().all(|p| self.can_transfer_type(p, seen)))
                })
            }
            _ => false,
        }
    }

    fn globals_transferable(&self) -> bool {
        let mut seen = HashSet::new();
        self.module
            .globals
            .iter()
            .all(|g| self.can_transfer_type(&g.ty, &mut seen))
    }

    fn reachable_graph_jit_safe(&self, root: FuncId) -> bool {
        if !self.module.extern_fns.is_empty() {
            return false;
        }
        let mut seen = HashSet::new();
        let mut queue = VecDeque::new();
        queue.push_back(root);
        while let Some(fid) = queue.pop_front() {
            if !seen.insert(fid) {
                continue;
            }
            if self.ineligible.get(fid.index()).copied().unwrap_or(true) {
                return false;
            }
            let Some(func) = self.module.functions.get(fid.index()) else {
                return false;
            };
            // Allocation observers read counters explicitly synchronized at both
            // boundaries. Other intrinsics may depend on VM-only state.
            if func.extern_c.is_some()
                || !matches!(
                    func.intrinsic,
                    None | Some(slime_mir::MirIntrinsic::BufferCopies | slime_mir::MirIntrinsic::HeapBytes | slime_mir::MirIntrinsic::HeapAllocs)
                )
            {
                return false;
            }
            for bb in &func.blocks {
                if let Terminator::Call { callee, .. } = &bb.terminator {
                    match callee {
                        Operand::FuncRef(target) => queue.push_back(*target),
                        _ => return false,
                    }
                }
            }
        }
        true
    }

    fn compute_call_transferable(&self, func_id: FuncId) -> bool {
        if !self.globals_transferable() || !self.reachable_graph_jit_safe(func_id) {
            return false;
        }
        let Some(func) = self.module.functions.get(func_id.index()) else {
            return false;
        };
        let mut seen = HashSet::new();
        if !self.can_transfer_type(&func.ret_ty, &mut seen) {
            return false;
        }
        func.locals
            .iter()
            .take(func.param_count)
            .all(|l| self.can_transfer_type(&l.ty, &mut seen))
    }

    fn run_jit_call_isolated(
        &mut self,
        func_id: FuncId,
        args: &[Value],
        max_depth: u32,
        caps: &mut dyn CapabilityProvider,
    ) -> Result<Value, VmError> {
        let func = &self.module.functions[func_id.index()];
        if args.len() != func.param_count {
            return Err(VmError::Runtime(format!(
                "function `{}` expects {} args, got {}",
                func.name,
                func.param_count,
                args.len()
            )));
        }
        for (gid, gdef) in self.module.globals.iter().enumerate() {
            let val = slime_vm::const_to_value(&gdef.init);
            self.host
                .write_global_value(gid, &val)
                .map_err(VmError::Runtime)?;
        }
        self.host.alloc_count = 0;
        self.host.alloc_bytes = 0;
        self.host.buffer_copies = 0;
        self.host.free_count = 0;
        self.host.drop_count = 0;
        self.host.stdout.clear();
        let ret_ty = func.ret_ty.clone();
        // Direct arguments each occupy one ABI word. Keep a small call's
        // slots local, while aggregate storage remains registered as usual.
        let mut inline = [0u64; 8];
        let mut overflow;
        let raw_args = if args.len() <= inline.len() {
            &mut inline[..args.len()]
        } else {
            overflow = vec![0u64; args.len()];
            overflow.as_mut_slice()
        };
        let mut agg_bufs = Vec::new();
        for ((decl, val), slot) in func.locals.iter().zip(args).zip(raw_args.iter_mut()) {
            if is_direct_arg_type(&decl.ty) {
                *slot = encode_direct_arg(&decl.ty, val).map_err(|code| VmError::Trap {
                    code,
                    message: code.as_str().to_owned(),
                    span: Span::synthetic(),
                })?;
            } else {
                let sz = type_size_abi(&self.module, &decl.ty).map_err(VmError::Runtime)? as usize;
                let mut buf = self.host.alloc_buf_zeroed(sz);
                let mut unused = Vec::new();
                self.host
                    .marshal_value_registered(
                        &self.module,
                        &decl.ty,
                        val,
                        buf.as_bytes_mut(),
                        &mut unused,
                    )
                    .map_err(|code| VmError::Trap {
                        code,
                        message: code.as_str().to_owned(),
                        span: Span::synthetic(),
                    })?;
                *slot = buf.as_mut_ptr() as u64;
                agg_bufs.push(buf);
            }
        }
        let ret_sz = type_size_abi(&self.module, &ret_ty).map_err(VmError::Runtime)? as usize;
        let mut ret_buf = self.host.alloc_buf_zeroed(ret_sz);
        self.host.pending_trap_ops = None;
        self.host.last_trap = None;
        let mut agg_shadow_ids = Vec::new();
        if self.host.shadow_enabled() {
            self.host.shadow.clear_error();
            self.host.register_epoch_literals(&self.modules);
            for buf in &mut agg_bufs {
                let len = buf.byte_len();
                let (sid, _) = self.host.shadow.register_heap(
                    buf.guard_id(),
                    buf.as_mut_ptr() as usize,
                    len,
                    crate::shadow::RegionKind::HostBuffer,
                    false,
                    true,
                );
                agg_shadow_ids.push(sid);
            }
        }
        let mut caps_slot = std::mem::take(&mut self.host.caps_slot);
        let (status, capture) = caps_slot.with_caps(caps, |installed| {
            self.host.caps_slot = std::mem::take(installed);
            let res = with_scoped_host(&self.dispatch, &mut self.host, max_depth, |ctx_ptr| {
                let st = call_dispatch(ctx_ptr, func_id.0, raw_args, ret_buf.as_bytes_mut());
                let cap = if st != 0 {
                    read_trap_capture(ctx_ptr)
                } else {
                    TrapCapture::default()
                };
                (st, cap)
            });
            *installed = std::mem::take(&mut self.host.caps_slot);
            res
        });
        self.host.caps_slot = caps_slot;
        let can_st = self.retire_shadow_and_check(&agg_bufs, &ret_buf, &agg_shadow_ids);
        drop(agg_bufs);
        let _ = self.host.end_invocation();
        self.stdout = std::mem::take(&mut self.host.stdout);
        if status == JIT_VERIFY_TRAP_CODE || can_st != 0 {
            if let Some(err) = self.host.shadow.take_error() {
                return Err(VmError::Runtime(CraneliftError::VerifyFault(Box::new(err)).to_string()));
            }
        }
        if status != 0 {
            let code = TrapCode::from_u32(status).unwrap_or(TrapCode::Panic);
            let err = finalize_jit_trap(&mut self.host, &self.module, code, capture);
            return Err(self.host_trap_to_vm(err));
        }
        unmarshal_value(&self.module, &ret_ty, ret_buf.as_bytes(), &|id| {
            self.host.fetch_table(id)
        })
        .map_err(|code| VmError::Trap {
            code,
            message: code.as_str().to_owned(),
            span: Span::synthetic(),
        })
    }

    fn can_transfer_call(&self, _vm: &Vm<'_>, func_id: FuncId, args: &[Value]) -> bool {
        if !self.globals_transferable() || !self.reachable_graph_jit_safe(func_id) {
            return false;
        }
        let Some(func) = self.module.functions.get(func_id.index()) else {
            return false;
        };
        if args.len() != func.param_count {
            return false;
        }
        let mut seen = HashSet::new();
        if !self.can_transfer_type(&func.ret_ty, &mut seen) {
            return false;
        }
        func.locals
            .iter()
            .take(func.param_count)
            .all(|l| self.can_transfer_type(&l.ty, &mut seen))
    }

    fn can_osr_frame(&self, vm: &Vm<'_>, snap: &slime_vm::tiered_hook::OsrFrameSnapshot) -> bool {
        if !vm.is_osr_clean()
            || !self.globals_transferable()
            || !self.reachable_graph_jit_safe(snap.func_id)
        {
            return false;
        }
        let Some(func) = self.module.functions.get(snap.func_id.index()) else {
            return false;
        };
        let mut seen = HashSet::new();
        if !self.can_transfer_type(&func.ret_ty, &mut seen) {
            return false;
        }
        func.locals
            .iter()
            .zip(&snap.locals)
            .all(|(decl, val)| val.is_none() || self.can_transfer_type(&decl.ty, &mut seen))
    }

    fn collect_uncompiled_reachable(&self, root: FuncId) -> Vec<FuncId> {
        let mut out = BTreeSet::new();
        let mut seen = HashSet::new();
        let mut queue = VecDeque::new();
        queue.push_back(root);
        while let Some(fid) = queue.pop_front() {
            if !seen.insert(fid) {
                continue;
            }
            let Some(func) = self.module.functions.get(fid.index()) else {
                continue;
            };
            if self.dispatch.load(fid) == 0 {
                out.insert(fid);
            }
            for callee in direct_callees(func) {
                queue.push_back(callee);
            }
        }
        out.into_iter().collect()
    }

    fn pre_intern_types(host: &mut JitHostState, module: &Module, func_ids: &[FuncId]) {
        for &fid in func_ids {
            let Some(func) = module.functions.get(fid.index()) else {
                continue;
            };
            for bb in &func.blocks {
                for stmt in &bb.stmts {
                    match stmt {
                        Statement::Assign {
                            rvalue: Rvalue::Alloc { ty, .. },
                            ..
                        } => {
                            host.intern_type(ty);
                        }
                        Statement::CapabilityCall { args, dst, .. } => {
                            for a in args {
                                if let Ok(ty) = crate::lower::operand_type(module, func, a) {
                                    host.intern_type(&ty);
                                }
                            }
                            if let Some(p) = dst {
                                if let Ok(ty) = crate::lower::place_ty(module, func, p) {
                                    host.intern_type(&ty);
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    fn retire_shadow_and_check(
        &mut self,
        agg_bufs: &[AlignedBuf],
        ret_buf: &AlignedBuf,
        agg_shadow_ids: &[u64],
    ) -> u32 {
        let mut can_st = 0;
        if self.host.shadow_enabled() {
            let ep = self.host.shadow.current_epoch();
            for buf in agg_bufs {
                let st = self.host.check_buf_canary(buf, ep);
                if can_st == 0 {
                    can_st = st;
                }
            }
            let st = self.host.check_buf_canary(ret_buf, ep);
            if can_st == 0 {
                can_st = st;
            }
            self.host
                .shadow
                .retire_heap_many(agg_shadow_ids, crate::shadow::RetireReason::ScopeExit);
            self.host.retire_epoch_literals();
        }
        can_st
    }

    fn compile_one_for_module(
        &mut self,
        module: &Module,
        fid: FuncId,
    ) -> Result<(Arc<PinnedCodeGen>, usize, bool), CraneliftError> {
        if !module.extern_fns.is_empty() {
            return Err(CraneliftError::Compile(
                "extern \"c\" functions are not supported by tiered JIT compilation".into(),
            ));
        }
        let opt = self.options.jit_options.opt_level;
        let verify_mem = self.options.jit_options.verify_memory;
        let key = function_content_hash(module, fid, opt, verify_mem, 0, None);
        if let Some(entry) = self
            .options
            .cache
            .get_if(&key, |e| apply_cached_types(&mut self.host, &e.interned_types))
        {
            return Ok((entry.pinned, entry.code_ptr, true));
        }
        Self::pre_intern_types(&mut self.host, module, &[fid]);
        let mut owner = new_jit_module(self.isa.clone());
        let jit = owner.building();
        let imports = RuntimeImports::lazy();
        let mut fb_ctx = FunctionBuilderContext::new();
        let mut literals = Vec::new();
        let mut used_types = Vec::new();
        let func = &module.functions[fid.index()];
        let cl_fid = crate::lower::compile_body(
            jit,
            &imports,
            &mut fb_ctx,
            module,
            func,
            &mut |ty| {
                let id = self.host.intern_type(ty);
                used_types.push((ty.clone(), id));
                id
            },
            &mut literals,
            0,
            verify_mem,
        )
        .map_err(CraneliftError::Compile)?;
        jit.finalize_definitions()
            .map_err(|e| CraneliftError::Compile(format!("finalize_definitions failed: {e}")))?;
        let code_ptr = jit.get_finalized_function(cl_fid) as usize;
        let pinned = Arc::new(PinnedCodeGen::new(owner, 0, literals));
        self.options.cache.insert(
            key,
            CachedCodeEntry {
                pinned: Arc::clone(&pinned),
                code_ptr,
                interned_types: normalize_interned_types(used_types),
            },
        );
        Ok((pinned, code_ptr, false))
    }

    fn compile_batch(&mut self, targets: &[FuncId]) -> Result<usize, CraneliftError> {
        if !self.module.extern_fns.is_empty() {
            return Err(CraneliftError::Compile(
                "extern \"c\" functions are not supported by tiered JIT compilation".into(),
            ));
        }
        let opt = self.options.jit_options.opt_level;
        let verify_mem = self.options.jit_options.verify_memory;
        let mut misses = Vec::new();
        for &fid in targets {
            if self.dispatch.load(fid) != 0 {
                continue;
            }
            let key = function_content_hash(&self.module, fid, opt, verify_mem, 0, None);
            if let Some(entry) = self
                .options
                .cache
                .get_if(&key, |e| apply_cached_types(&mut self.host, &e.interned_types))
            {
                let owner_idx = push_dedup(&mut self.modules, entry.pinned);
                self.slot_owners[fid.index()] = Some(owner_idx);
                self.dispatch.store(fid, entry.code_ptr as *const u8);
                self.stats.cache_hits += 1;
            } else {
                misses.push((fid, key));
            }
        }
        if misses.is_empty() {
            return Ok(0);
        }

        // Pre-intern all types required by runtime helpers so workers compile lock-free.
        let miss_fids: Vec<FuncId> = misses.iter().map(|(fid, _)| *fid).collect();
        Self::pre_intern_types(&mut self.host, &self.module, &miss_fids);
        let type_snapshot: HashMap<Type, u32> = self.host.type_intern.clone();
        let module = Arc::clone(&self.module);
        let isa = self.isa.clone();
        let workers = self.options.compile_threads.max(1).min(misses.len());
        let chunk_size = misses.len().div_ceil(workers);

        type CompiledEntry = (FuncId, blake3::Hash, Arc<PinnedCodeGen>, usize, Arc<[(Type, u32)]>);
        let compiled_chunks: Vec<Result<Vec<CompiledEntry>, String>> =
            std::thread::scope(|scope| {
                let mut handles = Vec::new();
                for chunk in misses.chunks(chunk_size) {
                    let mod_ref = Arc::clone(&module);
                    let isa_ref = isa.clone();
                    let type_map = &type_snapshot;
                    handles.push(scope.spawn(move || {
                        let mut owner = new_jit_module(isa_ref);
                        let jit = owner.building();
                        let imports = RuntimeImports::lazy();
                        let mut fb_ctx = FunctionBuilderContext::new();
                        let mut literals = Vec::new();
                        let mut slots = Vec::with_capacity(chunk.len());
                        for &(fid, key) in chunk {
                            let func = &mod_ref.functions[fid.index()];
                            let mut used_types = Vec::new();
                            let mut missing_type: Option<Type> = None;
                            let cl_fid = crate::lower::compile_body(
                                jit,
                                &imports,
                                &mut fb_ctx,
                                &mod_ref,
                                func,
                                &mut |ty| {
                                    if let Some(&id) = type_map.get(ty) {
                                        used_types.push((ty.clone(), id));
                                        id
                                    } else {
                                        missing_type.get_or_insert_with(|| ty.clone());
                                        0
                                    }
                                },
                                &mut literals,
                                0,
                                verify_mem,
                            )?;
                            if let Some(ty) = missing_type {
                                return Err(format!(
                                    "tiered compiler missed pre-interned type `{ty:?}` in `{}`",
                                    func.name
                                ));
                            }
                            slots.push((fid, key, cl_fid, normalize_interned_types(used_types)));
                        }
                        jit.finalize_definitions()
                            .map_err(|e| format!("finalize_definitions failed: {e}"))?;
                        let ptrs: Vec<_> = slots
                            .into_iter()
                            .map(|(fid, key, cl_fid, interned)| {
                                (
                                    fid,
                                    key,
                                    jit.get_finalized_function(cl_fid) as usize,
                                    interned,
                                )
                            })
                            .collect();
                        let pinned = Arc::new(PinnedCodeGen::new(owner, 0, literals));
                        Ok(ptrs
                            .into_iter()
                            .map(|(fid, key, ptr, interned)| {
                                (fid, key, Arc::clone(&pinned), ptr, interned)
                            })
                            .collect())
                    }));
                }
                handles
                    .into_iter()
                    .map(|h| h.join().map_err(|_| "tiered compiler worker panicked".to_owned())?)
                    .collect()
            });

        let mut compiled_count = 0usize;
        for chunk_res in compiled_chunks {
            let entries = chunk_res.map_err(CraneliftError::Compile)?;
            for (fid, key, pinned, code_ptr, interned_types) in entries {
                self.options.cache.insert(
                    key,
                    CachedCodeEntry {
                        pinned: Arc::clone(&pinned),
                        code_ptr,
                        interned_types,
                    },
                );
                let owner_idx = push_dedup(&mut self.modules, pinned);
                self.slot_owners[fid.index()] = Some(owner_idx);
                self.dispatch.store(fid, code_ptr as *const u8);
                compiled_count += 1;
            }
        }
        self.stats.compiled_functions += compiled_count as u64;
        Ok(compiled_count)
    }

    fn ensure_osr_entry(
        &mut self,
        func_id: FuncId,
        header: BlockId,
        present: &[bool],
    ) -> Result<(), CraneliftError> {
        if !self.module.extern_fns.is_empty() {
            return Err(CraneliftError::Compile(
                "extern \"c\" functions are not supported by tiered OSR".into(),
            ));
        }
        let key_tuple = (func_id, header, present.to_vec());
        if self.osr_entries.contains_key(&key_tuple) {
            return Ok(());
        }
        let reachable = self.collect_uncompiled_reachable(func_id);
        if !reachable.is_empty() {
            self.compile_batch(&reachable)?;
        }
        let opt = self.options.jit_options.opt_level;
        let verify_mem = self.options.jit_options.verify_memory;
        let content_key =
            function_content_hash(&self.module, func_id, opt, verify_mem, 0, Some((header, present)));
        let (pinned, code_ptr) = if let Some(entry) = self
            .options
            .cache
            .get_if(&content_key, |e| apply_cached_types(&mut self.host, &e.interned_types))
        {
            self.stats.cache_hits += 1;
            (entry.pinned, entry.code_ptr)
        } else {
            Self::pre_intern_types(&mut self.host, &self.module, &[func_id]);
            let mut owner = new_jit_module(self.isa.clone());
            let jit = owner.building();
            let imports = RuntimeImports::lazy();
            let mut fb_ctx = FunctionBuilderContext::new();
            let mut literals = Vec::new();
            let mut used_types = Vec::new();
            let func = &self.module.functions[func_id.index()];
            let cl_fid = crate::lower::compile_body_with_osr(
                jit,
                &imports,
                &mut fb_ctx,
                &self.module,
                func,
                &mut |ty| {
                    let id = self.host.intern_type(ty);
                    used_types.push((ty.clone(), id));
                    id
                },
                &mut literals,
                0,
                verify_mem,
                Some((header, present)),
            )
            .map_err(CraneliftError::Compile)?;
            jit.finalize_definitions()
                .map_err(|e| CraneliftError::Compile(format!("OSR finalize failed: {e}")))?;
            let code_ptr = jit.get_finalized_function(cl_fid) as usize;
            let pinned = Arc::new(PinnedCodeGen::new(owner, 0, literals));
            self.options.cache.insert(
                content_key,
                CachedCodeEntry {
                    pinned: Arc::clone(&pinned),
                    code_ptr,
                    interned_types: normalize_interned_types(used_types),
                },
            );
            self.stats.compiled_functions += 1;
            (pinned, code_ptr)
        };
        let osr_dispatch = DispatchTable::new(1);
        osr_dispatch.store(FuncId(0), code_ptr as *const u8);
        let mut osr_modules = self.modules.clone();
        osr_modules.push(pinned);
        self.osr_entries.insert(
            key_tuple,
            OsrEntry {
                dispatch: osr_dispatch,
                modules: osr_modules,
            },
        );
        Ok(())
    }

    fn sync_vm_to_host(&mut self, vm: &Vm<'_>) -> Result<(), VmError> {
        for (gid, val) in vm.globals.iter().enumerate() {
            self.host
                .write_global_value(gid, val)
                .map_err(VmError::Runtime)?;
        }
        self.host.alloc_count = vm.alloc_count;
        self.host.alloc_bytes = vm.alloc_bytes;
        self.host.buffer_copies = vm.buffer_copies;
        self.host.free_count = vm.free_count;
        self.host.drop_count = vm.drop_count;
        self.host.stdout.clear();
        Ok(())
    }

    fn sync_host_to_vm(&mut self, vm: &mut Vm<'_>) {
        for (gid, slot) in vm.globals.iter_mut().enumerate().take(self.module.globals.len()) {
            if let Some(val) = self.host.read_global_value(gid) {
                *slot = val;
            }
        }
        vm.alloc_count = self.host.alloc_count;
        vm.alloc_bytes = self.host.alloc_bytes;
        vm.buffer_copies = self.host.buffer_copies;
        vm.free_count = self.host.free_count;
        vm.drop_count = self.host.drop_count;
        if !self.host.stdout.is_empty() {
            let text = std::mem::take(&mut self.host.stdout);
            vm.append_stdout(&text);
        }
    }

    fn host_trap_to_vm(&self, err: CraneliftError) -> VmError {
        if let Some(trap) = self.host.last_trap.clone() {
            return VmError::Trap {
                code: trap.code,
                message: trap.detail,
                span: trap.span,
            };
        }
        match err {
            CraneliftError::Trap {
                code,
                message,
                span,
            } => VmError::Trap {
                code,
                message,
                span,
            },
            other => VmError::Runtime(other.to_string()),
        }
    }

    fn run_jit_call_synced(
        &mut self,
        vm: &mut Vm<'_>,
        func_id: FuncId,
        args: &[Value],
        remaining_depth: usize,
        caps: &mut dyn CapabilityProvider,
    ) -> Result<Value, VmError> {
        self.sync_vm_to_host(vm)?;
        let func = &self.module.functions[func_id.index()];
        let mut raw_args = Vec::with_capacity(args.len());
        let mut agg_bufs = Vec::new();
        for (decl, val) in func.locals.iter().take(func.param_count).zip(args) {
            if is_direct_arg_type(&decl.ty) {
                raw_args.push(encode_direct_arg(&decl.ty, val).map_err(|code| VmError::Trap {
                    code,
                    message: code.as_str().to_owned(),
                    span: Span::synthetic(),
                })?);
            } else {
                let sz = type_size_abi(&self.module, &decl.ty).map_err(VmError::Runtime)? as usize;
                let mut buf = self.host.alloc_buf_zeroed(sz);
                let mut unused = Vec::new();
                self.host
                    .marshal_value_registered(&self.module, &decl.ty, val, buf.as_bytes_mut(), &mut unused)
                    .map_err(|code| VmError::Trap {
                        code,
                        message: code.as_str().to_owned(),
                        span: Span::synthetic(),
                    })?;
                raw_args.push(buf.as_mut_ptr() as u64);
                agg_bufs.push(buf);
            }
        }
        let ret_ty = func.ret_ty.clone();
        let ret_sz = type_size_abi(&self.module, &ret_ty).map_err(VmError::Runtime)? as usize;
        let mut ret_buf = self.host.alloc_buf_zeroed(ret_sz);
        self.host.pending_trap_ops = None;
        self.host.last_trap = None;
        let mut agg_shadow_ids = Vec::new();
        if self.host.shadow_enabled() {
            self.host.shadow.clear_error();
            self.host.register_epoch_literals(&self.modules);
            for buf in &mut agg_bufs {
                let len = buf.byte_len();
                let (sid, _) = self.host.shadow.register_heap(
                    buf.guard_id(),
                    buf.as_mut_ptr() as usize,
                    len,
                    crate::shadow::RegionKind::HostBuffer,
                    false,
                    true,
                );
                agg_shadow_ids.push(sid);
            }
        }
        let mut caps_slot = std::mem::take(&mut self.host.caps_slot);
        let (status, capture) = caps_slot.with_caps(caps, |installed| {
            self.host.caps_slot = std::mem::take(installed);
            let res = with_scoped_host(
                &self.dispatch,
                &mut self.host,
                remaining_depth as u32,
                |ctx_ptr| {
                    let st = call_dispatch(ctx_ptr, func_id.0, &raw_args, ret_buf.as_bytes_mut());
                    let cap = if st != 0 {
                        read_trap_capture(ctx_ptr)
                    } else {
                        TrapCapture::default()
                    };
                    (st, cap)
                },
            );
            *installed = std::mem::take(&mut self.host.caps_slot);
            res
        });
        self.host.caps_slot = caps_slot;
        let can_st = self.retire_shadow_and_check(&agg_bufs, &ret_buf, &agg_shadow_ids);
        drop(agg_bufs);
        let _ = self.host.end_invocation();
        self.sync_host_to_vm(vm);
        if status == JIT_VERIFY_TRAP_CODE || can_st != 0 {
            if let Some(err) = self.host.shadow.take_error() {
                return Err(VmError::Runtime(CraneliftError::VerifyFault(Box::new(err)).to_string()));
            }
        }
        if status != 0 {
            let code = TrapCode::from_u32(status).unwrap_or(TrapCode::Panic);
            let err = finalize_jit_trap(&mut self.host, &self.module, code, capture);
            if let Some(detail) = self.host.last_trap.clone() {
                return Err(vm.fail_tiered_call(
                    0,
                    VmTrapDetail {
                        code: detail.code,
                        span: detail.span,
                        operand_kind: detail.operand_kind,
                        val0: detail.val0,
                        val1: detail.val1,
                        detail: detail.detail,
                        stack: detail.stack,
                    },
                ));
            }
            return Err(self.host_trap_to_vm(err));
        }
        unmarshal_value(&self.module, &ret_ty, ret_buf.as_bytes(), &|id| {
            self.host.fetch_table(id)
        })
        .map_err(|code| VmError::Trap {
            code,
            message: code.as_str().to_owned(),
            span: Span::synthetic(),
        })
    }

    fn run_osr_synced(
        &mut self,
        vm: &mut Vm<'_>,
        snap: &slime_vm::tiered_hook::OsrFrameSnapshot,
        remaining_depth: usize,
        caps: &mut dyn CapabilityProvider,
    ) -> Result<Value, OsrFailure> {
        let present: Vec<bool> = snap.locals.iter().map(Option::is_some).collect();
        if self
            .ensure_osr_entry(snap.func_id, snap.block, &present)
            .is_err()
        {
            return Err(OsrFailure::Declined);
        }
        let key_tuple = (snap.func_id, snap.block, present.clone());
        let osr_ptr = self.osr_entries[&key_tuple].dispatch.load(FuncId(0));
        let _keep_alive = self.osr_entries[&key_tuple].modules.clone();
        if self.sync_vm_to_host(vm).is_err() {
            return Err(OsrFailure::Declined);
        }
        let func = &self.module.functions[snap.func_id.index()];
        let mut raw_locals = vec![0u64; func.locals.len()];
        let mut agg_bufs = Vec::new();
        for (i, (decl, val_opt)) in func.locals.iter().zip(&snap.locals).enumerate() {
            let Some(val) = val_opt else { continue };
            if is_direct_arg_type(&decl.ty) {
                raw_locals[i] = match encode_direct_arg(&decl.ty, val) {
                    Ok(v) => v,
                    Err(_) => return Err(OsrFailure::Declined),
                };
            } else {
                let Ok(sz) = type_size_abi(&self.module, &decl.ty) else {
                    return Err(OsrFailure::Declined);
                };
                let mut buf = self.host.alloc_buf_zeroed(sz as usize);
                let mut unused = Vec::new();
                if self
                    .host
                    .marshal_value_registered(
                        &self.module,
                        &decl.ty,
                        val,
                        buf.as_bytes_mut(),
                        &mut unused,
                    )
                    .is_err()
                {
                    return Err(OsrFailure::Declined);
                }
                raw_locals[i] = buf.as_mut_ptr() as u64;
                agg_bufs.push(buf);
            }
        }
        // Build a single-use dispatch table pointing at the OSR stub for entry while
        // callee calls go through `self.dispatch`.
        let ret_ty = self.module.functions[snap.func_id.index()].ret_ty.clone();
        let ret_sz = type_size_abi(&self.module, &ret_ty).map_err(|e| OsrFailure::Trap(VmError::Runtime(e)))? as usize;
        let mut ret_buf = self.host.alloc_buf_zeroed(ret_sz);
        self.host.pending_trap_ops = None;
        self.host.last_trap = None;
        let mut agg_shadow_ids = Vec::new();
        if self.host.shadow_enabled() {
            self.host.shadow.clear_error();
            self.host.register_epoch_literals(&_keep_alive);
            for buf in &mut agg_bufs {
                let len = buf.byte_len();
                let (sid, _) = self.host.shadow.register_heap(
                    buf.guard_id(),
                    buf.as_mut_ptr() as usize,
                    len,
                    crate::shadow::RegionKind::HostBuffer,
                    false,
                    true,
                );
                agg_shadow_ids.push(sid);
            }
        }
        let mut caps_slot = std::mem::take(&mut self.host.caps_slot);
        let (status, capture) = caps_slot.with_caps(caps, |installed| {
            self.host.caps_slot = std::mem::take(installed);
            let res = with_scoped_host(
                &self.dispatch,
                &mut self.host,
                remaining_depth as u32,
                |ctx_ptr| {
                    let st = crate::trampoline::call_osr_entry(
                        ctx_ptr,
                        snap.func_id.0,
                        osr_ptr,
                        &raw_locals,
                        ret_buf.as_bytes_mut(),
                    );
                    let cap = if st != 0 {
                        read_trap_capture(ctx_ptr)
                    } else {
                        TrapCapture::default()
                    };
                    (st, cap)
                },
            );
            *installed = std::mem::take(&mut self.host.caps_slot);
            res
        });
        self.host.caps_slot = caps_slot;
        let can_st = self.retire_shadow_and_check(&agg_bufs, &ret_buf, &agg_shadow_ids);
        drop(agg_bufs);
        let _ = self.host.end_invocation();
        self.stats.osr_entries += 1;
        self.sync_host_to_vm(vm);
        if status == JIT_VERIFY_TRAP_CODE || can_st != 0 {
            if let Some(err) = self.host.shadow.take_error() {
                return Err(OsrFailure::Trap(VmError::Runtime(
                    CraneliftError::VerifyFault(Box::new(err)).to_string(),
                )));
            }
        }
        if status != 0 {
            let code = TrapCode::from_u32(status).unwrap_or(TrapCode::Panic);
            let err = finalize_jit_trap(&mut self.host, &self.module, code, capture);
            if let Some(detail) = self.host.last_trap.clone() {
                return Err(OsrFailure::Trap(vm.fail_tiered_call(
                    0,
                    VmTrapDetail {
                        code: detail.code,
                        span: detail.span,
                        operand_kind: detail.operand_kind,
                        val0: detail.val0,
                        val1: detail.val1,
                        detail: detail.detail,
                        stack: detail.stack,
                    },
                )));
            }
            return Err(OsrFailure::Trap(self.host_trap_to_vm(err)));
        }
        unmarshal_value(&self.module, &ret_ty, ret_buf.as_bytes(), &|id| {
            self.host.fetch_table(id)
        })
        .map_err(|code| {
            OsrFailure::Trap(VmError::Trap {
                code,
                message: code.as_str().to_owned(),
                span: Span::synthetic(),
            })
        })
    }
}

enum OsrFailure {
    Declined,
    Trap(VmError),
}

fn push_dedup(modules: &mut Vec<Arc<PinnedCodeGen>>, pinned: Arc<PinnedCodeGen>) -> usize {
    if let Some(pos) = modules.iter().position(|m| Arc::ptr_eq(m, &pinned)) {
        pos
    } else {
        modules.push(pinned);
        modules.len() - 1
    }
}
