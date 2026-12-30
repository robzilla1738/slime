//! T13 Phase B: live Cranelift JIT `dlopen`/`dlsym` execution against system `libz` & `libsqlite3`
//! plus `slime-vm` `ExternCRegistry` `.slimerun` `boundary_tainted` fidelity verification.

#[cfg(unix)]
use cranelift_codegen::ir::{types, AbiParam};
#[cfg(unix)]
use cranelift_codegen::settings::{self, Configurable};
#[cfg(unix)]
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
#[cfg(unix)]
use cranelift_jit::{JITBuilder, JITModule};
#[cfg(unix)]
use cranelift_module::{Linkage, Module};
#[cfg(unix)]
use slime_cranelift::trampoline::DynamicLib;
use slime_vm::ffi::{ExternCRegistry, FfiFidelity};
use slime_vm::Value;

#[test]
fn t13_vm_extern_c_registry_tags_boundary_tainted() {
    let mut reg = ExternCRegistry::new();
    reg.register("sqlite3_libversion_number", FfiFidelity::ValueLogged, |_| {
        Ok(Value::I32(3_045_000))
    });
    reg.register("sqlite3_open", FfiFidelity::BoundaryTainted, |_| {
        Ok(Value::I32(0))
    });
    assert_eq!(reg.call("sqlite3_libversion_number", &[]).expect("ver"), Value::I32(3_045_000));
    assert!(!reg.is_boundary_tainted());
    assert_eq!(reg.call("sqlite3_open", &[Value::I64(1)]).expect("open"), Value::I32(0));
    assert!(reg.is_boundary_tainted());
    assert_eq!(reg.records()[0].fidelity.as_str(), "value_logged");
    assert_eq!(reg.records()[1].fidelity.as_str(), "boundary_tainted");
    assert!(reg.call("missing_sym", &[]).is_err());
}

