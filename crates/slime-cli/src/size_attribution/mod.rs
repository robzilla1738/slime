//! Reproducible byte-level binary ownership attribution, Wasm Component support,
//! sidecar/loader/debug/shader/font accounting, speed-vs-size tradeoff notes,
//! and PR size diffing by cause (`slime size --attribution` / `--diff-causes`).

mod component;
mod inspect;

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use slime_interop::{gzip_len, parse_wasm_size, SizeKind, SizeReport};
use slime_lsp::json::{parse_json, JsonValue};

use crate::cartridge::load_size_report_any;
use crate::commands::json_escape;
use component::{
    is_core_wasm, is_debug_custom_section, is_metadata_custom_section, is_wasm_component,
    parse_component_size, ComponentReport,
};
use inspect::{
    inspect_elf, inspect_html_bundle, inspect_macho64, is_container_section_name,
    is_elf_debug_section, load_source_graph, SourceGraph,
};

/// Schema version for B05 attribution and PR cause-diff JSON payloads.
pub(crate) const ATTRIBUTION_SCHEMA_VERSION: u32 = 1;

/// Exhaustive, non-overlapping ownership classes for every shipped byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum ByteClass {
    Application,
    PrivateDependency,
    ReleaseRuntime,
    HostGlue,
    DynamicLibrary,
    Shader,
    Font,
    Asset,
    DebugPayload,
    ContainerOverhead,
    Unassigned,
}

impl ByteClass {
    pub(crate) const ALL: [ByteClass; 11] = [
        ByteClass::Application,
        ByteClass::PrivateDependency,
        ByteClass::ReleaseRuntime,
        ByteClass::HostGlue,
        ByteClass::DynamicLibrary,
        ByteClass::Shader,
        ByteClass::Font,
        ByteClass::Asset,
        ByteClass::DebugPayload,
        ByteClass::ContainerOverhead,
        ByteClass::Unassigned,
    ];

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            ByteClass::Application => "application",
            ByteClass::PrivateDependency => "private_dependency",
            ByteClass::ReleaseRuntime => "release_runtime",
            ByteClass::HostGlue => "host_glue",
            ByteClass::DynamicLibrary => "dynamic_library",
            ByteClass::Shader => "shader",
            ByteClass::Font => "font",
            ByteClass::Asset => "asset",
            ByteClass::DebugPayload => "debug_payload",
            ByteClass::ContainerOverhead => "container_overhead",
            ByteClass::Unassigned => "unassigned",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        ByteClass::ALL.into_iter().find(|c| c.as_str() == s)
    }
}

/// Source-to-binary dependency path explaining why a retained symbol or payload exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SourcePathEntry {
    pub symbol: String,
    pub class: ByteClass,
    pub bytes: u64,
    pub root_export: String,
    pub path: Vec<String>,
    pub specialization_template: Option<String>,
    pub specialization_args: Vec<String>,
    pub reason: String,
}

/// Companion file shipped alongside the primary artifact (or separated as debug/build-only).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompanionFile {
    pub name: String,
    pub role: &'static str,
    pub class: ByteClass,
    pub raw_bytes: u64,
    pub gzip_bytes: u64,
}

/// External artifact fetched lazily on first run (never silently reported as zero bytes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FirstRunDownload {
    pub name: String,
    pub bytes: u64,
    pub source: String,
}

/// Compression summary comparing raw and portable level-9 gzip sizes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CompressionSummary {
    pub algorithm: &'static str,
    pub raw_bytes: u64,
    pub gzip_bytes: u64,
}

impl CompressionSummary {
    fn ratio_pct(&self) -> f64 {
        if self.raw_bytes == 0 {
            return 0.0;
        }
        (self.gzip_bytes as f64 / self.raw_bytes as f64) * 100.0
    }
}

/// One factual note explaining speed-vs-size tradeoffs for the analyzed artifact/profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TradeoffNote {
    pub topic: &'static str,
    pub detail: String,
}

/// Complete reproducible attribution report for one artifact and optional bundle directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AttributionReport {
    pub schema_version: u32,
    pub artifact: String,
    pub format: String,
    pub blake3: String,
    pub primary_raw_bytes: u64,
    pub shipped_sidecar_bytes: u64,
    pub shipped_total_bytes: u64,
    pub debug_sidecar_bytes: u64,
    pub build_only_bytes: u64,
    pub first_run_download_bytes: u64,
    pub class_totals: BTreeMap<ByteClass, u64>,
    pub function_bytes: BTreeMap<String, u64>,
    pub source_paths: Vec<SourcePathEntry>,
    pub loader: Option<String>,
    pub dynamic_libs: Vec<String>,
    pub debug_sections: Vec<String>,
    pub embedded_assets: Vec<String>,
    pub companions: Vec<CompanionFile>,
    pub first_run_downloads: Vec<FirstRunDownload>,
    pub compression: CompressionSummary,
    pub tradeoffs: Vec<TradeoffNote>,
    pub component_core_modules: u32,
    pub component_nested: u32,
}

impl AttributionReport {
    /// Checks strict conservation invariants: zero double-counting, zero hidden bytes.
    pub(crate) fn verify_invariants(&self) -> Result<(), String> {
        let sum: u64 = self.class_totals.values().copied().sum();
        let expected_shipped = self.primary_raw_bytes + self.shipped_sidecar_bytes;
        if self.shipped_total_bytes != expected_shipped {
            return Err(format!(
                "shipped_total_bytes mismatch: {} != primary({}) + sidecar({})",
                self.shipped_total_bytes, self.primary_raw_bytes, self.shipped_sidecar_bytes
            ));
        }
        if sum != self.shipped_total_bytes {
            return Err(format!(
                "class_totals sum ({sum}) != shipped_total_bytes ({})",
                self.shipped_total_bytes
            ));
        }
        let dl_sum: u64 = self
            .first_run_downloads
            .iter()
            .try_fold(0u64, |acc, d| acc.checked_add(d.bytes))
            .ok_or_else(|| "first_run_downloads byte total overflowed u64".to_owned())?;
        if dl_sum != self.first_run_download_bytes {
            return Err(format!(
                "first_run_download_bytes mismatch: {} != sum({dl_sum})",
                self.first_run_download_bytes
            ));
        }
        Ok(())
    }

    pub(crate) fn unassigned_bytes(&self) -> u64 {
        self.class_totals
            .get(&ByteClass::Unassigned)
            .copied()
            .unwrap_or(0)
    }
}

/// Options controlling attribution analysis.
#[derive(Debug, Default)]
pub(crate) struct AttributionOptions<'a> {
    pub source: Option<&'a str>,
    pub bundle_dir: Option<&'a str>,
    pub manifest: Option<&'a str>,
    pub target: Option<&'a str>,
    pub opt: Option<&'a str>,
}

/// Signed byte change for one ownership class or cause.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CauseDelta {
    pub cause: String,
    pub old_bytes: u64,
    pub new_bytes: u64,
    pub delta_bytes: i128,
}

/// Complete PR size diff grouped by ownership cause.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CauseDiffReport {
    pub schema_version: u32,
    pub old_artifact: String,
    pub new_artifact: String,
    pub old_shipped_bytes: u64,
    pub new_shipped_bytes: u64,
    pub shipped_delta_bytes: i128,
    pub old_gzip_bytes: u64,
    pub new_gzip_bytes: u64,
    pub gzip_delta_bytes: i128,
    pub old_debug_sidecar_bytes: u64,
    pub new_debug_sidecar_bytes: u64,
    pub debug_sidecar_delta_bytes: i128,
    pub old_first_run_bytes: u64,
    pub new_first_run_bytes: u64,
    pub first_run_delta_bytes: i128,
    pub cause_deltas: Vec<CauseDelta>,
    pub function_deltas: Vec<CauseDelta>,
    pub added_dynamic_libs: Vec<String>,
    pub removed_dynamic_libs: Vec<String>,
    pub loader_changed: Option<(Option<String>, Option<String>)>,
}

/// Executes `slime size <binary> --attribution`.
pub(crate) fn cmd_attribution(
    binary: &str,
    opts: AttributionOptions<'_>,
    json: bool,
) -> Result<i32, String> {
    let report = attribute_artifact(Path::new(binary), &opts)?;
    report.verify_invariants()?;
    if json {
        println!("{}", format_attribution_json(&report));
    } else {
        print!("{}", format_attribution_human(&report));
    }
    Ok(0)
}

