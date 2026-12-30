//! Exact `std140` / `std430` layout calculator and zero-copy SoA binding manifest generator.
//!
//! Layout rules match `docs/spec/01-grammar-and-types.md` and
//! `docs/spec/03-gpu-and-shaders.md` bit-for-bit, including:
//! - `vec3`: 16-byte alignment, 12-byte size
//! - `mat2`: `std430` 8 B/col (size 16); `std140` 16 B/col (size 32, classic GLSL rounding)
//! - `mat3`: 16 B/col (size 48 padded)
//! - `mat4`: 16 B/col (size 64)
//! - `struct`: `std140` align `round_up(max_field_align, 16)`; `std430` align `max_field_align`
//! - `[T; N]`: `std140` stride `round_up(elem_size, max(elem_align, 16))`; `std430` `round_up(elem_size, elem_align)`

use std::collections::{BTreeMap, HashSet};
use std::ops::Range;

use crate::error::{GpuError, GpuErrorKind};
use crate::ir::{
    GpuAddressSpace, GpuExpr, GpuFuncId, GpuGlobalId, GpuModule, GpuPlaceRoot, GpuStmt,
    GpuStage, GpuStructId, GpuTextureKind, GpuType, GpuVecSize,
};

/// Buffer layout rule set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LayoutRule {
    /// GLSL/WebGPU `@uniform` layout (`std140`).
    Std140,
    /// Tight `@storage` buffer layout (`std430`).
    Std430,
}

/// Byte size, alignment, and optional element stride for a GPU type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TypeLayout {
    /// Total byte size (`None` only for unsized `RuntimeArray`).
    pub size: Option<u32>,
    /// Required byte alignment.
    pub align: u32,
    /// Element stride in bytes (populated for `Array`, `RuntimeArray`, and `Matrix`).
    pub stride: Option<u32>,
}

/// Byte layout of a single struct field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldLayout {
    /// Field name.
    pub name: String,
    /// Field offset from start of enclosing struct (bytes).
    pub offset: u32,
    /// Field byte size (`None` only for trailing `RuntimeArray` in `std430`).
    pub size: Option<u32>,
    /// Field byte alignment.
    pub align: u32,
    /// Element stride when field is an array or matrix.
    pub stride: Option<u32>,
}

/// Complete computed byte layout for a [`GpuStructId`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StructLayout {
    /// Struct id in `GpuModule`.
    pub struct_id: GpuStructId,
    /// Struct name.
    pub name: String,
    /// Layout rule applied.
    pub rule: LayoutRule,
    /// Total struct byte size (`None` only when last field is a `RuntimeArray`).
    pub size: Option<u32>,
    /// Required struct byte alignment.
    pub align: u32,
    /// Ordered field offsets and sizes.
    pub fields: Vec<FieldLayout>,
}

/// Round `value` up to the nearest multiple of `align` (power of two).
pub fn align_up(value: u32, align: u32) -> Result<u32, GpuError> {
    if align <= 1 {
        return Ok(value);
    }
    if !align.is_power_of_two() {
        return Err(GpuError::new(
            GpuErrorKind::Layout,
            format!("alignment {align} is not a power of two"),
        ));
    }
    let mask = align - 1;
    value
        .checked_add(mask)
        .map(|v| v & !mask)
        .ok_or_else(|| GpuError::new(GpuErrorKind::Layout, format!("alignment overflow for {value}")))
}

/// Compute `(size, align, stride)` for any GPU type under `Std140` or `Std430`.
pub fn compute_type_layout(
    module: &GpuModule,
    ty: &GpuType,
    rule: LayoutRule,
) -> Result<TypeLayout, GpuError> {
    let mut visiting = HashSet::new();
    compute_type_layout_inner(module, ty, rule, &mut visiting)
}

fn compute_type_layout_inner(
    module: &GpuModule,
    ty: &GpuType,
    rule: LayoutRule,
    visiting: &mut HashSet<GpuStructId>,
) -> Result<TypeLayout, GpuError> {
    match ty {
        GpuType::Unit => Err(GpuError::new(
            GpuErrorKind::Layout,
            "unit type `()` has no GPU buffer layout",
        )),
        GpuType::Texture(_) | GpuType::Sampler { .. } => Err(GpuError::new(
            GpuErrorKind::Layout,
            "textures and samplers have no buffer layout",
        )),
        GpuType::Atomic(s) => Ok(TypeLayout {
            size: Some(s.byte_size()),
            align: s.byte_size().max(4),
            stride: None,
        }),
        GpuType::Scalar(s) => {
            // Naga 24 lowers `f16` to 4-byte `f32` (+ `QuantizeToF16`) across `std140`/`std430`
            // buffers; `GpuScalar::F16.byte_size()` remains `2` for native `.f16` PTX.
            let abi_bytes = s.byte_size().max(4);
            Ok(TypeLayout {
                size: Some(abi_bytes),
                align: abi_bytes,
                stride: None,
            })
        }
        GpuType::Vector { size, .. } => {
            let (s, a) = match size {
                GpuVecSize::Bi => (8, 8),
                GpuVecSize::Tri => (12, 16),
                GpuVecSize::Quad => (16, 16),
            };
            Ok(TypeLayout {
                size: Some(s),
                align: a,
                stride: None,
            })
        }
        GpuType::Matrix { cols, rows } => {
            let col_elem_size = rows.count() * 4;
            let base_col_align = match rows {
                GpuVecSize::Bi => 8,
                GpuVecSize::Tri | GpuVecSize::Quad => 16,
            };
            let col_align = match rule {
                LayoutRule::Std140 => base_col_align.max(16),
                LayoutRule::Std430 => base_col_align,
            };
            let col_stride = align_up(col_elem_size, col_align)?;
            let total = col_stride
                .checked_mul(cols.count())
                .ok_or_else(|| GpuError::new(GpuErrorKind::Layout, "matrix byte size overflow"))?;
            Ok(TypeLayout {
                size: Some(total),
                align: col_align,
                stride: Some(col_stride),
            })
        }
        GpuType::Array { elem, len } => {
            if *len == 0 {
                return Err(GpuError::new(
                    GpuErrorKind::Layout,
                    "fixed array length must be >= 1",
                ));
            }
            let elem_layout = compute_type_layout_inner(module, elem, rule, visiting)?;
            let elem_size = elem_layout.size.ok_or_else(|| {
                GpuError::new(
                    GpuErrorKind::Layout,
                    "fixed array cannot contain unsized RuntimeArray",
                )
            })?;
            let align = match rule {
                LayoutRule::Std140 => elem_layout.align.max(16),
                LayoutRule::Std430 => elem_layout.align,
            };
            let stride = align_up(elem_size, align)?;
            let total = stride
                .checked_mul(*len)
                .ok_or_else(|| GpuError::new(GpuErrorKind::Layout, "array byte size overflow"))?;
            Ok(TypeLayout {
                size: Some(total),
                align,
                stride: Some(stride),
            })
        }
        GpuType::RuntimeArray { elem } => {
            if rule == LayoutRule::Std140 {
                return Err(GpuError::new(
                    GpuErrorKind::Layout,
                    "runtime-sized array `[T]` is illegal in std140 (@uniform) buffers",
                ));
            }
            let elem_layout = compute_type_layout_inner(module, elem, rule, visiting)?;
            let elem_size = elem_layout.size.ok_or_else(|| {
                GpuError::new(
                    GpuErrorKind::Layout,
                    "nested RuntimeArray is illegal in GPU buffers",
                )
            })?;
            let stride = align_up(elem_size, elem_layout.align)?;
            Ok(TypeLayout {
                size: None,
                align: elem_layout.align,
                stride: Some(stride),
            })
        }
        GpuType::Struct(sid) => {
            let sl = compute_struct_layout_inner(module, *sid, rule, visiting)?;
            Ok(TypeLayout {
                size: sl.size,
                align: sl.align,
                stride: None,
            })
        }
    }
}

