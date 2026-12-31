//! Lower ordinary Slime functions directly from `slime_mir::Module` to `slime_gpu::GpuModule`.
//!
//! Because lowering starts from typed CFG MIR (the same representation executed by
//! VM, JIT, native LLVM, and Wasm), structs, tagged enums, `match`, generics,
//! compile-time-known closures, fixed arrays, loops, and all number types work
//! automatically. On targets without native 64-bit support, `i64`, `u64`, and `f64`
//! are emulated via `vec2<u32>` (`x = lo`, `y = hi`) using pure 32-bit helpers.
//!
//! Any unsupported construct or missing chip feature is rejected at check time
//! with source line/column metadata and the exact missing feature name.

use std::collections::{BTreeMap, HashMap};

use slime_gpu::{
    GpuAddressSpace, GpuBinaryOp, GpuBuiltin, GpuExpr, GpuFuncId, GpuFunction, GpuGlobalVar,
    GpuIoBinding, GpuLiteral, GpuModule, GpuParam, GpuPlace, GpuPlaceProj, GpuPlaceRoot,
    GpuReturn, GpuScalar, GpuSpan, GpuStage, GpuStmt, GpuStructDef, GpuStructField, GpuStructId,
    GpuType, PointwiseDispatch,
};
use slime_mir::passes::gpu::{check_gpu_roots_for_target, GpuTargetProfile};
use slime_mir::{
    EnumId, FuncId, LocalId, Module, Operand, Place, Rvalue, Span as MirSpan, Statement, StructId,
    Terminator, Type,
};


mod emulate64;
mod expr;

use emulate64::sanitize_ident;
/// Check-time diagnostic returned when a MIR function cannot lower to GPU IR.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuMirError {
    /// Stable diagnostic code (e.g. `E_GPU_ILLEGAL_TYPE`, `E_GPU_EFFECT`).
    pub code: String,
    /// Human-readable reason naming the missing chip feature when applicable.
    pub message: String,
    /// Source span in the module.
    pub span: MirSpan,
    /// One-based line number computed from source text when available.
    pub line: Option<u32>,
    /// One-based column number computed from source text when available.
    pub column: Option<u32>,
    /// Name of the missing chip/target feature, if applicable.
    pub missing_feature: Option<String>,
    /// Enclosing MIR function name.
    pub func: Option<String>,
}

/// Result of lowering a MIR function as a pointwise GPU compute kernel.
#[derive(Clone, Debug)]
pub struct LoweredMirKernel {
    /// Validated `GpuModule` ready for `slime_gpu::compile_gpu_module` and `slime-vm::gpu_oracle`.
    pub gpu_module: GpuModule,
    /// Emitted entry-point name inside `gpu_module`.
    pub entry_name: String,
    /// Element function id inside `gpu_module`.
    pub element_func: GpuFuncId,
    /// Entry-point function id inside `gpu_module`.
    pub entry_func: GpuFuncId,
    /// MIR parameter types mapped to GPU input bindings (in declaration order).
    pub input_types: Vec<Type>,
    /// MIR return type.
    pub return_type: Type,
}

/// Compute 1-based `(line, column)` from a UTF-8 byte offset.
pub fn line_col_for_offset(source: &str, offset: u32) -> (u32, u32) {
    let end = (offset as usize).min(source.len());
    let mut line = 1u32;
    let mut col = 1u32;
    for ch in source[..end].chars() {
        if ch == '\n' {
            line += 1;
            col = 1;
        } else {
            col += 1;
        }
    }
    (line, col)
}

fn make_err(
    code: impl Into<String>,
    message: impl Into<String>,
    span: MirSpan,
    source: Option<&str>,
    missing_feature: Option<String>,
    func: Option<String>,
) -> GpuMirError {
    let (line, column) = source
        .map(|s| line_col_for_offset(s, span.start))
        .map_or((None, None), |(l, c)| (Some(l), Some(c)));
    GpuMirError {
        code: code.into(),
        message: message.into(),
        span,
        line,
        column,
        missing_feature,
        func,
    }
}

pub(crate) fn mir_diag_to_gpu_err(d: slime_mir::MirDiagnostic, source: Option<&str>) -> GpuMirError {
    let feat = d
        .notes
        .iter()
        .find_map(|n| n.strip_prefix("missing_feature=").map(ToOwned::to_owned));
    make_err(d.code, d.message, d.span, source, feat, d.func)
}