/// Executes `slime size <new> --diff-causes <old>`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn cmd_diff_causes(
    new_path: &str,
    old_path: &str,
    new_source: Option<&str>,
    old_source: Option<&str>,
    new_bundle_dir: Option<&str>,
    old_bundle_dir: Option<&str>,
    markdown: bool,
    json: bool,
    max_growth_bytes: Option<i128>,
    max_growth_pct: Option<f64>,
) -> Result<i32, String> {
    let old_rep = load_or_attribute(old_path, old_source, old_bundle_dir)?;
    let new_rep = load_or_attribute(new_path, new_source, new_bundle_dir)?;
    old_rep.verify_invariants()?;
    new_rep.verify_invariants()?;
    let diff = diff_by_cause(&old_rep, &new_rep);

    let mut breaches = Vec::new();
    if let Some(limit) = max_growth_bytes {
        if diff.shipped_delta_bytes > limit {
            breaches.push(format!(
                "shipped delta {} B exceeds max_growth_bytes {limit} B",
                diff.shipped_delta_bytes
            ));
        }
    }
    if let Some(pct_limit) = max_growth_pct {
        if !pct_limit.is_finite() || pct_limit < 0.0 {
            return Err("max_growth_pct must be finite and non-negative".to_owned());
        }
        if diff.old_shipped_bytes > 0 {
            let pct = (diff.shipped_delta_bytes as f64 / diff.old_shipped_bytes as f64) * 100.0;
            if pct > pct_limit {
                breaches.push(format!(
                    "shipped delta +{pct:.2}% exceeds max_growth_pct {pct_limit:.2}%"
                ));
            }
        } else if diff.new_shipped_bytes > 0 {
            breaches.push("shipped bytes grew from 0".to_owned());
        }
    }

    if json {
        println!("{}", format_cause_diff_json(&diff, &breaches));
    } else {
        print!("{}", format_cause_diff_markdown(&diff, &breaches));
    }
    let _ = markdown;
    Ok(i32::from(!breaches.is_empty()))
}

fn load_or_attribute(
    path: &str,
    source: Option<&str>,
    bundle_dir: Option<&str>,
) -> Result<AttributionReport, String> {
    let raw = fs::read(path).map_err(|e| format!("failed to read `{path}`: {e}"))?;
    if raw.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'{') {
        let text = String::from_utf8(raw)
            .map_err(|_| format!("JSON attribution file `{path}` is not valid UTF-8"))?;
        return parse_attribution_json(&text);
    }
    let opts = AttributionOptions {
        source,
        bundle_dir,
        ..Default::default()
    };
    attribute_artifact(Path::new(path), &opts)
}

/// Attributes a single artifact (and optional companion directory/manifest) into
/// non-overlapping [`ByteClass`] totals with source-to-byte dependency paths.
pub(crate) fn attribute_artifact(
    path: &Path,
    opts: &AttributionOptions<'_>,
) -> Result<AttributionReport, String> {
    let bytes = fs::read(path).map_err(|e| format!("failed to read `{}`: {e}", path.display()))?;
    let digest = blake3::hash(&bytes).to_hex().to_string();
    let gz = gzip_len(&bytes).map_err(|e| format!("gzip compression failed: {e}"))? as u64;
    let label = path.display().to_string();

    let mut class_totals: BTreeMap<ByteClass, u64> = ByteClass::ALL
        .into_iter()
        .map(|c| (c, 0u64))
        .collect();
    let mut function_bytes = BTreeMap::new();
    let mut source_paths = Vec::new();
    let mut loader = None;
    let mut dynamic_libs = Vec::new();
    let mut debug_sections = Vec::new();
    let mut component_core_modules = 0u32;
    let mut component_nested = 0u32;
    let mut is_web = false;
    let mut is_component = false;
    let format;

    let src_graph = if let Some(src) = opts.source {
        let guess_web = match opts.target {
            Some("web") | Some("component") | Some("wasm") => true,
            Some("native") => false,
            Some(other) => {
                return Err(format!(
                    "unknown --target `{other}`, expected native, web, or component"
                ));
            }
            None => is_core_wasm(&bytes) || is_wasm_component(&bytes) || is_html(&bytes, path),
        };
        Some(load_source_graph(src, guess_web)?)
    } else {
        if let Some(t) = opts.target {
            if !matches!(t, "native" | "web" | "component" | "wasm") {
                return Err(format!(
                    "unknown --target `{t}`, expected native, web, or component"
                ));
            }
        }
        None
    };

    if is_wasm_component(&bytes) {
        format = "wasm_component".to_owned();
        is_web = true;
        is_component = true;
        let comp = parse_component_size(&bytes)?;
        attribute_component(&comp, src_graph.as_ref(), &mut class_totals, &mut function_bytes, &mut source_paths);
        component_core_modules = comp.core_modules.len() as u32;
        component_nested = comp.nested_components;
        for name in comp.custom_sections.keys() {
            if let Some(stripped) = name.split_once(':').map(|(_, s)| s) {
                if is_debug_custom_section(stripped) {
                    debug_sections.push(name.clone());
                }
            }
        }
    } else if is_core_wasm(&bytes) {
        format = "wasm".to_owned();
        is_web = true;
        let size_rep = load_size_report_any(path)?;
        let wasm = parse_wasm_size(&bytes).map_err(|e| format!("wasm size parse failed: {e}"))?;
        attribute_core_wasm(
            &wasm,
            &size_rep,
            src_graph.as_ref(),
            &mut class_totals,
            &mut function_bytes,
            &mut source_paths,
            &mut debug_sections,
        );
    } else if is_html(&bytes, path) {
        format = "html_bundle".to_owned();
        is_web = true;
        let parts = inspect_html_bundle(&bytes);
        *class_totals.entry(ByteClass::Shader).or_default() += parts.shader_bytes;
        *class_totals.entry(ByteClass::Font).or_default() += parts.font_bytes;
        *class_totals.entry(ByteClass::Asset).or_default() += parts.asset_bytes;
        *class_totals.entry(ByteClass::HostGlue).or_default() += parts.host_glue_bytes;
        if let Some(wasm_bytes) = parts.wasm_bytes {
            let decoded_len = wasm_bytes.len() as u64;
            let b64_overhead = parts.wasm_encoded_bytes.saturating_sub(decoded_len);
            *class_totals.entry(ByteClass::HostGlue).or_default() += b64_overhead;
            if is_wasm_component(&wasm_bytes) {
                is_component = true;
                let comp = parse_component_size(&wasm_bytes)?;
                component_core_modules = comp.core_modules.len() as u32;
                component_nested = comp.nested_components;
                attribute_component(
                    &comp,
                    src_graph.as_ref(),
                    &mut class_totals,
                    &mut function_bytes,
                    &mut source_paths,
                );
            } else if is_core_wasm(&wasm_bytes) {
                let sibling_wasm = path.with_extension("wasm");
                let wasm = parse_wasm_size(&wasm_bytes)
                    .map_err(|e| format!("embedded html wasm invalid: {e}"))?;
                let rep = if sibling_wasm.is_file()
                    && fs::read(&sibling_wasm).ok().as_deref() == Some(wasm_bytes.as_slice())
                {
                    load_size_report_any(&sibling_wasm)?
                } else {
                    SizeReport::from_wasm(format!("{label}#wasm"), &wasm)
                };
                attribute_core_wasm(
                    &wasm,
                    &rep,
                    src_graph.as_ref(),
                    &mut class_totals,
                    &mut function_bytes,
                    &mut source_paths,
                    &mut debug_sections,
                );
            } else {
                *class_totals.entry(ByteClass::Unassigned).or_default() += decoded_len;
            }
        } else {
            *class_totals.entry(ByteClass::HostGlue).or_default() += parts.wasm_encoded_bytes;
        }
    } else if bytes.starts_with(b"\x7fELF") {
        format = "elf".to_owned();
        let size_rep = load_size_report_any(path)?;
        let elf_info = inspect_elf(&bytes)?;
        loader = elf_info.loader;
        dynamic_libs = elf_info.dynamic_libs;
        debug_sections = elf_info.debug_sections;
        attribute_native_elf(
            &size_rep,
            &elf_info.elf_section_file_bytes,
            elf_info.uncovered_container_bytes,
            src_graph.as_ref(),
            &mut class_totals,
            &mut function_bytes,
            &mut source_paths,
        );
    } else if bytes.starts_with(&0xfeed_facfu32.to_le_bytes()) {
        format = "macho".to_owned();
        let size_rep = load_size_report_any(path)?;
        let macho = inspect_macho64(&bytes)?;
        loader = macho.loader;
        dynamic_libs = macho.dynamic_libs;
        debug_sections = macho.debug_sections;
        attribute_generic_native(
            &size_rep,
            src_graph.as_ref(),
            &mut class_totals,
            &mut function_bytes,
            &mut source_paths,
        );
    } else {
        let size_rep = load_size_report_any(path)?;
        format = match size_rep.kind {
            SizeKind::Coff => "coff".to_owned(),
            other => other.as_str().to_owned(),
        };
        attribute_generic_native(
            &size_rep,
            src_graph.as_ref(),
            &mut class_totals,
            &mut function_bytes,
            &mut source_paths,
        );
    }

    let mut companions = Vec::new();
    let mut shipped_sidecar_bytes = 0u64;
    let mut debug_sidecar_bytes = 0u64;
    let mut build_only_bytes = 0u64;
    let mut total_gzip = gz;

    if let Some(dir) = opts.bundle_dir {
        scan_bundle_dir(
            Path::new(dir),
            path,
            &mut companions,
            &mut class_totals,
            &mut shipped_sidecar_bytes,
            &mut debug_sidecar_bytes,
            &mut build_only_bytes,
            &mut total_gzip,
        )?;
    }

    let mut first_run_downloads = Vec::new();
    if let Some(manifest_path) = opts.manifest {
        load_first_run_manifest(Path::new(manifest_path), &mut first_run_downloads)?;
    }
    let first_run_download_bytes = first_run_downloads
        .iter()
        .try_fold(0u64, |acc, d| acc.checked_add(d.bytes))
        .ok_or_else(|| "first_run_downloads byte total overflowed u64".to_owned())?;
    let shipped_total_bytes = (bytes.len() as u64)
        .checked_add(shipped_sidecar_bytes)
        .ok_or_else(|| "shipped_total_bytes overflowed u64".to_owned())?;

    let has_debug = debug_sidecar_bytes > 0
        || class_totals.get(&ByteClass::DebugPayload).copied().unwrap_or(0) > 0;
    let has_dynamic = !dynamic_libs.is_empty();
    let tradeoffs = build_tradeoffs(opts.opt, is_web, is_component, has_debug, has_dynamic);
    let embedded_assets = src_graph
        .as_ref()
        .map(|g| g.embedded_assets.clone())
        .unwrap_or_default();

    source_paths.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.symbol.cmp(&b.symbol)));

    let report = AttributionReport {
        schema_version: ATTRIBUTION_SCHEMA_VERSION,
        artifact: label,
        format,
        blake3: digest,
        primary_raw_bytes: bytes.len() as u64,
        shipped_sidecar_bytes,
        shipped_total_bytes,
        debug_sidecar_bytes,
        build_only_bytes,
        first_run_download_bytes,
        class_totals,
        function_bytes,
        source_paths,
        loader,
        dynamic_libs,
        debug_sections,
        embedded_assets,
        companions,
        first_run_downloads,
        compression: CompressionSummary {
            algorithm: "miniz_oxide-gzip-9",
            raw_bytes: shipped_total_bytes,
            gzip_bytes: total_gzip,
        },
        tradeoffs,
        component_core_modules,
        component_nested,
    };
    report.verify_invariants()?;
    Ok(report)
}

