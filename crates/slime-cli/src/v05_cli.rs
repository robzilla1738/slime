//! Unified v0.5 CLI handlers: `gpu cost`, `bind`, `audit`, `add`, `publish --dry-run`,
//! `.slimerun` crash capture, `open`, `query <.slimerun>`, `dap`, `prove`, and `keep <.slimerun>`.

mod assertion;
mod assertion_operands;
pub(crate) mod request;
mod schedules;
pub(crate) use schedules::Exploration;
mod trace;
pub(crate) use trace::VmRecording;

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use slime_debug::checkpoint::{
    CapEvent, SessionMeta, SessionTrace, SourceLoc, TraceOp, TrapInfo, TrapKind,
};
use slime_debug::provenance::WatchRange;
use slime_debug::query::{execute_query, QueryKind};
use slime_diagnostics::SourceMap;
use slime_gpu::{analyze_gpu_cost, GpuCostConfig};
use slime_interop::audit::{
    build_audit_report, format_audit_human, format_audit_json, AuditFidelity, AuditPackage,
    AuditParam, AuditSymbol, PointerKind,
};
use slime_interop::bind::{bind_header_to_package, BindOptions};
use slime_lower::BuildProfile;
use slime_lsp::json::{parse_json, JsonValue};
use slime_pkg::{
    add_package_with_grants, compare_upgrade, compile_package_with_sources, compute_trust_card,
    parse_toml, resolve_package_graph, sha256, AddGrants, AddRequest, CompilePkgOptions, TargetKind,
};
use slime_replay::slimerun::{
    decode_slimerun_bin, encode_slimerun_bin, ReplayFidelity, RunEvent, RunEventKind,
    SlimerunArchive, SlimerunHeader,
};
use slime_replay::clock::ClockTape;
use slime_replay::releases::ReleaseGuard;
use slime_replay::PropValue;
use slime_syntax::ast::{GenericArg, Item, ItemKind, TypeExpr, TypeKind};
use slime_syntax::{parse_with_edition, Edition};
use slime_vm::{Value, Vm, VmError};

use crate::commands::{
    compile_verified_mir, json_escape, module_stem, parse_typed_arg, read_source,
    resolve_package_dir,
};

// ---------- T22: `slime gpu cost` ----------

pub(crate) fn cmd_gpu_cost(target: &str, json: bool) -> Result<i32, String> {
    let text = gpu_cost_render(target, json)?;
    if json {
        println!("{text}");
    } else {
        print!("{text}");
    }
    Ok(0)
}

pub(crate) fn gpu_cost_render(target: &str, json: bool) -> Result<String, String> {
    let gpu_mod = if let Some(pkg_dir) = resolve_package_dir(target) {
        let mut sources = SourceMap::new();
        let pkg = compile_package_with_sources(
            &pkg_dir,
            &CompilePkgOptions {
                target: TargetKind::Native,
                profile: BuildProfile::Dev,
                locked: false,
                offline: true,
                ..Default::default()
            },
            &mut sources,
        )
        .map_err(|diags| {
            diags
                .into_iter()
                .map(|d| d.message)
                .collect::<Vec<_>>()
                .join("\n")
        })?;
        pkg.gpu
            .ok_or_else(|| format!("package `{target}` defines no `@gpu` entry points"))?
    } else {
        let src = read_source(target)?;
        crate::commands::compile_gpu_source(target, &src, json)?
    };

    let report = analyze_gpu_cost(&gpu_mod, &GpuCostConfig::default());
    Ok(if json {
        report.to_json()
    } else {
        report.render_table()
    })
}

// ---------- T13: `slime bind` & `slime audit` ----------

pub(crate) fn cmd_bind(
    header: &str,
    out_dir: &str,
    name: Option<&str>,
    lib: Option<&str>,
    json: bool,
) -> Result<i32, String> {
    let pkg_name = name
        .map(str::to_owned)
        .unwrap_or_else(|| module_stem(header));
    let mut opts = BindOptions::new(header, &pkg_name, out_dir);
    opts.link_lib = lib.map(str::to_owned);
    let res = bind_header_to_package(&opts).map_err(|e| e.to_string())?;
    let audit = &res.audit;
    if json {
        println!(
            r#"{{"schema_version":1,"package":"{}","out_dir":"{}","functions":{},"structs":{},"enums":{},"linear_handles":{},"audit":{}}}"#,
            json_escape(&res.header.package_name),
            json_escape(out_dir),
            res.header.functions.len(),
            res.header.structs.len(),
            res.header.enums.len(),
            res.header.linear_handles.len(),
            format_audit_json(audit)
        );
    } else {
        println!(
            "bound `{}` -> `{}` ({} fn(s), {} struct(s), {} enum(s), {} @linear handle pair(s))",
            header,
            out_dir,
            res.header.functions.len(),
            res.header.structs.len(),
            res.header.enums.len(),
            res.header.linear_handles.len()
        );
        print!("{}", format_audit_human(audit));
    }
    Ok(0)
}

pub(crate) fn cmd_verify(
    target: Option<&str>,
    strict: bool,
    forbid_trusted: bool,
    json: bool,
) -> Result<i32, String> {
    let path = Path::new(target.unwrap_or("."));
    let report = slime_pkg::verify_trust_path(
        path,
        slime_pkg::TrustVerifyOptions {
            strict,
            forbid_trusted,
        },
    )?;
    if json {
        print!("{}", slime_pkg::format_trust_verify_json(&report));
    } else {
        print!("{}", slime_pkg::format_trust_verify_human(&report));
    }
    Ok(if report.passed(strict) { 0 } else { 1 })
}

pub(crate) fn cmd_audit_trusted(target: Option<&str>, json: bool) -> Result<i32, String> {
    let path = target.unwrap_or(".");
    let report = audit_trusted_target(path)?;
    if let Some(warning) = &report.analysis_warning {
        eprintln!("warning: slime audit --trusted fell back to AST scan: {warning}");
    }
    if json {
        print!("{}", slime_mir::trusted::format_trusted_json(&report));
    } else {
        print!("{}", slime_mir::trusted::format_trusted_human(&report));
    }
    Ok(0)
}

fn find_repo_root_for_audit(target: &Path) -> Option<PathBuf> {
    let mut seeds = Vec::new();
    if let Ok(abs) = fs::canonicalize(target) {
        seeds.push(abs);
    }
    if let Ok(cwd) = std::env::current_dir() {
        seeds.push(cwd);
    }
    for seed in seeds {
        for anc in seed.ancestors() {
            if anc.join("runtime/slime-rt-c/slime_rt.c").is_file()
                && anc.join(slime_mir::trusted::TRUSTED_INVENTORY_PATH).is_file()
            {
                return Some(anc.to_path_buf());
            }
        }
    }
    None
}

fn add_capability_fallback_symbols(
    caps: &BTreeSet<String>,
    origin: &str,
    inventory: &[slime_mir::trusted::TrustedPrimitive],
    sym_reasons: &mut std::collections::BTreeMap<String, BTreeSet<String>>,
    unregistered: &mut BTreeSet<String>,
) {
    for cap in caps {
        if let Some(prefix) = slime_mir::trusted::audit::capability_symbol_prefix(cap) {
            let reason = format!("{origin} -> uses {{ {cap} }} (compile failed: AST fallback)");
            let mut matched = false;
            for entry in inventory {
                if entry.symbol.starts_with(prefix)
                    || (cap == "Net" && entry.symbol == "slime_net_ffi_exports")
                {
                    sym_reasons
                        .entry(entry.symbol.clone())
                        .or_default()
                        .insert(reason.clone());
                    matched = true;
                }
            }
            if !matched {
                unregistered.insert(format!("capability:{cap} ({reason})"));
            }
        } else {
            unregistered.insert(format!("capability:{cap} ({origin} -> uses {{ {cap} }})"));
        }
    }
}

fn load_trusted_inventory() -> Result<Vec<slime_mir::trusted::TrustedPrimitive>, String> {
    use std::io::Read as _;
    const PACKED: &[u8] = include_bytes!("../../slime-mir/src/trusted/inventory.tsv.gz");
    let mut text = String::new();
    flate2::read::GzDecoder::new(PACKED)
        .read_to_string(&mut text)
        .map_err(|e| format!("failed to decompress trusted inventory: {e}"))?;
    slime_mir::trusted::parse_inventory_str(&text)
}