/// Compute exact field offsets, total size, and alignment for a struct.
pub fn compute_struct_layout(
    module: &GpuModule,
    struct_id: GpuStructId,
    rule: LayoutRule,
) -> Result<StructLayout, GpuError> {
    let mut visiting = HashSet::new();
    compute_struct_layout_inner(module, struct_id, rule, &mut visiting)
}

fn compute_struct_layout_inner(
    module: &GpuModule,
    struct_id: GpuStructId,
    rule: LayoutRule,
    visiting: &mut HashSet<GpuStructId>,
) -> Result<StructLayout, GpuError> {
    let def = module.structs.get(struct_id.0 as usize).ok_or_else(|| {
        GpuError::new(
            GpuErrorKind::Layout,
            format!("unknown struct id {}", struct_id.0),
        )
    })?;
    if !visiting.insert(struct_id) {
        return Err(GpuError::with_context(
            GpuErrorKind::Layout,
            &def.name,
            "recursive struct layout is illegal in GPU code",
        ));
    }

    let mut offset = 0u32;
    let mut max_align = 1u32;
    let mut fields = Vec::with_capacity(def.fields.len());
    let mut has_runtime_tail = false;

    for (idx, field) in def.fields.iter().enumerate() {
        let fl = match compute_type_layout_inner(module, &field.ty, rule, visiting) {
            Ok(l) => l,
            Err(e) => {
                visiting.remove(&struct_id);
                return Err(GpuError::with_context(
                    e.kind,
                    format!("{}.{}", def.name, field.name),
                    e.message,
                ));
            }
        };
        if fl.size.is_none() {
            if idx + 1 != def.fields.len() {
                visiting.remove(&struct_id);
                return Err(GpuError::with_context(
                    GpuErrorKind::Layout,
                    format!("{}.{}", def.name, field.name),
                    "unsized RuntimeArray field must be the last field of a struct",
                ));
            }
            has_runtime_tail = true;
        }
        offset = align_up(offset, fl.align)?;
        fields.push(FieldLayout {
            name: field.name.clone(),
            offset,
            size: fl.size,
            align: fl.align,
            stride: fl.stride,
        });
        if let Some(s) = fl.size {
            offset = offset.checked_add(s).ok_or_else(|| {
                GpuError::with_context(GpuErrorKind::Layout, &def.name, "struct byte size overflow")
            })?;
        }
        max_align = max_align.max(fl.align);
    }

    visiting.remove(&struct_id);

    if rule == LayoutRule::Std140 {
        max_align = align_up(max_align, 16)?;
    }
    let size = if has_runtime_tail {
        None
    } else {
        Some(align_up(offset, max_align)?)
    };

    Ok(StructLayout {
        struct_id,
        name: def.name.clone(),
        rule,
        size,
        align: max_align,
        fields,
    })
}

/// Uniform binding entry recorded in [`BindingManifest`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UniformBindingEntry {
    /// Emitted WGSL entry points that use this buffer, including through helpers.
    pub entries: Vec<String>,
    /// Resource name.
    pub name: String,
    /// Bind group index.
    pub group: u32,
    /// Binding slot index.
    pub binding: u32,
    /// Total `std140` byte size.
    pub byte_size: u32,
    /// `std140` alignment.
    pub align: u32,
    /// Full struct layout when binding is a struct.
    pub struct_layout: Option<StructLayout>,
}

/// Storage buffer / SoA column entry recorded in [`BindingManifest`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StorageColumnEntry {
    /// Emitted WGSL entry points that use this buffer, including through helpers.
    pub entries: Vec<String>,
    /// Resource name.
    pub name: String,
    /// Originating Slime table name (if any).
    pub table_name: Option<String>,
    /// Originating SoA column name (if any).
    pub column_name: Option<String>,
    /// Bind group index.
    pub group: u32,
    /// Binding slot index.
    pub binding: u32,
    /// Whether shader writes to this buffer.
    pub read_write: bool,
    /// Canonical element type signature (e.g. `"u32"`, `"f32"`, `"vec4<f32>"`).
    pub elem_type: String,
    /// Element byte size under `std430`.
    pub elem_size: u32,
    /// Element alignment under `std430`.
    pub elem_align: u32,
    /// Element array stride under `std430`.
    pub elem_stride: u32,
    /// Whether at least one entry point reads or writes this binding (false => prunable).
    pub referenced: bool,
}

