//! Token-budgeted semantic context slicer (`slime context`).

mod facts;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use slime_db::SlimeDb;
use slime_diagnostics::{Diagnostic, FileId, SourceFile};
use slime_pkg::TargetKind;
use slime_syntax::ast::{Item, ItemKind};

use crate::commands::{json_escape, read_source, resolve_package_dir};
use crate::fix::collect_target_files;
use crate::guide::estimate_tokens;

const DEFAULT_TOKEN_BUDGET: usize = 2000;

/// Parsed CLI options for `slime context`.
#[derive(Clone, Debug)]
pub(crate) struct ContextArgs {
    pub target: String,
    pub path: Option<String>,
    pub tokens: usize,
    pub json: bool,
    pub compile_target: Option<TargetKind>,
}

#[derive(Clone, Debug)]
struct ItemSlice {
    key: String,
    name: String,
    file: FileId,
    file_path: String,
    line_start: usize,
    line_end: usize,
    byte_start: usize,
    byte_end: usize,
    signature: String,
    attributes: Vec<String>,
    docs: Vec<String>,
    source: String,
}

#[derive(Clone, Debug)]
pub(crate) struct ContextReport {
    pub target: String,
    pub file: String,
    pub line: usize,
    pub token_budget: usize,
    pub estimated_tokens: usize,
    pub truncated: bool,
    pub definition: String,
    pub diagnostics: Vec<String>,
    diagnostic_sites: Vec<DiagnosticSite>,
    pub referenced_types: Vec<String>,
    pub callers: Vec<String>,
    pub callees: Vec<String>,
    pub snippet: String,
    api: Option<slime_lsp::json::JsonValue>,
}

pub(crate) fn parse_target(raw: &str) -> Result<TargetKind, String> {
    match raw {
        "native" => Ok(TargetKind::Native),
        "web" => Ok(TargetKind::Web),
        _ => Err("expected compile target native or web".to_owned()),
    }
}

impl ContextArgs {
    pub(crate) fn parse(args: &[String]) -> Result<Self, String> {
        let mut target = None;
        let mut path = None;
        let mut tokens = DEFAULT_TOKEN_BUDGET;
        let mut json = false;
        let mut compile_target = None;
        let mut i = 0;
        while i < args.len() {
            match args[i].as_str() {
                "--json" => json = true,
                "--target" => {
                    if compile_target.is_some() {
                        return Err("duplicate --target".to_owned());
                    }
                    i += 1;
                    compile_target = Some(parse_target(args.get(i).ok_or("missing --target value")?)?);
                }
                "--path" => {
                    i += 1;
                    path = Some(
                        args.get(i)
                            .ok_or_else(|| "missing value after `--path`".to_owned())?
                            .clone(),
                    );
                }
                "--tokens" => {
                    i += 1;
                    let raw = args
                        .get(i)
                        .ok_or_else(|| "missing value after `--tokens`".to_owned())?;
                    tokens = raw
                        .parse::<usize>()
                        .ok()
                        .filter(|&n| n > 0)
                        .ok_or_else(|| format!("invalid `--tokens` value `{raw}` (expected positive integer)"))?;
                }
                flag if flag.starts_with('-') => {
                    return Err(format!("unknown option `{flag}` for `slime context`"));
                }
                pos => {
                    if target.is_some() {
                        return Err(format!("unexpected extra argument `{pos}` for `slime context`"));
                    }
                    target = Some(pos.to_owned());
                }
            }
            i += 1;
        }
        let target = target.ok_or_else(|| {
            "usage: slime context <symbol|file:line> [--tokens N] [--path DIR|FILE] [--target native|web] [--json]"
                .to_owned()
        })?;
        Ok(Self {
            target,
            path,
            tokens,
            json,
            compile_target,
        })
    }