fn attribute_component(
    comp: &ComponentReport,
    src: Option<&SourceGraph>,
    totals: &mut BTreeMap<ByteClass, u64>,
    fn_bytes: &mut BTreeMap<String, u64>,
    paths: &mut Vec<SourcePathEntry>,
) {
    *totals.entry(ByteClass::ContainerOverhead).or_default() += comp.container_bytes;
    *totals.entry(ByteClass::HostGlue).or_default() += comp.glue_bytes;
    *totals.entry(ByteClass::DebugPayload).or_default() += comp.debug_bytes;
    *totals.entry(ByteClass::Asset).or_default() += comp.asset_bytes;

    let mut assigned_code = 0u64;
    for core in &comp.core_modules {
        for f in &core.report.functions {
            let sym = f
                .name
                .clone()
                .unwrap_or_else(|| format!("{}::func[{}]", core.path, f.func_index));
            let b = f.total_bytes as u64;
            let (class, entry) = classify_symbol(&sym, f.name.is_some(), b, src);
            *totals.entry(class).or_default() += b;
            *fn_bytes.entry(sym).or_default() += b;
            paths.push(entry);
            assigned_code += b;
        }
    }
    let rem_code = comp.code_bytes.saturating_sub(assigned_code);
    if rem_code > 0 {
        *totals.entry(ByteClass::ContainerOverhead).or_default() += rem_code;
    }
}

fn attribute_core_wasm(
    wasm: &slime_interop::WasmSizeReport,
    resolved: &SizeReport,
    src: Option<&SourceGraph>,
    totals: &mut BTreeMap<ByteClass, u64>,
    fn_bytes: &mut BTreeMap<String, u64>,
    paths: &mut Vec<SourcePathEntry>,
    debug_sections: &mut Vec<String>,
) {
    // 8-byte `\0asm\x01\0\0\0` header.
    *totals.entry(ByteClass::ContainerOverhead).or_default() += 8;
    let mut accounted_code = 0u64;
    for f in &resolved.functions {
        let is_named = !f.name.starts_with("func[");
        let (class, entry) = classify_symbol(&f.name, is_named, f.bytes, src);
        *totals.entry(class).or_default() += f.bytes;
        *fn_bytes.entry(f.name.clone()).or_default() += f.bytes;
        paths.push(entry);
        accounted_code += f.bytes;
    }
    for sec in &wasm.sections {
        let total = sec.total_bytes as u64;
        let payload = sec.payload_bytes as u64;
        let framing = total.saturating_sub(payload);
        *totals.entry(ByteClass::ContainerOverhead).or_default() += framing;
        if sec.id == 10 {
            let rem = payload.saturating_sub(accounted_code);
            *totals.entry(ByteClass::ContainerOverhead).or_default() += rem;
        } else if sec.id == 11 {
            *totals.entry(ByteClass::Asset).or_default() += payload;
        } else if let Some(cname) = sec.name.strip_prefix("custom:") {
            if is_debug_custom_section(cname) {
                debug_sections.push(sec.name.clone());
                *totals.entry(ByteClass::DebugPayload).or_default() += payload;
            } else if is_metadata_custom_section(cname) {
                *totals.entry(ByteClass::ContainerOverhead).or_default() += payload;
            } else {
                *totals.entry(ByteClass::Asset).or_default() += payload;
            }
        } else {
            *totals.entry(ByteClass::ContainerOverhead).or_default() += payload;
        }
    }
}

fn attribute_native_elf(
    report: &SizeReport,
    elf_section_bytes: &BTreeMap<String, u64>,
    uncovered_bytes: u64,
    src: Option<&SourceGraph>,
    totals: &mut BTreeMap<ByteClass, u64>,
    fn_bytes: &mut BTreeMap<String, u64>,
    paths: &mut Vec<SourcePathEntry>,
) {
    let mut section_remaining = elf_section_bytes.clone();
    if section_remaining.is_empty() {
        for s in &report.sections {
            *section_remaining.entry(s.name.clone()).or_default() += s.bytes;
        }
    }
    for f in &report.functions {
        let rem = section_remaining.entry(f.section.clone()).or_default();
        // Clamp symbol attribution to remaining section bytes so overlapping aliases cannot double-count.
        let charge = f.bytes.min(*rem);
        if charge == 0 {
            continue;
        }
        *rem -= charge;
        let (class, entry) = classify_symbol(&f.name, true, charge, src);
        *totals.entry(class).or_default() += charge;
        *fn_bytes.entry(f.name.clone()).or_default() += charge;
        paths.push(entry);
    }
    for (sec_name, bytes) in section_remaining {
        if bytes == 0 {
            continue;
        }
        let class = if is_elf_debug_section(&sec_name) {
            ByteClass::DebugPayload
        } else if sec_name == ".interp" {
            ByteClass::HostGlue
        } else if is_container_section_name(&sec_name) {
            ByteClass::ContainerOverhead
        } else if sec_name == ".rodata" || sec_name == ".data" || sec_name == ".data.rel.ro" {
            ByteClass::Asset
        } else {
            ByteClass::Unassigned
        };
        *totals.entry(class).or_default() += bytes;
    }
    *totals.entry(ByteClass::ContainerOverhead).or_default() += uncovered_bytes;
}