/// Texture or sampler binding required by a shader entry point.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceBindingEntry {
    /// Source-level binding name.
    pub name: String,
    /// WebGPU bind group.
    pub group: u32,
    /// Slot within the bind group.
    pub binding: u32,
    /// Canonical resource type spelling.
    pub kind: &'static str,
    /// Entry stages that use this resource, including calls through helpers.
    pub stages: Vec<&'static str>,
    /// Entry point names that require this binding.
    pub entries: Vec<String>,
}

/// Source declaration and emitted shader symbol for an entry point.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShaderEntryName {
    /// Source or package-linker name used by compiler diagnostics.
    pub source_name: String,
    /// Exact entry point symbol used by generated WGSL.
    pub shader_name: String,
    /// Exact entry point symbol used by generated Metal source.
    pub msl_name: String,
    /// Exact entry point symbol used by generated HLSL.
    pub hlsl_name: String,
    /// Input order and output/count bindings of an automatically generated map.
    pub pointwise: Option<crate::ir::PointwiseDispatch>,
    /// Shader stage.
    pub stage: &'static str,
}

/// Metal's packed index for one resource in one entry point.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MetalBindingEntry {
    /// Exact Metal entry point symbol.
    pub entry: String,
    /// Original WebGPU bind group.
    pub group: u32,
    /// Original WebGPU binding slot.
    pub binding: u32,
    /// Metal resource namespace: `buffer`, `texture`, or `sampler`.
    pub namespace: &'static str,
    /// Index within that Metal namespace.
    pub slot: u8,
}

/// Zero-copy vertex-buffer SoA column descriptor for `slime inspect draw`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VertexColumnEntry {
    /// Originating Slime table name.
    pub table_name: String,
    /// Column field name.
    pub column_name: String,
    /// `@location(n)` attribute slot if active.
    pub location: Option<u32>,
    /// WebGPU vertex format name (e.g. `"float32x2"`, `"float32x4"`).
    pub format: Option<&'static str>,
    /// Packed CPU/GPU column byte stride per element (zero inter-field padding).
    pub stride_bytes: u32,
    /// Whether the vertex shader reads this column (false => pruned, never uploaded).
    pub active: bool,
}

/// Canonical buffer layout description shared by CPU packing and shader emission.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UniformLayout {
    /// Layout rule applied (`Std140` for `@uniform`, `Std430` for `@storage`).
    pub rule: LayoutRule,
    /// Total byte size in GPU buffer memory.
    pub byte_size: u32,
    /// Required byte alignment in GPU buffer memory.
    pub align: u32,
    /// Packed CPU scalar/element byte size (sum of all `live_ranges`).
    pub packed_size: u32,
    /// Full struct layout when the binding or element type is a struct.
    pub struct_layout: Option<StructLayout>,
    /// Merged live byte ranges in source field order within one `byte_size` record.
    pub live_ranges: Vec<Range<u32>>,
}

impl UniformLayout {
    /// Build the canonical layout for a GPU type under `rule`.
    pub fn from_type(
        module: &GpuModule,
        ty: &GpuType,
        rule: LayoutRule,
    ) -> Result<Self, GpuError> {
        let tl = compute_type_layout(module, ty, rule)?;
        let byte_size = tl.size.ok_or_else(|| {
            GpuError::new(
                GpuErrorKind::Layout,
                "cannot build buffer layout for unsized type",
            )
        })?;
        let struct_layout = match ty {
            GpuType::Struct(sid) => Some(compute_struct_layout(module, *sid, rule)?),
            _ => None,
        };
        let mut live_ranges = Vec::new();
        let mut visiting = HashSet::new();
        collect_live_ranges(module, ty, rule, 0, &mut live_ranges, &mut visiting)?;
        let packed_size = live_ranges
            .iter()
            .try_fold(0u32, |acc, r| acc.checked_add(r.end - r.start))
            .ok_or_else(|| GpuError::new(GpuErrorKind::Layout, "packed byte size overflow"))?;
        Ok(Self {
            rule,
            byte_size,
            align: tl.align,
            packed_size,
            struct_layout,
            live_ranges,
        })
    }

    /// True when buffer bytes contain padding or stride gaps absent from packed CPU bytes.
    pub fn needs_repack(&self) -> bool {
        self.live_ranges.len() != 1
            || self.live_ranges[0].start != 0
            || self.live_ranges[0].end != self.byte_size
    }

    /// Pack tightly contiguous CPU bytes into a zero-padded buffer record of `byte_size`.
    pub fn pack(&self, packed: &[u8]) -> Result<Vec<u8>, GpuError> {
        if packed.len() != self.packed_size as usize {
            return Err(GpuError::new(
                GpuErrorKind::Layout,
                format!(
                    "expected {} packed input bytes, got {}",
                    self.packed_size,
                    packed.len()
                ),
            ));
        }
        let mut out = vec![0u8; self.byte_size as usize];
        let mut src = 0usize;
        for range in &self.live_ranges {
            let len = (range.end - range.start) as usize;
            out[range.start as usize..range.end as usize].copy_from_slice(&packed[src..src + len]);
            src += len;
        }
        Ok(out)
    }

    /// Unpack a GPU buffer record of `byte_size` back into tightly contiguous CPU bytes.
    pub fn unpack(&self, gpu_bytes: &[u8]) -> Result<Vec<u8>, GpuError> {
        if gpu_bytes.len() != self.byte_size as usize {
            return Err(GpuError::new(
                GpuErrorKind::Layout,
                format!(
                    "expected {} GPU buffer bytes, got {}",
                    self.byte_size,
                    gpu_bytes.len()
                ),
            ));
        }
        let mut out = Vec::with_capacity(self.packed_size as usize);
        for range in &self.live_ranges {
            out.extend_from_slice(&gpu_bytes[range.start as usize..range.end as usize]);
        }
        Ok(out)
    }
}

fn push_live_range(ranges: &mut Vec<Range<u32>>, range: Range<u32>) {
    if let Some(last) = ranges.last_mut() {
        if last.end == range.start {
            last.end = range.end;
            return;
        }
    }
    ranges.push(range);
}

