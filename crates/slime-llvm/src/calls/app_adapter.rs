use std::fmt::Write as _;

use slime_mir::{Module, Type};

use crate::emit::{abi, llvm_type, llvm_type_size_align, CodegenError, CodegenOptions, Target};

/// One zero-arg observer exported by the generated single-owner app host adapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppAdapterObserver {
    /// MIR function name (takes `World` by value or ref and returns a scalar/struct).
    pub mir_fn: String,
    /// Flat exported C/WASM symbol name (e.g. `"slime_app_ship_x"`).
    pub export_name: String,
}

/// Specification for emitting a single-owner static `@world` host adapter directly in LLVM IR.
///
/// Generates zero-boilerplate flat exports matching `AppDescriptor`, `slime_app_release.mjs`,
/// and `slime_window_sdl.c`:
/// - `slime_app_init(i32 seed) -> i32`
/// - `slime_app_step(i32 input_bits, float dt) -> i32`
/// - `slime_app_dispose()`
/// - `slime_app_render_ptr() -> ptr`
/// - `slime_app_render_count() -> i32`
/// - `<observer.export_name>() -> <ret_ty>`
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppAdapterSpec {
    pub init_fn: String,
    pub step_fn: String,
    pub dispose_fn: Option<String>,
    pub render_pack_fn: Option<String>,
    pub render_elem_bytes: u32,
    pub render_capacity: u32,
    pub observers: Vec<AppAdapterObserver>,
}

impl AppAdapterSpec {
    /// Collects all MIR function names required as reachability roots by the adapter.
    pub fn required_mir_fns(&self) -> Vec<&str> {
        let mut names = vec![self.init_fn.as_str(), self.step_fn.as_str()];
        if let Some(ref d) = self.dispose_fn {
            names.push(d.as_str());
        }
        if let Some(ref rp) = self.render_pack_fn {
            names.push(rp.as_str());
        }
        for obs in &self.observers {
            names.push(obs.mir_fn.as_str());
        }
        names
    }

    /// Collects all flat C/WASM export symbols emitted by the adapter.
    pub fn exported_symbols(&self) -> Vec<String> {
        let mut syms = vec![
            "slime_app_init".to_string(),
            "slime_app_step".to_string(),
            "slime_app_dispose".to_string(),
            "slime_app_render_ptr".to_string(),
            "slime_app_render_count".to_string(),
        ];
        for obs in &self.observers {
            if !syms.contains(&obs.export_name) {
                syms.push(obs.export_name.clone());
            }
        }
        syms
    }
}

fn emit_world_arg(
    out: &mut String,
    m: &Module,
    param_ty: &Type,
    world_ty: &Type,
    world_lty: &str,
    options: &CodegenOptions,
) -> String {
    if matches!(param_ty, Type::Ref { .. }) {
        return "ptr @__slime_app_world".to_string();
    }
    if let Some(prefix) = abi::indirect(m, world_ty, options) {
        return format!("{prefix} @__slime_app_world");
    }
    if let Some(cty) = abi::coerced_param(m, world_ty, options) {
        // Stage through a zero-initialized slot so wider coerced types (e.g. SysV
        // `{ <2 x float>, float }`) never over-read the narrower `@__slime_app_world` global.
        let (_, al) = llvm_type_size_align(m, world_ty, options.target);
        let cal = abi::coerced_align(cty, al);
        let _ = writeln!(out, "  %wraw = load {world_lty}, ptr @__slime_app_world, align {al}");
        let _ = writeln!(out, "  %wslot = alloca {cty}, align {cal}");
        let _ = writeln!(out, "  store {cty} zeroinitializer, ptr %wslot, align {cal}");
        let _ = writeln!(out, "  store {world_lty} %wraw, ptr %wslot, align {al}");
        let _ = writeln!(out, "  %wv = load {cty}, ptr %wslot, align {cal}");
        return format!("{cty} %wv");
    }
    let _ = writeln!(out, "  %wv = load {world_lty}, ptr @__slime_app_world");
    format!("{world_lty} %wv")
}

