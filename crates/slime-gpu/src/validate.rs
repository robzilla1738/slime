//! Static `@gpu` subset validation before Naga lowering.
//!
//! Checks:
//! - Non-recursive DAG call graph across all functions reachable from entry points.
//! - Legal types in structs, uniforms, storage buffers, and stage IO.
//! - WebGPU baseline limits (workgroup size, uniform/storage binding counts).
//! - Duplicate `@group`/`@binding` pairs and duplicate `@location(n)` slots.
//! - Stage entry-point contracts (vertex position output, compute unit return + workgroup size).
//! - Cross-stage interface matching (`validate_stage_link(vert, frag)`).

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::error::{GpuError, GpuErrorKind};
use crate::ir::{
    GpuAddressSpace, GpuBuiltin, GpuExpr, GpuFuncId, GpuFunction, GpuIoBinding, GpuMathFn,
    GpuModule, GpuSampleMode, GpuStage, GpuStmt, GpuStructId, GpuTextureKind, GpuType,
};
use crate::layout::{compute_struct_layout, compute_type_layout, referenced_globals_from, LayoutRule};

/// Target GPU capability/limit baseline enforced during validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BackendLimits {
    /// Max `workgroup_size.x` (WebGPU baseline: 256).
    pub max_workgroup_size_x: u32,
    /// Max `workgroup_size.y` (WebGPU baseline: 256).
    pub max_workgroup_size_y: u32,
    /// Max `workgroup_size.z` (WebGPU baseline: 64).
    pub max_workgroup_size_z: u32,
    /// Max total invocations `x * y * z` (WebGPU baseline: 256).
    pub max_workgroup_invocations: u32,
    /// Max `@uniform` buffer bindings per module (WebGPU baseline: 12 per stage).
    pub max_uniform_buffers: usize,
    /// Max `@storage` buffer bindings per module (WebGPU baseline: 8 per stage).
    pub max_storage_buffers: usize,
    /// Max sampled textures visible to one shader stage (WebGPU baseline: 16).
    pub max_sampled_textures: usize,
    /// Max samplers visible to one shader stage (WebGPU baseline: 16).
    pub max_samplers: usize,
    /// Max total workgroup shared memory bytes per compute entry point (WebGPU baseline: 16384).
    pub max_workgroup_storage_bytes: u32,
}

impl Default for BackendLimits {
    fn default() -> Self {
        Self {
            max_workgroup_size_x: 256,
            max_workgroup_size_y: 256,
            max_workgroup_size_z: 64,
            max_workgroup_invocations: 256,
            max_uniform_buffers: 12,
            max_storage_buffers: 8,
            max_sampled_textures: 16,
            max_samplers: 16,
            max_workgroup_storage_bytes: 16_384,
        }
    }
}

/// Validate a [`GpuModule`] against Slime's `@gpu` subset and WebGPU baseline limits.
pub fn validate_gpu_module(module: &GpuModule, limits: &BackendLimits) -> Result<(), GpuError> {
    validate_structs(module)?;
    validate_globals(module, limits)?;
    validate_functions(module, limits)?;
    validate_no_recursion(module)?;
    crate::uniformity::validate_barrier_uniformity(module)?;
    Ok(())
}

fn validate_structs(module: &GpuModule) -> Result<(), GpuError> {
    for (idx, s) in module.structs.iter().enumerate() {
        let sid = GpuStructId(idx as u32);
        let sspan = module.struct_span(sid);
        if !s.is_copy {
            return Err(GpuError::with_context(
                GpuErrorKind::Validation,
                &s.name,
                "GPU struct must be annotated `@copy`",
            )
            .with_span(sspan));
        }
        if s.fields.is_empty() {
            return Err(GpuError::with_context(
                GpuErrorKind::Validation,
                &s.name,
                "GPU struct must have at least one field",
            )
            .with_span(sspan));
        }
        // Check cycles and basic field legality using std430 (permits trailing runtime array).
        let _ = compute_struct_layout(module, sid, LayoutRule::Std430)
            .map_err(|e| if e.span.is_some() { e } else { e.with_span(sspan) })?;
        for f in &s.fields {
            if matches!(f.ty, GpuType::Unit) {
                return Err(GpuError::with_context(
                    GpuErrorKind::Validation,
                    format!("{}.{}", s.name, f.name),
                    "unit type `()` is illegal in GPU structs",
                )
                .with_span(sspan));
            }
        }
    }
    Ok(())
}