#[cfg(unix)]
#[allow(unsafe_code)]
#[test]
fn t13_cranelift_jit_calls_dlopen_zlib_and_sqlite3() {
    let z_path = if cfg!(target_os = "macos") {
        "/usr/lib/libz.dylib"
    } else {
        "libz.so.1"
    };
    let sq_path = if cfg!(target_os = "macos") {
        "/usr/lib/libsqlite3.dylib"
    } else {
        "libsqlite3.so.0"
    };
    let zlib = DynamicLib::open(z_path).expect("dlopen libz");
    let sqlite = DynamicLib::open(sq_path).expect("dlopen libsqlite3");
    let crc32_addr = zlib.symbol_addr("crc32").expect("dlsym crc32");
    let ver_addr = sqlite
        .symbol_addr("sqlite3_libversion_number")
        .expect("dlsym sqlite3_libversion_number");

    let mut flag_builder = settings::builder();
    flag_builder.set("use_colocated_libcalls", "false").expect("flag");
    flag_builder.set("is_pic", "false").expect("pic");
    let isa_builder = cranelift_native::builder().expect("native isa");
    let isa = isa_builder
        .finish(settings::Flags::new(flag_builder))
        .expect("finish isa");
    let mut builder = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
    builder.symbol("slime_dyn_crc32", crc32_addr);
    builder.symbol("slime_dyn_sqlite_ver", ver_addr);

    let mut module = JITModule::new(builder);
    let ptr_ty = module.target_config().pointer_type();

    // Import crc32(ulong, const uchar*, uint) -> ulong
    let mut sig_crc = module.make_signature();
    sig_crc.params.push(AbiParam::new(types::I64));
    sig_crc.params.push(AbiParam::new(ptr_ty));
    sig_crc.params.push(AbiParam::new(types::I32));
    sig_crc.returns.push(AbiParam::new(types::I64));
    let crc_id = module
        .declare_function("slime_dyn_crc32", Linkage::Import, &sig_crc)
        .expect("declare crc32");

    // Import sqlite3_libversion_number() -> int
    let mut sig_ver = module.make_signature();
    sig_ver.returns.push(AbiParam::new(types::I32));
    let ver_id = module
        .declare_function("slime_dyn_sqlite_ver", Linkage::Import, &sig_ver)
        .expect("declare ver");

    let target_cfg = module.target_config();
    // Compile JIT wrapper call_crc32(ptr, len) -> u64 calling dlopen'd zlib::crc32(0, ptr, len).
    let mut ctx = module.make_context();
    ctx.func.signature.params.push(AbiParam::new(ptr_ty));
    ctx.func.signature.params.push(AbiParam::new(types::I32));
    ctx.func.signature.returns.push(AbiParam::new(types::I64));
    let w_crc = module
        .declare_function("jit_call_crc32", Linkage::Export, &ctx.func.signature)
        .expect("declare wrapper crc32");
    {
        let mut fb_ctx = FunctionBuilderContext::new();
        let mut fb = FunctionBuilder::new(&mut ctx.func, &mut fb_ctx);
        let entry = fb.create_block();
        fb.append_block_params_for_function_params(entry);
        fb.switch_to_block(entry);
        fb.seal_block(entry);
        let callee = module.declare_func_in_func(crc_id, fb.func);
        let p = fb.block_params(entry)[0];
        let l = fb.block_params(entry)[1];
        let zero = cranelift_codegen::ir::InstBuilder::iconst(fb.ins(), types::I64, 0);
        let call = cranelift_codegen::ir::InstBuilder::call(fb.ins(), callee, &[zero, p, l]);
        let res = fb.inst_results(call)[0];
        cranelift_codegen::ir::InstBuilder::return_(fb.ins(), &[res]);
        fb.finalize(target_cfg);
    }
    module.define_function(w_crc, &mut ctx).expect("define jit_call_crc32");
    module.clear_context(&mut ctx);

    // Compile JIT wrapper call_sqlite_ver() -> i32 calling dlopen'd sqlite3_libversion_number().
    ctx.func.signature.returns.push(AbiParam::new(types::I32));
    let w_ver = module
        .declare_function("jit_call_sqlite_ver", Linkage::Export, &ctx.func.signature)
        .expect("declare wrapper ver");
    {
        let mut fb_ctx = FunctionBuilderContext::new();
        let mut fb = FunctionBuilder::new(&mut ctx.func, &mut fb_ctx);
        let entry = fb.create_block();
        fb.switch_to_block(entry);
        fb.seal_block(entry);
        let callee = module.declare_func_in_func(ver_id, fb.func);
        let call = cranelift_codegen::ir::InstBuilder::call(fb.ins(), callee, &[]);
        let res = fb.inst_results(call)[0];
        cranelift_codegen::ir::InstBuilder::return_(fb.ins(), &[res]);
        fb.finalize(target_cfg);
    }
    module.define_function(w_ver, &mut ctx).expect("define jit_call_sqlite_ver");
    module.clear_context(&mut ctx);

    module.finalize_definitions().expect("finalize jit");
    let crc_fn_ptr = module.get_finalized_function(w_crc);
    let ver_fn_ptr = module.get_finalized_function(w_ver);

    // SAFETY: Signatures match the compiled JIT functions above; `zlib` and `sqlite` stay alive.
    let (crc_out, sq_ver) = unsafe {
        let jit_crc: extern "C" fn(*const u8, u32) -> u64 = std::mem::transmute(crc_fn_ptr);
        let jit_ver: extern "C" fn() -> i32 = std::mem::transmute(ver_fn_ptr);
        let vec = b"123456789";
        (jit_crc(vec.as_ptr(), vec.len() as u32), jit_ver())
    };
    assert_eq!(crc_out & 0xffff_ffff, 0xcbf4_3926);
    assert!(sq_ver >= 3_000_000, "unexpected sqlite version {sq_ver}");
    // SAFETY: JIT module finalized and no pointers retained beyond this call.
    unsafe { module.free_memory() };
}
