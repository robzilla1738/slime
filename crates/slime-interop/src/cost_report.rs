//! Shared Ticket 18 cost, layout, allocation, and `--why` size-attribution reports.
//!
//! Matches `docs/v0.3-cost-api.md` (`schema_version = 1`) verbatim so `slime-cli`,
//! `slime-db`, and `slime-lsp` emit identical RFC 8259 JSON and human reports for
//! the same source revision with zero duplicate logic.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::abi::{AbiError, AbiType, EnumId, ExportModule, StructId, TargetAbi};
use crate::size_report::{SizeKind, SizeReport};

/// Schema version for Ticket 18 cost, layout, and allocation reports.
pub const COST_REPORT_SCHEMA_VERSION: u32 = 1;

/// Target ABI selector for layout and size inspection (`native` vs `web`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum InspectTarget {
    /// 64-bit LP64 native target (`ptr = 8 B`, `slice = 16 B`, `align = 8 B`).
    Native,
    /// Freestanding `wasm32-unknown-unknown` target (`ptr = 4 B`, `slice = 8 B`, `align = 4 B`).
    Web,
}

impl InspectTarget {
    /// Lowercase canonical target label (`"native"` or `"web"`).
    pub fn as_str(self) -> &'static str {
        match self {
            InspectTarget::Native => "native",
            InspectTarget::Web => "web",
        }
    }

    /// Corresponding [`TargetAbi`] pointer/alignment configuration.
    pub fn target_abi(self) -> TargetAbi {
        match self {
            InspectTarget::Native => TargetAbi::NATIVE64,
            InspectTarget::Web => TargetAbi::WASM32,
        }
    }

    /// Parses `"native"` or `"web"` (case-insensitive).
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "native" | "native64" | "c" => Some(InspectTarget::Native),
            "web" | "wasm" | "wasm32" => Some(InspectTarget::Web),
            _ => None,
        }
    }
}

/// Exported C/WASM ABI summary for a type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportedAbiSummary {
    /// Generated C typedef identifier (e.g., `"Particle"`).
    pub c_type_name: String,
    /// Exported ABI byte size on the selected target.
    pub abi_size_bytes: u32,
    /// Exported ABI byte alignment on the selected target.
    pub abi_align_bytes: u32,
    /// Value parameter transport, excluding explicit references and return slots.
    pub passing_mode: String,
}

/// GPU buffer layout (`std140` or `std430`) summary for a GPU-representable type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuLayoutSummary {
    /// Total GPU buffer byte size.
    pub size_bytes: u32,
    /// Required GPU buffer alignment.
    pub align_bytes: u32,
    /// True iff GPU layout differs from CPU layout (requiring padding or packing).
    pub requires_conversion: bool,
    /// Human-readable explanation of any padding/alignment difference.
    pub note: String,
}

/// Field-by-field layout, SoA column, ABI, and shader binding entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldCostEntry {
    /// Field identifier.
    pub name: String,
    /// Canonical Slime type display string.
    pub slime_ty: String,
    /// Byte offset inside the CPU AoS struct.
    pub cpu_offset: u32,
    /// Field byte size on the selected target.
    pub cpu_size: u32,
    /// Field byte alignment on the selected target.
    pub cpu_align: u32,
    /// Internal padding bytes inserted immediately BEFORE this field.
    pub padding_before: u32,
    /// Zero-based SoA column index if stored in `table<T>`.
    pub soa_column_index: Option<usize>,
    /// SoA element stride in bytes for this column.
    pub soa_column_stride: Option<u32>,
    /// Exported C/WASM representation string (or `"private"`).
    pub exported_repr: String,
    /// Shader-side binding/pruning/conversion status.
    pub shader_status: String,
    /// Observed runtime upload bytes per row (`None` unless backed by a measured runtime trace).
    pub observed_upload_bytes_per_row: Option<u32>,
}

/// Complete layout & data-path report for one named struct or enum (`slime inspect layout`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeLayoutReport {
    /// Always [`COST_REPORT_SCHEMA_VERSION`].
    pub schema_version: u32,
    /// Type identifier.
    pub type_name: String,
    /// `"struct"` or `"enum"`.
    pub kind: String,
    /// Target ABI (`native` or `web`).
    pub target: InspectTarget,
    /// Owning package or module name.
    pub owner_package: String,
    /// Source file path.
    pub source_file: String,
    /// Source byte span `(start, end)`.
    pub source_span: (u32, u32),
    /// Total in-memory size in bytes on `target`.
    pub cpu_size_bytes: u32,
    /// True iff this type occupies zero bytes (`size == 0`, zero heap backing needed).
    pub is_zst: bool,
    /// Required in-memory alignment in bytes on `target`.
    pub cpu_align_bytes: u32,
    /// Total internal + trailing padding bytes in AoS CPU layout.
    pub total_padding_bytes: u32,
    /// Logical SoA row stride across columns if representable in `table<T>`.
    pub soa_row_stride_bytes: Option<u32>,
    /// Exported ABI summary (`None` if private / non-ABI).
    pub exported_abi: Option<ExportedAbiSummary>,
    /// `std140` GPU layout if GPU-representable.
    pub gpu_std140: Option<GpuLayoutSummary>,
    /// `std430` GPU layout if GPU-representable.
    pub gpu_std430: Option<GpuLayoutSummary>,
    /// Ordered fields (or enum tag + payload summary entries).
    pub fields: Vec<FieldCostEntry>,
}

/// One hop in an allocation call chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallHop {
    /// Function name at this hop.
    pub func_name: String,
    /// Owning package name.
    pub package: String,
    /// Source file path.
    pub file: String,
    /// 1-based line number.
    pub line: u32,
    /// 1-based column number.
    pub col: u32,
    /// Byte span `(start, end)`.
    pub span: (u32, u32),
}

/// One shortest-path allocation chain discovered from a function.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AllocationChain {
    /// Root function being queried or violating `@no_alloc`/`@gpu`.
    pub root_fn: String,
    /// True if `root_fn` is annotated `@no_alloc` or `@gpu`.
    pub violates_no_alloc: bool,
    /// Allocation kind (`"Alloc"`, `"TableNew"`, `"TableInsert"`, `"TableReserve"`, `"CleanupAlloc"`, `"IndirectCall"`).
    pub alloc_kind: String,
    /// Ordered shortest call-graph path from `root_fn` to the allocating site.
    pub call_chain: Vec<CallHop>,
    /// Concrete monomorphized generic specialization name if applicable.
    pub generic_specialization: Option<String>,
    /// Actionable bounded/stack alternative suggestion.
    pub suggested_alternative: String,
}

/// Category for copying, borrowing/aliasing, and shared-ownership cost visibility.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OwnershipCostKind {
    /// Value copy exceeding 64 bytes (or aggregate clone).
    LargeCopy,
    /// Zero-copy borrow or slice/column view.
    BorrowView,
    /// Operation guarded by runtime aliasing or handle exclusivity checks.
    RuntimeAliasCheck,
    /// Atomic refcounted `Shared<T>` / `Weak<T>` operation.
    SharedAtomic,
    /// Heap-allocated `Box<dyn Trait>` with dynamic dispatch.
    BoxDyn,
}

impl OwnershipCostKind {
    /// Canonical lowercase label emitted in JSON and human cost reports.
    pub fn as_str(self) -> &'static str {
        match self {
            OwnershipCostKind::LargeCopy => "large_copy",
            OwnershipCostKind::BorrowView => "borrow_view",
            OwnershipCostKind::RuntimeAliasCheck => "runtime_alias_check",
            OwnershipCostKind::SharedAtomic => "shared_atomic",
            OwnershipCostKind::BoxDyn => "box_dyn",
        }
    }
}

