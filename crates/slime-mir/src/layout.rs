use std::collections::BTreeSet;

use crate::ir::{Function, Module, Operand, Place, Rvalue, Statement, Terminator};
use crate::layout_facts::FieldUsageSummary;
use crate::span::Span;
use crate::types::{
    ElemTypeId, FieldLayout, LayoutRule, SoaColumnLayout, StructId, StructLayout, TableSoaLayout,
    Type,
};

fn checked_align_up(offset: u32, align: u32) -> Option<u32> {
    if align <= 1 {
        return Some(offset);
    }
    let rem = offset % align;
    if rem == 0 {
        Some(offset)
    } else {
        offset.checked_add(align - rem)
    }
}

/// Returns `(size, align)` for a type under the specified layout rule.
/// Returns `None` if the type contains an invalid/recursive definition or
/// is unsized/non-GPU-representable under `Std140`/`Std430`.
pub fn type_size_align(module: &Module, ty: &Type, rule: LayoutRule) -> Option<(u32, u32)> {
    type_size_align_inner(module, ty, rule, &mut Vec::new())
}

fn type_size_align_inner(
    module: &Module,
    ty: &Type,
    rule: LayoutRule,
    visiting: &mut Vec<(bool, u32)>,
) -> Option<(u32, u32)> {
    match ty {
        Type::Unit => Some((0, 1)),
        Type::Bool => match rule {
            LayoutRule::Abi | LayoutRule::Wasm32Abi => Some((1, 1)),
            LayoutRule::Std140 | LayoutRule::Std430 => Some((4, 4)),
        },
        Type::I32 | Type::U32 | Type::F32 => Some((4, 4)),
        Type::I64 | Type::U64 | Type::F64 => match rule {
            LayoutRule::Abi | LayoutRule::Wasm32Abi => Some((8, 8)),
            LayoutRule::Std140 | LayoutRule::Std430 => None,
        },
        Type::Vec2 => match rule {
            LayoutRule::Abi | LayoutRule::Wasm32Abi => Some((8, 4)),
            LayoutRule::Std140 | LayoutRule::Std430 => Some((8, 8)),
        },
        Type::Vec3 => match rule {
            LayoutRule::Abi | LayoutRule::Wasm32Abi => Some((12, 4)),
            LayoutRule::Std140 | LayoutRule::Std430 => Some((12, 16)),
        },
        Type::Vec4 => match rule {
            LayoutRule::Abi | LayoutRule::Wasm32Abi => Some((16, 4)),
            LayoutRule::Std140 | LayoutRule::Std430 => Some((16, 16)),
        },
        Type::Mat4 => match rule {
            LayoutRule::Abi | LayoutRule::Wasm32Abi => Some((64, 4)),
            LayoutRule::Std140 | LayoutRule::Std430 => Some((64, 16)),
        },
        Type::Handle(_) => match rule {
            LayoutRule::Abi | LayoutRule::Wasm32Abi => Some((12, 4)),
            LayoutRule::Std140 | LayoutRule::Std430 => None,
        },
        Type::Ref { .. } | Type::Func(_) => match rule {
            LayoutRule::Abi => Some((8, 8)),
            LayoutRule::Wasm32Abi => Some((4, 4)),
            LayoutRule::Std140 | LayoutRule::Std430 => None,
        },
        Type::Slice { .. } => match rule {
            LayoutRule::Abi => Some((16, 8)),
            LayoutRule::Wasm32Abi => Some((8, 4)),
            LayoutRule::Std140 | LayoutRule::Std430 => None,
        },
        Type::Table(_) => match rule {
            LayoutRule::Abi => Some((72, 8)),
            LayoutRule::Wasm32Abi => Some((48, 4)),
            LayoutRule::Std140 | LayoutRule::Std430 => None,
        },
        Type::Columns(_) => match rule {
            LayoutRule::Abi => Some((16, 8)),
            LayoutRule::Wasm32Abi => Some((12, 4)),
            LayoutRule::Std140 | LayoutRule::Std430 => None,
        },
        Type::ColumnsView { fields, .. } => match rule {
            LayoutRule::Abi => Some((u32::try_from(fields.len()).ok()?.checked_add(1)?.checked_mul(8)?, 8)),
            LayoutRule::Wasm32Abi => Some((u32::try_from(fields.len()).ok()?.checked_add(1)?.checked_mul(4)?, 4)),
            LayoutRule::Std140 | LayoutRule::Std430 => None,
        },
        Type::Array(elem, len) => {
            let (elem_size, elem_align) = type_size_align_inner(module, elem, rule, visiting)?;
            let (stride, align) = match rule {
                LayoutRule::Std140 => {
                    let a = elem_align.max(16);
                    (checked_align_up(elem_size, a)?, a)
                }
                LayoutRule::Std430 | LayoutRule::Abi | LayoutRule::Wasm32Abi => {
                    (checked_align_up(elem_size, elem_align)?, elem_align)
                }
            };
            Some((stride.checked_mul(*len)?, align))
        }
        Type::Tuple(elems) => {
            let mut offset = 0u32;
            let mut max_align = 1u32;
            for elem in elems {
                let (s, a) = type_size_align_inner(module, elem, rule, visiting)?;
                offset = checked_align_up(offset, a)?.checked_add(s)?;
                max_align = max_align.max(a);
            }
            if rule == LayoutRule::Std140 {
                max_align = max_align.max(16);
            }
            Some((checked_align_up(offset, max_align)?, max_align))
        }
        Type::Struct(sid) => {
            let key = (false, sid.0);
            if visiting.contains(&key) {
                return None;
            }
            let def = module.structs.get(sid.index())?;
            visiting.push(key);
            let mut offset = 0u32;
            let mut max_align = 1u32;
            for field in &def.fields {
                let Some((s, a)) = type_size_align_inner(module, &field.ty, rule, visiting) else {
                    visiting.pop();
                    return None;
                };
                let Some(next) = checked_align_up(offset, a).and_then(|o| o.checked_add(s)) else {
                    visiting.pop();
                    return None;
                };
                offset = next;
                max_align = max_align.max(a);
            }
            visiting.pop();
            if rule == LayoutRule::Std140 {
                max_align = max_align.max(16);
            }
            Some((checked_align_up(offset, max_align)?, max_align))
        }
        Type::Enum(eid) => {
            if !matches!(rule, LayoutRule::Abi | LayoutRule::Wasm32Abi) {
                return None;
            }
            let key = (true, eid.0);
            if visiting.contains(&key) {
                return None;
            }
            let def = module.enums.get(eid.index())?;
            visiting.push(key);
            let mut max_payload_size = 0u32;
            let mut max_payload_align = 1u32;
            for v in &def.variants {
                let mut offset = 0u32;
                let mut va = 1u32;
                for p in &v.payload {
                    let Some((s, a)) = type_size_align_inner(module, p, rule, visiting) else {
                        visiting.pop();
                        return None;
                    };
                    let Some(next) = checked_align_up(offset, a).and_then(|o| o.checked_add(s)) else {
                        visiting.pop();
                        return None;
                    };
                    offset = next;
                    va = va.max(a);
                }
                let Some(aligned) = checked_align_up(offset, va) else {
                    visiting.pop();
                    return None;
                };
                max_payload_size = max_payload_size.max(aligned);
                max_payload_align = max_payload_align.max(va);
            }
            visiting.pop();
            let align = max_payload_align.max(4);
            let payload_off = checked_align_up(4, align)?;
            let total = checked_align_up(payload_off.checked_add(max_payload_size)?, align)?;
            Some((total, align))
        }
    }
}