fn validate_globals(module: &GpuModule, limits: &BackendLimits) -> Result<(), GpuError> {
    let mut seen_bindings: HashMap<(u32, u32), &str> = HashMap::new();
    for (gi, g) in module.globals.iter().enumerate() {
        let gspan = module.global_span(crate::ir::GpuGlobalId(gi as u32));
        if g.space == GpuAddressSpace::WorkGroup {
            if is_handle_type(&g.ty) || matches!(g.ty, GpuType::Unit) {
                return Err(GpuError::with_context(
                    GpuErrorKind::Validation,
                    &g.name,
                    "`@workgroup_var` cannot hold a resource handle or unit type",
                )
                .with_span(gspan));
            }
            validate_value_type_not_runtime(module, &g.ty, &g.name)
                .map_err(|e| if e.span.is_some() { e } else { e.with_span(gspan) })?;
            let _ = compute_type_layout(module, &g.ty, LayoutRule::Std430)
                .map_err(|e| if e.span.is_some() { e } else { e.with_span(gspan) })?;
            continue;
        }
        if let Some(prev) = seen_bindings.insert((g.group, g.binding), g.name.as_str()) {
            return Err(GpuError::with_context(
                GpuErrorKind::Validation,
                &g.name,
                format!("duplicate @group({}) @binding({}) conflicts with `{prev}`", g.group, g.binding),
            )
            .with_span(gspan));
        }
        if g.space == GpuAddressSpace::Handle {
            if !matches!(g.ty, GpuType::Texture(_) | GpuType::Sampler { .. }) {
                return Err(GpuError::with_context(
                    GpuErrorKind::Validation,
                    &g.name,
                    "handle binding must be a texture or a sampler",
                )
                .with_span(gspan));
            }
            continue;
        }
        match g.space {
            GpuAddressSpace::Uniform => {
                if matches!(g.ty, GpuType::RuntimeArray { .. }) {
                    return Err(GpuError::with_context(
                        GpuErrorKind::Validation,
                        &g.name,
                        "runtime-sized array `[T]` is illegal in `@uniform` buffer",
                    )
                    .with_span(gspan));
                }
                let _ = compute_type_layout(module, &g.ty, LayoutRule::Std140)
                    .map_err(|e| if e.span.is_some() { e } else { e.with_span(gspan) })?;
            }
            GpuAddressSpace::Handle | GpuAddressSpace::WorkGroup => {}
            GpuAddressSpace::StorageRead | GpuAddressSpace::StorageReadWrite => {
                let _ = compute_type_layout(module, &g.ty, LayoutRule::Std430)
                    .map_err(|e| if e.span.is_some() { e } else { e.with_span(gspan) })?;
            }
        }
    }

    for (index, function) in module.functions.iter().enumerate().filter(|(_, f)| f.stage.is_some()) {
        let fspan = module.func_span(GpuFuncId(index as u32));
        let mut counts = [0usize; 4];
        let mut workgroup_bytes = 0u64;
        for gid in referenced_globals_from(module, vec![GpuFuncId(index as u32)]) {
            let Some(g) = module.globals.get(gid.0 as usize) else { continue };
            if g.space == GpuAddressSpace::WorkGroup {
                if function.stage != Some(GpuStage::Compute) {
                    return Err(GpuError::with_context(
                        GpuErrorKind::Validation,
                        &function.name,
                        format!("`@workgroup_var` `{}` is only valid in `@gpu(compute)` shaders", g.name),
                    )
                    .with_span(fspan));
                }
                let tl = compute_type_layout(module, &g.ty, LayoutRule::Std430)
                    .map_err(|e| if e.span.is_some() { e } else { e.with_span(module.global_span(gid).or(fspan)) })?;
                workgroup_bytes += u64::from(tl.size.unwrap_or(0));
                continue;
            }
            let bucket = match g.space {
                GpuAddressSpace::Uniform => 0,
                GpuAddressSpace::StorageRead | GpuAddressSpace::StorageReadWrite => 1,
                GpuAddressSpace::Handle if matches!(g.ty, GpuType::Texture(_)) => 2,
                GpuAddressSpace::Handle => 3,
                GpuAddressSpace::WorkGroup => unreachable!(),
            };
            counts[bucket] += 1;
        }
        if workgroup_bytes > u64::from(limits.max_workgroup_storage_bytes) {
            return Err(GpuError::with_context(
                GpuErrorKind::Validation,
                &function.name,
                format!(
                    "workgroup shared memory uses {workgroup_bytes} bytes, exceeding limit {}",
                    limits.max_workgroup_storage_bytes
                ),
            )
            .with_span(fspan));
        }
        for (count, limit, kind) in [
            (counts[0], limits.max_uniform_buffers, "uniform buffers"),
            (counts[1], limits.max_storage_buffers, "storage buffers"),
            (counts[2], limits.max_sampled_textures, "textures"),
            (counts[3], limits.max_samplers, "samplers"),
        ] {
            if count > limit {
                return Err(GpuError::with_context(
                    GpuErrorKind::Validation,
                    &function.name,
                    format!("shader `{}` uses {count} {kind}, exceeding per-entry limit {limit}", function.name),
                )
                .with_span(fspan));
            }
        }
    }
    Ok(())
}