/// One copying, aliasing, borrow-view, or shared-ownership cost entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnershipCostEntry {
    /// Enclosing function name.
    pub func_name: String,
    /// Cost category.
    pub kind: OwnershipCostKind,
    /// Specific MIR/language operation label.
    pub op: String,
    /// Conservative estimated copied/affected bytes (`0` for zero-copy views/atomics).
    pub estimated_bytes: Option<u32>,
    /// True if the operation may heap-allocate.
    pub allocates: bool,
    /// True if the operation performs atomic refcount RMW traffic.
    pub atomic: bool,
    /// Short cost explanation.
    pub note: String,
    /// Source file path.
    pub file: String,
    /// 1-based line number.
    pub line: u32,
    /// 1-based column number.
    pub col: u32,
    /// Byte span `(start, end)`.
    pub span: (u32, u32),
}

/// Allocation explanation report (`slime query --explain-allocation` / `slime/explainAllocation`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AllocationReport {
    /// Always [`COST_REPORT_SCHEMA_VERSION`].
    pub schema_version: u32,
    /// Source file path.
    pub source_file: String,
    /// Optional single target function queried (`None` = whole file).
    pub target_fn: Option<String>,
    /// True iff zero allocation sites or unprovable indirect calls are reachable.
    pub allocation_free: bool,
    /// Ordered shortest-path allocation chains.
    pub chains: Vec<AllocationChain>,
    /// Copying, aliasing, borrow-view, and shared-ownership cost entries.
    pub ownership_costs: Vec<OwnershipCostEntry>,
}

/// Deterministic bounded/stack alternative recommendation for an allocation kind.
pub fn suggested_alternative_for(alloc_kind: &str) -> &'static str {
    match alloc_kind {
        "ForeignCall" => {
            "Call the foreign function outside the allocation-free path and pass its result as a value."
        }
        "ProviderCall" => {
            "Read the provider outside the allocation-free path and pass its result as a value."
        }
        "TableInsert" => {
            "Preallocate with table.<T>.with_capacity(N) outside the hot loop and use table.try_insert(val) (returns Result<Id<T>, CapacityError> without growing)."
        }
        "TableNew" | "TableReserve" => {
            "Hoist table allocation into initialization and pass `mut tbl: table<T>` into the hot function."
        }
        "IndirectCall" => {
            "Replace dynamic function pointer / closure parameter with a direct function call or statically specialized generic parameter."
        }
        "CleanupAlloc" => {
            "Avoid allocating inside drop/error cleanup paths; return a fixed-size typed error enum or write into caller-provided storage."
        }
        _ => {
            "Use a stack-allocated fixed array `[T; N]`, caller-provided `mut [T]` scratch slice, or `@copy` value struct."
        }
    }
}

/// High-level shipping byte category separating concerns cleanly (`docs/v0.3-cost-api.md` §4).
///
/// Optional debug sidecars (DWARF `.debug`, WASM source maps) live outside [`ByteCategory`]
/// in [`SizeWhyReport::debug_sidecar_bytes`] so shipping totals never mix debug sidecars.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ByteCategory {
    /// Compiled Slime application functions & rodata.
    Application,
    /// Slime freestanding/native runtime shim (`slime_rt`, bump allocator, trap stub).
    ReleaseRuntime,
    /// Generated host glue (`AppAdapter`, `.mjs` loader, HTML/CSS shell, base64 overhead).
    HostGlue,
    /// Reachable private/local package dependencies (e.g., `order_policy`, `lens_core`).
    PrivateDependency,
    /// Bundled shaders, fonts, or static media assets.
    Asset,
    /// Standardized binary container framing and metadata (WASM header/structural sections, ELF/Mach-O metadata sections).
    ContainerOverhead,
    /// Bytes whose exact attribution could not be proven from linker/section data.
    Unassigned,
}

impl ByteCategory {
    /// All shipping categories in deterministic order.
    pub const ALL: [ByteCategory; 7] = [
        ByteCategory::Application,
        ByteCategory::ReleaseRuntime,
        ByteCategory::HostGlue,
        ByteCategory::PrivateDependency,
        ByteCategory::Asset,
        ByteCategory::ContainerOverhead,
        ByteCategory::Unassigned,
    ];

    /// Lowercase canonical JSON label.
    pub fn as_str(self) -> &'static str {
        match self {
            ByteCategory::Application => "application",
            ByteCategory::ReleaseRuntime => "release_runtime",
            ByteCategory::HostGlue => "host_glue",
            ByteCategory::PrivateDependency => "private_dependency",
            ByteCategory::Asset => "asset",
            ByteCategory::ContainerOverhead => "container_overhead",
            ByteCategory::Unassigned => "unassigned",
        }
    }
}

/// Aggregated shipping byte total for one [`ByteCategory`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CategoryBytes {
    /// Shipping category.
    pub category: ByteCategory,
    /// Exact decimal bytes in this category.
    pub bytes: u64,
}

/// Reachability explanation for why a symbol, package, specialization, capability, or allocator is linked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InclusionReason {
    /// Symbol, package, specialization, capability, or allocator identifier.
    pub subject: String,
    /// Attributed shipping category.
    pub category: ByteCategory,
    /// Linked byte size associated with this subject.
    pub linked_bytes: u64,
    /// Entry root that pulled `subject` into the output (e.g., `@export("slime_app_step")`, `main`).
    pub root_export: String,
    /// Shortest call/import chain from `root_export` to `subject`.
    pub first_path: Vec<String>,
}

/// Controlled relink verification confirming an inclusion hypothesis.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControlledRelinkDelta {
    /// Description of the controlled relink experiment.
    pub hypothesis: String,
    /// Baseline linked raw bytes.
    pub baseline_bytes: u64,
    /// Relinked raw bytes with the subject removed.
    pub without_subject_bytes: u64,
    /// Signed delta (`without_subject_bytes - baseline_bytes`, typically negative).
    pub verified_delta_bytes: i64,
}

/// Complete `--why` byte-attribution report (`slime size <bin> --why` / `slime/explainSize`).
///
/// Hard invariant:
/// `category_totals.iter().map(|c| c.bytes).sum::<u64>() == total_raw_bytes`
/// and `unassigned_bytes == category_totals[ByteCategory::Unassigned]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SizeWhyReport {
    /// Always [`COST_REPORT_SCHEMA_VERSION`].
    pub schema_version: u32,
    /// Artifact display path.
    pub artifact: String,
    /// Target format (`"wasm"`, `"elf"`, or `"html_bundle"`).
    pub target: String,
    /// Build profile (`"release"` or `"dev"`).
    pub profile: String,
    /// Exact shipping artifact byte length on disk (excludes optional debug sidecars).
    pub total_raw_bytes: u64,
    /// Optional gzip-9 transfer size in decimal bytes.
    pub total_gzip_bytes: Option<u64>,
    /// Optional separate debug sidecar bytes (DWARF `.debug`, WASM source maps — excluded from `total_raw_bytes`).
    pub debug_sidecar_bytes: Option<u64>,
    /// Convenience mirror equal to `category_totals[ByteCategory::Unassigned]`.
    pub unassigned_bytes: u64,
    /// Complete non-overlapping partition of `total_raw_bytes` across [`ByteCategory`].
    pub category_totals: Vec<CategoryBytes>,
    /// Reachability paths explaining why symbols/packages/allocators are present.
    pub inclusion_reasons: Vec<InclusionReason>,
    /// Optional controlled relink deltas confirming attribution.
    pub controlled_relink_deltas: Vec<ControlledRelinkDelta>,
}

