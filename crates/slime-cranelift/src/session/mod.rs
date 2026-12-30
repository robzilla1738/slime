//! Compiled Cranelift JIT execution session and `<20 ms` epoch-pinned live hot-swap engine.
//!
//! Zero `unsafe` code lives in this module; finalized `JITModule` lifetimes are
//! pinned through [`PinnedCodeGen`] inside immutable [`CodeEpoch`] snapshots and
//! invoked strictly through [`crate::trampoline`].

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

static NEXT_SESSION_ID: AtomicU64 = AtomicU64::new(1);

use cranelift_codegen::isa::OwnedTargetIsa;
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::FunctionBuilderContext;
use cranelift_jit::JITBuilder;
use slime_mir::{
    format_trap_detail, format_trap_report, compute_struct_layout, FuncId, FuncSig, Function,
    LayoutRule, MirDiagnostic, Module, Span, StructId, TrapCode, TrapFrame, TrapOperandKind, Type,
};
use slime_vm::{CapabilityProvider, NullCapabilities, Value};

use crate::callback::CallbackFrame;
use crate::layout::{
    array_elem_stride, encode_direct_arg, is_direct_arg_type, marshal_value, type_size_abi,
    unmarshal_value, unmarshal_value_with_slices, NATIVE_SLICE_LEN_OFF, NATIVE_SLICE_PTR_OFF,
    NATIVE_SLICE_SIZE,
};
use crate::lower::RuntimeImports;
use crate::runtime::JitHostState;
use crate::shadow::{env_verify_memory, JitVerifyError, RegionKind, RetireReason, JIT_VERIFY_TRAP_CODE};
use crate::trampoline::{
    call_dispatch, read_trap_capture, with_scoped_host, AlignedBuf, DispatchTable, OwnedJitModule,
    PinnedCodeGen, TrapCapture,
};

/// Structured runtime metadata captured for the most recent trap in [`LiveSession`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JitTrapDetail {
    /// Deterministic runtime trap code.
    pub code: TrapCode,
    /// Source span recorded at the trapping instruction.
    pub span: Span,
    /// Encoding describing how `(val0, val1)` decode.
    pub operand_kind: TrapOperandKind,
    /// First raw operand word captured at the trap site.
    pub val0: u64,
    /// Second raw operand word captured at the trap site.
    pub val1: u64,
    /// Formatted human-readable trap detail message.
    pub detail: String,
    /// Call stack ordered innermost-first: `(func_id, site_span_in_func)`.
    pub stack: Vec<(FuncId, Span)>,
}

pub(crate) fn finalize_jit_trap(
    host: &mut JitHostState,
    module: &Module,
    code: TrapCode,
    capture: TrapCapture,
) -> CraneliftError {
    let pending = host.pending_trap_ops.take();
    // A joined task carries a numeric status and may also carry the
    // scheduler's wait report. Keep the report attached to this status.
    let has_wait_report = capture.operand_kind == TrapOperandKind::TaskFailure
        && matches!(pending, Some((TrapOperandKind::TaskFailure, rc, _, Some(_))) if rc == capture.val0);
    let (kind, val0, val1, rt_detail) = if capture.operand_kind != TrapOperandKind::None && !has_wait_report {
        (capture.operand_kind, capture.val0, capture.val1, None)
    } else if let Some((pk, pv0, pv1, pd)) = pending {
        (pk, pv0, pv1, pd)
    } else {
        (TrapOperandKind::None, 0, 0, None)
    };
    let site_detail = rt_detail
        .as_deref()
        .or_else(|| module.assertion_messages.get(&capture.span).map(String::as_str))
        .unwrap_or("");
    let detail = format_trap_detail(kind, val0, val1, code, site_detail);
    host.last_trap = Some(JitTrapDetail {
        code,
        span: capture.span,
        operand_kind: kind,
        val0,
        val1,
        detail: detail.clone(),
        stack: capture.stack,
    });
    CraneliftError::Trap {
        code,
        message: detail,
        span: capture.span,
    }
}

/// Static verification policy applied when compiling or hot-swapping MIR functions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VerifyMode {
    /// Run `slime_mir::verify_module` (types, CFG, capabilities, borrows).
    #[default]
    Structural,
    /// Run `slime_mir::verify_all` (structural + exclusivity/drops + `@no_alloc` + `@gpu`).
    Full,
}

/// Optimization and safety configuration for [`LiveSession`].
#[derive(Clone, Debug)]
pub struct JitOptions {
    /// Cranelift optimization level (`"none"`, `"speed"`, or `"speed_and_size"`).
    pub opt_level: &'static str,
    /// Static verification pass level run on initial load and every hot-swap.
    pub verify_mode: VerifyMode,
    /// Maximum dynamic call stack depth (matches `slime_vm::VmConfig::max_call_depth`).
    pub max_call_depth: u32,
    /// Enable Cranelift shadow bounds, alignment, initialized-slot, epoch, and guard-canary checks.
    /// Defaults to `SLIME_JIT_VERIFY=1` (or `true`) when unset.
    pub verify_memory: bool,
}

impl JitOptions {
    /// Sets [`Self::verify_memory`] fluently for `--jit-verify` callers.
    pub fn with_verify(mut self, verify: bool) -> Self {
        self.verify_memory = verify;
        self
    }
}

impl Default for JitOptions {
    fn default() -> Self {
        Self {
            opt_level: "speed",
            verify_mode: VerifyMode::Structural,
            max_call_depth: 512,
            verify_memory: env_verify_memory(),
        }
    }
}

/// Error returned by Cranelift compilation, hot-swap verification, or JIT execution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CraneliftError {
    /// MIR static verification rejected the module or candidate function.
    Verify(Vec<MirDiagnostic>),
    /// Candidate hot-swap changed a function's signature or referenced an unknown function.
    SignatureMismatch {
        /// Function name targeted by the swap.
        func_name: String,
        /// Expected active signature.
        expected: String,
        /// Rejected candidate signature.
        found: String,
    },
    /// Function lookup failed.
    FunctionNotFound(String),
    /// Deterministic runtime trap emitted by compiled JIT code (exact `slime-vm` parity).
    Trap {
        /// Exact `TrapCode` matching `slime-vm` and native/wasm32 LLVM backends.
        code: TrapCode,
        /// Human-readable description.
        message: String,
        /// Source span recorded at the trapping instruction.
        span: Span,
    },
    /// Memory-safety violation caught by the Cranelift shadow/epoch verifier (`--jit-verify`).
    VerifyFault(Box<JitVerifyError>),
    /// Host/compiler backend error.
    Compile(String),
}

impl std::fmt::Display for CraneliftError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Verify(diags) => write!(f, "MIR verification failed ({} diagnostics)", diags.len()),
            Self::SignatureMismatch {
                func_name,
                expected,
                found,
            } => write!(
                f,
                "hot-swap signature mismatch for `{}`: expected {}, found {}",
                func_name, expected, found
            ),
            Self::FunctionNotFound(name) => write!(f, "function `{}` not found", name),
            Self::Trap {
                code,
                message,
                span,
            } => write!(f, "trap {:?} ({}): {} at {}", code, *code as u32, message, span),
            Self::VerifyFault(err) => write!(f, "{err}"),
            Self::Compile(msg) => write!(f, "cranelift error: {}", msg),
        }
    }
}

impl std::error::Error for CraneliftError {}

/// Latency and version telemetry returned after a successful hot-swap.
#[derive(Clone, Debug)]
pub struct SwapReport {
    /// Swapped function ID.
    pub func_id: FuncId,
    /// Swapped function name.
    pub func_name: String,
    /// Monotonically increasing swap generation counter.
    pub generation: u64,
    /// Time spent validating the candidate MIR module.
    pub verify_time: Duration,
    /// Whether the exact verified body matched existing code and only the
    /// immutable per-generation inputs needed rebinding.
    pub reused_code: bool,
    /// Time spent planning input bindings and compiling any new native code.
    pub compile_time: Duration,
    /// Time spent publishing the new epoch snapshot.
    pub swap_time: Duration,
    /// End-to-end swap latency (`verify + compile + swap`).
    pub total_time: Duration,
}

/// Telemetry returned after a transactional multi-function live hot-swap.
#[derive(Clone, Debug)]
pub struct ModuleSwapReport {
    /// Monotonically increasing swap generation counter.
    pub generation: u64,
    /// Functions whose MIR definition differed from the previous epoch.
    pub changed_funcs: Vec<FuncId>,
    /// Functions recompiled by Cranelift during this swap.
    pub rebuilt_funcs: Vec<FuncId>,
    /// Changed functions whose machine code was reused by rebinding scalar literals.
    pub literal_reused_funcs: Vec<FuncId>,
    /// Changed functions served directly from [`crate::ContentCodeCache`].
    pub cache_hit_funcs: Vec<FuncId>,
    /// Time spent validating changed functions against the active module.
    pub verify_time: Duration,
    /// Time spent planning bindings and compiling cache misses.
    pub compile_time: Duration,
    /// Time spent publishing the new epoch snapshot.
    pub swap_time: Duration,
    /// End-to-end swap latency (`verify + compile + swap`).
    pub total_time: Duration,
}