fn audit_trusted_target(path: &str) -> Result<slime_mir::trusted::TrustedAuditReport, String> {
    let inventory = load_trusted_inventory()?;
    let attach_counts = |report: slime_mir::trusted::TrustedAuditReport, declass: Vec<String>| {
        let report = report.with_declassifications(declass);
        if let Some(root) = find_repo_root_for_audit(Path::new(path)) {
            report.with_line_counts(slime_mir::trusted::count_runtime_c_lines(&root))
        } else {
            report
        }
    };

    if let Some(pkg_dir) = resolve_package_dir(path) {
        let mut sources = SourceMap::new();
        match compile_package_with_sources(
            &pkg_dir,
            &CompilePkgOptions {
                target: TargetKind::Native,
                profile: BuildProfile::Dev,
                locked: false,
                offline: true,
                ..Default::default()
            },
            &mut sources,
        ) {
            Ok(pkg) => {
                let mut declass = Vec::new();
                for name in &pkg.graph.topo_order {
                    if let Some(rp) = pkg.graph.packages.get(name) {
                        for (file_path, src) in rp.source_snapshot() {
                            let label = file_path
                                .strip_prefix(&rp.root)
                                .unwrap_or(file_path)
                                .to_string_lossy()
                                .replace('\\', "/");
                            scan_declassifications_in_source(&format!("{}/{label}", rp.name), src, &mut declass);
                        }
                    }
                }
                return Ok(attach_counts(
                    slime_mir::trusted::audit_mir_module(path, &pkg.mir, &inventory)?,
                    declass,
                ));
            }
            Err(diags) => {
                let err_summary = diags
                    .first()
                    .map(|d| d.message.clone())
                    .unwrap_or_else(|| "package failed to compile".to_owned());
                let (report, _) = audit_target_with_links(path)?;
                let mut declass = Vec::new();
                if let Ok(graph) = resolve_package_graph(&pkg_dir, TargetKind::Native) {
                    for name in &graph.topo_order {
                        if let Some(rp) = graph.packages.get(name) {
                            for (file_path, src) in rp.source_snapshot() {
                                let label = file_path
                                    .strip_prefix(&rp.root)
                                    .unwrap_or(file_path)
                                    .to_string_lossy()
                                    .replace('\\', "/");
                                scan_declassifications_in_source(&format!("{}/{label}", rp.name), src, &mut declass);
                            }
                        }
                    }
                }
                let mut sym_reasons = std::collections::BTreeMap::new();
                let mut unregistered = BTreeSet::new();
                for pkg in &report.trusted_packages {
                    for sym in &pkg.symbols {
                        sym_reasons
                            .entry(sym.name.clone())
                            .or_insert_with(BTreeSet::new)
                            .insert(format!("pkg:{} -> extern \"c\" {}", pkg.name, sym.name));
                    }
                    let caps: BTreeSet<String> = pkg.capabilities.iter().cloned().collect();
                    add_capability_fallback_symbols(
                        &caps,
                        &format!("pkg:{}", pkg.name),
                        &inventory,
                        &mut sym_reasons,
                        &mut unregistered,
                    );
                }
                return Ok(attach_counts(
                    slime_mir::trusted::audit_from_symbols(
                        path,
                        "ast_fallback",
                        &inventory,
                        sym_reasons,
                        unregistered,
                    )?
                    .with_warning(err_summary),
                    declass,
                ));
            }
        }
    }

    let src = read_source(path)?;
    let mut declass = Vec::new();
    scan_declassifications_in_source(path, &src, &mut declass);
    match compile_verified_mir(path, &src) {
        Ok(mir) => Ok(attach_counts(
            slime_mir::trusted::audit_mir_module(path, &mir, &inventory)?,
            declass,
        )),
        Err(err) => {
            let err_summary = err.lines().next().unwrap_or("source failed to compile").to_owned();
            let mut syms = Vec::new();
            let mut caps = BTreeSet::new();
            let edition = slime_pkg::Manifest::source_edition(Path::new(path))?;
            scan_source_audit(&src, edition, &mut syms, &mut caps);
            let mut sym_reasons = std::collections::BTreeMap::new();
            let mut unregistered = BTreeSet::new();
            for sym in syms {
                sym_reasons
                    .entry(sym.name.clone())
                    .or_insert_with(BTreeSet::new)
                    .insert(format!("file:{path} -> extern \"c\" {}", sym.name));
            }
            add_capability_fallback_symbols(
                &caps,
                &format!("file:{path}"),
                &inventory,
                &mut sym_reasons,
                &mut unregistered,
            );
            Ok(attach_counts(
                slime_mir::trusted::audit_from_symbols(
                    path,
                    "ast_fallback",
                    &inventory,
                    sym_reasons,
                    unregistered,
                )?
                .with_warning(err_summary),
                declass,
            ))
        }
    }
}

/// Scans Slime source outside comments and non-interpolated string/char literals for
/// explicit `Secret.declassify_*` and `.expose_secret` boundaries (D05/C06 audit trail).
/// Char-boundary safe across arbitrary UTF-8; descends into format-string `{...}`
/// interpolations and ignores whitespace/comments between receiver, `.`, and method.
fn scan_declassifications_in_source(label: &str, src: &str, out: &mut Vec<String>) {
    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Tok {
        Ident(String),
        Dot,
        Other,
    }

    let mut chars = src.chars().peekable();
    let mut line = 1usize;
    let mut in_str = false;
    let mut interp_braces: Vec<usize> = Vec::new();
    let mut tokens: Vec<(usize, Tok)> = Vec::new();

    while let Some(ch) = chars.next() {
        if in_str {
            match ch {
                '\n' => line += 1,
                '\\' => {
                    if let Some(esc) = chars.next() {
                        if esc == '\n' {
                            line += 1;
                        }
                    }
                }
                '"' => in_str = false,
                '{' => {
                    if chars.peek() == Some(&'{') {
                        chars.next();
                    } else {
                        interp_braces.push(0);
                        in_str = false;
                    }
                }
                '}' if chars.peek() == Some(&'}') => {
                    chars.next();
                }
                _ => {}
            }
            continue;
        }

        match ch {
            '\n' => line += 1,
            c if c.is_whitespace() => {}
            '/' if chars.peek() == Some(&'/') => {
                chars.next();
                for c in chars.by_ref() {
                    if c == '\n' {
                        line += 1;
                        break;
                    }
                }
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut depth = 1usize;
                while depth > 0 {
                    let Some(c) = chars.next() else { break };
                    if c == '\n' {
                        line += 1;
                    } else if c == '/' && chars.peek() == Some(&'*') {
                        chars.next();
                        depth += 1;
                    } else if c == '*' && chars.peek() == Some(&'/') {
                        chars.next();
                        depth -= 1;
                    }
                }
            }
            '"' => {
                in_str = true;
                tokens.push((line, Tok::Other));
            }
            '\'' => {
                while let Some(c) = chars.next() {
                    if c == '\n' {
                        line += 1;
                    } else if c == '\\' {
                        if let Some(esc) = chars.next() {
                            if esc == '\n' {
                                line += 1;
                            }
                        }
                    } else if c == '\'' {
                        break;
                    }
                }
                tokens.push((line, Tok::Other));
            }
            '{' => {
                if let Some(top) = interp_braces.last_mut() {
                    *top += 1;
                }
                tokens.push((line, Tok::Other));
            }
            '}' => {
                if let Some(top) = interp_braces.last_mut() {
                    if *top == 0 {
                        interp_braces.pop();
                        in_str = true;
                        continue;
                    }
                    *top -= 1;
                }
                tokens.push((line, Tok::Other));
            }
            '.' => tokens.push((line, Tok::Dot)),
            c if c.is_alphanumeric() || c == '_' => {
                let start_line = line;
                let mut ident = String::new();
                ident.push(c);
                while let Some(&p) = chars.peek() {
                    if p.is_alphanumeric() || p == '_' {
                        ident.push(p);
                        chars.next();
                    } else {
                        break;
                    }
                }
                tokens.push((start_line, Tok::Ident(ident)));
            }
            _ => tokens.push((line, Tok::Other)),
        }
    }

    let mut idx = 0usize;
    while idx < tokens.len() {
        if idx + 2 < tokens.len() {
            if let (
                (secret_line, Tok::Ident(recv)),
                (_, Tok::Dot),
                (_, Tok::Ident(method)),
            ) = (&tokens[idx], &tokens[idx + 1], &tokens[idx + 2])
            {
                if recv == "Secret"
                    && (method == "declassify_ct_bit" || method == "declassify_ciphertext")
                {
                    out.push(format!("{label}:{secret_line} Secret.{method}"));
                    idx += 3;
                    continue;
                }
            }
        }
        if idx + 1 < tokens.len() {
            if let ((_, Tok::Dot), (method_line, Tok::Ident(method))) =
                (&tokens[idx], &tokens[idx + 1])
            {
                if method == "expose_secret" {
                    out.push(format!("{label}:{method_line} .expose_secret"));
                    idx += 2;
                    continue;
                }
            }
        }
        idx += 1;
    }
}

pub(crate) fn cmd_audit(target: Option<&str>, json: bool) -> Result<i32, String> {
    let path = target.unwrap_or(".");
    let (report, links) = audit_target_with_links(path)?;
    if json {
        let raw = format_audit_json(&report);
        let links_json = links
            .iter()
            .map(|l| format!("\"{}\"", json_escape(l)))
            .collect::<Vec<_>>()
            .join(", ");
        if let Some(prefix) = raw.trim_end().strip_suffix('}') {
            let prefix = prefix.trim_end();
            let sep = if prefix.ends_with('{') { "\n" } else { ",\n" };
            println!("{prefix}{sep}  \"links\": [{links_json}]\n}}");
        } else {
            println!("{raw}");
        }
    } else {
        print!("{}", format_audit_human(&report));
        if !links.is_empty() {
            println!("links: [{}]", links.join(", "));
        }
    }
    Ok(0)
}

pub(crate) fn audit_target(path: &str) -> Result<slime_interop::audit::AuditReport, String> {
    audit_target_with_links(path).map(|(report, _)| report)
}

fn audit_target_with_links(
    path: &str,
) -> Result<(slime_interop::audit::AuditReport, Vec<String>), String> {
    let mut pkgs = Vec::new();
    let mut links = Vec::new();
    if let Some(pkg_dir) = resolve_package_dir(path) {
        // Resolve manifest + dependency graph without requiring full type-check so
        // untrusted or freshly-bound FFI packages can always be audited.
        let graph = resolve_package_graph(&pkg_dir, TargetKind::Native).map_err(|diags| {
            diags
                .into_iter()
                .map(|d| d.message)
                .collect::<Vec<_>>()
                .join("\n")
        })?;
        links = crate::ffi_links::collect_declared_links(&graph);
        for name in &graph.topo_order {
            let rp = &graph.packages[name];
            let declared_trusted = rp.manifest.package.as_ref().is_some_and(|m| m.trusted);
            let mut syms = Vec::new();
            let mut caps: BTreeSet<String> = rp.direct_capabilities.clone();
            for (_, src) in rp.source_snapshot() {
                scan_source_audit(src, rp.edition(), &mut syms, &mut caps);
            }
            if declared_trusted || !syms.is_empty() {
                pkgs.push(AuditPackage {
                    name: rp.name.clone(),
                    trusted: declared_trusted,
                    source_header: None,
                    capabilities: caps.into_iter().collect(),
                    symbols: syms,
                    linear_handles: Vec::new(),
                    skipped_symbols: Vec::new(),
                });
            }
        }
    } else {
        let src = read_source(path)?;
        let mut syms = Vec::new();
        let mut caps = BTreeSet::new();
        let edition = slime_pkg::Manifest::source_edition(Path::new(path))?;
        scan_source_audit(&src, edition, &mut syms, &mut caps);
        pkgs.push(AuditPackage {
            name: module_stem(path),
            trusted: !syms.is_empty(),
            source_header: None,
            capabilities: caps.into_iter().collect(),
            symbols: syms,
            linear_handles: Vec::new(),
            skipped_symbols: Vec::new(),
        });
    }
    Ok((build_audit_report(pkgs), links))
}