impl SizeWhyReport {
    /// Verifies the strict shipping byte partition invariant (zero double-counting, zero hidden bytes).
    pub fn verify_invariants(&self) -> Result<(), String> {
        let sum: u64 = self.category_totals.iter().map(|c| c.bytes).sum();
        if sum != self.total_raw_bytes {
            return Err(format!(
                "SizeWhyReport sum mismatch: sum(category_totals)={sum} != total_raw_bytes={}",
                self.total_raw_bytes
            ));
        }
        let un_cat = self
            .category_totals
            .iter()
            .find(|c| c.category == ByteCategory::Unassigned)
            .map(|c| c.bytes)
            .unwrap_or(0);
        if un_cat != self.unassigned_bytes {
            return Err(format!(
                "SizeWhyReport unassigned mirror mismatch: unassigned_bytes={} != category_totals[Unassigned]={un_cat}",
                self.unassigned_bytes
            ));
        }
        Ok(())
    }
}

// An AArch64 homogeneous floating-point aggregate may occupy up to four
// FP registers. Only f64 can exceed 16 bytes while satisfying that bound.
fn homogeneous_doubles(module: &ExportModule, ty: &AbiType) -> Option<usize> {
    match ty {
        AbiType::F64 => Some(1),
        AbiType::Array(elem, len) => homogeneous_doubles(module, elem)?.checked_mul(*len),
        AbiType::Tuple(fields) => fields.iter().try_fold(0usize, |n, elem| {
            n.checked_add(homogeneous_doubles(module, elem)?)
        }),
        AbiType::Struct(id) => module.structs.get(id.0)?.fields.iter().try_fold(0usize, |n, f| {
            n.checked_add(homogeneous_doubles(module, &f.ty)?)
        }),
        _ => None,
    }
}

fn aggregate_passing(
    module: &ExportModule,
    ty: &AbiType,
    target: InspectTarget,
    size: u32,
) -> &'static str {
    match target {
        InspectTarget::Web if size > slime_mir::WASM_DIRECT_AGGREGATE_BYTES => "indirect_wasm_ptr",
        InspectTarget::Web => "by_value",
        InspectTarget::Native if size <= 16 => "by_value",
        InspectTarget::Native if cfg!(target_arch = "aarch64") => {
            if matches!(homogeneous_doubles(module, ty), Some(3 | 4)) {
                "by_value"
            } else {
                "aapcs64_indirect"
            }
        }
        InspectTarget::Native => "sysv_byval_ptr",
    }
}

/// Builds a [`TypeLayoutReport`] for an [`ExportModule`] struct, verifying CPU layout,
/// padding, SoA column stride, exported ABI, and GPU `std140`/`std430` conversions.
pub fn build_struct_layout_report(
    module: &ExportModule,
    struct_id: StructId,
    target: InspectTarget,
    owner_package: &str,
    source_file: &str,
    source_span: (u32, u32),
    active_shader_fields: Option<&BTreeMap<String, String>>,
) -> Result<TypeLayoutReport, AbiError> {
    let s = module
        .structs
        .get(struct_id.0)
        .ok_or(AbiError::UnknownTypeId {
            kind: "struct",
            id: struct_id.0,
        })?;
    let target_abi = target.target_abi();
    let ty = AbiType::Struct(struct_id);
    let layout = module.layout_of(&ty, target_abi)?;

    let mut fields = Vec::with_capacity(s.fields.len());
    let mut prev_end = 0u32;
    let mut internal_pad = 0u32;
    let mut soa_row_stride = 0u32;
    let mut soa_ok = true;

    for (idx, (field, fl)) in s.fields.iter().zip(layout.fields.iter()).enumerate() {
        let f_off = fl.offset as u32;
        let f_size = fl.size as u32;
        let f_align = fl.align as u32;
        let pad_before = f_off.saturating_sub(prev_end);
        internal_pad = internal_pad.saturating_add(pad_before);
        prev_end = f_off.saturating_add(f_size);

        let col_stride = match &field.ty {
            AbiType::Slice { .. } | AbiType::Str => {
                soa_ok = false;
                None
            }
            _ => {
                soa_row_stride = soa_row_stride.saturating_add(f_size);
                Some(f_size)
            }
        };

        let exported_repr = describe_abi_repr(module, &field.ty, target_abi)?;
        let shader_status = describe_field_shader_status(
            module,
            &field.name,
            &field.ty,
            active_shader_fields,
        );

        fields.push(FieldCostEntry {
            name: field.name.clone(),
            slime_ty: describe_slime_ty(module, &field.ty),
            cpu_offset: f_off,
            cpu_size: f_size,
            cpu_align: f_align,
            padding_before: pad_before,
            soa_column_index: col_stride.map(|_| idx),
            soa_column_stride: col_stride,
            exported_repr,
            shader_status,
            observed_upload_bytes_per_row: None,
        });
    }

    let cpu_size = layout.size as u32;
    let cpu_align = layout.align as u32;
    let trailing_pad = cpu_size.saturating_sub(prev_end);
    let total_padding_bytes = internal_pad.saturating_add(trailing_pad);

    let passing_mode = aggregate_passing(module, &ty, target, cpu_size);

    let gpu_std140 = compute_abi_struct_gpu_summary(module, struct_id, true, cpu_size, cpu_align);
    let gpu_std430 = compute_abi_struct_gpu_summary(module, struct_id, false, cpu_size, cpu_align);

    Ok(TypeLayoutReport {
        schema_version: COST_REPORT_SCHEMA_VERSION,
        type_name: s.name.clone(),
        kind: "struct".to_string(),
        target,
        owner_package: owner_package.to_string(),
        source_file: source_file.to_string(),
        source_span,
        cpu_size_bytes: cpu_size,
        is_zst: cpu_size == 0,
        cpu_align_bytes: cpu_align,
        total_padding_bytes,
        soa_row_stride_bytes: if soa_ok { Some(soa_row_stride) } else { None },
        exported_abi: Some(ExportedAbiSummary {
            c_type_name: s.name.clone(),
            abi_size_bytes: cpu_size,
            abi_align_bytes: cpu_align,
            passing_mode: passing_mode.to_string(),
        }),
        gpu_std140,
        gpu_std430,
        fields,
    })
}