fn attribute_generic_native(
    report: &SizeReport,
    src: Option<&SourceGraph>,
    totals: &mut BTreeMap<ByteClass, u64>,
    fn_bytes: &mut BTreeMap<String, u64>,
    paths: &mut Vec<SourcePathEntry>,
) {
    let mut accounted = 0u64;
    let mut by_sec = BTreeMap::<&str, u64>::new();
    for f in &report.functions {
        let (class, entry) = classify_symbol(&f.name, true, f.bytes, src);
        *totals.entry(class).or_default() += f.bytes;
        *fn_bytes.entry(f.name.clone()).or_default() += f.bytes;
        paths.push(entry);
        *by_sec.entry(&f.section).or_default() += f.bytes;
        accounted += f.bytes;
    }
    for s in &report.sections {
        let used = by_sec.get(s.name.as_str()).copied().unwrap_or(0);
        let rem = s.bytes.saturating_sub(used);
        if rem == 0 {
            continue;
        }
        let class = if s.name.contains("DWARF") || s.name.contains("debug") {
            ByteClass::DebugPayload
        } else if is_container_section_name(&s.name) {
            ByteClass::ContainerOverhead
        } else if s.name.contains("rodata") || s.name.contains("data") || s.name.contains("cstring") {
            ByteClass::Asset
        } else {
            ByteClass::Unassigned
        };
        *totals.entry(class).or_default() += rem;
        accounted += rem;
    }
    let residual = report.raw_bytes.saturating_sub(accounted);
    *totals.entry(ByteClass::ContainerOverhead).or_default() += residual;
}

fn classify_symbol(
    symbol: &str,
    is_named: bool,
    bytes: u64,
    src: Option<&SourceGraph>,
) -> (ByteClass, SourcePathEntry) {
    let logical_symbol = symbol.strip_prefix("__slime_cgu_").unwrap_or(symbol);
    let spec = src.and_then(|g| {
        g.specializations
            .get(symbol)
            .or_else(|| g.specializations.get(logical_symbol))
    });
    let raw_owner = spec.map_or(symbol, |(tmpl, _)| tmpl.as_str());
    let owner = raw_owner.strip_prefix("__slime_cgu_").unwrap_or(raw_owner);
    let path_info = src.and_then(|g| {
        g.symbol_paths
            .get(symbol)
            .or_else(|| g.symbol_paths.get(logical_symbol))
    });
    let class = if !is_named {
        ByteClass::Unassigned
    } else if owner.starts_with("__pkg_") || owner.starts_with("std__") {
        ByteClass::PrivateDependency
    } else if owner.starts_with("slime_")
        || owner.starts_with("__slime_")
        || owner.starts_with("slime_cap_")
    {
        ByteClass::ReleaseRuntime
    } else if matches!(
        owner,
        "_start" | "__libc_csu_init" | "__libc_csu_fini" | "deregister_tm_clones"
            | "register_tm_clones" | "__do_global_dtors_aux" | "frame_dummy"
    ) {
        ByteClass::ContainerOverhead
    } else {
        ByteClass::Application
    };
    let (root_export, path, reason) = if let Some(chain) = path_info {
        let root = chain.first().cloned().unwrap_or_else(|| symbol.to_owned());
        let why = if spec.is_some() {
            "generic specialization reachable from entry"
        } else if class == ByteClass::PrivateDependency {
            "dependency symbol reachable from entry"
        } else if class == ByteClass::ReleaseRuntime {
            "runtime/capability helper reachable from entry"
        } else {
            "reachable application function"
        };
        (root, chain.clone(), why.to_owned())
    } else {
        let why = if !is_named {
            "unnamed code body (no symbol map)"
        } else if class == ByteClass::ReleaseRuntime {
            "linked runtime/capability symbol"
        } else if class == ByteClass::PrivateDependency {
            "linked package/std symbol"
        } else if class == ByteClass::ContainerOverhead {
            "CRT startup/teardown stub"
        } else {
            "symbol present without source graph"
        };
        (symbol.to_owned(), vec![symbol.to_owned()], why.to_owned())
    };
    let entry = SourcePathEntry {
        symbol: symbol.to_owned(),
        class,
        bytes,
        root_export,
        path,
        specialization_template: spec.map(|(t, _)| t.clone()),
        specialization_args: spec.map(|(_, args)| args.clone()).unwrap_or_default(),
        reason,
    };
    (class, entry)
}

#[allow(clippy::too_many_arguments)]
fn scan_bundle_dir(
    dir: &Path,
    primary_path: &Path,
    companions: &mut Vec<CompanionFile>,
    totals: &mut BTreeMap<ByteClass, u64>,
    shipped_sidecar: &mut u64,
    debug_sidecar: &mut u64,
    build_only: &mut u64,
    total_gzip: &mut u64,
) -> Result<(), String> {
    let root_canon = dir
        .canonicalize()
        .map_err(|e| format!("failed to canonicalize bundle dir `{}`: {e}", dir.display()))?;
    let primary_canon = primary_path.canonicalize().ok();
    let mut files = Vec::new();
    collect_bundle_files(dir, &root_canon, &mut files)?;
    files.sort_by(|a, b| a.0.cmp(&b.0));

    for (rel_name, p) in files {
        if primary_canon.is_some() && p.canonicalize().ok() == primary_canon {
            continue;
        }
        let data =
            fs::read(&p).map_err(|e| format!("failed to read companion `{rel_name}`: {e}"))?;
        let raw = data.len() as u64;
        let gz = gzip_len(&data).map_err(|e| format!("gzip `{rel_name}` failed: {e}"))? as u64;
        let (role, class) = classify_companion(&rel_name);
        match role {
            "debug" => {
                *debug_sidecar = debug_sidecar
                    .checked_add(raw)
                    .ok_or("debug_sidecar_bytes overflowed u64")?;
            }
            "build" => {
                *build_only = build_only
                    .checked_add(raw)
                    .ok_or("build_only_bytes overflowed u64")?;
            }
            _ => {
                *shipped_sidecar = shipped_sidecar
                    .checked_add(raw)
                    .ok_or("shipped_sidecar_bytes overflowed u64")?;
                *total_gzip = total_gzip
                    .checked_add(gz)
                    .ok_or("total gzip_bytes overflowed u64")?;
                *totals.entry(class).or_default() += raw;
            }
        }
        companions.push(CompanionFile {
            name: rel_name,
            role,
            class,
            raw_bytes: raw,
            gzip_bytes: gz,
        });
    }
    Ok(())
}

fn collect_bundle_files(
    dir: &Path,
    root_canon: &Path,
    out: &mut Vec<(String, std::path::PathBuf)>,
) -> Result<(), String> {
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("failed to read bundle dir `{}`: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("read_dir entry failed: {e}"))?;
        let p = entry.path();
        // Never follow symlinks (prevents cycles and escaping bundle_dir).
        let meta = fs::symlink_metadata(&p)
            .map_err(|e| format!("failed to stat `{}`: {e}", p.display()))?;
        if meta.file_type().is_symlink() {
            continue;
        }
        let name = entry.file_name();
        if name == ".slime-native" {
            continue;
        }
        if meta.is_dir() {
            collect_bundle_files(&p, root_canon, out)?;
        } else if meta.is_file() {
            let file_canon = p
                .canonicalize()
                .map_err(|e| format!("failed to canonicalize `{}`: {e}", p.display()))?;
            let Ok(rel) = file_canon.strip_prefix(root_canon) else {
                continue;
            };
            let rel_posix = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            out.push((rel_posix, file_canon));
        }
    }
    Ok(())
}

