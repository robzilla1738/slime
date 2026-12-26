//! Unified v0.5 CLI handlers: `gpu cost`, `bind`, `audit`, `add`, `publish --dry-run`,
//! `.slimerun` crash capture, `open`, `query <.slimerun>`, `dap`, `prove`, and `keep <.slimerun>`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use slime_debug::checkpoint::{
    CapEvent, SessionMeta, SessionTrace, SourceLoc, TraceOp, TrapInfo, TrapKind, WriteOp,
};
use slime_debug::keep::{emit_slime_test, minimize_trace, scrub_secrets, verify_no_secret_leaks};
use slime_debug::prove::{
    prove_edit, CandidateOutcome, FieldSpec, ProveEnv, ProveVerdict, StructSchema,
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
use slime_lower::{compile_to_gpu, BuildProfile};
use slime_lsp::json::{parse_json, JsonValue};
use slime_pkg::{
    add_package, compare_upgrade, compile_package_with_sources, compute_trust_card, parse_toml,
    resolve_package_graph, sha256, AddRequest, CompilePkgOptions, TargetKind,
};
use slime_replay::slimerun::{
    decode_slimerun_bin, encode_slimerun_bin, ReplayFidelity, RunEvent, RunEventKind,
    SlimerunArchive, SlimerunHeader,
};
use slime_syntax::ast::{GenericArg, Item, ItemKind, TypeExpr, TypeKind};
use slime_syntax::parse;
use slime_vm::{Vm, VmError};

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
        let stem = module_stem(target);
        compile_to_gpu(&stem, &src).map_err(|diags| {
            diags
                .into_iter()
                .map(|d| d.message)
                .collect::<Vec<_>>()
                .join("\n")
        })?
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
            scan_source_audit(&rp.entry_source, &mut syms, &mut caps);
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
        scan_source_audit(&src, &mut syms, &mut caps);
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

fn scan_source_audit(src: &str, out_syms: &mut Vec<AuditSymbol>, out_caps: &mut BTreeSet<String>) {
    let parsed = parse(slime_diagnostics::FileId(0), src);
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

fn classify_ptr_kind(ty: &TypeExpr) -> Option<PointerKind> {
    match &ty.kind {
        TypeKind::Fn { .. } => Some(PointerKind::Callback),
        TypeKind::Path(p) => {
            let last = p.segments.last()?;
            match last.ident.name.as_str() {
                "MutPtr" => Some(PointerKind::MutPtr),
                "Ptr" => Some(PointerKind::ConstPtr),
                _ => None,
            }
        }
        _ => None,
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
    let res = add_package(client, &req, TargetKind::Native)?;
    if !caps.is_empty() || allow_trusted {
        let manifest_path = client.join("slime.toml");
        let text = fs::read_to_string(&manifest_path)
            .map_err(|e| format!("failed to read {}: {e}", manifest_path.display()))?;
        let updated = apply_dep_grants(&text, &res.name, caps, allow_trusted)?;
        fs::write(&manifest_path, updated)
            .map_err(|e| format!("failed to write {}: {e}", manifest_path.display()))?;
    }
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

fn split_inline_toml_fields(inner: &str) -> Vec<&str> {
    let mut fields = Vec::new();
    let mut start = 0usize;
    let mut bracket_depth = 0usize;
    let mut in_str = false;
    let mut escaped = false;
    for (idx, ch) in inner.char_indices() {
        if in_str {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        match ch {
            '"' => in_str = true,
            '[' | '{' => bracket_depth += 1,
            ']' | '}' => bracket_depth = bracket_depth.saturating_sub(1),
            ',' if bracket_depth == 0 => {
                let part = inner[start..idx].trim();
                if !part.is_empty() {
                    fields.push(part);
                }
                start = idx + 1;
            }
            _ => {}
        }
    }
    let tail = inner[start..].trim();
    if !tail.is_empty() {
        fields.push(tail);
    }
    fields
}

fn format_caps_toml(caps: &[String]) -> String {
    let list = caps
        .iter()
        .map(|c| format!("\"{}\"", json_escape(c)))
        .collect::<Vec<_>>()
        .join(", ");
    format!("capabilities = [{list}]")
}

fn apply_dep_grants(
    text: &str,
    dep_name: &str,
    caps: &[String],
    allow_trusted: bool,
) -> Result<String, String> {
    let mut out = Vec::new();
    let mut in_deps = false;
    let mut in_dep_table = false;
    let mut matched = false;
    let mut wrote_caps = false;
    let mut wrote_trusted = false;
    let table_header = format!("[dependencies.{dep_name}]");
    let quoted_table_header = format!("[dependencies.\"{dep_name}\"]");

    let flush_table_missing =
        |out: &mut Vec<String>, wrote_caps: &mut bool, wrote_trusted: &mut bool| {
            if !caps.is_empty() && !*wrote_caps {
                out.push(format_caps_toml(caps));
                *wrote_caps = true;
            }
            if allow_trusted && !*wrote_trusted {
                out.push("allow_trusted = true".to_owned());
                *wrote_trusted = true;
            }
        };

    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') && t.ends_with(']') {
            if in_dep_table {
                flush_table_missing(&mut out, &mut wrote_caps, &mut wrote_trusted);
            }
            in_deps = t == "[dependencies]";
            in_dep_table = t == table_header || t == quoted_table_header;
            if in_dep_table {
                matched = true;
                wrote_caps = false;
                wrote_trusted = false;
            }
            out.push(line.to_owned());
            continue;
        }
        if in_dep_table {
            if let Some((lhs, _)) = t.split_once('=') {
                let key = lhs.trim();
                if key == "capabilities" && !caps.is_empty() {
                    out.push(format_caps_toml(caps));
                    wrote_caps = true;
                    continue;
                }
                if key == "allow_trusted" && allow_trusted {
                    out.push("allow_trusted = true".to_owned());
                    wrote_trusted = true;
                    continue;
                }
            }
            out.push(line.to_owned());
            continue;
        }
        if in_deps {
            if let Some((lhs, rhs)) = t.split_once('=') {
                let lhs_key = lhs.trim().trim_matches('"');
                if lhs_key == dep_name {
                    let rhs_t = rhs.trim();
                    if let Some(inner) = rhs_t.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
                        let mut kept: Vec<String> = split_inline_toml_fields(inner)
                            .into_iter()
                            .filter(|field| {
                                let k = field.split_once('=').map_or("", |(k, _)| k.trim());
                                !((k == "capabilities" && !caps.is_empty())
                                    || (k == "allow_trusted" && allow_trusted))
                            })
                            .map(str::to_owned)
                            .collect();
                        if !caps.is_empty() {
                            kept.push(format_caps_toml(caps));
                        }
                        if allow_trusted {
                            kept.push("allow_trusted = true".to_owned());
                        }
                        out.push(format!("{} = {{ {} }}", lhs.trim(), kept.join(", ")));
                        matched = true;
                        continue;
                    }
                    return Err(format!(
                        "dependency `{dep_name}` uses unsupported non-table syntax in slime.toml; use inline table `{{ ... }}` or `[dependencies.{dep_name}]`"
                    ));
                }
            }
        }
        out.push(line.to_owned());
    }
    if in_dep_table {
        flush_table_missing(&mut out, &mut wrote_caps, &mut wrote_trusted);
    }
    if !matched {
        return Err(format!(
            "dependency `{dep_name}` not found in slime.toml; cannot apply `--cap` / `--allow-trusted`"
        ));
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
            base_dir
                .join(".slime/runs")
                .join(format!("{stem}_{}.slimerun", std::process::id()))
        }
    };
    if let Some(parent) = out_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create `{}`: {e}", parent.display()))?;
    }
    let build_sha256 = if let Some(pkg_dir) = resolve_package_dir(rec.file) {
        let toml_bytes = fs::read(pkg_dir.join("slime.toml"))
            .map_err(|e| format!("failed to read `{}/slime.toml`: {e}", pkg_dir.display()))?;
        sha256(&toml_bytes)
    } else {
        let src_bytes = fs::read(rec.file)
            .map_err(|e| format!("failed to read `{}`: {e}", rec.file))?;
        sha256(&src_bytes)
    };
    let header = SlimerunHeader {
        build_sha256,
        target_triple: std::env::consts::ARCH.to_owned(),
        fidelity: ReplayFidelity::Exact,
        ..Default::default()
    };
    let mut archive = SlimerunArchive::new(header);

    let args_json = rec
        .args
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
        r#"{{"schema":1,"file":"{}","func":"{}","is_trap":{},"trap_kind":"{}","code":"{}","message":"{}","line":{},"col":{},"step":2,"task_id":0,"args":[{args_json}],"stdout":"{}","caps":[{caps_json}]}}"#,
        json_escape(rec.file),
        json_escape(rec.func),
        rec.is_trap,
        rec.trap_kind.as_str(),
        json_escape(rec.trap_code),
        json_escape(rec.message),
        rec.line,
        rec.col,
        json_escape(rec.stdout),
    );
    let payload_id = archive.push_payload_scrubbed(meta_json.into_bytes(), &[]);
    if rec.cap_trace.is_empty() {
        archive.events.push(RunEvent {
            task_id: 0,
            kind: RunEventKind::CapCall,
            target_id: 1,
            seq: 1,
            arg_hash: payload_id,
            value: u64::from(rec.line),
        });
    } else {
        for (idx, c) in rec.cap_trace.iter().enumerate() {
            archive.events.push(RunEvent {
                task_id: 0,
                kind: RunEventKind::CapCall,
                target_id: (idx as u32).saturating_add(1),
                seq: (idx as u64).saturating_add(1),
                arg_hash: payload_id,
                value: u64::from(c.ok),
            });
        }
    }
    let bin = encode_slimerun_bin(&archive).map_err(|e| format!("encode .slimerun failed: {e}"))?;
    fs::write(&out_path, bin)
        .map_err(|e| format!("failed to write `{}`: {e}", out_path.display()))?;
    Ok(out_path)
}