    pub(crate) fn run(self) -> Result<i32, String> {
        let report = gather_context(&self.target, self.path.as_deref(), self.tokens, self.compile_target)?;
        if self.json {
            println!("{}", render_json(&report));
        } else {
            print!("{}", render_human(&report));
        }
        Ok(0)
    }
}

/// Splits `file:line` when the suffix after the last `:` parses as a 1-based line number.
fn parse_file_line(target: &str) -> Option<(&str, usize)> {
    let idx = target.rfind(':')?;
    let file = &target[..idx];
    let line_str = &target[idx + 1..];
    if file.is_empty() || line_str.is_empty() {
        return None;
    }
    let line = line_str.parse::<usize>().ok()?;
    (line >= 1).then_some((file, line))
}

fn load_into_db(path: &str, compile_target: Option<TargetKind>) -> Result<(SlimeDb, Vec<FileId>), String> {
    let mut db = SlimeDb::new();
    let mut fids = Vec::new();
    let target = compile_target.unwrap_or_default();
    if let Some(dir) = resolve_package_dir(path) {
        if let Err(errors) = db.load_workspace(&dir, target) {
            if compile_target.is_some() {
                let reasons = errors.iter().map(|d| d.message.as_str()).collect::<Vec<_>>();
                return Err(format!("could not load {} graph for {path}: {}", target.as_str(), reasons.join(", ")));
            }
            db = SlimeDb::new();
        }
        if let Some(ws) = db.workspace() {
            for pkg in ws.packages.values() {
                let key = pkg
                    .entry_file
                    .canonicalize()
                    .unwrap_or_else(|_| pkg.entry_file.clone())
                    .display()
                    .to_string();
                if let Some(fid) = db.file_id(&key) {
                    fids.push(fid);
                }
            }
        }
        if compile_target.is_some() && fids.is_empty() {
            return Err(format!("no loaded sources for {} target", target.as_str()));
        }
        if !fids.is_empty() {
            return Ok((db, fids));
        }
    }
    let files = collect_target_files(path)?;
    for file in files {
        let label = file.display().to_string();
        let src = read_source(&label)?;
        let edition = slime_pkg::Manifest::source_edition(&file)?;
        let rep = db.set_file_with_edition(label, &src, target, edition);
        fids.push(rep.file);
    }
    Ok((db, fids))
}

fn collect_items(db: &SlimeDb, fids: &[FileId]) -> Vec<ItemSlice> {
    let mut items = Vec::new();
    for &fid in fids {
        let Some(src) = db.source(fid) else { continue };
        let Some(path) = db.file_path(fid) else { continue };
        let sf = SourceFile::new(fid, path, src);
        let edition = db.hir(fid).map(|hir| hir.edition).unwrap_or_default();
        let parsed = slime_syntax::parse_with_edition(fid, src, edition);
        for item in &parsed.module.items {
            collect_item(&sf, path, fid, item, None, &mut items);
        }
    }
    items
}

