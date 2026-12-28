//! Safe Cranelift IR lowering from verified `slime_mir::Function` to native code.
//!
//! Zero `unsafe` code lives in this module. All generated functions obey the single
//! uniform C ABI defined in [`crate::trampoline::JitFn`]:
//! `extern "C" fn(ctx: *mut JitContext, args: *const u64, ret: *mut u8) -> u32`.

use std::collections::{HashMap, HashSet};

use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{
    types, AbiParam, Block, InstBuilder, MemFlagsData, SigRef, Signature, StackSlot, StackSlotData,
    StackSlotKind, Type as ClType, Value as ClValue,
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Switch};
use cranelift_jit::JITModule;
use cranelift_module::{DataDescription, FuncId as ClFuncId, Linkage, Module as ClModule};
use slime_mir::{
    align_up, compute_struct_layout, AggregateKind, BinOp, CastKind, ConstValue, ExternFnId,
    Function, LayoutRule, LocalId, MirIntrinsic, Module, Operand, Place, Projection, Rvalue, Span,
    Statement, Terminator, TrapCode, TrapOperandKind, Type, UnOp,
};

use crate::layout::{
    array_elem_stride, compute_enum_layout, is_direct_arg_type, stack_slot_size,
    struct_field_offset, tuple_field_offset, type_contains_table, type_size_abi,
    type_size_align_abi, NATIVE_SLICE_LEN_OFF, NATIVE_SLICE_PTR_OFF, NATIVE_SLICE_SIZE,
};
use crate::shadow::{AccessMode, SlotAction};
use crate::trampoline::{
    CTX_CALL_DEPTH_OFF, CTX_DISPATCH_LEN_OFF, CTX_DISPATCH_TABLE_OFF, CTX_FRAME_STACK_LEN_OFF,
    CTX_FRAME_STACK_PTR_OFF, CTX_MAX_CALL_DEPTH_OFF, CTX_TRAP_CODE_OFF, CTX_TRAP_OPERAND_KIND_OFF,
    CTX_TRAP_SPAN_END_OFF, CTX_TRAP_SPAN_FILE_OFF, CTX_TRAP_SPAN_START_OFF, CTX_TRAP_VAL0_OFF,
    CTX_TRAP_VAL1_OFF,
};

#[path = "imports.rs"]
mod imports;
use imports::{Calls, Helper};
pub use imports::RuntimeImports;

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
    let sig = unified_signature(jit);
    let sym_name = format!("__slime_fn_{}_{}", mir_func.id.0, sanitize_name(&mir_func.name));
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
    let mut local_slots: Vec<StackSlot> = Vec::with_capacity(locals.len());
    let mut local_sizes: Vec<u32> = Vec::with_capacity(locals.len());
    for local in locals {
        let sz = type_size_abi(mir_module, &local.ty)?;
        let alloc_sz = stack_slot_size(mir_module, &local.ty)?;
        let ss = builder.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            alloc_sz,
            4,
        ));
        local_slots.push(ss);
        local_sizes.push(sz);
    }

    let shadow_prologue_blk = verify_memory.then(|| builder.create_block());
    if let Some(sp_blk) = shadow_prologue_blk {
        builder.ins().jump(sp_blk, &[]);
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

    // Create Cranelift blocks for all MIR basic blocks.
    let mut mir_blocks: Vec<Block> = Vec::with_capacity(mir_func.blocks.len());
    for _ in &mir_func.blocks {
        mir_blocks.push(builder.create_block());
    }

    let entry_target = mir_blocks
        .get(mir_func.entry_block.index())
        .copied()
        .ok_or_else(|| format!("invalid entry block {:?} in `{}`", mir_func.entry_block, mir_func.name))?;
    if shadow_prologue_blk.is_none() {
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
        temp_slots: Vec::new(),
    };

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
    for (bi, bb) in mir_func.blocks.iter().enumerate() {
        let cl_bb = lowerer.mir_blocks[bi];
        lowerer.builder.switch_to_block(cl_bb);
        if lowerer.verify_memory {
            let bid_v = lowerer.builder.ins().iconst(types::I32, bi as i64);
            let _ = lowerer.runtime_call(Helper::ShadowSetBlock, &[lowerer.ctx_ptr, bid_v])?;
        }
        let mut terminated = false;
        for (si, stmt) in bb.stmts.iter().enumerate() {
            if lowerer.lower_stmt(bb, si, stmt)? {
                terminated = true;
                break;
            }
        }
        if !terminated {
            let drops = failures.get(&bb.id).map_or(&[][..], Vec::as_slice);
            lowerer.lower_terminator(bb, drops)?;
        }
    }

    if let Some(sp_blk) = shadow_prologue_blk {
        lowerer.emit_shadow_prologue(sp_blk, args_ptr, edit_words, entry_target)?;
    }

    lowerer.builder.seal_all_blocks();
    lowerer.builder.finalize(config);

    jit.define_function(cl_fid, &mut ctx)
        .map_err(|e| format!("Cranelift compile failed for `{}`: {:?}", mir_func.name, e))?;
    jit.clear_context(&mut ctx);

    Ok(cl_fid)
}

struct FnLowerer<'a, 'f> {
    builder: FunctionBuilder<'f>,
    module: &'a Module,
    func: &'a Function,
    ptr_ty: ClType,
    ctx_ptr: ClValue,
    ret_ptr: ClValue,
    saved_depth: ClValue,
    edit_base: Option<ClValue>,
    local_slots: Vec<StackSlot>,
    local_sizes: Vec<u32>,
    mir_blocks: Vec<Block>,
    calls: Calls<'a>,
    indirect_sig_ref: SigRef,
    literal_globals: HashMap<Vec<u8>, cranelift_codegen::ir::GlobalValue>,
    ro_globals: HashMap<String, cranelift_codegen::ir::GlobalValue>,
    cap_type_globals: Vec<cranelift_codegen::ir::GlobalValue>,
    cap_call_idx: usize,
    alloc_type_ids: HashMap<Type, u32>,
    verify_memory: bool,
    current_span: Span,
    temp_slots: Vec<(StackSlot, u32)>,
}

impl<'a, 'f> FnLowerer<'a, 'f> {
    fn type_align(&self, ty: &Type) -> u32 {
        type_size_align_abi(self.module, ty).map_or(1, |(_, a)| a.max(1))
    }