fn scan_source_audit(src: &str, edition: Edition, out_syms: &mut Vec<AuditSymbol>, out_caps: &mut BTreeSet<String>) {
    let parsed = parse_with_edition(slime_diagnostics::FileId(0), src, edition);
    scan_items_audit(&parsed.module.items, out_syms, out_caps);
}

fn scan_items_audit(
    items: &[Item],
    out_syms: &mut Vec<AuditSymbol>,
    out_caps: &mut BTreeSet<String>,
) {
    for item in items {
        match &item.kind {
            ItemKind::Mod(m) => {
                if let Some(body) = &m.body {
                    scan_items_audit(body, out_syms, out_caps);
                }
            }
            ItemKind::Trait(t) => scan_items_audit(&t.items, out_syms, out_caps),
            ItemKind::Impl(im) => scan_items_audit(&im.items, out_syms, out_caps),
            ItemKind::Fn(f) => {
                if let Some(needs) = &f.needs {
                    for p in &needs.capabilities {
                        out_caps.insert(path_text(p));
                    }
                }
            }
            ItemKind::Extern(ext) => {
                for sub in &ext.items {
                    if let ItemKind::Fn(f) = &sub.kind {
                        let mut params = Vec::new();
                        let mut raw_ptr_count = 0usize;
                        let mut has_mut_ptr = false;
                        let mut has_callback = false;
                        for prm in &f.params {
                            let (ty_str, pk) = match &prm.ty {
                                Some(t) => (format_ty(t), classify_ptr_kind(t)),
                                None => ("Self".to_owned(), None),
                            };
                            if let Some(kind) = pk {
                                raw_ptr_count += 1;
                                has_mut_ptr |= kind == PointerKind::MutPtr;
                                has_callback |= kind == PointerKind::Callback;
                            }
                            params.push(AuditParam {
                                name: prm.name.name.clone(),
                                ty: ty_str,
                                pointer_kind: pk,
                            });
                        }
                        let (ret_ty, ret_pointer_kind) = match &f.ret {
                            Some(rt) => {
                                let pk = classify_ptr_kind(rt);
                                if let Some(kind) = pk {
                                    raw_ptr_count += 1;
                                    has_mut_ptr |= kind == PointerKind::MutPtr;
                                    has_callback |= kind == PointerKind::Callback;
                                }
                                (format_ty(rt), pk)
                            }
                            None => ("()".to_owned(), None),
                        };
                        let (fidelity, reason) = if has_mut_ptr || has_callback {
                            (
                                AuditFidelity::BoundaryTainted,
                                "exposes mutable pointer or callback across FFI boundary".to_owned(),
                            )
                        } else {
                            (
                                AuditFidelity::ValueLogged,
                                "arguments and return are value-loggable".to_owned(),
                            )
                        };
                        out_syms.push(AuditSymbol {
                            name: f.name.name.clone(),
                            params,
                            ret_ty,
                            ret_pointer_kind,
                            raw_ptr_count,
                            has_mut_ptr,
                            has_callback,
                            capability: None,
                            fidelity,
                            reason,
                        });
                    }
                }
            }
            _ => {}
        }
    }
}

fn path_text(p: &slime_syntax::ast::Path) -> String {
    p.segments
        .iter()
        .map(|s| s.ident.name.as_str())
        .collect::<Vec<_>>()
        .join(".")
}

fn format_ty(ty: &TypeExpr) -> String {
    match &ty.kind {
        TypeKind::Path(p) => {
            let base = path_text(p);
            if let Some(last) = p.segments.last() {
                if !last.generics.is_empty() {
                    let args: Vec<String> = last
                        .generics
                        .iter()
                        .map(|g| match g {
                            GenericArg::Type(t) => format_ty(t),
                            GenericArg::Const(_) => "_".to_owned(),
                        })
                        .collect();
                    return format!("{base}<{}>", args.join(", "));
                }
            }
            base
        }
        TypeKind::Fn { .. } => "fn(...)".to_owned(),
        TypeKind::Slice(inner) => format!("[{}]", format_ty(inner)),
        TypeKind::Array { elem, .. } => format!("[{}; _]", format_ty(elem)),
        TypeKind::Tuple(elems) => format!(
            "({})",
            elems.iter().map(format_ty).collect::<Vec<_>>().join(", ")
        ),
        TypeKind::Refined { base, .. } => format_ty(base),
        TypeKind::Attributed { inner, .. } => format_ty(inner),
        TypeKind::Infer => "_".to_owned(),
        TypeKind::Error => "<error>".to_owned(),
    }
}

fn merge_ptr_kind(a: Option<PointerKind>, b: Option<PointerKind>) -> Option<PointerKind> {
    match (a, b) {
        (Some(PointerKind::MutPtr), _) | (_, Some(PointerKind::MutPtr)) => Some(PointerKind::MutPtr),
        (Some(PointerKind::Callback), _) | (_, Some(PointerKind::Callback)) => {
            Some(PointerKind::Callback)
        }
        (Some(PointerKind::ConstPtr), _) | (_, Some(PointerKind::ConstPtr)) => {
            Some(PointerKind::ConstPtr)
        }
        (None, None) => None,
    }
}

fn classify_ptr_kind(ty: &TypeExpr) -> Option<PointerKind> {
    match &ty.kind {
        TypeKind::Fn { params, ret, .. } => {
            let mut best = Some(PointerKind::Callback);
            for p in params {
                best = merge_ptr_kind(best, classify_ptr_kind(&p.ty));
            }
            if let Some(r) = ret {
                best = merge_ptr_kind(best, classify_ptr_kind(r));
            }
            best
        }
        TypeKind::Path(p) => {
            let mut best = None;
            for seg in &p.segments {
                let seg_kind = match seg.ident.name.as_str() {
                    "MutPtr" => Some(PointerKind::MutPtr),
                    "Ptr" => Some(PointerKind::ConstPtr),
                    _ => None,
                };
                best = merge_ptr_kind(best, seg_kind);
                for g in &seg.generics {
                    if let GenericArg::Type(inner) = g {
                        best = merge_ptr_kind(best, classify_ptr_kind(inner));
                    }
                }
            }
            best
        }
        TypeKind::Tuple(elems) => elems
            .iter()
            .fold(None, |acc, e| merge_ptr_kind(acc, classify_ptr_kind(e))),
        TypeKind::Array { elem, .. } | TypeKind::Slice(elem) => classify_ptr_kind(elem),
        TypeKind::Refined { base, .. } => classify_ptr_kind(base),
        TypeKind::Attributed { inner, .. } => classify_ptr_kind(inner),
        TypeKind::Infer | TypeKind::Error => None,
    }
}

// ---------- T23: `slime add` & `slime publish --dry-run` ----------

#[allow(clippy::too_many_arguments)]
pub(crate) fn cmd_add(
    source: &str,
    client_path: &str,
    rev: Option<&str>,
    registry: Option<&str>,
    pubkey: Option<&str>,
    caps: &[String],
    allow_trusted: bool,
    json: bool,
) -> Result<i32, String> {
    let client = Path::new(client_path);
    let req = if let Some(reg_dir) = registry {
        let (name, ver_str) = source
            .split_once('@')
            .ok_or_else(|| format!("registry dependency `{source}` must be formatted as `<name>@<version>`"))?;
        let version = ver_str
            .parse::<semver::Version>()
            .map_err(|e| format!("invalid semver version `{ver_str}`: {e}"))?;
        AddRequest::Registry {
            registry: PathBuf::from(reg_dir),
            name: name.to_owned(),
            version,
            trusted_pubkey_hex: pubkey.map(str::to_owned),
        }
    } else {
        let git_rev = rev.unwrap_or("HEAD").to_owned();
        AddRequest::Git {
            url: source.to_owned(),
            rev: git_rev,
            ed25519_pubkey: None,
            ed25519_sig: None,
        }
    };
    let grants = AddGrants {
        capabilities: caps.to_vec(),
        allow_trusted,
        allow_links: None,
        allow_host_tools: Vec::new(),
    };
    let res = add_package_with_grants(client, &req, TargetKind::Native, &grants)?;
    if json {
        println!(
            r#"{{"schema_version":1,"name":"{}","version":"{}","vendor_dir":"{}","sha256":"{}","trust_card":{}}}"#,
            json_escape(&res.name),
            json_escape(&res.version),
            json_escape(&res.vendor_dir.display().to_string()),
            json_escape(&res.sha256),
            res.trust_card.to_json()
        );
    } else {
        println!("added `{}@{}` -> {}", res.name, res.version, res.vendor_dir.display());
        print!("{}", res.trust_card.to_human());
    }
    Ok(0)
}