/// Safe host-side argument supporting native 64-bit `Type::Slice` values
/// (`{ ptr: *mut T, len: u64 }`, 16 B, align 8) and structs containing slices
/// without exposing raw pointers in the public API.
#[derive(Clone, Debug)]
pub enum HostArg {
    /// Any standard `slime_vm::Value`.
    Value(Value),
    /// Contiguous typed slice backed by host-managed 8-byte aligned storage.
    Slice {
        /// Element MIR type.
        elem_ty: Type,
        /// Element values (updated in place after a successful call for `mutable: true` slices).
        elems: Vec<Value>,
    },
    /// Struct whose fields may include slices or nested structs.
    Struct {
        /// Struct definition ID in the active module.
        id: StructId,
        /// Ordered field values matching `StructDef::fields`.
        fields: Vec<HostArg>,
    },
}

/// Immutable compiled code snapshot for a single hot-swap generation.
///
/// Every slot in `dispatch` points exclusively into one of the `Arc<PinnedCodeGen>`
/// bundles stored in `modules`, so holding a [`PinnedEpoch`] keeps all reachable
/// executable pages alive for the full duration of any in-flight call.
struct CodeEpoch {
    session_id: u64,
    generation: u64,
    verify_memory: bool,
    module: Arc<Module>,
    dispatch: DispatchTable,
    /// Deduplicated set of code bundles referenced by `slot_owners`.
    modules: Vec<Arc<PinnedCodeGen>>,
    /// Maps each `FuncId` index to its owning entry in `modules`.
    slot_owners: Vec<usize>,
}

impl CodeEpoch {
    // Recover a literal by matching its address against this pinned generation.
    // Never dereference a returned pointer or leak JIT storage to the host.
    fn decode_result(&self, host: &JitHostState, ty: &Type, raw: &[u8]) -> Result<Value, TrapCode> {
        let fetch_slice = |ptr: u64, len: u64| -> Option<Value> {
            let ptr = ptr as usize;
            let len = len as usize;
            for (base, bytes) in self.modules.iter().flat_map(|m| &m.literals) {
                let Some(offset) = ptr.checked_sub(*base) else { continue };
                let start = offset / 4;
                if offset % 4 == 0 && start <= bytes.len() && len <= bytes.len() - start {
                    return Some(Value::Slice {
                        target: slime_vm::RefTarget::StaticBytes { bytes: Arc::clone(bytes), steps: Vec::new() },
                        start,
                        len,
                    });
                }
            }
            None
        };
        unmarshal_value_with_slices(
            &self.module,
            ty,
            raw,
            &|id| host.fetch_table(id),
            &|id| host.fetch_columns(id),
            &fetch_slice,
        )
    }
}

/// Thread-safe handle pinning a consistent [`CodeEpoch`] across in-flight calls
/// (including concurrent worker threads and re-entrant callbacks).
///
/// Dropping the last `PinnedEpoch` referencing a retired code bundle automatically
/// reclaims its executable JIT memory pages.
#[derive(Clone)]
pub struct PinnedEpoch {
    inner: Arc<CodeEpoch>,
}

impl PinnedEpoch {
    /// Returns the monotonic hot-swap generation ID pinned by this handle.
    pub fn generation(&self) -> u64 {
        self.inner.generation
    }

    /// Returns the number of distinct compiled code bundles retained by this epoch.
    pub fn module_count(&self) -> usize {
        self.inner.modules.len()
    }

    /// Returns a weak reference to the code bundle currently backing `func_id`.
    pub fn func_module_weak(&self, func_id: FuncId) -> Option<Weak<PinnedCodeGen>> {
        let owner = *self.inner.slot_owners.get(func_id.index())?;
        self.inner.modules.get(owner).map(Arc::downgrade)
    }

    /// Returns the current strong reference count of the underlying epoch snapshot.
    pub fn strong_count(&self) -> usize {
        Arc::strong_count(&self.inner)
    }
}

/// Live Cranelift JIT session with epoch-pinned indirect dispatch enabling
/// transactional single-function hot-swapping in `<20 ms` while keeping globals,
/// runtime state, and in-flight calls completely safe and intact.
pub struct LiveSession {
    session_id: u64,
    options: JitOptions,
    isa: OwnedTargetIsa,
    host: JitHostState,
    /// Active immutable dispatch epoch; cloned on entry to every call.
    epoch: Arc<CodeEpoch>,
    /// Shared content-addressed cache of finalized code bundles (only enabled
    /// when supplied via [`Self::new_with_cache`] so standalone sessions reclaim
    /// retired executable pages immediately when epochs drain).
    content_cache: Option<Arc<crate::cache::ContentCodeCache>>,
    /// Reusable Cranelift function builder context across hot-swaps.
    fb_ctx: FunctionBuilderContext,
    /// Stable function IDs let alternating callbacks retain their own
    /// warmed buffers without a hash lookup or a growing cache on dispatch.
    callbacks: Box<[Option<Box<CallbackFrame>>]>,
}

/// Preallocated host state and reusable frame for zero-allocation, lock-free
/// execution of a single `@no_alloc` callback against a pinned [`PinnedEpoch`].
///
/// Ownership stays exclusively on the callback thread while a control thread
/// independently runs [`LiveSession::hot_swap_function`] and publishes newer
/// epochs. Warm with the maximum expected block size before entering a
/// real-time deadline context.
pub struct PreparedCallback {
    session_id: u64,
    host: JitHostState,
    max_call_depth: u32,
    func_id: FuncId,
    frame: CallbackFrame,
}

impl PreparedCallback {
    /// Invokes the prepared callback against `epoch` without taking `&mut LiveSession`.
    ///
    /// Rejects epochs belonging to any other [`LiveSession`] so `self.frame`'s
    /// preallocated ABI buffers can never mismatch compiled code layouts.
    /// Performs zero Rust heap allocations once warmed at `args`'s maximum slice length
    /// (assuming the caller retains retired epochs off the real-time thread so dropping
    /// a superseded `host.module` reference never runs final deallocation here).
    pub fn call_in_epoch(
        &mut self,
        epoch: &PinnedEpoch,
        args: &mut [HostArg],
        caps: &mut dyn CapabilityProvider,
    ) -> Result<Value, CraneliftError> {
        if epoch.inner.session_id != self.session_id {
            return Err(CraneliftError::Compile(format!(
                "epoch belongs to session {}, not prepared callback session {}",
                epoch.inner.session_id, self.session_id
            )));
        }
        let module = epoch.inner.module.as_ref();
        let func = module
            .functions
            .get(self.func_id.index())
            .ok_or_else(|| CraneliftError::FunctionNotFound(format!("{:?}", self.func_id)))?;
        if args.len() != func.param_count {
            return Err(CraneliftError::Compile(format!(
                "function `{}` expects {} args, got {}",
                func.name,
                func.param_count,
                args.len()
            )));
        }
        if !func.is_no_alloc {
            return Err(CraneliftError::Compile(format!(
                "callback `{}` is no longer @no_alloc",
                func.name
            )));
        }
        if self.frame.prepare(module, args, &mut self.host.shadow).is_none() {
            return Err(CraneliftError::Trap {
                code: TrapCode::Panic,
                message: "callback arguments do not match prepared @no_alloc layout".into(),
                span: Span::synthetic(),
            });
        }
        if !Arc::ptr_eq(&self.host.module, &epoch.inner.module) {
            self.host.module = Arc::clone(&epoch.inner.module);
        }
        self.frame.register_shadow(&mut self.host.shadow);
        let dispatch_res = LiveSession::dispatch_host_args(
            &mut self.host,
            self.max_call_depth,
            epoch,
            self.func_id,
            caps,
            &self.frame.raw,
            &mut self.frame.result,
        );
        let can_st = self.frame.retire_shadow(&mut self.host.shadow, module);
        dispatch_res?;
        if can_st != 0 {
            if let Some(err) = self.host.shadow.take_error() {
                return Err(CraneliftError::VerifyFault(Box::new(err)));
            }
        }
        self.frame.finish(module, &func.ret_ty, args).map_err(|code| CraneliftError::Trap {
            code,
            message: "failed to decode callback result".into(),
            span: Span::synthetic(),
        })
    }

    /// Returns total Slime heap/table allocation events recorded on this callback host.
    pub fn alloc_count(&self) -> u64 {
        self.host.alloc_count
    }
}

#[path = "../session_image.rs"]
mod image;
mod calls;
#[cfg(test)]
mod tests;
pub use image::{JitImage, JitInstance};

impl LiveSession {
    /// Prepares a standalone zero-allocation callback runner for `func_id`.
    pub fn prepare_callback(&self, func_id: FuncId) -> Result<PreparedCallback, CraneliftError> {
        let module = Arc::clone(&self.epoch.module);
        let mut host = JitHostState::new_with_verify(module, self.options.verify_memory)
            .map_err(CraneliftError::Compile)?;
        let func = host
            .module
            .functions
            .get(func_id.index())
            .ok_or_else(|| CraneliftError::FunctionNotFound(format!("{:?}", func_id)))?;
        let frame = CallbackFrame::new(&host.module, func, &mut host.shadow).ok_or_else(|| {
            CraneliftError::Compile(format!(
                "function `{}` is not eligible for a reusable @no_alloc callback frame",
                func.name
            ))
        })?;
        Ok(PreparedCallback {
            session_id: self.session_id,
            host,
            max_call_depth: self.options.max_call_depth,
            func_id,
            frame,
        })
    }