/// Emits the static single-owner app state globals and flat host adapter functions.
pub(crate) fn emit_app_adapter(
    out: &mut String,
    m: &Module,
    spec: &AppAdapterSpec,
    options: &CodegenOptions,
) -> Result<Vec<String>, CodegenError> {
    let target = options.target;
    let uwtable = if target == Target::Native && options.native_triple.contains("windows") {
        " uwtable(sync)"
    } else {
        ""
    };
    let init_f = m
        .func_by_name(&spec.init_fn)
        .ok_or_else(|| CodegenError::new(format!("app_adapter init_fn `{}` not found", spec.init_fn)))?;
    let step_f = m
        .func_by_name(&spec.step_fn)
        .ok_or_else(|| CodegenError::new(format!("app_adapter step_fn `{}` not found", spec.step_fn)))?;

    let world_ty = init_f.ret_ty.clone();
    let world_lty = llvm_type(m, &world_ty);
    if world_lty == "{}" {
        return Err(CodegenError::new(format!(
            "app_adapter init_fn `{}` must return a non-unit World state",
            spec.init_fn
        )));
    }
    if spec.render_elem_bytes == 0 || spec.render_capacity == 0 {
        return Err(CodegenError::new(
            "app_adapter render_elem_bytes and render_capacity must be > 0",
        ));
    }
    let render_buf_bytes = spec
        .render_elem_bytes
        .checked_mul(spec.render_capacity)
        .ok_or_else(|| CodegenError::new("app_adapter render buffer size overflow"))?;

    let _ = writeln!(out, "; --- Generated single-owner AppHost adapter ---");
    let _ = writeln!(
        out,
        "@__slime_app_world = internal global {} zeroinitializer, align 16",
        world_lty
    );
    let _ = writeln!(out, "@__slime_app_initialized = internal global i1 false");
    let _ = writeln!(out, "@__slime_render_count = internal global i32 0");
    let _ = writeln!(
        out,
        "@__slime_render_buf = internal global [{} x i8] zeroinitializer, align 16",
        render_buf_bytes
    );
    let _ = writeln!(out);

    // Helper: internal void @__slime_app_pack_now()
    if let Some(ref rp_name) = spec.render_pack_fn {
        let rp_f = m.func_by_name(rp_name).ok_or_else(|| {
            CodegenError::new(format!("app_adapter render_pack_fn `{}` not found", rp_name))
        })?;
        let rp_params = rp_f.param_locals();
        if rp_params.len() != 2 {
            return Err(CodegenError::new(format!(
                "app_adapter render_pack_fn `{}` must take (world, out_slice)",
                rp_name
            )));
        }
        let slice_len_ty = match target {
            Target::Native => "i64",
            Target::Wasm32 => "i32",
        };
        let slice_lty = match target {
            Target::Native => "{ ptr, i64 }",
            Target::Wasm32 => "{ ptr, i32 }",
        };
        let _ = writeln!(out, "define internal void @__slime_app_pack_now() nounwind{uwtable} {{");
        let _ = writeln!(out, "entry:");
        let _ = writeln!(out, "  %sl = alloca {}, align 8", slice_lty);
        let _ = writeln!(out, "  %sp0 = getelementptr {}, ptr %sl, i32 0, i32 0", slice_lty);
        let _ = writeln!(out, "  store ptr @__slime_render_buf, ptr %sp0");
        let _ = writeln!(out, "  %sp1 = getelementptr {}, ptr %sl, i32 0, i32 1", slice_lty);
        let _ = writeln!(
            out,
            "  store {} {}, ptr %sp1",
            slice_len_ty, spec.render_capacity
        );
        let w_expr = emit_world_arg(out, m, &rp_params[0].ty, &world_ty, &world_lty, options);
        let out_arg = if (matches!(rp_params[1].ty, Type::Ref { .. })
            && !crate::emit::native_slice_ref(&rp_params[1].ty, target))
            || abi::indirect(m, &rp_params[1].ty, options).is_some()
        {
            "ptr %sl".to_string()
        } else {
            let _ = writeln!(out, "  %slv = load {}, ptr %sl", slice_lty);
            format!("{} %slv", slice_lty)
        };
        let rp_ret = llvm_type(m, &rp_f.ret_ty);
        if rp_ret == "{}" {
            let _ = writeln!(out, "  call void @{}({}, {})", rp_name, w_expr, out_arg);
            let _ = writeln!(out, "  store i32 0, ptr @__slime_render_count");
        } else {
            let _ = writeln!(
                out,
                "  %cnt = call {} @{}({}, {})",
                rp_ret, rp_name, w_expr, out_arg
            );
            let cnt_i32 = if rp_ret == "i64" {
                let _ = writeln!(out, "  %cnt32 = trunc i64 %cnt to i32");
                "%cnt32"
            } else {
                "%cnt"
            };
            let _ = writeln!(out, "  store i32 {}, ptr @__slime_render_count", cnt_i32);
        }
        let _ = writeln!(out, "  ret void");
        let _ = writeln!(out, "}}");
        let _ = writeln!(out);
    }

    // 1. slime_app_dispose()
    let _ = writeln!(out, "define void @slime_app_dispose() nounwind{uwtable} {{");
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %init = load i1, ptr @__slime_app_initialized");
    let _ = writeln!(out, "  br i1 %init, label %do_dispose, label %done");
    let _ = writeln!(out, "do_dispose:");
    if let Some(ref disp_name) = spec.dispose_fn {
        let disp_f = m.func_by_name(disp_name).ok_or_else(|| {
            CodegenError::new(format!("app_adapter dispose_fn `{}` not found", disp_name))
        })?;
        let dp = disp_f.param_locals();
        if dp.len() != 1 {
            return Err(CodegenError::new(format!(
                "app_adapter dispose_fn `{}` must take exactly 1 parameter (world)",
                disp_name
            )));
        }
        let w_expr = emit_world_arg(out, m, &dp[0].ty, &world_ty, &world_lty, options);
        let _ = writeln!(out, "  call void @{}({})", disp_name, w_expr);
    }
    let _ = writeln!(
        out,
        "  store {} zeroinitializer, ptr @__slime_app_world",
        world_lty
    );
    let _ = writeln!(out, "  store i32 0, ptr @__slime_render_count");
    let _ = writeln!(out, "  store i1 false, ptr @__slime_app_initialized");
    let _ = writeln!(out, "  br label %done");
    let _ = writeln!(out, "done:");
    let _ = writeln!(out, "  ret void");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out);

    // 2. slime_app_init(i32 %seed) -> i32
    let init_params = init_f.param_locals();
    let _ = writeln!(out, "define i32 @slime_app_init(i32 %seed) nounwind{uwtable} {{");
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  call void @slime_app_dispose()");
    let world_ret_abi = abi::return_abi(m, &world_ty, options);
    let mut init_args = Vec::new();
    if let abi::ReturnAbi::Sret { lty, align } = &world_ret_abi {
        let _ = writeln!(out, "  %wtmp = alloca {lty}, align {align}");
        init_args.push(format!("ptr sret({lty}) align {align} %wtmp"));
    }
    match init_params.len() {
        0 => {}
        1 => {
            let pty = llvm_type(m, &init_params[0].ty);
            let seed_arg = if pty == "i64" {
                let _ = writeln!(out, "  %seed64 = zext i32 %seed to i64");
                "i64 %seed64".to_string()
            } else {
                format!("{} %seed", pty)
            };
            init_args.push(seed_arg);
        }
        _ => {
            return Err(CodegenError::new(format!(
                "app_adapter init_fn `{}` must take 0 or 1 (seed) parameter",
                spec.init_fn
            )));
        }
    }
    match &world_ret_abi {
        abi::ReturnAbi::Sret { lty, align } => {
            let _ = writeln!(out, "  call void @{}({})", spec.init_fn, init_args.join(", "));
            let _ = writeln!(out, "  %w = load {lty}, ptr %wtmp, align {align}");
            let _ = writeln!(out, "  store {world_lty} %w, ptr @__slime_app_world");
        }
        abi::ReturnAbi::Coerced(cty) => {
            let (_, al) = llvm_type_size_align(m, &world_ty, target);
            let cal = abi::coerced_align(cty, al);
            let _ = writeln!(out, "  %wc = call {cty} @{}({})", spec.init_fn, init_args.join(", "));
            let _ = writeln!(out, "  %wslot = alloca {cty}, align {cal}");
            let _ = writeln!(out, "  store {cty} %wc, ptr %wslot, align {cal}");
            let _ = writeln!(out, "  %w = load {world_lty}, ptr %wslot, align {al}");
            let _ = writeln!(out, "  store {world_lty} %w, ptr @__slime_app_world");
        }
        abi::ReturnAbi::Direct => {
            let _ = writeln!(out, "  %w = call {world_lty} @{}({})", spec.init_fn, init_args.join(", "));
            let _ = writeln!(out, "  store {world_lty} %w, ptr @__slime_app_world");
        }
    }
    let _ = writeln!(out, "  store i1 true, ptr @__slime_app_initialized");
    if spec.render_pack_fn.is_some() {
        let _ = writeln!(out, "  call void @__slime_app_pack_now()");
    }
    let _ = writeln!(out, "  ret i32 0");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out);

    // 3. slime_app_step(i32 %input_bits, float %dt) -> i32
    let step_params = step_f.param_locals();
    if step_params.len() != 3 {
        return Err(CodegenError::new(format!(
            "app_adapter step_fn `{}` must take (world, input_bits, dt)",
            spec.step_fn
        )));
    }
    let _ = writeln!(
        out,
        "define i32 @slime_app_step(i32 %input_bits, float %dt) nounwind{uwtable} {{"
    );
    let _ = writeln!(out, "entry:");
    let _ = writeln!(out, "  %init = load i1, ptr @__slime_app_initialized");
    let _ = writeln!(out, "  br i1 %init, label %do_step, label %not_init");
    let _ = writeln!(out, "not_init:");
    let _ = writeln!(out, "  ret i32 -1");
    let _ = writeln!(out, "do_step:");
    let w_expr = emit_world_arg(out, m, &step_params[0].ty, &world_ty, &world_lty, options);
    let step_ret_abi = abi::return_abi(m, &step_f.ret_ty, options);
    let step_ret = llvm_type(m, &step_f.ret_ty);
    match &step_ret_abi {
        abi::ReturnAbi::Sret { lty, align } => {
            let _ = writeln!(out, "  %nwtmp = alloca {lty}, align {align}");
            let _ = writeln!(
                out,
                "  call void @{}(ptr sret({lty}) align {align} %nwtmp, {w_expr}, i32 %input_bits, float %dt)",
                spec.step_fn
            );
            if step_f.ret_ty == world_ty {
                let _ = writeln!(out, "  %nw = load {lty}, ptr %nwtmp, align {align}");
                let _ = writeln!(out, "  store {world_lty} %nw, ptr @__slime_app_world");
            }
        }
        abi::ReturnAbi::Coerced(cty) => {
            let _ = writeln!(
                out,
                "  %nwc = call {cty} @{}({w_expr}, i32 %input_bits, float %dt)",
                spec.step_fn
            );
            if step_f.ret_ty == world_ty {
                let (_, al) = llvm_type_size_align(m, &world_ty, target);
                let cal = abi::coerced_align(cty, al);
                let _ = writeln!(out, "  %nwslot = alloca {cty}, align {cal}");
                let _ = writeln!(out, "  store {cty} %nwc, ptr %nwslot, align {cal}");
                let _ = writeln!(out, "  %nw = load {world_lty}, ptr %nwslot, align {al}");
                let _ = writeln!(out, "  store {world_lty} %nw, ptr @__slime_app_world");
            }
        }
        abi::ReturnAbi::Direct if step_ret == "{}" => {
            let _ = writeln!(
                out,
                "  call void @{}({}, i32 %input_bits, float %dt)",
                spec.step_fn, w_expr
            );
        }
        abi::ReturnAbi::Direct => {
            let _ = writeln!(
                out,
                "  %nw = call {} @{}({}, i32 %input_bits, float %dt)",
                step_ret, spec.step_fn, w_expr
            );
            if step_f.ret_ty == world_ty {
                let _ = writeln!(out, "  store {} %nw, ptr @__slime_app_world", world_lty);
            }
        }
    }
    if spec.render_pack_fn.is_some() {
        let _ = writeln!(out, "  call void @__slime_app_pack_now()");
    }
    let _ = writeln!(out, "  ret i32 0");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out);

    // 4. slime_app_render_ptr() -> ptr  &  slime_app_render_count() -> i32
    let _ = writeln!(out, "define ptr @slime_app_render_ptr() nounwind{uwtable} {{");
    let _ = writeln!(out, "  ret ptr @__slime_render_buf");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out);
    let _ = writeln!(out, "define i32 @slime_app_render_count() nounwind{uwtable} {{");
    let _ = writeln!(out, "  %c = load i32, ptr @__slime_render_count");
    let _ = writeln!(out, "  ret i32 %c");
    let _ = writeln!(out, "}}");
    let _ = writeln!(out);

    // 5. Zero-arg observers.
    for obs in &spec.observers {
        let of = m.func_by_name(&obs.mir_fn).ok_or_else(|| {
            CodegenError::new(format!("app_adapter observer `{}` not found", obs.mir_fn))
        })?;
        let op = of.param_locals();
        if op.len() != 1 {
            return Err(CodegenError::new(format!(
                "app_adapter observer `{}` must take exactly 1 parameter (world)",
                obs.mir_fn
            )));
        }
        let obs_ret_abi = abi::return_abi(m, &of.ret_ty, options);
        let ret_lty = llvm_type(m, &of.ret_ty);
        let ret_hdr = abi::return_header(&obs_ret_abi, &ret_lty);
        let sret_sig = match &obs_ret_abi {
            abi::ReturnAbi::Sret { lty, align } => format!("ptr sret({lty}) align {align} %__sret"),
            _ => String::new(),
        };
        let _ = writeln!(
            out,
            "define {ret_hdr} @{}({sret_sig}) nounwind{uwtable} {{",
            obs.export_name
        );
        let _ = writeln!(out, "entry:");
        let w_expr = emit_world_arg(out, m, &op[0].ty, &world_ty, &world_lty, options);
        if !sret_sig.is_empty() {
            let _ = writeln!(out, "  call void @{}({sret_sig}, {w_expr})", obs.mir_fn);
            let _ = writeln!(out, "  ret void");
        } else if ret_hdr == "void" {
            let _ = writeln!(out, "  call void @{}({})", obs.mir_fn, w_expr);
            let _ = writeln!(out, "  ret void");
        } else {
            let _ = writeln!(out, "  %r = call {ret_hdr} @{}({w_expr})", obs.mir_fn);
            let _ = writeln!(out, "  ret {ret_hdr} %r");
        }
        let _ = writeln!(out, "}}");
        let _ = writeln!(out);
    }

    Ok(spec.exported_symbols())
}