/// `slime add --c <lib> [client_path] [--path DIR] [--name PKG] [--json]`
pub(crate) fn cmd_add_c(
    lib_name: &str,
    client_path: &str,
    pkg_name_override: Option<&str>,
    json: bool,
) -> Result<i32, String> {
    if !is_safe_c_ident_name(lib_name) {
        return Err(format!(
            "invalid C library name `{lib_name}` (expected `[A-Za-z0-9_.-]+`, no leading `-`/`.` or `..`)"
        ));
    }
    let pkg_name = pkg_name_override.unwrap_or(lib_name);
    if !is_safe_pkg_name(pkg_name) {
        return Err(format!(
            "invalid package name `{pkg_name}` (expected `[A-Za-z0-9_-]+`, no leading `-` or `.`)"
        ));
    }
    let client = Path::new(client_path);
    let manifest_path = client.join("slime.toml");
    let manifest_text = fs::read_to_string(&manifest_path)
        .map_err(|e| format!("failed to read {}: {e}", manifest_path.display()))?;

    let discovered = discover_system_c_library(lib_name)?;
    let vendor_rel = format!("vendor/{pkg_name}");
    let vendor_dir = client.join(&vendor_rel);

    let mut opts = BindOptions::new(&discovered.header, pkg_name, &vendor_dir);
    opts.include_dirs = discovered.include_dirs;
    opts.defines = discovered.defines;
    opts.link_lib = Some(discovered.link_lib.clone());
    opts.emit_safe_wrappers = true;
    let bound = bind_header_to_package(&opts).map_err(|e| e.to_string())?;

    let updated = upsert_trusted_path_dep(&manifest_text, pkg_name, &vendor_rel)?;
    fs::write(&manifest_path, updated)
        .map_err(|e| format!("failed to write {}: {e}", manifest_path.display()))?;

    let card = slime_pkg::compute_trust_card_from_dir(client, TargetKind::Native)
        .map_err(|diags| {
            format!(
                "failed to compute trust card: {}",
                diags
                    .into_iter()
                    .map(|d| d.message)
                    .collect::<Vec<_>>()
                    .join("\n")
            )
        })?;
    if json {
        println!(
            r#"{{"schema_version":1,"name":"{}","link":"{}","header":"{}","vendor_dir":"{}","functions":{},"trust_card":{}}}"#,
            json_escape(pkg_name),
            json_escape(&discovered.link_lib),
            json_escape(&discovered.header.display().to_string()),
            json_escape(&vendor_dir.display().to_string()),
            bound.header.functions.len(),
            card.to_json()
        );
    } else {
        println!(
            "added C library `{}` (link `{}`) from {} -> {}",
            pkg_name,
            discovered.link_lib,
            discovered.header.display(),
            vendor_dir.display()
        );
        print!("{}", card.to_human());
    }
    Ok(0)
}

struct DiscoveredCLib {
    header: PathBuf,
    link_lib: String,
    include_dirs: Vec<PathBuf>,
    defines: Vec<String>,
}

fn is_safe_c_ident_name(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && !s.starts_with('.')
        && !s.contains("..")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

fn is_safe_pkg_name(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn discover_system_c_library(name: &str) -> Result<DiscoveredCLib, String> {
    let mut include_dirs = Vec::new();
    let mut defines = Vec::new();
    let mut link_lib = None;

    if let Ok(out) = std::process::Command::new("pkg-config")
        .args(["--cflags", "--libs", name])
        .output()
    {
        if out.status.success() {
            for tok in String::from_utf8_lossy(&out.stdout).split_whitespace() {
                if let Some(dir) = tok.strip_prefix("-I") {
                    if !dir.is_empty() {
                        include_dirs.push(PathBuf::from(dir));
                    }
                } else if let Some(def) = tok.strip_prefix("-D") {
                    if !def.is_empty() {
                        defines.push(def.to_owned());
                    }
                } else if let Some(lib) = tok.strip_prefix("-l") {
                    if !lib.is_empty() && link_lib.is_none() {
                        link_lib = Some(lib.to_owned());
                    }
                }
            }
        }
    }

    let mut search_dirs = include_dirs.clone();
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = std::process::Command::new("xcrun")
            .arg("--show-sdk-path")
            .output()
        {
            if out.status.success() {
                let sdk = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                if !sdk.is_empty() {
                    search_dirs.push(PathBuf::from(sdk).join("usr/include"));
                }
            }
        }
        search_dirs.push(PathBuf::from("/opt/homebrew/include"));
    }
    search_dirs.push(PathBuf::from("/usr/local/include"));
    search_dirs.push(PathBuf::from("/usr/include"));
    if cfg!(target_os = "linux") {
        search_dirs.push(PathBuf::from(format!("/usr/include/{}-linux-gnu", std::env::consts::ARCH)));
    }

    let header_candidates = [format!("{name}.h"), format!("{name}/{name}.h")];
    let mut found = None;
    'search: for dir in &search_dirs {
        for rel in &header_candidates {
            let cand = dir.join(rel);
            if cand.is_file() {
                found = Some(cand);
                break 'search;
            }
        }
    }
    let header = found.ok_or_else(|| {
        format!(
            "could not find C library `{name}` header (tried {} under {}); install its development package or pass a header to `slime bind`",
            header_candidates.join(", "),
            search_dirs
                .iter()
                .map(|d| d.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        )
    })?;
    let link_lib = link_lib.unwrap_or_else(|| {
        if name == "zlib" {
            "z".to_owned()
        } else {
            name.to_owned()
        }
    });
    Ok(DiscoveredCLib {
        header,
        link_lib,
        include_dirs,
        defines,
    })
}

fn upsert_trusted_path_dep(text: &str, dep_name: &str, rel_path: &str) -> Result<String, String> {
    let entry = format!("{dep_name} = {{ path = \"{rel_path}\", allow_trusted = true }}");
    let table_header = format!("[dependencies.{dep_name}]");
    let quoted_table_header = format!("[dependencies.\"{dep_name}\"]");
    let has_table_section = text.lines().any(|l| {
        let t = l.trim();
        t == table_header || t == quoted_table_header
    });
    let mut out = Vec::new();
    let mut in_deps = false;
    let mut saw_deps = false;
    let mut replaced = false;
    let mut in_dep_table = false;

    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') {
            if in_deps && !replaced && !has_table_section {
                out.push(entry.clone());
                replaced = true;
            }
            in_deps = t == "[dependencies]";
            if in_deps {
                saw_deps = true;
            }
            in_dep_table = t == table_header || t == quoted_table_header;
            if in_dep_table {
                out.push(line.to_owned());
                out.push(format!("path = \"{rel_path}\""));
                out.push("allow_trusted = true".to_owned());
                replaced = true;
                continue;
            }
            out.push(line.to_owned());
            continue;
        }
        if in_dep_table {
            continue;
        }
        if in_deps && !has_table_section {
            if let Some((lhs, _)) = t.split_once('=') {
                if lhs.trim().trim_matches('"') == dep_name {
                    out.push(entry.clone());
                    replaced = true;
                    continue;
                }
            }
        }
        out.push(line.to_owned());
    }
    if !replaced {
        if !saw_deps {
            if !out.is_empty() && !out.last().is_some_and(|l| l.is_empty()) {
                out.push(String::new());
            }
            out.push("[dependencies]".to_owned());
        }
        out.push(entry);
    }
    let mut joined = out.join("\n");
    joined.push('\n');
    parse_toml(&joined).map_err(|e| format!("updated slime.toml is invalid TOML: {e}"))?;
    Ok(joined)
}

pub(crate) fn cmd_publish(
    pkg_path: &str,
    dry_run: bool,
    baseline: Option<&str>,
    json: bool,
) -> Result<i32, String> {
    if !dry_run {
        return Err("network publishing requires a separate registry sign-off; pass `--dry-run`".to_owned());
    }
    let pkg_dir = Path::new(pkg_path);
    let mut sources = SourceMap::new();
    let compiled = compile_package_with_sources(
        pkg_dir,
        &CompilePkgOptions {
            target: TargetKind::Native,
            profile: BuildProfile::Dev,
            locked: false,
            offline: true,
            ..Default::default()
        },
        &mut sources,
    )
    .map_err(|diags| {
        diags
            .into_iter()
            .map(|d| d.message)
            .collect::<Vec<_>>()
            .join("\n")
    })?;
    let card = compute_trust_card(&compiled, &compiled.graph.root_name)?;
    let (breaking, changes_count, diff_note) = match baseline {
        Some(old_dir) => {
            let report = compare_upgrade(Path::new(old_dir), pkg_dir, &[])?;
            let b = report.breaking();
            let n = report.changes.len();
            let note = if b { "breaking changes detected" } else { "semver-compatible" };
            (b, n, note)
        }
        None => (false, 0, "no baseline provided"),
    };
    if json {
        println!(
            r#"{{"schema_version":1,"dry_run":true,"breaking":{breaking},"changes":{changes_count},"status":"{}","trust_card":{}}}"#,
            json_escape(diff_note),
            card.to_json()
        );
    } else {
        println!("publish --dry-run: {} ({changes_count} change(s))", diff_note);
        print!("{}", card.to_human());
    }
    Ok(if breaking { 3 } else { 0 })
}

// ---------- T14–T16: `.slimerun` capture, `open`, `query`, `dap`, `prove`, `keep` ----------

pub(crate) struct CrashRecord<'a> {
    pub observed: Option<&'a VmRecording<'a>>,
    pub save_path: Option<&'a str>,
    pub file: &'a str,
    pub func: &'a str,
    pub args: &'a [String],
    pub is_trap: bool,
    pub trap_kind: TrapKind,
    pub trap_code: &'a str,
    pub message: &'a str,
    pub line: u32,
    pub col: u32,
    pub stdout: &'a str,
    pub cap_trace: &'a [crate::cap_providers::RecordedCapCall],
}