/// Computes exact field offsets, size, and alignment for a struct under `rule`.
pub fn compute_struct_layout(
    module: &Module,
    struct_id: StructId,
    rule: LayoutRule,
) -> Option<StructLayout> {
    let def = module.structs.get(struct_id.index())?;
    let mut offset = 0u32;
    let mut max_align = 1u32;
    let mut fields = Vec::with_capacity(def.fields.len());

    for field in &def.fields {
        let (size, align) = type_size_align(module, &field.ty, rule)?;
        offset = checked_align_up(offset, align)?;
        fields.push(FieldLayout {
            name: field.name.clone(),
            offset,
            size,
            align,
        });
        offset = offset.checked_add(size)?;
        max_align = max_align.max(align);
    }

    if rule == LayoutRule::Std140 {
        max_align = max_align.max(16);
    }
    let size = checked_align_up(offset, max_align)?;

    Some(StructLayout {
        struct_id,
        name: def.name.clone(),
        rule,
        size,
        align: max_align,
        fields,
    })
}

/// Computes the SoA column layout for a registered table element type.
pub fn compute_table_soa_layout(
    module: &Module,
    elem_type: ElemTypeId,
) -> Option<TableSoaLayout> {
    let def = module.table_types.get(elem_type.index())?;
    let cols = module.soa_columns_for(&def.elem_ty);
    let mut columns = Vec::with_capacity(cols.len());
    let mut row_logical_bytes = 0u32;
    for (idx, (name, ty)) in cols.into_iter().enumerate() {
        let (size, align) = type_size_align(module, &ty, LayoutRule::Abi)?;
        row_logical_bytes = row_logical_bytes.checked_add(size)?;
        columns.push(SoaColumnLayout {
            index: idx,
            name,
            ty,
            elem_size: size,
            elem_align: align,
        });
    }
    Some(TableSoaLayout {
        elem_type,
        name: def.name.clone(),
        columns,
        row_logical_bytes,
    })
}

