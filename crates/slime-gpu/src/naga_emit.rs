//! Lowers validated `GpuModule` IR into `naga::Module`, validates strictly with
//! `naga::valid::Validator`, and emits **WGSL**, **SPIR-V**, **MSL**, and **HLSL**.

use std::collections::HashMap;
use std::num::NonZeroU32;

use naga::valid::{Capabilities, ModuleInfo, ValidationFlags, Validator};
use naga::{
    AddressSpace, ArraySize, Barrier, BinaryOperator, Binding, Block, BuiltIn, Constant,
    DerivativeAxis, DerivativeControl, EntryPoint, Expression, Function, FunctionArgument,
    FunctionResult, GlobalVariable, Handle, ImageClass, ImageDimension, Interpolation, Literal,
    LocalVariable, MathFunction, Module, Range, ResourceBinding, SampleLevel, Sampling, Scalar,
    ScalarKind, ShaderStage, Span, Statement, StorageAccess, StructMember, SwizzleComponent, Type,
    TypeInner, UnaryOperator, VectorSize,
};

use crate::error::{GpuError, GpuErrorKind};
use crate::ir::{
    GpuAddressSpace, GpuBarrier, GpuBinaryOp, GpuBuiltin, GpuExpr, GpuFuncId, GpuGlobalId,
    GpuIoBinding, GpuLiteral, GpuMathFn, GpuModule, GpuPlace, GpuPlaceProj, GpuPlaceRoot,
    GpuSampleMode, GpuScalar, GpuStage, GpuStmt, GpuStructId, GpuTextureKind, GpuType,
    GpuUnaryOp, GpuVecSize,
};
use crate::layout::{compute_struct_layout, compute_type_layout, referenced_globals_from, LayoutRule, MetalBindingEntry};

/// Compilation options controlling Naga validation and backend codegen.
#[derive(Clone, Debug)]
pub struct CompileOptions {
    /// Naga capabilities mask (default: WebGPU baseline `Capabilities::default()`).
    pub capabilities: Capabilities,
    /// Re-parse emitted WGSL with `naga::front::wgsl` and re-validate (round-trip check).
    pub verify_wgsl_roundtrip: bool,
    /// SPIR-V target version `(major, minor)`. Default: `(1, 3)`.
    pub spv_version: (u8, u8),
    /// Negate vertex position.y for Y-up with positive-height Vulkan viewports.
    pub spv_adjust_coordinate_space: bool,
    /// Emit Vulkan combined image samplers at the texture bindings.
    pub spv_combined_samplers: bool,
    /// Metal Shading Language version `(major, minor)`. Default: `(2, 1)`.
    pub msl_version: (u8, u8),
    /// Zero-initialize MSL threadgroup variables in entry-point prologues. Default: `true`.
    pub msl_zero_init_workgroup: bool,
    /// Inject Naga's `LOOP_IS_BOUNDED` guard inside MSL loops. Default: `true`.
    pub msl_force_loop_bounding: bool,
    /// HLSL Shader Model. Default: `V5_1`.
    pub hlsl_shader_model: naga::back::hlsl::ShaderModel,
    /// Floating-point exactness profile (`None` defaults to portable exact 0-ULP mode).
    pub exact_profile: Option<crate::exact::ChipExactnessProfile>,
}

impl Default for CompileOptions {
    fn default() -> Self {
        Self {
            capabilities: Capabilities::default(),
            verify_wgsl_roundtrip: true,
            spv_version: (1, 3),
            spv_adjust_coordinate_space: true,
            spv_combined_samplers: false,
            msl_version: (2, 1),
            msl_zero_init_workgroup: true,
            msl_force_loop_bounding: true,
            hlsl_shader_model: naga::back::hlsl::ShaderModel::V5_1,
            exact_profile: None,
        }
    }
}

impl CompileOptions {
    /// Apply an explicit [`crate::exact::ChipExactnessProfile`] (e.g. startup-verified native ops).
    pub fn with_exact_profile(mut self, profile: crate::exact::ChipExactnessProfile) -> Self {
        self.exact_profile = Some(profile);
        self
    }

    /// Explicitly opt into `@within(ulps)` relaxed native GPU math for speed-critical shaders.
    pub fn with_within_ulps(mut self, ulps: u32) -> Self {
        let mut profile = crate::exact::ChipExactnessProfile::portable_exact();
        profile.precision = crate::exact::FloatPrecision::from_ulps(ulps);
        self.exact_profile = Some(profile);
        self
    }

    /// Configure Naga capabilities and backend target versions for modern GPU features.
    pub fn with_features(features: crate::capabilities::GpuFeatureFlags) -> Self {
        let mut opts = Self::default();
        if features.contains(crate::capabilities::GpuFeatureFlags::SUBGROUPS)
            || features.contains(crate::capabilities::GpuFeatureFlags::SUBGROUP_BALLOT)
            || features.contains(crate::capabilities::GpuFeatureFlags::SUBGROUP_ARITHMETIC)
            || features.contains(crate::capabilities::GpuFeatureFlags::SUBGROUP_SHUFFLE)
        {
            opts.capabilities |= Capabilities::SUBGROUP | Capabilities::SUBGROUP_BARRIER;
            opts.spv_version = (1, 3);
            opts.msl_version = (2, 4);
            opts.hlsl_shader_model = naga::back::hlsl::ShaderModel::V6_0;
        }
        if features.contains(crate::capabilities::GpuFeatureFlags::STORAGE_ATOMICS_F32) {
            opts.capabilities |= Capabilities::SHADER_FLOAT32_ATOMIC;
        }
        opts
    }
}

/// Convert IEEE-754 binary16 bits into exact IEEE-754 binary32.
pub(crate) fn f16_bits_to_f32(bits: u16) -> f32 {
    let sign = u32::from((bits >> 15) & 1) << 31;
    let exp = u32::from((bits >> 10) & 0x1f);
    let frac = u32::from(bits & 0x3ff);
    let f32_bits = if exp == 0 {
        if frac == 0 {
            sign
        } else {
            let mut e: i32 = -14;
            let mut m = frac;
            while (m & 0x400) == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x3ff;
            sign | (((e + 127) as u32) << 23) | (m << 13)
        }
    } else if exp == 31 {
        sign | 0x7f80_0000 | (frac << 13)
    } else {
        sign | ((exp + 112) << 23) | (frac << 13)
    };
    f32::from_bits(f32_bits)
}

/// All validated shader outputs produced from one [`GpuModule`].
#[derive(Clone, Debug)]
pub struct EmittedShaders {
    /// Validated `naga::Module` IR.
    pub naga_module: Module,
    /// Naga validation metadata.
    pub module_info: ModuleInfo,
    /// Emitted WebGPU Shading Language source.
    pub wgsl: String,
    /// Emitted SPIR-V binary word stream (`u32`).
    pub spirv_words: Vec<u32>,
    /// Physical combined descriptors, empty for separate sampler output.
    pub spirv_combined_samplers: Vec<crate::SpirvCombinedSampler>,
    /// Emitted Metal Shading Language source.
    pub msl: String,
    /// Actual Metal entry symbols, ordered like `naga_module.entry_points`.
    pub msl_entry_names: Vec<String>,
    /// Resource slots assigned separately for each Metal entry point.
    pub msl_bindings: Vec<MetalBindingEntry>,
    /// Emitted HLSL source.
    pub hlsl: String,
    /// Actual HLSL entry symbols, ordered like `naga_module.entry_points`.
    pub hlsl_entry_names: Vec<String>,
}

impl EmittedShaders {
    /// Convert SPIR-V words into little-endian raw bytes for `.spv` files or Vulkan APIs.
    pub fn spirv_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.spirv_words.len() * 4);
        for word in &self.spirv_words {
            out.extend_from_slice(&word.to_le_bytes());
        }
        out
    }
}

struct NagaLowerer<'a> {
    src: &'a GpuModule,
    naga: Module,
    div_rn: Option<Handle<Function>>,
    normalize: HashMap<GpuVecSize, Handle<Function>>,
    struct_types: HashMap<(GpuStructId, Option<LayoutRule>), Handle<Type>>,
    std140_wrappers: HashMap<String, Handle<Type>>,
    std140_aligned_structs: Vec<(Handle<Type>, u32)>,
    scalar_types: HashMap<GpuScalar, Handle<Type>>,
    vec_types: HashMap<(GpuVecSize, GpuScalar), Handle<Type>>,
    mat_types: HashMap<(GpuVecSize, GpuVecSize), Handle<Type>>,
    const_handles: Vec<Handle<Constant>>,
    global_handles: Vec<Handle<GlobalVariable>>,
    func_handles: HashMap<GpuFuncId, Handle<Function>>,
    specialized_handles: HashMap<(GpuFuncId, Vec<Option<GpuGlobalId>>), Handle<Function>>,
    span_table: Vec<crate::ir::GpuSpan>,
    hlsl_cas_mode: bool,
    hlsl_cas_count: usize,
    hlsl_split_struct_array_stores: bool,
    exact_importer: crate::exact::naga_import::ExactHelperImporter,
    exact_profile: crate::exact::ChipExactnessProfile,
}

impl<'a> NagaLowerer<'a> {
    fn new(src: &'a GpuModule) -> Self {
        Self {
            src,
            naga: Module::default(),
            div_rn: None,
            normalize: HashMap::new(),
            struct_types: HashMap::new(),
            std140_wrappers: HashMap::new(),
            std140_aligned_structs: Vec::new(),
            scalar_types: HashMap::new(),
            vec_types: HashMap::new(),
            mat_types: HashMap::new(),
            const_handles: Vec::new(),
            global_handles: Vec::new(),
            func_handles: HashMap::new(),
            specialized_handles: HashMap::new(),
            span_table: Vec::new(),
            hlsl_cas_mode: false,
            hlsl_cas_count: 0,
            hlsl_split_struct_array_stores: false,
            exact_importer: crate::exact::naga_import::ExactHelperImporter::default(),
            exact_profile: crate::exact::ChipExactnessProfile::portable_exact(),
        }
    }

    // Each leaf uses one type for its arguments and return value. Those
    // are its only references to module types. All expressions are local.
    fn math_leaf(
        &mut self,
        name: &str,
        source: &str,
        ty: &GpuType,
    ) -> Result<Handle<Function>, GpuError> {
        let library = naga::front::wgsl::parse_str(source).map_err(|e| {
            GpuError::with_context(GpuErrorKind::Lowering, name, e.emit_to_string(source))
        })?;
        let mut helper = library.functions.into_inner().pop().expect("math helper");
        let ty = self.intern_type(ty, None)?;
        for arg in &mut helper.arguments {
            arg.ty = ty;
        }
        helper.result.as_mut().expect("math result").ty = ty;
        Ok(self.naga.functions.append(helper, Span::UNDEFINED))
    }

    fn div_rn_helper(&mut self) -> Result<Handle<Function>, GpuError> {
        if let Some(handle) = self.div_rn {
            return Ok(handle);
        }
        let source = crate::wgsl_embeds::gunzip_str(crate::wgsl_embeds::DIV_RN_WGSL_GZ);
        let handle = self.math_leaf("div_rn", &source, &GpuType::f32())?;
        self.div_rn = Some(handle);
        Ok(handle)
    }

    fn normalize_helper(&mut self, ty: GpuType) -> Result<Handle<Function>, GpuError> {
        let GpuType::Vector { size, scalar: GpuScalar::F32 } = ty else {
            return Err(GpuError::with_context(
                GpuErrorKind::Lowering, "normalize", "expected a floating-point vector",
            ));
        };
        if let Some(&handle) = self.normalize.get(&size) {
            return Ok(handle);
        }
        let source = crate::wgsl_embeds::gunzip_str(crate::wgsl_embeds::NORMALIZE_WGSL_GZ)
            .replace("WIDTH", &size.count().to_string());
        let handle = self.math_leaf("normalize", &source, &ty)?;
        self.normalize.insert(size, handle);
        Ok(handle)
    }

    fn has_storage_params(&self, fid: GpuFuncId) -> bool {
        self.src.storage_params.keys().any(|&(f, _)| f == fid.0)
    }

    fn get_or_lower_specialized(
        &mut self,
        fid: GpuFuncId,
        bindings: Vec<Option<GpuGlobalId>>,
    ) -> Result<Handle<Function>, GpuError> {
        let key = (fid, bindings);
        if let Some(&h) = self.specialized_handles.get(&key) {
            return Ok(h);
        }
        let suffix: Vec<String> = key
            .1
            .iter()
            .filter_map(|opt| opt.map(|gid| format!("g{}", gid.0)))
            .collect();
        let spec_name = format!("{}_{}", self.src.functions[fid.0 as usize].name, suffix.join("_"));
        let fspan = self.src.func_span(fid);
        let f = self
            .lower_function_with(fid, false, &key.1, Some(spec_name))
            .map_err(|e| if e.span.is_some() { e } else { e.with_span(fspan) })?;
        let nspan = self.record_span(fspan);
        let fh = self.naga.functions.append(f, nspan);
        self.specialized_handles.insert(key, fh);
        Ok(fh)
    }

    fn record_span(&mut self, gpu_span: Option<crate::ir::GpuSpan>) -> Span {
        let Some(gs) = gpu_span else {
            return Span::UNDEFINED;
        };
        let id = (self.span_table.len() as u32) + 1;
        self.span_table.push(gs);
        Span::new(id, id)
    }

    fn lower_scalar(s: GpuScalar) -> Scalar {
        match s {
            GpuScalar::Bool => Scalar::BOOL,
            GpuScalar::I32 => Scalar::I32,
            GpuScalar::U32 => Scalar::U32,
            // Naga 24 lacks native f16 scalar storage; lower via f32 + QuantizeToF16 fallback.
            GpuScalar::F16 | GpuScalar::F32 => Scalar::F32,
        }
    }

    fn lower_vec_size(s: GpuVecSize) -> VectorSize {
        match s {
            GpuVecSize::Bi => VectorSize::Bi,
            GpuVecSize::Tri => VectorSize::Tri,
            GpuVecSize::Quad => VectorSize::Quad,
        }
    }

    fn intern_scalar(&mut self, s: GpuScalar) -> Handle<Type> {
        if let Some(&h) = self.scalar_types.get(&s) {
            return h;
        }
        let h = self.naga.types.insert(
            Type {
                name: None,
                inner: TypeInner::Scalar(Self::lower_scalar(s)),
            },
            Span::UNDEFINED,
        );
        self.scalar_types.insert(s, h);
        h
    }

    fn intern_vec(&mut self, size: GpuVecSize, scalar: GpuScalar) -> Handle<Type> {
        let key = (size, scalar);
        if let Some(&h) = self.vec_types.get(&key) {
            return h;
        }
        let h = self.naga.types.insert(
            Type {
                name: None,
                inner: TypeInner::Vector {
                    size: Self::lower_vec_size(size),
                    scalar: Self::lower_scalar(scalar),
                },
            },
            Span::UNDEFINED,
        );
        self.vec_types.insert(key, h);
        h
    }

    fn intern_mat(&mut self, cols: GpuVecSize, rows: GpuVecSize) -> Handle<Type> {
        let key = (cols, rows);
        if let Some(&h) = self.mat_types.get(&key) {
            return h;
        }
        let h = self.naga.types.insert(
            Type {
                name: None,
                inner: TypeInner::Matrix {
                    columns: Self::lower_vec_size(cols),
                    rows: Self::lower_vec_size(rows),
                    scalar: Scalar::F32,
                },
            },
            Span::UNDEFINED,
        );
        self.mat_types.insert(key, h);
        h
    }

    fn needs_std140_array_wrapper(elem: &GpuType) -> bool {
        matches!(
            elem,
            GpuType::Scalar(_)
                | GpuType::Vector {
                    size: GpuVecSize::Bi,
                    ..
                }
        )
    }

    fn intern_std140_array_elem(&mut self, elem: &GpuType) -> Result<Handle<Type>, GpuError> {
        let (key, elem_ty, elem_size) = match elem {
            GpuType::Scalar(s) => {
                let tag = match s {
                    GpuScalar::Bool => "Bool",
                    GpuScalar::I32 => "I",
                    GpuScalar::U32 => "U",
                    GpuScalar::F16 => "H",
                    GpuScalar::F32 => "F",
                };
                (format!("SlimeUniformElem{tag}"), self.intern_scalar(*s), 4u32)
            }
            GpuType::Vector {
                size: GpuVecSize::Bi,
                scalar,
            } => {
                let tag = match scalar {
                    GpuScalar::Bool => "VecTwoBool",
                    GpuScalar::I32 => "VecTwoI",
                    GpuScalar::U32 => "VecTwoU",
                    GpuScalar::F16 => "VecTwoH",
                    GpuScalar::F32 => "VecTwoF",
                };
                (
                    format!("SlimeUniformElem{tag}"),
                    self.intern_vec(GpuVecSize::Bi, *scalar),
                    8u32,
                )
            }
            _ => return self.intern_type(elem, Some(LayoutRule::Std140)),
        };
        if let Some(&h) = self.std140_wrappers.get(&key) {
            return Ok(h);
        }
        let u32_ty = self.intern_scalar(GpuScalar::U32);
        let mut members = vec![StructMember {
            name: Some("value".into()),
            ty: elem_ty,
            binding: None,
            offset: 0,
        }];
        let mut offset = elem_size;
        let mut pad_idx = 0u32;
        while offset < 16 {
            members.push(StructMember {
                name: Some(format!("pad{pad_idx}")),
                ty: u32_ty,
                binding: None,
                offset,
            });
            offset += 4;
            pad_idx += 1;
        }
        let h = self.naga.types.insert(
            Type {
                name: Some(key.clone()),
                inner: TypeInner::Struct { members, span: 16 },
            },
            Span::UNDEFINED,
        );
        self.std140_wrappers.insert(key, h);
        self.std140_aligned_structs.push((h, 16));
        Ok(h)
    }

    fn intern_std140_mat_bi(&mut self, cols: GpuVecSize) -> Handle<Type> {
        let count = cols.count();
        let tag = match cols {
            GpuVecSize::Bi => "Two",
            GpuVecSize::Tri => "Three",
            GpuVecSize::Quad => "Four",
        };
        let key = format!("SlimeUniformMat{tag}ByTwo");
        if let Some(&h) = self.std140_wrappers.get(&key) {
            return h;
        }
        let vec2_ty = self.intern_vec(GpuVecSize::Bi, GpuScalar::F32);
        let u32_ty = self.intern_scalar(GpuScalar::U32);
        let mut members = Vec::with_capacity(count as usize * 3);
        for c in 0..count {
            let base = c * 16;
            members.push(StructMember {
                name: Some(format!("c{c}")),
                ty: vec2_ty,
                binding: None,
                offset: base,
            });
            members.push(StructMember {
                name: Some(format!("pad{c}a")),
                ty: u32_ty,
                binding: None,
                offset: base + 8,
            });
            members.push(StructMember {
                name: Some(format!("pad{c}b")),
                ty: u32_ty,
                binding: None,
                offset: base + 12,
            });
        }
        let h = self.naga.types.insert(
            Type {
                name: Some(key.clone()),
                inner: TypeInner::Struct {
                    members,
                    span: count * 16,
                },
            },
            Span::UNDEFINED,
        );
        self.std140_wrappers.insert(key, h);
        self.std140_aligned_structs.push((h, 16));
        h
    }

    fn intern_type(
        &mut self,
        ty: &GpuType,
        layout_rule: Option<LayoutRule>,
    ) -> Result<Handle<Type>, GpuError> {
        match ty {
            GpuType::Unit => Err(GpuError::new(
                GpuErrorKind::Lowering,
                "unit type `()` cannot be materialized as a Naga Type handle",
            )),
            GpuType::Scalar(s) => Ok(self.intern_scalar(*s)),
            GpuType::Vector { size, scalar } => Ok(self.intern_vec(*size, *scalar)),
            GpuType::Matrix {
                cols,
                rows: GpuVecSize::Bi,
            } if layout_rule == Some(LayoutRule::Std140) => Ok(self.intern_std140_mat_bi(*cols)),
            GpuType::Matrix { cols, rows } => Ok(self.intern_mat(*cols, *rows)),
            GpuType::Array { elem, len } => {
                let base = if layout_rule == Some(LayoutRule::Std140)
                    && Self::needs_std140_array_wrapper(elem)
                {
                    self.intern_std140_array_elem(elem)?
                } else {
                    self.intern_type(elem, layout_rule)?
                };
                let nz = NonZeroU32::new(*len).ok_or_else(|| {
                    GpuError::new(GpuErrorKind::Lowering, "fixed array length must be >= 1")
                })?;
                let rule = layout_rule.unwrap_or(LayoutRule::Std430);
                let tl = compute_type_layout(self.src, ty, rule)?;
                let mut stride = tl.stride.ok_or_else(|| {
                    GpuError::new(GpuErrorKind::Lowering, "missing array stride")
                })?;
                if matches!(elem.as_ref(), GpuType::Scalar(GpuScalar::F16)) {
                    stride = stride.max(4);
                }
                Ok(self.naga.types.insert(
                    Type {
                        name: None,
                        inner: TypeInner::Array {
                            base,
                            size: ArraySize::Constant(nz),
                            stride,
                        },
                    },
                    Span::UNDEFINED,
                ))
            }
            GpuType::RuntimeArray { elem } => {
                let base = self.intern_type(elem, layout_rule)?;
                let tl = compute_type_layout(self.src, ty, LayoutRule::Std430)?;
                let mut stride = tl.stride.ok_or_else(|| {
                    GpuError::new(GpuErrorKind::Lowering, "missing runtime array stride")
                })?;
                if matches!(elem.as_ref(), GpuType::Scalar(GpuScalar::F16)) {
                    stride = stride.max(4);
                }
                Ok(self.naga.types.insert(
                    Type {
                        name: None,
                        inner: TypeInner::Array {
                            base,
                            size: ArraySize::Dynamic,
                            stride,
                        },
                    },
                    Span::UNDEFINED,
                ))
            }
            GpuType::Struct(sid) => self.intern_struct(*sid, layout_rule),
            GpuType::Texture(kind) => {
                let (dim, class) = match kind {
                    GpuTextureKind::Float2d => (
                        ImageDimension::D2,
                        ImageClass::Sampled { kind: ScalarKind::Float, multi: false },
                    ),
                    GpuTextureKind::FloatCube => (
                        ImageDimension::Cube,
                        ImageClass::Sampled { kind: ScalarKind::Float, multi: false },
                    ),
                    GpuTextureKind::Depth2d => {
                        (ImageDimension::D2, ImageClass::Depth { multi: false })
                    }
                    GpuTextureKind::Storage2d { format, read, write } => {
                        let nf = match format {
                            crate::ir::GpuStorageFormat::R32Uint => naga::StorageFormat::R32Uint,
                            crate::ir::GpuStorageFormat::R32Sint => naga::StorageFormat::R32Sint,
                            crate::ir::GpuStorageFormat::R32Float => naga::StorageFormat::R32Float,
                            crate::ir::GpuStorageFormat::Rgba8Unorm => naga::StorageFormat::Rgba8Unorm,
                            crate::ir::GpuStorageFormat::Rgba32Float => naga::StorageFormat::Rgba32Float,
                        };
                        let mut access = StorageAccess::empty();
                        if *read { access |= StorageAccess::LOAD; }
                        if *write { access |= StorageAccess::STORE; }
                        (ImageDimension::D2, ImageClass::Storage { format: nf, access })
                    }
                };
                Ok(self.naga.types.insert(
                    Type { name: None, inner: TypeInner::Image { dim, arrayed: false, class } },
                    Span::UNDEFINED,
                ))
            }
            GpuType::Sampler { comparison } => Ok(self.naga.types.insert(
                Type { name: None, inner: TypeInner::Sampler { comparison: *comparison } },
                Span::UNDEFINED,
            )),
            GpuType::Atomic(s) => Ok(self.naga.types.insert(
                Type { name: None, inner: TypeInner::Atomic(Self::lower_scalar(*s)) },
                Span::UNDEFINED,
            )),
        }
    }