    /// Verifies and JIT-compiles every function in `module`, installing finalized
    /// machine code pointers into epoch `0`.
    pub fn new(module: Module, options: JitOptions) -> Result<Self, CraneliftError> {
        Self::new_with_optional_cache(module, options, None)
    }

    /// Verifies and JIT-compiles `module` using a caller-supplied [`crate::ContentCodeCache`].
    pub fn new_with_cache(
        module: Module,
        options: JitOptions,
        content_cache: Arc<crate::cache::ContentCodeCache>,
    ) -> Result<Self, CraneliftError> {
        Self::new_with_optional_cache(module, options, Some(content_cache))
    }

    fn new_with_optional_cache(
        mut module: Module,
        options: JitOptions,
        content_cache: Option<Arc<crate::cache::ContentCodeCache>>,
    ) -> Result<Self, CraneliftError> {
        verify_module_with_mode_reusing(&mut module, options.verify_mode, &[])?;

        let isa = build_host_isa(&options)?;
        let module_arc = Arc::new(module);
        let mut host = JitHostState::new_with_verify(Arc::clone(&module_arc), options.verify_memory)
            .map_err(CraneliftError::Compile)?;

        let used_externs = collect_referenced_externs(&module_arc);
        let owner = new_jit_module_with_externs(isa.clone(), &module_arc, &used_externs)?;
        #[cfg(any(unix, windows))]
        let (mut owner, extern_libs) = owner;
        #[cfg(not(any(unix, windows)))]
        let (mut owner, _extern_libs) = owner;
        let jit = owner.building();
        let mut literals = Vec::new();
        let imports = RuntimeImports::lazy();
        let mut fb_ctx = FunctionBuilderContext::new();

        let func_count = module_arc.functions.len();
        let mut cl_fids = Vec::with_capacity(func_count);
        let mut fn_interned: Vec<std::sync::Arc<[(Type, u32)]>> = Vec::with_capacity(func_count);
        for func in &module_arc.functions {
            let unused_extern = func
                .extern_c
                .is_some_and(|eid| !used_externs.contains(&eid))
                || matches!(
                    &func.intrinsic,
                    Some(slime_mir::MirIntrinsic::ExternCall { extern_id, .. })
                        if !used_externs.contains(extern_id)
                );
            if unused_extern {
                cl_fids.push(None);
                fn_interned.push(std::sync::Arc::from([]));
                continue;
            }
            let mut used_types = Vec::new();
            let cl_fid = crate::lower::compile_body(
                jit,
                &imports,
                &mut fb_ctx,
                &module_arc,
                func,
                &mut |ty| {
                    let id = host.intern_type(ty);
                    used_types.push((ty.clone(), id));
                    id
                },
                &mut literals,
                0,
                options.verify_memory,
            )
            .map_err(CraneliftError::Compile)?;
            cl_fids.push(Some(cl_fid));
            fn_interned.push(crate::cache::normalize_interned_types(used_types));
        }

        jit.finalize_definitions()
            .map_err(|e| CraneliftError::Compile(format!("finalize_definitions failed: {}", e)))?;

        let dispatch = DispatchTable::new(func_count);
        for (i, cl_fid) in cl_fids.into_iter().enumerate() {
            let code_ptr = cl_fid.map_or(std::ptr::null(), |fid| jit.get_finalized_function(fid));
            dispatch.store(FuncId(i as u32), code_ptr);
        }

        let session_id = NEXT_SESSION_ID.fetch_add(1, Ordering::Relaxed);
        let pinned = Arc::new(PinnedCodeGen::new(owner, 0, literals));
        #[cfg(any(unix, windows))]
        let pinned = {
            let mut p = Arc::try_unwrap(pinned).unwrap_or_else(|_| unreachable!());
            p = p.with_extern_libs(extern_libs);
            Arc::new(p)
        };
        if module_arc.extern_fns.is_empty() {
            if let Some(cache) = &content_cache {
                for (i, interned) in fn_interned.iter().enumerate().take(func_count) {
                    let fid = FuncId(i as u32);
                    let key = crate::cache::function_content_hash(
                        &module_arc,
                        fid,
                        options.opt_level,
                        options.verify_memory,
                        0,
                        None,
                    );
                    cache.insert(
                        key,
                        crate::cache::CachedCodeEntry {
                            pinned: Arc::clone(&pinned),
                            code_ptr: dispatch.load(fid),
                            interned_types: Arc::clone(interned),
                        },
                    );
                }
            }
        }
        let epoch = Arc::new(CodeEpoch {
            session_id,
            generation: 0,
            verify_memory: options.verify_memory,
            module: module_arc,
            dispatch,
            modules: vec![pinned],
            slot_owners: vec![0; func_count],
        });

        Ok(Self {
            session_id,
            options,
            isa,
            host,
            epoch,
            content_cache,
            fb_ctx,
            callbacks: (0..func_count).map(|_| None).collect(),
        })
    }

    /// Returns the shared content-addressed code cache bound to this session, if any.
    pub fn content_cache(&self) -> Option<&Arc<crate::cache::ContentCodeCache>> {
        self.content_cache.as_ref()
    }

    /// Explicitly clears this session's content-addressed code cache, if attached.
    pub fn clear_content_cache(&self) {
        if let Some(cache) = &self.content_cache {
            cache.clear();
        }
    }

    /// Returns the currently active verified MIR module.
    pub fn module(&self) -> &Module {
        &self.epoch.module
    }

    /// Returns whether Cranelift shadow & epoch memory verification is enabled.
    pub fn verify_memory(&self) -> bool {
        self.options.verify_memory
    }

    /// Returns the current monotonic shadow memory verifier epoch.
    pub fn shadow_epoch(&self) -> u64 {
        self.host.shadow.current_epoch()
    }

    /// Runs `f` with `bytes` registered as a temporary shadow region under the
    /// verifier, returning its address to `f` and retiring it (bumping epoch) on exit.
    pub fn with_shadow_buf<R>(
        &mut self,
        bytes: &mut [u8],
        initialized: bool,
        writable: bool,
        f: impl FnOnce(&mut Self, u64) -> R,
    ) -> R {
        let base = bytes.as_mut_ptr() as usize;
        let len = bytes.len();
        let (sid, _) = self.host.shadow.register_heap(
            None,
            base,
            len,
            RegionKind::HostBuffer,
            writable,
            initialized,
        );
        let out = f(self, base as u64);
        self.host.shadow.retire_heap(sid, RetireReason::ScopeExit);
        out
    }