/// Explicit storage organization described by a shared [`LayoutDescriptor`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StorageLayoutKind {
    /// Contiguous array-of-structs row buffer under `rule`.
    Row { rule: LayoutRule },
    /// Handle-free structure-of-arrays columns (optionally splitting `vec2`/`vec3`/`vec4` into scalar `f32` lanes).
    Column { flattened_vecs: bool },
    /// Blocked 2D tile storage under `rule`.
    Tiled { tile_x: u32, tile_y: u32, rule: LayoutRule },
    /// Generational handle-indexed SoA table (`Slot` = 12 B, free list = 4 B/slot, `d2s` = 4 B/row).
    StableIndex,
}

impl StorageLayoutKind {
    pub const fn rule(self) -> LayoutRule {
        match self {
            Self::Row { rule } | Self::Tiled { rule, .. } => rule,
            Self::Column { .. } | Self::StableIndex => LayoutRule::Abi,
        }
    }

    pub const fn is_soa(self) -> bool {
        matches!(self, Self::Column { .. } | Self::StableIndex)
    }
}

/// Whether a layout's exact bytes are visible outside the defining module.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LayoutVisibility {
    Private,
    ExternalAbi,
}

/// Internal or trailing padding byte span within one row record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PaddingRegion {
    pub offset: u32,
    pub len: u32,
}

/// Per-field metadata carried inside a [`LayoutDescriptor`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldDescriptor {
    pub index: usize,
    pub name: String,
    pub ty: Type,
    pub offset: u32,
    pub size: u32,
    pub align: u32,
    pub width_bits: Option<u32>,
    pub live_read: bool,
    pub live_write: bool,
    pub cold_unused: bool,
    pub upload_bytes_per_row: u32,
}

/// Shared descriptor covering explicit row, column, tiled, and stable-index layouts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayoutDescriptor {
    pub name: String,
    pub elem_ty: Type,
    pub kind: StorageLayoutKind,
    pub visibility: LayoutVisibility,
    pub row_bytes: u32,
    pub row_align: u32,
    pub logical_bytes: u32,
    pub padding_bytes: u32,
    pub padding_regions: Vec<PaddingRegion>,
    pub tile_bytes: Option<u32>,
    pub stable_meta_bytes_per_slot: u32,
    pub stable_d2s_bytes_per_row: u32,
    pub steady_upload_bytes_per_row: u32,
    pub saved_upload_bytes_per_row: u32,
    pub fields: Vec<FieldDescriptor>,
    pub digest: u64,
}

/// Structured error returned when layout stability, observability, pruning, or slot checks fail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayoutDiagnostic {
    pub code: &'static str,
    pub message: String,
    pub field: Option<String>,
    pub span: Span,
}

impl LayoutDiagnostic {
    pub(crate) fn new(code: &'static str, message: impl Into<String>, span: Span) -> Self {
        Self {
            code,
            message: message.into(),
            field: None,
            span,
        }
    }

    pub(crate) fn with_field(mut self, field: impl Into<String>) -> Self {
        self.field = Some(field.into());
        self
    }
}

/// Observability summary gating whether a private representation change is legal.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LayoutObservability {
    pub address_observed: bool,
    pub abi_observed: bool,
    pub ordering_observed: bool,
    pub identity_observed: bool,
    pub reasons: Vec<String>,
}

impl LayoutObservability {
    /// Private representation changes are legal only when address, ABI, ordering,
    /// and handle identity are all unobservable.
    pub fn can_change_private_rep(&self) -> bool {
        !self.address_observed
            && !self.abi_observed
            && !self.ordering_observed
            && !self.identity_observed
    }
}

const STABLE_SLOT_BYTES: u32 = 12; // { gen: u32, dense_idx: u32, flags: u32 }
const STABLE_FREELIST_BYTES_PER_SLOT: u32 = 4;
const STABLE_D2S_BYTES_PER_ROW: u32 = 4;

fn layout_field_size_align(
    module: &Module,
    elem_ty: &Type,
    field_idx: usize,
    field_ty: &Type,
    rule: LayoutRule,
) -> Option<(u32, u32, Option<u32>)> {
    let width = if rule == LayoutRule::Abi {
        if let Type::Struct(sid) = elem_ty {
            module.narrow_fields.get(&(*sid, field_idx)).copied()
        } else {
            None
        }
    } else {
        None
    };
    match (width, field_ty) {
        (Some(bits), Type::Array(_, n)) if bits % 8 == 0 && bits > 0 => {
            let b = bits / 8;
            Some((n.checked_mul(b)?, b, Some(bits)))
        }
        (Some(bits), ty) if ty.is_int() && bits % 8 == 0 && bits > 0 => {
            let b = bits / 8;
            Some((b, b, Some(bits)))
        }
        _ => {
            let (s, a) = type_size_align(module, field_ty, rule)?;
            Some((s, a, None))
        }
    }
}