    fn intern_struct(
        &mut self,
        sid: GpuStructId,
        layout_rule: Option<LayoutRule>,
    ) -> Result<Handle<Type>, GpuError> {
        let key = (sid, layout_rule);
        if let Some(&h) = self.struct_types.get(&key) {
            return Ok(h);
        }
        let def = self.src.structs.get(sid.0 as usize).ok_or_else(|| {
            GpuError::new(GpuErrorKind::Lowering, format!("unknown struct id {}", sid.0))
        })?;
        // Use layout_rule for buffer structs, Std430 for IO/value structs (offsets preserved cleanly).
        let rule = layout_rule.unwrap_or(LayoutRule::Std430);
        let sl = compute_struct_layout(self.src, sid, rule)?;
        let is_io_struct = def.fields.iter().any(|f| f.binding.is_some());

        let mut members = Vec::with_capacity(def.fields.len());
        for (i, field) in def.fields.iter().enumerate() {
            let fty = self.intern_type(&field.ty, layout_rule)?;
            let binding = field.binding.map(|b| Self::lower_binding(b, &field.ty, false));
            members.push(StructMember {
                name: Some(field.name.clone()),
                ty: fty,
                binding,
                offset: sl.fields[i].offset,
            });
        }
        let span = sl.size.unwrap_or_else(|| {
            sl.fields
                .last()
                .map(|f| f.offset + f.stride.unwrap_or(0))
                .unwrap_or(0)
        });
        // Add explicit trailing u32 pad members for Std140 structs so MSL (which
        // omits struct tail padding) and WGSL match `StructLayout::size` identically.
        if layout_rule == Some(LayoutRule::Std140) && !is_io_struct {
            if let (Some(total), Some(last_field), Some(last_def)) =
                (sl.size, sl.fields.last(), def.fields.last())
            {
                let natural_end = last_field.offset + last_field.size.unwrap_or(0);
                let trailing_vec3_auto_padded = matches!(
                    last_def.ty,
                    GpuType::Vector {
                        size: GpuVecSize::Tri,
                        ..
                    }
                ) && total == natural_end + 4;
                if total > natural_end && !trailing_vec3_auto_padded {
                    let u32_ty = self.intern_scalar(GpuScalar::U32);
                    let mut offset = natural_end;
                    let mut pad_idx = 0u32;
                    while offset + 4 <= total {
                        members.push(StructMember {
                            name: Some(format!("_pad_tail{pad_idx}")),
                            ty: u32_ty,
                            binding: None,
                            offset,
                        });
                        offset += 4;
                        pad_idx += 1;
                    }
                }
            }
        }
        let alt_exists = self
            .struct_types
            .keys()
            .any(|(other_sid, other_rule)| *other_sid == sid && *other_rule != layout_rule);
        let name = if alt_exists && !is_io_struct {
            match layout_rule {
                Some(LayoutRule::Std140) => format!("{}_std140", def.name),
                Some(LayoutRule::Std430) => format!("{}_std430", def.name),
                None => def.name.clone(),
            }
        } else {
            def.name.clone()
        };
        let nspan = self.record_span(self.src.struct_span(sid));
        let h = self.naga.types.insert(
            Type {
                name: Some(name),
                inner: TypeInner::Struct { members, span },
            },
            nspan,
        );
        if layout_rule == Some(LayoutRule::Std140) && !is_io_struct && sl.align >= 16 {
            self.std140_aligned_structs.push((h, sl.align));
        }
        self.struct_types.insert(key, h);
        Ok(h)
    }

    fn lower_binding(binding: GpuIoBinding, ty: &GpuType, is_vertex_input: bool) -> Binding {
        match binding {
            GpuIoBinding::Builtin(b) => Binding::BuiltIn(match b {
                GpuBuiltin::VertexIndex => BuiltIn::VertexIndex,
                GpuBuiltin::InstanceIndex => BuiltIn::InstanceIndex,
                GpuBuiltin::Position => BuiltIn::Position { invariant: false },
                GpuBuiltin::FrontFacing => BuiltIn::FrontFacing,
                GpuBuiltin::FragDepth => BuiltIn::FragDepth,
                GpuBuiltin::GlobalInvocationId => BuiltIn::GlobalInvocationId,
                GpuBuiltin::LocalInvocationId => BuiltIn::LocalInvocationId,
                GpuBuiltin::LocalInvocationIndex => BuiltIn::LocalInvocationIndex,
                GpuBuiltin::WorkgroupId => BuiltIn::WorkGroupId,
                GpuBuiltin::NumWorkgroups => BuiltIn::NumWorkGroups,
                GpuBuiltin::SubgroupSize => BuiltIn::SubgroupSize,
                GpuBuiltin::SubgroupInvocationId => BuiltIn::SubgroupInvocationId,
                GpuBuiltin::SubgroupId => BuiltIn::SubgroupId,
                GpuBuiltin::NumSubgroups => BuiltIn::NumSubgroups,
            }),
            GpuIoBinding::FlatLocation(location) => Binding::Location {
                location,
                second_blend_source: false,
                interpolation: if is_vertex_input {
                    None
                } else {
                    Some(Interpolation::Flat)
                },
                sampling: None,
            },
            GpuIoBinding::Location(location) => {
                if is_vertex_input {
                    return Binding::Location {
                        location,
                        second_blend_source: false,
                        interpolation: None,
                        sampling: None,
                    };
                }
                let scalar = match ty {
                    GpuType::Scalar(s) => Some(*s),
                    GpuType::Vector { scalar, .. } => Some(*scalar),
                    _ => None,
                };
                let (interpolation, sampling) = match scalar {
                    Some(GpuScalar::I32 | GpuScalar::U32) => (Some(Interpolation::Flat), None),
                    Some(GpuScalar::F16 | GpuScalar::F32) => {
                        (Some(Interpolation::Perspective), Some(Sampling::Center))
                    }
                    _ => (None, None),
                };
                Binding::Location {
                    location,
                    second_blend_source: false,
                    interpolation,
                    sampling,
                }
            }
        }
    }

    fn lower_constants(&mut self) -> Result<(), GpuError> {
        for c in &self.src.constants {
            let (scalar, lit) = match c.value {
                GpuLiteral::Bool(v) => (GpuScalar::Bool, Literal::Bool(v)),
                GpuLiteral::I32(v) => (GpuScalar::I32, Literal::I32(v)),
                GpuLiteral::U32(v) => (GpuScalar::U32, Literal::U32(v)),
                GpuLiteral::F16(bits) => (GpuScalar::F32, Literal::F32(f16_bits_to_f32(bits))),
                GpuLiteral::F32(v) => (GpuScalar::F32, Literal::F32(v)),
            };
            let ty = self.intern_scalar(scalar);
            let init = self
                .naga
                .global_expressions
                .append(Expression::Literal(lit), Span::UNDEFINED);
            let ch = self.naga.constants.append(
                Constant {
                    name: Some(c.name.clone()),
                    ty,
                    init,
                },
                Span::UNDEFINED,
            );
            self.const_handles.push(ch);
        }
        Ok(())
    }

    fn lower_globals(&mut self) -> Result<(), GpuError> {
        for (gi, g) in self.src.globals.iter().enumerate() {
            let gspan = self.src.global_span(GpuGlobalId(gi as u32));
            let (space, rule, binding) = match g.space {
                GpuAddressSpace::Uniform => (
                    AddressSpace::Uniform,
                    LayoutRule::Std140,
                    Some(ResourceBinding {
                        group: g.group,
                        binding: g.binding,
                    }),
                ),
                GpuAddressSpace::StorageRead => (
                    AddressSpace::Storage {
                        access: StorageAccess::LOAD,
                    },
                    LayoutRule::Std430,
                    Some(ResourceBinding {
                        group: g.group,
                        binding: g.binding,
                    }),
                ),
                GpuAddressSpace::StorageReadWrite => (
                    AddressSpace::Storage {
                        access: StorageAccess::LOAD | StorageAccess::STORE,
                    },
                    LayoutRule::Std430,
                    Some(ResourceBinding {
                        group: g.group,
                        binding: g.binding,
                    }),
                ),
                GpuAddressSpace::Handle => (
                    AddressSpace::Handle,
                    LayoutRule::Std430,
                    Some(ResourceBinding {
                        group: g.group,
                        binding: g.binding,
                    }),
                ),
                GpuAddressSpace::WorkGroup => (AddressSpace::WorkGroup, LayoutRule::Std430, None),
            };
            let ty = self
                .intern_type(&g.ty, Some(rule))
                .map_err(|e| if e.span.is_some() { e } else { e.with_span(gspan) })?;
            let nspan = self.record_span(gspan);
            let h = self.naga.global_variables.append(
                GlobalVariable {
                    name: Some(g.name.clone()),
                    space,
                    binding,
                    ty,
                    init: None,
                },
                nspan,
            );
            self.global_handles.push(h);
        }
        Ok(())
    }

    fn lower_all(&mut self) -> Result<(), GpuError> {
        self.lower_constants()?;
        self.lower_globals()?;

        // Lower helpers first (and resolve call dependencies via topological DFS).
        let mut order = Vec::with_capacity(self.src.functions.len());
        let mut visited = vec![false; self.src.functions.len()];
        for i in 0..self.src.functions.len() {
            if self.src.functions[i].stage.is_none() {
                self.topo_helpers(GpuFuncId(i as u32), &mut visited, &mut order);
            }
        }
        for fid in order {
            if self.has_storage_params(fid) {
                continue;
            }
            let fspan = self.src.func_span(fid);
            let f = self
                .lower_function_with(fid, false, &[], None)
                .map_err(|e| if e.span.is_some() { e } else { e.with_span(fspan) })?;
            let nspan = self.record_span(fspan);
            let fh = self.naga.functions.append(f, nspan);
            self.func_handles.insert(fid, fh);
        }

        // Now lower entry points.
        for i in 0..self.src.functions.len() {
            if let Some(stage) = self.src.functions[i].stage {
                let fid = GpuFuncId(i as u32);
                let fspan = self.src.func_span(fid);
                let src_fn = &self.src.functions[i];
                let function = self
                    .lower_function_with(fid, true, &[], None)
                    .map_err(|e| if e.span.is_some() { e } else { e.with_span(fspan) })?;
                let naga_stage = match stage {
                    GpuStage::Vertex => ShaderStage::Vertex,
                    GpuStage::Fragment => ShaderStage::Fragment,
                    GpuStage::Compute => ShaderStage::Compute,
                };
                let workgroup_size = src_fn.workgroup_size.unwrap_or([0, 0, 0]);
                self.naga.entry_points.push(EntryPoint {
                    name: src_fn.name.clone(),
                    stage: naga_stage,
                    early_depth_test: None,
                    workgroup_size,
                    workgroup_size_overrides: None,
                    function,
                });
            }
        }
        Ok(())
    }

    fn topo_helpers(&self, fid: GpuFuncId, visited: &mut [bool], order: &mut Vec<GpuFuncId>) {
        let idx = fid.0 as usize;
        if visited[idx] {
            return;
        }
        visited[idx] = true;
        let mut callees = Vec::new();
        collect_callees(&self.src.functions[idx].body, &mut callees);
        for c in callees {
            if let Some(cf) = self.src.functions.get(c.0 as usize) {
                if cf.stage.is_none() {
                    self.topo_helpers(c, visited, order);
                }
            }
        }
        order.push(fid);
    }

    fn lower_function_with(
        &mut self,
        fid: GpuFuncId,
        is_entry: bool,
        storage_spec: &[Option<GpuGlobalId>],
        name_override: Option<String>,
    ) -> Result<Function, GpuError> {
        let src_fn = &self.src.functions[fid.0 as usize];
        let is_vertex_entry = is_entry && src_fn.stage == Some(GpuStage::Vertex);
        let is_fragment_entry = is_entry && src_fn.stage == Some(GpuStage::Fragment);

        let mut func = Function {
            name: if is_entry {
                None
            } else {
                Some(name_override.unwrap_or_else(|| src_fn.name.clone()))
            },
            ..Function::default()
        };

        let mut param_tys = Vec::with_capacity(src_fn.params.len());
        let mut storage_bindings = HashMap::new();
        let mut param_remap = Vec::with_capacity(src_fn.params.len());
        for (i, p) in src_fn.params.iter().enumerate() {
            param_tys.push(p.ty.clone());
            if let Some(gid) = storage_spec.get(i).copied().flatten() {
                storage_bindings.insert(i as u32, gid);
                param_remap.push(None);
                continue;
            }
            let mut pty = self.intern_type(&p.ty, None)?;
            if p.mutable {
                if is_entry {
                    return Err(GpuError::with_context(GpuErrorKind::Lowering, &src_fn.name,
                        "entry-point arguments cannot be mutable pointers"));
                }
                pty = self.naga.types.insert(Type {
                    name: None,
                    inner: TypeInner::Pointer { base: pty, space: AddressSpace::Function },
                }, Span::UNDEFINED);
            }
            let binding = if is_entry {
                p.binding
                    .map(|b| Self::lower_binding(b, &p.ty, is_vertex_entry))
            } else {
                None
            };
            let arg_idx = func.arguments.len() as u32;
            func.arguments.push(FunctionArgument {
                name: Some(p.name.clone()),
                ty: pty,
                binding,
            });
            param_remap.push(Some(arg_idx));
        }

        if src_fn.ret.ty != GpuType::Unit {
            let rty = self.intern_type(&src_fn.ret.ty, None)?;
            let binding = if is_entry {
                match src_fn.ret.binding {
                    Some(b) => {
                        let raw = Self::lower_binding(b, &src_fn.ret.ty, false);
                        // Fragment color outputs have no interpolation/sampling qualifiers.
                        let adjusted = if is_fragment_entry {
                            match raw {
                                Binding::Location { location, .. } => Binding::Location {
                                    location,
                                    second_blend_source: false,
                                    interpolation: None,
                                    sampling: None,
                                },
                                other => other,
                            }
                        } else {
                            raw
                        };
                        Some(adjusted)
                    }
                    None => None,
                }
            } else {
                None
            };
            func.result = Some(FunctionResult { ty: rty, binding });
        }

        let fn_precision = self.src.precision.fn_mode(fid).join(self.exact_profile.precision);
        let mut ctx = FnCtx {
            lowerer: self,
            func_name: &src_fn.name,
            func: &mut func,
            param_tys,
            storage_bindings,
            param_remap,
            locals: HashMap::new(),
            fn_precision,
        };
        let mut root_block = Block::new();
        ctx.lower_stmts(&src_fn.body, &mut root_block)?;
        func.body = root_block;
        Ok(func)
    }
}

struct FnCtx<'a, 'b> {
    lowerer: &'a mut NagaLowerer<'b>,
    func_name: &'a str,
    func: &'a mut Function,
    param_tys: Vec<GpuType>,
    storage_bindings: HashMap<u32, GpuGlobalId>,
    param_remap: Vec<Option<u32>>,
    locals: HashMap<u32, (Handle<LocalVariable>, GpuType)>,
    fn_precision: crate::exact::FloatPrecision,
}

impl<'a, 'b> FnCtx<'a, 'b> {
    fn emit_expr(&mut self, block: &mut Block, expr: Expression) -> Handle<Expression> {
        let h = self.func.expressions.append(expr, Span::UNDEFINED);
        block.push(Statement::Emit(Range::new_from_bounds(h, h)), Span::UNDEFINED);
        h
    }

    // Give equality predicates their own SSA name at the point of evaluation.
    // Inlining a parenthesized equality into an if condition otherwise emits
    // redundant parentheses, rejected by strict DXC builds.
    fn lower_condition(&mut self, cond: &GpuExpr, block: &mut Block) -> Result<Handle<Expression>, GpuError> {
        let value = self.lower_expr_val(cond, block)?;
        if matches!(self.func.expressions[value], Expression::Binary { op: BinaryOperator::Equal, .. }) {
            self.func.named_expressions.insert(value, format!("predicate_{}", value.index()));
        }
        Ok(value)
    }

    fn append_no_emit(&mut self, expr: Expression) -> Handle<Expression> {
        self.func.expressions.append(expr, Span::UNDEFINED)
    }