/// Lower any pure heap-free MIR function `entry` into a pointwise 1D GPU compute kernel
/// wrapped in a validated [`GpuModule`].
pub fn lower_mir_fn_to_gpu(
    name: &str,
    mir: &Module,
    entry: FuncId,
    source: Option<&str>,
    profile: GpuTargetProfile,
    workgroup_size: u32,
) -> Result<LoweredMirKernel, Vec<GpuMirError>> {
    if workgroup_size == 0 || workgroup_size > 256 {
        return Err(vec![make_err(
            "E_GPU_VALIDATION",
            format!("invalid workgroup size {workgroup_size} (must be 1..=256)"),
            mir.functions
                .get(entry.index())
                .map_or_else(MirSpan::synthetic, |f| f.span),
            source,
            Some("workgroup_size".into()),
            mir.functions.get(entry.index()).map(|f| f.name.clone()),
        )]);
    }

    if let Err(diags) = check_gpu_roots_for_target(mir, &[(entry, slime_mir::GpuStage::Compute)], profile) {
        return Err(diags
            .into_iter()
            .map(|d| mir_diag_to_gpu_err(d, source))
            .collect());
    }

    let mut lowerer = MirGpuLowerer::new(name, mir, source);
    let root_fn = &mir.functions[entry.index()];
    let input_types: Vec<Type> = root_fn
        .locals
        .iter()
        .take(root_fn.param_count)
        .map(|l| l.ty.clone())
        .collect();
    let return_type = root_fn.ret_ty.clone();

    let elem_func = lowerer.ensure_fn(entry, &BTreeMap::new());
    if !lowerer.errors.is_empty() {
        return Err(lowerer.errors);
    }

    // Build a pointwise 1D compute wrapper matching `lower_pointwise_entry` conventions.
    let entry_name = root_fn.name.clone();
    lowerer.module.functions[elem_func.0 as usize].name = format!("{entry_name}_element");

    let gid_x = GpuExpr::Swizzle {
        base: Box::new(GpuExpr::Param(0)),
        components: vec![0],
    };
    let mut call_args = Vec::new();
    let mut preamble = Vec::new();
    let mut writebacks = Vec::new();
    let mut synth_local = 0u32;
    let mut input_names = Vec::new();
    let mut binding_slot = 0u32;
    for (pi, pty) in input_types.iter().enumerate() {
        let Some(gty) = lowerer.lower_type(pty) else {
            continue;
        };
        let is_mut_ref = matches!(pty, Type::Ref { mutable: true, .. });
        let storage_ty = lowerer.storage_mirror_type(&gty);
        let gname = format!("{entry_name}_input_{pi}");
        let gid = lowerer.module.add_global(GpuGlobalVar {
            name: gname.clone(),
            group: 0,
            binding: binding_slot,
            space: if is_mut_ref {
                GpuAddressSpace::StorageReadWrite
            } else {
                GpuAddressSpace::StorageRead
            },
            ty: GpuType::runtime_array(storage_ty.clone()),
            source_table: None,
            source_column: None,
        });
        binding_slot += 1;
        input_names.push(gname);
        let raw = GpuExpr::Index {
            base: Box::new(GpuExpr::Global(gid)),
            index: Box::new(gid_x.clone()),
        };
        let val = lowerer.convert_storage_value(raw, &storage_ty, &gty);
        if is_mut_ref {
            let tmp = synth_local;
            synth_local += 1;
            preamble.push(GpuStmt::Let {
                id: tmp,
                name: format!("_mut_arg_{pi}"),
                ty: gty.clone(),
                init: val,
                mutable: true,
            });
            call_args.push(GpuExpr::Local(tmp));
            writebacks.push(GpuStmt::Assign {
                target: GpuPlace::global(gid).index(gid_x.clone()),
                value: lowerer.convert_storage_value(GpuExpr::Local(tmp), &gty, &storage_ty),
            });
        } else {
            call_args.push(val);
        }
    }

    let ret_gty = lowerer.lower_type(&return_type);
    let out_storage_ty = match &ret_gty {
        Some(t) => lowerer.storage_mirror_type(t),
        None => GpuType::u32(),
    };
    let out_name = format!("{entry_name}_output");
    let out_gid = lowerer.module.add_global(GpuGlobalVar {
        name: out_name.clone(),
        group: 0,
        binding: binding_slot,
        space: GpuAddressSpace::StorageReadWrite,
        ty: GpuType::runtime_array(out_storage_ty.clone()),
        source_table: None,
        source_column: None,
    });
    binding_slot += 1;
    let count_name = format!("{entry_name}_count");
    let count_gid = lowerer.module.add_global(GpuGlobalVar {
        name: count_name.clone(),
        group: 0,
        binding: binding_slot,
        space: GpuAddressSpace::Uniform,
        ty: GpuType::u32(),
        source_table: None,
        source_column: None,
    });

    let mut then_body = preamble;
    match &ret_gty {
        None => {
            then_body.push(GpuStmt::Expr(GpuExpr::Call {
                func: elem_func,
                args: call_args,
            }));
            then_body.push(GpuStmt::Assign {
                target: GpuPlace::global(out_gid).index(gid_x.clone()),
                value: GpuExpr::Literal(GpuLiteral::U32(0)),
            });
        }
        Some(t) => {
            let call = GpuExpr::Call {
                func: elem_func,
                args: call_args,
            };
            then_body.push(GpuStmt::Assign {
                target: GpuPlace::global(out_gid).index(gid_x.clone()),
                value: lowerer.convert_storage_value(call, t, &out_storage_ty),
            });
        }
    }
    then_body.extend(writebacks);

    let entry_func = lowerer.module.add_function(GpuFunction {
        name: entry_name.clone(),
        params: vec![GpuParam {
            mutable: false,
            name: "gid".into(),
            ty: GpuType::vec3u(),
            binding: Some(GpuIoBinding::Builtin(GpuBuiltin::GlobalInvocationId)),
        }],
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([workgroup_size, 1, 1]),
        body: vec![GpuStmt::If {
            cond: GpuExpr::Binary {
                op: GpuBinaryOp::Lt,
                lhs: Box::new(gid_x),
                rhs: Box::new(GpuExpr::Global(count_gid)),
            },
            then_body,
            else_body: Vec::new(),
        }],
    });
    lowerer.module.set_func_span(
        entry_func,
        GpuSpan {
            file: root_fn.span.file,
            start: root_fn.span.start,
            end: root_fn.span.end,
        },
    );
    lowerer.module.pointwise.insert(
        entry_func.0,
        PointwiseDispatch {
            width: workgroup_size,
            inputs: input_names,
            output: out_name,
            count: count_name,
        },
    );

    if let Err(err) =
        slime_gpu::validate_gpu_module(&lowerer.module, &slime_gpu::BackendLimits::default())
    {
        return Err(vec![make_err(
            err.code().unwrap_or("E_GPU_VALIDATION"),
            err.message,
            err.span
                .map_or(root_fn.span, |s| MirSpan::new(s.file, s.start, s.end)),
            source,
            Some("gpu_validation".into()),
            Some(entry_name),
        )]);
    }

    Ok(LoweredMirKernel {
        gpu_module: lowerer.module,
        entry_name,
        element_func: elem_func,
        entry_func,
        input_types,
        return_type,
    })
}