fn fnv_update(hash: &mut u64, bytes: &[u8]) {
    for &b in bytes {
        *hash ^= u64::from(b);
        *hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
}

fn compute_descriptor_digest(desc: &LayoutDescriptor) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let kind_tag: u8 = match desc.kind {
        StorageLayoutKind::Row { .. } => 1,
        StorageLayoutKind::Column { .. } => 2,
        StorageLayoutKind::Tiled { .. } => 3,
        StorageLayoutKind::StableIndex => 4,
    };
    let rule_tag: u8 = match desc.kind.rule() {
        LayoutRule::Std140 => 1,
        LayoutRule::Std430 => 2,
        LayoutRule::Abi => 3,
        LayoutRule::Wasm32Abi => 4,
    };
    let vis_tag: u8 = match desc.visibility {
        LayoutVisibility::Private => 0,
        LayoutVisibility::ExternalAbi => 1,
    };
    fnv_update(&mut h, &[kind_tag, rule_tag, vis_tag]);
    fnv_update(&mut h, &desc.row_bytes.to_le_bytes());
    fnv_update(&mut h, &desc.row_align.to_le_bytes());
    fnv_update(&mut h, &desc.logical_bytes.to_le_bytes());
    fnv_update(&mut h, &desc.padding_bytes.to_le_bytes());
    fnv_update(&mut h, &desc.stable_meta_bytes_per_slot.to_le_bytes());
    fnv_update(&mut h, &desc.stable_d2s_bytes_per_row.to_le_bytes());
    if let StorageLayoutKind::Tiled { tile_x, tile_y, .. } = desc.kind {
        fnv_update(&mut h, &tile_x.to_le_bytes());
        fnv_update(&mut h, &tile_y.to_le_bytes());
    }
    if let StorageLayoutKind::Column { flattened_vecs } = desc.kind {
        fnv_update(&mut h, &[u8::from(flattened_vecs)]);
    }
    for p in &desc.padding_regions {
        fnv_update(&mut h, &p.offset.to_le_bytes());
        fnv_update(&mut h, &p.len.to_le_bytes());
    }
    for f in &desc.fields {
        fnv_update(&mut h, &(f.index as u32).to_le_bytes());
        fnv_update(&mut h, f.name.as_bytes());
        fnv_update(&mut h, &[0xff]);
        fnv_update(&mut h, &f.offset.to_le_bytes());
        fnv_update(&mut h, &f.size.to_le_bytes());
        fnv_update(&mut h, &f.align.to_le_bytes());
        fnv_update(&mut h, &f.width_bits.unwrap_or(0).to_le_bytes());
    }
    h
}