#[derive(Clone, Debug)]
struct CrashMeta {
    file: String,
    func: String,
    is_trap: bool,
    trap_kind: TrapKind,
    message: String,
    line: u32,
    col: u32,
    step: u64,
    task_id: u32,
    args: Vec<String>,
    stdout: String,
    caps: Vec<crate::cap_providers::RecordedCapCall>,
}

fn load_slimerun_session(path: &str) -> Result<(SlimerunArchive, SessionTrace, Option<CrashMeta>), String> {
    let bytes = fs::read(path).map_err(|e| format!("failed to read `{path}`: {e}"))?;
    let archive = decode_slimerun_bin(&bytes).map_err(|e| format!("invalid `.slimerun` `{path}`: {e}"))?;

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
        4096,
    );
    if let Some(meta) = &crash_meta {
        let loc = SourceLoc::new(&meta.file, meta.line, meta.col, &meta.func);
        for (idx, c) in meta.caps.iter().enumerate() {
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
        let next_step = meta.step.max((meta.caps.len() as u64).saturating_add(2));
        if meta.is_trap {
            session.ops.push(TraceOp::Write(WriteOp {
                step: next_step.saturating_sub(1).max(1),
                task_id: meta.task_id,
                addr: 0,
                new_bytes: meta.message.as_bytes().iter().take(64).copied().collect(),
                field_path: Some("result".to_owned()),
                loc: loc.clone(),
                call_stack: vec![loc.clone()],
            }));
        }
        if !meta.stdout.is_empty() {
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
    let (_archive, session, _meta) = load_slimerun_session(path)?;
    let out = execute_query(&session, &QueryKind::Timeline, None);
    if json {
        println!("{}", out.to_json());
    } else {
        println!("session: {}", session.metadata.session_id);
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
    let (_archive, session, _meta) = load_slimerun_session(path)?;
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
                "unknown `.slimerun` query `{other}` (expected events|tasks|value|last-write)"
            ));
        }
    };
    let out = execute_query(&session, &kind, at_step);
    Ok(if json { out.to_json() } else { out.render_human() })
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

