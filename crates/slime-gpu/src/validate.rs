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
    /// Max `@uniform` buffer bindings per entry point (WebGPU baseline: 12 per stage).
    pub max_uniform_buffers: usize,
    /// Max `@storage` buffer bindings per entry point (WebGPU baseline: 8 per stage).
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

/// Validate structural, type, binding, limit, and uniformity rules without running
/// the static compute data-race prover (intended for dynamic race-checking oracles).
pub fn validate_gpu_module_structural(
    module: &GpuModule,
    limits: &BackendLimits,
) -> Result<(), GpuError> {
    validate_structs(module)?;
    validate_globals(module, limits)?;
    validate_functions(module, limits)?;
    validate_no_recursion(module)?;
    crate::uniformity::validate_barrier_uniformity(module)?;
    crate::uniformity::validate_derivative_uniformity(module)?;
    crate::exact::validate_precision_flow(module, &module.precision)?;
    Ok(())
}

/// Validate a [`GpuModule`] against Slime's `@gpu` subset, WebGPU baseline limits,
/// barrier/derivative uniformity, and static compute data-race freedom (`E_GPU_DATA_RACE`).
pub fn validate_gpu_module(module: &GpuModule, limits: &BackendLimits) -> Result<(), GpuError> {
    validate_gpu_module_structural(module, limits)?;
    crate::race_check::validate_compute_races(module)?;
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

/// Entry-point resources use WGSL's static-use rule. A host override made
/// through set_global_binding is a module-wide reservation, as are bindings
/// on a standalone IR module with no entry point.
fn check_binding_slot(
    module: &GpuModule,
    slots: &mut HashMap<(u32, u32), usize>,
    index: usize,
    same_scope: bool,
) -> Result<(), GpuError> {
    let g = &module.globals[index];
    let Some(previous) = slots.insert((g.group, g.binding), index) else {
        return Ok(());
    };
    let overridden = module.binding_overrides.contains_key(&(index as u32))
        || module.binding_overrides.contains_key(&(previous as u32));
    if !same_scope && !overridden {
        return Ok(());
    }
    let note = if overridden { " (explicit @binding override)" } else { "" };
    let prev = &module.globals[previous].name;
    Err(GpuError::with_context(
        GpuErrorKind::Validation,
        &g.name,
        format!(
            "duplicate @group({}) @binding({}){note} conflicts with `{prev}`",
            g.group, g.binding
        ),
    )
    .with_span(module.global_span(crate::ir::GpuGlobalId(index as u32))
        .or_else(|| module.global_span(crate::ir::GpuGlobalId(previous as u32)))))
}

fn validate_globals(module: &GpuModule, limits: &BackendLimits) -> Result<(), GpuError> {
    let has_entries = module.functions.iter().any(|f| f.stage.is_some());
    let mut seen_bindings = HashMap::new();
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
        check_binding_slot(module, &mut seen_bindings, gi, !has_entries)?;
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
        let mut globals: Vec<_> = referenced_globals_from(module, vec![GpuFuncId(index as u32)])
            .into_iter().collect();
        globals.sort_unstable_by_key(|gid| gid.0);
        seen_bindings.clear();
        for gid in globals {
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
            check_binding_slot(module, &mut seen_bindings, gid.0 as usize, true)?;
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
        GpuIoBinding::Location(loc) | GpuIoBinding::FlatLocation(loc) => {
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
    for &(fid, pidx) in module.storage_params.keys() {
        let Some(func) = module.functions.get(fid as usize) else {
            return Err(GpuError::new(
                GpuErrorKind::Validation,
                format!("storage parameter references unknown function id {fid}"),
            ));
        };
        if pidx as usize >= func.params.len() {
            return Err(GpuError::with_context(
                GpuErrorKind::Validation,
                &func.name,
                format!("storage parameter index {pidx} is out of bounds"),
            )
            .with_span(module.func_span(GpuFuncId(fid))));
        }
    }
    let stage_masks = compute_stage_reachability(module);
    let mut entry_names = HashSet::new();
    for (idx, func) in module.functions.iter().enumerate() {
        let fid = GpuFuncId(idx as u32);
        let fspan = module.func_span(fid);
        validate_single_function(module, limits, fid, func, stage_masks[idx])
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
    fid: GpuFuncId,
    func: &GpuFunction,
    stage_mask: u8,
) -> Result<(), GpuError> {
        for (pidx, p) in func.params.iter().enumerate() {
            if matches!(p.ty, GpuType::Unit) {
                return Err(GpuError::with_context(
                    GpuErrorKind::Validation,
                    &func.name,
                    format!("parameter `{}` cannot have unit type `()`", p.name),
                ));
            }
            if let Some(space) = module.storage_param_space(fid, pidx as u32) {
                if func.stage.is_some() {
                    return Err(GpuError::with_context(
                        GpuErrorKind::Validation,
                        &func.name,
                        format!("entry point parameter `{}` cannot be `@storage` (only helper functions may accept storage buffers)", p.name),
                    ));
                }
                if !matches!(space, GpuAddressSpace::StorageRead | GpuAddressSpace::StorageReadWrite) {
                    return Err(GpuError::with_context(
                        GpuErrorKind::Validation,
                        &func.name,
                        format!("parameter `{}` has invalid `@storage` address space {space:?}", p.name),
                    ));
                }
                if is_handle_type(&p.ty) {
                    return Err(GpuError::with_context(
                        GpuErrorKind::Validation,
                        &func.name,
                        format!("`@storage` parameter `{}` cannot be a resource handle", p.name),
                    ));
                }
                if space == GpuAddressSpace::StorageRead && p.mutable {
                    return Err(GpuError::with_context(
                        GpuErrorKind::Validation,
                        &func.name,
                        format!("`@storage(read)` parameter `{}` cannot be mutable", p.name),
                    ));
                }
                continue;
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

        validate_stmts(module, fid, func, &func.body, stage_mask)?;
        Ok(())
}

fn validate_stmts(
    module: &GpuModule,
    fid: GpuFuncId,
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
                validate_expr(module, fid, func, init, stage_mask)?;
            }
            GpuStmt::Assign { target, value } => {
                match target.root {
                    crate::ir::GpuPlaceRoot::Global(gid) => {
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
                    crate::ir::GpuPlaceRoot::Param(pidx) => {
                        if module.storage_param_space(fid, pidx) == Some(GpuAddressSpace::StorageRead) {
                            let pname = func
                                .params
                                .get(pidx as usize)
                                .map_or("param", |p| p.name.as_str());
                            return Err(GpuError::with_context(
                                GpuErrorKind::Validation,
                                &func.name,
                                format!("cannot assign to read-only `@storage(read)` parameter `{pname}`"),
                            ));
                        }
                    }
                    crate::ir::GpuPlaceRoot::Local(_) => {}
                }
                for proj in &target.projections {
                    if let crate::ir::GpuPlaceProj::Index(idx) = proj {
                        validate_expr(module, fid, func, idx, stage_mask)?;
                    }
                }
                validate_expr(module, fid, func, value, stage_mask)?;
            }
            GpuStmt::If {
                cond,
                then_body,
                else_body,
            } => {
                validate_expr(module, fid, func, cond, stage_mask)?;
                validate_stmts(module, fid, func, then_body, stage_mask)?;
                validate_stmts(module, fid, func, else_body, stage_mask)?;
            }
            GpuStmt::Loop { body, continuing } => {
                validate_stmts(module, fid, func, body, stage_mask)?;
                validate_stmts(module, fid, func, continuing, stage_mask)?;
            }
            GpuStmt::For {
                init,
                cond,
                step,
                body,
            } => {
                if let Some(i) = init {
                    validate_stmts(module, fid, func, std::slice::from_ref(i.as_ref()), stage_mask)?;
                }
                validate_expr(module, fid, func, cond, stage_mask)?;
                if let Some(s) = step {
                    validate_stmts(module, fid, func, std::slice::from_ref(s.as_ref()), stage_mask)?;
                }
                validate_stmts(module, fid, func, body, stage_mask)?;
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
                validate_expr(module, fid, func, expr, stage_mask)?;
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
            GpuStmt::Atomic { target, value, compare, .. } => {
                if let crate::ir::GpuPlaceRoot::Global(gid) = target.root {
                    let g = module.globals.get(gid.0 as usize).ok_or_else(|| {
                        GpuError::with_context(GpuErrorKind::Validation, &func.name, format!("unknown global id {}", gid.0))
                    })?;
                    if !matches!(g.space, GpuAddressSpace::StorageReadWrite | GpuAddressSpace::WorkGroup) {
                        return Err(GpuError::with_context(
                            GpuErrorKind::Validation,
                            &func.name,
                            format!("atomic op requires writable storage or workgroup global, got `{}` ({:?})", g.name, g.space),
                        ));
                    }
                    let elem = match &g.ty {
                        GpuType::RuntimeArray { elem } | GpuType::Array { elem, .. } => elem.as_ref(),
                        other => other,
                    };
                    if !matches!(elem, GpuType::Atomic(_)) {
                        return Err(GpuError::with_context(
                            GpuErrorKind::Validation,
                            &func.name,
                            format!("atomic op on `{}` requires `GpuType::Atomic(_)` element type", g.name),
                        ));
                    }
                }
                for proj in &target.projections {
                    if let crate::ir::GpuPlaceProj::Index(idx) = proj {
                        validate_expr(module, fid, func, idx, stage_mask)?;
                    }
                }
                validate_expr(module, fid, func, value, stage_mask)?;
                if let Some(c) = compare {
                    validate_expr(module, fid, func, c, stage_mask)?;
                }
            }
            GpuStmt::TextureStore { texture, coord, value } => {
                if !matches!(
                    resource_handle_type(module, func, texture)?,
                    GpuType::Texture(GpuTextureKind::Storage2d { write: true, .. })
                ) {
                    return Err(GpuError::with_context(
                        GpuErrorKind::Validation,
                        &func.name,
                        "texture_store requires a writable storage texture handle",
                    ));
                }
                validate_expr(module, fid, func, coord, stage_mask)?;
                validate_expr(module, fid, func, value, stage_mask)?;
            }
            GpuStmt::SubgroupBallot { predicate, .. } => {
                if let Some(p) = predicate {
                    validate_expr(module, fid, func, p, stage_mask)?;
                }
            }
            GpuStmt::SubgroupCollective { value, .. } => {
                validate_expr(module, fid, func, value, stage_mask)?;
            }
            GpuStmt::SubgroupShuffle { value, lane_or_mask, .. } => {
                validate_expr(module, fid, func, value, stage_mask)?;
                if let Some(l) = lane_or_mask {
                    validate_expr(module, fid, func, l, stage_mask)?;
                }
            }
            GpuStmt::MatrixUnitMulAdd { dst, a, b, c, m, n, k } => {
                if *m == 0 || *n == 0 || *k == 0 || *m > 32 || *n > 32 || *k > 32 {
                    return Err(GpuError::with_context(
                        GpuErrorKind::Validation,
                        &func.name,
                        "matrix unit tile dimensions must be in 1..=32",
                    ));
                }
                for place in [dst, a, b, c] {
                    for proj in &place.projections {
                        if let crate::ir::GpuPlaceProj::Index(idx) = proj {
                            validate_expr(module, fid, func, idx, stage_mask)?;
                        }
                    }
                }
            }
            GpuStmt::Return(None) | GpuStmt::Break | GpuStmt::Continue => {}
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StorageArgRoot {
    Global(crate::ir::GpuGlobalId),
    Param(u32),
}

fn validate_storage_call_args(
    module: &GpuModule,
    caller_id: GpuFuncId,
    caller: &GpuFunction,
    callee_id: GpuFuncId,
    callee: &GpuFunction,
    args: &[GpuExpr],
) -> Result<(), GpuError> {
    let mut bound: Vec<(usize, GpuAddressSpace, StorageArgRoot)> = Vec::new();
    for (i, arg) in args.iter().enumerate() {
        let Some(callee_space) = module.storage_param_space(callee_id, i as u32) else {
            continue;
        };
        let (root, arg_space, label) = match arg {
            GpuExpr::Global(gid) => {
                let g = module.globals.get(gid.0 as usize).ok_or_else(|| {
                    GpuError::with_context(
                        GpuErrorKind::Validation,
                        &caller.name,
                        format!("unknown global id {}", gid.0),
                    )
                })?;
                if !matches!(g.space, GpuAddressSpace::StorageRead | GpuAddressSpace::StorageReadWrite) {
                    return Err(GpuError::with_context(
                        GpuErrorKind::Validation,
                        &caller.name,
                        format!(
                            "global `{}` ({:?}) cannot be passed to `@storage` parameter `{}` of `{}`",
                            g.name, g.space, callee.params[i].name, callee.name
                        ),
                    ));
                }
                (StorageArgRoot::Global(*gid), g.space, g.name.as_str())
            }
            GpuExpr::Param(pidx) => {
                let Some(pspace) = module.storage_param_space(caller_id, *pidx) else {
                    return Err(GpuError::with_context(
                        GpuErrorKind::Validation,
                        &caller.name,
                        format!(
                            "parameter index {pidx} is not a `@storage` buffer and cannot be passed to `{}`",
                            callee.name
                        ),
                    ));
                };
                let pname = caller.params.get(*pidx as usize).map_or("param", |p| p.name.as_str());
                (StorageArgRoot::Param(*pidx), pspace, pname)
            }
            _ => {
                return Err(GpuError::with_context(
                    GpuErrorKind::Validation,
                    &caller.name,
                    format!(
                        "`@storage` parameter `{}` of `{}` requires a `@storage` global or forwarded `@storage` parameter",
                        callee.params[i].name, callee.name
                    ),
                ));
            }
        };
        if callee_space == GpuAddressSpace::StorageReadWrite
            && arg_space != GpuAddressSpace::StorageReadWrite
        {
            return Err(GpuError::with_context(
                GpuErrorKind::Validation,
                &caller.name,
                format!(
                    "cannot pass read-only `@storage(read)` buffer `{label}` as `@storage(read_write)` parameter `{}` of `{}`",
                    callee.params[i].name, callee.name
                ),
            ));
        }
        bound.push((i, callee_space, root));
    }
    if bound.is_empty() {
        return Ok(());
    }
    for a in 0..bound.len() {
        for b in (a + 1)..bound.len() {
            let (ia, sa, ra) = bound[a];
            let (ib, sb, rb) = bound[b];
            if ra == rb
                && (sa == GpuAddressSpace::StorageReadWrite
                    || sb == GpuAddressSpace::StorageReadWrite)
            {
                return Err(GpuError::with_context(
                    GpuErrorKind::BindingAlias,
                    &caller.name,
                    format!(
                        "call to `{}` aliases mutable `@storage` buffer across parameters `{}` and `{}`",
                        callee.name, callee.params[ia].name, callee.params[ib].name
                    ),
                ));
            }
        }
    }
    let (mut direct_reads, mut direct_writes) = (HashSet::new(), HashSet::new());
    let mut visited = HashSet::new();
    collect_direct_global_access(
        module,
        callee_id,
        &mut visited,
        &mut direct_reads,
        &mut direct_writes,
    );
    for (i, callee_space, root) in bound {
        let StorageArgRoot::Global(gid) = root else {
            continue;
        };
        let conflicts = if callee_space == GpuAddressSpace::StorageReadWrite {
            direct_reads.contains(&gid) || direct_writes.contains(&gid)
        } else {
            direct_writes.contains(&gid)
        };
        if conflicts {
            let gname = module.globals[gid.0 as usize].name.as_str();
            return Err(GpuError::with_context(
                GpuErrorKind::BindingAlias,
                &caller.name,
                format!(
                    "`@storage` argument `{gname}` for parameter `{}` aliases direct global access inside `{}`",
                    callee.params[i].name, callee.name
                ),
            ));
        }
    }
    Ok(())
}

fn collect_direct_global_access(
    module: &GpuModule,
    fid: GpuFuncId,
    visited: &mut HashSet<GpuFuncId>,
    reads: &mut HashSet<crate::ir::GpuGlobalId>,
    writes: &mut HashSet<crate::ir::GpuGlobalId>,
) {
    if !visited.insert(fid) {
        return;
    }
    let Some(func) = module.functions.get(fid.0 as usize) else {
        return;
    };
    collect_direct_global_stmts(module, &func.body, visited, reads, writes);
}

fn collect_direct_global_stmts(
    module: &GpuModule,
    stmts: &[GpuStmt],
    visited: &mut HashSet<GpuFuncId>,
    reads: &mut HashSet<crate::ir::GpuGlobalId>,
    writes: &mut HashSet<crate::ir::GpuGlobalId>,
) {
    for stmt in stmts {
        match stmt {
            GpuStmt::Let { init, .. } | GpuStmt::Return(Some(init)) | GpuStmt::Expr(init) => {
                collect_direct_global_expr(module, init, visited, reads, writes);
            }
            GpuStmt::Assign { target, value } => {
                if let crate::ir::GpuPlaceRoot::Global(gid) = target.root {
                    writes.insert(gid);
                }
                for proj in &target.projections {
                    if let crate::ir::GpuPlaceProj::Index(idx) = proj {
                        collect_direct_global_expr(module, idx, visited, reads, writes);
                    }
                }
                collect_direct_global_expr(module, value, visited, reads, writes);
            }
            GpuStmt::If {
                cond,
                then_body,
                else_body,
            } => {
                collect_direct_global_expr(module, cond, visited, reads, writes);
                collect_direct_global_stmts(module, then_body, visited, reads, writes);
                collect_direct_global_stmts(module, else_body, visited, reads, writes);
            }
            GpuStmt::Loop { body, continuing } => {
                collect_direct_global_stmts(module, body, visited, reads, writes);
                collect_direct_global_stmts(module, continuing, visited, reads, writes);
            }
            GpuStmt::For {
                init,
                cond,
                step,
                body,
            } => {
                if let Some(i) = init {
                    collect_direct_global_stmts(
                        module,
                        std::slice::from_ref(i.as_ref()),
                        visited,
                        reads,
                        writes,
                    );
                }
                collect_direct_global_expr(module, cond, visited, reads, writes);
                if let Some(s) = step {
                    collect_direct_global_stmts(
                        module,
                        std::slice::from_ref(s.as_ref()),
                        visited,
                        reads,
                        writes,
                    );
                }
                collect_direct_global_stmts(module, body, visited, reads, writes);
            }
            GpuStmt::Atomic { target, value, compare, .. } => {
                if let crate::ir::GpuPlaceRoot::Global(gid) = target.root {
                    reads.insert(gid);
                    writes.insert(gid);
                }
                for proj in &target.projections {
                    if let crate::ir::GpuPlaceProj::Index(idx) = proj {
                        collect_direct_global_expr(module, idx, visited, reads, writes);
                    }
                }
                collect_direct_global_expr(module, value, visited, reads, writes);
                if let Some(c) = compare {
                    collect_direct_global_expr(module, c, visited, reads, writes);
                }
            }
            GpuStmt::TextureStore { texture, coord, value } => {
                collect_direct_global_expr(module, texture, visited, reads, writes);
                collect_direct_global_expr(module, coord, visited, reads, writes);
                collect_direct_global_expr(module, value, visited, reads, writes);
            }
            GpuStmt::SubgroupBallot { predicate, .. } => {
                if let Some(p) = predicate {
                    collect_direct_global_expr(module, p, visited, reads, writes);
                }
            }
            GpuStmt::SubgroupCollective { value, .. } => {
                collect_direct_global_expr(module, value, visited, reads, writes);
            }
            GpuStmt::SubgroupShuffle { value, lane_or_mask, .. } => {
                collect_direct_global_expr(module, value, visited, reads, writes);
                if let Some(l) = lane_or_mask {
                    collect_direct_global_expr(module, l, visited, reads, writes);
                }
            }
            GpuStmt::MatrixUnitMulAdd { dst, a, b, c, .. } => {
                for (is_dst, place) in [(true, dst), (false, a), (false, b), (false, c)] {
                    if let crate::ir::GpuPlaceRoot::Global(gid) = place.root {
                        if is_dst { writes.insert(gid); } else { reads.insert(gid); }
                    }
                    for proj in &place.projections {
                        if let crate::ir::GpuPlaceProj::Index(idx) = proj {
                            collect_direct_global_expr(module, idx, visited, reads, writes);
                        }
                    }
                }
            }
            GpuStmt::Return(None)
            | GpuStmt::Break
            | GpuStmt::Continue
            | GpuStmt::Discard
            | GpuStmt::Barrier { .. } => {}
        }
    }
}

fn collect_direct_global_expr(
    module: &GpuModule,
    expr: &GpuExpr,
    visited: &mut HashSet<GpuFuncId>,
    reads: &mut HashSet<crate::ir::GpuGlobalId>,
    writes: &mut HashSet<crate::ir::GpuGlobalId>,
) {
    match expr {
        GpuExpr::Global(gid) => {
            reads.insert(*gid);
        }
        GpuExpr::Call { func: callee, args } => {
            for (i, a) in args.iter().enumerate() {
                // Arguments passed to `@storage` parameters are checked via callee param aliasing.
                if module.storage_param_space(*callee, i as u32).is_none() {
                    collect_direct_global_expr(module, a, visited, reads, writes);
                }
            }
            collect_direct_global_access(module, *callee, visited, reads, writes);
        }
        GpuExpr::VectorCompose { args, .. }
        | GpuExpr::ArrayCompose { args, .. }
        | GpuExpr::StructCompose { args, .. }
        | GpuExpr::Math { args, .. }
        | GpuExpr::Sample { args, .. } => {
            for a in args {
                collect_direct_global_expr(module, a, visited, reads, writes);
            }
        }
        GpuExpr::Load { coord, level, .. } => {
            collect_direct_global_expr(module, coord, visited, reads, writes);
            collect_direct_global_expr(module, level, visited, reads, writes);
        }
        GpuExpr::IfElse {
            cond,
            then_body,
            then_value,
            else_body,
            else_value,
            ..
        } => {
            collect_direct_global_expr(module, cond, visited, reads, writes);
            collect_direct_global_stmts(module, then_body, visited, reads, writes);
            collect_direct_global_expr(module, then_value, visited, reads, writes);
            collect_direct_global_stmts(module, else_body, visited, reads, writes);
            collect_direct_global_expr(module, else_value, visited, reads, writes);
        }
        GpuExpr::MatrixCompose { columns, .. } => {
            for c in columns {
                collect_direct_global_expr(module, c, visited, reads, writes);
            }
        }
        GpuExpr::Field { base, .. }
        | GpuExpr::Swizzle { base, .. }
        | GpuExpr::Unary { expr: base, .. }
        | GpuExpr::Located { expr: base, .. }
        | GpuExpr::Cast { expr: base, .. }
        | GpuExpr::Bitcast { expr: base, .. } => {
            collect_direct_global_expr(module, base, visited, reads, writes);
        }
        GpuExpr::Index { base, index } => {
            collect_direct_global_expr(module, base, visited, reads, writes);
            collect_direct_global_expr(module, index, visited, reads, writes);
        }
        GpuExpr::Binary { lhs, rhs, .. } => {
            collect_direct_global_expr(module, lhs, visited, reads, writes);
            collect_direct_global_expr(module, rhs, visited, reads, writes);
        }
        GpuExpr::Select {
            cond,
            then_val,
            else_val,
        } => {
            collect_direct_global_expr(module, cond, visited, reads, writes);
            collect_direct_global_expr(module, then_val, visited, reads, writes);
            collect_direct_global_expr(module, else_val, visited, reads, writes);
        }
        GpuExpr::Literal(_)
        | GpuExpr::Param(_)
        | GpuExpr::Local(_)
        | GpuExpr::Const(_)
        | GpuExpr::Barrier(_) => {}
    }
}

fn validate_expr(
    module: &GpuModule,
    fid: GpuFuncId,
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
            validate_storage_call_args(module, fid, func, *callee, target, args)?;
            for a in args {
                validate_expr(module, fid, func, a, stage_mask)?;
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
            validate_expr(module, fid, func, base, stage_mask)?;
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
                validate_expr(module, fid, func, a, stage_mask)?;
            }
        }
        GpuExpr::VectorCompose { args, .. }
        | GpuExpr::ArrayCompose { args, .. }
        | GpuExpr::StructCompose { args, .. } => {
            for a in args {
                validate_expr(module, fid, func, a, stage_mask)?;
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
            for a in args { validate_expr(module, fid, func, a, stage_mask)?; }
        }
        GpuExpr::Load { texture, coord, level } => {
            if !matches!(
                resource_handle_type(module, func, texture)?,
                GpuType::Texture(
                    GpuTextureKind::Float2d
                        | GpuTextureKind::Depth2d
                        | GpuTextureKind::Storage2d { read: true, .. }
                )
            ) {
                return Err(GpuError::with_context(GpuErrorKind::Validation, &func.name,
                    "texture load requires a readable 2D texture handle"));
            }
            validate_expr(module, fid, func, coord, stage_mask)?;
            validate_expr(module, fid, func, level, stage_mask)?;
        }
        GpuExpr::IfElse { cond, then_body, then_value, else_body, else_value, .. } => {
            validate_expr(module, fid, func, cond, stage_mask)?;
            validate_stmts(module, fid, func, then_body, stage_mask)?;
            validate_expr(module, fid, func, then_value, stage_mask)?;
            validate_stmts(module, fid, func, else_body, stage_mask)?;
            validate_expr(module, fid, func, else_value, stage_mask)?;
        }
        GpuExpr::MatrixCompose { columns, .. } => {
            for c in columns {
                validate_expr(module, fid, func, c, stage_mask)?;
            }
        }
        GpuExpr::Field { base, .. }
        | GpuExpr::Unary { expr: base, .. }
        | GpuExpr::Cast { expr: base, .. }
        | GpuExpr::Bitcast { expr: base, .. } => validate_expr(module, fid, func, base, stage_mask)?,
        GpuExpr::Located { expr, span } => validate_expr(module, fid, func, expr, stage_mask)
            .map_err(|e| if e.span.is_some() { e } else { e.with_span(Some(*span)) })?,
        GpuExpr::Index { base, index } => {
            validate_expr(module, fid, func, base, stage_mask)?;
            validate_expr(module, fid, func, index, stage_mask)?;
        }
        GpuExpr::Binary { lhs, rhs, .. } => {
            validate_expr(module, fid, func, lhs, stage_mask)?;
            validate_expr(module, fid, func, rhs, stage_mask)?;
        }
        GpuExpr::Select {
            cond,
            then_val,
            else_val,
        } => {
            validate_expr(module, fid, func, cond, stage_mask)?;
            validate_expr(module, fid, func, then_val, stage_mask)?;
            validate_expr(module, fid, func, else_val, stage_mask)?;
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
        | GpuExpr::Located { expr: base, .. }
        | GpuExpr::Cast { expr: base, .. }
        | GpuExpr::Bitcast { expr: base, .. } => direct_callees_expr(base, out),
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

/// Reuse the validator's complete expression walk for impact analysis.
pub fn direct_callees(function: &crate::ir::GpuFunction) -> Vec<GpuFuncId> {
    let mut result = Vec::new();
    direct_callees_stmts(&function.body, &mut result);
    result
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
            GpuStmt::Atomic { target, value, compare, .. } => {
                for proj in &target.projections {
                    if let crate::ir::GpuPlaceProj::Index(idx) = proj {
                        direct_callees_expr(idx, out);
                    }
                }
                direct_callees_expr(value, out);
                if let Some(c) = compare {
                    direct_callees_expr(c, out);
                }
            }
            GpuStmt::TextureStore { texture, coord, value } => {
                direct_callees_expr(texture, out);
                direct_callees_expr(coord, out);
                direct_callees_expr(value, out);
            }
            GpuStmt::SubgroupBallot { predicate, .. } => {
                if let Some(p) = predicate {
                    direct_callees_expr(p, out);
                }
            }
            GpuStmt::SubgroupCollective { value, .. } => direct_callees_expr(value, out),
            GpuStmt::SubgroupShuffle { value, lane_or_mask, .. } => {
                direct_callees_expr(value, out);
                if let Some(l) = lane_or_mask {
                    direct_callees_expr(l, out);
                }
            }
            GpuStmt::MatrixUnitMulAdd { dst, a, b, c, .. } => {
                for place in [dst, a, b, c] {
                    for proj in &place.projections {
                        if let crate::ir::GpuPlaceProj::Index(idx) = proj {
                            direct_callees_expr(idx, out);
                        }
                    }
                }
            }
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
) -> Result<BTreeMap<u32, (GpuType, bool)>, GpuError> {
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
                    match f.binding {
                        Some(GpuIoBinding::Location(loc)) => {
                            map.insert(loc, (f.ty.clone(), false));
                        }
                        Some(GpuIoBinding::FlatLocation(loc)) => {
                            map.insert(loc, (f.ty.clone(), true));
                        }
                        _ => {}
                    }
                }
            }
            (_, Some(GpuIoBinding::Location(loc))) => {
                map.insert(*loc, ((*ty).clone(), false));
            }
            (_, Some(GpuIoBinding::FlatLocation(loc))) => {
                map.insert(*loc, ((*ty).clone(), true));
            }
            _ => {}
        }
    }
    Ok(map)
}

/// Statically verify that a vertex shader's output `@location(n)` types and interpolation
/// qualifiers match a fragment shader's input `@location(n)` declarations exactly.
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

    for (loc, (frag_ty, frag_flat)) in &frag_ins {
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
            Some((vert_ty, _)) if vert_ty != frag_ty => {
                return Err(GpuError::with_context(
                    GpuErrorKind::Validation,
                    format!("{} -> {}", vert.name, frag.name),
                    format!(
                        "stage type mismatch at `@location({loc})`: vertex outputs {vert_ty:?}, fragment expects {frag_ty:?}"
                    ),
                )
                .with_span(module.func_span(frag_id)));
            }
            Some((_, vert_flat)) if vert_flat != frag_flat => {
                let v_mode = if *vert_flat { "flat" } else { "perspective" };
                let f_mode = if *frag_flat { "flat" } else { "perspective" };
                return Err(GpuError::with_context(
                    GpuErrorKind::Validation,
                    format!("{} -> {}", vert.name, frag.name),
                    format!(
                        "stage interpolation mismatch at `@location({loc})`: vertex outputs {v_mode}, fragment expects {f_mode}"
                    ),
                )
                .with_span(module.func_span(frag_id)));
            }
            Some(_) => {}
        }
    }
    Ok(())
}