/// Builds a [`TypeLayoutReport`] for an [`ExportModule`] enum (unit or tagged union).
pub fn build_enum_layout_report(
    module: &ExportModule,
    enum_id: EnumId,
    target: InspectTarget,
    owner_package: &str,
    source_file: &str,
    source_span: (u32, u32),
) -> Result<TypeLayoutReport, AbiError> {
    let e = module
        .enums
        .get(enum_id.0)
        .ok_or(AbiError::UnknownTypeId {
            kind: "enum",
            id: enum_id.0,
        })?;
    let target_abi = target.target_abi();
    let layout = module.layout_of(&AbiType::Enum(enum_id), target_abi)?;
    let cpu_size = layout.size as u32;
    let cpu_align = layout.align as u32;

    let mut fields = Vec::new();
    let mut data_bytes = 4u32;
    fields.push(FieldCostEntry {
        name: "tag".to_string(),
        slime_ty: "i32".to_string(),
        cpu_offset: 0,
        cpu_size: 4,
        cpu_align: 4,
        padding_before: 0,
        soa_column_index: None,
        soa_column_stride: None,
        exported_repr: "int32_t (4 B)".to_string(),
        shader_status: "non-GPU (enum)".to_string(),
        observed_upload_bytes_per_row: None,
    });
    if !e.is_unit_only() {
        let mut max_payload_size = 0u32;
        let mut max_payload_align = 1u32;
        for v in &e.variants {
            if let Some(p) = &v.payload {
                let pl = module.layout_of(p, target_abi)?;
                max_payload_size = max_payload_size.max(pl.size as u32);
                max_payload_align = max_payload_align.max(pl.align as u32);
            }
        }
        let payload_off = align_up_u32(4, max_payload_align);
        let pad_before = payload_off.saturating_sub(4);
        data_bytes = 4u32.saturating_add(max_payload_size);
        fields.push(FieldCostEntry {
            name: "payload".to_string(),
            slime_ty: format!("union<{}>", e.name),
            cpu_offset: payload_off,
            cpu_size: max_payload_size,
            cpu_align: max_payload_align,
            padding_before: pad_before,
            soa_column_index: None,
            soa_column_stride: None,
            exported_repr: format!("union ({max_payload_size} B, align {max_payload_align})"),
            shader_status: "non-GPU (tagged union)".to_string(),
            observed_upload_bytes_per_row: None,
        });
    }
    let total_padding_bytes = cpu_size.saturating_sub(data_bytes);
    let passing_mode = if e.is_unit_only() {
        "scalar"
    } else {
        aggregate_passing(module, &AbiType::Enum(enum_id), target, cpu_size)
    };

    Ok(TypeLayoutReport {
        schema_version: COST_REPORT_SCHEMA_VERSION,
        type_name: e.name.clone(),
        kind: "enum".to_string(),
        target,
        owner_package: owner_package.to_string(),
        source_file: source_file.to_string(),
        source_span,
        cpu_size_bytes: cpu_size,
        is_zst: cpu_size == 0,
        cpu_align_bytes: cpu_align,
        total_padding_bytes,
        soa_row_stride_bytes: None,
        exported_abi: Some(ExportedAbiSummary {
            c_type_name: e.name.clone(),
            abi_size_bytes: cpu_size,
            abi_align_bytes: cpu_align,
            passing_mode: passing_mode.to_string(),
        }),
        gpu_std140: None,
        gpu_std430: None,
        fields,
    })
}

/// Builds a [`SizeWhyReport`] from a parsed [`SizeReport`] (WASM, ELF or Mach-O) guaranteeing
/// exact shipping byte partitioning (`sum(category_totals) == total_raw_bytes`).
pub fn build_size_why_report(
    report: &SizeReport,
    profile: &str,
    debug_sidecar_bytes: Option<u64>,
    inclusion_reasons: Vec<InclusionReason>,
    controlled_relink_deltas: Vec<ControlledRelinkDelta>,
    symbol_categories: &BTreeMap<String, ByteCategory>,
) -> SizeWhyReport {
    let mut totals: BTreeMap<ByteCategory, u64> = ByteCategory::ALL
        .iter()
        .map(|&c| (c, 0u64))
        .collect();
    let mut accounted = 0u64;

    if !report.functions.is_empty() {
        let mut attributed = BTreeMap::<&str, u64>::new();
        for f in &report.functions {
            *attributed.entry(&f.section).or_default() += f.bytes;
            let cat = classify_symbol(&f.name, symbol_categories);
            if let Some(slot) = totals.get_mut(&cat) {
                *slot = slot.saturating_add(f.bytes);
            }
            accounted = accounted.saturating_add(f.bytes);
        }
        // Only charge section bytes not already owned by attributed symbols so
        // `-ffunction-sections` ELF objects (`.text.*`) and WASM `code` are never double-counted.
        for s in &report.sections {
            let remaining = attributed.entry(&s.name).or_default();
            let had_symbol = *remaining > 0;
            let used = (*remaining).min(s.bytes);
            *remaining -= used;
            let leftover = s.bytes - used;
            if leftover == 0 {
                continue;
            }
            let cat = if report.kind == SizeKind::Wasm && s.name == "code" {
                ByteCategory::ContainerOverhead
            } else if had_symbol {
                ByteCategory::Unassigned
            } else {
                classify_section(&s.name, symbol_categories)
            };
            if let Some(slot) = totals.get_mut(&cat) {
                *slot = slot.saturating_add(leftover);
            }
            accounted = accounted.saturating_add(leftover);
        }
    } else {
        for s in &report.sections {
            let cat = classify_section(&s.name, symbol_categories);
            if let Some(slot) = totals.get_mut(&cat) {
                *slot = slot.saturating_add(s.bytes);
            }
            accounted = accounted.saturating_add(s.bytes);
        }
    }

    // Attribute the exact 8-byte `\0asm` + version header only when sections partition the file.
    let sections_sum = report
        .sections
        .iter()
        .try_fold(0u64, |acc, s| acc.checked_add(s.bytes));
    if report.kind == SizeKind::Wasm
        && sections_sum.and_then(|n| n.checked_add(8)) == Some(report.raw_bytes)
        && accounted.checked_add(8) == Some(report.raw_bytes)
    {
        if let Some(slot) = totals.get_mut(&ByteCategory::ContainerOverhead) {
            *slot = slot.saturating_add(8);
        }
        accounted += 8;
    }

    // Reconcile any remaining unparsed header/padding/gap bytes into Unassigned (never double-count).
    if accounted <= report.raw_bytes {
        let rem = report.raw_bytes - accounted;
        if let Some(slot) = totals.get_mut(&ByteCategory::Unassigned) {
            *slot = slot.saturating_add(rem);
        }
    } else {
        // ELF virtual/unallocated sections (e.g. `.bss`) or malformed synthetic reports can exceed
        // file bytes on disk; trim back to exact `raw_bytes`.
        let mut excess = accounted - report.raw_bytes;
        for cat in [
            ByteCategory::Unassigned,
            ByteCategory::ContainerOverhead,
            ByteCategory::HostGlue,
            ByteCategory::ReleaseRuntime,
            ByteCategory::PrivateDependency,
            ByteCategory::Asset,
            ByteCategory::Application,
        ] {
            if excess == 0 {
                break;
            }
            if let Some(slot) = totals.get_mut(&cat) {
                let take = (*slot).min(excess);
                *slot -= take;
                excess -= take;
            }
        }
    }

    let unassigned_bytes = totals.get(&ByteCategory::Unassigned).copied().unwrap_or(0);
    let category_totals = ByteCategory::ALL
        .iter()
        .map(|&category| CategoryBytes {
            category,
            bytes: totals.get(&category).copied().unwrap_or(0),
        })
        .collect();

    let target = report.kind.as_str();

    SizeWhyReport {
        schema_version: COST_REPORT_SCHEMA_VERSION,
        artifact: report.artifact.clone(),
        target: target.to_string(),
        profile: profile.to_string(),
        total_raw_bytes: report.raw_bytes,
        total_gzip_bytes: report.gzip_bytes,
        debug_sidecar_bytes,
        unassigned_bytes,
        category_totals,
        inclusion_reasons,
        controlled_relink_deltas,
    }
}