fn classify_companion(rel_path: &str) -> (&'static str, ByteClass) {
    let lower = rel_path.to_ascii_lowercase();
    let file_name = lower.rsplit('/').next().unwrap_or(lower.as_str());
    if lower.contains(".dsym/")
        || file_name.ends_with(".debug")
        || file_name.ends_with(".wasm.sym")
        || file_name.ends_with(".wasm.map")
        || file_name.ends_with(".map")
        || file_name.ends_with(".pdb")
        || file_name.ends_with(".dsym")
        || file_name.ends_with(".shim.c")
    {
        ("debug", ByteClass::DebugPayload)
    } else if file_name == "slime.lock"
        || file_name.ends_with(".ll")
        || file_name.ends_with(".d.ts")
        || file_name.ends_with(".d.mts")
        || file_name.ends_with(".slime-native.json")
        || file_name.ends_with(".iface.json")
    {
        ("build", ByteClass::ContainerOverhead)
    } else if file_name.ends_with(".wgsl")
        || file_name.ends_with(".spv")
        || file_name.ends_with(".msl")
        || file_name.ends_with(".hlsl")
        || file_name.ends_with(".glsl")
    {
        ("ship", ByteClass::Shader)
    } else if file_name.ends_with(".woff2")
        || file_name.ends_with(".woff")
        || file_name.ends_with(".ttf")
        || file_name.ends_with(".otf")
    {
        ("ship", ByteClass::Font)
    } else if file_name.ends_with(".so")
        || file_name.contains(".so.")
        || file_name.ends_with(".dylib")
        || file_name.ends_with(".dll")
    {
        ("ship", ByteClass::DynamicLibrary)
    } else if file_name.ends_with(".mjs") || file_name.ends_with(".js") || file_name.ends_with(".html")
    {
        ("ship", ByteClass::HostGlue)
    } else {
        ("ship", ByteClass::Asset)
    }
}

fn load_first_run_manifest(path: &Path, out: &mut Vec<FirstRunDownload>) -> Result<(), String> {
    let text = fs::read_to_string(path)
        .map_err(|e| format!("failed to read manifest `{}`: {e}", path.display()))?;
    let val = parse_json(&text).map_err(|e| format!("invalid manifest JSON: {e}"))?;
    *out = parse_first_run_downloads(&val, "manifest")?;
    Ok(())
}

fn parse_first_run_downloads(val: &JsonValue, context: &str) -> Result<Vec<FirstRunDownload>, String> {
    let Some(raw) = get_obj_field(val, "first_run_downloads") else {
        return Ok(Vec::new());
    };
    let JsonValue::Array(items) = raw else {
        return Err(format!("{context} field `first_run_downloads` must be an array"));
    };
    let mut out = Vec::with_capacity(items.len());
    for (idx, item) in items.iter().enumerate() {
        if !matches!(item, JsonValue::Object(_)) {
            return Err(format!("{context} first_run_downloads[{idx}] must be an object"));
        }
        let name = get_str(item, "name").unwrap_or("unnamed").to_owned();
        let bytes = get_u64(item, "bytes").ok_or_else(|| {
            format!("{context} download `{name}` (index {idx}) missing exact non-negative integer `bytes`")
        })?;
        let source = get_str(item, "source").unwrap_or("external").to_owned();
        out.push(FirstRunDownload {
            name,
            bytes,
            source,
        });
    }
    Ok(out)
}

fn build_tradeoffs(
    opt: Option<&str>,
    is_web: bool,
    is_component: bool,
    has_debug: bool,
    has_dynamic: bool,
) -> Vec<TradeoffNote> {
    let mut notes = Vec::new();
    match opt {
        Some("size") => notes.push(TradeoffNote {
            topic: "optimization_profile",
            detail: "-Oz minimizes code size (avoids aggressive loop unrolling and inlining); may trade throughput on tight loops vs --opt speed (-O3).".to_owned(),
        }),
        Some("speed") => notes.push(TradeoffNote {
            topic: "optimization_profile",
            detail: "-O3 favors throughput (inlining, vectorization, unrolling) at higher raw code size; compare gzip deltas as repeated patterns compress well.".to_owned(),
        }),
        _ => notes.push(TradeoffNote {
            topic: "optimization_profile",
            detail: "Run both --opt size (-Oz) and --opt speed (-O3) with --diff-causes to quantify the exact bytes-per-percent-speed tradeoff.".to_owned(),
        }),
    }
    notes.push(TradeoffNote {
        topic: "sharing_and_merging",
        detail: "Identical phantom generic specializations are deduplicated during lowering; shared __slime_trap paths reduce per-call overhead (cross-function ICF merging in LLVM/LLD is not yet enabled).".to_owned(),
    });
    if is_component {
        notes.push(TradeoffNote {
            topic: "wasm_component",
            detail: "Component canonical ABI lifting/lowering adds host_glue bytes in exchange for typed cross-language isolation across core modules.".to_owned(),
        });
    } else if is_web {
        notes.push(TradeoffNote {
            topic: "compression",
            detail: "Wasm transfers benefit strongly from gzip/brotli on repetitive bytecode and JS host glue; raw bytes remain authoritative for compile/instantiation cost.".to_owned(),
        });
    }
    if has_dynamic {
        notes.push(TradeoffNote {
            topic: "dynamic_linking",
            detail: "DT_NEEDED/LC_LOAD_DYLIB keep the executable small by relying on OS-provided libraries; total runtime footprint depends on the loader and those libraries.".to_owned(),
        });
    }
    if has_debug {
        notes.push(TradeoffNote {
            topic: "debug_payload",
            detail: "Debug sections/sidecars improve stack traces and source mapping without speeding execution; keep shipping artifacts stripped and store sidecars separately.".to_owned(),
        });
    }
    notes
}

/// Computes exact signed deltas grouped by cause between two [`AttributionReport`]s.
pub(crate) fn diff_by_cause(old: &AttributionReport, new: &AttributionReport) -> CauseDiffReport {
    let mut cause_deltas = Vec::new();
    for class in ByteClass::ALL {
        let old_b = old.class_totals.get(&class).copied().unwrap_or(0);
        let new_b = new.class_totals.get(&class).copied().unwrap_or(0);
        if old_b != new_b || new_b > 0 {
            cause_deltas.push(CauseDelta {
                cause: class.as_str().to_owned(),
                old_bytes: old_b,
                new_bytes: new_b,
                delta_bytes: i128::from(new_b) - i128::from(old_b),
            });
        }
    }
    cause_deltas.sort_by(|a, b| {
        b.delta_bytes
            .unsigned_abs()
            .cmp(&a.delta_bytes.unsigned_abs())
            .then_with(|| a.cause.cmp(&b.cause))
    });

    let mut fn_deltas = Vec::new();
    let mut all_fns: BTreeMap<&str, (u64, u64)> = BTreeMap::new();
    for (k, &v) in &old.function_bytes {
        all_fns.entry(k.as_str()).or_default().0 = v;
    }
    for (k, &v) in &new.function_bytes {
        all_fns.entry(k.as_str()).or_default().1 = v;
    }
    for (name, (o, n)) in all_fns {
        if o != n {
            fn_deltas.push(CauseDelta {
                cause: name.to_owned(),
                old_bytes: o,
                new_bytes: n,
                delta_bytes: i128::from(n) - i128::from(o),
            });
        }
    }
    fn_deltas.sort_by(|a, b| {
        b.delta_bytes
            .unsigned_abs()
            .cmp(&a.delta_bytes.unsigned_abs())
            .then_with(|| a.cause.cmp(&b.cause))
    });

    let added_dynamic_libs: Vec<String> = new
        .dynamic_libs
        .iter()
        .filter(|l| !old.dynamic_libs.contains(l))
        .cloned()
        .collect();
    let removed_dynamic_libs: Vec<String> = old
        .dynamic_libs
        .iter()
        .filter(|l| !new.dynamic_libs.contains(l))
        .cloned()
        .collect();
    let loader_changed = (old.loader != new.loader).then(|| (old.loader.clone(), new.loader.clone()));

    CauseDiffReport {
        schema_version: ATTRIBUTION_SCHEMA_VERSION,
        old_artifact: old.artifact.clone(),
        new_artifact: new.artifact.clone(),
        old_shipped_bytes: old.shipped_total_bytes,
        new_shipped_bytes: new.shipped_total_bytes,
        shipped_delta_bytes: i128::from(new.shipped_total_bytes) - i128::from(old.shipped_total_bytes),
        old_gzip_bytes: old.compression.gzip_bytes,
        new_gzip_bytes: new.compression.gzip_bytes,
        gzip_delta_bytes: i128::from(new.compression.gzip_bytes) - i128::from(old.compression.gzip_bytes),
        old_debug_sidecar_bytes: old.debug_sidecar_bytes,
        new_debug_sidecar_bytes: new.debug_sidecar_bytes,
        debug_sidecar_delta_bytes: i128::from(new.debug_sidecar_bytes) - i128::from(old.debug_sidecar_bytes),
        old_first_run_bytes: old.first_run_download_bytes,
        new_first_run_bytes: new.first_run_download_bytes,
        first_run_delta_bytes: i128::from(new.first_run_download_bytes)
            - i128::from(old.first_run_download_bytes),
        cause_deltas,
        function_deltas: fn_deltas,
        added_dynamic_libs,
        removed_dynamic_libs,
        loader_changed,
    }
}