    /// Invokes `func_id` with raw uniform ABI arguments strictly when [`Self::verify_memory`]
    /// is enabled so every load/store/dereference is shadow-checked before execution.
    pub fn call_raw_verified(
        &mut self,
        func_id: FuncId,
        raw_args: &[u64],
        ret_buf: &mut [u8],
    ) -> Result<(), CraneliftError> {
        if !self.options.verify_memory {
            return Err(CraneliftError::Compile(
                "call_raw_verified requires JitOptions::with_verify(true)".into(),
            ));
        }
        let epoch = self.pin_epoch();
        self.host.shadow.clear_error();
        self.host.register_epoch_literals(&epoch.inner.modules);
        let mut caps = NullCapabilities;
        let mut caps_slot = std::mem::take(&mut self.host.caps_slot);
        self.host.pending_trap_ops = None;
        self.host.last_trap = None;
        let (status, trap_capture) = caps_slot.with_caps(&mut caps, |installed| {
            self.host.caps_slot = std::mem::take(installed);
            let res = with_scoped_host(
                &epoch.inner.dispatch,
                &mut self.host,
                self.options.max_call_depth,
                |ctx_ptr| {
                    let st = call_dispatch(ctx_ptr, func_id.0, raw_args, ret_buf);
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
        self.host.retire_epoch_literals();
        let flush_res = self.host.end_invocation();
        if status == JIT_VERIFY_TRAP_CODE {
            if let Some(err) = self.host.shadow.take_error() {
                return Err(CraneliftError::VerifyFault(Box::new(err)));
            }
        }
        if status != 0 {
            let code = TrapCode::from_u32(status).unwrap_or(TrapCode::Panic);
            return Err(finalize_jit_trap(&mut self.host, &epoch.inner.module, code, trap_capture));
        }
        if let Err(code) = flush_res {
            return Err(CraneliftError::Trap {
                code,
                message: code.as_str().to_string(),
                span: Span::synthetic(),
            });
        }
        Ok(())
    }

    /// Structured metadata for the most recent trap raised on this session.
    pub fn last_trap(&self) -> Option<&JitTrapDetail> {
        self.host.last_trap.as_ref()
    }

    /// Format the most recent trap identically to `slime-vm`, native LLVM
    /// (`slime-rt-c`), and `wasm32` (`slime_host.mjs`).
    pub fn format_last_trap_with(
        &self,
        resolve: impl Fn(Span) -> (String, u32, u32, String),
    ) -> Option<String> {
        let info = self.host.last_trap.as_ref()?;
        let (file, line, col, expr_label) = resolve(info.span);
        let module = &self.epoch.module;
        let top_fn = info
            .stack
            .first()
            .and_then(|(fid, _)| module.functions.get(fid.index()))
            .map_or("", |f| f.name.as_str());
        let mut frames = Vec::with_capacity(info.stack.len());
        for (i, &(fid, caller_span)) in info.stack.iter().enumerate() {
            let func = module.functions.get(fid.index());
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

    /// Returns the current swap generation (`0` before any hot-swap).
    pub fn generation(&self) -> u64 {
        self.epoch.generation
    }

    /// Pins and returns an immutable snapshot of the currently active code epoch.
    ///
    /// In-flight calls holding this [`PinnedEpoch`] remain safe across concurrent
    /// or re-entrant [`Self::hot_swap_function`] calls.
    pub fn pin_epoch(&self) -> PinnedEpoch {
        PinnedEpoch {
            inner: Arc::clone(&self.epoch),
        }
    }

    /// Returns the number of distinct compiled code bundles in the active epoch.
    pub fn active_module_count(&self) -> usize {
        self.epoch.modules.len()
    }

    /// Returns a weak handle to the active code bundle owning `func_id`.
    /// Useful for verifying retired code is reclaimed once all pinned epochs drop.
    pub fn epoch_module_weak(&self, func_id: FuncId) -> Option<Weak<PinnedCodeGen>> {
        let owner = *self.epoch.slot_owners.get(func_id.index())?;
        self.epoch.modules.get(owner).map(Arc::downgrade)
    }

    /// Begin tracking automatic collection releases across calls and scoped
    /// workers. Repeated calls preserve existing observations.
    pub fn trace_collections(&mut self) {
        self.host.trace_collections();
    }

    /// Read the number of creations and the actual release sequence. Tracing
    /// must be enabled before creating owners to obtain a complete history.
    pub fn collection_releases(&self) -> Result<(u32, Vec<slime_vm::value::CollectionId>), &'static str> {
        self.host.collection_releases()
    }

    /// Returns total allocation events observed by the host runtime.
    pub fn alloc_count(&self) -> u64 {
        self.host.alloc_count
    }

    /// Returns total free events observed by the host runtime.
    pub fn free_count(&self) -> u64 {
        self.host.free_count
    }

    /// Returns total drop events observed by the host runtime.
    pub fn drop_count(&self) -> u64 {
        self.host.drop_count
    }

    /// True if any executed `extern "c"` call crossed a `MutPtr<T>` (`boundary_tainted`) edge.
    pub fn is_boundary_tainted(&self) -> bool {
        self.host.boundary_tainted
    }

    /// Inspect the live strong atomic reference count of a `Shared<T>` handle.
    pub fn shared_refcount(&self, handle: u64) -> Option<u64> {
        self.host.shared_refcount(handle)
    }

    /// Returns accumulated stdout emitted by `print`/`println`.
    pub fn stdout(&self) -> &str {
        &self.host.stdout
    }

    /// Returns and clears accumulated stdout emitted by `print`/`println`.
    pub fn take_stdout(&mut self) -> String {
        std::mem::take(&mut self.host.stdout)
    }

    /// Reads a global variable decoded into a `slime_vm::Value`.
    pub fn read_global(&self, gid: slime_mir::GlobalId) -> Option<Value> {
        self.host.read_global_value(gid.index())
    }

    /// Overwrites a global variable while preserving all other live state.
    pub fn write_global(&mut self, gid: slime_mir::GlobalId, val: &Value) -> Result<(), CraneliftError> {
        self.host
            .write_global_value(gid.index(), val)
            .map_err(CraneliftError::Compile)
    }

    /// Atomically recompiles and hot-swaps a single function matched by `candidate.id`.
    ///
    /// Transactional safety: if signature checking, MIR verification, or Cranelift
    /// compilation fails, the previously active epoch and live state remain
    /// completely untouched. Any previously pinned [`PinnedEpoch`] continues to
    /// execute its prior consistent code generation until dropped.
    pub fn hot_swap_function(&mut self, candidate: Function) -> Result<SwapReport, CraneliftError> {
        let fid = candidate.id;
        let existing = self
            .epoch
            .module
            .functions
            .get(fid.index())
            .ok_or_else(|| CraneliftError::FunctionNotFound(format!("{:?}", fid)))?;
        if existing.name != candidate.name {
            return Err(CraneliftError::FunctionNotFound(format!(
                "id {:?} belongs to `{}`, not `{}`",
                fid, existing.name, candidate.name
            )));
        }
        self.swap_at_id(fid, candidate)
    }

    /// Atomically recompiles and hot-swaps a single function matched by name.
    pub fn hot_swap_by_name(
        &mut self,
        name: &str,
        mut candidate: Function,
    ) -> Result<SwapReport, CraneliftError> {
        let fid = self
            .epoch
            .module
            .func_by_name(name)
            .map(|f| f.id)
            .ok_or_else(|| CraneliftError::FunctionNotFound(name.to_string()))?;
        candidate.id = fid;
        candidate.name = name.to_string();
        self.swap_at_id(fid, candidate)
    }

    fn swap_at_id(&mut self, fid: FuncId, mut candidate: Function) -> Result<SwapReport, CraneliftError> {
        let total_start = Instant::now();
        let verify_start = Instant::now();

        // Enforce exact ABI signature compatibility before verification/compilation.
        let expected_sig = self
            .epoch
            .module
            .func_sig(fid)
            .ok_or_else(|| CraneliftError::FunctionNotFound(format!("{:?}", fid)))?;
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
                expected: format!("{:?}", expected_sig),
                found: format!("{:?}", found_sig),
            });
        }

        // Fast path: when no external PinnedEpoch or PreparedCallback holds a reference
        // to the active module snapshot, verify and stage against the sole copy in place
        // (restoring the previous function on any error) instead of cloning all bodies.
        let exclusive = Arc::strong_count(&self.epoch) == 1
            && Arc::ptr_eq(&self.epoch.module, &self.host.module)
            && Arc::strong_count(&self.epoch.module) == 2;
        if exclusive {
            let sentinel = Arc::new(Module::new(""));
            self.host.module = Arc::clone(&sentinel);
            let mut mod_arc = if let Some(epoch_mut) = Arc::get_mut(&mut self.epoch) {
                std::mem::replace(&mut epoch_mut.module, sentinel)
            } else {
                self.host.module = Arc::clone(&self.epoch.module);
                return self.swap_at_id_cloned(fid, candidate, total_start, verify_start);
            };
            let mut slot = Some(candidate);
            let outcome = if let Some(mod_mut) = Arc::get_mut(&mut mod_arc) {
                let cand = slot.take().unwrap_or_else(|| unreachable!());
                let old_fn = std::mem::replace(&mut mod_mut.functions[fid.index()], cand);
                let reused: Vec<FuncId> = (0..mod_mut.functions.len())
                    .filter(|&i| i != fid.index())
                    .map(|i| FuncId(i as u32))
                    .collect();
                let res = (|| {
                    verify_module_with_mode_reusing(mod_mut, self.options.verify_mode, &reused)?;
                    let verify_time = verify_start.elapsed();
                    let func_name = mod_mut.functions[fid.index()].name.clone();
                    let compile_start = Instant::now();
                    let staged = self.stage_epoch_refs(mod_mut, &[fid], true)?;
                    let compile_time = compile_start.elapsed();
                    Ok((func_name, verify_time, compile_time, staged))
                })();
                if res.is_err() {
                    mod_mut.functions[fid.index()] = old_fn;
                }
                res
            } else {
                if let Some(epoch_mut) = Arc::get_mut(&mut self.epoch) {
                    epoch_mut.module = mod_arc;
                }
                self.host.module = Arc::clone(&self.epoch.module);
                return self.swap_at_id_cloned(
                    fid,
                    slot.take().unwrap_or_else(|| unreachable!()),
                    total_start,
                    verify_start,
                );
            };
            if let Some(epoch_mut) = Arc::get_mut(&mut self.epoch) {
                epoch_mut.module = mod_arc;
            }
            match outcome {
                Ok((func_name, verify_time, compile_time, (gen, dispatch, modules, owners, stats))) => {
                    let swap_start = Instant::now();
                    if let Some(epoch_mut) = Arc::get_mut(&mut self.epoch) {
                        epoch_mut.generation = gen;
                        epoch_mut.dispatch = dispatch;
                        epoch_mut.modules = modules;
                        epoch_mut.slot_owners = owners;
                    }
                    if self.options.verify_memory {
                        self.host.shadow.bump_epoch();
                    }
                    for (frame, func) in self.callbacks.iter_mut().zip(&self.epoch.module.functions) {
                        if !func.is_no_alloc {
                            *frame = None;
                        }
                    }
                    self.host.module = Arc::clone(&self.epoch.module);
                    Ok(SwapReport {
                        func_id: fid,
                        func_name,
                        generation: self.generation(),
                        verify_time,
                        reused_code: stats.rebuilt_funcs.is_empty(),
                        compile_time,
                        swap_time: swap_start.elapsed(),
                        total_time: total_start.elapsed(),
                    })
                }
                Err(err) => {
                    self.host.module = Arc::clone(&self.epoch.module);
                    Err(err)
                }
            }
        } else {
            self.swap_at_id_cloned(fid, candidate, total_start, verify_start)
        }
    }

    fn swap_at_id_cloned(
        &mut self,
        fid: FuncId,
        candidate: Function,
        total_start: Instant,
        verify_start: Instant,
    ) -> Result<SwapReport, CraneliftError> {
        // Verify only the changed function against the already-verified module baseline.
        let mut candidate_mod = (*self.epoch.module).clone();
        candidate_mod.functions[fid.index()] = candidate;
        let reused: Vec<FuncId> = (0..candidate_mod.functions.len())
            .filter(|&i| i != fid.index())
            .map(|i| FuncId(i as u32))
            .collect();
        verify_module_with_mode_reusing(&mut candidate_mod, self.options.verify_mode, &reused)?;
        let verify_time = verify_start.elapsed();

        let func_name = candidate_mod.functions[fid.index()].name.clone();
        let compile_start = Instant::now();
        let (epoch, stats) = self.stage_epoch(candidate_mod, &[fid], true)?;
        let compile_time = compile_start.elapsed();
        let swap_start = Instant::now();
        self.publish_epoch(epoch);
        Ok(SwapReport {
            func_id: fid,
            func_name,
            generation: self.generation(),
            verify_time,
            reused_code: stats.rebuilt_funcs.is_empty(),
            compile_time,
            swap_time: swap_start.elapsed(),
            total_time: total_start.elapsed(),
        })
    }

    /// Explicitly invalidates cached code for `fid` and recompiles it into a fresh epoch.
    pub fn recompile_function(&mut self, fid: FuncId) -> Result<SwapReport, CraneliftError> {
        let total_start = Instant::now();
        let func = self
            .epoch
            .module
            .functions
            .get(fid.index())
            .ok_or_else(|| CraneliftError::FunctionNotFound(format!("{fid:?}")))?;
        let func_name = func.name.clone();
        if let Some(cache) = &self.content_cache {
            let key_zero = crate::cache::function_content_hash(
                &self.epoch.module,
                fid,
                self.options.opt_level,
                self.options.verify_memory,
                0,
                None,
            );
            cache.invalidate(&key_zero);
            let edit = crate::edit::Edit::new(func);
            let key_edit = crate::cache::function_content_hash(
                &self.epoch.module,
                fid,
                self.options.opt_level,
                self.options.verify_memory,
                edit.words.len(),
                None,
            );
            cache.invalidate(&key_edit);
        }
        let candidate_mod = (*self.epoch.module).clone();
        let compile_start = Instant::now();
        let (epoch, _) = self.stage_epoch(candidate_mod, &[fid], false)?;
        let compile_time = compile_start.elapsed();
        let swap_start = Instant::now();
        self.publish_epoch(epoch);
        Ok(SwapReport {
            func_id: fid,
            func_name,
            generation: self.generation(),
            verify_time: Duration::ZERO,
            reused_code: false,
            compile_time,
            swap_time: swap_start.elapsed(),
            total_time: total_start.elapsed(),
        })
    }

    /// Check whether a new module can keep live globals, dispatch slots and
    /// prepared callback layouts. A structural edit needs a fresh session.
    pub fn can_swap_module(&self, next: &Module) -> bool {
        let old = self.module();
        old.structs == next.structs
            && old.enums == next.enums
            && old.globals == next.globals
            && old.table_types == next.table_types
            && old.tables == next.tables
            && old.world_type == next.world_type
            && old.func_sigs == next.func_sigs
            && old.vtables == next.vtables
            && old.fat_ptr_structs == next.fat_ptr_structs
            && old.shared_structs == next.shared_structs
            && old.owned_structs == next.owned_structs
            && old.view_structs == next.view_structs
            && old.linear_structs == next.linear_structs
            && old.linear_enums == next.linear_enums
            && old.narrow_fields == next.narrow_fields
            && old.adapted_slice_elements == next.adapted_slice_elements
            && old.extern_fns.is_empty()
            && next.extern_fns.is_empty()
            && old.functions.len() == next.functions.len()
            && old.functions.iter().zip(&next.functions).all(|(a, b)| {
                a.id == b.id && a.name == b.name && a.intrinsic == b.intrinsic
                    && a.ret_ty == b.ret_ty && a.param_count == b.param_count
                    && a.locals.len() >= a.param_count && b.locals.len() >= b.param_count
                    && a.locals.iter().zip(&b.locals).take(a.param_count)
                        .all(|(x,y)| x.ty == y.ty && x.mutable == y.mutable)
                    && a.needs == b.needs && a.extern_c == b.extern_c
                    && a.return_loan_shared_mask == b.return_loan_shared_mask
                    && a.return_loan_mut_mask == b.return_loan_mut_mask
            })
    }

    /// Verify the complete edit once. Publish a single generation only if the
    /// host accepts its matching state and shaders after compilation succeeds.
    /// Returns the number of changed functions, or None on host rollback.
    pub fn hot_swap_module(
        &mut self,
        next: Module,
        commit_host: impl FnOnce() -> bool,
    ) -> Result<Option<usize>, CraneliftError> {
        self.hot_swap_module_report(next, commit_host)
            .map(|opt| opt.map(|report| report.changed_funcs.len()))
    }

    /// Transactional multi-function swap returning exact rebuilt, literal-reused,
    /// and cache-hit function lists. Verifies only changed bodies against the
    /// previously verified module snapshot.
    pub fn hot_swap_module_report(
        &mut self,
        mut next: Module,
        commit_host: impl FnOnce() -> bool,
    ) -> Result<Option<ModuleSwapReport>, CraneliftError> {
        let total_start = Instant::now();
        let verify_start = Instant::now();
        if !self.can_swap_module(&next) {
            return Err(CraneliftError::Compile("incompatible live module layout".into()));
        }
        let mut changed = Vec::new();
        let mut reused = Vec::new();
        for (old, new) in self.module().functions.iter().zip(&next.functions) {
            if old != new {
                changed.push(new.id);
            } else {
                reused.push(new.id);
            }
        }
        verify_module_with_mode_reusing(&mut next, self.options.verify_mode, &reused)?;
        let verify_time = verify_start.elapsed();
        let compile_start = Instant::now();
        let (epoch, stats) = self.stage_epoch(next, &changed, true)?;
        let compile_time = compile_start.elapsed();
        let swap_start = Instant::now();
        if !commit_host() {
            return Ok(None);
        }
        self.publish_epoch(epoch);
        let swap_time = swap_start.elapsed();
        Ok(Some(ModuleSwapReport {
            generation: self.generation(),
            changed_funcs: changed,
            rebuilt_funcs: stats.rebuilt_funcs,
            literal_reused_funcs: stats.literal_reused_funcs,
            cache_hit_funcs: stats.cache_hit_funcs,
            verify_time,
            compile_time,
            swap_time,
            total_time: total_start.elapsed(),
        }))
    }

    fn stage_epoch(
        &mut self,
        next: Module,
        changed: &[FuncId],
        allow_cache: bool,
    ) -> Result<(CodeEpoch, StageStats), CraneliftError> {
        let (generation, dispatch, modules, owners, stats) =
            self.stage_epoch_refs(&next, changed, allow_cache)?;
        Ok((
            CodeEpoch {
                session_id: self.session_id,
                generation,
                verify_memory: self.options.verify_memory,
                module: Arc::new(next),
                dispatch,
                modules,
                slot_owners: owners,
            },
            stats,
        ))
    }

    #[allow(clippy::type_complexity)]
    fn stage_epoch_refs(
        &mut self,
        next: &Module,
        changed: &[FuncId],
        allow_cache: bool,
    ) -> Result<(u64, DispatchTable, Vec<Arc<PinnedCodeGen>>, Vec<usize>, StageStats), CraneliftError> {
        let generation = self.generation() + 1;
        let count = next.functions.len();
        let mut dispatch = DispatchTable::new(count);
        let mut owners = Vec::with_capacity(count);
        let mut modules = Vec::new();
        let mut retained = vec![None; self.epoch.modules.len()];
        let mut pending = Vec::new();
        let mut stats = StageStats::default();
        let mut is_changed = vec![false; count];
        for &id in changed {
            if let Some(slot) = is_changed.get_mut(id.index()) {
                *slot = true;
            }
        }
        let cache_eligible =
            allow_cache && next.extern_fns.is_empty() && self.content_cache.is_some();

        for func in &next.functions {
            let id = func.id;
            let previous = self.epoch.dispatch.edit(id);
            if is_changed[id.index()] {
                let edit = Arc::new(crate::edit::Edit::new(func));
                if allow_cache && previous.is_some_and(|old| edit.matches(old)) {
                    dispatch.bind(id, edit);
                    stats.literal_reused_funcs.push(id);
                } else {
                    if cache_eligible {
                        if let Some(cache) = &self.content_cache {
                            let key = crate::cache::function_content_hash(
                                next,
                                id,
                                self.options.opt_level,
                                self.options.verify_memory,
                                0,
                                None,
                            );
                            if let Some(cached) = cache.get_if(&key, |entry| {
                                crate::cache::apply_cached_types(&mut self.host, &entry.interned_types)
                            }) {
                                let idx = push_dedup_bundle(&mut modules, cached.pinned);
                                owners.push(idx);
                                dispatch.store(id, cached.code_ptr as *const u8);
                                stats.cache_hit_funcs.push(id);
                                continue;
                            }
                        }
                    }
                    let key = cache_eligible.then(|| {
                        crate::cache::function_content_hash(
                            next,
                            id,
                            self.options.opt_level,
                            self.options.verify_memory,
                            0,
                            None,
                        )
                    });
                    pending.push((id, Arc::clone(&edit), key));
                    owners.push(usize::MAX);
                    dispatch.bind(id, edit);
                    continue;
                }
            } else if let Some(edit) = previous {
                dispatch.bind(id, Arc::clone(edit));
            }
            let owner = self.epoch.slot_owners[id.index()];
            let mapped = retained[owner].get_or_insert_with(|| {
                modules.push(Arc::clone(&self.epoch.modules[owner]));
                modules.len() - 1
            });
            owners.push(*mapped);
            dispatch.store(id, self.epoch.dispatch.load(id) as *const u8);
        }

        if !pending.is_empty() {
            let mut owner = new_jit_module(self.isa.clone());
            let jit = owner.building();
            let mut literals = Vec::new();
            let imports = RuntimeImports::lazy();
            let mut slots = Vec::with_capacity(pending.len());
            for (id, edit, key) in pending {
                let mut used_types = Vec::new();
                let body = crate::lower::compile_body(
                    jit,
                    &imports,
                    &mut self.fb_ctx,
                    next,
                    &edit.body,
                    &mut |ty| {
                        let tid = self.host.intern_type(ty);
                        used_types.push((ty.clone(), tid));
                        tid
                    },
                    &mut literals,
                    edit.words.len(),
                    self.options.verify_memory,
                )
                .map_err(CraneliftError::Compile)?;
                stats.rebuilt_funcs.push(id);
                slots.push((id, body, key, crate::cache::normalize_interned_types(used_types)));
            }
            jit.finalize_definitions()
                .map_err(|e| CraneliftError::Compile(format!("finalize_definitions failed: {e}")))?;
            let finalized: Vec<_> = slots
                .into_iter()
                .map(|(id, body, key, interned)| {
                    (id, jit.get_finalized_function(body), key, interned)
                })
                .collect();
            let pinned = Arc::new(PinnedCodeGen::new(owner, generation, literals));
            let bundle_idx = modules.len();
            modules.push(Arc::clone(&pinned));
            for (id, code_ptr, key, interned_types) in finalized {
                owners[id.index()] = bundle_idx;
                dispatch.store(id, code_ptr);
                // Store non-edit entries only when `edit_words == 0` so content keys match direct callers.
                if let (Some(key), Some(cache)) = (key, &self.content_cache) {
                    if dispatch.edit(id).is_some_and(|e| e.words.is_empty()) {
                        cache.insert(
                            key,
                            crate::cache::CachedCodeEntry {
                                pinned: Arc::clone(&pinned),
                                code_ptr: code_ptr as usize,
                                interned_types,
                            },
                        );
                    }
                }
            }
        }
        Ok((generation, dispatch, modules, owners, stats))
    }

    fn publish_epoch(&mut self, epoch: CodeEpoch) {
        self.epoch = Arc::new(epoch);
        if self.options.verify_memory {
            self.host.shadow.bump_epoch();
        }
        for (frame, func) in self.callbacks.iter_mut().zip(&self.epoch.module.functions) {
            if !func.is_no_alloc {
                *frame = None;
            }
        }
        self.host.module = Arc::clone(&self.epoch.module);
    }

}

type SliceBackingList = Vec<(usize, Type, AlignedBuf, bool, Vec<usize>)>;

#[allow(clippy::too_many_arguments)]
fn marshal_host_arg(
    host: &mut JitHostState,
    module: &Module,
    ty: &Type,
    arg: &HostArg,
    dst: &mut [u8],
    path: &[usize],
    arg_table_ids: &mut Vec<u64>,
    slice_backings: &mut SliceBackingList,
) -> Result<(), CraneliftError> {
    match (ty, arg) {
        (Type::Slice { mutable, elem }, HostArg::Slice { elem_ty, elems }) => {
            if elem.as_ref() != elem_ty {
                return Err(CraneliftError::Compile(format!(
                    "slice element type mismatch: expected {:?}, found {:?}",
                    elem, elem_ty
                )));
            }
            if dst.len() < NATIVE_SLICE_SIZE as usize {
                return Err(CraneliftError::Compile("slice destination buffer too small".into()));
            }
            let stride = array_elem_stride(module, elem_ty)
                .ok_or_else(|| CraneliftError::Compile("invalid slice element stride".into()))?;
            let esize = type_size_abi(module, elem_ty).map_err(CraneliftError::Compile)? as usize;
            let total = (stride as usize)
                .checked_mul(elems.len())
                .ok_or_else(|| CraneliftError::Compile("slice backing byte size overflow".into()))?;
            let mut backing = host.alloc_buf_zeroed(total);
            {
                let bytes = backing.as_bytes_mut();
                for (i, ev) in elems.iter().enumerate() {
                    let start = i * (stride as usize);
                    let end = start + esize;
                    let slot = bytes.get_mut(start..end).ok_or_else(|| {
                        CraneliftError::Compile("slice backing write out of bounds".into())
                    })?;
                    marshal_value(module, elem_ty, ev, slot, &mut |tbl| {
                        let id = host.register_table(tbl)?;
                        arg_table_ids.push(id);
                        Ok(id)
                    })
                    .map_err(|code| CraneliftError::Trap {
                        code,
                        message: "failed to marshal slice element".into(),
                        span: Span::synthetic(),
                    })?;
                }
            }
            let ptr = if elems.is_empty() {
                0u64
            } else {
                backing.as_mut_ptr() as u64
            };
            let len = elems.len() as u64;
            dst.fill(0);
            let p_off = NATIVE_SLICE_PTR_OFF as usize;
            let l_off = NATIVE_SLICE_LEN_OFF as usize;
            dst[p_off..p_off + 8].copy_from_slice(&ptr.to_ne_bytes());
            dst[l_off..l_off + 8].copy_from_slice(&len.to_ne_bytes());
            slice_backings.push((elems.len(), elem_ty.clone(), backing, *mutable, path.to_vec()));
            Ok(())
        }
        (Type::Struct(sid), HostArg::Struct { id, fields }) if sid == id => {
            let def = module
                .structs
                .get(sid.index())
                .ok_or_else(|| CraneliftError::Compile(format!("unknown struct {:?}", sid)))?;
            let layout = compute_struct_layout(module, *sid, LayoutRule::Abi)
                .ok_or_else(|| CraneliftError::Compile(format!("invalid struct layout {:?}", sid)))?;
            if fields.len() != def.fields.len() {
                return Err(CraneliftError::Compile(format!(
                    "struct `{}` field count mismatch: expected {}, got {}",
                    def.name,
                    def.fields.len(),
                    fields.len()
                )));
            }
            dst.fill(0);
            for (fi, ((fd, fl), fv)) in def
                .fields
                .iter()
                .zip(layout.fields.iter())
                .zip(fields.iter())
                .enumerate()
            {
                let start = fl.offset as usize;
                let end = start + fl.size as usize;
                let slot = dst
                    .get_mut(start..end)
                    .ok_or_else(|| CraneliftError::Compile("struct field slice out of bounds".into()))?;
                let mut child_path = path.to_vec();
                child_path.push(fi);
                marshal_host_arg(
                    host,
                    module,
                    &fd.ty,
                    fv,
                    slot,
                    &child_path,
                    arg_table_ids,
                    slice_backings,
                )?;
            }
            Ok(())
        }
        (_, HostArg::Value(val)) => host
            .marshal_value_registered(module, ty, val, dst, arg_table_ids)
            .map_err(|code| CraneliftError::Trap {
                code,
                message: format!("failed to marshal argument for {:?}", ty),
                span: Span::synthetic(),
            }),
        _ => Err(CraneliftError::Compile(format!(
            "host arg does not match expected type {:?}",
            ty
        ))),
    }
}

fn lookup_host_arg_mut<'a>(args: &'a mut [HostArg], path: &[usize]) -> Option<&'a mut HostArg> {
    let (&first, rest) = path.split_first()?;
    let mut cur = args.get_mut(first)?;
    for &idx in rest {
        match cur {
            HostArg::Struct { fields, .. } => cur = fields.get_mut(idx)?,
            _ => return None,
        }
    }
    Some(cur)
}