fn collect_item(
    sf: &SourceFile,
    path: &str,
    fid: FileId,
    item: &Item,
    owner: Option<&str>,
    out: &mut Vec<ItemSlice>,
) {
    let byte_start = sf.clamp_offset(item.span.start);
    let byte_end = sf.clamp_offset(item.span.end).max(byte_start);
    let line_start = sf.line_col(byte_start as u32).line;
    let line_end = sf.line_col(byte_end.saturating_sub(1).max(byte_start) as u32).line;
    let full = sf.source()[byte_start..byte_end].trim_end().to_owned();
    let first_line = full
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim()
        .to_owned();
    let sig = first_line
        .split('{')
        .next()
        .unwrap_or(&first_line)
        .trim()
        .to_owned();

    // Slice the parsed body boundary. Braces in uses clauses, attributes
    // and generic constraints are part of the signature.
    let sig = if let ItemKind::Fn(f) = &item.kind {
        let start = item.attrs.last().map_or(byte_start, |a| sf.clamp_offset(a.span.end));
        let end = f.body.as_ref().map_or(byte_end, |b| sf.clamp_offset(b.span.start));
        sf.source().get(start..end).unwrap_or_default().trim().to_owned()
    } else {
        sig
    };
    let attributes = item.attrs.iter().map(|a| {
        sf.source()[sf.clamp_offset(a.span.start)..sf.clamp_offset(a.span.end)].to_owned()
    }).collect();
    let (name, key) = match &item.kind {
        ItemKind::Fn(f) => {
            let n = if let Some(o) = owner {
                format!("{o}.{}", f.name.name)
            } else {
                f.name.name.clone()
            };
            (n.clone(), format!("fn:{n}"))
        }
        ItemKind::Struct(s) => (s.name.name.clone(), format!("struct:{}", s.name.name)),
        ItemKind::Enum(e) => (e.name.name.clone(), format!("enum:{}", e.name.name)),
        ItemKind::Trait(t) => (t.name.name.clone(), format!("trait:{}", t.name.name)),
        ItemKind::Capability(c) => (c.name.name.clone(), format!("cap:{}", c.name.name)),
        ItemKind::Const(c) => (c.name.name.clone(), format!("const:{}", c.name.name)),
        ItemKind::TypeAlias(t) => (t.name.name.clone(), format!("type:{}", t.name.name)),
        ItemKind::Impl(imp) => {
            let target = match &imp.target.kind {
                slime_syntax::ast::TypeKind::Path(path) => path
                    .segments
                    .last()
                    .map(|s| s.ident.name.as_str())
                    .unwrap_or(""),
                _ => "",
            };
            for m_item in &imp.items {
                collect_item(sf, path, fid, m_item, (!target.is_empty()).then_some(target), out);
            }
            return;
        }
        ItemKind::Test(t) => (t.name.clone(), format!("test:{}", t.name)),
        _ => return,
    };

    out.push(ItemSlice {
        key,
        name,
        file: fid,
        file_path: path.to_owned(),
        line_start,
        line_end,
        byte_start,
        byte_end,
        signature: sig,
        attributes,
        docs: item.docs.clone(),
        source: full,
    });
}

fn idiomatic_snippet(def_src: &str) -> String {
    if def_src.contains("@gpu") {
        "@gpu(compute) @workgroup_size(64)\nfn scale(@builtin(global_invocation_id) gid: vec3u, @storage(read_write) out: gpu_buf<f32>) {\n    out[gid.x] = out[gid.x] * 2.0f32\n}".to_owned()
    } else if def_src.contains("@linear") {
        "@linear struct Handle { id: i32 }\nfn close(take h: Handle) -> i32 { let Handle { id } = h; id }".to_owned()
    } else if def_src.contains("columns<") {
        "let pv = cols.project(pos)\nstep(mut cols.project(pos), cols.project(vel))".to_owned()
    } else if def_src.contains("table<") {
        "let mut t = table.<Row>.with_capacity(8u32)\nlet id = t.try_insert(row)?".to_owned()
    } else if def_src.contains("uses ") {
        "fn run() uses { Clock } { /* declare effects; bind with `with { ... } { ... }` */ }".to_owned()
    } else if def_src.contains("view ") || def_src.contains("mut ") {
        "fn bump(mut x: i32) { x += 1 }\nfn caller(mut n: i32) { bump(mut n) }".to_owned()
    } else {
        "fn checked(x: i32) -> Result<i32, str> { if x < 0 { Err(\"neg\") } else { Ok(x) } }".to_owned()
    }
}

#[derive(Clone, Debug)]
struct DiagnosticSite {
    diagnostic: usize,
    style: &'static str,
    file: String,
    line: usize,
    column: usize,
    start: u32,
    end: u32,
    message: String,
    excerpt: String,
}