/// Build a shared [`LayoutDescriptor`] for `elem_ty` under any explicit layout kind.
pub fn describe_layout(
    module: &Module,
    name: impl Into<String>,
    elem_ty: &Type,
    kind: StorageLayoutKind,
    visibility: LayoutVisibility,
    usage: Option<&FieldUsageSummary>,
) -> Result<LayoutDescriptor, LayoutDiagnostic> {
    let name = name.into();
    let rule = kind.rule();
    let mut tile_bytes = None;
    if let StorageLayoutKind::Tiled { tile_x, tile_y, .. } = kind {
        if tile_x == 0 || tile_y == 0 {
            return Err(LayoutDiagnostic::new(
                "E_LAYOUT_INVALID",
                format!("tiled layout `{name}` requires positive tile dimensions ({tile_x}x{tile_y})"),
                Span::synthetic(),
            ));
        }
    }

    let raw_cols = module.soa_columns_for(elem_ty);
    if let Some(u) = usage {
        if u.fields.len() != raw_cols.len() {
            return Err(LayoutDiagnostic::new(
                "E_LAYOUT_INVALID",
                format!(
                    "field usage length ({}) does not match `{name}` field count ({})",
                    u.fields.len(),
                    raw_cols.len()
                ),
                Span::synthetic(),
            ));
        }
    }

    let mut offset = 0u32;
    let mut max_align = 1u32;
    let mut logical_bytes = 0u32;
    let mut padding_regions = Vec::new();
    let mut fields = Vec::with_capacity(raw_cols.len());
    let mut steady_upload_bytes_per_row = 0u32;
    let mut saved_upload_bytes_per_row = 0u32;

    for (idx, (fname, fty)) in raw_cols.into_iter().enumerate() {
        let Some((size, align, width_bits)) = layout_field_size_align(module, elem_ty, idx, &fty, rule) else {
            return Err(LayoutDiagnostic::new(
                "E_LAYOUT_INVALID",
                format!("cannot compute layout for `{name}.{fname}` under {rule:?}"),
                Span::synthetic(),
            )
            .with_field(fname));
        };
        let (live_read, live_write) = match usage {
            Some(u) => (u.fields[idx].read, u.fields[idx].written),
            None => (true, true),
        };
        let cold_unused = usage.is_some() && !live_read && !live_write;
        let field_offset = if kind.is_soa() {
            0
        } else {
            let Some(aligned) = checked_align_up(offset, align) else {
                return Err(LayoutDiagnostic::new(
                    "E_LAYOUT_INVALID",
                    format!("offset overflow aligning `{name}.{fname}`"),
                    Span::synthetic(),
                )
                .with_field(fname));
            };
            if aligned > offset {
                padding_regions.push(PaddingRegion {
                    offset,
                    len: aligned - offset,
                });
            }
            offset = match aligned.checked_add(size) {
                Some(v) => v,
                None => {
                    return Err(LayoutDiagnostic::new(
                        "E_LAYOUT_INVALID",
                        format!("byte size overflow at `{name}.{fname}`"),
                        Span::synthetic(),
                    )
                    .with_field(fname));
                }
            };
            aligned
        };
        logical_bytes = logical_bytes.checked_add(size).ok_or_else(|| {
            LayoutDiagnostic::new(
                "E_LAYOUT_INVALID",
                format!("logical byte size overflow in `{name}`"),
                Span::synthetic(),
            )
        })?;
        max_align = max_align.max(align);
        let upload_bytes_per_row = if cold_unused { 0 } else { size };
        if cold_unused {
            saved_upload_bytes_per_row = saved_upload_bytes_per_row.saturating_add(size);
        } else {
            steady_upload_bytes_per_row = steady_upload_bytes_per_row.saturating_add(size);
        }
        fields.push(FieldDescriptor {
            index: idx,
            name: fname,
            ty: fty,
            offset: field_offset,
            size,
            align,
            width_bits,
            live_read,
            live_write,
            cold_unused,
            upload_bytes_per_row,
        });
    }

    let (row_bytes, row_align, padding_bytes) = if kind.is_soa() {
        (logical_bytes, max_align, 0)
    } else {
        if rule == LayoutRule::Std140 {
            max_align = max_align.max(16);
        }
        let total = checked_align_up(offset, max_align).ok_or_else(|| {
            LayoutDiagnostic::new(
                "E_LAYOUT_INVALID",
                format!("aligned row size overflow in `{name}`"),
                Span::synthetic(),
            )
        })?;
        if total > offset {
            padding_regions.push(PaddingRegion {
                offset,
                len: total - offset,
            });
        }
        let pad = total.saturating_sub(logical_bytes);
        (total, max_align, pad)
    };

    if let StorageLayoutKind::Tiled { tile_x, tile_y, .. } = kind {
        let lanes = tile_x.checked_mul(tile_y).ok_or_else(|| {
            LayoutDiagnostic::new(
                "E_LAYOUT_INVALID",
                format!("tile lane count overflow in `{name}` ({tile_x}x{tile_y})"),
                Span::synthetic(),
            )
        })?;
        tile_bytes = Some(lanes.checked_mul(row_bytes).ok_or_else(|| {
            LayoutDiagnostic::new(
                "E_LAYOUT_INVALID",
                format!("tile byte footprint overflow in `{name}`"),
                Span::synthetic(),
            )
        })?);
    }

    let (stable_meta_bytes_per_slot, stable_d2s_bytes_per_row) = match kind {
        StorageLayoutKind::StableIndex => (
            STABLE_SLOT_BYTES + STABLE_FREELIST_BYTES_PER_SLOT,
            STABLE_D2S_BYTES_PER_ROW,
        ),
        _ => (0, 0),
    };

    let mut desc = LayoutDescriptor {
        name,
        elem_ty: elem_ty.clone(),
        kind,
        visibility,
        row_bytes,
        row_align,
        logical_bytes,
        padding_bytes,
        padding_regions,
        tile_bytes,
        stable_meta_bytes_per_slot,
        stable_d2s_bytes_per_row,
        steady_upload_bytes_per_row,
        saved_upload_bytes_per_row,
        fields,
        digest: 0,
    };
    desc.digest = compute_descriptor_digest(&desc);
    Ok(desc)
}

/// Build a shared [`LayoutDescriptor`] for a registered table/columns element type.
pub fn describe_table_layout(
    module: &Module,
    elem_type: ElemTypeId,
    kind: StorageLayoutKind,
    visibility: LayoutVisibility,
    usage: Option<&FieldUsageSummary>,
) -> Result<LayoutDescriptor, LayoutDiagnostic> {
    let def = module.table_types.get(elem_type.index()).ok_or_else(|| {
        LayoutDiagnostic::new(
            "E_LAYOUT_INVALID",
            format!("unknown table element type id {}", elem_type.0),
            Span::synthetic(),
        )
    })?;
    describe_layout(module, &def.name, &def.elem_ty, kind, visibility, usage)
}

