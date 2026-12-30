//! Shared source-based queries for the command line and language server.
mod wasm_symbols;
pub use wasm_symbols::write_wasm_symbols;

use slime_diagnostics::{Diagnostic, FileId, SourceMap};
use slime_hir::HirModule;
use slime_interop::*;
use slime_mir::{
    no_alloc::{allocation_paths, callees_of, ownership_cost_sites, OwnershipCostKind as MirOwnershipCostKind},
    Module,
};
use slime_pkg::{CompilePkgOptions, TargetKind};
use std::{
    collections::{BTreeMap, VecDeque},
    fs,
    path::Path,
};

/// Read an existing artifact without launching any external tools.
pub fn load_size_report(path: &Path) -> Result<SizeReport, String> {
    let bytes = fs::read(path).map_err(|e| format!("failed to read `{}`: {e}", path.display()))?;
    let label = path.display().to_string();
    if bytes.starts_with(b"\0asm") {
        let mut rep = parse_wasm_size(&bytes).map_err(|e| format!("wasm size parse failed: {e}"))?;
        wasm_symbols::resolve(path, &bytes, &mut rep)?;
        Ok(SizeReport::from_wasm(label, &rep))
    } else if bytes.starts_with(b"\x7fELF") {
        let rep = parse_elf_size(&bytes).map_err(|e| format!("elf size parse failed: {e}"))?;
        Ok(SizeReport::from_elf(label, &rep))
    } else if bytes.starts_with(&0xfeed_facfu32.to_le_bytes()) {
        parse_macho_size(label, &bytes).map_err(|e| format!("Mach-O size parse failed: {e}"))
    } else if slime_interop::is_pe_executable(&bytes) {
        slime_interop::parse_pe_size(label, &bytes).map_err(|e| format!("PE size parse failed: {e}"))
    } else if slime_interop::is_coff_archive(&bytes) {
        slime_interop::parse_coff_archive_size(label, &bytes)
            .map_err(|e| format!("COFF archive size parse failed: {e}"))
    } else if slime_interop::is_coff_object(&bytes) {
        slime_interop::parse_coff_size(label, &bytes).map_err(|e| format!("COFF size parse failed: {e}"))
    } else {
        Err(format!(
            "`{}` has an unsupported format (expected WebAssembly, ELF, thin 64-bit Mach-O, PE, COFF object, or COFF archive)",
            path.display()
        ))
    }
}

/// Checked program, including the caller's current buffer when invoked by the editor.
pub struct Program {
    hir: HirModule,
    check: slime_check::CheckResult,
    sources: SourceMap,
    path: String,
    package: String,
    target: InspectTarget,
}