impl DiagnosticSite {
    fn json(&self) -> String {
        format!(
            r#"{{"diagnostic":{},"style":"{}","file":"{}","line":{},"column":{},"start_byte":{},"end_byte":{},"message":"{}","excerpt":"{}"}}"#,
            self.diagnostic, self.style, json_escape(&self.file), self.line, self.column,
            self.start, self.end, json_escape(&self.message), json_escape(&self.excerpt)
        )
    }
}

fn diagnostic_sites(
    db: &SlimeDb,
    diagnostics: &[&Diagnostic],
    remaining: &mut usize,
    truncated: &mut bool,
) -> Vec<DiagnosticSite> {
    let mut sites = Vec::new();
    for (diagnostic, error) in diagnostics.iter().enumerate() {
        for label in &error.labels {
            if *remaining == 0 {
                *truncated = true;
                return sites;
            }
            let span = label.span;
            let Some(file) = db.source_map().get(span.file) else { continue };
            let Some(text) = file.source().get(span.start as usize..span.end as usize) else {
                continue;
            };
            let start = file.line_col(span.start);
            let site = DiagnosticSite {
                diagnostic,
                style: label.style.as_str(),
                file: file.name().to_owned(),
                line: start.line,
                column: start.column,
                start: span.start,
                end: span.end,
                message: label.message.clone(),
                excerpt: truncate_to_tokens(text, 48),
            };
            let cost = estimate_tokens(&site.json()) + 1;
            if cost > *remaining {
                *truncated = true;
                return sites;
            }
            *remaining -= cost;
            *truncated |= site.excerpt.len() < text.len();
            sites.push(site);
        }
    }
    sites
}

fn format_diag_line(d: &Diagnostic) -> String {
    let code = d.code.map(|c| c.as_str()).unwrap_or("DIAG");
    let sugg = d
        .suggestions
        .iter()
        .map(|s| format!("fix[{}]: {} => {:?}", if s.is_safe() { "safe" } else { "review" }, s.message, s.replacement))
        .collect::<Vec<_>>()
        .join("; ");
    if sugg.is_empty() {
        format!("{code}: {}", d.message)
    } else {
        format!("{code}: {} ({sugg})", d.message)
    }
}

fn truncate_to_tokens(text: &str, max_tokens: usize) -> String {
    let max_bytes = max_tokens.saturating_mul(7) / 2;
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let suffix = "...[truncated]";
    if max_bytes <= suffix.len() {
        let mut cut = max_bytes;
        while cut > 0 && !text.is_char_boundary(cut) {
            cut -= 1;
        }
        return text[..cut].to_owned();
    }
    let mut cut = max_bytes - suffix.len();
    while cut > 0 && !text.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}{suffix}", &text[..cut])
}