fn collect_live_ranges(
    module: &GpuModule,
    ty: &GpuType,
    rule: LayoutRule,
    start: u32,
    ranges: &mut Vec<Range<u32>>,
    visiting: &mut HashSet<GpuStructId>,
) -> Result<(), GpuError> {
    match ty {
        GpuType::Scalar(_) => push_live_range(ranges, start..start + 4),
        GpuType::Vector { size, .. } => {
            push_live_range(ranges, start..start + size.count() * 4);
        }
        GpuType::Matrix { cols, rows } => {
            let tl = compute_type_layout_inner(module, ty, rule, visiting)?;
            let col_stride = tl.stride.ok_or_else(|| {
                GpuError::new(GpuErrorKind::Layout, "missing matrix column stride")
            })?;
            let col_size = rows.count() * 4;
            for c in 0..cols.count() {
                let offset = start + c * col_stride;
                push_live_range(ranges, offset..offset + col_size);
            }
        }
        GpuType::Array { elem, len } => {
            let tl = compute_type_layout_inner(module, ty, rule, visiting)?;
            let stride = tl.stride.ok_or_else(|| {
                GpuError::new(GpuErrorKind::Layout, "missing array element stride")
            })?;
            let mut elem_ranges = Vec::new();
            collect_live_ranges(module, elem, rule, 0, &mut elem_ranges, visiting)?;
            if elem_ranges.len() == 1 && elem_ranges[0] == (0..stride) {
                push_live_range(ranges, start..start + len * stride);
            } else {
                if elem_ranges.len().saturating_mul(*len as usize) > 4096 {
                    return Err(GpuError::new(
                        GpuErrorKind::Layout,
                        "too many discontinuities in padded compute array",
                    ));
                }
                for i in 0..*len {
                    let offset = start + i * stride;
                    for field in &elem_ranges {
                        push_live_range(ranges, offset + field.start..offset + field.end);
                    }
                }
            }
        }
        GpuType::Struct(sid) => {
            let sl = compute_struct_layout_inner(module, *sid, rule, visiting)?;
            let def = &module.structs[sid.0 as usize];
            if !visiting.insert(*sid) {
                return Err(GpuError::with_context(
                    GpuErrorKind::Layout,
                    &def.name,
                    "recursive struct layout is illegal in GPU code",
                ));
            }
            for (field, fl) in def.fields.iter().zip(&sl.fields) {
                collect_live_ranges(module, &field.ty, rule, start + fl.offset, ranges, visiting)?;
            }
            visiting.remove(sid);
        }
        GpuType::Atomic(s) => {
            let sz = s.byte_size();
            ranges.push(start..start + sz);
        }
        GpuType::RuntimeArray { .. }
        | GpuType::Unit
        | GpuType::Texture(_)
        | GpuType::Sampler { .. } => {
            return Err(GpuError::new(
                GpuErrorKind::Layout,
                format!("unsupported element layout for {ty:?}"),
            ));
        }
    }
    Ok(())
}

/// Complete zero-copy binding and SoA column manifest emitted for a [`GpuModule`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BindingManifest {
    /// Logical shader module name.
    pub module_name: String,
    /// `@uniform` bindings (`std140`).
    pub uniforms: Vec<UniformBindingEntry>,
    /// `@storage` bindings (`std430`), including SoA compute columns.
    pub storage_columns: Vec<StorageColumnEntry>,
    /// Opaque texture and sampler handles.
    pub resources: Vec<ResourceBindingEntry>,
    /// Stable mapping from source names to emitted shader entry points.
    pub entry_points: Vec<ShaderEntryName>,
    /// Per-entry Metal binding map used by native hosts.
    pub metal_bindings: Vec<MetalBindingEntry>,
    /// WebGL2 draw entries and their reflected slots, when requested.
    pub glsl_es: Vec<crate::GlslEsEntry>,
    /// Physical Vulkan descriptor overrides for logical texture/sampler pairs.
    pub spirv_combined_samplers: Vec<crate::SpirvCombinedSampler>,
    /// Vertex-stage SoA table columns (pruned + active).
    pub vertex_columns: Vec<VertexColumnEntry>,
    /// Total `std430` bytes declared in `@workgroup_var` shared memory.
    pub workgroup_storage_bytes: u32,
    /// Canonical element layouts for unambiguous buffer slots.
    pub buffer_layouts: BTreeMap<(u32, u32), UniformLayout>,
    /// Reused slots require a source entry name to identify their packing layout.
    pub aliased_buffer_layouts: BTreeMap<(u32, u32), BTreeMap<String, UniformLayout>>,
}

impl BindingManifest {
    /// Sum of logical bytes per instance/element for all **active** vertex SoA columns.
    pub fn active_vertex_row_bytes(&self) -> u32 {
        self.vertex_columns
            .iter()
            .filter(|c| c.active)
            .map(|c| c.stride_bytes)
            .sum()
    }

    /// Logical upload byte count for `instance_count` rows across active vertex SoA columns.
    pub fn logical_vertex_upload_bytes(&self, instance_count: u64) -> u64 {
        u64::from(self.active_vertex_row_bytes()).saturating_mul(instance_count)
    }

    /// Dirty-column upload byte count when only `dirty_columns` changed since last frame.
    pub fn dirty_vertex_upload_bytes(&self, instance_count: u64, dirty_columns: &[&str]) -> u64 {
        let dirty_row_bytes: u64 = self
            .vertex_columns
            .iter()
            .filter(|c| c.active && dirty_columns.contains(&c.column_name.as_str()))
            .map(|c| u64::from(c.stride_bytes))
            .sum();
        dirty_row_bytes.saturating_mul(instance_count)
    }

    /// Logical upload bytes for all active storage SoA columns of length `elem_count`.
    pub fn logical_storage_upload_bytes(&self, elem_count: u64) -> u64 {
        let row_bytes: u64 = self
            .storage_columns
            .iter()
            .filter(|c| c.referenced)
            .map(|c| u64::from(c.elem_stride))
            .sum();
        row_bytes.saturating_mul(elem_count)
    }