fn errors(ds: Vec<Diagnostic>) -> String {
    ds.into_iter()
        .map(|d| d.message)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Parse a query target without silently falling back for unknown names.
pub fn target(name: &str) -> Result<InspectTarget, String> {
    InspectTarget::parse(name)
        .ok_or_else(|| format!("unknown target `{name}`, expected native or web"))
}

struct SymbolPath {
    chain: Vec<String>,
    category: ByteCategory,
}

impl Program {
    /// Load a package graph, file, or unsaved document.
    pub fn load(path: &str, buffer: Option<&str>, platform: &str) -> Result<Self, String> {
        let target = target(platform)?;
        let kind = match target {
            InspectTarget::Native => TargetKind::Native,
            InspectTarget::Web => TargetKind::Web,
        };
        let p = Path::new(path);
        if buffer.is_none() && (p.is_dir() || p.ends_with("slime.toml")) {
            let dir = if p.is_dir() {
                p
            } else {
                p.parent().ok_or("missing package directory")?
            };
            let pkg = slime_pkg::compile_package(
                dir,
                &CompilePkgOptions {
                    target: kind,
                    offline: true,
                    ..Default::default()
                },
            )
            .map_err(errors)?;
            return Ok(Self {
                path: path.into(),
                package: pkg.graph.root_name,
                sources: pkg.sources,
                hir: pkg.hir,
                check: pkg.check,
                target,
            });
        }
        let text = match buffer {
            Some(s) => s.to_owned(),
            None => fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?,
        };
        let (hir, check) =
            slime_lower::compile_source_for_target(&text, kind.pointer_width()).map_err(errors)?;
        let mut sources = SourceMap::new();
        sources.add_file(path, text);
        let package = p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("main")
            .replace('-', "_");
        Ok(Self {
            path: path.into(),
            package,
            sources,
            hir,
            check,
            target,
        })
    }

    /// Resolve named records and enums, including types private to a module.
    pub fn layout(&self, name: &str, json: bool) -> Result<String, String> {
        let (id, span) = self
            .hir
            .structs
            .values()
            .map(|d| (&d.name, d.def_id, d.span))
            .chain(self.hir.enums.values().map(|d| (&d.name, d.def_id, d.span)))
            .find_map(|(n, id, s)| (n == name).then_some((id, s)))
            .ok_or_else(|| format!("unknown type `{name}`"))?;
        let m = slime_lower::inspect_type("layout", &self.hir, id).map_err(errors)?;
        let file = self
            .sources
            .get(span.file)
            .ok_or("unknown declaration file")?
            .name();
        let range = (span.start, span.end);
        let r = if let Some(i) = m.structs.iter().position(|s| s.name == name) {
            build_struct_layout_report(
                &m,
                StructId(i),
                self.target,
                &self.package,
                file,
                range,
                None,
            )
        } else if let Some(i) = m.enums.iter().position(|s| s.name == name) {
            build_enum_layout_report(&m, EnumId(i), self.target, &self.package, file, range)
        } else {
            return Err(format!("no value layout for opaque handle `{name}`"));
        }
        .map_err(|e| e.to_string())?;
        Ok(if json {
            format_type_layout_json(&r)
        } else {
            format_type_layout_human(&r)
        })
    }

    fn mir(&self) -> Result<Module, String> {
        slime_lower::lower_to_mir(&self.package, &self.hir, &self.check).map_err(errors)
    }

    /// Report the same shortest paths used to enforce allocation restrictions.
    pub fn allocations(
        &self,
        name: Option<&str>,
        offset: Option<u32>,
        json: bool,
    ) -> Result<String, String> {
        let m = self.mir()?;
        let mut chains = Vec::new();
        let mut ownership_costs = Vec::new();
        let mut selected = None;
        for f in &m.functions {
            if name.is_some_and(|n| n != f.name)
                || offset.is_some_and(|o| o < f.span.start || o >= f.span.end)
            {
                continue;
            }
            if offset.is_some() || name.is_some() {
                selected = Some(f.name.clone());
            }
            for site in ownership_cost_sites(&m, f) {
                let (file, line, col) = match self.sources.get(FileId(site.span.file)) {
                    Some(source) => {
                        let loc = source.line_col(site.span.start);
                        (source.name().into(), loc.line as u32, loc.column as u32)
                    }
                    None => ("<synthetic>".into(), 0, 0),
                };
                let kind = match site.kind {
                    MirOwnershipCostKind::LargeCopy => OwnershipCostKind::LargeCopy,
                    MirOwnershipCostKind::BorrowView => OwnershipCostKind::BorrowView,
                    MirOwnershipCostKind::RuntimeAliasCheck => OwnershipCostKind::RuntimeAliasCheck,
                    MirOwnershipCostKind::SharedAtomic => OwnershipCostKind::SharedAtomic,
                    MirOwnershipCostKind::BoxDyn => OwnershipCostKind::BoxDyn,
                };
                ownership_costs.push(OwnershipCostEntry {
                    func_name: f.name.clone(),
                    kind,
                    op: site.op.into(),
                    estimated_bytes: site.estimated_bytes,
                    allocates: site.allocates,
                    atomic: site.atomic,
                    note: site.note.into(),
                    file,
                    line,
                    col,
                    span: (site.span.start, site.span.end),
                });
            }
            for site in allocation_paths(&m, f) {
                let mut call_chain = Vec::new();
                for (id, span) in site.hops {
                    let func = &m.functions[id.index()];
                    let source = self
                        .sources
                        .get(FileId(span.file))
                        .ok_or_else(|| format!("missing source for {}", func.name))?;
                    let loc = source.line_col(span.start);
                    call_chain.push(CallHop {
                        func_name: func.name.clone(),
                        package: self.package.clone(),
                        file: source.name().into(),
                        line: loc.line as u32,
                        col: loc.column as u32,
                        span: (span.start, span.end),
                    });
                }
                chains.push(AllocationChain {
                    root_fn: f.name.clone(),
                    violates_no_alloc: f.is_no_alloc || f.gpu_stage.is_some(),
                    alloc_kind: site.kind.into(),
                    call_chain,
                    generic_specialization: None,
                    suggested_alternative: suggested_alternative_for(site.kind).into(),
                });
            }
        }
        if (name.is_some() || offset.is_some()) && selected.is_none() {
            return Err("no matching function at the requested location".into());
        }
        let report = AllocationReport {
            schema_version: COST_REPORT_SCHEMA_VERSION,
            source_file: self.path.clone(),
            target_fn: selected,
            allocation_free: chains.is_empty(),
            chains,
            ownership_costs,
        };
        Ok(if json {
            format_allocation_report_json(&report)
        } else {
            format_allocation_report_human(&report)
        })
    }

    fn paths(&self) -> Result<BTreeMap<String, SymbolPath>, String> {
        let m = self.mir()?;
        let mut queue = VecDeque::new();
        let mut paths = BTreeMap::new();
        let explicit = self.hir.fns.values().any(|f| f.attrs.export.is_some());
        for f in &m.functions {
            let export = self
                .hir
                .fns
                .values()
                .find(|h| h.owner.is_none() && h.trait_id.is_none() && h.name == f.name)
                .and_then(|h| h.attrs.export.as_ref());
            if f.name == "main" || export.is_some() || (!explicit && f.is_pub) {
                let alias = export.and_then(|a| a.as_ref()).unwrap_or(&f.name);
                let mut path = vec![alias.clone()];
                if alias != &f.name {
                    paths.insert(alias.clone(), path.clone());
                    path.push(f.name.clone());
                }
                paths.insert(f.name.clone(), path);
                queue.push_back(f.id);
            }
        }
        while let Some(id) = queue.pop_front() {
            let f = &m.functions[id.index()];
            for (to, _) in callees_of(f).0 {
                let next = &m.functions[to.index()].name;
                if !paths.contains_key(next) {
                    let mut chain = paths[&f.name].clone();
                    chain.push(next.clone());
                    paths.insert(next.clone(), chain);
                    queue.push_back(to);
                }
            }
        }
        Ok(paths.into_iter().map(|(name, chain)| {
            let owner = m.specializations.get(&name)
                .map_or(name.as_str(), |cost| cost.template.as_str());
            let category = if owner.starts_with("__pkg_") {
                ByteCategory::PrivateDependency
            } else {
                ByteCategory::Application
            };
            (name, SymbolPath { chain, category })
        }).collect())
    }
}

/// Attribute only measured symbol sizes with matching source paths.
pub fn explain_size(
    binary: &str,
    source: Option<(&str, Option<&str>)>,
    platform: Option<&str>,
    json: bool,
) -> Result<String, String> {
    let report = load_size_report(Path::new(binary))?;
    let actual = if report.kind == SizeKind::Wasm {
        InspectTarget::Web
    } else {
        InspectTarget::Native
    };
    if let Some(t) = platform {
        if target(t)? != actual {
            return Err("target does not match artifact format".into());
        }
    }
    let mut reasons = Vec::new();
    let mut categories = BTreeMap::new();
    if let Some((path, text)) = source {
        let paths = Program::load(path, text, actual.as_str())?.paths()?;
        for symbol in &report.functions {
            if let Some(path) = paths.get(&symbol.name) {
                let category = path.category;
                categories.insert(symbol.name.clone(), category);
                reasons.push(InclusionReason {
                    subject: symbol.name.clone(),
                    category,
                    linked_bytes: symbol.bytes,
                    root_export: path.chain[0].clone(),
                    first_path: path.chain.clone(),
                });
            }
        }
    }
    let r = build_size_why_report(&report, "unknown", None, reasons, Vec::new(), &categories);
    r.verify_invariants()?;
    Ok(if json {
        format_size_why_json(&r)
    } else {
        format_size_why_human(&r)
    })
}