/// Renders a human-readable attribution summary showing exact reconciliation and paths.
pub(crate) fn format_attribution_human(report: &AttributionReport) -> String {
    let mut out = String::with_capacity(2048);
    let _ = writeln!(
        out,
        "Size attribution: {} ({}, blake3={})",
        report.artifact, report.format, report.blake3
    );
    let _ = writeln!(
        out,
        "  Primary artifact:     {:>10} B",
        report.primary_raw_bytes
    );
    let _ = writeln!(
        out,
        "  Shipped sidecars:     {:>10} B",
        report.shipped_sidecar_bytes
    );
    let _ = writeln!(
        out,
        "  Total shipped:        {:>10} B ({} B gzip, {:.1}%)",
        report.shipped_total_bytes,
        report.compression.gzip_bytes,
        report.compression.ratio_pct()
    );
    let _ = writeln!(
        out,
        "  Debug sidecars:       {:>10} B (excluded from shipped total)",
        report.debug_sidecar_bytes
    );
    let _ = writeln!(
        out,
        "  Build-only artifacts: {:>10} B (excluded from shipped total)",
        report.build_only_bytes
    );
    let _ = writeln!(
        out,
        "  First-run downloads:  {:>10} B",
        report.first_run_download_bytes
    );
    if let Some(loader) = &report.loader {
        let _ = writeln!(out, "  Dynamic loader:       {loader}");
    }
    if !report.dynamic_libs.is_empty() {
        let _ = writeln!(out, "  Dynamic libraries:    {}", report.dynamic_libs.join(", "));
    }
    if report.component_core_modules > 0 || report.component_nested > 0 {
        let _ = writeln!(
            out,
            "  Wasm component:       {} core module(s), {} nested component(s)",
            report.component_core_modules, report.component_nested
        );
    }
    let _ = writeln!(out, "\nOwnership classes (exact partition):");
    for class in ByteClass::ALL {
        let bytes = report.class_totals.get(&class).copied().unwrap_or(0);
        if bytes > 0 || class == ByteClass::Unassigned {
            let pct = if report.shipped_total_bytes == 0 {
                0.0
            } else {
                (bytes as f64 / report.shipped_total_bytes as f64) * 100.0
            };
            let _ = writeln!(out, "  {:<20} {:>10} B  {:>5.1}%", class.as_str(), bytes, pct);
        }
    }
    if !report.source_paths.is_empty() {
        let _ = writeln!(out, "\nTop retained symbols & source paths:");
        for entry in report.source_paths.iter().take(16) {
            let _ = writeln!(
                out,
                "  {:>8} B  [{:<18}]  {}  path={}",
                entry.bytes,
                entry.class.as_str(),
                entry.symbol,
                entry.path.join(" -> ")
            );
        }
    }
    if !report.tradeoffs.is_empty() {
        let _ = writeln!(out, "\nSpeed-vs-size tradeoffs:");
        for note in &report.tradeoffs {
            let _ = writeln!(out, "  - {}: {}", note.topic, note.detail);
        }
    }
    out
}

/// Renders a strictly escaped RFC 8259 JSON attribution report.
pub(crate) fn format_attribution_json(report: &AttributionReport) -> String {
    let mut out = String::with_capacity(4096);
    let _ = write!(
        out,
        "{{\"schema_version\":{},\"artifact\":\"{}\",\"format\":\"{}\",\"blake3\":\"{}\",\"primary_raw_bytes\":{},\"shipped_sidecar_bytes\":{},\"shipped_total_bytes\":{},\"debug_sidecar_bytes\":{},\"build_only_bytes\":{},\"first_run_download_bytes\":{},\"unassigned_bytes\":{},\"component_core_modules\":{},\"component_nested\":{},\"loader\":{},\"dynamic_libs\":[",
        report.schema_version,
        json_escape(&report.artifact),
        json_escape(&report.format),
        json_escape(&report.blake3),
        report.primary_raw_bytes,
        report.shipped_sidecar_bytes,
        report.shipped_total_bytes,
        report.debug_sidecar_bytes,
        report.build_only_bytes,
        report.first_run_download_bytes,
        report.unassigned_bytes(),
        report.component_core_modules,
        report.component_nested,
        opt_json_str(report.loader.as_deref()),
    );
    write_json_strings(&mut out, &report.dynamic_libs);
    out.push_str("],\"debug_sections\":[");
    write_json_strings(&mut out, &report.debug_sections);
    out.push_str("],\"embedded_assets\":[");
    write_json_strings(&mut out, &report.embedded_assets);
    out.push_str("],\"class_totals\":{");
    for (i, class) in ByteClass::ALL.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let val = report.class_totals.get(class).copied().unwrap_or(0);
        let _ = write!(out, "\"{}\":{val}", class.as_str());
    }
    out.push_str("},\"function_bytes\":{");
    for (i, (k, v)) in report.function_bytes.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(out, "\"{}\":{v}", json_escape(k));
    }
    let _ = write!(
        out,
        "}},\"compression\":{{\"algorithm\":\"{}\",\"raw_bytes\":{},\"gzip_bytes\":{}}},\"source_paths\":[",
        report.compression.algorithm, report.compression.raw_bytes, report.compression.gzip_bytes
    );
    for (i, sp) in report.source_paths.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            "{{\"symbol\":\"{}\",\"class\":\"{}\",\"bytes\":{},\"root_export\":\"{}\",\"path\":[",
            json_escape(&sp.symbol),
            sp.class.as_str(),
            sp.bytes,
            json_escape(&sp.root_export),
        );
        write_json_strings(&mut out, &sp.path);
        let _ = write!(
            out,
            "],\"specialization_template\":{},\"specialization_args\":[",
            opt_json_str(sp.specialization_template.as_deref()),
        );
        write_json_strings(&mut out, &sp.specialization_args);
        let _ = write!(out, "],\"reason\":\"{}\"}}", json_escape(&sp.reason));
    }
    out.push_str("],\"companions\":[");
    for (i, c) in report.companions.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            "{{\"name\":\"{}\",\"role\":\"{}\",\"class\":\"{}\",\"raw_bytes\":{},\"gzip_bytes\":{}}}",
            json_escape(&c.name),
            c.role,
            c.class.as_str(),
            c.raw_bytes,
            c.gzip_bytes
        );
    }
    out.push_str("],\"first_run_downloads\":[");
    for (i, d) in report.first_run_downloads.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            "{{\"name\":\"{}\",\"bytes\":{},\"source\":\"{}\"}}",
            json_escape(&d.name),
            d.bytes,
            json_escape(&d.source)
        );
    }
    out.push_str("],\"tradeoffs\":[");
    for (i, t) in report.tradeoffs.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            "{{\"topic\":\"{}\",\"detail\":\"{}\"}}",
            t.topic,
            json_escape(&t.detail)
        );
    }
    out.push_str("]}");
    out
}