    /// Serialize this manifest to RFC 8259 JSON for `runtime/slime-rt-web/slime_app.mjs`
    /// and `slime inspect draw`.
    pub fn to_json(&self) -> String {
        use std::fmt::Write;
        let mut out = String::with_capacity(512);
        let _ = write!(out, "{{\"module_name\":");
        push_json_str(&mut out, &self.module_name);

        let _ = write!(out, ",\"uniforms\":[");
        for (i, u) in self.uniforms.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let _ = write!(out, "{{\"name\":");
            push_json_str(&mut out, &u.name);
            push_entries(&mut out, &u.entries);
            let _ = write!(
                out,
                ",\"group\":{},\"binding\":{},\"byte_size\":{},\"align\":{},\"struct_layout\":",
                u.group, u.binding, u.byte_size, u.align
            );
            match &u.struct_layout {
                None => out.push_str("null"),
                Some(sl) => {
                    let rule_str = match sl.rule {
                        LayoutRule::Std140 => "std140",
                        LayoutRule::Std430 => "std430",
                    };
                    let _ = write!(out, "{{\"name\":");
                    push_json_str(&mut out, &sl.name);
                    let _ = write!(out, ",\"rule\":\"{rule_str}\",\"size\":");
                    push_opt_u32(&mut out, sl.size);
                    let _ = write!(out, ",\"align\":{},\"fields\":[", sl.align);
                    for (fi, f) in sl.fields.iter().enumerate() {
                        if fi > 0 {
                            out.push(',');
                        }
                        let _ = write!(out, "{{\"name\":");
                        push_json_str(&mut out, &f.name);
                        let _ = write!(out, ",\"offset\":{},\"size\":", f.offset);
                        push_opt_u32(&mut out, f.size);
                        let _ = write!(out, ",\"align\":{},\"stride\":", f.align);
                        push_opt_u32(&mut out, f.stride);
                        out.push('}');
                    }
                    out.push_str("]}");
                }
            }
            out.push('}');
        }
        out.push(']');

        let _ = write!(out, ",\"storage_columns\":[");
        for (i, s) in self.storage_columns.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let _ = write!(out, "{{\"name\":");
            push_json_str(&mut out, &s.name);
            push_entries(&mut out, &s.entries);
            let _ = write!(out, ",\"table_name\":");
            push_opt_str(&mut out, s.table_name.as_deref());
            let _ = write!(out, ",\"column_name\":");
            push_opt_str(&mut out, s.column_name.as_deref());
            let _ = write!(
                out,
                ",\"group\":{},\"binding\":{},\"read_write\":{},\"elem_type\":",
                s.group, s.binding, s.read_write
            );
            push_json_str(&mut out, &s.elem_type);
            let _ = write!(
                out,
                ",\"elem_size\":{},\"elem_align\":{},\"elem_stride\":{},\"referenced\":{}}}",
                s.elem_size, s.elem_align, s.elem_stride, s.referenced
            );
        }
        out.push(']');

        let _ = write!(out, ",\"resources\":[");
        for (i, r) in self.resources.iter().enumerate() {
            if i > 0 { out.push(','); }
            out.push_str("{\"name\":");
            push_json_str(&mut out, &r.name);
            let _ = write!(out, ",\"group\":{},\"binding\":{},\"kind\":", r.group, r.binding);
            push_json_str(&mut out, r.kind);
            out.push_str(",\"stages\":[");
            for (j, stage) in r.stages.iter().enumerate() {
                if j > 0 { out.push(','); }
                push_json_str(&mut out, stage);
            }
            out.push(']');
            push_entries(&mut out, &r.entries);
            out.push('}');
        }
        out.push(']');

        let _ = write!(out, ",\"entry_points\":[");
        for (i, entry) in self.entry_points.iter().enumerate() {
            if i > 0 { out.push(','); }
            out.push_str("{\"source_name\":");
            push_json_str(&mut out, &entry.source_name);
            out.push_str(",\"shader_name\":");
            push_json_str(&mut out, &entry.shader_name);
            out.push_str(",\"msl_name\":");
            push_json_str(&mut out, &entry.msl_name);
            out.push_str(",\"hlsl_name\":");
            push_json_str(&mut out, &entry.hlsl_name);
            out.push_str(",\"stage\":");
            push_json_str(&mut out, entry.stage);
            if let Some(map) = &entry.pointwise {
                let _ = write!(out, ",\"pointwise\":{{\"width\":{},\"inputs\":[", map.width);
                for (i, name) in map.inputs.iter().enumerate() {
                    if i > 0 { out.push(','); }
                    push_json_str(&mut out, name);
                }
                out.push_str("],\"output\":");
                push_json_str(&mut out, &map.output);
                out.push_str(",\"count\":");
                push_json_str(&mut out, &map.count);
                out.push('}');
            }
            out.push('}');
        }
        out.push(']');

        if !self.glsl_es.is_empty() {
            crate::glsl_es::write_manifest(&mut out, &self.glsl_es);
        }
        if !self.spirv_combined_samplers.is_empty() {
            out.push_str(",\"spirv_combined_samplers\":[");
            for (i, pair) in self.spirv_combined_samplers.iter().enumerate() {
                if i > 0 { out.push(','); }
                let _ = write!(out, "{{\"group\":{},\"binding\":{},\"sampler_group\":{},\"sampler_binding\":{}",
                    pair.group, pair.binding, pair.sampler_group, pair.sampler_binding);
                if !pair.entries.is_empty() {
                    push_entries(&mut out, &pair.entries);
                }
                out.push('}');
            }
            out.push(']');
        }

        let _ = write!(out, ",\"metal_bindings\":[");
        for (i, binding) in self.metal_bindings.iter().enumerate() {
            if i > 0 { out.push(','); }
            out.push_str("{\"entry\":");
            push_json_str(&mut out, &binding.entry);
            let _ = write!(out, ",\"group\":{},\"binding\":{},\"namespace\":",
                binding.group, binding.binding);
            push_json_str(&mut out, binding.namespace);
            let _ = write!(out, ",\"slot\":{}}}", binding.slot);
        }
        out.push(']');

        let _ = write!(out, ",\"vertex_columns\":[");
        for (i, v) in self.vertex_columns.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let _ = write!(out, "{{\"table_name\":");
            push_json_str(&mut out, &v.table_name);
            let _ = write!(out, ",\"column_name\":");
            push_json_str(&mut out, &v.column_name);
            let _ = write!(out, ",\"location\":");
            push_opt_u32(&mut out, v.location);
            let _ = write!(out, ",\"format\":");
            push_opt_str(&mut out, v.format);
            let _ = write!(
                out,
                ",\"stride_bytes\":{},\"active\":{}}}",
                v.stride_bytes, v.active
            );
        }
        out.push(']');

        let _ = write!(
            out,
            ",\"active_vertex_row_bytes\":{},\"workgroup_storage_bytes\":{}}}",
            self.active_vertex_row_bytes(),
            self.workgroup_storage_bytes
        );
        out
    }
}