/// Builds a non-double-counted [`SizeWhyReport`] for a single-file HTML web bundle.
///
/// Rejects inputs where component bytes exceed `total_html_bytes` (catching embedded-WASM
/// double-counting loudly!).
#[allow(clippy::too_many_arguments)]
pub fn build_html_bundle_why_report(
    artifact: impl Into<String>,
    profile: &str,
    total_html_bytes: u64,
    total_gzip_bytes: Option<u64>,
    raw_wasm_bytes: u64,
    base64_expansion_bytes: u64,
    js_runtime_bytes: u64,
    shader_and_asset_bytes: u64,
    html_css_shell_bytes: u64,
    debug_sidecar_bytes: Option<u64>,
    inclusion_reasons: Vec<InclusionReason>,
) -> Result<SizeWhyReport, String> {
    let host_glue = base64_expansion_bytes
        .saturating_add(js_runtime_bytes)
        .saturating_add(html_css_shell_bytes);
    let accounted = raw_wasm_bytes
        .saturating_add(host_glue)
        .saturating_add(shader_and_asset_bytes);
    if accounted > total_html_bytes {
        return Err(format!(
            "HTML bundle double-count detected: components sum to {accounted} B > total_html_bytes {total_html_bytes} B"
        ));
    }
    let unassigned_bytes = total_html_bytes - accounted;
    let category_totals = vec![
        CategoryBytes {
            category: ByteCategory::Application,
            bytes: raw_wasm_bytes,
        },
        CategoryBytes {
            category: ByteCategory::ReleaseRuntime,
            bytes: 0,
        },
        CategoryBytes {
            category: ByteCategory::HostGlue,
            bytes: host_glue,
        },
        CategoryBytes {
            category: ByteCategory::PrivateDependency,
            bytes: 0,
        },
        CategoryBytes {
            category: ByteCategory::Asset,
            bytes: shader_and_asset_bytes,
        },
        CategoryBytes {
            category: ByteCategory::ContainerOverhead,
            bytes: 0,
        },
        CategoryBytes {
            category: ByteCategory::Unassigned,
            bytes: unassigned_bytes,
        },
    ];
    Ok(SizeWhyReport {
        schema_version: COST_REPORT_SCHEMA_VERSION,
        artifact: artifact.into(),
        target: "html_bundle".to_string(),
        profile: profile.to_string(),
        total_raw_bytes: total_html_bytes,
        total_gzip_bytes,
        debug_sidecar_bytes,
        unassigned_bytes,
        category_totals,
        inclusion_reasons,
        controlled_relink_deltas: Vec::new(),
    })
}

/// Formats a human-readable [`TypeLayoutReport`] table.
pub fn format_type_layout_human(r: &TypeLayoutReport) -> String {
    let mut out = String::with_capacity(512);
    let _ = writeln!(
        out,
        "Type Layout: {} ({}, target={}, package={})",
        r.type_name,
        r.kind,
        r.target.as_str(),
        r.owner_package
    );
    let _ = writeln!(
        out,
        "  CPU size: {} B | align: {} B | padding: {} B",
        r.cpu_size_bytes, r.cpu_align_bytes, r.total_padding_bytes
    );
    if r.is_zst {
        let _ = writeln!(out, "  Zero-sized layout (ZST): 0 B, zero backing allocation");
    }
    if let Some(stride) = r.soa_row_stride_bytes {
        let _ = writeln!(out, "  SoA row stride: {stride} B");
    }
    if let Some(abi) = &r.exported_abi {
        let _ = writeln!(
            out,
            "  Exported ABI: {} ({} B, align {}, mode={})",
            abi.c_type_name, abi.abi_size_bytes, abi.abi_align_bytes, abi.passing_mode
        );
    }
    if let Some(g) = &r.gpu_std140 {
        let _ = writeln!(
            out,
            "  GPU std140: {} B (align {}, convert={}) — {}",
            g.size_bytes, g.align_bytes, g.requires_conversion, g.note
        );
    }
    if let Some(g) = &r.gpu_std430 {
        let _ = writeln!(
            out,
            "  GPU std430: {} B (align {}, convert={}) — {}",
            g.size_bytes, g.align_bytes, g.requires_conversion, g.note
        );
    }
    let _ = writeln!(out, "\nFields:");
    for f in &r.fields {
        let soa = match (f.soa_column_index, f.soa_column_stride) {
            (Some(i), Some(st)) => format!("col[{i}] {st}B"),
            _ => "none".to_string(),
        };
        let _ = writeln!(
            out,
            "  {:<18} {:<16} off={:<4} size={:<4} align={:<3} pad={:<3} soa={:<12} abi={} | shader={}",
            f.name,
            f.slime_ty,
            f.cpu_offset,
            f.cpu_size,
            f.cpu_align,
            f.padding_before,
            soa,
            f.exported_repr,
            f.shader_status
        );
    }
    out
}

/// Formats a [`TypeLayoutReport`] as strictly escaped RFC 8259 JSON.
pub fn format_type_layout_json(r: &TypeLayoutReport) -> String {
    let mut out = String::with_capacity(1024);
    let _ = write!(
        out,
        "{{\"schema_version\":{},\"type_name\":\"{}\",\"kind\":\"{}\",\"target\":\"{}\",\"owner_package\":\"{}\",\"source_file\":\"{}\",\"source_span\":[{},{}],\"cpu_size_bytes\":{},\"is_zst\":{},\"cpu_align_bytes\":{},\"total_padding_bytes\":{},\"soa_row_stride_bytes\":",
        r.schema_version,
        json_escape(&r.type_name),
        json_escape(&r.kind),
        r.target.as_str(),
        json_escape(&r.owner_package),
        json_escape(&r.source_file),
        r.source_span.0,
        r.source_span.1,
        r.cpu_size_bytes,
        r.is_zst,
        r.cpu_align_bytes,
        r.total_padding_bytes,
    );
    write_opt_u32(&mut out, r.soa_row_stride_bytes);
    out.push_str(",\"exported_abi\":");
    match &r.exported_abi {
        Some(a) => {
            let _ = write!(
                out,
                "{{\"c_type_name\":\"{}\",\"abi_size_bytes\":{},\"abi_align_bytes\":{},\"passing_mode\":\"{}\"}}",
                json_escape(&a.c_type_name),
                a.abi_size_bytes,
                a.abi_align_bytes,
                json_escape(&a.passing_mode)
            );
        }
        None => out.push_str("null"),
    }
    out.push_str(",\"gpu_std140\":");
    write_opt_gpu_summary(&mut out, r.gpu_std140.as_ref());
    out.push_str(",\"gpu_std430\":");
    write_opt_gpu_summary(&mut out, r.gpu_std430.as_ref());
    out.push_str(",\"fields\":[");
    for (i, f) in r.fields.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            "{{\"name\":\"{}\",\"slime_ty\":\"{}\",\"cpu_offset\":{},\"cpu_size\":{},\"cpu_align\":{},\"padding_before\":{},\"soa_column_index\":",
            json_escape(&f.name),
            json_escape(&f.slime_ty),
            f.cpu_offset,
            f.cpu_size,
            f.cpu_align,
            f.padding_before,
        );
        match f.soa_column_index {
            Some(idx) => {
                let _ = write!(out, "{idx}");
            }
            None => out.push_str("null"),
        }
        out.push_str(",\"soa_column_stride\":");
        write_opt_u32(&mut out, f.soa_column_stride);
        let _ = write!(
            out,
            ",\"exported_repr\":\"{}\",\"shader_status\":\"{}\",\"observed_upload_bytes_per_row\":",
            json_escape(&f.exported_repr),
            json_escape(&f.shader_status),
        );
        write_opt_u32(&mut out, f.observed_upload_bytes_per_row);
        out.push('}');
    }
    out.push_str("]}");
    out
}