#[derive(Clone)]
struct StructLayoutMap {
    gid: GpuStructId,
    /// MIR field index -> GPU struct field index (`None` for unit fields).
    fields: Vec<Option<u32>>,
}

#[derive(Clone)]
struct EnumLayoutMap {
    gid: GpuStructId,
    /// `variants[v][p]` -> GPU struct field index (`None` for unit payload fields).
    variants: Vec<Vec<Option<u32>>>,
}

#[derive(Clone)]
struct FnLowerState {
    /// MIR local -> GPU param index (if function parameter).
    param_map: HashMap<LocalId, u32>,
    /// MIR local -> GPU local id (if local variable or shadowed unit-free local).
    local_map: HashMap<LocalId, u32>,
    /// MIR local -> compile-time-known `FuncId` (for static closure/callback specialization).
    const_fn_locals: HashMap<LocalId, FuncId>,
    /// MIR local -> borrowed source place (for `&mut` / `&` borrow temporaries).
    borrow_targets: HashMap<LocalId, Place>,
    /// MIR local -> mutable param index (indirect `Ref`).
    mut_param_refs: HashMap<LocalId, u32>,
    next_local: u32,
}

impl FnLowerState {
    fn new() -> Self {
        Self {
            param_map: HashMap::new(),
            local_map: HashMap::new(),
            const_fn_locals: HashMap::new(),
            borrow_targets: HashMap::new(),
            mut_param_refs: HashMap::new(),
            next_local: 0,
        }
    }

    fn alloc_synth(&mut self) -> u32 {
        let id = self.next_local;
        self.next_local += 1;
        id
    }
}

struct MirGpuLowerer<'a> {
    mir: &'a Module,
    source: Option<&'a str>,
    module: GpuModule,
    struct_map: HashMap<StructId, StructLayoutMap>,
    enum_map: HashMap<EnumId, EnumLayoutMap>,
    tuple_map: HashMap<Vec<Type>, StructLayoutMap>,
    storage_struct_map: HashMap<GpuStructId, GpuStructId>,
    fn_map: HashMap<(FuncId, BTreeMap<usize, FuncId>), GpuFuncId>,
    helpers: HashMap<&'static str, GpuFuncId>,
    div_rem_struct: Option<GpuStructId>,
    errors: Vec<GpuMirError>,
}

impl<'a> MirGpuLowerer<'a> {
    fn new(name: &str, mir: &'a Module, source: Option<&'a str>) -> Self {
        Self {
            mir,
            source,
            module: GpuModule::new(name),
            struct_map: HashMap::new(),
            enum_map: HashMap::new(),
            tuple_map: HashMap::new(),
            storage_struct_map: HashMap::new(),
            fn_map: HashMap::new(),
            helpers: HashMap::new(),
            div_rem_struct: None,
            errors: Vec::new(),
        }
    }

    fn fail(&mut self, span: MirSpan, func: &str, feat: &str, msg: impl Into<String>) {
        self.errors.push(make_err(
            "E_GPU_UNSUPPORTED",
            msg,
            span,
            self.source,
            Some(feat.to_owned()),
            Some(func.to_owned()),
        ));
    }

    fn gpu_type_contains_bool(&self, ty: &GpuType) -> bool {
        match ty {
            GpuType::Scalar(GpuScalar::Bool) => true,
            GpuType::Array { elem, .. } | GpuType::RuntimeArray { elem } => {
                self.gpu_type_contains_bool(elem)
            }
            GpuType::Struct(sid) => self
                .module
                .structs
                .get(sid.0 as usize)
                .is_some_and(|sd| sd.fields.iter().any(|f| self.gpu_type_contains_bool(&f.ty))),
            _ => false,
        }
    }

    fn storage_mirror_type(&mut self, ty: &GpuType) -> GpuType {
        if !self.gpu_type_contains_bool(ty) {
            return ty.clone();
        }
        match ty {
            GpuType::Scalar(GpuScalar::Bool) => GpuType::u32(),
            GpuType::Array { elem, len } => {
                GpuType::array(self.storage_mirror_type(elem), *len)
            }
            GpuType::Struct(sid) => {
                if let Some(&mapped) = self.storage_struct_map.get(sid) {
                    return GpuType::Struct(mapped);
                }
                let def = self.module.structs[sid.0 as usize].clone();
                let mirror_fields: Vec<GpuStructField> = def
                    .fields
                    .iter()
                    .map(|f| GpuStructField {
                        name: f.name.clone(),
                        ty: self.storage_mirror_type(&f.ty),
                        binding: None,
                    })
                    .collect();
                let mapped = self.module.add_struct(GpuStructDef {
                    name: format!("{}_io", def.name),
                    fields: mirror_fields,
                    is_copy: true,
                });
                self.storage_struct_map.insert(*sid, mapped);
                GpuType::Struct(mapped)
            }
            _ => ty.clone(),
        }
    }

