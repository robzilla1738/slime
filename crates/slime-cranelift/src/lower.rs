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
    align_up, compute_struct_layout, AggregateKind, BinOp, CastKind, ConstValue, Function,
    LayoutRule, LocalId, Module, Operand, Place, Projection, Rvalue, Span, Statement, Terminator,
    TrapCode, Type, UnOp,
};

use crate::layout::{
    array_elem_stride, compute_enum_layout, is_direct_arg_type, stack_slot_size,
    struct_field_offset, tuple_field_offset, type_contains_table, type_size_abi,
    type_size_align_abi, NATIVE_SLICE_LEN_OFF, NATIVE_SLICE_PTR_OFF, NATIVE_SLICE_SIZE,
};
use crate::trampoline::{
    CTX_CALL_DEPTH_OFF, CTX_DISPATCH_LEN_OFF, CTX_DISPATCH_TABLE_OFF, CTX_MAX_CALL_DEPTH_OFF,
    CTX_TRAP_CODE_OFF, CTX_TRAP_SPAN_END_OFF, CTX_TRAP_SPAN_FILE_OFF, CTX_TRAP_SPAN_START_OFF,
};

/// Imported runtime helper function IDs declared inside a `JITModule`.
pub struct RuntimeImports {
    read_global: ClFuncId,
    write_global: ClFuncId,
    f32_min: ClFuncId,
    f32_max: ClFuncId,
    f32_pow: ClFuncId,
    f32_round: ClFuncId,
    f32_sin: ClFuncId,
    f32_cos: ClFuncId,
    f32_exp: ClFuncId,
    f32_log: ClFuncId,
    f32_tan: ClFuncId,
    f32_atan2: ClFuncId,
    f64_min: ClFuncId,
    f64_max: ClFuncId,
    f64_pow: ClFuncId,
    f64_round: ClFuncId,
    f64_sin: ClFuncId,
    f64_cos: ClFuncId,
    f64_exp: ClFuncId,
    f64_log: ClFuncId,
    f64_tan: ClFuncId,
    f64_atan2: ClFuncId,
    alloc: ClFuncId,
    drop_table: ClFuncId,
    drop_heap_ptr: ClFuncId,
    table_new: ClFuncId,
    table_len: ClFuncId,
    buffer_view: ClFuncId,
    table_reserve: ClFuncId,
    table_contains: ClFuncId,
    table_insert: ClFuncId,
    table_try_insert: ClFuncId,
    table_get: ClFuncId,
    table_get_mut: ClFuncId,
    table_get_at: ClFuncId,
    table_handle_at: ClFuncId,
    table_set: ClFuncId,
    table_set_at: ClFuncId,
    table_remove: ClFuncId,
    table_swap_remove: ClFuncId,
    table_retain_mut: ClFuncId,
    table_pair_mut: ClFuncId,
    table_for_each_pair_mut: ClFuncId,
    capability_call: ClFuncId,
}