/// Formats a human-readable [`AllocationReport`].
pub fn format_allocation_report_human(r: &AllocationReport) -> String {
    let mut out = String::with_capacity(512);
    let scope = r.target_fn.as_deref().unwrap_or("<module>");
    let _ = writeln!(
        out,
        "Allocation Analysis: {} ({}) — allocation_free={}",
        r.source_file, scope, r.allocation_free
    );
    if r.chains.is_empty() {
        let _ = writeln!(out, "  No heap allocations or unprovable indirect calls reachable.");
    }
    for c in &r.chains {
        let tag = if c.violates_no_alloc { "VIOLATION" } else { "ALLOC" };
        let path: Vec<String> = c
            .call_chain
            .iter()
            .map(|h| format!("{} ({}:{}:{})", h.func_name, h.file, h.line, h.col))
            .collect();
        let _ = writeln!(
            out,
            "  [{tag}] {} -> {} via {}",
            c.root_fn,
            c.alloc_kind,
            path.join(" -> ")
        );
        if let Some(spec) = &c.generic_specialization {
            let _ = writeln!(out, "    specialization: {spec}");
        }
        let _ = writeln!(out, "    suggestion: {}", c.suggested_alternative);
    }
    if !r.ownership_costs.is_empty() {
        let _ = writeln!(out, "Ownership / copy / alias costs:");
        for oc in &r.ownership_costs {
            let bytes = oc
                .estimated_bytes
                .map_or_else(|| "dynamic".to_string(), |b| format!("{b} B"));
            let _ = writeln!(
                out,
                "  [{}] {}::{} ({}, alloc={}, atomic={}) at {}:{}:{} — {}",
                oc.kind.as_str(),
                oc.func_name,
                oc.op,
                bytes,
                oc.allocates,
                oc.atomic,
                oc.file,
                oc.line,
                oc.col,
                oc.note
            );
        }
    }
    out
}

/// Formats an [`AllocationReport`] as strictly escaped RFC 8259 JSON.
pub fn format_allocation_report_json(r: &AllocationReport) -> String {
    let mut out = String::with_capacity(1024);
    let _ = write!(
        out,
        "{{\"schema_version\":{},\"source_file\":\"{}\",\"target_fn\":",
        r.schema_version,
        json_escape(&r.source_file),
    );
    match &r.target_fn {
        Some(f) => {
            let _ = write!(out, "\"{}\"", json_escape(f));
        }
        None => out.push_str("null"),
    }
    let _ = write!(out, ",\"allocation_free\":{},\"chains\":[", r.allocation_free);
    for (i, c) in r.chains.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            "{{\"root_fn\":\"{}\",\"violates_no_alloc\":{},\"alloc_kind\":\"{}\",\"call_chain\":[",
            json_escape(&c.root_fn),
            c.violates_no_alloc,
            json_escape(&c.alloc_kind),
        );
        for (j, h) in c.call_chain.iter().enumerate() {
            if j > 0 {
                out.push(',');
            }
            let _ = write!(
                out,
                "{{\"func_name\":\"{}\",\"package\":\"{}\",\"file\":\"{}\",\"line\":{},\"col\":{},\"span\":[{},{}]}}",
                json_escape(&h.func_name),
                json_escape(&h.package),
                json_escape(&h.file),
                h.line,
                h.col,
                h.span.0,
                h.span.1,
            );
        }
        out.push_str("],\"generic_specialization\":");
        match &c.generic_specialization {
            Some(s) => {
                let _ = write!(out, "\"{}\"", json_escape(s));
            }
            None => out.push_str("null"),
        }
        let _ = write!(
            out,
            ",\"suggested_alternative\":\"{}\"}}",
            json_escape(&c.suggested_alternative)
        );
    }
    out.push_str("],\"ownership_costs\":[");
    for (i, oc) in r.ownership_costs.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            "{{\"func_name\":\"{}\",\"kind\":\"{}\",\"op\":\"{}\",\"estimated_bytes\":",
            json_escape(&oc.func_name),
            oc.kind.as_str(),
            json_escape(&oc.op),
        );
        write_opt_u32(&mut out, oc.estimated_bytes);
        let _ = write!(
            out,
            ",\"allocates\":{},\"atomic\":{},\"note\":\"{}\",\"file\":\"{}\",\"line\":{},\"col\":{},\"span\":[{},{}]}}",
            oc.allocates,
            oc.atomic,
            json_escape(&oc.note),
            json_escape(&oc.file),
            oc.line,
            oc.col,
            oc.span.0,
            oc.span.1,
        );
    }
    out.push_str("]}");
    out
}

/// Formats a human-readable [`SizeWhyReport`].
pub fn format_size_why_human(r: &SizeWhyReport) -> String {
    let mut out = String::with_capacity(512);
    let _ = writeln!(
        out,
        "Size Attribution (--why): {} ({}, profile={})",
        r.artifact, r.target, r.profile
    );
    let _ = writeln!(
        out,
        "  Total shipping raw: {} B ({:.2} KiB)",
        r.total_raw_bytes,
        r.total_raw_bytes as f64 / 1024.0
    );
    if let Some(gz) = r.total_gzip_bytes {
        let _ = writeln!(
            out,
            "  Total gzip:         {} B ({:.2} KiB)",
            gz,
            gz as f64 / 1024.0
        );
    }
    if let Some(dbg) = r.debug_sidecar_bytes {
        let _ = writeln!(out, "  Debug sidecar:      {} B (excluded from shipping total)", dbg);
    }
    let _ = writeln!(out, "\nCategories:");
    for c in &r.category_totals {
        let pct = (c.bytes as f64 / r.total_raw_bytes.max(1) as f64) * 100.0;
        let _ = writeln!(
            out,
            "  {:<20} {:>9} B ({:>5.1}%)",
            c.category.as_str(),
            c.bytes,
            pct
        );
    }
    if !r.inclusion_reasons.is_empty() {
        let _ = writeln!(out, "\nInclusion paths:");
        for inc in &r.inclusion_reasons {
            let _ = writeln!(
                out,
                "  {:<26} {:>8} B [{}] <- {} ({})",
                inc.subject,
                inc.linked_bytes,
                inc.category.as_str(),
                inc.root_export,
                inc.first_path.join(" -> ")
            );
        }
    }
    if !r.controlled_relink_deltas.is_empty() {
        let _ = writeln!(out, "\nControlled relink confirmations:");
        for d in &r.controlled_relink_deltas {
            let _ = writeln!(
                out,
                "  {}: {} B -> {} B ({:+} B)",
                d.hypothesis, d.baseline_bytes, d.without_subject_bytes, d.verified_delta_bytes
            );
        }
    }
    out
}