    fn infer_expr_type(&self, expr: &GpuExpr) -> Result<GpuType, GpuError> {
        match expr {
            GpuExpr::Located { expr, .. } => self.infer_expr_type(expr),
            GpuExpr::Literal(l) => Ok(match l {
                GpuLiteral::Bool(_) => GpuType::bool(),
                GpuLiteral::I32(_) => GpuType::i32(),
                GpuLiteral::U32(_) => GpuType::u32(),
                GpuLiteral::F16(_) => GpuType::f16(),
                GpuLiteral::F32(_) => GpuType::f32(),
            }),
            GpuExpr::Param(idx) => self
                .param_tys
                .get(*idx as usize)
                .cloned()
                .ok_or_else(|| GpuError::with_context(GpuErrorKind::Lowering, self.func_name, format!("invalid param index {idx}"))),
            GpuExpr::Local(id) => self
                .locals
                .get(id)
                .map(|(_, t)| t.clone())
                .ok_or_else(|| GpuError::with_context(GpuErrorKind::Lowering, self.func_name, format!("unknown local id {id}"))),
            GpuExpr::Global(gid) => self
                .lowerer
                .src
                .globals
                .get(gid.0 as usize)
                .map(|g| g.ty.clone())
                .ok_or_else(|| GpuError::with_context(GpuErrorKind::Lowering, self.func_name, format!("unknown global id {}", gid.0))),
            GpuExpr::Const(cid) => {
                let c = self
                    .lowerer
                    .src
                    .constants
                    .get(cid.0 as usize)
                    .ok_or_else(|| GpuError::with_context(GpuErrorKind::Lowering, self.func_name, format!("unknown const id {}", cid.0)))?;
                Ok(match c.value {
                    GpuLiteral::Bool(_) => GpuType::bool(),
                    GpuLiteral::I32(_) => GpuType::i32(),
                    GpuLiteral::U32(_) => GpuType::u32(),
                    GpuLiteral::F16(_) => GpuType::f16(),
                    GpuLiteral::F32(_) => GpuType::f32(),
                })
            }
            GpuExpr::VectorCompose { size, scalar, .. } => Ok(GpuType::Vector {
                size: *size,
                scalar: *scalar,
            }),
            GpuExpr::MatrixCompose { cols, rows, .. } => Ok(GpuType::Matrix {
                cols: *cols,
                rows: *rows,
            }),
            GpuExpr::ArrayCompose { elem, args } => Ok(GpuType::Array {
                elem: elem.clone().into(),
                len: args.len() as u32,
            }),
            GpuExpr::StructCompose { struct_id, .. } => Ok(GpuType::Struct(*struct_id)),
            GpuExpr::Field { base, index } => match self.infer_expr_type(base)? {
                GpuType::Struct(sid) => {
                    let s = self
                        .lowerer
                        .src
                        .structs
                        .get(sid.0 as usize)
                        .ok_or_else(|| GpuError::with_context(GpuErrorKind::Lowering, self.func_name, format!("unknown struct id {}", sid.0)))?;
                    s.fields
                        .get(*index as usize)
                        .map(|f| f.ty.clone())
                        .ok_or_else(|| GpuError::with_context(GpuErrorKind::Lowering, self.func_name, format!("invalid field index {index} on `{}`", s.name)))
                }
                other => Err(GpuError::with_context(
                    GpuErrorKind::Lowering,
                    self.func_name,
                    format!("field access on non-struct type {other:?}"),
                )),
            },
            GpuExpr::Swizzle { base, components } => {
                let scalar = match self.infer_expr_type(base)? {
                    GpuType::Vector { scalar, .. } => scalar,
                    other => {
                        return Err(GpuError::with_context(
                            GpuErrorKind::Lowering,
                            self.func_name,
                            format!("swizzle on non-vector type {other:?}"),
                        ));
                    }
                };
                match components.len() {
                    1 => Ok(GpuType::Scalar(scalar)),
                    2 => Ok(GpuType::Vector {
                        size: GpuVecSize::Bi,
                        scalar,
                    }),
                    3 => Ok(GpuType::Vector {
                        size: GpuVecSize::Tri,
                        scalar,
                    }),
                    4 => Ok(GpuType::Vector {
                        size: GpuVecSize::Quad,
                        scalar,
                    }),
                    n => Err(GpuError::with_context(
                        GpuErrorKind::Lowering,
                        self.func_name,
                        format!("invalid swizzle length {n}"),
                    )),
                }
            }
            GpuExpr::Index { base, .. } => match self.infer_expr_type(base)? {
                GpuType::Array { elem, .. } | GpuType::RuntimeArray { elem } => match elem.as_ref() {
                GpuType::Atomic(s) => Ok(GpuType::Scalar(*s)),
                other => Ok(other.clone()),
            },
                GpuType::Vector { scalar, .. } => Ok(GpuType::Scalar(scalar)),
                GpuType::Matrix { rows, .. } => Ok(GpuType::Vector {
                    size: rows,
                    scalar: GpuScalar::F32,
                }),
                other => Err(GpuError::with_context(
                    GpuErrorKind::Lowering,
                    self.func_name,
                    format!("cannot index type {other:?}"),
                )),
            },
            GpuExpr::Unary { op, expr } => {
                if *op == GpuUnaryOp::Not {
                    Ok(GpuType::bool())
                } else {
                    self.infer_expr_type(expr)
                }
            }
            GpuExpr::Binary { op, lhs, rhs } => match op {
                GpuBinaryOp::Eq
                | GpuBinaryOp::Ne
                | GpuBinaryOp::Lt
                | GpuBinaryOp::Le
                | GpuBinaryOp::Gt
                | GpuBinaryOp::Ge
                | GpuBinaryOp::And
                | GpuBinaryOp::Or => Ok(GpuType::bool()),
                GpuBinaryOp::Mul => {
                    let lt = self.infer_expr_type(lhs)?;
                    let rt = self.infer_expr_type(rhs)?;
                    match (lt, rt) {
                        (GpuType::Scalar(_), v @ GpuType::Vector { .. })
                        | (v @ GpuType::Vector { .. }, GpuType::Scalar(_)) => Ok(v),
                        (GpuType::Scalar(_), m @ GpuType::Matrix { .. })
                        | (m @ GpuType::Matrix { .. }, GpuType::Scalar(_)) => Ok(m),
                        (GpuType::Matrix { rows, .. }, GpuType::Vector { .. }) => Ok(GpuType::Vector {
                            size: rows,
                            scalar: GpuScalar::F32,
                        }),
                        (GpuType::Vector { .. }, GpuType::Matrix { cols, .. }) => Ok(GpuType::Vector {
                            size: cols,
                            scalar: GpuScalar::F32,
                        }),
                        (GpuType::Matrix { rows, .. }, GpuType::Matrix { cols, .. }) => {
                            Ok(GpuType::Matrix { cols, rows })
                        }
                        (l, _) => Ok(l),
                    }
                }
                _ => {
                    let lt = self.infer_expr_type(lhs)?;
                    let rt = self.infer_expr_type(rhs)?;
                    if matches!(lt, GpuType::Scalar(_)) && matches!(rt, GpuType::Vector { .. }) {
                        Ok(rt)
                    } else {
                        Ok(lt)
                    }
                }
            },
            GpuExpr::Math { func, args } => match func {
                GpuMathFn::Dot | GpuMathFn::Length | GpuMathFn::LengthSq | GpuMathFn::Distance => Ok(GpuType::f32()),
                GpuMathFn::Min
                | GpuMathFn::Max
                | GpuMathFn::Clamp
                | GpuMathFn::Mix
                | GpuMathFn::Smoothstep
                | GpuMathFn::Step
                | GpuMathFn::Atan2
                | GpuMathFn::Hypot
                | GpuMathFn::Pow => {
                    let mut first_ty = None;
                    for a in args {
                        let ty = self.infer_expr_type(a)?;
                        if matches!(ty, GpuType::Vector { .. }) {
                            return Ok(ty);
                        }
                        if first_ty.is_none() {
                            first_ty = Some(ty);
                        }
                    }
                    first_ty.ok_or_else(|| {
                        GpuError::with_context(
                            GpuErrorKind::Lowering,
                            self.func_name,
                            format!("math intrinsic {func:?} requires arguments"),
                        )
                    })
                }
                _ => self.infer_expr_type(
                    args.first().ok_or_else(|| {
                        GpuError::with_context(
                            GpuErrorKind::Lowering,
                            self.func_name,
                            format!("math intrinsic {func:?} requires arguments"),
                        )
                    })?,
                ),
            },
            GpuExpr::IfElse { ty, .. } => Ok(ty.clone()),
            GpuExpr::Sample { mode, .. } => Ok(match mode {
                GpuSampleMode::Compare => GpuType::f32(),
                GpuSampleMode::Auto | GpuSampleMode::Level | GpuSampleMode::Gradient => GpuType::vec4(),
            }),
            GpuExpr::Load { texture, .. } => match self.infer_expr_type(texture)? {
                GpuType::Texture(GpuTextureKind::Depth2d) => Ok(GpuType::f32()),
                GpuType::Texture(_) => Ok(GpuType::vec4()),
                _ => Err(GpuError::with_context(GpuErrorKind::Lowering, self.func_name,
                    "texture load requires a texture handle")),
            },
            GpuExpr::Call { func, .. } => self
                .lowerer
                .src
                .functions
                .get(func.0 as usize)
                .map(|f| f.ret.ty.clone())
                .ok_or_else(|| GpuError::with_context(GpuErrorKind::Lowering, self.func_name, format!("unknown callee id {}", func.0))),
            GpuExpr::Cast { expr, to } | GpuExpr::Bitcast { expr, to } => {
                match self.infer_expr_type(expr)? {
                    GpuType::Vector { size, .. } => Ok(GpuType::Vector { size, scalar: *to }),
                    _ => Ok(GpuType::Scalar(*to)),
                }
            }
            GpuExpr::Select { then_val, .. } => self.infer_expr_type(then_val),
            GpuExpr::Barrier(_) => Ok(GpuType::Unit),
        }
    }

    fn lower_stmts(&mut self, stmts: &[GpuStmt], block: &mut Block) -> Result<(), GpuError> {
        for stmt in stmts {
            match stmt {
                GpuStmt::Let {
                    id,
                    name,
                    ty,
                    init,
                    mutable: _,
                } => {
                    let nty = self.lowerer.intern_type(ty, None)?;
                    let lv = self.func.local_variables.append(
                        LocalVariable {
                            name: Some(name.clone()),
                            ty: nty,
                            init: None,
                        },
                        Span::UNDEFINED,
                    );
                    let init_h = self.lower_expr_val(init, block)?;
                    let ptr_h = self.append_no_emit(Expression::LocalVariable(lv));
                    block.push(
                        Statement::Store {
                            pointer: ptr_h,
                            value: init_h,
                        },
                        Span::UNDEFINED,
                    );
                    self.locals.insert(*id, (lv, ty.clone()));
                }
                GpuStmt::Assign { target, value } => {
                    let ptr = self.lower_place_ptr(target, block)?;
                    let mut val = self.lower_expr_val(value, block)?;
                    let target_ty = self.infer_place_type(target).ok();
                    if target_ty.as_ref().is_some_and(is_f16_type) {
                        val = self.emit_quantize_f16(val, block);
                    }
                    if self.lowerer.hlsl_split_struct_array_stores
                        && self.is_storage_rw_place(target)
                    {
                        if let Some(ref ty) = target_ty {
                            if type_has_fixed_struct_array(self.lowerer.src, ty) {
                                self.emit_hlsl_split_storage_store(ptr, val, ty, block)?;
                                continue;
                            }
                        }
                    }
                    block.push(
                        Statement::Store {
                            pointer: ptr,
                            value: val,
                        },
                        Span::UNDEFINED,
                    );
                }
                GpuStmt::If {
                    cond,
                    then_body,
                    else_body,
                } => {
                    let cond_h = self.lower_condition(cond, block)?;
                    let mut accept = Block::new();
                    self.lower_stmts(then_body, &mut accept)?;
                    let mut reject = Block::new();
                    self.lower_stmts(else_body, &mut reject)?;
                    block.push(
                        Statement::If {
                            condition: cond_h,
                            accept,
                            reject,
                        },
                        Span::UNDEFINED,
                    );
                }
                GpuStmt::Loop { body, continuing } => {
                    let mut nbody = Block::new();
                    self.lower_stmts(body, &mut nbody)?;
                    let mut ncont = Block::new();
                    self.lower_stmts(continuing, &mut ncont)?;
                    block.push(
                        Statement::Loop {
                            body: nbody,
                            continuing: ncont,
                            break_if: None,
                        },
                        Span::UNDEFINED,
                    );
                }
                GpuStmt::For {
                    init,
                    cond,
                    step,
                    body,
                } => {
                    if let Some(i) = init {
                        self.lower_stmts(std::slice::from_ref(i.as_ref()), block)?;
                    }
                    let mut nbody = Block::new();
                    let cond_h = self.lower_condition(cond, &mut nbody)?;
                    let mut break_block = Block::new();
                    break_block.push(Statement::Break, Span::UNDEFINED);
                    nbody.push(
                        Statement::If {
                            condition: cond_h,
                            accept: Block::new(),
                            reject: break_block,
                        },
                        Span::UNDEFINED,
                    );
                    self.lower_stmts(body, &mut nbody)?;
                    let mut ncont = Block::new();
                    if let Some(s) = step {
                        self.lower_stmts(std::slice::from_ref(s.as_ref()), &mut ncont)?;
                    }
                    block.push(
                        Statement::Loop {
                            body: nbody,
                            continuing: ncont,
                            break_if: None,
                        },
                        Span::UNDEFINED,
                    );
                }
                GpuStmt::Break => block.push(Statement::Break, Span::UNDEFINED),
                GpuStmt::Continue => block.push(Statement::Continue, Span::UNDEFINED),
                GpuStmt::Discard => block.push(Statement::Kill, Span::UNDEFINED),
                GpuStmt::Return(opt_expr) => {
                    let value = match opt_expr {
                        Some(e) => Some(self.lower_expr_val(e, block)?),
                        None => None,
                    };
                    block.push(Statement::Return { value }, Span::UNDEFINED);
                }
                GpuStmt::Barrier { barrier: b, .. } | GpuStmt::Expr(GpuExpr::Barrier(b)) => {
                    let flags = match b {
                        GpuBarrier::WorkGroup => Barrier::WORK_GROUP,
                        GpuBarrier::Storage => Barrier::STORAGE,
                        GpuBarrier::All => Barrier::WORK_GROUP | Barrier::STORAGE,
                        GpuBarrier::Subgroup => Barrier::SUB_GROUP,
                    };
                    block.push(Statement::Barrier(flags), Span::UNDEFINED);
                }
                GpuStmt::Atomic { target, op, value, compare, result_local } => {
                    let atomic_scalar = match self.infer_place_type(target)? {
                        GpuType::Atomic(s @ (GpuScalar::U32 | GpuScalar::I32))
                        | GpuType::Scalar(s @ (GpuScalar::U32 | GpuScalar::I32)) => s,
                        other => {
                            return Err(GpuError::with_context(
                                GpuErrorKind::Unsupported,
                                self.func_name,
                                format!("atomic operation unsupported on element type {other:?}"),
                            ));
                        }
                    };
                    let naga_scalar = NagaLowerer::lower_scalar(atomic_scalar);
                    let ptr = self.lower_place_ptr(target, block)?;
                    let val = self.lower_expr_val(value, block)?;
                    let res_expr = match op {
                        crate::ir::GpuAtomicOp::Load => {
                            let h = self.emit_expr(block, Expression::Load { pointer: ptr });
                            Some(h)
                        }
                        crate::ir::GpuAtomicOp::Store => {
                            block.push(Statement::Store { pointer: ptr, value: val }, Span::UNDEFINED);
                            None
                        }
                        other => {
                            let is_cas = matches!(other, crate::ir::GpuAtomicOp::CompareExchange);
                            let cmp = match compare {
                                Some(c) => Some(self.lower_expr_val(c, block)?),
                                None => None,
                            };
                            let hlsl_cas = is_cas && self.lowerer.hlsl_cas_mode;
                            if hlsl_cas {
                                let cmp_expr = cmp.ok_or_else(|| {
                                    GpuError::with_context(
                                        GpuErrorKind::Lowering,
                                        self.func_name,
                                        "CompareExchange missing compare operand",
                                    )
                                })?;
                                let cas_id = self.lowerer.hlsl_cas_count;
                                self.lowerer.hlsl_cas_count += 1;
                                let cmp_ty = self.lowerer.intern_scalar(atomic_scalar);
                                let cmp_lv = self.func.local_variables.append(
                                    LocalVariable {
                                        name: Some(format!("_slime_cas_cmp_{cas_id}")),
                                        ty: cmp_ty,
                                        init: None,
                                    },
                                    Span::UNDEFINED,
                                );
                                let cmp_ptr = self.append_no_emit(Expression::LocalVariable(cmp_lv));
                                block.push(
                                    Statement::Store { pointer: cmp_ptr, value: cmp_expr },
                                    Span::UNDEFINED,
                                );
                            }
                            let fun = match other {
                                crate::ir::GpuAtomicOp::Add => naga::AtomicFunction::Add,
                                crate::ir::GpuAtomicOp::Sub => naga::AtomicFunction::Subtract,
                                crate::ir::GpuAtomicOp::And => naga::AtomicFunction::And,
                                crate::ir::GpuAtomicOp::Or => naga::AtomicFunction::InclusiveOr,
                                crate::ir::GpuAtomicOp::Xor => naga::AtomicFunction::ExclusiveOr,
                                crate::ir::GpuAtomicOp::Min => naga::AtomicFunction::Min,
                                crate::ir::GpuAtomicOp::Max => naga::AtomicFunction::Max,
                                crate::ir::GpuAtomicOp::Exchange => {
                                    naga::AtomicFunction::Exchange { compare: None }
                                }
                                crate::ir::GpuAtomicOp::CompareExchange => {
                                    if hlsl_cas {
                                        naga::AtomicFunction::Exchange { compare: None }
                                    } else {
                                        naga::AtomicFunction::Exchange { compare: cmp }
                                    }
                                }
                                crate::ir::GpuAtomicOp::Load | crate::ir::GpuAtomicOp::Store => unreachable!(),
                            };
                            let comparison = is_cas && !hlsl_cas;
                            let res_ty = if comparison {
                                self.lowerer.naga.generate_predeclared_type(
                                    naga::PredeclaredType::AtomicCompareExchangeWeakResult(naga_scalar),
                                )
                            } else {
                                self.lowerer.intern_scalar(atomic_scalar)
                            };
                            let result = self.append_no_emit(Expression::AtomicResult {
                                ty: res_ty,
                                comparison,
                            });
                            block.push(
                                Statement::Atomic {
                                    pointer: ptr,
                                    fun,
                                    value: val,
                                    result: Some(result),
                                },
                                Span::UNDEFINED,
                            );
                            if comparison {
                                Some(self.emit_expr(block, Expression::AccessIndex { base: result, index: 0 }))
                            } else {
                                Some(result)
                            }
                        }
                    };
                    if let (Some(id), Some(expr)) = (result_local, res_expr) {
                        if let Some(&(lv, _)) = self.locals.get(id) {
                            let lp = self.append_no_emit(Expression::LocalVariable(lv));
                            block.push(Statement::Store { pointer: lp, value: expr }, Span::UNDEFINED);
                        }
                    }
                }
                GpuStmt::TextureStore { texture, coord, value } => {
                    let image = self.lower_expr_val(texture, block)?;
                    let coordinate = self.lower_expr_val(coord, block)?;
                    let val = self.lower_expr_val(value, block)?;
                    block.push(
                        Statement::ImageStore {
                            image,
                            coordinate,
                            array_index: None,
                            value: val,
                        },
                        Span::UNDEFINED,
                    );
                }
                GpuStmt::SubgroupBallot { predicate, result_local } => {
                    let pred = match predicate {
                        Some(p) => Some(self.lower_expr_val(p, block)?),
                        None => None,
                    };
                    let result = self.append_no_emit(Expression::SubgroupBallotResult);
                    block.push(Statement::SubgroupBallot { result, predicate: pred }, Span::UNDEFINED);
                    if let Some(&(lv, _)) = self.locals.get(result_local) {
                        let lp = self.append_no_emit(Expression::LocalVariable(lv));
                        block.push(Statement::Store { pointer: lp, value: result }, Span::UNDEFINED);
                    }
                }
                GpuStmt::SubgroupCollective { op, collective, value, result_local } => {
                    let argument = self.lower_expr_val(value, block)?;
                    let res_ty_ir = self.infer_expr_type(value)?;
                    let ty = self.lowerer.intern_type(&res_ty_ir, None)?;
                    let n_op = match op {
                        crate::ir::GpuSubgroupOp::All => naga::SubgroupOperation::All,
                        crate::ir::GpuSubgroupOp::Any => naga::SubgroupOperation::Any,
                        crate::ir::GpuSubgroupOp::Add => naga::SubgroupOperation::Add,
                        crate::ir::GpuSubgroupOp::Mul => naga::SubgroupOperation::Mul,
                        crate::ir::GpuSubgroupOp::Min => naga::SubgroupOperation::Min,
                        crate::ir::GpuSubgroupOp::Max => naga::SubgroupOperation::Max,
                        crate::ir::GpuSubgroupOp::And => naga::SubgroupOperation::And,
                        crate::ir::GpuSubgroupOp::Or => naga::SubgroupOperation::Or,
                        crate::ir::GpuSubgroupOp::Xor => naga::SubgroupOperation::Xor,
                    };
                    let n_col = match collective {
                        crate::ir::GpuCollectiveOp::Reduce => naga::CollectiveOperation::Reduce,
                        crate::ir::GpuCollectiveOp::InclusiveScan => naga::CollectiveOperation::InclusiveScan,
                        crate::ir::GpuCollectiveOp::ExclusiveScan => naga::CollectiveOperation::ExclusiveScan,
                    };
                    let result = self.append_no_emit(Expression::SubgroupOperationResult { ty });
                    block.push(
                        Statement::SubgroupCollectiveOperation {
                            op: n_op,
                            collective_op: n_col,
                            argument,
                            result,
                        },
                        Span::UNDEFINED,
                    );
                    if let Some(&(lv, _)) = self.locals.get(result_local) {
                        let lp = self.append_no_emit(Expression::LocalVariable(lv));
                        block.push(Statement::Store { pointer: lp, value: result }, Span::UNDEFINED);
                    }
                }
                GpuStmt::SubgroupShuffle { mode, value, lane_or_mask, result_local } => {
                    let argument = self.lower_expr_val(value, block)?;
                    let res_ty_ir = self.infer_expr_type(value)?;
                    let ty = self.lowerer.intern_type(&res_ty_ir, None)?;
                    let n_mode = match mode {
                        crate::ir::GpuShuffleMode::BroadcastFirst => naga::GatherMode::BroadcastFirst,
                        crate::ir::GpuShuffleMode::Broadcast => {
                            let idx = lane_or_mask.as_ref().ok_or_else(|| {
                                GpuError::with_context(GpuErrorKind::Lowering, self.func_name, "Broadcast requires lane index")
                            })?;
                            naga::GatherMode::Broadcast(self.lower_expr_val(idx, block)?)
                        }
                        crate::ir::GpuShuffleMode::Shuffle => {
                            let idx = lane_or_mask.as_ref().ok_or_else(|| {
                                GpuError::with_context(GpuErrorKind::Lowering, self.func_name, "Shuffle requires lane index")
                            })?;
                            naga::GatherMode::Shuffle(self.lower_expr_val(idx, block)?)
                        }
                        crate::ir::GpuShuffleMode::ShuffleDown => {
                            let idx = lane_or_mask.as_ref().ok_or_else(|| {
                                GpuError::with_context(GpuErrorKind::Lowering, self.func_name, "ShuffleDown requires delta")
                            })?;
                            naga::GatherMode::ShuffleDown(self.lower_expr_val(idx, block)?)
                        }
                        crate::ir::GpuShuffleMode::ShuffleUp => {
                            let idx = lane_or_mask.as_ref().ok_or_else(|| {
                                GpuError::with_context(GpuErrorKind::Lowering, self.func_name, "ShuffleUp requires delta")
                            })?;
                            naga::GatherMode::ShuffleUp(self.lower_expr_val(idx, block)?)
                        }
                        crate::ir::GpuShuffleMode::ShuffleXor => {
                            let idx = lane_or_mask.as_ref().ok_or_else(|| {
                                GpuError::with_context(GpuErrorKind::Lowering, self.func_name, "ShuffleXor requires mask")
                            })?;
                            naga::GatherMode::ShuffleXor(self.lower_expr_val(idx, block)?)
                        }
                    };
                    let result = self.append_no_emit(Expression::SubgroupOperationResult { ty });
                    block.push(
                        Statement::SubgroupGather {
                            mode: n_mode,
                            argument,
                            result,
                        },
                        Span::UNDEFINED,
                    );
                    if let Some(&(lv, _)) = self.locals.get(result_local) {
                        let lp = self.append_no_emit(Expression::LocalVariable(lv));
                        block.push(Statement::Store { pointer: lp, value: result }, Span::UNDEFINED);
                    }
                }
                GpuStmt::MatrixUnitMulAdd { dst, a, b, c, m, n, k } => {
                    // Portable tiled f32 fallback when lowering through Naga IR.
                    let (m, n, k) = (*m, *n, *k);
                    let a_base = self.lower_place_ptr(a, block)?;
                    let b_base = self.lower_place_ptr(b, block)?;
                    let c_base = self.lower_place_ptr(c, block)?;
                    let d_base = self.lower_place_ptr(dst, block)?;
                    for row in 0..m {
                        for col in 0..n {
                            let c_idx = self.append_no_emit(Expression::Literal(Literal::U32(row * n + col)));
                            let c_ptr = self.emit_expr(block, Expression::Access { base: c_base, index: c_idx });
                            let mut acc = self.emit_expr(block, Expression::Load { pointer: c_ptr });
                            for kk in 0..k {
                                let a_idx = self.append_no_emit(Expression::Literal(Literal::U32(row * k + kk)));
                                let b_idx = self.append_no_emit(Expression::Literal(Literal::U32(kk * n + col)));
                                let a_ptr = self.emit_expr(block, Expression::Access { base: a_base, index: a_idx });
                                let b_ptr = self.emit_expr(block, Expression::Access { base: b_base, index: b_idx });
                                let av = self.emit_expr(block, Expression::Load { pointer: a_ptr });
                                let bv = self.emit_expr(block, Expression::Load { pointer: b_ptr });
                                let prod = self.emit_expr(block, Expression::Binary { op: BinaryOperator::Multiply, left: av, right: bv });
                                acc = self.emit_expr(block, Expression::Binary { op: BinaryOperator::Add, left: acc, right: prod });
                            }
                            let d_idx = self.append_no_emit(Expression::Literal(Literal::U32(row * n + col)));
                            let d_ptr = self.emit_expr(block, Expression::Access { base: d_base, index: d_idx });
                            block.push(Statement::Store { pointer: d_ptr, value: acc }, Span::UNDEFINED);
                        }
                    }
                }
                GpuStmt::Expr(expr) => {
                    let _ = self.lower_expr_stmt(expr, block)?;
                }
            }
        }
        Ok(())
    }