    fn convert_storage_value(&mut self, expr: GpuExpr, from: &GpuType, to: &GpuType) -> GpuExpr {
        if from == to {
            return expr;
        }
        match (from, to) {
            (GpuType::Scalar(GpuScalar::U32), GpuType::Scalar(GpuScalar::Bool)) => {
                GpuExpr::Binary {
                    op: GpuBinaryOp::Ne,
                    lhs: Box::new(expr),
                    rhs: Box::new(GpuExpr::Literal(GpuLiteral::U32(0))),
                }
            }
            (GpuType::Scalar(GpuScalar::Bool), GpuType::Scalar(GpuScalar::U32)) => {
                GpuExpr::Select {
                    cond: Box::new(expr),
                    then_val: Box::new(GpuExpr::Literal(GpuLiteral::U32(1))),
                    else_val: Box::new(GpuExpr::Literal(GpuLiteral::U32(0))),
                }
            }
            (GpuType::Array { elem: fe, len }, GpuType::Array { elem: te, .. }) => {
                let elems = (0..*len)
                    .map(|i| {
                        let e = GpuExpr::Index {
                            base: Box::new(expr.clone()),
                            index: Box::new(GpuExpr::Literal(GpuLiteral::U32(i))),
                        };
                        self.convert_storage_value(e, fe, te)
                    })
                    .collect();
                GpuExpr::ArrayCompose {
                    elem: *te.clone(),
                    args: elems,
                }
            }
            (GpuType::Struct(fs), GpuType::Struct(ts)) => {
                let ffields = self.module.structs[fs.0 as usize].fields.clone();
                let tfields = self.module.structs[ts.0 as usize].fields.clone();
                let args = ffields
                    .iter()
                    .zip(&tfields)
                    .enumerate()
                    .map(|(idx, (ff, tf))| {
                        let fe = GpuExpr::Field {
                            base: Box::new(expr.clone()),
                            index: idx as u32,
                        };
                        self.convert_storage_value(fe, &ff.ty, &tf.ty)
                    })
                    .collect();
                GpuExpr::StructCompose {
                    struct_id: *ts,
                    args,
                }
            }
            _ => expr,
        }
    }

    fn lower_type(&mut self, ty: &Type) -> Option<GpuType> {
        match ty {
            Type::Unit | Type::Func(_) => None,
            Type::Bool => Some(GpuType::bool()),
            Type::I32 => Some(GpuType::i32()),
            Type::U32 => Some(GpuType::u32()),
            Type::F32 => Some(GpuType::f32()),
            // 64-bit integer and IEEE-754 binary64 values are emulated as `vec2<u32>` (x=lo, y=hi).
            Type::I64 | Type::U64 | Type::F64 => Some(GpuType::vec2u()),
            Type::Vec2 => Some(GpuType::vec2()),
            Type::Vec3 => Some(GpuType::vec3()),
            Type::Vec4 => Some(GpuType::vec4()),
            Type::Mat4 => Some(GpuType::mat4()),
            Type::Array(elem, len) => {
                if *len == 0 {
                    return None;
                }
                let et = self.lower_type(elem)?;
                Some(GpuType::array(et, *len))
            }
            Type::Tuple(elems) => self.ensure_tuple(elems).map(|m| GpuType::Struct(m.gid)),
            Type::Struct(sid) => self.ensure_struct(*sid).map(|m| GpuType::Struct(m.gid)),
            Type::Enum(eid) => self.ensure_enum(*eid).map(|m| GpuType::Struct(m.gid)),
            Type::Ref { inner, .. } => self.lower_type(inner),
            Type::Table(_) | Type::Columns(_) | Type::ColumnsView { .. } | Type::Handle(_) | Type::Slice { .. } => {
                None
            }
        }
    }

    fn ensure_struct(&mut self, sid: StructId) -> Option<StructLayoutMap> {
        if let Some(m) = self.struct_map.get(&sid) {
            return Some(m.clone());
        }
        let sdef = self.mir.structs.get(sid.index())?.clone();
        let placeholder = StructLayoutMap {
            gid: self.module.add_struct(GpuStructDef {
                name: sanitize_ident(&format!("S{}_{}", sid.0, sdef.name)),
                fields: vec![GpuStructField {
                    name: "_pad".into(),
                    ty: GpuType::u32(),
                    binding: None,
                }],
                is_copy: true,
            }),
            fields: vec![None; sdef.fields.len()],
        };
        self.struct_map.insert(sid, placeholder.clone());
        let mut gfields = Vec::new();
        let mut fmap = Vec::with_capacity(sdef.fields.len());
        for (i, f) in sdef.fields.iter().enumerate() {
            if let Some(gty) = self.lower_type(&f.ty) {
                let gidx = gfields.len() as u32;
                gfields.push(GpuStructField {
                    name: sanitize_ident(&format!("f{i}_{}", f.name)),
                    ty: gty,
                    binding: None,
                });
                fmap.push(Some(gidx));
            } else {
                fmap.push(None);
            }
        }
        if gfields.is_empty() {
            self.struct_map.remove(&sid);
            return None;
        }
        self.module.structs[placeholder.gid.0 as usize].fields = gfields;
        let out = StructLayoutMap {
            gid: placeholder.gid,
            fields: fmap,
        };
        self.struct_map.insert(sid, out.clone());
        Some(out)
    }

