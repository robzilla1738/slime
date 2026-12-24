//! Compiled Cranelift JIT execution session and `<20 ms` live hot-swap engine.
//!
//! Zero `unsafe` code lives in this module; finalized function pointers are stored
//! and invoked strictly through [`crate::trampoline`].

use std::sync::Arc;
use std::time::{Duration, Instant};

use cranelift_codegen::settings::{self, Configurable};
use cranelift_codegen::isa::OwnedTargetIsa;
use cranelift_frontend::FunctionBuilderContext;
use cranelift_jit::{JITBuilder, JITModule};
use slime_mir::{FuncId, FuncSig, Function, MirDiagnostic, Module, Span, TrapCode};
use slime_vm::{CapabilityProvider, NullCapabilities, Value};

use crate::layout::{encode_direct_arg, is_direct_arg_type, marshal_value, type_size_abi, unmarshal_value};
use crate::lower::{compile_function, RuntimeImports};
use crate::runtime::JitHostState;
use crate::trampoline::{call_dispatch, read_trap_span, with_scoped_host, DispatchTable};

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
}

impl Default for JitOptions {
    fn default() -> Self {
        Self {
            opt_level: "speed",
            verify_mode: VerifyMode::Structural,
            max_call_depth: 512,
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
    /// Time spent lowering, compiling, and finalizing native code with Cranelift.
    pub compile_time: Duration,
    /// Time spent atomically updating the dispatch table.
    pub swap_time: Duration,
    /// End-to-end swap latency (`verify + compile + swap`).
    pub total_time: Duration,
}

/// Live Cranelift JIT session with an indirect function dispatch table enabling
/// transactional single-function hot-swapping in `<20 ms` while keeping globals
/// and runtime state intact.
pub struct LiveSession {
    options: JitOptions,
    isa: OwnedTargetIsa,
    dispatch: DispatchTable,
    host: JitHostState,
    /// Retained finalized `JITModule` instances referenced by active dispatch slots.
    modules: Vec<Option<JITModule>>,
    /// Maps each `FuncId` index to the owning slot in `self.modules`.
    func_owner: Vec<usize>,
    /// Reusable Cranelift function builder context across hot-swaps.
    fb_ctx: FunctionBuilderContext,
    /// Monotonic swap counter (0 = initial compile).
    generation: u64,
}

impl LiveSession {
    /// Verifies and JIT-compiles every function in `module`, installing finalized
    /// machine code pointers into the live indirect dispatch table.
    pub fn new(mut module: Module, options: JitOptions) -> Result<Self, CraneliftError> {
        verify_module_with_mode(&mut module, options.verify_mode)?;

        let isa = build_host_isa(&options)?;
        let module_arc = Arc::new(module);
        let mut host = JitHostState::new(Arc::clone(&module_arc)).map_err(CraneliftError::Compile)?;

        let mut jit = new_jit_module(isa.clone())?;
        let imports = RuntimeImports::declare(&mut jit).map_err(CraneliftError::Compile)?;
        let mut fb_ctx = FunctionBuilderContext::new();

        let func_count = module_arc.functions.len();
        let mut cl_fids = Vec::with_capacity(func_count);
        for func in &module_arc.functions {
            let cl_fid = compile_function(
                &mut jit,
                &imports,
                &mut fb_ctx,
                &module_arc,
                func,
                &mut |ty| host.intern_type(ty),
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

        Ok(Self {
            options,
            isa,
            dispatch,
            host,
            modules: vec![Some(jit)],
            func_owner: vec![0; func_count],
            fb_ctx,
            generation: 0,
        })
    }

    /// Returns the currently active verified MIR module.
    pub fn module(&self) -> &Module {
        &self.host.module
    }

    /// Returns the current swap generation (`0` before any hot-swap).
    pub fn generation(&self) -> u64 {
        self.generation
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
    /// compilation fails, the previously active function and live state remain
    /// completely untouched.
    pub fn hot_swap_function(&mut self, candidate: Function) -> Result<SwapReport, CraneliftError> {
        let fid = candidate.id;
        let existing = self
            .host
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
            .host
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
            .host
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
        let mut candidate_mod = (*self.host.module).clone();
        candidate_mod.functions[fid.index()] = candidate;
        verify_module_with_mode(&mut candidate_mod, self.options.verify_mode)?;
        let verify_time = verify_start.elapsed();

        // Compile ONLY the single candidate function reusing the cached TargetIsa.
        let compile_start = Instant::now();
        let mut jit = new_jit_module(self.isa.clone())?;
        let imports = RuntimeImports::declare(&mut jit).map_err(CraneliftError::Compile)?;
        let cl_fid = compile_function(
            &mut jit,
            &imports,
            &mut self.fb_ctx,
            &candidate_mod,
            &candidate_mod.functions[fid.index()],
            &mut |ty| self.host.intern_type(ty),
        )
        .map_err(CraneliftError::Compile)?;
        jit.finalize_definitions()
            .map_err(|e| CraneliftError::Compile(format!("finalize_definitions failed: {}", e)))?;
        let code_ptr = jit.get_finalized_function(cl_fid);
        let compile_time = compile_start.elapsed();

        // Commit new module metadata and atomically swap dispatch slot.
        let swap_start = Instant::now();
        let func_name = candidate_mod.functions[fid.index()].name.clone();
        self.host.module = Arc::new(candidate_mod);

        let new_owner = self.modules.len();
        self.modules.push(Some(jit));
        let old_owner = self.func_owner[fid.index()];
        self.func_owner[fid.index()] = new_owner;
        self.dispatch.store(fid, code_ptr);
        self.generation += 1;

        // Reclaim any old JITModule no longer referenced by any dispatch slot.
        // Because `swap_at_id` holds `&mut self`, no JIT call is active on the stack.
        if old_owner != new_owner && !self.func_owner.contains(&old_owner) {
            if let Some(slot) = self.modules.get_mut(old_owner) {
                *slot = None;
            }
        }
        let swap_time = swap_start.elapsed();
        let total_time = total_start.elapsed();

        Ok(SwapReport {
            func_id: fid,
            func_name,
            generation: self.generation,
            verify_time,
            compile_time,
            swap_time,
            total_time,
        })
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
            .host
            .module
            .func_by_name(name)
            .map(|f| f.id)
            .ok_or_else(|| CraneliftError::FunctionNotFound(name.to_string()))?;
        self.call(fid, args, caps)
    }

    /// Calls a compiled function by `FuncId` through the live indirect dispatch table.
    pub fn call(
        &mut self,
        func_id: FuncId,
        args: Vec<Value>,
        caps: &mut dyn CapabilityProvider,
    ) -> Result<Value, CraneliftError> {
        let func = self
            .host
            .module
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
        let param_tys: Vec<_> = func.locals.iter().take(func.param_count).map(|l| l.ty.clone()).collect();
        let ret_ty = func.ret_ty.clone();
        let module = Arc::clone(&self.host.module);

        let mut raw_args = Vec::with_capacity(args.len());
        let mut agg_bufs: Vec<Vec<u8>> = Vec::new();
        let mut arg_table_ids: Vec<u64> = Vec::new();
        for (ty, val) in param_tys.iter().zip(args.iter()) {
            if is_direct_arg_type(ty) {
                let raw = match (ty, val) {
                    (slime_mir::Type::Table(_), Value::Table(tbl)) => {
                        match self.host.register_table(tbl) {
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
                let sz = type_size_abi(&module, ty).map_err(|e| {
                    self.host.release_tables(&arg_table_ids);
                    CraneliftError::Compile(e)
                })? as usize;
                let mut buf = vec![0u8; sz.max(1)];
                if let Err(code) = marshal_value(&module, ty, val, &mut buf[..sz], &mut |tbl| {
                    let id = self.host.register_table(tbl)?;
                    arg_table_ids.push(id);
                    Ok(id)
                }) {
                    self.host.release_tables(&arg_table_ids);
                    return Err(CraneliftError::Trap {
                        code,
                        message: format!("failed to marshal aggregate argument for {:?}", ty),
                        span: Span::synthetic(),
                    });
                }
                agg_bufs.push(buf);
                raw_args.push(0); // Patched below once `agg_bufs` stops reallocating.
            }
        }
        // Populate aggregate pointers after `agg_bufs` has its final capacity.
        let mut agg_idx = 0usize;
        for (slot, ty) in raw_args.iter_mut().zip(param_tys.iter()) {
            if !is_direct_arg_type(ty) {
                *slot = agg_bufs[agg_idx].as_ptr() as u64;
                agg_idx += 1;
            }
        }

        let ret_sz = type_size_abi(&module, &ret_ty).map_err(|e| {
            self.host.release_tables(&arg_table_ids);
            CraneliftError::Compile(e)
        })? as usize;
        let mut ret_buf = vec![0u8; ret_sz.max(1)];
        let ret_slice = if ret_sz == 0 {
            &mut ret_buf[..0]
        } else {
            &mut ret_buf[..ret_sz]
        };

        let mut caps_slot = std::mem::take(&mut self.host.caps_slot);
        let (status, trap_span) = caps_slot.with_caps(caps, |installed| {
            self.host.caps_slot = std::mem::take(installed);
            let res = with_scoped_host(
                &self.dispatch,
                &mut self.host,
                self.options.max_call_depth,
                |ctx_ptr| {
                    let st = call_dispatch(ctx_ptr, func_id.0, &raw_args, ret_slice);
                    (st, read_trap_span(ctx_ptr))
                },
            );
            *installed = std::mem::take(&mut self.host.caps_slot);
            res
        });
        self.host.caps_slot = caps_slot;

        // Flush any pending `TableGetMut` writebacks before decoding return value or exiting.
        let flush_res = self.host.end_invocation();

        if status != 0 {
            self.host.release_tables(&arg_table_ids);
            let code = TrapCode::from_u32(status).unwrap_or(TrapCode::Panic);
            return Err(CraneliftError::Trap {
                code,
                message: code.as_str().to_string(),
                span: trap_span,
            });
        }
        if let Err(code) = flush_res {
            self.host.release_tables(&arg_table_ids);
            return Err(CraneliftError::Trap {
                code,
                message: code.as_str().to_string(),
                span: Span::synthetic(),
            });
        }

        let decoded = unmarshal_value(&self.host.module, &ret_ty, ret_slice, &|id| {
            self.host.fetch_table(id)
        })
        .map_err(|code| CraneliftError::Trap {
            code,
            message: format!("failed to decode return value for {:?}", ret_ty),
            span: Span::synthetic(),
        });
        self.host.release_tables(&arg_table_ids);
        decoded
    }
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

fn new_jit_module(isa: OwnedTargetIsa) -> Result<JITModule, CraneliftError> {
    let mut builder = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
    for &(name, ptr) in JitHostState::symbol_table() {
        builder.symbol(name, ptr);
    }
    Ok(JITModule::new(builder))
}
