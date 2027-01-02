//! Safe Cranelift IR lowering from verified `slime_mir::Function` to native code.
//!
//! Zero `unsafe` code lives in this module. All generated functions obey the single
//! uniform C ABI defined in [`crate::trampoline::JitFn`]:
//! `extern "C" fn(ctx: *mut JitContext, args: *const u64, ret: *mut u8) -> u32`.

use std::collections::{HashMap, HashSet};

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{
    types, AbiParam, Block, InstBuilder, MemFlagsData, SigRef, Signature, StackSlot, StackSlotData,
    StackSlotKind, Type as ClType, Value as ClValue,
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Switch};
use cranelift_jit::JITModule;
use cranelift_module::{DataDescription, FuncId as ClFuncId, Linkage, Module as ClModule};
use slime_mir::{
    ConstValue,
    Function, LocalId, MirIntrinsic, Module, Operand, Place, Rvalue, Span,
    Statement, Terminator, TrapCode, TrapOperandKind, Type,
};

use crate::layout::{
    is_direct_arg_type, stack_slot_size, type_size_abi,
    type_size_align_abi, NATIVE_SLICE_LEN_OFF, NATIVE_SLICE_PTR_OFF, NATIVE_SLICE_SIZE,
};
use crate::shadow::{AccessMode, SlotAction};
use crate::trampoline::{
    CTX_CALL_DEPTH_OFF, CTX_FRAME_STACK_LEN_OFF,
    CTX_FRAME_STACK_PTR_OFF, CTX_MAX_CALL_DEPTH_OFF,
    CTX_TRAP_CODE_OFF, CTX_TRAP_OPERAND_KIND_OFF,
    CTX_TRAP_SPAN_END_OFF, CTX_TRAP_SPAN_FILE_OFF, CTX_TRAP_SPAN_START_OFF, CTX_TRAP_VAL0_OFF,
    CTX_TRAP_VAL1_OFF,
};

mod frame;

#[path = "imports.rs"]
pub(crate) mod imports;
use imports::{Calls, Helper};
pub use imports::RuntimeImports;

use crate::calls::ffi::{compile_extern_c_stub, emit_stub_check_status, emit_stub_dispatch_fid};

/// Builds the uniform Cranelift signature matching [`crate::trampoline::JitFn`].
pub fn unified_signature(jit: &JITModule) -> Signature {
    let ptr_ty = jit.target_config().pointer_type();
    let mut sig = jit.make_signature();
    sig.params.push(AbiParam::new(ptr_ty)); // ctx
    sig.params.push(AbiParam::new(ptr_ty)); // args: *const u64
    sig.params.push(AbiParam::new(ptr_ty)); // ret: *mut u8
    sig.returns.push(AbiParam::new(types::I32)); // TrapCode (0 = OK)
    sig
}