    fn ensure_enum(&mut self, eid: EnumId) -> Option<EnumLayoutMap> {
        if let Some(m) = self.enum_map.get(&eid) {
            return Some(m.clone());
        }
        let edef = self.mir.enums.get(eid.index())?.clone();
        let gid = self.module.add_struct(GpuStructDef {
            name: sanitize_ident(&format!("E{}_{}", eid.0, edef.name)),
            fields: vec![GpuStructField {
                name: "tag".into(),
                ty: GpuType::u32(),
                binding: None,
            }],
            is_copy: true,
        });
        let placeholder = EnumLayoutMap {
            gid,
            variants: Vec::new(),
        };
        self.enum_map.insert(eid, placeholder);
        let mut gfields = vec![GpuStructField {
            name: "tag".into(),
            ty: GpuType::u32(),
            binding: None,
        }];
        let mut vmap = Vec::with_capacity(edef.variants.len());
        for (vi, v) in edef.variants.iter().enumerate() {
            let mut pmap = Vec::with_capacity(v.payload.len());
            for (pi, pty) in v.payload.iter().enumerate() {
                if let Some(gty) = self.lower_type(pty) {
                    let gidx = gfields.len() as u32;
                    gfields.push(GpuStructField {
                        name: format!("v{vi}_p{pi}"),
                        ty: gty,
                        binding: None,
                    });
                    pmap.push(Some(gidx));
                } else {
                    pmap.push(None);
                }
            }
            vmap.push(pmap);
        }
        self.module.structs[gid.0 as usize].fields = gfields;
        let out = EnumLayoutMap {
            gid,
            variants: vmap,
        };
        self.enum_map.insert(eid, out.clone());
        Some(out)
    }

    fn ensure_tuple(&mut self, elems: &[Type]) -> Option<StructLayoutMap> {
        if let Some(m) = self.tuple_map.get(elems) {
            return Some(m.clone());
        }
        let mut gfields = Vec::new();
        let mut fmap = Vec::with_capacity(elems.len());
        for (i, t) in elems.iter().enumerate() {
            if let Some(gty) = self.lower_type(t) {
                let gidx = gfields.len() as u32;
                gfields.push(GpuStructField {
                    name: format!("t{i}"),
                    ty: gty,
                    binding: None,
                });
                fmap.push(Some(gidx));
            } else {
                fmap.push(None);
            }
        }
        if gfields.is_empty() {
            return None;
        }
        let idx = self.tuple_map.len();
        let gid = self.module.add_struct(GpuStructDef {
            name: format!("Tup_{idx}"),
            fields: gfields,
            is_copy: true,
        });
        let out = StructLayoutMap { gid, fields: fmap };
        self.tuple_map.insert(elems.to_vec(), out.clone());
        Some(out)
    }

    fn zero_for_gpu_type(&self, ty: &GpuType) -> GpuExpr {
        match ty {
            GpuType::Scalar(GpuScalar::Bool) => GpuExpr::Literal(GpuLiteral::Bool(false)),
            GpuType::Scalar(GpuScalar::I32) => GpuExpr::Literal(GpuLiteral::I32(0)),
            GpuType::Scalar(GpuScalar::U32) => GpuExpr::Literal(GpuLiteral::U32(0)),
            GpuType::Scalar(GpuScalar::F32) => GpuExpr::Literal(GpuLiteral::F32(0.0)),
            GpuType::Vector { size, scalar } => GpuExpr::VectorCompose {
                size: *size,
                scalar: *scalar,
                args: vec![self.zero_for_gpu_type(&GpuType::Scalar(*scalar))],
            },
            GpuType::Matrix { cols, rows } => {
                let col = self.zero_for_gpu_type(&GpuType::Vector {
                    size: *rows,
                    scalar: GpuScalar::F32,
                });
                GpuExpr::MatrixCompose {
                    cols: *cols,
                    rows: *rows,
                    columns: vec![col; cols.count() as usize],
                }
            }
            GpuType::Array { elem, len } => GpuExpr::ArrayCompose {
                elem: (**elem).clone(),
                args: vec![self.zero_for_gpu_type(elem); *len as usize],
            },
            GpuType::Struct(sid) => {
                let args = self.module.structs[sid.0 as usize]
                    .fields
                    .iter()
                    .map(|f| self.zero_for_gpu_type(&f.ty))
                    .collect();
                GpuExpr::StructCompose {
                    struct_id: *sid,
                    args,
                }
            }
            _ => GpuExpr::Literal(GpuLiteral::U32(0)),
        }
    }