fn push_opt_u32(out: &mut String, val: Option<u32>) {
    use std::fmt::Write;
    match val {
        Some(v) => {
            let _ = write!(out, "{v}");
        }
        None => out.push_str("null"),
    }
}

fn push_entries(out: &mut String, entries: &[String]) {
    out.push_str(",\"entries\":[");
    for (i, name) in entries.iter().enumerate() {
        if i > 0 { out.push(','); }
        push_json_str(out, name);
    }
    out.push(']');
}

fn push_opt_str(out: &mut String, val: Option<&str>) {
    match val {
        Some(s) => push_json_str(out, s),
        None => out.push_str("null"),
    }
}

pub(crate) fn push_json_str(out: &mut String, s: &str) {
    use std::fmt::Write;
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn collect_globals_expr(expr: &GpuExpr, out: &mut HashSet<GpuGlobalId>) {
    match expr {
        GpuExpr::Global(id) => {
            out.insert(*id);
        }
        GpuExpr::VectorCompose { args, .. }
        | GpuExpr::ArrayCompose { args, .. }
        | GpuExpr::StructCompose { args, .. }
        | GpuExpr::Math { args, .. }
        | GpuExpr::Call { args, .. } => {
            for a in args {
                collect_globals_expr(a, out);
            }
        }
        GpuExpr::Sample { texture, sampler, args, .. } => {
            collect_globals_expr(texture, out);
            collect_globals_expr(sampler, out);
            for a in args { collect_globals_expr(a, out); }
        }
        GpuExpr::Load { texture, coord, level } => {
            collect_globals_expr(texture, out);
            collect_globals_expr(coord, out);
            collect_globals_expr(level, out);
        }
        GpuExpr::IfElse { cond, then_body, then_value, else_body, else_value, .. } => {
            collect_globals_expr(cond, out);
            collect_globals_stmts(then_body, out);
            collect_globals_expr(then_value, out);
            collect_globals_stmts(else_body, out);
            collect_globals_expr(else_value, out);
        }
        GpuExpr::MatrixCompose { columns, .. } => {
            for c in columns {
                collect_globals_expr(c, out);
            }
        }
        GpuExpr::Field { base, .. }
        | GpuExpr::Swizzle { base, .. }
        | GpuExpr::Unary { expr: base, .. }
        | GpuExpr::Located { expr: base, .. }
        | GpuExpr::Cast { expr: base, .. }
        | GpuExpr::Bitcast { expr: base, .. } => collect_globals_expr(base, out),
        GpuExpr::Index { base, index } => {
            collect_globals_expr(base, out);
            collect_globals_expr(index, out);
        }
        GpuExpr::Binary { lhs, rhs, .. } => {
            collect_globals_expr(lhs, out);
            collect_globals_expr(rhs, out);
        }
        GpuExpr::Select {
            cond,
            then_val,
            else_val,
        } => {
            collect_globals_expr(cond, out);
            collect_globals_expr(then_val, out);
            collect_globals_expr(else_val, out);
        }
        GpuExpr::Literal(_)
        | GpuExpr::Param(_)
        | GpuExpr::Local(_)
        | GpuExpr::Const(_)
        | GpuExpr::Barrier(_) => {}
    }
}

fn collect_globals_stmts(stmts: &[GpuStmt], out: &mut HashSet<GpuGlobalId>) {
    for stmt in stmts {
        match stmt {
            GpuStmt::Let { init, .. } => collect_globals_expr(init, out),
            GpuStmt::Assign { target, value } => {
                if let GpuPlaceRoot::Global(gid) = target.root {
                    out.insert(gid);
                }
                for proj in &target.projections {
                    if let crate::ir::GpuPlaceProj::Index(idx) = proj {
                        collect_globals_expr(idx, out);
                    }
                }
                collect_globals_expr(value, out);
            }
            GpuStmt::If {
                cond,
                then_body,
                else_body,
            } => {
                collect_globals_expr(cond, out);
                collect_globals_stmts(then_body, out);
                collect_globals_stmts(else_body, out);
            }
            GpuStmt::Loop { body, continuing } => {
                collect_globals_stmts(body, out);
                collect_globals_stmts(continuing, out);
            }
            GpuStmt::For {
                init,
                cond,
                step,
                body,
            } => {
                if let Some(i) = init {
                    collect_globals_stmts(std::slice::from_ref(i.as_ref()), out);
                }
                collect_globals_expr(cond, out);
                if let Some(s) = step {
                    collect_globals_stmts(std::slice::from_ref(s.as_ref()), out);
                }
                collect_globals_stmts(body, out);
            }
            GpuStmt::Return(Some(expr)) | GpuStmt::Expr(expr) => collect_globals_expr(expr, out),
            GpuStmt::Atomic { target, value, compare, .. } => {
                if let GpuPlaceRoot::Global(gid) = target.root {
                    out.insert(gid);
                }
                for p in &target.projections {
                    if let crate::ir::GpuPlaceProj::Index(idx) = p {
                        collect_globals_expr(idx, out);
                    }
                }
                collect_globals_expr(value, out);
                if let Some(c) = compare {
                    collect_globals_expr(c, out);
                }
            }
            GpuStmt::TextureStore { texture, coord, value } => {
                collect_globals_expr(texture, out);
                collect_globals_expr(coord, out);
                collect_globals_expr(value, out);
            }
            GpuStmt::SubgroupBallot { predicate, .. } => {
                if let Some(p) = predicate {
                    collect_globals_expr(p, out);
                }
            }
            GpuStmt::SubgroupCollective { value, .. } => collect_globals_expr(value, out),
            GpuStmt::SubgroupShuffle { value, lane_or_mask, .. } => {
                collect_globals_expr(value, out);
                if let Some(l) = lane_or_mask {
                    collect_globals_expr(l, out);
                }
            }
            GpuStmt::MatrixUnitMulAdd { dst, a, b, c, .. } => {
                for place in [dst, a, b, c] {
                    if let GpuPlaceRoot::Global(gid) = place.root {
                        out.insert(gid);
                    }
                    for p in &place.projections {
                        if let crate::ir::GpuPlaceProj::Index(idx) = p {
                            collect_globals_expr(idx, out);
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
            collect_callees_stmts(then_body, out);
            collect_callees_expr(then_value, out);
            collect_callees_stmts(else_body, out);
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

fn collect_callees_stmts(stmts: &[GpuStmt], out: &mut Vec<GpuFuncId>) {
    for stmt in stmts {
        match stmt {
            GpuStmt::Let { init, .. } => collect_callees_expr(init, out),
            GpuStmt::Assign { target, value } => {
                for proj in &target.projections {
                    if let crate::ir::GpuPlaceProj::Index(idx) = proj {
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
                collect_callees_stmts(then_body, out);
                collect_callees_stmts(else_body, out);
            }
            GpuStmt::Loop { body, continuing } => {
                collect_callees_stmts(body, out);
                collect_callees_stmts(continuing, out);
            }
            GpuStmt::For {
                init,
                cond,
                step,
                body,
            } => {
                if let Some(i) = init {
                    collect_callees_stmts(std::slice::from_ref(i.as_ref()), out);
                }
                collect_callees_expr(cond, out);
                if let Some(s) = step {
                    collect_callees_stmts(std::slice::from_ref(s.as_ref()), out);
                }
                collect_callees_stmts(body, out);
            }
            GpuStmt::Return(Some(expr)) | GpuStmt::Expr(expr) => collect_callees_expr(expr, out),
            GpuStmt::Atomic { target, value, compare, .. } => {
                for p in &target.projections {
                    if let crate::ir::GpuPlaceProj::Index(idx) = p {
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
                        if let crate::ir::GpuPlaceProj::Index(idx) = p {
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

/// Find all globals transitively referenced by any `@gpu` entry point in `module`.
pub(crate) fn referenced_globals(module: &GpuModule) -> HashSet<GpuGlobalId> {
    referenced_globals_for_stage(module, None)
}

pub(crate) fn referenced_globals_for_stage(module: &GpuModule, stage: Option<GpuStage>) -> HashSet<GpuGlobalId> {
    let stack: Vec<GpuFuncId> = module
        .functions
        .iter()
        .enumerate()
        .filter(|(_, f)| f.stage.is_some() && (stage.is_none() || f.stage == stage))
        .map(|(i, _)| GpuFuncId(i as u32))
        .collect();
    referenced_globals_from(module, stack)
}

pub(crate) fn referenced_globals_from(module: &GpuModule, mut stack: Vec<GpuFuncId>) -> HashSet<GpuGlobalId> {
    let mut visited_fns = HashSet::new();
    let mut globals = HashSet::new();
    let mut callees = Vec::new();

    while let Some(fid) = stack.pop() {
        if !visited_fns.insert(fid) {
            continue;
        }
        if let Some(func) = module.functions.get(fid.0 as usize) {
            collect_globals_stmts(&func.body, &mut globals);
            callees.clear();
            collect_callees_stmts(&func.body, &mut callees);
            for callee in &callees {
                stack.push(*callee);
            }
        }
    }
    globals
}

/// Build the complete `std140`/`std430` and zero-copy SoA column binding manifest for `module`.
pub fn build_binding_manifest(module: &GpuModule) -> Result<BindingManifest, GpuError> {
    let used_globals = referenced_globals(module);
    let stage_globals = [GpuStage::Vertex, GpuStage::Fragment, GpuStage::Compute]
        .map(|stage| referenced_globals_for_stage(module, Some(stage)));
    let entry_globals: Vec<_> = module.functions.iter().enumerate()
        .filter(|(_, f)| f.stage.is_some())
        .map(|(index, f)| (unmangle_entry_name(&f.name), referenced_globals_from(module, vec![GpuFuncId(index as u32)])))
        .collect();
    let mut uniforms = Vec::new();
    let mut storage_columns = Vec::new();
    let mut resources = Vec::new();
    let mut buffer_layouts = BTreeMap::new();
    let mut aliased_buffer_layouts = BTreeMap::new();
    let mut seen = HashSet::new();
    for g in &module.globals {
        let slot = (g.group, g.binding);
        if g.space != GpuAddressSpace::WorkGroup && !seen.insert(slot) {
            aliased_buffer_layouts.insert(slot, BTreeMap::new());
        }
    }
    let mut workgroup_storage_bytes = 0u32;

    for (idx, g) in module.globals.iter().enumerate() {
        let gid = GpuGlobalId(idx as u32);
        let entries = || entry_globals.iter()
            .filter_map(|(name, used)| used.contains(&gid).then_some(name.clone()))
            .collect::<Vec<_>>();
        let mut record_layout = |layout: &UniformLayout, entries: &[String]| {
            let slot = (g.group, g.binding);
            if let Some(by_entry) = aliased_buffer_layouts.get_mut(&slot) {
                for name in entries {
                    by_entry.insert(name.clone(), layout.clone());
                }
            } else {
                buffer_layouts.insert(slot, layout.clone());
            }
        };
        match g.space {
            GpuAddressSpace::Uniform => {
                let layout = UniformLayout::from_type(module, &g.ty, LayoutRule::Std140)
                    .map_err(|e| GpuError::with_context(e.kind, &g.name, e.message))?;
                let entries = entries();
                record_layout(&layout, &entries);
                uniforms.push(UniformBindingEntry {
                    entries,
                    name: g.name.clone(),
                    group: g.group,
                    binding: g.binding,
                    byte_size: layout.byte_size,
                    align: layout.align,
                    struct_layout: layout.struct_layout,
                });
            }
            GpuAddressSpace::Handle => {
                let kind = match g.ty {
                    GpuType::Texture(GpuTextureKind::Float2d) => "texture2d<float>",
                    GpuType::Texture(GpuTextureKind::FloatCube) => "texturecube<float>",
                    GpuType::Texture(GpuTextureKind::Depth2d) => "depth_texture2d",
                    GpuType::Texture(GpuTextureKind::Storage2d { .. }) => "texture_storage_2d",
                    GpuType::Sampler { comparison: false } => "sampler",
                    GpuType::Sampler { comparison: true } => "comparison_sampler",
                    _ => return Err(GpuError::with_context(GpuErrorKind::Layout, &g.name, "invalid resource handle type")),
                };
                let stages = ["vertex", "fragment", "compute"].into_iter()
                    .zip(&stage_globals).filter_map(|(stage, used)| used.contains(&gid).then_some(stage)).collect();
                let entries = entries();
                resources.push(ResourceBindingEntry { name: g.name.clone(), group: g.group,
                    binding: g.binding, kind, stages, entries });
            }
            GpuAddressSpace::WorkGroup => {
                let tl = compute_type_layout(module, &g.ty, LayoutRule::Std430)?;
                let byte_size = tl.size.ok_or_else(|| {
                    GpuError::with_context(
                        GpuErrorKind::Layout,
                        &g.name,
                        "`@workgroup_var` must have a statically known size",
                    )
                })?;
                workgroup_storage_bytes = workgroup_storage_bytes.saturating_add(byte_size);
            }
            GpuAddressSpace::StorageRead | GpuAddressSpace::StorageReadWrite => {
                let elem_ty = match &g.ty {
                    GpuType::RuntimeArray { elem } => elem.as_ref(),
                    other => other,
                };
                let layout = UniformLayout::from_type(module, elem_ty, LayoutRule::Std430)
                    .map_err(|e| GpuError::with_context(e.kind, &g.name, e.message))?;
                let elem_stride = align_up(layout.byte_size, layout.align)?;
                let elem_size = layout.byte_size;
                let elem_align = layout.align;
                let elem_type = canonical_type_sig(module, elem_ty, &mut HashSet::new());
                let entries = entries();
                record_layout(&layout, &entries);
                storage_columns.push(StorageColumnEntry {
                    entries,
                    name: g.name.clone(),
                    table_name: g.source_table.clone(),
                    column_name: g.source_column.clone(),
                    group: g.group,
                    binding: g.binding,
                    read_write: g.space == GpuAddressSpace::StorageReadWrite,
                    elem_type,
                    elem_size,
                    elem_align,
                    elem_stride,
                    referenced: used_globals.contains(&gid),
                });
            }
        }
    }

    let mut vertex_columns = Vec::with_capacity(module.soa_vertex_columns.len());
    for col in &module.soa_vertex_columns {
        let tl = compute_type_layout(module, &col.elem_ty, LayoutRule::Std430)?;
        let elem_size = tl.size.ok_or_else(|| {
            GpuError::with_context(
                GpuErrorKind::Layout,
                format!("{}.{}", col.table_name, col.column_name),
                "SoA vertex column element must be sized",
            )
        })?;
        vertex_columns.push(VertexColumnEntry {
            table_name: col.table_name.clone(),
            column_name: col.column_name.clone(),
            location: col.vertex_location,
            format: col.elem_ty.vertex_format_name(),
            stride_bytes: elem_size,
            active: col.referenced,
        });
    }

    aliased_buffer_layouts.retain(|_, entries| !entries.is_empty());
    Ok(BindingManifest {
        module_name: module.name.clone(),
        uniforms,
        storage_columns,
        resources,
        entry_points: module.functions.iter().enumerate().filter_map(|(i, f)| f.stage.map(|stage| ShaderEntryName {
            source_name: unmangle_entry_name(&f.name), shader_name: f.name.clone(),
            pointwise: module.pointwise.get(&(i as u32)).cloned(),
            msl_name: f.name.clone(), hlsl_name: f.name.clone(),
            stage: match stage { GpuStage::Vertex => "vertex", GpuStage::Fragment => "fragment",
                GpuStage::Compute => "compute" },
        })).collect(),
        metal_bindings: Vec::new(),
        glsl_es: Vec::new(),
        spirv_combined_samplers: Vec::new(),
        vertex_columns,
        workgroup_storage_bytes,
        buffer_layouts,
        aliased_buffer_layouts,
    })
}

/// Canonical recursive type signature string for reflection and layout hashing.
fn canonical_type_sig(
    module: &GpuModule,
    ty: &GpuType,
    visiting: &mut HashSet<GpuStructId>,
) -> String {
    match ty {
        GpuType::Unit => "unit".into(),
        GpuType::Scalar(s) => s.name().into(),
        GpuType::Atomic(s) => format!("atomic<{}>", s.name()),
        GpuType::Vector { size, scalar } => format!("vec{}<{}>", size.count(), scalar.name()),
        GpuType::Matrix { cols, rows } => format!("mat{}x{}<f32>", cols.count(), rows.count()),
        GpuType::Array { elem, len } => {
            format!("array<{},{len}>", canonical_type_sig(module, elem, visiting))
        }
        GpuType::RuntimeArray { elem } => {
            format!("runtime_array<{}>", canonical_type_sig(module, elem, visiting))
        }
        GpuType::Struct(sid) => {
            if !visiting.insert(*sid) {
                return format!("struct_cycle<{}>", sid.0);
            }
            let out = if let Some(def) = module.structs.get(sid.0 as usize) {
                let fields: Vec<String> = def
                    .fields
                    .iter()
                    .map(|f| format!("{}:{}", f.name, canonical_type_sig(module, &f.ty, visiting)))
                    .collect();
                format!("struct<{}{{{}}}>", def.name, fields.join(","))
            } else {
                format!("struct_unknown<{}>", sid.0)
            };
            visiting.remove(sid);
            out
        }
        GpuType::Texture(k) => format!("texture<{k:?}>"),
        GpuType::Sampler { comparison } => format!("sampler<cmp={comparison}>"),
    }
}

/// Strips package/module mangling prefixes (`__pkg_p__f`, `__module_..._n_f`)
/// so shader manifests expose readable declaration names.
pub fn unmangle_entry_name(name: &str) -> String {
    if let Some(rest) = name.strip_prefix("__module_") {
        let mut cursor = rest;
        while let Some((len_s, after)) = cursor.split_once('_') {
            let Ok(len) = len_s.parse::<usize>() else { break };
            let Some(seg) = after.get(..len) else { break };
            match after.as_bytes().get(len) {
                Some(b'_') => cursor = &after[len + 1..],
                None => return seg.to_owned(),
                Some(_) => break,
            }
        }
    }
    if let Some(rest) = name.strip_prefix("__pkg_") {
        if let Some((_, item)) = rest.split_once("__") {
            return item.to_owned();
        }
    }
    name.to_owned()
}