    fn emit_quantize_f16(&mut self, arg: Handle<Expression>, block: &mut Block) -> Handle<Expression> {
        self.emit_expr(
            block,
            Expression::Math {
                fun: MathFunction::QuantizeToF16,
                arg,
                arg1: None,
                arg2: None,
                arg3: None,
            },
        )
    }

    fn infer_place_type(&self, place: &GpuPlace) -> Result<GpuType, GpuError> {
        let mut ty = match place.root {
            GpuPlaceRoot::Param(i) => self
                .param_tys
                .get(i as usize)
                .cloned()
                .ok_or_else(|| {
                    GpuError::with_context(
                        GpuErrorKind::Lowering,
                        self.func_name,
                        format!("invalid param index {i}"),
                    )
                })?,
            GpuPlaceRoot::Local(id) => self
                .locals
                .get(&id)
                .map(|(_, t)| t.clone())
                .ok_or_else(|| {
                    GpuError::with_context(
                        GpuErrorKind::Lowering,
                        self.func_name,
                        format!("unknown local id {id}"),
                    )
                })?,
            GpuPlaceRoot::Global(gid) => self
                .lowerer
                .src
                .globals
                .get(gid.0 as usize)
                .map(|g| g.ty.clone())
                .ok_or_else(|| {
                    GpuError::with_context(
                        GpuErrorKind::Lowering,
                        self.func_name,
                        format!("unknown global id {}", gid.0),
                    )
                })?,
        };
        for proj in &place.projections {
            ty = match (proj, ty) {
                (GpuPlaceProj::Index(_), GpuType::RuntimeArray { elem } | GpuType::Array { elem, .. }) => {
                    *elem
                }
                (GpuPlaceProj::Index(_), GpuType::Vector { scalar, .. }) => GpuType::Scalar(scalar),
                (GpuPlaceProj::Field(index), GpuType::Struct(sid)) => self
                    .lowerer
                    .src
                    .structs
                    .get(sid.0 as usize)
                    .and_then(|s| s.fields.get(*index as usize))
                    .map(|f| f.ty.clone())
                    .ok_or_else(|| {
                        GpuError::with_context(
                            GpuErrorKind::Lowering,
                            self.func_name,
                            format!("invalid field index {index} on struct {}", sid.0),
                        )
                    })?,
                (_, other) => return Ok(other),
            };
        }
        Ok(ty)
    }

    fn is_storage_rw_place(&self, place: &GpuPlace) -> bool {
        let gid = match place.root {
            GpuPlaceRoot::Global(gid) => Some(gid),
            GpuPlaceRoot::Param(i) => self.storage_bindings.get(&i).copied(),
            GpuPlaceRoot::Local(_) => None,
        };
        gid.and_then(|id| self.lowerer.src.globals.get(id.0 as usize))
            .is_some_and(|g| g.space == GpuAddressSpace::StorageReadWrite)
    }

    /// Recursively decomposes `StorageReadWrite` stores containing fixed-size
    /// arrays of structs so Naga 24's HLSL writer never hits
    /// `write_value_type TypeInner::Struct` in `back/hlsl/storage.rs`.
    fn emit_hlsl_split_storage_store(
        &mut self,
        ptr: Handle<Expression>,
        val: Handle<Expression>,
        ty: &GpuType,
        block: &mut Block,
    ) -> Result<(), GpuError> {
        if !type_has_fixed_struct_array(self.lowerer.src, ty) {
            block.push(
                Statement::Store {
                    pointer: ptr,
                    value: val,
                },
                Span::UNDEFINED,
            );
            return Ok(());
        }
        match ty {
            GpuType::Array { elem, len } => {
                let arr_ty = self.lowerer.intern_type(ty, None)?;
                let tmp_lv = self.func.local_variables.append(
                    LocalVariable {
                        name: None,
                        ty: arr_ty,
                        init: None,
                    },
                    Span::UNDEFINED,
                );
                let tmp_ptr = self.append_no_emit(Expression::LocalVariable(tmp_lv));
                block.push(
                    Statement::Store {
                        pointer: tmp_ptr,
                        value: val,
                    },
                    Span::UNDEFINED,
                );
                let u32_ty = self.lowerer.intern_scalar(GpuScalar::U32);
                let idx_lv = self.func.local_variables.append(
                    LocalVariable {
                        name: None,
                        ty: u32_ty,
                        init: None,
                    },
                    Span::UNDEFINED,
                );
                let idx_ptr = self.append_no_emit(Expression::LocalVariable(idx_lv));
                let zero = self.append_no_emit(Expression::Literal(Literal::U32(0)));
                let one = self.append_no_emit(Expression::Literal(Literal::U32(1)));
                let bound = self.append_no_emit(Expression::Literal(Literal::U32(*len)));
                block.push(
                    Statement::Store {
                        pointer: idx_ptr,
                        value: zero,
                    },
                    Span::UNDEFINED,
                );
                let mut body = Block::new();
                let cur_idx = self.emit_expr(&mut body, Expression::Load { pointer: idx_ptr });
                let cond = self.emit_expr(
                    &mut body,
                    Expression::Binary {
                        op: BinaryOperator::GreaterEqual,
                        left: cur_idx,
                        right: bound,
                    },
                );
                let mut brk = Block::new();
                brk.push(Statement::Break, Span::UNDEFINED);
                body.push(
                    Statement::If {
                        condition: cond,
                        accept: brk,
                        reject: Block::new(),
                    },
                    Span::UNDEFINED,
                );
                let dst_elem = self.emit_expr(
                    &mut body,
                    Expression::Access {
                        base: ptr,
                        index: cur_idx,
                    },
                );
                let src_elem_ptr = self.emit_expr(
                    &mut body,
                    Expression::Access {
                        base: tmp_ptr,
                        index: cur_idx,
                    },
                );
                let src_elem = self.emit_expr(&mut body, Expression::Load { pointer: src_elem_ptr });
                self.emit_hlsl_split_storage_store(dst_elem, src_elem, elem, &mut body)?;
                let mut continuing = Block::new();
                let cont_idx = self.emit_expr(&mut continuing, Expression::Load { pointer: idx_ptr });
                let next_idx = self.emit_expr(
                    &mut continuing,
                    Expression::Binary {
                        op: BinaryOperator::Add,
                        left: cont_idx,
                        right: one,
                    },
                );
                continuing.push(
                    Statement::Store {
                        pointer: idx_ptr,
                        value: next_idx,
                    },
                    Span::UNDEFINED,
                );
                block.push(
                    Statement::Loop {
                        body,
                        continuing,
                        break_if: None,
                    },
                    Span::UNDEFINED,
                );
                Ok(())
            }
            GpuType::Struct(sid) => {
                let fields: Vec<GpuType> = self
                    .lowerer
                    .src
                    .structs
                    .get(sid.0 as usize)
                    .map(|s| s.fields.iter().map(|f| f.ty.clone()).collect())
                    .unwrap_or_default();
                for (fi, fty) in fields.into_iter().enumerate() {
                    let sub_ptr = self.emit_expr(
                        block,
                        Expression::AccessIndex {
                            base: ptr,
                            index: fi as u32,
                        },
                    );
                    let sub_val = self.emit_expr(
                        block,
                        Expression::AccessIndex {
                            base: val,
                            index: fi as u32,
                        },
                    );
                    self.emit_hlsl_split_storage_store(sub_ptr, sub_val, &fty, block)?;
                }
                Ok(())
            }
            _ => {
                block.push(
                    Statement::Store {
                        pointer: ptr,
                        value: val,
                    },
                    Span::UNDEFINED,
                );
                Ok(())
            }
        }
    }

    fn lower_place_ptr(&mut self, place: &GpuPlace, block: &mut Block) -> Result<Handle<Expression>, GpuError> {
        let mut ptr = match place.root {
            GpuPlaceRoot::Param(i) => {
                if let Some(&gid) = self.storage_bindings.get(&i) {
                    let gv = self.lowerer.global_handles.get(gid.0 as usize).ok_or_else(|| {
                        GpuError::with_context(
                            GpuErrorKind::Lowering,
                            self.func_name,
                            format!("unknown global id {}", gid.0),
                        )
                    })?;
                    self.append_no_emit(Expression::GlobalVariable(*gv))
                } else {
                    let remapped = self.param_remap.get(i as usize).copied().flatten().ok_or_else(|| {
                        GpuError::with_context(
                            GpuErrorKind::Lowering,
                            self.func_name,
                            format!("invalid param index {i}"),
                        )
                    })?;
                    self.append_no_emit(Expression::FunctionArgument(remapped))
                }
            }
            GpuPlaceRoot::Local(id) => {
                let (lv, _) = self.locals.get(&id).ok_or_else(|| {
                    GpuError::with_context(
                        GpuErrorKind::Lowering,
                        self.func_name,
                        format!("unknown local id {id}"),
                    )
                })?;
                self.append_no_emit(Expression::LocalVariable(*lv))
            }
            GpuPlaceRoot::Global(gid) => {
                let gv = self.lowerer.global_handles.get(gid.0 as usize).ok_or_else(|| {
                    GpuError::with_context(
                        GpuErrorKind::Lowering,
                        self.func_name,
                        format!("unknown global id {}", gid.0),
                    )
                })?;
                self.append_no_emit(Expression::GlobalVariable(*gv))
            }
        };
        for proj in &place.projections {
            ptr = match proj {
                GpuPlaceProj::Field(index) => {
                    self.emit_expr(block, Expression::AccessIndex { base: ptr, index: *index })
                }
                GpuPlaceProj::Index(idx_expr) => {
                    let idx_h = self.lower_expr_val(idx_expr, block)?;
                    self.emit_expr(block, Expression::Access { base: ptr, index: idx_h })
                }
            };
        }
        Ok(ptr)
    }

    fn lower_expr_stmt(&mut self, expr: &GpuExpr, block: &mut Block) -> Result<Option<Handle<Expression>>, GpuError> {
        if let GpuExpr::Call { func: callee, args } = expr {
            let ret_ty = self
                .lowerer
                .src
                .functions
                .get(callee.0 as usize)
                .ok_or_else(|| {
                    GpuError::with_context(
                        GpuErrorKind::Lowering,
                        self.func_name,
                        format!("unknown callee id {}", callee.0),
                    )
                })?
                .ret
                .ty
                .clone();
            let has_storage = self.lowerer.has_storage_params(*callee);
            let mut spec_bindings = Vec::new();
            let mut arg_hs = Vec::with_capacity(args.len());
            for (i, a) in args.iter().enumerate() {
                if has_storage {
                    if self.lowerer.src.storage_param_space(*callee, i as u32).is_some() {
                        let gid = match a {
                            GpuExpr::Global(gid) => *gid,
                            GpuExpr::Param(pidx) => {
                                *self.storage_bindings.get(pidx).ok_or_else(|| {
                                    GpuError::with_context(
                                        GpuErrorKind::Lowering,
                                        self.func_name,
                                        format!("storage parameter {pidx} was not specialized"),
                                    )
                                })?
                            }
                            _ => {
                                return Err(GpuError::with_context(
                                    GpuErrorKind::Lowering,
                                    self.func_name,
                                    "expected a `@storage` buffer argument",
                                ));
                            }
                        };
                        spec_bindings.push(Some(gid));
                        continue;
                    }
                    spec_bindings.push(None);
                }
                let mutable = self.lowerer.src.functions[callee.0 as usize].params
                    .get(i).is_some_and(|p| p.mutable);
                let arg = if mutable {
                    self.lower_expr_ptr(a, block)?.ok_or_else(|| GpuError::with_context(
                        GpuErrorKind::Lowering, self.func_name, "expected an addressable shader argument"
                    ))?
                } else {
                    self.lower_expr_val(a, block)?
                };
                arg_hs.push(arg);
            }
            let fh = if has_storage {
                self.lowerer.get_or_lower_specialized(*callee, spec_bindings)?
            } else {
                *self.lowerer.func_handles.get(callee).ok_or_else(|| {
                    GpuError::with_context(
                        GpuErrorKind::Lowering,
                        self.func_name,
                        format!("callee {} not yet lowered", callee.0),
                    )
                })?
            };
            if ret_ty == GpuType::Unit {
                block.push(
                    Statement::Call {
                        function: fh,
                        arguments: arg_hs,
                        result: None,
                    },
                    Span::UNDEFINED,
                );
                return Ok(None);
            }
            self.lowerer.intern_type(&ret_ty, None)?;
            return Ok(Some(self.emit_value_call(block, fh, arg_hs)));
        }
        Ok(Some(self.lower_expr_val(expr, block)?))
    }

    fn is_pointer_param(&self, index: u32) -> bool {
        self.func.arguments.get(index as usize).is_some_and(|arg| {
            matches!(self.lowerer.naga.types[arg.ty].inner, TypeInner::Pointer { .. })
        })
    }

    /// Lower an expression that may originate from a `@storage`/`Local` pointer
    /// (avoiding illegal whole-`RuntimeArray` loads).
    fn lower_expr_ptr(&mut self, expr: &GpuExpr, block: &mut Block) -> Result<Option<Handle<Expression>>, GpuError> {
        match expr {
            GpuExpr::Param(i) => {
                if let Some(&gid) = self.storage_bindings.get(i) {
                    let gv = self.lowerer.global_handles.get(gid.0 as usize).ok_or_else(|| {
                        GpuError::with_context(
                            GpuErrorKind::Lowering,
                            self.func_name,
                            format!("unknown global id {}", gid.0),
                        )
                    })?;
                    return Ok(Some(self.append_no_emit(Expression::GlobalVariable(*gv))));
                }
                if let Some(remapped) = self.param_remap.get(*i as usize).copied().flatten() {
                    if self.is_pointer_param(remapped) {
                        return Ok(Some(self.append_no_emit(Expression::FunctionArgument(remapped))));
                    }
                }
                Ok(None)
            }
            GpuExpr::Local(id) => {
                let (lv, _) = self.locals.get(id).ok_or_else(|| {
                    GpuError::with_context(
                        GpuErrorKind::Lowering,
                        self.func_name,
                        format!("unknown local id {id}"),
                    )
                })?;
                Ok(Some(self.append_no_emit(Expression::LocalVariable(*lv))))
            }
            GpuExpr::Global(gid) => {
                let gv = self.lowerer.global_handles.get(gid.0 as usize).ok_or_else(|| {
                    GpuError::with_context(
                        GpuErrorKind::Lowering,
                        self.func_name,
                        format!("unknown global id {}", gid.0),
                    )
                })?;
                Ok(Some(self.append_no_emit(Expression::GlobalVariable(*gv))))
            }
            GpuExpr::Field { base, index } => {
                if let Some(base_ptr) = self.lower_expr_ptr(base, block)? {
                    Ok(Some(self.emit_expr(
                        block,
                        Expression::AccessIndex {
                            base: base_ptr,
                            index: *index,
                        },
                    )))
                } else {
                    Ok(None)
                }
            }
            GpuExpr::Index { base, index } => {
                if let Some(base_ptr) = self.lower_expr_ptr(base, block)? {
                    let idx_h = self.lower_expr_val(index, block)?;
                    Ok(Some(self.emit_expr(
                        block,
                        Expression::Access {
                            base: base_ptr,
                            index: idx_h,
                        },
                    )))
                } else {
                    Ok(None)
                }
            }
            _ => Ok(None),
        }
    }

    fn lower_handle_expr(&mut self, expr: &GpuExpr) -> Result<Handle<Expression>, GpuError> {
        match expr {
            GpuExpr::Global(gid) => {
                let handle = *self.lowerer.global_handles.get(gid.0 as usize).ok_or_else(||
                    GpuError::with_context(GpuErrorKind::Lowering, self.func_name,
                        format!("unknown resource binding id {}", gid.0)))?;
                Ok(self.append_no_emit(Expression::GlobalVariable(handle)))
            }
            GpuExpr::Param(index) => {
                let remapped = self.param_remap.get(*index as usize).copied().flatten().ok_or_else(|| {
                    GpuError::with_context(
                        GpuErrorKind::Lowering,
                        self.func_name,
                        format!("invalid handle parameter index {index}"),
                    )
                })?;
                Ok(self.append_no_emit(Expression::FunctionArgument(remapped)))
            }
            _ => Err(GpuError::with_context(GpuErrorKind::Lowering, self.func_name,
                "resource handle must be a shader binding or a forwarded parameter")),
        }
    }

    fn emit_value_call(
        &mut self,
        block: &mut Block,
        function: Handle<Function>,
        arguments: Vec<Handle<Expression>>,
    ) -> Handle<Expression> {
        let result = self.append_no_emit(Expression::CallResult(function));
        block.push(
            Statement::Call { function, arguments, result: Some(result) },
            Span::UNDEFINED,
        );
        result
    }

    fn div_rn(
        &mut self,
        block: &mut Block,
        ty: GpuType,
        a: Handle<Expression>,
        b: Handle<Expression>,
    ) -> Result<Handle<Expression>, GpuError> {
        let function = self.lowerer.div_rn_helper()?;
        let GpuType::Vector { size, .. } = ty else {
            return Ok(self.emit_value_call(block, function, vec![a, b]));
        };
        let mut components = Vec::with_capacity(size.count() as usize);
        for index in 0..size.count() {
            let x = self.emit_expr(block, Expression::AccessIndex { base: a, index });
            let y = self.emit_expr(block, Expression::AccessIndex { base: b, index });
            components.push(self.emit_value_call(block, function, vec![x, y]));
        }
        let ty = self.lowerer.intern_type(&ty, None)?;
        Ok(self.emit_expr(block, Expression::Compose { ty, components }))
    }

    fn emit_exact_dot(
        &mut self,
        block: &mut Block,
        a: Handle<Expression>,
        b: Handle<Expression>,
        size: GpuVecSize,
    ) -> Result<Handle<Expression>, GpuError> {
        let mul_fn = self.lowerer.exact_importer.import_fn(
            &mut self.lowerer.naga,
            crate::exact::naga_import::ExactLib::Basic,
            "slime_exact_mul",
        )?;
        let add_fn = self.lowerer.exact_importer.import_fn(
            &mut self.lowerer.naga,
            crate::exact::naga_import::ExactLib::Basic,
            "slime_exact_add",
        )?;
        let a0 = self.emit_expr(block, Expression::AccessIndex { base: a, index: 0 });
        let b0 = self.emit_expr(block, Expression::AccessIndex { base: b, index: 0 });
        let mut acc = self.emit_value_call(block, mul_fn, vec![a0, b0]);
        for index in 1..size.count() {
            let ai = self.emit_expr(block, Expression::AccessIndex { base: a, index });
            let bi = self.emit_expr(block, Expression::AccessIndex { base: b, index });
            let prod = self.emit_value_call(block, mul_fn, vec![ai, bi]);
            acc = self.emit_value_call(block, add_fn, vec![acc, prod]);
        }
        Ok(acc)
    }

    fn emit_exact_call(
        &mut self,
        block: &mut Block,
        lib: crate::exact::naga_import::ExactLib,
        helper_name: &'static str,
        args: &[Handle<Expression>],
        elem_ty: &GpuType,
        vec_size: Option<GpuVecSize>,
    ) -> Result<Handle<Expression>, GpuError> {
        let function = self
            .lowerer
            .exact_importer
            .import_fn(&mut self.lowerer.naga, lib, helper_name)?;
        let Some(size) = vec_size else {
            return Ok(self.emit_value_call(block, function, args.to_vec()));
        };
        let mut components = Vec::with_capacity(size.count() as usize);
        for index in 0..size.count() {
            let mut lane_args = Vec::with_capacity(args.len());
            for &arg in args {
                lane_args.push(self.emit_expr(block, Expression::AccessIndex { base: arg, index }));
            }
            components.push(self.emit_value_call(block, function, lane_args));
        }
        let scalar = match elem_ty {
            GpuType::Scalar(s) => *s,
            _ => GpuScalar::F32,
        };
        let ty = self.lowerer.intern_vec(size, scalar);
        Ok(self.emit_expr(block, Expression::Compose { ty, components }))
    }