    fn ensure_fn(&mut self, fid: FuncId, spec_fn_params: &BTreeMap<usize, FuncId>) -> GpuFuncId {
        let key = (fid, spec_fn_params.clone());
        if let Some(&gid) = self.fn_map.get(&key) {
            return gid;
        }
        let mfn = self.mir.functions[fid.index()].clone();
        let ret_ty = self.lower_type(&mfn.ret_ty).unwrap_or(GpuType::Unit);
        let mut state = FnLowerState::new();
        let mut gparams = Vec::new();
        for (pi, decl) in mfn.locals.iter().take(mfn.param_count).enumerate() {
            if let Some(&cb_fid) = spec_fn_params.get(&pi) {
                state.const_fn_locals.insert(decl.id, cb_fid);
                continue;
            }
            if matches!(decl.ty, Type::Func(_)) {
                continue;
            }
            let is_mut = matches!(decl.ty, Type::Ref { mutable: true, .. });
            if let Some(gty) = self.lower_type(&decl.ty) {
                let idx = gparams.len() as u32;
                state.param_map.insert(decl.id, idx);
                if is_mut {
                    state.mut_param_refs.insert(decl.id, idx);
                }
                gparams.push(GpuParam {
                    mutable: is_mut,
                    name: sanitize_ident(&format!("p{pi}_{}", decl.name)),
                    ty: gty,
                    binding: None,
                });
            }
        }
        let suffix = if spec_fn_params.is_empty() {
            String::new()
        } else {
            let parts: Vec<String> = spec_fn_params
                .iter()
                .map(|(p, f)| format!("p{p}f{}", f.0))
                .collect();
            format!("_{}", parts.join("_"))
        };
        let gid = self.module.add_function(GpuFunction {
            name: sanitize_ident(&format!("mfn_{}_{}{}", fid.0, mfn.name, suffix)),
            params: gparams,
            ret: GpuReturn {
                ty: ret_ty.clone(),
                binding: None,
            },
            stage: None,
            workgroup_size: None,
            body: Vec::new(),
        });
        self.module.set_func_span(
            gid,
            GpuSpan {
                file: mfn.span.file,
                start: mfn.span.start,
                end: mfn.span.end,
            },
        );
        self.fn_map.insert(key, gid);

        // Pre-seed constant FuncRef assignments so compile-time closures resolve cleanly.
        for b in &mfn.blocks {
            for s in &b.stmts {
                if let Statement::Assign {
                    place,
                    rvalue: Rvalue::Use(Operand::FuncRef(target)),
                    ..
                } = s
                {
                    if place.projections.is_empty() {
                        state.const_fn_locals.insert(place.local, *target);
                    }
                }
            }
        }

        let mut prelude = Vec::new();
        for decl in mfn.locals.iter().skip(mfn.param_count) {
            if let Some(gty) = self.lower_type(&decl.ty) {
                let lid = state.alloc_synth();
                state.local_map.insert(decl.id, lid);
                prelude.push(GpuStmt::Let {
                    id: lid,
                    name: sanitize_ident(&format!("l{}_{}", decl.id.0, decl.name)),
                    init: self.zero_for_gpu_type(&gty),
                    ty: gty,
                    mutable: true,
                });
            }
        }

        let body = if mfn.blocks.len() == 1 {
            let mut out = prelude;
            self.lower_block(&mfn, &mfn.blocks[0], &mut state, None, ret_ty != GpuType::Unit, &mut out);
            out
        } else {
            let pc_local = state.alloc_synth();
            prelude.push(GpuStmt::Let {
                id: pc_local,
                name: "_pc".into(),
                ty: GpuType::u32(),
                init: GpuExpr::Literal(GpuLiteral::U32(0)),
                mutable: true,
            });
            // Emit flat sequential block guards instead of nested else-if chains
            // so functions with >64 basic blocks stay well under WGSL's 64-brace limit.
            let mut loop_body = Vec::with_capacity(mfn.blocks.len() + 1);
            for block in &mfn.blocks {
                let mut bstmts = Vec::new();
                self.lower_block(
                    &mfn,
                    block,
                    &mut state,
                    Some(pc_local),
                    ret_ty != GpuType::Unit,
                    &mut bstmts,
                );
                loop_body.push(GpuStmt::If {
                    cond: GpuExpr::Binary {
                        op: GpuBinaryOp::Eq,
                        lhs: Box::new(GpuExpr::Local(pc_local)),
                        rhs: Box::new(GpuExpr::Literal(GpuLiteral::U32(block.id.0))),
                    },
                    then_body: bstmts,
                    else_body: Vec::new(),
                });
            }
            loop_body.push(GpuStmt::Break);
            prelude.push(GpuStmt::Loop {
                body: loop_body,
                continuing: Vec::new(),
            });
            if ret_ty != GpuType::Unit {
                prelude.push(GpuStmt::Return(Some(self.zero_for_gpu_type(&ret_ty))));
            }
            prelude
        };

        self.module.functions[gid.0 as usize].body = body;
        gid
    }