/// Compiles a single MIR function into `jit` and returns its Cranelift `FuncId`.
pub fn compile_function(
    jit: &mut JITModule,
    imports: &RuntimeImports,
    fb_ctx: &mut FunctionBuilderContext,
    mir_module: &Module,
    mir_func: &Function,
    intern_type: &mut impl FnMut(&Type) -> u32,
    literals: &mut Vec<(cranelift_module::DataId, std::sync::Arc<[u8]>)>,
) -> Result<ClFuncId, String> {
    compile_body(jit, imports, fb_ctx, mir_module, mir_func, intern_type, literals, 0, false)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn compile_body(
    jit: &mut JITModule,
    imports: &RuntimeImports,
    fb_ctx: &mut FunctionBuilderContext,
    mir_module: &Module,
    mir_func: &Function,
    intern_type: &mut impl FnMut(&Type) -> u32,
    literals: &mut Vec<(cranelift_module::DataId, std::sync::Arc<[u8]>)>,
    edit_words: usize,
    verify_memory: bool,
) -> Result<ClFuncId, String> {
    compile_body_with_osr(
        jit,
        imports,
        fb_ctx,
        mir_module,
        mir_func,
        intern_type,
        literals,
        edit_words,
        verify_memory,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn compile_body_with_osr(
    jit: &mut JITModule,
    imports: &RuntimeImports,
    fb_ctx: &mut FunctionBuilderContext,
    mir_module: &Module,
    mir_func: &Function,
    intern_type: &mut impl FnMut(&Type) -> u32,
    literals: &mut Vec<(cranelift_module::DataId, std::sync::Arc<[u8]>)>,
    edit_words: usize,
    verify_memory: bool,
    osr_entry: Option<(slime_mir::BlockId, &[bool])>,
) -> Result<ClFuncId, String> {
    compile_body_inner(jit, imports, fb_ctx, mir_module, mir_func, intern_type, literals, edit_words, verify_memory, osr_entry, None)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn compile_coro_body(
    jit: &mut JITModule,
    imports: &RuntimeImports,
    fb_ctx: &mut FunctionBuilderContext,
    mir_module: &Module,
    mir_func: &Function,
    intern_type: &mut impl FnMut(&Type) -> u32,
    literals: &mut Vec<(cranelift_module::DataId, std::sync::Arc<[u8]>)>,
    layout: std::sync::Arc<crate::conc::coro::CoroFrameLayout>,
    suspend_blocks: Vec<(slime_mir::BlockId, u32, crate::conc::coro::CoroSuspendKind)>,
) -> Result<ClFuncId, String> {
    compile_body_inner(
        jit,
        imports,
        fb_ctx,
        mir_module,
        mir_func,
        intern_type,
        literals,
        0,
        false,
        None,
        Some((layout, suspend_blocks)),
    )
}

type CoroCompileSpec = (
    std::sync::Arc<crate::conc::coro::CoroFrameLayout>,
    Vec<(slime_mir::BlockId, u32, crate::conc::coro::CoroSuspendKind)>,
);

#[allow(clippy::too_many_arguments)]
fn compile_body_inner(
    jit: &mut JITModule,
    imports: &RuntimeImports,
    fb_ctx: &mut FunctionBuilderContext,
    mir_module: &Module,
    mir_func: &Function,
    intern_type: &mut impl FnMut(&Type) -> u32,
    literals: &mut Vec<(cranelift_module::DataId, std::sync::Arc<[u8]>)>,
    edit_words: usize,
    verify_memory: bool,
    osr_entry: Option<(slime_mir::BlockId, &[bool])>,
    coro_spec: Option<CoroCompileSpec>,
) -> Result<ClFuncId, String> {
    if let Some((header, present)) = osr_entry {
        if mir_func.extern_c.is_some() || mir_func.intrinsic.is_some() || edit_words > 0 {
            return Err(format!("OSR entry unsupported for `{}`", mir_func.name));
        }
        if header.index() >= mir_func.blocks.len() || present.len() != mir_func.locals.len() {
            return Err(format!("invalid OSR header or local mask for `{}`", mir_func.name));
        }
    }
    let sig = unified_signature(jit);
    let sym_name = match (&osr_entry, &coro_spec) {
        (Some((header, _)), _) => format!(
            "__slime_osr_{}_{}_{}",
            mir_func.id.0,
            header.0,
            sanitize_name(&mir_func.name)
        ),
        (None, Some(_)) => format!("__slime_jcoro_{}_{}", mir_func.id.0, sanitize_name(&mir_func.name)),
        (None, None) => format!("__slime_fn_{}_{}", mir_func.id.0, sanitize_name(&mir_func.name)),
    };
    let cl_fid = jit
        .declare_function(&sym_name, Linkage::Export, &sig)
        .map_err(|e| format!("declare `{}` failed: {}", mir_func.name, e))?;

    if let Some(eid) = mir_func.extern_c {
        return compile_extern_c_stub(
            jit,
            imports,
            fb_ctx,
            mir_module,
            mir_func,
            eid,
            cl_fid,
            sig,
            verify_memory,
        );
    }
    if let Some(intr) = &mir_func.intrinsic {
        return compile_intrinsic_stub(
            jit,
            imports,
            fb_ctx,
            mir_module,
            mir_func,
            intr,
            cl_fid,
            sig,
            verify_memory,
        );
    }

    let mut ctx = jit.make_context();
    ctx.func.signature = sig;

    let ptr_ty = jit.target_config().pointer_type();
    let call_conv = jit.isa().default_call_conv();

    // Intern string literals referenced by CapabilityCall instructions before borrowing FunctionBuilder.
    let mut literal_data = HashMap::new();
    let mut ro_strings: HashMap<String, cranelift_module::DataId> = HashMap::new();
    for bb in &mir_func.blocks {
        for stmt in &bb.stmts {
            if let Statement::Assign { rvalue: Rvalue::StaticBytes(bytes), .. } = stmt {
                if !literal_data.contains_key(bytes) {
                    let did = jit.declare_anonymous_data(false, false).map_err(|e| e.to_string())?;
                    let mut desc = DataDescription::new();
                    let mut data: Vec<u8> = bytes.iter().flat_map(|&b| u32::from(b).to_ne_bytes()).collect();
                    // Keep even the empty string backed by an aligned, non-null address.
                    if data.is_empty() { data.resize(4, 0); }
                    desc.define(data.into_boxed_slice());
                    desc.set_align(4);
                    jit.define_data(did, &desc).map_err(|e| e.to_string())?;
                    literals.push((did, std::sync::Arc::from(bytes.as_slice())));
                    literal_data.insert(bytes.clone(), did);
                }
            }
            if let Statement::CapabilityCall { cap, method, .. } = stmt {
                for s in [cap, method] {
                    if !ro_strings.contains_key(s) {
                        let did = jit
                            .declare_anonymous_data(false, false)
                            .map_err(|e| format!("declare rodata failed: {}", e))?;
                        let mut desc = DataDescription::new();
                        desc.define(s.as_bytes().to_vec().into_boxed_slice());
                        jit.define_data(did, &desc)
                            .map_err(|e| format!("define rodata failed: {}", e))?;
                        ro_strings.insert(s.clone(), did);
                    }
                }
            }
        }
    }

    // Intern arg-type descriptor arrays referenced by CapabilityCall.
    let mut cap_type_arrays: Vec<Vec<u32>> = Vec::new();
    let mut cap_type_data: Vec<cranelift_module::DataId> = Vec::new();
    for bb in &mir_func.blocks {
        for stmt in &bb.stmts {
            if let Statement::CapabilityCall { args, .. } = stmt {
                let mut ids = Vec::with_capacity(args.len());
                for a in args {
                    let ty = operand_type(mir_module, mir_func, a)?;
                    ids.push(intern_type(&ty));
                }
                let mut bytes = Vec::with_capacity(ids.len() * 4);
                for id in &ids {
                    bytes.extend_from_slice(&id.to_ne_bytes());
                }
                let did = jit
                    .declare_anonymous_data(false, false)
                    .map_err(|e| format!("declare cap types failed: {}", e))?;
                let mut desc = DataDescription::new();
                desc.define(bytes.into_boxed_slice());
                desc.set_align(4);
                jit.define_data(did, &desc)
                    .map_err(|e| format!("define cap types failed: {}", e))?;
                cap_type_arrays.push(ids);
                cap_type_data.push(did);
            }
        }
    }

    // Pre-intern all types needed by Rvalue::Alloc and CapabilityCall dst.
    let mut alloc_type_ids: HashMap<Type, u32> = HashMap::new();
    for bb in &mir_func.blocks {
        for stmt in &bb.stmts {
            match stmt {
                Statement::Assign {
                    rvalue: Rvalue::Alloc { ty, .. },
                    ..
                } => {
                    alloc_type_ids.entry(ty.clone()).or_insert_with(|| intern_type(ty));
                }
                Statement::CapabilityCall { dst: Some(p), .. } => {
                    let dty = place_ty(mir_module, mir_func, p)?;
                    alloc_type_ids.entry(dty.clone()).or_insert_with(|| intern_type(&dty));
                }
                _ => {}
            }
        }
    }

    // Import runtime functions into this Cranelift function.
    let mut builder = FunctionBuilder::new(&mut ctx.func, fb_ctx);
    let mut ro_globals: HashMap<String, cranelift_codegen::ir::GlobalValue> = HashMap::new();
    for (s, did) in &ro_strings {
        ro_globals.insert(s.clone(), jit.declare_data_in_func(*did, builder.func));
    }
    let literal_globals = literal_data.into_iter()
        .map(|(bytes, did)| (bytes, jit.declare_data_in_func(did, builder.func)))
        .collect();
    let mut cap_type_globals: Vec<cranelift_codegen::ir::GlobalValue> = Vec::new();
    for did in &cap_type_data {
        cap_type_globals.push(jit.declare_data_in_func(*did, builder.func));
    }

    let mut indirect_sig = Signature::new(call_conv);
    indirect_sig.params.push(AbiParam::new(ptr_ty));
    indirect_sig.params.push(AbiParam::new(ptr_ty));
    indirect_sig.params.push(AbiParam::new(ptr_ty));
    indirect_sig.returns.push(AbiParam::new(types::I32));
    let indirect_sig_ref = builder.import_signature(indirect_sig);

    let entry_cl = builder.create_block();
    builder.append_block_params_for_function_params(entry_cl);
    builder.switch_to_block(entry_cl);

    let params = builder.block_params(entry_cl);
    let ctx_ptr = params[0];
    let args_ptr = params[1];
    let ret_ptr = params[2];

    // Enforce max_call_depth parity with slime-vm before entering body.
    let saved_depth = builder.ins().load(types::I32, MemFlagsData::new(), ctx_ptr, CTX_CALL_DEPTH_OFF);
    let max_depth = builder.ins().load(types::I32, MemFlagsData::new(), ctx_ptr, CTX_MAX_CALL_DEPTH_OFF);
    let depth_ok = builder.ins().icmp(IntCC::UnsignedLessThan, saved_depth, max_depth);
    let depth_fail_blk = builder.create_block();
    let prologue_blk = builder.create_block();
    builder.ins().brif(depth_ok, prologue_blk, &[], depth_fail_blk, &[]);

    builder.switch_to_block(depth_fail_blk);
    let oom_code = builder.ins().iconst(types::I32, TrapCode::OutOfMemory as i64);
    let f = builder.ins().iconst(types::I32, mir_func.span.file as i64);
    let s = builder.ins().iconst(types::I32, mir_func.span.start as i64);
    let e = builder.ins().iconst(types::I32, mir_func.span.end as i64);
    let k = builder.ins().iconst(types::I32, TrapOperandKind::CallDepth as i64);
    let d0 = builder.ins().uextend(types::I64, saved_depth);
    let d1 = builder.ins().uextend(types::I64, max_depth);
    builder.ins().store(MemFlagsData::new(), f, ctx_ptr, CTX_TRAP_SPAN_FILE_OFF);
    builder.ins().store(MemFlagsData::new(), s, ctx_ptr, CTX_TRAP_SPAN_START_OFF);
    builder.ins().store(MemFlagsData::new(), e, ctx_ptr, CTX_TRAP_SPAN_END_OFF);
    builder.ins().store(MemFlagsData::new(), k, ctx_ptr, CTX_TRAP_OPERAND_KIND_OFF);
    builder.ins().store(MemFlagsData::new(), d0, ctx_ptr, CTX_TRAP_VAL0_OFF);
    builder.ins().store(MemFlagsData::new(), d1, ctx_ptr, CTX_TRAP_VAL1_OFF);
    builder.ins().store(MemFlagsData::new(), oom_code, ctx_ptr, CTX_TRAP_CODE_OFF);
    builder.ins().return_(&[oom_code]);

    builder.switch_to_block(prologue_blk);
    let next_depth = builder.ins().iadd_imm_s(saved_depth, 1);
    builder.ins().store(MemFlagsData::new(), next_depth, ctx_ptr, CTX_CALL_DEPTH_OFF);
    let fs_len = builder.ins().load(types::I32, MemFlagsData::new(), ctx_ptr, CTX_FRAME_STACK_LEN_OFF);
    let fs_ok = builder.ins().icmp(IntCC::UnsignedLessThan, saved_depth, fs_len);
    let fs_write = builder.create_block();
    let fs_done = builder.create_block();
    builder.ins().brif(fs_ok, fs_write, &[], fs_done, &[]);
    builder.switch_to_block(fs_write);
    let fs_ptr = builder.ins().load(ptr_ty, MemFlagsData::new(), ctx_ptr, CTX_FRAME_STACK_PTR_OFF);
    let slot_idx64 = builder.ins().uextend(types::I64, saved_depth);
    let slot_off = builder.ins().imul_imm_s(slot_idx64, 16);
    let slot_addr = builder.ins().iadd(fs_ptr, slot_off);
    let fid_val = builder.ins().iconst(types::I32, i64::from(mir_func.id.0));
    let no_file = builder.ins().iconst(types::I32, i64::from(u32::MAX));
    builder.ins().store(MemFlagsData::new(), fid_val, slot_addr, 0);
    builder.ins().store(MemFlagsData::new(), no_file, slot_addr, 4);
    builder.ins().jump(fs_done, &[]);
    builder.switch_to_block(fs_done);

    // Live-edit literals are read-only operands backed by this epoch, never
    // stack destinations. Their layout is fixed by the normalized function.
    let edit_base = if edit_words == 0 {
        None
    } else {
        let roots = builder.ins().load(ptr_ty, MemFlagsData::new(), ctx_ptr, crate::trampoline::CTX_EDIT_WORDS_OFF);
        let offset = i32::try_from(mir_func.id.index() * 8).map_err(|_| "too many JIT functions")?;
        Some(builder.ins().load(ptr_ty, MemFlagsData::new(), roots, offset))
    };
    let locals = &mir_func.locals[..mir_func.locals.len() - edit_words];
    // Failure returns skip the normal successor and its drops. Use the
    // verified ownership state *after* argument moves, excluding the result.
    let failures = if mir_func.locals.iter().any(|l| mir_module.type_needs_drop(&l.ty)
        || matches!(l.ty, Type::Ref { mutable: true, .. }))
    {
        let calls = mir_func.blocks.iter().filter_map(|bb| {
            matches!(bb.terminator, Terminator::Call { .. }).then_some(bb.id)
        }).collect();
        slime_mir::ownership::call_failure_drops(mir_module, mir_func, &calls)
    } else {
        Default::default()
    };
    let local_sizes = locals.iter().map(|l| type_size_abi(mir_module, &l.ty))
        .collect::<Result<Vec<_>, _>>()?;
    let sizes = local_sizes.iter().map(|&s| s.max(1)).collect::<Vec<_>>();
    let local_slots = frame::local_slots(
        &mut builder, mir_func, &sizes, &failures,
        !verify_memory && osr_entry.is_none() && coro_spec.is_none() && edit_words == 0,
    );

    let shadow_prologue_blk = verify_memory.then(|| builder.create_block());
    let is_coro = coro_spec.is_some();
    if is_coro {
        // Defer coro frame-pointer lookup + state dispatch until `FnLowerer` is built.
    } else if shadow_prologue_blk.is_none() {
        if let Some((_, present)) = osr_entry {
            for (i, &is_live) in present.iter().enumerate() {
                let sz = local_sizes[i];
                if sz == 0 {
                    continue;
                }
                let slot_addr = builder.ins().stack_addr(ptr_ty, local_slots[i], 0);
                if is_live {
                    let ty = &mir_func.locals[i].ty;
                    let raw = builder.ins().load(types::I64, MemFlagsData::new(), args_ptr, (i as i32) * 8);
                    if is_direct_arg_type(ty) {
                        store_direct_value(&mut builder, ty, raw, slot_addr);
                    } else {
                        emit_memcpy_raw(&mut builder, slot_addr, raw, sz);
                    }
                } else {
                    emit_memzero_raw(&mut builder, slot_addr, sz);
                }
            }
        } else {
            // Copy incoming arguments from `args_ptr` into local parameter stack slots.
            for i in 0..mir_func.param_count {
                let ty = &mir_func.locals[i].ty;
                let sz = local_sizes[i];
                let slot_addr = builder.ins().stack_addr(ptr_ty, local_slots[i], 0);
                let raw = builder.ins().load(types::I64, MemFlagsData::new(), args_ptr, (i as i32) * 8);
                if is_direct_arg_type(ty) {
                    store_direct_value(&mut builder, ty, raw, slot_addr);
                } else if sz > 0 {
                    emit_memcpy_raw(&mut builder, slot_addr, raw, sz);
                }
            }
            // Zero-initialize non-parameter locals so drops on uninitialized/moved slots are safe.
            for i in mir_func.param_count..locals.len() {
                let sz = local_sizes[i];
                if sz > 0 {
                    let slot_addr = builder.ins().stack_addr(ptr_ty, local_slots[i], 0);
                    emit_memzero_raw(&mut builder, slot_addr, sz);
                }
            }
        }
    } else if let Some(sp_blk) = shadow_prologue_blk {
        builder.ins().jump(sp_blk, &[]);
    }

    // Create Cranelift blocks for all MIR basic blocks.
    let mut mir_blocks: Vec<Block> = Vec::with_capacity(mir_func.blocks.len());
    for _ in &mir_func.blocks {
        mir_blocks.push(builder.create_block());
    }

    let target_mir_block = osr_entry.map_or(mir_func.entry_block, |(header, _)| header);
    let body_target = mir_blocks
        .get(target_mir_block.index())
        .copied()
        .ok_or_else(|| format!("invalid entry block {:?} in `{}`", target_mir_block, mir_func.name))?;
    let metered = !mir_module.test_step_limits.is_empty() || mir_module.has_function_budgets();
    let entry_target = if mir_func.step_budget.is_some() {
        builder.create_block()
    } else { body_target };
    if !is_coro && shadow_prologue_blk.is_none() {
        builder.ins().jump(entry_target, &[]);
    }

    let config = jit.target_config();
    let mut lowerer = FnLowerer {
        builder,
        module: mir_module,
        func: mir_func,
        ptr_ty,
        ctx_ptr,
        ret_ptr,
        saved_depth,
        edit_base,
        local_slots,
        local_sizes,
        mir_blocks,
        calls: Calls::new(jit, imports),
        indirect_sig_ref,
        ro_globals,
        literal_globals,
        cap_type_globals,
        cap_call_idx: 0,
        alloc_type_ids,
        verify_memory,
        current_span: mir_func.span,
        scratch: Vec::new(),
        scratch_cursor: 0,
        temp_slots: Vec::new(),
        coro_layout: None,
        coro_suspend_blocks: HashMap::new(),
    };

    if let Some((layout, sblks)) = coro_spec {
        let fp_call = lowerer.runtime_call(Helper::CoroFramePtr, &[lowerer.ctx_ptr])?;
        let fp = lowerer.builder.inst_results(fp_call)[0];
        let st_call = lowerer.runtime_call(Helper::CoroGetState, &[lowerer.ctx_ptr])?;
        let st = lowerer.builder.inst_results(st_call)[0];
        let init_blk = lowerer.builder.create_block();
        let mut sw = Switch::new();
        for (bid, state_id, kind) in sblks {
            let resume_blk = lowerer.builder.create_block();
            sw.set_entry(u128::from(state_id), resume_blk);
            lowerer
                .coro_suspend_blocks
                .insert(bid, (state_id, resume_blk, kind));
        }
        sw.emit(&mut lowerer.builder, st, init_blk);
        lowerer.builder.switch_to_block(init_blk);
        for i in 0..lowerer.local_slots.len() {
            if layout.local_offsets.get(i).copied().flatten().is_none() {
                let sz = lowerer.local_sizes[i];
                if sz > 0 {
                    let slot_addr =
                        lowerer
                            .builder
                            .ins()
                            .stack_addr(lowerer.ptr_ty, lowerer.local_slots[i], 0);
                    emit_memzero_raw(&mut lowerer.builder, slot_addr, sz);
                }
            }
        }
        lowerer.builder.ins().jump(entry_target, &[]);
        lowerer.coro_layout = Some((fp, layout));
    }

    if let Some(limit) = mir_func.step_budget {
        lowerer.builder.switch_to_block(entry_target);
        let bound = lowerer.builder.ins().iconst(types::I64, limit as i64);
        lowerer.runtime_call(Helper::EnterSteps, &[lowerer.ctx_ptr, bound])?;
        lowerer.builder.ins().jump(body_target, &[]);
    }

    for (bi, bb) in mir_func.blocks.iter().enumerate() {
        let cl_bb = lowerer.mir_blocks[bi];
        lowerer.builder.switch_to_block(cl_bb);
        if lowerer.verify_memory {
            let bid_v = lowerer.builder.ins().iconst(types::I32, bi as i64);
            let _ = lowerer.runtime_call(Helper::ShadowSetBlock, &[lowerer.ctx_ptr, bid_v])?;
        }
        let mut terminated = false;
        for (si, stmt) in bb.stmts.iter().enumerate() {
            lowerer.scratch_cursor = 0;
            if metered {
                lowerer.charge_step(stmt.span())?;
            }
            if lowerer.lower_stmt(bb, si, stmt)? {
                terminated = true;
                break;
            }
        }
        if !terminated {
            let drops = failures.get(&bb.id).map_or(&[][..], Vec::as_slice);
            lowerer.scratch_cursor = 0;
            if metered {
                lowerer.charge_step(bb.terminator.span())?;
            }
            lowerer.lower_terminator(bb, drops)?;
        }
    }

    if let Some(sp_blk) = shadow_prologue_blk {
        lowerer.emit_shadow_prologue(sp_blk, args_ptr, edit_words, entry_target, osr_entry.map(|(_, p)| p))?;
    }

    lowerer.builder.seal_all_blocks();
    lowerer.builder.finalize(config);

    frame::define_body(jit, fb_ctx, &mut ctx, cl_fid, mir_func)?;
    jit.clear_context(&mut ctx);

    Ok(cl_fid)
}

pub(crate) struct FnLowerer<'a, 'f> {
    pub(crate) builder: FunctionBuilder<'f>,
    pub(crate) module: &'a Module,
    pub(crate) func: &'a Function,
    pub(crate) ptr_ty: ClType,
    pub(crate) ctx_ptr: ClValue,
    pub(crate) ret_ptr: ClValue,
    pub(crate) saved_depth: ClValue,
    pub(crate) edit_base: Option<ClValue>,
    pub(crate) local_slots: Vec<StackSlot>,
    pub(crate) local_sizes: Vec<u32>,
    pub(crate) mir_blocks: Vec<Block>,
    pub(crate) calls: Calls<'a>,
    pub(crate) indirect_sig_ref: SigRef,
    pub(crate) literal_globals: HashMap<Vec<u8>, cranelift_codegen::ir::GlobalValue>,
    pub(crate) ro_globals: HashMap<String, cranelift_codegen::ir::GlobalValue>,
    pub(crate) cap_type_globals: Vec<cranelift_codegen::ir::GlobalValue>,
    pub(crate) cap_call_idx: usize,
    pub(crate) alloc_type_ids: HashMap<Type, u32>,
    pub(crate) verify_memory: bool,
    pub(crate) current_span: Span,
    // Instruction-local copies, distinct from addressable MIR locals.
    scratch: Vec<StackSlot>,
    scratch_cursor: usize,
    pub(crate) temp_slots: Vec<(StackSlot, u32)>,
    pub(crate) coro_layout: Option<(ClValue, std::sync::Arc<crate::conc::coro::CoroFrameLayout>)>,
    pub(crate) coro_suspend_blocks:
        HashMap<slime_mir::BlockId, (u32, Block, crate::conc::coro::CoroSuspendKind)>,
}

impl<'a, 'f> FnLowerer<'a, 'f> {
    pub(crate) fn local_addr(&mut self, index: usize) -> ClValue {
        if let Some((fp, ref layout)) = self.coro_layout {
            if let Some(off) = layout.local_offsets.get(index).copied().flatten() {
                return if off == 0 {
                    fp
                } else {
                    self.builder.ins().iadd_imm_s(fp, i64::from(off))
                };
            }
        }
        self.builder.ins().stack_addr(self.ptr_ty, self.local_slots[index], 0)
    }

    pub(crate) fn type_align(&self, ty: &Type) -> u32 {
        type_size_align_abi(self.module, ty).map_or(1, |(_, a)| a.max(1))
    }

    pub(crate) fn emit_shadow_check(
        &mut self,
        addr: ClValue,
        size: u32,
        align: u32,
        mode: AccessMode,
    ) -> Result<(), String> {
        if !self.verify_memory || size == 0 {
            return Ok(());
        }
        let sz_v = self.builder.ins().iconst(types::I32, i64::from(size));
        let al_v = self.builder.ins().iconst(types::I32, i64::from(align.max(1)));
        let md_v = self.builder.ins().iconst(types::I32, mode as i64);
        let sf_v = self.builder.ins().iconst(types::I32, i64::from(self.current_span.file));
        let ss_v = self.builder.ins().iconst(types::I32, i64::from(self.current_span.start));
        let se_v = self.builder.ins().iconst(types::I32, i64::from(self.current_span.end));
        let call = self.runtime_call(
            Helper::ShadowCheckAccess,
            &[self.ctx_ptr, addr, sz_v, al_v, md_v, sf_v, ss_v, se_v],
        )?;
        let status = self.builder.inst_results(call)[0];
        self.emit_check_callee_status(status, &[], &[])?;
        Ok(())
    }

    pub(crate) fn emit_shadow_check_off(
        &mut self,
        addr: ClValue,
        off: i32,
        size: u32,
        align: u32,
        mode: AccessMode,
    ) -> Result<(), String> {
        if !self.verify_memory || size == 0 {
            return Ok(());
        }
        let target = if off == 0 {
            addr
        } else {
            self.builder.ins().iadd_imm_s(addr, i64::from(off))
        };
        self.emit_shadow_check(target, size, align, mode)
    }

    pub(crate) fn emit_shadow_mark(
        &mut self,
        addr: ClValue,
        size: u32,
        action: SlotAction,
    ) -> Result<(), String> {
        if !self.verify_memory || size == 0 {
            return Ok(());
        }
        let sz_v = self.builder.ins().iconst(types::I32, i64::from(size));
        let act_v = self.builder.ins().iconst(types::I32, action as i64);
        let _ = self.runtime_call(Helper::ShadowMarkSlot, &[self.ctx_ptr, addr, sz_v, act_v])?;
        Ok(())
    }

    pub(crate) fn emit_memcpy(
        &mut self,
        dst: ClValue,
        src: ClValue,
        size: u32,
        src_align: u32,
        dst_align: u32,
    ) -> Result<(), String> {
        if size == 0 {
            return Ok(());
        }
        self.emit_shadow_check(src, size, src_align, AccessMode::ReadInit)?;
        self.emit_shadow_check(dst, size, dst_align, AccessMode::Write)?;
        emit_memcpy_raw(&mut self.builder, dst, src, size);
        Ok(())
    }

    pub(crate) fn emit_memzero(&mut self, dst: ClValue, size: u32, align: u32) -> Result<(), String> {
        if size == 0 {
            return Ok(());
        }
        self.emit_shadow_check(dst, size, align, AccessMode::Write)?;
        emit_memzero_raw(&mut self.builder, dst, size);
        Ok(())
    }

    pub(crate) fn emit_shadow_prologue(
        &mut self,
        sp_blk: Block,
        args_ptr: ClValue,
        edit_words: usize,
        entry_target: Block,
        osr_present: Option<&[bool]>,
    ) -> Result<(), String> {
        self.builder.switch_to_block(sp_blk);
        self.current_span = self.func.span;
        let fid_v = self.builder.ins().iconst(types::I32, i64::from(self.func.id.0));
        let bid_v = self
            .builder
            .ins()
            .iconst(types::I32, i64::from(self.func.entry_block.0));
        let sf_v = self.builder.ins().iconst(types::I32, i64::from(self.func.span.file));
        let ss_v = self.builder.ins().iconst(types::I32, i64::from(self.func.span.start));
        let se_v = self.builder.ins().iconst(types::I32, i64::from(self.func.span.end));
        let push_call = self.runtime_call(
            Helper::ShadowFramePush,
            &[self.ctx_ptr, fid_v, bid_v, sf_v, ss_v, se_v],
        )?;
        let push_status = self.builder.inst_results(push_call)[0];
        let push_bad = self.builder.ins().icmp_imm_s(IntCC::NotEqual, push_status, 0);
        let fail_blk = self.builder.create_block();
        let reg_blk = self.builder.create_block();
        self.builder.ins().brif(push_bad, fail_blk, &[], reg_blk, &[]);
        self.builder.switch_to_block(fail_blk);
        self.builder
            .ins()
            .store(MemFlagsData::new(), self.saved_depth, self.ctx_ptr, CTX_CALL_DEPTH_OFF);
        self.builder.ins().return_(&[push_status]);

        self.builder.switch_to_block(reg_blk);
        let align16 = self.builder.ins().iconst(types::I32, 16);
        let mode_uninit = self.builder.ins().iconst(types::I32, 0);
        let mode_ro = self.builder.ins().iconst(types::I32, 2);

        let local_count = self.local_slots.len();
        for i in 0..local_count {
            let sz = self.local_sizes[i];
            if sz == 0 {
                continue;
            }
            let slot_addr = self.builder.ins().stack_addr(self.ptr_ty, self.local_slots[i], 0);
            let sz_v = self.builder.ins().iconst(types::I32, i64::from(sz));
            let _ = self.runtime_call(
                Helper::ShadowRegisterSlot,
                &[self.ctx_ptr, slot_addr, sz_v, align16, mode_uninit],
            )?;
        }
        let temps = self.temp_slots.clone();
        for (ss, sz) in temps {
            let slot_addr = self.builder.ins().stack_addr(self.ptr_ty, ss, 0);
            let sz_v = self.builder.ins().iconst(types::I32, i64::from(sz));
            let _ = self.runtime_call(
                Helper::ShadowRegisterSlot,
                &[self.ctx_ptr, slot_addr, sz_v, align16, mode_uninit],
            )?;
        }
        if let Some(base) = self.edit_base {
            let sz_v = self.builder.ins().iconst(types::I32, (edit_words * 8) as i64);
            let al8 = self.builder.ins().iconst(types::I32, 8);
            let _ = self.runtime_call(
                Helper::ShadowRegisterSlot,
                &[self.ctx_ptr, base, sz_v, al8, mode_ro],
            )?;
        }

        // Copy incoming parameters (or live OSR locals) with full shadow verification.
        if let Some(present) = osr_present {
            for (i, &is_live) in present.iter().enumerate() {
                let sz = self.local_sizes[i];
                if sz == 0 {
                    continue;
                }
                let slot_addr = self.builder.ins().stack_addr(self.ptr_ty, self.local_slots[i], 0);
                if is_live {
                    let ty = self.func.locals[i].ty.clone();
                    self.emit_shadow_check_off(args_ptr, (i as i32) * 8, 8, 8, AccessMode::ReadInit)?;
                    let raw = self.builder.ins().load(types::I64, MemFlagsData::new(), args_ptr, (i as i32) * 8);
                    let align = self.type_align(&ty);
                    if is_direct_arg_type(&ty) {
                        self.emit_shadow_check(slot_addr, sz, align, AccessMode::Write)?;
                        store_direct_value(&mut self.builder, &ty, raw, slot_addr);
                    } else {
                        self.emit_memcpy(slot_addr, raw, sz, align, align)?;
                    }
                } else {
                    emit_memzero_raw(&mut self.builder, slot_addr, sz);
                }
            }
        } else {
            for i in 0..self.func.param_count {
                let ty = self.func.locals[i].ty.clone();
                let sz = self.local_sizes[i];
                let slot_addr = self.builder.ins().stack_addr(self.ptr_ty, self.local_slots[i], 0);
                self.emit_shadow_check_off(args_ptr, (i as i32) * 8, 8, 8, AccessMode::ReadInit)?;
                let raw = self.builder.ins().load(types::I64, MemFlagsData::new(), args_ptr, (i as i32) * 8);
                if is_direct_arg_type(&ty) {
                    if sz > 0 {
                        let align = self.type_align(&ty);
                        self.emit_shadow_check(slot_addr, sz, align, AccessMode::Write)?;
                        store_direct_value(&mut self.builder, &ty, raw, slot_addr);
                    }
                } else if sz > 0 {
                    let align = self.type_align(&ty);
                    self.emit_memcpy(slot_addr, raw, sz, align, align)?;
                }
            }
            // Drop-safety zeroing for non-parameter locals intentionally leaves them uninitialized in shadow state.
            for i in self.func.param_count..local_count {
                let sz = self.local_sizes[i];
                if sz > 0 {
                    let slot_addr = self.builder.ins().stack_addr(self.ptr_ty, self.local_slots[i], 0);
                    emit_memzero_raw(&mut self.builder, slot_addr, sz);
                }
            }
        }
        self.builder.ins().jump(entry_target, &[]);
        Ok(())
    }

    pub(crate) fn temp_slot(&mut self, bytes: u32) -> (StackSlot, ClValue) {
        self.stack_storage(bytes, true)
    }

    pub(crate) fn stack_storage(&mut self, bytes: u32, statement_only: bool) -> (StackSlot, ClValue) {
        let size = bytes.max(1);
        // A statement completes all reads of its operands, argument buffer
        // and result staging area before control passes to its successor.
        // Simultaneously live operands still require disjoint slots. Shadow
        // memory tracks exact bounds, and suspended calls keep separate state.
        let reuse = statement_only && !self.verify_memory && self.coro_layout.is_none();
        if reuse {
            let index = self.scratch_cursor;
            self.scratch_cursor += 1;
            if let Some(&ss) = self.scratch.get(index) {
                let slot = &mut self.builder.func.sized_stack_slots[ss];
                slot.size = slot.size.max(size);
                return (ss, self.builder.ins().stack_addr(self.ptr_ty, ss, 0));
            }
        }
        let ss = self.builder.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            size,
            4,
        ));
        if reuse {
            self.scratch.push(ss);
        }
        if self.verify_memory {
            self.temp_slots.push((ss, size));
        }
        let addr = self.builder.ins().stack_addr(self.ptr_ty, ss, 0);
        (ss, addr)
    }

    pub(crate) fn emit_return_code(&mut self, code: ClValue) -> Result<(), String> {
        if self.func.step_budget.is_some() {
            self.runtime_call(Helper::LeaveSteps, &[self.ctx_ptr])?;
        }
        let is_ok = self.builder.ins().icmp_imm_s(IntCC::Equal, code, 0);
        let cur_depth = self
            .builder
            .ins()
            .load(types::I32, MemFlagsData::new(), self.ctx_ptr, CTX_CALL_DEPTH_OFF);
        let restore_depth = self.builder.ins().select(is_ok, self.saved_depth, cur_depth);
        self.builder
            .ins()
            .store(MemFlagsData::new(), restore_depth, self.ctx_ptr, CTX_CALL_DEPTH_OFF);
        let ret_code = if self.verify_memory {
            let call = self.runtime_call(Helper::ShadowFramePop, &[self.ctx_ptr])?;
            let pop_status = self.builder.inst_results(call)[0];
            let is_ok = self.builder.ins().icmp_imm_s(IntCC::Equal, code, 0);
            self.builder.ins().select(is_ok, pop_status, code)
        } else {
            code
        };
        self.builder.ins().return_(&[ret_code]);
        Ok(())
    }

    pub(crate) fn emit_trap_now(&mut self, code: TrapCode, span: Span) -> Result<(), String> {
        let z = self.builder.ins().iconst(types::I64, 0);
        self.emit_trap_now_ops(code, TrapOperandKind::None, z, z, span)
    }

    pub(crate) fn emit_trap_now_ops(
        &mut self,
        code: TrapCode,
        kind: TrapOperandKind,
        val0: ClValue,
        val1: ClValue,
        span: Span,
    ) -> Result<(), String> {
        let c = self.builder.ins().iconst(types::I32, code as i64);
        let f = self.builder.ins().iconst(types::I32, span.file as i64);
        let s = self.builder.ins().iconst(types::I32, span.start as i64);
        let e = self.builder.ins().iconst(types::I32, span.end as i64);
        let k = self.builder.ins().iconst(types::I32, kind as i64);
        self.builder.ins().store(MemFlagsData::new(), f, self.ctx_ptr, CTX_TRAP_SPAN_FILE_OFF);
        self.builder.ins().store(MemFlagsData::new(), s, self.ctx_ptr, CTX_TRAP_SPAN_START_OFF);
        self.builder.ins().store(MemFlagsData::new(), e, self.ctx_ptr, CTX_TRAP_SPAN_END_OFF);
        self.builder.ins().store(MemFlagsData::new(), k, self.ctx_ptr, CTX_TRAP_OPERAND_KIND_OFF);
        self.builder.ins().store(MemFlagsData::new(), val0, self.ctx_ptr, CTX_TRAP_VAL0_OFF);
        self.builder.ins().store(MemFlagsData::new(), val1, self.ctx_ptr, CTX_TRAP_VAL1_OFF);
        self.builder.ins().store(MemFlagsData::new(), c, self.ctx_ptr, CTX_TRAP_CODE_OFF);
        self.emit_return_code(c)
    }

    pub(crate) fn emit_trap_if(&mut self, cond: ClValue, code: TrapCode, span: Span) -> Result<(), String> {
        let z = self.builder.ins().iconst(types::I64, 0);
        self.emit_trap_if_ops(cond, code, TrapOperandKind::None, z, z, span)
    }

    pub(crate) fn emit_trap_if_ops(
        &mut self,
        cond: ClValue,
        code: TrapCode,
        kind: TrapOperandKind,
        val0: ClValue,
        val1: ClValue,
        span: Span,
    ) -> Result<(), String> {
        let trap_blk = self.builder.create_block();
        let ok_blk = self.builder.create_block();
        self.builder.ins().brif(cond, trap_blk, &[], ok_blk, &[]);
        self.builder.switch_to_block(trap_blk);
        self.emit_trap_now_ops(code, kind, val0, val1, span)?;
        self.builder.switch_to_block(ok_blk);
        Ok(())
    }

    pub(crate) fn value_as_u64(&mut self, v: ClValue, signed: bool) -> ClValue {
        let ty = self.builder.func.dfg.value_type(v);
        match ty {
            types::I64 => v,
            types::I32 if signed => self.builder.ins().sextend(types::I64, v),
            types::I32 => self.builder.ins().uextend(types::I64, v),
            types::F32 => {
                let bits32 = self.builder.ins().bitcast(types::I32, MemFlagsData::new(), v);
                self.builder.ins().uextend(types::I64, bits32)
            }
            types::F64 => self.builder.ins().bitcast(types::I64, MemFlagsData::new(), v),
            _ => self.builder.ins().uextend(types::I64, v),
        }
    }

    fn charge_step(&mut self, span: Span) -> Result<(), String> {
        let call = self.runtime_call(Helper::ChargeStep, &[self.ctx_ptr])?;
        let status = self.builder.inst_results(call)[0];
        self.emit_check_status(status, span)
    }

    pub(crate) fn emit_check_status(&mut self, status: ClValue, span: Span) -> Result<(), String> {
        let is_err = self.builder.ins().icmp_imm_s(IntCC::NotEqual, status, 0);
        let trap_blk = self.builder.create_block();
        let rec_blk = self.builder.create_block();
        let exit_blk = self.builder.create_block();
        let ok_blk = self.builder.create_block();
        self.builder.ins().brif(is_err, trap_blk, &[], ok_blk, &[]);
        self.builder.switch_to_block(trap_blk);
        let existing = self.builder.ins().load(types::I32, MemFlagsData::new(), self.ctx_ptr, CTX_TRAP_CODE_OFF);
        let unset = self.builder.ins().icmp_imm_s(IntCC::Equal, existing, 0);
        self.builder.ins().brif(unset, rec_blk, &[], exit_blk, &[]);
        self.builder.switch_to_block(rec_blk);
        let f = self.builder.ins().iconst(types::I32, span.file as i64);
        let s = self.builder.ins().iconst(types::I32, span.start as i64);
        let e = self.builder.ins().iconst(types::I32, span.end as i64);
        self.builder.ins().store(MemFlagsData::new(), f, self.ctx_ptr, CTX_TRAP_SPAN_FILE_OFF);
        self.builder.ins().store(MemFlagsData::new(), s, self.ctx_ptr, CTX_TRAP_SPAN_START_OFF);
        self.builder.ins().store(MemFlagsData::new(), e, self.ctx_ptr, CTX_TRAP_SPAN_END_OFF);
        self.builder.ins().store(MemFlagsData::new(), status, self.ctx_ptr, CTX_TRAP_CODE_OFF);
        self.builder.ins().jump(exit_blk, &[]);
        self.builder.switch_to_block(exit_blk);
        self.emit_return_code(status)?;
        self.builder.switch_to_block(ok_blk);
        Ok(())
    }

    pub(crate) fn emit_check_callee_status(
        &mut self,
        status: ClValue,
        glue: &[(LocalId, slime_mir::FuncId)],
        drops: &[LocalId],
    ) -> Result<(), String> {
        let is_err = self.builder.ins().icmp_imm_s(IntCC::NotEqual, status, 0);
        let trap_blk = self.builder.create_block();
        let ok_blk = self.builder.create_block();
        self.builder.ins().brif(is_err, trap_blk, &[], ok_blk, &[]);
        self.builder.switch_to_block(trap_blk);
        // The original failure remains the observable status. Run lexical
        // cleanup of scalar handles before dropping collection storage.
        for &(local, fid) in glue {
            let slot = self.local_addr(local.index());
            let arg = if self.module.functions[fid.index()].intrinsic.is_some() {
                slot
            } else {
                let (_, addr) = self.temp_slot(8);
                self.emit_shadow_check(addr, 8, 8, AccessMode::Write)?;
                self.builder.ins().store(MemFlagsData::new(), slot, addr, 0);
                addr
            };
            let (_, ret) = self.temp_slot(8);
            emit_stub_dispatch_fid(&mut self.builder, self.ptr_ty, self.indirect_sig_ref, self.ctx_ptr, fid, arg, ret);
        }
        for &local in drops {
            let slot = self.local_addr(local.index());
            self.emit_drop_at(slot, &self.func.locals[local.index()].ty, self.current_span)?;
        }
        self.emit_return_code(status)?;
        self.builder.switch_to_block(ok_blk);
        Ok(())
    }



    pub(crate) fn load_ptr_checked(&mut self, addr: ClValue, off: i32) -> Result<ClValue, String> {
        self.emit_shadow_check_off(addr, off, 8, 8, AccessMode::ReadInit)?;
        Ok(self.builder.ins().load(self.ptr_ty, MemFlagsData::new(), addr, off))
    }

    // HostArg owns the backing storage. These ABI checks establish bounds and
    // alignment, but cannot establish provenance for an arbitrary raw pointer.




















    /// Lowers a statement; returns `true` if execution definitely trapped/terminated early.
    pub(crate) fn lower_stmt(
        &mut self,
        block: &slime_mir::BasicBlock,
        stmt_idx: usize,
        stmt: &Statement,
    ) -> Result<bool, String> {
        match stmt {
            stmt @ Statement::CapabilityCall { .. } => self.lower_capability_call_stmt(stmt),
            stmt @ (Statement::ColumnsClear { .. } | Statement::ColumnsPop { .. } | Statement::ColumnsPush { .. } | Statement::ColumnsRemove { .. } | Statement::ColumnsReserve { .. } | Statement::ColumnsRetainMut { .. } | Statement::ColumnsSetAt { .. } | Statement::ColumnsSwapRemove { .. } | Statement::ColumnsWithAt { .. } | Statement::TableForEachPairMut { .. } | Statement::TablePairMut { .. } | Statement::TableRemove { .. } | Statement::TableReserve { .. } | Statement::TableRetainMut { .. } | Statement::TableSet { .. } | Statement::TableSetAt { .. } | Statement::TableSwapRemove { .. } | Statement::TableTake { .. }) => self.lower_collection_stmt(block, stmt_idx, stmt),
            stmt @ Statement::Print { .. } => self.lower_print_stmt(stmt),
            Statement::Nop { .. } => Ok(false),
            Statement::StorageLive { local, span } => {
                self.current_span = *span;
                let sz = self.local_sizes[local.index()];
                if sz > 0 {
                    let addr = self.local_addr(local.index());
                    emit_memzero_raw(&mut self.builder, addr, sz);
                    self.emit_shadow_mark(addr, sz, SlotAction::MarkUninit)?;
                }
                Ok(false)
            }
            Statement::StorageDead { local, span } => {
                self.current_span = *span;
                let ty = self.func.locals[local.index()].ty.clone();
                let addr = self.local_addr(local.index());
                self.emit_drop_at(addr, &ty, *span)?;
                let sz = self.local_sizes[local.index()];
                if sz > 0 {
                    emit_memzero_raw(&mut self.builder, addr, sz);
                    self.emit_shadow_mark(addr, sz, SlotAction::Dead)?;
                }
                Ok(false)
            }
            Statement::Drop { place, span } => {
                self.current_span = *span;
                let (addr, ty) = self.compute_place_addr(place, *span)?;
                self.emit_drop_at(addr, &ty, *span)?;
                Ok(false)
            }
            Statement::Assert { cond, code, span } => {
                self.current_span = *span;
                let (c, _) = self.eval_operand_scalar(cond, *span)?;
                let is_false = self.builder.ins().icmp_imm_s(IntCC::Equal, c, 0);
                if *code == TrapCode::Panic {
                    if let Some(op) = slime_mir::trap::task_status_for_assert(self.module, self.func, block, stmt_idx) {
                        let (status, _) = self.eval_operand_scalar(&op, *span)?;
                        let child = self.value_as_u64(status, false);
                        let zero = self.builder.ins().iconst(types::I64, 0);
                        self.emit_trap_if_ops(is_false, *code, TrapOperandKind::TaskFailure, child, zero, *span)?;
                        return Ok(false);
                    }
                }
                if *code == TrapCode::InvalidRefinement {
                    if let Some((op, ty)) =
                        slime_mir::refinement_operand_for_assert(self.func, block, stmt_idx, cond)
                    {
                        let (rv, _) = self.eval_operand_scalar(&op, *span)?;
                        let (kind, signed) = match ty {
                            Type::I32 | Type::I64 => (TrapOperandKind::RefinementI64, true),
                            Type::U32 | Type::U64 => (TrapOperandKind::RefinementU64, false),
                            Type::F32 => (TrapOperandKind::RefinementF32, false),
                            Type::F64 => (TrapOperandKind::RefinementF64, false),
                            _ => (TrapOperandKind::None, false),
                        };
                        if kind != TrapOperandKind::None {
                            let v0 = self.value_as_u64(rv, signed);
                            let zero = self.builder.ins().iconst(types::I64, 0);
                            self.emit_trap_if_ops(is_false, *code, kind, v0, zero, *span)?;
                            return Ok(false);
                        }
                    }
                }
                self.emit_trap_if(is_false, *code, *span)?;
                Ok(false)
            }
            Statement::Assign { place, rvalue, span } => {
                self.current_span = *span;
                let dst_ty = place_ty(self.module, self.func, place)?;
                // Scalar expressions consume their inputs before the single store.
                // Projected destinations must still be checked after evaluating the RHS.
                if place.projections.is_empty() && dst_ty.is_ordered_scalar() {
                    let (addr, _) = self.compute_place_addr(place, *span)?;
                    self.eval_rvalue_into(rvalue, addr, &dst_ty, *span)?;
                    return Ok(false);
                }
                let dst_sz = stack_slot_size(self.module, &dst_ty)?;
                let (_, tmp_addr) = self.temp_slot(dst_sz);
                self.eval_rvalue_into(rvalue, tmp_addr, &dst_ty, *span)?;
                let (dst_addr, _) = self.compute_place_addr(place, *span)?;
                let (actual_sz, align) = type_size_align_abi(self.module, &dst_ty)
                    .ok_or_else(|| format!("cannot compute ABI size for type {:?}", dst_ty))?;
                if actual_sz > 0 {
                    self.emit_memcpy(dst_addr, tmp_addr, actual_sz, align, align)?;
                }
                Ok(false)
            }
            Statement::WriteGlobal { global, value, span } => {
                let (tmp_addr, ty) = self.eval_operand_temp(value, *span)?;
                let sz = type_size_abi(self.module, &ty)?;
                let gid_val = self.builder.ins().iconst(types::I32, global.0 as i64);
                let sz_val = self.builder.ins().iconst(types::I32, sz as i64);
                let call = self.runtime_call(
                    Helper::WriteGlobal,
                    &[self.ctx_ptr, gid_val, tmp_addr, sz_val],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span)?;
                Ok(false)
            }
            Statement::Swap { a, b, span } => {
                let (pa, ta) = self.compute_place_addr(a, *span)?;
                let (pb, _tb) = self.compute_place_addr(b, *span)?;
                let (sz, align) = type_size_align_abi(self.module, &ta)
                    .ok_or_else(|| format!("invalid swap layout for {:?}", ta))?;
                if sz > 0 {
                    let diff = self.builder.ins().icmp(IntCC::NotEqual, pa, pb);
                    let swap_bb = self.builder.create_block();
                    let done_bb = self.builder.create_block();
                    self.builder.ins().brif(diff, swap_bb, &[], done_bb, &[]);
                    self.builder.switch_to_block(swap_bb);
                    self.builder.seal_block(swap_bb);
                    let (_, tmp) = self.temp_slot(sz);
                    self.emit_memcpy(tmp, pa, sz, align, align)?;
                    self.emit_memcpy(pa, pb, sz, align, align)?;
                    self.emit_memcpy(pb, tmp, sz, align, align)?;
                    self.builder.ins().jump(done_bb, &[]);
                    self.builder.switch_to_block(done_bb);
                    self.builder.seal_block(done_bb);
                }
                Ok(false)
            }
}
    }











    pub(crate) fn lower_terminator(&mut self, block: &slime_mir::BasicBlock, drops: &[LocalId]) -> Result<(), String> {
        let term = &block.terminator;
        match term {
            term @ Terminator::Call { .. } => self.lower_call_term(block, drops, term),
            Terminator::Goto(b) => {
                self.builder.ins().jump(self.mir_blocks[b.index()], &[]);
                Ok(())
            }
            Terminator::Branch { cond, then_block, else_block, span } => {
                let (c, _) = self.eval_operand_scalar(cond, *span)?;
                self.builder.ins().brif(
                    c,
                    self.mir_blocks[then_block.index()],
                    &[],
                    self.mir_blocks[else_block.index()],
                    &[],
                );
                Ok(())
            }
            Terminator::SwitchInt { discr, targets, otherwise, span } => {
                let (v, ty) = self.eval_operand_scalar(discr, *span)?;
                let dv = match ty {
                    Type::Bool | Type::U32 => self.builder.ins().uextend(types::I64, v),
                    Type::I32 => self.builder.ins().sextend(types::I64, v),
                    Type::I64 | Type::U64 => v,
                    _ => return Err(format!("SwitchInt on unsupported type {:?}", ty)),
                };
                let mut sw = Switch::new();
                let mut seen = HashSet::new();
                for &(key, target) in targets {
                    if seen.insert(key) {
                        sw.set_entry(key as u128, self.mir_blocks[target.index()]);
                    }
                }
                sw.emit(&mut self.builder, dv, self.mir_blocks[otherwise.index()]);
                Ok(())
            }
            Terminator::Return { value, span } => {
                self.current_span = *span;
                let (sz, align) = type_size_align_abi(self.module, &self.func.ret_ty)
                    .ok_or_else(|| format!("cannot compute ABI size for type {:?}", self.func.ret_ty))?;
                let (tmp_addr, _) = self.eval_operand_temp(value, *span)?;
                if sz > 0 {
                    let non_null = self.builder.ins().icmp_imm_s(IntCC::NotEqual, self.ret_ptr, 0);
                    let copy_blk = self.builder.create_block();
                    let done_blk = self.builder.create_block();
                    self.builder.ins().brif(non_null, copy_blk, &[], done_blk, &[]);
                    self.builder.switch_to_block(copy_blk);
                    self.emit_memcpy(self.ret_ptr, tmp_addr, sz, align, 1)?;
                    self.builder.ins().jump(done_blk, &[]);
                    self.builder.switch_to_block(done_blk);
                }
                let ok_code = self.builder.ins().iconst(types::I32, 0);
                self.emit_return_code(ok_code)?;
                Ok(())
            }
            Terminator::Trap { code, span } => {
                self.current_span = *span;
                if *code == TrapCode::Panic {
                    if let Some(op) = slime_mir::trap::task_status_for_trap(self.module, self.func, *span) {
                        let (status, _) = self.eval_operand_scalar(&op, *span)?;
                        let child = self.value_as_u64(status, false);
                        let zero = self.builder.ins().iconst(types::I64, 0);
                        return self.emit_trap_now_ops(*code, TrapOperandKind::TaskFailure, child, zero, *span);
                    }
                }
                self.emit_trap_now(*code, *span)?;
                Ok(())
            }
            Terminator::Unreachable { span } => {
                self.current_span = *span;
                self.emit_trap_now(TrapCode::Unreachable, *span)?;
                Ok(())
            }
        }
    }

    pub(crate) fn eval_rvalue_into(
        &mut self,
        rv: &Rvalue,
        dst_addr: ClValue,
        dst_ty: &Type,
        span: Span,
    ) -> Result<(), String> {
        match rv {
            rv @ (Rvalue::BufferView { .. } | Rvalue::ColumnsCap { .. } | Rvalue::ColumnsGetAt { .. } | Rvalue::ColumnsIntoTable { .. } | Rvalue::ColumnsLen { .. } | Rvalue::ColumnsNew { .. } | Rvalue::ColumnsProject { .. } | Rvalue::ColumnsTryPush { .. } | Rvalue::ColumnsViewField { .. } | Rvalue::ColumnsViewLen { .. } | Rvalue::FreezeBuffer { .. } | Rvalue::Len { .. } | Rvalue::SliceOffset { .. } | Rvalue::Subslice { .. } | Rvalue::TableContains { .. } | Rvalue::TableGet { .. } | Rvalue::TableGetAt { .. } | Rvalue::TableGetMut { .. } | Rvalue::TableHandleAt { .. } | Rvalue::TableInsert { .. } | Rvalue::TableIntoColumns { .. } | Rvalue::TableLen { .. } | Rvalue::BufferCapacity { .. } | Rvalue::TableMetric { .. } | Rvalue::TableNew { .. } | Rvalue::TableTryInsert { .. }) => self.eval_collection_rvalue_into(rv, dst_addr, dst_ty, span),
            Rvalue::Use(op) => {
                self.eval_operand_into(op, dst_addr, span)?;
                Ok(())
            }
            Rvalue::Borrow { place, .. } => {
                let (addr, src_ty) = self.compute_place_addr(place, span)?;
                if matches!(dst_ty, Type::Slice { .. }) {
                    match src_ty {
                        Type::Array(_, n) => {
                            self.emit_shadow_check(dst_addr, NATIVE_SLICE_SIZE, 8, AccessMode::Write)?;
                            self.builder.ins().store(
                                MemFlagsData::new(),
                                addr,
                                dst_addr,
                                NATIVE_SLICE_PTR_OFF as i32,
                            );
                            let len64 = self.builder.ins().iconst(types::I64, n as i64);
                            self.builder.ins().store(
                                MemFlagsData::new(),
                                len64,
                                dst_addr,
                                NATIVE_SLICE_LEN_OFF as i32,
                            );
                        }
                        Type::Slice { .. } => {
                            self.emit_memcpy(dst_addr, addr, NATIVE_SLICE_SIZE, 8, 8)?;
                        }
                        _ => {
                            self.emit_shadow_check(dst_addr, NATIVE_SLICE_SIZE, 8, AccessMode::Write)?;
                            self.builder.ins().store(
                                MemFlagsData::new(),
                                addr,
                                dst_addr,
                                NATIVE_SLICE_PTR_OFF as i32,
                            );
                            let one = self.builder.ins().iconst(types::I64, 1);
                            self.builder.ins().store(
                                MemFlagsData::new(),
                                one,
                                dst_addr,
                                NATIVE_SLICE_LEN_OFF as i32,
                            );
                        }
                    }
                } else {
                    self.emit_shadow_check(dst_addr, 8, 8, AccessMode::Write)?;
                    self.builder.ins().store(MemFlagsData::new(), addr, dst_addr, 0);
                }
                Ok(())
            }
            Rvalue::BinaryOp { op, lhs, rhs } => self.eval_binop_into(*op, lhs, rhs, dst_addr, span),
            Rvalue::UnaryOp { op, operand } => self.eval_unop_into(*op, operand, dst_addr, span),
            Rvalue::Cast { kind, operand } => {
                let v = self.eval_cast(*kind, operand, span)?;
                self.store_scalar(dst_addr, dst_ty, v)?;
                Ok(())
            }
            Rvalue::Aggregate { kind, operands } => {
                self.eval_aggregate_into(kind, operands, dst_addr, span)
            }
            Rvalue::EnumTag(place) => {
                let (addr, _) = self.compute_place_addr(place, span)?;
                self.emit_shadow_check(addr, 4, 4, AccessMode::ReadInit)?;
                let tag = self.builder.ins().load(types::I32, MemFlagsData::new(), addr, 0);
                self.emit_shadow_check(dst_addr, 4, 4, AccessMode::Write)?;
                self.builder.ins().store(MemFlagsData::new(), tag, dst_addr, 0);
                Ok(())
            }
            Rvalue::HandleParts(op) => {
                let (src, _) = self.eval_operand_temp(op, span)?;
                self.emit_shadow_check(src, 12, 4, AccessMode::ReadInit)?;
                self.emit_shadow_check(dst_addr, 12, 4, AccessMode::Write)?;
                for off in [0i32, 4, 8] {
                    let w = self.builder.ins().load(types::I32, MemFlagsData::new(), src, off);
                    self.builder.ins().store(MemFlagsData::new(), w, dst_addr, off);
                }
                Ok(())
            }
            Rvalue::StaticBytes(bytes) => {
                let ptr = self.builder.ins().symbol_value(self.ptr_ty, self.literal_globals[bytes]);
                let len = self.builder.ins().iconst(types::I64, bytes.len() as i64);
                self.emit_shadow_check(dst_addr, NATIVE_SLICE_SIZE, 8, AccessMode::Write)?;
                self.builder.ins().store(MemFlagsData::new(), ptr, dst_addr, NATIVE_SLICE_PTR_OFF as i32);
                self.builder.ins().store(MemFlagsData::new(), len, dst_addr, NATIVE_SLICE_LEN_OFF as i32);
                Ok(())
            }
            Rvalue::ReadGlobal(gid) => {
                let sz = type_size_abi(self.module, dst_ty)?;
                let gid_val = self.builder.ins().iconst(types::I32, gid.0 as i64);
                let sz_val = self.builder.ins().iconst(types::I32, sz as i64);
                let call = self.runtime_call(
                    Helper::ReadGlobal,
                    &[self.ctx_ptr, gid_val, dst_addr, sz_val],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
                Ok(())
            }
            Rvalue::Alloc { ty, count } => {
                let tid = *self.alloc_type_ids.get(ty).ok_or("missing alloc type id")?;
                let tid_val = self.builder.ins().iconst(types::I32, tid as i64);
                let (cnt_val, _) = self.eval_operand_scalar(count, span)?;
                let call = self.runtime_call(
                    Helper::Alloc,
                    &[self.ctx_ptr, tid_val, cnt_val, dst_addr],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
                Ok(())
            }
        }
    }














}

fn sanitize_name(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect()
}

pub(crate) fn vec_or_mat_len(ty: &Type) -> usize {
    match ty {
        Type::Vec2 => 2,
        Type::Vec3 => 3,
        Type::Vec4 => 4,
        Type::Mat4 => 16,
        _ => 0,
    }
}

pub(crate) fn scalar_cl_ty(ty: &Type) -> ClType {
    match ty {
        Type::Bool => types::I8,
        Type::I32 | Type::U32 => types::I32,
        Type::F32 => types::F32,
        Type::F64 => types::F64,
        _ => types::I64,
    }
}

pub(crate) fn signed_min_max(builder: &mut FunctionBuilder<'_>, ty: ClType) -> (ClValue, ClValue) {
    if ty == types::I32 {
        (
            builder.ins().iconst(ty, i32::MIN as i64),
            builder.ins().iconst(ty, i32::MAX as i64),
        )
    } else {
        (
            builder.ins().iconst(ty, i64::MIN),
            builder.ins().iconst(ty, i64::MAX),
        )
    }
}

pub(crate) fn scalar_to_u64(builder: &mut FunctionBuilder<'_>, ty: &Type, val: ClValue) -> ClValue {
    match ty {
        Type::Unit => builder.ins().iconst(types::I64, 0),
        Type::Bool | Type::I32 | Type::U32 => builder.ins().uextend(types::I64, val),
        Type::F32 => {
            let bits = builder.ins().bitcast(types::I32, MemFlagsData::new(), val);
            builder.ins().uextend(types::I64, bits)
        }
        Type::F64 => builder.ins().bitcast(types::I64, MemFlagsData::new(), val),
        _ => val,
    }
}

pub(crate) fn store_direct_value(builder: &mut FunctionBuilder<'_>, ty: &Type, raw_u64: ClValue, dst: ClValue) {
    match ty {
        Type::Unit => {}
        Type::Bool => {
            let b = builder.ins().ireduce(types::I8, raw_u64);
            builder.ins().store(MemFlagsData::new(), b, dst, 0);
        }
        Type::I32 | Type::U32 | Type::F32 => {
            let w = builder.ins().ireduce(types::I32, raw_u64);
            builder.ins().store(MemFlagsData::new(), w, dst, 0);
        }
        Type::I64 | Type::U64 | Type::F64 | Type::Ref { .. } | Type::Func(_) | Type::Table(_) | Type::Columns(_) => {
            builder.ins().store(MemFlagsData::new(), raw_u64, dst, 0);
        }
        _ => {}
    }
}

pub(crate) fn const_to_cl_scalar(builder: &mut FunctionBuilder<'_>, c: &ConstValue) -> ClValue {
    match c {
        ConstValue::Unit => builder.ins().iconst(types::I64, 0),
        ConstValue::Bool(b) => builder.ins().iconst(types::I8, i64::from(*b)),
        ConstValue::I32(x) => builder.ins().iconst(types::I32, *x as i64),
        ConstValue::U32(x) => builder.ins().iconst(types::I32, *x as i64),
        ConstValue::I64(x) => builder.ins().iconst(types::I64, *x),
        ConstValue::U64(x) => builder.ins().iconst(types::I64, *x as i64),
        ConstValue::F32(x) => builder.ins().f32const(*x),
        ConstValue::F64(x) => builder.ins().f64const(*x),
        _ => builder.ins().iconst(types::I64, 0),
    }
}

pub(crate) fn write_const_ir(builder: &mut FunctionBuilder<'_>, c: &ConstValue, dst: ClValue) {
    match c {
        ConstValue::Unit => {}
        ConstValue::Bool(b) => {
            let v = builder.ins().iconst(types::I8, i64::from(*b));
            builder.ins().store(MemFlagsData::new(), v, dst, 0);
        }
        ConstValue::I32(x) => {
            let v = builder.ins().iconst(types::I32, *x as i64);
            builder.ins().store(MemFlagsData::new(), v, dst, 0);
        }
        ConstValue::U32(x) => {
            let v = builder.ins().iconst(types::I32, *x as i64);
            builder.ins().store(MemFlagsData::new(), v, dst, 0);
        }
        ConstValue::I64(x) => {
            let v = builder.ins().iconst(types::I64, *x);
            builder.ins().store(MemFlagsData::new(), v, dst, 0);
        }
        ConstValue::U64(x) => {
            let v = builder.ins().iconst(types::I64, *x as i64);
            builder.ins().store(MemFlagsData::new(), v, dst, 0);
        }
        ConstValue::F32(x) => {
            let v = builder.ins().iconst(types::I32, x.to_bits() as i64);
            builder.ins().store(MemFlagsData::new(), v, dst, 0);
        }
        ConstValue::F64(x) => {
            let v = builder.ins().iconst(types::I64, x.to_bits() as i64);
            builder.ins().store(MemFlagsData::new(), v, dst, 0);
        }
        ConstValue::Vec2(arr) => write_f32_slice_ir(builder, arr, dst),
        ConstValue::Vec3(arr) => write_f32_slice_ir(builder, arr, dst),
        ConstValue::Vec4(arr) => write_f32_slice_ir(builder, arr, dst),
        ConstValue::Mat4(arr) => write_f32_slice_ir(builder, arr, dst),
    }
}

pub(crate) fn write_f32_slice_ir(builder: &mut FunctionBuilder<'_>, arr: &[f32], dst: ClValue) {
    for (i, f) in arr.iter().enumerate() {
        let bits = builder.ins().iconst(types::I32, f.to_bits() as i64);
        builder
            .ins()
            .store(MemFlagsData::new(), bits, dst, (i as i32) * 4);
    }
}

pub(crate) fn emit_memcpy_raw(builder: &mut FunctionBuilder<'_>, dst: ClValue, src: ClValue, size: u32) {
    let mut off = 0u32;
    while off + 8 <= size {
        let v = builder.ins().load(types::I64, MemFlagsData::new(), src, off as i32);
        builder.ins().store(MemFlagsData::new(), v, dst, off as i32);
        off += 8;
    }
    while off + 4 <= size {
        let v = builder.ins().load(types::I32, MemFlagsData::new(), src, off as i32);
        builder.ins().store(MemFlagsData::new(), v, dst, off as i32);
        off += 4;
    }
    while off < size {
        let v = builder.ins().load(types::I8, MemFlagsData::new(), src, off as i32);
        builder.ins().store(MemFlagsData::new(), v, dst, off as i32);
        off += 1;
    }
}

pub(crate) fn emit_memzero_raw(builder: &mut FunctionBuilder<'_>, dst: ClValue, size: u32) {
    let zero64 = builder.ins().iconst(types::I64, 0);
    let zero32 = builder.ins().iconst(types::I32, 0);
    let zero8 = builder.ins().iconst(types::I8, 0);
    let mut off = 0u32;
    while off + 8 <= size {
        builder.ins().store(MemFlagsData::new(), zero64, dst, off as i32);
        off += 8;
    }
    while off + 4 <= size {
        builder.ins().store(MemFlagsData::new(), zero32, dst, off as i32);
        off += 4;
    }
    while off < size {
        builder.ins().store(MemFlagsData::new(), zero8, dst, off as i32);
        off += 1;
    }
}

pub(crate) fn place_ty(module: &Module, func: &Function, place: &Place) -> Result<Type, String> {
    slime_mir::place_type(module, func, place)
        .map(|(ty, _)| ty)
        .map_err(|e| format!("cannot resolve place type for {:?} in `{}`: {}", place, func.name, e))
}

pub(crate) fn operand_type(module: &Module, func: &Function, op: &Operand) -> Result<Type, String> {
    match op {
        Operand::Const(c) => Ok(c.ty()),
        Operand::Copy(p) | Operand::Move(p) => place_ty(module, func, p),
        Operand::FuncRef(fid) => {
            let sig = module
                .func_sig(*fid)
                .ok_or_else(|| format!("unknown FuncId {:?}", fid))?;
            let id = module
                .func_sigs
                .iter()
                .position(|s| s == &sig)
                .unwrap_or(0);
            Ok(Type::Func(slime_mir::FuncSigId(id as u32)))
        }
    }
}











pub(crate) struct IntrinsicStub<'a, 'b, 'f> {
    pub(crate) fb: &'a mut FunctionBuilder<'f>,
    pub(crate) jit: &'b mut JITModule,
    pub(crate) imports: &'b RuntimeImports,
    pub(crate) ptr_ty: ClType,
    pub(crate) ctx_ptr: ClValue,
    pub(crate) args_ptr: ClValue,
    pub(crate) ret_ptr: ClValue,
    pub(crate) mir_module: &'a Module,
    pub(crate) mir_func: &'a Function,
    pub(crate) sig: Signature,
    pub(crate) verify_memory: bool,
}

impl IntrinsicStub<'_, '_, '_> {
    pub(crate) fn call_helper(
        &mut self,
        helper: Helper,
        args: &[ClValue],
    ) -> Result<ClValue, String> {
        let id = self.imports.id(self.jit, helper)?;
        let fref = self.jit.declare_func_in_func(id, self.fb.func);
        let call = self.fb.ins().call(fref, args);
        Ok(self.fb.inst_results(call)[0])
    }
}

#[allow(clippy::too_many_arguments)]
fn compile_intrinsic_stub(
    jit: &mut JITModule,
    imports: &RuntimeImports,
    fb_ctx: &mut FunctionBuilderContext,
    mir_module: &Module,
    mir_func: &Function,
    intr: &MirIntrinsic,
    cl_fid: ClFuncId,
    sig: Signature,
    verify_memory: bool,
) -> Result<ClFuncId, String> {
    let target_cfg = jit.target_config();
    let ptr_ty = target_cfg.pointer_type();
    let mut ctx = jit.make_context();
    ctx.func.signature = sig.clone();
    let mut fb = FunctionBuilder::new(&mut ctx.func, fb_ctx);
    let entry = fb.create_block();
    fb.append_block_params_for_function_params(entry);
    fb.switch_to_block(entry);
    fb.seal_block(entry);

    let ctx_ptr = fb.block_params(entry)[0];
    let args_ptr = fb.block_params(entry)[1];
    let ret_ptr = fb.block_params(entry)[2];

    let call_helper = |fb: &mut FunctionBuilder<'_>,
                       jit: &mut JITModule,
                       helper: Helper,
                       args: &[ClValue]|
     -> Result<ClValue, String> {
        let id = imports.id(jit, helper)?;
        let fref = jit.declare_func_in_func(id, fb.func);
        let call = fb.ins().call(fref, args);
        Ok(fb.inst_results(call)[0])
    };

    {
        let mut stub = IntrinsicStub {
            fb: &mut fb,
            jit,
            imports,
            ptr_ty,
            ctx_ptr,
            args_ptr,
            ret_ptr,
            mir_module,
            mir_func,
            sig,
            verify_memory,
        };
        match intr {
            intr @ (MirIntrinsic::HeapAllocs | MirIntrinsic::HeapBytes | MirIntrinsic::BufferCopies | MirIntrinsic::VmSteps | MirIntrinsic::ExternCall { .. } | MirIntrinsic::FatPtrCall { .. } | MirIntrinsic::FatPtrClone { .. } | MirIntrinsic::FatPtrDrop { .. } | MirIntrinsic::FatPtrMake { .. } | MirIntrinsic::OnceGet { .. } | MirIntrinsic::OnceLockNew { .. } | MirIntrinsic::OnceLockClone { .. } | MirIntrinsic::OnceLockDrop { .. } | MirIntrinsic::OnceLockIsInit { .. } | MirIntrinsic::OnceLockBegin { .. } | MirIntrinsic::OnceLockCommit { .. } | MirIntrinsic::OnceLockAbort { .. } | MirIntrinsic::OnceLockRead { .. } | MirIntrinsic::SharedClone { .. } | MirIntrinsic::SharedDrop { .. } | MirIntrinsic::SharedGet { .. } | MirIntrinsic::SharedNew { .. } | MirIntrinsic::SharedRefCount { .. } | MirIntrinsic::WeakClone { .. } | MirIntrinsic::WeakDowngrade { .. } | MirIntrinsic::WeakDrop { .. } | MirIntrinsic::WeakStrongCount { .. } | MirIntrinsic::WeakUpgrade { .. } | MirIntrinsic::WeakWeakCount { .. }) => stub.lower_calls_intrinsic(intr)?,
            intr @ (MirIntrinsic::HandleSlot { .. } | MirIntrinsic::AtomicBoolDrop | MirIntrinsic::AtomicBoolLoad | MirIntrinsic::AtomicBoolNew | MirIntrinsic::AtomicBoolStore | MirIntrinsic::AtomicBoolSwap | MirIntrinsic::AtomicU64CompareExchange | MirIntrinsic::AtomicU64Drop | MirIntrinsic::AtomicU64FetchAdd | MirIntrinsic::AtomicU64Load | MirIntrinsic::AtomicU64New | MirIntrinsic::AtomicU64Store | MirIntrinsic::ChanClose | MirIntrinsic::ChanDrop | MirIntrinsic::ChanNew { .. } | MirIntrinsic::ChanNewRendezvous { .. } | MirIntrinsic::ChanRecv { .. } | MirIntrinsic::ChanRecvState { .. } | MirIntrinsic::ChanRecvWait { .. } | MirIntrinsic::ChanSelectWait | MirIntrinsic::ChanSend { .. } | MirIntrinsic::ChanSendWait { .. } | MirIntrinsic::ChanStat | MirIntrinsic::ChanTryRecv { .. } | MirIntrinsic::ChanTrySendOwned { .. } | MirIntrinsic::LockAcquire | MirIntrinsic::LockClone | MirIntrinsic::LockDrop { .. } | MirIntrinsic::LockNew { .. } | MirIntrinsic::LockRefCount | MirIntrinsic::LockRelease | MirIntrinsic::LockSet { .. } | MirIntrinsic::LockWith { .. } | MirIntrinsic::NetWait { .. } | MirIntrinsic::ParForReduce { .. } | MirIntrinsic::TaskScopeCancel | MirIntrinsic::TaskScopeJoin | MirIntrinsic::TaskScopeNew | MirIntrinsic::TaskScopeRun { .. } | MirIntrinsic::TaskScopeSetDeadline | MirIntrinsic::TaskScopeSetLimit | MirIntrinsic::TaskScopeStat | MirIntrinsic::TaskSpawn { .. }) => stub.lower_conc_intrinsic(intr)?,
            intr @ (MirIntrinsic::FAcosF32 | MirIntrinsic::FAcosF64 | MirIntrinsic::FAsinF32 | MirIntrinsic::FAsinF64 | MirIntrinsic::SecretMarkBuf) => stub.lower_numeric_intrinsic(intr)?,
        }
    }

    if verify_memory {
        if let Some((ret_sz, ret_al)) = type_size_align_abi(mir_module, &mir_func.ret_ty) {
            if ret_sz > 0 {
                let sz_v = fb.ins().iconst(types::I32, i64::from(ret_sz));
                let al_v = fb.ins().iconst(types::I32, i64::from(ret_al.max(1)));
                let md_v = fb.ins().iconst(types::I32, AccessMode::Write as i64);
                let z = fb.ins().iconst(types::I32, 0);
                let sst = call_helper(
                    &mut fb,
                    jit,
                    Helper::ShadowCheckAccess,
                    &[ctx_ptr, ret_ptr, sz_v, al_v, md_v, z, z, z],
                )?;
                emit_stub_check_status(&mut fb, sst);
            }
        }
    }

    let zero = fb.ins().iconst(types::I32, 0);
    fb.ins().return_(&[zero]);
    fb.finalize(target_cfg);
    jit.define_function(cl_fid, &mut ctx)
        .map_err(|e| format!("define intrinsic stub `{}` failed: {}", mir_func.name, e))?;
    Ok(cl_fid)
}