    fn exact_binary_helper(
        &self,
        op: GpuBinaryOp,
    ) -> Option<(crate::exact::naga_import::ExactLib, &'static str, GpuType)> {
        use crate::exact::naga_import::ExactLib::Basic;
        use crate::exact::{ExactnessOp, OpStrategy};
        if self.fn_precision != crate::exact::FloatPrecision::Exact {
            return None;
        }
        let profile = &self.lowerer.exact_profile;
        match op {
            GpuBinaryOp::Add => match profile.strategy_for(ExactnessOp::Add) {
                OpStrategy::ChipNative { subnormal_guarded: false, .. } => None,
                _ => Some((Basic, "slime_exact_add", GpuType::f32())),
            },
            GpuBinaryOp::Sub => match profile.strategy_for(ExactnessOp::Sub) {
                OpStrategy::ChipNative { subnormal_guarded: false, .. } => None,
                _ => Some((Basic, "slime_exact_sub", GpuType::f32())),
            },
            GpuBinaryOp::Mul => match profile.strategy_for(ExactnessOp::Mul) {
                OpStrategy::ChipNative { subnormal_guarded: false, .. } => None,
                _ => Some((Basic, "slime_exact_mul", GpuType::f32())),
            },
            GpuBinaryOp::Div => match profile.strategy_for(ExactnessOp::Div) {
                OpStrategy::ChipNative { subnormal_guarded: false, .. } => None,
                OpStrategy::ChipNative { subnormal_guarded: true, .. } => {
                    Some((Basic, "slime_exact_div_native_guarded", GpuType::f32()))
                }
                _ => Some((Basic, "slime_exact_div", GpuType::f32())),
            },
            GpuBinaryOp::Lt => Some((Basic, "slime_exact_lt", GpuType::bool())),
            GpuBinaryOp::Le => Some((Basic, "slime_exact_le", GpuType::bool())),
            GpuBinaryOp::Gt => Some((Basic, "slime_exact_gt", GpuType::bool())),
            GpuBinaryOp::Ge => Some((Basic, "slime_exact_ge", GpuType::bool())),
            GpuBinaryOp::Eq => Some((Basic, "slime_exact_eq", GpuType::bool())),
            GpuBinaryOp::Ne => Some((Basic, "slime_exact_ne", GpuType::bool())),
            _ => None,
        }
    }