    fn lower_block(
        &mut self,
        mfn: &slime_mir::Function,
        block: &slime_mir::BasicBlock,
        state: &mut FnLowerState,
        pc_local: Option<u32>,
        has_ret: bool,
        out: &mut Vec<GpuStmt>,
    ) {
        for stmt in &block.stmts {
            self.lower_stmt(mfn, stmt, state, out);
        }
        match &block.terminator {
            Terminator::Goto(next) => {
                if let Some(pc) = pc_local {
                    out.push(GpuStmt::Assign {
                        target: GpuPlace::local(pc),
                        value: GpuExpr::Literal(GpuLiteral::U32(next.0)),
                    });
                    out.push(GpuStmt::Continue);
                }
            }
            Terminator::Branch {
                cond,
                then_block,
                else_block,
                span,
            } => {
                let c = self.lower_operand(mfn, cond, state, *span, out);
                let Some(pc) = pc_local else {
                    return;
                };
                out.push(GpuStmt::If {
                    cond: c,
                    then_body: vec![
                        GpuStmt::Assign {
                            target: GpuPlace::local(pc),
                            value: GpuExpr::Literal(GpuLiteral::U32(then_block.0)),
                        },
                        GpuStmt::Continue,
                    ],
                    else_body: vec![
                        GpuStmt::Assign {
                            target: GpuPlace::local(pc),
                            value: GpuExpr::Literal(GpuLiteral::U32(else_block.0)),
                        },
                        GpuStmt::Continue,
                    ],
                });
            }
            Terminator::SwitchInt {
                discr,
                targets,
                otherwise,
                span,
            } => {
                let Some(pc) = pc_local else {
                    return;
                };
                let dty = self.operand_type(mfn, discr);
                let dval = self.lower_operand(mfn, discr, state, *span, out);
                let dtmp = state.alloc_synth();
                let dgty = self.lower_type(&dty).unwrap_or(GpuType::u32());
                out.push(GpuStmt::Let {
                    id: dtmp,
                    name: format!("_sw_{dtmp}"),
                    ty: dgty.clone(),
                    init: dval,
                    mutable: false,
                });
                for &(val, target) in targets {
                    let cond = if matches!(dty, Type::I64 | Type::U64) {
                        GpuExpr::Binary {
                            op: GpuBinaryOp::And,
                            lhs: Box::new(GpuExpr::Binary {
                                op: GpuBinaryOp::Eq,
                                lhs: Box::new(GpuExpr::Swizzle {
                                    base: Box::new(GpuExpr::Local(dtmp)),
                                    components: vec![0],
                                }),
                                rhs: Box::new(GpuExpr::Literal(GpuLiteral::U32(val as u32))),
                            }),
                            rhs: Box::new(GpuExpr::Binary {
                                op: GpuBinaryOp::Eq,
                                lhs: Box::new(GpuExpr::Swizzle {
                                    base: Box::new(GpuExpr::Local(dtmp)),
                                    components: vec![1],
                                }),
                                rhs: Box::new(GpuExpr::Literal(GpuLiteral::U32(
                                    (val >> 32) as u32,
                                ))),
                            }),
                        }
                    } else if matches!(dty, Type::I32) {
                        GpuExpr::Binary {
                            op: GpuBinaryOp::Eq,
                            lhs: Box::new(GpuExpr::Local(dtmp)),
                            rhs: Box::new(GpuExpr::Literal(GpuLiteral::I32(val as i32))),
                        }
                    } else if matches!(dty, Type::Bool) {
                        GpuExpr::Binary {
                            op: GpuBinaryOp::Eq,
                            lhs: Box::new(GpuExpr::Local(dtmp)),
                            rhs: Box::new(GpuExpr::Literal(GpuLiteral::Bool(val != 0))),
                        }
                    } else {
                        GpuExpr::Binary {
                            op: GpuBinaryOp::Eq,
                            lhs: Box::new(GpuExpr::Local(dtmp)),
                            rhs: Box::new(GpuExpr::Literal(GpuLiteral::U32(val as u32))),
                        }
                    };
                    out.push(GpuStmt::If {
                        cond,
                        then_body: vec![
                            GpuStmt::Assign {
                                target: GpuPlace::local(pc),
                                value: GpuExpr::Literal(GpuLiteral::U32(target.0)),
                            },
                            GpuStmt::Continue,
                        ],
                        else_body: Vec::new(),
                    });
                }
                out.push(GpuStmt::Assign {
                    target: GpuPlace::local(pc),
                    value: GpuExpr::Literal(GpuLiteral::U32(otherwise.0)),
                });
                out.push(GpuStmt::Continue);
            }
            Terminator::Call {
                callee,
                args,
                dst,
                next,
                span,
            } => {
                let target_fid = match callee {
                    Operand::FuncRef(fid) => Some(*fid),
                    Operand::Copy(p) | Operand::Move(p) if p.projections.is_empty() => {
                        state.const_fn_locals.get(&p.local).copied()
                    }
                    _ => None,
                };
                let Some(callee_id) = target_fid else {
                    self.fail(
                        *span,
                        &mfn.name,
                        "indirect_calls",
                        "closure/function callee is not known at compile time (missing feature: indirect_calls)",
                    );
                    return;
                };
                let mut spec = BTreeMap::new();
                let mut gargs = Vec::new();
                let mut tmp_mut_writebacks: Vec<(GpuPlace, u32)> = Vec::new();
                for (ai, arg) in args.iter().enumerate() {
                    if let Operand::FuncRef(cb) = arg {
                        spec.insert(ai, *cb);
                        continue;
                    }
                    if let Operand::Copy(p) | Operand::Move(p) = arg {
                        if p.projections.is_empty() {
                            if let Some(&cb) = state.const_fn_locals.get(&p.local) {
                                spec.insert(ai, cb);
                                continue;
                            }
                        }
                    }
                    let aty = self.operand_type(mfn, arg);
                    if let Type::Ref { mutable: true, .. } = aty {
                        // Resolve borrow target local/param for mutable GPU helper parameter.
                        if let Some((place, inner_ty)) =
                            self.resolve_mut_arg_place(mfn, arg, state)
                        {
                            if let Some(gty) = self.lower_type(&inner_ty) {
                                if place.projections.is_empty() {
                                    gargs.push(self.place_to_expr(&place));
                                    continue;
                                }
                                let tmp = state.alloc_synth();
                                out.push(GpuStmt::Let {
                                    id: tmp,
                                    name: format!("_mb_{tmp}"),
                                    ty: gty,
                                    init: self.place_to_expr(&place),
                                    mutable: true,
                                });
                                gargs.push(GpuExpr::Local(tmp));
                                tmp_mut_writebacks.push((place, tmp));
                                continue;
                            }
                        }
                    }
                    if self.lower_type(&aty).is_some() {
                        gargs.push(self.lower_operand(mfn, arg, state, *span, out));
                    }
                }
                let gcallee = self.ensure_fn(callee_id, &spec);
                let call = GpuExpr::Call {
                    func: gcallee,
                    args: gargs,
                };
                if let Some(dst_place) = dst {
                    if let Some(gplace) = self.lower_place(mfn, dst_place, state, *span, out) {
                        out.push(GpuStmt::Assign {
                            target: gplace,
                            value: call,
                        });
                    } else {
                        out.push(GpuStmt::Expr(call));
                    }
                } else {
                    out.push(GpuStmt::Expr(call));
                }
                for (orig, tmp) in tmp_mut_writebacks {
                    out.push(GpuStmt::Assign {
                        target: orig,
                        value: GpuExpr::Local(tmp),
                    });
                }
                if let Some(pc) = pc_local {
                    out.push(GpuStmt::Assign {
                        target: GpuPlace::local(pc),
                        value: GpuExpr::Literal(GpuLiteral::U32(next.0)),
                    });
                    out.push(GpuStmt::Continue);
                }
            }
            Terminator::Return { value, span } => {
                if has_ret {
                    let v = self.lower_operand(mfn, value, state, *span, out);
                    out.push(GpuStmt::Return(Some(v)));
                } else {
                    out.push(GpuStmt::Return(None));
                }
            }
            Terminator::Trap { .. } | Terminator::Unreachable { .. } => {
                if has_ret {
                    let rty = self.lower_type(&mfn.ret_ty).unwrap_or(GpuType::u32());
                    out.push(GpuStmt::Return(Some(self.zero_for_gpu_type(&rty))));
                } else {
                    out.push(GpuStmt::Return(None));
                }
            }
        }
    }