/// Verify an external layout remained byte-for-byte identical (size, align, padding,
/// field order, offsets, widths, and canonical digest).
pub fn check_external_layout_stability(
    expected: &LayoutDescriptor,
    actual: &LayoutDescriptor,
) -> Result<(), Vec<LayoutDiagnostic>> {
    let mut diags = Vec::new();
    if expected.row_bytes != actual.row_bytes
        || expected.row_align != actual.row_align
        || expected.padding_bytes != actual.padding_bytes
        || expected.padding_regions != actual.padding_regions
    {
        diags.push(LayoutDiagnostic::new(
            "E_LAYOUT_PADDING_DIFF",
            format!(
                "external layout `{}` changed footprint/padding (size {}->{}, align {}->{}, padding {}->{})",
                expected.name,
                expected.row_bytes,
                actual.row_bytes,
                expected.row_align,
                actual.row_align,
                expected.padding_bytes,
                actual.padding_bytes
            ),
            Span::synthetic(),
        ));
    }
    if expected.fields.len() != actual.fields.len() {
        diags.push(LayoutDiagnostic::new(
            "E_LAYOUT_PADDING_DIFF",
            format!(
                "external layout `{}` field count changed ({}->{})",
                expected.name,
                expected.fields.len(),
                actual.fields.len()
            ),
            Span::synthetic(),
        ));
    } else {
        for (ef, af) in expected.fields.iter().zip(&actual.fields) {
            if ef.name != af.name
                || ef.offset != af.offset
                || ef.size != af.size
                || ef.align != af.align
                || ef.width_bits != af.width_bits
            {
                diags.push(
                    LayoutDiagnostic::new(
                        "E_LAYOUT_PADDING_DIFF",
                        format!(
                            "external layout `{}` field `{}` shifted/reordered (name `{}`->`{}`, off {}->{}, size {}->{}, align {}->{}, width {:?}->{:?})",
                            expected.name, ef.name, ef.name, af.name, ef.offset, af.offset, ef.size, af.size, ef.align, af.align, ef.width_bits, af.width_bits
                        ),
                        Span::synthetic(),
                    )
                    .with_field(ef.name.clone()),
                );
            }
        }
    }
    if diags.is_empty() && expected.digest != actual.digest {
        diags.push(LayoutDiagnostic::new(
            "E_LAYOUT_PADDING_DIFF",
            format!(
                "external layout `{}` digest drift ({:#018x}->{:#018x})",
                expected.name, expected.digest, actual.digest
            ),
            Span::synthetic(),
        ));
    }
    if diags.is_empty() {
        Ok(())
    } else {
        Err(diags)
    }
}

/// Gate any representation change on external stability and observability invariants.
pub fn validate_private_rep_change(
    before: &LayoutDescriptor,
    after: &LayoutDescriptor,
    obs: &LayoutObservability,
) -> Result<(), Vec<LayoutDiagnostic>> {
    if before.digest == after.digest {
        return Ok(());
    }
    if before.visibility == LayoutVisibility::ExternalAbi
        || after.visibility == LayoutVisibility::ExternalAbi
    {
        return check_external_layout_stability(before, after);
    }
    if !obs.can_change_private_rep() {
        return Err(vec![LayoutDiagnostic::new(
            "E_LAYOUT_OBSERVABLE",
            format!(
                "private representation change rejected for `{}`: address={}, abi={}, ordering={}, identity={} ({})",
                before.name,
                obs.address_observed,
                obs.abi_observed,
                obs.ordering_observed,
                obs.identity_observed,
                obs.reasons.join("; ")
            ),
            Span::synthetic(),
        )]);
    }
    Ok(())
}

fn type_mentions(module: &Module, haystack: &Type, needle: &Type, etid: Option<ElemTypeId>, visited: &mut BTreeSet<(u8, u32)>) -> bool {
    if haystack == needle {
        return true;
    }
    if let Some(id) = etid {
        match haystack {
            Type::Table(t) | Type::Columns(t) | Type::ColumnsView { elem_type: t, .. } if *t == id => return true,
            Type::Handle(tid) if module.tables.get(tid.index()).is_some_and(|td| td.elem_type == id) => return true,
            _ => {}
        }
    }
    match haystack {
        Type::Ref { inner, .. } | Type::Slice { elem: inner, .. } | Type::Array(inner, _) => {
            type_mentions(module, inner, needle, etid, visited)
        }
        Type::Tuple(elems) => elems.iter().any(|e| type_mentions(module, e, needle, etid, visited)),
        Type::Struct(sid) if visited.insert((0, sid.0)) => module
            .structs
            .get(sid.index())
            .is_some_and(|d| d.fields.iter().any(|f| type_mentions(module, &f.ty, needle, etid, visited))),
        Type::Enum(eid) if visited.insert((1, eid.0)) => module.enums.get(eid.index()).is_some_and(|d| {
            d.variants.iter().any(|v| v.payload.iter().any(|p| type_mentions(module, p, needle, etid, visited)))
        }),
        Type::Table(t) | Type::Columns(t) | Type::ColumnsView { elem_type: t, .. }
            if visited.insert((2, t.0)) =>
        {
            module
                .table_types
                .get(t.index())
                .is_some_and(|d| type_mentions(module, &d.elem_ty, needle, etid, visited))
        }
        _ => false,
    }
}