fn invoke_on_host(
    host: &mut JitHostState,
    epoch: &CodeEpoch,
    max_call_depth: u32,
    func_id: FuncId,
    args: Vec<Value>,
    caps: &mut dyn CapabilityProvider,
) -> Result<Value, CraneliftError> {
    let module = Arc::clone(&epoch.module);
    let func = module
        .functions
        .get(func_id.index())
        .ok_or_else(|| CraneliftError::FunctionNotFound(format!("{:?}", func_id)))?;
    if epoch.dispatch.load(func_id) == 0 {
        if let Some(eid) = func.extern_c {
            if let Some(ext) = module.extern_fns.iter().find(|e| e.id == eid) {
                return Err(CraneliftError::Compile(format!(
                    "extern \"c\" symbol `{}` requires a shared library path for Cranelift JIT",
                    ext.symbol
                )));
            }
        }
        return Err(CraneliftError::Compile(format!(
            "function `{}` was not compiled for Cranelift JIT",
            func.name
        )));
    }
    if args.len() != func.param_count {
        return Err(CraneliftError::Compile(format!(
            "function `{}` expects {} args, got {}",
            func.name,
            func.param_count,
            args.len()
        )));
    }
    let param_tys: Vec<_> = func
        .locals
        .iter()
        .take(func.param_count)
        .map(|l| l.ty.clone())
        .collect();
    let ret_ty = func.ret_ty.clone();

    let mut raw_args = Vec::with_capacity(args.len());
    let mut agg_bufs: Vec<AlignedBuf> = Vec::new();
    let mut arg_table_ids: Vec<u64> = Vec::new();
    for (ty, val) in param_tys.iter().zip(args.iter()) {
        if is_direct_arg_type(ty) {
            let raw = match (ty, val) {
                (Type::Table(_), Value::Table(tbl)) => match host.register_table(tbl) {
                    Ok(id) => {
                        arg_table_ids.push(id);
                        id
                    }
                    Err(code) => {
                        host.release_tables(&arg_table_ids);
                        return Err(CraneliftError::Trap {
                            code,
                            message: format!("invalid input table id {}", tbl.table_id),
                            span: Span::synthetic(),
                        });
                    }
                },
                (Type::Columns(etid), Value::Columns(cols)) => {
                    let elem_ty = module
                        .table_types
                        .get(etid.index())
                        .map(|d| d.elem_ty.clone())
                        .ok_or_else(|| CraneliftError::Trap {
                            code: TrapCode::Panic,
                            message: format!("invalid columns elem type {}", etid.0),
                            span: Span::synthetic(),
                        })?;
                    match host.register_columns(&elem_ty, cols) {
                        Ok(id) => id,
                        Err(code) => {
                            host.release_tables(&arg_table_ids);
                            return Err(CraneliftError::Trap {
                                code,
                                message: "failed to register columns arg".into(),
                                span: Span::synthetic(),
                            });
                        }
                    }
                }
                _ => encode_direct_arg(ty, val).map_err(|code| {
                    host.release_tables(&arg_table_ids);
                    CraneliftError::Trap {
                        code,
                        message: format!("failed to encode argument for {:?}", ty),
                        span: Span::synthetic(),
                    }
                })?,
            };
            raw_args.push(raw);
        } else {
            let sz = type_size_abi(&module, ty).map_err(|e| {
                host.release_tables(&arg_table_ids);
                CraneliftError::Compile(e)
            })? as usize;
            let mut buf = host.alloc_buf_zeroed(sz);
            if let Err(code) = host.marshal_value_registered(&module, ty, val, buf.as_bytes_mut(), &mut arg_table_ids) {
                host.release_tables(&arg_table_ids);
                return Err(CraneliftError::Trap {
                    code,
                    message: format!("failed to marshal aggregate argument for {:?}", ty),
                    span: Span::synthetic(),
                });
            }
            let ptr = buf.as_mut_ptr() as u64;
            agg_bufs.push(buf);
            raw_args.push(ptr);
        }
    }

    let ret_sz = type_size_abi(&module, &ret_ty).map_err(|e| {
        host.release_tables(&arg_table_ids);
        CraneliftError::Compile(e)
    })? as usize;
    let mut ret_buf = host.alloc_buf_zeroed(ret_sz);

    let mut agg_shadow_ids = Vec::new();
    if host.shadow_enabled() {
        host.shadow.clear_error();
        host.register_epoch_literals(&epoch.modules);
        for buf in &mut agg_bufs {
            let len = buf.byte_len();
            let (sid, _) = host.shadow.register_heap(
                buf.guard_id(),
                buf.as_mut_ptr() as usize,
                len,
                RegionKind::HostBuffer,
                false,
                true,
            );
            agg_shadow_ids.push(sid);
        }
    }

    host.pending_trap_ops = None;
    host.last_trap = None;
    let mut caps_slot = std::mem::take(&mut host.caps_slot);
    let (status, trap_capture) = caps_slot.with_caps(caps, |installed| {
        host.caps_slot = std::mem::take(installed);
        let res = with_scoped_host(&epoch.dispatch, host, max_call_depth, |ctx_ptr| {
            let st = call_dispatch(ctx_ptr, func_id.0, &raw_args, ret_buf.as_bytes_mut());
            let cap = if st != 0 {
                read_trap_capture(ctx_ptr)
            } else {
                TrapCapture::default()
            };
            (st, cap)
        });
        *installed = std::mem::take(&mut host.caps_slot);
        res
    });
    host.caps_slot = caps_slot;

    let mut can_st = 0;
    if host.shadow_enabled() {
        let ep = host.shadow.current_epoch();
        for buf in &agg_bufs {
            let st = host.check_buf_canary(buf, ep);
            if can_st == 0 { can_st = st; }
        }
        let st = host.check_buf_canary(&ret_buf, ep);
        if can_st == 0 { can_st = st; }
        host.shadow.retire_heap_many(&agg_shadow_ids, RetireReason::ScopeExit);
        host.retire_epoch_literals();
    }

    // Keep `agg_bufs` alive strictly past `call_dispatch`.
    drop(agg_bufs);

    // Flush any pending `TableGetMut` writebacks before decoding return value or exiting.
    let flush_res = host.end_invocation();

    if status == JIT_VERIFY_TRAP_CODE || can_st != 0 {
        host.release_tables(&arg_table_ids);
        if let Some(err) = host.shadow.take_error() {
            return Err(CraneliftError::VerifyFault(Box::new(err)));
        }
    }
    if status != 0 {
        host.release_tables(&arg_table_ids);
        let code = TrapCode::from_u32(status).unwrap_or(TrapCode::Panic);
        return Err(finalize_jit_trap(host, &module, code, trap_capture));
    }
    if let Err(code) = flush_res {
        host.release_tables(&arg_table_ids);
        return Err(CraneliftError::Trap {
            code,
            message: code.as_str().to_string(),
            span: Span::synthetic(),
        });
    }

    let decoded = epoch.decode_result(host, &ret_ty, ret_buf.as_bytes())
    .map_err(|code| CraneliftError::Trap {
        code,
        message: format!("failed to decode return value for {:?}", ret_ty),
        span: Span::synthetic(),
    });
    host.release_tables(&arg_table_ids);
    decoded
}

