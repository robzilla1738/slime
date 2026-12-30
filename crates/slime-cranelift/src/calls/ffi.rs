//! Safe Cranelift IR lowering from verified `slime_mir::Function` to native code.
//!
//! Zero `unsafe` code lives in this module. All generated functions obey the single
//! uniform C ABI defined in [`crate::trampoline::JitFn`]:
//! `extern "C" fn(ctx: *mut JitContext, args: *const u64, ret: *mut u8) -> u32`.


use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{
    types, AbiParam, InstBuilder, MemFlagsData, SigRef, Signature, Type as ClType, Value as ClValue,
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_jit::JITModule;
use cranelift_module::{FuncId as ClFuncId, Linkage, Module as ClModule};
use slime_mir::{
    ExternFnId,
    Function, Module, Type,
};

use crate::layout::type_size_align_abi;
use crate::shadow::AccessMode;
use crate::trampoline::CTX_DISPATCH_TABLE_OFF;


use crate::lower::imports::Helper;
use crate::lower::*;

#[allow(clippy::too_many_arguments)]
pub(crate) fn compile_extern_c_stub(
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
pub(crate) fn c_abi_cl_type(ty: &Type, ptr_ty: ClType) -> Result<Option<ClType>, String> {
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
pub(crate) fn load_direct_word(fb: &mut FunctionBuilder<'_>, ptr: ClValue, ty: &Type) -> ClValue {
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
pub(crate) fn emit_stub_check_status(fb: &mut FunctionBuilder<'_>, status: ClValue) {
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
pub(crate) fn emit_stub_dispatch_fid(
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