pub(crate) fn cmd_prove(
    slimerun_path: &str,
    source_opt: Option<&str>,
    continue_sim: bool,
    sims: usize,
    json: bool,
) -> Result<i32, String> {
    let (code, text) = prove_render(slimerun_path, source_opt, continue_sim, sims, json)?;
    println!("{text}");
    Ok(code)
}

pub(crate) fn prove_render(
    slimerun_path: &str,
    source_opt: Option<&str>,
    continue_sim: bool,
    sims: usize,
    json: bool,
) -> Result<(i32, String), String> {
    let (_archive, session, meta_opt) = load_slimerun_session(slimerun_path)?;
    let meta = meta_opt.ok_or_else(|| {
        format!("`.slimerun` `{slimerun_path}` has no recorded entrypoint metadata for `prove`")
    })?;
    let target_file = source_opt.unwrap_or(&meta.file);
    let mir = if let Some(pkg_dir) = resolve_package_dir(target_file) {
        let mut sources = SourceMap::new();
        let compiled = compile_package_with_sources(
            &pkg_dir,
            &CompilePkgOptions {
                target: TargetKind::Native,
                profile: BuildProfile::Dev,
                locked: false,
                offline: true,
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
        compiled.mir
    } else {
        let source = read_source(target_file)?;
        compile_verified_mir(target_file, &source)?
    };

    let old_schema = StructSchema {
        name: "run_state".to_owned(),
        fields: vec![FieldSpec {
            name: "status".to_owned(),
            ty_tag: "str".to_owned(),
            default_val: Some("pending".to_owned()),
        }],
    };
    let new_schema = old_schema.clone();
    let init_state = BTreeMap::from([("status".to_owned(), "pending".to_owned())]);
    let report = prove_edit(
        &session,
        &old_schema,
        &new_schema,
        &init_state,
        None,
        sims,
        continue_sim,
        |env: &mut ProveEnv| {
            let Some(func) = mir.func_by_name(&meta.func) else {
                return CandidateOutcome::Diverged(Box::new(slime_debug::ProveDivergence {
                    step: 0,
                    reason: format!("function `{}` no longer exists in `{target_file}`", meta.func),
                    expected_call: None,
                    actual_call: None,
                }));
            };
            if func.param_count != meta.args.len() {
                return CandidateOutcome::Diverged(Box::new(slime_debug::ProveDivergence {
                    step: 0,
                    reason: format!(
                        "function `{}` arity changed ({} -> {})",
                        meta.func,
                        meta.args.len(),
                        func.param_count
                    ),
                    expected_call: None,
                    actual_call: None,
                }));
            }
            let mut vals = Vec::with_capacity(meta.args.len());
            for (raw, local) in meta.args.iter().zip(func.locals.iter().take(func.param_count)) {
                match parse_typed_arg(raw, &local.ty) {
                    Ok(v) => vals.push(v),
                    Err(e) => {
                        return CandidateOutcome::Diverged(Box::new(slime_debug::ProveDivergence {
                            step: 0,
                            reason: e,
                            expected_call: None,
                            actual_call: None,
                        }));
                    }
                }
            }
            let mut vm = Vm::new(&mir);
            match vm.call_by_name(&meta.func, vals) {
                Ok(_) => {
                    let out = vm.take_stdout();
                    if !meta.stdout.is_empty() || !out.is_empty() {
                        if let Err(div) = env.call_cap(meta.task_id, "Console", "write", &out) {
                            return CandidateOutcome::Diverged(div);
                        }
                    }
                    env.set_state("status", "ok");
                    CandidateOutcome::Ok
                }
                Err(VmError::Trap { message, .. }) => CandidateOutcome::Trapped(TrapInfo {
                    step: meta.step,
                    task_id: meta.task_id,
                    kind: meta.trap_kind,
                    message,
                    loc: SourceLoc::new(target_file, meta.line, meta.col, &meta.func),
                }),
                Err(e) => CandidateOutcome::Trapped(TrapInfo {
                    step: meta.step,
                    task_id: meta.task_id,
                    kind: TrapKind::Assertion,
                    message: e.to_string(),
                    loc: SourceLoc::new(target_file, meta.line, meta.col, &meta.func),
                }),
            }
        },
        |state| state.get("status").is_some_and(|s| s == "ok"),
    );

    let text = if json {
        report.to_json()
    } else {
        report.render_human()
    };
    let code = match report.verdict {
        ProveVerdict::Fixed { .. } => 0,
        ProveVerdict::StillBroken { .. } => 1,
        ProveVerdict::Diverged { .. } => 2,
    };
    Ok((code, text))
}

pub(crate) fn cmd_keep_slimerun(
    slimerun_path: &str,
    name: &str,
    out_opt: Option<&str>,
    json: bool,
) -> Result<i32, String> {
    let text = keep_slimerun_render(slimerun_path, name, out_opt, json)?;
    if json || out_opt.is_some() {
        println!("{text}");
    } else {
        print!("{text}");
    }
    Ok(0)
}

pub(crate) fn keep_slimerun_render(
    slimerun_path: &str,
    name: &str,
    out_opt: Option<&str>,
    json: bool,
) -> Result<String, String> {
    let (_archive, mut session, _meta) = load_slimerun_session(slimerun_path)?;
    scrub_secrets(&mut session);
    verify_no_secret_leaks(&session)?;
    let minimized = minimize_trace(&session, |cand| {
        cand.ops.iter().any(|op| matches!(op, TraceOp::Trap(_)))
    });
    let test_src = emit_slime_test(name, &minimized);
    if let Some(out) = out_opt {
        fs::write(out, &test_src).map_err(|e| format!("failed to write `{out}`: {e}"))?;
    }
    if json {
        Ok(format!(
            r#"{{"schema_version":1,"name":"{}","ops_before":{},"ops_after":{},"out":{},"source":"{}"}}"#,
            json_escape(name),
            session.ops.len(),
            minimized.ops.len(),
            out_opt
                .map(|p| format!("\"{}\"", json_escape(p)))
                .unwrap_or_else(|| "null".to_owned()),
            json_escape(&test_src)
        ))
    } else if out_opt.is_none() {
        Ok(test_src)
    } else {
        Ok(format!("wrote minimized test `{name}` to {}", out_opt.unwrap_or("")))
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
        assert_eq!(steps, vec![1, 2, 3, 4], "expected strictly ascending steps");
        let _ = fs::remove_dir_all(&dir);
    }
}