#[derive(Default)]
struct StageStats {
    rebuilt_funcs: Vec<FuncId>,
    literal_reused_funcs: Vec<FuncId>,
    cache_hit_funcs: Vec<FuncId>,
}

fn push_dedup_bundle(modules: &mut Vec<Arc<PinnedCodeGen>>, pinned: Arc<PinnedCodeGen>) -> usize {
    if let Some(pos) = modules.iter().position(|m| Arc::ptr_eq(m, &pinned)) {
        pos
    } else {
        modules.push(pinned);
        modules.len() - 1
    }
}

pub(crate) fn verify_module_with_mode_reusing(
    module: &mut Module,
    mode: VerifyMode,
    reused: &[FuncId],
) -> Result<(), CraneliftError> {
    match mode {
        VerifyMode::Structural => {
            slime_mir::verify::verify_module_reusing(module, reused).map_err(CraneliftError::Verify)
        }
        VerifyMode::Full => {
            slime_mir::verify::verify_module_reusing(module, reused)
                .map_err(CraneliftError::Verify)?;
            slime_mir::ownership::check_and_insert_drops_reusing(module, reused)
                .map_err(CraneliftError::Verify)?;
            slime_mir::check_no_alloc(module).map_err(CraneliftError::Verify)?;
            crate::gpu::verify_gpu(module)
        }
    }
}