    // For a pure scalar f32 Add/Sub/Mul expression tree with >= 2 ops, prove a single
    // symmetric exponent guard [2^-B, 2^B) (or exact 0.0) that guarantees no intermediate
    // or output can be subnormal, infinite, or NaN, keeping hardware RN-even bit-exact.
    fn try_lower_guarded_f32_arith_tree(
        &mut self,
        expr: &GpuExpr,
        block: &mut Block,
    ) -> Result<Option<Handle<Expression>>, GpuError> {
        if self.fn_precision != crate::exact::FloatPrecision::Exact {
            return Ok(None);
        }
        if self.exact_binary_helper(GpuBinaryOp::Add).is_none()
            && self.exact_binary_helper(GpuBinaryOp::Sub).is_none()
            && self.exact_binary_helper(GpuBinaryOp::Mul).is_none()
        {
            return Ok(None);
        }
        enum ArithNode {
            Lit(f32),
            Leaf(usize),
            Bin(GpuBinaryOp, Box<ArithNode>, Box<ArithNode>),
        }
        #[derive(Clone, Copy)]
        struct Band {
            max_exp: i32,
            min_nz: Option<i32>,
        }
        fn const_band(v: f32) -> Option<(Band, Option<i32>)> {
            if !v.is_finite() {
                return None;
            }
            if v == 0.0 {
                return Some((Band { max_exp: -127, min_nz: None }, None));
            }
            let ea = (v.to_bits() >> 23) & 0xff;
            if ea == 0 || ea == 0xff {
                return None;
            }
            let e = ea as i32 - 127;
            Some((Band { max_exp: e + 1, min_nz: Some(e) }, Some(e)))
        }
        fn is_pure_index(e: &GpuExpr) -> bool {
            match e {
                GpuExpr::Local(_) | GpuExpr::Param(_) | GpuExpr::Literal(_) | GpuExpr::Global(_) => true,
                GpuExpr::Swizzle { base, .. } => is_pure_index(base),
                _ => false,
            }
        }
        fn is_pure_leaf(e: &GpuExpr) -> bool {
            match e {
                GpuExpr::Local(_) | GpuExpr::Param(_) => true,
                GpuExpr::Index { base, index } => {
                    matches!(base.as_ref(), GpuExpr::Global(_) | GpuExpr::Param(_))
                        && is_pure_index(index)
                }
                _ => false,
            }
        }
        fn collect<'a>(
            ctx: &FnCtx<'_, '_>,
            expr: &'a GpuExpr,
            leaves: &mut Vec<&'a GpuExpr>,
            ops: &mut usize,
        ) -> Option<ArithNode> {
            let mut cur = expr;
            while let GpuExpr::Located { expr: inner, .. } = cur {
                cur = inner;
            }
            if ctx.infer_expr_type(cur).ok()? != GpuType::f32() {
                return None;
            }
            match cur {
                GpuExpr::Literal(GpuLiteral::F32(v)) => {
                    const_band(*v)?;
                    Some(ArithNode::Lit(*v))
                }
                GpuExpr::Binary { op, lhs, rhs }
                    if matches!(op, GpuBinaryOp::Add | GpuBinaryOp::Sub | GpuBinaryOp::Mul) =>
                {
                    let l = collect(ctx, lhs, leaves, ops)?;
                    let r = collect(ctx, rhs, leaves, ops)?;
                    *ops += 1;
                    Some(ArithNode::Bin(*op, Box::new(l), Box::new(r)))
                }
                _ if is_pure_leaf(cur) => {
                    if let Some(idx) = leaves.iter().position(|e| *e == cur) {
                        Some(ArithNode::Leaf(idx))
                    } else if leaves.len() < 4 {
                        leaves.push(cur);
                        Some(ArithNode::Leaf(leaves.len() - 1))
                    } else {
                        None
                    }
                }
                _ => None,
            }
        }
        fn prove(node: &ArithNode, bound: i32) -> Option<Band> {
            let band = match node {
                ArithNode::Lit(v) => const_band(*v)?.0,
                ArithNode::Leaf(_) => Band { max_exp: bound, min_nz: Some(-bound) },
                ArithNode::Bin(op, l, r) => {
                    let lb = prove(l, bound)?;
                    let rb = prove(r, bound)?;
                    match op {
                        GpuBinaryOp::Add | GpuBinaryOp::Sub => {
                            let const_exp = match (l.as_ref(), r.as_ref()) {
                                (ArithNode::Lit(v), _) => const_band(*v)?.1,
                                (_, ArithNode::Lit(v)) => const_band(*v)?.1,
                                _ => None,
                            };
                            let min_nz = if let Some(ec) = const_exp {
                                Some(ec - 24)
                            } else {
                                match (lb.min_nz, rb.min_nz) {
                                    (None, x) | (x, None) => x,
                                    (Some(a), Some(b)) => Some(a.min(b) - 24),
                                }
                            };
                            Band { max_exp: lb.max_exp.max(rb.max_exp) + 1, min_nz }
                        }
                        GpuBinaryOp::Mul => {
                            let min_nz = match (lb.min_nz, rb.min_nz) {
                                (Some(a), Some(b)) => Some(a + b),
                                _ => None,
                            };
                            Band { max_exp: lb.max_exp + rb.max_exp, min_nz }
                        }
                        _ => return None,
                    }
                }
            };
            if band.max_exp <= 126 && band.min_nz.map_or(true, |e| e >= -125) {
                Some(band)
            } else {
                None
            }
        }
        fn emit_fast(
            ctx: &mut FnCtx<'_, '_>,
            node: &ArithNode,
            leaf_vals: &[Handle<Expression>],
            block: &mut Block,
        ) -> Handle<Expression> {
            match node {
                ArithNode::Lit(v) => ctx.append_no_emit(Expression::Literal(Literal::F32(*v))),
                ArithNode::Leaf(i) => leaf_vals[*i],
                ArithNode::Bin(op, l, r) => {
                    let lh = emit_fast(ctx, l, leaf_vals, block);
                    let rh = emit_fast(ctx, r, leaf_vals, block);
                    let nop = match op {
                        GpuBinaryOp::Add => BinaryOperator::Add,
                        GpuBinaryOp::Sub => BinaryOperator::Subtract,
                        _ => BinaryOperator::Multiply,
                    };
                    ctx.emit_expr(block, Expression::Binary { op: nop, left: lh, right: rh })
                }
            }
        }
        fn emit_exact(
            ctx: &mut FnCtx<'_, '_>,
            node: &ArithNode,
            leaf_vals: &[Handle<Expression>],
            block: &mut Block,
        ) -> Result<Handle<Expression>, GpuError> {
            match node {
                ArithNode::Lit(v) => Ok(ctx.append_no_emit(Expression::Literal(Literal::F32(*v)))),
                ArithNode::Leaf(i) => Ok(leaf_vals[*i]),
                ArithNode::Bin(op, l, r) => {
                    let lh = emit_exact(ctx, l, leaf_vals, block)?;
                    let rh = emit_exact(ctx, r, leaf_vals, block)?;
                    if let Some((lib, helper_name, out_scalar)) = ctx.exact_binary_helper(*op) {
                        ctx.emit_exact_call(block, lib, helper_name, &[lh, rh], &out_scalar, None)
                    } else {
                        let nop = match op {
                            GpuBinaryOp::Add => BinaryOperator::Add,
                            GpuBinaryOp::Sub => BinaryOperator::Subtract,
                            _ => BinaryOperator::Multiply,
                        };
                        Ok(ctx.emit_expr(block, Expression::Binary { op: nop, left: lh, right: rh }))
                    }
                }
            }
        }
        let mut leaves = Vec::new();
        let mut ops = 0usize;
        let Some(tree) = collect(self, expr, &mut leaves, &mut ops) else {
            return Ok(None);
        };
        if ops < 2 || leaves.is_empty() {
            return Ok(None);
        }
        let Some(bound) = [60, 48, 36, 24, 16].into_iter().find(|&b| prove(&tree, b).is_some()) else {
            return Ok(None);
        };
        let lo_bits = ((127 - bound) as u32) << 23;
        let hi_bits = ((127 + bound) as u32) << 23;
        let mut leaf_vals = Vec::with_capacity(leaves.len());
        for leaf in leaves {
            leaf_vals.push(self.lower_expr_val(leaf, block)?);
        }
        let exp_mask = self.append_no_emit(Expression::Literal(Literal::U32(0x7f80_0000)));
        let mag_mask = self.append_no_emit(Expression::Literal(Literal::U32(0x7fff_ffff)));
        let zero_u = self.append_no_emit(Expression::Literal(Literal::U32(0)));
        let lo_u = self.append_no_emit(Expression::Literal(Literal::U32(lo_bits)));
        let hi_u = self.append_no_emit(Expression::Literal(Literal::U32(hi_bits)));
        let mut cond: Option<Handle<Expression>> = None;
        for &val in &leaf_vals {
            let bits = self.emit_expr(
                block,
                Expression::As { expr: val, kind: ScalarKind::Uint, convert: None },
            );
            let e = self.emit_expr(block, Expression::Binary { op: BinaryOperator::And, left: bits, right: exp_mask });
            let ge = self.emit_expr(block, Expression::Binary { op: BinaryOperator::GreaterEqual, left: e, right: lo_u });
            let lt = self.emit_expr(block, Expression::Binary { op: BinaryOperator::Less, left: e, right: hi_u });
            let in_band = self.emit_expr(block, Expression::Binary { op: BinaryOperator::LogicalAnd, left: ge, right: lt });
            let mag = self.emit_expr(block, Expression::Binary { op: BinaryOperator::And, left: bits, right: mag_mask });
            let is_zero = self.emit_expr(block, Expression::Binary { op: BinaryOperator::Equal, left: mag, right: zero_u });
            let ok = self.emit_expr(block, Expression::Binary { op: BinaryOperator::LogicalOr, left: in_band, right: is_zero });
            cond = Some(match cond {
                None => ok,
                Some(prev) => self.emit_expr(block, Expression::Binary { op: BinaryOperator::LogicalAnd, left: prev, right: ok }),
            });
        }
        let naga_ty = self.lowerer.intern_type(&GpuType::f32(), None)?;
        let local = self.func.local_variables.append(
            LocalVariable { name: Some("guarded_arith_value".into()), ty: naga_ty, init: None },
            Span::UNDEFINED,
        );
        let ptr = self.append_no_emit(Expression::LocalVariable(local));
        let mut accept = Block::new();
        let fast_val = emit_fast(self, &tree, &leaf_vals, &mut accept);
        accept.push(Statement::Store { pointer: ptr, value: fast_val }, Span::UNDEFINED);
        let mut reject = Block::new();
        let exact_val = emit_exact(self, &tree, &leaf_vals, &mut reject)?;
        reject.push(Statement::Store { pointer: ptr, value: exact_val }, Span::UNDEFINED);
        let Some(condition) = cond else {
            return Ok(None);
        };
        block.push(
            Statement::If { condition, accept, reject },
            Span::UNDEFINED,
        );
        Ok(Some(self.emit_expr(block, Expression::Load { pointer: ptr })))
    }

    fn exact_math_helper(
        &self,
        func: GpuMathFn,
    ) -> Option<(crate::exact::naga_import::ExactLib, &'static str)> {
        use crate::exact::naga_import::ExactLib::{Basic, Transcendentals};
        use crate::exact::{ExactnessOp, OpStrategy};
        if self.fn_precision != crate::exact::FloatPrecision::Exact {
            return None;
        }
        let profile = &self.lowerer.exact_profile;
        match func {
            GpuMathFn::Sqrt => match profile.strategy_for(ExactnessOp::Sqrt) {
                OpStrategy::ChipNative { subnormal_guarded: false, .. } => None,
                OpStrategy::ChipNative { subnormal_guarded: true, .. } => {
                    Some((Basic, "slime_exact_sqrt_native_guarded"))
                }
                _ => Some((Basic, "slime_exact_sqrt")),
            },
            GpuMathFn::Fma => match profile.strategy_for(ExactnessOp::Fma) {
                OpStrategy::ChipNative { subnormal_guarded: false, .. } => None,
                OpStrategy::ChipNative { subnormal_guarded: true, .. } => {
                    Some((Basic, "slime_exact_fma_native_guarded"))
                }
                _ => Some((Basic, "slime_exact_fma")),
            },
            GpuMathFn::Exp => Some((Transcendentals, "slime_exact_exp")),
            GpuMathFn::Exp2 => Some((Transcendentals, "slime_exact_exp2")),
            GpuMathFn::Log => Some((Transcendentals, "slime_exact_log")),
            GpuMathFn::Log2 => Some((Transcendentals, "slime_exact_log2")),
            GpuMathFn::Sin => Some((Transcendentals, "slime_exact_sin")),
            GpuMathFn::Cos => Some((Transcendentals, "slime_exact_cos")),
            GpuMathFn::Tan => Some((Transcendentals, "slime_exact_tan")),
            GpuMathFn::Atan => Some((Transcendentals, "slime_exact_atan")),
            GpuMathFn::Atan2 => Some((Transcendentals, "slime_exact_atan2")),
            GpuMathFn::Asin => Some((Transcendentals, "slime_exact_asin")),
            GpuMathFn::Acos => Some((Transcendentals, "slime_exact_acos")),
            GpuMathFn::Pow => Some((Transcendentals, "slime_exact_pow")),
            GpuMathFn::InverseSqrt => Some((Transcendentals, "slime_exact_rsqrt")),
            GpuMathFn::Hypot => Some((Transcendentals, "slime_exact_hypot")),
            _ => None,
        }
    }

    // Slime rounds halfway cases away from zero. Shader round can choose
    // the even neighbor. Test the residual instead of adding 0.5 to the
    // input, which double-rounds the f32 below 0.5 and large odd integers.
    fn round_away(
        &mut self,
        block: &mut Block,
        arg: Handle<Expression>,
        ty: GpuType,
    ) -> Handle<Expression> {
        let splat = |ctx: &mut Self, block: &mut Block, literal| {
            let value = ctx.append_no_emit(Expression::Literal(literal));
            match ty {
                GpuType::Vector { size, .. } => ctx.emit_expr(
                    block,
                    Expression::Splat {
                        size: NagaLowerer::lower_vec_size(size),
                        value,
                    },
                ),
                _ => value,
            }
        };
        let unary = |fun, arg| Expression::Math {
            fun,
            arg,
            arg1: None,
            arg2: None,
            arg3: None,
        };
        let binary = |op, left, right| Expression::Binary { op, left, right };
        let bitcast = |expr, kind| Expression::As {
            expr,
            kind,
            convert: None,
        };
        let half = splat(self, block, Literal::F32(0.5));
        let one = splat(self, block, Literal::F32(1.0));
        let sign_mask = splat(self, block, Literal::U32(1 << 31));
        let x = self.emit_expr(block, unary(MathFunction::Abs, arg));
        let whole = self.emit_expr(block, unary(MathFunction::Floor, x));
        let fraction = self.emit_expr(block, binary(BinaryOperator::Subtract, x, whole));
        let condition = self.emit_expr(block, binary(BinaryOperator::GreaterEqual, fraction, half));
        let away = self.emit_expr(block, binary(BinaryOperator::Add, whole, one));
        let magnitude = self.emit_expr(
            block,
            Expression::Select {
                condition,
                accept: away,
                reject: whole,
            },
        );

        // Preserve negative zero, including when a small negative rounds to zero.
        let bits = self.emit_expr(block, bitcast(arg, ScalarKind::Uint));
        let sign = self.emit_expr(block, binary(BinaryOperator::And, bits, sign_mask));
        let unsigned = self.emit_expr(block, bitcast(magnitude, ScalarKind::Uint));
        let signed = self.emit_expr(block, binary(BinaryOperator::InclusiveOr, unsigned, sign));
        self.emit_expr(block, bitcast(signed, ScalarKind::Float))
    }

    fn expr_layout_info(&self, expr: &GpuExpr) -> Option<(LayoutRule, bool)> {
        match expr {
            GpuExpr::Global(gid) => match self.lowerer.src.globals.get(gid.0 as usize)?.space {
                GpuAddressSpace::Uniform => Some((LayoutRule::Std140, false)),
                GpuAddressSpace::StorageRead
                | GpuAddressSpace::StorageReadWrite
                | GpuAddressSpace::WorkGroup => Some((LayoutRule::Std430, false)),
                GpuAddressSpace::Handle => None,
            },
            GpuExpr::Param(idx) if self.storage_bindings.contains_key(idx) => {
                Some((LayoutRule::Std430, false))
            }
            GpuExpr::Field { base, .. } => self.expr_layout_info(base).map(|(r, _)| (r, false)),
            GpuExpr::Index { base, .. } => {
                let (rule, _) = self.expr_layout_info(base)?;
                let wrapped = rule == LayoutRule::Std140
                    && matches!(
                        self.infer_expr_type(base),
                        Ok(GpuType::Array { elem, .. }) if NagaLowerer::needs_std140_array_wrapper(&elem)
                    );
                Some((rule, wrapped))
            }
            _ => None,
        }
    }

    fn needs_std140_convert(&self, ty: &GpuType) -> bool {
        match ty {
            GpuType::Matrix {
                rows: GpuVecSize::Bi,
                ..
            } => true,
            GpuType::Array { elem, .. } => {
                NagaLowerer::needs_std140_array_wrapper(elem) || self.needs_std140_convert(elem)
            }
            GpuType::Struct(sid) => {
                let std140 = compute_struct_layout(self.lowerer.src, *sid, LayoutRule::Std140);
                let std430 = compute_struct_layout(self.lowerer.src, *sid, LayoutRule::Std430);
                if std140 != std430 {
                    return true;
                }
                self.lowerer
                    .src
                    .structs
                    .get(sid.0 as usize)
                    .is_some_and(|def| {
                        def.fields
                            .iter()
                            .any(|f| self.needs_std140_convert(&f.ty))
                    })
            }
            _ => false,
        }
    }

    fn convert_from_std140(
        &mut self,
        val: Handle<Expression>,
        ty: &GpuType,
        block: &mut Block,
    ) -> Result<Handle<Expression>, GpuError> {
        if !self.needs_std140_convert(ty) {
            return Ok(val);
        }
        match ty {
            GpuType::Matrix {
                cols,
                rows: GpuVecSize::Bi,
            } => {
                let mut components = Vec::with_capacity(cols.count() as usize);
                for c in 0..cols.count() {
                    components.push(self.emit_expr(
                        block,
                        Expression::AccessIndex {
                            base: val,
                            index: c * 3,
                        },
                    ));
                }
                let mat_ty = self.lowerer.intern_mat(*cols, GpuVecSize::Bi);
                Ok(self.emit_expr(
                    block,
                    Expression::Compose {
                        ty: mat_ty,
                        components,
                    },
                ))
            }
            GpuType::Array { elem, len } => {
                let wrapped = NagaLowerer::needs_std140_array_wrapper(elem);
                let mut components = Vec::with_capacity(*len as usize);
                for i in 0..*len {
                    let elem_val = self.emit_expr(
                        block,
                        Expression::AccessIndex {
                            base: val,
                            index: i,
                        },
                    );
                    let unwrapped = if wrapped {
                        self.emit_expr(
                            block,
                            Expression::AccessIndex {
                                base: elem_val,
                                index: 0,
                            },
                        )
                    } else {
                        self.convert_from_std140(elem_val, elem, block)?
                    };
                    components.push(unwrapped);
                }
                let arr_ty = self.lowerer.intern_type(ty, None)?;
                Ok(self.emit_expr(
                    block,
                    Expression::Compose {
                        ty: arr_ty,
                        components,
                    },
                ))
            }
            GpuType::Struct(sid) => {
                let fields: Vec<GpuType> = self
                    .lowerer
                    .src
                    .structs
                    .get(sid.0 as usize)
                    .ok_or_else(|| {
                        GpuError::with_context(
                            GpuErrorKind::Lowering,
                            self.func_name,
                            format!("unknown struct id {}", sid.0),
                        )
                    })?
                    .fields
                    .iter()
                    .map(|f| f.ty.clone())
                    .collect();
                let mut components = Vec::with_capacity(fields.len());
                for (i, field_ty) in fields.iter().enumerate() {
                    let field_val = self.emit_expr(
                        block,
                        Expression::AccessIndex {
                            base: val,
                            index: i as u32,
                        },
                    );
                    components.push(self.convert_from_std140(field_val, field_ty, block)?);
                }
                let dst_ty = self.lowerer.intern_struct(*sid, None)?;
                Ok(self.emit_expr(
                    block,
                    Expression::Compose {
                        ty: dst_ty,
                        components,
                    },
                ))
            }
            _ => Ok(val),
        }
    }

    fn load_ptr_as_value(
        &mut self,
        expr: &GpuExpr,
        ptr: Handle<Expression>,
        block: &mut Block,
    ) -> Result<Handle<Expression>, GpuError> {
        let info = self.expr_layout_info(expr);
        if matches!(info, Some((LayoutRule::Std140, true))) {
            let inner_ptr = self.emit_expr(
                block,
                Expression::AccessIndex {
                    base: ptr,
                    index: 0,
                },
            );
            return Ok(self.emit_expr(block, Expression::Load { pointer: inner_ptr }));
        }
        let loaded = self.emit_expr(block, Expression::Load { pointer: ptr });
        let loaded = if matches!(info, Some((LayoutRule::Std140, false))) {
            let ty = self.infer_expr_type(expr)?;
            self.convert_from_std140(loaded, &ty, block)?
        } else {
            loaded
        };
        if self.infer_expr_type(expr).is_ok_and(|t| is_f16_type(&t)) {
            Ok(self.emit_quantize_f16(loaded, block))
        } else {
            Ok(loaded)
        }
    }

    fn lower_expr_val(&mut self, expr: &GpuExpr, block: &mut Block) -> Result<Handle<Expression>, GpuError> {
        match expr {
            GpuExpr::Located { expr, .. } => self.lower_expr_val(expr, block),
            GpuExpr::Literal(l) => {
                let nl = match *l {
                    GpuLiteral::Bool(v) => Literal::Bool(v),
                    GpuLiteral::I32(v) => Literal::I32(v),
                    GpuLiteral::U32(v) => Literal::U32(v),
                    GpuLiteral::F16(bits) => Literal::F32(f16_bits_to_f32(bits)),
                    GpuLiteral::F32(v) => Literal::F32(v),
                };
                Ok(self.append_no_emit(Expression::Literal(nl)))
            }
            GpuExpr::Param(idx) => {
                if let Some(&gid) = self.storage_bindings.get(idx) {
                    let gv = self.lowerer.global_handles.get(gid.0 as usize).ok_or_else(|| {
                        GpuError::with_context(
                            GpuErrorKind::Lowering,
                            self.func_name,
                            format!("unknown global id {}", gid.0),
                        )
                    })?;
                    let ptr = self.append_no_emit(Expression::GlobalVariable(*gv));
                    return Ok(self.emit_expr(block, Expression::Load { pointer: ptr }));
                }
                let remapped = self.param_remap.get(*idx as usize).copied().flatten().ok_or_else(|| {
                    GpuError::with_context(
                        GpuErrorKind::Lowering,
                        self.func_name,
                        format!("invalid param index {idx}"),
                    )
                })?;
                let arg = self.append_no_emit(Expression::FunctionArgument(remapped));
                Ok(if self.is_pointer_param(remapped) {
                    self.emit_expr(block, Expression::Load { pointer: arg })
                } else { arg })
            }
            GpuExpr::Const(cid) => {
                let ch = self.lowerer.const_handles.get(cid.0 as usize).ok_or_else(|| {
                    GpuError::with_context(
                        GpuErrorKind::Lowering,
                        self.func_name,
                        format!("unknown const id {}", cid.0),
                    )
                })?;
                Ok(self.append_no_emit(Expression::Constant(*ch)))
            }
            GpuExpr::Global(gid) if matches!(self.lowerer.src.globals.get(gid.0 as usize).map(|g| g.space),
                Some(GpuAddressSpace::Handle)) => self.lower_handle_expr(expr),
            GpuExpr::Local(_) | GpuExpr::Global(_) => {
                let ptr = self
                    .lower_expr_ptr(expr, block)?
                    .ok_or_else(|| GpuError::with_context(GpuErrorKind::Lowering, self.func_name, "missing pointer"))?;
                self.load_ptr_as_value(expr, ptr, block)
            }
            GpuExpr::Field { base, index } => {
                if let Some(base_ptr) = self.lower_expr_ptr(base, block)? {
                    let fp = self.emit_expr(
                        block,
                        Expression::AccessIndex {
                            base: base_ptr,
                            index: *index,
                        },
                    );
                    self.load_ptr_as_value(expr, fp, block)
                } else {
                    let bv = self.lower_expr_val(base, block)?;
                    Ok(self.emit_expr(block, Expression::AccessIndex { base: bv, index: *index }))
                }
            }
            GpuExpr::Index { base, index } => {
                let is_std140_mat_bi = matches!(
                    self.expr_layout_info(base),
                    Some((LayoutRule::Std140, _))
                ) && matches!(
                    self.infer_expr_type(base),
                    Ok(GpuType::Matrix {
                        rows: GpuVecSize::Bi,
                        ..
                    })
                );
                if is_std140_mat_bi {
                    let bv = self.lower_expr_val(base, block)?;
                    let idx_h = self.lower_expr_val(index, block)?;
                    return Ok(self.emit_expr(block, Expression::Access { base: bv, index: idx_h }));
                }
                if let Some(base_ptr) = self.lower_expr_ptr(base, block)? {
                    let idx_h = self.lower_expr_val(index, block)?;
                    let ep = self.emit_expr(
                        block,
                        Expression::Access {
                            base: base_ptr,
                            index: idx_h,
                        },
                    );
                    self.load_ptr_as_value(expr, ep, block)
                } else {
                    let bv = self.lower_expr_val(base, block)?;
                    let idx_h = self.lower_expr_val(index, block)?;
                    Ok(self.emit_expr(block, Expression::Access { base: bv, index: idx_h }))
                }
            }
            GpuExpr::Swizzle { base, components } => {
                let bv = self.lower_expr_val(base, block)?;
                let comp = |i: u8| -> Result<SwizzleComponent, GpuError> {
                    match i {
                        0 => Ok(SwizzleComponent::X),
                        1 => Ok(SwizzleComponent::Y),
                        2 => Ok(SwizzleComponent::Z),
                        3 => Ok(SwizzleComponent::W),
                        _ => Err(GpuError::with_context(
                            GpuErrorKind::Lowering,
                            self.func_name,
                            format!("invalid swizzle component {i}"),
                        )),
                    }
                };
                if components.len() == 1 {
                    return Ok(self.emit_expr(
                        block,
                        Expression::AccessIndex {
                            base: bv,
                            index: u32::from(components[0]),
                        },
                    ));
                }
                let size = match components.len() {
                    2 => VectorSize::Bi,
                    3 => VectorSize::Tri,
                    4 => VectorSize::Quad,
                    n => {
                        return Err(GpuError::with_context(
                            GpuErrorKind::Lowering,
                            self.func_name,
                            format!("invalid swizzle length {n}"),
                        ));
                    }
                };
                let mut pattern = [SwizzleComponent::X; 4];
                for (i, &c) in components.iter().enumerate() {
                    pattern[i] = comp(c)?;
                }
                Ok(self.emit_expr(
                    block,
                    Expression::Swizzle {
                        size,
                        vector: bv,
                        pattern,
                    },
                ))
            }
            GpuExpr::VectorCompose { size, scalar, args } => {
                let nsize = NagaLowerer::lower_vec_size(*size);
                if args.len() == 1 && matches!(self.infer_expr_type(&args[0])?, GpuType::Scalar(_)) {
                    let val = self.lower_expr_val(&args[0], block)?;
                    return Ok(self.emit_expr(
                        block,
                        Expression::Splat {
                            size: nsize,
                            value: val,
                        },
                    ));
                }
                let ty = self.lowerer.intern_vec(*size, *scalar);
                let mut components = Vec::with_capacity(args.len());
                for a in args {
                    components.push(self.lower_expr_val(a, block)?);
                }
                Ok(self.emit_expr(block, Expression::Compose { ty, components }))
            }
            GpuExpr::MatrixCompose {
                cols,
                rows,
                columns,
            } => {
                let ty = self.lowerer.intern_mat(*cols, *rows);
                let mut components = Vec::with_capacity(columns.len());
                for c in columns {
                    components.push(self.lower_expr_val(c, block)?);
                }
                Ok(self.emit_expr(block, Expression::Compose { ty, components }))
            }
            GpuExpr::ArrayCompose { elem, args } => {
                let arr_ty = GpuType::array(elem.clone(), args.len() as u32);
                let ty = self.lowerer.intern_type(&arr_ty, None)?;
                let mut components = Vec::with_capacity(args.len());
                for a in args {
                    components.push(self.lower_expr_val(a, block)?);
                }
                Ok(self.emit_expr(block, Expression::Compose { ty, components }))
            }
            GpuExpr::StructCompose { struct_id, args } => {
                let ty = self.lowerer.intern_struct(*struct_id, None)?;
                let mut components = Vec::with_capacity(args.len());
                for a in args {
                    components.push(self.lower_expr_val(a, block)?);
                }
                Ok(self.emit_expr(block, Expression::Compose { ty, components }))
            }
            GpuExpr::Unary { op, expr } => {
                let h = self.lower_expr_val(expr, block)?;
                let nop = match op {
                    GpuUnaryOp::Neg => UnaryOperator::Negate,
                    GpuUnaryOp::Not => UnaryOperator::LogicalNot,
                    GpuUnaryOp::BitNot => UnaryOperator::BitwiseNot,
                };
                Ok(self.emit_expr(block, Expression::Unary { op: nop, expr: h }))
            }
            GpuExpr::Binary { op, lhs, rhs } => {
                if matches!(op, GpuBinaryOp::And | GpuBinaryOp::Or) {
                    let (then_value, else_value) = if *op == GpuBinaryOp::And {
                        ((**rhs).clone(), GpuExpr::Literal(GpuLiteral::Bool(false)))
                    } else {
                        (GpuExpr::Literal(GpuLiteral::Bool(true)), (**rhs).clone())
                    };
                    let conditional = GpuExpr::IfElse {
                        ty: GpuType::bool(), cond: lhs.clone(), then_body: Vec::new(),
                        then_value: Box::new(then_value), else_body: Vec::new(),
                        else_value: Box::new(else_value),
                    };
                    return self.lower_expr_val(&conditional, block);
                }
                if matches!(op, GpuBinaryOp::Add | GpuBinaryOp::Sub | GpuBinaryOp::Mul) {
                    if let Some(res) = self.try_lower_guarded_f32_arith_tree(expr, block)? {
                        return Ok(res);
                    }
                }
                let left_ty = self.infer_expr_type(lhs)?;
                let right_ty = self.infer_expr_type(rhs)?;
                let mut lh = self.lower_expr_val(lhs, block)?;
                let mut rh = self.lower_expr_val(rhs, block)?;
                match (&left_ty, &right_ty) {
                    (GpuType::Vector { size, scalar }, GpuType::Scalar(other)) if scalar == other => {
                        rh = self.emit_expr(block, Expression::Splat {
                            size: NagaLowerer::lower_vec_size(*size), value: rh,
                        });
                    }
                    (GpuType::Scalar(other), GpuType::Vector { size, scalar }) if scalar == other => {
                        lh = self.emit_expr(block, Expression::Splat {
                            size: NagaLowerer::lower_vec_size(*size), value: lh,
                        });
                    }
                    _ => {}
                }
                if is_f32_scalar_or_vec(&left_ty) && is_f32_scalar_or_vec(&right_ty) {
                    if let Some((lib, helper_name, out_scalar)) = self.exact_binary_helper(*op) {
                        let vec_size = match (&left_ty, &right_ty) {
                            (GpuType::Vector { size, .. }, _) | (_, GpuType::Vector { size, .. }) => Some(*size),
                            _ => None,
                        };
                        return self.emit_exact_call(block, lib, helper_name, &[lh, rh], &out_scalar, vec_size);
                    }
                }
                let nop = match op {
                    GpuBinaryOp::Add => BinaryOperator::Add,
                    GpuBinaryOp::Sub => BinaryOperator::Subtract,
                    GpuBinaryOp::Mul => BinaryOperator::Multiply,
                    GpuBinaryOp::Div => BinaryOperator::Divide,
                    GpuBinaryOp::Rem => BinaryOperator::Modulo,
                    GpuBinaryOp::Eq => BinaryOperator::Equal,
                    GpuBinaryOp::Ne => BinaryOperator::NotEqual,
                    GpuBinaryOp::Lt => BinaryOperator::Less,
                    GpuBinaryOp::Le => BinaryOperator::LessEqual,
                    GpuBinaryOp::Gt => BinaryOperator::Greater,
                    GpuBinaryOp::Ge => BinaryOperator::GreaterEqual,
                    GpuBinaryOp::And => BinaryOperator::LogicalAnd,
                    GpuBinaryOp::Or => BinaryOperator::LogicalOr,
                    GpuBinaryOp::BitAnd => BinaryOperator::And,
                    GpuBinaryOp::BitOr => BinaryOperator::InclusiveOr,
                    GpuBinaryOp::BitXor => BinaryOperator::ExclusiveOr,
                    GpuBinaryOp::Shl => BinaryOperator::ShiftLeft,
                    GpuBinaryOp::Shr => BinaryOperator::ShiftRight,
                };
                let res = self.emit_expr(
                    block,
                    Expression::Binary {
                        op: nop,
                        left: lh,
                        right: rh,
                    },
                );
                let is_arith = matches!(
                    op,
                    GpuBinaryOp::Add
                        | GpuBinaryOp::Sub
                        | GpuBinaryOp::Mul
                        | GpuBinaryOp::Div
                        | GpuBinaryOp::Rem
                );
                if is_arith && (is_f16_type(&left_ty) || is_f16_type(&right_ty)) {
                    Ok(self.emit_quantize_f16(res, block))
                } else {
                    Ok(res)
                }
            }
            GpuExpr::Math { func, args } => {
                let broadcast = matches!(func, GpuMathFn::Min | GpuMathFn::Max | GpuMathFn::Clamp
                    | GpuMathFn::Mix | GpuMathFn::Smoothstep | GpuMathFn::Step
                    | GpuMathFn::Atan2 | GpuMathFn::Hypot | GpuMathFn::Pow);
                let vector_ty = if broadcast {
                    args.iter().map(|a| self.infer_expr_type(a)).collect::<Result<Vec<_>, _>>()?
                        .into_iter().find_map(|ty| match ty {
                            GpuType::Vector { size, scalar } => Some((size, scalar)),
                            _ => None,
                        })
                } else { None };
                let mut hs = Vec::with_capacity(args.len());
                for a in args {
                    let mut handle = self.lower_expr_val(a, block)?;
                    if let (Some((size, scalar)), GpuType::Scalar(actual)) =
                        (vector_ty, self.infer_expr_type(a)?) {
                        if scalar == actual {
                            handle = self.emit_expr(block, Expression::Splat {
                                size: NagaLowerer::lower_vec_size(size), value: handle,
                            });
                        }
                    }
                    hs.push(handle);
                }
                let pick = |idx: usize| -> Result<Handle<Expression>, GpuError> {
                    hs.get(idx).copied().ok_or_else(|| {
                        GpuError::with_context(
                            GpuErrorKind::Lowering,
                            self.func_name,
                            format!("math intrinsic {func:?} missing arg {idx}"),
                        )
                    })
                };
                let derivative = match func {
                    GpuMathFn::Dpdx => Some(DerivativeAxis::X),
                    GpuMathFn::Dpdy => Some(DerivativeAxis::Y),
                    GpuMathFn::Fwidth => Some(DerivativeAxis::Width),
                    _ => None,
                };
                if let Some(axis) = derivative {
                    let expr = pick(0)?;
                    return Ok(self.emit_expr(
                        block,
                        Expression::Derivative { axis, ctrl: DerivativeControl::None, expr },
                    ));
                }
                if let Some((lib, helper_name)) = self.exact_math_helper(*func) {
                    let arg0_ty = args.first().map(|a| self.infer_expr_type(a)).transpose()?;
                    let all_f32 = match vector_ty {
                        Some((_, s)) => s == GpuScalar::F32,
                        None => arg0_ty.as_ref().is_some_and(is_f32_scalar_or_vec),
                    };
                    if all_f32 {
                        let vec_size = vector_ty.map(|(sz, _)| sz).or(match arg0_ty {
                            Some(GpuType::Vector { size, scalar: GpuScalar::F32 }) => Some(size),
                            _ => None,
                        });
                        return self.emit_exact_call(block, lib, helper_name, &hs, &GpuType::f32(), vec_size);
                    }
                }
                let (fun, arg, arg1, arg2, arg3) = match func {
                    GpuMathFn::Min => (MathFunction::Min, pick(0)?, Some(pick(1)?), None, None),
                    GpuMathFn::Max => (MathFunction::Max, pick(0)?, Some(pick(1)?), None, None),
                    GpuMathFn::Clamp => (
                        MathFunction::Clamp,
                        pick(0)?,
                        Some(pick(1)?),
                        Some(pick(2)?),
                        None,
                    ),
                    GpuMathFn::Dot => {
                        let a = pick(0)?;
                        let b = pick(1)?;
                        if self.fn_precision == crate::exact::FloatPrecision::Exact {
                            if let GpuType::Vector { size, scalar: GpuScalar::F32 } =
                                self.infer_expr_type(&args[0])?
                            {
                                return self.emit_exact_dot(block, a, b, size);
                            }
                        }
                        (MathFunction::Dot, a, Some(b), None, None)
                    }
                    GpuMathFn::Cross => (MathFunction::Cross, pick(0)?, Some(pick(1)?), None, None),
                    GpuMathFn::Length => {
                        let v = pick(0)?;
                        if self.fn_precision == crate::exact::FloatPrecision::Exact {
                            if let GpuType::Vector { size, scalar: GpuScalar::F32 } =
                                self.infer_expr_type(&args[0])?
                            {
                                let name = match size {
                                    GpuVecSize::Bi => "slime_exact_length2",
                                    GpuVecSize::Tri => "slime_exact_length3",
                                    GpuVecSize::Quad => "slime_exact_length4",
                                };
                                return self.emit_exact_call(
                                    block,
                                    crate::exact::naga_import::ExactLib::Transcendentals,
                                    name,
                                    &[v],
                                    &GpuType::f32(),
                                    None,
                                );
                            }
                        }
                        (MathFunction::Length, v, None, None, None)
                    }
                    GpuMathFn::Distance => {
                        let a = pick(0)?;
                        let b = pick(1)?;
                        if self.fn_precision == crate::exact::FloatPrecision::Exact {
                            if let GpuType::Vector { size, scalar: GpuScalar::F32 } =
                                self.infer_expr_type(&args[0])?
                            {
                                let diff = self.emit_exact_call(
                                    block,
                                    crate::exact::naga_import::ExactLib::Basic,
                                    "slime_exact_sub",
                                    &[a, b],
                                    &GpuType::f32(),
                                    Some(size),
                                )?;
                                let name = match size {
                                    GpuVecSize::Bi => "slime_exact_length2",
                                    GpuVecSize::Tri => "slime_exact_length3",
                                    GpuVecSize::Quad => "slime_exact_length4",
                                };
                                return self.emit_exact_call(
                                    block,
                                    crate::exact::naga_import::ExactLib::Transcendentals,
                                    name,
                                    &[diff],
                                    &GpuType::f32(),
                                    None,
                                );
                            }
                        }
                        (MathFunction::Distance, a, Some(b), None, None)
                    }
                    GpuMathFn::Hypot => {
                        let a = pick(0)?;
                        let b = pick(1)?;
                        let v2 = self.lowerer.naga.types.insert(
                            naga::Type { name: None, inner: naga::TypeInner::Vector { size: naga::VectorSize::Bi, scalar: naga::Scalar::F32 } },
                            naga::Span::UNDEFINED,
                        );
                        let vec = self.emit_expr(block, naga::Expression::Compose { ty: v2, components: vec![a, b] });
                        (MathFunction::Length, vec, None, None, None)
                    }
                    GpuMathFn::LengthSq => {
                        let v = pick(0)?;
                        if self.fn_precision == crate::exact::FloatPrecision::Exact {
                            if let GpuType::Vector { size, scalar: GpuScalar::F32 } =
                                self.infer_expr_type(&args[0])?
                            {
                                return self.emit_exact_dot(block, v, v, size);
                            }
                        }
                        (MathFunction::Dot, v, Some(v), None, None)
                    }
                    GpuMathFn::Normalize => {
                        let arg = pick(0)?;
                        let ty = self.infer_expr_type(&args[0])?;
                        if self.fn_precision == crate::exact::FloatPrecision::Exact {
                            if let GpuType::Vector { size, scalar: GpuScalar::F32 } = ty {
                                let guarded = matches!(
                                    self.lowerer.exact_profile.strategy_for(crate::exact::ExactnessOp::Sqrt),
                                    crate::exact::OpStrategy::ChipNative { subnormal_guarded: true, .. }
                                ) && matches!(
                                    self.lowerer.exact_profile.strategy_for(crate::exact::ExactnessOp::Div),
                                    crate::exact::OpStrategy::ChipNative { subnormal_guarded: true, .. }
                                );
                                let name = match (size, guarded) {
                                    (GpuVecSize::Bi, false) => "slime_exact_normalize2",
                                    (GpuVecSize::Tri, false) => "slime_exact_normalize3",
                                    (GpuVecSize::Quad, false) => "slime_exact_normalize4",
                                    (GpuVecSize::Bi, true) => "slime_exact_normalize2_native_guarded",
                                    (GpuVecSize::Tri, true) => "slime_exact_normalize3_native_guarded",
                                    (GpuVecSize::Quad, true) => "slime_exact_normalize4_native_guarded",
                                };
                                return self.emit_exact_call(
                                    block,
                                    crate::exact::naga_import::ExactLib::Transcendentals,
                                    name,
                                    &[arg],
                                    &GpuType::f32(),
                                    None,
                                );
                            }
                        }
                        let function = self.lowerer.normalize_helper(ty)?;
                        return Ok(self.emit_value_call(block, function, vec![arg]));
                    }
                    GpuMathFn::Fma => (MathFunction::Fma, pick(0)?, Some(pick(1)?), Some(pick(2)?), None),
                    GpuMathFn::Mix => (
                        MathFunction::Mix,
                        pick(0)?,
                        Some(pick(1)?),
                        Some(pick(2)?),
                        None,
                    ),
                    GpuMathFn::Smoothstep => (
                        MathFunction::SmoothStep,
                        pick(0)?,
                        Some(pick(1)?),
                        Some(pick(2)?),
                        None,
                    ),
                    GpuMathFn::Step => (MathFunction::Step, pick(0)?, Some(pick(1)?), None, None),
                    GpuMathFn::Sin => (MathFunction::Sin, pick(0)?, None, None, None),
                    GpuMathFn::Cos => (MathFunction::Cos, pick(0)?, None, None, None),
                    GpuMathFn::Tan => (MathFunction::Tan, pick(0)?, None, None, None),
                    GpuMathFn::Atan => (MathFunction::Atan, pick(0)?, None, None, None),
                    GpuMathFn::Atan2 => (MathFunction::Atan2, pick(0)?, Some(pick(1)?), None, None),
                    GpuMathFn::Pow => (MathFunction::Pow, pick(0)?, Some(pick(1)?), None, None),
                    GpuMathFn::Exp => (MathFunction::Exp, pick(0)?, None, None, None),
                    GpuMathFn::Exp2 => (MathFunction::Exp2, pick(0)?, None, None, None),
                    GpuMathFn::Log => (MathFunction::Log, pick(0)?, None, None, None),
                    GpuMathFn::Log2 => (MathFunction::Log2, pick(0)?, None, None, None),
                    GpuMathFn::Asin => (MathFunction::Asin, pick(0)?, None, None, None),
                    GpuMathFn::Acos => (MathFunction::Acos, pick(0)?, None, None, None),
                    GpuMathFn::Sqrt => (MathFunction::Sqrt, pick(0)?, None, None, None),
                    GpuMathFn::Abs => (MathFunction::Abs, pick(0)?, None, None, None),
                    GpuMathFn::Floor => (MathFunction::Floor, pick(0)?, None, None, None),
                    GpuMathFn::Ceil => (MathFunction::Ceil, pick(0)?, None, None, None),
                    GpuMathFn::DivRn => {
                        let ty = self.infer_expr_type(&args[0])?;
                        return self.div_rn(block, ty, pick(0)?, pick(1)?);
                    }
                    GpuMathFn::Round => {
                        let arg = pick(0)?;
                        return Ok(self.round_away(block, arg, self.infer_expr_type(&args[0])?));
                    }
                    GpuMathFn::Fract => (MathFunction::Fract, pick(0)?, None, None, None),
                    GpuMathFn::Sign => (MathFunction::Sign, pick(0)?, None, None, None),
                    GpuMathFn::Reflect => {
                        (MathFunction::Reflect, pick(0)?, Some(pick(1)?), None, None)
                    }
                    GpuMathFn::Refract => (
                        MathFunction::Refract,
                        pick(0)?,
                        Some(pick(1)?),
                        Some(pick(2)?),
                        None,
                    ),
                    GpuMathFn::InverseSqrt => {
                        (MathFunction::InverseSqrt, pick(0)?, None, None, None)
                    }
                    GpuMathFn::CountOnes => {
                        (MathFunction::CountOneBits, pick(0)?, None, None, None)
                    }
                    GpuMathFn::LeadingZeros => {
                        (MathFunction::CountLeadingZeros, pick(0)?, None, None, None)
                    }
                    GpuMathFn::TrailingZeros => {
                        (MathFunction::CountTrailingZeros, pick(0)?, None, None, None)
                    }
                    GpuMathFn::Dpdx | GpuMathFn::Dpdy | GpuMathFn::Fwidth => {
                        unreachable!("derivatives are emitted above")
                    }
                };
                Ok(self.emit_expr(
                    block,
                    Expression::Math {
                        fun,
                        arg,
                        arg1,
                        arg2,
                        arg3,
                    },
                ))
            }
            GpuExpr::IfElse { cond, then_body, then_value, else_body, else_value, .. } => {
                let ty = self.infer_expr_type(expr)?;
                let naga_ty = self.lowerer.intern_type(&ty, None)?;
                let local = self.func.local_variables.append(LocalVariable {
                    name: Some("conditional_value".into()), ty: naga_ty, init: None,
                }, Span::UNDEFINED);
                let ptr = self.append_no_emit(Expression::LocalVariable(local));
                let condition = self.lower_condition(cond, block)?;
                let mut accept = Block::new();
                self.lower_stmts(then_body, &mut accept)?;
                let then_handle = self.lower_expr_val(then_value, &mut accept)?;
                accept.push(Statement::Store { pointer: ptr, value: then_handle }, Span::UNDEFINED);
                let mut reject = Block::new();
                self.lower_stmts(else_body, &mut reject)?;
                let else_handle = self.lower_expr_val(else_value, &mut reject)?;
                reject.push(Statement::Store { pointer: ptr, value: else_handle }, Span::UNDEFINED);
                block.push(Statement::If { condition, accept, reject }, Span::UNDEFINED);
                Ok(self.emit_expr(block, Expression::Load { pointer: ptr }))
            }
            GpuExpr::Sample { texture, sampler, mode, args } => {
                let func_name = self.func_name;
                let missing = |what: &str| {
                    GpuError::with_context(
                        GpuErrorKind::Lowering,
                        func_name,
                        format!("texture sample is missing its {what}"),
                    )
                };
                let coord = args.first().ok_or_else(|| missing("coordinate"))?;
                let extra = args.get(1);
                if extra.is_none() && *mode != GpuSampleMode::Auto {
                    return Err(missing("level or depth reference"));
                }
                let image = self.lower_handle_expr(texture)?;
                let sampler = self.lower_handle_expr(sampler)?;
                let coordinate = self.lower_expr_val(coord, block)?;
                let extra_h = match extra {
                    Some(e) => Some(self.lower_expr_val(e, block)?),
                    None => None,
                };
                let gradient_y = match args.get(2) {
                    Some(e) => Some(self.lower_expr_val(e, block)?),
                    None => None,
                };
                let (level, depth_ref) = match (mode, extra_h) {
                    (GpuSampleMode::Level, Some(l)) => (SampleLevel::Exact(l), None),
                    (GpuSampleMode::Compare, r) => (SampleLevel::Zero, r),
                    (GpuSampleMode::Gradient, Some(x)) =>
                        (SampleLevel::Gradient { x, y: gradient_y.ok_or_else(|| missing("y gradient"))? }, None),
                    _ => (SampleLevel::Auto, None),
                };
                Ok(self.emit_expr(
                    block,
                    Expression::ImageSample {
                        image,
                        sampler,
                        gather: None,
                        coordinate,
                        array_index: None,
                        offset: None,
                        level,
                        depth_ref,
                    },
                ))
            }
            GpuExpr::Load { texture, coord, level } => {
                let image = self.lower_handle_expr(texture)?;
                let coordinate = self.lower_expr_val(coord, block)?;
                let level = self.lower_expr_val(level, block)?;
                Ok(self.emit_expr(block, Expression::ImageLoad {
                    image, coordinate, array_index: None, sample: None, level: Some(level),
                }))
            }
            GpuExpr::Call { .. } => self.lower_expr_stmt(expr, block)?.ok_or_else(|| {
                GpuError::with_context(
                    GpuErrorKind::Lowering,
                    self.func_name,
                    "void function call used in value position",
                )
            }),
            GpuExpr::Cast { expr, to } => {
                let h = self.lower_expr_val(expr, block)?;
                let kind = NagaLowerer::lower_scalar(*to).kind;
                let cast_h = self.emit_expr(
                    block,
                    Expression::As {
                        expr: h,
                        kind,
                        convert: Some(if *to == GpuScalar::Bool { 1 } else { 4 }),
                    },
                );
                if *to == GpuScalar::F16 {
                    Ok(self.emit_quantize_f16(cast_h, block))
                } else {
                    Ok(cast_h)
                }
            }
            GpuExpr::Select {
                cond,
                then_val,
                else_val,
            } => {
                let c = self.lower_expr_val(cond, block)?;
                let t = self.lower_expr_val(then_val, block)?;
                let e = self.lower_expr_val(else_val, block)?;
                Ok(self.emit_expr(
                    block,
                    Expression::Select {
                        condition: c,
                        accept: t,
                        reject: e,
                    },
                ))
            }
            GpuExpr::Bitcast { expr, to } => {
                let h = self.lower_expr_val(expr, block)?;
                let kind = NagaLowerer::lower_scalar(*to).kind;
                Ok(self.emit_expr(
                    block,
                    Expression::As {
                        expr: h,
                        kind,
                        convert: None,
                    },
                ))
            }
            GpuExpr::Barrier(_) => Err(GpuError::with_context(
                GpuErrorKind::Lowering,
                self.func_name,
                "barrier cannot be lowered in value position",
            )),
        }
    }
}