fn validate_value_type_not_runtime(
    module: &GpuModule,
    ty: &GpuType,
    ctx: &str,
) -> Result<(), GpuError> {
    match ty {
        GpuType::RuntimeArray { .. } => Err(GpuError::with_context(
            GpuErrorKind::Validation,
            ctx,
            "runtime-sized array `[T]` cannot be passed by value or stored in locals",
        )),
        GpuType::Array { elem, len } => {
            if *len == 0 {
                return Err(GpuError::with_context(
                    GpuErrorKind::Validation,
                    ctx,
                    "fixed array length must be >= 1",
                ));
            }
            validate_value_type_not_runtime(module, elem, ctx)
        }
        GpuType::Struct(sid) => {
            if let Some(s) = module.structs.get(sid.0 as usize) {
                for f in &s.fields {
                    validate_value_type_not_runtime(module, &f.ty, ctx)?;
                }
            } else {
                return Err(GpuError::with_context(
                    GpuErrorKind::Validation,
                    ctx,
                    format!("unknown struct id {}", sid.0),
                ));
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn validate_io_locations(
    module: &GpuModule,
    items: &[(String, &GpuType, Option<GpuIoBinding>)],
    ctx: &str,
    require_position: bool,
) -> Result<(), GpuError> {
    let mut locations: HashSet<u32> = HashSet::new();
    let mut builtins: HashSet<GpuBuiltin> = HashSet::new();
    let mut saw_position = false;

    for (name, ty, binding) in items {
        validate_value_type_not_runtime(module, ty, ctx)?;
        match (ty, binding) {
            (GpuType::Struct(sid), None) => {
                let s = module.structs.get(sid.0 as usize).ok_or_else(|| {
                    GpuError::with_context(
                        GpuErrorKind::Validation,
                        ctx,
                        format!("unknown struct id {}", sid.0),
                    )
                })?;
                for f in &s.fields {
                    let b = f.binding.ok_or_else(|| {
                        GpuError::with_context(
                            GpuErrorKind::Validation,
                            ctx,
                            format!(
                                "stage IO struct `{}` field `{}` must have `@location` or `@builtin`",
                                s.name, f.name
                            ),
                        )
                    })?;
                    check_single_binding(
                        ctx,
                        &format!("{}.{}", s.name, f.name),
                        &f.ty,
                        b,
                        &mut locations,
                        &mut builtins,
                        &mut saw_position,
                    )?;
                }
            }
            (_, Some(b)) => {
                check_single_binding(
                    ctx,
                    name,
                    ty,
                    *b,
                    &mut locations,
                    &mut builtins,
                    &mut saw_position,
                )?;
            }
            (GpuType::Unit, None) => {}
            (_, None) => {
                return Err(GpuError::with_context(
                    GpuErrorKind::Validation,
                    ctx,
                    format!("stage IO item `{name}` must have `@location` or `@builtin`"),
                ));
            }
        }
    }

    if require_position && !saw_position {
        return Err(GpuError::with_context(
            GpuErrorKind::Validation,
            ctx,
            "vertex entry point output must include `@builtin(position) vec4`",
        ));
    }
    Ok(())
}

fn check_single_binding(
    ctx: &str,
    name: &str,
    ty: &GpuType,
    binding: GpuIoBinding,
    locations: &mut HashSet<u32>,
    builtins: &mut HashSet<GpuBuiltin>,
    saw_position: &mut bool,
) -> Result<(), GpuError> {
    match binding {
        GpuIoBinding::Location(loc) => {
            if !locations.insert(loc) {
                return Err(GpuError::with_context(
                    GpuErrorKind::Validation,
                    ctx,
                    format!("duplicate `@location({loc})` on `{name}`"),
                ));
            }
            if matches!(
                ty,
                GpuType::Unit
                    | GpuType::Matrix { .. }
                    | GpuType::Array { .. }
                    | GpuType::Texture(_)
                    | GpuType::Sampler { .. }
            ) {
                return Err(GpuError::with_context(
                    GpuErrorKind::Validation,
                    ctx,
                    format!("type `{ty:?}` on `{name}` is not a valid `@location` IO type"),
                ));
            }
        }
        GpuIoBinding::Builtin(b) => {
            if !builtins.insert(b) {
                return Err(GpuError::with_context(
                    GpuErrorKind::Validation,
                    ctx,
                    format!("duplicate `@builtin({b:?})` on `{name}`"),
                ));
            }
            if b == GpuBuiltin::Position {
                if *ty != GpuType::vec4() {
                    return Err(GpuError::with_context(
                        GpuErrorKind::Validation,
                        ctx,
                        "`@builtin(position)` must have type `vec4`",
                    ));
                }
                *saw_position = true;
            }
        }
    }
    Ok(())
}

fn is_handle_type(ty: &GpuType) -> bool {
    matches!(ty, GpuType::Texture(_) | GpuType::Sampler { .. })
}

const STAGE_VERTEX: u8 = 1;
const STAGE_FRAGMENT: u8 = 2;
const STAGE_COMPUTE: u8 = 4;

fn compute_stage_reachability(module: &GpuModule) -> Vec<u8> {
    let mut masks = vec![0u8; module.functions.len()];
    let mut stack = Vec::new();
    for (i, func) in module.functions.iter().enumerate() {
        let bit = match func.stage {
            Some(GpuStage::Vertex) => STAGE_VERTEX,
            Some(GpuStage::Fragment) => STAGE_FRAGMENT,
            Some(GpuStage::Compute) => STAGE_COMPUTE,
            None => continue,
        };
        masks[i] |= bit;
        stack.push((i, bit));
    }
    let mut callees = Vec::new();
    while let Some((idx, bit)) = stack.pop() {
        callees.clear();
        direct_callees_stmts(&module.functions[idx].body, &mut callees);
        for callee in &callees {
            let cidx = callee.0 as usize;
            if let Some(slot) = masks.get_mut(cidx) {
                if (*slot & bit) == 0 {
                    *slot |= bit;
                    stack.push((cidx, bit));
                }
            }
        }
    }
    masks
}

fn non_fragment_stage_label(stage_mask: u8) -> Option<&'static str> {
    if (stage_mask & STAGE_VERTEX) != 0 {
        Some("vertex")
    } else if (stage_mask & STAGE_COMPUTE) != 0 {
        Some("compute")
    } else {
        None
    }
}

fn validate_functions(module: &GpuModule, limits: &BackendLimits) -> Result<(), GpuError> {
    let stage_masks = compute_stage_reachability(module);
    let mut entry_names = HashSet::new();
    for (idx, func) in module.functions.iter().enumerate() {
        let fspan = module.func_span(GpuFuncId(idx as u32));
        validate_single_function(module, limits, func, stage_masks[idx])
            .map_err(|e| if e.span.is_some() { e } else { e.with_span(fspan) })?;
        if func.stage.is_some() && !entry_names.insert(func.name.as_str()) {
            return Err(GpuError::with_context(
                GpuErrorKind::Validation,
                &func.name,
                "duplicate shader entry point name",
            )
            .with_span(fspan));
        }
    }
    Ok(())
}

fn validate_single_function(
    module: &GpuModule,
    limits: &BackendLimits,
    func: &GpuFunction,
    stage_mask: u8,
) -> Result<(), GpuError> {
        for p in &func.params {
            if matches!(p.ty, GpuType::Unit) {
                return Err(GpuError::with_context(
                    GpuErrorKind::Validation,
                    &func.name,
                    format!("parameter `{}` cannot have unit type `()`", p.name),
                ));
            }
            if p.mutable && is_handle_type(&p.ty) {
                return Err(GpuError::with_context(
                    GpuErrorKind::Validation,
                    &func.name,
                    format!("resource handle parameter `{}` cannot be mutable", p.name),
                ));
            }
            validate_value_type_not_runtime(module, &p.ty, &func.name)?;
        }
        if is_handle_type(&func.ret.ty) {
            return Err(GpuError::with_context(
                GpuErrorKind::Validation,
                &func.name,
                "resource handle cannot be returned from a shader function",
            ));
        }
        validate_value_type_not_runtime(module, &func.ret.ty, &func.name)?;

        match func.stage {
            None => {
                if func.workgroup_size.is_some() {
                    return Err(GpuError::with_context(
                        GpuErrorKind::Validation,
                        &func.name,
                        "`@workgroup_size` is only valid on `@gpu(compute)` entry points",
                    ));
                }
            }
            Some(GpuStage::Vertex) => {
                let inputs: Vec<_> = func
                    .params
                    .iter()
                    .map(|p| (p.name.clone(), &p.ty, p.binding))
                    .collect();
                validate_io_locations(module, &inputs, &func.name, false)?;
                let outputs = vec![("return".to_string(), &func.ret.ty, func.ret.binding)];
                validate_io_locations(module, &outputs, &func.name, true)?;
            }
            Some(GpuStage::Fragment) => {
                let inputs: Vec<_> = func
                    .params
                    .iter()
                    .map(|p| (p.name.clone(), &p.ty, p.binding))
                    .collect();
                validate_io_locations(module, &inputs, &func.name, false)?;
                if func.ret.ty != GpuType::Unit {
                    let outputs = vec![("return".to_string(), &func.ret.ty, func.ret.binding)];
                    validate_io_locations(module, &outputs, &func.name, false)?;
                }
            }
            Some(GpuStage::Compute) => {
                if func.ret.ty != GpuType::Unit {
                    return Err(GpuError::with_context(
                        GpuErrorKind::Validation,
                        &func.name,
                        "`@gpu(compute)` entry point must return `()`",
                    ));
                }
                let wg = func.workgroup_size.ok_or_else(|| {
                    GpuError::with_context(
                        GpuErrorKind::Validation,
                        &func.name,
                        "`@gpu(compute)` entry point requires `@workgroup_size(x, y, z)`",
                    )
                })?;
                if wg[0] == 0 || wg[1] == 0 || wg[2] == 0 {
                    return Err(GpuError::with_context(
                        GpuErrorKind::Validation,
                        &func.name,
                        "`@workgroup_size` dimensions must be >= 1",
                    ));
                }
                let total = u64::from(wg[0]) * u64::from(wg[1]) * u64::from(wg[2]);
                if wg[0] > limits.max_workgroup_size_x
                    || wg[1] > limits.max_workgroup_size_y
                    || wg[2] > limits.max_workgroup_size_z
                    || total > u64::from(limits.max_workgroup_invocations)
                {
                    return Err(GpuError::with_context(
                        GpuErrorKind::Validation,
                        &func.name,
                        format!(
                            "`@workgroup_size({}, {}, {})` ({total} invocations) exceeds limits ({}, {}, {}, max {})",
                            wg[0],
                            wg[1],
                            wg[2],
                            limits.max_workgroup_size_x,
                            limits.max_workgroup_size_y,
                            limits.max_workgroup_size_z,
                            limits.max_workgroup_invocations
                        ),
                    ));
                }
                let inputs: Vec<_> = func
                    .params
                    .iter()
                    .map(|p| (p.name.clone(), &p.ty, p.binding))
                    .collect();
                for (name, _, binding) in inputs {
                    if !matches!(binding, Some(GpuIoBinding::Builtin(_))) {
                        return Err(GpuError::with_context(
                            GpuErrorKind::Validation,
                            &func.name,
                            format!(
                                "compute parameter `{name}` must be a `@builtin(...)` (buffers are bound as globals)"
                            ),
                        ));
                    }
                }
            }
        }

        validate_stmts(module, func, &func.body, stage_mask)?;
        Ok(())
}

fn validate_stmts(
    module: &GpuModule,
    func: &GpuFunction,
    stmts: &[GpuStmt],
    stage_mask: u8,
) -> Result<(), GpuError> {
    for stmt in stmts {
        match stmt {
            GpuStmt::Let { ty, init, .. } => {
                if is_handle_type(ty) {
                    return Err(GpuError::with_context(
                        GpuErrorKind::Validation,
                        &func.name,
                        "resource handle cannot be stored in a local variable",
                    ));
                }
                validate_value_type_not_runtime(module, ty, &func.name)?;
                validate_expr(module, func, init, stage_mask)?;
            }
            GpuStmt::Assign { target, value } => {
                if let crate::ir::GpuPlaceRoot::Global(gid) = target.root {
                    let g = module.globals.get(gid.0 as usize).ok_or_else(|| {
                        GpuError::with_context(
                            GpuErrorKind::Validation,
                            &func.name,
                            format!("unknown global id {}", gid.0),
                        )
                    })?;
                    if !matches!(g.space, GpuAddressSpace::StorageReadWrite | GpuAddressSpace::WorkGroup) {
                        return Err(GpuError::with_context(
                            GpuErrorKind::Validation,
                            &func.name,
                            format!(
                                "cannot assign to read-only binding `{}` ({:?})",
                                g.name, g.space
                            ),
                        ));
                    }
                }
                for proj in &target.projections {
                    if let crate::ir::GpuPlaceProj::Index(idx) = proj {
                        validate_expr(module, func, idx, stage_mask)?;
                    }
                }
                validate_expr(module, func, value, stage_mask)?;
            }
            GpuStmt::If {
                cond,
                then_body,
                else_body,
            } => {
                validate_expr(module, func, cond, stage_mask)?;
                validate_stmts(module, func, then_body, stage_mask)?;
                validate_stmts(module, func, else_body, stage_mask)?;
            }
            GpuStmt::Loop { body, continuing } => {
                validate_stmts(module, func, body, stage_mask)?;
                validate_stmts(module, func, continuing, stage_mask)?;
            }
            GpuStmt::For {
                init,
                cond,
                step,
                body,
            } => {
                if let Some(i) = init {
                    validate_stmts(module, func, std::slice::from_ref(i.as_ref()), stage_mask)?;
                }
                validate_expr(module, func, cond, stage_mask)?;
                if let Some(s) = step {
                    validate_stmts(module, func, std::slice::from_ref(s.as_ref()), stage_mask)?;
                }
                validate_stmts(module, func, body, stage_mask)?;
            }
            GpuStmt::Barrier { span, .. } => {
                if (stage_mask & (STAGE_VERTEX | STAGE_FRAGMENT)) != 0 {
                    let stage = if (stage_mask & STAGE_VERTEX) != 0 { "vertex" } else { "fragment" };
                    return Err(GpuError::with_context(
                        GpuErrorKind::Validation,
                        &func.name,
                        format!("barrier is only valid in `@gpu(compute)` shaders (reachable from {stage})"),
                    )
                    .with_span(*span));
                }
            }
            GpuStmt::Expr(GpuExpr::Barrier(_)) => {
                if (stage_mask & (STAGE_VERTEX | STAGE_FRAGMENT)) != 0 {
                    let stage = if (stage_mask & STAGE_VERTEX) != 0 { "vertex" } else { "fragment" };
                    return Err(GpuError::with_context(
                        GpuErrorKind::Validation,
                        &func.name,
                        format!("barrier is only valid in `@gpu(compute)` shaders (reachable from {stage})"),
                    ));
                }
            }
            GpuStmt::Return(Some(expr)) | GpuStmt::Expr(expr) => {
                validate_expr(module, func, expr, stage_mask)?;
            }
            GpuStmt::Discard => {
                if let Some(stage) = non_fragment_stage_label(stage_mask) {
                    return Err(GpuError::with_context(
                        GpuErrorKind::Validation,
                        &func.name,
                        format!("`discard` is only valid in fragment shaders (reachable from {stage})"),
                    ));
                }
            }
            GpuStmt::Return(None) | GpuStmt::Break | GpuStmt::Continue => {}
        }
    }
    Ok(())
}

fn validate_expr(
    module: &GpuModule,
    func: &GpuFunction,
    expr: &GpuExpr,
    stage_mask: u8,
) -> Result<(), GpuError> {
    match expr {
        GpuExpr::Call { func: callee, args } => {
            let target = module.functions.get(callee.0 as usize).ok_or_else(|| {
                GpuError::with_context(
                    GpuErrorKind::Validation,
                    &func.name,
                    format!("call to unknown function id {}", callee.0),
                )
            })?;
            if target.stage.is_some() {
                return Err(GpuError::with_context(
                    GpuErrorKind::Validation,
                    &func.name,
                    format!("cannot call `@gpu` entry point `{}` as a helper", target.name),
                ));
            }
            for a in args {
                validate_expr(module, func, a, stage_mask)?;
            }
        }
        GpuExpr::Swizzle { base, components } => {
            if components.is_empty() || components.len() > 4 {
                return Err(GpuError::with_context(
                    GpuErrorKind::Validation,
                    &func.name,
                    format!("swizzle must have 1..=4 components, got {}", components.len()),
                ));
            }
            if components.iter().any(|&c| c > 3) {
                return Err(GpuError::with_context(
                    GpuErrorKind::Validation,
                    &func.name,
                    "swizzle component index out of range (0..=3)",
                ));
            }
            validate_expr(module, func, base, stage_mask)?;
        }
        GpuExpr::Math { func: math_fn, args } => {
            if matches!(
                math_fn,
                GpuMathFn::Dpdx | GpuMathFn::Dpdy | GpuMathFn::Fwidth
            ) {
                if let Some(stage) = non_fragment_stage_label(stage_mask) {
                    return Err(GpuError::with_context(
                        GpuErrorKind::Validation,
                        &func.name,
                        format!(
                            "derivative `{math_fn:?}` is only valid in fragment shaders (reachable from {stage})"
                        ),
                    ));
                }
            }
            for a in args {
                validate_expr(module, func, a, stage_mask)?;
            }
        }
        GpuExpr::VectorCompose { args, .. }
        | GpuExpr::ArrayCompose { args, .. }
        | GpuExpr::StructCompose { args, .. } => {
            for a in args {
                validate_expr(module, func, a, stage_mask)?;
            }
        }
        GpuExpr::Sample { texture, sampler, mode, args } => {
            if *mode == GpuSampleMode::Auto {
                if let Some(stage) = non_fragment_stage_label(stage_mask) {
                    return Err(GpuError::with_context(
                        GpuErrorKind::Validation,
                        &func.name,
                        format!(
                            "implicit-derivative `sample` is only valid in fragment shaders (reachable from {stage}); use `sample_level` or `sample_grad`"
                        ),
                    ));
                }
            }
            let kind = match resource_handle_type(module, func, texture)? {
                GpuType::Texture(kind) => kind,
                _ => return Err(GpuError::with_context(GpuErrorKind::Validation, &func.name,
                    "texture sample requires a texture handle")),
            };
            let comparison = match resource_handle_type(module, func, sampler)? {
                GpuType::Sampler { comparison } => comparison,
                _ => return Err(GpuError::with_context(GpuErrorKind::Validation, &func.name,
                    "texture sample requires a sampler handle")),
            };
            let expected = match mode {
                GpuSampleMode::Auto => 1,
                GpuSampleMode::Level | GpuSampleMode::Compare => 2,
                GpuSampleMode::Gradient => 3,
            };
            if args.len() != expected {
                return Err(GpuError::with_context(GpuErrorKind::Validation, &func.name,
                    format!("texture sample expects {expected} argument(s), got {}", args.len())));
            }
            if (*mode == GpuSampleMode::Compare) != comparison
                || (*mode == GpuSampleMode::Compare) != (kind == GpuTextureKind::Depth2d)
            {
                return Err(GpuError::with_context(GpuErrorKind::Validation, &func.name,
                    "depth comparison requires a depth texture and comparison sampler; color sampling requires a regular sampler"));
            }
            for a in args { validate_expr(module, func, a, stage_mask)?; }
        }
        GpuExpr::Load { texture, coord, level } => {
            if !matches!(resource_handle_type(module, func, texture)?, GpuType::Texture(GpuTextureKind::Float2d | GpuTextureKind::Depth2d)) {
                return Err(GpuError::with_context(GpuErrorKind::Validation, &func.name,
                    "texture load requires a 2D texture handle"));
            }
            validate_expr(module, func, coord, stage_mask)?;
            validate_expr(module, func, level, stage_mask)?;
        }
        GpuExpr::IfElse { cond, then_body, then_value, else_body, else_value, .. } => {
            validate_expr(module, func, cond, stage_mask)?;
            validate_stmts(module, func, then_body, stage_mask)?;
            validate_expr(module, func, then_value, stage_mask)?;
            validate_stmts(module, func, else_body, stage_mask)?;
            validate_expr(module, func, else_value, stage_mask)?;
        }
        GpuExpr::MatrixCompose { columns, .. } => {
            for c in columns {
                validate_expr(module, func, c, stage_mask)?;
            }
        }
        GpuExpr::Field { base, .. }
        | GpuExpr::Unary { expr: base, .. }
        | GpuExpr::Cast { expr: base, .. } => validate_expr(module, func, base, stage_mask)?,
        GpuExpr::Index { base, index } => {
            validate_expr(module, func, base, stage_mask)?;
            validate_expr(module, func, index, stage_mask)?;
        }
        GpuExpr::Binary { lhs, rhs, .. } => {
            validate_expr(module, func, lhs, stage_mask)?;
            validate_expr(module, func, rhs, stage_mask)?;
        }
        GpuExpr::Select {
            cond,
            then_val,
            else_val,
        } => {
            validate_expr(module, func, cond, stage_mask)?;
            validate_expr(module, func, then_val, stage_mask)?;
            validate_expr(module, func, else_val, stage_mask)?;
        }
        GpuExpr::Barrier(_) => {
            return Err(GpuError::with_context(
                GpuErrorKind::Validation,
                &func.name,
                "barrier cannot be used as a value expression",
            ));
        }
        GpuExpr::Literal(_)
        | GpuExpr::Param(_)
        | GpuExpr::Local(_)
        | GpuExpr::Global(_)
        | GpuExpr::Const(_) => {}
    }
    Ok(())
}

fn resource_handle_type(module: &GpuModule, func: &GpuFunction, expr: &GpuExpr) -> Result<GpuType, GpuError> {
    let invalid = || GpuError::with_context(GpuErrorKind::Validation, &func.name,
        "resource handle must be a shader binding or forwarded parameter");
    match expr {
        GpuExpr::Global(gid) => {
            let g = module.globals.get(gid.0 as usize).ok_or_else(invalid)?;
            if g.space != GpuAddressSpace::Handle { return Err(invalid()); }
            Ok(g.ty.clone())
        }
        GpuExpr::Param(index) => func.params.get(*index as usize).map(|p| p.ty.clone()).ok_or_else(invalid),
        _ => Err(invalid()),
    }
}

fn direct_callees_expr(expr: &GpuExpr, out: &mut Vec<GpuFuncId>) {
    match expr {
        GpuExpr::Call { func, args } => {
            out.push(*func);
            for a in args {
                direct_callees_expr(a, out);
            }
        }
        GpuExpr::VectorCompose { args, .. }
        | GpuExpr::ArrayCompose { args, .. }
        | GpuExpr::StructCompose { args, .. }
        | GpuExpr::Math { args, .. }
        | GpuExpr::Sample { args, .. } => {
            for a in args {
                direct_callees_expr(a, out);
            }
        }
        GpuExpr::Load { texture, coord, level } => {
            direct_callees_expr(texture, out);
            direct_callees_expr(coord, out);
            direct_callees_expr(level, out);
        }
            GpuExpr::IfElse { cond, then_body, then_value, else_body, else_value, .. } => {
            direct_callees_expr(cond, out);
            direct_callees_stmts(then_body, out);
            direct_callees_expr(then_value, out);
            direct_callees_stmts(else_body, out);
            direct_callees_expr(else_value, out);
        }
        GpuExpr::MatrixCompose { columns, .. } => {
            for c in columns {
                direct_callees_expr(c, out);
            }
        }
        GpuExpr::Field { base, .. }
        | GpuExpr::Swizzle { base, .. }
        | GpuExpr::Unary { expr: base, .. }
        | GpuExpr::Cast { expr: base, .. } => direct_callees_expr(base, out),
        GpuExpr::Index { base, index } => {
            direct_callees_expr(base, out);
            direct_callees_expr(index, out);
        }
        GpuExpr::Binary { lhs, rhs, .. } => {
            direct_callees_expr(lhs, out);
            direct_callees_expr(rhs, out);
        }
        GpuExpr::Select {
            cond,
            then_val,
            else_val,
        } => {
            direct_callees_expr(cond, out);
            direct_callees_expr(then_val, out);
            direct_callees_expr(else_val, out);
        }
        GpuExpr::Literal(_)
        | GpuExpr::Param(_)
        | GpuExpr::Local(_)
        | GpuExpr::Global(_)
        | GpuExpr::Const(_)
        | GpuExpr::Barrier(_) => {}
    }
}

fn direct_callees_stmts(stmts: &[GpuStmt], out: &mut Vec<GpuFuncId>) {
    for stmt in stmts {
        match stmt {
            GpuStmt::Let { init, .. } => direct_callees_expr(init, out),
            GpuStmt::Assign { target, value } => {
                for proj in &target.projections {
                    if let crate::ir::GpuPlaceProj::Index(idx) = proj {
                        direct_callees_expr(idx, out);
                    }
                }
                direct_callees_expr(value, out);
            }
            GpuStmt::If {
                cond,
                then_body,
                else_body,
            } => {
                direct_callees_expr(cond, out);
                direct_callees_stmts(then_body, out);
                direct_callees_stmts(else_body, out);
            }
            GpuStmt::Loop { body, continuing } => {
                direct_callees_stmts(body, out);
                direct_callees_stmts(continuing, out);
            }
            GpuStmt::For {
                init,
                cond,
                step,
                body,
            } => {
                if let Some(i) = init {
                    direct_callees_stmts(std::slice::from_ref(i.as_ref()), out);
                }
                direct_callees_expr(cond, out);
                if let Some(s) = step {
                    direct_callees_stmts(std::slice::from_ref(s.as_ref()), out);
                }
                direct_callees_stmts(body, out);
            }
            GpuStmt::Return(Some(expr)) | GpuStmt::Expr(expr) => direct_callees_expr(expr, out),
            GpuStmt::Return(None)
            | GpuStmt::Break
            | GpuStmt::Continue
            | GpuStmt::Discard
            | GpuStmt::Barrier { .. } => {}
        }
    }
}

fn validate_no_recursion(module: &GpuModule) -> Result<(), GpuError> {
    // 0 = unvisited, 1 = visiting, 2 = done
    let mut state = vec![0u8; module.functions.len()];
    for i in 0..module.functions.len() {
        if state[i] == 0 {
            dfs_cycle(module, GpuFuncId(i as u32), &mut state)?;
        }
    }
    Ok(())
}

fn dfs_cycle(module: &GpuModule, fid: GpuFuncId, state: &mut [u8]) -> Result<(), GpuError> {
    let idx = fid.0 as usize;
    state[idx] = 1;
    let mut callees = Vec::new();
    direct_callees_stmts(&module.functions[idx].body, &mut callees);
    for callee in callees {
        let cidx = callee.0 as usize;
        if cidx >= module.functions.len() {
            continue;
        }
        if state[cidx] == 1 {
            return Err(GpuError::with_context(
                GpuErrorKind::Validation,
                &module.functions[idx].name,
                format!(
                    "recursion is forbidden in `@gpu` shaders (cycle involving `{}`)",
                    module.functions[cidx].name
                ),
            )
            .with_span(module.func_span(fid)));
        }
        if state[cidx] == 0 {
            dfs_cycle(module, callee, state)?;
        }
    }
    state[idx] = 2;
    Ok(())
}

fn collect_stage_locations(
    module: &GpuModule,
    items: &[(&GpuType, Option<GpuIoBinding>)],
) -> Result<BTreeMap<u32, GpuType>, GpuError> {
    let mut map = BTreeMap::new();
    for (ty, binding) in items {
        match (ty, binding) {
            (GpuType::Struct(sid), None) => {
                let s = module.structs.get(sid.0 as usize).ok_or_else(|| {
                    GpuError::new(
                        GpuErrorKind::Validation,
                        format!("unknown struct id {}", sid.0),
                    )
                })?;
                for f in &s.fields {
                    if let Some(GpuIoBinding::Location(loc)) = f.binding {
                        map.insert(loc, f.ty.clone());
                    }
                }
            }
            (_, Some(GpuIoBinding::Location(loc))) => {
                map.insert(*loc, (*ty).clone());
            }
            _ => {}
        }
    }
    Ok(map)
}

/// Statically verify that a vertex shader's output `@location(n)` types match
/// a fragment shader's input `@location(n)` types exactly.
pub fn validate_stage_link(
    module: &GpuModule,
    vert_id: GpuFuncId,
    frag_id: GpuFuncId,
) -> Result<(), GpuError> {
    let vert = module
        .functions
        .get(vert_id.0 as usize)
        .ok_or_else(|| GpuError::new(GpuErrorKind::Validation, "invalid vertex function id"))?;
    let frag = module
        .functions
        .get(frag_id.0 as usize)
        .ok_or_else(|| GpuError::new(GpuErrorKind::Validation, "invalid fragment function id"))?;

    if vert.stage != Some(GpuStage::Vertex) {
        return Err(GpuError::with_context(
            GpuErrorKind::Validation,
            &vert.name,
            "expected `@gpu(vertex)` entry point",
        )
        .with_span(module.func_span(vert_id)));
    }
    if frag.stage != Some(GpuStage::Fragment) {
        return Err(GpuError::with_context(
            GpuErrorKind::Validation,
            &frag.name,
            "expected `@gpu(fragment)` entry point",
        )
        .with_span(module.func_span(frag_id)));
    }

    let vert_outs = collect_stage_locations(module, &[(&vert.ret.ty, vert.ret.binding)])
        .map_err(|e| if e.span.is_some() { e } else { e.with_span(module.func_span(vert_id)) })?;
    let frag_in_items: Vec<_> = frag.params.iter().map(|p| (&p.ty, p.binding)).collect();
    let frag_ins = collect_stage_locations(module, &frag_in_items)
        .map_err(|e| if e.span.is_some() { e } else { e.with_span(module.func_span(frag_id)) })?;

    for (loc, frag_ty) in &frag_ins {
        match vert_outs.get(loc) {
            None => {
                return Err(GpuError::with_context(
                    GpuErrorKind::Validation,
                    format!("{} -> {}", vert.name, frag.name),
                    format!(
                        "fragment expects `@location({loc})` ({frag_ty:?}), missing from vertex output"
                    ),
                )
                .with_span(module.func_span(frag_id)));
            }
            Some(vert_ty) if vert_ty != frag_ty => {
                return Err(GpuError::with_context(
                    GpuErrorKind::Validation,
                    format!("{} -> {}", vert.name, frag.name),
                    format!(
                        "stage type mismatch at `@location({loc})`: vertex outputs {vert_ty:?}, fragment expects {frag_ty:?}"
                    ),
                )
                .with_span(module.func_span(frag_id)));
            }
            Some(_) => {}
        }
    }
    Ok(())
}