pub(crate) fn build_host_isa(options: &JitOptions) -> Result<OwnedTargetIsa, CraneliftError> {
    let mut flag_builder = settings::builder();
    flag_builder
        .set("opt_level", options.opt_level)
        .map_err(|e| CraneliftError::Compile(format!("invalid opt_level: {}", e)))?;
    flag_builder
        .set("use_colocated_libcalls", "false")
        .map_err(|e| CraneliftError::Compile(format!("setting failed: {}", e)))?;
    flag_builder
        .set("is_pic", "false")
        .map_err(|e| CraneliftError::Compile(format!("setting failed: {}", e)))?;
    let isa_builder = cranelift_native::builder()
        .map_err(|e| CraneliftError::Compile(format!("host ISA unavailable: {}", e)))?;
    isa_builder
        .finish(settings::Flags::new(flag_builder))
        .map_err(|e| CraneliftError::Compile(format!("ISA finish failed: {}", e)))
}

fn collect_referenced_externs(module: &Module) -> std::collections::HashSet<slime_mir::ExternFnId> {
    use slime_mir::{Operand, Rvalue, Statement, Terminator};
    let mut referenced_fns = std::collections::HashSet::new();
    let mut mark_fid = |fid: FuncId| {
        referenced_fns.insert(fid);
    };
    let mark_op = |op: &Operand, mark: &mut dyn FnMut(FuncId)| {
        if let Operand::FuncRef(fid) = op {
            mark(*fid);
        }
    };
    for &ep in &module.entry_points {
        mark_fid(ep);
    }
    for vt in &module.vtables {
        if let Some(d) = vt.drop_fn {
            mark_fid(d);
        }
        for &m in &vt.methods {
            mark_fid(m);
        }
    }
    for f in &module.functions {
        if let Some(intr) = &f.intrinsic {
            match intr {
                slime_mir::MirIntrinsic::SharedDrop { drop_fn: Some(fid), .. }
                | slime_mir::MirIntrinsic::LockWith { callback: fid, .. } => mark_fid(*fid),
                slime_mir::MirIntrinsic::TaskScopeRun { tasks, on_cancel } => {
                    for &fid in tasks.iter().chain(on_cancel.iter()) {
                        mark_fid(fid);
                    }
                }
                slime_mir::MirIntrinsic::TaskSpawn { task_fn, on_cancel, discard } => {
                    mark_fid(*task_fn);
                    if let Some(fid) = on_cancel {
                        mark_fid(*fid);
                    }
                    if let Some(fid) = discard {
                        mark_fid(*fid);
                    }
                }
                slime_mir::MirIntrinsic::ParForReduce { map_leaf, merge, .. } => {
                    mark_fid(*map_leaf);
                    mark_fid(*merge);
                }
                _ => {}
            }
        }
        for cleanups in f.call_cleanup.values() {
            for &(_, fid) in cleanups {
                mark_fid(fid);
            }
        }
        for block in &f.blocks {
            for stmt in &block.stmts {
                match stmt {
                    Statement::Assign { rvalue, .. } => match rvalue {
                        Rvalue::Use(op)
                        | Rvalue::TableInsert { value: op, .. }
                        | Rvalue::TableTryInsert { value: op, .. }
                        | Rvalue::ColumnsTryPush { value: op, .. }
                        | Rvalue::TableNew { capacity: op, .. }
                        | Rvalue::ColumnsNew { capacity: op, .. }
                        | Rvalue::Alloc { count: op, .. }
                        | Rvalue::UnaryOp { operand: op, .. }
                        | Rvalue::Cast { operand: op, .. }
                        | Rvalue::TableContains { handle: op, .. }
                        | Rvalue::TableGet { handle: op, .. }
                        | Rvalue::TableGetMut { handle: op, .. }
                        | Rvalue::TableGetAt { dense_index: op, .. }
                        | Rvalue::TableHandleAt { dense_index: op, .. }
                        | Rvalue::ColumnsGetAt { index: op, .. } => mark_op(op, &mut mark_fid),
                        Rvalue::BinaryOp { lhs, rhs, .. }
                        | Rvalue::Subslice { start: lhs, end: rhs, .. } => {
                            mark_op(lhs, &mut mark_fid);
                            mark_op(rhs, &mut mark_fid);
                        }
                        Rvalue::Aggregate { operands, .. } => {
                            for op in operands {
                                mark_op(op, &mut mark_fid);
                            }
                        }
                        _ => {}
                    },
                    Statement::WriteGlobal { value: op, .. }
                    | Statement::TableReserve { additional: op, .. }
                    | Statement::ColumnsReserve { additional: op, .. }
                    | Statement::ColumnsPush { value: op, .. }
                    | Statement::TableRemove { handle: op, .. }
                    | Statement::TableSwapRemove { handle: op, .. }
                    | Statement::Assert { cond: op, .. } => mark_op(op, &mut mark_fid),
                    Statement::TableSet { handle, value, .. }
                    | Statement::TableSetAt { dense_index: handle, value, .. }
                    | Statement::ColumnsSetAt { index: handle, value, .. } => {
                        mark_op(handle, &mut mark_fid);
                        mark_op(value, &mut mark_fid);
                    }
                    Statement::TableRetainMut { callback, extra_args, .. }
                    | Statement::TableForEachPairMut { callback, extra_args, .. }
                    | Statement::ColumnsRetainMut { callback, extra_args, .. }
                    | Statement::ColumnsWithAt { callback, extra_args, .. } => {
                        mark_fid(*callback);
                        for op in extra_args {
                            mark_op(op, &mut mark_fid);
                        }
                    }
                    Statement::TablePairMut { handle_a, handle_b, callback, extra_args, .. } => {
                        mark_op(handle_a, &mut mark_fid);
                        mark_op(handle_b, &mut mark_fid);
                        mark_fid(*callback);
                        for op in extra_args {
                            mark_op(op, &mut mark_fid);
                        }
                    }
                    Statement::CapabilityCall { args, .. } => {
                        for op in args {
                            mark_op(op, &mut mark_fid);
                        }
                    }
                    Statement::Print { value: Some(op), .. } => mark_op(op, &mut mark_fid),
                    Statement::ColumnsClear { .. }
                    | Statement::ColumnsPop { .. }
                    | Statement::ColumnsRemove { .. }
                    | Statement::ColumnsSwapRemove { .. }
                    | Statement::Swap { .. }
                    | Statement::Print { value: None, .. }
                    | Statement::Drop { .. }
                    | Statement::StorageLive { .. }
                    | Statement::StorageDead { .. }
                    | Statement::Nop { .. } => {}
                }
            }
            match &block.terminator {
                Terminator::Call { callee, args, .. } => {
                    mark_op(callee, &mut mark_fid);
                    for op in args {
                        mark_op(op, &mut mark_fid);
                    }
                }
                Terminator::Branch { cond, .. } => mark_op(cond, &mut mark_fid),
                Terminator::SwitchInt { discr, .. } => mark_op(discr, &mut mark_fid),
                Terminator::Return { value, .. } => mark_op(value, &mut mark_fid),
                Terminator::Goto(_) | Terminator::Trap { .. } | Terminator::Unreachable { .. } => {}
            }
        }
    }
    let mut used = std::collections::HashSet::new();
    for f in &module.functions {
        if !referenced_fns.contains(&f.id) {
            continue;
        }
        if let Some(eid) = f.extern_c {
            used.insert(eid);
        }
        if let Some(slime_mir::MirIntrinsic::ExternCall { extern_id, .. }) = &f.intrinsic {
            used.insert(*extern_id);
        }
    }
    used
}