#[derive(Clone, Copy)]
enum ObsFlag {
    Address,
    Abi,
    Ordering,
    Identity,
}

fn note_reason(obs: &mut LayoutObservability, flag: ObsFlag, reason: String) {
    match flag {
        ObsFlag::Address => obs.address_observed = true,
        ObsFlag::Abi => obs.abi_observed = true,
        ObsFlag::Ordering => obs.ordering_observed = true,
        ObsFlag::Identity => obs.identity_observed = true,
    }
    if !obs.reasons.contains(&reason) {
        obs.reasons.push(reason);
    }
}

fn place_matches_target(
    module: &Module,
    func: &Function,
    place: &Place,
    elem_ty: &Type,
    etid: Option<ElemTypeId>,
) -> bool {
    let Ok((ty, _)) = crate::verify::place_type(module, func, place) else {
        return false;
    };
    type_mentions(module, &ty, elem_ty, etid, &mut BTreeSet::new())
}

/// Derive whether a type's address, ABI, ordering, or handle identity is observable in `module`.
pub fn derive_layout_observability(
    module: &Module,
    elem_ty: &Type,
    elem_type_id: Option<ElemTypeId>,
) -> LayoutObservability {
    let mut obs = LayoutObservability::default();
    let mentions = |ty: &Type| type_mentions(module, ty, elem_ty, elem_type_id, &mut BTreeSet::new());

    if let Some(id) = elem_type_id {
        if module.table_types.get(id.index()).is_some_and(|d| d.buffer.is_some()) {
            note_reason(&mut obs, ObsFlag::Abi, "contiguous buffer slice ABI".into());
            note_reason(&mut obs, ObsFlag::Address, "buffer element pointer view".into());
            note_reason(&mut obs, ObsFlag::Ordering, "contiguous buffer order".into());
        }
    }
    if module.adapted_slice_elements.iter().any(mentions) {
        note_reason(&mut obs, ObsFlag::Abi, "adapted slice ABI boundary".into());
        note_reason(&mut obs, ObsFlag::Address, "adapted slice pointer".into());
        note_reason(&mut obs, ObsFlag::Ordering, "slice element order".into());
    }
    for ext in &module.extern_fns {
        if mentions(&ext.ret) || ext.params.iter().any(mentions) {
            note_reason(&mut obs, ObsFlag::Abi, format!("extern \"c\" `{}`", ext.symbol));
            note_reason(&mut obs, ObsFlag::Ordering, format!("extern \"c\" field order `{}`", ext.symbol));
        }
    }
    for g in &module.globals {
        if mentions(&g.ty) {
            note_reason(&mut obs, ObsFlag::Abi, format!("module global `{}`", g.name));
        }
    }

    for func in &module.functions {
        let public_or_gpu = func.is_pub || module.entry_points.contains(&func.id) || func.gpu_stage.is_some();
        let sig_mentions = mentions(&func.ret_ty)
            || func.locals.iter().take(func.param_count).any(|l| mentions(&l.ty));
        if public_or_gpu && sig_mentions {
            note_reason(&mut obs, ObsFlag::Abi, format!("public/gpu signature `{}`", func.name));
            note_reason(&mut obs, ObsFlag::Ordering, format!("public/gpu layout `{}`", func.name));
        }
        for local in &func.locals {
            if matches!(&local.ty, Type::Handle(tid) if elem_type_id.is_some_and(|id| module.tables.get(tid.index()).is_some_and(|td| td.elem_type == id))) {
                note_reason(&mut obs, ObsFlag::Identity, format!("handle local `{}` in `{}`", local.name, func.name));
            }
        }
        for bb in &func.blocks {
            for stmt in &bb.stmts {
                match stmt {
                    Statement::Assign { rvalue, .. } => match rvalue {
                        Rvalue::Borrow { place, .. } if place_matches_target(module, func, place, elem_ty, elem_type_id) => {
                            note_reason(&mut obs, ObsFlag::Address, format!("borrow taken in `{}`", func.name));
                        }
                        Rvalue::BufferView { table, .. } | Rvalue::FreezeBuffer { table }
                            if place_matches_target(module, func, table, elem_ty, elem_type_id) =>
                        {
                            note_reason(&mut obs, ObsFlag::Address, format!("buffer view in `{}`", func.name));
                            note_reason(&mut obs, ObsFlag::Ordering, format!("buffer view order in `{}`", func.name));
                        }
                        Rvalue::SliceOffset { base, sub }
                            if place_matches_target(module, func, base, elem_ty, elem_type_id)
                                || place_matches_target(module, func, sub, elem_ty, elem_type_id) =>
                        {
                            note_reason(&mut obs, ObsFlag::Address, format!("slice offset in `{}`", func.name));
                        }
                        Rvalue::ColumnsProject { columns, .. }
                            if place_matches_target(module, func, columns, elem_ty, elem_type_id) =>
                        {
                            note_reason(&mut obs, ObsFlag::Address, format!("columns projection in `{}`", func.name));
                            note_reason(&mut obs, ObsFlag::Ordering, format!("columns projection order in `{}`", func.name));
                        }
                        Rvalue::ColumnsGetAt { columns, .. }
                            if place_matches_target(module, func, columns, elem_ty, elem_type_id) =>
                        {
                            note_reason(&mut obs, ObsFlag::Ordering, format!("indexed columns access in `{}`", func.name));
                        }
                        Rvalue::TableGetAt { table, .. }
                            if place_matches_target(module, func, table, elem_ty, elem_type_id) =>
                        {
                            note_reason(&mut obs, ObsFlag::Ordering, format!("dense table access in `{}`", func.name));
                        }
                        Rvalue::TableHandleAt { table, .. }
                            if place_matches_target(module, func, table, elem_ty, elem_type_id) =>
                        {
                            note_reason(&mut obs, ObsFlag::Ordering, format!("table handle_at order in `{}`", func.name));
                            note_reason(&mut obs, ObsFlag::Identity, format!("table handle_at identity in `{}`", func.name));
                        }
                        Rvalue::TableInsert { table, .. }
                        | Rvalue::TableTryInsert { table, .. }
                        | Rvalue::TableContains { table, .. }
                        | Rvalue::TableGet { table, .. }
                        | Rvalue::TableIntoColumns { table }
                            if place_matches_target(module, func, table, elem_ty, elem_type_id) =>
                        {
                            note_reason(&mut obs, ObsFlag::Identity, format!("table handle identity in `{}`", func.name));
                        }
                        Rvalue::TableGetMut { table, .. }
                            if place_matches_target(module, func, table, elem_ty, elem_type_id) =>
                        {
                            note_reason(&mut obs, ObsFlag::Address, format!("table get_mut address in `{}`", func.name));
                            note_reason(&mut obs, ObsFlag::Identity, format!("table get_mut identity in `{}`", func.name));
                        }
                        Rvalue::ColumnsIntoTable { columns, .. }
                            if place_matches_target(module, func, columns, elem_ty, elem_type_id) =>
                        {
                            note_reason(&mut obs, ObsFlag::Identity, format!("columns_into_table identity in `{}`", func.name));
                        }
                        Rvalue::HandleParts(Operand::Copy(p) | Operand::Move(p))
                            if place_matches_target(module, func, p, elem_ty, elem_type_id) =>
                        {
                            note_reason(&mut obs, ObsFlag::Identity, format!("handle_parts in `{}`", func.name));
                        }
                        _ => {}
                    },
                    Statement::TableRemove { table, .. }
                    | Statement::TableSwapRemove { table, .. }
                    | Statement::TableTake { table, .. }
                    | Statement::TableSet { table, .. }
                    | Statement::TablePairMut { table, .. }
                    | Statement::TableForEachPairMut { table, .. }
                    | Statement::TableRetainMut { table, .. }
                        if place_matches_target(module, func, table, elem_ty, elem_type_id) =>
                    {
                        note_reason(&mut obs, ObsFlag::Identity, format!("table handle op in `{}`", func.name));
                        if matches!(stmt, Statement::TableRemove { .. } | Statement::TableRetainMut { .. }) {
                            note_reason(&mut obs, ObsFlag::Ordering, format!("stable table order in `{}`", func.name));
                        }
                    }
                    Statement::ColumnsRemove { columns, .. }
                    | Statement::ColumnsRetainMut { columns, .. }
                        if place_matches_target(module, func, columns, elem_ty, elem_type_id) =>
                    {
                        note_reason(&mut obs, ObsFlag::Ordering, format!("stable columns order in `{}`", func.name));
                    }
                    Statement::ColumnsWithAt { columns, mutable, .. }
                        if place_matches_target(module, func, columns, elem_ty, elem_type_id) =>
                    {
                        note_reason(&mut obs, ObsFlag::Ordering, format!("columns with_at order in `{}`", func.name));
                        if *mutable {
                            note_reason(&mut obs, ObsFlag::Address, format!("columns with_at mut borrow in `{}`", func.name));
                        }
                    }
                    _ => {}
                }
            }
            if let Terminator::Call { args, .. } = &bb.terminator {
                for arg in args {
                    if let Operand::Copy(p) | Operand::Move(p) = arg {
                        if let Ok((Type::Ref { .. }, _)) = crate::verify::place_type(module, func, p) {
                            if place_matches_target(module, func, p, elem_ty, elem_type_id) {
                                note_reason(&mut obs, ObsFlag::Address, format!("ref argument passed in `{}`", func.name));
                            }
                        }
                    }
                }
            }
        }
    }

    obs
}