pub(crate) fn save_crash_slimerun(rec: &CrashRecord<'_>) -> Result<PathBuf, String> {
    static NEXT_RECORDING: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let out_path = match rec.save_path {
        Some(p) => PathBuf::from(p),
        None => {
            let stem = module_stem(rec.file);
            let file_path = Path::new(rec.file);
            let base_dir = if file_path.is_absolute() && file_path.starts_with(std::env::temp_dir())
            {
                if file_path.is_dir() {
                    file_path
                } else {
                    file_path.parent().unwrap_or_else(|| Path::new("."))
                }
            } else {
                Path::new(".")
            };
            let sequence = NEXT_RECORDING.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let pid = std::process::id();
            base_dir.join(".slime/runs").join(format!("{stem}_{pid}_{sequence}.slimerun"))
        }
    };
    if let Some(parent) = out_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create `{}`: {e}", parent.display()))?;
    }
    let build_sha256 = if let Some(vm) = rec.observed {
        vm.digest()?
    } else if let Some(pkg_dir) = resolve_package_dir(rec.file) {
        let graph = resolve_package_graph(&pkg_dir, TargetKind::Native)
            .map_err(|ds| ds.into_iter().map(|d| d.message).collect::<Vec<_>>().join("\n"))?;
        sha256(graph.to_lockfile().to_toml().as_bytes())
    } else {
        let src_bytes = fs::read(rec.file)
            .map_err(|e| format!("failed to read `{}`: {e}", rec.file))?;
        sha256(&src_bytes)
    };
    let coverage = rec.observed.map_or("unavailable", VmRecording::coverage);
    let redact = coverage == "redacted";
    let events = rec.observed.map_or_else(|| "[]".into(), VmRecording::encode);
    let site = rec.observed.and_then(|vm| vm.site.as_ref());
    let step = rec.observed.map_or(2, |vm| vm.trace.events.len() + 1);
    let clock = rec.observed.and_then(|vm| vm.clock_recording(rec.cap_trace));
    let schema = if clock.is_some() { 3 } else { 2 };
    let header = SlimerunHeader {
        build_sha256,
        seed: rec.observed.map_or(0, |vm| vm.seed),
        target_triple: std::env::consts::ARCH.to_owned(),
        fidelity: if clock.is_some() {
            ReplayFidelity::Exact
        } else if rec.cap_trace.is_empty() {
            rec.observed.map_or(ReplayFidelity::BoundaryTainted, VmRecording::fidelity)
        } else {
            ReplayFidelity::BoundaryTainted
        },
        ..Default::default()
    };
    let mut archive = SlimerunArchive::new(header);

    let args_json = (if redact { &[] } else { rec.args })
        .iter()
        .map(|a| format!("\"{}\"", json_escape(a)))
        .collect::<Vec<_>>()
        .join(",");
    let caps_json = rec
        .cap_trace
        .iter()
        .map(|c| {
            format!(
                r#"{{"cap":"{}","method":"{}","ok":{}}}"#,
                json_escape(&c.cap),
                json_escape(&c.method),
                c.ok
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    let meta_json = format!(
        r#"{{"schema":{schema},"coverage":"{coverage}","trace":{events},"file":"{}","func":"{}","is_trap":{},"trap_kind":"{}","code":"{}","message":"{}","line":{},"col":{},"site_file":"{}","site_func":"{}","step":{step},"task_id":0,"args":[{args_json}],"stdout":"{}","caps":[{caps_json}]}}"#,
        json_escape(rec.file),
        json_escape(rec.func),
        rec.is_trap,
        rec.trap_kind.as_str(),
        json_escape(rec.trap_code),
        json_escape(if redact { "<redacted>" } else { rec.message }),
        site.map_or(rec.line, |loc| loc.line),
        site.map_or(rec.col, |loc| loc.col),
        json_escape(site.map_or(rec.file, |loc| loc.file.as_str())),
        json_escape(site.map_or(rec.func, |loc| loc.func.as_str())),
        json_escape(if redact { "" } else { rec.stdout }),
    );
    let payload_id = archive.push_payload_scrubbed(meta_json.into_bytes(), &[]);
    if let Some(tape) = clock {
        archive.events.extend(tape.events());
    } else {
        archive.events.extend(rec.cap_trace.iter().enumerate().map(|(idx, c)| RunEvent {
            task_id: 0,
            kind: RunEventKind::CapCall,
            target_id: (idx as u32).saturating_add(1),
            seq: (idx as u64).saturating_add(1),
            arg_hash: payload_id,
            value: u64::from(c.ok),
        }));
    }
    let bin = encode_slimerun_bin(&archive).map_err(|e| format!("encode .slimerun failed: {e}"))?;
    fs::write(&out_path, bin)
        .map_err(|e| format!("failed to write `{}`: {e}", out_path.display()))?;
    Ok(out_path)
}

#[derive(Clone, Debug)]
pub(crate) struct CrashMeta {
    pub clock: bool,
    pub coverage: String,
    pub site_file: Option<String>,
    pub site_func: Option<String>,
    pub events: Option<Vec<JsonValue>>,
    pub file: String,
    pub func: String,
    pub code: String,
    pub is_trap: bool,
    pub trap_kind: TrapKind,
    pub message: String,
    pub line: u32,
    pub col: u32,
    pub step: u64,
    pub task_id: u32,
    pub args: Vec<String>,
    pub stdout: String,
    pub caps: Vec<crate::cap_providers::RecordedCapCall>,
}

fn load_slimerun_session(path: &str) -> Result<(SlimerunArchive, SessionTrace, Option<CrashMeta>), String> {
    let bytes = fs::read(path).map_err(|e| format!("failed to read `{path}`: {e}"))?;
    decode_session(path, &bytes)
}

pub(crate) fn decode_session(path: &str, bytes: &[u8]) -> Result<(SlimerunArchive, SessionTrace, Option<CrashMeta>), String> {
    let archive = decode_slimerun_bin(bytes).map_err(|e| format!("invalid `.slimerun` `{path}`: {e}"))?;

    let crash_meta = archive.payloads.first().and_then(|p| {
        let s = std::str::from_utf8(p).ok()?;
        let v = parse_json(s).ok()?;
        let args = v
            .get("args")
            .and_then(JsonValue::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        let kind = match v.get("trap_kind").and_then(JsonValue::as_str).unwrap_or("assertion") {
            "overflow" => TrapKind::Overflow,
            "bounds" => TrapKind::Bounds,
            "div_zero" => TrapKind::DivZero,
            "race" => TrapKind::Race,
            "panic" => TrapKind::Panic,
            _ => TrapKind::Assertion,
        };
        let clock = v.get("schema").and_then(JsonValue::as_u64) == Some(3);
        if clock {
            // Never skip a corrupted row or infer success from a missing outcome.
            for item in v.get("caps")?.as_array()? {
                item.get("cap")?.as_str()?;
                item.get("method")?.as_str()?;
                if !matches!(item.get("ok"), Some(JsonValue::Bool(true))) {
                    return None;
                }
            }
        }
        let caps = v
            .get("caps")
            .and_then(JsonValue::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| {
                        Some(crate::cap_providers::RecordedCapCall {
                            cap: item.get("cap")?.as_str()?.to_owned(),
                            method: item.get("method")?.as_str()?.to_owned(),
                            ok: !matches!(item.get("ok"), Some(JsonValue::Bool(false))),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(CrashMeta {
            clock,
            coverage: v.get("coverage").and_then(JsonValue::as_str).unwrap_or("legacy").to_owned(),
            site_file: v.get("site_file").and_then(JsonValue::as_str).map(str::to_owned),
            site_func: v.get("site_func").and_then(JsonValue::as_str).map(str::to_owned),
            events: v.get("trace").and_then(JsonValue::as_array).map(<[JsonValue]>::to_vec),
            code: v.get("code")?.as_str()?.to_owned(),
            file: v.get("file").and_then(JsonValue::as_str).unwrap_or("").to_owned(),
            func: v.get("func").and_then(JsonValue::as_str).unwrap_or("main").to_owned(),
            is_trap: !matches!(v.get("is_trap"), Some(JsonValue::Bool(false))),
            trap_kind: kind,
            message: v.get("message").and_then(JsonValue::as_str).unwrap_or("trap").to_owned(),
            line: v.get("line").and_then(JsonValue::as_u64).unwrap_or(1) as u32,
            col: v.get("col").and_then(JsonValue::as_u64).unwrap_or(1) as u32,
            step: v.get("step").and_then(JsonValue::as_u64).unwrap_or(2),
            task_id: v.get("task_id").and_then(JsonValue::as_u64).unwrap_or(0) as u32,
            args,
            stdout: v.get("stdout").and_then(JsonValue::as_str).unwrap_or("").to_owned(),
            caps,
        })
    });

    let mut session = SessionTrace::new(
        SessionMeta {
            session_id: Path::new(path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(path)
                .to_owned(),
            target_triple: archive.header.target_triple.clone(),
            seed: archive.header.seed,
            secrets: Vec::new(),
        },
        slime_replay::vm_trace::MAX_OBSERVATIONS * 8,
    );
    if let Some(meta) = &crash_meta {
        let loc = SourceLoc::new(meta.site_file.as_ref().unwrap_or(&meta.file),
            meta.line, meta.col, meta.site_func.as_ref().unwrap_or(&meta.func));
        let captured = matches!(meta.coverage.as_str(), "vm_scalar" | "truncated");
        if captured {
            let events = meta.events.as_deref().ok_or("missing VM observations")?;
            trace::restore(events, &mut session)?;
        }
        for (idx, c) in meta.caps.iter().filter(|_| !captured).enumerate() {
            session.ops.push(TraceOp::Cap(CapEvent {
                step: (idx as u64).saturating_add(1),
                task_id: meta.task_id,
                capability: c.cap.clone(),
                method: c.method.clone(),
                canonical_args: String::new(),
                outcome: if c.ok { "ok".to_owned() } else { "err".to_owned() },
                is_secret: false,
            }));
        }
        let next_step = if captured {
            session.ops.len() as u64 + 1
        } else {
            meta.step.max((meta.caps.len() as u64).saturating_add(2))
        };
        if !captured && !meta.stdout.is_empty() {
            session.ops.push(TraceOp::Cap(CapEvent {
                step: next_step.saturating_sub(1).max(1),
                task_id: meta.task_id,
                capability: "Console".to_owned(),
                method: "write".to_owned(),
                canonical_args: meta.stdout.clone(),
                outcome: "ok".to_owned(),
                is_secret: false,
            }));
        }
        if meta.is_trap {
            session.ops.push(TraceOp::Trap(TrapInfo {
                step: next_step,
                task_id: meta.task_id,
                kind: meta.trap_kind,
                message: meta.message.clone(),
                loc,
            }));
        }
    } else {
        for ev in &archive.events {
            session.ops.push(TraceOp::Cap(CapEvent {
                step: ev.seq,
                task_id: ev.task_id,
                capability: ev.kind.as_str().to_owned(),
                method: format!("op_{}", ev.target_id),
                canonical_args: format!("hash={}", ev.arg_hash),
                outcome: ev.value.to_string(),
                is_secret: false,
            }));
        }
    }
    session.build_checkpoints(8, 4);
    Ok((archive, session, crash_meta))
}

pub(crate) fn cmd_open(path: &str, json: bool) -> Result<i32, String> {
    let bytes = fs::read(path).map_err(|e| format!("failed to read `{path}`: {e}"))?;
    if slime_replay::RequestArchive::is_slimerun02(&bytes) {
        return crate::portable_case::inspect_request(&bytes, &bytes, None, json);
    }
    let (_archive, session, meta) = decode_session(path, &bytes)?;
    let out = execute_query(&session, &QueryKind::Timeline, None);
    let coverage = meta.as_ref().map_or("unavailable", |m| m.coverage.as_str());
    if json {
        println!("{}", out.to_json_with_coverage(Some(coverage)));
    } else {
        println!("session: {}", session.metadata.session_id);
        println!("coverage: {coverage}");
        print!("{}", out.render_human());
    }
    Ok(0)
}

pub(crate) fn cmd_query_slimerun(
    path: &str,
    kind_str: &str,
    at_str: Option<&str>,
    target_str: Option<&str>,
    json: bool,
) -> Result<i32, String> {
    let text = query_slimerun_render(path, kind_str, at_str, target_str, json)?;
    if json {
        println!("{text}");
    } else {
        print!("{text}");
    }
    Ok(0)
}

pub(crate) fn query_slimerun_render(
    path: &str,
    kind_str: &str,
    at_str: Option<&str>,
    target_str: Option<&str>,
    json: bool,
) -> Result<String, String> {
    if let Some(tl) = try_load_unified_timeline(path)? {
        return query_timeline_render(&tl, kind_str, at_str, target_str, json);
    }
    if matches!(kind_str, "cause" | "blame" | "history" | "jump") {
        let (_archive, session, meta) = load_slimerun_session(path)?;
        let coverage = match meta.as_ref().map(|m| m.coverage.as_str()) {
            Some("truncated") => slime_debug::timeline::CoverageStatus::Truncated {
                reason: "recording truncated, final writer unavailable".to_owned(),
            },
            Some("redacted") => slime_debug::timeline::CoverageStatus::Redacted {
                fields: vec!["recording_redacted".to_owned()],
            },
            Some("unavailable") => slime_debug::timeline::CoverageStatus::Unavailable {
                reason: "value recording unavailable".to_owned(),
            },
            _ => slime_debug::timeline::CoverageStatus::Complete,
        };
        let tl = slime_debug::timeline::from_session_trace(
            &session,
            slime_replay::identity::ExecutionEngine::Vm,
            coverage,
        );
        return query_timeline_render(&tl, kind_str, at_str, target_str, json);
    }
    let (_archive, session, meta) = load_slimerun_session(path)?;
    let at_step = match at_str {
        None | Some("crash") => None,
        Some(raw) => Some(
            raw.parse::<u64>()
                .map_err(|_| format!("invalid `--at` step `{raw}` (expected integer or `crash`)"))?,
        ),
    };
    let kind = match kind_str {
        "events" => QueryKind::Events,
        "tasks" => QueryKind::Tasks,
        "value" => QueryKind::Value {
            watch: parse_watch_target(target_str)?,
        },
        "last-write" => QueryKind::LastWrite {
            watch: parse_watch_target(target_str)?,
        },
        other => {
            return Err(format!(
                "unknown `.slimerun` query `{other}` (expected events|tasks|value|last-write|cause|blame|history|jump)"
            ));
        }
    };
    if meta.as_ref().is_some_and(|m| m.coverage == "truncated")
        && matches!(kind, QueryKind::LastWrite { .. } | QueryKind::Value { .. })
        && at_step.is_none_or(|at| at >= session.max_step())
    {
        return Err("recording truncated, final writer unavailable".into());
    }
    let out = execute_query(&session, &kind, at_step);
    Ok(if json { out.to_json() } else { out.render_human() })
}

fn try_load_unified_timeline(path: &str) -> Result<Option<slime_debug::timeline::Timeline>, String> {
    use slime_debug::timeline::{
        decode_timeline_json, from_identity_trace, from_offline_bundle, from_request_archive,
        TIMELINE_FORMAT_TAG,
    };
    let bytes = fs::read(path).map_err(|e| format!("failed to read `{path}`: {e}"))?;
    if slime_replay::RequestArchive::is_slimerun02(&bytes) {
        let arch = slime_replay::RequestArchive::decode(&bytes)?;
        return from_request_archive(&arch, slime_replay::identity::ExecutionEngine::Native)
            .map(Some)
            .map_err(|e| e.to_string());
    }
    if bytes.starts_with(slime_replay::task_orders::offline::OFFLINE_BUNDLE_MAGIC) {
        let bundle = slime_replay::task_orders::offline::decode_bundle_bin(&bytes)
            .map_err(|e| format!("invalid offline bundle `{path}`: {e}"))?;
        return from_offline_bundle(&bundle)
            .map(Some)
            .map_err(|e| e.to_string());
    }
    if bytes.starts_with(slime_replay::EXEC_IDENTITY_MAGIC) {
        let trace = slime_replay::decode_identity_trace_bin(&bytes)
            .map_err(|e| format!("invalid identity trace `{path}`: {e}"))?;
        return from_identity_trace(&trace)
            .map(Some)
            .map_err(|e| e.to_string());
    }
    let trimmed = bytes
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .map_or(&[][..], |i| &bytes[i..]);
    if trimmed.first() == Some(&b'{') {
        if let Ok(text) = std::str::from_utf8(trimmed) {
            if let Ok(parsed) = slime_debug::json::parse_json(text) {
                if parsed.get("format").and_then(slime_debug::json::JsonValue::as_str)
                    == Some(TIMELINE_FORMAT_TAG)
                {
                    return decode_timeline_json(text)
                        .map(Some)
                        .map_err(|e| e.to_string());
                }
            }
        }
    }
    Ok(None)
}

fn query_timeline_render(
    tl: &slime_debug::timeline::Timeline,
    kind_str: &str,
    at_str: Option<&str>,
    target_str: Option<&str>,
    json: bool,
) -> Result<String, String> {
    use slime_debug::timeline::{TimelineQuery, TimelineTarget};
    let at_event = match at_str {
        None | Some("crash") => None,
        Some(raw) => Some(
            raw.parse::<usize>()
                .map_err(|_| format!("invalid `--at` event index `{raw}`"))?,
        ),
    };
    let target = match target_str {
        Some(raw) => TimelineTarget::parse(raw).map_err(|e| e.to_string())?,
        None => TimelineTarget::Any,
    };
    let query = match kind_str {
        "cause" | "blame" => TimelineQuery::ExplainCause {
            target,
            at_event,
            include_rolled_back: false,
            max_depth: 64,
        },
        "last-write" => TimelineQuery::LastWrite {
            target,
            at_event,
            include_rolled_back: false,
        },
        "history" => TimelineQuery::History {
            target,
            from_event: None,
            to_event: at_event,
            include_rolled_back: true,
        },
        "jump" => {
            let idx = at_event.ok_or_else(|| "`jump` requires `--at <event_idx>`".to_owned())?;
            TimelineQuery::JumpToEvent { event_idx: idx }
        }
        "events" => TimelineQuery::Events {
            task_id: None,
            engine: None,
            offset: 0,
            limit: 1024,
        },
        "tasks" => TimelineQuery::TasksAt { at_event },
        other => {
            return Err(format!(
                "unknown timeline query `{other}` (expected events|tasks|last-write|cause|blame|history|jump)"
            ));
        }
    };
    let ans = tl.query(&query);
    Ok(if json { ans.to_json() } else { ans.render_human() })
}

fn parse_watch_target(target_str: Option<&str>) -> Result<WatchRange, String> {
    let raw = target_str.unwrap_or("0:64");
    if let Some((a, l)) = raw.split_once(':') {
        let addr = a
            .parse::<usize>()
            .map_err(|_| format!("invalid watch address `{a}`"))?;
        let len = l
            .parse::<usize>()
            .map_err(|_| format!("invalid watch length `{l}`"))?;
        return Ok(WatchRange::bytes(addr, len));
    }
    Ok(WatchRange::field(raw, 0, 0))
}

pub(crate) fn cmd_dap(session_path: Option<&str>) -> Result<i32, String> {
    let session = match session_path {
        Some(p) => load_slimerun_session(p)?.1,
        None => SessionTrace::new(
            SessionMeta {
                session_id: "empty".to_owned(),
                target_triple: std::env::consts::ARCH.to_owned(),
                seed: 0,
                secrets: Vec::new(),
            },
            4096,
        ),
    };
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = io::BufReader::new(stdin.lock());
    let mut writer = stdout.lock();
    slime_debug::serve_dap_stdio(&session, &mut reader, &mut writer).map_err(|e| e.to_string())?;
    Ok(0)
}

/// A recording, candidate and independently supplied expectation. Original
/// source can be restored separately when the user edited the file in place.
pub(crate) struct ReplayInput<'a> {
    pub path: &'a str,
    pub original: Option<&'a str>,
    pub source: Option<&'a str>,
    pub expect: Option<&'a str>,
}

enum Verdict {
    FixedForCase(String),
    StillBroken(String),
    Diverged(String),
    NoLongerTraps(String),
    Inconclusive(String),
}

impl Verdict {
    fn parts(&self) -> (i32, &'static str, &str) {
        match self {
            Self::FixedForCase(msg) => (0, "fixed_for_case", msg),
            Self::StillBroken(msg) => (1, "still_broken", msg),
            Self::Diverged(msg) => (2, "diverged", msg),
            Self::NoLongerTraps(msg) => (3, "no_longer_traps", msg),
            Self::Inconclusive(msg) => (4, "inconclusive", msg),
        }
    }
}

struct Revision {
    input: crate::program_inputs::Source,
    sources: SourceMap,
    digest: [u8; 32],
    mir: slime_mir::Module,
}

impl Revision {
    fn load(file: &str) -> Result<Self, String> {
        let (sources, digest, mir, input) = if let Some(dir) = resolve_package_dir(file) {
            let pkg = compile_package_with_sources(
                &dir,
                &CompilePkgOptions {
                    target: TargetKind::Native,
                    profile: BuildProfile::Dev,
                    locked: false,
                    offline: true,
                    ..Default::default()
                },
                &mut SourceMap::new(),
            )
            .map_err(|ds| {
                ds.into_iter()
                    .map(|d| d.message)
                    .collect::<Vec<_>>()
                    .join("\n")
            })?;
            (
                pkg.sources,
                sha256(&crate::program_inputs::identity(&pkg.mir, pkg.lockfile.to_toml().as_bytes())),
                pkg.mir,
                crate::program_inputs::Source::Package(pkg.graph),
            )
        } else {
            let text = read_source(file)?;
            let mir = compile_verified_mir(file, &text)?;
            let digest = sha256(&crate::program_inputs::identity(&mir, text.as_bytes()));
            let mut sources = SourceMap::new();
            sources.add_file(file, text.clone());
            (sources, digest, mir, crate::program_inputs::Source::File(file.to_owned(), text, slime_pkg::TargetKind::Native))
        };
        if !mir.extern_fns.is_empty() {
            return Err("VM replay requires a recording without foreign calls".into());
        }
        if mir.contains_secrets {
            return Err("VM value replay unavailable for a module containing Secret<T>".into());
        }
        if mir.functions.iter().any(|f| f.is_fast_math) {
            return Err("exact VM replay unavailable with fast math".into());
        }
        Ok(Self {
            input,
            sources,
            digest,
            mir,
        })
    }

    fn test_body(&self, f: &slime_mir::Function) -> Option<&str> {
        let span = f.span;
        self.sources
            .get(slime_diagnostics::FileId(span.file))?
            .source()
            .get(span.start as usize..span.end as usize)
            .filter(|body| !body.is_empty())
    }

    fn run_regression(
        self,
        test: &str,
        orders: &mut Exploration,
        expected: Option<&ReleaseGuard>,
    ) -> Result<Result<Value, VmError>, String> {
        let (module, id) = self.input.with_test(&self.mir, test)?;
        let function = &module.functions[id.index()].name;
        let releases = module.release_tests.get(function)
            .map(|text| ReleaseGuard::decode(text)).transpose()?;
        if releases.as_ref() != expected {
            return Err("generated test changed the collection release expectation".into());
        }
        let mut vm = Vm::new(&module);
        if releases.is_some() || orders.requested() {
            vm.trace_collections();
        }
        let result = match module.provider_tests.get(function) {
            Some(text) => ClockTape::decode(text)?.execute(&mut vm, function, vec![], None)?,
            None => orders.execute(&mut vm, function, &[]),
        };
        if result.is_ok() {
            if let Some(guard) = releases {
                guard.check(vm.collection_releases())?;
            }
            if orders.requested() {
                let stdout = vm.take_stdout();
                orders.check_test(&vm, function, &stdout)?;
            }
        }
        Ok(result)
    }
}

struct VerifiedCase {
    releases: Option<ReleaseGuard>,
    clock: Option<ClockTape>,
    original: Revision,
    candidate: Revision,
    function: String,
    arguments: Vec<Value>,
    expected: Value,
    trap: String,
}

fn scalar(raw: &str, ty: &slime_mir::Type) -> Result<Value, String> {
    use slime_mir::Type;
    let value = parse_typed_arg(raw, ty)?;
    match (&value, ty) {
        (Value::Bool(_), Type::Bool)
        | (Value::I32(_), Type::I32)
        | (Value::U32(_), Type::U32)
        | (Value::I64(_), Type::I64)
        | (Value::U64(_), Type::U64) => Ok(value),
        (Value::F32(v), Type::F32) if v.is_finite() => Ok(value),
        (Value::F64(v), Type::F64) if v.is_finite() => Ok(value),
        _ => Err(format!(
            "expected a finite scalar of type {ty:?}, got {raw}"
        )),
    }
}

fn verify_case(input: &ReplayInput<'_>, exploration: &mut Exploration) -> Result<VerifiedCase, Verdict> {
    use Verdict::*;
    let (archive, session, meta) = load_slimerun_session(input.path).map_err(Inconclusive)?;
    let meta = meta.ok_or_else(|| Inconclusive("missing recorded entrypoint".into()))?;
    let test = meta.func.starts_with("__test_");
    if test && exploration.requested() {
        return Err(Inconclusive("task exploration requires a scalar entrypoint with --expect".into()));
    }
    if !meta.is_trap || meta.code.is_empty() || (meta.code == "TEST_FAIL" && !test) {
        return Err(Inconclusive(
            "requires a recorded VM call trap with a stable entrypoint".into(),
        ));
    }
    if meta.coverage != "vm_scalar" || (!meta.clock && !meta.caps.is_empty()) || archive.header.fidelity != ReplayFidelity::Exact {
        return Err(Inconclusive(
            "recording lacks exact provider inputs and outcomes".into(),
        ));
    }
    let clock = if meta.clock {
        if exploration.requested() || test {
            return Err(Inconclusive("clock replay requires the recorded task order and scalar entrypoint".into()));
        }
        Some(trace::restore_clock(&archive, &session, &meta).map_err(Inconclusive)?)
    } else {
        None
    };
    let original = Revision::load(input.original.unwrap_or(&meta.file)).map_err(Inconclusive)?;
    if original.digest != archive.header.build_sha256 {
        return Err(Inconclusive(
            "original source changed, supply the recorded revision with --original".into(),
        ));
    }
    let old = original
        .mir
        .func_by_name(&meta.func)
        .ok_or_else(|| Inconclusive("missing original entrypoint".into()))?;
    let supported = if clock.is_some() {
        old.needs.caps.len() == 1 && old.needs.contains("Clock")
    } else {
        old.needs.is_empty()
    };
    if old.param_count != meta.args.len() || !supported {
        return Err(Inconclusive(
            "unsupported original parameters or effects".into(),
        ));
    }
    let arguments = meta
        .args
        .iter()
        .zip(&old.locals)
        .map(|(raw, local)| scalar(raw, &local.ty))
        .collect::<Result<Vec<_>, _>>()
        .map_err(Inconclusive)?;
    let mut vm = Vm::new(&original.mir);
    vm.trace_collections();
    let original_trap = match &clock {
        Some(tape) => tape.execute(&mut vm, &meta.func, arguments.clone(), None).map_err(Inconclusive)?,
        None => vm.call_by_name(&meta.func, arguments.clone()),
    };
    let baseline_stdout = vm.take_stdout();
    let baseline = vm;
    let release_text = original.mir.release_tests.get(&meta.func);
    let release_guard = release_text.map(|text| ReleaseGuard::decode(text))
        .transpose().map_err(Inconclusive)?;
    // A post-return guard failure leaves no trap frame. Reproduce the exact
    // observation independently before treating it as a recorded assertion.
    let release_failure = test && meta.code == "TEST_FAIL"
        && baseline_stdout == meta.stdout
        && matches!(original_trap, Ok(Value::Unit))
        && release_guard.as_ref().is_some_and(|guard| {
            baseline.collection_releases().is_ok_and(|events| {
                guard.check(Ok(events)).err().as_ref() == Some(&meta.message)
            })
        });
    match original_trap {
        Ok(_) if release_failure => {}
        Err(VmError::Trap { code, message, span }) if baseline_stdout == meta.stdout => {
            // Tests record a located diagnostic. A supplied --original snapshot can
            // have a different filename, but its source position must still match.
            let matches = if test {
                let located = crate::commands::format_located_trap(&original.sources, span, code, &message);
                let detail = original.sources.get(slime_diagnostics::FileId(span.file))
                    .and_then(|file| located.strip_prefix(file.name())).unwrap_or(&located);
                (meta.code == format!("{code:?}") || meta.code == "TEST_FAIL")
                    && meta.message.ends_with(detail)
            } else {
                meta.code == format!("{code:?}") && meta.message == message
            };
            if !matches {
                return Err(Inconclusive("original failure did not reproduce".into()));
            }
        }
        _ => return Err(Inconclusive("original failure did not reproduce".into())),
    }

    let expected = input
        .expect
        .map(|spec| scalar(spec, &old.ret_ty))
        .transpose()
        .map_err(Inconclusive)?;
    let candidate = Revision::load(input.source.unwrap_or(&meta.file)).map_err(Inconclusive)?;
    exploration.bind_inputs(original.digest, candidate.digest);
    let new = candidate
        .mir
        .func_by_name(&meta.func)
        .ok_or_else(|| Diverged("candidate entrypoint missing".into()))?;
    if new.param_count != old.param_count
        || new.ret_ty != old.ret_ty
        || new.needs != old.needs
        || old
            .locals
            .iter()
            .zip(&new.locals)
            .take(old.param_count)
            .any(|(a, b)| a.ty != b.ty)
    {
        return Err(Diverged("candidate signature or effects changed".into()));
    }
    if test && release_text != candidate.mir.release_tests.get(&meta.func) {
        return Err(Diverged("recorded release expectation changed".into()));
    }
    if release_failure {
        let body = original.test_body(old)
            .ok_or_else(|| Inconclusive("recorded test source unavailable".into()))?;
        if candidate.test_body(new) != Some(body) {
            return Err(Diverged("recorded test body changed".into()));
        }
    }
    let mut vm = Vm::new(&candidate.mir);
    vm.trace_collections();
    let result = match &clock {
        Some(tape) => tape.execute(&mut vm, &meta.func, arguments.clone(), None).map_err(Diverged)?,
        None => exploration.execute(&mut vm, &meta.func, &arguments),
    };
    if vm.take_stdout() != baseline_stdout {
        return Err(Diverged("console output changed".into()));
    }
    let actual = match result {
        Ok(v) => v,
        Err(VmError::Trap { message, .. }) => return Err(StillBroken(message)),
        Err(e) => return Err(Inconclusive(e.to_string())),
    };
    if let Some(guard) = release_guard {
        let events = vm.collection_releases().map_err(|e| Inconclusive(e.into()))?;
        guard.check(Ok(events)).map_err(StillBroken)?;
    }
    let expected = if release_failure || (test && assertion::verify(&original, &candidate, &meta.func, &baseline)?) {
        Value::Unit
    } else if let Some(expected) = expected {
        expected
    } else {
        let result = match actual {
            Value::Bool(_)
            | Value::I32(_)
            | Value::I64(_)
            | Value::U32(_)
            | Value::U64(_)
            | Value::F32(_)
            | Value::F64(_) => {
                format!("returned {actual:?}, supply --expect T:V to check this case")
            }
            _ => "call returned without a checked scalar expectation".to_owned(),
        };
        return Err(NoLongerTraps(result));
    };
    if actual != expected {
        return Err(StillBroken(format!(
            "expected {expected:?}, returned {actual:?}"
        )));
    }
    if !test {
        assertion::completed_cleanup(&baseline, &vm)?;
        exploration.check(&vm, &meta.func, &arguments, &expected, &baseline_stdout)?;
    }
    let (created, events) = vm.collection_releases().map_err(|e| Inconclusive(e.into()))?;
    let releases = ReleaseGuard::capture(created, events).map_err(Inconclusive)?;
    Ok(VerifiedCase {
        releases,
        clock,
        original,
        candidate,
        function: meta.func,
        arguments,
        expected,
        trap: if test { "TEST_FAIL".into() } else { meta.code },
    })
}

pub(crate) fn prove_render(
    input: ReplayInput<'_>,
    sims: usize,
    json: bool,
) -> Result<(i32, String), String> {
    let mut exploration = Exploration::new(sims);
    let verdict = match verify_case(&input, &mut exploration) {
        Ok(case) if case.trap == "TEST_FAIL" => Verdict::FixedForCase(format!(
            "{} executed and passed the original assertion", case.function
        )),
        Ok(case) => Verdict::FixedForCase(format!(
            "{} returned the expected {:?}", case.function, case.expected
        )),
        Err(v) => v,
    };
    let (code, name, detail) = verdict.parts();
    let detail = format!("{detail}{}", exploration.summary());
    let text = if json {
        format!(
            r#"{{"schema_version":2,"verdict":"{name}","detail":"{}",{}}}"#,
            json_escape(&detail), exploration.fields()
        )
    } else {
        format!("{}: {detail}", name.replace('_', " ").to_uppercase())
    };
    Ok((code, text))
}

fn scalar_property(value: Value) -> Result<PropValue, String> {
    Ok(match value {
        Value::Bool(v) => PropValue::Bool(v),
        Value::I32(v) => PropValue::I32(v),
        Value::U32(v) => PropValue::U32(v),
        Value::I64(v) => PropValue::I64(v),
        Value::U64(v) => PropValue::U64(v),
        Value::F32(v) => PropValue::F32(v),
        Value::F64(v) => PropValue::F64(v),
        _ => return Err("regression requires scalar inputs and expectation".into()),
    })
}

fn verified_regression(input: ReplayInput<'_>, name: &str, sims: usize) -> Result<(String, String), String> {
    let mut proof = Exploration::new(sims);
    let case = verify_case(&input, &mut proof).map_err(|v| {
        let (_, verdict, detail) = v.parts();
        format!("{verdict}: {detail}")
    })?;
    if case.trap == "TEST_FAIL" {
        return Err(
            "the original assertion already supplies a test, keep requires a scalar call".into(),
        );
    }
    let args = case
        .arguments
        .into_iter()
        .map(scalar_property)
        .collect::<Result<_, _>>()?;
    let test = slime_debug::keep::emit_scalar_test_with_guards(
        name, &case.function, args, scalar_property(case.expected)?, case.clock.as_ref(), case.releases.as_ref(),
    )?;
    match case.original.run_regression(&test, &mut Exploration::default(), case.releases.as_ref())? {
        Err(VmError::Trap { code, .. }) if format!("{code:?}") == case.trap => {}
        _ => return Err("generated test did not reproduce the original trap".into()),
    }
    let mut replay = Exploration::new(sims);
    case.candidate.run_regression(&test, &mut replay, case.releases.as_ref())?
        .map_err(|e| format!("generated test failed against candidate: {e}"))?;
    if replay.history_digest() != proof.history_digest() {
        return Err("generated test changed task order history".into());
    }
    Ok((test, proof.fields()))
}

pub(crate) fn cmd_keep_slimerun(
    input: ReplayInput<'_>,
    sims: usize,
    name: &str,
    out_opt: Option<&str>,
    json: bool,
) -> Result<i32, String> {
    let text = keep_slimerun_render(input, sims, name, out_opt, json)?;
    if json || out_opt.is_some() {
        println!("{text}");
    } else {
        print!("{text}");
    }
    Ok(0)
}

pub(crate) fn keep_slimerun_render(
    input: ReplayInput<'_>,
    sims: usize,
    name: &str,
    out_opt: Option<&str>,
    json: bool,
) -> Result<String, String> {
    let (test_src, fields) = verified_regression(input, name, sims)?;
    if let Some(out) = out_opt {
        use std::io::Write;
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(out)
            .and_then(|mut file| file.write_all(test_src.as_bytes()))
            .map_err(|e| format!("failed to create regression `{out}`: {e}"))?;
    }
    if json {
        Ok(format!(
            r#"{{"schema_version":2,"name":"{}","verified":true,{fields},"out":{},"source":"{}"}}"#,
            json_escape(name),
            out_opt
                .map(|p| format!("\"{}\"", json_escape(p)))
                .unwrap_or_else(|| "null".to_owned()),
            json_escape(&test_src)
        ))
    } else if out_opt.is_none() {
        Ok(test_src)
    } else {
        Ok(format!(
            "wrote verified test `{name}` to {}",
            out_opt.unwrap_or("")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cap_providers::RecordedCapCall;

    #[test]
    fn save_crash_slimerun_persists_cap_trace_for_ok_and_trap_runs() {
        let dir = std::env::temp_dir().join(format!("slime_v05_cli_cap_{}", std::process::id()));
        fs::create_dir_all(&dir).expect("mkdir");
        let src = dir.join("app.slime");
        fs::write(&src, "pub fn main() -> i32 { 0 }\n").expect("write src");
        let caps = [
            RecordedCapCall {
                cap: "Clock".to_owned(),
                method: "now_ms".to_owned(),
                ok: true,
            },
            RecordedCapCall {
                cap: "Fs".to_owned(),
                method: "read".to_owned(),
                ok: false,
            },
        ];

        let ok_path = dir.join("ok.slimerun");
        save_crash_slimerun(&CrashRecord {
            observed: None,
            save_path: Some(ok_path.to_str().expect("utf8")),
            file: src.to_str().expect("utf8"),
            func: "main",
            args: &[],
            is_trap: false,
            trap_kind: TrapKind::Assertion,
            trap_code: "OK",
            message: "ok",
            line: 1,
            col: 1,
            stdout: "",
            cap_trace: &caps,
        })
        .expect("save ok");
        let (ok_arch, ok_sess, _) = load_slimerun_session(ok_path.to_str().expect("utf8")).expect("load ok");
        assert_eq!(ok_arch.events.len(), 2);
        let ok_json = query_slimerun_render(ok_path.to_str().expect("utf8"), "events", None, None, true)
            .expect("query ok");
        assert!(ok_json.contains("Clock") && ok_json.contains("now_ms"), "{ok_json}");
        assert!(ok_json.contains("Fs") && ok_json.contains("read"), "{ok_json}");
        assert!(!ok_json.contains("TRAP("), "{ok_json}");
        assert_eq!(ok_sess.ops.len(), 2);

        let trap_path = dir.join("trap.slimerun");
        save_crash_slimerun(&CrashRecord {
            observed: None,
            save_path: Some(trap_path.to_str().expect("utf8")),
            file: src.to_str().expect("utf8"),
            func: "main",
            args: &[],
            is_trap: true,
            trap_kind: TrapKind::Overflow,
            trap_code: "IntegerOverflow",
            message: "overflow",
            line: 1,
            col: 1,
            stdout: "",
            cap_trace: &caps,
        })
        .expect("save trap");
        let (_arch, trap_sess, _) = load_slimerun_session(trap_path.to_str().expect("utf8")).expect("load trap");
        let steps: Vec<u64> = trap_sess.ops.iter().map(|op| op.step()).collect();
        assert_eq!(steps, vec![1, 2, 4], "a trap is not a write");
        let _ = fs::remove_dir_all(&dir);
    }
}