/// Formats a [`SizeWhyReport`] as strictly escaped RFC 8259 JSON.
pub fn format_size_why_json(r: &SizeWhyReport) -> String {
    let mut out = String::with_capacity(1024);
    let _ = write!(
        out,
        "{{\"schema_version\":{},\"artifact\":\"{}\",\"target\":\"{}\",\"profile\":\"{}\",\"total_raw_bytes\":{},\"total_gzip_bytes\":",
        r.schema_version,
        json_escape(&r.artifact),
        json_escape(&r.target),
        json_escape(&r.profile),
        r.total_raw_bytes,
    );
    write_opt_u64(&mut out, r.total_gzip_bytes);
    out.push_str(",\"debug_sidecar_bytes\":");
    write_opt_u64(&mut out, r.debug_sidecar_bytes);
    let _ = write!(out, ",\"unassigned_bytes\":{},\"category_totals\":[", r.unassigned_bytes);
    for (i, c) in r.category_totals.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            "{{\"category\":\"{}\",\"bytes\":{}}}",
            c.category.as_str(),
            c.bytes
        );
    }
    out.push_str("],\"inclusion_reasons\":[");
    for (i, inc) in r.inclusion_reasons.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            "{{\"subject\":\"{}\",\"category\":\"{}\",\"linked_bytes\":{},\"root_export\":\"{}\",\"first_path\":[",
            json_escape(&inc.subject),
            inc.category.as_str(),
            inc.linked_bytes,
            json_escape(&inc.root_export),
        );
        for (j, hop) in inc.first_path.iter().enumerate() {
            if j > 0 {
                out.push(',');
            }
            let _ = write!(out, "\"{}\"", json_escape(hop));
        }
        out.push_str("]}");
    }
    out.push_str("],\"controlled_relink_deltas\":[");
    for (i, d) in r.controlled_relink_deltas.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            "{{\"hypothesis\":\"{}\",\"baseline_bytes\":{},\"without_subject_bytes\":{},\"verified_delta_bytes\":{}}}",
            json_escape(&d.hypothesis),
            d.baseline_bytes,
            d.without_subject_bytes,
            d.verified_delta_bytes,
        );
    }
    out.push_str("]}");
    out
}

fn classify_symbol(name: &str, overrides: &BTreeMap<String, ByteCategory>) -> ByteCategory {
    if let Some(&cat) = overrides.get(name) {
        return cat;
    }
    if name.starts_with("__slime_") || name.starts_with("slime_rt_") || name == "memset" || name == "memcpy" {
        return ByteCategory::ReleaseRuntime;
    }
    if name.starts_with("slime_app_") {
        return ByteCategory::HostGlue;
    }
    if name.starts_with("func[") {
        return ByteCategory::Unassigned;
    }
    if name.contains("__") {
        return ByteCategory::PrivateDependency;
    }
    ByteCategory::Application
}

pub(crate) fn is_container_section(name: &str) -> bool {
    matches!(
        name,
        // Standard WebAssembly structural/metadata sections.
        "type"
            | "import"
            | "function"
            | "table"
            | "memory"
            | "global"
            | "export"
            | "start"
            | "element"
            | "datacount"
            | "tag"
            // Standard ELF metadata, symbol, dynamic-link, and unwind sections.
            | ".shstrtab"
            | ".strtab"
            | ".symtab"
            | ".dynsym"
            | ".dynstr"
            | ".hash"
            | ".gnu.hash"
            | ".gnu.version"
            | ".gnu.version_r"
            | ".gnu.version_d"
            | ".eh_frame"
            | ".eh_frame_hdr"
            | ".comment"
            | ".interp"
            | ".dynamic"
            | ".got"
            | ".got.plt"
            | ".plt"
            | ".plt.got"
            | ".plt.sec"
            | ".init_array"
            | ".fini_array"
            | ".ctors"
            | ".dtors"
            | ".ARM.exidx"
            | ".ARM.extab"
            | ".sframe"
            // Standard Mach-O unwind, stub, GOT, and linker metadata sections.
            | "__LD,__compact_unwind"
            | "__TEXT,__unwind_info"
            | "__TEXT,__eh_frame"
            | "__TEXT,__stubs"
            | "__TEXT,__stub_helper"
            | "__DATA,__got"
            | "__DATA_CONST,__got"
            | "__DATA,__la_symbol_ptr"
            | "__DATA,__nl_symbol_ptr"
            | "__DATA_CONST,__mod_init_func"
            | "__DATA,__mod_init_func"
            | "__LLVM,__bitcode"
            | "__LLVM,__cmdline"
            | "__macho_header"
            | "__macho_relocs"
            | "__macho_symtab"
            | "__macho_strtab"
            | "__macho_linkedit"
            | "__macho_align_pad"
            // Standard COFF and archive container/metadata sections.
            | "__coff_header"
            | "__coff_relocs"
            | "__coff_symtab"
            | "__coff_strtab"
            | "__coff_align_pad"
            | "__ar_header"
            | "__ar_symtab"
            | "__ar_strtab"
            | "__ar_pad"
            | ".drectve"
            | ".pdata"
            | ".xdata"
            | ".sxdata"
            | ".chks64"
            | ".voltbl"
            | ".00cfg"
            | ".gfids$y"
            | ".giats$y"
            | ".gljmp$y"
            | ".retplne"
            | ".reloc"
            | ".buildid"
    ) || name.starts_with(".rela.")
        || name.starts_with(".rel.")
        || name.starts_with(".note")
        || name.starts_with(".debug$")
        || name.starts_with(".CRT$")
        || name == ".gnu.build-id"
        || name == ".llvm_addrsig"
}

fn classify_section(name: &str, overrides: &BTreeMap<String, ByteCategory>) -> ByteCategory {
    if let Some(&cat) = overrides.get(name) {
        return cat;
    }
    if name == "custom:slime.musl.license" {
        return ByteCategory::PrivateDependency;
    }
    if is_container_section(name) {
        return ByteCategory::ContainerOverhead;
    }
    if matches!(
        name,
        ".text"
            | "__TEXT,__text"
            | "code"
            | ".rodata"
            | ".rdata"
            | "data"
            | ".data"
            | "__TEXT,__const"
            | "__TEXT,__cstring"
            | "__TEXT,__literal4"
            | "__TEXT,__literal8"
            | "__TEXT,__literal16"
            | "__DATA,__data"
            | "__DATA,__const"
            | "__DATA_CONST,__const"
    ) || name.starts_with(".text.")
        || name.starts_with(".text$")
        || name.starts_with(".rodata.")
        || name.starts_with(".rdata$")
        || name.starts_with(".data.")
        || name.starts_with(".data$")
    {
        return ByteCategory::Application;
    }
    ByteCategory::Unassigned
}

fn describe_slime_ty(module: &ExportModule, ty: &AbiType) -> String {
    match ty {
        AbiType::Void => "()".to_string(),
        AbiType::Bool => "bool".to_string(),
        AbiType::I8 => "i8".to_string(),
        AbiType::U8 => "u8".to_string(),
        AbiType::I16 => "i16".to_string(),
        AbiType::U16 => "u16".to_string(),
        AbiType::I32 => "i32".to_string(),
        AbiType::U32 => "u32".to_string(),
        AbiType::I64 => "i64".to_string(),
        AbiType::U64 => "u64".to_string(),
        AbiType::Isize => "isize".to_string(),
        AbiType::Usize => "usize".to_string(),
        AbiType::F32 => "f32".to_string(),
        AbiType::F64 => "f64".to_string(),
        AbiType::Vec2 => "vec2".to_string(),
        AbiType::Vec3 => "vec3".to_string(),
        AbiType::Vec4 => "vec4".to_string(),
        AbiType::Mat4 => "mat4".to_string(),
        AbiType::Str => "str".to_string(),
        AbiType::Slice { elem, mutable } => {
            if *mutable {
                format!("mut [{}]", describe_slime_ty(module, elem))
            } else {
                format!("[{}]", describe_slime_ty(module, elem))
            }
        }
        AbiType::Struct(id) => module
            .structs
            .get(id.0)
            .map(|s| s.name.clone())
            .unwrap_or_else(|| format!("Struct#{}", id.0)),
        AbiType::Enum(id) => module
            .enums
            .get(id.0)
            .map(|e| e.name.clone())
            .unwrap_or_else(|| format!("Enum#{}", id.0)),
        AbiType::Array(elem, len) => format!("[{}; {len}]", describe_slime_ty(module, elem)),
        AbiType::Tuple(elems) => {
            let parts: Vec<String> = elems.iter().map(|e| describe_slime_ty(module, e)).collect();
            format!("({})", parts.join(", "))
        }
        AbiType::Option(inner) => format!("Option<{}>", describe_slime_ty(module, inner)),
        AbiType::Result { ok, err } => format!(
            "Result<{}, {}>",
            describe_slime_ty(module, ok),
            describe_slime_ty(module, err)
        ),
        AbiType::Handle(id) => module
            .handles
            .get(id.0)
            .map(|h| h.name.clone())
            .unwrap_or_else(|| format!("Handle#{}", id.0)),
        AbiType::Callback { params, ret, .. } => {
            let ps: Vec<String> = params.iter().map(|p| describe_slime_ty(module, p)).collect();
            format!("fn({}) -> {}", ps.join(", "), describe_slime_ty(module, ret))
        }
        AbiType::AsyncCompletion { result } => {
            format!("AsyncCompletion<{}>", describe_slime_ty(module, result))
        }
        AbiType::CallerBuffer => "CallerBuffer".to_string(),
        AbiType::OwnedBuffer => "OwnedBuffer".to_string(),
        AbiType::AbiError => "AbiError".to_string(),
    }
}