#[cfg(any(unix, windows))]
fn new_jit_module_with_externs(
    isa: OwnedTargetIsa,
    module: &Module,
    used_externs: &std::collections::HashSet<slime_mir::ExternFnId>,
) -> Result<(OwnedJitModule, Vec<crate::trampoline::DynamicLib>), CraneliftError> {
    let mut builder = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
    builder.symbol_lookup_fn(Box::new(|symbol| {
        JitHostState::symbol_table()
            .iter()
            .find(|(name, _)| *name == symbol)
            .map(|(_, ptr)| *ptr)
    }));
    let mut libs: Vec<(String, crate::trampoline::DynamicLib)> = Vec::new();
    for ext in &module.extern_fns {
        if !used_externs.contains(&ext.id) {
            continue;
        }
        let lib_path = ext.library.as_deref().ok_or_else(|| {
            CraneliftError::Compile(format!(
                "extern \"c\" symbol `{}` requires a shared library path for Cranelift JIT",
                ext.symbol
            ))
        })?;
        let idx = if let Some(pos) = libs.iter().position(|(p, _)| p == lib_path) {
            pos
        } else {
            let opened = crate::trampoline::DynamicLib::open(lib_path)
                .map_err(CraneliftError::Compile)?;
            libs.push((lib_path.to_owned(), opened));
            libs.len() - 1
        };
        let addr = libs[idx]
            .1
            .symbol_addr(&ext.symbol)
            .map_err(CraneliftError::Compile)?;
        builder.symbol(format!("__slime_ext_{}", ext.id.0), addr);
    }
    Ok((
        OwnedJitModule::new(builder),
        libs.into_iter().map(|(_, l)| l).collect(),
    ))
}

#[cfg(not(any(unix, windows)))]
fn new_jit_module_with_externs(
    isa: OwnedTargetIsa,
    _module: &Module,
    used_externs: &std::collections::HashSet<slime_mir::ExternFnId>,
) -> Result<(OwnedJitModule, Vec<()>), CraneliftError> {
    if !used_externs.is_empty() {
        return Err(CraneliftError::Compile(
            "dynamic extern \"c\" loading in Cranelift JIT is not supported on this target".into(),
        ));
    }
    Ok((new_jit_module(isa), Vec::new()))
}

pub(crate) fn new_jit_module(isa: OwnedTargetIsa) -> OwnedJitModule {
    let mut builder = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
    builder.symbol_lookup_fn(Box::new(|symbol| {
        JitHostState::symbol_table().iter().find(|(name, _)| *name == symbol).map(|(_, ptr)| *ptr)
    }));
    OwnedJitModule::new(builder)
}