impl RuntimeImports {
    /// Declares all `slime_rt_*` runtime symbols in `jit`.
    pub fn declare(jit: &mut JITModule) -> Result<Self, String> {
        let ptr_ty = jit.target_config().pointer_type();
        let make_sig = |jit: &JITModule, params: &[ClType], ret: Option<ClType>| {
            let mut sig = jit.make_signature();
            for &p in params {
                sig.params.push(AbiParam::new(p));
            }
            if let Some(r) = ret {
                sig.returns.push(AbiParam::new(r));
            }
            sig
        };
        let decl = |jit: &mut JITModule, name: &str, params: &[ClType], ret: Option<ClType>| {
            let sig = make_sig(jit, params, ret);
            jit.declare_function(name, Linkage::Import, &sig)
                .map_err(|e| format!("failed to declare `{}`: {}", name, e))
        };

        let i32_t = types::I32;
        let i64_t = types::I64;
        let f32_t = types::F32;
        let f64_t = types::F64;

        Ok(Self {
            read_global: decl(jit, "slime_rt_read_global", &[ptr_ty, i32_t, ptr_ty, i32_t], Some(i32_t))?,
            write_global: decl(jit, "slime_rt_write_global", &[ptr_ty, i32_t, ptr_ty, i32_t], Some(i32_t))?,
            f32_min: decl(jit, "slime_rt_f32_min", &[f32_t, f32_t], Some(f32_t))?,
            f32_max: decl(jit, "slime_rt_f32_max", &[f32_t, f32_t], Some(f32_t))?,
            f32_pow: decl(jit, "slime_rt_f32_pow", &[f32_t, f32_t], Some(f32_t))?,
            f32_round: decl(jit, "slime_rt_f32_round", &[f32_t], Some(f32_t))?,
            f32_sin: decl(jit, "slime_rt_f32_sin", &[f32_t], Some(f32_t))?,
            f32_cos: decl(jit, "slime_rt_f32_cos", &[f32_t], Some(f32_t))?,
            f32_exp: decl(jit, "slime_rt_f32_exp", &[f32_t], Some(f32_t))?,
            f32_log: decl(jit, "slime_rt_f32_log", &[f32_t], Some(f32_t))?,
            f32_tan: decl(jit, "slime_rt_f32_tan", &[f32_t], Some(f32_t))?,
            f32_atan2: decl(jit, "slime_rt_f32_atan2", &[f32_t, f32_t], Some(f32_t))?,
            f64_min: decl(jit, "slime_rt_f64_min", &[f64_t, f64_t], Some(f64_t))?,
            f64_max: decl(jit, "slime_rt_f64_max", &[f64_t, f64_t], Some(f64_t))?,
            f64_pow: decl(jit, "slime_rt_f64_pow", &[f64_t, f64_t], Some(f64_t))?,
            f64_round: decl(jit, "slime_rt_f64_round", &[f64_t], Some(f64_t))?,
            f64_sin: decl(jit, "slime_rt_f64_sin", &[f64_t], Some(f64_t))?,
            f64_cos: decl(jit, "slime_rt_f64_cos", &[f64_t], Some(f64_t))?,
            f64_exp: decl(jit, "slime_rt_f64_exp", &[f64_t], Some(f64_t))?,
            f64_log: decl(jit, "slime_rt_f64_log", &[f64_t], Some(f64_t))?,
            f64_tan: decl(jit, "slime_rt_f64_tan", &[f64_t], Some(f64_t))?,
            f64_atan2: decl(jit, "slime_rt_f64_atan2", &[f64_t, f64_t], Some(f64_t))?,
            alloc: decl(jit, "slime_rt_alloc", &[ptr_ty, i32_t, i32_t, ptr_ty], Some(i32_t))?,
            drop_table: decl(jit, "slime_rt_drop_table", &[ptr_ty, i64_t], Some(i32_t))?,
            drop_heap_ptr: decl(jit, "slime_rt_drop_heap_ptr", &[ptr_ty, i64_t], Some(i32_t))?,
            table_new: decl(jit, "slime_rt_table_new", &[ptr_ty, i32_t, i32_t, ptr_ty], Some(i32_t))?,
            table_len: decl(jit, "slime_rt_table_len", &[ptr_ty, i64_t, ptr_ty], Some(i32_t))?,
            buffer_view: decl(jit, "slime_rt_buffer_view", &[ptr_ty, i64_t, ptr_ty], Some(i32_t))?,
            table_reserve: decl(jit, "slime_rt_table_reserve", &[ptr_ty, i64_t, i32_t], Some(i32_t))?,
            table_contains: decl(jit, "slime_rt_table_contains", &[ptr_ty, i64_t, ptr_ty, ptr_ty], Some(i32_t))?,
            table_insert: decl(jit, "slime_rt_table_insert", &[ptr_ty, i64_t, ptr_ty, i32_t, ptr_ty], Some(i32_t))?,
            table_try_insert: decl(
                jit,
                "slime_rt_table_try_insert",
                &[ptr_ty, i64_t, ptr_ty, i32_t, i32_t, ptr_ty, i32_t],
                Some(i32_t),
            )?,
            table_get: decl(jit, "slime_rt_table_get", &[ptr_ty, i64_t, ptr_ty, ptr_ty, i32_t], Some(i32_t))?,
            table_get_mut: decl(jit, "slime_rt_table_get_mut", &[ptr_ty, i64_t, ptr_ty, ptr_ty], Some(i32_t))?,
            table_get_at: decl(jit, "slime_rt_table_get_at", &[ptr_ty, i64_t, i32_t, ptr_ty, i32_t], Some(i32_t))?,
            table_handle_at: decl(jit, "slime_rt_table_handle_at", &[ptr_ty, i64_t, i32_t, ptr_ty], Some(i32_t))?,
            table_set: decl(jit, "slime_rt_table_set", &[ptr_ty, i64_t, ptr_ty, ptr_ty, i32_t], Some(i32_t))?,
            table_set_at: decl(jit, "slime_rt_table_set_at", &[ptr_ty, i64_t, i32_t, ptr_ty, i32_t], Some(i32_t))?,
            table_remove: decl(jit, "slime_rt_table_remove", &[ptr_ty, i64_t, ptr_ty, ptr_ty], Some(i32_t))?,
            table_swap_remove: decl(jit, "slime_rt_table_swap_remove", &[ptr_ty, i64_t, ptr_ty, ptr_ty], Some(i32_t))?,
            table_retain_mut: decl(jit, "slime_rt_table_retain_mut", &[ptr_ty, i64_t, i32_t, ptr_ty, i32_t], Some(i32_t))?,
            table_pair_mut: decl(jit, "slime_rt_table_pair_mut", &[ptr_ty, i64_t, ptr_ty, ptr_ty, i32_t, ptr_ty, i32_t], Some(i32_t))?,
            table_for_each_pair_mut: decl(jit, "slime_rt_table_for_each_pair_mut", &[ptr_ty, i64_t, i32_t, ptr_ty, i32_t], Some(i32_t))?,
            capability_call: decl(
                jit,
                "slime_rt_capability_call",
                &[ptr_ty, ptr_ty, i32_t, ptr_ty, i32_t, ptr_ty, ptr_ty, i32_t, i32_t, ptr_ty, i32_t],
                Some(i32_t),
            )?,
        })
    }
}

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
    let sig = unified_signature(jit);
    let sym_name = format!("__slime_fn_{}_{}", mir_func.id.0, sanitize_name(&mir_func.name));
    let cl_fid = jit
        .declare_function(&sym_name, Linkage::Export, &sig)
        .map_err(|e| format!("declare `{}` failed: {}", mir_func.name, e))?;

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
    let import_refs = FnRuntimeRefs {
        read_global: jit.declare_func_in_func(imports.read_global, builder.func),
        write_global: jit.declare_func_in_func(imports.write_global, builder.func),
        f32_min: jit.declare_func_in_func(imports.f32_min, builder.func),
        f32_max: jit.declare_func_in_func(imports.f32_max, builder.func),
        f32_pow: jit.declare_func_in_func(imports.f32_pow, builder.func),
        f32_round: jit.declare_func_in_func(imports.f32_round, builder.func),
        f32_sin: jit.declare_func_in_func(imports.f32_sin, builder.func),
        f32_cos: jit.declare_func_in_func(imports.f32_cos, builder.func),
        f32_exp: jit.declare_func_in_func(imports.f32_exp, builder.func),
        f32_log: jit.declare_func_in_func(imports.f32_log, builder.func),
        f32_tan: jit.declare_func_in_func(imports.f32_tan, builder.func),
        f32_atan2: jit.declare_func_in_func(imports.f32_atan2, builder.func),
        f64_min: jit.declare_func_in_func(imports.f64_min, builder.func),
        f64_max: jit.declare_func_in_func(imports.f64_max, builder.func),
        f64_pow: jit.declare_func_in_func(imports.f64_pow, builder.func),
        f64_round: jit.declare_func_in_func(imports.f64_round, builder.func),
        f64_sin: jit.declare_func_in_func(imports.f64_sin, builder.func),
        f64_cos: jit.declare_func_in_func(imports.f64_cos, builder.func),
        f64_exp: jit.declare_func_in_func(imports.f64_exp, builder.func),
        f64_log: jit.declare_func_in_func(imports.f64_log, builder.func),
        f64_tan: jit.declare_func_in_func(imports.f64_tan, builder.func),
        f64_atan2: jit.declare_func_in_func(imports.f64_atan2, builder.func),
        alloc: jit.declare_func_in_func(imports.alloc, builder.func),
        drop_table: jit.declare_func_in_func(imports.drop_table, builder.func),
        drop_heap_ptr: jit.declare_func_in_func(imports.drop_heap_ptr, builder.func),
        table_new: jit.declare_func_in_func(imports.table_new, builder.func),
        table_len: jit.declare_func_in_func(imports.table_len, builder.func),
        buffer_view: jit.declare_func_in_func(imports.buffer_view, builder.func),
        table_reserve: jit.declare_func_in_func(imports.table_reserve, builder.func),
        table_contains: jit.declare_func_in_func(imports.table_contains, builder.func),
        table_insert: jit.declare_func_in_func(imports.table_insert, builder.func),
        table_try_insert: jit.declare_func_in_func(imports.table_try_insert, builder.func),
        table_get: jit.declare_func_in_func(imports.table_get, builder.func),
        table_get_mut: jit.declare_func_in_func(imports.table_get_mut, builder.func),
        table_get_at: jit.declare_func_in_func(imports.table_get_at, builder.func),
        table_handle_at: jit.declare_func_in_func(imports.table_handle_at, builder.func),
        table_set: jit.declare_func_in_func(imports.table_set, builder.func),
        table_set_at: jit.declare_func_in_func(imports.table_set_at, builder.func),
        table_remove: jit.declare_func_in_func(imports.table_remove, builder.func),
        table_swap_remove: jit.declare_func_in_func(imports.table_swap_remove, builder.func),
        table_retain_mut: jit.declare_func_in_func(imports.table_retain_mut, builder.func),
        table_pair_mut: jit.declare_func_in_func(imports.table_pair_mut, builder.func),
        table_for_each_pair_mut: jit.declare_func_in_func(imports.table_for_each_pair_mut, builder.func),
        capability_call: jit.declare_func_in_func(imports.capability_call, builder.func),
    };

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
    builder.ins().store(MemFlagsData::new(), f, ctx_ptr, CTX_TRAP_SPAN_FILE_OFF);
    builder.ins().store(MemFlagsData::new(), s, ctx_ptr, CTX_TRAP_SPAN_START_OFF);
    builder.ins().store(MemFlagsData::new(), e, ctx_ptr, CTX_TRAP_SPAN_END_OFF);
    builder.ins().store(MemFlagsData::new(), oom_code, ctx_ptr, CTX_TRAP_CODE_OFF);
    builder.ins().return_(&[oom_code]);

    builder.switch_to_block(prologue_blk);
    let next_depth = builder.ins().iadd_imm_s(saved_depth, 1);
    builder.ins().store(MemFlagsData::new(), next_depth, ctx_ptr, CTX_CALL_DEPTH_OFF);

    // Allocate stack slots for every MIR local.
    let mut local_slots: Vec<StackSlot> = Vec::with_capacity(mir_func.locals.len());
    let mut local_sizes: Vec<u32> = Vec::with_capacity(mir_func.locals.len());
    for local in &mir_func.locals {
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

    // Copy incoming arguments from `args_ptr` into local parameter stack slots.
    for i in 0..mir_func.param_count {
        let ty = &mir_func.locals[i].ty;
        let sz = local_sizes[i];
        let slot_addr = builder.ins().stack_addr(ptr_ty, local_slots[i], 0);
        let raw = builder.ins().load(types::I64, MemFlagsData::new(), args_ptr, (i as i32) * 8);
        if is_direct_arg_type(ty) {
            store_direct_value(&mut builder, ty, raw, slot_addr);
        } else if sz > 0 {
            emit_memcpy(&mut builder, slot_addr, raw, sz);
        }
    }
    // Zero-initialize non-parameter locals so drops on uninitialized/moved slots are safe.
    for i in mir_func.param_count..mir_func.locals.len() {
        let sz = local_sizes[i];
        if sz > 0 {
            let slot_addr = builder.ins().stack_addr(ptr_ty, local_slots[i], 0);
            emit_memzero(&mut builder, slot_addr, sz);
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
    builder.ins().jump(entry_target, &[]);

    let mut lowerer = FnLowerer {
        builder,
        module: mir_module,
        func: mir_func,
        ptr_ty,
        ctx_ptr,
        ret_ptr,
        saved_depth,
        local_slots,
        local_sizes,
        mir_blocks,
        imports: import_refs,
        indirect_sig_ref,
        ro_globals,
        literal_globals,
        cap_type_globals,
        cap_call_idx: 0,
        alloc_type_ids,
    };

    for (bi, bb) in mir_func.blocks.iter().enumerate() {
        let cl_bb = lowerer.mir_blocks[bi];
        lowerer.builder.switch_to_block(cl_bb);
        let mut terminated = false;
        for stmt in &bb.stmts {
            if lowerer.lower_stmt(stmt)? {
                terminated = true;
                break;
            }
        }
        if !terminated {
            lowerer.lower_terminator(&bb.terminator)?;
        }
    }

    lowerer.builder.seal_all_blocks();
    lowerer.builder.finalize(jit.target_config());

    jit.define_function(cl_fid, &mut ctx)
        .map_err(|e| format!("Cranelift compile failed for `{}`: {:?}", mir_func.name, e))?;
    jit.clear_context(&mut ctx);

    Ok(cl_fid)
}

struct FnRuntimeRefs {
    read_global: cranelift_codegen::ir::FuncRef,
    write_global: cranelift_codegen::ir::FuncRef,
    f32_min: cranelift_codegen::ir::FuncRef,
    f32_max: cranelift_codegen::ir::FuncRef,
    f32_pow: cranelift_codegen::ir::FuncRef,
    f32_round: cranelift_codegen::ir::FuncRef,
    f32_sin: cranelift_codegen::ir::FuncRef,
    f32_cos: cranelift_codegen::ir::FuncRef,
    f32_exp: cranelift_codegen::ir::FuncRef,
    f32_log: cranelift_codegen::ir::FuncRef,
    f32_tan: cranelift_codegen::ir::FuncRef,
    f32_atan2: cranelift_codegen::ir::FuncRef,
    f64_min: cranelift_codegen::ir::FuncRef,
    f64_max: cranelift_codegen::ir::FuncRef,
    f64_pow: cranelift_codegen::ir::FuncRef,
    f64_round: cranelift_codegen::ir::FuncRef,
    f64_sin: cranelift_codegen::ir::FuncRef,
    f64_cos: cranelift_codegen::ir::FuncRef,
    f64_exp: cranelift_codegen::ir::FuncRef,
    f64_log: cranelift_codegen::ir::FuncRef,
    f64_tan: cranelift_codegen::ir::FuncRef,
    f64_atan2: cranelift_codegen::ir::FuncRef,
    alloc: cranelift_codegen::ir::FuncRef,
    drop_table: cranelift_codegen::ir::FuncRef,
    drop_heap_ptr: cranelift_codegen::ir::FuncRef,
    table_new: cranelift_codegen::ir::FuncRef,
    table_len: cranelift_codegen::ir::FuncRef,
    buffer_view: cranelift_codegen::ir::FuncRef,
    table_reserve: cranelift_codegen::ir::FuncRef,
    table_contains: cranelift_codegen::ir::FuncRef,
    table_insert: cranelift_codegen::ir::FuncRef,
    table_try_insert: cranelift_codegen::ir::FuncRef,
    table_get: cranelift_codegen::ir::FuncRef,
    table_get_mut: cranelift_codegen::ir::FuncRef,
    table_get_at: cranelift_codegen::ir::FuncRef,
    table_handle_at: cranelift_codegen::ir::FuncRef,
    table_set: cranelift_codegen::ir::FuncRef,
    table_set_at: cranelift_codegen::ir::FuncRef,
    table_remove: cranelift_codegen::ir::FuncRef,
    table_swap_remove: cranelift_codegen::ir::FuncRef,
    table_retain_mut: cranelift_codegen::ir::FuncRef,
    table_pair_mut: cranelift_codegen::ir::FuncRef,
    table_for_each_pair_mut: cranelift_codegen::ir::FuncRef,
    capability_call: cranelift_codegen::ir::FuncRef,
}

struct FnLowerer<'a, 'f> {
    builder: FunctionBuilder<'f>,
    module: &'a Module,
    func: &'a Function,
    ptr_ty: ClType,
    ctx_ptr: ClValue,
    ret_ptr: ClValue,
    saved_depth: ClValue,
    local_slots: Vec<StackSlot>,
    local_sizes: Vec<u32>,
    mir_blocks: Vec<Block>,
    imports: FnRuntimeRefs,
    indirect_sig_ref: SigRef,
    literal_globals: HashMap<Vec<u8>, cranelift_codegen::ir::GlobalValue>,
    ro_globals: HashMap<String, cranelift_codegen::ir::GlobalValue>,
    cap_type_globals: Vec<cranelift_codegen::ir::GlobalValue>,
    cap_call_idx: usize,
    alloc_type_ids: HashMap<Type, u32>,
}

impl<'a, 'f> FnLowerer<'a, 'f> {
    fn temp_slot(&mut self, bytes: u32) -> (StackSlot, ClValue) {
        let ss = self.builder.create_sized_stack_slot(StackSlotData::new(
            StackSlotKind::ExplicitSlot,
            bytes.max(1),
            4,
        ));
        let addr = self.builder.ins().stack_addr(self.ptr_ty, ss, 0);
        (ss, addr)
    }

    fn emit_return_code(&mut self, code: ClValue) {
        self.builder
            .ins()
            .store(MemFlagsData::new(), self.saved_depth, self.ctx_ptr, CTX_CALL_DEPTH_OFF);
        self.builder.ins().return_(&[code]);
    }

    fn emit_trap_now(&mut self, code: TrapCode, span: Span) {
        let c = self.builder.ins().iconst(types::I32, code as i64);
        let f = self.builder.ins().iconst(types::I32, span.file as i64);
        let s = self.builder.ins().iconst(types::I32, span.start as i64);
        let e = self.builder.ins().iconst(types::I32, span.end as i64);
        self.builder.ins().store(MemFlagsData::new(), f, self.ctx_ptr, CTX_TRAP_SPAN_FILE_OFF);
        self.builder.ins().store(MemFlagsData::new(), s, self.ctx_ptr, CTX_TRAP_SPAN_START_OFF);
        self.builder.ins().store(MemFlagsData::new(), e, self.ctx_ptr, CTX_TRAP_SPAN_END_OFF);
        self.builder.ins().store(MemFlagsData::new(), c, self.ctx_ptr, CTX_TRAP_CODE_OFF);
        self.emit_return_code(c);
    }

    fn emit_trap_if(&mut self, cond: ClValue, code: TrapCode, span: Span) {
        let trap_blk = self.builder.create_block();
        let ok_blk = self.builder.create_block();
        self.builder.ins().brif(cond, trap_blk, &[], ok_blk, &[]);
        self.builder.switch_to_block(trap_blk);
        self.emit_trap_now(code, span);
        self.builder.switch_to_block(ok_blk);
    }

    fn emit_check_status(&mut self, status: ClValue, span: Span) {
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
        self.emit_return_code(status);
        self.builder.switch_to_block(ok_blk);
    }

    fn emit_check_callee_status(&mut self, status: ClValue) {
        let is_err = self.builder.ins().icmp_imm_s(IntCC::NotEqual, status, 0);
        let trap_blk = self.builder.create_block();
        let ok_blk = self.builder.create_block();
        self.builder.ins().brif(is_err, trap_blk, &[], ok_blk, &[]);
        self.builder.switch_to_block(trap_blk);
        self.emit_return_code(status);
        self.builder.switch_to_block(ok_blk);
    }

    /// Computes address and MIR type of `place`, emitting bounds/tag/null-deref checks.
    fn compute_place_addr(&mut self, place: &Place, span: Span) -> Result<(ClValue, Type), String> {
        let local_decl = self
            .func
            .locals
            .get(place.local.index())
            .ok_or_else(|| format!("invalid local {:?}", place.local))?;
        let mut cur_ty = local_decl.ty.clone();
        let mut addr = self.builder.ins().stack_addr(self.ptr_ty, self.local_slots[place.local.index()], 0);
        let mut active_variant: Option<u32> = None;

        for proj in &place.projections {
            match proj {
                Projection::Deref => {
                    let inner = match cur_ty {
                        Type::Ref { inner, .. } => *inner,
                        _ => return Err(format!("Deref on non-ref type {:?}", cur_ty)),
                    };
                    let loaded = self.builder.ins().load(self.ptr_ty, MemFlagsData::new(), addr, 0);
                    let is_null = self.builder.ins().icmp_imm_s(IntCC::Equal, loaded, 0);
                    self.emit_trap_if(is_null, TrapCode::StaleHandle, span);
                    addr = loaded;
                    cur_ty = inner;
                    active_variant = None;
                }
                Projection::Downcast(v) => {
                    let eid = match cur_ty {
                        Type::Enum(eid) => eid,
                        _ => return Err(format!("Downcast on non-enum {:?}", cur_ty)),
                    };
                    let tag = self.builder.ins().load(types::I32, MemFlagsData::new(), addr, 0);
                    let bad = self.builder.ins().icmp_imm_s(IntCC::NotEqual, tag, *v as i64);
                    self.emit_trap_if(bad, TrapCode::InvalidEnumTag, span);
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
                            self.emit_trap_now(TrapCode::OutOfBounds, span);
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
                            self.emit_trap_if(oob, TrapCode::OutOfBounds, span);
                            let stride = array_elem_stride(self.module, &elem).ok_or("array stride")?;
                            let byte_off = self.builder.ins().imul_imm_s(idx_val, stride as i64);
                            addr = self.builder.ins().iadd(addr, byte_off);
                            cur_ty = *elem;
                        }
                        Type::Slice { elem, .. } => {
                            let (base, len, stride) = self.validate_slice(addr, &elem, span)?;
                            let oob = self.builder.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, idx_val, len);
                            self.emit_trap_if(oob, TrapCode::OutOfBounds, span);
                            // The complete byte range was checked before computing the offset.
                            let byte_off = self.builder.ins().imul_imm_s(idx_val, stride as i64);
                            addr = self.builder.ins().iadd(base, byte_off);
                            cur_ty = *elem;
                        }
                        Type::Vec2 | Type::Vec3 | Type::Vec4 | Type::Mat4 => {
                            let len = vec_or_mat_len(&cur_ty);
                            let oob = self.builder.ins().icmp_imm_s(IntCC::UnsignedGreaterThanOrEqual, idx_val, len as i64);
                            self.emit_trap_if(oob, TrapCode::OutOfBounds, span);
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

    // HostArg owns the backing storage. These ABI checks establish bounds and
    // alignment, but cannot establish provenance for an arbitrary raw pointer.
    fn validate_slice(
        &mut self,
        addr: ClValue,
        elem: &Type,
        span: Span,
    ) -> Result<(ClValue, ClValue, u32), String> {
        let len = self.builder.ins().load(
            types::I64, MemFlagsData::new(), addr, NATIVE_SLICE_LEN_OFF as i32,
        );
        let oversized = self.builder.ins().icmp_imm_s(IntCC::UnsignedGreaterThan, len, u32::MAX as i64);
        self.emit_trap_if(oversized, TrapCode::IntegerOverflow, span);
        let base = self.builder.ins().load(
            self.ptr_ty, MemFlagsData::new(), addr, NATIVE_SLICE_PTR_OFF as i32,
        );
        let stride = array_elem_stride(self.module, elem).ok_or("slice stride")?;
        if stride != 0 {
            let limit = i64::MAX / i64::from(stride);
            if limit < i64::from(u32::MAX) {
                let too_big = self.builder.ins().icmp_imm_s(IntCC::UnsignedGreaterThan, len, limit);
                self.emit_trap_if(too_big, TrapCode::OutOfBounds, span);
            }
            let bytes = self.builder.ins().imul_imm_s(len, i64::from(stride));
            let (_, wraps) = self.builder.ins().uadd_overflow(base, bytes);
            self.emit_trap_if(wraps, TrapCode::OutOfBounds, span);
            let nonempty = self.builder.ins().icmp_imm_s(IntCC::NotEqual, len, 0);
            let null = self.builder.ins().icmp_imm_s(IntCC::Equal, base, 0);
            let invalid = self.builder.ins().band(nonempty, null);
            self.emit_trap_if(invalid, TrapCode::OutOfBounds, span);
            let (_, align) = type_size_align_abi(self.module, elem).ok_or("slice alignment")?;
            if align > 1 {
                let mask = self.builder.ins().iconst(self.ptr_ty, i64::from(align - 1));
                let bits = self.builder.ins().band(base, mask);
                let misaligned = self.builder.ins().icmp_imm_s(IntCC::NotEqual, bits, 0);
                let invalid = self.builder.ins().band(nonempty, misaligned);
                self.emit_trap_if(invalid, TrapCode::Alignment, span);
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
                let v = self.builder.ins().load(types::I32, MemFlagsData::new(), addr, 0);
                Ok(self.builder.ins().uextend(types::I64, v))
            }
            Type::U64 => Ok(self.builder.ins().load(types::I64, MemFlagsData::new(), addr, 0)),
            Type::I32 => {
                let v = self.builder.ins().load(types::I32, MemFlagsData::new(), addr, 0);
                let neg = self.builder.ins().icmp_imm_s(IntCC::SignedLessThan, v, 0);
                self.emit_trap_if(neg, TrapCode::OutOfBounds, span);
                Ok(self.builder.ins().sextend(types::I64, v))
            }
            Type::I64 => {
                let v = self.builder.ins().load(types::I64, MemFlagsData::new(), addr, 0);
                let neg = self.builder.ins().icmp_imm_s(IntCC::SignedLessThan, v, 0);
                self.emit_trap_if(neg, TrapCode::OutOfBounds, span);
                Ok(v)
            }
            _ => Err(format!("invalid index local type {:?}", ty)),
        }
    }

    fn load_scalar(&mut self, addr: ClValue, ty: &Type) -> ClValue {
        match ty {
            Type::Unit => self.builder.ins().iconst(types::I64, 0),
            Type::Bool => self.builder.ins().load(types::I8, MemFlagsData::new(), addr, 0),
            Type::I32 | Type::U32 => self.builder.ins().load(types::I32, MemFlagsData::new(), addr, 0),
            Type::I64 | Type::U64 | Type::Func(_) | Type::Table(_) => {
                self.builder.ins().load(types::I64, MemFlagsData::new(), addr, 0)
            }
            Type::Ref { .. } => self.builder.ins().load(self.ptr_ty, MemFlagsData::new(), addr, 0),
            Type::F32 => self.builder.ins().load(types::F32, MemFlagsData::new(), addr, 0),
            Type::F64 => self.builder.ins().load(types::F64, MemFlagsData::new(), addr, 0),
            _ => addr,
        }
    }

    fn store_scalar(&mut self, addr: ClValue, ty: &Type, val: ClValue) {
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
            | Type::Table(_) => {
                self.builder.ins().store(MemFlagsData::new(), val, addr, 0);
            }
            _ => {}
        }
    }

    /// Evaluates `op` and writes its ABI bytes into `dst_addr`, returning its MIR type.
    fn eval_operand_into(&mut self, op: &Operand, dst_addr: ClValue, span: Span) -> Result<Type, String> {
        match op {
            Operand::Const(c) => {
                let ty = c.ty();
                write_const_ir(&mut self.builder, c, dst_addr);
                Ok(ty)
            }
            Operand::FuncRef(fid) => {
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
                let sz = type_size_abi(self.module, &ty)?;
                if sz > 0 {
                    emit_memcpy(&mut self.builder, dst_addr, src_addr, sz);
                }
                if matches!(op, Operand::Move(_)) {
                    self.emit_zero_moved_at(src_addr, &ty);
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
                let v = self.load_scalar(addr, &ty);
                if matches!(op, Operand::Move(_)) {
                    self.emit_zero_moved_at(addr, &ty);
                }
                Ok((v, ty))
            }
        }
    }

    /// Clears owned `Table` handles and mutable `Ref` slots at `addr` after a move.
    fn emit_zero_moved_at(&mut self, addr: ClValue, ty: &Type) {
        self.emit_table_action_at(addr, ty, None);
    }

    fn emit_drop_at(&mut self, addr: ClValue, ty: &Type, span: Span) {
        self.emit_table_action_at(addr, ty, Some(span));
    }

    /// Recursively clears (`drop_span == None`) or drops (`drop_span == Some(span)`)
    /// owned `Table` handles (including arbitrarily nested `Struct`/`Tuple`/`Array`/`Enum`
    /// fields) and mutable `Ref` slots at `addr`.
    fn emit_table_action_at(&mut self, addr: ClValue, ty: &Type, drop_span: Option<Span>) {
        if matches!(ty, Type::Ref { mutable: true, .. }) {
            let zero = self.builder.ins().iconst(types::I64, 0);
            if let Some(span) = drop_span {
                let ptr_val = self.builder.ins().load(types::I64, MemFlagsData::new(), addr, 0);
                self.builder.ins().store(MemFlagsData::new(), zero, addr, 0);
                let call = self
                    .builder
                    .ins()
                    .call(self.imports.drop_heap_ptr, &[self.ctx_ptr, ptr_val]);
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span);
            } else {
                self.builder.ins().store(MemFlagsData::new(), zero, addr, 0);
            }
            return;
        }
        if !type_contains_table(self.module, ty) {
            return;
        }
        match ty {
            Type::Table(_) => {
                let zero = self.builder.ins().iconst(types::I64, 0);
                if let Some(span) = drop_span {
                    let h = self.builder.ins().load(types::I64, MemFlagsData::new(), addr, 0);
                    self.builder.ins().store(MemFlagsData::new(), zero, addr, 0);
                    let call = self
                        .builder
                        .ins()
                        .call(self.imports.drop_table, &[self.ctx_ptr, h]);
                    let status = self.builder.inst_results(call)[0];
                    self.emit_check_status(status, span);
                } else {
                    self.builder.ins().store(MemFlagsData::new(), zero, addr, 0);
                }
            }
            Type::Struct(sid) => {
                let (Some(def), Some(layout)) = (
                    self.module.structs.get(sid.index()).cloned(),
                    compute_struct_layout(self.module, *sid, LayoutRule::Abi),
                ) else {
                    return;
                };
                for (field, fl) in def.fields.iter().zip(layout.fields.iter()) {
                    if type_contains_table(self.module, &field.ty) {
                        let faddr = if fl.offset == 0 {
                            addr
                        } else {
                            self.builder.ins().iadd_imm_s(addr, fl.offset as i64)
                        };
                        self.emit_table_action_at(faddr, &field.ty, drop_span);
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
                            self.emit_table_action_at(eaddr, elem, drop_span);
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
                        self.emit_table_action_at(eaddr, elem, drop_span);
                    }
                }
            }
            Type::Enum(eid) => {
                let (Some(edef), Some(elay)) = (
                    self.module.enums.get(eid.index()).cloned(),
                    compute_enum_layout(self.module, *eid),
                ) else {
                    return;
                };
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
                            self.emit_table_action_at(paddr, pty, drop_span);
                        }
                    }
                    self.builder.ins().jump(done_blk, &[]);
                }
                self.builder.switch_to_block(done_blk);
            }
            _ => {}
        }
    }

    /// Lowers a statement; returns `true` if execution definitely trapped/terminated early.
    fn lower_stmt(&mut self, stmt: &Statement) -> Result<bool, String> {
        match stmt {
            Statement::Nop { .. } => Ok(false),
            Statement::StorageLive { local, .. } => {
                let sz = self.local_sizes[local.index()];
                if sz > 0 {
                    let addr = self.builder.ins().stack_addr(self.ptr_ty, self.local_slots[local.index()], 0);
                    emit_memzero(&mut self.builder, addr, sz);
                }
                Ok(false)
            }
            Statement::StorageDead { local, span } => {
                let ty = self.func.locals[local.index()].ty.clone();
                let addr = self.builder.ins().stack_addr(self.ptr_ty, self.local_slots[local.index()], 0);
                self.emit_drop_at(addr, &ty, *span);
                let sz = self.local_sizes[local.index()];
                if sz > 0 {
                    emit_memzero(&mut self.builder, addr, sz);
                }
                Ok(false)
            }
            Statement::Drop { place, span } => {
                let (addr, ty) = self.compute_place_addr(place, *span)?;
                self.emit_drop_at(addr, &ty, *span);
                Ok(false)
            }
            Statement::Assert { cond, code, span } => {
                let (c, _) = self.eval_operand_scalar(cond, *span)?;
                let is_false = self.builder.ins().icmp_imm_s(IntCC::Equal, c, 0);
                self.emit_trap_if(is_false, *code, *span);
                Ok(false)
            }
            Statement::Assign { place, rvalue, span } => {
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
                let actual_sz = type_size_abi(self.module, &dst_ty)?;
                if actual_sz > 0 {
                    emit_memcpy(&mut self.builder, dst_addr, tmp_addr, actual_sz);
                }
                Ok(false)
            }
            Statement::WriteGlobal { global, value, span } => {
                let (tmp_addr, ty) = self.eval_operand_temp(value, *span)?;
                let sz = type_size_abi(self.module, &ty)?;
                let gid_val = self.builder.ins().iconst(types::I32, global.0 as i64);
                let sz_val = self.builder.ins().iconst(types::I32, sz as i64);
                let call = self.builder.ins().call(
                    self.imports.write_global,
                    &[self.ctx_ptr, gid_val, tmp_addr, sz_val],
                );
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span);
                Ok(false)
            }
            Statement::TableReserve { table, additional, span } => {
                let tbl_handle = self.load_table_handle(table, *span)?;
                let (add_val, _) = self.eval_operand_scalar(additional, *span)?;
                let call = self.builder.ins().call(
                    self.imports.table_reserve,
                    &[self.ctx_ptr, tbl_handle, add_val],
                );
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span);
                Ok(false)
            }
            Statement::TableSet { table, handle, value, span } => {
                let tbl_handle = self.load_table_handle(table, *span)?;
                let (h_addr, _) = self.eval_operand_temp(handle, *span)?;
                let (v_addr, v_ty) = self.eval_operand_temp(value, *span)?;
                let v_len = self.builder.ins().iconst(types::I32, type_size_abi(self.module, &v_ty)? as i64);
                let call = self.builder.ins().call(
                    self.imports.table_set,
                    &[self.ctx_ptr, tbl_handle, h_addr, v_addr, v_len],
                );
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span);
                Ok(false)
            }
            Statement::TableSetAt { table, dense_index, value, span } => {
                let tbl_handle = self.load_table_handle(table, *span)?;
                let (idx_val, _) = self.eval_operand_scalar(dense_index, *span)?;
                let (v_addr, v_ty) = self.eval_operand_temp(value, *span)?;
                let v_len = self.builder.ins().iconst(types::I32, type_size_abi(self.module, &v_ty)? as i64);
                let call = self.builder.ins().call(
                    self.imports.table_set_at,
                    &[self.ctx_ptr, tbl_handle, idx_val, v_addr, v_len],
                );
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span);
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
                let call = self.builder.ins().call(
                    self.imports.table_retain_mut,
                    &[self.ctx_ptr, tbl_handle, cb_id, extra_ptr, extra_len],
                );
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span);
                Ok(false)
            }
            Statement::TablePairMut { table, handle_a, handle_b, callback, extra_args, span } => {
                let tbl_handle = self.load_table_handle(table, *span)?;
                let (ha_addr, _) = self.eval_operand_temp(handle_a, *span)?;
                let (hb_addr, _) = self.eval_operand_temp(handle_b, *span)?;
                let (extra_ptr, extra_len) = self.pack_args_buf(extra_args, *span)?;
                let cb_id = self.builder.ins().iconst(types::I32, callback.0 as i64);
                let call = self.builder.ins().call(
                    self.imports.table_pair_mut,
                    &[self.ctx_ptr, tbl_handle, ha_addr, hb_addr, cb_id, extra_ptr, extra_len],
                );
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span);
                Ok(false)
            }
            Statement::TableForEachPairMut { table, callback, extra_args, span } => {
                let tbl_handle = self.load_table_handle(table, *span)?;
                let (extra_ptr, extra_len) = self.pack_args_buf(extra_args, *span)?;
                let cb_id = self.builder.ins().iconst(types::I32, callback.0 as i64);
                let call = self.builder.ins().call(
                    self.imports.table_for_each_pair_mut,
                    &[self.ctx_ptr, tbl_handle, cb_id, extra_ptr, extra_len],
                );
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span);
                Ok(false)
            }
            Statement::CapabilityCall { cap, method, args, dst, span } => {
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
                    let sz = type_size_abi(self.module, &dty)?;
                    let (_, tmp) = self.temp_slot(sz.max(1));
                    (
                        self.builder.ins().iconst(types::I32, tid as i64),
                        tmp,
                        self.builder.ins().iconst(types::I32, sz as i64),
                        Some((d.clone(), dty, tmp, sz)),
                    )
                } else {
                    (
                        self.builder.ins().iconst(types::I32, u32::MAX as i64),
                        self.builder.ins().iconst(self.ptr_ty, 0),
                        self.builder.ins().iconst(types::I32, 0),
                        None,
                    )
                };

                let call = self.builder.ins().call(
                    self.imports.capability_call,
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
                );
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span);

                if let Some((d, _, tmp, sz)) = dst_info {
                    let (dst_addr, _) = self.compute_place_addr(&d, *span)?;
                    if sz > 0 {
                        emit_memcpy(&mut self.builder, dst_addr, tmp, sz);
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
            self.imports.table_swap_remove
        } else {
            self.imports.table_remove
        };
        let call = self
            .builder
            .ins()
            .call(func_ref, &[self.ctx_ptr, tbl_handle, h_addr, out_bool]);
        let status = self.builder.inst_results(call)[0];
        self.emit_check_status(status, span);
        if let Some(d) = dst {
            let (dst_addr, _) = self.compute_place_addr(d, span)?;
            let b = self.builder.ins().load(types::I8, MemFlagsData::new(), out_bool, 0);
            self.builder.ins().store(MemFlagsData::new(), b, dst_addr, 0);
        }
        Ok(())
    }

    fn load_table_handle(&mut self, table: &Place, span: Span) -> Result<ClValue, String> {
        let (addr, ty) = self.compute_place_addr(table, span)?;
        if !matches!(ty, Type::Table(_)) {
            return Err(format!("expected Table place, got {:?}", ty));
        }
        Ok(self.builder.ins().load(types::I64, MemFlagsData::new(), addr, 0))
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
            self.builder
                .ins()
                .store(MemFlagsData::new(), slot_val, buf_addr, (i as i32) * 8);
        }
        let len = self.builder.ins().iconst(types::I32, args.len() as i64);
        Ok((buf_addr, len))
    }

    fn lower_terminator(&mut self, term: &Terminator) -> Result<(), String> {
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
                let (fid_val, _) = self.eval_operand_scalar(callee, *span)?;
                let (args_ptr, _) = self.pack_args_buf(args, *span)?;
                let (ret_addr, dst_info) = if let Some(d) = dst {
                    let dty = place_ty(self.module, self.func, d)?;
                    let sz = type_size_abi(self.module, &dty)?;
                    let (_, tmp) = self.temp_slot(sz.max(1));
                    (tmp, Some((d.clone(), sz)))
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
                self.emit_trap_if(oob, TrapCode::Panic, *span);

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
                self.emit_trap_if(is_null, TrapCode::Panic, *span);

                let call = self.builder.ins().call_indirect(
                    self.indirect_sig_ref,
                    code_ptr,
                    &[self.ctx_ptr, args_ptr, ret_addr],
                );
                let status = self.builder.inst_results(call)[0];
                self.emit_check_callee_status(status);

                if let Some((d, sz)) = dst_info {
                    let (dst_addr, _) = self.compute_place_addr(&d, *span)?;
                    if sz > 0 {
                        emit_memcpy(&mut self.builder, dst_addr, ret_addr, sz);
                    }
                }
                self.builder.ins().jump(self.mir_blocks[next.index()], &[]);
                Ok(())
            }
            Terminator::Return { value, span } => {
                let sz = type_size_abi(self.module, &self.func.ret_ty)?;
                let (tmp_addr, _) = self.eval_operand_temp(value, *span)?;
                if sz > 0 {
                    let non_null = self.builder.ins().icmp_imm_s(IntCC::NotEqual, self.ret_ptr, 0);
                    let copy_blk = self.builder.create_block();
                    let done_blk = self.builder.create_block();
                    self.builder.ins().brif(non_null, copy_blk, &[], done_blk, &[]);
                    self.builder.switch_to_block(copy_blk);
                    emit_memcpy(&mut self.builder, self.ret_ptr, tmp_addr, sz);
                    self.builder.ins().jump(done_blk, &[]);
                    self.builder.switch_to_block(done_blk);
                }
                let ok_code = self.builder.ins().iconst(types::I32, 0);
                self.emit_return_code(ok_code);
                Ok(())
            }
            Terminator::Trap { code, span } => {
                self.emit_trap_now(*code, *span);
                Ok(())
            }
            Terminator::Unreachable { span } => {
                self.emit_trap_now(TrapCode::Unreachable, *span);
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
                            emit_memcpy(&mut self.builder, dst_addr, addr, NATIVE_SLICE_SIZE);
                        }
                        _ => {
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
                    self.builder.ins().store(MemFlagsData::new(), addr, dst_addr, 0);
                }
                Ok(())
            }
            Rvalue::BinaryOp { op, lhs, rhs } => self.eval_binop_into(*op, lhs, rhs, dst_addr, span),
            Rvalue::UnaryOp { op, operand } => self.eval_unop_into(*op, operand, dst_addr, span),
            Rvalue::Cast { kind, operand } => {
                let v = self.eval_cast(*kind, operand, span)?;
                self.store_scalar(dst_addr, dst_ty, v);
                Ok(())
            }
            Rvalue::Aggregate { kind, operands } => {
                self.eval_aggregate_into(kind, operands, dst_addr, span)
            }
            Rvalue::EnumTag(place) => {
                let (addr, _) = self.compute_place_addr(place, span)?;
                let tag = self.builder.ins().load(types::I32, MemFlagsData::new(), addr, 0);
                self.builder.ins().store(MemFlagsData::new(), tag, dst_addr, 0);
                Ok(())
            }
            Rvalue::StaticBytes(bytes) => {
                let ptr = self.builder.ins().symbol_value(self.ptr_ty, self.literal_globals[bytes]);
                let len = self.builder.ins().iconst(types::I64, bytes.len() as i64);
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
                let past_end = self.builder.ins().icmp(IntCC::UnsignedGreaterThan, hi, len);
                let invalid = self.builder.ins().bor(reversed, past_end);
                self.emit_trap_if(invalid, TrapCode::OutOfBounds, span);
                let offset = self.builder.ins().imul_imm_s(lo, i64::from(stride));
                let ptr = self.builder.ins().iadd(base, offset);
                let count = self.builder.ins().isub(hi, lo);
                self.builder.ins().store(MemFlagsData::new(), ptr, dst_addr, NATIVE_SLICE_PTR_OFF as i32);
                self.builder.ins().store(MemFlagsData::new(), count, dst_addr, NATIVE_SLICE_LEN_OFF as i32);
                Ok(())
            }
            Rvalue::Len(place) => {
                let (addr, ty) = self.compute_place_addr(place, span)?;
                match ty {
                    Type::Array(_, n) => {
                        let v = self.builder.ins().iconst(types::I32, n as i64);
                        self.builder.ins().store(MemFlagsData::new(), v, dst_addr, 0);
                    }
                    Type::Slice { elem, .. } => {
                        let (_, len64, _) = self.validate_slice(addr, &elem, span)?;
                        let len32 = self.builder.ins().ireduce(types::I32, len64);
                        self.builder.ins().store(MemFlagsData::new(), len32, dst_addr, 0);
                    }
                    Type::Table(_) => {
                        let th = self.builder.ins().load(types::I64, MemFlagsData::new(), addr, 0);
                        let call = self.builder.ins().call(self.imports.table_len, &[self.ctx_ptr, th, dst_addr]);
                        let status = self.builder.inst_results(call)[0];
                        self.emit_check_status(status, span);
                    }
                    _ => return Err(format!("Len on unsupported type {:?}", ty)),
                }
                Ok(())
            }
            Rvalue::ReadGlobal(gid) => {
                let sz = type_size_abi(self.module, dst_ty)?;
                let gid_val = self.builder.ins().iconst(types::I32, gid.0 as i64);
                let sz_val = self.builder.ins().iconst(types::I32, sz as i64);
                let call = self.builder.ins().call(
                    self.imports.read_global,
                    &[self.ctx_ptr, gid_val, dst_addr, sz_val],
                );
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span);
                Ok(())
            }
            Rvalue::TableNew { table_id, capacity } => {
                emit_memzero(&mut self.builder, dst_addr, type_size_abi(self.module, dst_ty)?);
                let (cap_val, _) = self.eval_operand_scalar(capacity, span)?;
                let tid_val = self.builder.ins().iconst(types::I32, table_id.0 as i64);
                let call = self.builder.ins().call(
                    self.imports.table_new,
                    &[self.ctx_ptr, tid_val, cap_val, dst_addr],
                );
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span);
                Ok(())
            }
            Rvalue::BufferView { table, .. } => {
                let th = self.load_table_handle(table, span)?;
                let call = self
                    .builder
                    .ins()
                    .call(self.imports.buffer_view, &[self.ctx_ptr, th, dst_addr]);
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span);
                Ok(())
            }
            Rvalue::TableLen { table } => {
                let th = self.load_table_handle(table, span)?;
                let call = self
                    .builder
                    .ins()
                    .call(self.imports.table_len, &[self.ctx_ptr, th, dst_addr]);
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span);
                Ok(())
            }
            Rvalue::TableContains { table, handle } => {
                let th = self.load_table_handle(table, span)?;
                let (h_addr, _) = self.eval_operand_temp(handle, span)?;
                let call = self
                    .builder
                    .ins()
                    .call(self.imports.table_contains, &[self.ctx_ptr, th, h_addr, dst_addr]);
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span);
                Ok(())
            }
            Rvalue::TableInsert { table, value } => {
                let th = self.load_table_handle(table, span)?;
                let (v_addr, v_ty) = self.eval_operand_temp(value, span)?;
                let v_len = self.builder.ins().iconst(types::I32, type_size_abi(self.module, &v_ty)? as i64);
                let call = self.builder.ins().call(
                    self.imports.table_insert,
                    &[self.ctx_ptr, th, v_addr, v_len, dst_addr],
                );
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span);
                Ok(())
            }
            Rvalue::TableTryInsert { table, value, result_enum } => {
                let th = self.load_table_handle(table, span)?;
                let (v_addr, v_ty) = self.eval_operand_temp(value, span)?;
                let v_len = self.builder.ins().iconst(types::I32, type_size_abi(self.module, &v_ty)? as i64);
                let eid = self.builder.ins().iconst(types::I32, result_enum.0 as i64);
                let out_len = self.builder.ins().iconst(types::I32, type_size_abi(self.module, dst_ty)? as i64);
                let call = self.builder.ins().call(
                    self.imports.table_try_insert,
                    &[self.ctx_ptr, th, v_addr, v_len, eid, dst_addr, out_len],
                );
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span);
                Ok(())
            }
            Rvalue::TableGet { table, handle } => {
                let th = self.load_table_handle(table, span)?;
                let (h_addr, _) = self.eval_operand_temp(handle, span)?;
                let out_len = self.builder.ins().iconst(types::I32, type_size_abi(self.module, dst_ty)? as i64);
                let call = self.builder.ins().call(
                    self.imports.table_get,
                    &[self.ctx_ptr, th, h_addr, dst_addr, out_len],
                );
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span);
                Ok(())
            }
            Rvalue::TableGetMut { table, handle } => {
                let th = self.load_table_handle(table, span)?;
                let (h_addr, _) = self.eval_operand_temp(handle, span)?;
                let call = self.builder.ins().call(
                    self.imports.table_get_mut,
                    &[self.ctx_ptr, th, h_addr, dst_addr],
                );
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span);
                Ok(())
            }
            Rvalue::TableGetAt { table, dense_index } => {
                let th = self.load_table_handle(table, span)?;
                let (idx_val, _) = self.eval_operand_scalar(dense_index, span)?;
                let out_len = self.builder.ins().iconst(types::I32, type_size_abi(self.module, dst_ty)? as i64);
                let call = self.builder.ins().call(
                    self.imports.table_get_at,
                    &[self.ctx_ptr, th, idx_val, dst_addr, out_len],
                );
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span);
                Ok(())
            }
            Rvalue::TableHandleAt { table, dense_index } => {
                let th = self.load_table_handle(table, span)?;
                let (idx_val, _) = self.eval_operand_scalar(dense_index, span)?;
                let call = self.builder.ins().call(
                    self.imports.table_handle_at,
                    &[self.ctx_ptr, th, idx_val, dst_addr],
                );
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span);
                Ok(())
            }
            Rvalue::Alloc { ty, count } => {
                let tid = *self.alloc_type_ids.get(ty).ok_or("missing alloc type id")?;
                let tid_val = self.builder.ins().iconst(types::I32, tid as i64);
                let (cnt_val, _) = self.eval_operand_scalar(count, span)?;
                let call = self.builder.ins().call(
                    self.imports.alloc,
                    &[self.ctx_ptr, tid_val, cnt_val, dst_addr],
                );
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, span);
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
                let sz = type_size_abi(self.module, &Type::Struct(*sid))?;
                if sz > 0 {
                    emit_memzero(&mut self.builder, dst_addr, sz);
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
                emit_memzero(&mut self.builder, dst_addr, elay.size);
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
                let sz = type_size_abi(self.module, &Type::Tuple(elem_tys.clone()))?;
                if sz > 0 {
                    emit_memzero(&mut self.builder, dst_addr, sz);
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
                let esz = type_size_abi(self.module, elem_ty)?;
                let total = stride * (operands.len() as u32);
                if total > 0 {
                    emit_memzero(&mut self.builder, dst_addr, total);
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
                self.builder.ins().store(MemFlagsData::new(), res, dst_addr, 0);
                Ok(())
            }
            _ => {
                let (lv, _) = self.eval_operand_scalar(lhs, span)?;
                let (rv, _) = self.eval_operand_scalar(rhs, span)?;
                let (out, out_ty) = self.eval_scalar_binop(op, &lty, lv, rv, span)?;
                self.store_scalar(dst_addr, &out_ty, out);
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
                self.emit_trap_if(ovf, TrapCode::IntegerOverflow, span);
                (res, ty.clone())
            }
            BinOp::CheckedSub => {
                let (res, ovf) = if is_signed {
                    self.builder.ins().ssub_overflow(l, r)
                } else {
                    self.builder.ins().usub_overflow(l, r)
                };
                self.emit_trap_if(ovf, TrapCode::IntegerOverflow, span);
                (res, ty.clone())
            }
            BinOp::CheckedMul => {
                let (res, ovf) = if is_signed {
                    self.builder.ins().smul_overflow(l, r)
                } else {
                    self.builder.ins().umul_overflow(l, r)
                };
                self.emit_trap_if(ovf, TrapCode::IntegerOverflow, span);
                (res, ty.clone())
            }
            BinOp::CheckedDiv | BinOp::CheckedRem => {
                let is_zero = self.builder.ins().icmp_imm_s(IntCC::Equal, r, 0);
                self.emit_trap_if(is_zero, TrapCode::DivideByZero, span);
                if is_signed {
                    let min_val = if *ty == Type::I32 {
                        i32::MIN as i64
                    } else {
                        i64::MIN
                    };
                    let is_min = self.builder.ins().icmp_imm_s(IntCC::Equal, l, min_val);
                    let is_neg1 = self.builder.ins().icmp_imm_s(IntCC::Equal, r, -1);
                    let ovf = self.builder.ins().band(is_min, is_neg1);
                    self.emit_trap_if(ovf, TrapCode::IntegerOverflow, span);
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
                self.emit_trap_if(oob, TrapCode::IntegerOverflow, span);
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
                    (BinOp::FMin, Type::F32) => self.imports.f32_min,
                    (BinOp::FMin, _) => self.imports.f64_min,
                    (BinOp::FMax, Type::F32) => self.imports.f32_max,
                    _ => self.imports.f64_max,
                };
                let call = self.builder.ins().call(fref, &[l, r]);
                let value = self.builder.inst_results(call)[0];
                self.builder.ins().jump(done, &[value.into()]);
                self.builder.switch_to_block(done);
                (result, ty.clone())
            }
            BinOp::FAtan2 => {
                let fref = if *ty == Type::F32 { self.imports.f32_atan2 } else { self.imports.f64_atan2 };
                let call = self.builder.ins().call(fref, &[l, r]);
                (self.builder.inst_results(call)[0], ty.clone())
            }
            BinOp::FPow => {
                let fref = if *ty == Type::F32 {
                    self.imports.f32_pow
                } else {
                    self.imports.f64_pow
                };
                let call = self.builder.ins().call(fref, &[l, r]);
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
                let sum = self.emit_vec_sq_len(addr, len);
                let r = self.builder.ins().sqrt(sum);
                self.builder.ins().store(MemFlagsData::new(), r, dst_addr, 0);
                Ok(())
            }
            UnOp::VecNormalize => {
                let (addr, _) = self.eval_operand_temp(operand, span)?;
                let len = vec_or_mat_len(&ty);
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
                        self.emit_trap_if(is_min, TrapCode::IntegerOverflow, span);
                        self.builder.ins().ineg(v)
                    }
                    UnOp::WrapNeg => self.builder.ins().ineg(v),
                    UnOp::FNeg => self.builder.ins().fneg(v),
                    UnOp::FSqrt => self.builder.ins().sqrt(v),
                    UnOp::FAbs => self.builder.ins().fabs(v),
                    UnOp::FFloor => self.builder.ins().floor(v),
                    UnOp::FCeil => self.builder.ins().ceil(v),
                    UnOp::FExp | UnOp::FLog | UnOp::FTan | UnOp::FSin | UnOp::FCos | UnOp::FRound => {
                        let fref = match (op, &ty) {
                            (UnOp::FExp, Type::F32) => self.imports.f32_exp,
                            (UnOp::FExp, Type::F64) => self.imports.f64_exp,
                            (UnOp::FLog, Type::F32) => self.imports.f32_log,
                            (UnOp::FLog, Type::F64) => self.imports.f64_log,
                            (UnOp::FTan, Type::F32) => self.imports.f32_tan,
                            (UnOp::FTan, Type::F64) => self.imports.f64_tan,
                            (UnOp::FRound, Type::F32) => self.imports.f32_round,
                            (UnOp::FRound, Type::F64) => self.imports.f64_round,
                            (UnOp::FSin, Type::F32) => self.imports.f32_sin,
                            (UnOp::FSin, Type::F64) => self.imports.f64_sin,
                            (UnOp::FCos, Type::F32) => self.imports.f32_cos,
                            (UnOp::FCos, Type::F64) => self.imports.f64_cos,
                            _ => unreachable!("verified float operand"),
                        };
                        let call = self.builder.ins().call(fref, &[v]);
                        self.builder.inst_results(call)[0]
                    }
                    UnOp::Not => self.builder.ins().bxor_imm_s(v, 1),
                    UnOp::CountOnes => self.builder.ins().popcnt(v),
                    UnOp::LeadingZeros => self.builder.ins().clz(v),
                    UnOp::TrailingZeros => self.builder.ins().ctz(v),
                    UnOp::BitNot => self.builder.ins().bnot(v),
                    _ => unreachable!(),
                };
                self.store_scalar(dst_addr, &ty, r);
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
                self.emit_trap_if(bad, TrapCode::IntegerOverflow, span);
                self.builder.ins().ireduce(types::I32, v)
            }
            CastKind::I64ToI32Trunc => self.builder.ins().ireduce(types::I32, v),
            CastKind::U32ToU64 | CastKind::U32ToI64 => self.builder.ins().uextend(types::I64, v),
            CastKind::U64ToU32Checked => {
                let too_hi = self.builder.ins().icmp_imm_s(IntCC::UnsignedGreaterThan, v, u32::MAX as i64);
                self.emit_trap_if(too_hi, TrapCode::IntegerOverflow, span);
                self.builder.ins().ireduce(types::I32, v)
            }
            CastKind::I32ToU32Checked | CastKind::I64ToU64Checked | CastKind::U64ToI64Checked => {
                let neg = self.builder.ins().icmp_imm_s(IntCC::SignedLessThan, v, 0);
                self.emit_trap_if(neg, TrapCode::IntegerOverflow, span);
                v
            }
            CastKind::U32ToI32Checked => {
                let hi = self.builder.ins().icmp_imm_s(IntCC::UnsignedGreaterThan, v, i32::MAX as i64);
                self.emit_trap_if(hi, TrapCode::IntegerOverflow, span);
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
            CastKind::F32ToI32Checked => {
                let lo = self.builder.ins().f32const(-2147483648.0f32);
                let hi = self.builder.ins().f32const(2147483648.0f32);
                let ge_lo = self.builder.ins().fcmp(FloatCC::GreaterThanOrEqual, v, lo);
                let lt_hi = self.builder.ins().fcmp(FloatCC::LessThan, v, hi);
                let in_range = self.builder.ins().band(ge_lo, lt_hi);
                let bad = self.builder.ins().bxor_imm_s(in_range, 1);
                self.emit_trap_if(bad, TrapCode::IntegerOverflow, span);
                self.builder.ins().fcvt_to_sint(types::I32, v)
            }
            CastKind::F64ToI64Checked => {
                let lo = self.builder.ins().f64const(-9223372036854775808.0f64);
                let hi = self.builder.ins().f64const(9223372036854775808.0f64);
                let ge_lo = self.builder.ins().fcmp(FloatCC::GreaterThanOrEqual, v, lo);
                let lt_hi = self.builder.ins().fcmp(FloatCC::LessThan, v, hi);
                let in_range = self.builder.ins().band(ge_lo, lt_hi);
                let bad = self.builder.ins().bxor_imm_s(in_range, 1);
                self.emit_trap_if(bad, TrapCode::IntegerOverflow, span);
                self.builder.ins().fcvt_to_sint(types::I64, v)
            }
            CastKind::I64ToU64Wrap | CastKind::U64ToI64Wrap => v,
            CastKind::F32ToBits => self.builder.ins().bitcast(types::I32, MemFlagsData::new(), v),
            CastKind::F64ToBits => self.builder.ins().bitcast(types::I64, MemFlagsData::new(), v),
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
        Type::I64 | Type::U64 | Type::F64 | Type::Ref { .. } | Type::Func(_) | Type::Table(_) => {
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

fn emit_memcpy(builder: &mut FunctionBuilder<'_>, dst: ClValue, src: ClValue, size: u32) {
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

fn emit_memzero(builder: &mut FunctionBuilder<'_>, dst: ClValue, size: u32) {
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
