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

fn finalize_jit_trap(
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

#[path = "session_image.rs"]
mod image;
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
    pub fn new(mut module: Module, options: JitOptions) -> Result<Self, CraneliftError> {
        verify_module_with_mode(&mut module, options.verify_mode)?;

        let isa = build_host_isa(&options)?;
        let module_arc = Arc::new(module);
        let mut host = JitHostState::new_with_verify(Arc::clone(&module_arc), options.verify_memory)
            .map_err(CraneliftError::Compile)?;

        let owner = new_jit_module_with_externs(isa.clone(), &module_arc)?;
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
        for func in &module_arc.functions {
            let cl_fid = crate::lower::compile_body(
                jit,
                &imports,
                &mut fb_ctx,
                &module_arc,
                func,
                &mut |ty| host.intern_type(ty),
                &mut literals,
                0,
                options.verify_memory,
            )
            .map_err(CraneliftError::Compile)?;
            cl_fids.push(cl_fid);
        }

        jit.finalize_definitions()
            .map_err(|e| CraneliftError::Compile(format!("finalize_definitions failed: {}", e)))?;

        let dispatch = DispatchTable::new(func_count);
        for (i, cl_fid) in cl_fids.into_iter().enumerate() {
            let code_ptr = jit.get_finalized_function(cl_fid);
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
            fb_ctx,
            callbacks: (0..func_count).map(|_| None).collect(),
        })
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

        // Verify on a cloned module so any failure leaves active state untouched.
        let mut candidate_mod = (*self.epoch.module).clone();
        candidate_mod.functions[fid.index()] = candidate;
        verify_module_with_mode(&mut candidate_mod, self.options.verify_mode)?;
        let verify_time = verify_start.elapsed();

        let func_name = candidate_mod.functions[fid.index()].name.clone();
        let compile_start = Instant::now();
        let (epoch, compiled) = self.stage_epoch(candidate_mod, &[fid])?;
        let compile_time = compile_start.elapsed();
        let swap_start = Instant::now();
        self.publish_epoch(epoch);
        Ok(SwapReport {
            func_id: fid,
            func_name,
            generation: self.generation(),
            verify_time,
            reused_code: compiled == 0,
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
        mut next: Module,
        commit_host: impl FnOnce() -> bool,
    ) -> Result<Option<usize>, CraneliftError> {
        if !self.can_swap_module(&next) {
            return Err(CraneliftError::Compile("incompatible live module layout".into()));
        }
        verify_module_with_mode(&mut next, self.options.verify_mode)?;
        let changed: Vec<_> = self.module().functions.iter().zip(&next.functions)
            .filter_map(|(old, new)| (old != new).then_some(new.id))
            .collect();
        let (epoch, _) = self.stage_epoch(next, &changed)?;
        if !commit_host() {
            return Ok(None);
        }
        self.publish_epoch(epoch);
        Ok(Some(changed.len()))
    }

    fn stage_epoch(&mut self, next: Module, changed: &[FuncId]) -> Result<(CodeEpoch, usize), CraneliftError> {
        let generation = self.generation() + 1;
        let count = next.functions.len();
        let mut dispatch = DispatchTable::new(count);
        let mut owners = Vec::with_capacity(count);
        let mut modules = Vec::new();
        let mut retained = vec![None; self.epoch.modules.len()];
        let mut pending = Vec::new();
        let mut edits = changed.iter().copied().peekable();

        for func in &next.functions {
            let id = func.id;
            let previous = self.epoch.dispatch.edit(id);
            if edits.next_if_eq(&id).is_some() {
                let edit = Arc::new(crate::edit::Edit::new(func));
                if !previous.is_some_and(|old| edit.matches(old)) {
                    pending.push((id, Arc::clone(&edit)));
                    owners.push(usize::MAX);
                    dispatch.bind(id, edit);
                    continue;
                }
                dispatch.bind(id, edit);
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

        let compiled = pending.len();
        if !pending.is_empty() {
            let mut owner = new_jit_module(self.isa.clone());
            let jit = owner.building();
            let mut literals = Vec::new();
            let imports = RuntimeImports::lazy();
            let mut slots = Vec::with_capacity(compiled);
            for (id, edit) in pending {
                let body = crate::lower::compile_body(
                    jit, &imports, &mut self.fb_ctx, &next, &edit.body,
                    &mut |ty| self.host.intern_type(ty), &mut literals,
                    edit.words.len(), self.options.verify_memory,
                ).map_err(CraneliftError::Compile)?;
                slots.push((id, body));
            }
            jit.finalize_definitions()
                .map_err(|e| CraneliftError::Compile(format!("finalize_definitions failed: {e}")))?;
            for (id, body) in slots {
                owners[id.index()] = modules.len();
                dispatch.store(id, jit.get_finalized_function(body));
            }
            modules.push(Arc::new(PinnedCodeGen::new(owner, generation, literals)));
        }
        Ok((CodeEpoch {
            session_id: self.session_id,
            generation,
            verify_memory: self.options.verify_memory,
            module: Arc::new(next),
            dispatch,
            modules,
            slot_owners: owners,
        }, compiled))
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

    /// Calls a compiled function by name using `NullCapabilities`.
    pub fn call_by_name(&mut self, name: &str, args: Vec<Value>) -> Result<Value, CraneliftError> {
        let mut caps = NullCapabilities;
        self.call_by_name_with_caps(name, args, &mut caps)
    }

    /// Calls a compiled function by name with a custom capability provider.
    pub fn call_by_name_with_caps(
        &mut self,
        name: &str,
        args: Vec<Value>,
        caps: &mut dyn CapabilityProvider,
    ) -> Result<Value, CraneliftError> {
        let fid = self
            .epoch
            .module
            .func_by_name(name)
            .map(|f| f.id)
            .ok_or_else(|| CraneliftError::FunctionNotFound(name.to_string()))?;
        self.call(fid, args, caps)
    }

    /// Calls a compiled function by `FuncId`, pinning the currently active epoch
    /// for the entire duration of the call.
    pub fn call(
        &mut self,
        func_id: FuncId,
        args: Vec<Value>,
        caps: &mut dyn CapabilityProvider,
    ) -> Result<Value, CraneliftError> {
        let epoch = self.pin_epoch();
        self.call_in_epoch(&epoch, func_id, args, caps)
    }

    /// Calls a compiled function against an explicitly pinned [`PinnedEpoch`],
    /// preserving the epoch's consistent code and module metadata even if newer
    /// hot-swaps have already been published.
    pub fn call_in_epoch(
        &mut self,
        epoch: &PinnedEpoch,
        func_id: FuncId,
        args: Vec<Value>,
        caps: &mut dyn CapabilityProvider,
    ) -> Result<Value, CraneliftError> {
        if epoch.inner.session_id != self.session_id {
            return Err(CraneliftError::Compile(format!(
                "epoch belongs to session {}, not session {}",
                epoch.inner.session_id, self.session_id
            )));
        }
        let prev_host_mod = Arc::clone(&self.host.module);
        self.host.module = Arc::clone(&epoch.inner.module);
        let res = invoke_on_host(
            &mut self.host,
            &epoch.inner,
            self.options.max_call_depth,
            func_id,
            args,
            caps,
        );
        self.host.module = prev_host_mod;
        res
    }

    /// Executes a stateless function concurrently on any thread using a fresh
    /// thread-local [`JitHostState`] bound strictly to `epoch`.
    ///
    /// Multiple OS threads can invoke this simultaneously against a pinned old
    /// epoch while the owning thread performs live hot-swaps without risking
    /// use-after-free or mixed code generations.
    pub fn invoke_stateless_in_epoch(
        epoch: &PinnedEpoch,
        max_call_depth: u32,
        func_id: FuncId,
        args: Vec<Value>,
    ) -> Result<Value, CraneliftError> {
        let mut host = JitHostState::new_with_verify(
            Arc::clone(&epoch.inner.module),
            epoch.inner.verify_memory,
        )
        .map_err(CraneliftError::Compile)?;
        let mut caps = NullCapabilities;
        invoke_on_host(&mut host, &epoch.inner, max_call_depth, func_id, args, &mut caps)
    }

    fn dispatch_host_args(
        host: &mut JitHostState,
        max_call_depth: u32,
        epoch: &PinnedEpoch,
        func_id: FuncId,
        caps: &mut dyn CapabilityProvider,
        raw_args: &[u64],
        ret_buf: &mut AlignedBuf,
    ) -> Result<(), CraneliftError> {
        // call_with_host_args pins the current epoch while it exclusively
        // owns the session. Publishing a swap updates host.module as well.
        // Explicit older-epoch calls use call_in_epoch and restore the host.
        debug_assert!(Arc::ptr_eq(&host.module, &epoch.inner.module));
        if host.shadow_enabled() {
            host.shadow.clear_error();
            host.register_epoch_literals(&epoch.inner.modules);
        }
        let mut caps_slot = std::mem::take(&mut host.caps_slot);
        host.pending_trap_ops = None;
        host.last_trap = None;
        let (status, trap_capture) = caps_slot.with_caps(caps, |installed| {
            host.caps_slot = std::mem::take(installed);
            let res = with_scoped_host(
                &epoch.inner.dispatch,
                host,
                max_call_depth,
                |ctx_ptr| {
                    let st = call_dispatch(ctx_ptr, func_id.0, raw_args, ret_buf.as_bytes_mut());
                    let cap = if st != 0 {
                        read_trap_capture(ctx_ptr)
                    } else {
                        TrapCapture::default()
                    };
                    (st, cap)
                },
            );
            *installed = std::mem::take(&mut host.caps_slot);
            res
        });
        host.caps_slot = caps_slot;
        host.retire_epoch_literals();
        let flush_res = host.end_invocation();

        if status == JIT_VERIFY_TRAP_CODE {
            if let Some(err) = host.shadow.take_error() {
                return Err(CraneliftError::VerifyFault(Box::new(err)));
            }
        }
        if status != 0 {
            let code = TrapCode::from_u32(status).unwrap_or(TrapCode::Panic);
            return Err(finalize_jit_trap(host, &epoch.inner.module, code, trap_capture));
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

    /// Calls a compiled function supporting native 64-bit `Type::Slice` values
    /// (`{ ptr: *mut T, len: u64 }`, 16 B, align 8) and structs containing slices.
    /// Mutable slices are written back into `args` on success.
    pub fn call_with_host_args(
        &mut self,
        func_id: FuncId,
        args: &mut [HostArg],
        caps: &mut dyn CapabilityProvider,
    ) -> Result<Value, CraneliftError> {
        let epoch = self.pin_epoch();
        let module = epoch.inner.module.as_ref();
        let func = module
            .functions
            .get(func_id.index())
            .ok_or_else(|| CraneliftError::FunctionNotFound(format!("{:?}", func_id)))?;
        if args.len() != func.param_count {
            return Err(CraneliftError::Compile(format!(
                "function `{}` expects {} args, got {}",
                func.name,
                func.param_count,
                args.len()
            )));
        }
        if func.is_no_alloc {
            let slot = &mut self.callbacks[func_id.index()];
            if slot.is_none() {
                *slot = CallbackFrame::new(module, func, &mut self.host.shadow).map(Box::new);
            }
            if let Some(frame) = slot {
                if frame.prepare(module, args, &mut self.host.shadow).is_some() {
                    frame.register_shadow(&mut self.host.shadow);
                    let dispatch_res = Self::dispatch_host_args(
                        &mut self.host, self.options.max_call_depth, &epoch, func_id,
                        caps, &frame.raw, &mut frame.result,
                    );
                    let can_st = frame.retire_shadow(&mut self.host.shadow, module);
                    dispatch_res?;
                    if can_st != 0 {
                        if let Some(err) = self.host.shadow.take_error() {
                            return Err(CraneliftError::VerifyFault(Box::new(err)));
                        }
                    }
                    return frame.finish(module, &func.ret_ty, args).map_err(|code| {
                        CraneliftError::Trap {
                            code,
                            message: "failed to decode callback result".into(),
                            span: Span::synthetic(),
                        }
                    });
                }
            }
        }

        let param_tys: Vec<_> = func
            .locals
            .iter()
            .take(func.param_count)
            .map(|l| l.ty.clone())
            .collect();
        let ret_ty = func.ret_ty.clone();

        let mut arg_table_ids: Vec<u64> = Vec::new();
        let mut slice_backings: Vec<(usize, Type, AlignedBuf, bool, Vec<usize>)> = Vec::new();
        let mut header_bufs: Vec<AlignedBuf> = Vec::new();
        let mut raw_args: Vec<u64> = Vec::with_capacity(args.len());

        for (pi, (ty, arg)) in param_tys.iter().zip(args.iter()).enumerate() {
            if is_direct_arg_type(ty) {
                let HostArg::Value(val) = arg else {
                    self.host.release_tables(&arg_table_ids);
                    return Err(CraneliftError::Compile(format!(
                        "direct param {} ({:?}) requires HostArg::Value",
                        pi, ty
                    )));
                };
                let raw = match (ty, val) {
                    (Type::Table(_), Value::Table(tbl)) => match self.host.register_table(tbl) {
                        Ok(id) => {
                            arg_table_ids.push(id);
                            id
                        }
                        Err(code) => {
                            self.host.release_tables(&arg_table_ids);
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
                        match self.host.register_columns(&elem_ty, cols) {
                            Ok(id) => id,
                            Err(code) => {
                                self.host.release_tables(&arg_table_ids);
                                return Err(CraneliftError::Trap {
                                    code,
                                    message: "failed to register columns arg".into(),
                                    span: Span::synthetic(),
                                });
                            }
                        }
                    }
                    _ => encode_direct_arg(ty, val).map_err(|code| {
                        self.host.release_tables(&arg_table_ids);
                        CraneliftError::Trap {
                            code,
                            message: format!("failed to encode argument for {:?}", ty),
                            span: Span::synthetic(),
                        }
                    })?,
                };
                raw_args.push(raw);
            } else {
                let sz = type_size_abi(module, ty).map_err(|e| {
                    self.host.release_tables(&arg_table_ids);
                    CraneliftError::Compile(e)
                })? as usize;
                let mut buf = self.host.alloc_buf_zeroed(sz);
                let path = vec![pi];
                if let Err(err) = marshal_host_arg(
                    &mut self.host,
                    module,
                    ty,
                    arg,
                    buf.as_bytes_mut(),
                    &path,
                    &mut arg_table_ids,
                    &mut slice_backings,
                ) {
                    self.host.release_tables(&arg_table_ids);
                    return Err(err);
                }
                let ptr = buf.as_mut_ptr() as u64;
                header_bufs.push(buf);
                raw_args.push(ptr);
            }
        }

        let ret_sz = type_size_abi(module, &ret_ty).map_err(|e| {
            self.host.release_tables(&arg_table_ids);
            CraneliftError::Compile(e)
        })? as usize;
        let mut ret_buf = self.host.alloc_buf_zeroed(ret_sz);

        let mut scoped_shadow_ids = Vec::new();
        if self.host.shadow_enabled() {
            for buf in &mut header_bufs {
                let len = buf.byte_len();
                let (sid, _) = self.host.shadow.register_heap(
                    buf.guard_id(),
                    buf.as_mut_ptr() as usize,
                    len,
                    RegionKind::HostBuffer,
                    false,
                    true,
                );
                scoped_shadow_ids.push(sid);
            }
            for (_, _, backing, mutable, _) in &mut slice_backings {
                let len = backing.byte_len();
                let (sid, _) = self.host.shadow.register_heap(
                    backing.guard_id(),
                    backing.as_mut_ptr() as usize,
                    len,
                    RegionKind::SliceBacking,
                    *mutable,
                    true,
                );
                scoped_shadow_ids.push(sid);
            }
        }
        let outcome = Self::dispatch_host_args(
            &mut self.host, self.options.max_call_depth, &epoch, func_id,
            caps, &raw_args, &mut ret_buf,
        );
        let mut can_st = 0;
        if self.host.shadow_enabled() {
            let ep = self.host.shadow.current_epoch();
            for buf in &header_bufs {
                let st = self.host.check_buf_canary(buf, ep);
                if can_st == 0 { can_st = st; }
            }
            for (_, _, backing, _, _) in &slice_backings {
                let st = self.host.check_buf_canary(backing, ep);
                if can_st == 0 { can_st = st; }
            }
            let st = self.host.check_buf_canary(&ret_buf, ep);
            if can_st == 0 { can_st = st; }
            self.host.shadow.retire_heap_many(&scoped_shadow_ids, RetireReason::ScopeExit);
        }
        drop(header_bufs);
        if let Err(err) = outcome {
            self.host.release_tables(&arg_table_ids);
            return Err(err);
        }
        if can_st != 0 {
            self.host.release_tables(&arg_table_ids);
            if let Some(err) = self.host.shadow.take_error() {
                return Err(CraneliftError::VerifyFault(Box::new(err)));
            }
        }

        // Write back mutated elements for any `mutable: true` slice parameters/fields.
        for (_, elem_ty, backing, mutable, path) in slice_backings {
            if !mutable {
                continue;
            }
            let Some(target) = lookup_host_arg_mut(args, &path) else {
                continue;
            };
            if let HostArg::Slice { elems, .. } = target {
                let Some(stride) = array_elem_stride(module, &elem_ty) else {
                    self.host.release_tables(&arg_table_ids);
                    return Err(CraneliftError::Compile("invalid slice stride".into()));
                };
                let esize = type_size_abi(module, &elem_ty).map_err(|e| {
                    self.host.release_tables(&arg_table_ids);
                    CraneliftError::Compile(e)
                })? as usize;
                let bytes = backing.as_bytes();
                for (i, slot) in elems.iter_mut().enumerate() {
                    let start = i * (stride as usize);
                    let end = start + esize;
                    let slice = bytes.get(start..end).ok_or_else(|| {
                        self.host.release_tables(&arg_table_ids);
                        CraneliftError::Compile("slice writeback out of bounds".into())
                    })?;
                    *slot = unmarshal_value(module, &elem_ty, slice, &|id| {
                        self.host.fetch_table(id)
                    })
                    .map_err(|code| {
                        self.host.release_tables(&arg_table_ids);
                        CraneliftError::Trap {
                            code,
                            message: "failed to decode slice writeback".into(),
                            span: Span::synthetic(),
                        }
                    })?;
                }
            }
        }

        let decoded = epoch.inner.decode_result(&self.host, &ret_ty, ret_buf.as_bytes())
        .map_err(|code| CraneliftError::Trap {
            code,
            message: format!("failed to decode return value for {:?}", ret_ty),
            span: Span::synthetic(),
        });
        self.host.release_tables(&arg_table_ids);
        decoded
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

fn verify_module_with_mode(module: &mut Module, mode: VerifyMode) -> Result<(), CraneliftError> {
    match mode {
        VerifyMode::Structural => slime_mir::verify_module(module).map_err(CraneliftError::Verify),
        VerifyMode::Full => slime_mir::verify_all(module)
            .map(|_| ())
            .map_err(CraneliftError::Verify),
    }
}

fn build_host_isa(options: &JitOptions) -> Result<OwnedTargetIsa, CraneliftError> {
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

#[cfg(any(unix, windows))]
fn new_jit_module_with_externs(
    isa: OwnedTargetIsa,
    module: &Module,
) -> Result<(OwnedJitModule, Vec<crate::trampoline::DynamicLib>), CraneliftError> {
    let mut builder = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
    builder.symbol_lookup_fn(Box::new(|symbol| {
        JitHostState::symbol_table()
            .iter()
            .find(|(name, _)| *name == symbol)
            .map(|(_, ptr)| *ptr)
    }));
    let mut used_externs = std::collections::HashSet::new();
    for f in &module.functions {
        if let Some(eid) = f.extern_c {
            used_externs.insert(eid);
        }
        if let Some(slime_mir::MirIntrinsic::ExternCall { extern_id, .. }) = &f.intrinsic {
            used_externs.insert(*extern_id);
        }
    }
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
    module: &Module,
) -> Result<(OwnedJitModule, Vec<()>), CraneliftError> {
    if !module.extern_fns.is_empty() {
        return Err(CraneliftError::Compile(
            "dynamic extern \"c\" loading in Cranelift JIT is not supported on this target".into(),
        ));
    }
    Ok((new_jit_module(isa), Vec::new()))
}

fn new_jit_module(isa: OwnedTargetIsa) -> OwnedJitModule {
    let mut builder = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
    builder.symbol_lookup_fn(Box::new(|symbol| {
        JitHostState::symbol_table().iter().find(|(name, _)| *name == symbol).map(|(_, ptr)| *ptr)
    }));
    OwnedJitModule::new(builder)
}

#[cfg(test)]
mod tests {
    use super::*;
    use slime_mir::{ConstValue, Operand, Place, Rvalue, Statement, Terminator};

    #[test]
    fn module_swap_publishes_all_bodies_or_none() {
        let span = Span::synthetic();
        let revision = |values: [i32; 3]| {
            let mut module = Module::new("transaction");
            for (name, n) in ["first", "second", "stable"].into_iter().zip(values) {
                let mut f = Function::new(name, Type::I32, span);
                let entry = f.add_block();
                f.block_mut(entry).set_term(Terminator::Return {
                    value: Operand::Const(ConstValue::I32(n)),
                    span,
                });
                module.add_function(f);
            }
            module
        };
        let mut session = LiveSession::new(revision([1, 2, 3]), JitOptions {
            verify_mode: VerifyMode::Full,
            ..Default::default()
        }).expect("create session");
        let original = session.pin_epoch();
        let generation = session.generation();
        let mut invalid = revision([10, 20, 3]);
        invalid.functions[1].blocks.clear();
        assert!(session.hot_swap_module(invalid, || panic!("invalid revision reached host")).is_err());
        assert_eq!(session.hot_swap_module(revision([10, 20, 3]), || false).expect("reject staged revision"), None);
        assert_eq!(session.generation(), generation);
        assert_eq!(session.call_by_name("first", vec![]).expect("invoke original"), Value::I32(1));
        assert_eq!(session.hot_swap_module(revision([10, 20, 3]), || true).expect("commit batch"), Some(2));
        assert_eq!(session.generation(), generation + 1);
        let updated = session.pin_epoch();
        let owners = session.epoch.modules.len();
        assert_eq!(session.hot_swap_module(revision([11, 21, 3]), || true).expect("update literals"), Some(2));
        assert_eq!(session.epoch.modules.len(), owners);
        for (pin, values) in [(original, [1, 2, 3]), (updated, [10, 20, 3]),
                              (session.pin_epoch(), [11, 21, 3])] {
            for (index, n) in values.into_iter().enumerate() {
                let value = session.call_in_epoch(&pin, FuncId(index as u32), vec![], &mut NullCapabilities);
                assert_eq!(value.expect("invoke pinned generation"), Value::I32(n));
            }
        }
    }

    #[test]
    fn prepared_callback_runs_concurrent_epochs_with_zero_allocs() {
        use crate::trampoline::allocation_probe::calls;

        let span = Span::synthetic();
        let make = |val: f32| {
            let mut f = Function::new("gain", Type::F32, span);
            f.is_no_alloc = true;
            let buf = f.add_param(
                "buf",
                Type::Slice {
                    mutable: true,
                    elem: Box::new(Type::F32),
                },
                true,
                span,
            );
            let idx = f.add_local("idx", Type::U32, false, span);
            let bb = f.add_block();
            f.block_mut(bb).push(Statement::Assign {
                place: Place::local(idx),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::U32(0))),
                span,
            });
            f.block_mut(bb).push(Statement::Assign {
                place: Place::local(buf).index(idx),
                rvalue: Rvalue::Use(Operand::Const(ConstValue::F32(val))),
                span,
            });
            f.block_mut(bb).set_term(Terminator::Return {
                value: Operand::Const(ConstValue::F32(val)),
                span,
            });
            f
        };
        let mut m = Module::new("rt_cb");
        let id = m.add_function(make(0.25));
        let mut session = LiveSession::new(
            m,
            JitOptions {
                verify_mode: VerifyMode::Full,
                ..Default::default()
            },
        )
        .expect("session");
        let ep1 = session.pin_epoch();
        let mut cb = session.prepare_callback(id).expect("prepared");
        let mut args = [HostArg::Slice {
            elem_ty: Type::F32,
            elems: vec![Value::F32(0.0); 64],
        }];
        let mut caps = NullCapabilities;
        assert!(cb.call_in_epoch(&ep1, &mut args, &mut caps).is_ok());

        let mut next = make(0.75);
        next.id = id;
        session.hot_swap_function(next).expect("swap");
        let ep2 = session.pin_epoch();

        let before = calls();
        let r1 = cb.call_in_epoch(&ep1, &mut args, &mut caps).expect("ep1");
        let r2 = cb.call_in_epoch(&ep2, &mut args, &mut caps).expect("ep2");
        let allocs = calls().wrapping_sub(before);
        assert_eq!(allocs, 0, "prepared callback allocated on hot epoch swap");
        assert!(r1.bit_eq(&Value::F32(0.25)));
        assert!(r2.bit_eq(&Value::F32(0.75)));
        assert_eq!(cb.alloc_count(), 0);

        // Cross-session epoch with matching func_id/param_count/StructId(0) but a
        // larger struct layout must be rejected before touching `cb.frame`.
        use slime_mir::{FieldDef, StructDef};
        let mut other_m = Module::new("other_session");
        let big_sid = other_m.add_struct(StructDef {
            id: StructId(0),
            name: "Big".into(),
            fields: vec![
                FieldDef { name: "a".into(), ty: Type::U64, span, default_value: None },
                FieldDef { name: "b".into(), ty: Type::U64, span, default_value: None },
            ],
            is_copy: true,
            is_world: false,
            span,
        });
        let mut other_f = Function::new("gain", Type::F32, span);
        other_f.is_no_alloc = true;
        let _big = other_f.add_param("big", Type::Struct(big_sid), false, span);
        let ob = other_f.add_block();
        other_f.block_mut(ob).set_term(Terminator::Return {
            value: Operand::Const(ConstValue::F32(9.0)),
            span,
        });
        let other_id = other_m.add_function(other_f);
        let mut other_session = LiveSession::new(other_m, JitOptions::default()).expect("other");
        let foreign_ep = other_session.pin_epoch();
        assert!(matches!(
            cb.call_in_epoch(&foreign_ep, &mut args, &mut caps),
            Err(CraneliftError::Compile(msg)) if msg.contains("session")
        ));
        assert!(matches!(
            other_session.call_in_epoch(&ep1, other_id, vec![], &mut caps),
            Err(CraneliftError::Compile(msg)) if msg.contains("session")
        ));
        drop(foreign_ep);
        drop(ep1);
        drop(ep2);
    }

    #[test]
    fn warmed_callback_keeps_host_storage_across_edits() {
        use crate::trampoline::allocation_probe::calls;

        let span = Span::synthetic();
        let render = |result| {
            let mut f = Function::new("render", Type::I32, span);
            f.is_no_alloc = true;
            f.add_param("buffer", Type::Slice {
                mutable: true, elem: Box::new(Type::F32),
            }, true, span);
            let block = f.add_block();
            f.block_mut(block).set_term(Terminator::Return {
                value: Operand::Const(ConstValue::I32(result)), span,
            });
            f
        };
        let mut m = Module::new("host_allocations");
        let id = m.add_function(render(1));
        let mut other = render(20);
        other.name = "unrelated".into();
        let other_id = m.add_function(other.clone());
        let mut session = LiveSession::new(m, JitOptions {
            verify_mode: VerifyMode::Full,
            ..Default::default()
        }).expect("compile callback");
        let mut args = [HostArg::Slice {
            elem_ty: Type::F32, elems: vec![Value::F32(1.0); 256],
        }];
        let mut call = |session: &mut LiveSession, callback, expected| {
            let before = calls();
            let result = session.call_with_host_args(callback, &mut args, &mut NullCapabilities);
            let allocations = calls().wrapping_sub(before);
            assert_eq!(result.expect("callback"), Value::I32(expected));
            allocations
        };
        assert!(call(&mut session, id, 1) > 0, "first use must allocate the host frame");
        assert_eq!(call(&mut session, id, 1), 0, "warm call allocated");
        assert!(call(&mut session, other_id, 20) > 0, "second callback was cold");
        for _ in 0..3 {
            assert_eq!(call(&mut session, id, 1), 0, "switching to a warmed callback allocated");
            assert_eq!(call(&mut session, other_id, 20), 0, "switching back allocated");
        }
        other.id = other_id;
        other.is_no_alloc = false;
        session.hot_swap_function(other).expect("edit unrelated function");
        assert!(session.callbacks[other_id.index()].is_none(), "edited frame still cached");
        assert_eq!(call(&mut session, id, 1), 0, "unrelated edit discarded storage");
        for result in 2..=5 {
            let mut edit = render(result);
            edit.id = id;
            session.hot_swap_function(edit).expect("compatible body edit");
            assert_eq!(call(&mut session, id, result), 0, "first call after edit allocated");
        }
        let mut ordinary = render(6);
        ordinary.id = id;
        ordinary.is_no_alloc = false;
        session.hot_swap_function(ordinary).expect("remove no-alloc annotation");
        assert!(session.callbacks[id.index()].is_none(), "ineligible callback still cached");
        assert!(call(&mut session, id, 6) > 0, "ordinary path must marshal new arguments");
    }

    #[test]
    fn slice_header_guards_length_and_indexing() {
        let sp = Span::new(0, 1, 2);
        let mut m = Module::new("slice_guards");

        let mut get_len = Function::new("get_len", Type::U32, sp);
        let ps = get_len.add_param(
            "s",
            Type::Slice {
                mutable: false,
                elem: Box::new(Type::I32),
            },
            false,
            sp,
        );
        let out = get_len.add_local("out", Type::U32, false, sp);
        let b0 = get_len.add_block();
        get_len.block_mut(b0).push(Statement::Assign {
            place: Place::local(out),
            rvalue: Rvalue::Len(Place::local(ps)),
            span: sp,
        });
        get_len.block_mut(b0).set_term(Terminator::Return {
            value: Operand::copy_local(out),
            span: sp,
        });
        let len_fid = m.add_function(get_len);

        let mut read_at = Function::new("read_at", Type::I32, sp);
        let ps2 = read_at.add_param(
            "s",
            Type::Slice {
                mutable: false,
                elem: Box::new(Type::I32),
            },
            false,
            sp,
        );
        let idx = read_at.add_param("idx", Type::U32, false, sp);
        let b0 = read_at.add_block();
        read_at.block_mut(b0).set_term(Terminator::Return {
            value: Operand::Copy(Place::local(ps2).index(idx)),
            span: sp,
        });
        let read_fid = m.add_function(read_at);

        let mut session = match LiveSession::new(m, JitOptions::default()) {
            Ok(s) => s,
            Err(e) => panic!("compile failed: {}", e),
        };

        let mut backing = [42_i32, 7];
        let ptr = backing.as_mut_ptr() as u64;
        let mut header = AlignedBuf::new_zeroed(NATIVE_SLICE_SIZE as usize);
        let p_off = NATIVE_SLICE_PTR_OFF as usize;
        let l_off = NATIVE_SLICE_LEN_OFF as usize;
        let (back_sid, _) = session.host.shadow.register_heap(
            None,
            backing.as_mut_ptr() as usize,
            std::mem::size_of_val(&backing),
            RegionKind::SliceBacking,
            true,
            true,
        );
        let (hdr_sid, _) = session.host.shadow.register_heap(
            None,
            header.as_mut_ptr() as usize,
            header.byte_len(),
            RegionKind::HostBuffer,
            false,
            true,
        );
        for (base, len, expected) in [
            (0, u64::from(u32::MAX) + 1, TrapCode::IntegerOverflow as u32),
            (0, 4, TrapCode::OutOfBounds as u32),
            (ptr + 1, 1, TrapCode::Alignment as u32),
            (u64::MAX - 3, 2, TrapCode::OutOfBounds as u32),
            (0, 0, 0),
            (ptr + 1, 0, 0),
            (ptr, 2, 0),
        ] {
            header.as_bytes_mut()[p_off..p_off + 8].copy_from_slice(&base.to_ne_bytes());
            header.as_bytes_mut()[l_off..l_off + 8].copy_from_slice(&len.to_ne_bytes());
            let args = [header.as_mut_ptr() as u64, 0];
            let mut ret = [0u8; 4];
            let status = with_scoped_host(&session.epoch.dispatch, &mut session.host, 64, |ctx| {
                call_dispatch(ctx, len_fid.0, &args[..1], &mut ret)
            });
            assert_eq!(status, expected, "length, base={base} len={len}");
            if status == 0 {
                assert_eq!(u32::from_ne_bytes(ret), len as u32);
            }
            let status = with_scoped_host(&session.epoch.dispatch, &mut session.host, 64, |ctx| {
                call_dispatch(ctx, read_fid.0, &args, &mut ret)
            });
            let read_status = if len == 0 { TrapCode::OutOfBounds as u32 } else { expected };
            assert_eq!(status, read_status, "index, base={base} len={len}");
            if status == 0 {
                assert_eq!(i32::from_ne_bytes(ret), 42);
            }
        }
        session.host.shadow.retire_heap_many(&[hdr_sid, back_sid], RetireReason::ScopeExit);
    }

    #[test]
    fn guard_canary_detects_overrun_and_underflow_across_trampoline() {
        let m = Module::new("canary_test");
        let mut host = JitHostState::new_with_verify(Arc::new(m), true).expect("host");
        let mut buf = host.alloc_buf_zeroed(13);
        let (_, epoch) = host.shadow.register_heap(
            buf.guard_id(),
            buf.as_mut_ptr() as usize,
            buf.byte_len(),
            RegionKind::HostBuffer,
            true,
            true,
        );
        assert_eq!(host.check_buf_canary(&buf, epoch), 0);

        // Corrupt first byte past logical length (trailing canary offset +13).
        buf.corrupt_canary_for_test(13);
        assert_eq!(host.check_buf_canary(&buf, epoch), JIT_VERIFY_TRAP_CODE);
        let err = host.shadow.take_error().expect("trailing canary error");
        assert_eq!(
            err.kind,
            crate::shadow::JitVerifyErrorKind::CanaryCorrupted { byte_offset: 13 }
        );
        assert_eq!(err.region_len, Some(13));
        assert_eq!(err.expected_epoch, Some(epoch));

        // Corrupt byte immediately before logical base (leading canary offset -1).
        let mut buf2 = host.alloc_buf_zeroed(8);
        let (_, epoch2) = host.shadow.register_heap(
            buf2.guard_id(),
            buf2.as_mut_ptr() as usize,
            buf2.byte_len(),
            RegionKind::HostBuffer,
            true,
            true,
        );
        buf2.corrupt_canary_for_test(-1);
        assert_eq!(host.check_buf_canary(&buf2, epoch2), JIT_VERIFY_TRAP_CODE);
        let err2 = host.shadow.take_error().expect("leading canary error");
        assert_eq!(
            err2.kind,
            crate::shadow::JitVerifyErrorKind::CanaryCorrupted { byte_offset: -1 }
        );
    }
}