    fn emit_shadow_check(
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

    fn emit_shadow_check_off(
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

    fn emit_shadow_mark(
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

    fn emit_memcpy(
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

    fn emit_memzero(&mut self, dst: ClValue, size: u32, align: u32) -> Result<(), String> {
        if size == 0 {
            return Ok(());
        }
        self.emit_shadow_check(dst, size, align, AccessMode::Write)?;
        emit_memzero_raw(&mut self.builder, dst, size);
        Ok(())
    }

    fn emit_shadow_prologue(
        &mut self,
        sp_blk: Block,
        args_ptr: ClValue,
        edit_words: usize,
        entry_target: Block,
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

        // Copy incoming parameters with full shadow verification, marking parameter slots initialized.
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
        self.builder.ins().jump(entry_target, &[]);
        Ok(())
    }

    fn temp_slot(&mut self, bytes: u32) -> (StackSlot, ClValue) {
        let size = bytes.max(1);
        let ss = self.builder.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            size,
            4,
        ));
        if self.verify_memory {
            self.temp_slots.push((ss, size));
        }
        let addr = self.builder.ins().stack_addr(self.ptr_ty, ss, 0);
        (ss, addr)
    }

    fn emit_return_code(&mut self, code: ClValue) -> Result<(), String> {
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

    fn emit_trap_now(&mut self, code: TrapCode, span: Span) -> Result<(), String> {
        let z = self.builder.ins().iconst(types::I64, 0);
        self.emit_trap_now_ops(code, TrapOperandKind::None, z, z, span)
    }

    fn emit_trap_now_ops(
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

    fn emit_trap_if(&mut self, cond: ClValue, code: TrapCode, span: Span) -> Result<(), String> {
        let z = self.builder.ins().iconst(types::I64, 0);
        self.emit_trap_if_ops(cond, code, TrapOperandKind::None, z, z, span)
    }

    fn emit_trap_if_ops(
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

    fn value_as_u64(&mut self, v: ClValue, signed: bool) -> ClValue {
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

    fn emit_check_status(&mut self, status: ClValue, span: Span) -> Result<(), String> {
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

    fn emit_check_callee_status(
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
            let slot = self.builder.ins().stack_addr(self.ptr_ty, self.local_slots[local.index()], 0);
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
            let slot = self.builder.ins().stack_addr(self.ptr_ty, self.local_slots[local.index()], 0);
            self.emit_drop_at(slot, &self.func.locals[local.index()].ty, self.current_span)?;
        }
        self.emit_return_code(status)?;
        self.builder.switch_to_block(ok_blk);
        Ok(())
    }

    /// Computes address and MIR type of `place`, emitting bounds/tag/null-deref checks.
    fn compute_place_addr(&mut self, place: &Place, span: Span) -> Result<(ClValue, Type), String> {
        let local_decl = self
            .func
            .locals
            .get(place.local.index())
            .ok_or_else(|| format!("invalid local {:?}", place.local))?;
        let mut cur_ty = local_decl.ty.clone();
        if let Some(index) = place.local.index().checked_sub(self.local_slots.len()) {
            let base = self.edit_base.ok_or("missing edit input block")?;
            let offset = (index as i64) * 8;
            let addr = self.builder.ins().iadd_imm_s(base, offset);
            return Ok((addr, cur_ty));
        }
        let mut addr = self.builder.ins().stack_addr(self.ptr_ty, self.local_slots[place.local.index()], 0);
        let mut active_variant: Option<u32> = None;

        for proj in &place.projections {
            match proj {
                Projection::Deref => {
                    let inner = match cur_ty {
                        Type::Ref { inner, .. } => *inner,
                        _ => return Err(format!("Deref on non-ref type {:?}", cur_ty)),
                    };
                    let loaded = self.load_ptr_checked(addr, 0)?;
                    let is_null = self.builder.ins().icmp_imm_s(IntCC::Equal, loaded, 0);
                    self.emit_trap_if(is_null, TrapCode::StaleHandle, span)?;
                    addr = loaded;
                    cur_ty = inner;
                    active_variant = None;
                }
                Projection::Downcast(v) => {
                    let eid = match cur_ty {
                        Type::Enum(eid) => eid,
                        _ => return Err(format!("Downcast on non-enum {:?}", cur_ty)),
                    };
                    self.emit_shadow_check(addr, 4, 4, AccessMode::ReadInit)?;
                    let tag = self.builder.ins().load(types::I32, MemFlagsData::new(), addr, 0);
                    let bad = self.builder.ins().icmp_imm_s(IntCC::NotEqual, tag, *v as i64);
                    let tag64 = self.builder.ins().uextend(types::I64, tag);
                    let exp64 = self.builder.ins().iconst(types::I64, *v as i64);
                    self.emit_trap_if_ops(bad, TrapCode::InvalidEnumTag, TrapOperandKind::InvalidEnumTag, tag64, exp64, span)?;
                    let _ = eid;
                    active_variant = Some(*v);
                }
                Projection::Field(idx) => match &cur_ty {
                    Type::Struct(sid) => {
                        let (off, fty) = struct_field_offset(self.module, *sid, *idx)
                            .ok_or_else(|| format!("invalid struct field {}.{}", sid, idx))?;
                        if off > 0 {
                            addr = self.builder.ins().iadd_imm_s(addr, off as i64);
                        }
                        cur_ty = fty;
                        active_variant = None;
                    }
                    Type::Tuple(elems) => {
                        let (off, ety) = tuple_field_offset(self.module, elems, *idx)
                            .ok_or_else(|| format!("invalid tuple field {}", idx))?;
                        if off > 0 {
                            addr = self.builder.ins().iadd_imm_s(addr, off as i64);
                        }
                        cur_ty = ety;
                        active_variant = None;
                    }
                    Type::Enum(eid) => {
                        let v = active_variant.ok_or_else(|| "Enum Field without Downcast".to_string())?;
                        let edef = self.module.enums.get(eid.index()).ok_or("invalid enum")?;
                        let elay = compute_enum_layout(self.module, *eid).ok_or("invalid enum layout")?;
                        let vdef = edef.variants.get(v as usize).ok_or("invalid variant")?;
                        let vlay = elay.variants.get(v as usize).ok_or("invalid variant layout")?;
                        let pty = vdef.payload.get(*idx as usize).ok_or("invalid payload field")?.clone();
                        let off = *vlay.field_offsets.get(*idx as usize).ok_or("invalid payload offset")?;
                        addr = self.builder.ins().iadd_imm_s(addr, off as i64);
                        cur_ty = pty;
                        active_variant = None;
                    }
                    Type::Vec2 | Type::Vec3 | Type::Vec4 | Type::Mat4 => {
                        let len = vec_or_mat_len(&cur_ty);
                        if (*idx as usize) >= len {
                            self.emit_trap_now(TrapCode::OutOfBounds, span)?;
                            let dead = self.builder.create_block();
                            self.builder.switch_to_block(dead);
                        } else if *idx > 0 {
                            addr = self.builder.ins().iadd_imm_s(addr, (*idx as i64) * 4);
                        }
                        cur_ty = Type::F32;
                        active_variant = None;
                    }
                    _ => return Err(format!("Field({}) on unsupported type {:?}", idx, cur_ty)),
                },
                Projection::Index(idx_local) => {
                    let idx_val = self.load_index_u64(*idx_local, span)?;
                    match cur_ty.clone() {
                        Type::Array(elem, len) => {
                            let oob = self.builder.ins().icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, idx_val, len as i64);
                            let len_v = self.builder.ins().iconst(types::I64, len as i64);
                            self.emit_trap_if_ops(oob, TrapCode::OutOfBounds, TrapOperandKind::Bounds, idx_val, len_v, span)?;
                            let stride = array_elem_stride(self.module, &elem).ok_or("array stride")?;
                            let byte_off = self.builder.ins().imul_imm_s(idx_val, stride as i64);
                            addr = self.builder.ins().iadd(addr, byte_off);
                            cur_ty = *elem;
                        }
                        Type::Slice { elem, .. } => {
                            let (base, len, stride) = self.validate_slice(addr, &elem, span)?;
                            let oob = self.builder.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, idx_val, len);
                            self.emit_trap_if_ops(oob, TrapCode::OutOfBounds, TrapOperandKind::Bounds, idx_val, len, span)?;
                            // The complete byte range was checked before computing the offset.
                            let byte_off = self.builder.ins().imul_imm_s(idx_val, stride as i64);
                            addr = self.builder.ins().iadd(base, byte_off);
                            cur_ty = *elem;
                        }
                        Type::Vec2 | Type::Vec3 | Type::Vec4 | Type::Mat4 => {
                            let len = vec_or_mat_len(&cur_ty);
                            let oob = self.builder.ins().icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, idx_val, len as i64);
                            let len_v = self.builder.ins().iconst(types::I64, len as i64);
                            self.emit_trap_if_ops(oob, TrapCode::OutOfBounds, TrapOperandKind::Bounds, idx_val, len_v, span)?;
                            let byte_off = self.builder.ins().imul_imm_s(idx_val, 4);
                            addr = self.builder.ins().iadd(addr, byte_off);
                            cur_ty = Type::F32;
                        }
                        _ => return Err(format!("Index on unsupported type {:?}", cur_ty)),
                    }
                    active_variant = None;
                }
            }
        }
        Ok((addr, cur_ty))
    }

    fn load_ptr_checked(&mut self, addr: ClValue, off: i32) -> Result<ClValue, String> {
        self.emit_shadow_check_off(addr, off, 8, 8, AccessMode::ReadInit)?;
        Ok(self.builder.ins().load(self.ptr_ty, MemFlagsData::new(), addr, off))
    }

    // HostArg owns the backing storage. These ABI checks establish bounds and
    // alignment, but cannot establish provenance for an arbitrary raw pointer.
    fn validate_slice(
        &mut self,
        addr: ClValue,
        elem: &Type,
        span: Span,
    ) -> Result<(ClValue, ClValue, u32), String> {
        self.emit_shadow_check_off(addr, NATIVE_SLICE_LEN_OFF as i32, 8, 8, AccessMode::ReadInit)?;
        let len = self.builder.ins().load(
            types::I64, MemFlagsData::new(), addr, NATIVE_SLICE_LEN_OFF as i32,
        );
        let oversized = self.builder.ins().icmp_imm_s(IntCC::UnsignedGreaterThan, len, u32::MAX as i64);
        self.emit_trap_if(oversized, TrapCode::IntegerOverflow, span)?;
        self.emit_shadow_check_off(addr, NATIVE_SLICE_PTR_OFF as i32, 8, 8, AccessMode::ReadInit)?;
        let base = self.builder.ins().load(
            self.ptr_ty, MemFlagsData::new(), addr, NATIVE_SLICE_PTR_OFF as i32,
        );
        let stride = array_elem_stride(self.module, elem).ok_or("slice stride")?;
        if stride != 0 {
            let limit = i64::MAX / i64::from(stride);
            if limit < i64::from(u32::MAX) {
                let too_big = self.builder.ins().icmp_imm_s(IntCC::UnsignedGreaterThan, len, limit);
                self.emit_trap_if(too_big, TrapCode::OutOfBounds, span)?;
            }
            let bytes = self.builder.ins().imul_imm_s(len, i64::from(stride));
            let (_, wraps) = self.builder.ins().uadd_overflow(base, bytes);
            self.emit_trap_if(wraps, TrapCode::OutOfBounds, span)?;
            let nonempty = self.builder.ins().icmp_imm_s(IntCC::NotEqual, len, 0);
            let null = self.builder.ins().icmp_imm_s(IntCC::Equal, base, 0);
            let invalid = self.builder.ins().band(nonempty, null);
            self.emit_trap_if(invalid, TrapCode::OutOfBounds, span)?;
            let (_, align) = type_size_align_abi(self.module, elem).ok_or("slice alignment")?;
            if align > 1 {
                let mask = self.builder.ins().iconst(self.ptr_ty, i64::from(align - 1));
                let bits = self.builder.ins().band(base, mask);
                let misaligned = self.builder.ins().icmp_imm_s(IntCC::NotEqual, bits, 0);
                let invalid = self.builder.ins().band(nonempty, misaligned);
                let al64 = self.builder.ins().iconst(types::I64, i64::from(align));
                self.emit_trap_if_ops(invalid, TrapCode::Alignment, TrapOperandKind::Alignment, base, al64, span)?;
            }
        }
        Ok((base, len, stride))
    }

    fn load_index_u64(&mut self, idx_local: LocalId, span: Span) -> Result<ClValue, String> {
        let ty = self
            .func
            .locals
            .get(idx_local.index())
            .ok_or("invalid index local")?
            .ty
            .clone();
        let addr = self.builder.ins().stack_addr(self.ptr_ty, self.local_slots[idx_local.index()], 0);
        match ty {
            Type::U32 => {
                self.emit_shadow_check(addr, 4, 4, AccessMode::ReadInit)?;
                let v = self.builder.ins().load(types::I32, MemFlagsData::new(), addr, 0);
                Ok(self.builder.ins().uextend(types::I64, v))
            }
            Type::U64 => {
                self.emit_shadow_check(addr, 8, 8, AccessMode::ReadInit)?;
                Ok(self.builder.ins().load(types::I64, MemFlagsData::new(), addr, 0))
            }
            Type::I32 => {
                self.emit_shadow_check(addr, 4, 4, AccessMode::ReadInit)?;
                let v = self.builder.ins().load(types::I32, MemFlagsData::new(), addr, 0);
                let neg = self.builder.ins().icmp_imm_s(IntCC::SignedLessThan, v, 0);
                self.emit_trap_if(neg, TrapCode::OutOfBounds, span)?;
                Ok(self.builder.ins().sextend(types::I64, v))
            }
            Type::I64 => {
                self.emit_shadow_check(addr, 8, 8, AccessMode::ReadInit)?;
                let v = self.builder.ins().load(types::I64, MemFlagsData::new(), addr, 0);
                let neg = self.builder.ins().icmp_imm_s(IntCC::SignedLessThan, v, 0);
                self.emit_trap_if(neg, TrapCode::OutOfBounds, span)?;
                Ok(v)
            }
            _ => Err(format!("invalid index local type {:?}", ty)),
        }
    }

    fn load_scalar(&mut self, addr: ClValue, ty: &Type) -> Result<ClValue, String> {
        if !matches!(ty, Type::Unit) {
            if let Some((sz, align)) = type_size_align_abi(self.module, ty) {
                self.emit_shadow_check(addr, sz, align, AccessMode::ReadInit)?;
            }
        }
        Ok(match ty {
            Type::Unit => self.builder.ins().iconst(types::I64, 0),
            Type::Bool => self.builder.ins().load(types::I8, MemFlagsData::new(), addr, 0),
            Type::I32 | Type::U32 => self.builder.ins().load(types::I32, MemFlagsData::new(), addr, 0),
            Type::I64 | Type::U64 | Type::Func(_) | Type::Table(_) | Type::Columns(_) => {
                self.builder.ins().load(types::I64, MemFlagsData::new(), addr, 0)
            }
            Type::Ref { .. } => self.builder.ins().load(self.ptr_ty, MemFlagsData::new(), addr, 0),
            Type::F32 => self.builder.ins().load(types::F32, MemFlagsData::new(), addr, 0),
            Type::F64 => self.builder.ins().load(types::F64, MemFlagsData::new(), addr, 0),
            _ => addr,
        })
    }

    fn store_scalar(&mut self, addr: ClValue, ty: &Type, val: ClValue) -> Result<(), String> {
        match ty {
            Type::Unit => {}
            Type::Bool
            | Type::I32
            | Type::U32
            | Type::I64
            | Type::U64
            | Type::F32
            | Type::F64
            | Type::Ref { .. }
            | Type::Func(_)
            | Type::Table(_)
            | Type::Columns(_) => {
                if let Some((sz, align)) = type_size_align_abi(self.module, ty) {
                    self.emit_shadow_check(addr, sz, align, AccessMode::Write)?;
                }
                self.builder.ins().store(MemFlagsData::new(), val, addr, 0);
            }
            _ => {}
        }
        Ok(())
    }

    /// Evaluates `op` and writes its ABI bytes into `dst_addr`, returning its MIR type.
    fn eval_operand_into(&mut self, op: &Operand, dst_addr: ClValue, span: Span) -> Result<Type, String> {
        match op {
            Operand::Const(c) => {
                let ty = c.ty();
                if let Some((sz, align)) = type_size_align_abi(self.module, &ty) {
                    self.emit_shadow_check(dst_addr, sz, align, AccessMode::Write)?;
                }
                write_const_ir(&mut self.builder, c, dst_addr);
                Ok(ty)
            }
            Operand::FuncRef(fid) => {
                self.emit_shadow_check(dst_addr, 8, 8, AccessMode::Write)?;
                let v = self.builder.ins().iconst(types::I64, fid.0 as i64);
                self.builder.ins().store(MemFlagsData::new(), v, dst_addr, 0);
                let sig = self
                    .module
                    .func_sig(*fid)
                    .ok_or_else(|| format!("unknown FuncRef {:?}", fid))?;
                let sig_id = self
                    .module
                    .func_sigs
                    .iter()
                    .position(|s| s == &sig)
                    .unwrap_or(0);
                Ok(Type::Func(slime_mir::FuncSigId(sig_id as u32)))
            }
            Operand::Copy(p) | Operand::Move(p) => {
                let (src_addr, ty) = self.compute_place_addr(p, span)?;
                let (sz, align) = type_size_align_abi(self.module, &ty)
                    .ok_or_else(|| format!("cannot compute ABI size for type {:?}", ty))?;
                if sz > 0 {
                    self.emit_memcpy(dst_addr, src_addr, sz, align, align)?;
                }
                if matches!(op, Operand::Move(_)) {
                    self.emit_zero_moved_at(src_addr, &ty)?;
                    if sz > 0 {
                        self.emit_shadow_mark(src_addr, sz, SlotAction::MarkUninit)?;
                    }
                }
                Ok(ty)
            }
        }
    }

    /// Evaluates `op` into a temporary stack slot and returns `(slot_addr, ty)`.
    fn eval_operand_temp(&mut self, op: &Operand, span: Span) -> Result<(ClValue, Type), String> {
        let ty = operand_type(self.module, self.func, op)?;
        let sz = stack_slot_size(self.module, &ty)?;
        let (_, addr) = self.temp_slot(sz);
        self.eval_operand_into(op, addr, span)?;
        Ok((addr, ty))
    }

    /// Evaluates a scalar operand directly into a Cranelift SSA value.
    fn eval_operand_scalar(&mut self, op: &Operand, span: Span) -> Result<(ClValue, Type), String> {
        match op {
            Operand::Const(c) => {
                let ty = c.ty();
                let v = const_to_cl_scalar(&mut self.builder, c);
                Ok((v, ty))
            }
            Operand::FuncRef(fid) => {
                let v = self.builder.ins().iconst(types::I64, fid.0 as i64);
                Ok((v, Type::U64))
            }
            Operand::Copy(p) | Operand::Move(p) => {
                let (addr, ty) = self.compute_place_addr(p, span)?;
                let v = self.load_scalar(addr, &ty)?;
                if matches!(op, Operand::Move(_)) {
                    self.emit_zero_moved_at(addr, &ty)?;
                    if let Some((sz, _)) = type_size_align_abi(self.module, &ty) {
                        if sz > 0 {
                            self.emit_shadow_mark(addr, sz, SlotAction::MarkUninit)?;
                        }
                    }
                }
                Ok((v, ty))
            }
        }
    }

    /// Clears owned `Table` handles and mutable `Ref` slots at `addr` after a move.
    fn emit_zero_moved_at(&mut self, addr: ClValue, ty: &Type) -> Result<(), String> {
        self.emit_table_action_at(addr, ty, None)
    }

    fn emit_drop_at(&mut self, addr: ClValue, ty: &Type, span: Span) -> Result<(), String> {
        self.emit_table_action_at(addr, ty, Some(span))
    }

    /// Recursively clears (`drop_span == None`) or drops (`drop_span == Some(span)`)
    /// owned `Table` handles (including arbitrarily nested `Struct`/`Tuple`/`Array`/`Enum`
    /// fields) and mutable `Ref` slots at `addr`.
    fn emit_table_action_at(&mut self, addr: ClValue, ty: &Type, drop_span: Option<Span>) -> Result<(), String> {
        if matches!(ty, Type::Ref { mutable: true, .. }) {
            let zero = self.builder.ins().iconst(types::I64, 0);
            if let Some(span) = drop_span {
                self.emit_shadow_check(addr, 8, 8, AccessMode::ReadDropSentinel)?;
                let ptr_val = self.builder.ins().load(types::I64, MemFlagsData::new(), addr, 0);
                self.emit_shadow_check(addr, 8, 8, AccessMode::Write)?;
                self.builder.ins().store(MemFlagsData::new(), zero, addr, 0);
                let call = self.runtime_call(Helper::DropHeapPtr, &[self.ctx_ptr, ptr_val])?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
            } else {
                self.emit_shadow_check(addr, 8, 8, AccessMode::Write)?;
                self.builder.ins().store(MemFlagsData::new(), zero, addr, 0);
            }
            return Ok(());
        }
        if !type_contains_table(self.module, ty) {
            return Ok(());
        }
        match ty {
            Type::Table(_) => {
                let zero = self.builder.ins().iconst(types::I64, 0);
                if let Some(span) = drop_span {
                    self.emit_shadow_check(addr, 8, 8, AccessMode::ReadDropSentinel)?;
                    let h = self.builder.ins().load(types::I64, MemFlagsData::new(), addr, 0);
                    self.emit_shadow_check(addr, 8, 8, AccessMode::Write)?;
                    self.builder.ins().store(MemFlagsData::new(), zero, addr, 0);
                    let call = self.runtime_call(Helper::DropTable, &[self.ctx_ptr, h])?;
                    let status = self.builder.inst_results(call)[0];
                    self.emit_check_status(status, span)?;
                } else {
                    self.emit_shadow_check(addr, 8, 8, AccessMode::Write)?;
                    self.builder.ins().store(MemFlagsData::new(), zero, addr, 0);
                }
            }
            Type::Columns(_) => {
                let zero = self.builder.ins().iconst(types::I64, 0);
                if let Some(span) = drop_span {
                    self.emit_shadow_check(addr, 8, 8, AccessMode::ReadDropSentinel)?;
                    let h = self.builder.ins().load(types::I64, MemFlagsData::new(), addr, 0);
                    self.emit_shadow_check(addr, 8, 8, AccessMode::Write)?;
                    self.builder.ins().store(MemFlagsData::new(), zero, addr, 0);
                    let call = self.runtime_call(Helper::DropColumns, &[self.ctx_ptr, h])?;
                    let status = self.builder.inst_results(call)[0];
                    self.emit_check_status(status, span)?;
                } else {
                    self.emit_shadow_check(addr, 8, 8, AccessMode::Write)?;
                    self.builder.ins().store(MemFlagsData::new(), zero, addr, 0);
                }
            }
            Type::Struct(sid) => {
                let (Some(def), Some(layout)) = (
                    self.module.structs.get(sid.index()).cloned(),
                    compute_struct_layout(self.module, *sid, LayoutRule::Abi),
                ) else {
                    return Ok(());
                };
                for (field, fl) in def.fields.iter().zip(layout.fields.iter()) {
                    if type_contains_table(self.module, &field.ty) {
                        let faddr = if fl.offset == 0 {
                            addr
                        } else {
                            self.builder.ins().iadd_imm_s(addr, fl.offset as i64)
                        };
                        self.emit_table_action_at(faddr, &field.ty, drop_span)?;
                    }
                }
            }
            Type::Tuple(elems) => {
                let mut off = 0u32;
                for elem in elems {
                    if let Some((s, a)) = type_size_align_abi(self.module, elem) {
                        off = align_up(off, a);
                        if type_contains_table(self.module, elem) {
                            let eaddr = if off == 0 {
                                addr
                            } else {
                                self.builder.ins().iadd_imm_s(addr, off as i64)
                            };
                            self.emit_table_action_at(eaddr, elem, drop_span)?;
                        }
                        off = off.saturating_add(s);
                    }
                }
            }
            Type::Array(elem, len) => {
                if let Some(stride) = array_elem_stride(self.module, elem) {
                    for i in 0..*len {
                        let off = i.saturating_mul(stride);
                        let eaddr = if off == 0 {
                            addr
                        } else {
                            self.builder.ins().iadd_imm_s(addr, off as i64)
                        };
                        self.emit_table_action_at(eaddr, elem, drop_span)?;
                    }
                }
            }
            Type::Enum(eid) => {
                let (Some(edef), Some(elay)) = (
                    self.module.enums.get(eid.index()).cloned(),
                    compute_enum_layout(self.module, *eid),
                ) else {
                    return Ok(());
                };
                self.emit_shadow_check(addr, 4, 4, AccessMode::ReadDropSentinel)?;
                let tag = self.builder.ins().load(types::I32, MemFlagsData::new(), addr, 0);
                let tag64 = self.builder.ins().uextend(types::I64, tag);
                let done_blk = self.builder.create_block();
                let mut sw = Switch::new();
                let mut arms = Vec::new();
                for (vi, (vdef, vlay)) in edef.variants.iter().zip(elay.variants.iter()).enumerate() {
                    if vdef.payload.iter().any(|p| type_contains_table(self.module, p)) {
                        let arm_blk = self.builder.create_block();
                        sw.set_entry(vi as u128, arm_blk);
                        arms.push((arm_blk, vdef.payload.clone(), vlay.field_offsets.clone()));
                    }
                }
                sw.emit(&mut self.builder, tag64, done_blk);
                for (arm_blk, payload, offsets) in arms {
                    self.builder.switch_to_block(arm_blk);
                    for (pty, off) in payload.iter().zip(offsets.iter()) {
                        if type_contains_table(self.module, pty) {
                            let paddr = self.builder.ins().iadd_imm_s(addr, *off as i64);
                            self.emit_table_action_at(paddr, pty, drop_span)?;
                        }
                    }
                    self.builder.ins().jump(done_blk, &[]);
                }
                self.builder.switch_to_block(done_blk);
            }
            _ => {}
        }
        Ok(())
    }

    /// Lowers a statement; returns `true` if execution definitely trapped/terminated early.
    fn lower_stmt(
        &mut self,
        block: &slime_mir::BasicBlock,
        stmt_idx: usize,
        stmt: &Statement,
    ) -> Result<bool, String> {
        match stmt {
            Statement::Nop { .. } => Ok(false),
            Statement::StorageLive { local, span } => {
                self.current_span = *span;
                let sz = self.local_sizes[local.index()];
                if sz > 0 {
                    let addr = self.builder.ins().stack_addr(self.ptr_ty, self.local_slots[local.index()], 0);
                    emit_memzero_raw(&mut self.builder, addr, sz);
                    self.emit_shadow_mark(addr, sz, SlotAction::MarkUninit)?;
                }
                Ok(false)
            }
            Statement::StorageDead { local, span } => {
                self.current_span = *span;
                let ty = self.func.locals[local.index()].ty.clone();
                let addr = self.builder.ins().stack_addr(self.ptr_ty, self.local_slots[local.index()], 0);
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
            Statement::TableReserve { table, additional, span } => {
                let tbl_handle = self.load_table_handle(table, *span)?;
                let (add_val, _) = self.eval_operand_scalar(additional, *span)?;
                let call = self.runtime_call(
                    Helper::TableReserve,
                    &[self.ctx_ptr, tbl_handle, add_val],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span)?;
                Ok(false)
            }
            Statement::TableSet { table, handle, value, span } => {
                let tbl_handle = self.load_table_handle(table, *span)?;
                let (h_addr, _) = self.eval_operand_temp(handle, *span)?;
                let (v_addr, v_ty) = self.eval_operand_temp(value, *span)?;
                let v_len = self.builder.ins().iconst(types::I32, type_size_abi(self.module, &v_ty)? as i64);
                let call = self.runtime_call(
                    Helper::TableSet,
                    &[self.ctx_ptr, tbl_handle, h_addr, v_addr, v_len],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span)?;
                Ok(false)
            }
            Statement::TableSetAt { table, dense_index, value, span } => {
                let tbl_handle = self.load_table_handle(table, *span)?;
                let (idx_val, _) = self.eval_operand_scalar(dense_index, *span)?;
                let (v_addr, v_ty) = self.eval_operand_temp(value, *span)?;
                let v_len = self.builder.ins().iconst(types::I32, type_size_abi(self.module, &v_ty)? as i64);
                let call = self.runtime_call(
                    Helper::TableSetAt,
                    &[self.ctx_ptr, tbl_handle, idx_val, v_addr, v_len],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span)?;
                Ok(false)
            }
            Statement::TableRemove { table, handle, dst, span } => {
                self.lower_table_remove(false, table, handle, dst.as_ref(), *span)?;
                Ok(false)
            }
            Statement::TableSwapRemove { table, handle, dst, span } => {
                self.lower_table_remove(true, table, handle, dst.as_ref(), *span)?;
                Ok(false)
            }
            Statement::TableRetainMut { table, callback, extra_args, span } => {
                let tbl_handle = self.load_table_handle(table, *span)?;
                let (extra_ptr, extra_len) = self.pack_args_buf(extra_args, *span)?;
                let cb_id = self.builder.ins().iconst(types::I32, callback.0 as i64);
                let call = self.runtime_call(
                    Helper::TableRetainMut,
                    &[self.ctx_ptr, tbl_handle, cb_id, extra_ptr, extra_len],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span)?;
                Ok(false)
            }
            Statement::TablePairMut { table, handle_a, handle_b, callback, extra_args, span } => {
                let tbl_handle = self.load_table_handle(table, *span)?;
                let (ha_addr, _) = self.eval_operand_temp(handle_a, *span)?;
                let (hb_addr, _) = self.eval_operand_temp(handle_b, *span)?;
                let (extra_ptr, extra_len) = self.pack_args_buf(extra_args, *span)?;
                let cb_id = self.builder.ins().iconst(types::I32, callback.0 as i64);
                let call = self.runtime_call(
                    Helper::TablePairMut,
                    &[self.ctx_ptr, tbl_handle, ha_addr, hb_addr, cb_id, extra_ptr, extra_len],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span)?;
                Ok(false)
            }
            Statement::TableForEachPairMut { table, callback, extra_args, span } => {
                let tbl_handle = self.load_table_handle(table, *span)?;
                let (extra_ptr, extra_len) = self.pack_args_buf(extra_args, *span)?;
                let cb_id = self.builder.ins().iconst(types::I32, callback.0 as i64);
                let call = self.runtime_call(
                    Helper::TableForEachPairMut,
                    &[self.ctx_ptr, tbl_handle, cb_id, extra_ptr, extra_len],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span)?;
                Ok(false)
            }
            Statement::ColumnsReserve { columns, additional, span } => {
                let ch = self.load_columns_handle(columns, *span)?;
                let (add_v, _) = self.eval_operand_scalar(additional, *span)?;
                let call = self.runtime_call(Helper::ColumnsReserve, &[self.ctx_ptr, ch, add_v])?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span)?;
                Ok(false)
            }
            Statement::ColumnsClear { columns, span } => {
                let ch = self.load_columns_handle(columns, *span)?;
                let call = self.runtime_call(Helper::ColumnsClear, &[self.ctx_ptr, ch])?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span)?;
                Ok(false)
            }
            Statement::ColumnsPush { columns, value, span } => {
                let ch = self.load_columns_handle(columns, *span)?;
                let (vaddr, vty) = self.eval_operand_temp(value, *span)?;
                let vsz = type_size_abi(self.module, &vty)?;
                let vlen = self.builder.ins().iconst(types::I32, vsz as i64);
                let call = self.runtime_call(Helper::ColumnsPush, &[self.ctx_ptr, ch, vaddr, vlen])?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span)?;
                Ok(false)
            }
            Statement::ColumnsSetAt { columns, index, value, span } => {
                let ch = self.load_columns_handle(columns, *span)?;
                let (idx_v, _) = self.eval_operand_scalar(index, *span)?;
                let (vaddr, vty) = self.eval_operand_temp(value, *span)?;
                let vsz = type_size_abi(self.module, &vty)?;
                let vlen = self.builder.ins().iconst(types::I32, vsz as i64);
                let call = self.runtime_call(Helper::ColumnsSetAt, &[self.ctx_ptr, ch, idx_v, vaddr, vlen])?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span)?;
                Ok(false)
            }
            Statement::ColumnsPop { columns, dst, span } => {
                let ch = self.load_columns_handle(columns, *span)?;
                let (out_ptr, out_len) = self.columns_removed_dst(dst.as_ref(), *span)?;
                let call = self.runtime_call(Helper::ColumnsPop, &[self.ctx_ptr, ch, out_ptr, out_len])?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span)?;
                Ok(false)
            }
            Statement::ColumnsRemove { columns, index, dst, span }
            | Statement::ColumnsSwapRemove { columns, index, dst, span } => {
                let ch = self.load_columns_handle(columns, *span)?;
                let (idx_v, _) = self.eval_operand_scalar(index, *span)?;
                let (out_ptr, out_len) = self.columns_removed_dst(dst.as_ref(), *span)?;
                let helper = if matches!(stmt, Statement::ColumnsSwapRemove { .. }) {
                    Helper::ColumnsSwapRemove
                } else {
                    Helper::ColumnsRemove
                };
                let call = self.runtime_call(helper, &[self.ctx_ptr, ch, idx_v, out_ptr, out_len])?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span)?;
                Ok(false)
            }
            Statement::ColumnsRetainMut { columns, callback, extra_args, span } => {
                let ch = self.load_columns_handle(columns, *span)?;
                let (extra_ptr, extra_len) = self.pack_args_buf(extra_args, *span)?;
                let cb_id = self.builder.ins().iconst(types::I32, callback.0 as i64);
                let call = self.runtime_call(
                    Helper::ColumnsRetainMut,
                    &[self.ctx_ptr, ch, cb_id, extra_ptr, extra_len],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span)?;
                Ok(false)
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
                let ch = self.load_columns_handle(columns, *span)?;
                let (idx_v, _) = self.eval_operand_scalar(index, *span)?;
                let mut_v = self.builder.ins().iconst(types::I32, i64::from(*mutable));
                let cb_id = self.builder.ins().iconst(types::I32, callback.0 as i64);
                let (extra_ptr, extra_len) = self.pack_args_buf(extra_args, *span)?;
                let (out_ptr, out_len) = self.columns_removed_dst(dst.as_ref(), *span)?;
                let call = self.runtime_call(
                    Helper::ColumnsWithAt,
                    &[self.ctx_ptr, ch, idx_v, mut_v, cb_id, extra_ptr, extra_len, out_ptr, out_len],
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
            Statement::Print {
                format,
                value,
                newline,
                span,
            } => {
                use slime_mir::PrintFormat;
                self.current_span = *span;
                let nl = self.builder.ins().iconst(types::I32, i64::from(*newline));
                let call = match format {
                    PrintFormat::Empty => self.runtime_call(Helper::PrintEmpty, &[self.ctx_ptr])?,
                    PrintFormat::Str => {
                        let op = value.as_ref().ok_or("missing print str operand")?;
                        let (addr, ty) = self.eval_operand_temp(op, *span)?;
                        let (data_ptr, len, _stride) = match ty {
                            Type::Slice { elem, .. } => self.validate_slice(addr, &elem, *span)?,
                            Type::Ref { inner, .. } => match *inner {
                                Type::Slice { elem, .. } => {
                                    let inner_ptr = self.builder.ins().load(self.ptr_ty, MemFlagsData::new(), addr, 0);
                                    self.validate_slice(inner_ptr, &elem, *span)?
                                }
                                _ => return Err("expected str slice".into()),
                            },
                            _ => return Err("expected str slice".into()),
                        };
                        self.runtime_call(Helper::PrintStr, &[self.ctx_ptr, data_ptr, len, nl])?
                    }
                    PrintFormat::String => {
                        let op = value.as_ref().ok_or("missing print String operand")?;
                        let (addr, ty) = self.eval_operand_temp(op, *span)?;
                        let th = match ty {
                            Type::Table(_) => {
                                self.builder.ins().load(types::I64, MemFlagsData::new(), addr, 0)
                            }
                            Type::Ref { .. } => {
                                let inner_ptr = self.builder.ins().load(self.ptr_ty, MemFlagsData::new(), addr, 0);
                                self.builder.ins().load(types::I64, MemFlagsData::new(), inner_ptr, 0)
                            }
                            _ => return Err("expected String table".into()),
                        };
                        self.runtime_call(Helper::PrintString, &[self.ctx_ptr, th, nl])?
                    }
                    PrintFormat::Bool => {
                        let op = value.as_ref().ok_or("missing print bool operand")?;
                        let (v, _) = self.eval_operand_scalar(op, *span)?;
                        let flag = self.builder.ins().uextend(types::I32, v);
                        self.runtime_call(Helper::PrintBool, &[self.ctx_ptr, flag, nl])?
                    }
                    PrintFormat::Signed => {
                        let op = value.as_ref().ok_or("missing print signed operand")?;
                        let (v, ty) = self.eval_operand_scalar(op, *span)?;
                        let wide = if ty == Type::I32 {
                            self.builder.ins().sextend(types::I64, v)
                        } else {
                            v
                        };
                        self.runtime_call(Helper::PrintSigned, &[self.ctx_ptr, wide, nl])?
                    }
                    PrintFormat::Unsigned => {
                        let op = value.as_ref().ok_or("missing print unsigned operand")?;
                        let (v, ty) = self.eval_operand_scalar(op, *span)?;
                        let wide = if ty == Type::U32 {
                            self.builder.ins().uextend(types::I64, v)
                        } else {
                            v
                        };
                        self.runtime_call(Helper::PrintUnsigned, &[self.ctx_ptr, wide, nl])?
                    }
                    PrintFormat::F32 => {
                        let op = value.as_ref().ok_or("missing print f32 operand")?;
                        let (v, _) = self.eval_operand_scalar(op, *span)?;
                        self.runtime_call(Helper::PrintF32, &[self.ctx_ptr, v, nl])?
                    }
                    PrintFormat::F64 => {
                        let op = value.as_ref().ok_or("missing print f64 operand")?;
                        let (v, _) = self.eval_operand_scalar(op, *span)?;
                        self.runtime_call(Helper::PrintF64, &[self.ctx_ptr, v, nl])?
                    }
                };
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span)?;
                Ok(false)
            }
            Statement::CapabilityCall { cap, method, args, dst, span } => {
                self.current_span = *span;
                let cap_gv = self.ro_globals[cap];
                let cap_ptr = self.builder.ins().symbol_value(self.ptr_ty, cap_gv);
                let cap_len = self.builder.ins().iconst(types::I32, cap.len() as i64);
                let method_gv = self.ro_globals[method];
                let method_ptr = self.builder.ins().symbol_value(self.ptr_ty, method_gv);
                let method_len = self.builder.ins().iconst(types::I32, method.len() as i64);
                let types_gv = self.cap_type_globals[self.cap_call_idx];
                self.cap_call_idx += 1;
                let types_ptr = self.builder.ins().symbol_value(self.ptr_ty, types_gv);
                let (args_ptr, args_len) = self.pack_args_buf(args, *span)?;

                let (ret_type_idx, out_ptr, out_len, dst_info) = if let Some(d) = dst {
                    let dty = place_ty(self.module, self.func, d)?;
                    let tid = *self.alloc_type_ids.get(&dty).ok_or("missing cap ret type id")?;
                    let (sz, align) = type_size_align_abi(self.module, &dty)
                        .ok_or_else(|| format!("cannot compute ABI size for type {:?}", dty))?;
                    let (_, tmp) = self.temp_slot(sz.max(1));
                    (
                        self.builder.ins().iconst(types::I32, tid as i64),
                        tmp,
                        self.builder.ins().iconst(types::I32, sz as i64),
                        Some((d.clone(), tmp, sz, align)),
                    )
                } else {
                    (
                        self.builder.ins().iconst(types::I32, u32::MAX as i64),
                        self.builder.ins().iconst(self.ptr_ty, 0),
                        self.builder.ins().iconst(types::I32, 0),
                        None,
                    )
                };

                let call = self.runtime_call(
                    Helper::CapabilityCall,
                    &[
                        self.ctx_ptr,
                        cap_ptr,
                        cap_len,
                        method_ptr,
                        method_len,
                        types_ptr,
                        args_ptr,
                        args_len,
                        ret_type_idx,
                        out_ptr,
                        out_len,
                    ],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span)?;

                if let Some((d, tmp, sz, align)) = dst_info {
                    let (dst_addr, _) = self.compute_place_addr(&d, *span)?;
                    if sz > 0 {
                        self.emit_memcpy(dst_addr, tmp, sz, align, align)?;
                    }
                }
                Ok(false)
            }
        }
    }

    fn lower_table_remove(
        &mut self,
        is_swap: bool,
        table: &Place,
        handle: &Operand,
        dst: Option<&Place>,
        span: Span,
    ) -> Result<(), String> {
        let tbl_handle = self.load_table_handle(table, span)?;
        let (h_addr, _) = self.eval_operand_temp(handle, span)?;
        let (_, out_bool) = self.temp_slot(1);
        let func_ref = if is_swap {
            Helper::TableSwapRemove
        } else {
            Helper::TableRemove
        };
        let call = self.runtime_call(func_ref, &[self.ctx_ptr, tbl_handle, h_addr, out_bool])?;
        let status = self.builder.inst_results(call)[0];
        self.emit_check_status(status, span)?;
        if let Some(d) = dst {
            let (dst_addr, _) = self.compute_place_addr(d, span)?;
            self.emit_shadow_check(out_bool, 1, 1, AccessMode::ReadInit)?;
            let b = self.builder.ins().load(types::I8, MemFlagsData::new(), out_bool, 0);
            self.emit_shadow_check(dst_addr, 1, 1, AccessMode::Write)?;
            self.builder.ins().store(MemFlagsData::new(), b, dst_addr, 0);
        }
        Ok(())
    }

    fn load_table_handle(&mut self, table: &Place, span: Span) -> Result<ClValue, String> {
        let (addr, ty) = self.compute_place_addr(table, span)?;
        if !matches!(ty, Type::Table(_)) {
            return Err(format!("expected Table place, got {:?}", ty));
        }
        self.emit_shadow_check(addr, 8, 8, AccessMode::ReadInit)?;
        Ok(self.builder.ins().load(types::I64, MemFlagsData::new(), addr, 0))
    }

    fn load_columns_handle(&mut self, columns: &Place, span: Span) -> Result<ClValue, String> {
        let (addr, ty) = self.compute_place_addr(columns, span)?;
        if !matches!(ty, Type::Columns(_)) {
            return Err(format!("expected Columns place, got {:?}", ty));
        }
        self.emit_shadow_check(addr, 8, 8, AccessMode::ReadInit)?;
        Ok(self.builder.ins().load(types::I64, MemFlagsData::new(), addr, 0))
    }

    fn columns_removed_dst(&mut self, dst: Option<&Place>, span: Span) -> Result<(ClValue, ClValue), String> {
        if let Some(d) = dst {
            let (addr, dty) = self.compute_place_addr(d, span)?;
            let sz = type_size_abi(self.module, &dty)?;
            Ok((addr, self.builder.ins().iconst(types::I32, sz as i64)))
        } else {
            Ok((
                self.builder.ins().iconst(self.ptr_ty, 0),
                self.builder.ins().iconst(types::I32, 0),
            ))
        }
    }

    fn pack_args_buf(&mut self, args: &[Operand], span: Span) -> Result<(ClValue, ClValue), String> {
        if args.is_empty() {
            let zero = self.builder.ins().iconst(self.ptr_ty, 0);
            let len = self.builder.ins().iconst(types::I32, 0);
            return Ok((zero, len));
        }
        let (_, buf_addr) = self.temp_slot((args.len() as u32) * 8);
        for (i, arg) in args.iter().enumerate() {
            let ty = operand_type(self.module, self.func, arg)?;
            let slot_val = if is_direct_arg_type(&ty) {
                let (v, _) = self.eval_operand_scalar(arg, span)?;
                scalar_to_u64(&mut self.builder, &ty, v)
            } else {
                let (tmp_addr, _) = self.eval_operand_temp(arg, span)?;
                tmp_addr
            };
            self.emit_shadow_check_off(buf_addr, (i as i32) * 8, 8, 8, AccessMode::Write)?;
            self.builder
                .ins()
                .store(MemFlagsData::new(), slot_val, buf_addr, (i as i32) * 8);
        }
        let len = self.builder.ins().iconst(types::I32, args.len() as i64);
        Ok((buf_addr, len))
    }

    fn lower_terminator(&mut self, block: &slime_mir::BasicBlock, drops: &[LocalId]) -> Result<(), String> {
        let term = &block.terminator;
        match term {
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
            Terminator::Call { callee, args, dst, next, span } => {
                self.current_span = *span;
                let (fid_val, _) = self.eval_operand_scalar(callee, *span)?;
                let (args_ptr, _) = self.pack_args_buf(args, *span)?;
                let (ret_addr, dst_info) = if let Some(d) = dst {
                    let dty = place_ty(self.module, self.func, d)?;
                    let (sz, align) = type_size_align_abi(self.module, &dty)
                        .ok_or_else(|| format!("cannot compute ABI size for type {:?}", dty))?;
                    let (_, tmp) = self.temp_slot(sz.max(1));
                    (tmp, Some((d.clone(), sz, align)))
                } else {
                    (self.builder.ins().iconst(self.ptr_ty, 0), None)
                };

                // Indirect dispatch-table lookup (supports instant live hot-swapping!).
                let disp_len = self
                    .builder
                    .ins()
                    .load(types::I64, MemFlagsData::new(), self.ctx_ptr, CTX_DISPATCH_LEN_OFF);
                let oob = self
                    .builder
                    .ins()
                    .icmp(IntCC::UnsignedGreaterThanOrEqual, fid_val, disp_len);
                self.emit_trap_if(oob, TrapCode::Panic, *span)?;

                let disp_ptr = self
                    .builder
                    .ins()
                    .load(self.ptr_ty, MemFlagsData::new(), self.ctx_ptr, CTX_DISPATCH_TABLE_OFF);
                let slot_off = self.builder.ins().imul_imm_s(fid_val, 8);
                let slot_ptr = self.builder.ins().iadd(disp_ptr, slot_off);
                let code_ptr = self
                    .builder
                    .ins()
                    .load(self.ptr_ty, MemFlagsData::new(), slot_ptr, 0);
                let is_null = self.builder.ins().icmp_imm_s(IntCC::Equal, code_ptr, 0);
                self.emit_trap_if(is_null, TrapCode::Panic, *span)?;

                let fs_len = self.builder.ins().load(types::I32, MemFlagsData::new(), self.ctx_ptr, CTX_FRAME_STACK_LEN_OFF);
                let fs_ok = self.builder.ins().icmp(IntCC::UnsignedLessThan, self.saved_depth, fs_len);
                let fs_write = self.builder.create_block();
                let fs_done = self.builder.create_block();
                self.builder.ins().brif(fs_ok, fs_write, &[], fs_done, &[]);
                self.builder.switch_to_block(fs_write);
                let fs_ptr = self.builder.ins().load(self.ptr_ty, MemFlagsData::new(), self.ctx_ptr, CTX_FRAME_STACK_PTR_OFF);
                let slot_idx64 = self.builder.ins().uextend(types::I64, self.saved_depth);
                let slot_off = self.builder.ins().imul_imm_s(slot_idx64, 16);
                let slot_addr = self.builder.ins().iadd(fs_ptr, slot_off);
                let cf = self.builder.ins().iconst(types::I32, i64::from(span.file));
                let cs = self.builder.ins().iconst(types::I32, i64::from(span.start));
                let ce = self.builder.ins().iconst(types::I32, i64::from(span.end));
                self.builder.ins().store(MemFlagsData::new(), cf, slot_addr, 4);
                self.builder.ins().store(MemFlagsData::new(), cs, slot_addr, 8);
                self.builder.ins().store(MemFlagsData::new(), ce, slot_addr, 12);
                self.builder.ins().jump(fs_done, &[]);
                self.builder.switch_to_block(fs_done);

                let call = self.builder.ins().call_indirect(
                    self.indirect_sig_ref,
                    code_ptr,
                    &[self.ctx_ptr, args_ptr, ret_addr],
                );
                let status = self.builder.inst_results(call)[0];
                let glue = self.func.call_cleanup.get(&block.id).map_or(&[][..], Vec::as_slice);
                self.emit_check_callee_status(status, glue, drops)?;

                if let Some((d, sz, align)) = dst_info {
                    let (dst_addr, _) = self.compute_place_addr(&d, *span)?;
                    if sz > 0 {
                        self.emit_memcpy(dst_addr, ret_addr, sz, align, align)?;
                    }
                }
                self.builder.ins().jump(self.mir_blocks[next.index()], &[]);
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

    fn eval_rvalue_into(
        &mut self,
        rv: &Rvalue,
        dst_addr: ClValue,
        dst_ty: &Type,
        span: Span,
    ) -> Result<(), String> {
        match rv {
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
            Rvalue::StaticBytes(bytes) => {
                let ptr = self.builder.ins().symbol_value(self.ptr_ty, self.literal_globals[bytes]);
                let len = self.builder.ins().iconst(types::I64, bytes.len() as i64);
                self.emit_shadow_check(dst_addr, NATIVE_SLICE_SIZE, 8, AccessMode::Write)?;
                self.builder.ins().store(MemFlagsData::new(), ptr, dst_addr, NATIVE_SLICE_PTR_OFF as i32);
                self.builder.ins().store(MemFlagsData::new(), len, dst_addr, NATIVE_SLICE_LEN_OFF as i32);
                Ok(())
            }
            Rvalue::Subslice { place, start, end, .. } => {
                let (addr, ty) = self.compute_place_addr(place, span)?;
                let (base, len, stride) = match ty {
                    Type::Slice { elem, .. } => self.validate_slice(addr, &elem, span)?,
                    Type::Array(elem, n) => (
                        addr,
                        self.builder.ins().iconst(types::I64, i64::from(n)),
                        array_elem_stride(self.module, &elem).ok_or("array stride")?,
                    ),
                    _ => return Err("subslice requires contiguous storage".into()),
                };
                let (lo, _) = self.eval_operand_scalar(start, span)?;
                let (hi, _) = self.eval_operand_scalar(end, span)?;
                let reversed = self.builder.ins().icmp(IntCC::UnsignedGreaterThan, lo, hi);
                self.emit_trap_if_ops(reversed, TrapCode::OutOfBounds, TrapOperandKind::SliceRange, lo, hi, span)?;
                let past_end = self.builder.ins().icmp(IntCC::UnsignedGreaterThan, hi, len);
                self.emit_trap_if_ops(past_end, TrapCode::OutOfBounds, TrapOperandKind::Bounds, hi, len, span)?;
                let offset = self.builder.ins().imul_imm_s(lo, i64::from(stride));
                let ptr = self.builder.ins().iadd(base, offset);
                let count = self.builder.ins().isub(hi, lo);
                self.emit_shadow_check(dst_addr, NATIVE_SLICE_SIZE, 8, AccessMode::Write)?;
                self.builder.ins().store(MemFlagsData::new(), ptr, dst_addr, NATIVE_SLICE_PTR_OFF as i32);
                self.builder.ins().store(MemFlagsData::new(), count, dst_addr, NATIVE_SLICE_LEN_OFF as i32);
                Ok(())
            }
            Rvalue::Len(place) => {
                let (addr, ty) = self.compute_place_addr(place, span)?;
                match ty {
                    Type::Array(_, n) => {
                        let v = self.builder.ins().iconst(types::I32, n as i64);
                        self.emit_shadow_check(dst_addr, 4, 4, AccessMode::Write)?;
                        self.builder.ins().store(MemFlagsData::new(), v, dst_addr, 0);
                    }
                    Type::Slice { elem, .. } => {
                        let (_, len64, _) = self.validate_slice(addr, &elem, span)?;
                        let len32 = self.builder.ins().ireduce(types::I32, len64);
                        self.emit_shadow_check(dst_addr, 4, 4, AccessMode::Write)?;
                        self.builder.ins().store(MemFlagsData::new(), len32, dst_addr, 0);
                    }
                    Type::Table(_) => {
                        self.emit_shadow_check(addr, 8, 8, AccessMode::ReadInit)?;
                        let th = self.builder.ins().load(types::I64, MemFlagsData::new(), addr, 0);
                        let call = self.runtime_call(Helper::TableLen, &[self.ctx_ptr, th, dst_addr])?;
                        let status = self.builder.inst_results(call)[0];
                        self.emit_check_status(status, span)?;
                    }
                    Type::Columns(_) => {
                        self.emit_shadow_check(addr, 8, 8, AccessMode::ReadInit)?;
                        let ch = self.builder.ins().load(types::I64, MemFlagsData::new(), addr, 0);
                        let call = self.runtime_call(Helper::ColumnsLen, &[self.ctx_ptr, ch, dst_addr])?;
                        let status = self.builder.inst_results(call)[0];
                        self.emit_check_status(status, span)?;
                    }
                    Type::ColumnsView { fields, .. } => {
                        let off = (fields.len() * 8) as i32;
                        self.emit_shadow_check_off(addr, off, 8, 8, AccessMode::ReadInit)?;
                        let len64 = self.builder.ins().load(types::I64, MemFlagsData::new(), addr, off);
                        let len32 = self.builder.ins().ireduce(types::I32, len64);
                        self.emit_shadow_check(dst_addr, 4, 4, AccessMode::Write)?;
                        self.builder.ins().store(MemFlagsData::new(), len32, dst_addr, 0);
                    }
                    _ => return Err(format!("Len on unsupported type {:?}", ty)),
                }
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
            Rvalue::TableNew { table_id, capacity } => {
                self.emit_memzero(dst_addr, type_size_abi(self.module, dst_ty)?, 8)?;
                let (cap_val, _) = self.eval_operand_scalar(capacity, span)?;
                let tid_val = self.builder.ins().iconst(types::I32, table_id.0 as i64);
                let call = self.runtime_call(
                    Helper::TableNew,
                    &[self.ctx_ptr, tid_val, cap_val, dst_addr],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
                Ok(())
            }
            Rvalue::SliceOffset { base, sub } => {
                let (b_addr, b_ty) = self.compute_place_addr(base, span)?;
                let (s_addr, s_ty) = self.compute_place_addr(sub, span)?;
                let (b_ptr, b_len, stride) = match b_ty {
                    Type::Slice { elem, .. } => self.validate_slice(b_addr, &elem, span)?,
                    Type::Array(elem, n) => (
                        b_addr,
                        self.builder.ins().iconst(types::I64, i64::from(n)),
                        array_elem_stride(self.module, &elem).ok_or("array stride")?,
                    ),
                    _ => return Err("SliceOffset base requires contiguous storage".into()),
                };
                let (s_ptr, s_len, _) = match s_ty {
                    Type::Slice { elem, .. } => self.validate_slice(s_addr, &elem, span)?,
                    Type::Array(elem, n) => (
                        s_addr,
                        self.builder.ins().iconst(types::I64, i64::from(n)),
                        array_elem_stride(self.module, &elem).ok_or("array stride")?,
                    ),
                    _ => return Err("SliceOffset sub requires contiguous storage".into()),
                };
                let b_int = if self.ptr_ty == types::I64 { b_ptr } else { self.builder.ins().uextend(types::I64, b_ptr) };
                let s_int = if self.ptr_ty == types::I64 { s_ptr } else { self.builder.ins().uextend(types::I64, s_ptr) };
                let before = self.builder.ins().icmp(IntCC::UnsignedLessThan, s_int, b_int);
                self.emit_trap_if(before, TrapCode::OutOfBounds, span)?;
                let diff_bytes = self.builder.ins().isub(s_int, b_int);
                let step = i64::from(stride.max(1));
                let off = if step == 1 {
                    diff_bytes
                } else {
                    let rem = self.builder.ins().urem_imm_u(diff_bytes, step);
                    let unaligned = self.builder.ins().icmp_imm_s(IntCC::NotEqual, rem, 0);
                    self.emit_trap_if(unaligned, TrapCode::OutOfBounds, span)?;
                    self.builder.ins().udiv_imm_u(diff_bytes, step)
                };
                let len_too_big = self.builder.ins().icmp(IntCC::UnsignedGreaterThan, s_len, b_len);
                self.emit_trap_if(len_too_big, TrapCode::OutOfBounds, span)?;
                let max_off = self.builder.ins().isub(b_len, s_len);
                let past = self.builder.ins().icmp(IntCC::UnsignedGreaterThan, off, max_off);
                self.emit_trap_if_ops(past, TrapCode::OutOfBounds, TrapOperandKind::Bounds, off, max_off, span)?;
                self.emit_shadow_check(dst_addr, 8, 8, AccessMode::Write)?;
                self.builder.ins().store(MemFlagsData::new(), off, dst_addr, 0);
                Ok(())
            }
            Rvalue::FreezeBuffer { table }
            | Rvalue::BufferView { table, .. } => {
                let th = self.load_table_handle(table, span)?;
                let mutable = matches!(rv, Rvalue::BufferView { mutable: true, .. });
                let write = self.builder.ins().iconst(types::I32, i64::from(mutable));
                let call = self.runtime_call(Helper::BufferView, &[self.ctx_ptr, th, write, dst_addr])?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
                Ok(())
            }
            Rvalue::TableLen { table } => {
                let th = self.load_table_handle(table, span)?;
                let call = self.runtime_call(Helper::TableLen, &[self.ctx_ptr, th, dst_addr])?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
                Ok(())
            }
            Rvalue::TableContains { table, handle } => {
                let th = self.load_table_handle(table, span)?;
                let (h_addr, _) = self.eval_operand_temp(handle, span)?;
                let call = self.runtime_call(Helper::TableContains, &[self.ctx_ptr, th, h_addr, dst_addr])?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
                Ok(())
            }
            Rvalue::TableInsert { table, value } => {
                let th = self.load_table_handle(table, span)?;
                let (v_addr, v_ty) = self.eval_operand_temp(value, span)?;
                let v_len = self.builder.ins().iconst(types::I32, type_size_abi(self.module, &v_ty)? as i64);
                let call = self.runtime_call(
                    Helper::TableInsert,
                    &[self.ctx_ptr, th, v_addr, v_len, dst_addr],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
                Ok(())
            }
            Rvalue::TableTryInsert { table, value, result_enum } => {
                let th = self.load_table_handle(table, span)?;
                let (v_addr, v_ty) = self.eval_operand_temp(value, span)?;
                let v_len = self.builder.ins().iconst(types::I32, type_size_abi(self.module, &v_ty)? as i64);
                let eid = self.builder.ins().iconst(types::I32, result_enum.0 as i64);
                let out_len = self.builder.ins().iconst(types::I32, type_size_abi(self.module, dst_ty)? as i64);
                let call = self.runtime_call(
                    Helper::TableTryInsert,
                    &[self.ctx_ptr, th, v_addr, v_len, eid, dst_addr, out_len],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
                Ok(())
            }
            Rvalue::TableGet { table, handle } => {
                let th = self.load_table_handle(table, span)?;
                let (h_addr, _) = self.eval_operand_temp(handle, span)?;
                let out_len = self.builder.ins().iconst(types::I32, type_size_abi(self.module, dst_ty)? as i64);
                let call = self.runtime_call(
                    Helper::TableGet,
                    &[self.ctx_ptr, th, h_addr, dst_addr, out_len],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
                Ok(())
            }
            Rvalue::TableGetMut { table, handle } => {
                let th = self.load_table_handle(table, span)?;
                let (h_addr, _) = self.eval_operand_temp(handle, span)?;
                let call = self.runtime_call(
                    Helper::TableGetMut,
                    &[self.ctx_ptr, th, h_addr, dst_addr],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
                Ok(())
            }
            Rvalue::TableGetAt { table, dense_index } => {
                let th = self.load_table_handle(table, span)?;
                let (idx_val, _) = self.eval_operand_scalar(dense_index, span)?;
                let out_len = self.builder.ins().iconst(types::I32, type_size_abi(self.module, dst_ty)? as i64);
                let call = self.runtime_call(
                    Helper::TableGetAt,
                    &[self.ctx_ptr, th, idx_val, dst_addr, out_len],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
                Ok(())
            }
            Rvalue::TableHandleAt { table, dense_index } => {
                let th = self.load_table_handle(table, span)?;
                let (idx_val, _) = self.eval_operand_scalar(dense_index, span)?;
                let call = self.runtime_call(
                    Helper::TableHandleAt,
                    &[self.ctx_ptr, th, idx_val, dst_addr],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
                Ok(())
            }
            Rvalue::ColumnsNew { elem_type, capacity } => {
                self.emit_memzero(dst_addr, type_size_abi(self.module, dst_ty)?, 8)?;
                let (cap_val, _) = self.eval_operand_scalar(capacity, span)?;
                let etid_val = self.builder.ins().iconst(types::I32, elem_type.0 as i64);
                let call = self.runtime_call(
                    Helper::ColumnsNew,
                    &[self.ctx_ptr, etid_val, cap_val, dst_addr],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
                Ok(())
            }
            Rvalue::ColumnsLen { columns } => {
                let ch = self.load_columns_handle(columns, span)?;
                let call = self.runtime_call(Helper::ColumnsLen, &[self.ctx_ptr, ch, dst_addr])?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
                Ok(())
            }
            Rvalue::ColumnsCap { columns } => {
                let ch = self.load_columns_handle(columns, span)?;
                let call = self.runtime_call(Helper::ColumnsCap, &[self.ctx_ptr, ch, dst_addr])?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
                Ok(())
            }
            Rvalue::ColumnsTryPush { columns, value, result_enum } => {
                let ch = self.load_columns_handle(columns, span)?;
                let (vaddr, vty) = self.eval_operand_temp(value, span)?;
                let vsz = type_size_abi(self.module, &vty)?;
                let vlen = self.builder.ins().iconst(types::I32, vsz as i64);
                let eid = self.builder.ins().iconst(types::I32, result_enum.0 as i64);
                let out_sz = type_size_abi(self.module, &Type::Enum(*result_enum))?;
                let out_len = self.builder.ins().iconst(types::I32, out_sz as i64);
                let call = self.runtime_call(
                    Helper::ColumnsTryPush,
                    &[self.ctx_ptr, ch, vaddr, vlen, eid, dst_addr, out_len],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
                Ok(())
            }
            Rvalue::ColumnsGetAt { columns, index } => {
                let ch = self.load_columns_handle(columns, span)?;
                let (idx_val, _) = self.eval_operand_scalar(index, span)?;
                let out_sz = type_size_abi(self.module, dst_ty)?;
                let out_len = self.builder.ins().iconst(types::I32, out_sz as i64);
                let call = self.runtime_call(
                    Helper::ColumnsGetAt,
                    &[self.ctx_ptr, ch, idx_val, dst_addr, out_len],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
                Ok(())
            }
            Rvalue::ColumnsProject { columns, fields, mutable } => {
                let ch = self.load_columns_handle(columns, span)?;
                let (_, fbuf) = self.temp_slot((fields.len() as u32).max(1) * 4);
                if !fields.is_empty() {
                    self.emit_shadow_check(fbuf, (fields.len() * 4) as u32, 4, AccessMode::Write)?;
                }
                for (i, &fi) in fields.iter().enumerate() {
                    let v = self.builder.ins().iconst(types::I32, fi as i64);
                    self.builder.ins().store(MemFlagsData::new(), v, fbuf, (i * 4) as i32);
                }
                let flen = self.builder.ins().iconst(types::I32, fields.len() as i64);
                let mut_v = self.builder.ins().iconst(types::I32, i64::from(*mutable));
                let call = self.runtime_call(
                    Helper::ColumnsProject,
                    &[self.ctx_ptr, ch, fbuf, flen, mut_v, dst_addr],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
                Ok(())
            }
            Rvalue::ColumnsViewLen { view } => {
                let (vaddr, vty) = self.compute_place_addr(view, span)?;
                let Type::ColumnsView { fields, .. } = vty else {
                    return Err(format!("ColumnsViewLen expects ColumnsView, got {:?}", vty));
                };
                let off = (fields.len() * 8) as i32;
                self.emit_shadow_check_off(vaddr, off, 8, 8, AccessMode::ReadInit)?;
                let len64 = self.builder.ins().load(types::I64, MemFlagsData::new(), vaddr, off);
                let len32 = self.builder.ins().ireduce(types::I32, len64);
                self.emit_shadow_check(dst_addr, 4, 4, AccessMode::Write)?;
                self.builder.ins().store(MemFlagsData::new(), len32, dst_addr, 0);
                Ok(())
            }
            Rvalue::ColumnsViewField { view, field_pos } => {
                let (vaddr, vty) = self.compute_place_addr(view, span)?;
                let Type::ColumnsView { fields, .. } = vty else {
                    return Err(format!("ColumnsViewField expects ColumnsView, got {:?}", vty));
                };
                let col_off = (*field_pos as usize * 8) as i32;
                let len_off = (fields.len() * 8) as i32;
                self.emit_shadow_check_off(vaddr, col_off, 8, 8, AccessMode::ReadInit)?;
                let col_ptr = self.builder.ins().load(types::I64, MemFlagsData::new(), vaddr, col_off);
                self.emit_shadow_check_off(vaddr, len_off, 8, 8, AccessMode::ReadInit)?;
                let len64 = self.builder.ins().load(types::I64, MemFlagsData::new(), vaddr, len_off);
                self.emit_shadow_check(dst_addr, NATIVE_SLICE_SIZE, 8, AccessMode::Write)?;
                self.builder.ins().store(MemFlagsData::new(), col_ptr, dst_addr, NATIVE_SLICE_PTR_OFF as i32);
                self.builder.ins().store(MemFlagsData::new(), len64, dst_addr, NATIVE_SLICE_LEN_OFF as i32);
                Ok(())
            }
            Rvalue::TableIntoColumns { table } => {
                self.emit_memzero(dst_addr, type_size_abi(self.module, dst_ty)?, 8)?;
                let (taddr, _) = self.compute_place_addr(table, span)?;
                self.emit_shadow_check(taddr, 8, 8, AccessMode::ReadInit)?;
                let th = self.builder.ins().load(types::I64, MemFlagsData::new(), taddr, 0);
                let zero = self.builder.ins().iconst(types::I64, 0);
                self.emit_shadow_check(taddr, 8, 8, AccessMode::Write)?;
                self.builder.ins().store(MemFlagsData::new(), zero, taddr, 0);
                let call = self.runtime_call(
                    Helper::TableIntoColumns,
                    &[self.ctx_ptr, th, dst_addr],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span)?;
                Ok(())
            }
            Rvalue::ColumnsIntoTable { columns, table_id } => {
                self.emit_memzero(dst_addr, type_size_abi(self.module, dst_ty)?, 8)?;
                let (caddr, _) = self.compute_place_addr(columns, span)?;
                self.emit_shadow_check(caddr, 8, 8, AccessMode::ReadInit)?;
                let ch = self.builder.ins().load(types::I64, MemFlagsData::new(), caddr, 0);
                let zero = self.builder.ins().iconst(types::I64, 0);
                self.emit_shadow_check(caddr, 8, 8, AccessMode::Write)?;
                self.builder.ins().store(MemFlagsData::new(), zero, caddr, 0);
                let tid = self.builder.ins().iconst(types::I32, table_id.0 as i64);
                let call = self.runtime_call(
                    Helper::ColumnsIntoTable,
                    &[self.ctx_ptr, ch, tid, dst_addr],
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

    fn eval_aggregate_into(
        &mut self,
        kind: &AggregateKind,
        operands: &[Operand],
        dst_addr: ClValue,
        span: Span,
    ) -> Result<(), String> {
        match kind {
            AggregateKind::Struct(sid) => {
                let (sz, align) = type_size_align_abi(self.module, &Type::Struct(*sid))
                    .ok_or("invalid struct layout")?;
                if sz > 0 {
                    self.emit_memzero(dst_addr, sz, align)?;
                }
                for (i, op) in operands.iter().enumerate() {
                    let (off, fty) = struct_field_offset(self.module, *sid, i as u32)
                        .ok_or("invalid struct aggregate field")?;
                    let fsz = type_size_abi(self.module, &fty)?;
                    if fsz > 0 {
                        let faddr = if off == 0 {
                            dst_addr
                        } else {
                            self.builder.ins().iadd_imm_s(dst_addr, off as i64)
                        };
                        self.eval_operand_into(op, faddr, span)?;
                    }
                }
                Ok(())
            }
            AggregateKind::Enum { enum_id, variant } => {
                let elay = compute_enum_layout(self.module, *enum_id).ok_or("enum layout")?;
                self.emit_memzero(dst_addr, elay.size, elay.align)?;
                let tag = self.builder.ins().iconst(types::I32, *variant as i64);
                self.builder.ins().store(MemFlagsData::new(), tag, dst_addr, 0);
                let vlay = elay.variants.get(*variant as usize).ok_or("enum variant layout")?;
                let vdef = self
                    .module
                    .enums
                    .get(enum_id.index())
                    .and_then(|e| e.variants.get(*variant as usize))
                    .ok_or("enum variant def")?;
                for ((op, &off), pty) in operands
                    .iter()
                    .zip(vlay.field_offsets.iter())
                    .zip(vdef.payload.iter())
                {
                    let psz = type_size_abi(self.module, pty)?;
                    if psz > 0 {
                        let paddr = self.builder.ins().iadd_imm_s(dst_addr, off as i64);
                        self.eval_operand_into(op, paddr, span)?;
                    }
                }
                Ok(())
            }
            AggregateKind::Tuple => {
                let mut elem_tys = Vec::with_capacity(operands.len());
                for op in operands {
                    elem_tys.push(operand_type(self.module, self.func, op)?);
                }
                let (sz, align) = type_size_align_abi(self.module, &Type::Tuple(elem_tys.clone()))
                    .ok_or("invalid tuple layout")?;
                if sz > 0 {
                    self.emit_memzero(dst_addr, sz, align)?;
                }
                for (i, op) in operands.iter().enumerate() {
                    let (off, ety) = tuple_field_offset(self.module, &elem_tys, i as u32)
                        .ok_or("tuple field offset")?;
                    let esz = type_size_abi(self.module, &ety)?;
                    if esz > 0 {
                        let eaddr = if off == 0 {
                            dst_addr
                        } else {
                            self.builder.ins().iadd_imm_s(dst_addr, off as i64)
                        };
                        self.eval_operand_into(op, eaddr, span)?;
                    }
                }
                Ok(())
            }
            AggregateKind::Array(elem_ty) => {
                let stride = array_elem_stride(self.module, elem_ty).ok_or("array stride")?;
                let (esz, ealign) = type_size_align_abi(self.module, elem_ty)
                    .ok_or("invalid array elem layout")?;
                let total = stride * (operands.len() as u32);
                if total > 0 {
                    self.emit_memzero(dst_addr, total, ealign)?;
                }
                if esz > 0 {
                    for (i, op) in operands.iter().enumerate() {
                        let eaddr = if i == 0 {
                            dst_addr
                        } else {
                            self.builder.ins().iadd_imm_s(dst_addr, (i as i64) * (stride as i64))
                        };
                        self.eval_operand_into(op, eaddr, span)?;
                    }
                }
                Ok(())
            }
            AggregateKind::Vec2
            | AggregateKind::Vec3
            | AggregateKind::Vec4
            | AggregateKind::Mat4 => {
                let total = (operands.len() as u32) * 4;
                self.emit_shadow_check(dst_addr, total, 4, AccessMode::Write)?;
                for (i, op) in operands.iter().enumerate() {
                    let (v, _) = self.eval_operand_scalar(op, span)?;
                    self.builder
                        .ins()
                        .store(MemFlagsData::new(), v, dst_addr, (i as i32) * 4);
                }
                Ok(())
            }
        }
    }

    fn eval_binop_into(
        &mut self,
        op: BinOp,
        lhs: &Operand,
        rhs: &Operand,
        dst_addr: ClValue,
        span: Span,
    ) -> Result<(), String> {
        let lty = operand_type(self.module, self.func, lhs)?;
        match op {
            // Vector and matrix operations
            BinOp::VecAdd | BinOp::VecSub | BinOp::VecMul | BinOp::VecDiv => {
                let (la, _) = self.eval_operand_temp(lhs, span)?;
                let (ra, _) = self.eval_operand_temp(rhs, span)?;
                let len = vec_or_mat_len(&lty);
                let total = (len as u32) * 4;
                self.emit_shadow_check(la, total, 4, AccessMode::ReadInit)?;
                self.emit_shadow_check(ra, total, 4, AccessMode::ReadInit)?;
                self.emit_shadow_check(dst_addr, total, 4, AccessMode::Write)?;
                for i in 0..len {
                    let off = (i as i32) * 4;
                    let a = self.builder.ins().load(types::F32, MemFlagsData::new(), la, off);
                    let b = self.builder.ins().load(types::F32, MemFlagsData::new(), ra, off);
                    let r = match op {
                        BinOp::VecAdd => self.builder.ins().fadd(a, b),
                        BinOp::VecSub => self.builder.ins().fsub(a, b),
                        BinOp::VecMul => self.builder.ins().fmul(a, b),
                        BinOp::VecDiv => self.builder.ins().fdiv(a, b),
                        _ => unreachable!(),
                    };
                    self.builder.ins().store(MemFlagsData::new(), r, dst_addr, off);
                }
                Ok(())
            }
            BinOp::VecScale => {
                let (la, _) = self.eval_operand_temp(lhs, span)?;
                let (s, _) = self.eval_operand_scalar(rhs, span)?;
                let len = vec_or_mat_len(&lty);
                let total = (len as u32) * 4;
                self.emit_shadow_check(la, total, 4, AccessMode::ReadInit)?;
                self.emit_shadow_check(dst_addr, total, 4, AccessMode::Write)?;
                for i in 0..len {
                    let off = (i as i32) * 4;
                    let a = self.builder.ins().load(types::F32, MemFlagsData::new(), la, off);
                    let r = self.builder.ins().fmul(a, s);
                    self.builder.ins().store(MemFlagsData::new(), r, dst_addr, off);
                }
                Ok(())
            }
            BinOp::VecDot => {
                let (la, _) = self.eval_operand_temp(lhs, span)?;
                let (ra, _) = self.eval_operand_temp(rhs, span)?;
                let len = vec_or_mat_len(&lty);
                let total = (len as u32) * 4;
                self.emit_shadow_check(la, total, 4, AccessMode::ReadInit)?;
                self.emit_shadow_check(ra, total, 4, AccessMode::ReadInit)?;
                self.emit_shadow_check(dst_addr, 4, 4, AccessMode::Write)?;
                let mut acc = None;
                for i in 0..len {
                    let off = (i as i32) * 4;
                    let a = self.builder.ins().load(types::F32, MemFlagsData::new(), la, off);
                    let b = self.builder.ins().load(types::F32, MemFlagsData::new(), ra, off);
                    let prod = self.builder.ins().fmul(a, b);
                    acc = Some(match acc {
                        None => prod,
                        Some(prev) => self.builder.ins().fadd(prev, prod),
                    });
                }
                let out = acc.unwrap_or_else(|| self.builder.ins().f32const(0.0));
                self.builder.ins().store(MemFlagsData::new(), out, dst_addr, 0);
                Ok(())
            }
            BinOp::VecCross => {
                let (la, _) = self.eval_operand_temp(lhs, span)?;
                let (ra, _) = self.eval_operand_temp(rhs, span)?;
                self.emit_shadow_check(la, 12, 4, AccessMode::ReadInit)?;
                self.emit_shadow_check(ra, 12, 4, AccessMode::ReadInit)?;
                self.emit_shadow_check(dst_addr, 12, 4, AccessMode::Write)?;
                let ax = self.builder.ins().load(types::F32, MemFlagsData::new(), la, 0);
                let ay = self.builder.ins().load(types::F32, MemFlagsData::new(), la, 4);
                let az = self.builder.ins().load(types::F32, MemFlagsData::new(), la, 8);
                let bx = self.builder.ins().load(types::F32, MemFlagsData::new(), ra, 0);
                let by = self.builder.ins().load(types::F32, MemFlagsData::new(), ra, 4);
                let bz = self.builder.ins().load(types::F32, MemFlagsData::new(), ra, 8);
                let p0 = self.builder.ins().fmul(ay, bz);
                let p1 = self.builder.ins().fmul(az, by);
                let cx = self.builder.ins().fsub(p0, p1);
                let p2 = self.builder.ins().fmul(az, bx);
                let p3 = self.builder.ins().fmul(ax, bz);
                let cy = self.builder.ins().fsub(p2, p3);
                let p4 = self.builder.ins().fmul(ax, by);
                let p5 = self.builder.ins().fmul(ay, bx);
                let cz = self.builder.ins().fsub(p4, p5);
                self.builder.ins().store(MemFlagsData::new(), cx, dst_addr, 0);
                self.builder.ins().store(MemFlagsData::new(), cy, dst_addr, 4);
                self.builder.ins().store(MemFlagsData::new(), cz, dst_addr, 8);
                Ok(())
            }
            BinOp::MatVecMul => {
                let (ma, _) = self.eval_operand_temp(lhs, span)?;
                let (va, _) = self.eval_operand_temp(rhs, span)?;
                self.emit_shadow_check(ma, 64, 4, AccessMode::ReadInit)?;
                self.emit_shadow_check(va, 16, 4, AccessMode::ReadInit)?;
                self.emit_shadow_check(dst_addr, 16, 4, AccessMode::Write)?;
                let v = [
                    self.builder.ins().load(types::F32, MemFlagsData::new(), va, 0),
                    self.builder.ins().load(types::F32, MemFlagsData::new(), va, 4),
                    self.builder.ins().load(types::F32, MemFlagsData::new(), va, 8),
                    self.builder.ins().load(types::F32, MemFlagsData::new(), va, 12),
                ];
                for row in 0..4usize {
                    let m0 = self.builder.ins().load(types::F32, MemFlagsData::new(), ma, (row * 4) as i32);
                    let m1 = self.builder.ins().load(types::F32, MemFlagsData::new(), ma, ((4 + row) * 4) as i32);
                    let m2 = self.builder.ins().load(types::F32, MemFlagsData::new(), ma, ((8 + row) * 4) as i32);
                    let m3 = self.builder.ins().load(types::F32, MemFlagsData::new(), ma, ((12 + row) * 4) as i32);
                    let t0 = self.builder.ins().fmul(m0, v[0]);
                    let t1 = self.builder.ins().fmul(m1, v[1]);
                    let t2 = self.builder.ins().fmul(m2, v[2]);
                    let t3 = self.builder.ins().fmul(m3, v[3]);
                    let s01 = self.builder.ins().fadd(t0, t1);
                    let s012 = self.builder.ins().fadd(s01, t2);
                    let s = self.builder.ins().fadd(s012, t3);
                    self.builder.ins().store(MemFlagsData::new(), s, dst_addr, (row * 4) as i32);
                }
                Ok(())
            }
            BinOp::MatMul => {
                let (aa, _) = self.eval_operand_temp(lhs, span)?;
                let (ba, _) = self.eval_operand_temp(rhs, span)?;
                self.emit_shadow_check(aa, 64, 4, AccessMode::ReadInit)?;
                self.emit_shadow_check(ba, 64, 4, AccessMode::ReadInit)?;
                self.emit_shadow_check(dst_addr, 64, 4, AccessMode::Write)?;
                for col in 0..4usize {
                    let b0 = self.builder.ins().load(types::F32, MemFlagsData::new(), ba, ((col * 4) * 4) as i32);
                    let b1 = self.builder.ins().load(types::F32, MemFlagsData::new(), ba, ((col * 4 + 1) * 4) as i32);
                    let b2 = self.builder.ins().load(types::F32, MemFlagsData::new(), ba, ((col * 4 + 2) * 4) as i32);
                    let b3 = self.builder.ins().load(types::F32, MemFlagsData::new(), ba, ((col * 4 + 3) * 4) as i32);
                    for row in 0..4usize {
                        let a0 = self.builder.ins().load(types::F32, MemFlagsData::new(), aa, (row * 4) as i32);
                        let a1 = self.builder.ins().load(types::F32, MemFlagsData::new(), aa, ((4 + row) * 4) as i32);
                        let a2 = self.builder.ins().load(types::F32, MemFlagsData::new(), aa, ((8 + row) * 4) as i32);
                        let a3 = self.builder.ins().load(types::F32, MemFlagsData::new(), aa, ((12 + row) * 4) as i32);
                        let t0 = self.builder.ins().fmul(a0, b0);
                        let t1 = self.builder.ins().fmul(a1, b1);
                        let t2 = self.builder.ins().fmul(a2, b2);
                        let t3 = self.builder.ins().fmul(a3, b3);
                        let s01 = self.builder.ins().fadd(t0, t1);
                        let s012 = self.builder.ins().fadd(s01, t2);
                        let s = self.builder.ins().fadd(s012, t3);
                        self.builder
                            .ins()
                            .store(MemFlagsData::new(), s, dst_addr, ((col * 4 + row) * 4) as i32);
                    }
                }
                Ok(())
            }
            BinOp::Eq | BinOp::Ne if lty.is_vec() || matches!(lty, Type::Handle(_) | Type::Unit) => {
                let res = self.eval_aggregate_eq(op == BinOp::Ne, &lty, lhs, rhs, span)?;
                self.emit_shadow_check(dst_addr, 1, 1, AccessMode::Write)?;
                self.builder.ins().store(MemFlagsData::new(), res, dst_addr, 0);
                Ok(())
            }
            _ => {
                let (lv, _) = self.eval_operand_scalar(lhs, span)?;
                let (rv, _) = self.eval_operand_scalar(rhs, span)?;
                let (out, out_ty) = self.eval_scalar_binop(op, &lty, lv, rv, span)?;
                self.store_scalar(dst_addr, &out_ty, out)?;
                Ok(())
            }
        }
    }

    fn eval_aggregate_eq(
        &mut self,
        negate: bool,
        ty: &Type,
        lhs: &Operand,
        rhs: &Operand,
        span: Span,
    ) -> Result<ClValue, String> {
        let mut eq = if matches!(ty, Type::Unit) {
            self.builder.ins().iconst(types::I8, 1)
        } else {
            let (la, _) = self.eval_operand_temp(lhs, span)?;
            let (ra, _) = self.eval_operand_temp(rhs, span)?;
            match ty {
                Type::Vec2 | Type::Vec3 | Type::Vec4 => {
                    let len = vec_or_mat_len(ty);
                    let total = (len as u32) * 4;
                    self.emit_shadow_check(la, total, 4, AccessMode::ReadInit)?;
                    self.emit_shadow_check(ra, total, 4, AccessMode::ReadInit)?;
                    let mut acc = self.builder.ins().iconst(types::I8, 1);
                    for i in 0..len {
                        let off = (i as i32) * 4;
                        let a = self.builder.ins().load(types::F32, MemFlagsData::new(), la, off);
                        let b = self.builder.ins().load(types::F32, MemFlagsData::new(), ra, off);
                        let lane = self.builder.ins().fcmp(FloatCC::Equal, a, b);
                        acc = self.builder.ins().band(acc, lane);
                    }
                    acc
                }
                Type::Handle(_) => {
                    self.emit_shadow_check(la, 12, 4, AccessMode::ReadInit)?;
                    self.emit_shadow_check(ra, 12, 4, AccessMode::ReadInit)?;
                    let mut acc = self.builder.ins().iconst(types::I8, 1);
                    for i in 0..3 {
                        let off = i * 4;
                        let a = self.builder.ins().load(types::I32, MemFlagsData::new(), la, off);
                        let b = self.builder.ins().load(types::I32, MemFlagsData::new(), ra, off);
                        let part = self.builder.ins().icmp(IntCC::Equal, a, b);
                        acc = self.builder.ins().band(acc, part);
                    }
                    acc
                }
                _ => return Err(format!("unsupported aggregate eq for {:?}", ty)),
            }
        };
        if negate {
            eq = self.builder.ins().bxor_imm_s(eq, 1);
        }
        Ok(eq)
    }

    fn eval_scalar_binop(
        &mut self,
        op: BinOp,
        ty: &Type,
        l: ClValue,
        r: ClValue,
        span: Span,
    ) -> Result<(ClValue, Type), String> {
        let is_signed = ty.is_signed_int();
        let is_float = ty.is_float();
        let cl_ty = scalar_cl_ty(ty);

        Ok(match op {
            BinOp::CheckedAdd => {
                let (res, ovf) = if is_signed {
                    self.builder.ins().sadd_overflow(l, r)
                } else {
                    self.builder.ins().uadd_overflow(l, r)
                };
                let kind = match ty {
                    Type::I32 => TrapOperandKind::AddI32,
                    Type::I64 => TrapOperandKind::AddI64,
                    Type::U32 => TrapOperandKind::AddU32,
                    _ => TrapOperandKind::AddU64,
                };
                let l64 = self.value_as_u64(l, is_signed);
                let r64 = self.value_as_u64(r, is_signed);
                self.emit_trap_if_ops(ovf, TrapCode::IntegerOverflow, kind, l64, r64, span)?;
                (res, ty.clone())
            }
            BinOp::CheckedSub => {
                let (res, ovf) = if is_signed {
                    self.builder.ins().ssub_overflow(l, r)
                } else {
                    self.builder.ins().usub_overflow(l, r)
                };
                let kind = match ty {
                    Type::I32 => TrapOperandKind::SubI32,
                    Type::I64 => TrapOperandKind::SubI64,
                    Type::U32 => TrapOperandKind::SubU32,
                    _ => TrapOperandKind::SubU64,
                };
                let l64 = self.value_as_u64(l, is_signed);
                let r64 = self.value_as_u64(r, is_signed);
                self.emit_trap_if_ops(ovf, TrapCode::IntegerOverflow, kind, l64, r64, span)?;
                (res, ty.clone())
            }
            BinOp::CheckedMul => {
                let (res, ovf) = if is_signed {
                    self.builder.ins().smul_overflow(l, r)
                } else {
                    self.builder.ins().umul_overflow(l, r)
                };
                let kind = match ty {
                    Type::I32 => TrapOperandKind::MulI32,
                    Type::I64 => TrapOperandKind::MulI64,
                    Type::U32 => TrapOperandKind::MulU32,
                    _ => TrapOperandKind::MulU64,
                };
                let l64 = self.value_as_u64(l, is_signed);
                let r64 = self.value_as_u64(r, is_signed);
                self.emit_trap_if_ops(ovf, TrapCode::IntegerOverflow, kind, l64, r64, span)?;
                (res, ty.clone())
            }
            BinOp::CheckedDiv | BinOp::CheckedRem => {
                let l64 = self.value_as_u64(l, is_signed);
                let r64 = self.value_as_u64(r, is_signed);
                let z = self.builder.ins().iconst(types::I64, 0);
                let is_zero = self.builder.ins().icmp_imm_s(IntCC::Equal, r, 0);
                let zkind = match (op, ty) {
                    (BinOp::CheckedDiv, Type::I32) => TrapOperandKind::DivByZeroI32,
                    (BinOp::CheckedDiv, Type::I64) => TrapOperandKind::DivByZeroI64,
                    (BinOp::CheckedDiv, Type::U32) => TrapOperandKind::DivByZeroU32,
                    (BinOp::CheckedDiv, _) => TrapOperandKind::DivByZeroU64,
                    (BinOp::CheckedRem, Type::I32) => TrapOperandKind::RemByZeroI32,
                    (BinOp::CheckedRem, Type::I64) => TrapOperandKind::RemByZeroI64,
                    (BinOp::CheckedRem, Type::U32) => TrapOperandKind::RemByZeroU32,
                    _ => TrapOperandKind::RemByZeroU64,
                };
                self.emit_trap_if_ops(is_zero, TrapCode::DivideByZero, zkind, l64, z, span)?;
                if is_signed {
                    let min_val = if *ty == Type::I32 {
                        i32::MIN as i64
                    } else {
                        i64::MIN
                    };
                    let is_min = self.builder.ins().icmp_imm_s(IntCC::Equal, l, min_val);
                    let is_neg1 = self.builder.ins().icmp_imm_s(IntCC::Equal, r, -1);
                    let ovf = self.builder.ins().band(is_min, is_neg1);
                    let okind = match (op, ty) {
                        (BinOp::CheckedDiv, Type::I32) => TrapOperandKind::DivOverflowI32,
                        (BinOp::CheckedDiv, _) => TrapOperandKind::DivOverflowI64,
                        (_, Type::I32) => TrapOperandKind::RemOverflowI32,
                        _ => TrapOperandKind::RemOverflowI64,
                    };
                    self.emit_trap_if_ops(ovf, TrapCode::IntegerOverflow, okind, l64, r64, span)?;
                }
                let res = match (op, is_signed) {
                    (BinOp::CheckedDiv, true) => self.builder.ins().sdiv(l, r),
                    (BinOp::CheckedDiv, false) => self.builder.ins().udiv(l, r),
                    (BinOp::CheckedRem, true) => self.builder.ins().srem(l, r),
                    (BinOp::CheckedRem, false) => self.builder.ins().urem(l, r),
                    _ => unreachable!(),
                };
                (res, ty.clone())
            }
            BinOp::WrapAdd => (self.builder.ins().iadd(l, r), ty.clone()),
            BinOp::WrapSub => (self.builder.ins().isub(l, r), ty.clone()),
            BinOp::WrapMul => (self.builder.ins().imul(l, r), ty.clone()),
            BinOp::SatAdd => {
                if is_signed {
                    let (res, ovf) = self.builder.ins().sadd_overflow(l, r);
                    let (min_v, max_v) = signed_min_max(&mut self.builder, cl_ty);
                    let neg = self.builder.ins().icmp_imm_s(IntCC::SignedLessThan, l, 0);
                    let sat = self.builder.ins().select(neg, min_v, max_v);
                    (self.builder.ins().select(ovf, sat, res), ty.clone())
                } else {
                    let (res, ovf) = self.builder.ins().uadd_overflow(l, r);
                    let max_v = self.builder.ins().iconst(cl_ty, -1);
                    (self.builder.ins().select(ovf, max_v, res), ty.clone())
                }
            }
            BinOp::SatSub => {
                if is_signed {
                    let (res, ovf) = self.builder.ins().ssub_overflow(l, r);
                    let (min_v, max_v) = signed_min_max(&mut self.builder, cl_ty);
                    let neg = self.builder.ins().icmp_imm_s(IntCC::SignedLessThan, l, 0);
                    let sat = self.builder.ins().select(neg, min_v, max_v);
                    (self.builder.ins().select(ovf, sat, res), ty.clone())
                } else {
                    let (res, ovf) = self.builder.ins().usub_overflow(l, r);
                    let zero_v = self.builder.ins().iconst(cl_ty, 0);
                    (self.builder.ins().select(ovf, zero_v, res), ty.clone())
                }
            }
            BinOp::SatMul => {
                if is_signed {
                    let (res, ovf) = self.builder.ins().smul_overflow(l, r);
                    let (min_v, max_v) = signed_min_max(&mut self.builder, cl_ty);
                    let sign = self.builder.ins().bxor(l, r);
                    let neg = self.builder.ins().icmp_imm_s(IntCC::SignedLessThan, sign, 0);
                    let sat = self.builder.ins().select(neg, min_v, max_v);
                    (self.builder.ins().select(ovf, sat, res), ty.clone())
                } else {
                    let (res, ovf) = self.builder.ins().umul_overflow(l, r);
                    let max_v = self.builder.ins().iconst(cl_ty, -1);
                    (self.builder.ins().select(ovf, max_v, res), ty.clone())
                }
            }
            BinOp::BitAnd | BinOp::And => (self.builder.ins().band(l, r), ty.clone()),
            BinOp::BitOr | BinOp::Or => (self.builder.ins().bor(l, r), ty.clone()),
            BinOp::BitXor => (self.builder.ins().bxor(l, r), ty.clone()),
            BinOp::Shl | BinOp::Shr => {
                let width = ty.int_bit_width().ok_or("shift on non-int")?;
                let oob = self
                    .builder
                    .ins()
                    .icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, r, width as i64);
                let kind = if op == BinOp::Shl {
                    TrapOperandKind::ShlOverflow
                } else {
                    TrapOperandKind::ShrOverflow
                };
                let r64 = self.value_as_u64(r, false);
                let w64 = self.builder.ins().iconst(types::I64, width as i64);
                self.emit_trap_if_ops(oob, TrapCode::IntegerOverflow, kind, r64, w64, span)?;
                let res = match (op, is_signed) {
                    (BinOp::Shl, _) => self.builder.ins().ishl(l, r),
                    (BinOp::Shr, true) => self.builder.ins().sshr(l, r),
                    (BinOp::Shr, false) => self.builder.ins().ushr(l, r),
                    _ => unreachable!(),
                };
                (res, ty.clone())
            }
            BinOp::FAdd => (self.builder.ins().fadd(l, r), ty.clone()),
            BinOp::FSub => (self.builder.ins().fsub(l, r), ty.clone()),
            BinOp::FMul => (self.builder.ins().fmul(l, r), ty.clone()),
            BinOp::FDiv => (self.builder.ins().fdiv(l, r), ty.clone()),
            BinOp::FRem => {
                let q = self.builder.ins().fdiv(l, r);
                let t = self.builder.ins().trunc(q);
                let p = self.builder.ins().fmul(t, r);
                (self.builder.ins().fsub(l, p), ty.clone())
            }
            BinOp::FMin | BinOp::FMax => {
                // Cranelift preserves signed-zero ties but propagates NaNs.
                // Use the shared number-preferred semantics for unordered pairs.
                let nan = self.builder.create_block();
                self.builder.set_cold_block(nan);
                let ordered = self.builder.create_block();
                let done = self.builder.create_block();
                let result = self.builder.append_block_param(done, scalar_cl_ty(ty));
                let unordered = self.builder.ins().fcmp(FloatCC::Unordered, l, r);
                self.builder.ins().brif(unordered, nan, &[], ordered, &[]);

                self.builder.switch_to_block(ordered);
                let value = if op == BinOp::FMin {
                    self.builder.ins().fmin(l, r)
                } else {
                    self.builder.ins().fmax(l, r)
                };
                self.builder.ins().jump(done, &[value.into()]);

                self.builder.switch_to_block(nan);
                let fref = match (op, ty) {
                    (BinOp::FMin, Type::F32) => Helper::F32Min,
                    (BinOp::FMin, _) => Helper::F64Min,
                    (BinOp::FMax, Type::F32) => Helper::F32Max,
                    _ => Helper::F64Max,
                };
                let call = self.runtime_call(fref, &[l, r])?;
                let value = self.builder.inst_results(call)[0];
                self.builder.ins().jump(done, &[value.into()]);
                self.builder.switch_to_block(done);
                (result, ty.clone())
            }
            BinOp::FAtan2 => {
                let fref = if *ty == Type::F32 { Helper::F32Atan2 } else { Helper::F64Atan2 };
                let call = self.runtime_call(fref, &[l, r])?;
                (self.builder.inst_results(call)[0], ty.clone())
            }
            BinOp::FPow => {
                let fref = if *ty == Type::F32 {
                    Helper::F32Pow
                } else {
                    Helper::F64Pow
                };
                let call = self.runtime_call(fref, &[l, r])?;
                (self.builder.inst_results(call)[0], ty.clone())
            }
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let b = if is_float {
                    let cc = match op {
                        BinOp::Eq => FloatCC::Equal,
                        BinOp::Ne => FloatCC::NotEqual,
                        BinOp::Lt => FloatCC::LessThan,
                        BinOp::Le => FloatCC::LessThanOrEqual,
                        BinOp::Gt => FloatCC::GreaterThan,
                        BinOp::Ge => FloatCC::GreaterThanOrEqual,
                        _ => unreachable!(),
                    };
                    self.builder.ins().fcmp(cc, l, r)
                } else {
                    let cc = match (op, is_signed) {
                        (BinOp::Eq, _) => IntCC::Equal,
                        (BinOp::Ne, _) => IntCC::NotEqual,
                        (BinOp::Lt, true) => IntCC::SignedLessThan,
                        (BinOp::Lt, false) => IntCC::UnsignedLessThan,
                        (BinOp::Le, true) => IntCC::SignedLessThanOrEqual,
                        (BinOp::Le, false) => IntCC::UnsignedLessThanOrEqual,
                        (BinOp::Gt, true) => IntCC::SignedGreaterThan,
                        (BinOp::Gt, false) => IntCC::UnsignedGreaterThan,
                        (BinOp::Ge, true) => IntCC::SignedGreaterThanOrEqual,
                        (BinOp::Ge, false) => IntCC::UnsignedGreaterThanOrEqual,
                        _ => unreachable!(),
                    };
                    self.builder.ins().icmp(cc, l, r)
                };
                (b, Type::Bool)
            }
            _ => return Err(format!("unsupported scalar binop {:?}", op)),
        })
    }

    fn eval_unop_into(
        &mut self,
        op: UnOp,
        operand: &Operand,
        dst_addr: ClValue,
        span: Span,
    ) -> Result<(), String> {
        let ty = operand_type(self.module, self.func, operand)?;
        match op {
            UnOp::VecNeg => {
                let (addr, _) = self.eval_operand_temp(operand, span)?;
                let len = vec_or_mat_len(&ty);
                let total = (len as u32) * 4;
                self.emit_shadow_check(addr, total, 4, AccessMode::ReadInit)?;
                self.emit_shadow_check(dst_addr, total, 4, AccessMode::Write)?;
                for i in 0..len {
                    let off = (i as i32) * 4;
                    let a = self.builder.ins().load(types::F32, MemFlagsData::new(), addr, off);
                    let r = self.builder.ins().fneg(a);
                    self.builder.ins().store(MemFlagsData::new(), r, dst_addr, off);
                }
                Ok(())
            }
            UnOp::VecLen => {
                let (addr, _) = self.eval_operand_temp(operand, span)?;
                let len = vec_or_mat_len(&ty);
                self.emit_shadow_check(addr, (len as u32) * 4, 4, AccessMode::ReadInit)?;
                self.emit_shadow_check(dst_addr, 4, 4, AccessMode::Write)?;
                let sum = self.emit_vec_sq_len(addr, len);
                let r = self.builder.ins().sqrt(sum);
                self.builder.ins().store(MemFlagsData::new(), r, dst_addr, 0);
                Ok(())
            }
            UnOp::VecNormalize => {
                let (addr, _) = self.eval_operand_temp(operand, span)?;
                let len = vec_or_mat_len(&ty);
                let total = (len as u32) * 4;
                self.emit_shadow_check(addr, total, 4, AccessMode::ReadInit)?;
                self.emit_shadow_check(dst_addr, total, 4, AccessMode::Write)?;
                let sum = self.emit_vec_sq_len(addr, len);
                let mag = self.builder.ins().sqrt(sum);
                let zero = self.builder.ins().f32const(0.0);
                let is_zero = self.builder.ins().fcmp(FloatCC::Equal, mag, zero);
                for i in 0..len {
                    let off = (i as i32) * 4;
                    let a = self.builder.ins().load(types::F32, MemFlagsData::new(), addr, off);
                    let norm = self.builder.ins().fdiv(a, mag);
                    let out = self.builder.ins().select(is_zero, zero, norm);
                    self.builder.ins().store(MemFlagsData::new(), out, dst_addr, off);
                }
                Ok(())
            }
            _ => {
                let (v, _) = self.eval_operand_scalar(operand, span)?;
                let r = match op {
                    UnOp::CheckedNeg => {
                        let min_val = if ty == Type::I32 {
                            i32::MIN as i64
                        } else {
                            i64::MIN
                        };
                        let is_min = self.builder.ins().icmp_imm_s(IntCC::Equal, v, min_val);
                        let kind = if ty == Type::I32 {
                            TrapOperandKind::NegOverflowI32
                        } else {
                            TrapOperandKind::NegOverflowI64
                        };
                        let v64 = self.value_as_u64(v, true);
                        let z = self.builder.ins().iconst(types::I64, 0);
                        self.emit_trap_if_ops(is_min, TrapCode::IntegerOverflow, kind, v64, z, span)?;
                        self.builder.ins().ineg(v)
                    }
                    UnOp::WrapNeg => self.builder.ins().ineg(v),
                    UnOp::FNeg => self.builder.ins().fneg(v),
                    UnOp::FSqrt => {
                        let res = self.builder.ins().sqrt(v);
                        let is_nan = self.builder.ins().fcmp(FloatCC::Unordered, res, res);
                        let nan = if ty == Type::F32 {
                            let bits = self
                                .builder
                                .ins()
                                .iconst(types::I32, i64::from(slime_math::CANON_NAN_F32_BITS));
                            self.builder.ins().bitcast(types::F32, MemFlagsData::new(), bits)
                        } else {
                            let bits = self
                                .builder
                                .ins()
                                .iconst(types::I64, slime_math::CANON_NAN_F64_BITS as i64);
                            self.builder.ins().bitcast(types::F64, MemFlagsData::new(), bits)
                        };
                        self.builder.ins().select(is_nan, nan, res)
                    }
                    UnOp::FAbs => self.builder.ins().fabs(v),
                    UnOp::FFloor => self.builder.ins().floor(v),
                    UnOp::FCeil => self.builder.ins().ceil(v),
                    UnOp::FExp | UnOp::FLog | UnOp::FLog2 | UnOp::FTan | UnOp::FSin | UnOp::FCos | UnOp::FRound => {
                        let fref = match (op, &ty) {
                            (UnOp::FExp, Type::F32) => Helper::F32Exp,
                            (UnOp::FExp, Type::F64) => Helper::F64Exp,
                            (UnOp::FLog, Type::F32) => Helper::F32Log,
                            (UnOp::FLog2, Type::F32) => Helper::F32Log2,
                            (UnOp::FLog, Type::F64) => Helper::F64Log,
                            (UnOp::FLog2, Type::F64) => Helper::F64Log2,
                            (UnOp::FTan, Type::F32) => Helper::F32Tan,
                            (UnOp::FTan, Type::F64) => Helper::F64Tan,
                            (UnOp::FRound, Type::F32) => Helper::F32Round,
                            (UnOp::FRound, Type::F64) => Helper::F64Round,
                            (UnOp::FSin, Type::F32) => Helper::F32Sin,
                            (UnOp::FSin, Type::F64) => Helper::F64Sin,
                            (UnOp::FCos, Type::F32) => Helper::F32Cos,
                            (UnOp::FCos, Type::F64) => Helper::F64Cos,
                            _ => unreachable!("verified float operand"),
                        };
                        let call = self.runtime_call(fref, &[v])?;
                        self.builder.inst_results(call)[0]
                    }
                    UnOp::Not => self.builder.ins().bxor_imm_s(v, 1),
                    UnOp::CountOnes => self.builder.ins().popcnt(v),
                    UnOp::LeadingZeros => self.builder.ins().clz(v),
                    UnOp::TrailingZeros => self.builder.ins().ctz(v),
                    UnOp::BitNot => self.builder.ins().bnot(v),
                    _ => unreachable!(),
                };
                self.store_scalar(dst_addr, &ty, r)?;
                Ok(())
            }
        }
    }

    fn emit_vec_sq_len(&mut self, addr: ClValue, len: usize) -> ClValue {
        let mut acc = None;
        for i in 0..len {
            let a = self.builder.ins().load(types::F32, MemFlagsData::new(), addr, (i as i32) * 4);
            let sq = self.builder.ins().fmul(a, a);
            acc = Some(match acc {
                None => sq,
                Some(prev) => self.builder.ins().fadd(prev, sq),
            });
        }
        acc.unwrap_or_else(|| self.builder.ins().f32const(0.0))
    }

    fn eval_cast(&mut self, kind: CastKind, operand: &Operand, span: Span) -> Result<ClValue, String> {
        let (v, _) = self.eval_operand_scalar(operand, span)?;
        Ok(match kind {
            CastKind::I32ToI64 => self.builder.ins().sextend(types::I64, v),
            CastKind::I64ToI32Checked => {
                let too_lo = self.builder.ins().icmp_imm_s(IntCC::SignedLessThan, v, i32::MIN as i64);
                let too_hi = self.builder.ins().icmp_imm_s(IntCC::SignedGreaterThan, v, i32::MAX as i64);
                let bad = self.builder.ins().bor(too_lo, too_hi);
                let z = self.builder.ins().iconst(types::I64, 0);
                self.emit_trap_if_ops(bad, TrapCode::IntegerOverflow, TrapOperandKind::CastI64, v, z, span)?;
                self.builder.ins().ireduce(types::I32, v)
            }
            CastKind::I64ToI32Trunc => self.builder.ins().ireduce(types::I32, v),
            CastKind::U32ToU64 | CastKind::U32ToI64 => self.builder.ins().uextend(types::I64, v),
            CastKind::U64ToU32Checked => {
                let too_hi = self.builder.ins().icmp_imm_s(IntCC::UnsignedGreaterThan, v, u32::MAX as i64);
                let z = self.builder.ins().iconst(types::I64, 0);
                self.emit_trap_if_ops(too_hi, TrapCode::IntegerOverflow, TrapOperandKind::CastU64, v, z, span)?;
                self.builder.ins().ireduce(types::I32, v)
            }
            CastKind::I32ToU32Checked | CastKind::I64ToU64Checked | CastKind::U64ToI64Checked => {
                let neg = self.builder.ins().icmp_imm_s(IntCC::SignedLessThan, v, 0);
                let kind = if kind == CastKind::U64ToI64Checked {
                    TrapOperandKind::CastU64
                } else {
                    TrapOperandKind::CastI64
                };
                let v64 = self.value_as_u64(v, kind == TrapOperandKind::CastI64);
                let z = self.builder.ins().iconst(types::I64, 0);
                self.emit_trap_if_ops(neg, TrapCode::IntegerOverflow, kind, v64, z, span)?;
                v
            }
            CastKind::U32ToI32Checked => {
                let hi = self.builder.ins().icmp_imm_s(IntCC::UnsignedGreaterThan, v, i32::MAX as i64);
                let v64 = self.value_as_u64(v, false);
                let z = self.builder.ins().iconst(types::I64, 0);
                self.emit_trap_if_ops(hi, TrapCode::IntegerOverflow, TrapOperandKind::CastU64, v64, z, span)?;
                v
            }
            CastKind::I32ToU32Wrap | CastKind::U32ToI32Wrap => v,
            CastKind::I32ToF32 | CastKind::I64ToF32 => self.builder.ins().fcvt_from_sint(types::F32, v),
            CastKind::I32ToF64 => self.builder.ins().fcvt_from_sint(types::F64, v),
            CastKind::I64ToF64 => self.builder.ins().fcvt_from_sint(types::F64, v),
            CastKind::U32ToF32 | CastKind::U64ToF32 => self.builder.ins().fcvt_from_uint(types::F32, v),
            CastKind::U32ToF64 | CastKind::U64ToF64 => self.builder.ins().fcvt_from_uint(types::F64, v),
            CastKind::F32ToF64 => self.builder.ins().fpromote(types::F64, v),
            CastKind::F64ToF32 => self.builder.ins().fdemote(types::F32, v),
            CastKind::F32ToU32Checked | CastKind::F64ToU32Checked => {
                let (lo, hi, ckind) = if kind == CastKind::F32ToU32Checked {
                    (self.builder.ins().f32const(0.0f32), self.builder.ins().f32const(4294967296.0f32), TrapOperandKind::CastF32)
                } else {
                    (self.builder.ins().f64const(0.0f64), self.builder.ins().f64const(4294967296.0f64), TrapOperandKind::CastF64)
                };
                let nonnegative = self.builder.ins().fcmp(FloatCC::GreaterThanOrEqual, v, lo);
                let fits = self.builder.ins().fcmp(FloatCC::LessThan, v, hi);
                let in_range = self.builder.ins().band(nonnegative, fits);
                let bad = self.builder.ins().bxor_imm_s(in_range, 1);
                let v64 = self.value_as_u64(v, false);
                let z = self.builder.ins().iconst(types::I64, 0);
                self.emit_trap_if_ops(bad, TrapCode::IntegerOverflow, ckind, v64, z, span)?;
                self.builder.ins().fcvt_to_uint(types::I32, v)
            }
            CastKind::F32ToI32Checked => {
                let lo = self.builder.ins().f32const(-2147483648.0f32);
                let hi = self.builder.ins().f32const(2147483648.0f32);
                let ge_lo = self.builder.ins().fcmp(FloatCC::GreaterThanOrEqual, v, lo);
                let lt_hi = self.builder.ins().fcmp(FloatCC::LessThan, v, hi);
                let in_range = self.builder.ins().band(ge_lo, lt_hi);
                let bad = self.builder.ins().bxor_imm_s(in_range, 1);
                let v64 = self.value_as_u64(v, false);
                let z = self.builder.ins().iconst(types::I64, 0);
                self.emit_trap_if_ops(bad, TrapCode::IntegerOverflow, TrapOperandKind::CastF32, v64, z, span)?;
                self.builder.ins().fcvt_to_sint(types::I32, v)
            }
            CastKind::F64ToI64Checked => {
                let lo = self.builder.ins().f64const(-9223372036854775808.0f64);
                let hi = self.builder.ins().f64const(9223372036854775808.0f64);
                let ge_lo = self.builder.ins().fcmp(FloatCC::GreaterThanOrEqual, v, lo);
                let lt_hi = self.builder.ins().fcmp(FloatCC::LessThan, v, hi);
                let in_range = self.builder.ins().band(ge_lo, lt_hi);
                let bad = self.builder.ins().bxor_imm_s(in_range, 1);
                let v64 = self.value_as_u64(v, false);
                let z = self.builder.ins().iconst(types::I64, 0);
                self.emit_trap_if_ops(bad, TrapCode::IntegerOverflow, TrapOperandKind::CastF64, v64, z, span)?;
                self.builder.ins().fcvt_to_sint(types::I64, v)
            }
            CastKind::I64ToU64Wrap | CastKind::U64ToI64Wrap => v,
            CastKind::F32ToBits => self.builder.ins().bitcast(types::I32, MemFlagsData::new(), v),
            CastKind::F64ToBits => self.builder.ins().bitcast(types::I64, MemFlagsData::new(), v),
            CastKind::BitsToF32 => self.builder.ins().bitcast(types::F32, MemFlagsData::new(), v),
            CastKind::BitsToF64 => self.builder.ins().bitcast(types::F64, MemFlagsData::new(), v),
            CastKind::BoolToU32 => self.builder.ins().uextend(types::I32, v),
            CastKind::U32ToBool => self.builder.ins().icmp_imm_s(IntCC::NotEqual, v, 0),
        })
    }
}

fn sanitize_name(name: &str) -> String {
    name.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect()
}

fn vec_or_mat_len(ty: &Type) -> usize {
    match ty {
        Type::Vec2 => 2,
        Type::Vec3 => 3,
        Type::Vec4 => 4,
        Type::Mat4 => 16,
        _ => 0,
    }
}

fn scalar_cl_ty(ty: &Type) -> ClType {
    match ty {
        Type::Bool => types::I8,
        Type::I32 | Type::U32 => types::I32,
        Type::F32 => types::F32,
        Type::F64 => types::F64,
        _ => types::I64,
    }
}

fn signed_min_max(builder: &mut FunctionBuilder<'_>, ty: ClType) -> (ClValue, ClValue) {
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

fn scalar_to_u64(builder: &mut FunctionBuilder<'_>, ty: &Type, val: ClValue) -> ClValue {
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

fn store_direct_value(builder: &mut FunctionBuilder<'_>, ty: &Type, raw_u64: ClValue, dst: ClValue) {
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

fn const_to_cl_scalar(builder: &mut FunctionBuilder<'_>, c: &ConstValue) -> ClValue {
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

fn write_const_ir(builder: &mut FunctionBuilder<'_>, c: &ConstValue, dst: ClValue) {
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

fn write_f32_slice_ir(builder: &mut FunctionBuilder<'_>, arr: &[f32], dst: ClValue) {
    for (i, f) in arr.iter().enumerate() {
        let bits = builder.ins().iconst(types::I32, f.to_bits() as i64);
        builder
            .ins()
            .store(MemFlagsData::new(), bits, dst, (i as i32) * 4);
    }
}

fn emit_memcpy_raw(builder: &mut FunctionBuilder<'_>, dst: ClValue, src: ClValue, size: u32) {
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

fn emit_memzero_raw(builder: &mut FunctionBuilder<'_>, dst: ClValue, size: u32) {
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

fn place_ty(module: &Module, func: &Function, place: &Place) -> Result<Type, String> {
    slime_mir::place_type(module, func, place)
        .map(|(ty, _)| ty)
        .map_err(|e| format!("cannot resolve place type for {:?} in `{}`: {}", place, func.name, e))
}

fn operand_type(module: &Module, func: &Function, op: &Operand) -> Result<Type, String> {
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

fn c_abi_cl_type(ty: &Type, ptr_ty: ClType) -> Result<Option<ClType>, String> {
    match ty {
        Type::Unit => Ok(None),
        Type::Bool | Type::I32 | Type::U32 => Ok(Some(types::I32)),
        Type::I64 | Type::U64 => Ok(Some(types::I64)),
        Type::F32 => Ok(Some(types::F32)),
        Type::F64 => Ok(Some(types::F64)),
        Type::Ref { .. } => Ok(Some(ptr_ty)),
        other => Err(format!("unsupported extern \"c\" ABI type {other:?}")),
    }
}

fn load_direct_word(fb: &mut FunctionBuilder<'_>, ptr: ClValue, ty: &Type) -> ClValue {
    match ty {
        Type::Unit => fb.ins().iconst(types::I64, 0),
        Type::Bool => {
            let b = fb.ins().load(types::I8, MemFlagsData::new(), ptr, 0);
            fb.ins().uextend(types::I64, b)
        }
        Type::I32 | Type::U32 | Type::F32 => {
            let w = fb.ins().load(types::I32, MemFlagsData::new(), ptr, 0);
            fb.ins().uextend(types::I64, w)
        }
        _ => fb.ins().load(types::I64, MemFlagsData::new(), ptr, 0),
    }
}

#[allow(clippy::too_many_arguments)]
fn compile_extern_c_stub(
    jit: &mut JITModule,
    imports: &RuntimeImports,
    fb_ctx: &mut FunctionBuilderContext,
    mir_module: &Module,
    mir_func: &Function,
    eid: ExternFnId,
    cl_fid: ClFuncId,
    sig: Signature,
    verify_memory: bool,
) -> Result<ClFuncId, String> {
    let ext = mir_module
        .extern_fns
        .get(eid.index())
        .ok_or_else(|| format!("missing extern_fn {:?}", eid))?;
    let target_cfg = jit.target_config();
    let ptr_ty = target_cfg.pointer_type();
    let mut ext_sig = jit.make_signature();
    for p in &ext.params {
        if let Some(ct) = c_abi_cl_type(p, ptr_ty)? {
            ext_sig.params.push(AbiParam::new(ct));
        }
    }
    let ret_cl = c_abi_cl_type(&ext.ret, ptr_ty)?;
    if let Some(rt) = ret_cl {
        ext_sig.returns.push(AbiParam::new(rt));
    }
    let ext_sym = format!("__slime_ext_{}", ext.id.0);
    let ext_fid = jit
        .declare_function(&ext_sym, Linkage::Import, &ext_sig)
        .map_err(|e| format!("declare extern `{}` failed: {}", ext.symbol, e))?;
    let taint_id = if ext.has_mut_ptr() {
        Some(imports.id(jit, Helper::MarkTainted)?)
    } else {
        None
    };
    let shadow_id = if verify_memory && !matches!(ext.ret, Type::Unit) {
        Some(imports.id(jit, Helper::ShadowCheckAccess)?)
    } else {
        None
    };
    let (ret_sz, ret_al) = type_size_align_abi(mir_module, &mir_func.ret_ty).unwrap_or((0, 1));

    let mut ctx = jit.make_context();
    ctx.func.signature = sig;
    {
        let mut fb = FunctionBuilder::new(&mut ctx.func, fb_ctx);
        let entry = fb.create_block();
        fb.append_block_params_for_function_params(entry);
        fb.switch_to_block(entry);
        let ctx_ptr = fb.block_params(entry)[0];
        let args_ptr = fb.block_params(entry)[1];
        let ret_ptr = fb.block_params(entry)[2];

        if let Some(tid) = taint_id {
            let taint_ref = jit.declare_func_in_func(tid, fb.func);
            let call = fb.ins().call(taint_ref, &[ctx_ptr]);
            let st = fb.inst_results(call)[0];
            let fail = fb.create_block();
            let cont = fb.create_block();
            let ok = fb.ins().icmp_imm_s(IntCC::Equal, st, 0);
            fb.ins().brif(ok, cont, &[], fail, &[]);
            fb.switch_to_block(fail);
            fb.ins().return_(&[st]);
            fb.seal_block(fail);
            fb.switch_to_block(cont);
            fb.seal_block(cont);
        }

        let ext_ref = jit.declare_func_in_func(ext_fid, fb.func);
        let mut call_args = Vec::with_capacity(ext.params.len());
        for (i, p) in ext.params.iter().enumerate() {
            let raw = fb
                .ins()
                .load(types::I64, MemFlagsData::new(), args_ptr, (i as i32) * 8);
            match p {
                Type::Unit => {}
                Type::Bool | Type::I32 | Type::U32 => call_args.push(fb.ins().ireduce(types::I32, raw)),
                Type::I64 | Type::U64 => call_args.push(raw),
                Type::F32 => {
                    let b = fb.ins().ireduce(types::I32, raw);
                    call_args.push(fb.ins().bitcast(types::F32, MemFlagsData::new(), b));
                }
                Type::F64 => call_args.push(fb.ins().bitcast(types::F64, MemFlagsData::new(), raw)),
                Type::Ref { .. } => call_args.push(raw),
                other => return Err(format!("unsupported extern arg {other:?}")),
            }
        }
        let call = fb.ins().call(ext_ref, &call_args);
        if let Some(rt) = ret_cl {
            let rv = fb.inst_results(call)[0];
            let store_val = if rt == types::F32 {
                fb.ins().bitcast(types::I32, MemFlagsData::new(), rv)
            } else if rt == types::F64 {
                fb.ins().bitcast(types::I64, MemFlagsData::new(), rv)
            } else {
                rv
            };
            fb.ins().store(MemFlagsData::new(), store_val, ret_ptr, 0);
            if let Some(sid) = shadow_id {
                let sref = jit.declare_func_in_func(sid, fb.func);
                let sz_v = fb.ins().iconst(types::I32, i64::from(ret_sz));
                let al_v = fb.ins().iconst(types::I32, i64::from(ret_al.max(1)));
                let md_v = fb.ins().iconst(types::I32, AccessMode::Write as i64);
                let z = fb.ins().iconst(types::I32, 0);
                let sc = fb.ins().call(sref, &[ctx_ptr, ret_ptr, sz_v, al_v, md_v, z, z, z]);
                let sst = fb.inst_results(sc)[0];
                emit_stub_check_status(&mut fb, sst);
            }
        }
        let zero = fb.ins().iconst(types::I32, 0);
        fb.ins().return_(&[zero]);
        fb.seal_block(entry);
        fb.finalize(target_cfg);
    }
    jit.define_function(cl_fid, &mut ctx)
        .map_err(|e| format!("define extern stub `{}` failed: {}", ext.symbol, e))?;
    Ok(cl_fid)
}

fn emit_stub_check_status(fb: &mut FunctionBuilder<'_>, status: ClValue) {
    let ok = fb.ins().icmp_imm_s(IntCC::Equal, status, 0);
    let fail = fb.create_block();
    let cont = fb.create_block();
    fb.ins().brif(ok, cont, &[], fail, &[]);
    fb.switch_to_block(fail);
    fb.ins().return_(&[status]);
    fb.seal_block(fail);
    fb.switch_to_block(cont);
    fb.seal_block(cont);
}

fn emit_stub_dispatch_fid(
    fb: &mut FunctionBuilder<'_>,
    ptr_ty: ClType,
    sig_ref: SigRef,
    ctx_ptr: ClValue,
    fid: slime_mir::FuncId,
    call_args_ptr: ClValue,
    ret_ptr: ClValue,
) -> ClValue {
    let disp_ptr = fb
        .ins()
        .load(ptr_ty, MemFlagsData::new(), ctx_ptr, CTX_DISPATCH_TABLE_OFF);
    let code_ptr = fb.ins().load(
        ptr_ty,
        MemFlagsData::new(),
        disp_ptr,
        (fid.0 as i32) * 8,
    );
    let call = fb
        .ins()
        .call_indirect(sig_ref, code_ptr, &[ctx_ptr, call_args_ptr, ret_ptr]);
    fb.inst_results(call)[0]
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

    match intr {
        MirIntrinsic::SharedNew { inner_ty, .. } => {
            let (sz, align) = type_size_align_abi(mir_module, inner_ty)
                .ok_or_else(|| format!("cannot lay out Shared inner type {inner_ty:?}"))?;
            let src_ptr = if is_direct_arg_type(inner_ty) {
                let ss = fb.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    8,
                    3,
                ));
                let raw = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 0);
                let sp = fb.ins().stack_addr(ptr_ty, ss, 0);
                fb.ins().store(MemFlagsData::new(), raw, sp, 0);
                sp
            } else {
                fb.ins().load(ptr_ty, MemFlagsData::new(), args_ptr, 0)
            };
            let sz_v = fb.ins().iconst(types::I32, i64::from(sz));
            let al_v = fb.ins().iconst(types::I32, i64::from(align));
            let st = call_helper(&mut fb, jit, Helper::SharedNew, &[ctx_ptr, src_ptr, sz_v, al_v, ret_ptr])?;
            emit_stub_check_status(&mut fb, st);
        }
        MirIntrinsic::SharedClone { .. } => {
            let s_ptr = fb.ins().load(ptr_ty, MemFlagsData::new(), args_ptr, 0);
            let h = fb.ins().load(types::I64, MemFlagsData::new(), s_ptr, 0);
            let st = call_helper(&mut fb, jit, Helper::SharedClone, &[ctx_ptr, h, ret_ptr])?;
            emit_stub_check_status(&mut fb, st);
        }
        MirIntrinsic::SharedGet { inner_ty, .. } => {
            let sz = type_size_abi(mir_module, inner_ty)?;
            let s_ptr = fb.ins().load(ptr_ty, MemFlagsData::new(), args_ptr, 0);
            let h = fb.ins().load(types::I64, MemFlagsData::new(), s_ptr, 0);
            let sz_v = fb.ins().iconst(types::I32, i64::from(sz));
            let st = call_helper(&mut fb, jit, Helper::SharedGet, &[ctx_ptr, h, ret_ptr, sz_v])?;
            emit_stub_check_status(&mut fb, st);
        }
        MirIntrinsic::SharedRefCount { .. } => {
            let s_ptr = fb.ins().load(ptr_ty, MemFlagsData::new(), args_ptr, 0);
            let h = fb.ins().load(types::I64, MemFlagsData::new(), s_ptr, 0);
            let st = call_helper(&mut fb, jit, Helper::SharedRc, &[ctx_ptr, h, ret_ptr])?;
            emit_stub_check_status(&mut fb, st);
        }
        MirIntrinsic::SharedDrop { inner_ty, drop_fn, .. } => {
            let sz = type_size_abi(mir_module, inner_ty)?;
            let s_ptr = fb.ins().load(ptr_ty, MemFlagsData::new(), args_ptr, 0);
            let h = fb.ins().load(types::I64, MemFlagsData::new(), s_ptr, 0);
            let p_slot = fb.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                sz.max(8),
                3,
            ));
            let l_slot = fb.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                4,
                2,
            ));
            let p_ptr = fb.ins().stack_addr(ptr_ty, p_slot, 0);
            let l_ptr = fb.ins().stack_addr(ptr_ty, l_slot, 0);
            let sz_v = fb.ins().iconst(types::I32, i64::from(sz));
            let st = call_helper(
                &mut fb,
                jit,
                Helper::SharedDropTake,
                &[ctx_ptr, h, p_ptr, sz_v, l_ptr],
            )?;
            emit_stub_check_status(&mut fb, st);
            if let Some(df) = *drop_fn {
                let is_last = fb.ins().load(types::I32, MemFlagsData::new(), l_ptr, 0);
                let run_b = fb.create_block();
                let done_b = fb.create_block();
                let cmp = fb.ins().icmp_imm_s(IntCC::NotEqual, is_last, 0);
                fb.ins().brif(cmp, run_b, &[], done_b, &[]);
                fb.switch_to_block(run_b);
                let ca_slot = fb.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    8,
                    3,
                ));
                let ca_ptr = fb.ins().stack_addr(ptr_ty, ca_slot, 0);
                let arg0 = if is_direct_arg_type(inner_ty) {
                    fb.ins().load(types::I64, MemFlagsData::new(), p_ptr, 0)
                } else {
                    p_ptr
                };
                fb.ins().store(MemFlagsData::new(), arg0, ca_ptr, 0);
                let dret_slot = fb.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    8,
                    3,
                ));
                let dret_ptr = fb.ins().stack_addr(ptr_ty, dret_slot, 0);
                let sig_ref = fb.import_signature(sig.clone());
                if verify_memory {
                    let al8 = fb.ins().iconst(types::I32, 8);
                    let m_init = fb.ins().iconst(types::I32, 1);
                    let m_uninit = fb.ins().iconst(types::I32, 0);
                    let c_sz = fb.ins().iconst(types::I32, 8);
                    let p_sz = fb.ins().iconst(types::I32, i64::from(sz.max(8)));
                    let _ = call_helper(&mut fb, jit, Helper::ShadowRegisterSlot, &[ctx_ptr, ca_ptr, c_sz, al8, m_init])?;
                    let _ = call_helper(&mut fb, jit, Helper::ShadowRegisterSlot, &[ctx_ptr, p_ptr, p_sz, al8, m_init])?;
                    let _ = call_helper(&mut fb, jit, Helper::ShadowRegisterSlot, &[ctx_ptr, dret_ptr, c_sz, al8, m_uninit])?;
                }
                let dst = emit_stub_dispatch_fid(&mut fb, ptr_ty, sig_ref, ctx_ptr, df, ca_ptr, dret_ptr);
                emit_stub_check_status(&mut fb, dst);
                fb.ins().jump(done_b, &[]);
                fb.seal_block(run_b);
                fb.switch_to_block(done_b);
                fb.seal_block(done_b);
            }
        }
        MirIntrinsic::FatPtrMake {
            vtable,
            data_ty,
            owned,
            ..
        } => {
            let data_word = if *owned {
                let sz = type_size_abi(mir_module, data_ty)?;
                let src_ptr = if is_direct_arg_type(data_ty) {
                    let ss = fb.create_sized_stack_slot(StackSlotData::new(
                        StackSlotKind::ExplicitSlot,
                        8,
                        3,
                    ));
                    let raw = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 0);
                    let sp = fb.ins().stack_addr(ptr_ty, ss, 0);
                    fb.ins().store(MemFlagsData::new(), raw, sp, 0);
                    sp
                } else {
                    fb.ins().load(ptr_ty, MemFlagsData::new(), args_ptr, 0)
                };
                let out_slot = fb.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    8,
                    3,
                ));
                let out_ptr = fb.ins().stack_addr(ptr_ty, out_slot, 0);
                let sz_v = fb.ins().iconst(types::I32, i64::from(sz));
                let vt_v = fb.ins().iconst(types::I32, i64::from(vtable.0));
                let st = call_helper(
                    &mut fb,
                    jit,
                    Helper::FatAlloc,
                    &[ctx_ptr, src_ptr, sz_v, vt_v, out_ptr],
                )?;
                emit_stub_check_status(&mut fb, st);
                fb.ins().load(types::I64, MemFlagsData::new(), out_ptr, 0)
            } else {
                fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 0)
            };
            let vt_word = fb.ins().iconst(types::I64, i64::from(vtable.0));
            fb.ins().store(MemFlagsData::new(), data_word, ret_ptr, 0);
            fb.ins().store(MemFlagsData::new(), vt_word, ret_ptr, 8);
        }
        MirIntrinsic::FatPtrCall {
            fat_struct,
            method_index,
            consumes,
        } => {
            let owned = mir_module
                .fat_ptr_structs
                .get(fat_struct)
                .is_some_and(|d| d.owned);
            let fat_ptr = fb.ins().load(ptr_ty, MemFlagsData::new(), args_ptr, 0);
            let data_id = fb.ins().load(types::I64, MemFlagsData::new(), fat_ptr, 0);
            let vt_id = fb.ins().load(types::I64, MemFlagsData::new(), fat_ptr, 8);
            let res_slot = fb.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                8,
                3,
            ));
            let res_ptr = fb.ins().stack_addr(ptr_ty, res_slot, 0);
            let owned_v = fb.ins().iconst(types::I32, i64::from(owned));
            let st = call_helper(
                &mut fb,
                jit,
                Helper::FatResolve,
                &[ctx_ptr, data_id, owned_v, res_ptr],
            )?;
            emit_stub_check_status(&mut fb, st);
            let data_ptr = fb.ins().load(ptr_ty, MemFlagsData::new(), res_ptr, 0);

            let n_params = mir_func.param_count.max(1);
            let ca_slot = fb.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                (n_params * 8) as u32,
                3,
            ));
            let ca_ptr = fb.ins().stack_addr(ptr_ty, ca_slot, 0);
            for k in 1..n_params {
                let off = (k as i32) * 8;
                let v = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, off);
                fb.ins().store(MemFlagsData::new(), v, ca_ptr, off);
            }
            let dret_slot = fb.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                8,
                3,
            ));
            let dret_ptr = fb.ins().stack_addr(ptr_ty, dret_slot, 0);
            let sig_ref = fb.import_signature(sig.clone());
            if verify_memory {
                let al8 = fb.ins().iconst(types::I32, 8);
                let m_init = fb.ins().iconst(types::I32, 1);
                let m_uninit = fb.ins().iconst(types::I32, 0);
                let c_sz = fb.ins().iconst(types::I32, (n_params * 8) as i64);
                let r_sz = fb.ins().iconst(types::I32, 8);
                let _ = call_helper(&mut fb, jit, Helper::ShadowRegisterSlot, &[ctx_ptr, ca_ptr, c_sz, al8, m_init])?;
                let _ = call_helper(&mut fb, jit, Helper::ShadowRegisterSlot, &[ctx_ptr, dret_ptr, r_sz, al8, m_uninit])?;
            }
            let done_b = fb.create_block();
            let trap_b = fb.create_block();
            for vt in &mir_module.vtables {
                let Some(&mf) = vt.methods.get(*method_index as usize) else {
                    continue;
                };
                let match_b = fb.create_block();
                let next_b = fb.create_block();
                let eq = fb.ins().icmp_imm_s(IntCC::Equal, vt_id, i64::from(vt.id.0));
                fb.ins().brif(eq, match_b, &[], next_b, &[]);
                fb.switch_to_block(match_b);
                let wants_ref = matches!(
                    mir_module.functions[mf.index()].locals.first().map(|l| &l.ty),
                    Some(Type::Ref { .. })
                );
                let recv = if wants_ref || !is_direct_arg_type(&vt.concrete_ty) {
                    data_ptr
                } else {
                    load_direct_word(&mut fb, data_ptr, &vt.concrete_ty)
                };
                fb.ins().store(MemFlagsData::new(), recv, ca_ptr, 0);
                let cst = emit_stub_dispatch_fid(&mut fb, ptr_ty, sig_ref, ctx_ptr, mf, ca_ptr, ret_ptr);
                emit_stub_check_status(&mut fb, cst);
                if *consumes && owned {
                    // Re-resolve `data_id` in case `mf` freed it re-entrantly.
                    let rst = call_helper(
                        &mut fb,
                        jit,
                        Helper::FatResolve,
                        &[ctx_ptr, data_id, owned_v, res_ptr],
                    )?;
                    emit_stub_check_status(&mut fb, rst);
                    let live_ptr = fb.ins().load(ptr_ty, MemFlagsData::new(), res_ptr, 0);
                    if let Some(df) = vt.drop_fn {
                        let df_ref = matches!(
                            mir_module.functions[df.index()].locals.first().map(|l| &l.ty),
                            Some(Type::Ref { .. })
                        );
                        let darg = if df_ref || !is_direct_arg_type(&vt.concrete_ty) {
                            live_ptr
                        } else {
                            load_direct_word(&mut fb, live_ptr, &vt.concrete_ty)
                        };
                        fb.ins().store(MemFlagsData::new(), darg, ca_ptr, 0);
                        let dst = emit_stub_dispatch_fid(&mut fb, ptr_ty, sig_ref, ctx_ptr, df, ca_ptr, dret_ptr);
                        emit_stub_check_status(&mut fb, dst);
                    }
                    let fst = call_helper(&mut fb, jit, Helper::FatFree, &[ctx_ptr, data_id, owned_v])?;
                    emit_stub_check_status(&mut fb, fst);
                }
                fb.ins().jump(done_b, &[]);
                fb.seal_block(match_b);
                fb.switch_to_block(next_b);
                fb.seal_block(next_b);
            }
            fb.ins().jump(trap_b, &[]);
            fb.switch_to_block(trap_b);
            let bad = fb.ins().iconst(types::I32, i64::from(TrapCode::InvalidEnumTag as u32));
            fb.ins().return_(&[bad]);
            fb.seal_block(trap_b);
            fb.switch_to_block(done_b);
            fb.seal_block(done_b);
        }
        MirIntrinsic::FatPtrDrop { fat_struct } => {
            let owned = mir_module
                .fat_ptr_structs
                .get(fat_struct)
                .is_some_and(|d| d.owned);
            if owned {
                let fat_ptr = fb.ins().load(ptr_ty, MemFlagsData::new(), args_ptr, 0);
                let data_id = fb.ins().load(types::I64, MemFlagsData::new(), fat_ptr, 0);
                let vt_id = fb.ins().load(types::I64, MemFlagsData::new(), fat_ptr, 8);
                let res_slot = fb.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    8,
                    3,
                ));
                let res_ptr = fb.ins().stack_addr(ptr_ty, res_slot, 0);
                let owned_v = fb.ins().iconst(types::I32, 1);
                let st = call_helper(
                    &mut fb,
                    jit,
                    Helper::FatResolve,
                    &[ctx_ptr, data_id, owned_v, res_ptr],
                )?;
                emit_stub_check_status(&mut fb, st);
                let data_ptr = fb.ins().load(ptr_ty, MemFlagsData::new(), res_ptr, 0);
                let ca_slot = fb.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    8,
                    3,
                ));
                let ca_ptr = fb.ins().stack_addr(ptr_ty, ca_slot, 0);
                let dret_slot = fb.create_sized_stack_slot(StackSlotData::new(
                    StackSlotKind::ExplicitSlot,
                    8,
                    3,
                ));
                let dret_ptr = fb.ins().stack_addr(ptr_ty, dret_slot, 0);
                let sig_ref = fb.import_signature(sig.clone());
                if verify_memory {
                    let al8 = fb.ins().iconst(types::I32, 8);
                    let m_init = fb.ins().iconst(types::I32, 1);
                    let m_uninit = fb.ins().iconst(types::I32, 0);
                    let c_sz = fb.ins().iconst(types::I32, 8);
                    let _ = call_helper(&mut fb, jit, Helper::ShadowRegisterSlot, &[ctx_ptr, ca_ptr, c_sz, al8, m_init])?;
                    let _ = call_helper(&mut fb, jit, Helper::ShadowRegisterSlot, &[ctx_ptr, dret_ptr, c_sz, al8, m_uninit])?;
                }
                let done_b = fb.create_block();
                for vt in &mir_module.vtables {
                    let Some(df) = vt.drop_fn else { continue };
                    let match_b = fb.create_block();
                    let next_b = fb.create_block();
                    let eq = fb.ins().icmp_imm_s(IntCC::Equal, vt_id, i64::from(vt.id.0));
                    fb.ins().brif(eq, match_b, &[], next_b, &[]);
                    fb.switch_to_block(match_b);
                    let df_ref = matches!(
                        mir_module.functions[df.index()].locals.first().map(|l| &l.ty),
                        Some(Type::Ref { .. })
                    );
                    let darg = if df_ref || !is_direct_arg_type(&vt.concrete_ty) {
                        data_ptr
                    } else {
                        load_direct_word(&mut fb, data_ptr, &vt.concrete_ty)
                    };
                    fb.ins().store(MemFlagsData::new(), darg, ca_ptr, 0);
                    let dst = emit_stub_dispatch_fid(&mut fb, ptr_ty, sig_ref, ctx_ptr, df, ca_ptr, dret_ptr);
                    emit_stub_check_status(&mut fb, dst);
                    fb.ins().jump(done_b, &[]);
                    fb.seal_block(match_b);
                    fb.switch_to_block(next_b);
                    fb.seal_block(next_b);
                }
                fb.ins().jump(done_b, &[]);
                fb.switch_to_block(done_b);
                fb.seal_block(done_b);
                let fst = call_helper(&mut fb, jit, Helper::FatFree, &[ctx_ptr, data_id, owned_v])?;
                emit_stub_check_status(&mut fb, fst);
            }
        }
        MirIntrinsic::AtomicU64New => {
            let init = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 0);
            let st = call_helper(&mut fb, jit, Helper::AtomicU64New, &[ctx_ptr, init, ret_ptr])?;
            emit_stub_check_status(&mut fb, st);
        }
        MirIntrinsic::AtomicU64Load => {
            let h = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 0);
            let st = call_helper(&mut fb, jit, Helper::AtomicU64Load, &[ctx_ptr, h, ret_ptr])?;
            emit_stub_check_status(&mut fb, st);
        }
        MirIntrinsic::AtomicU64Store => {
            let h = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 0);
            let v = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 8);
            let st = call_helper(&mut fb, jit, Helper::AtomicU64Store, &[ctx_ptr, h, v])?;
            emit_stub_check_status(&mut fb, st);
        }
        MirIntrinsic::AtomicU64FetchAdd => {
            let h = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 0);
            let d = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 8);
            let st = call_helper(&mut fb, jit, Helper::AtomicU64FetchAdd, &[ctx_ptr, h, d, ret_ptr])?;
            emit_stub_check_status(&mut fb, st);
        }
        MirIntrinsic::AtomicU64CompareExchange => {
            let h = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 0);
            let e = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 8);
            let nv = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 16);
            let st = call_helper(&mut fb, jit, Helper::AtomicU64Cas, &[ctx_ptr, h, e, nv, ret_ptr])?;
            emit_stub_check_status(&mut fb, st);
        }
        MirIntrinsic::AtomicU64Drop => {
            let h = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 0);
            let st = call_helper(&mut fb, jit, Helper::AtomicU64Drop, &[ctx_ptr, h])?;
            emit_stub_check_status(&mut fb, st);
        }
        MirIntrinsic::AtomicBoolNew => {
            let raw = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 0);
            let b = fb.ins().ireduce(types::I32, raw);
            let st = call_helper(&mut fb, jit, Helper::AtomicBoolNew, &[ctx_ptr, b, ret_ptr])?;
            emit_stub_check_status(&mut fb, st);
        }
        MirIntrinsic::AtomicBoolLoad => {
            let h = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 0);
            let st = call_helper(&mut fb, jit, Helper::AtomicBoolLoad, &[ctx_ptr, h, ret_ptr])?;
            emit_stub_check_status(&mut fb, st);
        }
        MirIntrinsic::AtomicBoolStore => {
            let h = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 0);
            let raw = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 8);
            let b = fb.ins().ireduce(types::I32, raw);
            let st = call_helper(&mut fb, jit, Helper::AtomicBoolStore, &[ctx_ptr, h, b])?;
            emit_stub_check_status(&mut fb, st);
        }
        MirIntrinsic::AtomicBoolSwap => {
            let h = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 0);
            let raw = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 8);
            let b = fb.ins().ireduce(types::I32, raw);
            let st = call_helper(&mut fb, jit, Helper::AtomicBoolSwap, &[ctx_ptr, h, b, ret_ptr])?;
            emit_stub_check_status(&mut fb, st);
        }
        MirIntrinsic::AtomicBoolDrop => {
            let h = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 0);
            let st = call_helper(&mut fb, jit, Helper::AtomicBoolDrop, &[ctx_ptr, h])?;
            emit_stub_check_status(&mut fb, st);
        }
        MirIntrinsic::ChanNew { .. } => {
            let cap = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 0);
            let st = call_helper(&mut fb, jit, Helper::ChanNew, &[ctx_ptr, cap, ret_ptr])?;
            emit_stub_check_status(&mut fb, st);
        }
        MirIntrinsic::ChanNewRendezvous { .. } => {
            let st = call_helper(&mut fb, jit, Helper::ChanNewRendezvous, &[ctx_ptr, ret_ptr])?;
            emit_stub_check_status(&mut fb, st);
        }
        MirIntrinsic::ChanSend { elem_ty } => {
            let sz = type_size_abi(mir_module, elem_ty)?;
            let h = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 0);
            let src_ptr = if is_direct_arg_type(elem_ty) {
                let ss = fb.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
                let raw = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 8);
                let sp = fb.ins().stack_addr(ptr_ty, ss, 0);
                fb.ins().store(MemFlagsData::new(), raw, sp, 0);
                sp
            } else {
                fb.ins().load(ptr_ty, MemFlagsData::new(), args_ptr, 8)
            };
            let sz_v = fb.ins().iconst(types::I32, i64::from(sz));
            let st = call_helper(&mut fb, jit, Helper::ChanSend, &[ctx_ptr, h, src_ptr, sz_v, ret_ptr])?;
            emit_stub_check_status(&mut fb, st);
        }
        MirIntrinsic::ChanTrySendOwned { elem_ty } => {
            let sz = type_size_abi(mir_module, elem_ty)?;
            let h = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 0);
            let src_ptr = if is_direct_arg_type(elem_ty) {
                let ss = fb.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
                let raw = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 8);
                let sp = fb.ins().stack_addr(ptr_ty, ss, 0);
                fb.ins().store(MemFlagsData::new(), raw, sp, 0);
                sp
            } else {
                fb.ins().load(ptr_ty, MemFlagsData::new(), args_ptr, 8)
            };
            let rej_ptr = fb.ins().load(ptr_ty, MemFlagsData::new(), args_ptr, 16);
            let sz_v = fb.ins().iconst(types::I32, i64::from(sz));
            let st = call_helper(&mut fb, jit, Helper::ChanTrySendOwned, &[ctx_ptr, h, src_ptr, sz_v, rej_ptr, ret_ptr])?;
            emit_stub_check_status(&mut fb, st);
        }
        MirIntrinsic::ChanRecv { elem_ty } => {
            let sz = type_size_abi(mir_module, elem_ty)?;
            let h = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 0);
            let dst_ptr = fb.ins().load(ptr_ty, MemFlagsData::new(), args_ptr, 8);
            let sz_v = fb.ins().iconst(types::I32, i64::from(sz));
            let st = call_helper(&mut fb, jit, Helper::ChanRecv, &[ctx_ptr, h, dst_ptr, sz_v, ret_ptr])?;
            emit_stub_check_status(&mut fb, st);
        }
        MirIntrinsic::ChanTryRecv { elem_ty } | MirIntrinsic::ChanRecvState { elem_ty } => {
            let helper = if matches!(intr, MirIntrinsic::ChanTryRecv { .. }) {
                Helper::ChanTryRecv
            } else {
                Helper::ChanRecvState
            };
            let sz = type_size_abi(mir_module, elem_ty)?;
            let h = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 0);
            let dst_ptr = fb.ins().load(ptr_ty, MemFlagsData::new(), args_ptr, 8);
            let sz_v = fb.ins().iconst(types::I32, i64::from(sz));
            let st = call_helper(&mut fb, jit, helper, &[ctx_ptr, h, dst_ptr, sz_v, ret_ptr])?;
            emit_stub_check_status(&mut fb, st);
        }
        MirIntrinsic::ChanRecvWait { elem_ty } => {
            let sz = type_size_abi(mir_module, elem_ty)?;
            let h = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 0);
            let dl = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 8);
            let dst_ptr = fb.ins().load(ptr_ty, MemFlagsData::new(), args_ptr, 16);
            let sz_v = fb.ins().iconst(types::I32, i64::from(sz));
            let st = call_helper(&mut fb, jit, Helper::ChanRecvWait, &[ctx_ptr, h, dl, dst_ptr, sz_v, ret_ptr])?;
            emit_stub_check_status(&mut fb, st);
        }
        MirIntrinsic::NetWait { elem_ty } => {
            let sz = type_size_abi(mir_module, elem_ty)?;
            let listener = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 0);
            let conns_ptr = fb.ins().load(ptr_ty, MemFlagsData::new(), args_ptr, 8);
            let chan = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 16);
            let dl = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 24);
            let out_stream = fb.ins().load(ptr_ty, MemFlagsData::new(), args_ptr, 32);
            let out_ready = fb.ins().load(ptr_ty, MemFlagsData::new(), args_ptr, 40);
            let out_msg = fb.ins().load(ptr_ty, MemFlagsData::new(), args_ptr, 48);
            let sz_v = fb.ins().iconst(types::I32, i64::from(sz));
            let st = call_helper(
                &mut fb,
                jit,
                Helper::NetWait,
                &[ctx_ptr, listener, conns_ptr, chan, dl, out_stream, out_ready, out_msg, sz_v, ret_ptr],
            )?;
            emit_stub_check_status(&mut fb, st);
        }
        MirIntrinsic::ChanSendWait { elem_ty } => {
            let sz = type_size_abi(mir_module, elem_ty)?;
            let h = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 0);
            let src_ptr = if is_direct_arg_type(elem_ty) {
                let ss = fb.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
                let raw = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 8);
                let sp = fb.ins().stack_addr(ptr_ty, ss, 0);
                fb.ins().store(MemFlagsData::new(), raw, sp, 0);
                sp
            } else {
                fb.ins().load(ptr_ty, MemFlagsData::new(), args_ptr, 8)
            };
            let dl = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 16);
            let rej_ptr = fb.ins().load(ptr_ty, MemFlagsData::new(), args_ptr, 24);
            let sz_v = fb.ins().iconst(types::I32, i64::from(sz));
            let st = call_helper(&mut fb, jit, Helper::ChanSendWait, &[ctx_ptr, h, src_ptr, sz_v, dl, rej_ptr, ret_ptr])?;
            emit_stub_check_status(&mut fb, st);
        }
        MirIntrinsic::ChanClose => {
            let h = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 0);
            let st = call_helper(&mut fb, jit, Helper::ChanClose, &[ctx_ptr, h])?;
            emit_stub_check_status(&mut fb, st);
        }
        MirIntrinsic::ChanDrop => {
            let h = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 0);
            let st = call_helper(&mut fb, jit, Helper::ChanDrop, &[ctx_ptr, h])?;
            emit_stub_check_status(&mut fb, st);
        }
        MirIntrinsic::LockNew { elem_ty } => {
            let sz = type_size_abi(mir_module, elem_ty)?;
            let src_ptr = if is_direct_arg_type(elem_ty) {
                let ss = fb.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
                let raw = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 0);
                let sp = fb.ins().stack_addr(ptr_ty, ss, 0);
                fb.ins().store(MemFlagsData::new(), raw, sp, 0);
                sp
            } else {
                fb.ins().load(ptr_ty, MemFlagsData::new(), args_ptr, 0)
            };
            let sz_v = fb.ins().iconst(types::I32, i64::from(sz));
            let st = call_helper(&mut fb, jit, Helper::LockNew, &[ctx_ptr, src_ptr, sz_v, ret_ptr])?;
            emit_stub_check_status(&mut fb, st);
        }
        MirIntrinsic::LockAcquire => {
            let h = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 0);
            let st = call_helper(&mut fb, jit, Helper::LockAcquire, &[ctx_ptr, h])?;
            emit_stub_check_status(&mut fb, st);
        }
        MirIntrinsic::LockRelease => {
            let h = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 0);
            let st = call_helper(&mut fb, jit, Helper::LockRelease, &[ctx_ptr, h])?;
            emit_stub_check_status(&mut fb, st);
        }
        MirIntrinsic::LockWith { callback, .. } => {
            let ret_sz = type_size_abi(mir_module, &mir_func.ret_ty)?;
            let h = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 0);
            let extra = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 8);
            let cb_v = fb.ins().iconst(types::I32, i64::from(callback.0));
            let rsz_v = fb.ins().iconst(types::I32, i64::from(ret_sz));
            let st = call_helper(&mut fb, jit, Helper::LockWith, &[ctx_ptr, h, cb_v, extra, rsz_v, ret_ptr])?;
            emit_stub_check_status(&mut fb, st);
        }
        MirIntrinsic::LockDrop => {
            let h = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 0);
            let st = call_helper(&mut fb, jit, Helper::LockDrop, &[ctx_ptr, h])?;
            emit_stub_check_status(&mut fb, st);
        }
        MirIntrinsic::TaskScopeNew => {
            let st = call_helper(&mut fb, jit, Helper::TaskScopeNew, &[ctx_ptr, ret_ptr])?;
            emit_stub_check_status(&mut fb, st);
        }
        MirIntrinsic::TaskScopeSetLimit => {
            let sid = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 0);
            let lim = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 8);
            let st = call_helper(&mut fb, jit, Helper::TaskScopeSetLimit, &[ctx_ptr, sid, lim])?;
            emit_stub_check_status(&mut fb, st);
        }
        MirIntrinsic::TaskSpawn { task_fn, on_cancel } => {
            let sid = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 0);
            let c_arg = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 8);
            let tf_v = fb.ins().iconst(types::I32, i64::from(task_fn.0));
            let cf_v = fb.ins().iconst(types::I32, on_cancel.map_or(-1, |c| i64::from(c.0)));
            let st = call_helper(&mut fb, jit, Helper::TaskSpawn, &[ctx_ptr, sid, tf_v, cf_v, c_arg, ret_ptr])?;
            emit_stub_check_status(&mut fb, st);
        }
        MirIntrinsic::TaskScopeJoin => {
            let sid = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 0);
            let st = call_helper(&mut fb, jit, Helper::TaskScopeJoin, &[ctx_ptr, sid, ret_ptr])?;
            emit_stub_check_status(&mut fb, st);
        }
        MirIntrinsic::TaskScopeRun { tasks, on_cancel } => {
            let c_arg = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 0);
            let sc_slot = fb.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
            let sc_ptr = fb.ins().stack_addr(ptr_ty, sc_slot, 0);
            let st = call_helper(&mut fb, jit, Helper::TaskScopeNew, &[ctx_ptr, sc_ptr])?;
            emit_stub_check_status(&mut fb, st);
            let sid = fb.ins().load(types::I64, MemFlagsData::new(), sc_ptr, 0);
            let tid_slot = fb.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
            let tid_ptr = fb.ins().stack_addr(ptr_ty, tid_slot, 0);
            for (i, &tf) in tasks.iter().enumerate() {
                let tf_v = fb.ins().iconst(types::I32, i64::from(tf.0));
                let cf_v = fb.ins().iconst(types::I32, on_cancel.get(i).map_or(-1, |c| i64::from(c.0)));
                let spst = call_helper(&mut fb, jit, Helper::TaskSpawn, &[ctx_ptr, sid, tf_v, cf_v, c_arg, tid_ptr])?;
                emit_stub_check_status(&mut fb, spst);
            }
            let jst = call_helper(&mut fb, jit, Helper::TaskScopeJoin, &[ctx_ptr, sid, ret_ptr])?;
            emit_stub_check_status(&mut fb, jst);
        }
        MirIntrinsic::ParForReduce { elem_ty, map_leaf, merge } => {
            let sz = type_size_abi(mir_module, elem_ty)?;
            let threads = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 0);
            let len = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 8);
            let leaf = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 16);
            let id_ptr = if is_direct_arg_type(elem_ty) {
                let ss = fb.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 8, 3));
                let raw = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 24);
                let sp = fb.ins().stack_addr(ptr_ty, ss, 0);
                fb.ins().store(MemFlagsData::new(), raw, sp, 0);
                sp
            } else {
                fb.ins().load(ptr_ty, MemFlagsData::new(), args_ptr, 24)
            };
            let user_ctx = fb.ins().load(types::I64, MemFlagsData::new(), args_ptr, 32);
            let sz_v = fb.ins().iconst(types::I32, i64::from(sz));
            let mf_v = fb.ins().iconst(types::I32, i64::from(map_leaf.0));
            let rg_v = fb.ins().iconst(types::I32, i64::from(merge.0));
            let st = call_helper(
                &mut fb,
                jit,
                Helper::ParForReduce,
                &[ctx_ptr, threads, len, leaf, id_ptr, sz_v, mf_v, rg_v, user_ctx, ret_ptr],
            )?;
            emit_stub_check_status(&mut fb, st);
        }
        MirIntrinsic::FAsinF32 | MirIntrinsic::FAcosF32 => {
            let helper = if matches!(intr, MirIntrinsic::FAsinF32) { Helper::F32Asin } else { Helper::F32Acos };
            let x = fb.ins().load(types::F32, MemFlagsData::new(), args_ptr, 0);
            let y = call_helper(&mut fb, jit, helper, &[x])?;
            fb.ins().store(MemFlagsData::new(), y, ret_ptr, 0);
        }
        MirIntrinsic::FAsinF64 | MirIntrinsic::FAcosF64 => {
            let helper = if matches!(intr, MirIntrinsic::FAsinF64) { Helper::F64Asin } else { Helper::F64Acos };
            let x = fb.ins().load(types::F64, MemFlagsData::new(), args_ptr, 0);
            let y = call_helper(&mut fb, jit, helper, &[x])?;
            fb.ins().store(MemFlagsData::new(), y, ret_ptr, 0);
        }
        MirIntrinsic::ExternCall { extern_id, args: ext_modes } => {
            let ext = mir_module
                .extern_fns
                .get(extern_id.index())
                .ok_or_else(|| format!("missing extern_fn {extern_id:?}"))?;
            let mut ext_sig = jit.make_signature();
            for p in &ext.params {
                if let Some(ct) = c_abi_cl_type(p, ptr_ty)? {
                    ext_sig.params.push(AbiParam::new(ct));
                }
            }
            let ret_cl = c_abi_cl_type(&ext.ret, ptr_ty)?;
            if let Some(rt) = ret_cl {
                ext_sig.returns.push(AbiParam::new(rt));
            }
            let ext_fid = jit
                .declare_function(&format!("__slime_ext_{}", ext.id.0), Linkage::Import, &ext_sig)
                .map_err(|e| format!("declare extern `{}` failed: {e}", ext.symbol))?;
            if ext.has_mut_ptr() || ext_modes.iter().any(slime_mir::ExternArgMode::is_mut) {
                let st = call_helper(&mut fb, jit, Helper::MarkTainted, &[ctx_ptr])?;
                emit_stub_check_status(&mut fb, st);
            }
            let mut call_args = Vec::with_capacity(ext.params.len());
            let mut slice_unpacks: Vec<(ClValue, ClValue, ClValue, ClValue, ClValue)> = Vec::new();
            let mut scalar_writebacks: Vec<(ClValue, ClValue, ClType, bool)> = Vec::new();
            for (i, (p, mode)) in ext.params.iter().zip(ext_modes.iter()).enumerate() {
                let raw = fb
                    .ins()
                    .load(types::I64, MemFlagsData::new(), args_ptr, (i as i32) * 8);
                match mode {
                    slime_mir::ExternArgMode::Direct => match p {
                        Type::Unit => {}
                        Type::Bool | Type::I32 | Type::U32 => {
                            call_args.push(fb.ins().ireduce(types::I32, raw));
                        }
                        Type::I64 | Type::U64 | Type::Ref { .. } => call_args.push(raw),
                        Type::F32 => {
                            let b = fb.ins().ireduce(types::I32, raw);
                            call_args.push(fb.ins().bitcast(types::F32, MemFlagsData::new(), b));
                        }
                        Type::F64 => {
                            call_args.push(fb.ins().bitcast(types::F64, MemFlagsData::new(), raw));
                        }
                        other => return Err(format!("unsupported extern arg {other:?}")),
                    },
                    slime_mir::ExternArgMode::ScalarRef { mutable, narrow_bits, signed, .. } => {
                        if let Some(bits) = narrow_bits {
                            let c_ty = match bits {
                                8 => types::I8,
                                16 => types::I16,
                                _ => return Err(format!("unsupported narrow scalar width {bits}")),
                            };
                            let slot = fb.create_sized_stack_slot(StackSlotData::new(
                                StackSlotKind::ExplicitSlot, 4, 2,
                            ));
                            let slot_ptr = fb.ins().stack_addr(ptr_ty, slot, 0);
                            let init_w = fb.ins().load(types::I32, MemFlagsData::new(), raw, 0);
                            let init_n = fb.ins().ireduce(c_ty, init_w);
                            fb.ins().store(MemFlagsData::new(), init_n, slot_ptr, 0);
                            call_args.push(slot_ptr);
                            if *mutable {
                                scalar_writebacks.push((raw, slot_ptr, c_ty, *signed));
                            }
                        } else {
                            call_args.push(raw);
                        }
                    }
                    slime_mir::ExternArgMode::Slice { mutable, narrow_bits, signed, .. } => {
                        if let Some(bits) = narrow_bits {
                            let id_slot = fb.create_sized_stack_slot(StackSlotData::new(
                                StackSlotKind::ExplicitSlot, 8, 3,
                            ));
                            let ptr_slot = fb.create_sized_stack_slot(StackSlotData::new(
                                StackSlotKind::ExplicitSlot, 8, 3,
                            ));
                            let id_out = fb.ins().stack_addr(ptr_ty, id_slot, 0);
                            let ptr_out = fb.ins().stack_addr(ptr_ty, ptr_slot, 0);
                            let bits_v = fb.ins().iconst(types::I32, i64::from(*bits));
                            let st = call_helper(
                                &mut fb,
                                jit,
                                Helper::ExternPackSlice,
                                &[ctx_ptr, raw, bits_v, id_out, ptr_out],
                            )?;
                            emit_stub_check_status(&mut fb, st);
                            let sid = fb.ins().load(types::I64, MemFlagsData::new(), id_out, 0);
                            let buf_ptr = fb.ins().load(ptr_ty, MemFlagsData::new(), ptr_out, 0);
                            let wb = fb.ins().iconst(types::I32, i64::from(*mutable));
                            let sg = fb.ins().iconst(types::I32, i64::from(*signed));
                            call_args.push(buf_ptr);
                            slice_unpacks.push((sid, raw, bits_v, wb, sg));
                        } else {
                            let data_ptr = fb.ins().load(
                                ptr_ty, MemFlagsData::new(), raw, NATIVE_SLICE_PTR_OFF as i32,
                            );
                            call_args.push(data_ptr);
                        }
                    }
                }
            }
            let ext_ref = jit.declare_func_in_func(ext_fid, fb.func);
            let call = fb.ins().call(ext_ref, &call_args);
            let ret_val = ret_cl.map(|_| fb.inst_results(call)[0]);
            for (sid, slice_hdr, bits_v, wb, sg) in slice_unpacks {
                let st = call_helper(
                    &mut fb,
                    jit,
                    Helper::ExternUnpackSlice,
                    &[ctx_ptr, sid, slice_hdr, bits_v, wb, sg],
                )?;
                emit_stub_check_status(&mut fb, st);
            }
            for (dst_ptr, slot_ptr, c_ty, is_signed) in scalar_writebacks {
                let narrowed = fb.ins().load(c_ty, MemFlagsData::new(), slot_ptr, 0);
                let widened = if is_signed {
                    fb.ins().sextend(types::I32, narrowed)
                } else {
                    fb.ins().uextend(types::I32, narrowed)
                };
                fb.ins().store(MemFlagsData::new(), widened, dst_ptr, 0);
            }
            if let (Some(rt), Some(rv)) = (ret_cl, ret_val) {
                let store_val = if rt == types::F32 {
                    fb.ins().bitcast(types::I32, MemFlagsData::new(), rv)
                } else if rt == types::F64 {
                    fb.ins().bitcast(types::I64, MemFlagsData::new(), rv)
                } else {
                    rv
                };
                fb.ins().store(MemFlagsData::new(), store_val, ret_ptr, 0);
            }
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