fn collect_callees(stmts: &[GpuStmt], out: &mut Vec<GpuFuncId>) {
    for stmt in stmts {
        match stmt {
            GpuStmt::Let { init, .. } => collect_callees_expr(init, out),
            GpuStmt::Assign { target, value } => {
                for proj in &target.projections {
                    if let GpuPlaceProj::Index(idx) = proj {
                        collect_callees_expr(idx, out);
                    }
                }
                collect_callees_expr(value, out);
            }
            GpuStmt::If {
                cond,
                then_body,
                else_body,
            } => {
                collect_callees_expr(cond, out);
                collect_callees(then_body, out);
                collect_callees(else_body, out);
            }
            GpuStmt::Loop { body, continuing } => {
                collect_callees(body, out);
                collect_callees(continuing, out);
            }
            GpuStmt::For {
                init,
                cond,
                step,
                body,
            } => {
                if let Some(i) = init {
                    collect_callees(std::slice::from_ref(i.as_ref()), out);
                }
                collect_callees_expr(cond, out);
                if let Some(s) = step {
                    collect_callees(std::slice::from_ref(s.as_ref()), out);
                }
                collect_callees(body, out);
            }
            GpuStmt::Return(Some(e)) | GpuStmt::Expr(e) => collect_callees_expr(e, out),
            GpuStmt::Atomic { target, value, compare, .. } => {
                for p in &target.projections {
                    if let GpuPlaceProj::Index(idx) = p {
                        collect_callees_expr(idx, out);
                    }
                }
                collect_callees_expr(value, out);
                if let Some(c) = compare {
                    collect_callees_expr(c, out);
                }
            }
            GpuStmt::TextureStore { texture, coord, value } => {
                collect_callees_expr(texture, out);
                collect_callees_expr(coord, out);
                collect_callees_expr(value, out);
            }
            GpuStmt::SubgroupBallot { predicate, .. } => {
                if let Some(p) = predicate {
                    collect_callees_expr(p, out);
                }
            }
            GpuStmt::SubgroupCollective { value, .. } => collect_callees_expr(value, out),
            GpuStmt::SubgroupShuffle { value, lane_or_mask, .. } => {
                collect_callees_expr(value, out);
                if let Some(l) = lane_or_mask {
                    collect_callees_expr(l, out);
                }
            }
            GpuStmt::MatrixUnitMulAdd { dst, a, b, c, .. } => {
                for place in [dst, a, b, c] {
                    for p in &place.projections {
                        if let GpuPlaceProj::Index(idx) = p {
                            collect_callees_expr(idx, out);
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

fn collect_callees_expr(expr: &GpuExpr, out: &mut Vec<GpuFuncId>) {
    match expr {
        GpuExpr::Call { func, args } => {
            out.push(*func);
            for a in args {
                collect_callees_expr(a, out);
            }
        }
        GpuExpr::VectorCompose { args, .. }
        | GpuExpr::ArrayCompose { args, .. }
        | GpuExpr::StructCompose { args, .. }
        | GpuExpr::Math { args, .. }
        | GpuExpr::Sample { args, .. } => {
            for a in args {
                collect_callees_expr(a, out);
            }
        }
        GpuExpr::Load { texture, coord, level } => {
            collect_callees_expr(texture, out);
            collect_callees_expr(coord, out);
            collect_callees_expr(level, out);
        }
        GpuExpr::IfElse { cond, then_body, then_value, else_body, else_value, .. } => {
            collect_callees_expr(cond, out);
            collect_callees(then_body, out);
            collect_callees_expr(then_value, out);
            collect_callees(else_body, out);
            collect_callees_expr(else_value, out);
        }
        GpuExpr::MatrixCompose { columns, .. } => {
            for c in columns {
                collect_callees_expr(c, out);
            }
        }
        GpuExpr::Field { base, .. }
        | GpuExpr::Swizzle { base, .. }
        | GpuExpr::Unary { expr: base, .. }
        | GpuExpr::Located { expr: base, .. }
        | GpuExpr::Cast { expr: base, .. }
        | GpuExpr::Bitcast { expr: base, .. } => collect_callees_expr(base, out),
        GpuExpr::Index { base, index } => {
            collect_callees_expr(base, out);
            collect_callees_expr(index, out);
        }
        GpuExpr::Binary { lhs, rhs, .. } => {
            collect_callees_expr(lhs, out);
            collect_callees_expr(rhs, out);
        }
        GpuExpr::Select {
            cond,
            then_val,
            else_val,
        } => {
            collect_callees_expr(cond, out);
            collect_callees_expr(then_val, out);
            collect_callees_expr(else_val, out);
        }
        GpuExpr::Literal(_)
        | GpuExpr::Param(_)
        | GpuExpr::Local(_)
        | GpuExpr::Global(_)
        | GpuExpr::Const(_)
        | GpuExpr::Barrier(_) => {}
    }
}

/// Lower a validated [`GpuModule`] into `naga::Module`, run strict validation,
/// and emit WGSL, SPIR-V, MSL, and HLSL shader code.
pub fn lower_and_emit(
    module: &GpuModule,
    options: &CompileOptions,
) -> Result<EmittedShaders, GpuError> {
    if let Some(ref prof) = options.exact_profile {
        for (&fid, &req) in &module.precision.fn_precision {
            if !prof.precision.can_flow_into(req) {
                let fname = module.functions.get(fid.0 as usize).map_or("fn", |f| f.name.as_str());
                return Err(GpuError::with_context(
                    GpuErrorKind::PrecisionLoss,
                    fname,
                    format!(
                        "compile options ({}) cannot relax explicit function contract ({req})",
                        prof.precision
                    ),
                )
                .with_span(module.func_span(fid)));
            }
        }
        for (&fid, &req) in &module.precision.return_precision {
            if !prof.precision.can_flow_into(req) {
                let fname = module.functions.get(fid.0 as usize).map_or("fn", |f| f.name.as_str());
                return Err(GpuError::with_context(
                    GpuErrorKind::PrecisionLoss,
                    fname,
                    format!(
                        "compile options ({}) cannot relax explicit return contract ({req})",
                        prof.precision
                    ),
                )
                .with_span(module.func_span(fid)));
            }
        }
        for (&gid, &req) in &module.precision.global_precision {
            if let Some(g) = module.globals.get(gid.0 as usize) {
                let writable = matches!(
                    g.space,
                    GpuAddressSpace::StorageReadWrite | GpuAddressSpace::Handle
                );
                if writable && !prof.precision.can_flow_into(req) {
                    return Err(GpuError::with_context(
                        GpuErrorKind::PrecisionLoss,
                        &g.name,
                        format!(
                            "compile options ({}) cannot relax explicit storage contract ({req})",
                            prof.precision
                        ),
                    ));
                }
            }
        }
    }
    let mut lowerer = NagaLowerer::new(module);
    if let Some(ref prof) = options.exact_profile {
        lowerer.exact_profile = prof.clone();
    }
    lowerer.lower_all()?;
    let span_table = lowerer.span_table;
    let std140_aligned_structs = lowerer.std140_aligned_structs;
    let naga_module = lowerer.naga;

    let mut validator = Validator::new(ValidationFlags::all(), options.capabilities);
    if options.capabilities.contains(Capabilities::SUBGROUP) {
        validator.subgroup_stages(naga::valid::ShaderStages::COMPUTE);
        validator.subgroup_operations(naga::valid::SubgroupOperationSet::all());
    }
    let module_info = validator.validate(&naga_module).map_err(|e| {
        let mut resolved_span = None;
        let mut label_note = String::new();
        for (sp, label) in e.spans() {
            if resolved_span.is_none() {
                resolved_span = sp
                    .to_range()
                    .and_then(|r| r.start.checked_sub(1))
                    .and_then(|idx| span_table.get(idx).copied());
            }
            if !label.is_empty() && label_note.is_empty() {
                label_note = format!(" ({label})");
            }
        }
        if resolved_span.is_none() {
            if let naga::valid::ValidationError::EntryPoint { name, .. } = e.as_inner() {
                if let Some((idx, _)) = module
                    .functions
                    .iter()
                    .enumerate()
                    .find(|(_, f)| f.stage.is_some() && &f.name == name)
                {
                    resolved_span = module.func_span(GpuFuncId(idx as u32));
                }
            }
        }
        GpuError::with_context(
            GpuErrorKind::NagaValidation,
            &module.name,
            format!("{:?}{label_note}", e.as_inner()),
        )
        .with_span(resolved_span)
    })?;

    let raw_wgsl = naga::back::wgsl::write_string(
        &naga_module,
        &module_info,
        naga::back::wgsl::WriterFlags::empty(),
    )
    .map_err(|e| GpuError::with_context(GpuErrorKind::BackendEmit, "wgsl", e.to_string()))?;
    let mut wgsl = annotate_wgsl_struct_align(&raw_wgsl, &naga_module, &std140_aligned_structs);

    if options.verify_wgsl_roundtrip {
        let reparsed = naga::front::wgsl::parse_str(&wgsl)
            .map_err(|e| GpuError::with_context(GpuErrorKind::WgslRoundTrip, "wgsl-in", e.emit_to_string(&wgsl)))?;
        let mut rt_validator = Validator::new(ValidationFlags::all(), options.capabilities);
        if options.capabilities.contains(Capabilities::SUBGROUP) {
            rt_validator.subgroup_stages(naga::valid::ShaderStages::COMPUTE);
            rt_validator.subgroup_operations(naga::valid::SubgroupOperationSet::all());
        }
        rt_validator
            .validate(&reparsed)
            .map_err(|e| GpuError::with_context(GpuErrorKind::WgslRoundTrip, "wgsl-validate", e.emit_to_string(&wgsl)))?;
        verify_wgsl_struct_layouts(&naga_module, &reparsed, &std140_aligned_structs)?;
    }

    // Naga 24 omits the WGSL `enable subgroups;` directive required by browser
    // Tint/WebGPU compilers when subgroup built-ins or ops are emitted.
    if options.capabilities.contains(Capabilities::SUBGROUP) && wgsl_uses_subgroups(&wgsl) {
        wgsl = format!("enable subgroups;\n{wgsl}");
    }

    let mut spv_opts = naga::back::spv::Options {
        lang_version: options.spv_version,
        ..Default::default()
    };
    spv_opts.flags.set(
        naga::back::spv::WriterFlags::ADJUST_COORDINATE_SPACE,
        options.spv_adjust_coordinate_space,
    );
    let mut spirv_words = naga::back::spv::write_vec(&naga_module, &module_info, &spv_opts, None)
        .map_err(|e| GpuError::with_context(GpuErrorKind::BackendEmit, "spirv", e.to_string()))?;

    let spirv_combined_samplers = if options.spv_combined_samplers {
        crate::spirv::combine_samplers(&mut spirv_words)?
    } else {
        Vec::new()
    };
    let is_exact_mode = options
        .exact_profile
        .as_ref()
        .map_or(true, |p| p.precision.max_ulps() == 0);
    if is_exact_mode {
        decorate_spirv_no_contraction(&mut spirv_words);
    }

    // Metal has separate buffer, texture and sampler namespaces. Pack the
    // resources actually reached by each entry, including helper calls.
    let mut msl_maps = std::collections::BTreeMap::new();
    let mut msl_bindings = Vec::new();
    for entry in &naga_module.entry_points {
        let function_index = module.functions.iter().position(|f|
            f.stage.is_some() && f.name == entry.name).ok_or_else(||
            GpuError::with_context(GpuErrorKind::BackendEmit, "msl",
                format!("unknown entry point `{}`", entry.name)))?;
        let used = referenced_globals_from(module, vec![GpuFuncId(function_index as u32)]);
        let mut resources: Vec<_> = module.globals.iter().enumerate()
            .filter(|(index, g)| {
                g.space != GpuAddressSpace::WorkGroup
                    && used.contains(&GpuGlobalId(*index as u32))
            })
            .map(|(_, g)| g).collect();
        resources.sort_by_key(|g| (g.group, g.binding));
        let mut bindings = naga::back::msl::EntryPointResources {
            sizes_buffer: Some(30), ..Default::default()
        };
        let (mut next_buffer, mut next_texture, mut next_sampler) = (0u8, 0u8, 0u8);
        for g in resources {
            let mut target = naga::back::msl::BindTarget::default();
            let (namespace, slot) = match &g.ty {
                GpuType::Texture(_) => {
                    let slot = next_texture;
                    next_texture = next_texture.checked_add(1).ok_or_else(||
                        GpuError::new(GpuErrorKind::BackendEmit, "Metal texture slots exhausted"))?;
                    target.texture = Some(slot);
                    ("texture", slot)
                }
                GpuType::Sampler { .. } => {
                    let slot = next_sampler;
                    next_sampler = next_sampler.checked_add(1).ok_or_else(||
                        GpuError::new(GpuErrorKind::BackendEmit, "Metal sampler slots exhausted"))?;
                    target.sampler = Some(naga::back::msl::BindSamplerTarget::Resource(slot));
                    ("sampler", slot)
                }
                _ => {
                    if next_buffer >= 30 {
                        return Err(GpuError::with_context(GpuErrorKind::BackendEmit, "msl",
                            "Metal buffer slots exhausted (slot 30 holds runtime array lengths)"));
                    }
                    let slot = next_buffer;
                    next_buffer += 1;
                    target.buffer = Some(slot);
                    target.mutable = g.space == GpuAddressSpace::StorageReadWrite;
                    ("buffer", slot)
                }
            };
            bindings.resources.insert(naga::ResourceBinding { group: g.group, binding: g.binding }, target);
            msl_bindings.push(MetalBindingEntry { entry: entry.name.clone(), group: g.group,
                binding: g.binding, namespace, slot });
        }
        msl_maps.insert(entry.name.clone(), bindings);
    }
    let msl_opts = naga::back::msl::Options {
        fake_missing_bindings: false,
        per_entry_point_map: msl_maps,
        lang_version: options.msl_version,
        zero_initialize_workgroup_memory: options.msl_zero_init_workgroup,
        force_loop_bounding: options.msl_force_loop_bounding,
        ..Default::default()
    };
    let msl_pipeline_opts = naga::back::msl::PipelineOptions::default();
    let (msl, translation) = naga::back::msl::write_string(
        &naga_module,
        &module_info,
        &msl_opts,
        &msl_pipeline_opts,
    )
    .map_err(|e| GpuError::with_context(GpuErrorKind::BackendEmit, "msl", e.to_string()))?;
    // Metal clients commonly compile source with default (fast) math. That
    // permits replacing x / y with x * reciprocal(y), introducing a second
    // rounding error. Carry safe arithmetic in the source for every client.
    // The pragma governs operators, while the default library sqrt can
    // still use a fast estimate. Select the precise overload explicitly
    // so normalization divides by the same rounded length as the VM.
    let msl = format!(
        "#pragma METAL fp math_mode(safe)\n{}",
        msl.replace("metal::sqrt(", "metal::precise::sqrt("),
    );
    let msl_entry_names = translation.entry_point_names.into_iter().map(|result|
        result.map_err(|e| GpuError::with_context(GpuErrorKind::BackendEmit, "msl", e.to_string())))
        .collect::<Result<Vec<_>, _>>()?;

    let hlsl_opts = naga::back::hlsl::Options {
        shader_model: options.hlsl_shader_model,
        ..Default::default()
    };
    let mut hlsl = String::new();
    let hlsl_has_cas = module_has_compare_exchange(module);
    let hlsl_has_struct_arr_store = module_has_storage_struct_array_store(module);
    let hlsl_entry_names = if hlsl_has_cas || hlsl_has_struct_arr_store {
        // Re-lower strictly for HLSL when working around Naga 24 HLSL writer gaps:
        // (1) missing `InterlockedCompareExchange`, (2) `write_value_type Struct`
        // when storing fixed-size arrays of structs into `RWByteAddressBuffer`.
        let mut hlsl_lowerer = NagaLowerer::new(module);
        hlsl_lowerer.hlsl_cas_mode = hlsl_has_cas;
        hlsl_lowerer.hlsl_split_struct_array_stores = hlsl_has_struct_arr_store;
        if let Some(ref prof) = options.exact_profile {
            hlsl_lowerer.exact_profile = prof.clone();
        }
        hlsl_lowerer.lower_all()?;
        let cas_count = hlsl_lowerer.hlsl_cas_count;
        let hlsl_naga = hlsl_lowerer.naga;
        let mut hlsl_validator = Validator::new(ValidationFlags::all(), options.capabilities);
        if options.capabilities.contains(Capabilities::SUBGROUP) {
            hlsl_validator.subgroup_stages(naga::valid::ShaderStages::COMPUTE);
            hlsl_validator.subgroup_operations(naga::valid::SubgroupOperationSet::all());
        }
        let hlsl_info = hlsl_validator.validate(&hlsl_naga).map_err(|e| {
            GpuError::with_context(GpuErrorKind::BackendEmit, "hlsl-relower", format!("{:?}", e.as_inner()))
        })?;
        let mut hlsl_writer = naga::back::hlsl::Writer::new(&mut hlsl, &hlsl_opts);
        let hlsl_reflection = hlsl_writer
            .write(&hlsl_naga, &hlsl_info, None)
            .map_err(|e| GpuError::with_context(GpuErrorKind::BackendEmit, "hlsl", e.to_string()))?;
        if hlsl_has_cas {
            hlsl = rewrite_hlsl_compare_exchange(&hlsl, cas_count)?;
        }
        hlsl_reflection
            .entry_point_names
            .into_iter()
            .map(|r| r.map_err(|e| GpuError::with_context(GpuErrorKind::BackendEmit, "hlsl", e.to_string())))
            .collect::<Result<Vec<_>, _>>()?
    } else {
        let mut hlsl_writer = naga::back::hlsl::Writer::new(&mut hlsl, &hlsl_opts);
        let hlsl_reflection = hlsl_writer
            .write(&naga_module, &module_info, None)
            .map_err(|e| GpuError::with_context(GpuErrorKind::BackendEmit, "hlsl", e.to_string()))?;
        hlsl_reflection
            .entry_point_names
            .into_iter()
            .map(|r| r.map_err(|e| GpuError::with_context(GpuErrorKind::BackendEmit, "hlsl", e.to_string())))
            .collect::<Result<Vec<_>, _>>()?
    };
    let hlsl = if is_exact_mode {
        mark_hlsl_precise(&hlsl)
    } else {
        hlsl
    };

    Ok(EmittedShaders {
        naga_module,
        module_info,
        wgsl,
        spirv_words,
        spirv_combined_samplers,
        msl,
        msl_entry_names,
        msl_bindings,
        hlsl,
        hlsl_entry_names,
    })
}

fn is_f16_type(ty: &GpuType) -> bool {
    matches!(
        ty,
        GpuType::Scalar(GpuScalar::F16) | GpuType::Vector { scalar: GpuScalar::F16, .. }
    )
}

fn is_f32_scalar_or_vec(ty: &GpuType) -> bool {
    matches!(
        ty,
        GpuType::Scalar(GpuScalar::F32) | GpuType::Vector { scalar: GpuScalar::F32, .. }
    )
}

fn strip_wgsl_comments(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            out.push(' ');
        } else {
            let ch = src[i..].chars().next().unwrap_or(' ');
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn wgsl_uses_subgroups(wgsl: &str) -> bool {
    let code = strip_wgsl_comments(wgsl);
    // Match `@builtin(subgroup_*)` attributes (allowing whitespace inside parens).
    let mut off = 0usize;
    while let Some(rel) = code[off..].find("@builtin") {
        let pos = off + rel + "@builtin".len();
        let after = code[pos..].trim_start();
        if let Some(rest) = after.strip_prefix('(') {
            if let Some(end) = rest.find(')') {
                let name = rest[..end].trim();
                if matches!(
                    name,
                    "subgroup_size" | "subgroup_invocation_id" | "subgroup_id" | "num_subgroups"
                ) {
                    return true;
                }
            }
        }
        off = pos;
    }
    // Match word-bounded subgroup built-in calls followed by `(`.
    const CALLS: &[&str] = &[
        "subgroupBallot",
        "subgroupAdd",
        "subgroupExclusiveAdd",
        "subgroupInclusiveAdd",
        "subgroupMul",
        "subgroupExclusiveMul",
        "subgroupInclusiveMul",
        "subgroupMin",
        "subgroupMax",
        "subgroupAnd",
        "subgroupOr",
        "subgroupXor",
        "subgroupAll",
        "subgroupAny",
        "subgroupBroadcast",
        "subgroupShuffle",
        "subgroupShuffleUp",
        "subgroupShuffleDown",
        "subgroupShuffleXor",
    ];
    for name in CALLS {
        let mut cursor = 0usize;
        while let Some(rel) = code[cursor..].find(name) {
            let pos = cursor + rel;
            let before_ok = pos == 0
                || !code[..pos]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
            let after_ok = code[pos + name.len()..].trim_start().starts_with('(');
            if before_ok && after_ok {
                return true;
            }
            cursor = pos + name.len();
        }
    }
    false
}

fn stmt_has_compare_exchange(stmt: &GpuStmt) -> bool {
    match stmt {
        GpuStmt::Atomic { op: crate::ir::GpuAtomicOp::CompareExchange, .. } => true,
        GpuStmt::If { then_body, else_body, .. } => {
            then_body.iter().any(stmt_has_compare_exchange)
                || else_body.iter().any(stmt_has_compare_exchange)
        }
        GpuStmt::For { init, step, body, .. } => {
            init.as_deref().is_some_and(stmt_has_compare_exchange)
                || step.as_deref().is_some_and(stmt_has_compare_exchange)
                || body.iter().any(stmt_has_compare_exchange)
        }
        GpuStmt::Loop { body, continuing } => {
            body.iter().any(stmt_has_compare_exchange)
                || continuing.iter().any(stmt_has_compare_exchange)
        }
        _ => false,
    }
}

fn module_has_compare_exchange(module: &GpuModule) -> bool {
    module
        .functions
        .iter()
        .any(|f| f.body.iter().any(stmt_has_compare_exchange))
}

fn split_top_level_args(inner: &str) -> Vec<&str> {
    let mut args = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (i, ch) in inner.char_indices() {
        match ch {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                args.push(inner[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    args.push(inner[start..].trim());
    args
}

fn decorate_spirv_no_contraction(words: &mut Vec<u32>) {
    use spirv::{Decoration, Op};
    use std::collections::HashSet;

    if words.len() < 5 {
        return;
    }
    let mut pos = 5usize;
    let mut insert_at: Option<usize> = None;
    let mut existing = HashSet::new();
    let mut targets = Vec::new();
    let mut seen = HashSet::new();
    while pos < words.len() {
        let header = words[pos];
        let count = (header >> 16) as usize;
        if count == 0 || pos + count > words.len() {
            return;
        }
        let Some(op) = Op::from_u32(header & 0xffff) else {
            return;
        };
        let inst = &words[pos..pos + count];
        if insert_at.is_none()
            && !matches!(
                op,
                Op::Capability
                    | Op::Extension
                    | Op::ExtInstImport
                    | Op::MemoryModel
                    | Op::EntryPoint
                    | Op::ExecutionMode
                    | Op::ExecutionModeId
                    | Op::String
                    | Op::SourceExtension
                    | Op::Source
                    | Op::SourceContinued
                    | Op::Name
                    | Op::MemberName
                    | Op::ModuleProcessed
                    | Op::Decorate
                    | Op::MemberDecorate
                    | Op::DecorationGroup
                    | Op::GroupDecorate
                    | Op::GroupMemberDecorate
                    | Op::DecorateId
                    | Op::DecorateString
                    | Op::MemberDecorateString
            )
        {
            insert_at = Some(pos);
        }
        if op == Op::Decorate && inst.len() >= 3 && inst[2] == Decoration::NoContraction as u32 {
            existing.insert(inst[1]);
        }
        if matches!(
            op,
            Op::FAdd
                | Op::FSub
                | Op::FMul
                | Op::FDiv
                | Op::FRem
                | Op::FMod
                | Op::VectorTimesScalar
                | Op::MatrixTimesScalar
                | Op::VectorTimesMatrix
                | Op::MatrixTimesVector
                | Op::MatrixTimesMatrix
                | Op::Dot
        ) && inst.len() >= 3
            && seen.insert(inst[2])
        {
            targets.push(inst[2]);
        }
        pos += count;
    }
    let Some(at) = insert_at else {
        return;
    };
    let mut extra = Vec::with_capacity(targets.len() * 3);
    for id in targets {
        if !existing.contains(&id) {
            extra.push((3u32 << 16) | (Op::Decorate as u32));
            extra.push(id);
            extra.push(Decoration::NoContraction as u32);
        }
    }
    if !extra.is_empty() {
        words.splice(at..at, extra);
    }
}

fn type_has_fixed_struct_array_inner(module: &GpuModule, ty: &GpuType, depth: u32) -> bool {
    if depth > 32 {
        return false;
    }
    match ty {
        GpuType::Array { elem, .. } => {
            matches!(elem.as_ref(), GpuType::Struct(_))
                || type_has_fixed_struct_array_inner(module, elem, depth + 1)
        }
        GpuType::Struct(sid) => module
            .structs
            .get(sid.0 as usize)
            .is_some_and(|s| {
                s.fields
                    .iter()
                    .any(|f| type_has_fixed_struct_array_inner(module, &f.ty, depth + 1))
            }),
        _ => false,
    }
}

fn type_has_fixed_struct_array(module: &GpuModule, ty: &GpuType) -> bool {
    type_has_fixed_struct_array_inner(module, ty, 0)
}

fn module_has_storage_struct_array_store(module: &GpuModule) -> bool {
    module.globals.iter().any(|g| {
        if g.space != GpuAddressSpace::StorageReadWrite {
            return false;
        }
        let elem = match &g.ty {
            GpuType::RuntimeArray { elem } => elem.as_ref(),
            other => other,
        };
        type_has_fixed_struct_array(module, elem)
    })
}

fn hlsl_float_type_prefix(trimmed: &str) -> Option<&'static str> {
    for ty in [
        "float4x4", "float4x3", "float4x2", "float3x4", "float3x3", "float3x2", "float2x4",
        "float2x3", "float2x2", "float4", "float3", "float2", "float",
    ] {
        if let Some(rest) = trimmed.strip_prefix(ty) {
            if rest.starts_with(' ') {
                return Some(ty);
            }
        }
    }
    None
}

fn mark_hlsl_precise(hlsl: &str) -> String {
    let mut out = String::with_capacity(hlsl.len() + 256);
    let mut in_func = false;
    let mut pending_ret_ty: Option<Option<&'static str>> = None;
    let mut cur_ret_ty: Option<&'static str> = None;
    let mut depth = 0i32;
    let mut ret_seq = 0u32;
    for line in hlsl.split_inclusive('\n') {
        let trimmed = line.trim_start();
        let indent = &line[..line.len() - trimmed.len()];
        let newline = if line.ends_with('\n') { "\n" } else { "" };
        let body = trimmed.strip_suffix('\n').unwrap_or(trimmed);
        if depth == 0 {
            let is_type_block = body.starts_with("struct ")
                || body.starts_with("cbuffer ")
                || body.starts_with("tbuffer ");
            if !is_type_block && !body.starts_with("static ") && body.contains('(') {
                let ret = hlsl_float_type_prefix(body);
                if body.ends_with('{') {
                    in_func = true;
                    cur_ret_ty = ret;
                    pending_ret_ty = None;
                } else if body.ends_with(')') {
                    pending_ret_ty = Some(ret);
                }
            } else if body == "{" {
                if let Some(ret) = pending_ret_ty.take() {
                    in_func = true;
                    cur_ret_ty = ret;
                }
            } else if !body.is_empty() {
                pending_ret_ty = None;
            }
            out.push_str(line);
        } else if in_func {
            let after_const = body.strip_prefix("const ").unwrap_or(body);
            if let Some(ty) = hlsl_float_type_prefix(after_const) {
                // Local float declaration inside a function body (not `static const`, not a struct field, not a call).
                let after_ty = after_const[ty.len()..].trim_start();
                let ident_end = after_ty
                    .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .unwrap_or(after_ty.len());
                let tail = after_ty[ident_end..].trim_start();
                let is_local_decl = ident_end > 0
                    && !body.starts_with("precise ")
                    && !body.contains("precise ")
                    && (tail.starts_with('=') || tail.starts_with(';') || tail.starts_with('['));
                if is_local_decl {
                    out.push_str(indent);
                    out.push_str("precise ");
                    out.push_str(body);
                    out.push_str(newline);
                } else {
                    out.push_str(line);
                }
            } else if let (Some(ret_ty), Some(expr)) = (
                cur_ret_ty,
                body.strip_prefix("return ")
                    .and_then(|s| s.strip_suffix(';')),
            ) {
                let expr = expr.trim();
                if expr.contains(['+', '-', '*', '/']) {
                    let tmp = format!("_slime_exact_ret_{ret_seq}");
                    ret_seq += 1;
                    out.push_str(indent);
                    out.push_str("precise ");
                    out.push_str(ret_ty);
                    out.push(' ');
                    out.push_str(&tmp);
                    out.push_str(" = ");
                    out.push_str(expr);
                    out.push(';');
                    out.push_str(newline);
                    out.push_str(indent);
                    out.push_str("return ");
                    out.push_str(&tmp);
                    out.push(';');
                    out.push_str(newline);
                } else {
                    out.push_str(line);
                }
            } else {
                out.push_str(line);
            }
        } else {
            out.push_str(line);
        }
        for ch in body.chars() {
            if ch == '{' {
                depth += 1;
            } else if ch == '}' {
                depth -= 1;
                if depth == 0 {
                    in_func = false;
                    cur_ret_ty = None;
                }
            }
        }
    }
    out
}

fn rewrite_hlsl_compare_exchange(hlsl: &str, expected: usize) -> Result<String, GpuError> {
    let mut out = String::with_capacity(hlsl.len() + expected * 32);
    let mut pending_cmp: Option<String> = None;
    let mut replaced = 0usize;
    for line in hlsl.split_inclusive('\n') {
        let trimmed = line.trim();
        if let Some(eq_idx) = trimmed.find(" = ") {
            let lhs = trimmed[..eq_idx].trim();
            if lhs.starts_with("_slime_cas_cmp_") && trimmed.ends_with(';') {
                pending_cmp = Some(lhs.to_owned());
                out.push_str(line);
                continue;
            }
        }
        if let Some(call_pos) = line.find("InterlockedExchange(") {
            if let Some(cmp_var) = pending_cmp.take() {
                let open = call_pos + "InterlockedExchange".len();
                let bytes = line.as_bytes();
                let mut depth = 0usize;
                let mut close_opt = None;
                for (offset, &b) in bytes[open..].iter().enumerate() {
                    match b {
                        b'(' => depth += 1,
                        b')' => {
                            depth -= 1;
                            if depth == 0 {
                                close_opt = Some(open + offset);
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                let close = close_opt.ok_or_else(|| {
                    GpuError::with_context(
                        GpuErrorKind::BackendEmit,
                        "hlsl",
                        "unclosed InterlockedExchange call during CAS lowering",
                    )
                })?;
                let args = split_top_level_args(&line[open + 1..close]);
                if args.len() != 3 {
                    return Err(GpuError::with_context(
                        GpuErrorKind::BackendEmit,
                        "hlsl",
                        format!("expected 3 InterlockedExchange args for CAS, got {}", args.len()),
                    ));
                }
                out.push_str(&line[..call_pos]);
                out.push_str(&format!(
                    "InterlockedCompareExchange({}, {cmp_var}, {}, {})",
                    args[0], args[1], args[2]
                ));
                out.push_str(&line[close + 1..]);
                replaced += 1;
                continue;
            }
        }
        out.push_str(line);
    }
    if pending_cmp.is_some() || replaced != expected {
        return Err(GpuError::with_context(
            GpuErrorKind::BackendEmit,
            "hlsl",
            format!("HLSL CAS rewrite mismatch: replaced {replaced}, expected {expected}"),
        ));
    }
    Ok(out)
}

/// Naga 24's WGSL writer drops struct member `@align(...)` attributes.
/// Restore explicit alignment on every `Std140` struct and wrapper type so
/// WGSL matches the canonical `layout.rs` offsets and strides on real WebGPU.
fn annotate_wgsl_struct_align(
    wgsl: &str,
    module: &Module,
    aligned_structs: &[(Handle<Type>, u32)],
) -> String {
    if aligned_structs.is_empty() {
        return wgsl.to_owned();
    }
    let targets: HashMap<&str, u32> = aligned_structs
        .iter()
        .filter_map(|(h, align)| Some((module.types[*h].name.as_deref()?, *align)))
        .collect();
    let mut out = String::with_capacity(wgsl.len() + targets.len() * 12);
    let mut pending_align: Option<u32> = None;
    for line in wgsl.split_inclusive('\n') {
        if let Some(align) = pending_align.take() {
            let trimmed = line.trim_start();
            let indent = &line[..line.len() - trimmed.len()];
            out.push_str(indent);
            out.push_str(&format!("@align({align}) "));
            out.push_str(trimmed);
            continue;
        }
        if let Some(rest) = line.strip_prefix("struct ") {
            if let Some(raw_name) = rest.split_whitespace().next() {
                let name = raw_name.trim_end_matches('_');
                if let Some(&align) = targets.get(raw_name).or_else(|| targets.get(name)) {
                    pending_align = Some(align);
                }
            }
        }
        out.push_str(line);
    }
    out
}

/// Confirm that reparsed WGSL struct spans and member offsets match the
/// canonical `naga_module` layouts computed from `layout.rs` bit-for-bit.
fn verify_wgsl_struct_layouts(
    original: &Module,
    reparsed: &Module,
    aligned_structs: &[(Handle<Type>, u32)],
) -> Result<(), GpuError> {
    for &(handle, _) in aligned_structs {
        let orig_ty = &original.types[handle];
        let Some(name) = orig_ty.name.as_deref() else {
            continue;
        };
        let TypeInner::Struct {
            members: orig_members,
            span: orig_span,
        } = &orig_ty.inner
        else {
            continue;
        };
        let Some((_, re_ty)) = reparsed.types.iter().find(|(_, t)| {
            t.name
                .as_deref()
                .is_some_and(|n| n == name || n.trim_end_matches('_') == name)
        }) else {
            continue;
        };
        let TypeInner::Struct {
            members: re_members,
            span: re_span,
        } = &re_ty.inner
        else {
            continue;
        };
        if re_span != orig_span || re_members.len() != orig_members.len() {
            return Err(GpuError::with_context(
                GpuErrorKind::WgslRoundTrip,
                name,
                format!(
                    "WGSL struct span mismatch: expected {orig_span} bytes ({} fields), got {re_span} bytes ({} fields)",
                    orig_members.len(),
                    re_members.len()
                ),
            ));
        }
        for (i, (orig_m, re_m)) in orig_members.iter().zip(re_members).enumerate() {
            if orig_m.offset != re_m.offset {
                return Err(GpuError::with_context(
                    GpuErrorKind::WgslRoundTrip,
                    format!("{name}.{}", orig_m.name.as_deref().unwrap_or(&i.to_string())),
                    format!(
                        "WGSL member offset mismatch: expected {}, got {}",
                        orig_m.offset, re_m.offset
                    ),
                ));
            }
            if let (
                TypeInner::Array {
                    stride: orig_stride,
                    ..
                },
                TypeInner::Array {
                    stride: re_stride, ..
                },
            ) = (&original.types[orig_m.ty].inner, &reparsed.types[re_m.ty].inner)
            {
                if orig_stride != re_stride {
                    return Err(GpuError::with_context(
                        GpuErrorKind::WgslRoundTrip,
                        format!("{name}.{}", orig_m.name.as_deref().unwrap_or(&i.to_string())),
                        format!(
                            "WGSL array stride mismatch: expected {orig_stride}, got {re_stride}"
                        ),
                    ));
                }
            }
        }
    }
    Ok(())
}