/// Renders a PR-ready Markdown table breaking down size deltas by ownership cause.
pub(crate) fn format_cause_diff_markdown(diff: &CauseDiffReport, breaches: &[String]) -> String {
    let mut out = String::with_capacity(1024);
    let _ = writeln!(out, "## Binary Size Diff by Cause");
    let _ = writeln!(
        out,
        "\n- **Old:** `{}` (`{} B` shipped, `{} B` gzip)",
        diff.old_artifact, diff.old_shipped_bytes, diff.old_gzip_bytes
    );
    let _ = writeln!(
        out,
        "- **New:** `{}` (`{} B` shipped, `{} B` gzip)",
        diff.new_artifact, diff.new_shipped_bytes, diff.new_gzip_bytes
    );
    let _ = writeln!(
        out,
        "- **Total delta:** `{:+} B` shipped, `{:+} B` gzip, `{:+} B` debug sidecar, `{:+} B` first-run download\n",
        diff.shipped_delta_bytes,
        diff.gzip_delta_bytes,
        diff.debug_sidecar_delta_bytes,
        diff.first_run_delta_bytes
    );
    let _ = writeln!(out, "| Cause | Old (B) | New (B) | Delta (B) |");
    let _ = writeln!(out, "| --- | ---: | ---: | ---: |");
    for row in &diff.cause_deltas {
        let _ = writeln!(
            out,
            "| `{}` | {} | {} | {:+} |",
            row.cause, row.old_bytes, row.new_bytes, row.delta_bytes
        );
    }
    if !diff.function_deltas.is_empty() {
        let _ = writeln!(out, "\n### Top Function Deltas\n");
        let _ = writeln!(out, "| Symbol | Old (B) | New (B) | Delta (B) |");
        let _ = writeln!(out, "| --- | ---: | ---: | ---: |");
        for row in diff.function_deltas.iter().take(20) {
            let _ = writeln!(
                out,
                "| `{}` | {} | {} | {:+} |",
                row.cause, row.old_bytes, row.new_bytes, row.delta_bytes
            );
        }
    }
    if !diff.added_dynamic_libs.is_empty() || !diff.removed_dynamic_libs.is_empty() {
        let _ = writeln!(
            out,
            "\n- **Dynamic libs added:** {}\n- **Dynamic libs removed:** {}",
            if diff.added_dynamic_libs.is_empty() {
                "none".to_owned()
            } else {
                diff.added_dynamic_libs.join(", ")
            },
            if diff.removed_dynamic_libs.is_empty() {
                "none".to_owned()
            } else {
                diff.removed_dynamic_libs.join(", ")
            },
        );
    }
    if let Some((old_l, new_l)) = &diff.loader_changed {
        let _ = writeln!(
            out,
            "- **Loader changed:** `{}` -> `{}`",
            old_l.as_deref().unwrap_or("none"),
            new_l.as_deref().unwrap_or("none")
        );
    }
    if !breaches.is_empty() {
        let _ = writeln!(out, "\n### Budget Breaches\n");
        for b in breaches {
            let _ = writeln!(out, "- {b}");
        }
    }
    out
}

/// Renders a strictly escaped RFC 8259 JSON PR cause-diff report.
pub(crate) fn format_cause_diff_json(diff: &CauseDiffReport, breaches: &[String]) -> String {
    let mut out = String::with_capacity(1024);
    let _ = write!(
        out,
        "{{\"schema_version\":{},\"passed\":{},\"old_artifact\":\"{}\",\"new_artifact\":\"{}\",\"old_shipped_bytes\":{},\"new_shipped_bytes\":{},\"shipped_delta_bytes\":{},\"old_gzip_bytes\":{},\"new_gzip_bytes\":{},\"gzip_delta_bytes\":{},\"old_debug_sidecar_bytes\":{},\"new_debug_sidecar_bytes\":{},\"debug_sidecar_delta_bytes\":{},\"old_first_run_bytes\":{},\"new_first_run_bytes\":{},\"first_run_delta_bytes\":{},\"cause_deltas\":[",
        diff.schema_version,
        breaches.is_empty(),
        json_escape(&diff.old_artifact),
        json_escape(&diff.new_artifact),
        diff.old_shipped_bytes,
        diff.new_shipped_bytes,
        diff.shipped_delta_bytes,
        diff.old_gzip_bytes,
        diff.new_gzip_bytes,
        diff.gzip_delta_bytes,
        diff.old_debug_sidecar_bytes,
        diff.new_debug_sidecar_bytes,
        diff.debug_sidecar_delta_bytes,
        diff.old_first_run_bytes,
        diff.new_first_run_bytes,
        diff.first_run_delta_bytes,
    );
    write_deltas(&mut out, &diff.cause_deltas);
    out.push_str("],\"function_deltas\":[");
    write_deltas(&mut out, &diff.function_deltas);
    out.push_str("],\"added_dynamic_libs\":[");
    write_json_strings(&mut out, &diff.added_dynamic_libs);
    out.push_str("],\"removed_dynamic_libs\":[");
    write_json_strings(&mut out, &diff.removed_dynamic_libs);
    out.push_str("],\"loader_changed\":");
    match &diff.loader_changed {
        Some((old_l, new_l)) => {
            let _ = write!(
                out,
                "{{\"old\":{},\"new\":{}}}",
                opt_json_str(old_l.as_deref()),
                opt_json_str(new_l.as_deref()),
            );
        }
        None => out.push_str("null"),
    }
    out.push_str(",\"breaches\":[");
    write_json_strings(&mut out, breaches);
    out.push_str("]}");
    out
}

/// Parses a previously emitted attribution JSON report back into memory for `--diff-causes`.
pub(crate) fn parse_attribution_json(text: &str) -> Result<AttributionReport, String> {
    let val = parse_json(text).map_err(|e| format!("invalid attribution JSON: {e}"))?;
    let schema = get_u64(&val, "schema_version").unwrap_or(0) as u32;
    if schema != ATTRIBUTION_SCHEMA_VERSION {
        return Err(format!(
            "unsupported attribution schema_version {schema} (expected {ATTRIBUTION_SCHEMA_VERSION})"
        ));
    }
    let mut class_totals: BTreeMap<ByteClass, u64> = ByteClass::ALL
        .into_iter()
        .map(|c| (c, 0u64))
        .collect();
    if let Some(JsonValue::Object(map)) = get_obj_field(&val, "class_totals") {
        for (k, v) in map {
            let class = ByteClass::parse(k)
                .ok_or_else(|| format!("unknown ByteClass `{k}` in attribution JSON"))?;
            let bytes = json_u64(v).ok_or_else(|| format!("invalid byte count for `{k}`"))?;
            class_totals.insert(class, bytes);
        }
    } else {
        return Err("attribution JSON missing `class_totals` object".to_owned());
    }
    let mut function_bytes = BTreeMap::new();
    if let Some(JsonValue::Object(map)) = get_obj_field(&val, "function_bytes") {
        for (k, v) in map {
            let bytes = json_u64(v).ok_or_else(|| format!("invalid byte count for fn `{k}`"))?;
            function_bytes.insert(k.clone(), bytes);
        }
    }
    let dynamic_libs = get_str_array(&val, "dynamic_libs");
    let debug_sections = get_str_array(&val, "debug_sections");
    let embedded_assets = get_str_array(&val, "embedded_assets");
    let first_run_downloads = parse_first_run_downloads(&val, "attribution JSON")?;
    let first_run_sum = first_run_downloads
        .iter()
        .try_fold(0u64, |acc, d| acc.checked_add(d.bytes))
        .ok_or_else(|| "attribution JSON `first_run_downloads` total overflowed u64".to_owned())?;
    let first_run_download_bytes = match get_obj_field(&val, "first_run_download_bytes") {
        Some(v) => json_u64(v)
            .ok_or_else(|| "invalid `first_run_download_bytes` in attribution JSON".to_owned())?,
        None => first_run_sum,
    };
    let (comp_raw, comp_gz) = match get_obj_field(&val, "compression") {
        Some(c) => (
            get_u64(c, "raw_bytes").unwrap_or(0),
            get_u64(c, "gzip_bytes").unwrap_or(0),
        ),
        None => (0, 0),
    };
    Ok(AttributionReport {
        schema_version: schema,
        artifact: get_str(&val, "artifact").unwrap_or("").to_owned(),
        format: get_str(&val, "format").unwrap_or("unknown").to_owned(),
        blake3: get_str(&val, "blake3").unwrap_or("").to_owned(),
        primary_raw_bytes: get_u64(&val, "primary_raw_bytes")
            .ok_or("attribution JSON missing `primary_raw_bytes`")?,
        shipped_sidecar_bytes: get_u64(&val, "shipped_sidecar_bytes").unwrap_or(0),
        shipped_total_bytes: get_u64(&val, "shipped_total_bytes")
            .ok_or("attribution JSON missing `shipped_total_bytes`")?,
        debug_sidecar_bytes: get_u64(&val, "debug_sidecar_bytes").unwrap_or(0),
        build_only_bytes: get_u64(&val, "build_only_bytes").unwrap_or(0),
        first_run_download_bytes,
        class_totals,
        function_bytes,
        source_paths: Vec::new(),
        loader: get_str(&val, "loader").map(str::to_owned),
        dynamic_libs,
        debug_sections,
        embedded_assets,
        companions: Vec::new(),
        first_run_downloads,
        compression: CompressionSummary {
            algorithm: "miniz_oxide-gzip-9",
            raw_bytes: comp_raw,
            gzip_bytes: comp_gz,
        },
        tradeoffs: Vec::new(),
        component_core_modules: get_u64(&val, "component_core_modules").unwrap_or(0) as u32,
        component_nested: get_u64(&val, "component_nested").unwrap_or(0) as u32,
    })
}