fn build_builtin_report(
    query: &str,
    hits: &[&'static slime_diagnostics::builtins::BuiltinEntry],
    token_budget: usize,
) -> ContextReport {
    use slime_diagnostics::builtins::{cap_grant_hint, close_relatives, BuiltinKind};
    use slime_lsp::json::{obj, JsonValue as Json};

    let q = query.trim();
    let mut targets_set = BTreeSet::new();
    let mut caps_set = BTreeSet::new();
    for e in hits {
        for t in e.targets {
            targets_set.insert(*t);
        }
        if !e.cap.is_empty() {
            caps_set.insert(e.cap);
        }
    }
    let targets: Vec<String> = targets_set.into_iter().map(str::to_owned).collect();
    let caps: Vec<String> = caps_set.into_iter().map(str::to_owned).collect();
    let grant = if caps.is_empty() {
        "none".to_owned()
    } else {
        caps.iter()
            .map(|c| {
                let g = cap_grant_hint(c);
                if g == "none" {
                    format!("uses {{ {c} }}")
                } else {
                    format!("uses {{ {c} }} ({g})")
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    };

    let is_type_summary = !q.contains('.') && hits.len() > 4 && hits.iter().all(|e| e.receiver == q);
    let sig_lines: Vec<String> = if is_type_summary {
        let names = hits
            .iter()
            .map(|e| e.method)
            .collect::<Vec<_>>()
            .join(", ");
        vec![format!("{q}: {names}")]
    } else {
        hits.iter().take(6).map(|e| e.signature.to_owned()).collect()
    };

    let example_entry = hits
        .iter()
        .find(|e| !e.example.is_empty() && !e.example.contains("if false"))
        .or_else(|| hits.iter().find(|e| !e.example.is_empty()))
        .copied();
    let raw_example = example_entry.map_or("", |e| e.example);
    let example = if raw_example.len() > 220 {
        truncate_to_tokens(raw_example, 60)
    } else {
        raw_example.to_owned()
    };
    let doc = if hits.len() == 1 { hits[0].doc } else { "" };
    let relatives = close_relatives(q, hits, 5);
    let cap_note = format!("targets: {} | grant: {grant}", targets.join(", "));
    let mut def = sig_lines.join("\n");
    if !doc.is_empty() {
        def.push('\n');
        def.push_str(doc);
    }
    def.push('\n');
    def.push_str(&cap_note);
    if !relatives.is_empty() {
        def.push_str("\nrelated: ");
        def.push_str(&relatives.join(", "));
    }
    let truncated = estimate_tokens(&def) + estimate_tokens(&example) > token_budget.min(280);
    let kept_example = if truncated && example.len() > 80 {
        truncate_to_tokens(&example, 30)
    } else {
        example
    };
    let est = estimate_tokens(&def) + estimate_tokens(&kept_example);
    let kind_label = if is_type_summary {
        "type"
    } else if hits.len() == 1 {
        hits[0].kind.as_str()
    } else {
        "method"
    };
    let api = obj([
        ("kind", Json::String("builtin".to_owned())),
        ("entry_kind", Json::String(kind_label.to_owned())),
        ("query", Json::String(q.to_owned())),
        (
            "signatures",
            Json::Array(sig_lines.into_iter().map(Json::String).collect()),
        ),
        ("example", Json::String(kept_example.clone())),
        (
            "targets",
            Json::Array(targets.into_iter().map(Json::String).collect()),
        ),
        (
            "capabilities",
            Json::Array(caps.into_iter().map(Json::String).collect()),
        ),
        ("grant", Json::String(grant)),
        (
            "relatives",
            Json::Array(relatives.into_iter().map(Json::String).collect()),
        ),
    ]);
    let _ = BuiltinKind::Method;
    ContextReport {
        target: q.to_owned(),
        file: "contracts/v007_ops.toml".to_owned(),
        line: 0,
        token_budget,
        estimated_tokens: est,
        truncated,
        definition: def,
        diagnostics: Vec::new(),
        diagnostic_sites: Vec::new(),
        referenced_types: Vec::new(),
        callers: Vec::new(),
        callees: Vec::new(),
        snippet: kept_example,
        api: Some(api),
    }
}

/// Gathers a deterministic, token-budgeted context slice for `symbol` or `file:line`.
pub(crate) fn gather_context(
    target: &str,
    path_opt: Option<&str>,
    token_budget: usize,
    compile_target: Option<TargetKind>,
) -> Result<ContextReport, String> {
    let file_line = parse_file_line(target);
    let q = target.trim();
    let builtin_hits = if file_line.is_none() {
        slime_diagnostics::builtins::query_builtins(q)
    } else {
        Vec::new()
    };
    if !builtin_hits.is_empty() && (q.starts_with('.') || path_opt.is_none()) {
        return Ok(build_builtin_report(q, &builtin_hits, token_budget));
    }
    let load_path = if let Some(p) = path_opt {
        p.to_owned()
    } else if let Some((file, _)) = file_line {
        let fp = Path::new(file);
        if let Some(parent) = fp.parent() {
            if parent.join("slime.toml").is_file() {
                parent.display().to_string()
            } else {
                file.to_owned()
            }
        } else {
            file.to_owned()
        }
    } else {
        ".".to_owned()
    };

    let (db, fids) = match load_into_db(&load_path, compile_target) {
        Ok(loaded) => loaded,
        Err(err) => {
            if !builtin_hits.is_empty() {
                return Ok(build_builtin_report(q, &builtin_hits, token_budget));
            }
            return Err(err);
        }
    };
    let items = collect_items(&db, &fids);
    if items.is_empty() {
        if !builtin_hits.is_empty() {
            return Ok(build_builtin_report(q, &builtin_hits, token_budget));
        }
        return Err(format!("no Slime declarations found under `{load_path}`"));
    }

    let chosen = if compile_target.is_some() {
        match facts::choose(&items, &db, q, file_line, &load_path) {
            Ok(it) => it,
            Err(err) => {
                if !builtin_hits.is_empty() {
                    return Ok(build_builtin_report(q, &builtin_hits, token_budget));
                }
                return Err(err);
            }
        }
    } else if let Some((req_file, line)) = file_line {
        let req_canon = PathBuf::from(req_file)
            .canonicalize()
            .ok();
        items
            .iter()
            .filter(|it| {
                let path_match = it.file_path == req_file
                    || it.file_path.ends_with(req_file)
                    || req_canon
                        .as_ref()
                        .is_some_and(|c| Path::new(&it.file_path).canonicalize().ok().as_ref() == Some(c));
                path_match && it.line_start <= line && line <= it.line_end
            })
            .min_by_key(|it| it.byte_end - it.byte_start)
            .ok_or_else(|| format!("no declaration encloses `{req_file}:{line}`"))?
    } else {
        match items
            .iter()
            .find(|it| it.key == q || it.name == q)
            .or_else(|| items.iter().find(|it| it.name.rsplit('.').next() == Some(q)))
        {
            Some(it) => it,
            None if !builtin_hits.is_empty() => {
                return Ok(build_builtin_report(q, &builtin_hits, token_budget));
            }
            None => {
                let rel = slime_diagnostics::builtins::close_relatives(q, &[], 5);
                if rel.is_empty() {
                    return Err(format!("symbol `{q}` not found under `{load_path}`"));
                }
                return Err(format!(
                    "symbol `{q}` not found under `{load_path}` (closest built-ins: {})",
                    rel.join(", ")
                ));
            }
        }
    };

    let by_key: BTreeMap<&str, &ItemSlice> = items.iter().filter(|it| compile_target.is_none() || it.file == chosen.file).map(|it| (it.key.as_str(), it)).collect();

    // (a) Active diagnostics overlapping the chosen item (+ safe fixes).
    let linked = compile_target.and_then(|_| db.linked_entry(chosen.file));
    let diags = if let Some(entry) = &linked {
        entry.diagnostics.clone()
    } else {
        let mut diags = db.diagnostics(chosen.file);
        diags.extend(db.cross_pkg_diagnostics_for_file(chosen.file));
        diags
    };
    let active: Vec<_> = diags
        .iter()
        .filter(|d| {
            d.primary_span().is_some_and(|sp| {
                let s = sp.start as usize;
                let e = sp.end as usize;
                sp.file == chosen.file
                    && s < chosen.byte_end
                    && (e > chosen.byte_start || s == chosen.byte_start)
            })
        })
        .collect();

    // (b) Transitive referenced struct/enum/trait/capability types from `FileIndex::deps`.
    let mut ref_types = Vec::new();
    let mut callers = Vec::new();
    let mut callees = Vec::new();
    if let Some(idx) = db.file_index(chosen.file) {
        let mut seen = BTreeSet::new();
        let mut queue = vec![chosen.key.clone()];
        seen.insert(chosen.key.clone());
        while let Some(k) = queue.pop() {
            if let Some(deps) = idx.deps.get(&k) {
                for dep in deps {
                    let is_type = dep.starts_with("struct:")
                        || dep.starts_with("enum:")
                        || dep.starts_with("trait:")
                        || dep.starts_with("cap:");
                    if k == chosen.key && dep.starts_with("fn:") {
                        if let Some(it) = by_key.get(dep.as_str()) {
                            callees.push(format!("{} ({}:{})", it.signature, it.file_path, it.line_start));
                        } else {
                            callees.push(dep.clone());
                        }
                    }
                    if is_type && seen.insert(dep.clone()) {
                        if let Some(it) = by_key.get(dep.as_str()) {
                            ref_types.push(it.source.clone());
                        }
                        queue.push(dep.clone());
                    }
                }
            }
        }
        if let Some(rdeps) = idx.rev_deps.get(&chosen.key) {
            for r in rdeps {
                if let Some(it) = by_key.get(r.as_str()) {
                    callers.push(format!("{} ({}:{})", it.signature, it.file_path, it.line_start));
                } else {
                    callers.push(r.clone());
                }
            }
        }
    }

    // Schema 1 also offers cross-file name matches. Those cannot establish
    // identity when multiple packages provide a same-named declaration.
    for &fid in fids.iter().filter(|_| compile_target.is_none()) {
        if fid == chosen.file {
            continue;
        }
        if let Some(idx) = db.file_index(fid) {
            if let Some(rdeps) = idx.rev_deps.get(&chosen.key) {
                for r in rdeps {
                    if let Some(it) = by_key.get(r.as_str()) {
                        let line = format!("{} ({}:{})", it.signature, it.file_path, it.line_start);
                        if !callers.contains(&line) {
                            callers.push(line);
                        }
                    }
                }
            }
        }
    }

    let snippet = match active.first().and_then(|d| d.code).map(|c| c.as_str()) {
        Some("E0425") => "fn publish(ch: Chan<String>, take text: String) -> bool { ch.send(take text) }".to_owned(),
        _ => idiomatic_snippet(&chosen.source),
    };

    // Strictly enforce `token_budget` in priority order: (a) def + diags, (b) types, (c) callers/callees, (d) snippet.
    let mut truncated = false;

    // Reserve space for errors before truncating a long definition.
    let mut kept_diags = Vec::new();
    let mut remaining = token_budget;
    for diagnostic in &active {
        let line = format_diag_line(diagnostic);
        let cost = estimate_tokens(&line) + 1;
        if cost > remaining {
            truncated = true;
            break;
        }
        remaining -= cost;
        kept_diags.push(line);
    }
    // Never truncate a signature or an authored example into a different
    // program. An explicit null indicates that the whole record did not fit.
    let api = compile_target.map(|kind| {
        let facts = facts::describe(&db, &fids, chosen, &items, kind, linked.as_ref());
        let cost = estimate_tokens(&facts.to_json_string()) + 1;
        if cost <= remaining {
            remaining -= cost;
            facts
        } else {
            truncated = true;
            slime_lsp::json::JsonValue::Null
        }
    });
    let definition = truncate_to_tokens(&chosen.source, remaining);
    truncated |= definition.len() < chosen.source.len();
    remaining -= estimate_tokens(&definition);
    let sites = diagnostic_sites(&db, &active[..kept_diags.len()], &mut remaining, &mut truncated);
    let mut used = token_budget - remaining;

    let mut kept_types = Vec::new();
    for ty in ref_types {
        let t = estimate_tokens(&ty) + 1;
        if used + t <= token_budget {
            used += t;
            kept_types.push(ty);
        } else {
            truncated = true;
            break;
        }
    }

    let mut kept_callers = Vec::new();
    for c in callers {
        let t = estimate_tokens(&c) + 1;
        if used + t <= token_budget {
            used += t;
            kept_callers.push(c);
        } else {
            truncated = true;
            break;
        }
    }

    let mut kept_callees = Vec::new();
    for c in callees {
        let t = estimate_tokens(&c) + 1;
        if used + t <= token_budget {
            used += t;
            kept_callees.push(c);
        } else {
            truncated = true;
            break;
        }
    }

    let snip_tokens = estimate_tokens(&snippet) + 2;
    let kept_snippet = if compile_target.is_some() {
        String::new()
    } else if used + snip_tokens <= token_budget {
        used += snip_tokens;
        snippet
    } else {
        truncated = true;
        String::new()
    };

    Ok(ContextReport {
        target: chosen.name.clone(),
        file: chosen.file_path.clone(),
        line: chosen.line_start,
        token_budget,
        estimated_tokens: used,
        truncated,
        definition,
        diagnostics: kept_diags,
        diagnostic_sites: sites,
        referenced_types: kept_types,
        callers: kept_callers,
        callees: kept_callees,
        snippet: kept_snippet,
        api,
    })
}

pub(crate) fn render_human(r: &ContextReport) -> String {
    let mut out = format!(
        "Target: {} ({}:{}, ~{}/{} tokens{})\n{}\n",
        r.target,
        r.file,
        r.line,
        r.estimated_tokens,
        r.token_budget,
        if r.truncated { ", truncated" } else { "" },
        r.definition
    );
    if let Some(api) = &r.api {
        if api.get("kind").and_then(slime_lsp::json::JsonValue::as_str) != Some("builtin") {
            out.push_str(&facts::render(api));
        }
    }
    if !r.diagnostics.is_empty() {
        out.push_str("\nDiagnostics:\n");
        for (index, d) in r.diagnostics.iter().enumerate() {
            out.push_str(&format!("  - {d}\n"));
            for site in r.diagnostic_sites.iter().filter(|site| site.diagnostic == index) {
                out.push_str(&format!(
                    "    {} {}:{}:{}  {}  {:?}\n",
                    site.style, site.file, site.line, site.column, site.message, site.excerpt
                ));
            }
        }
    }
    if !r.referenced_types.is_empty() {
        out.push_str("\nReferenced types:\n");
        for ty in &r.referenced_types {
            out.push_str(&format!("{ty}\n"));
        }
    }
    if !r.callers.is_empty() {
        out.push_str("\nCallers:\n");
        for c in &r.callers {
            out.push_str(&format!("  - {c}\n"));
        }
    }
    if !r.callees.is_empty() {
        out.push_str("\nCallees:\n");
        for c in &r.callees {
            out.push_str(&format!("  - {c}\n"));
        }
    }
    if !r.snippet.is_empty() {
        out.push_str(&format!("\nIdiomatic snippet:\n{}\n", r.snippet));
    }
    out
}

pub(crate) fn render_json(r: &ContextReport) -> String {
    let jlist = |xs: &[String]| {
        xs.iter()
            .map(|s| format!("\"{}\"", json_escape(s)))
            .collect::<Vec<_>>()
            .join(",")
    };
    let schema = if r.api.is_some() { 2 } else { 1 };
    let api = r.api.as_ref().map(|v| format!(r#","api":{}"#, v.to_json_string())).unwrap_or_default();
    format!(
        r#"{{"schema_version":{schema},"target":"{}","file":"{}","line":{},"token_budget":{},"estimated_tokens":{},"truncated":{},"definition":"{}","diagnostics":[{}],"diagnostic_sites":[{}],"referenced_types":[{}],"callers":[{}],"callees":[{}],"snippet":"{}"{api}}}"#,
        json_escape(&r.target),
        json_escape(&r.file),
        r.line,
        r.token_budget,
        r.estimated_tokens,
        r.truncated,
        json_escape(&r.definition),
        jlist(&r.diagnostics),
        r.diagnostic_sites.iter().map(DiagnosticSite::json).collect::<Vec<_>>().join(","),
        jlist(&r.referenced_types),
        jlist(&r.callers),
        jlist(&r.callees),
        json_escape(&r.snippet),
    )
}