fn describe_abi_repr(
    module: &ExportModule,
    ty: &AbiType,
    target: TargetAbi,
) -> Result<String, AbiError> {
    let l = module.layout_of(ty, target)?;
    let label = match ty {
        AbiType::Slice { .. } => format!("Slime{}", module.mangle_type_name(ty)),
        AbiType::Str => "SlimeStr".to_string(),
        AbiType::Vec2 => "SlimeVec2".to_string(),
        AbiType::Vec3 => "SlimeVec3".to_string(),
        AbiType::Vec4 => "SlimeVec4".to_string(),
        AbiType::Mat4 => "SlimeMat4".to_string(),
        AbiType::Struct(id) => module
            .structs
            .get(id.0)
            .map(|s| s.name.clone())
            .unwrap_or_else(|| "struct".to_string()),
        AbiType::Enum(id) => module
            .enums
            .get(id.0)
            .map(|e| e.name.clone())
            .unwrap_or_else(|| "enum".to_string()),
        _ => describe_slime_ty(module, ty),
    };
    Ok(format!("{label} ({} B, align {})", l.size, l.align))
}

// Only fixed-width values have a buffer representation here. None of the
// supported scalar layouts depend on the host pointer width.
struct BufferLayout {
    size: u32,
    align: u32,
    repack_fields: bool,
}

fn buffer_layout(module: &ExportModule, ty: &AbiType, std140: bool) -> Option<BufferLayout> {
    let mut repack_fields = false;
    let (size, align) = match ty {
        AbiType::Bool => {
            repack_fields = true;
            (4, 4)
        }
        AbiType::I32 | AbiType::U32 | AbiType::F32 => (4, 4),
        AbiType::Vec2 => (8, 8),
        AbiType::Vec3 => (12, 16),
        AbiType::Vec4 => (16, 16),
        AbiType::Mat4 => (64, 16),
        AbiType::Array(elem, len) => {
            let item = buffer_layout(module, elem, std140)?;
            let align = if std140 { item.align.max(16) } else { item.align };
            let stride = align_up_u32(item.size, align);
            repack_fields = item.repack_fields || stride != item.size;
            (stride.checked_mul(u32::try_from(*len).ok()?)?, align)
        }
        AbiType::Struct(id) => {
            let record = module.structs.get(id.0)?;
            let cpu = module.layout_of(ty, TargetAbi::NATIVE64).ok()?;
            let mut offset = 0;
            let mut align = if std140 { 16 } else { 1 };
            for (field, original) in record.fields.iter().zip(cpu.fields) {
                let nested = buffer_layout(module, &field.ty, std140)?;
                offset = align_up_u32(offset, nested.align);
                repack_fields |= nested.repack_fields
                    || offset as usize != original.offset
                    || nested.size as usize != original.size;
                offset = offset.checked_add(nested.size)?;
                align = align.max(nested.align);
            }
            (align_up_u32(offset, align), align)
        }
        _ => return None,
    };
    Some(BufferLayout { size, align, repack_fields })
}

fn compute_abi_struct_gpu_summary(
    module: &ExportModule,
    struct_id: StructId,
    std140: bool,
    cpu_size: u32,
    cpu_align: u32,
) -> Option<GpuLayoutSummary> {
    let BufferLayout { size: total, align: max_a, repack_fields: offset_diff } =
        buffer_layout(module, &AbiType::Struct(struct_id), std140)?;
    let requires_conversion = offset_diff || total != cpu_size || max_a != cpu_align;
    let note = if !requires_conversion {
        "matches CPU layout byte-for-byte".to_string()
    } else if offset_diff {
        format!(
            "field offset/size differs from CPU ({cpu_size} B align {cpu_align} -> {total} B align {max_a}, packing/conversion required)"
        )
    } else {
        format!(
            "struct size/align padded from CPU {cpu_size} B (align {cpu_align}) to {total} B (align {max_a})"
        )
    };
    Some(GpuLayoutSummary {
        size_bytes: total,
        align_bytes: max_a,
        requires_conversion,
        note,
    })
}

fn describe_field_shader_status(
    module: &ExportModule,
    name: &str,
    ty: &AbiType,
    active_shader_fields: Option<&BTreeMap<String, String>>,
) -> String {
    if let Some(map) = active_shader_fields {
        return match map.get(name) {
            Some(binding) => binding.clone(),
            None => "PRUNED (unused by shader)".to_string(),
        };
    }
    let (Some(uniform), Some(storage)) = (
        buffer_layout(module, ty, true),
        buffer_layout(module, ty, false),
    ) else {
        return "non-GPU (CPU/ABI only)".to_string();
    };
    if matches!(ty, AbiType::Bool) {
        return "convert bool to 4-byte buffer word".to_owned();
    }
    if (uniform.size, uniform.align) == (storage.size, storage.align) {
        format!("{} B, align {} in std140/std430", uniform.size, uniform.align)
    } else {
        format!(
            "std140 {} B, align {} / std430 {} B, align {}",
            uniform.size, uniform.align, storage.size, storage.align
        )
    }
}

fn align_up_u32(v: u32, align: u32) -> u32 {
    if align <= 1 {
        return v;
    }
    let m = align - 1;
    v.saturating_add(m) & !m
}

fn write_opt_u32(out: &mut String, v: Option<u32>) {
    match v {
        Some(n) => {
            let _ = write!(out, "{n}");
        }
        None => out.push_str("null"),
    }
}

fn write_opt_u64(out: &mut String, v: Option<u64>) {
    match v {
        Some(n) => {
            let _ = write!(out, "{n}");
        }
        None => out.push_str("null"),
    }
}

fn write_opt_gpu_summary(out: &mut String, g: Option<&GpuLayoutSummary>) {
    match g {
        Some(s) => {
            let _ = write!(
                out,
                "{{\"size_bytes\":{},\"align_bytes\":{},\"requires_conversion\":{},\"note\":\"{}\"}}",
                s.size_bytes,
                s.align_bytes,
                s.requires_conversion,
                json_escape(&s.note)
            );
        }
        None => out.push_str("null"),
    }
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}