fn is_html(bytes: &[u8], path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("html") || e.eq_ignore_ascii_case("htm"))
        || bytes
            .iter()
            .take(64)
            .collect::<Vec<_>>()
            .windows(6)
            .any(|w| {
                let s = [(*w[0]).to_ascii_lowercase(), (*w[1]).to_ascii_lowercase(), (*w[2]).to_ascii_lowercase(), (*w[3]).to_ascii_lowercase(), (*w[4]).to_ascii_lowercase(), (*w[5]).to_ascii_lowercase()];
                &s == b"<!doct" || s.starts_with(b"<html")
            })
}

fn opt_json_str(s: Option<&str>) -> String {
    match s {
        Some(v) => format!("\"{}\"", json_escape(v)),
        None => "null".to_owned(),
    }
}

fn write_json_strings(out: &mut String, items: &[String]) {
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(out, "\"{}\"", json_escape(item));
    }
}

fn write_deltas(out: &mut String, deltas: &[CauseDelta]) {
    for (i, d) in deltas.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            "{{\"cause\":\"{}\",\"old_bytes\":{},\"new_bytes\":{},\"delta_bytes\":{}}}",
            json_escape(&d.cause),
            d.old_bytes,
            d.new_bytes,
            d.delta_bytes
        );
    }
}

fn get_obj_field<'a>(val: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    match val {
        JsonValue::Object(map) => map.get(key),
        _ => None,
    }
}

fn get_str<'a>(val: &'a JsonValue, key: &str) -> Option<&'a str> {
    match get_obj_field(val, key) {
        Some(JsonValue::String(s)) => Some(s.as_str()),
        _ => None,
    }
}

fn get_u64(val: &JsonValue, key: &str) -> Option<u64> {
    get_obj_field(val, key).and_then(json_u64)
}

fn json_u64(val: &JsonValue) -> Option<u64> {
    // Reject values above 2^53 so f64 parsing cannot silently round or saturate huge counts.
    const MAX_EXACT_F64_INT: f64 = 9_007_199_254_740_992.0;
    match val {
        JsonValue::Number(n)
            if n.is_finite() && *n >= 0.0 && n.fract() == 0.0 && *n <= MAX_EXACT_F64_INT =>
        {
            Some(*n as u64)
        }
        _ => None,
    }
}

fn get_str_array(val: &JsonValue, key: &str) -> Vec<String> {
    match get_obj_field(val, key) {
        Some(JsonValue::Array(items)) => items
            .iter()
            .filter_map(|v| match v {
                JsonValue::String(s) => Some(s.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use component::COMPONENT_WASM_HEADER;

    fn encode_leb_u32(mut v: u32, out: &mut Vec<u8>) {
        loop {
            let mut byte = (v & 0x7f) as u8;
            v >>= 7;
            if v != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if v == 0 {
                break;
            }
        }
    }

    fn push_section(out: &mut Vec<u8>, id: u8, payload: &[u8]) {
        out.push(id);
        encode_leb_u32(payload.len() as u32, out);
        out.extend_from_slice(payload);
    }

    fn minimal_core_wasm() -> Vec<u8> {
        let mut m = vec![0x00, b'a', b's', b'm', 0x01, 0x00, 0x00, 0x00];
        // Type section: () -> ()
        push_section(&mut m, 1, &[1, 0x60, 0, 0]);
        // Function section: 1 fn of type 0
        push_section(&mut m, 3, &[1, 0]);
        // Export section: "nop" -> func 0
        let mut exp = vec![1, 3];
        exp.extend_from_slice(b"nop");
        exp.extend_from_slice(&[0, 0]);
        push_section(&mut m, 7, &exp);
        // Code section: 1 body: 0 locals, end
        push_section(&mut m, 10, &[1, 2, 0, 0x0b]);
        m
    }

    #[test]
    fn component_parser_reconciles_every_byte_and_rejects_forged_inputs() {
        let core = minimal_core_wasm();
        let mut comp = COMPONENT_WASM_HEADER.to_vec();
        push_section(&mut comp, 1, &core);
        push_section(&mut comp, 8, &[0x01, 0x00]); // canon glue
        let mut dbg = Vec::new();
        encode_leb_u32(4, &mut dbg);
        dbg.extend_from_slice(b"name");
        dbg.extend_from_slice(&[1, 2, 3]);
        push_section(&mut comp, 0, &dbg);
        let parsed = parse_component_size(&comp).expect("valid component parses");
        assert_eq!(parsed.raw_bytes, comp.len() as u64);
        assert_eq!(parsed.core_modules.len(), 1);
        assert_eq!(parsed.glue_bytes, 2);
        assert_eq!(parsed.debug_bytes, dbg.len() as u64);

        // Corrupt nested core module header.
        let mut bad_core = COMPONENT_WASM_HEADER.to_vec();
        push_section(&mut bad_core, 1, b"\0asm\x02\0\0\0");
        assert!(parse_component_size(&bad_core).is_err());

        // Unknown section id 13.
        let mut bad_id = COMPONENT_WASM_HEADER.to_vec();
        push_section(&mut bad_id, 13, &[0]);
        assert!(parse_component_size(&bad_id).is_err());

        // Truncated section payload.
        let mut trunc = COMPONENT_WASM_HEADER.to_vec();
        trunc.extend_from_slice(&[8, 10, 1, 2]);
        assert!(parse_component_size(&trunc).is_err());
    }

    #[test]
    fn cgu_prefix_maps_to_real_owner_class_and_source_path() {
        let mut src = SourceGraph::default();
        src.symbol_paths.insert(
            "apply_checkout".to_owned(),
            vec!["main".to_owned(), "serve".to_owned(), "apply_checkout".to_owned()],
        );
        let (app_cls, app_entry) =
            classify_symbol("__slime_cgu_apply_checkout", true, 512, Some(&src));
        assert_eq!(app_cls, ByteClass::Application);
        assert_eq!(app_entry.path, vec!["main", "serve", "apply_checkout"]);

        let (dep_cls, _) =
            classify_symbol("__slime_cgu_std__http__write_resp", true, 128, Some(&src));
        assert_eq!(dep_cls, ByteClass::PrivateDependency);

        let (rt_cls, _) =
            classify_symbol("__slime_cgu_slime_http_v1_parse", true, 256, Some(&src));
        assert_eq!(rt_cls, ByteClass::ReleaseRuntime);
    }

    #[test]
    fn diff_by_cause_handles_deltas_larger_than_i64_max_without_wraparound() {
        let make = |n: u64, loader: &str| {
            let mut class_totals: BTreeMap<ByteClass, u64> =
                ByteClass::ALL.into_iter().map(|c| (c, 0u64)).collect();
            class_totals.insert(ByteClass::Application, n);
            AttributionReport {
                schema_version: ATTRIBUTION_SCHEMA_VERSION,
                artifact: "x".to_owned(),
                format: "elf".to_owned(),
                blake3: String::new(),
                primary_raw_bytes: n,
                shipped_sidecar_bytes: 0,
                shipped_total_bytes: n,
                debug_sidecar_bytes: 0,
                build_only_bytes: 0,
                first_run_download_bytes: 0,
                class_totals,
                function_bytes: BTreeMap::new(),
                source_paths: Vec::new(),
                loader: Some(loader.to_owned()),
                dynamic_libs: Vec::new(),
                debug_sections: Vec::new(),
                embedded_assets: Vec::new(),
                companions: Vec::new(),
                first_run_downloads: Vec::new(),
                compression: CompressionSummary {
                    algorithm: "miniz_oxide-gzip-9",
                    raw_bytes: n,
                    gzip_bytes: 0,
                },
                tradeoffs: Vec::new(),
                component_core_modules: 0,
                component_nested: 0,
            }
        };
        let old = make(100, "/lib/ld1.so");
        let new = make(10_000_000_000_000_000_000, "/lib/ld2.so");
        let diff = diff_by_cause(&old, &new);
        assert_eq!(diff.shipped_delta_bytes, 9_999_999_999_999_999_900i128);
        assert_eq!(
            diff.loader_changed,
            Some((Some("/lib/ld1.so".to_owned()), Some("/lib/ld2.so".to_owned())))
        );
        let json = format_cause_diff_json(&diff, &[]);
        assert!(json.contains("\"loader_changed\":{\"old\":\"/lib/ld1.so\",\"new\":\"/lib/ld2.so\"}"));
        assert!(json_u64(&JsonValue::Number(1e30)).is_none());
    }
}