    fn resolve_mut_arg_place(
        &mut self,
        mfn: &slime_mir::Function,
        arg: &Operand,
        state: &mut FnLowerState,
    ) -> Option<(GpuPlace, Type)> {
        let (Operand::Copy(p) | Operand::Move(p)) = arg else {
            return None;
        };
        let mut target = if p.projections.is_empty() {
            state.borrow_targets.get(&p.local).cloned().unwrap_or_else(|| p.clone())
        } else {
            p.clone()
        };
        // Follow chains of `&mut (&mut x)`.
        for _ in 0..8 {
            if target.projections.is_empty() {
                if let Some(next) = state.borrow_targets.get(&target.local).cloned() {
                    target = next;
                    continue;
                }
            }
            break;
        }
        let ty = self.place_type(mfn, &target);
        let mut dummy = Vec::new();
        let gp = self.lower_place(mfn, &target, state, MirSpan::synthetic(), &mut dummy)?;
        Some((gp, ty))
    }

    fn place_to_expr(&self, place: &GpuPlace) -> GpuExpr {
        let mut e = match place.root {
            GpuPlaceRoot::Param(i) => GpuExpr::Param(i),
            GpuPlaceRoot::Local(i) => GpuExpr::Local(i),
            GpuPlaceRoot::Global(g) => GpuExpr::Global(g),
        };
        for proj in &place.projections {
            match proj {
                GpuPlaceProj::Field(fi) => {
                    e = GpuExpr::Field {
                        base: Box::new(e),
                        index: *fi,
                    };
                }
                GpuPlaceProj::Index(idx) => {
                    e = GpuExpr::Index {
                        base: Box::new(e),
                        index: Box::new(idx.clone()),
                    };
                }
            }
        }
        e
    }

    fn lower_stmt(
        &mut self,
        mfn: &slime_mir::Function,
        stmt: &Statement,
        state: &mut FnLowerState,
        out: &mut Vec<GpuStmt>,
    ) {
        match stmt {
            Statement::Assign {
                place,
                rvalue,
                span,
            } => {
                // Borrow of a local/place is resolved when passed as a mutable helper arg
                // or read through `Projection::Deref` — copy the value into the slot only for
                // non-mutable locals.
                if let Rvalue::Borrow {
                    mutable: _,
                    place: target,
                } = rvalue
                {
                    if place.projections.is_empty() && matches!(self.place_type(mfn, place), Type::Ref { .. }) {
                        state.borrow_targets.insert(place.local, target.clone());
                        // Also keep a value snapshot in case a non-call read occurs.
                        if let Some(gplace) = self.lower_place(mfn, place, state, *span, out) {
                            let val = self.lower_place_expr(mfn, target, state, *span, out);
                            out.push(GpuStmt::Assign {
                                target: gplace,
                                value: val,
                            });
                        }
                        return;
                    }
                }
                if let Rvalue::Use(Operand::FuncRef(fid)) = rvalue {
                    if place.projections.is_empty() {
                        state.const_fn_locals.insert(place.local, *fid);
                    }
                    return;
                }
                let Some(val) = self.lower_rvalue(mfn, rvalue, state, *span, out) else {
                    return;
                };
                if let Some(gplace) = self.lower_place(mfn, place, state, *span, out) {
                    out.push(GpuStmt::Assign {
                        target: gplace,
                        value: val,
                    });
                }
            }
            Statement::Swap { a, b, span } => {
                let ty = self.place_type(mfn, a);
                let Some(gty) = self.lower_type(&ty) else {
                    return;
                };
                if let (Some(ga), Some(gb)) = (
                    self.lower_place(mfn, a, state, *span, out),
                    self.lower_place(mfn, b, state, *span, out),
                ) {
                    let tmp = state.alloc_synth();
                    out.push(GpuStmt::Let {
                        id: tmp,
                        name: format!("_swp_{tmp}"),
                        ty: gty,
                        init: self.place_to_expr(&ga),
                        mutable: false,
                    });
                    out.push(GpuStmt::Assign {
                        target: ga,
                        value: self.place_to_expr(&gb),
                    });
                    out.push(GpuStmt::Assign {
                        target: gb,
                        value: GpuExpr::Local(tmp),
                    });
                }
            }
            Statement::Drop { .. }
            | Statement::StorageLive { .. }
            | Statement::StorageDead { .. }
            | Statement::Assert { .. }
            | Statement::Nop { .. } => {}
            other => {
                self.fail(
                    other.span(),
                    &mfn.name,
                    "host_operation",
                    format!("unsupported GPU statement {other:?} (missing feature: host_operation)"),
                );
            }
        }
    }

}
